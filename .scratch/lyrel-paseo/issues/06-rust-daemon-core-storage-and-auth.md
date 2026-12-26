# Rust Daemon 核心运行时、$LYREL_HOME SQLite 存储、权限模型与监督进程生命周期

Type: grilling
Status: resolved
Blocked by: 01, 05

## Question

如何设计纯 Rust `lyrel daemon` 的监督进程/工作进程双层模型、隔离的 `$LYREL_HOME` 存储与 SQLite Schema、9 个语义权限与 5 步连接准入机制、`owned_subscriptions` 与幂等创建回执，以及跨平台受管进程回收机制？

### 职责边界与参考基线

- **接管模块**：`paseo/packages/server/src/server/{bootstrap.ts,websocket/,session/,database/,migrations/,access/,auth/,authentication/,authorization/,directory-sync/,workspace-labels/,creation/,message-receipts/,managed-processes/,network/,sync/,pagination/}`、`paseo/packages/server/src/process-launcher/`、`paseo/packages/server/src/utils/spawn.ts`、`paseo/packages/server/src/utils/tree-kill.ts`，以及 `paseo/docs/{architecture.md,data-model.md,permissions.md}`、`paseo/SECURITY.md`。
- **前置依赖**：[Paseo v0.22.4 Wire 协议、二进制帧与 SQLite 存储全景调研](./01-research-paseo-wire-protocol-and-sqlite-schema.md)、[Cargo 工作区拓扑、lyrel-protocol 强类型协议层与二进制多路复用架构](./05-workspace-topology-and-protocol-crate.md)。

### 本单待决定的核心架构/设计问题

1. **Supervisor + Worker 进程模型与 `lyrel.pid` 发布契约**：如何实现 `lyrel daemon` 的 Supervisor/Worker 分离（支持 `reload`、优雅 `stop --keep-terminals`、`desktopManaged` 标识替换、`lyrel.pid` 就绪端点发布与防陈旧锁抢占）？明确 POSIX 信号与 Windows 命名管道/优雅关闭路径差异，确保默认端口与 Paseo `6767` 完全隔离。
2. **`$LYREL_HOME` 文件布局与 `lyrel.db` SQLite 并发模型**：选定 Rust SQLite 驱动（`rusqlite` bundled vs `sqlx`）与 WAL 事务策略；确定 `lyrel.db` 表结构与迁移策略（对齐 `paseo.db` 全量业务表）、`config.json`/`projects.json`/`hosts.json`/`schedules/`/`daemon-keypair.json` 的原子写（temp + fsync + rename）与 Windows `EBUSY`/`EPERM` 重试策略。
3. **WebSocket 会话层与 `owned_subscriptions`**：设计 `tokio` + `axum`/`tokio-tungstenite` HTTP/WS 共享监听服务（同时承接 `/ws`、`/mcp`、`/_internal/mcp/agents`、可选自托管 Web UI 静态资源）；实现 DNS-rebinding 主机名校验、WS 顶层 `ping`/`pong` 45s 租约（10s 检查，与 Session 层带 `requestId` 的 RTT `ping`/`pong` 区分）、`64 MiB` 物理出站高水位线（`physical-socket.ts:4`）及独立 `subscriptionId` 的源连接绑定/释放/重连重建机制。
4. **`Principal`、9 个语义权限与 5 步准入顺序**：精确实现 `daemon.read`/`daemon.manage`/`tunnel.manage`/`access.manage`/`workspace.read`/`workspace.write`/`workspace.manage`/`automation.manage`/`hub.execute` 的加法授权检查、challenge-response 设备密钥验签、`invite_used` 单次配对邀请、密码变更/移除时的会话剔除与防暴力枚举队列。
5. **Directory Sync 序列与 Creation / Message Receipts 幂等日志**：定义共享 daemon generation 下 `projects`/`workspaces`/`agents` 各自单调递增序列与有界 tombstone 策略；独立于 directory sequence 的 `workspace-labels` 订阅序列；`creation` journal 与 `message-receipts` 的请求哈希、中断后 `agent_request_outcome_unknown` 语义。
6. **Managed Processes 账本、后台回收与出站代理策略**：设计基于 PID + 进程启动身份（POSIX `ps`/procfs 与 Windows 进程创建时间）的受管进程账本与启动无阻塞 orphan reaper；落实 `HTTPS_PROXY`/`HTTP_PROXY`/`NO_PROXY`（loopback 直连、大小写优先级、无效值告警忽略）策略，且不污染 Agent/Terminal 子进程环境。

### 约束与交付出口

- **约束**：遵守 [ADR-0001](../../../docs/adr/0001-full-stack-rust-daemon-with-paseo-wire-compatibility.md) 与 [ADR-0002](../../../docs/adr/0002-mixed-nsh-client-and-single-multirole-backend-binary.md)；所有测试必须使用隔离临时 `$LYREL_HOME` 与随机/专用端口，绝不触碰本机 `~/.paseo` 与 `6767` 端口；权限检查统一收敛在 authorization 模块，严禁散落为 RPC 名字符串判断。
- **交付出口**：产出 Daemon 核心运行时分层图、`lyrel.db` 完整 DDL 与原子文件清单、准入状态机与幂等回执错误码契约，以及独立进程启动/崩溃恢复/权限矩阵测试规格。

## Answer

本单（Q1–Q6）已全部确认定稿，确定了 `crates/lyrel-daemon` 的核心运行时分层、存储与并发模型、HTTP/WS 安全监听、授权准入状态机、同步与幂等回执契约以及进程/代理治理方案（延续 [ADR-0001](../../../docs/adr/0001-full-stack-rust-daemon-with-paseo-wire-compatibility.md)、[ADR-0002](../../../docs/adr/0002-mixed-nsh-client-and-single-multirole-backend-binary.md) 与 [ADR-0005](../../../docs/adr/0005-workspace-isolation-and-pure-rust-protocol-seam.md)，无需新增独立 ADR）。

### 1. Daemon 核心运行时分层与 Supervisor/Worker 生命周期

```text
lyrel daemon start/run (Supervisor, owns lyrel.pid)
  ├── Control IPC (POSIX 0700 UDS / Windows owner-only Named Pipe)
  │     └── reload | stop | stop --keep-terminals | desktopManaged replace
  └── spawns child: lyrel daemon --worker (Daemon Worker)
        ├── Owner IPC Endpoint (published in lyrel.pid -> direct Owner admission)
        ├── Main HTTP/WS Server (tokio + axum, default 127.0.0.1:6789)
        │     ├── Host DNS-rebinding guard (first)
        │     ├── /mcp (+ COMPAT /mcp/agents; hard 403 on any Origin header)
        │     ├── /_internal/mcp/agents & /api/terminal-activity
        │     ├── /ws (45s lease, 64 MiB HWM, FrameTransport, owned_subscriptions)
        │     └── Auth/CORS + optional self-hosted Web UI static fallback
        ├── Ephemeral Tunnel MCP Listener (127.0.0.1:0, /mcp & /oauth/* only)
        ├── AuthorizationService & 5-Step Admission + PasswordAttemptLimiter
        ├── Storage Layer (rusqlite bundled: Writer Thread + Read Pool + WalCheckpointer + atomic_fs)
        ├── DirectorySync + WorkspaceLabels (2PC) + Creation/Message Receipts
        └── ManagedProcessLedger + Non-blocking Orphan Reaper + Daemon-only Outbound Proxy
```

- **默认隔离值**：`$LYREL_HOME`（默认 `~/.lyrel`）、默认端口 **`6789`**（彻底隔离 Paseo `6767`）、锁文件 `$LYREL_HOME/lyrel.pid`。
- **`lyrel.pid` 与陈旧锁判定**：字段与 Paseo `PidLockInfo` 对齐（`pid`/`startedAt`/`hostname`/`uid`/`listen`/`ownerEndpoint`/`serverId`/`desktopManaged`/`heartbeat: true`/`bootId`）；每 `30s` 刷新 mtime 心跳；结合 Linux `/proc/sys/kernel/random/boot_id` 与跨平台启动时间 `5_000ms` 容差判定跨重启陈旧锁，杜绝 PID 复用误杀。
- **跨平台控制通道**：Supervisor ↔ Worker 及本地 Owner 入口均使用私有 IPC（POSIX `0700` UDS，严格遵守 macOS `103B` / Linux `107B` `sun_path` 字节预算与 `$TMPDIR`/`/tmp` 回退；Windows 使用 owner-only DACL Named Pipe），用显式控制帧承载 `reload`、`stop`、`stop --keep-terminals` 与 `desktopManaged` 替换，消除 Windows 缺少 POSIX 信号的差异。

### 2. `$LYREL_HOME` 原子文件清单与 `lyrel.db` SQLite 并发架构

- **SQLite 引擎与并发模型**：选用 **`rusqlite`（`features = ["bundled"]`）**，架构为「**单写者专属线程 + 小型只读连接池（`SQLITE_OPEN_READ_ONLY` + `query_only = ON`）+ 独立后台 `WalCheckpointer` 线程**」。
- **安全打开与版本防降级**：启动先以只读方式检查 `schema_versions (module, version, min_reader_version)`；若任意模块 `min_reader_version` 高于当前版本，立即返回 `DatabaseSchemaTooNewError` 且**不修改数据库页、不创建 WAL sidecar**。
- **运行 PRAGMA 与文件权限**：`busy_timeout = 5000`、`auto_vacuum = INCREMENTAL`（空库）、`journal_mode = WAL`、`synchronous = NORMAL`、`checkpoint_fullfsync = ON`、`foreign_keys = ON`、`temp_store = MEMORY`、`journal_size_limit = 64 MiB`、`wal_autocheckpoint = 10000`（checkpointer 退出时回退 `1000`）；`lyrel.db`/`-wal`/`-shm` 每次打开强制 `0600`/owner-only。
- **完整业务 Schema**：对齐 [调研 01](../research/01-paseo-wire-protocol-and-sqlite-schema.md) 全部 11 模块 28 张表（`schema_versions`、`timeline` 6 表 v2、`agent_message_queues` 2 表 v2、`agent_subscriptions` 1 表、`mcp_server` 2 表 v2、`access` 4 表 v3、`workspaces` 2 表、`creations` 3 表、`message_receipts` 2 表、`agents` 3 表 v2、`provider_instances` 2 表）。
- **私有原子文件落盘（`atomic_fs`）**：`config.json`、`server-id`、`daemon-keypair.json`、`lyrel.pid`、`push-tokens.json`、`projects/projects.json`、`projects/workspace-labels.json`、`projects/workspace-labels.transaction.json`、`hosts.json`、`hub-relationship.json`、`schedules/<id>.json`、`change-request-watches.json`、`runtime/managed-processes/<id>.json` 全部通过同目录临时文件（`0600` / owner-only ACL）+ `sync_all()` + 原子替换写入，Windows 读/替换附加 `EPERM`/`EBUSY`/`EACCES` `250ms` 短窗口重试（10ms 步进）。

### 3. WebSocket 物理层、安全顺序与 `owned_subscriptions`

- **中间件顺序不可颠倒**：① DNS-rebinding `Host` 校验 → ② `/mcp`（及 `COMPAT` `/mcp/agents`，任意 `Origin` 头直接 `403`）→ ③ `/_internal/mcp/agents` & `/api/terminal-activity` → ④ `/ws` → ⑤ Bearer 认证/CORS 与自托管 Web UI 静态资源。
- **保活租约与高水位线**：
  - WS 顶层 `{ type: "ping" }` / `{ type: "pong" }` 驱动物理连接 `45_000ms` 租约（`10_000ms` 巡检；首条 `ping` 触发 claim，任意入站帧续期，plugin socket 豁免），与 Session 层带 `requestId` 的 RTT `ping`/`pong` 严格分离；
  - 物理连接出站缓冲超 **`64 MiB`** 立即 `close_at_outbound_high_water` 强断防 OOM；
  - `FrameTransport` (`0x31`) 大于 `256 KiB` 交 `tokio::task::spawn_blocking`，由每连接有序收发任务保持 FIFO，对端断连时先 `flush_inbound()` 再 `close()`。
- **强类型 `owned_subscriptions`**：以连接 `SourceId` + 类型化 `DeliveryProof` 句柄替代 Node 的 `WeakMap` + `AsyncLocalStorage`；握手时一次性绑定 `Modern`/`Legacy` 禁止重协商；`Modern` 强制服务端签发 UUID `subscriptionId`（拒绝客户端自选 ID），请求级绑定 `CancellationToken` 断连自动取消；仅允许 `file_explorer_request` 与 `plugin.rpc.invoke.request` 发出二进制回复；权限撤销时通过 terminal bypass 发送 `plugin.rpc.closed`。

### 4. `Principal`、9 个语义权限、5 步准入与防暴力破解

- **单一授权收敛点 `AuthorizationService`**：仅接受解析后的**领域操作枚举**（严禁按原始 RPC 字符串名判断）校验 9 个加法权限（`daemon.read`、`daemon.manage`、`tunnel.manage`、`access.manage`、`workspace.read`、`workspace.write`、`workspace.manage`、`automation.manage`、`hub.execute`）；UI 预设 `owner`/`operator`/`viewer` 展开为显式权限保存，不持久化角色；内部模型预留 `Grant { permission, resource: Daemon | Workspace(Vec<WorkspaceId>) }`。
- **5 步准入状态机**：本地 Owner IPC 直接授予 `owner`；所有网络/中继连接（含 `127.0.0.1`）在完成 Ed25519 挑战（`paseo-device-auth/1\0{serverId}\0{daemonPublicKeyB64}\0{nonce}`）后按固定顺序判定：① Pairing invitation（未同时带 plugin credential 时；忽略随附密码）→ ② Sign-in plugin → ③ 未吊销设备密钥 → ④ Host password → ⑤ 开放模式放行 `owner` 或拒绝。邀请兑换与取消共用 `consumed_at` 统一报 `invite_used`；修改/移除密码立即剔除纯密码会话并校验 `enrolledCredentialId` 防远程自锁；依据 `NegotiatedSessionCaps.hello_rejection_mode` 执行 `hello.rejected` 降级。
- **`PasswordAttemptLimiter`**：全局共享限流器（`max_concurrent = 2`、`max_queued = 16`、`free_failures = 3`、`500ms -> 5s` 指数退避、`60s` 重置窗口），密码哈希在 `spawn_blocking` 执行（新密码默认 `argon2id`，同时兼容验证 `bcrypt` 哈希），队列满时在询问 Sign-in plugin 前直接以 `1013 Too many password attempts` 拒绝。

### 5. Directory Sync、Workspace Labels 2PC 与幂等回执契约

- **Directory Sync**：共享单次启动 `generation` UUID，按可见性派生 `""` / `":background"` / `":background-workspaces"`；`projects` / `workspaces` / `agents` 独立单调 `seq`、`max_tombstones = 5_000` FIFO 淘汰与 `256` 近期环形缓冲；`agent.queue` / `workspace.archive` / `agent.archive` 走通用 `<prefix>.sync.{request,response}` + `.update` 协议。
- **Workspace Labels**：独立 `generation` + `256` 变更日志 + `projects/workspace-labels.transaction.json` 两阶段提交；Daemon 启动时必须在发布工作区与目录之前完成事务恢复，状态不确定时 fail-closed 抛出 `workspace_label_storage_uncertain`。
- **Creation / Message Receipts**：保留期 `14` 天、每 `6h` 清理（批大小 `2000`/`5000`），仅保存请求 SHA-256 指纹与 ID（绝不保存 prompt/密钥）；**永不清理 `in_flight IS NOT NULL` 或 `state = 'pending'` 记录**；中断恢复或连接丢失时对未知投递结果返回稳定错误码 `agent_request_outcome_unknown`（不自动重放非幂等写操作）。

### 6. 进程治理与出站代理策略

- **摒弃 Node `process-launcher`**：Rust `std`/`tokio::process::Command` 在 Linux 原生走 `posix_spawn`/`vfork`，不再移植 Node/libuv 的 50 MiB fd-passing 代理进程。
- **跨平台受管进程账本与非阻塞 Orphan Reaper**：持久化 `$LYREL_HOME/runtime/managed-processes/<id>.json`（PID + 启动时间 + 命令行身份）；启动时后台异步回收孤儿（`5s` 优雅 → `1s` 强杀）；身份核验禁止仅凭 bare PID（Linux 读 `/proc/<pid>/stat` + `cmdline`、macOS 用 `proc_pidinfo`/`ps`、Windows 优先 Win32 `OpenProcess`/`GetProcessTimes` + 命令行校验）；进程树强杀严禁误将独立 `terminal-worker` 纳入 Daemon 的 kill-on-close Job Object。
- **Daemon 专属出站代理**：启动时一次性解析 `http_proxy`/`HTTP_PROXY`、`https_proxy`/`HTTPS_PROXY`、`no_proxy`/`NO_PROXY`（POSIX 小写优先、Windows 忽略大小写、强制绕过 `localhost`/`127.0.0.1`/`[::1]`/`::1`、非法 URL 仅告警忽略且不打印凭证），仅配置于 Daemon 自身出站 HTTP/WS 客户端，绝不修改 Agent/Terminal 子进程环境。

### 7. 独立测试规格（全部使用隔离临时 `$LYREL_HOME` 与动态端口 `0`）

1. **进程与崩溃恢复套件**：Supervisor 启动/热 `reload`/`stop`/`stop --keep-terminals`、陈旧 `lyrel.pid`（模拟旧 `bootId` 与已退出 PID）安全接管、`desktopManaged` 替换、`workspace-labels.transaction.json` prepared/committed 崩溃恢复、`schema_versions` 高版本 `min_reader_version` 只读拒启。
2. **权限与准入矩阵套件**：覆盖 9 个语义权限 × 全部领域操作正反用例、5 步准入全部组合（含邀请 + 插件凭证冲突、取消后 `invite_used`、改/删密码剔除纯密码会话与 `enrolledCredentialId` 保护、限流队列满 `1013`）。
3. **WS 与幂等套件**：45s 租约过期强断、`64 MiB` 出站高水位强断、`owned_subscriptions` Modern 拒自选 ID 与断连 `CancellationToken` 中止、`DirectorySync` 游标过期/跨 visibility 隔离、`creation`/`message-receipts` 中断后 `agent_request_outcome_unknown` 与 14 天清理不误删 `pending`。
