//! Console protocol for the same signed/build artifact, without starting Tauri.
use serde_json::{Value, json};
use std::io::{Read, Write};

#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct CliOutput {
    pub stdout: Vec<u8>,
    pub error: Option<String>,
    pub uncertain: bool,
}

pub fn run() -> i32 {
    let result = if std::env::args().any(|arg| arg == "--control-stream-v1") {
        crate::search_wire::serve(
            &mut std::io::stdin().lock(),
            &mut std::io::stdout().lock(),
            |envelope| control_response(envelope, &host_identity()),
        )
    } else if std::env::args().any(|arg| arg == "--search-stream-v1") {
        crate::search_wire::serve(
            &mut std::io::stdin().lock(),
            &mut std::io::stdout().lock(),
            search_response,
        )
    } else {
        serve()
    };
    match result {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("{error}");
            1
        }
    }
}

fn host_identity() -> String {
    std::env::var_os("USERPROFILE")
        .and_then(|home| {
            std::fs::read_to_string(std::path::PathBuf::from(home).join(".herdr-kanban/identity"))
                .ok()
        })
        .unwrap_or_default()
        .trim()
        .to_string()
}

fn control_response(envelope: &Value, identity: &str) -> Value {
    let session = envelope["session"].as_str().filter(|s| !s.is_empty());
    let mut response = json!({"version":2,"id":envelope["id"],"host_identity":identity,"session":envelope["session"]});
    if identity.is_empty()
        || envelope["version"] != 2
        || envelope["host_identity"].as_str() != Some(identity)
        || session.is_none()
    {
        response["error"] = json!("machine.identity_changed");
        return response;
    }
    let mut cli = crate::herdr::Cli::from_env();
    cli.session = session.unwrap().into();
    // Separate transport failures from acknowledged application errors. Neither
    // side retries a frame, including writes that fail after execution.
    response["result"] = match execute(&cli, &envelope["request"]) {
        Ok(value) => json!({"value":value,"error":null}),
        Err(error) => json!({"value":null,"error":error}),
    };
    response
}

/// Only discovery and fixed read-only target validation; no arbitrary commands or writes.
fn search_response(envelope: &Value) -> Value {
    let identity = std::env::var_os("USERPROFILE")
        .and_then(|home| {
            std::fs::read_to_string(std::path::PathBuf::from(home).join(".herdr-kanban/identity"))
                .ok()
        })
        .unwrap_or_default();
    let identity = identity.trim();
    let result = (|| -> Result<Value, String> {
        if identity.is_empty()
            || envelope["version"] != 2
            || envelope["host_identity"].as_str() != Some(identity)
        {
            return Err("machine.identity_changed".into());
        }
        let request = &envelope["request"];
        let root = request["root"].as_str().unwrap_or("");
        match request["method"].as_str() {
            Some("file_index") => serde_json::to_value(crate::file_search::index(
                root,
                request["scope"].as_str().unwrap_or(""),
            )?)
            .map_err(|e| e.to_string()),
            Some("skill_index") => serde_json::to_value(crate::skill_discovery::index(Some(root)))
                .map_err(|e| e.to_string()),
            Some("validate_target") => {
                use crate::workflow::Herdr;
                let target: crate::workflow::Target =
                    serde_json::from_value(request["target"].clone())
                        .map_err(|_| "machine.invalid_request")?;
                let session = envelope["session"]
                    .as_str()
                    .ok_or("machine.invalid_request")?;
                if target.session != session {
                    return Err("binding.identity_changed".into());
                }
                let mut cli = crate::herdr::Cli::from_env();
                cli.session = session.into();
                // The local CLI observes local identity; compare all other fields,
                // then restore the caller's already checked execution-machine ID.
                let mut expected = target.clone();
                expected.machine_id = crate::machines::LOCAL_ID.into();
                let mut live = cli.validate(&expected.workspace_id, &expected)?;
                live.machine_id = target.machine_id;
                serde_json::to_value(live).map_err(|e| e.to_string())
            }
            _ => Err("machine.invalid_request".into()),
        }
    })();
    let mut response = match result {
        Ok(value) => {
            json!({"version":2,"id":envelope["id"],"host_identity":identity,"result":value,"error":null})
        }
        Err(error) => {
            json!({"version":2,"id":envelope["id"],"host_identity":identity,"result":null,"error":error})
        }
    };
    response["session"] = envelope["session"].clone();
    if serde_json::to_vec(&response).map_or(true, |bytes| bytes.len() > crate::search_wire::LIMIT) {
        response["result"] = Value::Null;
        response["error"] = json!("mention.index_limit");
    }
    response
}

/// Preserve the official binary stream; verify identity in the very process
/// that opens it, so changing an SSH alias cannot attach to a different host.
pub fn bridge() -> i32 {
    let arguments: Vec<String> = std::env::args().collect();
    let result = (|| -> Result<i32, String> {
        if arguments.len() != 4 {
            return Err("machine.invalid_request".into());
        }
        let file = std::path::PathBuf::from(
            std::env::var_os("USERPROFILE").ok_or("machine.platform_unsupported")?,
        )
        .join(".herdr-kanban/identity");
        if std::fs::read_to_string(file)
            .map_err(|_| "machine.setup_required")?
            .trim()
            != arguments[2]
        {
            return Err("machine.identity_changed".into());
        }
        let status = std::process::Command::new(crate::herdr::Cli::from_env().executable)
            .args(["--session", &arguments[3], "remote-client-bridge"])
            .status()
            .map_err(|e| e.to_string())?;
        Ok(status.code().unwrap_or(1))
    })();
    match result {
        Ok(code) => code,
        Err(error) => {
            eprintln!("{error}");
            1
        }
    }
}

fn serve() -> Result<(), String> {
    let mut input = Vec::new();
    std::io::stdin()
        .take(20 * 1024 * 1024 + 1)
        .read_to_end(&mut input)
        .map_err(|e| e.to_string())?;
    if input.len() > 20 * 1024 * 1024 {
        return Err("machine.input_limit".into());
    }
    let envelope: Value = serde_json::from_slice(&input).map_err(|_| "machine.invalid_request")?;
    let identity_path = std::path::PathBuf::from(
        std::env::var_os("USERPROFILE").ok_or("machine.platform_unsupported")?,
    )
    .join(".herdr-kanban/identity");
    let identity = std::fs::read_to_string(identity_path).map_err(|_| "machine.setup_required")?;
    let identity = identity.trim();
    if envelope["version"] != 1 || envelope["host_identity"].as_str() != Some(identity) {
        return Err("machine.identity_changed".into());
    }
    let mut cli = crate::herdr::Cli::from_env();
    cli.session = envelope["session"]
        .as_str()
        .ok_or("machine.invalid_request")?
        .into();
    let result = execute(&cli, &envelope["request"]);
    let response = match result {
        Ok(value) => json!({"version":1,"host_identity":identity,"result":value,"error":null}),
        Err(error) => json!({"version":1,"host_identity":identity,"result":null,"error":error}),
    };
    serde_json::to_writer(std::io::stdout().lock(), &response).map_err(|e| e.to_string())?;
    std::io::stdout().flush().map_err(|e| e.to_string())
}

fn execute(cli: &crate::herdr::Cli, request: &Value) -> Result<Value, String> {
    use crate::execution::{LOCAL, Resources};
    use crate::workflow::Herdr;
    let text = |key| {
        request[key]
            .as_str()
            .ok_or_else(|| "machine.invalid_request".to_string())
    };
    let encode = |result| serde_json::to_value(result).map_err(|e| e.to_string());
    match request["method"]
        .as_str()
        .ok_or("machine.invalid_request")?
    {
        "stage_startup_prompt" | "observe_startup_prompt" => {
            let startup: crate::startup_prompt::Request = serde_json::from_value(request["request"].clone()).map_err(|_| "machine.invalid_request")?;
            if startup.target.session != cli.session { return Err("binding.identity_changed".into()); }
            if request["method"] == "stage_startup_prompt" { Ok(json!(cli.stage_startup_prompt(&startup)?)) }
            else { Ok(json!(cli.observe_startup_prompt(&startup)?)) }
        }
        "task_title" => Ok(json!(
            crate::title_cli::CodexTitleGenerator::from_env()
                .generate(text("input")?, &std::sync::atomic::AtomicBool::new(false))?
        )),
        "cli_output" => {
            let args: Vec<String> = serde_json::from_value(request["args"].clone())
                .map_err(|_| "machine.invalid_request")?;
            // Global options cannot override the identity-checked session.
            if args.first().is_none_or(|arg| {
                !matches!(
                    arg.as_str(),
                    "workspace" | "pane" | "agent" | "status" | "tab"
                )
            }) {
                return Err("machine.invalid_request".into());
            }
            let output = match cli.output(&args.iter().map(String::as_str).collect::<Vec<_>>()) {
                Ok(stdout) => CliOutput {
                    stdout,
                    error: None,
                    uncertain: false,
                },
                Err(error) => CliOutput {
                    stdout: vec![],
                    error: Some(error.message),
                    uncertain: error.uncertain,
                },
            };
            serde_json::to_value(output).map_err(|e| e.to_string())
        }
        "hello" => Ok(
            json!({"platform":std::env::consts::OS,"architecture":std::env::consts::ARCH,"host":std::env::var("COMPUTERNAME").unwrap_or_default(),"version":1}),
        ),
        "codex_catalog" => Ok(json!(crate::codex_catalog::local(text("cwd")?)?)),
        "preflight" => {
            // Enrollment verifies the Herdr connection, not every tool that a
            // future task might run. Codex catalog/start errors belong to those
            // operations and must not disable an otherwise reachable machine.
            cli.workspaces()?;
            Ok(
                json!({"platform":std::env::consts::OS,"architecture":std::env::consts::ARCH,"user":std::env::var("USERNAME").unwrap_or_default(),"host":std::env::var("COMPUTERNAME").unwrap_or_default(),"session":cli.session,"version":1}),
            )
        }
        "same_directory" => Ok(json!(match (
            std::fs::canonicalize(text("a")?),
            std::fs::canonicalize(text("b")?)
        ) {
            (Ok(a), Ok(b)) => a == b,
            _ => false,
        })),
        "workspaces" => serde_json::to_value(cli.workspaces()?).map_err(|e| e.to_string()),
        "runtime_capture" => {
            let mut target:crate::workflow::Target=serde_json::from_value(request["target"].clone()).map_err(|_|"machine.invalid_request")?;
            target.machine_id=crate::machines::local_id();
            serde_json::to_value(cli.capture_runtime(&target)?).map_err(|e|e.to_string())
        }
        "runtime_absent" | "runtime_close" | "kanban_runtime_close" => {
            let mut runtime:crate::runtime_processes::Runtime=serde_json::from_value(request["runtime"].clone()).map_err(|_|"machine.invalid_request")?;
            runtime.target.machine_id=crate::machines::local_id();
            if request["method"]=="runtime_absent" { Ok(json!(cli.runtime_absent(&runtime)?)) }
            else {
                let result = if request["method"] == "kanban_runtime_close" {
                    cli.close_kanban_runtime(&runtime, text("tab")?, &||Ok(()))
                } else { cli.close_runtime(&runtime,&||Ok(())) };
                Ok(match result { Ok(())=>json!({"error":null,"uncertain":false}),Err(e)=>json!({"error":e.message,"uncertain":e.uncertain}) })
            }
        }
        "kanban_cleanup_panes" => serde_json::to_value(cli.kanban_cleanup_panes(text("workspace")?)?).map_err(|e| e.to_string()),
        "idle_cleanup_panes" => {
            serde_json::to_value(cli.idle_panes(text("workspace")?)?).map_err(|e| e.to_string())
        }
        "idle_cleanup_close" => {
            let mut pane: crate::idle_cleanup::IdlePane =
                serde_json::from_value(request["pane"].clone())
                    .map_err(|_| "machine.invalid_request")?;
            pane.target.machine_id = crate::machines::local_id();
            let result = cli.close_idle_pane(&pane, &|| Ok(()));
            Ok(match result {
                Ok(()) => json!({"error":null,"uncertain":false}),
                Err(e) => json!({"error":e.message,"uncertain":e.uncertain}),
            })
        }
        "available_targets" => {
            serde_json::to_value(cli.available(text("workspace")?, text("cwd")?)?)
                .map_err(|e| e.to_string())
        }
        "targets" => {
            serde_json::to_value(cli.targets(text("workspace")?)?).map_err(|e| e.to_string())
        }
        "agent_status_targets" => serde_json::to_value(cli.discover_agents(text("workspace")?)?)
            .map_err(|e| e.to_string()),
        "agent_status_batch" => {
            let workspaces: Vec<String> = serde_json::from_value(request["workspaces"].clone())
                .map_err(|_| "machine.invalid_request")?;
            serde_json::to_value(cli.discover_agent_batch(&workspaces)?).map_err(|e| e.to_string())
        }
        "image" => {
            use base64::Engine;
            let bytes = request["data"]
                .as_str()
                .map(|data| {
                    base64::engine::general_purpose::STANDARD
                        .decode(data)
                        .map_err(|_| "image.format")
                })
                .transpose()?;
            let root = std::path::PathBuf::from(
                std::env::var_os("USERPROFILE").ok_or("machine.platform_unsupported")?,
            )
            .join(".herdr-kanban/images");
            Ok(json!(crate::remote_images::store(
                &root,
                text("digest")?,
                text("extension")?,
                request["size"].as_u64().ok_or("machine.invalid_request")?,
                bytes.as_deref()
            )?))
        }
        "move_workspace" => {
            serde_json::to_value(cli.move_workspace(text("id")?, request["before"].as_str())?)
                .map_err(|e| e.to_string())
        }
        "view_identity" | "session_id" | "session_locks" | "prompt_receipt" | "first_prompt_available" => {
            let mut target: crate::workflow::Target =
                serde_json::from_value(request["target"].clone())
                    .map_err(|_| "machine.invalid_request")?;
            target.machine_id = crate::machines::local_id();
            match text("method")? {
                "view_identity" => Ok(json!(cli.view_identity(&target)?)),
                "session_id" => Ok(json!(cli.session_id(&target)?)),
                "session_locks" => Ok(json!(cli.startup_session_locks(&target)?)),
                "first_prompt_available" => Ok(json!(cli.first_prompt_available(&target, request["expected"].as_str())?)),
                _ => Ok(json!(cli.prompt_receipt(
                    &target,
                    text("prompt")?,
                    text("after")?,
                    request["expected"].as_str()
                )?)),
            }
        }
        "read_text" => encode(LOCAL.read_text(text("path")?)?),
        "directory_exists" => Ok(json!(LOCAL.directory_exists(text("path")?)?)),
        "search_files" => serde_json::to_value(LOCAL.search_files(text("root")?, text("query")?)?)
            .map_err(|e| e.to_string()),
        "search_skills" => {
            serde_json::to_value(LOCAL.search_skills(request["root"].as_str(), text("query")?)?)
                .map_err(|e| e.to_string())
        }
        "git_statuses" => serde_json::to_value(
            LOCAL.git_statuses(
                serde_json::from_value(request["projects"].clone())
                    .map_err(|_| "machine.invalid_request")?,
            )?,
        )
        .map_err(|e| e.to_string()),
        _ => Err("machine.unsupported_method".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn title_input_is_bounded_before_starting_codex() {
        let cli = crate::herdr::Cli::from_env();
        for input in ["".to_string(), "x".repeat(2001)] {
            assert_eq!(
                execute(&cli, &json!({"method":"task_title","input":input})).unwrap_err(),
                "title.input"
            );
        }
    }
    #[cfg(windows)]
    #[test]
    fn preflight_checks_herdr_without_requiring_codex() {
        use std::os::windows::process::CommandExt;
        const CHILD: &str = "KANBAN_PREFLIGHT_TEST_ROOT";
        if let Some(root) = std::env::var_os(CHILD) {
            let root = std::path::PathBuf::from(root);
            let mut cli = crate::herdr::Cli::from_env();
            cli.executable = root.join("herdr.cmd");
            let result = execute(&cli, &json!({"method":"preflight"}));
            assert!(result.is_ok(), "{result:?}");
            assert_eq!(result.unwrap()["platform"], "windows");
            assert!(
                !root.join("codex-called").exists(),
                "connection must not probe Codex"
            );
            std::fs::write(root.join("herdr-failed"), "").unwrap();
            assert!(execute(&cli, &json!({"method":"preflight"})).is_err());
            return;
        }
        let root = std::env::temp_dir().join(format!("kanban-preflight-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("herdr.cmd"), "@echo off\r\nif exist \"%~dp0herdr-failed\" exit /b 1\r\necho {\"result\":{\"workspaces\":[]}}\r\n").unwrap();
        std::fs::write(
            root.join("codex.cmd"),
            "@echo off\r\necho called>\"%~dp0codex-called\"\r\nexit /b 1\r\n",
        )
        .unwrap();
        let system =
            std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32");
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "remote_helper::tests::preflight_checks_herdr_without_requiring_codex",
                "--nocapture",
            ])
            .env(CHILD, &root)
            .env(
                "PATH",
                std::env::join_paths([root.clone(), system]).unwrap(),
            )
            .env_remove("KANBAN_HERDR_SESSION_FILE")
            .creation_flags(0x08000000)
            .output()
            .unwrap();
        std::fs::remove_dir_all(&root).unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    #[test]
    fn control_requires_identity_and_session_before_execution_and_discovery_rejects_writes() {
        let base = json!({"version":2,"id":3,"host_identity":"host","session":"session",
            "request":{"method":"hello"}});
        let good = control_response(&base, "host");
        assert_eq!(good["id"], 3);
        assert_eq!(good["session"], "session");
        assert_eq!(good["result"]["value"]["version"], 1);
        assert!(control_response(&base, "wrong")["error"].is_string());
        let mut missing = base.clone();
        missing["session"] = Value::Null;
        assert!(control_response(&missing, "host")["error"].is_string());
        let mut write = base;
        write["request"] =
            json!({"method":"cli_output","args":["pane","send-text","test","must not execute"]});
        // With no matching host or with an unsupported search method, the read-only
        // entry point never reaches execute/cli_output.
        let response = search_response(&write);
        assert!(response["error"].is_string());
    }
    #[test]
    fn remote_resource_requests_keep_paths_as_data_and_return_real_file_contents() {
        let root = std::env::temp_dir().join(format!("kanban-remote-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("中文 $variable.txt");
        std::fs::write(&path, "remote reference\n第二行").unwrap();
        let cli = crate::herdr::Cli::from_env();
        assert_eq!(
            execute(&cli, &json!({"method":"read_text","path":path})).unwrap(),
            json!("remote reference\n第二行")
        );
        assert_eq!(
            execute(&cli, &json!({"method":"directory_exists","path":root})).unwrap(),
            json!(true)
        );
        let files = execute(
            &cli,
            &json!({"method":"search_files","root":root,"query":"中文"}),
        )
        .unwrap();
        assert_eq!(files.as_array().unwrap().len(), 1);
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(root).unwrap();
    }
}
