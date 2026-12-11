mod session_cleanup;
mod session_activity;
mod runtime_processes;
mod session_resources;
mod agent_status;
mod agent_diagnostics;
mod codex_catalog;
mod codex_settings;
mod commands;
mod db;
mod execution;
mod file_search;
mod herdr;
mod herdr_startup;
mod image_commands;
mod idle_cleanup;
#[cfg(test)]
mod idle_cleanup_acceptance;
mod images;
mod lifecycle;
mod machine_commands;
mod machine_enrollment;
mod machine_routing;
mod machines;
mod mention_search;
#[cfg(test)]
mod model_acceptance;
#[cfg(test)]
mod remote_acceptance;
mod remote_control;
mod remote_helper;
mod remote_images;
mod remote_install;
mod remote_resources;
mod remote_transport;
mod search_connection;
mod search_wire;
mod start_timing;
mod dispatch_trace;

pub fn remote_helper_main() -> i32 {
    remote_helper::run()
}

pub fn remote_bridge_main() -> i32 {
    remote_helper::bridge()
}
mod models;
#[cfg(windows)]
mod native_ssh;
mod native_terminal;
mod project_commands;
mod project_git;
mod project_visibility;
mod sidebar_order;
mod projects;
mod prompt_reference;
mod skill_discovery;
mod start;
mod first_prompt;
mod startup_prompt;
mod codex_launcher;
pub fn codex_launcher_main() -> i32 { codex_launcher::run() }
mod task_overview;
mod task_reset;
mod task_summary;
mod task_titles;
mod tasks;
#[cfg(test)]
mod terminal;
mod title_cli;
mod title_deepseek;
mod title_executable;
mod remote_reads;
mod title_process;
mod title_prompt;
mod work_commands;
mod workflow;
mod workspace_terminal;
mod task_recovery;
mod task_view;
#[cfg(test)]
mod recovery_acceptance;
#[cfg(test)]
mod first_prompt_acceptance;
#[cfg(test)]
mod startup_prompt_acceptance;

use commands::DbState;
use rusqlite::Connection;
use std::sync::{Arc, Mutex};
use tauri::{Emitter, Manager};

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let db_path = db::db_path();
    if let Some(parent) = db_path.parent() {
        std::fs::create_dir_all(parent).expect("failed to create data directory");
    }
    let _database_guard =
        db::lock_database(&db_path).expect("another Kanban instance is using this database");
    let conn = Connection::open(&db_path).expect("failed to open kanban.db");
    db::init(&conn).expect("failed to init schema");

    db::recover_interrupted(&conn).expect("failed to recover dispatch operations");
    let conn = Arc::new(Mutex::new(conn));
    let local_cli = herdr::Cli::from_env();
    let startup = Arc::new(herdr_startup::LocalHerdrStartup::new(
        local_cli.clone(),
        db_path.with_file_name("herdr-startup.log"),
    ));
    let workflow = Arc::new(workflow::Workflow {
        db: conn.clone(),
        herdr: Arc::new(local_cli),
    });
    let projects = Arc::new(projects::ProjectService::new(
        conn.clone(),
        workflow.herdr.clone(),
    ));
    let recovery_workflow = workflow.clone();
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_shell::init())
        .manage(DbState(conn.clone()))
        .manage(startup)
        .setup(move |app| {
            session_resources::start(recovery_workflow.clone());
            let recovery_handle = app.handle().clone();
            app.manage(task_recovery::Recovery::start(recovery_workflow.clone(), Arc::new(move |event| {
                let _ = recovery_handle.emit("task-start-changed", serde_json::json!({
                    "project_id": event.project, "task_id": event.task, "operation_id": event.operation,
                }));
            })));
            let handle = app.handle().clone();
            app.manage(task_titles::TaskTitles::new(
                conn.clone(),
                Arc::new(title_deepseek::DeepSeekTitles::embedded()),
                Arc::new(move |project_id| {
                    let _ = handle.emit(
                        "task-title-changed",
                        serde_json::json!({"project_id":project_id}),
                    );
                }),
            ));
            Ok(())
        })
        .manage(workflow)
        .manage(projects)
        .manage(mention_search::Search::new())
        .manage(Arc::new(native_terminal::NativeTerminalManager::default()))
        .on_window_event(|window, event| {
            if matches!(event, tauri::WindowEvent::Destroyed) {
                use tauri::Manager;
                machine_commands::shutdown_connections();
                window.state::<Arc<workflow::Workflow>>().stop_starts();
                window
                    .state::<Arc<native_terminal::NativeTerminalManager>>()
                    .shutdown();
                window.state::<task_titles::TaskTitles>().shutdown();
                window.state::<Arc<mention_search::Search>>().shutdown();
                window.state::<Arc<task_recovery::Recovery>>().shutdown();
                remote_reads::shutdown();
            }
        })
        .invoke_handler(tauri::generate_handler![
            work_commands::task_recovery_status,
            work_commands::retry_task_recovery,
            agent_diagnostics::open_agent_status_logs,
            session_cleanup::preview_session_cleanup,
            session_cleanup::execute_session_cleanup,
            session_cleanup::retry_session_cleanup,
            session_cleanup::session_cleanup_result,
            session_cleanup::session_cleanup_history,
            session_cleanup::session_resource_list,
            session_cleanup::preview_session_resource,
            idle_cleanup::preview_idle_cleanup,
            idle_cleanup::execute_idle_cleanup,
            idle_cleanup::idle_cleanup_result,
            herdr_startup::ensure_local_herdr,
            machine_commands::list_machines,
            machine_commands::enroll_machine,
            machine_commands::enrollment_status,
            machine_commands::saved_machines,
            machine_commands::connect_machine,
            machine_commands::rename_machine,
            machine_commands::remove_machine,
            machine_commands::machine_status,
            image_commands::open_image_draft,
            image_commands::import_prompt_image,
            image_commands::preview_prompt_image,
            image_commands::close_image_draft,
            commands::list_projects,
            project_commands::create_project,
            project_commands::workspace_choices,
            project_commands::add_existing_workspaces,
            project_commands::hide_project,
            project_commands::navigation_state,
            project_commands::update_project,
            project_commands::delete_project,
            project_commands::sync_projects,
            project_commands::project_git_statuses,
            project_commands::move_project,
            project_commands::sidebar_project_order,
            project_commands::move_sidebar_project,
            project_commands::workspace_operations,
            project_commands::recover_workspace,
            project_commands::dismiss_workspace_operation,
            project_commands::link_workspace,
            commands::list_tasks,
            commands::task_summary,
            commands::board_tasks,
            commands::task_overview,
            commands::create_task,
            commands::retry_task_title,
            commands::last_agent_settings,
            commands::agent_model_catalog,
            commands::update_task,
            commands::update_task_status,
            commands::delete_task,
            commands::reset_task,
            commands::archive_task,
            commands::archive_completed_tasks,
            commands::delete_completed_tasks,
            commands::search_files,
            commands::search_skills,
            commands::prepare_mention_search,
            commands::read_file_content,
            commands::read_skill_content,
            work_commands::herdr_list_agents,
            work_commands::herdr_agent_snapshot,
            work_commands::herdr_agent_snapshots,
            work_commands::start_task,
            work_commands::continue_first_prompt,
            work_commands::complete_task,
            work_commands::recover_lifecycle,
            work_commands::dispatch_to_herdr,
            work_commands::resolve_dispatch,
            work_commands::repair_binding,
            work_commands::terminal_open,
            work_commands::workspace_terminal_open,
            work_commands::terminal_close,
            work_commands::terminal_bounds,
            commands::pick_folder,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
