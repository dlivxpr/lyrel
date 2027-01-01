# 切片 D 原子对齐核对表：`lyrel-cli` 与外部 MCP Server

> 参考基线：`paseo/packages/cli/src/*`（及本机 `paseo --help`）、`paseo/packages/server/src/server/agent/tools/tool-metadata.ts`、`paseo/packages/server/src/server/agent/tools/paseo-tools.ts`、`paseo/packages/server/src/server/agent/mcp-server.ts`、`paseo/packages/server/src/server/http-server.ts`、`paseo/packages/app/src/mcp-server/*`。
> 隔离约束：Lyrel 默认配置保持 `~/.lyrel` 与 `6789` 端口，严禁触碰 `~/.paseo` 或 `6767` 端口。

---

## 一、`lyrel-cli` 逐项核对（对应 `crates/lyrel-cli/*`）

### 1. 全局选项与输出格式化
- [x] **`-o, --format <table|json|yaml>`**：默认 `table`；`--json` 作为 `--format json` 别名；冲突参数（如同时 `--format yaml --json`）返回退出码 `2` (`INVALID_ARGS`)。
- [x] **`-q, --quiet`**：极简输出模式，仅输出每条记录的主 ID（每行一个，无表头无装饰），匹配 Paseo `output/quiet.ts`。
- [x] **`--no-headers`**：在 `table` 模式下省略表头行，匹配 Paseo `output/table.ts`。
- [x] **`--no-color`**：禁用 ANSI 颜色输出（与 `NO_COLOR` 等效），并确保管道 / `--json` / `--format yaml` / `--quiet` 均不泄露 ANSI 转义码。
- [x] **YAML 渲染器**：接入 `serde_yaml_ng`，支持单对象与列表的标准化 YAML 输出，错误在 `--format yaml` 下输出 `error:` 结构，在 `--format json` / `--json` 下输出 `{"ok":false,"error":{"code":...,"message":...}}`。
- [x] **Table 渲染器**：等宽对齐列与可选表头（默认加粗，受 `--no-headers` 与 `--no-color` 控制）。
- [x] **隐式目录分类器 `classify_implicit_dir`**：跳过新增全局标志 `-o` / `--format` / `-q` / `--quiet` / `--no-headers` / `--no-color`，避免将格式参数误判为目录路径。

### 2. 子命令、参数与退出码核对
- [x] **退出码契约**：`0` 成功、`1` 运行时/通用错误、`2` 参数/用法/`TARGET_AMBIGUOUS`、`3` 权限/鉴权拒绝、`4` 资源未找到（含 `DAEMON_NOT_RUNNING`）、`130` `SIGINT`。
- [x] **`status` / `daemon status`**：在保留现有 JSON 字段（`running`、`status`、`pid`、`workerPid`、`listen`、`serverId`、`home`）的同时，对齐 Paseo 状态字段（`localDaemon`、`configuredListen`、`connectedDaemon`），支持 `table`/`json`/`yaml`/`quiet` 四种输出。
- [x] **`ls` / `agent ls`**：在保留现有 `--include-background`、`--include-internal`、`--workspace` 的同时，补齐 Paseo `-a, --all`、`-g, --global`、`--background`、`--label <key=value>`、`--thinking <id>`，并以 Paseo 列结构（`AGENT ID` / `NAME` / `PROVIDER` / `THINKING` / `STATUS` / `CWD` / `CREATED`）渲染 `table`，`--quiet` 输出 ID。
- [x] **`workspace` / `agent` / `project` / `terminal` / `script` / `schedule` / `heartbeat` / `host` / `access` / `permit` / `provider` / `usage` / `plugin` / `daemon` / `onboard`**：全部命令的输出均接入统一的 `OutputContext`（支持 `table`、`json`、`yaml`、`quiet`、`--no-headers`、`--no-color`），并在需要时补齐常见别名（如各子命令下的 `list` 隐藏别名，同时保持 `ls` 为主命令）。
- [x] **默认 Home / Port**：保持 `~/.lyrel` 与 `127.0.0.1:6789`（不改动为 `~/.paseo` 或 `6767`）。

---

## 二、外部 MCP Server 与 `LyrelToolCatalog` 逐项核对（对应 `tool_catalog.rs` / `mcp_server.rs` / `mcp_oauth.rs` / `ws_mcp_rpc.rs`）

### 1. 工具目录（`LyrelToolCatalog`）与 Paseo `tool-metadata.ts` / `paseo-tools.ts` 对齐
- [x] **Voice（内部仅 Agent）**：`speak`（`internal_only: true`、`ToolGroup::Voice`；兼容保留现有 `voice_speak` / `voice_stop` 供内部语音测试）。
- [x] **Browser（23 个，内部仅 Agent）**：`browser_list_hosts`、`browser_list_tabs`、`browser_new_tab`、`browser_snapshot`、`browser_click`、`browser_fill`、`browser_wait`、`browser_type`、`browser_keypress`、`browser_navigate`、`browser_back`、`browser_forward`、`browser_reload`、`browser_screenshot`、`browser_upload`、`browser_hover`、`browser_select`、`browser_drag`、`browser_logs`、`browser_evaluate`、`browser_scroll`、`browser_resize`、`browser_close_tab`。
- [x] **Orchestration（34 个 Paseo 规范工具）**：
  - `list_hosts` (`daemon.read`)
  - `create_workspace` (`workspace.manage`)
  - `list_workspaces` (`workspace.read`)
  - `inspect_workspace` (`workspace.read`)
  - `archive_workspace` (`workspace.manage`)
  - `rename_workspace` (`workspace.manage`)
  - `update_workspace` (`workspace.manage`)
  - `create_agent` (`workspace.write`)
  - `send_agent_prompt` (`workspace.write`)
  - `subscribe_agent` (`workspace.read`, `internal_only: true`, 外部硬排除)
  - `unsubscribe_agent` (`workspace.read`, `internal_only: true`, 外部硬排除)
  - `list_agent_subscriptions` (`workspace.read`, `internal_only: true`, 外部硬排除)
  - `get_agent_status` (`workspace.read`)
  - `get_agent_activity` (`workspace.read`)
  - `list_agents` (`workspace.read`)
  - `cancel_agent` (`workspace.write`)
  - `archive_agent` (`workspace.write`)
  - `kill_agent` (`workspace.write`)
  - `update_agent` (`workspace.write`)
  - `set_agent_mode` (`workspace.write`)
  - `list_pending_permissions` (`workspace.read`)
  - `respond_to_permission` (`workspace.write`)
  - `list_providers` (`daemon.read`)
  - `list_models` (`daemon.read`)
  - `list_profiles` (`daemon.read`)
  - `inspect_provider` (`daemon.read`)
  - `list_workspace_scripts` (`workspace.read`)
  - `start_workspace_script` (`workspace.write`)
  - `stop_workspace_script` (`workspace.write`)
  - `list_terminals` (`workspace.read`)
  - `create_terminal` (`workspace.write`)
  - `kill_terminal` (`workspace.write`)
  - `capture_terminal` (`workspace.read`)
  - `send_terminal_keys` (`workspace.write`)
- [x] **Schedules（11 个 Paseo 规范工具）**：
  - `create_schedule` (`automation.manage`)
  - `create_heartbeat` (`automation.manage`, `internal_only: true`, 外部硬排除)
  - `delete_heartbeat` (`automation.manage`, `internal_only: true`, 外部硬排除)
  - `list_schedules` (`automation.manage`)
  - `inspect_schedule` (`automation.manage`)
  - `pause_schedule` (`automation.manage`)
  - `resume_schedule` (`automation.manage`)
  - `delete_schedule` (`automation.manage`)
  - `update_schedule` (`automation.manage`)
  - `schedule_logs` (`automation.manage`)
  - `run_schedule_once` (`automation.manage`)
  - 兼容保留现有 `schedules_*` 供既有一体化测试与内部会话使用。
- [x] **ChangeRequests（2 个，外部硬排除）**：
  - `subscribe_change_request` (`workspace.read`, `internal_only: true`, 外部硬排除)
  - `unsubscribe_change_request` (`workspace.read`, `internal_only: true`, 外部硬排除)

### 2. `build_live_tool_catalog` 真实执行器与外部 `/mcp` 异步执行
- [x] 在 `tool_catalog.rs` 新增 `AsyncExternalToolExecutor`、`invoke_external_async` 与 `handle_external_mcp_json_rpc_async`，避免在 `#[tokio::test]` 单线程运行时中使用 `block_in_place` / `block_on` 触发 panic。
- [x] 在 `mcp_server.rs` 的 `handle_external_mcp_http_request` 中接入 `handle_external_mcp_json_rpc_async(...).await`。
- [x] `build_live_tool_catalog(deps: LiveToolCatalogDeps)` 同时装配：
  - `with_executor` + `with_async_executor`（内部 `/_internal/mcp/agents` 与原生工具调用）
  - `with_external_executor` + `with_async_external_executor`（外部 `/mcp` 调用）
  - 真实调度至 `deps.agents`、`deps.workspaces`、`deps.workspace_scripts`、`deps.terminals`、`deps.schedules`、`deps.provider_snapshots`、`deps.connected_hosts`、`deps.browser_tools`、`deps.access`。
- [x] 外部 `/mcp` 硬排除与权限投影不变：
  - 硬排除 `speak`、全部 23 个 `browser_*`、`create_heartbeat`、`delete_heartbeat`、`subscribe_agent`、`unsubscribe_agent`、`list_agent_subscriptions`、`subscribe_change_request`、`unsubscribe_change_request` 以及 `voice_speak` / `voice_stop` / `orchestration_internal_state`。
  - 严格按 `DaemonPermission`（`daemon.read`、`workspace.read`、`workspace.write`、`workspace.manage`、`automation.manage`）投影工具与校验调用。
  - Connected Host (`serverId`) 路由不提升权限，始终传递/投影外部凭证自身权限。

### 3. `/mcp` HTTP 与 OAuth 协议校验
- [x] 核对 `/mcp`：任意 `Origin` 头 -> `403`；禁用 -> JSON `404`；非 `POST` -> `405 Allow: POST`；未认证 -> `401 WWW-Authenticate`（OAuth 开启时含 `resource_metadata`）；JSON-RPC 2.0 `initialize` / `ping` / `tools/list` / `tools/call`。

---

## 三、外部 MCP Setup UI 核对（对应 `src/mcp-server/*`）

- [x] 核对 `connect_apps.ts` 中的客户端列表（`claude`, `chatgpt`, `poke`, `grok`, `claude-code`, `codex`, `cursor`, `openclaw`, `hermes`, `other`）、`docsUrl` / `openUrl`（`claude.ai/customize/connectors`、`chatgpt.com/plugins`、`poke.com/integrations/new`、`x.ai/bot` 等对齐 Paseo `connect-apps.ts`）、以及 Grok 消息与各客户端文档链接。
- [x] 核对 `ExternalMcpSettingsSection.tsx` 与 `ConnectAppSheet.tsx` 的连接指南、权限预设、Token 单次展示、OAuth 审批队列、审批码与吊销弹窗。

---

## 四、回归测试计划
- [x] `crates/lyrel-cli/tests/*`：验证 `-o/--format <table|json|yaml>`、`--json`、`-q/--quiet`、`--no-headers`、`--no-color`、子命令、退出码（`0`/`1`/`2`/`3`/`4`/`130`）与错误 JSON/YAML。
- [x] `crates/lyrel-daemon/tests/slice5_ticket04_external_mcp_e2e.rs` & `slice5_ticket05_mcp_oauth_e2e.rs`：验证真实 MCP `tools/list` Schema 对齐 + 真实 `tools/call` 执行（`list_workspaces`、`create_workspace`、`list_agents`、`create_agent`、`send_agent_prompt`、`get_agent_status`、`create_schedule`、`list_schedules`、`list_providers`、`list_models`、`list_hosts` 等）、权限矩阵与硬排除。
- [x] `nsh test src/mcp-server/mcp_server_surface.test.tsx` & `src/mcp-server/connect_apps.test.ts`。
