# 02: lyrel-daemon HTTP/WS 安全管线、授权准入（9 权限/5 步准入/限流）与 owned_subscriptions

**What to build:** 在 `lyrel-daemon` 上打通生产级安全 HTTP/WS 监听、保活租约与出站背压、强类型 `owned_subscriptions` 请求级订阅管理、集中式 9 个语义权限校验、完整 5 步连接准入与防暴力密码限流，确保客户端或测试工具经由本地 Owner IPC 与网络 WebSocket 均获得确定且可审计的准入、授权与流控语义。

**Blocked by:** 01: lyrel-daemon 存储引擎（SQLite 28 表、atomic_fs）与 Supervisor/Worker 生命周期及进程治理

**Status:** resolved

- [x] 共享监听服务基于 `tokio` + `axum` 严格锁定中间件顺序：① DNS-rebinding `Host` 校验 → ② 外部 `/mcp` 与 `COMPAT` `/mcp/agents`（携带任意 `Origin` 头硬拒 `403`，未启用业务端点返回 JSON `404` 而不回退 SPA）→ ③ 内部 `/_internal/mcp/agents` 与 `/api/terminal-activity` 占位边界 → ④ `/ws` → ⑤ Bearer 认证 / CORS 与静态资源回退。
- [x] 顶层 WS `ping`/`pong` 驱动 `45_000ms` 物理租约（`10_000ms` 巡检；首条 `ping` 触发 claim，任意入站帧续期），与会话层带 `requestId` 的 RTT `ping`/`pong` 严格隔离；物理出站缓冲超 `64 MiB` 立即强断保护内存；`FrameTransport` (`0x31`) 大于 `256 KiB` 交 `spawn_blocking` 并由每连接有序任务保持严格 FIFO（对端关闭先 flush 入站再关闭）。
- [x] 强类型 `owned_subscriptions` 基于 `SourceId`、`DeliveryProof` 与请求级 `CancellationToken` 实现：握手期一次性绑定 `Modern`/`Legacy` 禁止重协商；`Modern` 强制服务端签发 UUID `subscriptionId` 并拒绝客户端自选 ID；断连自动取消订阅；权限撤销经 terminal bypass 发送关闭通知；二进制回复仅放行受允许的合法请求类型。
- [x] 单一 `AuthorizationService` 仅接受解析后的领域操作枚举校验 9 个加法语义权限（`daemon.read`、`daemon.manage`、`tunnel.manage`、`access.manage`、`workspace.read`、`workspace.write`、`workspace.manage`、`automation.manage`、`hub.execute`）；UI 预设 `owner`/`operator`/`viewer` 仅展开为显式 grants；内部预留资源作用域 `Grant`。
- [x] 5 步准入状态机：本地 Owner IPC 直接授 `owner`；所有网络与中继连接（含 `127.0.0.1`）在完成 Ed25519 挑战（`paseo-device-auth/1\0{serverId}\0{daemonPublicKeyB64}\0{nonce}`）后严格按序判定：① **Pairing invitation**（未同时带 plugin credential 时；忽略随附密码）→ ② Sign-in plugin 扩展钩子 → ③ 未吊销设备密钥 → ④ 主机密码 → ⑤ 开放模式放行 `owner` 或拒绝；已兑换与已取消邀请共用 `consumed_at` 统一报 `invite_used`；改/删密码立即剔除纯密码会话并校验 `enrolledCredentialId` 防远程自锁；按 `NegotiatedSessionCaps.hello_rejection_mode` 降级发送拒绝响应。
- [x] 全局共享 `PasswordAttemptLimiter`（`max_concurrent = 2`、`max_queued = 16`、`free_failures = 3`、`500ms -> 5s` 指数退避、`60s` 重置窗口），在阻塞线程池执行 `argon2id`（兼容校验 `bcrypt`），队列满时在触发其他钩子前直接返回 `1013 Too many password attempts`。
- [x] 通过黑盒 WS/IPC 测试覆盖中间件顺序、租约到期强断、`64 MiB` 高水位强断、异步编解码 FIFO、`owned_subscriptions` 取消与拒自选 ID、9 权限 × 领域操作正反矩阵、5 步准入全组合与 `1013` 限流；根工作区 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 与共享三 crate `wasm32` 检查全部通过。

## Comments

- 已将已批准分支 `ticket/02-daemon-http-ws-auth` 通过 `git merge --no-edit`（Fast-forward）合并到本地分支 `feat/slice-1-e2e-shell`。
- 合并提交 SHA：`75a2127c7affa6cb4e3b7e6ad4af7149d4596b07`（父提交：`3c79f65565d9fc9cf0937d2086395ade84897901`）。
- 合并后在 `feat/slice-1-e2e-shell` 上运行的验证门禁结果（全部退出码为 `0`）：
  - `cargo fmt --check` → exit `0`
  - `cargo clippy --workspace --all-targets -- -D warnings` → exit `0`
  - `cargo test --workspace` → exit `0`，总计 `110 passed; 0 failed; 0 ignored`
    - `lyrel-crypto`：`15 passed`（`device_auth` 2、`noise_vectors` 4、`protected_records` 4、`secure_channel` 5；单测/文档测试 0）
    - `lyrel-daemon`：`54 passed`（`access_admission` 8、`authorization` 7、`daemon_lifecycle_e2e` 4、`database_and_schema` 3、`http_ws_security` 10、`managed_processes` 2、`owned_subscriptions` 6、`password_limiter` 5、`paths_and_atomic_fs` 4、`pid_lock_and_ipc` 2、`proxy` 3；单测/文档测试 0）
    - `lyrel-protocol`：`31 passed`（`binary_and_transport` 8、`core_session_rpcs` 6、`project_config` 4、`protocol_audit` 7、`protocol_contracts` 6；单测/文档测试 0）
    - `lyrel-workflows`：`10 passed`（`workflow_engine` 10；单测/文档测试 0）
  - `cargo check -p lyrel-protocol -p lyrel-crypto -p lyrel-workflows --target wasm32-unknown-unknown` → exit `0`
