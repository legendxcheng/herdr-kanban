//! Claude Code startup: launch arguments, first-run consent dialogs, readiness.
//!
//! Unlike Codex, Claude has no `-C` (working directory comes from the pane) and
//! `agent start` can return `agent_not_ready` while a consent dialog is up. The
//! dialog is answered only after three checks: Herdr's matched rule, the visible
//! text, and an unchanged target identity.
use super::Cli;
use crate::workflow::{AgentKind, Herdr, SendError, Target};
use serde_json::Value;
use std::{
    thread,
    time::{Duration, Instant},
};

// Separators vary with the terminal font/code page; only the words are load-bearing.
const DIALOG_TEXT_END: &str = "Enter to confirm * Esc to cancel";

impl Cli {
    pub(super) fn prepare_claude_session(
        &self,
        target: &Target,
        _cwd: &str,
        resume: Option<&str>,
        new_session: Option<&str>,
        name: &str,
        settings: &crate::codex_settings::Settings,
        check_current: &dyn Fn() -> Result<(), String>,
    ) -> Result<Target, String> {
        check_current()?;
        settings.validate_for(AgentKind::Claude)?;
        for id in [resume, new_session].into_iter().flatten() {
            uuid::Uuid::parse_str(id).map_err(|_| "flow.session_invalid")?;
        }
        if resume.is_some() && new_session.is_some() {
            return Err("flow.session_invalid".into());
        }
        if target.session != self.session {
            return Err("binding.identity_changed".into());
        }
        let (live, info) = self.inspect_pane(&target.workspace_id, &target.pane_id)?;
        if live.terminal_id != target.terminal_id
            || live.agent != target.agent
            || (!target.process_id.is_empty() && !live.same_identity(target))
        {
            return Err("binding.identity_changed".into());
        }
        if crate::workflow::is_claude(&live) {
            if !self.ready(&live, &info) {
                return Err("flow.not_idle".into());
            }
            self.check_target(&live).map_err(|e| e.message)?;
            check_current()?;
            self.json(&["agent", "send-keys", &live.pane_id, "ctrl+u"])?;
            // Claude's CLI exits on /exit; the outer loop waits for the shell.
            self.request(&["agent", "prompt", &live.pane_id, "/exit"])
                .map_err(|e| e.message)?;
        } else if !live.agent.is_empty() {
            return Err("flow.not_idle".into());
        }
        let mut args = vec![
            "agent",
            "start",
            name,
            "--kind",
            "claude",
            "--pane",
            &target.pane_id,
            "--",
            // Pane is already the working directory; Claude has no -C equivalent.
            "--dangerously-skip-permissions",
        ];
        if let Some(id) = new_session {
            args.extend(["--session-id", id]);
        }
        if let Some(id) = resume {
            args.extend(["--resume", id]);
        }
        let model_args = settings.args_for(AgentKind::Claude);
        args.extend(model_args.iter().map(String::as_str));
        let deadline = Instant::now() + Duration::from_secs(20);
        let shell_process = live.process_id.clone();
        let mut started = false;
        let mut startup_error: Option<String> = None;
        let mut observed: Option<Target> = None;
        let mut answers = 0;
        loop {
            check_current()?;
            if !started {
                match self.json(&args) {
                    Ok(_) => started = true,
                    Err(error) if crate::herdr::agent_start_not_ready(&error) => {
                        // A consent dialog is up: the process runs, so keep polling.
                        started = true;
                        startup_error = Some(error);
                    }
                    Err(error) if super::agent_start_rejected_busy(&error) => {
                        startup_error = Some(error);
                    }
                    Err(error) => return Err(error),
                }
            }
            match self.inspect_pane(&target.workspace_id, &target.pane_id) {
                Ok((shell, info)) => {
                    if shell.terminal_id != target.terminal_id
                        || (!target.process_id.is_empty()
                            && shell.process_id.split(':').next()
                                != target.process_id.split(':').next())
                        || observed
                            .as_ref()
                            .is_some_and(|old| !old.same_identity(&shell))
                        || (!shell.agent.is_empty() && !crate::workflow::is_claude(&shell))
                    {
                        return Err("binding.identity_changed".into());
                    }
                    if crate::workflow::is_claude(&shell) && shell.process_id != shell_process {
                        observed.get_or_insert_with(|| shell.clone());
                        if shell.status == "blocked" {
                            // First-run consent: trust the folder, then the bypass warning.
                            if answers < 2
                                && self.answer_claude_dialog(&shell, &info, name, check_current)?
                            {
                                answers += 1;
                            } else {
                                return Err(startup_error
                                    .unwrap_or_else(|| "flow.unexpected_startup_blocker".into()));
                            }
                        } else if self.ready(&shell, &info) {
                            check_current()?;
                            return Ok(shell);
                        }
                    }
                }
                Err(error) if error == "binding.identity_unknown" => {}
                Err(error) => return Err(error),
            }
            if Instant::now() >= deadline {
                return Err(startup_error.unwrap_or_else(|| "flow.not_idle".into()));
            }
            thread::sleep(Duration::from_millis(150));
        }
    }

    /// Answers one known Claude consent dialog. Returns false when the screen is
    /// not one this app is willing to accept, so the caller fails instead of
    /// guessing. Never presses Enter on an unrecognized prompt.
    fn answer_claude_dialog(
        &self,
        target: &Target,
        info: &Value,
        name: &str,
        check_current: &dyn Fn() -> Result<(), String>,
    ) -> Result<bool, String> {
        if info["name"].as_str() != Some(name) {
            return Ok(false);
        }
        let explain = self.json(&["agent", "explain", name, "--json"])?;
        if explain["agent"].as_str() != Some("claude")
            || explain["state"].as_str() != Some("blocked")
            || !matches!(
                explain["matched_rule"]["id"].as_str(),
                Some("live_blocked_form" | "live_blocked_form_named_session")
            )
        {
            return Ok(false);
        }
        let bytes = self
            .output(&[
                "agent", "read", name, "--source", "visible", "--format", "text",
            ])
            .map_err(|error| error.message)?;
        let screen = String::from_utf8_lossy(&bytes);
        let screen = screen
            .replace(['·', '•', '–', '—'], "*")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .replace(" - ", " * ")
            .replace(" -", " *");
        let trust = screen.contains("Yes, I trust this folder");
        let bypass = screen.contains("Yes, I accept");
        // Exactly one known dialog, both defaulting to "No, exit".
        if trust == bypass || !screen.ends_with(DIALOG_TEXT_END) {
            return Ok(false);
        }
        let (current, current_info) = self.inspect_pane(&target.workspace_id, &target.pane_id)?;
        if !current.same_identity(target) || current_info["name"].as_str() != Some(name) {
            return Err("binding.identity_changed".into());
        }
        if current_info["state_change_seq"] != info["state_change_seq"] {
            return Err("flow.not_idle".into());
        }
        check_current()?;
        // Move off the default "No, exit" and confirm the affirmative option.
        self.json(&["agent", "send-keys", name, "down"])?;
        self.json(&["agent", "send-keys", name, "enter"])?;
        Ok(true)
    }

    pub(super) fn claude_prompt(
        &self,
        target: &Target,
        prompt: &str,
        check_current: &dyn Fn() -> Result<(), String>,
        received: &dyn Fn() -> Result<bool, String>,
    ) -> Result<(), SendError> {
        let fail = |message: String| SendError {
            message,
            uncertain: false,
        };
        check_current().map_err(fail)?;
        self.check_target(target)?;
        let deadline = Instant::now() + Duration::from_secs(15);
        let sequence;
        loop {
            check_current().map_err(fail)?;
            let (live, info) = self.inspect_pane(&target.workspace_id, &target.pane_id).map_err(fail)?;
            if !live.same_identity(target) {
                return Err(fail("binding.identity_changed".into()));
            }
            let state = super::codex_submit::SubmissionState::parse(&info)?;
            if state.ensure_idle().is_ok() {
                sequence = state.sequence;
                break;
            }
            if Instant::now() >= deadline {
                return Err(fail("flow.not_idle".into()));
            }
            thread::sleep(Duration::from_millis(200));
        }
        // Herdr sends the text and the delayed Enter as one ordered submission.
        crate::dispatch_trace::record("text", "transport_requested", None);
        self.request(&["agent", "prompt", &target.pane_id, prompt])?;
        let ack_deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if received().map_err(fail)? {
                return Ok(());
            }
            if let Ok((live, info)) = self.inspect_pane(&target.workspace_id, &target.pane_id) {
                if !live.same_identity(target) {
                    return Err(fail("binding.identity_changed".into()));
                }
                if let Ok(state) = super::codex_submit::SubmissionState::parse(&info) {
                    if state.sequence > sequence {
                        return Ok(());
                    }
                }
            }
            if Instant::now() >= ack_deadline {
                // Acceptance stays unproven; callers keep the dispatch unknown and
                // rely on the read-only receipt pass.
                return Ok(());
            }
            thread::sleep(Duration::from_millis(200));
        }
    }
}

#[cfg(all(test, windows))]
#[path = "herdr_claude_tests.rs"]
mod tests;
