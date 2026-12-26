# Cargo 工作区拓扑、lyrel-protocol 强类型协议层与二进制多路复用架构

Type: grilling
Status: resolved
Blocked by: 01, 04

## Question

在遵守 [ADR-0001](../../../docs/adr/0001-full-stack-rust-daemon-with-paseo-wire-compatibility.md) 与 [ADR-0002](../../../docs/adr/0002-mixed-nsh-client-and-single-multirole-backend-binary.md) 的前提下，如何划分仓库的 Cargo Workspace 拓扑、`wasm32` 与原生双端共享层，以及 100% 兼容 Paseo `v0.22.4` 的 `lyrel-protocol` 强类型协议包与二进制帧多路复用器？

### 职责边界与参考基线

- **接管模块**：`paseo/packages/protocol/src/**`（含 `messages.ts`、`client-capabilities.ts`、`websocket-close-codes.ts`、`websocket-message-limit.ts`、`frame-transport.ts`、`binary-frames/{demux,terminal,file-transfer,diff,plugin,host-route}.ts`、`network-tunnel/`、`validation/`、`chat/`、`loop/`、`schedule/`、`speech/`、`browser-automation/`、`sync/`、`mcp-server.ts`、`paseo-config-schema.ts`）以及 `paseo/docs/{protocol-compatibility.md,protocol-validation.md,rpc-namespacing.md}`。
- **前置调研与依赖**：[Paseo v0.22.4 Wire 协议、二进制帧与 SQLite 存储全景调研](./01-research-paseo-wire-protocol-and-sqlite-schema.md)（完整报告见 [01-paseo-wire-protocol-and-sqlite-schema.md](../research/01-paseo-wire-protocol-and-sqlite-schema.md)）与 [NSH 0.11.0 全平台组件能力边界与 Paseo 客户端全界面映射调研](./04-research-nsh-011-capabilities-and-paseo-ui-surface-mapping.md)（完整报告见 [04-nsh-011-capabilities-and-paseo-ui-surface-mapping.md](../research/04-nsh-011-capabilities-and-paseo-ui-surface-mapping.md)）。

### 本单待决定的核心架构/设计问题

1. **Cargo Workspace 目录与 crate 划分**：根目录引入 `Cargo.toml` workspace 是否安全兼容 NSH `0.11.0` 对 `ext/lyrel-native` 的描述与构建流程（原 `ext/lyrel-native/Cargo.toml` 含独立 `[workspace]`）？明确哪些 crate（如 `crates/lyrel-protocol`、`crates/lyrel-crypto`、`crates/lyrel-workflows`）必须保持 `wasm32-unknown-unknown` 零系统依赖，哪些 crate（`crates/lyrel-daemon`、`crates/lyrel-terminal-worker`、`crates/lyrel-cli`）仅编译为单一多角色二进制 `lyrel`。
2. **`serde` 强类型线协议模型与只增不删（Append-only）校验策略**：如何用 Rust `serde` 严格复刻 Paseo 的 `wire-schema-audit` 纯度规则（无隐式 transform/catch/preprocess、未知枚举变体容忍、`Option` 字段默认缺失安全），并处理旧扁平 RPC 名、点分 `.request` / `.response` 与历史斜杠命名（`chat/*`、`loop/*`、`schedule/*`）三种并存风格？
3. **能力协商与关闭码契约**：固化 34 项 `CLIENT_CAPS`（补齐 `WSHelloMessageSchema` 依赖 `.passthrough()` 的 10 项）与 159 项 `server_info.features.*`（含 `kebab-case` 终端键名）的 Rust 类型定义及单向门禁辅助 API，确保能力校验绑定到物理 source socket；对齐 `websocket-close-codes.ts`（区分服务端与中继端复用的 `4002`/`4003` 语义）、`100 MiB` 消息上限、`32 MiB` Relay 帧上限与 **`64 MiB`** 物理出站高水位线（`physical-socket.ts:4`，区别于旧文档所写 8 MiB 及 terminal 4 MiB 软背压）。
4. **6 个二进制帧子系统与 `FrameTransport` 零拷贝编解码器**：设计位于 `demux` 之前的 `FrameTransport` (`0x31`) 分片/压缩层、统一 `demux` 路由器与精确字节布局编解码器（`terminal` `0x01`–`0x08`、`file-transfer` `0x10`–`0x12`、`plugin` `0x20`–`0x22`、`host-route` `0x30`、`diff` `0x40`–`0x42` LEB128 varint、独立 `network-tunnel` 16B 头），确保 `host-route` 转发与 `plugin` 载荷不经过 base64 JSON 往返且严格保留 100 MiB 路由头空间。
5. **TSX ↔ Rust 类型导出契约**：明确 `lyrel-protocol` 的哪些类型需要通过 `#[derive(JsObject)]` / `#[derive(PropEnum)]` 或共享 DTO 暴露给 `ext/lyrel-native` 生成 `.nsh/types/lyrel-native.d.ts`，以及如何避免在 Rust 与 TSX 两边维护两套手工漂移的协议类型。
6. **协议对拍测试基建（Golden Fixtures）**：是否直接复用或导出 Paseo `v0.22.4` 的 JSON/Binary fixture 作为 `crates/lyrel-protocol` 的回归语料，以及如何校验 `COMPAT(...)` 兼容垫片清单。

### 约束与交付出口

- **约束**：遵循 `AGENTS.md` 中的 NSH `0.11.0` 版本锁定与零猜测原则；不破坏 `ext/lyrel-native` 在 `windows`/`macos`/`linux`/`ios`/`android`/`web` (`wasm32`) 下的可编译性；协议定义必须与 [ADR-0001](../../../docs/adr/0001-full-stack-rust-daemon-with-paseo-wire-compatibility.md) 一致，严禁引入破坏性字段收缩。
- **交付出口**：产出定稿的 Cargo Workspace 结构图、`crates/lyrel-protocol` 模块与 trait 边界、6 类二进制帧测试契约以及可验证的 `cargo check --target wasm32-unknown-unknown` + `nsh check` 兼容验收标准。

## Answer

本单经两轮架构评审（Q1–Q11）定稿，核心取舍已同步沉淀为 [ADR-0005](../../../docs/adr/0005-workspace-isolation-and-pure-rust-protocol-seam.md)（`GLOSSARY.md` 保持仅收录产品领域术语，不写入实现细节）。

### 1. Cargo Workspace 拓扑与双端共享边界

根目录新增 `Cargo.toml` 声明后端与共享工作区，显式排除 NSH 宿主/扩展与只读参考目录；`ext/lyrel-native/Cargo.toml` 保持独立 `[workspace]`（兼容 NSH `0.11.0` 在 `.nsh/rust/Cargo.toml` 生成的独立 workspace 与 `nsh check`/`nsh test` 流程），并通过相对路径依赖共享纯 Rust crate。

```text
lyrel/
├── Cargo.toml                         # [workspace] resolver = "3", members = ["crates/*"],
│                                      # exclude = ["ext/lyrel-native", ".nsh", "paseo"]
├── crates/
│   ├── # ── 双端共享层（强制 wasm32-unknown-unknown 零系统依赖、零 tokio、零 nsh-core）──
│   ├── lyrel-protocol/                # Paseo v0.22.4 Wire 信封/RPC/能力/关闭码/6 类二进制帧/FrameTransport/项目配置
│   ├── lyrel-crypto/                  # Noise_NK_25519_ChaChaPoly_SHA256 + 65513B 记录帧 + Ed25519 设备签名原文
│   ├── lyrel-workflows/               # 零闭包 Workflow IR / DSL / YAML 纯状态机
│   │
│   ├── # ── 原生后端层（仅 native，编译为 ADR-0002 单一多角色二进制 `lyrel`）──
│   ├── lyrel-daemon/                  # Rust Daemon 核心运行时、SQLite 存储、Providers、内置模块与子系统
│   ├── lyrel-terminal-worker/         # 独立进程 Terminal worker（PTY + Headless VT）
│   └── lyrel-cli/                     # 入口二进制 crate `lyrel`（CLI / `lyrel daemon` / `lyrel terminal-worker`）
└── ext/
    └── lyrel-native/                  # 独立 [workspace]，nsh.json path 依赖；
                                       # 通过 path = "../../crates/{lyrel-protocol,lyrel-crypto}" 复用共享层
```

### 2. `crates/lyrel-protocol` 模块边界与核心 Trait / 类型契约

`crates/lyrel-protocol` 保持纯 Rust（零 `nsh-core`、零 `tokio`、零 OS I/O），按以下深模块（Deep Module）组织：

| 模块 | 职责与核心类型/Trait |
| --- | --- |
| `envelope` | 顶层 `WsInboundEnvelope`（`ping` / `hello` / `hello.proof` / `tunnel_hello` / `recording_state` / `session`）与 `WsOutboundEnvelope`（`pong` / `session` / `hello.challenge` / `hello.rejected`）及隧道握手响应 `WsTunnelHandshakeResponse`（`tunnel_ready` / `tunnel_error`）。严格隔离 WS 顶层无载荷 `{ type: "ping" \| "pong" }` 与 Session 层带 `requestId` 的 `ping` / `pong`。 |
| `session` | **两阶段 Tag 分发 + 领域子枚举 + 大 Payload `Box<T>`**：Stage 1 解顶层信封拿到 `Box<RawValue>`；Stage 2 读取一次 `"type"` 字段后按静态 `match` 路由到 18 个领域子枚举（`Daemon`、`Access`、`Authentication`、`HostsHub`、`Tunnels`、`McpServer`、`BrowserAutomation`、`Plugins`、`ProvidersUsage`、`AgentsTimeline`、`Projects`、`Workspaces`、`CheckoutForge`、`Fs`、`Terminals`、`VoiceSpeech`、`Sync`、`LegacySlash`）。Wire 层以 `#[serde(rename = "...")]` 原样保真旧扁平 `snake_case`、点分 `.request`/`.response` 与历史斜杠（`chat/*`、`loop/*`、`schedule/*`）三种风格；新增 Lyrel 扩展严禁引入旧扁平或斜杠名。 |
| `validation` | **Append-only 演进契约与封闭枚举裁剪**：① 全部线协议对象默认忽略未知字段（严禁 `#[serde(deny_unknown_fields)]`），仅 `browser.automation.execute.request` 保留严格未知字段拒绝以防误操作旧 tab 字段；② 核心领域枚举保持封闭（保障 `match` 完备性），列表字段使用专用 `SkipUnknownVec<T>`（仅跳过含未知变体的元素并记录 `skipped` 路径，但已知变体缺少必填字段或类型错误仍整条报错）；③ 顶层/非列表未知变体返回 `WireDecodeError::UnknownVariant { tag }`，与结构损坏错误 `WireDecodeError::Malformed` 明确区分。 |
| `capabilities` | 完整建模全部 **34 项 `CLIENT_CAPS`**（补齐原靠 `.passthrough()` 透传的 10 项 + 历史 `voice`/`pushNotifications` + `extra: BTreeMap<String, Value>`）与 **159 项 `server_info.features`**（含 5 个 `kebab-case` 终端键、将未发射的 `internalAgents`/`internalWorkspaces`/`agentTurnIdentity` 标为可选兼容字段 + `extra`）。提供不可变、绑定物理源 Socket 的一次性协商对象 `NegotiatedSessionCaps::negotiate(client_caps, server_features, transport_locality)`，统一产出选定 `frame_codec`（`local` 传输未显式覆写时不压缩，经其 `host-route` 转发的远端宿主独立协商）、`binary_chunking_v1`、`HelloRejectionMode`（`Evolvable`/`Legacy`/`CloseOnly`）、`SubscriptionOwnership`（`Modern`/`Legacy`）、`TerminalReplayMode`（`Chunked`/`Restore`/`Unsupported`）及类型化门禁查询，禁止连接建立后重协商。 |
| `close_codes` | 按命名空间拆分 `DaemonCloseCode` 与 `RelayClientCloseCode`，显式区分被复用的 `4002`（服务端 `InvalidHello` vs 中继客户端 `ProtectedHandshakeFailed`）与 `4003`（服务端 `IncompatibleProtocol` vs 中继客户端 `ProtectedRecordFailed`），以及 `1001`/`1002`/`1008`/`1009`/`1011`/`1013`/`4001`/`4401`。 |
| `limits` | 统一固化线上常量：`WS_PROTOCOL_VERSION = 1`、`MAX_WEBSOCKET_MESSAGE_BYTES = 100 MiB`、`MAX_RELAY_WEBSOCKET_MESSAGE_BYTES = 32 MiB`、`MAX_PHYSICAL_SOCKET_BUFFERED_BYTES = 64 MiB`（出站 OOM 高水位线，区分旧文档 8 MiB 与 terminal 4 MiB 软背压）、`MAX_HOST_ROUTE_ID_BYTES = 256`、`MAX_HOST_ROUTE_HEADER_BYTES = 259`、`MAX_ROUTED_PAYLOAD_BYTES = 100 MiB - 259`、`MAX_HOST_CHANNEL_FRAME_BYTES = (32 MiB - 259) / 6`、`MAX_PLUGIN_FRAME_HEADER_BYTES = 65794`、`MAX_PLUGIN_PAYLOAD_BYTES = MAX_ROUTED_PAYLOAD_BYTES - 65794`、`DIFF_BATCH_BYTES = 256 KiB`、`DEFAULT_FRAME_COMPRESSION_MIN_BYTES = 1024`、`ASYNC_CODEC_OFFLOAD_THRESHOLD_BYTES = 256 KiB`。 |
| `frame_transport` | 位于 `demux` 之前的 **Sans-I/O `FrameTransport` (`0x31`)** 状态机（`FrameEncoder` / `FrameDecoder` / `FrameTransportConfig`），通过 `FrameCodec` trait 默认内置原生 + `wasm32` 通用的纯 Rust `deflate-raw`（`miniz_oxide`/`flate2`）。支持：① `encode(kind, payload, inner_already_encoded)` 在 `inner_already_encoded` 为真时跳过二次压缩，在 `outbound_chunking_enabled = false` 时仍支持单帧压缩 `0x07` 并拒绝超限单帧；② `decode(wire_bytes)` 禁跨消息交错、禁序列中途翻转 `ENCODED` 位、以 `100 MiB` 硬上限防解压炸弹、完整解码后再验 UTF-8、`reset()` 清半包；③ 超过 `256 KiB` 的压缩/解压 offload（Daemon `tokio::task::spawn_blocking` / 原生客户端 `nsh_core::blocking` / `wasm32` 同步）及 FIFO 队列与断连 `flush_inbound()` 留给外层运行时实现。 |
| `binary` | 统一 `demux` 路由器与 6 类二进制帧基于 `bytes::Bytes` 的零拷贝编解码器：`terminal`（`0x01`–`0x08`）、`file_transfer`（`0x10`–`0x12`，`FileEnd` 禁尾随字节）、`plugin`（`0x20`–`0x22`，载荷零拷贝绝不走 base64 JSON 往返）、`host_route`（`0x30`，`u16 BE` `routeIdLen` + 严格 UTF-8 + 保留 `100 MiB - 259` 载荷空间）、`diff`（`0x40`–`0x42`，LEB128 varint + 严格 UTF-8 + 禁尾随字节 + `256 KiB` 切批）、独立 WS `network_tunnel`（固定 16B 大端头、`version = 1`、`reserved == 0`、`1..=8` 帧类型与流控常量）。 |
| `project_config` | 双层项目配置模型（`lyrel.json` 优先并回退 `paseo.json`）：① `ProjectConfigWire`（无损线协议/编辑层，`#[serde(flatten)] extra: BTreeMap<String, Value>` 保留未知键，保持 `StringOrVec` 原始形态）；② `ProjectConfigNormalized`（通过 `ProjectConfigWire::normalize() -> (ProjectConfigNormalized, Vec<ConfigWarning>)` 执行后处理归一化与单字段软降级，确保单一坏字段不阻断整份项目配置）。 |

- **兼容地板与 `COMPAT(...)` 纪律**：以 Paseo `v0.22.4` 为协议地板——所有线协议字段与枚举 100% 完整建模可解析，但不再为远早于 `v0.22.4` 且 Paseo 已无运行时的历史路径（如 JSON `TerminalSnapshot` 渲染运行时、`2026` 年前到期的旧配置修复）复刻冗余运行时降级分支；所有保留的兼容垫片强制携带 `// COMPAT(<name>): added in ..., remove after ...` 注释以便静态审计。

### 3. TSX ↔ Rust 类型导出契约（`ext/lyrel-native` Seam）

- `crates/lyrel-protocol` **绝不**引入 `nsh-core` 依赖或 `#[derive(JsObject)]`。
- 按 [ADR-0002](../../../docs/adr/0002-mixed-nsh-client-and-single-multirole-backend-binary.md)，WS、`FrameTransport`、Noise `NK`、二进制帧与 `ReplicaCache` 全沉在 `ext/lyrel-native`；TSX 不直接收发 608 种原始线协议消息。
- `ext/lyrel-native` 仅向 TSX 暴露窄而深的领域视图/命令 DTO Facade（`#[derive(JsObject)]` / `#[derive(PropEnum)]`），并通过 Rust `From<lyrel_protocol::...>` 在编译期强制映射、消除双端手工类型漂移；插件 RPC 返回值、Provider 动态选项等开放载荷以 `JsonValue` 透传；`.nsh/types/lyrel-native.d.ts` 作为 TSX 侧唯一生成的类型权威。

### 4. Golden Fixtures、6 类二进制帧测试契约与验收门禁

- **自包含 Golden Fixtures**：将脱敏后的 Paseo `v0.22.4` 协议对拍语料提交至 `crates/lyrel-protocol/tests/fixtures/paseo-v0.22.4/`（覆盖顶层信封、代表性 RPC、`evolvability` 列表裁剪与畸形已知变体拒绝用例、6 类二进制帧与 `FrameTransport` 原始字节向量），辅以一次性本地校验脚本与 `paseo/packages/protocol` 生成比对，使 CI 在无 Node.js 与无 `paseo/` 目录下仅靠 `cargo test -p lyrel-protocol` 即可永久守住字节级与 JSON 级兼容。
- **必测契约矩阵**：
  1. `terminal`（`0x01`–`0x08`）、`file-transfer`（`0x10`–`0x12`）、`plugin`（`0x20`–`0x22`）、`host-route`（`0x30`）、`diff`（`0x40`–`0x42` LEB128/runs/错误码/禁尾随字节）、`network-tunnel`（16B 头/`reserved == 0`/8 类帧）全量 round-trip 与非法输入拒绝测试；
  2. `FrameTransport`（`0x31`）单帧直发、单帧压缩 `0x07`（含 `outbound_chunking_enabled = false`）、多片 `START..END`、`host-route` 内嵌已编码帧防二次压缩、禁交错、禁中途翻转 `ENCODED`、`100 MiB` 解压炸弹拦截与 `reset()` 清半包测试；
  3. 静态规则测试：审计除 `browser.automation.execute.request` 外无 `deny_unknown_fields`、`SkipUnknownVec` 裁剪行为与 `evolvability.test.ts` 对拍、以及 `COMPAT(` 注释清单校验。
- **可验证双工作区验收命令**（Slice 0 建仓落地时必须全绿）：
  - 根工作区与 `wasm32` 零系统依赖门禁：
    - `cargo check --workspace --all-targets`
    - `cargo check -p lyrel-protocol -p lyrel-crypto -p lyrel-workflows --target wasm32-unknown-unknown`
    - `cargo test --workspace`
    - `cargo clippy --workspace --all-targets -- -D warnings`
  - NSH 客户端与 `ext/lyrel-native` 兼容门禁：
    - `nsh check`
    - `nsh build`
    - `nsh test`
    - `nsh package --target web`（验证 `ext/lyrel-native` 引用 `lyrel-protocol`/`lyrel-crypto` 后的真实 `wasm32` 打包链路）
