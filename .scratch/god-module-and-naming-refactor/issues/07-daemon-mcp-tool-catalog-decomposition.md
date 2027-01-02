# 07: Daemon MCP 工具目录拆解

**What to build:** 把四千三百行的 MCP 工具目录模块拆为工具 JSON Schema 定义、工具组暴露策略、常量时间内部令牌注册表、内外部 MCP JSON-RPC 2.0 编解码、本地工具执行器与跨主机 `0x30` 远程工具转发器。拆分以搬迁为主：只有当某个工具的业务逻辑与 WebSocket RPC 路径经逐项核对完全一致（参数校验、权限检查、错误码、返回结构）时，才改为调用上一工单抽出的同一领域方法；存在差异的保持各自实现，并在工单评论中列出差异点。

**Blocked by:** 06: Daemon WebSocket RPC 传输层统一归拢

**Status:** resolved

- [x] 工具目录已拆为上述六个职责子模块，内部 Agent MCP 与外部 MCP 的工具清单、分组过滤与令牌校验行为不变。
- [x] 每个改为复用领域方法的工具都在评论中给出“两条路径逻辑一致”的核对结论；未复用的工具列出与 WebSocket 路径的具体差异。
- [x] 外部 MCP、MCP OAuth、浏览器工具与跨主机工具转发相关集成测试相对基线无新增失败；全量 Rust 工作区测试与 Clippy 通过。

## Comments

### 合并与目录拆分

- 分支：`refactor/t07-daemon-mcp-tools` @ `45588a4c4be9b11ce5e4a639baee59d2537df84d` 以 `git merge --squash` 合入 `refactor/god-module-and-naming`（基线 `08e7a5467a3294f9e386d44e01ad191e4540cda6`）。
- 已删除原单体文件 `crates/lyrel-daemon/src/tool_catalog.rs`，拆分为 `crates/lyrel-daemon/src/mcp_tools/` 下的 7 个文件：`mod.rs`、`definitions.rs`、`group_policy.rs`、`token_registry.rs`、`jsonrpc_framing.rs`、`local_executor.rs`、`remote_host_executor.rs`。
- 变更范围仅限 `crates/lyrel-daemon/` 与本工单文档，未触碰 `src/`、`locales/`、`ext/`。
- 备注：`token_registry.rs` 保留既有 `[tool_catalog]` 日志前缀，避免引入无关日志字符串变更。

### 验证结果（对比工单 01 基线）

| 检查项 | 结果 | 对比基线 |
| --- | --- | --- |
| `crates/lyrel-daemon/src/tool_catalog.rs` 已删除且 `mcp_tools/` 结构完整 | PASS | 6 个职责子模块 + `mod.rs` 齐全 |
| `cargo clippy --workspace --all-targets` | PASS（exit 0，9.31s，0 警告） | 与基线 0 警告一致 |
| `cargo nextest run --workspace` | PASS（exit 0，27.156s，**712 passed, 0 failed, 0 skipped**） | 与基线 712/712 passed、0 failed 一致，无新增失败 |

### MCP 工具与 WebSocket RPC 一致性/差异审计

- **复用既有领域入口（1 组）**：9 个旧 `schedules_*` 工具复用 `crate::schedules::execute_schedule_tool`（与 `ws_rpc/schedules.rs` 的差异：同步路径使用 `block_in_place`、入参更宽松、错误为纯字符串而非 `ScheduleError::code()`）。
- **保持独立实现（无工具强行并入 `ws_rpc` 包装函数）**，按域记录具体差异：
  - `list_hosts`：无 `observe` 订阅，返回 `{ self, hosts }`。
  - `create_workspace` / `list_workspaces` / `inspect_workspace` / `archive_workspace` / `rename_workspace` / `update_workspace`：鉴权与副作用差异（如跳过插件前后钩子、`creation_receipts`、`ArchivingScopeGuard`、`directory_sync`、支持 `isolation: "managed"`、缺省回退调用方 `workspace_id`、`update_workspace` 忽略 `metadata` 持久化）。
  - `create_agent` / `orchestration_spawn_agent` / `send_agent_prompt` / `orchestration_send_message` / `get_agent_status` / `get_agent_activity` / `list_agents` / `cancel_agent` / `archive_agent` / `kill_agent` / `update_agent` / `set_agent_mode` / `list_pending_permissions` / `respond_to_permission`：MCP 使用 `resolve_agent_id`（含前缀与归档查找）、跳过 `message_receipts` 幂等、强制 `ToolPolicy::Allow`、差异化错误与返回结构（如 `"turn_started"` vs `"started"`、无 `expectedProvider` 守卫、无嵌套问答解析、错误转字符串）。
  - `list_providers` / `list_models` / `inspect_provider` / `list_profiles`：无 `ifNoneMatch`/`knownHashes`，精简投影；`list_profiles` 直接读 `DaemonConfigStore`。
  - `list_workspace_scripts` / `start_workspace_script` / `stop_workspace_script`：无 `requestId`/`workspaceId` 包装，失败返回 MCP `isError: true`。
  - `list_terminals` / `create_terminal` / `kill_terminal` / `capture_terminal` / `send_terminal_keys`：默认参数/返回精简结构差异，`send_terminal_keys` 支持按键 token 编码（WS 写原始字节）。
  - `list_schedules` / `inspect_schedule` / `pause_schedule` / `resume_schedule` / `schedule_logs` / `delete_schedule` / `create_schedule` / `update_schedule`：参数名 `id` vs `scheduleId`、`list_schedules` 仅 `NewAgent` 目标、`create_schedule` 支持 `isolation: "worktree"` 且不支持 `Once`/`EveryMs`/`ExistingAgent`、`delete_schedule` 未找到报 Err。
  - `create_heartbeat` / `delete_heartbeat`：限定 `caller_agent_id`，`store.create` 墙钟而非 `heartbeat_now()`，未找到报 Err。
  - `browser_*`（23 个工具）：仅内部 Agent 反向 RPC，外部 `/mcp` 硬排除。
  - `speak` / `voice_speak` / `voice_stop` / `subscribe_*` / `unsubscribe_*` / `list_agent_subscriptions` / `orchestration_internal_state` / `change_requests_*`（11 个工具）：返回合成桩 JSON，无对应 WS RPC，外部 `/mcp` 硬排除。
