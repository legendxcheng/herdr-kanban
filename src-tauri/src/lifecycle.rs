//! Durable task lifecycle. External calls never hold the SQLite mutex.
use crate::workflow::{Target, Workflow, binding, pane_owner};
use rusqlite::{Connection, OptionalExtension, params};
#[path = "pane_allocation.rs"]
pub(crate) mod pane_allocation;
#[path = "task_archive.rs"]
mod task_archive;

#[cfg(all(test, windows))]
#[path = "delete_cli_tests.rs"]
mod delete_cli_tests;

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Flow {
    #[serde(default)]
    pub can_repair_resume: bool,
    #[serde(default)]
    pub can_continue_first_prompt: bool,
    pub session_id: Option<String>,
    pub operation_id: Option<String>,
    pub kind: Option<String>,
    pub state: Option<String>,
    pub error: String,
    pub pane_id: Option<String>,
    pub stage: Option<String>,
    pub requested_status: Option<String>,
}

#[cfg(test)]
#[path = "lifecycle_tests/mod.rs"]
mod tests;

#[derive(Default, Debug, serde::Serialize)]
pub struct Outcome {
    pub warning: Option<String>,
}
fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
fn now() -> String {
    chrono::Utc::now().to_rfc3339()
}

pub fn ensure_idle(db: &Connection, task: &str, own: Option<&str>) -> Result<(), String> {
    crate::tasks::ensure_active(db, task)?;
    crate::idle_cleanup::ensure_task_unclaimed(db, task)?;
    let active: Option<String> = db.query_row(
        "SELECT id FROM lifecycle_operations WHERE task_id=?1 AND state IN ('pending','unknown')",
        [task], |r| r.get(0)).optional().map_err(err)?;
    if active.as_deref().is_some_and(|id| Some(id) != own) {
        return Err("flow.verify_required".into());
    }
    Ok(())
}

pub(crate) fn ensure_operation(db: &Connection, task: &str, id: &str) -> Result<(), String> {
    ensure_idle(db, task, Some(id))?;
    let active: bool = db.query_row("SELECT EXISTS(SELECT 1 FROM lifecycle_operations WHERE id=?1 AND task_id=?2 AND state IN ('pending','unknown'))",params![id,task],|r|r.get(0)).map_err(err)?;
    if !active {
        return Err("dispatch.operation_conflict".into());
    }
    Ok(())
}
pub fn view(db: &Connection, task: &str) -> Result<Flow, String> {
    let session_id = db
        .query_row(
            "SELECT agent_session_id FROM task_sessions WHERE task_id=?1",
            [task],
            |r| r.get(0),
        )
        .optional()
        .map_err(err)?;
    let mut flow = Flow {
        can_repair_resume: repairable_resume(db, task)?.is_some(),
        can_continue_first_prompt: false,
        session_id,
        operation_id: None,
        kind: None,
        state: None,
        error: String::new(),
        pane_id: None,
        stage: None,
        requested_status: None,
    };
    let op: Option<(String,String,String,String,Option<String>)> = db.query_row(
        "SELECT id,kind,state,error,target_json FROM lifecycle_operations WHERE task_id=?1 ORDER BY rowid DESC LIMIT 1",
        [task], |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?))).optional().map_err(err)?;
    if let Some((id, kind, state, error, json)) = op {
        flow.can_continue_first_prompt = crate::first_prompt::unsent(db, task, &id)?.is_some();
        flow.stage = db
            .query_row(
                "SELECT stage FROM start_requests WHERE operation_id=?1",
                [&id],
                |r| r.get(0),
            )
            .optional()
            .map_err(err)?;
        if flow.stage.is_some() && state == "succeeded" {
            flow.stage = Some("ready".into());
        }
        if flow.stage.is_some() && matches!(state.as_str(), "pending" | "unknown") {
            flow.requested_status = Some("in_progress".into());
        }
        flow.operation_id = Some(id);
        flow.kind = Some(kind);
        flow.state = Some(state);
        flow.error = error;
        flow.pane_id = json
            .map(|s| serde_json::from_str::<Target>(&s))
            .transpose()
            .map_err(err)?
            .map(|t| t.pane_id);
    }
    Ok(flow)
}

/// Only an interrupted resume without a prompt write may be resolved by attachment.
/// Legacy starts have no request snapshot; their saved session and prior dispatch
/// distinguish them from a first launch. This query is shared by projection and repair.
pub(crate) fn repairable_resume(db: &Connection, task: &str) -> Result<Option<String>, String> {
    db.query_row(
        "SELECT o.id FROM lifecycle_operations o JOIN tasks t ON t.id=o.task_id
         LEFT JOIN start_requests r ON r.operation_id=o.id
         WHERE o.task_id=?1 AND o.rowid=(SELECT MAX(rowid) FROM lifecycle_operations WHERE task_id=?1)
         AND o.kind='start' AND o.state IN ('unknown','failed')
         AND ((r.operation_id IS NOT NULL AND r.needs_prompt=0)
              OR (r.operation_id IS NULL AND t.dispatched_at IS NOT NULL
                  AND EXISTS(SELECT 1 FROM task_sessions WHERE task_id=?1)))
         AND NOT EXISTS(SELECT 1 FROM dispatch_operations WHERE task_id=?1 AND state IN ('pending','unknown'))
         AND NOT EXISTS(SELECT 1 FROM dispatch_operations WHERE id=o.id || ':dispatch')
         AND NOT EXISTS(SELECT 1 FROM startup_prompt_operations WHERE operation_id=o.id)",
        [task], |r| r.get(0),
    ).optional().map_err(err)
}

pub(crate) fn begin_flow_in(
    db: &Connection,
    task: &str,
    id: &str,
    kind: &str,
) -> Result<bool, String> {
    if uuid::Uuid::parse_str(id).is_err() {
        return Err("dispatch.operation_required".into());
    }
    crate::tasks::ensure_active(db, task)?;
    let old: Option<(String, String, String)> = db
        .query_row(
            "SELECT task_id,kind,state FROM lifecycle_operations WHERE id=?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(err)?;
    if let Some((owner, old_kind, state)) = old {
        if owner != task || old_kind != kind {
            return Err("dispatch.operation_conflict".into());
        }
        return if state == "succeeded" {
            Ok(false)
        } else {
            Err("flow.verify_required".into())
        };
    }
    // A close interrupted by process death can be retried after rechecking the exact pane.
    if kind == "complete" {
        db.execute("UPDATE lifecycle_operations SET state='failed' WHERE task_id=?1 AND kind='complete' AND state='unknown'",[task]).map_err(err)?;
    }
    ensure_idle(db, task, None)?;
    if binding(db, task)?.operation.is_some() {
        return Err("dispatch.verify_required".into());
    }
    db.execute("INSERT INTO lifecycle_operations(id,task_id,kind,state,created_at) VALUES (?1,?2,?3,'pending',?4)",params![id,task,kind,now()]).map_err(err)?;
    if kind == "start" {
        db.execute("INSERT OR IGNORE INTO task_working_directories(task_id,cwd) SELECT t.id,COALESCE(s.cwd,p.root_path) FROM tasks t JOIN projects p ON p.id=t.project_id LEFT JOIN task_sessions s ON s.task_id=t.id WHERE t.id=?1",[task]).map_err(err)?;
    }
    Ok(true)
}

impl Workflow {
    fn with_operation<T>(
        &self,
        task: &str,
        op: &str,
        write: impl FnOnce(&Connection) -> Result<T, String>,
    ) -> Result<T, String> {
        let db = self.db.lock().map_err(err)?;
        ensure_operation(&db, task, op)?;
        write(&db)
    }
    fn check_flow(&self, task: &str, op: &str) -> Result<(), String> {
        self.check_running()?;
        let db = self.db.lock().map_err(err)?;
        crate::machines::ensure_enabled(&db, self.herdr.machine_id())?;
        ensure_operation(&db, task, op)
    }
    fn project_context(&self, task: &str) -> Result<(String, String, String), String> {
        let db = self.db.lock().map_err(err)?;
        let workspace = crate::projects::task_identity_on(
            &db,
            task,
            self.herdr.machine_id(),
            self.herdr.session(),
        )?;
        db.query_row(
            "SELECT COALESCE(s.cwd,d.cwd,p.root_path),t.status FROM tasks t JOIN projects p ON p.id=t.project_id LEFT JOIN task_sessions s ON s.task_id=t.id LEFT JOIN task_working_directories d ON d.task_id=t.id WHERE t.id=?1",
            [task], |r|Ok((workspace,r.get(0)?,r.get(1)?))).map_err(err)
    }
    fn begin_flow(&self, task: &str, id: &str, kind: &str) -> Result<bool, String> {
        let mut db = self.db.lock().map_err(err)?;
        let tx = db.transaction().map_err(err)?;
        let started = begin_flow_in(&tx, task, id, kind)?;
        tx.commit().map_err(err)?;
        Ok(started)
    }
    pub(crate) fn end_flow(&self, id: &str, state: &str, error: &str) -> Result<(), String> {
        self.db
            .lock()
            .map_err(err)?
            .execute(
                "UPDATE lifecycle_operations SET state=?2,error=?3 WHERE id=?1
                 AND EXISTS(SELECT 1 FROM tasks WHERE id=lifecycle_operations.task_id)
                 AND NOT EXISTS(SELECT 1 FROM lifecycle_operations newer
                     WHERE newer.task_id=lifecycle_operations.task_id AND newer.rowid>lifecycle_operations.rowid)",
                params![id, state, error],
            )
            .map_err(err)?;
        Ok(())
    }
    /// A known pre-external failure must not freeze an unused working directory for a retry.
    pub(crate) fn fail_unstarted(&self, task: &str, op: &str, error: &str) -> Result<(), String> {
        let mut db = self.db.lock().map_err(err)?;
        let tx = db.transaction().map_err(err)?;
        crate::tasks::ensure_active(&tx, task)?;
        let updated = tx.execute("UPDATE lifecycle_operations SET state='failed',error=?3 WHERE id=?1 AND task_id=?2 AND state='pending'",
            params![op, task, error]).map_err(err)?;
        if updated != 1 {
            return Err("dispatch.operation_conflict".into());
        }
        tx.execute("DELETE FROM task_working_directories WHERE task_id=?1 AND NOT EXISTS(SELECT 1 FROM task_bindings WHERE task_id=?1) AND NOT EXISTS(SELECT 1 FROM task_sessions WHERE task_id=?1)", [task]).map_err(err)?;
        tx.commit().map_err(err)
    }
    /// A server rejection never launched our Agent. Release only this operation's
    /// reservation, without closing the pane or replaying any prompt/session.
    fn release_rejected_start(&self, task: &str, op: &str, error: &str, check_cancelled: &dyn Fn() -> Result<(), String>) -> Result<(), String> {
        if !crate::herdr::agent_start_rejected_busy(error) {
            return Err("dispatch.operation_conflict".into());
        }
        let mut db = self.db.lock().map_err(err)?;
        let tx = db.transaction().map_err(err)?;
        check_cancelled()?;
        crate::machines::ensure_enabled(&tx, self.herdr.machine_id())?;
        ensure_operation(&tx, task, op)?;
        let releasable: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM lifecycle_operations o JOIN task_bindings b ON b.task_id=o.task_id
             WHERE o.id=?1 AND o.task_id=?2 AND o.kind='start' AND b.state='reserved'
             AND b.target_json=o.target_json AND (o.state='pending' OR (o.state='unknown' AND o.error=?3))
             AND NOT EXISTS(SELECT 1 FROM dispatch_operations d WHERE d.id=?4 OR (d.task_id=?2 AND d.state IN ('pending','unknown'))))",
            params![op, task, error, format!("{op}:dispatch")], |r| r.get(0),
        ).map_err(err)?;
        if !releasable {
            return Err("dispatch.operation_conflict".into());
        }
        tx.execute("DELETE FROM task_bindings WHERE task_id=?1", [task])
            .map_err(err)?;
        tx.execute(
            "UPDATE pane_allocations SET resolved=1 WHERE operation_id=?1",
            [op],
        )
        .map_err(err)?;
        tx.execute("UPDATE lifecycle_operations SET state='failed',error=?2,evidence='Agent start explicitly rejected; no dispatch attempted; pane preserved' WHERE id=?1", params![op, error]).map_err(err)?;
        tx.execute("DELETE FROM task_working_directories WHERE task_id=?1 AND NOT EXISTS(SELECT 1 FROM task_sessions WHERE task_id=?1)", [task]).map_err(err)?;
        check_cancelled()?;
        tx.commit().map_err(err)
    }
    pub(crate) fn reserve_target(&self, task: &str, op: &str, target: &Target) -> Result<(), String> {
        crate::session_resources::record_created(&*self.db.lock().map_err(err)?,task,op,target)?;
        let mut db = self.db.lock().map_err(err)?;
        let tx = db.transaction().map_err(err)?;
        ensure_operation(&tx, task, op)?;
        crate::workflow::ensure_project_target(&tx, task, target, self.herdr.session())?;
        if pane_owner(&tx, target)?.is_some_and(|owner| owner != task) {
            return Err("binding.occupied".into());
        }
        let json = serde_json::to_string(target).map_err(err)?;
        tx.execute("INSERT INTO task_bindings(task_id,session,pane_id,target_json,state,machine_id) VALUES (?1,?2,?3,?4,'reserved',COALESCE(json_extract(?4,'$.machine_id'),'local')) ON CONFLICT(task_id) DO UPDATE SET machine_id=excluded.machine_id,session=excluded.session,pane_id=excluded.pane_id,target_json=excluded.target_json,state='reserved'", params![task,target.session,target.pane_id,json]).map_err(err)?;
        tx.execute(
            "UPDATE lifecycle_operations SET target_json=?2 WHERE id=?1",
            params![op, json],
        )
        .map_err(err)?;
        // The binding now owns this known pane; only unbound/unknown creation needs quarantine.
        tx.execute(
            "UPDATE pane_allocations SET resolved=1 WHERE operation_id=?1",
            [op],
        )
        .map_err(err)?;
        tx.commit().map_err(err)
    }
    pub(crate) fn save_session(
        &self,
        task: &str,
        op: &str,
        target: &Target,
        cwd: &str,
        expected: Option<&str>,
    ) -> Result<Option<String>, String> {
        self.check_running()?;
        ensure_operation(&*self.db.lock().map_err(err)?, task, op)?;
        let id = self.herdr.session_id(target)?;
        if expected.is_some() && id.as_deref() != expected {
            return Err("flow.session_mismatch".into());
        }
        if let Some(ref id) = id {
            if uuid::Uuid::parse_str(id).is_err() {
                return Err("flow.session_invalid".into());
            }
            let db = self.db.lock().map_err(err)?;
            self.check_running()?;
            ensure_operation(&db, task, op)?;
            db.execute("INSERT INTO task_sessions(task_id,agent_session_id,cwd,updated_at) VALUES (?1,?2,?3,?4) ON CONFLICT(task_id) DO UPDATE SET agent_session_id=excluded.agent_session_id,cwd=excluded.cwd,updated_at=excluded.updated_at",params![task,id,cwd,now()]).map_err(err)?;
        }
        Ok(id)
    }
    /// Persist a session ID this app chose (Claude), after identity checks.
    pub(crate) fn save_known_session(
        &self,
        task: &str,
        op: &str,
        cwd: &str,
        id: &str,
    ) -> Result<(), String> {
        uuid::Uuid::parse_str(id).map_err(|_| "flow.session_invalid")?;
        self.check_running()?;
        let db = self.db.lock().map_err(err)?;
        ensure_operation(&db, task, op)?;
        db.execute("INSERT INTO task_sessions(task_id,agent_session_id,cwd,updated_at) VALUES (?1,?2,?3,?4) ON CONFLICT(task_id) DO UPDATE SET agent_session_id=excluded.agent_session_id,cwd=excluded.cwd,updated_at=excluded.updated_at",params![task,id,cwd,now()]).map_err(err)?;
        Ok(())
    }
    pub(crate) fn activate(&self, task: &str, op: &str, target: &Target) -> Result<(), String> {
        let mut db = self.db.lock().map_err(err)?;
        let tx = db.transaction().map_err(err)?;
        self.check_running()?;
        ensure_operation(&tx, task, op)?;
        crate::first_prompt::check_pending(&tx, task, op, crate::task_reset::epoch(&tx, task)?)?;
        tx.execute(
            "UPDATE task_bindings SET state='valid',target_json=?2 WHERE task_id=?1",
            params![task, serde_json::to_string(target).map_err(err)?],
        )
        .map_err(err)?;
        tx.execute(
            "UPDATE tasks SET status='in_progress',completed_at=NULL,updated_at=?2 WHERE id=?1",
            params![task, now()],
        )
        .map_err(err)?;
        tx.execute(
            "UPDATE lifecycle_operations SET state='succeeded',error='' WHERE id=?1",
            [op],
        )
        .map_err(err)?;
        tx.commit().map_err(err)
    }
    #[cfg(test)]
    pub fn start_task(&self, task: &str, prompt: &str, op: &str) -> Result<Outcome, String> {
        if !self.begin_flow(task, op, "start")? {
            return Ok(Outcome::default());
        }
        self.run_start(task, prompt, op, None, &|_| Ok(()))
    }
    pub(crate) fn run_start(
        &self,
        task: &str,
        prompt: &str,
        op: &str,
        context: Option<(String, String)>,
        progress: &dyn Fn(&str) -> Result<(), String>,
    ) -> Result<Outcome, String> {
        let _activity = crate::session_activity::enter(self,task);
        let mut touched = false;
        let mut start_rejected = false;
        let result: Result<Outcome, String> = (|| {
            self.check_flow(task, op)?;
            let (workspace, cwd) = match context {
                Some(context) => context,
                None => {
                    let (workspace, cwd, _) = self.project_context(task)?;
                    (workspace, cwd)
                }
            };
            progress("preparing_window")?;
            let kind = crate::codex_settings::task_kind(&*self.db.lock().map_err(err)?, task)?;
            let b = self.binding(task)?;
            let saved = view(&*self.db.lock().map_err(err)?, task)?.session_id;
            // A retained task pane (e.g. completion without a session ID) still owns its conversation.
            if let Some(target) = b.target {
                if self.herdr.pane_exists(&target)? {
                    let live = self.herdr.validate(&workspace, &target)?;
                    if live.kind() != Some(kind) {
                        return Err("flow.agent_required".into());
                    }
                    if kind == crate::workflow::AgentKind::Claude {
                        // The pane's conversation UUID is the task's stored one.
                        self.save_known_session(task, op, &cwd, saved.as_deref().ok_or("flow.session_missing")?)?;
                    } else {
                        self.save_session(task, op, &live, &cwd, None)?;
                    }
                    self.activate(task, op, &live)?;
                    return Ok(Outcome::default());
                }
                if saved.is_none() {
                    return Err("flow.session_missing".into());
                }
                self.with_operation(task, op, |db| {
                    db.execute("DELETE FROM task_bindings WHERE task_id=?1", [task])
                        .map_err(err)
                })?;
            } else if b.state == "repair" && saved.is_none() {
                return Err("binding.repair_required".into());
            }
            if saved.is_none() && prompt.trim().is_empty() {
                return Err("dispatch.empty".into());
            }
            let settings = crate::codex_settings::freeze(&*self.db.lock().map_err(err)?, task, op)?;
            settings.validate_for(kind)?;
            // SSH helpers and Herdr's panes can resolve different Codex environments.
            // Let Herdr launch remote tasks with the frozen arguments even when the
            // helper cannot run `codex debug models`; keep the local preflight.
            if kind == crate::workflow::AgentKind::Codex
                && settings.explicit()
                && self.herdr.machine_id() == crate::machines::LOCAL_ID
            {
                progress("checking_model")?;
                self.herdr.codex_catalog(&cwd)?.validate(&settings)?;
                self.check_flow(task, op)?;
            }
            let allocation_lock = pane_allocation::workspace_lock(
                self.herdr.machine_id(),
                self.herdr.session(),
                &workspace,
            )?;
            let allocation_guard = allocation_lock.lock().map_err(err)?;
            self.check_flow(task, op)?;
            // Always create a fresh pane; an old shell can still own a paused command.
            // Retain the inventory/receipt journal for uncertain creation outcomes.
            self.record_allocation_intent(task, op, &workspace)?;
            touched = true;
            let target = self.herdr.create_pane(
                &workspace,
                &cwd,
                &format!("kanban-{op}"),
                &|| self.check_flow(task, op),
            )?;
            self.record_allocation_target(task, op, &target)?;
            self.reserve_target(task, op, &target)?;
            drop(allocation_guard);
            touched = true;
            progress("starting_agent")?;
            self.check_flow(task, op)?;
            // The argv launcher is Codex-specific; Claude always starts in the pane
            // and receives its first prompt through the normal dispatch path.
            if saved.is_none() && kind == crate::workflow::AgentKind::Codex {
                return self.start_with_prompt(task, op, &target, &cwd, prompt, &settings, progress);
            }
            let new_session = if saved.is_none() && kind == crate::workflow::AgentKind::Claude {
                Some(uuid::Uuid::new_v4().to_string())
            } else {
                None
            };
            let live = self
                .herdr
                .prepare_agent(
                    kind,
                    &target,
                    &cwd,
                    saved.as_deref(),
                    new_session.as_deref(),
                    &format!("kb-{}", &op.replace('-', "")[..24]),
                    &settings,
                    &|| self.check_flow(task, op),
                )
                .map_err(|error| {
                    start_rejected = crate::herdr::agent_start_rejected_busy(&error);
                    error
                })?;
            self.reserve_target(task, op, &live)?;
            if kind == crate::workflow::AgentKind::Claude {
                // Claude's id is pinned by this app, not reported by the CLI.
                let known = new_session.as_deref().or(saved.as_deref()).ok_or("flow.session_missing")?;
                self.save_known_session(task, op, &cwd, known)?;
            } else {
                self.save_session(task, op, &live, &cwd, saved.as_deref())?;
            }
            self.with_operation(task, op, |db| {
                db.execute(
                    "UPDATE task_bindings SET state='valid' WHERE task_id=?1",
                    [task],
                )
                .map_err(err)
            })?;
            if saved.is_none() {
                progress("waiting_first_prompt")?;
                self.dispatch_inner(
                    task,
                    &live.pane_id,
                    prompt,
                    &format!("{op}:dispatch"),
                    Some(op),
                )?;
                // Codex may report its ID only after the first prompt; Claude's is
                // already pinned above.
                if kind == crate::workflow::AgentKind::Codex {
                    let _ = self.save_session(task, op, &live, &cwd, None);
                }
            }
            self.activate(task, op, &live)?;
            Ok(Outcome::default())
        })();
        if let Err(ref e) = result {
            if e.starts_with("startup.not_launched:") {
                self.fail_startup_not_launched(task,op,e,&||self.check_running())?;
            } else if start_rejected {
                self.release_rejected_start(task, op, e, &|| Ok(()))?;
            } else if touched {
                self.end_flow(op, "unknown", e)?;
            } else {
                self.fail_unstarted(task, op, e)?;
            }
        }
        result
    }
    pub fn complete_task(&self, task: &str, op: &str) -> Result<Outcome, String> {
        self.project_context(task)?;
        if !self.begin_flow(task, op, "complete")? {
            return Ok(Outcome::default());
        }
        self.complete_started(task, op, false)
    }
    fn complete_started(&self, task: &str, op: &str, archive: bool) -> Result<Outcome, String> {
        let _activity = crate::session_activity::enter(self,task);
        // Completion is a business decision, independent from external cleanup success.
        self.with_operation(task, op, |db| {
            db.execute("UPDATE tasks SET status='done',completed_at=CASE WHEN status='done' THEN completed_at ELSE ?2 END,updated_at=?2 WHERE id=?1", params![task, now()]).map_err(err)
        })?;
        let mut close_attempted = false;
        let result = (|| {
            let (workspace, cwd, _) = self.project_context(task)?;
            if let Some(target) = self.binding(task)?.target {
                self.reserve_target(task, op, &target)?;
                if self.herdr.pane_exists(&target)? {
                    let live = self.herdr.validate(&workspace, &target)?;
                    let kind = crate::codex_settings::task_kind(&*self.db.lock().map_err(err)?, task)?;
                    if live.kind() != Some(kind) {
                        return Err("flow.agent_required".into());
                    }
                    // Refresh from this exact live occupant; an old saved ID is not sufficient.
                    // Claude's ID is pinned by this app and cannot be re-observed.
                    if kind == crate::workflow::AgentKind::Claude {
                        let stored: bool = self.db.lock().map_err(err)?.query_row(
                            "SELECT EXISTS(SELECT 1 FROM task_sessions WHERE task_id=?1)",
                            [task], |r| r.get(0)).map_err(err)?;
                        if !stored { return Err("flow.session_missing".into()); }
                    } else {
                        self.save_session(task, op, &live, &cwd, None)?
                            .ok_or("flow.session_missing")?;
                    }
                    let runtime=self.herdr.capture_runtime(&live)?;
                    crate::session_resources::save_runtime(&*self.db.lock().map_err(err)?,&runtime)?;
                    close_attempted = true;
                    self.check_flow(task, op)?;
                    self.herdr.close_runtime(&runtime, &|| self.check_flow(task, op)).map_err(|e|e.message)?;
                    let mut released=false;
                    for _ in 0..20 {
                        if self.herdr.runtime_absent(&runtime)? {released=true;break;}
                        std::thread::sleep(std::time::Duration::from_millis(100));
                    }
                    if !released {return Err("flow.close_pending".into());}
                    crate::session_resources::released(&*self.db.lock().map_err(err)?,&live)?;
                }
            }
            // Keep the lifecycle claim until binding release and optional archive
            // commit together; no restart may enter between close and archive.
            let mut db = self.db.lock().map_err(err)?;
            let tx = db.transaction().map_err(err)?;
            ensure_operation(&tx, task, op)?;
            tx.execute("DELETE FROM task_bindings WHERE task_id=?1", [task]).map_err(err)?;
            tx.execute("UPDATE lifecycle_operations SET state='succeeded',error='' WHERE id=?1", [op]).map_err(err)?;
            if archive {
                crate::tasks::archive_in_transaction(&tx, task)?;
            }
            tx.commit().map_err(err)?;
            Ok::<_, String>(())
        })();
        match result {
            Ok(()) => {
                Ok(Outcome::default())
            }
            Err(error) => {
                // Keep ownership, but allow a deliberate cleanup retry or reconnect to this task.
                self.with_operation(task, op, |db| {
                    db.execute(
                        "UPDATE task_bindings SET state='valid' WHERE task_id=?1",
                        [task],
                    )
                    .map_err(err)
                })?;
                self.end_flow(
                    op,
                    if close_attempted { "unknown" } else { "failed" },
                    &error,
                )?;
                Ok(Outcome {
                    warning: Some(error),
                })
            }
        }
    }
    /// Reconcile without sending, starting or closing anything. Explicitly rejected starts
    /// may release their reservation; uncertain launches still require pane/dispatch evidence.
    pub fn recover_lifecycle(&self, task: &str, op: &str) -> Result<(), String> {
        let gate = crate::task_recovery::gate(self, task)?;
        let _guard = gate.lock().map_err(err)?;
        self.recover_lifecycle_locked(task, op, &|| Ok(()))
    }
    pub(crate) fn recover_lifecycle_locked(&self, task: &str, op: &str, check_cancelled: &dyn Fn() -> Result<(), String>) -> Result<(), String> {
        check_cancelled()?;
        let (workspace, _, _) = self.project_context(task)?;
        let flow = view(&*self.db.lock().map_err(err)?, task)?;
        if flow.operation_id.as_deref() != Some(op) || flow.state.as_deref() != Some("unknown") {
            return Err("dispatch.operation_conflict".into());
        }
        if flow.kind.as_deref() == Some("complete") {
            return Err("flow.retry_cleanup".into());
        }
        if self.has_startup_prompt(op)? && self.binding(task)?.operation.is_some() {
            return match self.reconcile_startup_prompt(task, op, check_cancelled) {
                Err(error) if error.starts_with("startup.not_launched:") => self.fail_startup_not_launched(task,op,&error,check_cancelled),
                result => result,
            };
        }
        let b = self.binding(task)?;
        if let Some(dispatch) = b.operation.as_ref() {
            if dispatch.id != format!("{op}:dispatch") || dispatch.state != "unknown" {
                return Err("dispatch.operation_conflict".into());
            }
            return self.confirm_received_dispatch(dispatch, check_cancelled);
        }
        if flow.kind.as_deref() == Some("start")
            && crate::herdr::agent_start_rejected_busy(&flow.error)
        {
            check_cancelled()?;
            return self.release_rejected_start(task, op, &flow.error, check_cancelled);
        }
        let sent: bool = self
            .db
            .lock()
            .map_err(err)?
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM dispatch_operations WHERE id=?1 AND state='sent')",
                [format!("{op}:dispatch")],
                |r| r.get(0),
            )
            .map_err(err)?;
        if sent {
            return self.restore_confirmed_start(task, op, check_cancelled);
        }
        let prior: bool = self
            .db
            .lock()
            .map_err(err)?
            .query_row(
                "SELECT dispatched_at IS NOT NULL FROM tasks WHERE id=?1",
                [task],
                |r| r.get(0),
            )
            .map_err(err)?;
        if prior {
            if let (Some(expected), Some(old)) = (flow.session_id, b.target.as_ref()) {
                if let Some(live) = self.herdr.targets(&workspace)?.into_iter().find(|t| {
                    t.same_identity(old)
                }) {
                    if self.herdr.session_id(&live)?.as_deref() == Some(expected.as_str()) {
                        return self.commit_recovered_session(task, op, &live, &expected, check_cancelled);
                    }
                }
            }
        }
        let target = match b.target {
            Some(t) => Some(t),
            None => match self.allocation_absent(&workspace, op)? {
                Some(false) => return Err("flow.close_before_reset".into()),
                Some(true) => None,
                None => self
                    .herdr
                    .find_created(&workspace, &format!("kanban-{op}"))?,
            },
        };
        if let Some(target) = target {
            if self.herdr.pane_exists(&target)? {
                return Err("flow.close_before_reset".into());
            }
        }
        check_cancelled()?;
        let mut db = self.db.lock().map_err(err)?;
        let tx = db.transaction().map_err(err)?;
        check_cancelled()?;
        crate::machines::ensure_enabled(&tx, self.herdr.machine_id())?;
        ensure_operation(&tx, task, op)?;
        tx.execute(
            "UPDATE pane_allocations SET resolved=1 WHERE operation_id=?1",
            [op],
        )
        .map_err(err)?;
        tx.execute("DELETE FROM task_bindings WHERE task_id=?1", [task])
            .map_err(err)?;
        // A session created before an unsent first prompt must not make the next start skip it.
        let prior: bool = tx
            .query_row(
                "SELECT dispatched_at IS NOT NULL FROM tasks WHERE id=?1",
                [task],
                |r| r.get(0),
            )
            .map_err(err)?;
        if !prior {
            tx.execute("DELETE FROM task_sessions WHERE task_id=?1", [task])
                .map_err(err)?;
        }
        tx.execute("UPDATE lifecycle_operations SET state='failed',error='',evidence='Exact launch pane absent; no confirmed prompt' WHERE id=?1",[op]).map_err(err)?;
        check_cancelled()?;
        tx.commit().map_err(err)
    }

    fn commit_recovered_session(&self, task: &str, op: &str, target: &Target, session: &str, check_cancelled: &dyn Fn() -> Result<(), String>) -> Result<(), String> {
        self.herdr.validate(&target.workspace_id, target)?;
        check_cancelled()?;
        uuid::Uuid::parse_str(session).map_err(|_| "flow.session_invalid")?;
        let mut db = self.db.lock().map_err(err)?;
        let tx = db.transaction().map_err(err)?;
        check_cancelled()?;
        ensure_operation(&tx, task, op)?;
        crate::machines::ensure_enabled(&tx, self.herdr.machine_id())?;
        crate::workflow::ensure_project_target(&tx, task, target, self.herdr.session())?;
        crate::workflow::ensure_available(&tx, target, task)?;
        let current = binding(&tx, task)?;
        if !current.target.as_ref().is_some_and(|old| old.same_identity(target)) {
            return Err("binding.identity_changed".into());
        }
        if view(&tx, task)?.session_id.as_deref().is_some_and(|old| old != session) {
            return Err("flow.session_mismatch".into());
        }
        tx.execute("INSERT INTO task_sessions(task_id,agent_session_id,cwd,updated_at)
            SELECT t.id,?2,COALESCE(d.cwd,p.root_path),?3 FROM tasks t JOIN projects p ON p.id=t.project_id
            LEFT JOIN task_working_directories d ON d.task_id=t.id WHERE t.id=?1
            ON CONFLICT(task_id) DO UPDATE SET agent_session_id=excluded.agent_session_id,updated_at=excluded.updated_at",
            params![task, session, now()]).map_err(err)?;
        tx.execute("UPDATE task_bindings SET state='valid' WHERE task_id=?1", [task]).map_err(err)?;
        tx.execute("UPDATE tasks SET status='in_progress',completed_at=NULL,updated_at=?2 WHERE id=?1", params![task,now()]).map_err(err)?;
        let evidence = serde_json::json!({"source":"automatic_session","at":now(),"operation_id":op,"target":target,"session_id":session}).to_string();
        tx.execute("UPDATE lifecycle_operations SET state='succeeded',error='',evidence=?2 WHERE id=?1", params![op,evidence]).map_err(err)?;
        check_cancelled()?;
        tx.commit().map_err(err)
    }
}
