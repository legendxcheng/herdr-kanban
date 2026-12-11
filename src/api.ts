import { invoke, Channel } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { tr } from "./i18n";
import type {
  AgentSettings, AgentCatalog, AgentKind, AgentSnapshot, AgentDiagnostic,
  Machine, SavedMachine, EnrollmentStatus, WorkspaceChoices, NavigationState, Project, ProjectGitStatus, ProjectSnapshot, WorkspaceOperation, Task, TaskSummary, TaskPriority, FileEntry, SkillSearchResult, HerdrAgent, DispatchRecord,
} from "./types";

// Projects
export const listMachines = () => invoke<Machine[]>("list_machines");
export const savedMachines = () => invoke<SavedMachine[]>("saved_machines");
export const enrollMachine = (target: string, session: string, configureKey = false) => invoke<EnrollmentStatus>("enroll_machine", { target, session, configureKey });
export const enrollmentStatus = (operationId: string) => invoke<EnrollmentStatus>("enrollment_status", { operationId });
export const workspaceChoices = (machineId: string) => invoke<WorkspaceChoices>("workspace_choices", { machineId });
export const addExistingWorkspaces = (machineId: string, session: string, workspaceIds: string[]) => invoke<void>("add_existing_workspaces", { machineId, session, workspaceIds });
export const hideProject = (id: string) => invoke<void>("hide_project", { id });
export const navigationState = () => invoke<NavigationState>("navigation_state");
export const connectMachine = (profileId: string) => invoke<Machine>("connect_machine", { profileId });
export const renameMachine = (id: string, name: string) => invoke<void>("rename_machine", { id, name });
export const removeMachine = (id: string) => invoke<void>("remove_machine", { id });
export const listProjects = () => invoke<Project[]>("list_projects");
export const ensureLocalHerdr = (retry = false) => invoke<void>("ensure_local_herdr", { retry });
export const syncProjects = (machineId?: string) => machineId && machineId !== "local" ? invoke<ProjectSnapshot>("sync_projects", { machineId }) : invoke<ProjectSnapshot>("sync_projects");
export const projectGitStatuses = (projectIds: string[]) => invoke<ProjectGitStatus[]>("project_git_statuses", { projectIds });
export const moveProject = (projectId: string, beforeProjectId: string | null) =>
  invoke<ProjectSnapshot>("move_project", { projectId, beforeProjectId });
export const sidebarProjectOrder = () => invoke<string[]>("sidebar_project_order");
export const moveSidebarProject = (projectId: string, beforeProjectId: string | null) =>
  invoke<string[]>("move_sidebar_project", { projectId, beforeProjectId });
export const workspaceOperations = (machineId?: string) => machineId && machineId !== "local" ? invoke<WorkspaceOperation[]>("workspace_operations", { machineId }) : invoke<WorkspaceOperation[]>("workspace_operations");
export const dismissWorkspaceOperation = (operationId: string) => invoke<void>("dismiss_workspace_operation", { operationId });
export const createProject = (name: string, rootPath: string, operationId: string, machineId?: string) => invoke<Project>("create_project", { name, rootPath, operationId, ...(machineId && machineId !== "local" ? { machineId } : {}) });
export const updateProject = (id: string, name: string, fallbackPath: string | null) => invoke<Project>("update_project", { id, name, fallbackPath });
export const linkWorkspace = (projectId: string | null, workspaceId: string, fallbackPath: string | null, machineId?: string) => invoke<Project>("link_workspace", { projectId, workspaceId, fallbackPath, ...(machineId && machineId !== "local" ? { machineId } : {}) });
export const recoverWorkspace = (operationId: string, workspaceId: string | null = null) => invoke<Project>("recover_workspace", { operationId, workspaceId });
export const deleteProject = (id: string) => invoke<void>("delete_project", { id });

// Tasks
export interface ProjectCounts { project_id: string; todo: number; in_progress: number; done: number; today_done: number }
export const taskOverview = (projectIds: string[], dayStart: string, dayEnd: string) =>
  invoke<ProjectCounts[]>("task_overview", { projectIds, dayStart, dayEnd });
export const listTasks = (projectId: string) => invoke<Task[]>("list_tasks", { projectId });
export const boardTasks = (projectIds: string[]) => invoke<Task[]>("board_tasks", { projectIds });
export const taskSummary = (projectIds: string[]) => invoke<TaskSummary[]>("task_summary", { projectIds });
export const createTask = (projectId: string, priority: TaskPriority, promptJson: string, draftId?: string, agentSettings?: AgentSettings, agentKind?: AgentKind) =>
  invoke<Task>("create_task", { projectId, priority, promptJson, draftId, locale: document.documentElement.lang, ...(agentSettings ? { agentSettings } : {}), ...(agentKind ? { agentKind } : {}) });
export const retryTaskTitle = (id: string, requestId: string) => invoke<void>("retry_task_title", { id, requestId });
export const updateTask = (id: string, name: string | undefined, promptJson: string, priority: TaskPriority, draftId?: string, agentSettings?: AgentSettings) =>
  invoke<void>("update_task", { id, name, promptJson, priority, draftId, ...(agentSettings ? { agentSettings } : {}) });
export const lastAgentSettings = (projectId: string, kind: AgentKind = "codex") => invoke<AgentSettings>("last_agent_settings", { projectId, kind });
export const agentModelCatalog = (projectId: string, kind: AgentKind = "codex", refresh = false) => invoke<AgentCatalog>("agent_model_catalog", { projectId, kind, refresh });
export interface PromptImage { id: string; name: string; mime: string; bytes: number; width: number; height: number }
export const openImageDraft = (projectId: string, taskId?: string) => invoke<string>("open_image_draft", { projectId, taskId });
export const importPromptImage = (draftId: string, name: string, mime: string, data: string) => invoke<PromptImage>("import_prompt_image", { draftId, name, mime, data });
export const previewPromptImage = (draftId: string, imageId: string) => invoke<string>("preview_prompt_image", { draftId, imageId });
export const closeImageDraft = (draftId: string) => invoke<void>("close_image_draft", { draftId });
export const updateTaskStatus = (id: string, status: string) =>
  status === "done" ? completeTask(id, crypto.randomUUID()) : invoke<FlowOutcome>("update_task_status", { id, status });
export interface FlowOutcome { warning?: string | null }
export const startTask = (taskId: string, operationId: string) =>
  invoke<NonNullable<Task["flow"]>>("start_task", { taskId, operationId });
export interface StartChanged { project_id: string; task_id: string; operation_id: string }
export const onStartChanged = (onChange: (event: StartChanged) => void) =>
  listen<StartChanged>("task-start-changed", event => onChange(event.payload));
export const onTitleChanged = (onChange: (event: { project_id: string }) => void) =>
  listen<{ project_id: string }>("task-title-changed", event => onChange(event.payload));
export const completeTask = (taskId: string, operationId: string) =>
  invoke<FlowOutcome>("complete_task", { taskId, operationId });
export const recoverLifecycle = (taskId: string, operationId: string) =>
  invoke<void>("recover_lifecycle", { taskId, operationId });
export const deleteTask = (id: string) => invoke<void>("delete_task", { id });
export const resetTask = (task: Task, requestId: string) => invoke<Task>("reset_task", {
  id: task.id, expectedEpoch: task.execution_epoch ?? 0,
  flowId: task.flow?.operation_id ?? null, dispatchId: task.binding?.operation?.id ?? null, requestId,
});
export const archiveTask = (id: string) => invoke<void>("archive_task", { id });
export interface BatchTaskResult {
  succeeded: string[];
  skipped: { id: string; error: string }[];
  failed: { id: string; error: string }[];
}
export const archiveCompletedTasks = (projectId: string, taskIds: string[]) =>
  invoke<BatchTaskResult>("archive_completed_tasks", { projectId, taskIds });
export const deleteCompletedTasks = (projectId: string, taskIds: string[]) =>
  invoke<BatchTaskResult>("delete_completed_tasks", { projectId, taskIds });

// Discovery
export const searchFiles = (rootPath: string, query: string, projectId?: string, refresh = false) =>
  invoke<FileEntry[]>("search_files", { rootPath, query, ...(projectId ? { projectId } : {}), ...(refresh ? { refresh: true } : {}) });
export const searchSkills = (rootPath: string, query: string, projectId?: string, refresh = false) =>
  invoke<SkillSearchResult>("search_skills", { rootPath, query, ...(projectId ? { projectId } : {}), ...(refresh ? { refresh: true } : {}) });
export const prepareMentionSearch = (rootPath: string, projectId: string) =>
  invoke<void>("prepare_mention_search", { rootPath, projectId });
export const readFileContent = (absPath: string, projectId?: string) =>
  invoke<string>("read_file_content", { absPath, ...(projectId ? { projectId } : {}) });
export const readSkillContent = (skillMdPath: string, projectId?: string) =>
  invoke<string>("read_skill_content", { skillMdPath, ...(projectId ? { projectId } : {}) });

// Herdr
export const herdrListAgents = (projectId: string) =>
  invoke<HerdrAgent[]>("herdr_list_agents", { projectId });
export const herdrAgentSnapshot = (projectId: string) =>
  invoke<AgentSnapshot>("herdr_agent_snapshot", { projectId });
export const herdrAgentSnapshots = (projectIds: string[]) =>
  invoke<Record<string, { snapshot: AgentSnapshot | null; error: AgentDiagnostic | null }>>("herdr_agent_snapshots", { projectIds });
export const openAgentStatusLogs = () => invoke<void>("open_agent_status_logs");
export const dispatchToHerdr = (
  taskId: string, agentName: string, workspace: string, promptText: string, operationId: string, promptJson?: string,
) => invoke<DispatchRecord>("dispatch_to_herdr", {
  taskId, agentName, workspace, promptText, operationId, ...(promptJson === undefined ? {} : { promptJson }),
});
export const resolveDispatch = (taskId: string, operationId: string, sent: boolean, evidence: string) =>
  invoke<void>("resolve_dispatch", { taskId, operationId, sent, evidence });

export interface RecoveryStatus { task_id: string; operation_id: string; state: "recovering" | "needs_attention"; attempt: number; error: string }
export const taskRecoveryStatus = () => invoke<RecoveryStatus[]>("task_recovery_status");
export const retryTaskRecovery = (taskId: string, operationId: string) => invoke<void>("retry_task_recovery", { taskId, operationId });
export const continueFirstPrompt = (taskId: string, operationId: string, executionEpoch: number) =>
  invoke<NonNullable<Task["flow"]>>("continue_first_prompt", { taskId, operationId, executionEpoch });
export const repairBinding = (taskId: string, paneId: string) => invoke<void>("repair_binding", { taskId, paneId });
export interface TerminalOutput { kind: "closed" | "mode"; message: string }
export interface TerminalBounds { x: number; y: number; width: number; height: number; viewport_width: number; viewport_height: number; visible: boolean }
export const openTerminal = (taskId: string, connectionId: string, bounds: TerminalBounds, onOutput: (packet: TerminalOutput) => void) => {
  const output = new Channel<TerminalOutput>();
  output.onmessage = onOutput;
  return invoke<string>("terminal_open", { taskId, connectionId, bounds, output });
};
export const closeTerminal = (connectionId: string) => invoke<void>("terminal_close", { connectionId });
export const openWorkspaceTerminal = (projectId: string, connectionId: string, bounds: TerminalBounds, onOutput: (packet: TerminalOutput) => void, reconnect = false) => {
  const output = new Channel<TerminalOutput>();
  output.onmessage = onOutput;
  return invoke<string>("workspace_terminal_open", { projectId, connectionId, bounds, output, reconnect });
};
export const setTerminalBounds = (connectionId: string, bounds: TerminalBounds) => invoke<void>("terminal_bounds", { connectionId, bounds });

// Native folder picker (returns null if cancelled)
export const pickFolder = () => invoke<string | null>("pick_folder", { title: tr("folder.title") });
export interface IdleCleanupPreview { id: string; count: number; unresolved: string[] }
export interface IdleCleanupReport {
  id: string; closed: number; skipped: number; failed: number;
  items: { pane_id: string; state: string; error: string }[];
}
export const previewIdleCleanup = (projectId: string) => invoke<IdleCleanupPreview>("preview_idle_cleanup", { projectId });
export const executeIdleCleanup = (projectId: string, previewId: string) => invoke<IdleCleanupReport>("execute_idle_cleanup", { projectId, previewId });
export const idleCleanupResult = (projectId: string, previewId: string) => invoke<IdleCleanupReport>("idle_cleanup_result", { projectId, previewId });
