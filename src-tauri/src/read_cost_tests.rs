//! Measure SQLite work through the same workflow calls as the desktop.
use rusqlite::Connection;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

pub struct WorkMeter(Arc<AtomicUsize>);

impl WorkMeter {
    pub fn new(db: &Connection) -> Self {
        let steps = Arc::new(AtomicUsize::new(0));
        let counter = steps.clone();
        db.progress_handler(
            100,
            Some(move || {
                counter.fetch_add(1, Ordering::Relaxed);
                false
            }),
        );
        Self(steps)
    }

    pub fn measure(&self, action: impl FnOnce()) -> usize {
        self.0.store(0, Ordering::Relaxed);
        action();
        self.0.load(Ordering::Relaxed)
    }
}

#[track_caller]
pub fn assert_bounded(small: usize, large: usize) {
    // Allow 1,000 extra instructions for setup/plan variation. A scan of
    // hundreds of unrelated rows already exceeds this allowance.
    assert!(
        large <= small + 10,
        "hundreds of VM steps: {small} -> {large}"
    );
}

pub fn add_history(db: &Connection) {
    db.execute_batch("WITH RECURSIVE history(n) AS (
        VALUES(1) UNION ALL SELECT n+1 FROM history WHERE n<2000
    ) INSERT INTO dispatch_operations(id,task_id,workspace,target_json,prompt,created_at,state,had_binding)
      SELECT 'op'||n,'deleted'||n,'w','{}','old prompt','then','sent',0 FROM history;").unwrap();
}

#[test]
fn board_reads_skip_unrelated_dispatches() {
    let db = Connection::open_in_memory().unwrap();
    super::init(&db).unwrap();
    db.execute_batch("INSERT INTO projects(id,name,root_path,herdr_workspace,created_at)
        VALUES('p','P','.','P','now');
        INSERT INTO project_visibility VALUES('p',1);
        INSERT INTO tasks(id,project_id,name,status,created_at,updated_at)
        VALUES ('a','p','A','todo','now','now'),('b','p','B','todo','now','now');
        INSERT INTO dispatch_operations(id,task_id,workspace,target_json,prompt,created_at,state,had_binding)
        VALUES ('one','b','w','{}','prompt','now','sent',0);").unwrap();
    let work = WorkMeter::new(&db);
    let read = || {
        for tasks in [
            crate::tasks::list(&db, "p").unwrap(),
            crate::tasks::list_visible(&db, &["p".into()]).unwrap(),
        ] {
            assert_eq!(
                tasks
                    .iter()
                    .map(|t| (t.id.as_str(), t.agent_settings_editable))
                    .collect::<Vec<_>>(),
                [("a", true), ("b", false)]
            );
        }
    };
    let small = work.measure(read);
    add_history(&db);
    assert_bounded(small, work.measure(read));
}

#[test]
fn interrupted_read_index_upgrade_retries_without_losing_dispatches_or_settings() {
    let path = std::env::temp_dir().join(format!("board-{}.db", uuid::Uuid::new_v4()));
    prepare_interrupted_upgrade(&path);
    for _ in 0..2 {
        let db = Connection::open(&path).unwrap();
        super::init(&db).unwrap();
        assert_preserved(&db);
    }
    std::fs::remove_file(path).unwrap();
}

fn prepare_interrupted_upgrade(path: &std::path::Path) {
    let db = Connection::open(path).unwrap();
    super::init_before_machines(&db).unwrap();
    db.execute_batch(
        "CREATE TRIGGER reject_upgrade BEFORE INSERT ON schema_migrations
            WHEN NEW.version=25 BEGIN SELECT RAISE(ABORT,'simulate interruption'); END;",
    )
    .unwrap();
    assert!(super::init(&db).is_err());
    db.execute_batch("DROP TRIGGER reject_upgrade;
            INSERT INTO projects(id,name,root_path,herdr_workspace,created_at) VALUES('p','P','.','w','now');
            INSERT INTO project_visibility VALUES('p',1);
            INSERT INTO tasks(id,project_id,name,created_at,updated_at)
            VALUES ('a','p','A','now','now'),('b','p','B','now','now'),
                   ('c','p','C','now','now'),('d','p','D','now','now');
            INSERT INTO task_codex_settings(task_id,model,effort) VALUES('a','example','high');").unwrap();
    let target = serde_json::json!({"session":"default","workspace_id":"w","pane_id":"p1",
            "terminal_id":"term","process_id":"process","agent":"codex","title":"","status":"idle"});
    for (id, state) in [
        ("a", "pending"),
        ("b", "unknown"),
        ("c", "sent"),
        ("d", "not_sent"),
    ] {
        db.execute("INSERT INTO dispatch_operations(id,task_id,workspace,target_json,prompt,created_at,state,had_binding,evidence)
                VALUES(?1,?1,'w',?2,'original','now',?3,0,'receipt')",
                rusqlite::params![id,target.to_string(),state]).unwrap();
    }
}

fn assert_preserved(db: &Connection) {
    let regular = crate::tasks::list(db, "p").unwrap();
    let all = crate::tasks::list_visible(db, &["p".into()]).unwrap();
    assert_eq!(
        serde_json::to_value(&regular).unwrap(),
        serde_json::to_value(&all).unwrap()
    );
    assert_eq!(regular[0].agent_settings.model.as_deref(), Some("example"));
    assert_eq!(
        regular
            .iter()
            .map(|t| (
                t.binding.as_ref().unwrap().state.as_str(),
                t.agent_settings_editable
            ))
            .collect::<Vec<_>>(),
        [
            ("pending", false),
            ("unknown", false),
            ("unbound", false),
            ("unbound", true)
        ]
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM dispatch_operations WHERE evidence='receipt'
            AND prompt='original'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        4
    );
    let duplicate = db.execute("INSERT INTO dispatch_operations(id,task_id,workspace,target_json,prompt,created_at,state,had_binding)
            VALUES('other','a','w','{}','','now','unknown',0)",[]).unwrap_err();
    assert_eq!(
        duplicate.sqlite_error_code(),
        Some(rusqlite::ErrorCode::ConstraintViolation)
    );
}
