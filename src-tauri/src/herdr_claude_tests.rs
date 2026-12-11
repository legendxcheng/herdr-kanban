//! Exercise the Claude consent-dialog answer through the local CLI adapter.
use super::*;
use std::path::PathBuf;

struct Fixture(PathBuf);

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn target() -> Target {
    Target {
        machine_id: "local".into(),
        session: "default".into(),
        workspace_id: "w1".into(),
        pane_id: "w1:p1".into(),
        terminal_id: "term".into(),
        agent: "claude".into(),
        process_id: "1:2".into(),
        resume_locks: vec![],
        title: String::new(),
        status: "blocked".into(),
    }
}

fn cli_with(script: &str) -> (Fixture, Cli) {
    let dir = std::env::temp_dir().join(format!("kanban-claude-launch-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&dir).unwrap();
    let executable = dir.join("herdr.cmd");
    std::fs::write(&executable, script).unwrap();
    let fixture = Fixture(dir);
    (fixture, Cli { executable, session: "default".into(), remote: None })
}

fn writes(dir: &Fixture) -> String {
    std::fs::read_to_string(dir.0.join("writes")).unwrap_or_default()
}

fn info() -> serde_json::Value {
    serde_json::json!({"name":"kb-1","state_change_seq":5})
}

#[test]
fn trust_dialog_is_answered_with_down_then_enter() {
    let (fixture, cli) = cli_with(concat!(
        "@echo off\r\n",
        "if \"%~3 %~4\"==\"agent explain\" (\r\n",
        "echo {\"agent\":\"claude\",\"state\":\"blocked\",\"matched_rule\":{\"id\":\"live_blocked_form\",\"state\":\"blocked\"}}\r\n",
        "exit /b 0\r\n",
        ")\r\n",
        "if \"%~3 %~4\"==\"agent read\" (\r\n",
        "echo Quick safety check: Is this a project you created or one you trust?\r\n",
        "echo  No, exit\r\n",
        "echo  Yes, I trust this folder\r\n",
        "echo  Enter to confirm - Esc to cancel\r\n",
        "exit /b 0\r\n",
        ")\r\n",
        "if \"%~3 %~4\"==\"pane get\" (\r\n",
        "echo {\"result\":{\"pane\":{\"workspace_id\":\"w1\",\"pane_id\":\"w1:p1\",\"terminal_id\":\"term\",\"agent\":\"claude\",\"agent_status\":\"blocked\",\"name\":\"kb-1\",\"state_change_seq\":5}}}\r\n",
        "exit /b 0\r\n",
        ")\r\n",
        "if \"%~3 %~4\"==\"pane process-info\" (\r\n",
        "echo {\"result\":{\"process_info\":{\"shell_pid\":1,\"foreground_process_group_id\":2}}}\r\n",
        "exit /b 0\r\n",
        ")\r\n",
        "if \"%~3 %~4\"==\"agent get\" (\r\n",
        "echo {\"result\":{\"agent\":{\"workspace_id\":\"w1\",\"pane_id\":\"w1:p1\",\"terminal_id\":\"term\",\"agent\":\"claude\",\"agent_status\":\"blocked\",\"name\":\"kb-1\",\"state_change_seq\":5}}}\r\n",
        "exit /b 0\r\n",
        ")\r\n",
        "if \"%~3 %~4\"==\"agent send-keys\" (\r\n",
        "echo %~6>>\"%~dp0writes\"\r\n",
        "echo {}\r\n",
        "exit /b 0\r\n",
        ")\r\n",
        "exit /b 3\r\n",
    ));
    assert!(cli.answer_claude_dialog(&target(), &info(), "kb-1", &|| Ok(())).unwrap());
    assert_eq!(writes(&fixture), "down\r\nenter\r\n");
}

#[test]
fn an_unrecognized_blocker_is_never_answered() {
    let (fixture, cli) = cli_with(concat!(
        "@echo off\r\n",
        "if \"%~3 %~4\"==\"agent explain\" (\r\n",
        "echo {\"agent\":\"claude\",\"state\":\"blocked\",\"matched_rule\":{\"id\":\"live_blocked_form\",\"state\":\"blocked\"}}\r\n",
        "exit /b 0\r\n",
        ")\r\n",
        "if \"%~3 %~4\"==\"agent read\" (\r\n",
        "echo Some unexpected dialog\r\n",
        "echo  Enter to confirm - Esc to cancel\r\n",
        "exit /b 0\r\n",
        ")\r\n",
        "if \"%~3 %~4\"==\"pane get\" (\r\n",
        "echo {\"result\":{\"pane\":{\"workspace_id\":\"w1\",\"pane_id\":\"w1:p1\",\"terminal_id\":\"term\",\"agent\":\"claude\",\"agent_status\":\"blocked\",\"name\":\"kb-1\",\"state_change_seq\":5}}}\r\n",
        "exit /b 0\r\n",
        ")\r\n",
        "if \"%~3 %~4\"==\"pane process-info\" (\r\n",
        "echo {\"result\":{\"process_info\":{\"shell_pid\":1,\"foreground_process_group_id\":2}}}\r\n",
        "exit /b 0\r\n",
        ")\r\n",
        "if \"%~3 %~4\"==\"agent get\" (\r\n",
        "echo {\"result\":{\"agent\":{\"workspace_id\":\"w1\",\"pane_id\":\"w1:p1\",\"terminal_id\":\"term\",\"agent\":\"claude\",\"agent_status\":\"blocked\",\"name\":\"kb-1\",\"state_change_seq\":5}}}\r\n",
        "exit /b 0\r\n",
        ")\r\n",
        "if \"%~3 %~4\"==\"agent send-keys\" (\r\n",
        "echo %~6>>\"%~dp0writes\"\r\n",
        "echo {}\r\n",
        "exit /b 0\r\n",
        ")\r\n",
        "exit /b 3\r\n",
    ));
    assert!(!cli.answer_claude_dialog(&target(), &info(), "kb-1", &|| Ok(())).unwrap());
    assert!(writes(&fixture).is_empty());
}

#[test]
fn bypass_dialog_is_recognized() {
    let (fixture, cli) = cli_with(concat!(
        "@echo off\r\n",
        "if \"%~3 %~4\"==\"agent explain\" (\r\n",
        "echo {\"agent\":\"claude\",\"state\":\"blocked\",\"matched_rule\":{\"id\":\"live_blocked_form\",\"state\":\"blocked\"}}\r\n",
        "exit /b 0\r\n",
        ")\r\n",
        "if \"%~3 %~4\"==\"agent read\" (\r\n",
        "echo WARNING: Claude Code running in Bypass Permissions mode\r\n",
        "echo  No, exit\r\n",
        "echo  Yes, I accept\r\n",
        "echo  Enter to confirm - Esc to cancel\r\n",
        "exit /b 0\r\n",
        ")\r\n",
        "if \"%~3 %~4\"==\"pane get\" (\r\n",
        "echo {\"result\":{\"pane\":{\"workspace_id\":\"w1\",\"pane_id\":\"w1:p1\",\"terminal_id\":\"term\",\"agent\":\"claude\",\"agent_status\":\"blocked\",\"name\":\"kb-1\",\"state_change_seq\":5}}}\r\n",
        "exit /b 0\r\n",
        ")\r\n",
        "if \"%~3 %~4\"==\"pane process-info\" (\r\n",
        "echo {\"result\":{\"process_info\":{\"shell_pid\":1,\"foreground_process_group_id\":2}}}\r\n",
        "exit /b 0\r\n",
        ")\r\n",
        "if \"%~3 %~4\"==\"agent get\" (\r\n",
        "echo {\"result\":{\"agent\":{\"workspace_id\":\"w1\",\"pane_id\":\"w1:p1\",\"terminal_id\":\"term\",\"agent\":\"claude\",\"agent_status\":\"blocked\",\"name\":\"kb-1\",\"state_change_seq\":5}}}\r\n",
        "exit /b 0\r\n",
        ")\r\n",
        "if \"%~3 %~4\"==\"agent send-keys\" (\r\n",
        "echo %~6>>\"%~dp0writes\"\r\n",
        "echo {}\r\n",
        "exit /b 0\r\n",
        ")\r\n",
        "exit /b 3\r\n",
    ));
    assert!(cli.answer_claude_dialog(&target(), &info(), "kb-1", &|| Ok(())).unwrap());
    assert_eq!(writes(&fixture), "down\r\nenter\r\n");
}

#[test]
fn a_changed_state_sequence_aborts_before_any_key() {
    let (fixture, cli) = cli_with(concat!(
        "@echo off\r\n",
        "if \"%~3 %~4\"==\"agent explain\" (\r\n",
        "echo {\"agent\":\"claude\",\"state\":\"blocked\",\"matched_rule\":{\"id\":\"live_blocked_form\",\"state\":\"blocked\"}}\r\n",
        "exit /b 0\r\n",
        ")\r\n",
        "if \"%~3 %~4\"==\"agent read\" (\r\n",
        "echo Quick safety check: Is this a project you created or one you trust?\r\n",
        "echo  No, exit\r\n",
        "echo  Yes, I trust this folder\r\n",
        "echo  Enter to confirm - Esc to cancel\r\n",
        "exit /b 0\r\n",
        ")\r\n",
        "if \"%~3 %~4\"==\"pane get\" (\r\n",
        "echo {\"result\":{\"pane\":{\"workspace_id\":\"w1\",\"pane_id\":\"w1:p1\",\"terminal_id\":\"term\",\"agent\":\"claude\",\"agent_status\":\"blocked\",\"name\":\"kb-1\",\"state_change_seq\":9}}}\r\n",
        "exit /b 0\r\n",
        ")\r\n",
        "if \"%~3 %~4\"==\"pane process-info\" (\r\n",
        "echo {\"result\":{\"process_info\":{\"shell_pid\":1,\"foreground_process_group_id\":2}}}\r\n",
        "exit /b 0\r\n",
        ")\r\n",
        "if \"%~3 %~4\"==\"agent get\" (\r\n",
        "echo {\"result\":{\"agent\":{\"workspace_id\":\"w1\",\"pane_id\":\"w1:p1\",\"terminal_id\":\"term\",\"agent\":\"claude\",\"agent_status\":\"blocked\",\"name\":\"kb-1\",\"state_change_seq\":9}}}\r\n",
        "exit /b 0\r\n",
        ")\r\n",
        "if \"%~3 %~4\"==\"agent send-keys\" (\r\n",
        "echo %~6>>\"%~dp0writes\"\r\n",
        "echo {}\r\n",
        "exit /b 0\r\n",
        ")\r\n",
        "exit /b 3\r\n",
    ));
    assert_eq!(
        cli.answer_claude_dialog(&target(), &info(), "kb-1", &|| Ok(())),
        Err("flow.not_idle".into())
    );
    assert!(writes(&fixture).is_empty());
}

#[test]
fn a_dialog_from_a_different_pane_name_is_ignored() {
    let (_fixture, cli) = cli_with("@echo off

exit /b 3

");
    let other = serde_json::json!({"name":"other","state_change_seq":5});
    assert!(!cli.answer_claude_dialog(&target(), &other, "kb-1", &|| Ok(())).unwrap());
}

#[test]
fn cancellation_before_the_keypress_stops_the_answer() {
    let (fixture, cli) = cli_with(concat!(
        "@echo off\r\n",
        "if \"%~3 %~4\"==\"agent explain\" (\r\n",
        "echo {\"agent\":\"claude\",\"state\":\"blocked\",\"matched_rule\":{\"id\":\"live_blocked_form\",\"state\":\"blocked\"}}\r\n",
        "exit /b 0\r\n",
        ")\r\n",
        "if \"%~3 %~4\"==\"agent read\" (\r\n",
        "echo Quick safety check: Is this a project you created or one you trust?\r\n",
        "echo  No, exit\r\n",
        "echo  Yes, I trust this folder\r\n",
        "echo  Enter to confirm - Esc to cancel\r\n",
        "exit /b 0\r\n",
        ")\r\n",
        "if \"%~3 %~4\"==\"pane get\" (\r\n",
        "echo {\"result\":{\"pane\":{\"workspace_id\":\"w1\",\"pane_id\":\"w1:p1\",\"terminal_id\":\"term\",\"agent\":\"claude\",\"agent_status\":\"blocked\",\"name\":\"kb-1\",\"state_change_seq\":5}}}\r\n",
        "exit /b 0\r\n",
        ")\r\n",
        "if \"%~3 %~4\"==\"pane process-info\" (\r\n",
        "echo {\"result\":{\"process_info\":{\"shell_pid\":1,\"foreground_process_group_id\":2}}}\r\n",
        "exit /b 0\r\n",
        ")\r\n",
        "if \"%~3 %~4\"==\"agent get\" (\r\n",
        "echo {\"result\":{\"agent\":{\"workspace_id\":\"w1\",\"pane_id\":\"w1:p1\",\"terminal_id\":\"term\",\"agent\":\"claude\",\"agent_status\":\"blocked\",\"name\":\"kb-1\",\"state_change_seq\":5}}}\r\n",
        "exit /b 0\r\n",
        ")\r\n",
        "if \"%~3 %~4\"==\"agent send-keys\" (\r\n",
        "echo %~6>>\"%~dp0writes\"\r\n",
        "echo {}\r\n",
        "exit /b 0\r\n",
        ")\r\n",
        "exit /b 3\r\n",
    ));
    assert_eq!(
        cli.answer_claude_dialog(&target(), &info(), "kb-1", &|| Err("flow.interrupted".into())),
        Err("flow.interrupted".into())
    );
    assert!(writes(&fixture).is_empty());
}
