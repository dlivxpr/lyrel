# 08: lyrel-terminal-worker Headless VT（alacritty_terminal）、5ms 合并、64 KiB 分片回放与 4 MiB 多层背压

**What to build:** 为 `lyrel-terminal-worker` 提供高保真、故障隔离的纯 Rust Headless VT 回放引擎与多层流控背压，确保终端重连后精确还原真彩色画面与键盘输入模式，且单一畸形输出或慢查看者绝不会拖垮 worker 或兄弟终端。

**Blocked by:** 07: lyrel-terminal-worker 独立脱离进程、自拷贝目录、本地私有 IPC、双 Record 与 2-Worker 版本排水

**Status:** resolved

- [x] 在 `lyrel-terminal-worker` 定义窄 `VtEngine` trait 并实现纯 Rust `alacritty_terminal` 默认后端：严格执行 `10,000` 行与 `16 MiB` 历史双上限，Windows ConPTY 下强制 `resizePullScrollback = false`；单终端 parse 与 serialize 均包裹于 `std::panic::catch_unwind`，畸形转义序列仅重置该单个终端实例而不影响 worker 及其他终端。
- [x] 实现自研 ANSI 状态序列化器（完整还原 16/256/24-bit SGR 色彩、光标位置/样式/可见性、滚动区、DEC 私有模式与 OSC 标题）与单遍 `TerminalInputModeTracker`（与 VT parse 同批次仅执行一次，追踪 Kitty keyboard / Win32 input mode 并输出 `replayPreamble`）。
- [x] 实现 leading + trailing `5ms` `TerminalOutputCoalescer`（首块立即刷出，后续每终端每 `5ms` 至多合并 1 帧并携带**末块 `revision`**，在 `snapshotReady` / `titleChange` / `exit` 前强制 flush），防止 `revision <= replayRevision` 边界重放重复或丢字节。
- [x] 实现 `64 KiB` 分片回放：同步 flush 后一次性序列化，按 `ReplayBegin (0x06)` → `ReplayData (0x07, <= 64 KiB)` → `ReplayEnd (0x08)` 下发；对不具备 `terminal_chunked_replay` 能力的旧客户端降级为单帧 `Restore (0x05)`。
- [x] 实现逐级背压隔离：worker socket 积压 `> 4 MiB` 立即断开卡死 controller（不终止 PTY）；单 viewer 回放期间 live-tail 缓冲上限 `4 MiB`（溢出仅断开该 viewer 不伤兄弟终端）；慢客户端输出 `> 256 KiB` 且队列 `> 4 MiB` 时切换为最近 `500` 行 + 当前屏的追赶回放。
- [x] 通过 `cargo test -p lyrel-terminal-worker` 覆盖 VT `10,000` 行 / `16 MiB` 裁剪、24-bit SGR / 光标 / DEC / OSC / Kitty / Win32 mode 往返、畸形序列 `catch_unwind` 单终端隔离、Windows ConPTY `resizePullScrollback = false`、`5ms` 合并器末块 revision、`64 KiB` 分片边界与 `4 MiB` 多层背压隔离测试；根工作区 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 与共享三 crate `wasm32` 检查全部通过。

## Comments

- 已于 `feat/slice-2-providers-worktree-terminal` 合入 `ticket/08-terminal-vt-replay` (`4d2fe27`) → merge `3fc7358`（`alacritty_terminal = "0.26.0"`，零 `tokio`）。
- 集成树独立验证结果（全部 exit `0`）：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`（`lyrel-terminal-worker` 28/28 全绿，含 11 项新增 VT/合并/回放/背压测试；首轮高负载下既有 `supervisor_returns_worker_fatal_when_worker_exits_before_connecting` 偶发 `2.15s > 2s`，重跑全绿）、`cargo check -p lyrel-protocol -p lyrel-crypto -p lyrel-workflows --target wasm32-unknown-unknown`。
- 备注：POSIX `UnixStream::shutdown` 经 `cfg` 编译门控，实机端到端测试运行于 Windows MSVC 宿主。
