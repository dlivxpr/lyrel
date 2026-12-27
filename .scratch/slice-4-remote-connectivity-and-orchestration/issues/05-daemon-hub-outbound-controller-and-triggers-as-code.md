# 05: lyrel-daemon Hub 纯出站关系控制器、4403 精确拆分与 Triggers-as-Code 服务

**What to build:** 在 **Daemon** 中交付与人类 CLI 登录态严格分离的纯出站 **Hub** 关系控制器、默认零权限与显式 `hub.execute` 执行边界、精确区分权限不匹配与永久吊销的 `4403` 状态机，以及复用 `lyrel-workflows` 的 `.lyrel/triggers/` Triggers-as-Code 校验/部署/导出服务。

**Blocked by:** 01: lyrel-protocol 连接要约、Pairing invitation 链接与 Connected host / Hub 强类型契约；02: lyrel-daemon Access 14 入 / 15 出 Session RPC 全量接线与实时吊销事件总线

**Status:** resolved

- [x] 实现双身份隔离存储与纯出站 **Hub** 关系控制器：人类 CLI 登录凭据（按规范化 Hub origin 隔离）与 **Daemon** 关系凭据（`$LYREL_HOME/hub-relationship.json`，`0600` 原子写，`pending`/`active`/`disconnecting`/`revoked` 状态机）严格分离；**Daemon** 仅以纯出站方式直连 **Hub** WebSocket，绝不经过 **Relay**。
- [x] 完整接通 `hub.management.daemon.{connect,get_status,disconnect,permissions.update}` 与 `hub.execution.{agent.create,agent.validate,control}`（含 `hub.execution.agent.{update,stream}` 推送）：初始关系默认零执行权限，仅显式授予 `hub.execute`（自动迁移旧 `hub.execution.*`）后放行执行 RPC；**Hub** 会话本身禁止修改自身关系或权限；创建与消息投递全程接入 `CreationReceiptStore`（`idempotencyKey`）与 `MessageReceiptStore`（`messageId`），重启中断返回 `agent_request_outcome_unknown`。
- [x] 精确实现 `4403` 拆分策略：当关闭码为 `4403` 且原因为 `daemon session permissions do not match enrollment` 时保留关系凭据、记录可操作修复提示并指数退避重连等待本地权限对齐；其余 `4403` 或 HTTP `401`/`403` 立即原子删除本地关系凭据、迁入 `revoked` 保留脱敏原因并永久停止重连。
- [x] 交付 Triggers-as-Code 领域服务：读取项目 `.lyrel/triggers/`（缺失时兼容读取 `.paseo/triggers/`），复用 `lyrel-workflows` 执行零闭包 IR、JSON Schema 与静态有界环校验，提供声明式触发器校验、部署与导出能力（可供面板与后续 CLI 共用）。
- [x] 通过隔离本地 mock **Hub** WS/HTTP 服务的黑盒测试覆盖双身份隔离、默认零权限拒执行、显式授权 `hub.execute`、幂等回执与未知结果、两类 `4403` 与 HTTP `401`/`403` 行为差异，以及 `.lyrel/triggers/` 与 `.paseo/triggers/` 校验/部署/导出，根工作区 `fmt`/`clippy`/`test` 全绿。

## Comments

- 已审阅核心实现（`hub_controller.rs`、`ws_hub_rpc.rs`、`triggers.rs`、`file_guard.rs`）并合入本地集成分支 `feat/slice-4-remote-connectivity-and-orchestration`（实现 commit `3ecd2e3`，合并 commit `0066571`，已妥善合并与 Ticket 06 在 `http_server.rs`/`ws_transport.rs` 的交叉点）。
- 集成支线独立验证通过：`cargo fmt --check`（exit 0）、`cargo clippy --workspace --all-targets -- -D warnings`（exit 0，0 warnings）、`slice4_ticket05_hub_triggers_e2e`（8/8 passed，1.51s）、`slice4_ticket06_network_tunnel_e2e`（7/7 passed，2.22s）。
- 平台/TLS 说明：为避免离线 Windows 构建引入 OpenSSL/CMake/NASM，`DirectHubRemote` 当前使用 `tokio-tungstenite = "0.28"` 默认特性，对 `https://`/`wss://` 显式 fail-closed 返回 `hub_tls_unavailable`（不静默降级）；生产远程 TLS 握手未测，将在最终收口诚实标注。
- 审查备忘：`ws_access_rpc.rs` 已新增 `is_hub_session: bool` 字段；当前靠 `AuthorizationService` 拒绝无 `access.manage` 权限的 Hub 会话，后续最终 code review 一并核查是否追加硬拒守卫。
