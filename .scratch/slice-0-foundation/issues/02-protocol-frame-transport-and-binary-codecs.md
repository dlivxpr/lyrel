# 02: lyrel-protocol Sans-I/O FrameTransport (0x31) 与 6 类零拷贝二进制帧编解码器

**What to build:** 为原生与 `wasm32` 目标提供零拷贝、支持压缩与分片的二进制传输层能力：交付位于 `demux` 之上的 Sans-I/O `FrameTransport` (`0x31`) 状态机与全部 6 类基于 `bytes::Bytes` 的零拷贝二进制帧编解码器，并通过自包含 Paseo `v0.22.4` 二进制 Golden Fixtures 完成往返与畸形帧拒绝验证。

**Blocked by:** 01: 根 Workspace、lyrel-protocol 基础契约与 lyrel-native 边界打通

**Status:** resolved

- [x] Sans-I/O `FrameTransport`（opcode `0x31`、`version = 1`、`kind` 为 `0` 文本 / `1` 二进制、`flags` 含 `START`/`END`/`ENCODED`）通过 `FrameCodec` trait 默认提供原生与 `wasm32` 通用的纯 Rust `deflate-raw` 实现。
- [x] `FrameTransport` 满足全部安全与语义契约：`inner_already_encoded` 为真时跳过二次压缩；`outbound_chunking_enabled = false` 时仍支持单帧压缩 `0x07` 并拒绝超限单帧；解码严禁跨消息交错与序列中途翻转 `ENCODED` 位；以 `100 MiB` 解压硬上限拦截压缩炸弹；完整重组后再验 UTF-8；`reset()` 彻底清理半包状态。
- [x] 统一 `demux` 路由器基于零拷贝 `bytes::Bytes` 切片分发 `terminal`（`0x01`–`0x08`）、`file-transfer`（`0x10`–`0x12`）、`plugin`（`0x20`–`0x22`，预留 `0x20`–`0x2f`）、`host-route`（`0x30`）与 `diff`（`0x40`–`0x42`，预留 `0x40`–`0x4f`），载荷不经过 base64 JSON 往返。
- [x] 6 类编解码器严格落实各自字节布局与约束：`terminal` 2 字节头、`Resize`（`claim`/`update`）与仅保留 wire 声明的 `Snapshot`；`file-transfer` `u16 BE` 元数据长度且 `FileEnd` 禁尾随字节；`plugin` 含 `u16 BE` JSON 头、强制二进制值仅作顶层值且遵守 `MAX_PLUGIN_PAYLOAD_BYTES`；`host-route` `u16 BE` `routeIdLen`（`1..=256`）、严格 UTF-8 与 `100 MiB - 259` 载荷上限；`diff` 最多 8 字节 LEB128 varint、严格 UTF-8、23 种高亮样式（`0..=22`）及 run 长度总和精确校验、6 种错误码（`0..=5`）、禁尾随字节与 `256 KiB` 切批；独立 WS `network-tunnel` 固定 16 字节大端头（`version = 1`、`reserved == 0`、8 种帧类型、`Data` 上限 `64 KiB`、12 种关闭原因、流控常量 `512 KiB` / `4 MiB` / `0x7fffffff` / `256`）。
- [x] 自包含二进制 Golden Fixtures 黑盒集成测试覆盖 `FrameTransport` 与全部 6 类编解码器的正常往返及非法输入拒绝路径；`lyrel-protocol` 在原生与 `wasm32-unknown-unknown` 下均通过 `cargo clippy` 与 `cargo test`。

## Comments

- 已将 `ticket/02-protocol-frame-and-binary`（HEAD `022c384e501d975ede50eae689fbea092f1e26ef`）通过 `git merge --ff-only` 无冲突合并至 `feat/slice-0-foundation`，合并后 HEAD：`022c384e501d975ede50eae689fbea092f1e26ef`。
- 验证结果（全部退出码 0）：
  - `cargo fmt --check`：通过（0）。
  - `cargo clippy --workspace --all-targets -- -D warnings`：通过（0）。
  - `cargo test --workspace`：通过（0），共 14 项集成测试通过（`binary_and_transport` 8/8 passed、`protocol_contracts` 6/6 passed，0 failed）。
  - `cargo check -p lyrel-protocol --target wasm32-unknown-unknown`：通过（0）。
- Paseo `v0.22.4` `diff` 兼容性说明：
  - 高亮 run 长度按 **UTF-16 代码单元**校验（对齐 JS `line.content.length`）。
  - 未知高亮样式字节（`23..=255`）通过 `DiffHighlightStyle::from_wire_lossy` 降级解码为 `DiffHighlightStyle::None`，保持前向兼容。
- 未暂存或提交未跟踪的 `ext/lyrel-native/Cargo.lock`。
