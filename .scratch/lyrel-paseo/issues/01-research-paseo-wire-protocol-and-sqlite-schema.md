# Paseo v0.22.4 Wire 协议、二进制帧与 SQLite 存储全景调研

Type: research
Status: resolved

## Question

查明本地参考仓库 `paseo`（`v0.22.4` / `bc54926e5`）的一手源码中，顶层 WebSocket 信封、能力协商、全部 Session RPC 域、`owned_subscriptions`、Directory Sync、幂等回执、6 个二进制帧子系统（及 `FrameTransport`）、`Noise_NK_25519_ChaChaPoly_SHA256` 中继加密与 `$PASEO_HOME` / `paseo.db` SQLite 完整 Schema 的精确契约，以及文档与源码之间的不一致点。

## Answer

- **完整调研报告**：[01-paseo-wire-protocol-and-sqlite-schema.md](../research/01-paseo-wire-protocol-and-sqlite-schema.md)（共约 6.5 万字符，逐项标注源码路径与行号）。
- **顶层信封与保活租约**：入站含 `ping`/`hello`/`hello.proof`/`tunnel_hello`/`recording_state`/`session`；出站含 `pong`/`session`/`hello.challenge`/`hello.rejected`；物理连接保活租约 `APPLICATION_SOCKET_LEASE_MS = 45_000`（每 10s 检查），Session 层另有一套带 `requestId` 与时间戳的 `ping`/`pong`；物理出站高水位线源码实测为 **`64 MiB`**（`MAX_PHYSICAL_SOCKET_BUFFERED_BYTES`，非旧文档所写的 8 MiB），WS 消息上限 `100 MiB`，Relay 加密帧上限 `32 MiB`。
- **能力与关闭码**：`CLIENT_CAPS` 共 **34 项**（其中 10 项未在 `WSHelloMessageSchema.capabilities` 显式声明，靠 `.passthrough()` 透传）；`server_info.features` Schema 共 **159 项**（`internalAgents`/`internalWorkspaces`/`agentTurnIdentity` 三项仅在 Schema 存在而未发射）；`4002`/`4003` 在服务端与中继客户端两侧存在语义复用。
- **Session RPC 与同步机制**：`SessionInboundMessageSchema` 共 **286** 变体，`SessionOutboundMessageSchema` 共 **322** 变体；除扁平 `snake_case` 与点分 `.request`/`.response` 外，`chat/*`、`loop/*`、`schedule/*` 实际仍使用斜杠分隔命名；`owned_subscriptions` 通过 `WeakMap` 证明授权并禁止客户端自定义 `subscriptionId`；`DirectorySyncService` 按 visibility 派生独立 `generation`，维护 `maxTombstones = 5_000`；`creation_receipts` 与 `message_receipts` 保留 14 天且不清理进行中/未知结果记录。
- **二进制帧与加密**：除 `terminal`（`0x01`–`0x08`）、`file-transfer`（`0x10`–`0x12`）、`plugin`（`0x20`–`0x22`）、`host-route`（`0x30`）、`diff`（`0x40`–`0x42`，LEB128 varint + 256 KiB 分批）、独立 `network-tunnel`（16B 固定头）外，还存在剥离于 `demux.ts` 之前的 **`FrameTransport` (`0x31`)** 分片/压缩层；中继使用 `Noise_NK_25519_ChaChaPoly_SHA256`（prologue `paseo-relay-e2ee/1`）与 65513B 分片记录帧。
- **SQLite 存储差异**：源码共含 11 个模块（包含 `docs/data-model.md` 遗漏的 `provider_instances` + `provider_instance_secrets`、`access` v3 外部账号索引、`timeline` v2、`agents` v2、`agent_message_queues` v2），详见完整报告第 5–6 节。
