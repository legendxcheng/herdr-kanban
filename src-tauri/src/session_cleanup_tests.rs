use super::*;
use crate::workflow::{Herdr, SendError};
use std::sync::Mutex;
#[derive(Default)]
struct Fake {
    before_close: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    targets: Mutex<Vec<Target>>,
    closed: Mutex<Vec<String>>,
    uncertain: Mutex<bool>,
    reject_close: Mutex<bool>,
    retain: Mutex<bool>,
    verify_block: Mutex<Option<Arc<(std::sync::Barrier, std::sync::Barrier)>>>,
    outside_kanban: Mutex<std::collections::HashSet<String>>,
}
impl Herdr for Fake {
    fn kanban_cleanup_panes(&self, workspace: &str) -> Result<Discovery, String> {
        Ok(Discovery {
            panes: self.targets.lock().unwrap().iter()
                .filter(|t| t.workspace_id == workspace && !self.outside_kanban.lock().unwrap().contains(&t.pane_id))
                .map(|target| Pane { target: target.clone(), tab_id: "kanban-tab".into() }).collect(),
            failures: vec![],
        })
    }
    fn close_kanban_runtime(&self, runtime: &Runtime, tab: &str, check: &dyn Fn() -> Result<(), String>) -> Result<(), SendError> {
        if tab != "kanban-tab" || self.outside_kanban.lock().unwrap().contains(&runtime.target.pane_id) {
            return Err(SendError { message: "cleanup.changed".into(), uncertain: false });
        }
        self.close_runtime(runtime, check)
    }
    fn workspaces(&self) -> Result<Vec<crate::projects::Workspace>, String> {
        Ok(vec![crate::projects::Workspace {
            id: "w1".into(),
            name: "Hidden workspace".into(),
            directory: Some(".".into()),
        }])
    }
    fn targets(&self, _: &str) -> Result<Vec<Target>, String> {
        Ok(self.targets.lock().unwrap().clone())
    }
    fn capture_runtime(&self, t: &Target) -> Result<Runtime, String> {
        self.validate(&t.workspace_id, t)?;
        Ok(Runtime {
            target: t.clone(),
            processes: vec![],
            receipt_ids: vec![],
        })
    }
    fn cleanup_target_absent(&self, t: &Target) -> Result<bool, String> {
        Ok(!self
            .targets
            .lock()
            .unwrap()
            .iter()
            .any(|p| p.terminal_id == t.terminal_id))
    }
    fn runtime_absent(&self, r: &Runtime) -> Result<bool, String> {
        let blocked = self.verify_block.lock().unwrap().take();
        if let Some(gates) = blocked {
            gates.0.wait();
            gates.1.wait();
            return Err("machine.connection_failed".into());
        }
        self.cleanup_target_absent(&r.target)
    }
    fn close_runtime(
        &self,
        r: &Runtime,
        check: &dyn Fn() -> Result<(), String>,
    ) -> Result<(), SendError> {
        if let Some(change) = self.before_close.lock().unwrap().take() {
            change();
        }
        check().map_err(|message| SendError {
            message,
            uncertain: false,
        })?;
        self.closed.lock().unwrap().push(r.target.pane_id.clone());
        if *self.reject_close.lock().unwrap() {
            return Err(SendError { message: "close rejected".into(), uncertain: false });
        }
        if !*self.retain.lock().unwrap() {
            self.targets
                .lock()
                .unwrap()
                .retain(|p| p.terminal_id != r.target.terminal_id);
        }
        if *self.uncertain.lock().unwrap() {
            Err(SendError {
                message: "lost response".into(),
                uncertain: true,
            })
        } else {
            Ok(())
        }
    }
    fn send(&self, _: &Target, _: &str) -> Result<(), SendError> {
        panic!("cleanup never sends a prompt")
    }
}
fn target(id: &str) -> Target {
    Target {
        machine_id: "local".into(),
        session: "default".into(),
        workspace_id: "w1".into(),
        pane_id: id.into(),
        terminal_id: format!("term-{id}"),
        agent: "codex".into(),
        process_id: format!("pid-{id}"),
        resume_locks: vec![],
        title: id.into(),
        status: "working".into(),
    }
}
fn fixture() -> (Workflow, Arc<Fake>) {
    let db = Connection::open_in_memory().unwrap();
    crate::db::init(&db).unwrap();
    db.execute_batch("INSERT INTO projects(id,name,root_path,herdr_workspace,herdr_session,workspace_id,sync_status,created_at) VALUES('p','P','.','P','default','w1','ready','now');
 INSERT INTO tasks(id,project_id,name,status,created_at,updated_at) VALUES('t','p','T','in_progress','now','now');").unwrap();
    let fake = Arc::new(Fake::default());
    (
        Workflow {
            db: Arc::new(Mutex::new(db)),
            herdr: fake.clone(),
        },
        fake,
    )
}
fn bind(app: &Workflow, t: &Target) {
    bind_on(&app.db.lock().unwrap(), t);
}

fn bind_on(db: &Connection, t: &Target) {
    db.execute("INSERT INTO task_bindings(task_id,machine_id,session,pane_id,target_json,state) VALUES('t','local','default',?1,?2,'valid')",params![t.pane_id,serde_json::to_string(t).unwrap()]).unwrap();
}
#[test]
fn global_confirmation_closes_unbound_agents_and_shells_but_preserves_inprogress() {
    let (app, fake) = fixture();
    let bound = target("bound");
    bind(&app, &bound);
    let mut shell = target("shell");
    shell.agent = "shell".into();
    fake.targets
        .lock()
        .unwrap()
        .extend([bound, target("orphan"), shell]);
    let batch = app.preview_session_cleanup().unwrap();
    assert_eq!(batch.items.len(), 3);
    assert!(fake.closed.lock().unwrap().is_empty());
    fake.targets.lock().unwrap().push(target("later"));
    let report = app.execute_session_cleanup(&batch.id).unwrap();
    assert_eq!(
        report.items.iter().filter(|i| i.state == "closed").count(),
        2
    );
    assert_eq!(*fake.closed.lock().unwrap(), ["orphan", "shell"]);
    assert!(app.binding("t").unwrap().target.is_some());
    app.execute_session_cleanup(&batch.id).unwrap();
    assert_eq!(fake.closed.lock().unwrap().len(), 2);
}
#[test]
fn binding_after_preview_protects_the_target() {
    let (app, fake) = fixture();
    let t = target("new-binding");
    fake.targets.lock().unwrap().push(t.clone());
    let batch = app.preview_session_cleanup().unwrap();
    bind(&app, &t);
    let report = app.execute_session_cleanup(&batch.id).unwrap();
    assert_eq!(report.items[0].state, "skipped");
    assert!(fake.closed.lock().unwrap().is_empty());
}

#[test]
fn global_scan_excludes_other_tabs_and_rechecks_moved_panes_before_close() {
    let (app, fake) = fixture();
    fake.targets.lock().unwrap().extend([target("outside"), target("moved"), target("orphan")]);
    fake.outside_kanban.lock().unwrap().insert("outside".into());
    let batch = app.preview_session_cleanup().unwrap();
    assert_eq!(batch.items.len(), 2);
    fake.outside_kanban.lock().unwrap().insert("moved".into());
    let result = app.execute_session_cleanup(&batch.id).unwrap();
    assert_eq!(*fake.closed.lock().unwrap(), ["orphan"]);
    assert_eq!(result.items.iter().find(|i| i.target.pane_id == "moved").unwrap().error, "cleanup.changed");
}

#[test]
fn done_and_todo_bindings_do_not_protect_kanban_panes() {
    for status in ["done", "todo"] {
        let (app, fake) = fixture();
        let t = target(status);
        bind(&app, &t);
        app.db.lock().unwrap().execute("UPDATE tasks SET status=?1", [status]).unwrap();
        fake.targets.lock().unwrap().push(t);
        let batch = app.preview_session_cleanup().unwrap();
        assert_eq!(app.execute_session_cleanup(&batch.id).unwrap().items[0].state, "closed");
        assert_eq!(*fake.closed.lock().unwrap(), [status]);
    }
}

#[test]
fn legacy_previews_without_tab_evidence_require_rescanning() {
    let (app, fake) = fixture();
    fake.targets.lock().unwrap().push(target("legacy"));
    let batch = app.preview_session_cleanup().unwrap();
    app.db.lock().unwrap().execute("DELETE FROM session_cleanup_item_tabs", []).unwrap();
    let result = app.execute_session_cleanup(&batch.id).unwrap();
    assert_eq!(result.items[0].error, "cleanup.stale");
    assert!(fake.closed.lock().unwrap().is_empty());
}
#[test]
fn deleted_resource_is_closed_and_remains_queryable_until_confirmed() {
    let (app, fake) = fixture();
    let t = target("deleted");
    bind(&app, &t);
    fake.targets.lock().unwrap().push(t);
    crate::tasks::delete(&mut app.db.lock().unwrap(), "t").unwrap();
    let resource = crate::session_resources::list(&app.db.lock().unwrap())
        .unwrap()
        .remove(0);
    assert!(crate::session_resources::claim_deleted(&app.db.lock().unwrap(), resource.id).unwrap());
    assert!(!crate::session_resources::claim_deleted(&app.db.lock().unwrap(), resource.id).unwrap());
    let report = app.release_deleted_resource(resource.id).unwrap();
    assert_eq!(report.items[0].state, "closed");
    assert!(
        crate::session_resources::list(&app.db.lock().unwrap())
            .unwrap()
            .is_empty()
    );
}
#[test]
fn lost_close_response_is_verified_without_a_second_close() {
    let (app, fake) = fixture();
    fake.targets.lock().unwrap().push(target("lost"));
    *fake.uncertain.lock().unwrap() = true;
    let batch = app.preview_session_cleanup().unwrap();
    assert_eq!(
        app.execute_session_cleanup(&batch.id).unwrap().items[0].state,
        "unknown"
    );
    crate::db::recover_interrupted(&app.db.lock().unwrap()).unwrap();
    assert_eq!(
        app.cleanup_result(&batch.id, true).unwrap().items[0].state,
        "closed"
    );
    assert_eq!(fake.closed.lock().unwrap().len(), 1);
}

#[test]
fn historical_unknown_does_not_protect_todo_and_is_retired_without_faking_delivery() {
    let (app, fake) = fixture();
    let t = target("old");
    bind(&app, &t);
    fake.targets.lock().unwrap().push(t.clone());
    {
        let db = app.db.lock().unwrap();
        db.execute("UPDATE tasks SET status='todo'", []).unwrap();
        db.execute("INSERT INTO dispatch_operations(id,task_id,workspace,target_json,prompt,created_at,state,had_binding) VALUES('old-op','t','w1',?1,'original prompt','now','unknown',1)",[serde_json::to_string(&t).unwrap()]).unwrap();
    }
    let batch = app.preview_session_cleanup().unwrap();
    assert_eq!(batch.items[0].state, "ready");
    assert_eq!(
        app.execute_session_cleanup(&batch.id).unwrap().items[0].state,
        "closed"
    );
    let db = app.db.lock().unwrap();
    let (owner, state, prompt): (String, String, String) = db
        .query_row(
            "SELECT task_id,state,prompt FROM dispatch_operations WHERE id='old-op'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert!(owner.starts_with("retired:cleanup:"));
    assert_eq!(state, "unknown");
    assert_eq!(prompt, "original prompt");
    assert!(crate::workflow::binding(&db, "t").unwrap().target.is_none());
    assert_eq!(crate::tasks::list(&db, "p").unwrap().len(), 1);
}
#[test]
fn active_writer_and_expired_preview_never_close() {
    let (app, fake) = fixture();
    let t = target("active");
    bind(&app, &t);
    fake.targets.lock().unwrap().push(t);
    app.db
        .lock()
        .unwrap()
        .execute("UPDATE tasks SET status='todo'", [])
        .unwrap();
    let activity = crate::session_activity::enter(&app, "t");
    let batch = app.preview_session_cleanup().unwrap();
    assert_eq!(batch.items[0].error, "session_cleanup.busy");
    drop(activity);
    let batch = app.preview_session_cleanup().unwrap();
    app.db
        .lock()
        .unwrap()
        .execute(
            "UPDATE session_cleanup_batches SET created_at=0 WHERE id=?1",
            [&batch.id],
        )
        .unwrap();
    assert_eq!(
        app.execute_session_cleanup(&batch.id).unwrap_err(),
        "cleanup.stale"
    );
    assert!(fake.closed.lock().unwrap().is_empty());
}
#[test]
fn automatic_cleanup_rechecks_deleted_ownership_at_close() {
    let (app, fake) = fixture();
    let t = target("late-rebind");
    crate::session_resources::record(&app.db.lock().unwrap(), "gone", &t, "deleted").unwrap();
    fake.targets.lock().unwrap().push(t.clone());
    let db = app.db.clone();
    *fake.before_close.lock().unwrap() = Some(Box::new(move || {
        let db = db.lock().unwrap();
        db.execute("UPDATE tasks SET status='todo'", []).unwrap();
        bind_on(&db, &t);
    }));
    crate::session_resources::drain_deleted(&app).unwrap();
    assert!(fake.closed.lock().unwrap().is_empty());
    assert!(app.binding("t").unwrap().target.is_some());
}

#[test]
fn rebinding_a_claimed_resource_revokes_deleted_card_cleanup() {
    let (app, fake) = fixture();
    let t = target("rebound");
    let id = {
        let db = app.db.lock().unwrap();
        crate::session_resources::record(&db, "gone", &t, "deleted").unwrap();
        let id = crate::session_resources::list(&db).unwrap()[0].id;
        assert!(crate::session_resources::claim_deleted(&db, id).unwrap());
        db.execute("UPDATE tasks SET status='todo'", []).unwrap();
        id
    };
    bind(&app, &t);
    fake.targets.lock().unwrap().push(t);
    assert_eq!(
        app.release_deleted_resource(id).unwrap_err(),
        "cleanup.stale"
    );
    crate::session_resources::drain_deleted(&app).unwrap();
    assert!(fake.closed.lock().unwrap().is_empty());
    assert_eq!(
        crate::session_resources::list(&app.db.lock().unwrap()).unwrap()[0].reason,
        "bound"
    );
}

#[test]
fn deleted_workers_compete_for_a_single_close() {
    let (app, fake) = fixture();
    let t = target("race");
    crate::session_resources::record(&app.db.lock().unwrap(), "gone", &t, "deleted").unwrap();
    fake.targets.lock().unwrap().push(t);
    let ready = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        for _ in 0..2 {
            scope.spawn(|| {
                ready.wait();
                crate::session_resources::drain_deleted(&app).unwrap();
            });
        }
    });
    assert_eq!(*fake.closed.lock().unwrap(), ["race"]);
}

#[test]
fn deleted_worker_retries_busy_but_preserves_failed_and_unknown_after_reopen() {
    for (uncertain, expected) in [(true, "unknown"), (false, "failed")] {
        let (app, fake) = fixture();
        let t = target("busy");
        let path = std::env::temp_dir().join(format!("cleanup-{}.db", uuid::Uuid::new_v4()));
        {
            let db = app.db.lock().unwrap();
            crate::session_resources::record(&db, "gone", &t, "deleted").unwrap();
            db.execute(
                "INSERT INTO lifecycle_operations(id,task_id,kind,state,target_json,created_at)
                 VALUES('op','gone','start','succeeded',?1,'then')",
                [serde_json::to_string(&t).unwrap()],
            )
            .unwrap();
        }
        fake.targets.lock().unwrap().push(t);
        let guard = crate::session_activity::enter(&app, "gone");
        crate::session_resources::drain_deleted(&app).unwrap();
        assert_eq!(
            crate::session_resources::list(&app.db.lock().unwrap()).unwrap()[0].state,
            "tracked"
        );
        assert!(fake.closed.lock().unwrap().is_empty());
        drop(guard);
        *fake.uncertain.lock().unwrap() = uncertain;
        *fake.reject_close.lock().unwrap() = !uncertain;
        *fake.retain.lock().unwrap() = true;
        crate::session_resources::drain_deleted(&app).unwrap();
        app.db
            .lock()
            .unwrap()
            .execute("VACUUM INTO ?1", [path.to_string_lossy().as_ref()])
            .unwrap();
        drop(app);
        let db = Connection::open(&path).unwrap();
        crate::db::init(&db).unwrap();
        crate::db::recover_interrupted(&db).unwrap();
        let reopened = Workflow {
            db: Arc::new(Mutex::new(db)),
            herdr: fake.clone(),
        };
        crate::session_resources::drain_deleted(&reopened).unwrap();
        let resources = crate::session_resources::list(&reopened.db.lock().unwrap()).unwrap();
        assert_eq!(resources[0].state, expected);
        assert_eq!(*fake.closed.lock().unwrap(), ["busy"]);
        drop(reopened);
        std::fs::remove_file(path).unwrap();
    }
}

#[test]
fn deleted_worker_bounds_the_full_cost_of_one_close() {
    use crate::db::read_cost_tests::{WorkMeter, assert_bounded};
    let measure = |unrelated| {
        let (app, fake) = fixture();
        let t = target("one");
        let work = {
            let db = app.db.lock().unwrap();
            crate::session_resources::record(&db, "gone", &t, "deleted").unwrap();
            for i in 0..unrelated {
                crate::session_resources::record(&db, "", &target(&format!("other{i}")), "history")
                    .unwrap();
            }
            WorkMeter::new(&db)
        };
        fake.targets.lock().unwrap().push(t);
        let cost = work.measure(|| crate::session_resources::drain_deleted(&app).unwrap());
        assert_eq!(*fake.closed.lock().unwrap(), ["one"]);
        cost
    };
    assert_bounded(measure(0), measure(1000));
}

#[test]
fn deleted_worker_skips_unrelated_resources_and_drains_sixteen_at_a_time() {
    let (app, fake) = fixture();
    use crate::db::read_cost_tests::{WorkMeter, assert_bounded};
    let work = WorkMeter::new(&app.db.lock().unwrap());
    let drain = || crate::session_resources::drain_deleted(&app).unwrap();
    let empty = work.measure(drain);
    {
        let db = app.db.lock().unwrap();
        for i in 0..300 {
            crate::session_resources::record(&db, "", &target(&format!("other{i}")), "history")
                .unwrap();
        }
    }
    assert_bounded(empty, work.measure(drain));
    for i in 0..17 {
        let t = target(&format!("deleted{i}"));
        crate::session_resources::record(&app.db.lock().unwrap(), "gone", &t, "deleted").unwrap();
        fake.targets.lock().unwrap().push(t);
    }
    drain();
    assert_eq!(
        *fake.closed.lock().unwrap(),
        (1..=16)
            .rev()
            .map(|i| format!("deleted{i}"))
            .collect::<Vec<_>>()
    );
    drain();
    drain();
    let closed = fake.closed.lock().unwrap();
    assert_eq!(closed.len(), 17);
    assert_eq!(closed[16], "deleted0");
    assert_eq!(
        crate::session_resources::list(&app.db.lock().unwrap())
            .unwrap()
            .len(),
        300
    );
}

#[test]
fn deleted_card_worker_does_not_close_discovered_or_reset_resources() {
    let (app, fake) = fixture();
    let t = target("delete-worker");
    bind(&app, &t);
    fake.targets.lock().unwrap().extend([t, target("orphan")]);
    app.preview_session_cleanup().unwrap();
    crate::tasks::delete(&mut app.db.lock().unwrap(), "t").unwrap();
    crate::session_resources::drain_deleted(&app).unwrap();
    crate::session_resources::drain_deleted(&app).unwrap();
    assert_eq!(*fake.closed.lock().unwrap(), ["delete-worker"]);
    assert_eq!(fake.targets.lock().unwrap().len(), 1);
}
#[test]
fn replaced_identity_and_disabled_machine_are_reported() {
    let (app, fake) = fixture();
    fake.targets.lock().unwrap().push(target("replaced"));
    app.db.lock().unwrap().execute("INSERT INTO machines(id,name,kind,session,disabled) VALUES('disabled','Disabled SSH','ssh','default',1)",[]).unwrap();
    let batch = app.preview_session_cleanup().unwrap();
    assert_eq!(batch.scopes[0].error, "machine.disabled");
    fake.targets.lock().unwrap()[0].process_id = "new-pid".into();
    let result = app.execute_session_cleanup(&batch.id).unwrap();
    assert_eq!(result.items[0].state, "skipped");
    assert!(fake.closed.lock().unwrap().is_empty());
}
#[test]
fn interrupted_batch_survives_real_sqlite_reopen_without_replaying_close() {
    let (mut app, fake) = fixture();
    fake.targets.lock().unwrap().push(target("reopen"));
    *fake.uncertain.lock().unwrap() = true;
    let path = std::env::temp_dir().join(format!("kanban-cleanup-{}.db", uuid::Uuid::new_v4()));
    app.db
        .lock()
        .unwrap()
        .execute("VACUUM INTO ?1", [path.to_string_lossy().as_ref()])
        .unwrap();
    app.db = Arc::new(Mutex::new(Connection::open(&path).unwrap()));
    crate::db::init(&app.db.lock().unwrap()).unwrap();
    let batch = app.preview_session_cleanup().unwrap();
    app.execute_session_cleanup(&batch.id).unwrap();
    drop(app);
    let db = Connection::open(&path).unwrap();
    crate::db::init(&db).unwrap();
    crate::db::recover_interrupted(&db).unwrap();
    let app = Workflow {
        db: Arc::new(Mutex::new(db)),
        herdr: fake.clone(),
    };
    assert_eq!(
        app.cleanup_result(&batch.id, true).unwrap().items[0].state,
        "closed"
    );
    assert_eq!(fake.closed.lock().unwrap().len(), 1);
    drop(app);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn kanban_pane_with_a_stale_workspace_terminal_locator_is_cleaned_and_locator_is_reset() {
    let (app, fake) = fixture();
    let t = target("ordinary-agent");
    fake.targets.lock().unwrap().push(t.clone());
    app.db.lock().unwrap().execute("INSERT INTO workspace_terminals VALUES('local','default','w1','terminal-operation','.',?1,'ready')",[serde_json::to_string(&t).unwrap()]).unwrap();
    let batch = app.preview_session_cleanup().unwrap();
    assert_eq!(
        app.execute_session_cleanup(&batch.id).unwrap().items[0].state,
        "closed"
    );
    let state: String = app
        .db
        .lock()
        .unwrap()
        .query_row("SELECT state FROM workspace_terminals", [], |r| r.get(0))
        .unwrap();
    assert_eq!(state, "failed");
}

#[test]
fn cleanup_claim_blocks_task_writes_until_result_is_verified() {
    let (app, fake) = fixture();
    let t = target("claim");
    bind(&app, &t);
    fake.targets.lock().unwrap().push(t);
    app.db
        .lock()
        .unwrap()
        .execute("UPDATE tasks SET status='todo'", [])
        .unwrap();
    assert!(crate::idle_cleanup::ensure_task_unclaimed(&app.db.lock().unwrap(), "t").is_ok());
    *fake.uncertain.lock().unwrap() = true;
    let batch = app.preview_session_cleanup().unwrap();
    app.execute_session_cleanup(&batch.id).unwrap();
    assert_eq!(
        crate::idle_cleanup::ensure_task_unclaimed(&app.db.lock().unwrap(), "t").unwrap_err(),
        "cleanup.pending"
    );
    app.cleanup_result(&batch.id, true).unwrap();
    assert!(crate::idle_cleanup::ensure_task_unclaimed(&app.db.lock().unwrap(), "t").is_ok());
}

#[test]
fn unknown_live_target_requires_explicit_verified_retry() {
    let (app, fake) = fixture();
    fake.targets.lock().unwrap().push(target("still-alive"));
    *fake.uncertain.lock().unwrap() = true;
    *fake.retain.lock().unwrap() = true;
    let batch = app.preview_session_cleanup().unwrap();
    app.execute_session_cleanup(&batch.id).unwrap();
    assert_eq!(
        app.cleanup_result(&batch.id, true).unwrap().items[0].state,
        "unknown"
    );
    assert_eq!(fake.closed.lock().unwrap().len(), 1);
    *fake.uncertain.lock().unwrap() = false;
    *fake.retain.lock().unwrap() = false;
    let result = app.retry_session_cleanup(&batch.id).unwrap();
    assert_eq!(result.items[0].state, "closed");
    assert_eq!(fake.closed.lock().unwrap().len(), 2);
    assert_eq!(
        result.items[0].warning,
        "session_cleanup.history_unavailable"
    );
}
#[test]
fn historical_idle_cleanup_unknown_is_not_permanent_protection() {
    let (app, fake) = fixture();
    let t = target("legacy-cleanup");
    fake.targets.lock().unwrap().push(t.clone());
    let c = serde_json::json!({"pane":{"target":t,"tab_id":"tab","cwd":"."},"owner":null});
    {
        let db = app.db.lock().unwrap();
        db.execute("INSERT INTO idle_cleanup_batches VALUES('legacy','p','local','default','w1','done','now')",[]).unwrap();
        db.execute(
            "INSERT INTO idle_cleanup_items VALUES('legacy',0,?1,'unknown','lost')",
            [c.to_string()],
        )
        .unwrap();
    }
    let batch = app.preview_session_cleanup().unwrap();
    assert_eq!(batch.items[0].state, "ready");
    assert_eq!(
        app.execute_session_cleanup(&batch.id).unwrap().items[0].state,
        "closed"
    );
    let db = app.db.lock().unwrap();
    assert!(crate::idle_cleanup::ensure_unclaimed(&db, &t, None).is_ok());
    let state: String = db
        .query_row(
            "SELECT state FROM idle_cleanup_items WHERE batch_id='legacy'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(state, "unknown");
}

#[test]
fn absent_old_resource_never_detaches_a_replacement_binding() {
    let (app, fake) = fixture();
    let old = target("reused-pane");
    let mut new = old.clone();
    new.terminal_id = "new-terminal".into();
    new.process_id = "new-process".into();
    bind(&app, &new);
    fake.targets.lock().unwrap().push(new.clone());
    let id = {
        let db = app.db.lock().unwrap();
        db.execute("UPDATE tasks SET status='done'", []).unwrap();
        crate::session_resources::record(&db, "old-card", &old, "history").unwrap();
        crate::session_resources::list(&db)
            .unwrap()
            .into_iter()
            .find(|r| r.target == old)
            .unwrap()
            .id
    };
    let batch = app.preview_session_resource(id).unwrap();
    let result = app.execute_session_cleanup(&batch.id).unwrap();
    assert_eq!(result.items[0].state, "absent");
    assert_eq!(app.binding("t").unwrap().target, Some(new));
    assert!(fake.closed.lock().unwrap().is_empty());
    assert_eq!(
        crate::task_reset::epoch(&app.db.lock().unwrap(), "t").unwrap(),
        0
    );
}
#[test]
fn changed_agent_releases_old_unknown_claim_for_a_new_preview() {
    let (app, fake) = fixture();
    fake.targets.lock().unwrap().push(target("replace-unknown"));
    *fake.uncertain.lock().unwrap() = true;
    *fake.retain.lock().unwrap() = true;
    let batch = app.preview_session_cleanup().unwrap();
    app.execute_session_cleanup(&batch.id).unwrap();
    fake.targets.lock().unwrap()[0].process_id = "replacement".into();
    assert_eq!(
        app.cleanup_result(&batch.id, true).unwrap().items[0].state,
        "skipped"
    );
    let next = app.preview_session_cleanup().unwrap();
    assert_eq!(next.items[0].state, "ready");
    assert_eq!(fake.closed.lock().unwrap().len(), 1);
}
#[test]
fn late_verification_error_does_not_revert_confirmed_release() {
    let (app, fake) = fixture();
    let app = Arc::new(app);
    fake.targets.lock().unwrap().push(target("late-error"));
    *fake.uncertain.lock().unwrap() = true;
    let batch = app.preview_session_cleanup().unwrap();
    app.execute_session_cleanup(&batch.id).unwrap();
    let gates = Arc::new((std::sync::Barrier::new(2), std::sync::Barrier::new(2)));
    *fake.verify_block.lock().unwrap() = Some(gates.clone());
    let worker = app.clone();
    let id = batch.id.clone();
    let late = std::thread::spawn(move || worker.cleanup_result(&id, true));
    gates.0.wait();
    assert_eq!(
        app.cleanup_result(&batch.id, true).unwrap().items[0].state,
        "closed"
    );
    gates.1.wait();
    assert_eq!(late.join().unwrap().unwrap().items[0].state, "closed");
}
#[test]
fn late_creation_retains_the_original_execution_epoch_after_deletion() {
    let (app, _) = fixture();
    let t = target("late-create");
    let mut db = app.db.lock().unwrap();
    db.execute("UPDATE tasks SET execution_epoch=3", [])
        .unwrap();
    db.execute("INSERT INTO lifecycle_operations(id,task_id,kind,state,created_at) VALUES('launch','t','start','pending','now')",[]).unwrap();
    crate::tasks::delete(&mut db, "t").unwrap();
    crate::session_resources::record_created(&db, "t", "launch", &t).unwrap();
    let (epoch, reason): (i64, String) = db
        .query_row("SELECT epoch,reason FROM session_resources", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!(epoch, 3);
    assert_eq!(reason, "deleted");
}

#[test]
fn closing_a_new_agent_does_not_erase_old_process_evidence_in_the_same_terminal(){
 let (app,fake)=fixture();let old=target("restarted");let mut current=old.clone();current.process_id="new-process".into();fake.targets.lock().unwrap().push(current.clone());
 let old_runtime=Runtime{target:old.clone(),processes:vec![crate::runtime_processes::Process{pid:99,birth:1}],receipt_ids:vec![]};
 {let db=app.db.lock().unwrap();crate::session_resources::record(&db,"retired-task",&old,"history").unwrap();crate::session_resources::save_runtime(&db,&old_runtime).unwrap();}
 let batch=app.preview_session_cleanup().unwrap();assert_eq!(app.execute_session_cleanup(&batch.id).unwrap().items[0].state,"closed");
 let db=app.db.lock().unwrap();let (state,json):(String,String)=db.query_row("SELECT state,runtime_json FROM session_resources WHERE process_id=?1",[&old.process_id],|r|Ok((r.get(0)?,r.get(1)?))).unwrap();
 assert_ne!(state,"closed");let retained:Runtime=serde_json::from_str(&json).unwrap();assert_eq!(retained.target,old);assert_eq!(retained.processes[0].pid,99);
}

#[test]
fn an_old_instance_without_evidence_does_not_borrow_its_successors_receipt() {
    let (app, fake) = fixture();
    let old = target("reused");
    let mut current = old.clone();
    current.process_id = "successor".into();
    fake.targets.lock().unwrap().push(current);
    { let db = app.db.lock().unwrap(); crate::session_resources::record(&db, "retired-task", &old, "history").unwrap(); }
    let batch = app.preview_session_cleanup().unwrap();
    assert_eq!(app.execute_session_cleanup(&batch.id).unwrap().items[0].state, "closed");
    let id: i64 = { let db = app.db.lock().unwrap();
        let (id,state,json): (i64,String,Option<String>) = db.query_row("SELECT id,state,runtime_json FROM session_resources WHERE process_id=?1", [&old.process_id], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).unwrap();
        assert_ne!(state,"closed"); assert!(json.is_none()); id
    };
    let preview = app.preview_session_resource(id).unwrap();
    assert_eq!(app.execute_session_cleanup(&preview.id).unwrap().items[0].state,"absent");
}
