# Rust Daemon 核心运行时、$LYREL_HOME SQLite 存储、权限模型与监督进程生命周期

Type: grilling
Status: open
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
