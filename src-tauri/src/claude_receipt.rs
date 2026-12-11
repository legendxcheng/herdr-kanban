//! Bounded, read-only Claude Code receipt evidence.
//!
//! Claude stores transcripts at `~/.claude/projects/<cwd escaped>/<uuid>.jsonl`.
//! The directory name derives from the working directory, which a Target does
//! not carry, so the session file is located by the UUID alone. The record shape
//! (`type`, `message.content`, `timestamp`) is documented by Claude Code as an
//! internal format that may change between releases; this reader is pinned to
//! the 2.1.x shape and should be revisited on a major upgrade.
use super::Cli;
use crate::workflow::{PromptReceipt, Target};
use chrono::{DateTime, FixedOffset, Utc};
use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};

const MAX_TAIL: u64 = 16 * 1024 * 1024;

impl Cli {
    pub(super) fn read_claude_prompt_receipt(
        &self,
        target: &Target,
        prompt: &str,
        after: &str,
        expected: Option<&str>,
    ) -> Result<Option<PromptReceipt>, String> {
        if !crate::workflow::is_claude(target) {
            return Ok(None);
        }
        // Kanban pins the conversation UUID itself, so the expected ID is the
        // only acceptable source of evidence.
        let Some(id) = expected else {
            return Ok(None);
        };
        uuid::Uuid::parse_str(id).map_err(|_| "flow.session_invalid")?;
        let Some(root) = claude_projects() else {
            return Ok(None);
        };
        let Some(path) = find_session(&root, id) else {
            return Ok(None);
        };
        let after = DateTime::parse_from_rfc3339(after).map_err(|_| "dispatch.verify_required")?;
        let receipt = read_receipt(&path, prompt, after, Utc::now().fixed_offset());
        Ok(receipt.map(|timestamp| PromptReceipt {
            session_id: id.to_string(),
            evidence: format!("Claude session {id}: exact user message accepted at {timestamp}"),
        }))
    }
}

fn claude_projects() -> Option<PathBuf> {
    std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
                .filter(|s| !s.is_empty())
                .map(|home| PathBuf::from(home).join(".claude"))
        })
        .map(|root| root.join("projects"))
}

/// `~/<config>/projects/<escaped cwd>/<uuid>.jsonl`; the escaped directory is
/// not predictable from a Target, so every project directory is checked.
fn find_session(projects: &Path, id: &str) -> Option<PathBuf> {
    let entries = std::fs::read_dir(projects).ok()?;
    let file = format!("{id}.jsonl");
    let mut scanned = 0;
    for entry in entries.flatten() {
        scanned += 1;
        if scanned > 4096 {
            return None;
        }
        if !entry.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let path = entry.path().join(&file);
        if path.is_file() {
            return Some(path);
        }
    }
    None
}

fn read_receipt(
    path: &Path,
    prompt: &str,
    after: DateTime<FixedOffset>,
    before: DateTime<FixedOffset>,
) -> Option<String> {
    let file = File::open(path).ok()?;
    let mut reader = BufReader::new(file.take(MAX_TAIL));
    let mut line = String::new();
    let mut found: Option<String> = None;
    loop {
        line.clear();
        let read = reader.read_line(&mut line).ok()?;
        if read == 0 {
            break;
        }
        let Ok(row) = serde_json::from_str::<serde_json::Value>(&line) else {
            // A partially written tail line is not evidence either way.
            continue;
        };
        if row["type"] != "user" || row["isSidechain"] == true {
            continue;
        }
        if message_text(&row["message"]["content"]).as_deref() != Some(prompt) {
            continue;
        }
        let Some(timestamp) = row["timestamp"]
            .as_str()
            .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
        else {
            continue;
        };
        if timestamp < after || timestamp > before {
            continue;
        }
        if found.is_some() {
            // Two identical messages in the window are ambiguous.
            return None;
        }
        found = Some(timestamp.to_rfc3339());
    }
    found
}

fn message_text(content: &serde_json::Value) -> Option<String> {
    match content {
        serde_json::Value::String(text) => Some(text.clone()),
        serde_json::Value::Array(blocks) => {
            let mut parts = Vec::new();
            for block in blocks {
                if block["type"] == "text" {
                    if let Some(text) = block["text"].as_str() {
                        parts.push(text.to_string());
                    }
                }
            }
            Some(parts.join(""))
        }
        _ => None,
    }
}

#[cfg(test)]
#[path = "claude_receipt_tests.rs"]
mod tests;
