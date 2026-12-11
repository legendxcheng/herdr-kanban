use crate::models::{Project, Task, TaskPriority};
use chrono::Utc;
use rfd;
use rusqlite::{Connection, params};
use std::sync::{Arc, Mutex};
use tauri::State;
use uuid::Uuid;

pub struct DbState(pub Arc<Mutex<Connection>>);

// ── Projects ──────────────────────────────────────────────────────────────────

#[tauri::command]
pub fn list_projects(state: State<DbState>) -> Result<Vec<Project>, String> {
    crate::projects::visible_list(&*state.0.lock().map_err(|e| e.to_string())?)
}

// ── Tasks ─────────────────────────────────────────────────────────────────────

#[tauri::command]
pub fn retry_task_title(
    titles: State<crate::task_titles::TaskTitles>,
    id: String,
    request_id: String,
) -> Result<(), String> {
    titles.retry(&id, &request_id)
}

#[tauri::command]
pub fn list_tasks(state: State<DbState>, project_id: String) -> Result<Vec<Task>, String> {
    let conn = state.0.lock().map_err(|e| e.to_string())?;
    crate::tasks::list(&conn, &project_id)
}

#[tauri::command]
pub async fn board_tasks(
    state: State<'_, DbState>,
    project_ids: Vec<String>,
) -> Result<Vec<Task>, String> {
    let db = state.0.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let conn = db.lock().map_err(|e| e.to_string())?;
        crate::tasks::list_visible(&conn, &project_ids)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn task_summary(
    state: State<'_, DbState>,
    project_ids: Vec<String>,
) -> Result<Vec<crate::task_summary::TaskSummary>, String> {
    let db = state.0.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let conn = db.lock().map_err(|e| e.to_string())?;
        crate::task_summary::read(&conn, &project_ids)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn task_overview(
    state: State<'_, DbState>,
    project_ids: Vec<String>,
    day_start: String,
    day_end: String,
) -> Result<Vec<crate::task_overview::ProjectCounts>, String> {
    let db = state.0.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let conn = db.lock().map_err(|e| e.to_string())?;
        crate::task_overview::read(&conn, &project_ids, &day_start, &day_end)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn create_task(
    titles: State<crate::task_titles::TaskTitles>,
    project_id: String,
    name: Option<String>,
    priority: TaskPriority,
    prompt_json: Option<String>,
    draft_id: Option<String>,
    locale: Option<String>,
    agent_kind: Option<String>,
    agent_settings: Option<crate::codex_settings::Settings>,
) -> Result<Task, String> {
    titles.create_configured(
        crate::task_titles::NewTask {
            project_id,
            agent_kind: agent_kind.unwrap_or_else(|| "codex".into()),
            name,
            priority,
            prompt_json: prompt_json.unwrap_or_else(|| "{}".into()),
            draft_id,
            locale: locale.unwrap_or_else(|| "zh-CN".into()),
        },
        agent_settings.unwrap_or_default(),
    )
}

#[tauri::command]
pub fn update_task(
    titles: State<crate::task_titles::TaskTitles>,
    id: String,
    name: Option<String>,
    prompt_json: String,
    priority: TaskPriority,
    draft_id: Option<String>,
    agent_settings: Option<crate::codex_settings::Settings>,
) -> Result<(), String> {
    titles.update_configured(
        &id,
        name.as_deref(),
        &prompt_json,
        priority,
        draft_id.as_deref(),
        agent_settings.as_ref(),
    )
}

#[tauri::command]
pub fn last_agent_settings(
    titles: State<crate::task_titles::TaskTitles>,
    project_id: String,
    kind: Option<String>,
) -> Result<crate::codex_settings::Settings, String> {
    let kind = kind
        .as_deref()
        .and_then(crate::workflow::AgentKind::parse)
        .unwrap_or_default();
    titles.last_agent_settings(&project_id, kind)
}

#[tauri::command]
pub async fn agent_model_catalog(
    app: State<'_, Arc<crate::workflow::Workflow>>,
    project_id: String,
    kind: Option<String>,
    refresh: Option<bool>,
) -> Result<crate::codex_catalog::Catalog, String> {
    let app = app.inner().clone();
    let kind = kind
        .as_deref()
        .and_then(crate::workflow::AgentKind::parse)
        .unwrap_or_default();
    tauri::async_runtime::spawn_blocking(move || {
        app.model_catalog(&project_id, kind, refresh.unwrap_or(false))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn update_task_status(
    state: State<'_, DbState>,
    app: State<'_, Arc<crate::workflow::Workflow>>,
    terminals: State<'_, Arc<crate::native_terminal::NativeTerminalManager>>,
    id: String,
    status: String,
) -> Result<crate::lifecycle::Outcome, String> {
    if status == "done" {
        let app = app.inner().clone();
        terminals.close_task(&id);
        return tauri::async_runtime::spawn_blocking(move || {
            app.for_task(&id)?
                .complete_task(&id, &Uuid::new_v4().to_string())
        })
        .await
        .map_err(|e| e.to_string())?;
    }
    let conn = state.0.lock().map_err(|e| e.to_string())?;
    crate::lifecycle::ensure_idle(&conn, &id, None)?;
    if !matches!(status.as_str(), "todo" | "done") {
        return Err("dispatch.required".into());
    }
    if crate::workflow::binding(&conn, &id)?.operation.is_some() {
        return Err("dispatch.verify_required".into());
    }
    let now = Utc::now().to_rfc3339();
    conn.execute(
        "UPDATE tasks SET status=?1, completed_at=NULL, updated_at=?2 WHERE id=?3",
        params![status, now, id],
    )
    .map_err(|e| e.to_string())?;
    drop(conn);
    terminals.close_task(&id);
    Ok(crate::lifecycle::Outcome::default())
}

#[tauri::command]
pub fn reset_task(
    state: State<DbState>,
    terminals: State<Arc<crate::native_terminal::NativeTerminalManager>>,
    id: String,
    expected_epoch: i64,
    flow_id: Option<String>,
    dispatch_id: Option<String>,
    request_id: String,
) -> Result<Task, String> {
    let mut conn = state.0.lock().map_err(|e| e.to_string())?;
    let changed = crate::task_reset::reset(
        &mut conn,
        &id,
        expected_epoch,
        flow_id.as_deref(),
        dispatch_id.as_deref(),
        &request_id,
    )?;
    // Only close this application's view, never the external Agent or pane.
    if changed {
        terminals.close_task(&id);
    }
    let project: String = conn
        .query_row("SELECT project_id FROM tasks WHERE id=?1", [&id], |r| {
            r.get(0)
        })
        .map_err(|_| "task.missing")?;
    crate::tasks::list(&conn, &project)?
        .into_iter()
        .find(|task| task.id == id)
        .ok_or_else(|| "task.missing".into())
}

#[tauri::command]
pub async fn archive_task(
    app: State<'_, Arc<crate::workflow::Workflow>>,
    terminals: State<'_, Arc<crate::native_terminal::NativeTerminalManager>>,
    id: String,
) -> Result<(), String> {
    let app = app.inner().clone();
    let terminals = terminals.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.archive_task(&id, None)?;
        terminals.close_task(&id);
        Ok(())
    }).await.map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn delete_task(
    state: State<DbState>,
    terminals: State<Arc<crate::native_terminal::NativeTerminalManager>>,
    id: String,
) -> Result<(), String> {
    let mut conn = state.0.lock().map_err(|e| e.to_string())?;
    crate::tasks::delete(&mut conn, &id)?;
    drop(conn);
    terminals.close_task(&id);
    Ok(())
}

#[tauri::command]
pub async fn archive_completed_tasks(
    app: State<'_, Arc<crate::workflow::Workflow>>,
    terminals: State<'_, Arc<crate::native_terminal::NativeTerminalManager>>,
    project_id: String,
    task_ids: Vec<String>,
) -> Result<crate::tasks::BatchTaskResult, String> {
    let app = app.inner().clone();
    let terminals = terminals.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let result = app.archive_completed_tasks(&project_id, &task_ids);
        for id in &result.succeeded { terminals.close_task(id); }
        Ok(result)
    }).await.map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn delete_completed_tasks(
    state: State<'_, DbState>,
    terminals: State<'_, Arc<crate::native_terminal::NativeTerminalManager>>,
    project_id: String,
    task_ids: Vec<String>,
) -> Result<crate::tasks::BatchTaskResult, String> {
    remove_completed_tasks(
        state.0.clone(),
        terminals.inner().clone(),
        project_id,
        task_ids,
        crate::tasks::CompletedTaskAction::Delete,
    )
    .await
}

async fn remove_completed_tasks(
    db: Arc<Mutex<Connection>>,
    terminals: Arc<crate::native_terminal::NativeTerminalManager>,
    project_id: String,
    task_ids: Vec<String>,
    action: crate::tasks::CompletedTaskAction,
) -> Result<crate::tasks::BatchTaskResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let mut conn = db.lock().map_err(|e| e.to_string())?;
        let result = crate::tasks::remove_completed(&mut conn, &project_id, &task_ids, action);
        drop(conn);
        for id in &result.succeeded {
            terminals.close_task(id);
        }
        Ok(result)
    })
    .await
    .map_err(|e| e.to_string())?
}

// ── File & Skill Discovery ────────────────────────────────────────────────────

#[tauri::command]
pub async fn search_files(
    app: State<'_, Arc<crate::workflow::Workflow>>,
    search: State<'_, Arc<crate::mention_search::Search>>,
    project_id: Option<String>,
    root_path: String,
    query: String,
    refresh: Option<bool>,
) -> Result<Vec<crate::file_search::FileEntry>, String> {
    let app = app.inner().clone();
    let search = search.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        search.files(
            &app.db,
            project_id.as_deref(),
            &root_path,
            &query,
            refresh.unwrap_or(false),
        )
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn search_skills(
    app: State<'_, Arc<crate::workflow::Workflow>>,
    search: State<'_, Arc<crate::mention_search::Search>>,
    project_id: Option<String>,
    query: String,
    root_path: Option<String>,
    refresh: Option<bool>,
) -> Result<crate::skill_discovery::SkillSearchResult, String> {
    let app = app.inner().clone();
    let search = search.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        search.skills(
            &app.db,
            project_id.as_deref(),
            root_path.as_deref().unwrap_or(""),
            &query,
            refresh.unwrap_or(false),
        )
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn prepare_mention_search(
    app: State<'_, Arc<crate::workflow::Workflow>>,
    search: State<'_, Arc<crate::mention_search::Search>>,
    project_id: String,
    root_path: String,
) -> Result<(), String> {
    let app = app.inner().clone();
    let search = search.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        if crate::mention_search::target(&app.db, Some(&project_id), &root_path)?.is_none() {
            return Ok(());
        }
        search.skills(&app.db, Some(&project_id), &root_path, "", false)?;
        if !root_path.trim().is_empty() {
            search.files(&app.db, Some(&project_id), &root_path, "", false)?;
        }
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
}

// ── Read file contents (for @ expansion preview) ──────────────────────────────

#[tauri::command]
pub async fn read_file_content(
    app: State<'_, Arc<crate::workflow::Workflow>>,
    project_id: Option<String>,
    abs_path: String,
) -> Result<String, String> {
    let app = app.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.for_optional_project(project_id.as_deref())?
            .herdr
            .resources()
            .read_text(&abs_path)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn read_skill_content(
    app: State<'_, Arc<crate::workflow::Workflow>>,
    project_id: Option<String>,
    skill_md_path: String,
) -> Result<String, String> {
    let app = app.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.for_optional_project(project_id.as_deref())?
            .herdr
            .resources()
            .read_text(&skill_md_path)
    })
    .await
    .map_err(|e| e.to_string())?
}

// ── Herdr integration ─────────────────────────────────────────────────────────

// ── ContextSwitcher integration ───────────────────────────────────────────────

/// Open a native folder picker. Returns the chosen absolute path, or null if cancelled.
#[tauri::command]
pub fn pick_folder(title: Option<String>) -> Result<Option<String>, String> {
    let folder = rfd::FileDialog::new()
        .set_title(title.as_deref().unwrap_or("选择本地目录"))
        .pick_folder();
    Ok(folder.map(|p| p.to_string_lossy().replace('\\', "/")))
}
