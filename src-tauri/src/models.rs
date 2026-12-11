use serde::{Deserialize, Serialize};

pub fn default_agent_kind() -> String {
    "codex".into()
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct Project {
    #[serde(default = "crate::machines::local_id")]
    pub machine_id: String,
    pub id: String,
    pub name: String,
    pub root_path: String,
    pub herdr_workspace: String,
    /// Linked ContextSwitcher task id (optional)
    pub cs_task_id: Option<String>,
    pub created_at: String,
    pub herdr_session: Option<String>,
    pub workspace_id: Option<String>,
    pub sync_status: String,
    pub directory_source: String,
    pub herdr_directory: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Todo,
    InProgress,
    Done,
}

impl TaskStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            TaskStatus::Todo => "todo",
            TaskStatus::InProgress => "in_progress",
            TaskStatus::Done => "done",
        }
    }
    pub fn from_str(s: &str) -> Self {
        match s {
            "in_progress" => TaskStatus::InProgress,
            "done" => TaskStatus::Done,
            _ => TaskStatus::Todo,
        }
    }
}

#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum TaskPriority {
    #[default]
    Normal,
    High,
    Urgent,
}

impl TaskPriority {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::High => "high",
            Self::Urgent => "urgent",
        }
    }
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct Task {
    #[serde(default)]
    pub title_generation: Option<crate::task_titles::TitleState>,
    #[serde(default)]
    pub execution_epoch: i64,
    /// Agent CLI this task launches: "codex" or "claude".
    #[serde(default = "default_agent_kind")]
    pub agent_kind: String,
    pub agent_settings: crate::codex_settings::Settings,
    pub agent_settings_editable: bool,
    pub priority: TaskPriority,
    pub archived_at: Option<String>,
    pub cleanup_required: bool,
    pub flow: Option<crate::lifecycle::Flow>,
    pub binding: Option<crate::workflow::Binding>,
    pub id: String,
    pub project_id: String,
    pub name: String,
    pub status: TaskStatus,
    /// Tiptap JSON string for the prompt content
    pub prompt_json: String,
    /// Resolved plain text snapshot (expanded @ and $) — set at dispatch time
    pub prompt_snapshot: Option<String>,
    pub dispatched_at: Option<String>,
    pub dispatched_to: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct DispatchRecord {
    pub task_id: String,
    pub target_workspace: String,
    pub target_agent: String,
    pub prompt_snapshot: String,
    pub dispatched_at: String,
}
