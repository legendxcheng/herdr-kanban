//! Real CLI parsing and final-close boundary, with a harmless scripted Herdr.
use super::*;

struct Fixture {
    dir: PathBuf,
    cli: Cli,
}
impl Fixture {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("kanban-tab-scan-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("herdr.cmd"), "@echo off\r\npowershell.exe -NoProfile -ExecutionPolicy Bypass -File \"%~dp0probe.ps1\" %*\r\n").unwrap();
        let script = r#"
$command = "$($args[2]) $($args[3])"
$names = @('shell','working','launching','unreadable','outside')
function Pane($id) {
    $w = $id.Split(':')[0]
    $name = $id.Split(':')[1]
    $tab = if ($name -eq 'outside' -or (Test-Path "$PSScriptRoot/moved")) { "$w`:other" } else { "$w`:kanban" }
    $p = @{workspace_id=$w;tab_id=$tab;pane_id=$id;terminal_id="term-$id"}
    if ($name -ne 'shell') { $p.agent='codex'; $p.agent_status='working' }
    if ($name -eq 'launching' -or (Test-Path "$PSScriptRoot/launching")) { $p.launch_pending=$true }
    return $p
}
$result = switch ($command) {
    'tab list' {
        $w=$args[5]
        if (Test-Path "$PSScriptRoot/no-tab") { @{tabs=@()} }
        elseif (Test-Path "$PSScriptRoot/ambiguous") { @{tabs=@(@{workspace_id=$w;tab_id="$w`:kanban";label='kanban'},@{workspace_id=$w;tab_id="$w`:second";label='kanban'})} }
        else { @{tabs=@(@{workspace_id=$w;tab_id="$w`:kanban";label='kanban'},@{workspace_id=$w;tab_id="$w`:other";label='manual'})} }
    }
    'pane list' { $w=$args[5]; @{panes=@($names | ForEach-Object { Pane "$w`:$_" })} }
    'pane get' {
        if ($args[4].EndsWith(':unreadable')) { throw 'gone' }
        @{pane=(Pane $args[4])}
    }
    'pane process-info' { @{process_info=@{shell_pid=TEST_PID;foreground_process_group_id=TEST_PID}} }
    'pane close' { Add-Content -LiteralPath "$PSScriptRoot/closed" -Value $args[4]; @{} }
    default { throw "Unexpected command: $command" }
}
@{result=$result} | ConvertTo-Json -Depth 8 -Compress
"#.replace("TEST_PID", &std::process::id().to_string());
        std::fs::write(dir.join("probe.ps1"), script).unwrap();
        let cli = Cli {
            remote: None,
            executable: dir.join("herdr.cmd"),
            session: "default".into(),
        };
        Self { dir, cli }
    }
    fn flag(&self, name: &str) {
        std::fs::write(self.dir.join(name), "1").unwrap();
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn reverse_scan_reads_panes_in_each_kanban_tab_including_shells_without_agent_inventory() {
    let f = Fixture::new();
    for workspace in ["w1", "w2"] {
        let found = f.cli.kanban_cleanup_panes(workspace).unwrap();
        assert_eq!(
            found
                .panes
                .iter()
                .map(|p| p.target.pane_id.clone())
                .collect::<Vec<_>>(),
            [format!("{workspace}:shell"), format!("{workspace}:working")]
        );
        assert!(
            found
                .panes
                .iter()
                .all(|p| p.tab_id == format!("{workspace}:kanban"))
        );
        assert!(found.panes[0].target.agent.is_empty());
        assert_eq!(found.failures.len(), 2);
        assert_eq!(found.failures[0].error, "session_cleanup.busy");
    }
    f.flag("no-tab");
    assert!(f.cli.kanban_cleanup_panes("w1").unwrap().panes.is_empty());
    std::fs::remove_file(f.dir.join("no-tab")).unwrap();
    f.flag("ambiguous");
    assert_eq!(
        f.cli.kanban_cleanup_panes("w1").err().unwrap(),
        "flow.kanban_tab_ambiguous"
    );
    assert!(!f.dir.join("closed").exists());
}

#[test]
fn scoped_runtime_close_supports_shells_and_rejects_moves_or_new_launches() {
    let f = Fixture::new();
    let (target, _) = f.cli.inspect_cleanup_pane("w1", "w1:shell").unwrap();
    let runtime = f.cli.capture_runtime(&target).unwrap();
    for (flag, error) in [
        ("moved", "cleanup.changed"),
        ("launching", "session_cleanup.busy"),
    ] {
        f.flag(flag);
        let result = f
            .cli
            .close_kanban_runtime(&runtime, "w1:kanban", &|| Ok(()))
            .err()
            .unwrap();
        assert_eq!(result.message, error);
        assert!(!result.uncertain);
        assert!(!f.dir.join("closed").exists());
        std::fs::remove_file(f.dir.join(flag)).unwrap();
    }
    f.cli
        .close_kanban_runtime(&runtime, "w1:kanban", &|| Ok(()))
        .map_err(|e| e.message)
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(f.dir.join("closed"))
            .unwrap()
            .trim(),
        "w1:shell"
    );
}

/// The real workflow sees only the workspaces created by this test, never the
/// user's other Workspaces. No user database is opened.
struct IsolatedHerdr {
    cli: Cli,
    workspaces: Vec<crate::projects::Workspace>,
}
impl Herdr for IsolatedHerdr {
    fn machine_id(&self) -> &str {
        self.cli.machine_id()
    }
    fn workspaces(&self) -> Result<Vec<crate::projects::Workspace>, String> {
        Ok(self.workspaces.clone())
    }
    fn session(&self) -> &str {
        &self.cli.session
    }
    fn targets(&self, workspace: &str) -> Result<Vec<Target>, String> {
        self.cli.targets(workspace)
    }
    fn kanban_cleanup_panes(&self, workspace: &str) -> Result<Discovery, String> {
        assert!(self.workspaces.iter().any(|w| w.id == workspace));
        self.cli.kanban_cleanup_panes(workspace)
    }
    fn capture_runtime(
        &self,
        target: &Target,
    ) -> Result<crate::runtime_processes::Runtime, String> {
        self.cli.capture_runtime(target)
    }
    fn cleanup_target_absent(&self, target: &Target) -> Result<bool, String> {
        self.cli.cleanup_target_absent(target)
    }
    fn runtime_absent(&self, runtime: &crate::runtime_processes::Runtime) -> Result<bool, String> {
        self.cli.runtime_absent(runtime)
    }
    fn close_kanban_runtime(
        &self,
        runtime: &crate::runtime_processes::Runtime,
        tab: &str,
        check: &dyn Fn() -> Result<(), String>,
    ) -> Result<(), SendError> {
        assert!(
            self.workspaces
                .iter()
                .any(|w| w.id == runtime.target.workspace_id)
        );
        self.cli.close_kanban_runtime(runtime, tab, check)
    }
    fn send(&self, _: &Target, _: &str) -> Result<(), SendError> {
        panic!("cleanup never dispatches")
    }
}
impl Drop for IsolatedHerdr {
    fn drop(&mut self) {
        for workspace in &self.workspaces {
            let result = self.cli.json(&["workspace", "close", &workspace.id]);
            eprintln!("fixture cleanup {}: {:?}", workspace.id, result.map(|_| ()));
        }
    }
}

#[test]
#[ignore = "creates and closes two dedicated real Herdr Workspaces; requires KANBAN_REVERSE_CLEANUP_ACCEPTANCE=1"]
fn live_reverse_cleanup_closes_unbound_shells_and_keeps_bound_and_other_tabs() {
    use std::sync::{Arc, Mutex};
    assert_eq!(
        std::env::var("KANBAN_REVERSE_CLEANUP_ACCEPTANCE").as_deref(),
        Ok("1")
    );
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    crate::db::init(&conn).unwrap();
    let mut isolated = IsolatedHerdr {
        cli: Cli::from_env(),
        workspaces: vec![],
    };
    if let Ok(profile) = std::env::var("KANBAN_REVERSE_CLEANUP_MACHINE") {
        let profile = crate::remote_transport::saved_profiles()
            .unwrap()
            .into_iter()
            .find(|p| p.id == profile)
            .unwrap();
        let machine = crate::machines::import_profile(&conn, &profile, "windows").unwrap();
        let helper = std::env::var("KANBAN_REVERSE_CLEANUP_HELPER").unwrap();
        let machine =
            crate::remote_install::install(&machine, std::path::Path::new(&helper)).unwrap();
        conn.execute(
            "UPDATE machines SET helper_name=?2,host_identity=?3 WHERE id=?1",
            rusqlite::params![machine.id, machine.helper_name, machine.host_identity],
        )
        .unwrap();
        // Only this isolated database is changed; the scanner must not fall back
        // to enumerating the user's local Workspaces during an SSH fixture run.
        conn.execute("UPDATE machines SET disabled=1 WHERE id='local'", [])
            .unwrap();
        isolated.cli.session = machine.session.clone();
        isolated.cli.remote = Some(machine);
    }
    let _control = crate::remote_control::Scope::enter();
    let cwd = std::env::var("KANBAN_REVERSE_CLEANUP_CWD").unwrap_or_else(|_| {
        std::env::current_dir()
            .unwrap()
            .to_string_lossy()
            .to_string()
    });
    let machine = isolated.cli.machine_id().to_owned();
    let mut protected = vec![];
    let mut removable = vec![];
    let mut outside = vec![];
    for i in 0..2 {
        let name = format!("kanban-reverse-test-{}", uuid::Uuid::new_v4());
        let workspace = isolated
            .cli
            .create_workspace(&name, &cwd)
            .map_err(|e| e.message)
            .unwrap();
        isolated.workspaces.push(workspace.clone());
        outside.extend(isolated.cli.pane_inventory(&workspace.id).unwrap().unwrap());
        let keep = isolated
            .cli
            .create_pane(&workspace.id, &cwd, "keep", &|| Ok(()))
            .unwrap();
        let orphan = isolated
            .cli
            .create_pane(&workspace.id, &cwd, "orphan", &|| Ok(()))
            .unwrap();
        let done = isolated
            .cli
            .create_pane(&workspace.id, &cwd, "done", &|| Ok(()))
            .unwrap();
        let project = format!("p{i}");
        conn.execute("INSERT INTO projects(id,name,root_path,herdr_workspace,herdr_session,workspace_id,sync_status,created_at,machine_id) VALUES(?1,?2,?3,?2,?4,?5,'ready','now',?6)", rusqlite::params![project,name,cwd,isolated.cli.session,workspace.id,machine]).unwrap();
        for (status, target) in [("in_progress", &keep), ("done", &done)] {
            let task = format!("{project}-{status}");
            conn.execute("INSERT INTO tasks(id,project_id,name,status,created_at,updated_at) VALUES(?1,?2,?1,?3,'now','now')",rusqlite::params![task,project,status]).unwrap();
            conn.execute("INSERT INTO task_bindings(task_id,machine_id,session,pane_id,target_json,state) VALUES(?1,?5,?2,?3,?4,'valid')",rusqlite::params![task,isolated.cli.session,target.pane_id,serde_json::to_string(target).unwrap(),machine]).unwrap();
        }
        protected.push(keep);
        removable.extend([orphan, done]);
    }
    assert_eq!(outside.len(), 2);
    let herdr = Arc::new(isolated);
    let app = crate::workflow::Workflow {
        db: Arc::new(Mutex::new(conn)),
        herdr: herdr.clone(),
    };
    let batch = app.preview_session_cleanup().unwrap();
    assert!(
        batch
            .scopes
            .iter()
            .all(|scope| machine != "local" && scope.error == "machine.disabled"),
        "{}",
        serde_json::to_string(&batch).unwrap()
    );
    assert_eq!(batch.items.len(), 6);
    assert!(batch.items.iter().all(|i| {
        !outside
            .iter()
            .any(|p| p.terminal_id == i.target.terminal_id)
    }));
    let report = app.execute_session_cleanup(&batch.id).unwrap();
    println!("{}", serde_json::to_string(&report).unwrap());
    assert_eq!(
        report.items.iter().filter(|i| i.state == "closed").count(),
        4
    );
    assert_eq!(
        report
            .items
            .iter()
            .filter(|i| i.state == "protected")
            .count(),
        2
    );
    for target in &removable {
        assert!(herdr.cli.cleanup_target_absent(target).unwrap());
    }
    for target in &protected {
        assert!(!herdr.cli.cleanup_target_absent(target).unwrap());
    }
    let remaining: Vec<_> = herdr
        .workspaces
        .iter()
        .flat_map(|w| herdr.cli.pane_inventory(&w.id).unwrap().unwrap())
        .collect();
    assert!(
        outside
            .iter()
            .all(|p| remaining.iter().any(|r| r.terminal_id == p.terminal_id))
    );
}
