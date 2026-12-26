# Paseo v0.22.4 (`bc54926e5`) Wire 协议、二进制帧、Noise NK 中继加密与 SQLite 存储架构调研报告

> **源码基线说明**
> - 仓库路径：`c:\Users\dlivx\Documents\nsh\lyrel\paseo`
> - Git commit：`bc54926e5`（`git describe --tags --always` → `v0.22.5-nightly.20261225.1-42-gbc54926e5`）
> - 包版本号：`paseo/package.json`、`packages/protocol/package.json`、`packages/server/package.json`、`packages/relay/package.json` 均为 **`0.22.4`**。
> - 本文所有结论均直接来自上述一手源码；文末汇总了所有发现的**文档与源码不一致处**。

---

## 1. 顶层 WebSocket 信封、握手、保活租约与能力协商

### 1.1 顶层信封结构（WS-Level Messages）

依据：`paseo/packages/protocol/src/messages.ts:9712-9883`、`paseo/packages/protocol/src/validation/ws-outbound-envelope.ts:1-50`。

**入站顶层信封 `WSInboundMessageSchema`**（`discriminatedUnion("type", [...])`）：

| `type` | Schema | 关键字段 | 处理阶段 |
| --- | --- | --- | --- |
| `"ping"` | `WSPingMessageSchema` | 无额外字段（仅 `{ type: "ping" }`） | 已建立会话后：刷新租约（非 plugin socket）并回 `{ type: "pong" }`（`websocket-server.ts:5110-5118`） |
| `"hello"` | `WSHelloMessageSchema` | `clientId`, `clientType` (`"mobile"\|"browser"\|"cli"\|"mcp"\|"hub"`), `protocolVersion` (int), `sessionPermissions?`, `routed?`, `hostLink?`, `producer?: { serverId, sourceId }`, `auth?` (`password` \| `localCredential` \| `plugin`), `device?: { alg: "ed25519", publicKeyB64, label? }`, `invite?`, `appVersion?`, `clientInfo?`, `capabilities?` (`.passthrough()`) | pending 阶段首帧，超时 `HELLO_TIMEOUT_MS = 15_000`（`websocket-server.ts:823`） |
| `"hello.proof"` | `WSHelloProofMessageSchema` | `alg: "ed25519"`, `signatureB64` | 收到 `hello.challenge` 后提交设备签名证明 |
| `"tunnel_hello"` | `WSTunnelHelloMessageSchema` | `ticket` | 独立网络隧道 WebSocket 握手请求 |
| `"recording_state"` | `WSRecordingStateMessageSchema` | `isRecording: boolean` | 顶层兼容消息；当前服务端直接 `return;` 忽略（`websocket-server.ts:5128-5130`） |
| `"session"` | `WSSessionInboundSchema` | `message: SessionInboundMessageSchema` | 业务 RPC/事件信封（未完成 `hello` 前发送以 `4002` 关闭） |

**出站顶层信封 `WSOutboundMessageSchema`**：

| `type` | Schema | 关键字段 |
| --- | --- | --- |
| `"pong"` | `WSPongMessageSchema` | 无额外字段（仅 `{ type: "pong" }`） |
| `"session"` | `WSSessionOutboundSchema` | `message: SessionOutboundMessageSchema` |
| `"hello.challenge"` | `WSHelloChallengeMessageSchema` | `nonce`, `daemonPublicKeyB64`, `serverId?` |
| `"hello.rejected"` | `WSHelloRejectedMessageSchema` | `reason: string`, `accepts?: string[]`, `message?: string`, `action?: HelloRejectedAction`（`type: "open_url"`, 仅允许 `http:`/`https:`，URL ≤ 2048，label ≤ 120，`hello-rejected-action.ts:3-31`） |

> 另有仅用于隧道交接响应的 `WSTunnelHandshakeResponseSchema`：`tunnel_ready`（`maxFramePayloadBytes`, `initialStreamWindowBytes`, `initialConnectionWindowBytes`）和 `tunnel_error`（`code`, `message`），位于 `messages.ts:9847-9864`。

### 1.2 握手、设备挑战签名与 `hello.rejected` 降级

- 协议版本常量：`WS_PROTOCOL_VERSION = 1`（`websocket-server.ts:830`）。
- 设备认证签名原文（`paseo/packages/protocol/src/device-auth-transcript.ts:1-16`）：
  `paseo-device-auth/1\0{serverId}\0{daemonPublicKeyB64}\0{nonce}`（UTF-8 编码，Ed25519 签名）。
- `KNOWN_HELLO_REJECTED_REASONS`（`messages.ts:9803-9815`）：
  `"password_required"`, `"incorrect_password"`, `"incompatible_protocol"`, `"auth_required"`, `"invalid_credential"`, `"credential_revoked"`, `"invalid_invite"`, `"invite_expired"`, `"invite_used"`, `"account_revoked"`。
- 兼容性降级（`websocket-server.ts:857-911`）：
  - 若客户端声明 `capabilities.evolvable_hello_rejection: true`：原样发送 `reason`、`accepts`、`message?`、`action?`。
  - 仅声明 `hello_rejection: true` 或携带 `hello.auth` 的旧客户端：仅保留 `password_required` / `incorrect_password` / `incompatible_protocol`；其余原因降级为 `password_required`（当 `accepts` 含 `"password"`）或 `incompatible_protocol`；`accepts` 裁剪为 `["password"]` 或 `[]`，且省略 `message`。
  - 两者均未声明且无 `hello.auth` 的老客户端：**不发送** `hello.rejected` 帧，直接以关闭码和 reason 断开。
- 握手成功后，服务端立即推送 `session` 包裹的 `status` 消息（`status: "server_info"`），由 `buildServerInfoStatusPayload`（`websocket-server.ts:3630-3948`）构建。

### 1.3 `status.server_info` 顶层字段

依据：`messages.ts:4688-5055`、`websocket-server.ts:3630-3653`。

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `status` | `"server_info"` | 固定判别值 |
| `protocolVersion` | `int?` | 协商后的协议版本（当前服务端发 `1`） |
| `serverId` | `string` | 稳定宿主 ID（`$PASEO_HOME/server-id`） |
| `hostname` | `string \| null` | 经 transform 缺失转 `null` |
| `version` | `string \| null` | Daemon 版本（经 transform 缺失转 `null`） |
| `machineKind` | `string \| null \| undefined` | 宽松字符串（如 `"laptop"`, `"mini"`, `"cloud"`） |
| `sourceId` | `string?` | host 注册归属身份，独立于 admission 权限 |
| `permissions` | `DaemonPermission[]?` | 当前会话权限集合 |
| `desktopManaged` | `boolean?` | 是否由桌面端托管（影响 `daemonSelfUpdate` 广告） |
| `passwordConfigured` | `boolean?` | 是否配置宿主密码 |
| `passwordManagedByEnv` | `boolean?` | 密码是否由环境变量托管 |
| `localCredentialAuth` | `boolean?` | 是否通过 `local_credential` 准入 |
| `currentAccount` | `{ id, label, avatarRevision }?` | 当前账户信息 |
| `currentCredentialId` | `string \| null \| undefined` | 本次准入使用的设备凭据 ID（v0.22.4 新增） |
| `capabilities` | `{ voice?: { dictation, voice } }?` | 语音能力状态 |
| `features` | `Record<string, boolean \| string[]>` | 详见 1.6 节 |

### 1.4 保活租约（Keepalive Lease）与会话级 ping/pong

依据：`paseo/packages/server/src/server/websocket/physical-socket.ts:5-47`、`websocket-server.ts:1500-1510, 5073, 5110-5118`。

- **物理连接应用层租约**：
  - `APPLICATION_SOCKET_LEASE_MS = 45_000`（客户端每 10s ping 一次，容忍 4 个延迟周期）
  - `APPLICATION_SOCKET_LEASE_CHECK_INTERVAL_MS = 10_000`
  - **claim/renew 语义**：任何入站消息到达 `websocket-server.ts:5073` 调用 `applicationSocketLease.renew(ws)`（**仅续期已 claim 的 socket**）；首次收到 WS 级 `{ type: "ping" }` 时调用 `claim(ws)`（plugin socket 豁免，因由 daemon 自身监督）。
  - 过期后通过 `closePhysicalSocket` 强制断开（优先 `ws.terminate()`，回退 `ws.close()`，无特定 WS 关闭码）。
- **外部会话断线宽限期**：`EXTERNAL_SESSION_DISCONNECT_GRACE_MS = 90_000`（`websocket-server.ts:822`）。
- **注意：存在两套 `ping`/`pong`**：
  - WS 顶层信封：`{ type: "ping" }` / `{ type: "pong" }`（无字段，驱动租约）。
  - Session 层 RPC：`PingMessageSchema`（`messages.ts:3794-3798`: `{ type: "ping", requestId, clientSentAt? }`）与 `PongMessageSchema`（`messages.ts:5066-5074`: `{ type: "pong", payload: { requestId, clientSentAt?, serverReceivedAt, serverSentAt } }`），用于 RTT 测量。
- 其他运行时常量：`SLOW_REQUEST_THRESHOLD_MS = 500`、`SHUTDOWN_SOCKET_CLOSE_GRACE_MS = 1_000`、`WS_RUNTIME_METRICS_FLUSH_MS = 30_000`、`NOTIFIED_UNREAD_FINISH_MAX_ENTRIES = 2048`（`websocket-server.ts:820-831`）。

### 1.5 全部 `CLIENT_CAPS`（共 34 项）

依据：`paseo/packages/protocol/src/client-capabilities.ts:1-98`；对比 `WSHelloMessageSchema.capabilities`（`messages.ts:9753-9784`）。

| # | TS Key (`CLIENT_CAPS.*`) | Wire Value | `WSHelloMessageSchema` 显式声明 |
| --- | --- | --- | --- |
| 1 | `terminalChunkedReplay` | `"terminal_chunked_replay"` | 否（靠 `.passthrough()`） |
| 2 | `binaryChunkingV1` | `"binary_chunking_v1"` | 否（靠 `.passthrough()`） |
| 3 | `frameCodecs` | `"frame_codecs"` | 是（`string[]?`） |
| 4 | `helloRejection` | `"hello_rejection"` | 是 |
| 5 | `evolvableHelloRejection` | `"evolvable_hello_rejection"` | 是 |
| 6 | `ownedSubscriptions` | `"owned_subscriptions"` | 否（靠 `.passthrough()`） |
| 7 | `explicitEventSubscriptions` | `"explicit_event_subscriptions"` | 是 |
| 8 | `allProviders` | `"all_providers"` | 是 |
| 9 | `selectiveAgentTimeline` | `"selective_agent_timeline"` | 是 |
| 10 | `reasoningMergeEnum` | `"reasoning_merge_enum"` | 是 |
| 11 | `customModeIcons` | `"custom_mode_icons"` | 是 |
| 12 | `terminalReflowableSnapshot` | `"terminal_reflowable_snapshot"` | 是 |
| 13 | `providerSubagents` | `"provider_subagents"` | 是 |
| 14 | `providerSubagentArchive` | `"provider_subagent_archive"` | 否（靠 `.passthrough()`） |
| 15 | `projectedSubagentTimeline` | `"projected_subagent_timeline"` | 否（靠 `.passthrough()`） |
| 16 | `projectUpdates` | `"project_updates"` | 是 |
| 17 | `compactProviderSnapshots` | `"compact_provider_snapshots"` | 是 |
| 18 | `providerSnapshotReferences` | `"provider_snapshot_references"` | 是 |
| 19 | `timelineReplacementInvalidation` | `"timeline_replacement_invalidation"` | 是 |
| 20 | `timelineRewindOperations` | `"timeline_rewind_operations"` | 是 |
| 21 | `timelineNotifications` | `"timeline_notifications"` | 是 |
| 22 | `pluginTimelineItems` | `"plugin_timeline_items"` | 是 |
| 23 | `timelineProviderSwitches` | `"timeline_provider_switches"` | 是 |
| 24 | `workspaceSetupObservation` | `"workspace_setup_observation"` | 否（靠 `.passthrough()`） |
| 25 | `pluginBinaryPayloads` | `"plugin_binary_payloads"` | 否（靠 `.passthrough()`） |
| 26 | `workspaceSetupBlocked` | `"workspace_setup_blocked"` | 否（靠 `.passthrough()`） |
| 27 | `backgroundAgents` | `"background_agents"` | 是 |
| 28 | `browserHost` | `"browser_host"` | 是（`BrowserAutomationHostCapabilitySchema?`） |
| 29 | `agentActiveTurnBehaviors` | `"agent_active_turn_behaviors"` | 否（靠 `.passthrough()`） |
| 30 | `workspaceWaitingStatus` | `"workspace_waiting_status"` | 否（靠 `.passthrough()`） |
| 31 | `projectlessWorkspaces` | `"projectless_workspaces"` | 是 |
| 32 | `workspaceArchiveWarnings` | `"workspace_archive_warnings"` | 是 |
| 33 | `deviceAuth` | `"device_auth"` | 是 |
| 34 | `keepsHostPassword` | `"keeps_host_password"` | 是 |

此外 `WSHelloMessageSchema.capabilities` 额外显式声明了两个不在 `CLIENT_CAPS` 中的历史布尔字段：`voice`、`pushNotifications`（`messages.ts:9755, 9760`）。

### 1.6 `server_info.features.*` 完整清单（Schema 共 159 项）

依据：`paseo/packages/protocol/src/messages.ts:4717-5042` 与 `paseo/packages/server/src/server/websocket-server.ts:3653-3946`。

> 以下按域分组列出全部 **159** 个字段。除标注条件发射或「仅 Schema 未发射」外，`buildServerInfoStatusPayload` 均恒发 `true`。

- **传输 / 订阅 / 安全（12）**：`connectedHosts`, `hostMultiplexing`, `relayProtectedSecurity`, `explicitEventSubscriptions`, `ownedSubscriptions`, `binaryChunkingV1`, `frameCodecs`（类型 `string[]?`，仅 `this.frameCodecs.length > 0` 时发射）, `networkTunnel`, `routedNetworkTunnel`, `daemonAccounts`（仅 `this.accessService` 存在时）, `independentHostPassword`, `diffSubscription`
- **Daemon / 配置 / 推送 / 工具（19）**：`daemonStatusRpc`（条件 `this.advertiseDaemonStatusRpc`）, `tailscale`（条件 `advertiseDaemonStatusRpc && setTailscaleEnabled`）, `connectedClients`, `daemonConfigReload`, `daemonPasswordManagement`, `daemonToolsConfig`, `daemonDiagnostics`, `daemonSelfUpdate`（值 `desktopManaged !== true`）, `relayConfig`（条件 `this.advertiseRelayConfig`）, `speechSettings`, `idleRuntimeCleanupSetting`, `resumeOnStartupSetting`, `metadataGenerationInstructions`, `discoveryQuery`, `pushTokenRevocation`, `pushNotificationPreferences`, `pushNotificationHidePreviews`, `tunnelProviders`（条件 `this.tunnelManager`）, `workspaceScriptTunnels`（条件 `this.tunnelManager`）
- **MCP Server（2）**：`mcpServer`（条件 `this.mcpServer`）, `mcpServerOAuth`（条件 `this.mcpServer`）
- **用量 / 技能 / 外部认证（5）**：`usageSetting`, `usageSources`, `usageReportUpdates`, `skillManagement`, `hubRelationship`
- **插件（14）**：`plugins`, `pluginManagement`, `pluginRequired`, `pluginLogs`, `pluginGitManagement`, `pluginSourceInstallation`, `pluginSourceUpdates`, `pluginRegistry`, `pluginRegistryScorecards`, `pluginThemes`, `pluginSettings`, `pluginTimelineItems`, `pluginSubscriptions`, `pluginNotifications`, `pluginAuthentication`（共 15 项，含 `pluginAuthentication`）
- **Provider（17）**：`providersSnapshot`, `providersSnapshotCwd`, `providerInstallation`, `providerInstances`, `providerOrder`, `providerOptionControls`, `providerUsageList`, `providerSwitching`, `providerRemoval`, `providerShownModels`, `hopliteProvider`（条件 `supportsConfigRequiredProvider("hoplite")`）, `fxProvider`（条件）, `gooseProvider`（条件）, `hermesProvider`（条件）, `providerSubagents`, `providerSubagentArchive`, `providerSubagentNesting`
- **Agent / Timeline / Queue / Receipts（26）**：`agentRequestReceipts`, `creationLifecycle`, `hubAgentRpc`, `toolPolicyEvaluation`, `internalAgents`（**仅 Schema，未发射**）, `backgroundAgents`, `archivedAgentsFilter`, `rewind`, `timelineRewindOperations`, `agentTimelinePromptIndex`, `agentHistorySearch`, `agentDetach`, `agentThinkingUpdate`, `agentForkContext`, `agentForkContextCursor`, `agentBackgroundWork`, `agentBackgroundWorkStop`, `projectedSubagentTimeline`, `wholeTurnTimeline`, `selectiveAgentTimeline`, `timelineFreshnessCheck`, `canonicalSubmittedPrompts`, `agentMessageProvenance`, `agentMessageBatching`, `agentActiveTurnBehaviors`, `nonAgentMessageQueue`, `agentMessageQueue`, `agentTurnIdentity`（**仅 Schema，未发射**）, `unarchiveAgent`, `agentProfiles`, `agentConfigApply`, `uploadedImageAttachments`（共 32 项）
- **Workspace / Project / Directory Sync（31）**：`workspaceRequestReceipts`, `internalWorkspaces`（**仅 Schema，未发射**）, `backgroundWorkspaces`, `directorySync`, `workspaceLabels`（条件 `this.workspaceLabelService`）, `workspaceBaseBranch`, `workspaceSetupRun`, `workspaceSetupObservation`, `workspaceSortTimes`, `workspaceTerminals`, `workspaceMultiplicity`, `workspaceRecovery`, `workspaceArchiveUndo`, `workspaceArchiveList`, `archiveHeads`, `workspaceArchiveWarnings`, `workspaceFileEditing`, `workspacePinning`, `workspaceMarkUnread`, `workspaceGithubRepositorySearch`, `workspaceScriptManagement`, `projectlessWorkspaces`, `stableProjectIdentity`, `projectCustomIcon`, `projectRemove`, `projectAdd`, `projectList`, `projectSuggestions`, `projectGithubClone`, `projectCreateDirectory`, `entityMetadata`
- **Git / Checkout / Forge / FS（16）**：`checkoutWorktreeList`, `worktreeRefActions`, `worktreeRestore`, `checkoutForgeSetAutoMerge`, `checkoutGithubSetAutoMerge`, `githubCheckDetails`, `forgeCheckDetails`, `forgeSearch`, `forgeProviders`, `checkoutRefresh`, `checkoutDiscardChanges`, `checkoutDiffAll`, `commitsList`, `commitBaseClassification`, `fsEntryOps`, `fsEntryDuplicate`, `fileByteWrites`, `importSessionWorkspaceTarget`, `importSessionSearch`（共 19 项）
- **Terminal（7）**：`terminalCollection`, `terminalsSurviveRestart`, `"terminal-restore-modes"`, `"terminal-input-mode-replay"`, `"terminal-size-ownership"`, `"terminal-palette-ownership"`, `"terminal-grapheme-widths"`（注意这 5 项使用连字符 kebab-case 键名）

*(上述分组计数合计：12+19+2+5+15+17+32+31+19+7 = **159** 项，与脚本扫描 `ServerInfoStatusPayloadSchema.features` 数量精确一致。)*

### 1.7 WebSocket 关闭码与消息/缓冲上限

| 常量 / 关闭码 | 数值 | 来源与语义 |
| --- | --- | --- |
| `WS_CLOSE_SERVER_SHUTDOWN` | `1001` | `websocket-server.ts:829` — 服务端启动中/关闭中 |
| *(inline)* | `1002` | `websocket-server.ts:2063` — `FrameTransport` 协议错误 (`Invalid frame transport`) |
| *(inline)* | `1008` | `websocket-server.ts:4810` — 非法 `host_route` 帧；`secure-channel.ts:102,113` — 强制 protected 或重握手 transcript 不匹配 |
| *(inline)* | `1009` | `websocket-message-limit.ts:1` — 入站消息超过 `MAX_WEBSOCKET_MESSAGE_BYTES` |
| `WS_CLOSE_INTERNAL_ERROR` | `1011` | `websocket-server.ts:271,2754` — 内部错误；`secure-channel.ts:112` — daemon 侧加密记录校验失败 |
| `WS_CLOSE_TRY_AGAIN_LATER` | `1013` | `websocket-server.ts:270,1633,3417` — 密码尝试频率受限 (`Too many password attempts`) |
| `WS_CLOSE_HELLO_TIMEOUT` | `4001` | `websocket-server.ts:826,2274` — 15s 内未收到 `hello` |
| `WS_CLOSE_INVALID_HELLO` | `4002` | `websocket-server.ts:827` — 非法 `hello` / `hello.proof` / hello 前发会话或二进制消息（**注**：中继客户端也将 `4002` 用于 `PROTECTED_HANDSHAKE_FAILED_CLOSE_CODE`，见第 4 节） |
| `WS_CLOSE_INCOMPATIBLE_PROTOCOL` | `4003` | `websocket-server.ts:828,3447` — 协议版本不兼容（**注**：中继客户端也将 `4003` 用于 `PROTECTED_RECORD_FAILED_CLOSE_CODE`，见第 4 节） |
| `WS_CLOSE_DAEMON_AUTH_FAILED` | `4401` | `packages/protocol/src/websocket-close-codes.ts:2` — 唯一导出在 `@getpaseo/protocol/websocket-close-codes` 的关闭码；拒绝或撤销访问权限 |

**大小与高水位线限制**：
- `MAX_WEBSOCKET_MESSAGE_BYTES = 100 * 1024 * 1024`（100 MiB，`websocket-message-limit.ts:2`）— Daemon 接受的最大 WS 消息。
- `MAX_RELAY_WEBSOCKET_MESSAGE_BYTES = 32 * 1024 * 1024`（32 MiB，`websocket-message-limit.ts:5`）— Relay 接受的最大加密帧。
- `MAX_PHYSICAL_SOCKET_BUFFERED_BYTES = 64 * 1024 * 1024`（64 MiB，`physical-socket.ts:4`）— 出站高水位线 OOM 保护；触发 `closeAtOutboundHighWater` → `closePhysicalSocket`（优先 `ws.terminate()` 立即切断，避免 close 帧排在堆积数据后面）。
- `MAX_HOST_CHANNEL_FRAME_BYTES = Math.floor((32 MiB - 259) / 6)`（约 5.59 MiB，`binary-frames/host-route.ts:8-10`）— 逻辑宿主信道单帧预算（考虑 JSON 转义最多 6 倍膨胀）。
- `DEFAULT_FRAME_COMPRESSION_MIN_BYTES = 1024`（`frame-transport.ts:14`）— `FrameTransport` 低于 1024 B 不压缩。

---

## 2. Session RPC 域分类、`owned_subscriptions`、Directory Sync 与幂等回执

### 2.1 三种命名规范与消息总量

对 `paseo/packages/protocol/src/messages.ts:4244-4533, 8845-9168` 静态解析：
- **`SessionInboundMessageSchema`**：共 **286** 个变体。
- **`SessionOutboundMessageSchema`**：共 **322** 个变体。
- 实际存在 **3 种命名风格**：
  1. **旧扁平 `snake_case`**（如 `fetch_agents_request` / `fetch_agents_response`、`create_agent_request`、`set_agent_mode_request`）。
  2. **新点分 `<domain>.<action>.request` / `.response`**（及推送事件 `<domain>.<event>`、sync 协议 `<prefix>.sync.request` / `.response` / `.update`）。
  3. **斜杠分隔 `<domain>/<action>` / `<domain>/<action>/response`**（仅 `chat/*`、`loop/*`、`schedule/*` 三个域，见文末文档差异）。

### 2.2 全域 Session RPC 分类表

> 除非注明，点分 `.request` 均有同名 `.response`；斜杠 `<x>` 均有 `<x>/response`；推送/单向消息在「推送 / 特殊响应」列单独列出。

| 域 | 命名风格 | 请求 (`SessionInboundMessage`) | 推送 / 特殊出站 / 双向 |
| --- | --- | --- | --- |
| **Daemon & Clients** | 点分 + 扁平 | 点分：`daemon.clients.list.request`, `daemon.get_status.request`, `daemon.tailscale.set.request`, `daemon.get_pairing_offer.request`, `daemon.config.reload.request`, `daemon.auth.password.set.request`, `daemon.update.request`, `diagnostics.request`, `push.unregister.request`, `subscription.release.request`, `session.events.set_subscription.request`<br>扁平：`get_daemon_config_request`, `set_daemon_config_request`, `read_project_config_request`, `write_project_config_request`, `restart_server_request`, `shutdown_server_request`, `register_push_token`, `client_heartbeat`, `ping`, `list_commands_request` | `daemon.clients.changed`, `daemon.update.progress`, `status`, `pong`, `rpc_error`, `artifact`, `activity_log` |
| **Access (Accounts / Invites / Sessions)** (`access.ts`) | 全点分 | `access.status.get`, `access.policy.set`, `access.accounts.list`, `access.account.update`, `access.account.avatar.set`, `access.account.avatar.get`, `access.account.revoke`, `access.account.upsert_external`, `access.credential.revoke`, `access.invitation.create`, `access.invitation.list`, `access.invitation.revoke`, `access.session.evict`, `access.session.set_scope`（均带 `.request`） | `access.accounts.changed` |
| **Authentication (Plugin Auth)** | 全点分 | `authentication.list_sources`, `authentication.start`, `authentication.observe_attempt`, `authentication.input`, `authentication.cancel`, `authentication.disconnect`, `authentication.revoke`（均带 `.request`） | `authentication.sources.update`, `authentication.attempt.update` |
| **Hosts & Hub** (`hosts.ts` + `messages.ts`) | 全点分 | `hosts.list`, `hosts.add`, `hosts.update`, `hosts.remove`, `hosts.link.open`, `hosts.link.ack.request`, `hosts.route.open`, `hosts.route.frame`, `hosts.route.close`, `hub.management.daemon.connect`, `hub.management.daemon.get_status`, `hub.management.daemon.disconnect`, `hub.management.daemon.permissions.update`, `hub.execution.agent.create`, `hub.execution.agent.validate`, `hub.execution.control` | `hosts.changed`, `hosts.route.frame`, `hosts.route.closed`, `hub.execution.agent.update`, `hub.execution.agent.stream`（注意 `hosts.link.ack.request` 无 `.response`） |
| **Tunnels & Network Tunnel** (`tunnels.ts` + `messages.ts`) | 全点分 | `tunnel.providers.list`, `tunnel.exposures.list`, `tunnel.exposure.open`, `tunnel.exposure.close`, `network.tunnel.create_ticket` | `tunnel.exposure.changed` |
| **MCP Server** (`mcp-server.ts`) | 全点分 | `mcp_server.get_status`, `mcp_server.configure`, `mcp_server.access.list`, `mcp_server.tokens.create`, `mcp_server.credentials.revoke`, `mcp_server.approvals.decide`, `mcp_server.approval_codes.create` | `mcp_server.status.changed`, `mcp_server.access.changed` |
| **Browser Automation** (`browser-automation/rpc-schemas.ts`) | 全点分 | `browser.host.register.request`, `browser.automation.execute.response`（**反向 RPC：daemon 发起 request，client 回 response**） | `browser.automation.execute.request` |
| **Plugins** | 全点分 | `plugin.catalog.get`, `plugin.list`, `plugin.logs.get`, `plugin.directory.install`, `plugin.directory.inspect`, `plugin.source.install`, `plugin.source.status`, `plugin.source.update`, `plugin.source.update.preview`, `plugin.source.update.apply`, `plugin.registry.list`, `plugin.registry.get`, `plugin.reload`, `plugin.enable`, `plugin.disable`, `plugin.set_required`, `plugin.remove`, `plugin.rpc.invoke`, `plugin.rpc.subscribe` | `plugin.rpc.event`, `plugin.rpc.closed`, `plugin.notification` |
| **Providers & Usage** | 混合 | 点分：`provider.controls.list`, `provider.installation.inspect`, `provider.installation.check_updates`, `provider.installation.update`, `provider.installation.update.subscribe`, `provider.instance.secrets.set`, `provider.usage.list`, `usage.list_reports`<br>扁平：`list_provider_models_request`, `list_provider_modes_request`, `list_provider_features_request`, `list_available_providers_request`, `get_providers_snapshot_request`, `refresh_providers_snapshot_request`, `provider_diagnostic_request` | `providers_snapshot_update`, `provider.installation.update.progress`, `provider.installation.update.cleared`, `usage.list_reports.update`（有限流：先 `.update` 后 `.response`） |
| **Agents / Timeline / Queue / Skills** | 混合 | 点分：`agent.create.request`, `agent.unarchive.request`, `agent.metadata.update.request`, `agent.provider.switch.request`, `agent.config.apply.request`, `agent.detach.request`, `agent.rewind.request`, `agent.fork_context.request`, `agent.timeline.append.request`, `agent.timeline.search.request`, `agent.timeline.list_prompts.request`, `agent.timeline.set_subscription.request`, `agent.provider_subagents.list.request`, `agent.provider_subagents.archive.request`, `agent.provider_subagents.timeline.get.request`, `agent.background_work.list.request`, `agent.background_work.stop.request`, `agent.queue.sync.request`, `agent.queue.withdraw.request`, `agent.queue.promote.request`, `agent.archive.sync.request`, `agent.skills.get_status.request`, `agent.skills.reconcile.request`, `agent.skills.uninstall.request`, `agent.skills.save_selection.request`, `agent.skills.import_legacy_selection.request`<br>扁平：`create_agent_request`, `fetch_agents_request`, `fetch_agent_request`, `fetch_agent_history_request`, `fetch_recent_provider_sessions_request`, `fetch_agent_timeline_request`, `update_agent_request`, `delete_agent_request`, `archive_agent_request`, `resume_agent_request`, `import_agent_request`, `refresh_agent_request`, `cancel_agent_request`, `send_agent_message_request`, `wait_for_finish_request`, `close_items_request`, `set_agent_mode_request`, `set_agent_model_request`, `set_agent_thinking_request`, `set_agent_feature_request`, `agent_permission_response`, `clear_agent_attention` | `agent_update`, `agent_stream`, `agent_status`, `agent_deleted`, `agent_archived`, `agent_attention_required`, `agent_permission_request`, `agent_permission_resolved`, `agent.create.update`, `agent.timeline.replacement`, `agent.timeline.rewind`, `agent.provider_subagents.update`, `agent.background_work.update`, `agent.queue.update`, `agent.archive.update` |
| **Projects** | 混合 | 点分：`project.list`, `project.suggestions`, `project.add`, `project.create_directory`, `project.github.clone`, `project.rename`, `project.icon.set`, `project.icon.get`, `project.remove`<br>扁平：`open_project_request`, `project_icon_request` | `project.update` |
| **Workspaces / Labels / Setup / Scripts** | 混合 | 点分：`workspace.create.request`, `creation.subscribe.request`, `workspace.title.set`, `workspace.metadata.update`, `workspace.pin.set`, `workspace.base_branch.set`, `workspace.clear_attention`, `workspace.mark_unread`, `workspace.github.search_repositories`, `workspace.label.list`, `workspace.label.assignment.set`, `workspace.label.update`, `workspace.label.delete`, `workspace.label.delete.inspect`, `workspace.recovery.inspect`, `workspace.recovery.restore`, `workspace.archive.list`, `workspace.archive.sync.request`, `workspace.archive.undo`, `workspace.archive.inspect`, `workspace.setup.subscribe`, `workspace.setup.run`, `workspace.script.list`, `workspace.script.start`, `workspace.script.stop`, `workspace.script.tunnel.open`, `workspace.script.tunnel.close`<br>扁平：`fetch_workspaces_request`, `fetch_workspace_request`, `archive_workspace_request`, `workspace_setup_status_request`, `start_workspace_script_request`, `list_available_editors_request`, `open_in_editor_request` | `workspace_update`, `workspace.create.update`, `workspace.label.update`, `workspace.archive.update`, `workspace_setup_progress`, `script_status_update` |
| **Diff / Checkout / Git / Forge** | 混合 | 点分：`diff.subscribe`, `diff.unsubscribe`, `checkout.diff.get`, `checkout.refresh`, `checkout.discard_changes`, `checkout.rename_branch`, `checkout.commits.list`, `checkout.commits.file_diff`, `checkout.worktrees.list`, `checkout.forge.set_auto_merge`, `checkout.forge.get_check_details`, `checkout.github.set_auto_merge`, `checkout.github.get_check_details`, `forge.search`<br>扁平：`checkout_status_request`, `subscribe_checkout_diff_request`, `unsubscribe_checkout_diff_request`, `checkout_commit_request`, `checkout_merge_request`, `checkout_merge_from_base_request`, `checkout_pull_request`, `checkout_push_request`, `checkout_pr_create_request`, `checkout_pr_merge_request`, `checkout_pr_status_request`, `pull_request_timeline_request`, `checkout_switch_branch_request`, `stash_save_request`, `stash_pop_request`, `stash_list_request`, `validate_branch_request`, `branch_suggestions_request`, `github_search_request`, `directory_suggestions_request`, `paseo_worktree_list_request`, `paseo_worktree_archive_request`, `create_paseo_worktree_request` | `checkout_status_update`, `checkout_diff_update`（注：`diff.unsubscribe` 无单独 response，走订阅释放语义） |
| **Files & FS** | 混合 | 点分：`fs.file.subscribe`, `fs.file.unsubscribe`, `fs.file.write`, `fs.entry.create`, `fs.entry.rename`, `fs.entry.duplicate`, `fs.entry.delete`, `file.upload.request`<br>扁平：`file_explorer_request`, `file_download_token_request` | `fs.file.update` |
| **Terminals** | 混合 | 点分：`terminal.rename.request`<br>扁平：`list_terminals_request`, `subscribe_terminals_request`, `unsubscribe_terminals_request`, `create_terminal_request`, `subscribe_terminal_request`, `unsubscribe_terminal_request`, `terminal_input`, `kill_terminal_request`, `capture_terminal_request` | `terminals_changed`, `terminal_stream_exit`, `terminal_attention_required` |
| **Voice / Dictation / Speech** (`speech/rpc-schemas.ts` + `messages.ts`) | 混合 | 点分：`speech.local_models.list`, `speech.local_models.download`, `speech.local_models.delete`<br>扁平：`voice_audio_chunk`, `abort_request`, `audio_played`, `set_voice_mode`, `dictation_stream_start`, `dictation_stream_chunk`, `dictation_stream_finish`, `dictation_stream_cancel` | `assistant_chunk`, `audio_output`, `transcription_result`, `voice_input_state`, `dictation_stream_ack`, `dictation_stream_finish_accepted`, `dictation_stream_partial`, `dictation_stream_final`, `dictation_stream_error` |
| **Chat** (`chat/rpc-schemas.ts`) | **斜杠** | `chat/create`, `chat/list`, `chat/inspect`, `chat/delete`, `chat/post`, `chat/read`, `chat/wait` | 对应 `chat/*/response` |
| **Loop** (`loop/rpc-schemas.ts`) | **斜杠** | `loop/run`, `loop/list`, `loop/inspect`, `loop/logs`, `loop/stop` | 对应 `loop/*/response` |
| **Schedule** (`schedule/rpc-schemas.ts`) | **斜杠** | `schedule/create`, `schedule/list`, `schedule/inspect`, `schedule/logs`, `schedule/pause`, `schedule/resume`, `schedule/delete`, `schedule/run-once`, `schedule/update` | 对应 `schedule/*/response` |

### 2.3 `owned_subscriptions` 订阅生命周期

依据：`paseo/packages/server/src/server/session/owned-subscriptions/index.ts:1-566`。

- **核心抽象 `SessionDelivery`**：以物理 `socket` 对象为 `Source` 归属键，使用两个进程级 `AsyncLocalStorage`（`requests` 与 `projectionSource`）追踪请求上下文与出站授权。
- **Modern vs Legacy 双模式**：
  - `attach(socket, modern)`：连接建立后绑定一次，**禁止中途重新协商**（抛出 `Cannot renegotiate subscription ownership on an active source`）。
  - **Modern（客户端声明 `owned_subscriptions`）**：
    - `begin(family, requestedId, stop, legacySlot, options)` 要求请求必须带 `requestId`，且**禁止客户端自定义 `requestedId`**（必须由 host 用 `randomUUID()` 分配）。
    - 出站白名单证明：`WeakMap<object, DeliveryOwner>` (`proofs`) 记录每一条被 `reply` / `authorizeReply` / `emit` / `emitBinary` / `authorizeBinaryReply` 授权的消息或二进制帧；`permits(socket, message)` / `permitsBinary(socket, frame)` 对未登记的帧一律拒绝发送（唯一例外：首帧 `status.server_info`，由 `handshakePending` 一次性放行）。
    - 支持可回收操作 `operation(accepts, stop)`：将长异步请求生命周期绑定到源 socket，断线时通过 `AbortController` 自动 abort。
    - 释放：客户端调用 `subscription.release.request`（按 server 分配的 `subscriptionId`），或 `detach(socket)` / `close()` / `releaseFamily(family)` / `releaseDisallowed(...)`。
    - 权限撤销终结帧：`releaseDisallowed` 通过 `emitTerminal` 临时绕过 `allow()` 谓词发送 `plugin.rpc.closed`，防止客户端永久等待。
  - **Legacy（未声明 `owned_subscriptions`）**：
    - `begin()` 按 `(socket, legacySlot)` 替换旧订阅（避免同 `clientId` 的旧连接顶掉 modern 连接）。
    - `legacyMessage()` 会剥离 `terminals_changed.payload.workspaceId` 以及 `subscribe_terminal_response` / `session.events.set_subscription.response` / `agent.timeline.set_subscription.response` / `workspace.label.list.response` 上的 `subscriptionId`。
    - `permits` / `permitsBinary` 对 legacy source 直接返回 `true`（兼容旧广播）。
- **允许二进制回复的请求白名单** `BINARY_REPLY_REQUESTS`（`owned-subscriptions/index.ts:59-62`）：仅 `"file_explorer_request"` 和 `"plugin.rpc.invoke.request"`。

### 2.4 Directory Sync 与 `workspace-labels` 增量同步

#### A. `DirectorySyncService`（`projects` / `workspaces` / `agents`）

依据：`paseo/packages/server/src/server/directory-sync/index.ts:1-211`、`paseo/packages/server/src/server/sync/versioned-collection.ts:1-173`。

- **底层容器 `VersionedCollection<T>`**：
  - 维护 `valuesById`（当前值 + `seq` + `fingerprint`）、`tombstonesById`（已删除 ID → 删除 `seq`）和 `recentIds` 环形缓冲。
  - `nextSeq` 单调递增，从 `0` 起步；`replace(value)` 仅在 `fingerprint`（默认 `JSON.stringify`）变化时递增 `seq` 并移除同 ID 的 tombstone。
  - **Tombstone 与淘汰规则**：
    - `maxTombstones = 5_000`（超过按 FIFO 插入顺序驱逐最老 tombstone，并推进 `expiredThroughSeq = max(expiredThroughSeq, seq)`）。
    - `RECENT_SEQUENCE_LIMIT = 256`：当 `headSeq - afterSeq <= 256` 时走 `recentIds` 环形缓冲 $O(\Delta)$ 增量读取；超过 256 时扫描 `valuesById` + `tombstonesById`。
    - 当 `afterSeq < expiredThroughSeq || afterSeq > headSeq` 时返回 `mode: "snapshot", reason: "cursor_expired"`；`generation` 不匹配返回 `reason: "generation_changed"`；未传 `generation` 或 `afterSeq` 返回 `reason: "no_cursor"`。
- **Visibility-scoped `generation`**：
  - `DirectorySyncService` 构造时生成一个 `randomUUID()` 作为基础 `generation`。
  - 根据 `includeBackground: BackgroundVisibility` 派生不同作用域的 `generation`，确保游标永不跨可见性作用域混用：
    - `false` → `${generation}`
    - `true` → `${generation}:background`
    - `"workspaces"` → `${generation}:background-workspaces`
- **响应元数据 `sync`**：`{ generation, headSeq, mode: "snapshot" | "changes", reason?, removals: [{ id, seq }] }`，每条 upsert 附加 `syncSeq: seq`。

#### B. 通用 Sync 资源协议（`sync/descriptor.ts`、`sync/schemas.ts`、`sync/resources.ts`）

三种基于 `defineSyncCollection` 的新资源：
1. `agent.queue`（key=`agentId`, 排序=`seq` 升序, meta=`{ held: boolean }`）
2. `workspace.archive`（key=`"head"`, `ARCHIVE_HEAD_LIMIT = 100` 用户归档 + 100 后台归档, 按 `archivedAt` 降序 + `workspaceId` 升序）
3. `agent.archive`（key=`workspaceId`, 最新 100 条归档根 agent, 无 subagents）

消息后缀固定为 `<prefix>.sync.request` / `<prefix>.sync.response` / `<prefix>.update`；游标字段为 `{ epoch, afterSeq }`，响应元数据支持 `reason: "no_cursor" | "epoch_changed" | "cursor_expired" | "changes_too_large"`；live update 携带 `prevSeq` 与 `seq` 以便检测丢包补拉。

#### C. `workspace-labels` 订阅与序列机制

依据：`paseo/packages/server/src/server/workspace-labels/internal/sequence.ts:1-119`、`service.ts:1-250`、`catalog-store.ts:1-90`。

- `WorkspaceLabelSequence`：内存维护单调 `headSeq`、独立 `generation = randomUUID()` 与 `journalLimit = 256` 的变更日志（无独立 tombstone map）。
- 增量合并规则（`synchronize`）：
  - 仅当 `cursor.generation === generation && afterSeq <= headSeq && afterSeq >= oldestSeq - 1` 时返回 `mode: "changes"`，否则全量 `snapshot`。
  - 在补拉窗口内**新建后又删除**的标签不会出现在 `removals` 中；但若是窗口前已存在的标签被**编辑/改名/改色后再删除**，通过 `previousName` + `existedAtCursor` 追踪保留其 removal。
  - 标签名大小写不敏感匹配（`key.toLowerCase()`）。
- **复合事务持久化**：`WorkspaceLabelCatalogStore` 通过 `projects/workspace-labels.json` 与 `projects/workspace-labels.transaction.json`（含 `phase: "prepared" | "committed"`、`beforeLabels`/`afterLabels`、`beforeWorkspaces`/`afterWorkspaces`）执行两阶段可恢复提交，协调 JSON catalog 与 SQLite `workspaces` 表中的 `labels` 字段；若恢复结果不确定则抛出 `WorkspaceLabelStorageUncertainError`（`code: "workspace_label_storage_uncertain"`）。

### 2.5 `creation` journal 与 `message-receipts` 幂等回执

依据：`creation/index.ts:1-120`、`creation/receipts-table.ts:1-177`、`message-receipts/index.ts:1-90`、`message-receipts/receipts-table.ts:1-125`、`receipt-lifecycle.ts:1-242`。

- **共同生命周期 (`ReceiptLifecycle`)**：
  - 保留期：`RECEIPT_RETENTION_MS = 14 * 24 * 60 * 60 * 1000`（**14 天**）。
  - 清理间隔：`PRUNE_INTERVAL_MS = 6 * 60 * 60 * 1000`（**每 6 小时**，启动时立即跑一次；`creation` 批大小 `2000`，`message-receipts` 批大小 `5000`）。
  - 一次性旧 JSON 迁移：启动时读取 `$PASEO_HOME/creations/`、`agent-requests/`（`IMPORT_CHUNK_FILES = 2000`, `IMPORT_READ_CONCURRENCY = 32`），在 `*_meta` 表写入 `legacy_json_import_v1`（`legacyDir: "pending" | "retired"`），随后将旧目录重命名为 `.migrated`。
- **`CreationService`（`creation_receipts` + `creation_claims`）**：
  - 记录 `identity`（hash）、`kind`（`workspace` / `agent`）、`fingerprint`（请求摘要）、`in_flight`（`"workspace" | "agent" | "prompt" | null`）、`phase`（`"completed" | "failed" | ...`）、`snapshot_json`。
  - `creation_claims` 锁住该次创建已认领的 `workspaceId` / `agentId` 的 `claim_hash`，外键 `ON DELETE CASCADE`。
  - **仅当 `in_flight IS NULL AND phase IN ('completed', 'failed')` 时才允许过期清理**；进行中的创建永不删除。
- **`MessageReceipts`（`message_receipts`）**：
  - 记录 `receipt_key`（SHA-256）、`agent_id`、`fingerprint`、`state`（`"pending" | "completed"`）。
  - `beforeDispatch` 回调确保只有真正投递前才落 `pending`；入队消息返回 `"queued"` 时暂不写 `completed`，由队列派发完成后补写。
  - **仅 `state = 'completed'` 允许过期清理**；`pending` 永不删除（投递结果未知）。

---

## 3. 全部 6 个二进制帧子系统的精确字节布局与 Opcode

### 3.1 Opcode 总览与 `demux.ts` 路由规则

依据：`paseo/packages/protocol/src/binary-frames/demux.ts:1-61`、`paseo/packages/protocol/src/frame-transport.ts:1-520`、`websocket-server.ts:4797-4855`。

| Opcode 范围 | 子系统 | 是否经 `demux.ts` | 说明 |
| --- | --- | --- | --- |
| `0x01`–`0x08`（预留至 `0x0f`） | **terminal** | 是 | 终端流输入/输出/调整大小/快照/回放 |
| `0x10`–`0x12`（预留至 `0x1f`） | **file-transfer** | 是 | 文件分片上传/传输 |
| `0x20`–`0x22`（预留 `0x20`–`0x2f`） | **plugin** | 是 | 插件二进制事件/RPC 输入输出 |
| `0x30` | **host-route** | 是 | 跨宿主多路复用路由封装 |
| `0x31` | **FrameTransport**（传输层封装） | 否（在 `demux.ts` 之前剥离） | 分片与每帧压缩（`deflate-raw`），位于加密之上 |
| `0x40`–`0x42`（预留 `0x40`–`0x4f`） | **diff** | 是 | 差异流修订帧（带语法高亮 runs） |
| 独立 WS（无单字节 opcode） | **network-tunnel** | 否（`tunnel_hello` 交接独占 WS） | TCP 隧道多路复用流（16 B 固定头） |

**服务端 `maybeHandleBinaryFrame`（`websocket-server.ts:4797-4855`）路由规则**：
1. 先调用 `decodeBinaryFrame(asBytes)`（优先匹配 `DiffOpcode`，再 switch `HOST_ROUTE_OPCODE` / `TerminalStreamOpcode` / `FileTransferOpcode` / `PluginFrameOpcode`）。
2. 若 `asBytes[0] === 0x30` 且解码失败 → 立即以 `1008 Invalid host routing frame` 关闭连接。
3. 若 `decodedFrame.kind === "host_route"` 且匹配活跃 `hostLinks` → 交给对应 `DaemonLinkEndpoint.binary()`。
4. 其他二进制帧在 `activeConnection` 建立前抵达 → 记 `binaryBeforeHelloRejected` 并以 `4002 Session message before hello` 关闭。
5. `plugin` 帧服务端仅处理 `PluginFrameOpcode.Input`（`0x22`），将其转换为 `plugin.rpc.invoke.request` 派发。
6. 其余（`terminal` / `file_transfer` / `diff`）交 `activeConnection.session.handleBinaryFrame(decodedFrame, ws)`。

---

### 3.2 `terminal`（`0x01`–`0x08`）

依据：`paseo/packages/protocol/src/binary-frames/terminal-wire.ts:1-119`、`terminal.ts:1-64`。

**通用帧头（2 字节）**：

| 字节偏移 | 长度 | 字段 | 类型 / 约束 |
| --- | --- | --- | --- |
| `0` | 1 | `opcode` | `u8` |
| `1` | 1 | `slot` | `u8`（终端订阅槽位，`& 0xff`） |
| `2` | 变长 | `payload` | `Uint8Array`（zero-copy `subarray(2)`） |

**Opcode 表**：

| Opcode | 名称 | Payload 编码 |
| --- | --- | --- |
| `0x01` | `Output` | 原始 PTY 输出字节流（ANSI/UTF-8） |
| `0x02` | `Input` | 原始用户键盘输入字节 |
| `0x03` | `Resize` | JSON：`{ rows: int>0, cols: int>0, intent?: "claim" \| "update" }` |
| `0x04` | `Snapshot` | JSON：`TerminalStateSchema`（已弃用渲染路径，仅保留 wire 声明） |
| `0x05` | `Restore` | 单帧 ANSI 恢复数据（需 `terminal-restore-modes`） |
| `0x06` | `ReplayBegin` | JSON：`{ rows: int>0, cols: int>0, retainedHistoryLines: int>=0 }`（需 `terminal_chunked_replay`） |
| `0x07` | `ReplayData` | 分片 ANSI 回放字节块 |
| `0x08` | `ReplayEnd` | 回放结束标记 |

---

### 3.3 `file-transfer`（`0x10`–`0x12`）

依据：`paseo/packages/protocol/src/binary-frames/file-transfer-wire.ts:1-184`、`file-transfer.ts:1-20`、`packages/server/src/server/file-upload/index.ts:11, 333-348`。

**Opcode 表**：

| Opcode | 名称 | 描述 |
| --- | --- | --- |
| `0x10` | `FileBegin` | 开启文件传输并携带元数据 JSON |
| `0x11` | `FileChunk` | 传输文件字节分片 |
| `0x12` | `FileEnd` | 结束标记（body 必须为 0 字节，否则解码返回 `null`） |

**字节布局**：
- `FileBegin (0x10)`：
  - `[0]` `opcode = 0x10` (`u8`)
  - `[1]` `requestIdLen` (`u8`, `1..255`)
  - `[2 .. 2+requestIdLen)` `requestId` (UTF-8)
  - `[2+requestIdLen .. 4+requestIdLen)` `metadataLen` (`u16 BE`, `0..65535`，且必须精确等于剩余字节数)
  - `[4+requestIdLen ..)` `metadata` (JSON: `{ mime, size: int>=0, encoding: "utf-8" | "binary", modifiedAt, revision?, fileName? }`)
- `FileChunk (0x11)`：
  - `[0]` `opcode = 0x11` (`u8`)
  - `[1]` `requestIdLen` (`u8`, `1..255`)
  - `[2 .. 2+requestIdLen)` `requestId` (UTF-8)
  - `[2+requestIdLen ..)` `payload` (原始字节切片)
- `FileEnd (0x12)`：
  - `[0]` `opcode = 0x12` (`u8`)
  - `[1]` `requestIdLen` (`u8`, `1..255`)
  - `[2 .. 2+requestIdLen)` `requestId` (UTF-8，其后不可有尾随字节)

**服务端限制**：`MAX_UPLOADED_IMAGE_BYTES = 50 MiB`、`MAX_FILE_NAME_BYTES = 255`；接收超出声明 `size` 或先于 `begin` 到达的分片直接拒绝并清理半成品文件。

---

### 3.4 `plugin`（`0x20`–`0x22`，预留 `0x20`–`0x2f`）

依据：`paseo/packages/protocol/src/binary-frames/plugin.ts:1-152`。

**Opcode 表与字节布局**：

| Opcode | 名称 | 精确布局 |
| --- | --- | --- |
| `0x20` | `Event` | `[0] 0x20` \| `[1] idLen (u8, 1..255)` \| `[2..] subscriptionId (UTF-8)` \| `[..] payload (raw bytes view)` |
| `0x21` | `Output` | `[0] 0x21` \| `[1] idLen (u8, 1..255)` \| `[2..] requestId (UTF-8)` \| `[..] payload`（无后续 JSON response；需 `plugin_binary_payloads`） |
| `0x22` | `Input` | `[0] 0x22` \| `[1] idLen (u8, 1..255)` \| `[2..] requestId (UTF-8)` \| `[..] headerLen (u16 BE)` \| `[..] headerJSON ({"pluginId","method"})` \| `[..] payload` |

**限制规则**：
- `MAX_PLUGIN_FRAME_HEADER_BYTES = 2 + 255 + 2 + 65535 = 65794` 字节。
- `MAX_PLUGIN_PAYLOAD_BYTES = MAX_ROUTED_PAYLOAD_BYTES - MAX_PLUGIN_FRAME_HEADER_BYTES`（= `100 MiB - 259 - 65794`）。
- 强制字节规则（`assertPluginWireValue`）：`Uint8Array` 只能作为**整个值**发送，禁止嵌套在 JSON 对象或数组内部。

---

### 3.5 `host-route`（`0x30`）

依据：`paseo/packages/protocol/src/binary-frames/host-route.ts:1-38`。

| 字节偏移 | 长度 | 字段 | 类型 / 约束 |
| --- | --- | --- | --- |
| `0` | 1 | `opcode` | 固定 `0x30` |
| `1` | 2 | `routeIdLen` | `u16 BE`（`1..256`） |
| `3` | `routeIdLen` | `routeId` | 严格 UTF-8（`fatal: true`） |
| `3 + routeIdLen` | 变长 | `payload` | 内嵌的原始帧字节（不重编码），上限 `MAX_ROUTED_PAYLOAD_BYTES = 100 MiB - 259` |

- `MAX_HOST_ROUTE_ID_BYTES = 256`、`MAX_HOST_ROUTE_HEADER_BYTES = 259`。
- `MAX_HOST_CHANNEL_FRAME_BYTES = Math.floor((32 MiB - 259) / 6)`。

---

### 3.6 `diff`（`0x40`–`0x42`，预留 `0x40`–`0x4f`）

依据：`paseo/packages/protocol/src/binary-frames/diff.ts:1-362`、`packages/server/src/server/diff/batches.ts:1-30`、`session.ts:35`。

**通用帧头**：

| 字段 | 编码 | 说明 |
| --- | --- | --- |
| `opcode` | `u8` | `0x40` (`Begin`), `0x41` (`Bodies`), `0x42` (`End`) |
| `slot` | `u8` | `0..255` 并发 diff 订阅槽位 |
| `version` | `u8` | 固定 `1` |
| `revision` | `varint` (LEB128 unsigned, 最多 8 字节) | 修订号 |

**原语编码**：`uint` 为 7-bit 小端 LEB128（最多 8 字节，须为安全整数）；`str` 为 `uint(byteLen) || utf8Bytes`（严格 UTF-8，`fatal: true, ignoreBOM: true`）；末尾禁止尾随字节（`reader.done()`）。

**各帧体字段**：
- **`Begin (0x40)`**：
  `baseRevision(uint)` \| `baseSha(str)` \| `headSha(str)` \| `mergeBaseSha(str)` \| `entryCount(uint)` \| `entry[]`
  其中每项 `entry`：
  `path(str)` \| `oldPath(str, ""→null)` \| `change(u8: 0=added, 1=modified, 2=deleted, 3=renamed)` \| `content(u8: 0=text, 1=binary)` \| `additions(uint)` \| `deletions(uint)` \| `body(u8: 0|1, binary 禁止为 1)`
- **`Bodies (0x41)`**：
  `fileCount(uint)` \| `file[]`（`path(str)` \| `hunkCount(uint)` \| `hunk[]`）
  其中每项 `hunk`：`oldStart(uint)` \| `oldCount(uint)` \| `newStart(uint)` \| `newCount(uint)` \| `lineCount(uint)` \| `line[]`
  其中每项 `line`：
  - `flags(u8)`：低 7 位 = `kind`（`0=context, 1=add, 2=remove, 3=header`），bit 7 (`0x80`) = `hasRuns`
  - `content(str)`
  - `runCount(uint)`（`!hasRuns` 时必须为 `0`）
  - `run[]`：`styleIndex(u8, 0..22)` \| `length(uint > 0)`（各 run length 之和必须精确等于 `content.length`）
  - `DIFF_HIGHLIGHT_STYLES`（0..22）：`null`, `"keyword"`, `"comment"`, `"string"`, `"number"`, `"literal"`, `"function"`, `"definition"`, `"class"`, `"type"`, `"tag"`, `"attribute"`, `"property"`, `"variable"`, `"operator"`, `"punctuation"`, `"regexp"`, `"escape"`, `"meta"`, `"heading"`, `"link"`, `"diffAddition"`, `"diffDeletion"`
- **`End (0x42)`**：
  `flags(u8: 0|1, 1=diffTooLarge)` \| `omittedCount(uint)` \| `omitted[](str)` \| `errorCode(u8)` \| `errorMessage(str)`
  `ERRORS`（0..5）：`0=null`, `1=NOT_GIT_REPO`, `2=REF_NOT_FOUND`, `3=INVALID_COMPARE`, `4=TOO_MANY_SUBSCRIPTIONS`, `5=UNKNOWN`

**分批规则**：`packBodies`（`diff/batches.ts:16-27`）按 **`256 KiB`（`256 * 1024`）** 切批发送 `DiffBodies`。

---

### 3.7 `network-tunnel`（独立 WebSocket，`version = 1`）

依据：`paseo/packages/protocol/src/network-tunnel/internal/codec.ts:1-559`、`packages/server/src/server/network-tunnel/internal/{tunnel-session.ts,ticket-store.ts}`。

先在会话 WS 发 `network.tunnel.create_ticket.request` 拿 ticket（`DEFAULT_TUNNEL_TICKET_TTL_MS = 30_000`, `DEFAULT_MAX_TUNNEL_TICKETS = 1024`），再另开 WS 发 `tunnel_hello { ticket }` 收到 `tunnel_ready` 后切换为纯二进制流。

**固定 16 字节大端帧头**：

| 字节偏移 | 长度 | 字段 | 类型 / 约束 |
| --- | --- | --- | --- |
| `0` | 1 | `version` | `u8`，固定 `1` |
| `1` | 1 | `frameType` | `u8`（1..8） |
| `2` | 2 | `flags` | `u16 BE` |
| `4` | 4 | `streamId` | `u32 BE`（`Ping`/`Pong` 须为 `0`；`WindowUpdate` 可为 `0` 表示连接级流控；其余须 `>= 1`） |
| `8` | 4 | `payloadLength` | `u32 BE`（必须精确等于 `bytes.byteLength - 16`） |
| `12` | 4 | `reserved` | `u32 BE`，**必须为 `0`** |

**帧类型（`NetworkTunnelFrameType`）与 Payload**：

| Type | 名称 | Payload 编码 | 约束 |
| --- | --- | --- | --- |
| `1` | `Open` | `port(u16 BE)` \| `hostLen(u16 BE)` \| `host(UTF-8)` | `port >= 1`, `hostLen ∈ [1, 1024]` |
| `2` | `Opened` | `initialWindowBytes(u32 BE)` | 恰好 4 字节 |
| `3` | `Data` | 原始字节流 | ≤ `64 KiB`（`NETWORK_TUNNEL_MAX_DATA_PAYLOAD_BYTES`） |
| `4` | `WindowUpdate` | `creditBytes(u32 BE)` | 恰好 4 字节，须 `> 0`；`streamId=0` 为连接窗口 |
| `5` | `HalfClose` | 空 | 恰好 0 字节 |
| `6` | `Close` | `reason(u16 BE)` \| `message(UTF-8, 可选)` | `message ≤ 1024 B` |
| `7` | `Ping` | 任意字节 | `streamId === 0`，≤ `64 B` |
| `8` | `Pong` | 任意字节 | `streamId === 0`，≤ `64 B` |

**关闭原因（`NetworkTunnelCloseReason`）**：
`0=Normal`, `1=RemoteClosed`, `2=ConnectRefused`, `3=HostUnreachable`, `4=DnsFailed`, `5=PolicyDenied`, `6=Timeout`, `7=StreamLimitExceeded`, `8=FlowControlError`, `9=ProtocolError`, `10=InternalError`, `11=Reset`。

**流控与超时常量**：
- 初始流窗口：`512 KiB`（`NETWORK_TUNNEL_DEFAULT_INITIAL_STREAM_WINDOW_BYTES`）
- 初始连接窗口：`4 MiB`（`NETWORK_TUNNEL_DEFAULT_INITIAL_CONNECTION_WINDOW_BYTES`）
- 最大窗口：`0x7fffffff`
- 最大并发流：`256`（`NETWORK_TUNNEL_MAX_CONCURRENT_STREAMS`）
- `DEFAULT_CONNECT_TIMEOUT_MS = 15_000`、`DEFAULT_IDLE_TIMEOUT_MS = 45_000`、`DEFAULT_IDLE_CHECK_INTERVAL_MS = 15_000`

### 3.8 补充：传输层封装 `FrameTransport`（`0x31`）

依据：`paseo/packages/protocol/src/frame-transport.ts:19-26, 200-465`。

位于加密层之上、应用层 `demux.ts` 之下，协商依赖 `binary_chunking_v1` 与 `frame_codecs`（当前支持 `"deflate-raw"`，选择服务端广告列表中首个本地支持的 codec ID）：
- `[0]` `opcode = 0x31`
- `[1]` `version = 1`
- `[2]` `kind`：`0` = text，`1` = binary
- `[3]` `flags`：`0x01 = START`、`0x02 = END`、`0x04 = ENCODED`（`0x07` 为单帧压缩，无需 `binary_chunking_v1`；多片传输需要 `binary_chunking_v1`；禁止跨消息交错）
- `[4..]` 载荷（若已被外层 `host_route` 内嵌且内层已设 `FLAG_ENCODED`，则转发时不二次压缩）
- 最小压缩阈值：`1024 B`；最大逻辑/解压上限：`100 MiB`（防压缩炸弹）。

---

## 4. `Noise_NK_25519_ChaChaPoly_SHA256` 握手与分片记录帧

依据：`paseo/packages/relay/src/secure-channel.ts:1-800`、`protected-records.ts:1-229`、`noise/index.ts:1-241`、`noise/cipher-state.ts:1-76`、`noise/symmetric-state.ts:1-83`、`docs/relay-endpoint-security.md:1-88`。

### 4.1 协议映射与原语

- **模式**：`Noise_NK_25519_ChaChaPoly_SHA256`（Noise Protocol Framework rev 34）
  - 预消息：`<- s`（Responder 静态 X25519 公钥即 `$PASEO_HOME/daemon-keypair.json`，与配对分发公钥同一把）
  - Message 1：`-> e, es`
  - Message 2：`<- e, ee`
- **Prologue**：ASCII 字节 `"paseo-relay-e2ee/1"`（`secure-channel.ts:116`）。
- **加密库**：`@noble/curves` (`x25519`), `@noble/ciphers` (`chacha20poly1305`), `@noble/hashes` (`sha256`, `hmac`)；`HKDF` 两输出实现于 `noise/symmetric-state.ts:67-73`；全零 DH 共享密钥直接拒绝（`noise/index.ts:227`）。
- **Nonce / Counter**（`noise/cipher-state.ts:68-76`）：
  - 12 字节 ChaChaPoly Nonce：`[0x00, 0x00, 0x00, 0x00]` + **8 字节小端 `u64` 计数器 `n`**（从 `0` 开始）。
  - 发送方在 `await` 之前**同步预留 nonce**（`takeNonce()`），防止并发复用；达到 `MAX_NONCE = 2^64 - 1` 抛 `nonce exhausted`。
  - 接收方仅在 AEAD tag **验证成功后**才 `n += 1n`。
  - `split()`：Initiator 以 `(c1, c2)` 作为 `(send, receive)`，Responder 反向 `(c2, c1)`；关闭时清零密钥并将 `n` 置为 `MAX_NONCE`。

### 4.2 握手信封与 Parameters Payload

- **`e2ee_hello`**（客户端每 `HANDSHAKE_RETRY_MS = 1000` ms 重试，直到收到 ready）：
  ```json
  {
    "type": "e2ee_hello",
    "key": "<legacy X25519 ephemeral pubkey b64>",
    "capabilities": { "binaryCiphertext": true },
    "protected": { "v": 1, "message": "<Noise msg1 base64>" }
  }
  ```
- **`e2ee_ready`**（Daemon 应答）：
  ```json
  {
    "type": "e2ee_ready",
    "protected": { "v": 1, "message": "<Noise msg2 base64>" }
  }
  ```
  - protected 模式下**忽略**外层 `capabilities`（未认证）。
- **Parameters Payload**（放在 Noise msg1/msg2 的加密载荷中，恰好 **2 字节**）：
  - `[0]`：`version = 0x01`（`PARAMS_VERSION`）
  - `[1]`：`flags`（bit 0 = `0x01` `binaryCiphertext`；其余位保留，置位即握手失败）
  - 客户端校验 Daemon 选择的参数不得超出客户端 offer 范围。
- **Daemon 重试幂等缓存**：保存首个被接受的原始 `helloText` 与 `readyText`。收到完全相同的重传 `helloText` 直接重发相同 `readyText`（传输计数器持续递增不重置）；收到不同 `helloText` 立即以 **`1008` (`E2EE re-handshake transcript mismatch`)** 关闭。

### 4.3 65513 字节分片与 Wire Record 精确格式

依据：`protected-records.ts:24-39, 53-189`、`noise/cipher-state.ts:5-6`。

- `NOISE_MAX_MESSAGE_BYTES = 65535`
- `NOISE_TAG_BYTES = 16`
- `HEADER_BYTES = 6`
- `LENGTH_PREFIX_BYTES = 2`
- **`MAX_CHUNK_DATA_BYTES = 65535 - 16 - 6 = 65513`**
- `CHUNK_OVERHEAD_BYTES = 2 + 6 + 16 = 24`
- `chunkCount(frameBytes) = max(1, ceil(frameBytes / 65513))`
- `protectedRecordByteLength(frameBytes) = frameBytes + chunkCount(frameBytes) * 24`
- `MAX_FRAME_BYTES = 0xffff_ffff`

**单分片明文格式 (`chunk plaintext`)**：

| 字节偏移 | 长度 | 字段 | 说明 |
| --- | --- | --- | --- |
| `0` | 1 | `kind` | `0x00` = text, `0x01` = binary |
| `1` | 1 | `flags` | `0x01 = FLAG_FIRST`, `0x02 = FLAG_FINAL`（其余位必须为 `0`） |
| `2` | 4 | `totalLength` | `u32 BE`，整条应用帧明文总字节数 |
| `6` | ≤ 65513 | `data` | 本分片明文数据（非末片必须恰好 65513 字节） |

**线上记录格式 (`wire record`)**：
```
wire record = ( ciphertextLength(u16 BE) || ciphertext(plaintext + 16B Poly1305 tag) )+
```
- 传输层 `AD` 为空（`EMPTY_AD = new Uint8Array(0)`），防拼帧/截断/重切分完整性由密文内的 `kind`/`flags`/`totalLength` 保证。
- **防 OOM 预校验**：收到首个分片后，立即校验 `protectedRecordByteLength(chunk.totalLength) === record.byteLength`，不匹配直接抛错，**绝不提前分配巨大缓冲区**。
- **严格校验**：拒绝空记录、首片无 `FIRST`、重复 `FIRST`、分片间 `kind` 或 `totalLength` 变化、非末片长度不满 65513、末片后仍有数据、保留位非零、长度不匹配；任意分片失败即整帧丢弃并关闭通道。

### 4.4 `binaryCiphertext` 协商、防降级策略与关闭码

- 协商启用 `binaryCiphertext` 后，text 与 binary 逻辑帧均以 **WebSocket binary frame** 传输（帧类型由密文内 `kind` 字节承载）；接收端仍兼容 Base64 文本帧以支持未协商时或旧端。
- **禁止 fallback**：只要 `hello.protected` 或 `ready.protected` **存在**但格式/版本/参数非法，**绝不回退到 legacy**。
- **服务端强制策略**：`daemon.relay.requireProtectedSecurity`（默认 **`true`**，自 v0.19.0 起），每次 `hello` 抵达时实时求值；若为 `true` 且对端仅发 legacy `e2ee_hello`，服务端抛 `SecureChannelRejectedError` 以 `1008` 拒绝。
- **客户端防降级钉扎**：
  - 服务端在所有会话上均广告 `server_info.features.relayProtectedSecurity: true`。
  - 中继客户端若落入 `legacy` 却看到该标志，在标为 connected/恢复订阅/刷队列之前主动以 **`4002`** 断开。
  - 客户端首次与某 daemon 公钥完成 protected 握手后，或 pairing offer 携带 `minimumSecurityMode: "protected"`（`relay://` URI 带 `security=protected`）时，将该公钥持久化钉扎为 `minimumMode: "protected"`；进程内一旦见过 protected 后续重连同样锁定。
- **加密信道专用关闭码汇总**：

| 关闭码 | 方向 | 常量名 | 触发条件 |
| --- | --- | --- | --- |
| `1008` | Daemon → Relay | `PROTECTED_MODE_REQUIRED_CLOSE_CODE` | 客户端仅提供 legacy 且策略要求 protected（`"protected endpoint security required"`）；注：relay 会替换为自身 `1012` |
| `1008` | Daemon → Relay | `REHANDSHAKE_REJECTION_CODE` | 已开启信道收到与初始 transcript 不一致的 `e2ee_hello`（`"E2EE re-handshake transcript mismatch"`） |
| `1011` | Daemon → Relay | `DAEMON_RECORD_FAILURE_CLOSE_CODE` | 入站/出站记录加密校验失败、nonce 耗尽、格式违例或收到明文 JSON（Node `ws` 支持 1011） |
| `4002` | Client | `PROTECTED_HANDSHAKE_FAILED_CLOSE_CODE` | protected 握手失败、对端仅提供 legacy 但被策略钉扎、或 legacy 信道收到 `relayProtectedSecurity: true`（浏览器安全码） |
| `4003` | Client | `PROTECTED_RECORD_FAILED_CLOSE_CODE` | 客户端侧记录解密/分片校验/待发队列刷新失败（浏览器 `WebSocket.close` 仅接受 `1000` 和 `3000-4999`，故不发 `1011`） |

---

## 5. `$PASEO_HOME` 文件清单与 `paseo.db` SQLite 完整 Schema

### 5.1 `$PASEO_HOME` 目录与文件清单

默认路径：`~/.paseo`（`paseo-home.ts:14-18`；空白 `PASEO_HOME` 视为未设置）。

| 路径 | 职责 / 权限 | 持久化方式 |
| --- | --- | --- |
| `config.json` | Daemon 主配置（`PersistedConfigSchema`） | `writePrivateFileAtomic` / `Sync`（`0600`） |
| `server-id` | 稳定宿主 ID（纯文本 `srv_<base64url>`） | `writePrivateFileAtomicSync`（`0600`） |
| `daemon-keypair.json` | 中继 E2EE 静态 X25519 密钥对（`0600`） | `writePrivateFileAtomicSync`（`0600`） |
| `client-keypair.json.hosts/{sha256(serverId)}.json` | CLI/SDK 针对远端 daemon 的设备密钥（`0600`） | 原子写（文档记载） |
| `client-keypair.json` | 旧版共享设备密钥（只读，不再写入） | 只读遗留 |
| `paseo.pid` | Daemon PID 锁文件（含 `listen` 与 `ownerEndpoint`） | `pid-lock.ts` |
| `worker-owner-endpoint.json` | 兼容 v0.21.6 前 supervisor 的 worker `ownerEndpoint`（`0600`） | `writePrivateFileAtomic` |
| `paseo.db`（+ `-wal`, `-shm`） | Daemon SQLite 主数据库（强制 `0600`） | SQLite WAL + 后台线程 checkpoint |
| `daemon.log` | 默认日志文件 | 日志追加/轮转 |
| `push-tokens.json` | Expo 推送通知 token 存储 | `writePrivateFileAtomicSync`（`0600`） |
| `accounts/avatars/{sha256(accountId)}.bin` | 上传的账户头像二进制 | `writePrivateFileAtomic` |
| `schedules/{scheduleId}.json` | 定时任务（8 位 hex ID，每任务一文件） | `writeJsonFileAtomic` |
| `projects/projects.json` | 项目注册表 | `writeJsonFileAtomic` |
| `projects/workspace-labels.json` | 宿主共享工作区标签目录 | `writeJsonFileAtomic` |
| `projects/workspace-labels.transaction.json` | 标签目录/分配双阶段复合提交事务文件 | `writeJsonFileAtomic` |
| `projects/icons/` | 宿主自定义项目图标 | 文件目录 |
| `projects/workspaces*.json.migrated` / `.sqlite-migrated` | 迁入 `paseo.db` 后的工作区 JSON 备份与标记 | 迁移备份 |
| `agents.migrated/` / `creations.migrated/` / `agent-requests.migrated/` / `finish-subscriptions.json.migrated` | 迁入 `paseo.db` 后的旧 JSON 备份 | 迁移备份 |
| `plugins/sources.json` | 托管插件来源与 Git 远端元数据 | `writePrivateFileAtomicSync` |
| `plugins/{pluginId}/{uuid}/` | 已安装插件 Git/npm 实体 | 插件目录 |
| `plugin-settings/` *(源码有，文档未列)* | 插件设置持久化目录（`bootstrap.ts:802`） | 插件存储 |
| `plugin-data/` *(源码有，文档未列)* | 插件数据目录（`bootstrap.ts:803`） | 插件存储 |
| `runtime/managed-processes/{recordId}.json` | 托管辅助进程记录 | `writeJsonFileAtomic` |
| `runtime/opencode/paseo-*.mjs` *(源码有，文档未列)* | OpenCode bridge 运行时脚本（`opencode/bridge.ts:190,361`） | 文件写入 |
| `run/` *(源码有，文档未列)* | 本地 IPC socket 目录（`bootstrap.ts:658`） | Unix socket |
| `uploads/{upload_uuid}/{fileName}` *(源码有，文档未列)* | 通过 `file-transfer` / 内联上传的文件（`file-upload/index.ts:29,88,148`） | `mkdir` + `writeFile`/`appendFile` |
| `cache/provider-catalogs.json` *(源码有，文档未列)* | Provider 目录缓存（`provider-runtime.ts:40`） | 缓存文件 |
| `change-request-watches.json` *(源码有，文档未列)* | PR/CR 监视记录（`change-request-watches/index.ts:232`） | `writeJsonFileAtomic` |
| `hub-relationship.json` *(源码有，文档未列)* | Hub 关系持久化记录（`hub/relationship-controller.ts:682`） | `writePrivateFileAtomicSync` |
| `worktrees/` | 默认 worktree 根目录（可由 `config.json` 覆盖） | Git worktree |

*(注：`bootstrap.ts:671` 还引用了已废弃的 `agent-timelines/` 目录路径。)*

### 5.2 `paseo.db` 运行参数与迁移机制

依据：`paseo/packages/server/src/server/database/internal/daemon-database.ts:91-265`、`bootstrap.ts:679-694`。

- 依赖 `node:sqlite`（Node ≥ 22.16，检查 `typeof connection.isTransaction === "boolean"`）。
- 打开参数：`BUSY_TIMEOUT_MS = 5000`、`PRAGMA auto_vacuum = INCREMENTAL`（仅空库）、`PRAGMA journal_mode = WAL`、`PRAGMA synchronous = NORMAL`、`PRAGMA checkpoint_fullfsync = ON`、`PRAGMA foreign_keys = ON`、`PRAGMA temp_store = MEMORY`、`PRAGMA journal_size_limit = 64 MiB`。
- Checkpoint 策略：后台 `WalCheckpointer` 线程执行，主线程设兜底 `PRAGMA wal_autocheckpoint = 10000`；worker 退出时回退为 `1000`。
- 语句缓存：`STATEMENT_CACHE_MAX_ENTRIES = 256`，单参数超 `64 KiB` 绕过缓存防原生内存钉扎。
- 安全：`paseo.db`、`paseo.db-wal`、`paseo.db-shm` 每次打开强制 `0600`。
- 元表 **`schema_versions`**：`(module TEXT PRIMARY KEY, version INTEGER NOT NULL, min_reader_version INTEGER NOT NULL)`。若数据库某模块 `min_reader_version >` 当前 daemon 已知迁移数，直接抛 `DatabaseSchemaTooNewError` 且**不修改数据库页或创建 WAL sidecar**。

### 5.3 全部 10 个 `SchemaModule` 与 28 张表完整 Schema

*(按 `bootstrap.ts:681-692` 注册顺序排列。)*

#### ① `database` 核心元表（1 张）
- **`schema_versions`**：`module TEXT PK`, `version INT NOT NULL`, `min_reader_version INT NOT NULL`

#### ② `timeline`（`v2`，v2 为 **`breaking: true`**，6 张表）
来源：`packages/server/src/server/agent/timeline/internal/sqlite-backend.ts:67-160`
- **`timeline_scopes`**：`id INT PK`, `agent_id TEXT NOT NULL`, `subagent_id TEXT`, `epoch TEXT NOT NULL`, `next_seq INT NOT NULL`, `min_seq INT NOT NULL`, `active_count INT NOT NULL`, `active_max_seq_end INT NOT NULL`, `retirement_count INT NOT NULL`, `rewind TEXT`, `descriptor TEXT`, `child_retired INT NOT NULL DEFAULT 0`；**v2 新增**：`provider_switch TEXT`, `active_segment_start_seq INT NOT NULL DEFAULT 0`
  - 唯一索引：`timeline_scopes_root(agent_id) WHERE subagent_id IS NULL`、`timeline_scopes_child(agent_id, subagent_id) WHERE subagent_id IS NOT NULL`
- **`timeline_rows`**：`scope_id INT NOT NULL FK→timeline_scopes(id) ON DELETE CASCADE`, `seq_start INT NOT NULL`, `seq_end INT NOT NULL`, `retired_by INT`, `span_start INT NOT NULL`, `identity TEXT`, `identity_live INT NOT NULL`, `turn_id TEXT`, `turn_trigger INT NOT NULL`, `item_type TEXT NOT NULL`, `client_message_id TEXT`, `row TEXT NOT NULL`；PK `(scope_id, seq_start)`
  - 索引：`timeline_rows_active(scope_id, seq_start) WHERE retired_by IS NULL`、`timeline_rows_span(scope_id, seq_start) WHERE retired_by IS NULL AND span_start = 1`、`timeline_rows_identity(scope_id, identity) WHERE identity_live = 1`、`timeline_rows_turn(scope_id, turn_id, seq_start) WHERE retired_by IS NULL AND turn_id IS NOT NULL`、`timeline_rows_type(scope_id, item_type, seq_start) WHERE retired_by IS NULL`、`timeline_rows_client_message(scope_id, client_message_id) WHERE client_message_id IS NOT NULL`、`timeline_rows_retired(scope_id, retired_by, seq_start) WHERE retired_by IS NOT NULL`
- **`timeline_text`**：`scope_id INT NOT NULL FK→timeline_scopes(id) ON DELETE CASCADE`, `seq_start INT NOT NULL`, `seq INT NOT NULL`, `text_json TEXT NOT NULL`；PK `(scope_id, seq_start, seq)`（以 JSON 存文本块避免 `node:sqlite` 在 NUL 字节和孤立代理项处截断）
- **`timeline_source_ranges`**：`scope_id INT NOT NULL FK→timeline_scopes(id) ON DELETE CASCADE`, `start_seq INT NOT NULL`, `end_seq INT NOT NULL`, `row_seq_start INT`；PK `(scope_id, start_seq)`
- **`timeline_retirements`**：`scope_id INT NOT NULL FK→timeline_scopes(id) ON DELETE CASCADE`, `seq INT NOT NULL`, `retire_from_seq INT NOT NULL`；PK `(scope_id, seq)`
- **`timeline_retired_keys`**：`scope_id INT NOT NULL FK→timeline_scopes(id) ON DELETE CASCADE`, `kind TEXT NOT NULL`, `key TEXT NOT NULL`；PK `(scope_id, kind, key)`

#### ③ `agent_message_queues`（`v2`，additive，2 张表）
来源：`packages/server/src/server/agent/agent-messages/internal/sqlite-store.ts:31-67`
- **`agent_message_queue_recipients`**：`recipient_id TEXT PK`, `next_seq INT NOT NULL CHECK(next_seq >= 1)`
- **`agent_message_queue_items`**：`recipient_id TEXT NOT NULL FK→agent_message_queue_recipients(recipient_id) ON DELETE CASCADE`, `id_json TEXT NOT NULL`, `seq INT NOT NULL CHECK(seq >= 1)`, `enqueued_at TEXT NOT NULL`, `text_json TEXT NOT NULL`, `attachments_json TEXT NOT NULL`, `source_json TEXT`, `session_mode_json TEXT`, `provider_switch_json TEXT`, `unarchive INT NOT NULL CHECK(0|1)`, `clear_pending_permissions INT NOT NULL CHECK(0|1)`, `urgency TEXT CHECK(NULL|'steer'|'interrupt')`, `held INT NOT NULL CHECK(0|1)`, `state TEXT NOT NULL CHECK('queued'|'dispatching')`, `dispatch_attempted_at TEXT`, `fingerprint_json TEXT`；**v2 新增**：`author_json TEXT`
  - PK `(recipient_id, id_json)`、`UNIQUE (recipient_id, seq)`

#### ④ `agent_subscriptions`（`v1`，1 张表）
来源：`packages/server/src/server/agent/agent-subscriptions/internal/sqlite-store.ts:18-44`
- **`agent_subscriptions`**：`id TEXT PK`, `subscriber_agent_id TEXT NOT NULL`, `target_agent_id TEXT NOT NULL`, `target_server_id TEXT`, `bound_to_parent INT NOT NULL CHECK(0|1)`, `last_notified_turn_id TEXT`, `created_at TEXT NOT NULL`, `updated_at TEXT NOT NULL`
  - 唯一索引：`agent_subscriptions_edge_idx(subscriber_agent_id, target_agent_id, COALESCE(target_server_id, ''))`
  - 索引：`agent_subscriptions_target_idx(target_agent_id, COALESCE(target_server_id, ''))`、`agent_subscriptions_subscriber_idx(subscriber_agent_id)`

#### ⑤ `mcp_server`（`v2`，additive，2 张表）
来源：`packages/server/src/server/mcp-server/internal/schema.ts:8-39`
- **`mcp_server_credentials`**：`id TEXT PK`, `label TEXT NOT NULL`, `secret_hash TEXT NOT NULL`, `permissions_json TEXT NOT NULL`, `created_at TEXT NOT NULL`, `last_used_at TEXT`, `expires_at TEXT`；**v2 新增**：`auth_kind TEXT NOT NULL DEFAULT 'token'`, `redirect_host TEXT`
- **`mcp_server_oauth_keys`**（v2 新增）：`id INT PK CHECK(id = 1)`, `signing_key TEXT NOT NULL`, `created_at TEXT NOT NULL`

#### ⑥ `access`（`v3`，v2 为 **`breaking: true`**，v3 为 additive，4 张表）
来源：`packages/server/src/server/access/internal/schema.ts:5-99`
- **`access_policy`**：`id INT PK CHECK(id = 1)`, `mode TEXT NOT NULL CHECK('open'|'protected')`, `relay_requires_auth INT NOT NULL DEFAULT 0 CHECK(0|1)`, `updated_at TEXT NOT NULL`（初始化默认 `'open'`, `0`）
- **`accounts`**：`id TEXT PK`, `label TEXT NOT NULL`, `avatar_revision TEXT`, `permissions_json TEXT NOT NULL`, `created_at TEXT NOT NULL`, `revoked_at TEXT`；**v2 变更**：删除 `kind`，新增 `service INT NOT NULL DEFAULT 0 CHECK(0|1)` 与 `metadata_json TEXT NOT NULL DEFAULT '{}'`；**v3 新增**：`external_provider TEXT`, `external_subject TEXT`
  - v3 唯一索引：`idx_accounts_external_subject(external_provider, external_subject) WHERE external_provider IS NOT NULL AND external_subject IS NOT NULL`
  - 初始化插入默认 `'owner'` 账户（`OWNER_PERMISSIONS`）。
- **`device_credentials`**：`id TEXT PK`, `account_id TEXT NOT NULL FK→accounts(id)`, `alg TEXT NOT NULL CHECK('ed25519')`, `public_key_b64 TEXT NOT NULL UNIQUE`, `label TEXT NOT NULL`, `client_type TEXT NOT NULL`, `created_at TEXT NOT NULL`, `last_used_at TEXT NOT NULL`, `revoked_at TEXT`
  - 索引：`idx_device_credentials_account(account_id)`
- **`pairing_invitations`**：`id TEXT PK`, `token_hash TEXT NOT NULL UNIQUE`, `target_kind TEXT NOT NULL CHECK('existing_account'|'new_account')`, `target_account_id TEXT FK→accounts(id)`, `target_label TEXT`, `target_permissions_json TEXT`, `expires_at TEXT NOT NULL`, `created_by_account_id TEXT NOT NULL FK→accounts(id)`, `created_at TEXT NOT NULL`, `consumed_at TEXT`
  - 索引：`idx_pairing_invitations_expires(expires_at)`

#### ⑦ `workspaces`（`v1`，2 张表）
来源：`packages/server/src/server/workspace-registry-table.ts:17-62`
- **`workspaces`**：`workspace_id TEXT PK`, `project_id TEXT`, `background INT NOT NULL DEFAULT 0`, `created_at TEXT NOT NULL`, `updated_at TEXT NOT NULL`, `archived_at TEXT`, `record_json TEXT NOT NULL`
  - 索引：`idx_workspaces_active(workspace_id) WHERE archived_at IS NULL`、`idx_workspaces_archived_all(archived_at DESC, workspace_id ASC) WHERE archived_at IS NOT NULL`、`idx_workspaces_archived_visibility(background, archived_at DESC, workspace_id ASC) WHERE archived_at IS NOT NULL`、`idx_workspaces_untrusted(workspace_id) WHERE json_extract(record_json, '$.untrustedSource') IS NOT NULL`、`idx_workspaces_labeled(workspace_id) WHERE json_extract(record_json, '$.labels') IS NOT NULL`、`idx_workspaces_legacy_cwd_lower(LOWER(json_extract(record_json, '$.cwd')))`、`idx_workspaces_legacy_worktree_root_lower(LOWER(json_extract(record_json, '$.worktreeRoot')))`
- **`workspace_registry_meta`**：`key TEXT PK`, `value TEXT NOT NULL`

#### ⑧ `creations`（`v1`，3 张表）
来源：`packages/server/src/server/creation/receipts-table.ts:7-39`
- **`creation_receipts`**：`identity TEXT PK`, `kind TEXT NOT NULL`, `fingerprint TEXT NOT NULL`, `in_flight TEXT`, `phase TEXT NOT NULL`, `snapshot_json TEXT NOT NULL`, `created_at_ms INT NOT NULL`, `updated_at_ms INT NOT NULL`
  - 索引：`idx_creation_receipts_prune(updated_at_ms) WHERE in_flight IS NULL AND phase IN ('completed', 'failed')`
- **`creation_claims`**：`claim_hash TEXT PK`, `identity TEXT NOT NULL FK→creation_receipts(identity) ON DELETE CASCADE`
  - 索引：`idx_creation_claims_identity(identity)`
- **`creation_store_meta`**：`key TEXT PK`, `value TEXT NOT NULL`

#### ⑨ `message_receipts`（`v1`，2 张表）
来源：`packages/server/src/server/message-receipts/receipts-table.ts:6-27`
- **`message_receipts`**：`receipt_key TEXT PK`, `agent_id TEXT NOT NULL`, `fingerprint TEXT NOT NULL`, `state TEXT NOT NULL`, `updated_at_ms INT NOT NULL`
  - 索引：`idx_message_receipts_prune(updated_at_ms) WHERE state = 'completed'`
- **`message_receipts_meta`**：`key TEXT PK`, `value TEXT NOT NULL`

#### ⑩ `agents`（`v2`，additive，3 张表）
来源：`packages/server/src/server/agent/agent-storage-table.ts:124-210`
- **`agents`**：`id TEXT PK`, `provider TEXT NOT NULL`, `cwd TEXT NOT NULL`, `workspace_id TEXT`, `title TEXT`, `last_status TEXT NOT NULL`, `internal INT NOT NULL DEFAULT 0`, `background INT NOT NULL DEFAULT 0`, `owner_daemon_id TEXT`, `owner_execution_id TEXT`, `created_at TEXT NOT NULL`, `updated_at TEXT NOT NULL`, `last_activity_at TEXT`, `last_user_message_at TEXT`, `archived_at TEXT`, `record_json TEXT NOT NULL`
  - 索引：`idx_agents_active(id) WHERE archived_at IS NULL`、`idx_agents_workspace_archived(workspace_id, archived_at, id) WHERE workspace_id IS NOT NULL`、`idx_agents_missing_workspace(id) WHERE workspace_id IS NULL`、`idx_agents_workspace_prompt(workspace_id, last_user_message_at DESC, id, internal, background) WHERE workspace_id IS NOT NULL AND internal = 0 AND background = 0 AND last_user_message_at IS NOT NULL`、`idx_agents_daemon_execution(owner_daemon_id, owner_execution_id) WHERE owner_daemon_id IS NOT NULL AND owner_execution_id IS NOT NULL`、`idx_agents_holding_sessions(id, provider, archived_at, internal, background) WHERE (archived_at IS NULL OR internal = 1 OR background = 1)`、`idx_agents_title(title) WHERE title IS NOT NULL`、`idx_agents_archived_mid_turn(id) WHERE archived_at IS NOT NULL AND last_status IN ('initializing', 'running')`、**v2 新增** `idx_agents_history(ORDER_EXPRESSIONS.updated_at) WHERE internal = 0`
- **`agent_provider_sessions`**：`agent_id TEXT NOT NULL FK→agents(id) ON DELETE CASCADE`, `provider TEXT NOT NULL`, `session_id TEXT NOT NULL`, `is_current INT NOT NULL`, `is_session_id INT NOT NULL`；PK `(agent_id, provider, session_id, is_current)`
  - 索引：`idx_agent_provider_sessions_lookup(provider, session_id, is_current)`
- **`agent_storage_meta`**：`key TEXT PK`, `value TEXT NOT NULL`

#### ⑪ `provider_instances`（`v1`，2 张表）
来源：`packages/server/src/server/agent/provider-instances/internal/secrets.ts:5-24`
- **`provider_instances`**：`instance_id TEXT PK`, `owner_provider TEXT`, `owns_directory INT NOT NULL DEFAULT 0 CHECK(0|1)`, `deletion_pending INT NOT NULL DEFAULT 0 CHECK(0|1)`
- **`provider_instance_secrets`**：`instance_id TEXT NOT NULL FK→provider_instances(instance_id) ON DELETE CASCADE`, `secret_key TEXT NOT NULL`, `secret_value TEXT NOT NULL`；PK `(instance_id, secret_key)`

---

## 6. 发现的文档与源码不一致汇总

1. **Git Tag vs Package Version**：各 `package.json` 为 `0.22.4`，而当前检出 `bc54926e5` 的 `git describe` 为 `v0.22.5-nightly.20261225.1-42-gbc54926e5`。
2. **`docs/rpc-namespacing.md` vs 实际 Wire RPC**：文档明确规定 *"Use dots, not slashes"*，但 `chat/*`（7 个）、`loop/*`（5 个）、`schedule/*`（9 个）仍使用斜杠命名（`<domain>/<action>` 与 `<domain>/<action>/response`）。
3. **`CLIENT_CAPS` vs `WSHelloMessageSchema.capabilities`**：`CLIENT_CAPS` 定义了 **34** 项，其中 **10** 项（`terminalChunkedReplay`, `binaryChunkingV1`, `ownedSubscriptions`, `providerSubagentArchive`, `projectedSubagentTimeline`, `workspaceSetupObservation`, `pluginBinaryPayloads`, `workspaceSetupBlocked`, `agentActiveTurnBehaviors`, `workspaceWaitingStatus`）未在 `WSHelloMessageSchema.capabilities` 显式列出，仅靠 `.passthrough()` 透传；反过来 `WSHelloMessageSchema` 显式保留了 `voice`、`pushNotifications` 两个未入 `CLIENT_CAPS` 的键。
4. **`ServerInfoStatusPayloadSchema.features` vs 服务端实际发射**：Schema 含 **159** 项，但 `buildServerInfoStatusPayload`（`websocket-server.ts:3653-3946`）未发射 `internalAgents`、`internalWorkspaces`、`agentTurnIdentity` 三项。
5. **WS 关闭码复用**：`4002` 与 `4003` 在服务端 `websocket-server.ts` 分别表示 `WS_CLOSE_INVALID_HELLO` 与 `WS_CLOSE_INCOMPATIBLE_PROTOCOL`；在客户端 `secure-channel.ts` 则分别表示 `PROTECTED_HANDSHAKE_FAILED_CLOSE_CODE` 与 `PROTECTED_RECORD_FAILED_CLOSE_CODE`（浏览器安全码限制所致，语义随层级区分）。
6. **`docs/data-model.md` 滞后于 `paseo.db` 实际 Schema**：
   - 完全遗漏了第 10 个模块 `provider_instances`（`provider_instances`、`provider_instance_secrets` 两张表）。
   - `access` 仅描述到 v2，遗漏 v3 新增的 `accounts.external_provider`、`accounts.external_subject` 与唯一索引 `idx_accounts_external_subject`。
   - 遗漏 `timeline` v2（`breaking: true`，新增 `provider_switch`, `active_segment_start_seq`）、`agents` v2（`idx_agents_history`）与 `agent_message_queues` v2（`author_json`）。
   - 目录树遗漏了 `uploads/`、`plugin-settings/`、`plugin-data/`、`cache/provider-catalogs.json`、`change-request-watches.json`、`hub-relationship.json`、`run/`、`runtime/opencode/`、`finish-subscriptions.json.migrated` 等源码实际读写的路径。
7. **两套 `ping`/`pong` 命名重合**：WS 顶层保活信封 `{ type: "ping" }` / `{ type: "pong" }` 无 payload；而 Session 层 `PingMessageSchema` / `PongMessageSchema` 同名但带 `requestId` 与时间戳字段，解析时必须先区分是否在 `session` 信封内。
