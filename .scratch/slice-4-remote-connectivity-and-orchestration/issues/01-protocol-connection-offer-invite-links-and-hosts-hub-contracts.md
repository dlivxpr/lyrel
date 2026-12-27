# 01: lyrel-protocol 连接要约、Pairing invitation 链接与 Connected host / Hub 强类型契约

**What to build:** 在共享协议层建立 `wasm32`-clean 的连接要约（connection offer，强制 `security=protected`）、三类 **Pairing invitation** 链接组合与解析、**Connected host** / **Hub** 强类型契约及 `route:<principal>:<serverId>:<producer>` 溯源限定名编解码，使后端 **Daemon** 与跨端客户端基于同一套零 OS 依赖的协议真相源互通。

**Blocked by:** None (can start immediately)

**Status:** resolved

- [x] 在 `lyrel-protocol` 补齐连接要约（connection offer）编解码：强制要求并序列化 `security=protected`，拒绝任何尝试声明或降级至 legacy / 非受保护模式的要约，保持零 `nsh-core`、零 `tokio` 且 `wasm32-unknown-unknown` 干净编译。
- [x] 实现 **Pairing invitation** 链接组合与解析（`app` 携带 `#offer=` 与 `security=protected`、`relay` URI，以及仅当监听端点非 loopback 且非 `0.0.0.0`/`::`/`::ffff:0:0` 未指定通配地址时生成的 `direct` 链接），同时兼容解析 `lyrel://` 与 `paseo://` 配对深链并拒绝非法 scheme 或路径穿越。
- [x] 补齐 **Connected host**（注册输入/补丁、状态与身份冲突枚举、`hosts.link.*` / `hosts.route.*` 与 `0x30` 路由约束）与 **Hub**（关系状态机、权限更新、执行控制）的强类型载荷模型，以及百分号编码的 `route:<principal>:<serverId>:<producer>` 溯源限定名构造与解析函数。
- [x] 复核分命名空间 WebSocket 关闭码（`DaemonCloseCode` 含 `1008`/`1011`/`4401` 与 `RelayClientCloseCode` 含 `1008`/`4002`/`4003`）及 `network-tunnel` 16 B 帧契约，补充黄金样例往返与畸形输入拒绝单测。
- [x] 根工作区 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 与 `cargo check -p lyrel-protocol -p lyrel-crypto -p lyrel-workflows --target wasm32-unknown-unknown` 全部通过。

## Comments

- 已审阅核心文件与全量 diff 并合入本地集成分支 `feat/slice-4-remote-connectivity-and-orchestration`（实现 commit `70088b2`，合并 commit `3ccca42`）。
- 集成支线独立验证通过：`cargo fmt --check`（exit 0）、`cargo clippy --workspace --all-targets -- -D warnings`（exit 0，0 warnings）、`cargo test -p lyrel-protocol`（exit 0，38/38 passed，含 5 组 `slice4_protocol_contracts`）、共享三 crate `wasm32-unknown-unknown` 检查（exit 0）。
- 实现补充：`close_codes.rs` 新增 `HUB_CLOSE_CODE_FORBIDDEN = 4403` 与 `HUB_PERMISSION_MISMATCH_REASON = "daemon session permissions do not match enrollment"`（保留于 `DaemonCloseCode` 之外以保持命名空间精确）。
- 备注：实现者首次并行跑 `cargo test --workspace` 时 `lyrel-terminal-worker::worker_drops_stalled_controller_over_4mib_without_killing_pty` 受 CPU 抢占波动影响，清洁重跑 293/293 全过（将在 Ticket 11 全量收口再次复核）。
