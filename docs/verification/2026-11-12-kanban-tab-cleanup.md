# kanban Tab 反向扫描清理

日期：2026-11-12。

## 已实现行为

全局“清理未绑定会话”从已登记机器配置的 Herdr session 枚举所有 Workspace，再读取各 Workspace 的唯一 `kanban` Tab 及其 Pane。范围不依赖侧栏可见性、任务是否存在或 Agent 列表。InProgress 绑定保留；无绑定、仅绑定 Todo／Done 任务和无 Agent 的 shell 都可清理。正在执行的启动／派发／完成及 Herdr `launch_pending` 窗口暂缓。其他 Tab 不进入全局清单。

预览事务新增 `session_cleanup_item_tabs` 保存每项原 Tab ID。执行时仍检查全库绑定、在途操作及进程身份；最终关闭前在本机或 SSH 目标电脑检查原 Tab 仍为该 Workspace 的唯一 `kanban` Tab，Pane 未移走、未替换、未开始新启动。未知关闭只核实，显式重试仍使用原 Tab。旧版本没有 Tab 范围的清单须重新扫描，仍允许只读核实原结果。单资源显式处理及删除卡片后的回收沿用原目标范围，普通完成及旧单 Workspace 空闲清理没有改成全局扫描。

## 回归证据

先修改 Workflow 回归中的 shell 预期，再运行：

```powershell
cargo test --manifest-path src-tauri/Cargo.toml --offline --locked --lib global_confirmation_closes_unbound_agents_and_shells -- --test-threads=1
```

修改前失败：实际清单 2 项、预期 3 项，确认 shell 被漏掉。修改后通过。

新增覆盖：其他 Tab 排除、扫描后移动、扫描后新绑定、Done／Todo 绑定、无任务残留、旧清单兼容、在途操作、逐 Pane 读取失败、同名 Tab 歧义、缺少 Tab、shell 无 Agent 记录，以及关闭前出现新启动。CLI 测试通过脚本替身执行真实 CLI 解析与最终关闭边界；它不代表真实桌面验收。

- 完整串行 Rust：436 passed、0 failed、45 ignored；本次清理相关常规用例 24 项通过。显式真实验收单独执行，不计入常规通过数量。
- 前端清理交互 3 项通过，`npm run build`（含 TypeScript 检查）通过，保留已有大 chunk 提示。
- `cargo build --manifest-path src-tauri/Cargo.toml --offline --locked --features tauri/custom-protocol` 通过，保留已有未使用代码提示。
- `git -c core.whitespace=cr-at-eol diff --check` 通过。共享工作区既有侧栏排序修改保留；上述完整 Rust／构建结果包含当时工作区。

## 真实本机验证

显式 ignored 用例 `herdr::session_cleanup::tests::live_reverse_cleanup_closes_unbound_shells_and_keeps_bound_and_other_tabs` 使用真实 Herdr、内存 SQLite 和两个临时 Workspace；适配器只向 Workflow 暴露本次创建的 Workspace，未打开用户任务数据库。

- 共扫描 `kanban` Tab 内 6 个真实 shell 窗口。
- 关闭 4 个无绑定／仅绑定 Done 的窗口，确认原 Pane 消失及记录的进程退出。
- 保留 2 个绑定 InProgress 的窗口。
- 两个 Workspace 各自其他 Tab 的窗口未进入清单，保持存在。
- 无提示词派发；验证后关闭本次创建的两个 Workspace，清理成功。

本机结果：PASS。运行使用 `HERDR_ENV=1`、`KANBAN_REVERSE_CLEANUP_ACCEPTANCE=1`，通过上述用例加 `--ignored --nocapture --test-threads=1` 执行。该轮验证真实 shell 和绑定规则；真实工作中 Codex、原生桌面点击与完整历史会话恢复不在本次用例范围内。

## 真实 SSH 验证

同一用例通过已登记的 devpc profile、当前源码构建的 helper 和独立内存数据库执行。仅在测试库导入机器配置，并将本机标为停用，避免测试扫描用户本机的 Workspace；实际关闭范围仍仅为本次创建的两个远端 Workspace。helper 采用正式内容寻址部署，不安装桌面应用或替换 Herdr server。

SSH 结果：PASS。扫描 6 项，关闭 4 项、保留 2 项 InProgress，两个其他 Tab 的原窗口保持存在，所有关闭目标确认 Pane 消失及记录进程退出。全局结果明确列出测试库中停用的 Local，未将其报告为已清理。测试的两个远端 Workspace 已关闭，清理成功；未发送提示词。

复现使用同一 ignored 用例，并设置 `KANBAN_REVERSE_CLEANUP_MACHINE` 为目标 profile ID、`KANBAN_REVERSE_CLEANUP_HELPER` 为本次构建的 `kanban.exe`、`KANBAN_REVERSE_CLEANUP_CWD` 为远端有效目录。该用例会创建和关闭两个临时 Workspace，应显式执行。最终结果标识：本机批次 `b49e3d3f-0d93-4656-a155-bbd6d5863948`；SSH 批次 `b81ccabe-bd92-47ff-9450-84a2e80dbed8`。

## 交付边界

源码与文案已调整。本轮功能验收未安装应用或清理用户业务 Workspace；后续提交与打包状态以 Git 记录及构建产物清单为准。历史对话文件保留。外部 Herdr 操作仍不受本应用 SQLite 锁原子控制，临近关闭核验不等于跨进程原子关闭。
