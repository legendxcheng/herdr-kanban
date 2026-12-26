use super::*;

fn project(db: &Connection, id: &str, machine: &str, order: i64, shown: bool) {
    db.execute("INSERT INTO projects(id,name,root_path,herdr_workspace,created_at,machine_id,herdr_session,workspace_id,sync_status,workspace_order)
        VALUES(?1,'Same name','C:/project','Same name','now',?2,'default',?1,'ready',?3)", params![id,machine,order]).unwrap();
    if shown {
        crate::project_visibility::show(db, id, true).unwrap();
    }
}

fn setup(db: &Connection) {
    crate::db::init(db).unwrap();
    db.execute_batch("INSERT INTO machines(id,name,kind,session,disabled) VALUES('remote','Remote','ssh','default',1);").unwrap();
    project(db, "local-a", "local", 0, true);
    project(db, "local-b", "local", 1, true);
    project(db, "remote-a", "remote", 0, true);
    project(db, "remote-b", "remote", 1, true);
}

#[test]
fn migration_preserves_old_machine_and_workspace_order_and_is_idempotent() {
    let db = Connection::open_in_memory().unwrap();
    setup(&db);
    db.execute_batch(
        "UPDATE projects SET workspace_order=2 WHERE id='local-a';
        UPDATE project_visibility SET visible=0 WHERE project_id='remote-a';
        DROP TABLE sidebar_project_order; DELETE FROM schema_migrations WHERE version=21;",
    )
    .unwrap();
    init(&db).unwrap();
    assert_eq!(
        list(&db).unwrap(),
        ["local-b", "local-a", "remote-a", "remote-b"]
    );
    move_project(&db, "remote-b", Some("local-b")).unwrap();
    crate::db::init(&db).unwrap();
    assert_eq!(
        list(&db).unwrap(),
        ["remote-b", "local-b", "local-a", "remote-a"]
    );
}

#[test]
fn migration_failure_rolls_back_table_and_version() {
    let db = Connection::open_in_memory().unwrap();
    setup(&db);
    db.execute_batch("DROP TABLE sidebar_project_order; DELETE FROM schema_migrations WHERE version=21;
        CREATE TRIGGER reject_sidebar_migration BEFORE INSERT ON schema_migrations WHEN NEW.version=21
        BEGIN SELECT RAISE(ABORT,'test disk failure'); END;").unwrap();
    assert!(init(&db).is_err());
    assert_eq!(
        db.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE name='sidebar_project_order'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
    db.execute_batch("DROP TRIGGER reject_sidebar_migration")
        .unwrap();
    init(&db).unwrap();
    assert_eq!(
        list(&db).unwrap(),
        ["local-a", "local-b", "remote-a", "remote-b"]
    );
}

#[test]
fn disabled_remote_can_mix_with_local_without_changing_ownership_or_history() {
    let db = Connection::open_in_memory().unwrap();
    setup(&db);
    let task = crate::tasks::create(
        &db,
        "remote-a",
        "Keep",
        crate::models::TaskPriority::High,
        "{\"keep\":true}",
    )
    .unwrap();
    db.execute("INSERT INTO task_sessions(task_id,agent_session_id,cwd,updated_at) VALUES(?1,'saved-session','C:/project','now')", [&task.id]).unwrap();
    assert_eq!(
        move_project(&db, "remote-a", Some("local-b")).unwrap(),
        ["local-a", "remote-a", "local-b", "remote-b"]
    );
    db.execute_batch("UPDATE projects SET workspace_order=99,name='Renamed' WHERE id='remote-a'")
        .unwrap();
    assert_eq!(
        list(&db).unwrap(),
        ["local-a", "remote-a", "local-b", "remote-b"]
    );
    assert_eq!(
        crate::tasks::list(&db, "remote-a").unwrap()[0].prompt_json,
        task.prompt_json
    );
    assert_eq!(
        crate::machines::project_machine(&db, "remote-a").unwrap(),
        "remote"
    );
    assert_eq!(
        db.query_row(
            "SELECT agent_session_id FROM task_sessions WHERE task_id=?1",
            [&task.id],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        "saved-session"
    );
    assert_eq!(
        move_project(&db, "local-a", None).unwrap(),
        ["remote-a", "local-b", "remote-b", "local-a"]
    );
}

#[test]
fn hide_restore_missing_append_delete_and_reopen_keep_the_durable_order() {
    let path = std::env::temp_dir().join(format!("kanban-sidebar-{}.db", uuid::Uuid::new_v4()));
    let db = Connection::open(&path).unwrap();
    setup(&db);
    move_project(&db, "remote-b", Some("local-a")).unwrap();
    crate::project_visibility::hide(&db, "remote-b").unwrap();
    db.execute_batch("UPDATE projects SET sync_status='missing' WHERE id='remote-a'")
        .unwrap();
    crate::project_visibility::show(&db, "remote-b", true).unwrap();
    project(&db, "new", "local", 0, true);
    project(&db, "not-shown", "local", 0, false);
    db.execute_batch("DELETE FROM projects WHERE id='local-b'")
        .unwrap();
    let expected = ["remote-b", "local-a", "remote-a", "new"];
    assert_eq!(list(&db).unwrap(), expected);
    drop(db);
    let db = Connection::open(&path).unwrap();
    crate::db::init(&db).unwrap();
    assert_eq!(list(&db).unwrap(), expected);
    db.execute_batch("UPDATE projects SET sync_status='ready' WHERE id='remote-a'")
        .unwrap();
    assert_eq!(list(&db).unwrap(), expected);
    drop(db);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn invalid_targets_and_write_failures_leave_the_entire_order_intact() {
    let db = Connection::open_in_memory().unwrap();
    setup(&db);
    let original = list(&db).unwrap();
    crate::project_visibility::hide(&db, "local-b").unwrap();
    db.execute_batch("UPDATE projects SET sync_status='missing' WHERE id='remote-b'")
        .unwrap();
    for (id, before) in [
        ("unknown", None),
        ("local-b", None),
        ("remote-b", None),
        ("local-a", Some("local-b")),
        ("local-a", Some("remote-b")),
        ("local-a", Some("local-a")),
    ] {
        assert!(move_project(&db, id, before).is_err());
        assert_eq!(list(&db).unwrap(), original);
    }
    db.execute_batch("CREATE TRIGGER reject_sidebar_order BEFORE UPDATE ON sidebar_project_order WHEN NEW.project_id='remote-a'
        BEGIN SELECT RAISE(ABORT,'test disk failure'); END;").unwrap();
    assert!(move_project(&db, "remote-a", Some("local-a")).is_err());
    assert_eq!(list(&db).unwrap(), original);
    db.execute_batch("DROP TRIGGER reject_sidebar_order")
        .unwrap();
    assert_eq!(
        move_project(&db, "remote-a", Some("local-a")).unwrap(),
        ["remote-a", "local-a", "local-b", "remote-b"]
    );
}
