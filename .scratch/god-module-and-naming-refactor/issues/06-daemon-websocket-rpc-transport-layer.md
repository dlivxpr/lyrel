# 06: Daemon WebSocket RPC 传输层统一归拢

**What to build:** 把六千四百行的 WebSocket 会话模块、四千行的 **Agent session** RPC 模块，以及散落在 Git 检出、Diff 服务、**Forge**、**Workflow** 运行时和 **Schedule** 服务文件末尾的全部 WebSocket RPC 处理器，统一迁入独立的 WebSocket RPC 传输适配子域。原本内联在巨型处理函数里的业务逻辑抽成领域模块上不依赖网络发送器的方法，由传输层调用；本工单只做搬迁与抽取，不改变任何请求校验、权限、错误码或事件顺序。

**Blocked by:** 05: Daemon 组合根抽离与 HTTP 层瘦身

**Status:** resolved

- [x] WebSocket 传输子域已按出站发送器、会话循环与背压、五步握手准入、顶层域分发器，以及各业务域（**Project**、**Workspace** 与归档锁、**Agent session** 生命周期/轮次与权限/消息队列与 **Heartbeat**/**Provider** 与用量/流事件转发、Git 检出、**Forge**、Diff 与文件系统、**Terminal**、访问控制、外部认证、**Connected host** 与 **Hub**、隧道、MCP、**Schedule**、**Workflow**、浏览器与通知及 **Daemon** 管理、**Plugin**）拆分。
- [x] Git 检出、Diff 服务、**Forge**、**Workflow** 运行时与 **Schedule** 服务中的 WebSocket 处理器已全部迁出；除传输子域外，没有任何领域模块依赖 WebSocket 出站发送器。
- [x] 原 **Agent session** RPC 模块中的迁移对齐测试模块已按受测职责重命名。
- [x] 全部 WebSocket 集成测试相对基线无新增失败，且线级报文、错误码与事件顺序不变；全量 Rust 工作区测试与 Clippy 通过。

## Comments

### Squash 合入记录

- 来源分支：`refactor/t06-daemon-ws-rpc` @ `913e2017c4301a264fc958eece97fd933c3a80cc`（squash 合入 `refactor/god-module-and-naming` @ `e83fae66ff71d01b4bbca81f13fc8cfb54c0021f`）
- 冲突情况：无冲突，自动 squash 合入（76 个文件，全部位于 `crates/lyrel-daemon/`，0 个 `src/`、`locales/`、`ext/` 文件）

### 结构审计

- 9 个旧顶层 `ws_*.rs` 文件已全部删除：`ws_transport.rs`、`ws_agent_rpc.rs`、`ws_access_rpc.rs`、`ws_hub_rpc.rs`、`ws_terminal_rpc.rs`、`ws_plugin_rpc.rs`、`ws_authentication_rpc.rs`、`ws_mcp_rpc.rs`、`ws_tunnel_rpc.rs`（剩余 **0** 个）。
- `crates/lyrel-daemon/src/ws_rpc/` 共 **26** 个模块：`mod.rs` (36)、`outbound_sender.rs` (210)、`session_loop.rs` (994)、`admission_handshake.rs` (668)、`dispatcher.rs` (574)、`projects.rs` (693)、`workspaces.rs` (1637)、`workspace_archive_guard.rs` (214)、`agents_lifecycle.rs` (1234)、`agents_turn_permissions.rs` (1198)、`agent_queue_heartbeat.rs` (408)、`agent_event_forwarder.rs` (141)、`providers_usage.rs` (1113)、`git_checkout.rs` (2175)、`forge.rs` (604)、`diff_fs.rs` (1187)、`terminals.rs` (1136)、`access.rs` (1389)、`authentication.rs` (564)、`hosts_hub.rs` (1261)、`tunnels.rs` (224)、`mcp.rs` (522)、`schedules.rs` (265)、`workflows.rs` (806)、`browser_daemon.rs` (863)、`plugins.rs` (814)。
- `OutboundSender` 依赖边界：`ws_rpc/` 之外仅传输桥接模块 `connected_hosts.rs`、`relay_transport.rs`、`tool_catalog.rs` 引用；`context.rs`/`directory_watch.rs`/`notifications.rs` 仅使用抽象 `OutboundSendError`。
- `crate::ws_rpc` 依赖边界：`ws_rpc/` 之外仅 `bootstrap.rs`、`http/ws_upgrade_routes.rs`、`connected_hosts.rs`、`relay_transport.rs`、`tool_catalog.rs` 引用。
- `checkout_ops.rs`、`diff_service.rs`、`forge/mod.rs`、`workflows_runtime.rs`、`schedules.rs` 中剩余 `handle_ws_*` / `handle_*_rpc` / `OutboundSender` / `ws_transport` 引用均为 **0**。
- `parity_wire_tests` 引用为 **0**，已重命名为 `nested_question_permission_wire_tests`（`crates/lyrel-daemon/src/ws_rpc/agents_turn_permissions.rs:1160`）。

### 验证结果（对比 Ticket 01 基线）

| 检查项 | 结果 | 耗时 | 对比基线 |
| --- | --- | ---: | --- |
| `cargo clippy --workspace --all-targets` | PASS (exit 0, 0 warnings) | 32.27s | 基线 0 warnings，一致 |
| `cargo nextest run --workspace` | PASS (712 passed, 0 failed, 0 skipped) | 27.686s | 基线 712/712 passed，零新增失败 |
| Hygiene (`.nsh/lyrel-*` / `*.profraw`) | 0 / 0 | — | 零泄漏 |
