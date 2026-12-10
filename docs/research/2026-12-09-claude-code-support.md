# 让 Herdr Kanban 支持 Claude Code：改造研究

日期：2026-12-09。状态：研究阶段，未修改产品代码。本文给出可实施方案、分阶段建议与未验证边界。

## 结论摘要

可行，且比预期容易：Herdr 0.9.5 已原生支持 `--kind claude`，`herdr agent prompt` 对 Claude 可直接投递并等待 idle，`agent get` 能给出 `interactive_ready`。真正的工作量不在"能不能启动"，而在三处 Codex 专有逻辑需要各自找对应实现：

1. **启动期有两个阻塞对话框**（工作目录信任、Bypass 权限免责声明），默认选项都是"退出"，必须显式应答，否则首次在未信任目录启动会直接失败。
2. **会话 ID 的来源不同**。Codex 由 CLI 在 `agent_session` 里上报；Claude 只有装了 `herdr integration install claude` 才会由 SessionStart hook 上报。替代方案是 Kanban 自己生成 UUID 并用 `--session-id` 预置，这样无需任何 hook。
3. **回执核验要换数据源**。Codex 读 `CODEX_HOME` 的会话 JSONL；Claude 读 `~/.claude/projects/<转义 cwd>/<uuid>.jsonl`，字段结构完全不同。另有一条更干净的替代路径：用 `--settings` 为单次会话注入 `UserPromptSubmit` hook，直接拿到提交的正文。

模型目录是唯一没有等价物的能力：Claude Code 没有 `codex debug models` 这种 JSON 目录命令。

## 证据边界

| 项 | 版本 / 来源 | 说明 |
|---|---|---|
| Herdr | 0.9.5，本机 `herdr.exe` 实测 | 另用独立 session `kprobe` 做过端到端启动、提交、阻塞检测；结束后已停止并删除该 session |
| Claude Code | 2.1.282，`C:\Users\Administrator.DESKTOP-09JQGNK\.local\bin\claude.exe` | CLI 行为均在隔离临时目录实测 |
| Codex | 0.174.0 | 仅作对照，未改动 |
| 仓库 | `G:\herdr-kanban`，main 分支当前工作区 | 只读核对，未修改 |

"实测"指本机命令输出；"文档"指官方文档；"推断"指由代码/字符串分析得出但未端到端验证，文中均单独标注。

本次探测对真实配置产生的副作用已还原：`~/.claude/settings.json` 中新增的 `skipDangerousModePermissionPrompt` 已删除，`~/.claude.json` 中临时目录的信任条目已移除（项目数回到 108）。

## 一、Herdr 侧：原生支持情况

### 1.1 启动

`herdr agent start <name> --kind <KIND> --pane <ID> [--timeout MS] [-- <agent-args>]`，`--kind` 的合法值包含 `claude`（同组还有 codex、gemini、cursor、copilot 等 25 种）。

- 实测：`agent start probe2 --kind claude --pane w1:p3 -- --dangerously-skip-permissions` 成功，最终 `agent_status=idle`、`interactive_ready=true`。
- kind 决定 Herdr 使用的"规范可执行文件名"，`--` 之后的参数原样透传。进程信息为 `claude.exe --dangerously-skip-permissions`，工作目录取 pane 的 cwd。
- 与 Codex 的关键差异：**Claude 没有 `-C` 参数**（`claude -C /tmp` 报 `unknown option '-C'`），工作目录只能靠 pane 的 cwd。Kanban 现在给 Codex 追加 `-C <cwd>`，换成 Claude 时这条必须去掉。

来源：`herdr agent start --help`；https://herdr.dev/tui/docs/cli-reference/

### 1.2 状态检测

状态来自屏幕解析，不是 hook：Herdr 的检测清单 `%LOCALAPPDATA%\herdr\agent-detection\remote\claude.toml`（版本 2026.10.11.1）用 OSC 标题与底部若干行的正则判定 working/blocked/idle。

`herdr agent explain <pane> --json` 可看到命中规则，例如本机运行中的 Claude 面板为 `osc_title_working`（证据 `"◐ Claude Code"`），blocked 时命中 `live_blocked_form`。

**清单里没有信任对话框规则**（对比 codex.toml 有 `trust_directory`），所以 Claude 的信任对话框只会落到通用 `live_blocked_form`，只能靠"Enter to confirm · Esc to cancel"这类页脚识别，无法从规则 id 判断是哪种对话框。这是 Kanban 要自己做内容识别的原因。

### 1.3 提示词投递

实测 `herdr agent prompt probe3 "say TUIOK" --wait --until idle --timeout 60000` 成功，屏幕出现回复且回到 idle，`completion_seq` 递增。也就是说 Claude 这一侧**不需要**复刻 Codex 的 `send-text → Right → Escape → Enter` 四步：Right/Escape 是为 Codex 的 `$skill` 候选弹层加的，对 Claude 反而有风险（Escape 会打断或关闭对话框）。

### 1.4 会话 ID 上报

`agent get` 只有在"官方集成上报过"时才会带 `agent_session` 对象：

```json
{"agent":"claude","kind":"id","source":"herdr:claude","value":"<uuid>"}
```

- 未装集成时该字段**整个缺失**（实测：`agent start` 起来后 `agent_session` 为 `None`，即使已经在同一 pane 成功提交过提示词）。
- 手工调用 `herdr pane report-agent-session <pane> --source herdr:claude --agent claude --agent-session-id <uuid>` 后，`agent_session` 立即出现。说明上报通道本身没问题，缺的是 hook 触发。
- `herdr integration install claude` 写入两个文件（本机装到临时 `CLAUDE_CONFIG_DIR` 验证）：
  - `hooks/herdr-agent-state.ps1`（Windows 版，集成版本 11）
  - `settings.json` 里注册 `SessionStart`，matcher 为 `^(startup|resume|clear|compact|fork)$`
- hook 内容：读 stdin 的 hook 载荷，仅当 `HERDR_ENV=1`、有 `HERDR_PANE_ID`、`hook_event_name=SessionStart`、有 `session_id` 时，调用 `herdr pane report-agent-session`，并把 `transcript_path` 作为 `--agent-session-path` 上报。

未验证：探测时用 `pane split --env CLAUDE_CONFIG_DIR=...` 注入临时配置目录后，未观察到 SessionStart hook 真正触发（临时目录下的 `sessionstart.jsonl` 为空）。无法确定是 agent 进程未继承该环境变量，还是 hook 在该配置源下未加载。**要在默认 `~/.claude` 下重测**，或直接不依赖它（见 3.2）。

来源：https://herdr.dev/tui/docs/integrations/ ；`herdr integration status`、`herdr pane report-agent-session --help`；本机 hook 脚本原文。

## 二、Claude Code CLI 侧：与本项目相关的行为

### 2.1 启动与会话 ID

| 需求 | 参数 | 实测结论 |
|---|---|---|
| 指定会话 ID | `--session-id <uuid>` | 必须是合法 UUID（`notauuid` → `Error: Invalid session ID. Must be a valid UUID.`）；同目录重复使用已存在的 ID → `Session ID ... is already in use.`（退出码 0） |
| 恢复会话 | `--resume <uuid>` | 可追加轮次；不存在的 ID → `No conversation found with session ID: ...` |
| 同时指定 | `--resume X --session-id Y` | 报错，必须加 `--fork-session` |
| 继续最近 | `-c/--continue` | 空目录下也可用（会新建） |

**这条对方案最关键**：`--session-id` 是"新建会话"语义，Kanban 完全可以在启动前自己生成 UUID 并写入数据库，之后用 `--resume <同一个 UUID>` 恢复。这样会话身份不依赖 Herdr 集成，也不依赖屏幕解析。

### 2.2 权限与启动阻塞

`--dangerously-skip-permissions` 等价于 `--permission-mode bypassPermissions`。交互式首次启动有两道确认（实测截屏文本）：

```
Quick safety check: Is this a project you created or one you trust?...
 ❯ No, exit
   Yes, I trust this folder
 Enter to confirm · Esc to cancel
```

```
WARNING: Claude Code running in Bypass Permissions mode
 ❯ No, exit
   Yes, I accept
 Enter to confirm · Esc to cancel
```

- 两个对话框**默认都停在"退出"**。直接发 Enter 会退出会话，必须 `down` 后 `enter`（已实测：两道都接受后进入 `idle`）。
- 信任状态持久化在 `~/.claude.json` 的 `projects["<path>"].hasTrustDialogAccepted`。本机 108 个项目中 100 个已信任。
- 只在交互式出现；`-p` 或 stdout 非 TTY 时跳过（`claude --help` 对 `-p` 的说明明确写了这一点）。因此"用 `-p` 预热一次以建立信任"行不通。
- 结论：Kanban 首次在未信任目录启动 Claude 时**必须**处理这两道对话框，否则自动启动会失败。两条路线：
  - (a) 识别到该阻塞画面时，按白名单发送 `down` + `enter`（类似现有 `skip_startup_update` 的做法：先核对 `agent explain` 的规则，再核对可见文本，再核验身份后发键）；
  - (b) 直接写 `~/.claude.json` 预置信任——会改用户全局配置，不推荐作为默认行为。

> 注意 `~/.claude/settings.json` 的 `skipDangerousModePermissionPrompt` 只能免掉第二道（Bypass 免责），免不掉第一道（信任）。

### 2.3 模型与思考强度

- `--model <alias|full-id>`：别名如 `fable`/`opus`/`sonnet`/`haiku`/`opusplan`，或完整模型名。
- `--effort <low|medium|high|xhigh|max>`：非法值只警告并用默认（`Warning: Unknown --effort value 'bogus' — ignoring it`），不会报错。
- **没有 JSON 模型目录命令**。`claude --help` 的子命令是 agents/attach/auth/auto-mode/doctor/gateway/import/install/logs/mcp/plugin/project/respawn/rm/setup-token/stop/ultrareview/update，没有 models/debug。
- `claude doctor` 不列模型；`claude -p "/model"` 能打印可用别名，但输出是给人看的散文，不适合解析。

### 2.4 会话记录（回执核验的数据源）

路径规则（实测）：`~/.claude/projects/<cwd 中所有非字母数字字符替换为 `-`>/<session-uuid>.jsonl`

| cwd | 目录名 |
|---|---|
| `G:\herdr-kanban` | `G--herdr-kanban` |
| `...\Temp\proj a.b` | `...-Temp-proj-a-b` |
| `...\Temp\esc(Cap)paren@at#hash` | `...-Temp-esc-Cap-paren-at-hash` |
| 超过 200 字符 | 截断后拼 `-<hash>`（二进制字符串分析，未实测） |

记录结构（实测，TUI 与 `-p` 一致）：

```json
{"type":"user","message":{"role":"user","content":"正文"},
 "uuid":"...","parentUuid":"...","sessionId":"...","timestamp":"2026-12-09T03:33:59.291Z",
 "origin":{"kind":"human"},"entrypoint":"cli","cwd":"...","version":"2.1.282"}
```

- `message.content` 可能是字符串，也可能是内容块数组。
- 非消息行会混入：`mode`、`permission-mode`、`attachment`、`last-prompt`、`file-history-snapshot` 等，解析时要按 `type` 过滤。
- 同目录多个 Claude 进程**互不干扰**（实测两个不同 `--session-id` 并发正常，各自一份 jsonl）。

### 2.5 Hook（可作为回执与完成事件的证据）

实测载荷（`UserPromptSubmit`）：

```json
{"session_id":"...","transcript_path":"...jsonl","cwd":"...",
 "prompt_id":"...","permission_mode":"bypassPermissions",
 "hook_event_name":"UserPromptSubmit","prompt":"<提交的正文原文>"}
```

`Stop` 载荷带 `session_id`、`prompt_id`、`stop_hook_active`、`background_tasks`、`effort`；`SessionEnd` 带 `reason`。

**`--settings <file-or-json>` 可以按单次会话注入 hook**（实测：不写进任何全局配置，只给这一次启动加 `UserPromptSubmit` hook，成功收到正文回执）。这给 Kanban 提供了一条完全自持、不依赖用户配置的回执通道，比解析 transcript 更直接。

### 2.6 其他

- 工作目录：无 `-C`；有 `--add-dir`（追加目录，路径不存在会报错，网络路径被拒绝）。
- 技能发现：`~/.claude/skills/<name>/SKILL.md`、项目 `.claude/skills/...`；`.agents/skills` **不是**发现位置（二进制中的 `.agents/skills` 只出现在 `claude import` 从 Cursor 导入的代码路径里）。本仓库的技能实际是靠 `AGENTS.md` 让模型自己 Read 的。
- `@` 文件引用：TUI 有自动补全，插入的是 `@相对路径`；`@"含 空格.txt"` 带引号可用（实测能读到内容）。

## 三、改造方案

### 3.0 现状：耦合面有多大

`src-tauri/src` 下 76 个文件提到 codex；非测试代码里 12 处直接比较 `agent == "codex"`，没有任何 agent 类型枚举。数据库层面：

- `task_sessions.codex_session_id`（`db.rs:87-90`，被约 20 处引用，含 3 个触发器）
- `task_codex_settings` / `last_codex_settings` / `start_codex_settings` / `workspace_codex_settings` / `codex_catalog_cache`（迁移 15、20）
- **没有 CHECK 约束编码 codex**，也没有 `tasks.agent` 列

好消息：`Target.agent` 本来就是自由字符串（`workflow.rs:14`），而 `Herdr` trait（`workflow.rs:57-294`）已经是事实上的适配器边界。坏消息：`prepare_codex*`、`codex_catalog`、`prompt_receipt` 等方法名把 Codex 写死在里面。

### 3.1 第一步：引入 agent 类型，收敛比较点

```rust
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AgentKind { Codex, Claude }

impl Target {
    pub fn kind(&self) -> Option<AgentKind> { /* 由 self.agent 映射 */ }
}
```

- 新增 `is_codex(t)` / `is_claude(t)`，把 12 处字面量比较替换掉：`herdr_codex.rs:58,211,215,251,335,413,424,444`、`codex_receipt.rs:56`、`idle_cleanup.rs:137`、`herdr_idle_cleanup.rs:34`、`lifecycle.rs:381,508`、`startup_prompt.rs:155`、`herdr_startup_prompt.rs:35`、`first_prompt.rs:39`、`task_view.rs:34`。
- `session_cleanup.rs:476`（`agent != "shell"`）本来就是类型无关的，可以作为正面范例。
- 这一层**不需要数据库迁移**：`target_json` 里存的还是字符串。

### 3.2 第二步：会话身份（推荐"Kanban 自己生成 UUID"）

新任务启动时：

1. 生成 UUID，写入 `task_sessions`（建议把列名 `codex_session_id` 保留或迁移为 `agent_session_id`；改名需同步 3 个触发器 `session_resources.rs:29-56`、`task_reset.rs:115`）。
2. 启动参数带 `--session-id <uuid>`。
3. 后续恢复用 `--resume <uuid>`（不能同时给 `--session-id`）。

优点：不依赖 Herdr 集成、不依赖屏幕解析、不需要读别人的配置目录。
缺点：如果用户在 pane 里手工起了一个会话（Kanban 没参与启动），Kanban 拿不到它的 ID。这种"接管已有 pane"的场景才需要 Herdr 的 `agent_session`，届时作为可选增强：启动时探测 `herdr integration status`，缺失就提示用户安装或降级为"仅屏幕状态"。

`session_id()` 当前实现是 `read_codex_session`（进程 argv 解析 + 进程锁），Claude 分支可以直接返回数据库里的已知 UUID，但要保留"进程身份未变"的校验（`Target.process_id` 对比），避免 pane 被复用后误判。

### 3.3 第三步：启动流程

把 `prepare_codex_session`（`herdr_codex.rs:34-133`）拆成 `prepare_agent_session(kind, ...)`：

| 环节 | Codex 现状 | Claude 需要 |
|---|---|---|
| 已有同进程旧 agent | `ctrl+u` 清行 + `/quit` | `ctrl+u` + `/exit` + Enter（二进制里有 `/exit`，没有 `/quit` 字样；文档称 `/quit` 是别名） |
| 启动命令 | `agent start <name> --kind codex --pane <id> -- --no-daemon --dangerously-bypass-approvals-and-sandbox [resume <uuid>] -C <cwd> [--model X] [-c model_reasoning_effort="Y"]` | `agent start <name> --kind claude --pane <id> -- --dangerously-skip-permissions [--resume <uuid>] [--model X] [--effort Y]`。**无 `-C`**，cwd 由 pane 决定；无 `--no-daemon` |
| 就绪等待 | 10s 轮询 `inspect_pane` + `ready()` | 同样适用；`ready()` 需接受 `agent=="claude"` 且 `interactive_ready==true` |
| 启动阻塞 | `skip_startup_update` 处理 Codex 的 Update 弹窗 | 新增：识别信任对话框 / Bypass 免责声明，按白名单 `down`+`enter`；无法识别时以明确错误码失败，不猜 |

建议给 `ready()` 改为 `matches!(target.agent.as_str(), "codex" | "claude")`，并统一 `interactive_ready` 语义——实测 Claude 启动后确实会给 `interactive_ready: true`，与 Codex 一致。

`codex_launcher.rs`（argv 直启 + PowerShell `--codex-start`）这条路对 Claude 不是必需的：Claude 的位置参数 prompt 就是首条用户消息，但那会绕过 Kanban 统一的首次提示词流程。建议 Claude 一律走 `agent start` + `agent prompt`，先不移植 launcher。

### 3.4 第四步：提交

`herdr_codex_submit.rs` 里可复用的部分是通用的：状态观察、`state_change_seq` 确认、重试窗口、`dispatch_trace`。需要按 kind 分叉的是：

| 步骤 | Codex | Claude 建议 |
|---|---|---|
| 正文写入 | `pane send-text` + CRLF→LF→CR + bracketed paste | 先沿用同一编码（`send-text` 是原始终端输入，同一终端实现），**但需实测**长文本/多行；不要照搬结论 |
| Right 键 | 关闭 `$skill` 候选 | **不发**。Claude 用 `/` 触发技能，Right 无意义 |
| Escape | 关闭技能候选 | **不发**。会关掉或打断对话框 |
| Enter | 一次 | 一次 |

即 Claude 的提交流程应退化为 `send-text → (可选确认) → enter`，比 Codex 简单，但要重新做一次真实 Windows Herdr 的文本完整性验收（短文本、长文本、多行、中文、含引号）。

### 3.5 第五步：回执核验

两条路，建议**先做 A，把 B 作为增强**：

**A. Transcript 只读核验**（对应 `codex_receipt.rs`）

- 路径：`~/.claude/projects/<escaped cwd>/<uuid>.jsonl`。
- 判定：存在 `type=="user"` 且 `message.content` 归一化后与派发正文完全相等、`timestamp >= 派发时间`、且唯一（重复视为歧义）。
- 与 Codex 版相同的约束：只读、限大小、读取前后复核 `session_id`/进程身份、缺失/截断/歧义都返回"未确认"而不是失败。

**B. `--settings` 注入提交回执 hook**

- Kanban 生成一份临时 settings JSON，挂 `UserPromptSubmit` hook，把 `{session_id, prompt_id, prompt, cwd}` 追加到 Kanban 自己的回执文件。
- 优点：正文原文直接到手，不依赖 JSONL 格式稳定（官方明确说过 transcript 格式属于内部实现）。
- 代价：启动参数多一个 `--settings`，需要保证该文件生命周期与 operation 绑定。

**顺带能拿到更可靠的"完成"信号**：`Stop` hook 比屏幕解析可靠。可作为 3.6 的后续增强，但会改变现有"状态来自 Herdr"的架构，建议二期。

### 3.6 第六步：模型与思考强度

这是唯一没有直接对应物的能力。建议：

1. 新增按 kind 的静态能力表：Claude 的 `models` 为固定别名集合（`fable/opus/sonnet/haiku/opusplan` 等，可在代码里维护并随版本更新），`efforts` 为 `low/medium/high/xhigh/max`。
2. Claude 分支**不做**网络/进程目录查询，直接校验 `--model` 在白名单、`--effort` 在枚举内；非法值前端阻止保存（因为 CLI 本身只警告不报错，`Settings::validate` 必须自己把关）。
3. 参数渲染分叉：`codex_settings::Settings::args()`（`codex_settings.rs:26-38`）改为按 kind 生成：
   - Codex：`--model X`、`-c model_reasoning_effort="Y"`
   - Claude：`--model X`、`--effort Y`
4. 数据表：新增 `kind` 维度的最干净做法是把四张 `*_codex_settings` 表合并为 `task_agent_settings(task_id, kind, model, effort)` 之类；保守做法是并行加 `task_claude_settings` 等。**需要迁移**（当前最新是 22）。建议选合并方案，一次性把 `codex_catalog_cache` 也归到 kind 维度。

### 3.7 第七步：前端与文案

| 位置 | 现状 | 改动 |
|---|---|---|
| `src/CodexSettingsSelect.tsx` | 整组件 | 改 `AgentSettingsSelect`，按 kind 决定可选值与提示 |
| `src/TaskFormDialog.tsx:42-77,140-144,196-198` | `codexSettings` 贯穿 dirty 基线、读最近值、保存 | 改名并增加"Agent 类型"选择（新建时） |
| `src/TaskCard.tsx:52,173` | 模型/强度 chip | 展示不变，可加 kind 前缀 |
| `src/types.ts:52-53,71-73,87` | `codex_settings` / `codex_settings_editable` / `codex_resume_locks` | 建议改为 `agent_settings` + `agent_kind`（需要后端同步改，属破坏性 IPC 变更） |
| `src/api.ts:45-51` | `last_codex_settings`、`codex_model_catalog` | 改为 `last_agent_settings(projectId, kind)`、`agent_model_catalog(projectId, kind)` |
| `src/locales/{en-US,zh-CN}.json` | 18 个含 Codex 语义的键（`flow.codex_required`、`machine.codex_unavailable`、`title.cli_failed`、`startup.native_codex_missing` 等） | 改成中性键名或按 kind 取文案；`machine.codex_unavailable` 目前未被引用，可借机清理 |

`i18n.test.ts` 目前不校验这些文案，改名风险主要在遗漏引用点。

### 3.8 第八步：技能与 @ 引用（语义有坑）

- **技能发现**：`skill_discovery.rs:74-81` 现在扫项目 `.agents/skills`、用户 `.agents/skills`、用户 `.codex/skills`、**整个用户 `~/.claude`**。缺的是项目级 `.claude/skills`，加一行即可（难度低）。注意现在扫"整个 ~/.claude"是因为要兼容旧路径，加了标准路径后可以只扫 `~/.claude/skills` + `~/.claude/plugins`，减少误扫。
- **技能序列化存在真实语义冲突**：`dispatchUtils.ts:48` 与 `images.rs:590-608` 对技能节点固定输出 `$技能名`，这是 Codex 语法。Claude Code 的触发方式是 `/技能名`，而且只有位于输入开头才算直接调用（正文中间出现的 `/name` 只是文本）。因此：
  - 不能只把 `$` 换成 `/`，还要考虑位置；
  - 建议一期先**不自动改写**，而是在派发前提示"当前 Agent 为 Claude，`$技能` 可能不会触发"；二期按 kind 输出并在必要时空格换行前置技能。
- **文件引用**：两边语义一致（都是裸相对路径，含空白才加引号），`prompt_reference.rs` 与 `dispatchUtils.ts` 可共用一个 kind 无关的实现。Claude 侧实测 `@"含 空格.txt"` 可用。

### 3.9 其他需要改的点

- `herdr_codex.rs:538-620` `codex_resume_command_session`：只认 `codex` 的 argv。Cliade 需要并行的 `claude_resume_command_session`（识别 `claude --resume <uuid>`）。
- `title_executable.rs` 只解析 codex 可执行文件；标题生成目前本地已切到 DeepSeek（`lib.rs:137`），但 `remote_helper.rs:223` 仍构造 `CodexTitleGenerator`。Claude 支持不要求改标题链，但远端 helper 的路径需要一并梳理。
- `images.rs:599` 图片提示词里写的是 Codex 的 `view_image` 工具名，需按 kind 参数化。
- `idle_cleanup.rs:137` / `herdr_idle_cleanup.rs:34` 只允许关闭 codex agent，需要加入 claude，否则 Claude 会话永远不算"可回收"。

## 四、分阶段实施建议

**阶段 1：类型与启动（最小可用）**
引入 `AgentKind`；`prepare_agent_session` 支持 claude；处理两道启动对话框；`ready()` 接受 claude；用 `--session-id` 预置会话 ID。
验收：新建任务 → 自动启动 Claude → 数据库有会话 ID → 界面显示 working/idle 正确。

**阶段 2：提交与回执**
按 kind 分叉提交按键；实现 Claude 版 transcript 回执核验；`dispatch_trace` 复用。
验收：手动派发 `unknown` 能不依赖人工核实自动补确认；连续三次短文本、长文本、多行、中文各一次，核对实际回复。

**阶段 3：设置与前端**
`Settings::args()` 分叉；静态模型/强度白名单；设置表按 kind 归并（迁移 23）；前端组件与 i18n 改名。
验收：新建任务可选 Agent 与参数；重启应用后 Workspace 默认值保留。

**阶段 4：技能与细节**
项目 `.claude/skills` 发现；技能序列化按 kind 处理；`view_image` 提示词参数化；idle 清理纳入 claude。
验收：技能候选可搜到；派发到 Claude 后模型确实调用了该技能。

## 五、风险与未验证项

1. **启动对话框的按键序列未在"真实 Kanban 自动启动"路径下验证**。本次是手工 `send-keys down/enter` 通过；Kanban 需要自己识别画面并在白名单内发键，识别错误的代价是退出会话。
2. **`herdr integration install claude` 的 hook 是否真的会触发，未确认**。探测中临时 `CLAUDE_CONFIG_DIR` 下未观察到 SessionStart 触发，原因未定位（环境变量继承 or 配置源）。方案已通过"自己生成 UUID"回避该依赖。
3. **Claude 的文本传输编码未验证**。Codex 那套 CRLF→CR + bracketed paste 是为 Codex 在 Windows 上的丢字问题打的补丁，不能假设 Claude 相同；需要单独做长短文本矩阵。
4. **transcript 格式被官方声明为内部实现**，可能随版本变化；路径转义规则（>200 字符截断加哈希）只做了二进制字符串分析，未实测。
5. **`--session-id` 的"已占用"行为**：同目录重复使用会失败且退出码为 0（错误走 stdout）。Kanban 需要按输出内容判定，不能只看退出码。
6. **模型别名会变**，静态白名单需要随 Claude Code 升级维护；这与"不做在线目录查询"的取舍应记录在 ADR。
7. **`/技能名` 的触发位置限制**可能改变用户提示词语义，属于产品决策，不是纯技术改造。

## 参考来源

- `claude --help`、`claude --version`（2.1.282）本机输出
- Herdr：`herdr agent start --help`、`herdr agent prompt --help`、`herdr pane report-agent-session --help`、`herdr integration status`、`herdr agent explain --json`、`agent-detection/remote/claude.toml`
- https://herdr.dev/tui/docs/cli-reference/
- https://herdr.dev/tui/docs/integrations/
- https://herdr.dev/tui/docs/agents/
- 本机实测：`~/.claude/projects/` 路径映射、transcript 记录结构、`UserPromptSubmit`/`Stop`/`SessionEnd` hook 载荷、`--settings` 注入、`--session-id`/`--resume` 行为、信任与 Bypass 对话框文本
- 仓库：`kanban_code_structure.md` §6.2.7/§6.3/§6.4/§6.4.1/§6.6.x；`src-tauri/src/{herdr_codex.rs,herdr_codex_submit.rs,codex_receipt.rs,codex_settings.rs,lifecycle.rs,workflow.rs,skill_discovery.rs}`；`src/{dispatchUtils.ts,CodexSettingsSelect.tsx,TaskFormDialog.tsx,api.ts,types.ts}`
