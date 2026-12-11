use super::*;

fn legacy_database() -> Connection {
    let db = Connection::open_in_memory().unwrap();
    crate::db::init(&db).unwrap();
    db.execute_batch(
        "DROP TABLE workspace_agent_settings;
        DELETE FROM schema_migrations WHERE version IN (20, 23);
        INSERT INTO last_codex_settings(id,model,effort) VALUES(1,'unrelated-global-model','ultra');
        INSERT INTO projects(id,name,root_path,herdr_workspace,created_at) VALUES
            ('a','same name','.','same workspace','now'),
            ('b','same name','.','same workspace','now'),
            ('empty','empty','.','empty','now'),
            ('defaults','defaults','.','defaults','now'),
            ('tie','tie','.','tie','now');
        INSERT INTO tasks(id,project_id,name,created_at,updated_at,archived_at) VALUES
            ('a-old','a','old','2026-10-29','2026-11-01',NULL),
            ('a-new','a','archived newest','2026-10-31','2026-10-31','2026-11-01'),
            ('b-new','b','newest','2026-11-01','2026-11-01',NULL),
            ('defaults-old','defaults','explicit','2026-10-29','2026-10-29',NULL),
            ('defaults-new','defaults','legacy default','2026-11-01','2026-11-01',NULL),
            ('tie-a','tie','tie a','2026-10-31','2026-10-31',NULL),
            ('tie-z','tie','tie z','2026-10-31','2026-10-31',NULL);
        INSERT INTO task_codex_settings(task_id,model,effort) VALUES
            ('a-old','old-model','low'),
            ('a-new','first-model','high'),
            ('b-new','second-model','low'),
            ('defaults-old','old-model','high'),
            ('tie-a','old-model','high'),
            ('tie-z','tie-model',NULL);",
    )
    .unwrap();
    db
}

#[test]
fn session_column_rename_preserves_saved_identity_and_other_columns() {
    let db = Connection::open_in_memory().unwrap();
    crate::db::init(&db).unwrap();
    // Simulate a pre-23 table: old column name plus the machine_id column that a
    // later machines migration already added on real installs.
    db.execute_batch(
        "INSERT INTO projects(id,name,root_path,herdr_workspace,created_at) VALUES ('p','P','.','w','now');
         INSERT INTO tasks(id,project_id,name,created_at,updated_at) VALUES ('t1','p','T','now','now');
         DROP TRIGGER IF EXISTS resource_binding_insert;
         DROP TRIGGER IF EXISTS resource_binding_update;
         DROP TRIGGER IF EXISTS resource_binding_replace;
         DROP TRIGGER IF EXISTS resource_task_delete;
         DROP TRIGGER IF EXISTS resource_binding_detach;
         DROP TABLE task_sessions;
         CREATE TABLE task_sessions(
            task_id TEXT PRIMARY KEY REFERENCES tasks(id) ON DELETE CASCADE,
            codex_session_id TEXT NOT NULL, cwd TEXT NOT NULL, updated_at TEXT NOT NULL,
            machine_id TEXT NOT NULL DEFAULT 'local');
         INSERT INTO task_sessions VALUES('t1','kept-session','C:/proj','now','remote-1');
         DELETE FROM schema_migrations WHERE version=23;",
    )
    .unwrap();
    crate::db::init(&db).unwrap();
    let (id, machine): (String, String) = db
        .query_row(
            "SELECT agent_session_id,machine_id FROM task_sessions WHERE task_id='t1'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(id, "kept-session");
    assert_eq!(machine, "remote-1");
}

#[test]
fn workspace_migration_uses_each_newest_retained_task_and_preserves_defaults() {
    let db = legacy_database();
    crate::db::init(&db).unwrap();
    assert_eq!(
        last(&db, "a", AgentKind::Codex).unwrap(),
        Settings {
            model: Some("first-model".into()),
            effort: Some("high".into()),
        }
    );
    assert_eq!(
        last(&db, "b", AgentKind::Codex).unwrap(),
        Settings {
            model: Some("second-model".into()),
            effort: Some("low".into()),
        }
    );
    assert_eq!(
        last(&db, "tie", AgentKind::Codex).unwrap(),
        Settings {
            model: Some("tie-model".into()),
            effort: None,
        }
    );
    assert_eq!(last(&db, "empty", AgentKind::Codex).unwrap(), Settings::default());
    assert_eq!(last(&db, "defaults", AgentKind::Codex).unwrap(), Settings::default());

    // A later edit, task deletion or restart must not re-run the backfill.
    let saved = last(&db, "a", AgentKind::Codex).unwrap();
    save(&db, "b-new", &Settings::default(), false).unwrap();
    db.execute("DELETE FROM tasks WHERE project_id='a'", [])
        .unwrap();
    crate::db::init(&db).unwrap();
    assert_eq!(last(&db, "a", AgentKind::Codex).unwrap(), saved);
    assert_eq!(
        last(&db, "b", AgentKind::Codex).unwrap().model.as_deref(),
        Some("second-model")
    );
    db.execute("DELETE FROM projects WHERE id='a'", []).unwrap();
    assert_eq!(
        db.query_row(
            "SELECT COUNT(*) FROM workspace_agent_settings WHERE project_id='a'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
}

#[test]
fn workspace_migration_is_atomic_and_can_retry_after_failure() {
    let db = legacy_database();
    db.execute_batch("CREATE TRIGGER reject_migration BEFORE INSERT ON schema_migrations WHEN NEW.version=20 BEGIN SELECT RAISE(ABORT,'test rollback'); END;").unwrap();
    assert!(init(&db).is_err());
    assert_eq!(
        db.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE name='workspace_agent_settings'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
    assert_eq!(
        db.query_row(
            "SELECT COUNT(*) FROM schema_migrations WHERE version=20",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
    assert_eq!(
        read(&db, "a-new").unwrap().model.as_deref(),
        Some("first-model")
    );
    db.execute_batch("DROP TRIGGER reject_migration;").unwrap();
    init(&db).unwrap();
    assert_eq!(
        last(&db, "a", AgentKind::Codex).unwrap().model.as_deref(),
        Some("first-model")
    );
}
