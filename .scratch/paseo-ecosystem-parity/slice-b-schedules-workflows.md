# 切片 B（Schedules、Heartbeats & Workflows）Paseo 生态深度对齐核对表

> 对照基准：`paseo/packages/server/src/server/schedule/*`、`paseo/packages/workflows/src/*`、`paseo/packages/app/src/screens/schedules-screen.tsx`、`paseo/packages/app/src/schedules/*`、`paseo/packages/app/src/components/schedules/*`
> 隔离红线：严禁触碰 `~/.paseo`、端口 `6767` 或用户 `~/.lyrel`，全部回归测试均使用 `tempfile` 临时目录与临时端口。

---

## 一、Heartbeat 后台定时调度与 Paseo 统一语义

- [x] **1.1 Cron 计算与持久化下次触发时间 (`crates/lyrel-daemon/src/heartbeat.rs`)**
  - 在 `HeartbeatRecord` 中新增向后兼容字段 `nextTriggerAt`（`Option<String>`）与 `lastError`（`Option<String>`）。
  - `HeartbeatStore::create` / `update` 使用 5 段式 cron 校验及 `next_cron_run_after` 校验 400 年可达性并计算 `next_trigger_at`。
  - 新增 `list_all`、`ensure_next_trigger_at`、`claim_due`（单次 SQLite 写事务内原子推进 `next_trigger_at` + `trigger_count` + `last_triggered_at`，防止重复触发）、`record_error`、`disable_for_agent`、`delete_for_agent`。
- [x] **1.2 后台 Cron Tick 调度循环 (`crates/lyrel-daemon/src/agent_manager.rs`)**
  - 实装 `AgentManager::start_heartbeat_scheduler(self: &Arc<Self>, shutdown: CancellationToken)`（幂等 `AtomicBool` 防重入，绑定 `daemon_shutdown`）。
  - 实装 `AgentManager::tick_heartbeats_once(now)`：检测宿主 Agent 是否仍存活（缺失/已归档/已关闭则自动停用对应 Heartbeat）；对旧版缺失 `nextTriggerAt` 的记录自动补算；到期后原子认领并投递 `[heartbeat] <prompt>`，发送 `AgentStream` `heartbeat_triggered` 实时事件更新前端计数与时间。
  - `archive_agent` / `close_agent` 时停用该 Agent 的 `HeartbeatStore` 记录；`delete_agent` 时清理其 `HeartbeatStore` 记录。
- [x] **1.3 `AgentSessionPane.tsx` & `HeartbeatPill.tsx` 双轨互通**
  - `AgentSessionPane.tsx` 同时拉取 `lyrel.heartbeat.list.request` 与 `schedule/list`（过滤 `targetKind === "existing_agent" && targetAgentId === agentId && status !== "completed"`）并按 ID 跟踪来源，在 `HeartbeatPill` 中统一展示并支持创建、编辑、启停、立即触发、删除。
  - 监听 `agent_stream` 中的 `heartbeat_triggered` 事件自动刷新 `HeartbeatPill`，并在列表行展示最近触发时间 `lastTriggeredAt` 与错误提示。

---

## 二、Schedules CRUD、运行历史、失败处理与 Daemon 持久化

- [x] **2.1 后端引擎与 Paseo 语义对齐 (`crates/lyrel-daemon/src/schedules.rs`)**
  - `ScheduleService::create` 幂等去重过滤掉 `Completed` 状态的旧记录（与 Paseo `matchesNameAndTarget` 一致），并在命中 `Paused` 记录时恢复为 `Active` 并重算 `next_run_at`。
  - `AgentManagerScheduleExecutor::execute`（`new_agent` 分支）在 `archiveOnFinish: true` 时等待生成 Agent 的回合达到 `Idle`/`Error`/`Closed` 后再归档，避免发送消息后立即中断运行中的回合，同时准确捕获失败状态并记录至运行日志与 `lastError`。
  - `execute_schedule_tool("schedules_create", ...)` 支持 `runOnCreate`；`execute_schedule_tool("schedules_update", ...)` 支持将 `maxRuns` / `expiresAt` 显式置 `null` 清除。
  - `NewAgent` / `ExistingAgent` 目标缺失恢复、`maxRuns` / `expiresAt` / `once` 收敛、`recover_interrupted_runs`、`sweep_orphaned_schedules` (`ScheduleTargetGoneError`) 及 `$LYREL_HOME/schedules/<8hex>.json` 原子持久化保持完整且经 E2E 验证。
- [x] **2.2 前端 UI 与表单对齐 (`src/automation/schedules/*`)**
  - `ScheduleForm.tsx` 补齐 `new_agent` 可选目标配置字段（`targetProvider`、`targetModel`、`targetModeId`），仅在 `new_agent` 模式显示 `archiveOnFinish` 开关，编辑模式清晰展示只读目标摘要及 legacy `every_ms` / `once` 提示横幅。
  - `SchedulesPage.tsx` 展示 `expiresAt` 元数据与 `ScheduleTargetGoneError` 失效提示；已完成（`completed`）任务不展示无意义的「立即运行」操作。
  - `ScheduleLogsView.tsx` 展示完整运行日志（`runId`、状态、起止时间、`agentId`、`error`）与重试恢复。

---

## 三、Workflows 创建、编辑、删除、执行、历史、失败处理与持久化

- [x] **3.1 `lyrel-workflows` 与运行时重启恢复 (`crates/lyrel-workflows/src/*`, `crates/lyrel-daemon/src/workflows_runtime.rs`, `triggers.rs`)**
  - `WorkflowMachine::unregister_workflow` 支持移除内存已注册定义。
  - `WorkflowRuntime::new` 启动时自动执行中断运行恢复（`recover_interrupted_runs`）：将重启前遗留 `AttemptStatus::Running` 或卡在 `RunStatus::Running` 的运行收敛为 `Failed`（`terminal_reason: "interrupted_by_restart"`，尝试记录错误 `"Interrupted by daemon restart"`），关闭关联未决 Gate，并出队后续排队 run；`Gate`/`Sleep`/`WaitWorkflow`/`Integration`/`Pending` 等待态跨重启保留。
  - 支持同时创建/编辑/保存 **Daemon 持久化定义**（`agent_storage_meta` 中 `workflow:def:<id>`，保留 `rawYaml`）和 **项目 `.lyrel/triggers/*.yml` 文件**；当提供 `projectRoot` 时，`list_definitions` 自动过滤已从磁盘删除的 trigger 缓存记录。
  - 新增 `triggers::delete_trigger` 及 `lyrel.workflow.definition.get.request` / `lyrel.workflow.definition.delete.request` 扩展 RPC，并在 `lyrel.workflow.definition.save.request` 中支持空 `projectRoot` 保存为 Daemon 持久化定义。
- [x] **3.2 前端面板与 Store 完整闭环 (`src/automation/workflows/*`)**
  - `store.ts` 接入 `getWorkflowDefinitionYaml`、`saveDaemonWorkflowDefinition`、`deleteWorkflowDefinition`、`startNewWorkflow`、`editWorkflow`、`deleteDefinition` 与 `saveDefinition(..., target)`。
  - `WorkflowsPanel.tsx` 新增「新建 Workflow」入口、定义卡片的「编辑」与「删除（含二次确认弹窗）」操作、Run 详情失败原因（`error` / `engineResult` / `terminalReason`）展示、Human Gate 审批与取消运行。
  - `WorkflowYamlValidator.tsx` 支持保存目标切换（项目 `.lyrel/triggers/` 或 Daemon 持久化）与编辑态文件名回填。

---

## 四、回归测试覆盖清单

- [x] `crates/lyrel-workflows` 单元测试（含 `unregister_workflow`、UTF-8 BOM `\u{FEFF}` 剥离）
- [x] `crates/lyrel-daemon/tests/slice6_ticket04_schedules_e2e.rs`（Schedules CRUD、去重、重启恢复、Heartbeat 后台 Cron 自动调度 & 归档停用 & 跨重启持久化、以及外部 `/mcp` 规范工具 `create_schedule`/`list_schedules` 均校验 `AutomationManage`）
- [x] `crates/lyrel-daemon/tests/slice6_ticket05_workflows_e2e.rs`（Workflows 创建/编辑/删除 Daemon 与项目触发器、中断运行重启恢复、Gate/取消/失败详情、受管 worktree `$LYREL_HOME/worktrees/<proj>/<wt>` 放行而 daemon 内部目录仍返回 `path_forbidden`、以及 UTF-8 BOM 触发器加载/获取/触发）
- [x] `src/automation/schedules/schedules_surface.test.tsx`（含 `new_agent` provider/model/mode 字段、`completed` 菜单项隐藏、`expiresAt` 展示测试）
- [x] `src/automation/workflows/workflows_surface.test.tsx`（含新建/编辑/删除定义、Daemon 保存流程、以及 `resolveWorkspaceWorkflowProjectRoot` 对受管 worktree 解析所属 project `rootPath`）

---

## 五、i18n Key 复用说明

本次全部复用 `locales/en.yml` 与 `locales/zh-CN.yml` 中现有 key（`schedules.actions.edit`、`schedules.actions.delete`、`schedules.form.cancel`、`schedules.form.targetProviderLabel`、`schedules.form.targetModelLabel`、`schedules.form.targetModeIdLabel`、`schedules.meta.expiresAt`、`schedules.new`、`workflows.validator.saveButton`、`workflows.sources.daemon`、`workflows.sources.lyrelTriggers`、`composerTracks.heartbeat*` 等），**无需新增 i18n key**。

---

## 六、Stage 2 B-1 与 Slice D 同步修复记录

- [x] `src/components/WorkspaceScreen.tsx`（仅修改 `WorkspaceWorkflowsHost` 及其同区域导入/辅助函数 `resolveWorkspaceWorkflowProjectRoot`）：当工作区绑定 `projectId` 时解析 `projectsMirror()` 中对应项目的 `rootPath` 作为 `projectRoot`，仅在无关联项目时回退到 `ws.cwd`。
- [x] `crates/lyrel-daemon/src/triggers.rs` (`is_forbidden_trigger_project_root`、`read_safe_trigger_file`)：允许受管工作树签出路径 `$LYREL_HOME/worktrees/<projectId>/<wtId>`（至少 3 段且经过 `file_guard` 安全检查），同时继续拦截 `$LYREL_HOME`、`$LYREL_HOME/worktrees`、`$LYREL_HOME/worktrees/<proj>`、`$LYREL_HOME/workspaces`、`$LYREL_HOME/schedules` 等内部目录及 `~/.paseo`。
- [x] `crates/lyrel-workflows/src/yaml.rs` & `crates/lyrel-daemon/src/workflows_runtime.rs`：解析及读取 `.lyrel/triggers/*.yml` 前统一剥离 UTF-8 BOM (`\u{FEFF}`)。
- [x] `crates/lyrel-daemon/tests/slice6_ticket04_schedules_e2e.rs`：同步 Slice D 的外部 `/mcp` 改动，更新为规范工具 `create_schedule` / `list_schedules` 并验证仅含 `DaemonRead` 的 `reader` 在两个工具上均被拒绝。
