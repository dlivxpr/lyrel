# Lyrel 自动化与连接生态 Paseo 深度对齐全景计划

> 依据 `c:\Users\dlivx\Documents\nsh\lyrel\paseo` 源码与本机已安装的 `paseo` CLI 实测对比生成。
> 隔离红线：严禁触碰 `~/.paseo` 或 `6767` 端口，严禁污染用户现有 `~/.lyrel` 配置；Lyrel 默认配置保持 `~/.lyrel` 与 `6789` 端口，全部测试与 E2E 联调在独立临时沙盒目录与临时端口中进行。

---

## 一、阶段 0 全景差异清单（Lyrel vs Paseo）

### 1. 共享 Daemon / 协议 / 原生桥接 / Shell 底座差异
1. **Workspace Script 日志输出 RPC 缺失**：`workspace_scripts.rs` 已维护 `BoundedOutputRing` (`output_snapshot`)，但 `crates/lyrel-protocol/src/session/workspaces.rs`、`crates/lyrel-daemon/src/ws_transport.rs` 与 `ext/lyrel-native/src/host_runtime.rs` 未暴露 `workspace.script.output.request/.response` 及 `script_output_update` 实时推送，导致 UI 无法查看/实时流式读取脚本日志。
2. **LyrelToolCatalog 与外部 MCP 执行器未接线**：`crates/lyrel-daemon/src/http_server.rs` 仅调用 `LyrelToolCatalog::default_catalog().with_async_executor(...)`，**未挂载 `with_executor` 与 `with_external_executor`**，除 `browser_*` 与 `schedules_*` 外，其余工具调用均返回占位 echo JSON。
3. **Heartbeat 后台定时调度缺失**：`AgentManager` 仅有 `HeartbeatStore` CRUD 与手动 `trigger_heartbeat`，`http_server.rs` 未启动 Heartbeat 后台 cron tick，且未与 `ScheduleService`（`target: existing_agent`）对齐统一调度语义。
4. **WorkspaceScreen 联动回调缺失**：
   - `WorkspaceScriptsButton` 未传入 `onOpenUrlInBrowserTab`（无法从本地 dev server 一键在内置浏览器打开）。
   - `BrowserTabPane` 未传入 `onAnnotateElement` 与 `onScreenshotCaptured`（页面元素反馈与截图无法回传至 Agent Composer `draftStore`）。

### 2. 切片 A：Workspace Scripts
- **对比基准**：`paseo/packages/protocol/src/paseo-config-schema.ts`、`paseo/packages/server/src/server/session/workspace-scripts/workspace-scripts-service.ts`、`paseo/packages/server/src/server/worktree-bootstrap.ts`、`paseo/packages/app/src/screens/project-settings-screen.tsx`、`paseo/packages/app/src/screens/workspace/scripts/*`。
- **主要差异**：
  1. **项目配置与编辑**：`ProjectSettingsScreen.tsx` 当前可编辑 `worktree.setup`、`worktree.teardown` 与基础 `scripts`，缺少 `port`、`worktree.teardownTimeoutMs`、`worktree.servicePorts`（`range` / `portScript`）编辑与 `setup`/`run`/`archive` 语义映射，且非 service 脚本保存为裸字符串而非保留扩展字段的对象结构。
  2. **生命周期与跨平台执行**：Windows 下 `split_command_argv` + `shell: false` 直接调用 `npm` / `.cmd` / `.bat` 时需兼容可执行解析（`PATHEXT` / `.cmd`）；`workspace.create`（包括非 worktree 或 `worktree.setup`）与归档清理（停止运行中脚本 + `teardown` 执行 + 端口/进程账本释放）需与 Paseo 对齐。
  3. **日志输出与 UI**：`src/automation/scripts/store.ts` 与 `WorkspaceScriptsPanel.tsx` 未接入真实 Daemon `output_snapshot` 与增量 `script_output_update` 流，也未支持从面板打开/跳转脚本配置或查看运行失败详情。

### 3. 切片 B：Schedules & Workflows
- **对比基准**：`paseo/packages/server/src/server/schedule/*`、`paseo/packages/workflows/*`、`paseo/packages/app/src/screens/schedules-screen.tsx`、`paseo/packages/app/src/schedules/*`。
- **主要差异**：
  1. **Heartbeat 后台自动触发与统一语义**：`HeartbeatStore` 缺少后台 cron 调度循环；需在 `AgentManager` / `heartbeat.rs` 中补齐 cron 计算与后台调度循环（或与 `ScheduleService` 统一），并确保重启持久化、防重复触发、`maxRuns` / 失败记录与 `HeartbeatPill` 同步一致。
  2. **Schedules UI 与表单完整度**：核对 `SchedulesPage.tsx`、`ScheduleForm.tsx`、`ScheduleLogsView.tsx` 与 Paseo 的创建/编辑/暂停恢复/立即运行/删除、运行历史、失败原因展示、目标 Agent/目录展示及侧边栏/命令中心入口。
  3. **Workflows 编辑/删除/持久化与历史**：核对 `WorkflowsPanel.tsx`、`store.ts`、`workflows_runtime.rs`、`triggers.rs`：补齐在面板中创建、编辑、保存、删除工作流定义（持久化到 Daemon / triggers 目录）、失败步详情与重试、Human Gate 审批及重启恢复。

### 4. 切片 C：内置浏览器（In-app Browser）
- **对比基准**：`paseo/packages/app/src/desktop/browser/*`、`paseo/packages/desktop/src/features/browser-*`、`paseo/packages/server/src/server/browser-tools/*`。
- **主要差异**：
  1. **导航与状态一致性**：`BrowserTabPane.tsx` 中 `canGoBack` / `canGoForward` 初始未明确置 `false`，错误态（如 `ERR_CONNECTION_REFUSED` / 无效主机 / 超时）需明确回传并清理 loading；地址栏规范化、前进/后退/刷新/停止需与 WebView2 实际导航状态同步。
  2. **本地 dev server 联动**：支持从 `WorkspaceScriptsButton` / `WorkspaceScriptsPanel` 本地服务链接直接在内置浏览器标签页打开并跟踪跳转。
  3. **截图与页面信息回传 Agent**：
     - `browser_webview.rs` 的 `Page.captureScreenshot` 与 `snapshot` 结果格式需与 `browser_rpc.rs` / `browser_tools.rs` 严丝合缝（剥离 `dataBase64` 为 `image` content block、结构化 `{ url, title, text, ... }`）。
     - `BrowserTabPane.tsx` 工具栏「截图」与「元素标注」需真实将截图图片或页面摘要/标注反馈注入当前 Workspace 的 Agent Composer (`draftStore`) / 剪贴板并给出明确用户提示。
     - 补充/对齐 WebView2 `browser_*` 自动化命令（`click`/`fill`/`type`/`hover`/`select`/`scroll`/`wait`/`logs`/`resize`/`list_tabs`/`new_tab`/`close_tab` 等在单窗口内可用的自动化执行路径或清晰不支持提示）。

### 5. 切片 D：`lyrel-cli` 与外部 MCP Server
- **对比基准**：`paseo/packages/cli/src/*`（及本机 `paseo --help`）、`paseo/packages/server/src/server/agent/tools/tool-metadata.ts`、`paseo/packages/server/src/server/agent/tools/paseo-tools.ts`、`paseo/packages/server/src/server/agent/mcp-server.ts`。
- **主要差异**：
  1. **CLI 参数与输出格式对齐**：
     - Paseo 全局支持 `-o, --format <table|json|yaml>`、`--json`、`-q, --quiet`、`--no-headers`、`--no-color`、`--host`、`--home`、`-v, --version`。`lyrel-cli` 当前缺少 `-o/--format`、`-q/--quiet`、`--no-headers`、`--no-color`，且部分子命令名称/别名（如 `list` vs `ls`、`status` JSON 字段、`workspace`/`agent`/`script`/`schedule`/`heartbeat`/`host` 参数与退出码）需逐一核对对齐。
  2. **外部 MCP Server 工具清单与真实执行**：
     - `tool_catalog.rs` 当前暴露的是虚构名称（`orchestration_spawn_agent`、`schedules_list`、`change_requests_get` 等），**未对齐 Paseo 48+ 核心工具命名与 Zod/JSON Schema**（`list_hosts`、`list_workspaces`、`create_workspace`、`inspect_workspace`、`archive_workspace`、`rename_workspace`、`update_workspace`、`list_agents`、`create_agent`、`send_agent_prompt`、`get_agent_status`、`get_agent_activity`、`cancel_agent`、`archive_agent`、`kill_agent`、`update_agent`、`set_agent_mode`、`list_pending_permissions`、`respond_to_permission`、`list_providers`、`list_models`、`list_profiles`、`inspect_provider`、`list_workspace_scripts`、`start_workspace_script`、`stop_workspace_script`、`list_terminals`、`create_terminal`、`kill_terminal`、`capture_terminal`、`send_terminal_keys`、`create_schedule`、`list_schedules`、`inspect_schedule`、`pause_schedule`、`resume_schedule`、`delete_schedule`、`update_schedule`、`schedule_logs`、`run_schedule_once`）。
     - **致命缺口**：`LyrelToolCatalog` 当前无真实执行器，必须接入 `AgentManager`、`WorkspaceRegistry`、`WorkspaceScriptManager`、`TerminalService`、`ScheduleService`、`ProviderSnapshotManager`、`ConnectedHostsService`、`AccessService` 等真实 Daemon 服务，并保持外部 `/mcp` 严格权限投影与硬排除列表（`speak`、全部 `browser_*`、`create_heartbeat`、`delete_heartbeat`、`subscribe_agent`、`unsubscribe_agent`、`list_agent_subscriptions`、`subscribe_change_request`、`unsubscribe_change_request`）。
     - 核对 `/mcp` HTTP 协议行为（Method/Origin 拒绝/JSON-RPC 2.0/401 `WWW-Authenticate`）与 `src/mcp-server/` 配置引导片段（Claude Code / Codex / Cursor / Generic HTTP 等 CLI/URL 指引）。

### 6. 切片 E：Hosts / Devices / 远程连接与 Forge
- **对比基准**：`paseo/packages/app/src/screens/settings/client-hosts-page.tsx`、`host-page.tsx`、`paseo/packages/app/src/devices/*`、`paseo/packages/server/src/server/connected-hosts/*`、`paseo/packages/server/src/services/forge-service.ts`。
- **主要差异**：
  1. **多主机连接、切换、探测与断线重连**：核对 `ext/lyrel-native/src/host_runtime.rs` 与 `ClientHostsPage.tsx`、`ConnectedHostsPanel.tsx`：多主机切换刷新、延迟/在线状态探测、断连后结构化错误提示（密码错误、身份冲突 `replaceIdentity`、不可达/超时、Relay 断线重连）与主机/配对持久化边界。
  2. **设备配对与加密同步**：核对 `DevicesGovernanceSection.tsx`、`PairingInvitationOverlay.tsx`、`crates/lyrel-daemon/src/access.rs`、`crates/lyrel-crypto/*`：邀请码/二维码配对、会话/凭证列表、吊销后即时驱逐与主机密码交互。
  3. **PR / Forge 联动**：核对 `ChangeRequestPanel.tsx`、`crates/lyrel-daemon/src/forge/*`：PR/MR 状态拉取、创建/合并/Auto-Merge、CI Checks 详情、Timeline 刷新、Jump-to-Diff 与错误提示（未登录 CLI 提示、无远程分支提示）对齐 Paseo。

---

## 二、阶段 0.5 共享基线变更（并发派发前由总控先落地）

为避免 5 个并发切片修改相同文件产生冲突，先由 1 名 Foundation Implementer 落地以下共享契约与连线：
1. `crates/lyrel-protocol/src/session/workspaces.rs` & `crates/lyrel-daemon/src/ws_transport.rs`：
   - 新增 `workspace.script.output.request/.response`（返回 `{ ok, workspaceId, scriptName, text, truncated, maxBytes }`）与 `script_output_update` 订阅事件；
   - 保持向后兼容。
2. `crates/lyrel-daemon/src/http_server.rs`：
   - 在 `DaemonHttpServer::from_listener` 启动 `state.agents.start_heartbeat_scheduler(state.daemon_shutdown.clone())`；
   - 将 `build_catalog_with_browser_tools` 升级为调用 `crate::tool_catalog::build_live_tool_catalog(...)`（将 `SharedDaemonState` 服务依赖以弱引用/结构注入 `tool_catalog.rs`，使切片 D 可独占 `tool_catalog.rs` 完成全部工具真实执行）。
3. `ext/lyrel-native/src/slice6_dto.rs` & `ext/lyrel-native/src/lib.rs` & `ext/lyrel-native/src/host_runtime.rs`（仅新增 `get_workspace_script_output` / `on_script_output_update`）：
   - 先落地 Script 输出 RPC 桥接，随后由切片 E 独占 `host_runtime.rs`。
4. `src/components/WorkspaceScreen.tsx`：
   - 给 `<WorkspaceScriptsButton>` 传入 `onOpenUrlInBrowserTab={(url) => openBrowserTab(url)}`；
   - 给 `<BrowserTabPane>` 传入 `onAnnotateElement`（将页面 URL + 选择器/反馈写入当前激活 Agent/Draft 的 Composer `draftStore`）与 `onScreenshotCaptured`（将截图保存并附加到当前 Composer `draftStore` 附件列表）。

---

## 三、切片划分与严格文件独占表（阶段 1 并发执行）

| 切片 | 核对表文档 | 独占后端 / 原生文件 | 独占前端 / 测试文件 |
| --- | --- | --- | --- |
| **切片 A (Workspace Scripts)** | `.scratch/paseo-ecosystem-parity/slice-a-scripts.md` | `crates/lyrel-daemon/src/workspace_scripts.rs`, `crates/lyrel-daemon/src/project_config.rs`, `crates/lyrel-daemon/src/worktrees.rs`, `crates/lyrel-daemon/tests/slice6_ticket03_workspace_scripts_e2e.rs` | `src/automation/scripts/*`, `src/pages/settings/ProjectSettingsScreen.tsx` |
| **切片 B (Schedules & Workflows)** | `.scratch/paseo-ecosystem-parity/slice-b-schedules-workflows.md` | `crates/lyrel-daemon/src/schedules.rs`, `crates/lyrel-daemon/src/heartbeat.rs`, `crates/lyrel-daemon/src/agent_manager.rs`, `crates/lyrel-daemon/src/ws_agent_rpc.rs`, `crates/lyrel-daemon/src/workflows_runtime.rs`, `crates/lyrel-daemon/src/triggers.rs`, `crates/lyrel-workflows/src/*`, `crates/lyrel-daemon/tests/slice6_ticket04_schedules_e2e.rs`, `crates/lyrel-daemon/tests/slice6_ticket05_workflows_e2e.rs` | `src/automation/schedules/*`, `src/automation/workflows/*`, `src/composer/HeartbeatPill.tsx`, `src/components/AgentSessionPane.tsx` |
| **切片 C (In-app Browser)** | `.scratch/paseo-ecosystem-parity/slice-c-browser.md` | `crates/lyrel-daemon/src/browser_tools.rs`, `crates/lyrel-daemon/tests/slice6_ticket02_browser_tools_e2e.rs`, `ext/lyrel-native/src/browser_webview.rs`, `ext/lyrel-native/src/browser_rpc.rs`, `ext/lyrel-native/src/browser_profiles.rs`, `ext/lyrel-native/src/browser_proxy.rs` | `src/browser/*` |
| **切片 D (`lyrel-cli` & External MCP)** | `.scratch/paseo-ecosystem-parity/slice-d-cli-mcp.md` | `crates/lyrel-cli/*`, `crates/lyrel-daemon/src/tool_catalog.rs`, `crates/lyrel-daemon/src/mcp_server.rs`, `crates/lyrel-daemon/src/mcp_oauth.rs`, `crates/lyrel-daemon/src/ws_mcp_rpc.rs`, `crates/lyrel-daemon/tests/slice5_ticket04_external_mcp_e2e.rs`, `crates/lyrel-daemon/tests/slice5_ticket05_mcp_oauth_e2e.rs` | `src/mcp-server/*` |
| **切片 E (Hosts / Devices / Forge)** | `.scratch/paseo-ecosystem-parity/slice-e-hosts-devices-forge.md` | `crates/lyrel-daemon/src/connected_hosts.rs`, `crates/lyrel-daemon/src/ws_hub_rpc.rs`, `crates/lyrel-daemon/src/access.rs`, `crates/lyrel-daemon/src/relay_transport.rs`, `crates/lyrel-daemon/src/tailscale_listeners.rs`, `crates/lyrel-daemon/src/forge/*`, `crates/lyrel-crypto/*`, `crates/lyrel-daemon/tests/slice4_ticket04_connected_hosts_e2e.rs`, `crates/lyrel-daemon/tests/multi_forge_and_auto_archive.rs`, `ext/lyrel-native/src/host_runtime.rs` | `src/hosts/*`, `src/devices/*`, `src/forge/*`, `src/pages/settings/ClientHostsPage.tsx` |

> 约束：`locales/en.yml` 与 `locales/zh-CN.yml` 不允许并发编辑；各切片优先复用现有 i18n key，若确需新增 key，记录在各自的 `slice-*.md` 末尾，由总控在阶段 1 合流时统一补齐。
