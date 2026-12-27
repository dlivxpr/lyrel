# 07: ext/lyrel-native 激活 Relay / SshTunnel / ConnectedHost 候选传输与公钥 Pinning

**What to build:** 在客户端单一写者 `ext/lyrel-native` 中激活全部 3 条预留远连候选传输（`Relay` Noise `NK`、`SshTunnel` 与 `ConnectedHost`）并在 `SecureStore` 中落地按 **Daemon** 公钥持久化 pin `minimumSecurityMode: "protected"`，使客户端跨平台无缝支持加密中继、SSH 端口转发与跨机路由连接。

**Blocked by:** 03: lyrel-daemon Opt-in 出站 Relay 传输、Noise NK 防降级与本地测试 Relay 夹具；04: lyrel-daemon Connected host 单物理链路复用、0x30 零拷贝路由与跨机 agent_subscriptions

**Status:** resolved

- [x] 激活 `TransportKind::Relay` 候选传输：接入共享 `lyrel-crypto` `ClientHandshake` / `ProtectedChannel` 发起 Noise `NK` 握手与 `binaryCiphertext` 协商；在 `SecureStore` 中按 **Daemon** 公钥持久化 pin `minimumSecurityMode: "protected"`；遇非 protected 降级或握手失败以浏览器安全码 `4002` 断开，记录异常以 `4003` 断开，且拒绝连接或配对取消绝不误删现有已准入密钥；无缝衔接既有 `10s` keepalive、双 `5s` 唤醒快连与 `owned_subscriptions` 自动恢复。
- [x] 激活 `TransportKind::SshTunnel` 候选传输：在 `#[cfg(not(target_arch = "wasm32"))]` 下以 `shell: false` 托管本机 SSH 端口转发指向已运行的远端 **Daemon**，回收子进程并向上透出 stderr 诊断与离线退避重试；在 `wasm32` / 不支持平台显式返回稳定错误码 `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM`。
- [x] 激活 `TransportKind::ConnectedHost` 候选传输：复用已连接父 **Host** 物理链路执行 `hosts.route.open` 与零拷贝 `0x30` 二进制路由，使通过父 **Daemon** 发现的远端 **Daemon** 可透明接入 `HostRuntime` 与 `HostApi`；物理链路断开时未决非幂等写返回 `DAEMON_CONNECTION_LOST (outcome: "unknown")`。
- [x] 在 `ext/lyrel-native` 补充 Rust 集成测试（配合本地测试 **Relay**、双 **Daemon** 与 fake SSH 可执行夹具）覆盖 Noise `NK` 往返、公钥 pin 持久化与降级 `4002`/`4003` 拦截、密钥防误删与在线先吊销状态机、SSH 子进程生命周期与清理，以及 `ConnectedHost` 路由读写。
- [x] `cargo fmt --manifest-path ext/lyrel-native/Cargo.toml --check`、`cargo clippy --manifest-path ext/lyrel-native/Cargo.toml --all-targets -- -D warnings`、`cargo test --manifest-path ext/lyrel-native/Cargo.toml` 与 `nsh package --target web`（验证 `wasm32` 无 OS 依赖泄漏）全部通过。

## Comments

- 已审阅核心实现（`ssh_tunnel.rs`、`transport.rs`、`secure_store.rs`、`error.rs`、`host_runtime.rs`、`src/runtime/host_runtime.test.tsx`）并合入本地集成分支 `feat/slice-4-remote-connectivity-and-orchestration`（实现 commit `7cc2359`，合并 commit `376161e`，0 冲突）。
- 集成支线独立验证通过：`cargo fmt`（ext/lyrel-native，exit 0）、`cargo clippy --all-targets -- -D warnings`（exit 0，0 warnings）、`cargo test --manifest-path ext/lyrel-native/Cargo.toml`（单测 54/54、`connected_host_integration` 3/3、`relay_transport_integration` 4/4、`ssh_tunnel_integration` 4/4 场景全过）、`nsh test src/runtime/host_runtime.test.tsx`（2/2 passed）；实现者同时通过 `nsh check` 与 `nsh package --target web`（15.2 MB）。
- 平台说明：真实公网 `wss://` Relay 与跨宿主真实 OpenSSH 服务端未实测（当前使用本地测试夹具与 fake SSH 子进程验证）；`ext/lyrel-native/Cargo.lock` 按仓库既有惯例不入库。
