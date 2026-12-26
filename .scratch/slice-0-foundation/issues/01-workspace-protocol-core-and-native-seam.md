# 01: 根 Workspace、lyrel-protocol 基础契约与 lyrel-native 边界打通

**What to build:** 建立排除原生扩展、生成产物与只读参考目录的隔离根 Cargo Workspace（`resolver = "3"`，Rust edition `2024`），交付 `wasm32`-clean 的 `lyrel-protocol` 基础线协议层（`envelope`、`capabilities`、`close_codes`、`limits` 与 `validation` 原语），并让独立的 `lyrel-native` 原生扩展按相对路径复用 `lyrel-protocol`、导出首个经编译期 `From` 映射的 DTO Facade，端到端跑通双工作区、`wasm32` 与 NSH TSX ↔ Rust 管线。

**Blocked by:** None (can start immediately)

**Status:** resolved

- [x] 根 Cargo Workspace 管理共享 `wasm32`-clean crate，并显式排除独立的 `lyrel-native` Workspace、NSH 生成产物与只读 Paseo 参考目录；`lyrel-protocol` 保持零 `nsh-core`、零 `tokio`、零 OS I/O 依赖，且不提前创建空的后端二进制 crate。
- [x] `envelope` 完整建模入站顶层信封（`ping`、`hello`、`hello.proof`、`tunnel_hello`、`recording_state`、`session`）、出站顶层信封（`pong`、`session`、`hello.challenge`、`hello.rejected`）及隧道握手响应（`tunnel_ready`、`tunnel_error`），并将无载荷 WS 顶层 `ping`/`pong` 与会话层带 `requestId` 的 `ping`/`pong` 严格隔离。
- [x] `capabilities` 完整建模全部 34 项 `CLIENT_CAPS`（补齐原依赖透传的 10 项、历史 `voice`/`pushNotifications` 兼容字段与 `extra`）以及全部 159 项 `server_info.features`（含 5 个 `kebab-case` **Terminal** 键、3 个未发射可选兼容字段与 `extra`），提供不可变且绑定物理源 Socket 的 `NegotiatedSessionCaps`（禁止重新协商；`local` 未显式覆写时不压缩；经其 `host-route` 转发的远端 **Connected host** 独立协商；统一得出 `frame_codec`、`binary_chunking_v1`、`HelloRejectionMode`、`SubscriptionOwnership`、`TerminalReplayMode`）。
- [x] `close_codes` 拆分为 `DaemonCloseCode` 与 `RelayClientCloseCode` 两个命名空间，清晰区分被复用的 `4002` 与 `4003` 并覆盖 `1001`/`1002`/`1008`/`1009`/`1011`/`1013`/`4001`/`4401`；`limits` 统一固化 `WS_PROTOCOL_VERSION = 1`、`100 MiB` WS 上限、`32 MiB` **Relay** 帧上限、`64 MiB` 物理出站高水位、`256 B`/`259 B` 路由头、`65794 B` **Plugin** 帧头、`256 KiB` diff 批大小、`1024 B` 最小压缩阈值与 `256 KiB` 异步卸载阈值。
- [x] `validation` 提供 `SkipUnknownVec<T>` 并明确区分 `WireDecodeError::UnknownVariant { tag }` 与 `WireDecodeError::Malformed`；自包含的 Paseo `v0.22.4` Golden Fixtures 覆盖握手信封、能力协商、关闭码与演进裁剪行为。
- [x] `lyrel-native` 按相对路径依赖 `lyrel-protocol`，导出兼容 Web `panic = "abort"` 的 `Result` 返回型与 `From` 映射 DTO Facade，并通过 `nsh/test` 无头跨语言测试验证 TSX ↔ Rust 调用通路。
- [x] 以下门禁全部通过：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`、`cargo check -p lyrel-protocol --target wasm32-unknown-unknown`、`nsh check`、`nsh build`、`nsh test` 与 `nsh package --target web`。

## Comments

- 已将 `ticket/01-workspace-protocol-core`（HEAD `0936a13228ca19011b126d76706ba356b963f7b9`）通过 `git merge --no-edit` 无冲突合并至 `feat/slice-0-foundation`，合并提交 SHA：`e5519868059dd596ebc45b0096077b5ce113fffa`。
- 验证结果（全部退出码 0）：
  - `cargo fmt --check`：通过（0）。
  - `cargo clippy --workspace --all-targets -- -D warnings`：通过（0）。
  - `cargo test --workspace`：通过（0），`protocol_contracts` 6/6 passed（0 failed）。
  - `cargo check -p lyrel-protocol --target wasm32-unknown-unknown`：通过（0）。
  - `cargo fmt --manifest-path ext/lyrel-native/Cargo.toml --check`：通过（0）。
  - `cargo clippy --manifest-path ext/lyrel-native/Cargo.toml --all-targets -- -D warnings`：通过（0）。
  - `nsh check`：通过（0），`✓ No type errors in .`（得益于 `1e00be5` 排除 `paseo` 与构建产物）。
  - `nsh build`：通过（0），`✓ Built App.tsx into .nsh\out (64.3 KB js, 128.0 KB bytecode, 26ms)`。
  - `nsh test`：通过（0），`15 tests: 15 passed, 0 failed (20.7s)`，含 `protocol-bridge.test.tsx` 跨语言测试。
  - `nsh package --target web`（`PATH` 前置 `C:\Program Files\LLVM\bin`，`clang version 23.1.7`）：通过（0），`✓ Built the web runtime of lyrel-native (5m 40s)`，`✓ Packaged .nsh\out\Lyrel, 5.9 MB (633ms)`。
- 未暂存或提交未跟踪的 `ext/lyrel-native/Cargo.lock`。
