# Cargo 工作区拓扑、lyrel-protocol 强类型协议层与二进制多路复用架构

Type: grilling
Status: open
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
