use super::*;
use crate::{db, tasks};
use std::sync::mpsc;
use std::time::Instant;

#[path = "title_retry_tests.rs"]
mod retry;

struct Gate {
    started: mpsc::Sender<String>,
    answer: Mutex<mpsc::Receiver<Result<String, String>>>,
}
struct NoTitle;

#[test]
fn failure_codes_are_retained_but_diagnostic_text_is_not_persisted() {
    let db = database();
    let service = TaskTitles::new(db.clone(), Arc::new(NoTitle), Arc::new(|_| {}));
    service.shutdown();
    for (error, expected) in [
        ("title.timeout", "title.timeout"),
        ("machine.identity_changed", "machine.identity_changed"),
        (
            "title.cli_failed: sensitive diagnostic",
            "title.generation_failed",
        ),
    ] {
        let task = service.create(new_task("fallback")).unwrap();
        let conn = db.lock().unwrap();
        conn.execute(
            "UPDATE task_title_requests SET state='pending' WHERE task_id=?1",
            [&task.id],
        )
        .unwrap();
        let job = take_next_at(&conn, chrono::Utc::now().timestamp_millis())
            .unwrap()
            .unwrap();
        finish_at(
            &conn,
            &job,
            Err(error.into()),
            chrono::Utc::now().timestamp_millis(),
        )
        .unwrap();
        let actual: (String,String) = conn.query_row("SELECT t.name,r.error FROM tasks t JOIN task_title_requests r ON r.task_id=t.id WHERE t.id=?1", [&task.id], |r| Ok((r.get(0)?,r.get(1)?))).unwrap();
        assert_eq!(actual, ("fallback".into(), expected.into()));
    }
}
impl TitleGenerator for NoTitle {
    fn generate(&self, _: &str, _: &str, _: &AtomicBool) -> Result<String, String> {
        Err("unused".into())
    }
}
impl TitleGenerator for Gate {
    fn generate(&self, _: &str, input: &str, stop: &AtomicBool) -> Result<String, String> {
        self.started.send(input.into()).unwrap();
        loop {
            if stop.load(Ordering::Acquire) {
                return Err("stopped".into());
            }
            match self
                .answer
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_millis(20))
            {
                Ok(answer) => return answer,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(_) => return Err("disconnected".into()),
            }
        }
    }
}

#[test]
fn manual_name_and_prompt_edits_win_over_late_results_and_priority_keeps_new_name() {
    for edit in ["name", "prompt", "priority"] {
        let db = database();
        let (started, input) = mpsc::channel();
        let (answer, response) = mpsc::channel();
        let (changed, changes) = mpsc::channel();
        let service = TaskTitles::new(
            db.clone(),
            Arc::new(Gate {
                started,
                answer: Mutex::new(response),
            }),
            Arc::new(move |_| {
                let _ = changed.send(());
            }),
        );
        let task = service.create(new_task("原正文")).unwrap();
        input.recv_timeout(Duration::from_secs(2)).unwrap();
        let json = if edit == "prompt" {
            prompt("新正文")
        } else {
            task.prompt_json.clone()
        };
        service
            .update(
                &task.id,
                if edit == "name" {
                    Some("手动名称")
                } else {
                    None
                },
                &json,
                TaskPriority::Urgent,
                None,
            )
            .unwrap();
        answer.send(Ok("模型名称".into())).unwrap();
        changes.recv_timeout(Duration::from_secs(2)).unwrap();
        let expected = match edit {
            "name" => "手动名称",
            "prompt" => "原正文",
            _ => "模型名称",
        };
        wait_name(&db, &task.id, expected);
        // A previously opened editor saving only priority must preserve the generated name.
        service
            .update(&task.id, None, &json, TaskPriority::Normal, None)
            .unwrap();
        wait_name(&db, &task.id, expected);
        service.shutdown();
    }
}
fn database() -> Arc<Mutex<Connection>> {
    let conn = Connection::open_in_memory().unwrap();
    db::init(&conn).unwrap();
    conn.execute("INSERT INTO projects(id,name,root_path,herdr_workspace,created_at) VALUES ('p','Project','.','fixture','now')", []).unwrap();
    Arc::new(Mutex::new(conn))
}
fn prompt(text: &str) -> String {
    serde_json::json!({"type":"doc","content":[{"type":"paragraph","content":[{"type":"text","text":text}]}]}).to_string()
}
fn new_task(text: &str) -> NewTask {
    NewTask {
        agent_kind: "codex".into(),
        project_id: "p".into(),
        name: None,
        prompt_json: prompt(text),
        priority: TaskPriority::High,
        draft_id: None,
        locale: "zh-CN".into(),
    }
}

#[test]
fn task_creation_remembers_execution_settings_without_editing_existing_tasks() {
    let db = database();
    let service = TaskTitles::new(db.clone(), Arc::new(NoTitle), Arc::new(|_| {}));
    let selected = crate::codex_settings::Settings {
        model: Some("test-model".into()),
        effort: Some("high".into()),
    };
    let task = service
        .create_configured(new_task("first"), selected.clone())
        .unwrap();
    assert_eq!(
        tasks::list(&db.lock().unwrap(), "p").unwrap()[0].agent_settings,
        selected
    );
    assert_eq!(service.last_agent_settings("p", crate::workflow::AgentKind::Codex).unwrap(), selected);
    service
        .update(
            &task.id,
            Some("renamed"),
            &task.prompt_json,
            TaskPriority::Normal,
            None,
        )
        .unwrap();
    assert_eq!(service.last_agent_settings("p", crate::workflow::AgentKind::Codex).unwrap(), selected);
    let mut invalid = new_task("failed");
    invalid.project_id = "missing".into();
    assert!(
        service
            .create_configured(invalid, Default::default())
            .is_err()
    );
    assert_eq!(service.last_agent_settings("p", crate::workflow::AgentKind::Codex).unwrap(), selected);
    service
        .create_configured(new_task("default"), Default::default())
        .unwrap();
    assert_eq!(service.last_agent_settings("p", crate::workflow::AgentKind::Codex).unwrap(), Default::default());
    assert_eq!(
        tasks::list(&db.lock().unwrap(), "p")
            .unwrap()
            .into_iter()
            .find(|t| t.id == task.id)
            .unwrap()
            .agent_settings,
        selected
    );
}

#[test]
fn workspace_model_preferences_are_isolated_and_only_creations_update_them() {
    let db = database();
    // Identical names and directories still belong to separate Workspaces.
    db.lock().unwrap().execute("INSERT INTO projects(id,name,root_path,herdr_workspace,created_at) SELECT 'q',name,root_path,herdr_workspace,created_at FROM projects WHERE id='p'", []).unwrap();
    let service = TaskTitles::new(db.clone(), Arc::new(NoTitle), Arc::new(|_| {}));
    let first = crate::codex_settings::Settings {
        model: Some("first-model".into()),
        effort: Some("high".into()),
    };
    let second = crate::codex_settings::Settings {
        model: Some("second-model".into()),
        effort: Some("low".into()),
    };
    assert_eq!(service.last_agent_settings("p", crate::workflow::AgentKind::Codex).unwrap(), Default::default());
    assert_eq!(service.last_agent_settings("q", crate::workflow::AgentKind::Codex).unwrap(), Default::default());
    assert_eq!(service.last_agent_settings("missing", crate::workflow::AgentKind::Codex).unwrap_err(), "workspace.project_missing");
    service.create_configured(new_task("first workspace"), first.clone()).unwrap();
    assert_eq!(service.last_agent_settings("q", crate::workflow::AgentKind::Codex).unwrap(), Default::default());
    let mut input = new_task("second workspace");
    input.project_id = "q".into();
    let task = service.create_configured(input, second.clone()).unwrap();
    assert_eq!(service.last_agent_settings("p", crate::workflow::AgentKind::Codex).unwrap(), first);
    assert_eq!(service.last_agent_settings("q", crate::workflow::AgentKind::Codex).unwrap(), second);
    service.update_configured(&task.id, None, &task.prompt_json, task.priority, None, Some(&first)).unwrap();
    assert_eq!(service.last_agent_settings("q", crate::workflow::AgentKind::Codex).unwrap(), second);
    service.create_configured(new_task("use Codex defaults"), Default::default()).unwrap();
    tasks::delete(&mut db.lock().unwrap(), &task.id).unwrap();
    assert_eq!(service.last_agent_settings("p", crate::workflow::AgentKind::Codex).unwrap(), Default::default());
    assert_eq!(service.last_agent_settings("q", crate::workflow::AgentKind::Codex).unwrap(), second);
    {
        let conn = db.lock().unwrap();
        conn.execute("UPDATE projects SET name='renamed' WHERE id='q'", []).unwrap();
        db::init(&conn).unwrap();
    }
    assert_eq!(service.last_agent_settings("q", crate::workflow::AgentKind::Codex).unwrap(), second);
}

#[test]
fn model_preferences_survive_database_reopen_and_transaction_failure() {
    let file = std::env::temp_dir().join(format!("kanban-model-{}.db", uuid::Uuid::new_v4()));
    let selected = crate::codex_settings::Settings {
        model: Some("test-model".into()),
        effort: Some("high".into()),
    };
    let task_id;
    {
        let conn = Connection::open(&file).unwrap();
        db::init(&conn).unwrap();
        conn.execute("INSERT INTO projects(id,name,root_path,herdr_workspace,created_at) VALUES('p','P','.','fixture','now')", []).unwrap();
        let db = Arc::new(Mutex::new(conn));
        let service = TaskTitles::new(db.clone(), Arc::new(NoTitle), Arc::new(|_| {}));
        let mut input = new_task("saved");
        input.name = Some("saved".into());
        task_id = service
            .create_configured(input, selected.clone())
            .unwrap()
            .id;
        db.lock().unwrap().execute_batch("CREATE TRIGGER reject_preference BEFORE UPDATE ON workspace_agent_settings BEGIN SELECT RAISE(ABORT,'test rollback'); END;").unwrap();
        assert!(
            service
                .create_configured(new_task("rolled back"), Default::default())
                .is_err()
        );
        assert_eq!(tasks::list(&db.lock().unwrap(), "p").unwrap().len(), 1);
        assert_eq!(service.last_agent_settings("p", crate::workflow::AgentKind::Codex).unwrap(), selected);
    }
    {
        let conn = Connection::open(&file).unwrap();
        db::init(&conn).unwrap();
        let db = Arc::new(Mutex::new(conn));
        let service = TaskTitles::new(db.clone(), Arc::new(NoTitle), Arc::new(|_| {}));
        assert_eq!(service.last_agent_settings("p", crate::workflow::AgentKind::Codex).unwrap(), selected);
        assert_eq!(
            tasks::list(&db.lock().unwrap(), "p").unwrap()[0].agent_settings,
            selected
        );
        tasks::delete(&mut db.lock().unwrap(), &task_id).unwrap();
        assert_eq!(service.last_agent_settings("p", crate::workflow::AgentKind::Codex).unwrap(), selected);
    }
    std::fs::remove_file(file).unwrap();
}

#[test]
fn task_model_edits_respect_execution_guard_and_preserve_preference() {
    let db = database();
    let service = TaskTitles::new(db.clone(), Arc::new(NoTitle), Arc::new(|_| {}));
    let selected = crate::codex_settings::Settings {
        model: Some("test-model".into()),
        effort: Some("high".into()),
    };
    let task = service
        .create_configured(new_task("edit me"), selected.clone())
        .unwrap();
    service
        .update_configured(
            &task.id,
            None,
            &task.prompt_json,
            TaskPriority::Normal,
            None,
            Some(&Default::default()),
        )
        .unwrap();
    assert_eq!(service.last_agent_settings("p", crate::workflow::AgentKind::Codex).unwrap(), selected);
    assert_eq!(
        tasks::list(&db.lock().unwrap(), "p").unwrap()[0].agent_settings,
        Default::default()
    );
    db.lock().unwrap().execute("INSERT INTO task_sessions(task_id,agent_session_id,cwd,updated_at) VALUES(?1,'original','.','now')",[&task.id]).unwrap();
    assert_eq!(
        service
            .update_configured(
                &task.id,
                None,
                &task.prompt_json,
                TaskPriority::Normal,
                None,
                Some(&selected)
            )
            .unwrap_err(),
        "model.settings_locked"
    );
    service
        .update(
            &task.id,
            Some("rename only"),
            &task.prompt_json,
            TaskPriority::Normal,
            None,
        )
        .unwrap();
    assert!(!tasks::list(&db.lock().unwrap(), "p").unwrap()[0].agent_settings_editable);
}
fn wait_name(db: &Arc<Mutex<Connection>>, id: &str, expected: &str) {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let tasks = tasks::list(&db.lock().unwrap(), "p").unwrap();
        if tasks.iter().any(|t| t.id == id && t.name == expected) {
            return;
        }
        assert!(Instant::now() < deadline, "expected {expected}");
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn create_returns_saved_task_before_generation_and_updates_only_its_name() {
    let db = database();
    let (started, input) = mpsc::channel();
    let (answer, response) = mpsc::channel();
    let service = TaskTitles::new(
        db.clone(),
        Arc::new(Gate {
            started,
            answer: Mutex::new(response),
        }),
        Arc::new(|_| {}),
    );
    let task = service
        .create(new_task("请修复登录页面的失败提示"))
        .unwrap();
    assert_eq!(task.name, "请修复登录页面的失败提示");
    assert_eq!(
        input.recv_timeout(Duration::from_secs(2)).unwrap(),
        "请修复登录页面的失败提示"
    );
    assert_eq!(
        tasks::list(&db.lock().unwrap(), "p").unwrap()[0].priority,
        TaskPriority::High
    );
    answer.send(Ok("修复登录失败提示".into())).unwrap();
    wait_name(&db, &task.id, "修复登录失败提示");
    assert_eq!(
        tasks::list(&db.lock().unwrap(), "p").unwrap()[0].prompt_json,
        task.prompt_json
    );
    service.shutdown();
}

#[test]
fn invalid_model_output_keeps_the_saved_summary() {
    for invalid in [
        "",
        "   ",
        "标题\n解释",
        "\u{0}oops",
        "\"   \"",
        "标题\u{2028}解释",
        "标题\u{2029}解释",
    ] {
        let db = database();
        let (started, input) = mpsc::channel();
        let (answer, response) = mpsc::channel();
        let (changed, changes) = mpsc::channel();
        let service = TaskTitles::new(
            db.clone(),
            Arc::new(Gate {
                started,
                answer: Mutex::new(response),
            }),
            Arc::new(move |_| {
                let _ = changed.send(());
            }),
        );
        let task = service.create(new_task("可用的摘要")).unwrap();
        input.recv_timeout(Duration::from_secs(2)).unwrap();
        answer.send(Ok(invalid.into())).unwrap();
        changes.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(
            tasks::list(&db.lock().unwrap(), "p").unwrap()[0].name,
            task.name
        );
        service.shutdown();
    }
}

#[test]
fn formatted_first_paragraph_is_one_summary_and_references_are_labels_only() {
    let db = database();
    let (started, input) = mpsc::channel();
    let (answer, response) = mpsc::channel();
    let service = TaskTitles::new(
        db,
        Arc::new(Gate {
            started,
            answer: Mutex::new(response),
        }),
        Arc::new(|_| {}),
    );
    let mut request = new_task("");
    request.prompt_json = serde_json::json!({"type":"doc","content":[
        {"type":"paragraph","content":[{"type":"text","text":"修复"},{"type":"text","text":"登录问题","marks":[{"type":"bold"}]}]},
        {"type":"paragraph","content":[{"type":"mention","attrs":{"kind":"file","ref":"C:/must-not-read.txt","label":"登录页面"}}]}
    ]}).to_string();
    let task = service.create(request).unwrap();
    assert_eq!(task.name, "修复登录问题");
    assert_eq!(
        input.recv_timeout(Duration::from_secs(2)).unwrap(),
        "修复登录问题\n登录页面"
    );
    answer.send(Err("offline".into())).unwrap();
    service.shutdown();
}

#[test]
fn deleted_and_archived_tasks_never_return_from_a_late_result() {
    for archive in [false, true] {
        let db = database();
        let (started, input) = mpsc::channel();
        let (answer, response) = mpsc::channel();
        let (changed, changes) = mpsc::channel();
        let service = TaskTitles::new(
            db.clone(),
            Arc::new(Gate {
                started,
                answer: Mutex::new(response),
            }),
            Arc::new(move |_| {
                let _ = changed.send(());
            }),
        );
        let task = service.create(new_task("待删除任务")).unwrap();
        input.recv_timeout(Duration::from_secs(2)).unwrap();
        {
            let mut conn = db.lock().unwrap();
            if archive {
                conn.execute("UPDATE tasks SET status='done' WHERE id=?1", [&task.id])
                    .unwrap();
                tasks::archive(&mut conn, &task.id).unwrap();
            } else {
                tasks::delete(&mut conn, &task.id).unwrap();
            }
        }
        answer.send(Ok("不能复活".into())).unwrap();
        changes.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(tasks::list(&db.lock().unwrap(), "p").unwrap().is_empty());
        service.shutdown();
    }
}

#[test]
fn shutdown_and_recovery_resume_queued_tasks_and_preserve_retry_budget() {
    let db = database();
    let (started, input) = mpsc::channel();
    let (_answer, response) = mpsc::channel();
    let generator = Arc::new(Gate {
        started,
        answer: Mutex::new(response),
    });
    let service = TaskTitles::new(db.clone(), generator.clone(), Arc::new(|_| {}));
    let first = service.create(new_task("运行中")).unwrap();
    input.recv_timeout(Duration::from_secs(2)).unwrap();
    service.create(new_task("同时可保存另一任务")).unwrap();
    input.recv_timeout(Duration::from_secs(2)).unwrap();
    service.create(new_task("排队中")).unwrap();
    service.shutdown();
    db::recover_interrupted(&db.lock().unwrap()).unwrap();
    let restarted = TaskTitles::new(db.clone(), generator, Arc::new(|_| {}));
    assert_eq!(
        input.recv_timeout(Duration::from_secs(2)).unwrap(),
        "排队中"
    );
    let state = view(&db.lock().unwrap(), &first.id).unwrap().unwrap();
    assert_eq!(state.state, "retry_wait");
    assert_eq!(state.attempts, 1);
    let saved = tasks::list(&db.lock().unwrap(), "p").unwrap();
    assert_eq!(saved.len(), 3);
    assert!(saved.iter().any(|t| t.id == first.id && t.name == "运行中"));
    restarted.shutdown();
}

#[test]
fn validates_content_and_limits_input_without_generating_for_legacy_or_failed_saves() {
    let db = database();
    let (started, input) = mpsc::channel();
    let (answer, response) = mpsc::channel();
    let service = TaskTitles::new(
        db.clone(),
        Arc::new(Gate {
            started,
            answer: Mutex::new(response),
        }),
        Arc::new(|_| {}),
    );
    assert!(service.create(new_task(" \n\t ")).is_err());
    let mut bad = new_task("失败的事务");
    bad.draft_id = Some("missing-draft".into());
    assert!(service.create(bad).is_err());
    assert!(tasks::list(&db.lock().unwrap(), "p").unwrap().is_empty());
    let mut legacy = new_task("");
    legacy.name = Some("旧调用标题".into());
    legacy.prompt_json = "{}".into();
    assert_eq!(service.create(legacy).unwrap().name, "旧调用标题");
    assert!(input.recv_timeout(Duration::from_millis(100)).is_err());
    let task = service.create(new_task(&"鸭".repeat(2100))).unwrap();
    assert_eq!(task.name.chars().count(), 40);
    assert_eq!(
        input
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .chars()
            .count(),
        2000
    );
    answer.send(Err("offline".into())).unwrap();
    service.shutdown();
}

#[test]
fn image_only_task_is_durable_and_localized_without_a_model_call() {
    let directory =
        std::env::temp_dir().join(format!("kanban-title-image-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&directory).unwrap();
    let conn = Connection::open(directory.join("kanban.db")).unwrap();
    db::init(&conn).unwrap();
    conn.execute("INSERT INTO projects(id,name,root_path,herdr_workspace,created_at) VALUES('p','Images','.','fixture','now')", []).unwrap();
    let draft = images::open_draft(&conn, "p", None).unwrap();
    let image = images::import_image(&conn, &draft, "image.png", "image/png", "iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAYAAABytg0kAAAAFElEQVR4nGP4z8DwHwyBNBAw/AcAR8oI+ItOQ4UAAAAASUVORK5CYII=").unwrap();
    let db = Arc::new(Mutex::new(conn));
    let (started, input) = mpsc::channel();
    let (_answer, response) = mpsc::channel();
    let service = TaskTitles::new(
        db.clone(),
        Arc::new(Gate {
            started,
            answer: Mutex::new(response),
        }),
        Arc::new(|_| {}),
    );
    let mut request = new_task("");
    request.locale = "en-US".into();
    request.draft_id = Some(draft.clone());
    request.prompt_json = serde_json::json!({"type":"doc","content":[{"type":"promptImage","attrs":{"imageId":image.id,"name":"image.png"}}]}).to_string();
    let task = service.create(request).unwrap();
    assert_eq!(task.name, "Image task");
    images::close_draft(&db.lock().unwrap(), &draft).unwrap();
    assert!(images::resolve_prompt(&db.lock().unwrap(), &task.prompt_json).is_ok());
    assert!(input.recv_timeout(Duration::from_millis(100)).is_err());
    service.shutdown();
    drop(service);
    drop(db);
    assert!(directory.starts_with(std::env::temp_dir()));
    std::fs::remove_dir_all(directory).unwrap();
}
