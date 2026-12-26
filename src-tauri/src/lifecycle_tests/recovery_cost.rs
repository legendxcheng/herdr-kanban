use super::*;
use crate::db::read_cost_tests::{add_history, count_work};
use std::sync::atomic::Ordering;

#[test]
fn overlapping_unknown_records_schedule_one_current_recovery() {
    let (app, fake) = fixture();
    fake.0.lock().unwrap().send_error = true;
    let id = op();
    assert!(app.start_task("a", "original", &id).is_err());
    // A historical unknown start for B is superseded by its later completion.
    app.db.lock().unwrap().execute_batch(
        "INSERT INTO lifecycle_operations(id,task_id,kind,state,created_at)
         VALUES('earlier','b','start','unknown','then'),('latest','b','complete','succeeded','now');"
    ).unwrap();
    let recovery = crate::task_recovery::Recovery::new(Arc::new(app), Arc::new(|_| {}));
    let workers = recovery.poll(0).unwrap();
    assert_eq!(workers.len(), 1);
    for worker in workers {
        worker.join().unwrap();
    }
    let pending = recovery.snapshot();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].task_id, "a");
    assert_eq!(pending[0].operation_id, id);
    assert_eq!(fake.0.lock().unwrap().sent, ["original"]);
}

#[test]
fn idle_recovery_does_not_walk_unrelated_tasks_or_dispatches() {
    let (app, _) = fixture();
    let app = Arc::new(app);
    let work = count_work(&app.db.lock().unwrap());
    let recovery = crate::task_recovery::Recovery::new(app.clone(), Arc::new(|_| {}));
    let poll = |now| {
        work.store(0, Ordering::Relaxed);
        assert!(recovery.poll(now).unwrap().is_empty());
        work.load(Ordering::Relaxed)
    };
    let small = poll(0);
    {
        let db = app.db.lock().unwrap();
        add_history(&db);
        db.execute_batch(
            "WITH RECURSIVE cards(n) AS (
            VALUES(1) UNION ALL SELECT n+1 FROM cards WHERE n<500
        ) INSERT INTO tasks(id,project_id,name,created_at,updated_at)
          SELECT 't'||n,'p1','todo','today','today' FROM cards;",
        )
        .unwrap();
    }
    let large = poll(500);
    assert!(
        large <= small + 10,
        "hundreds of VM steps: {small} -> {large}"
    );
}
