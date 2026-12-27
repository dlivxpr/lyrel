# 03: lyrel-daemon Opt-in 出站 Relay 传输、Noise NK 防降级与本地测试 Relay 夹具

**What to build:** 在 **Daemon** 中交付默认静默、仅在配对授权后主动出站的 **Relay** 传输（支持官方与自托管 `getpaseo/paseo-relay`），使用共享纯 Rust `lyrel-crypto` Noise `NK` responder 实现端到端加密与零回退防降级保护，并通过进程内隔离本地测试 **Relay** 夹具跑通完整黑盒验证。

**Blocked by:** 01: lyrel-protocol 连接要约、Pairing invitation 链接与 Connected host / Hub 强类型契约；02: lyrel-daemon Access 14 入 / 15 出 Session RPC 全量接线与实时吊销事件总线

**Status:** resolved

- [x] 实现 Opt-in 出站 **Relay** 传输控制器：默认关闭且不发起任何外部网络连接，仅在用户开启并授权配对后主动出站连接官方或自托管 `getpaseo/paseo-relay` 端点；支持独立配置内部连接 `useTls` 与对外公布 `publicUseTls`，并遵守既有 Daemon 专属出站代理策略。
- [x] 封装 `lyrel-crypto` Noise `NK` responder（`Noise_NK_25519_ChaChaPoly_SHA256`，prologue `paseo-relay-e2ee/1`）：忽略未认证外层 `capabilities`，在加密 2 字节载荷内严格协商 `binaryCiphertext`；执行 `65513 B` 分片防 OOM 长度预校验与单调防重放计数；所有会话的 `server_info.features` 统一广告 `relayProtectedSecurity: true`。
- [x] 严格落实零回退防降级与精确关闭码：彻底不包含 legacy NaCl `box` 或 `requireProtectedSecurity: false`；缺少 `protected` 的 `e2ee_hello` 以 `1008` 拒绝；重传完全一致的 `e2ee_hello` 幂等返回缓存 `e2ee_ready` 且不重置传输 nonce，transcript 不一致以 `1008` 断开；记录 AEAD 失败、分片违例、nonce 耗尽或明文 JSON 以 `1011` 关闭通道并 `zeroize` 密钥材质。
- [x] 在测试辅助层构建轻量隔离本地测试 **Relay** 夹具（不自建多租户 SaaS 后端），端到端验证默认静默不外连、授权后经 **Relay** 完成 Noise `NK` 握手与双向会话 RPC/二进制帧转发、弱网重复 `e2ee_hello` 幂等应答、`1008`/`1011` 全量负例，以及结合 `Access` 吊销立即切断中继会话。
- [x] 确认全程隔离于临时 `$LYREL_HOME` 与动态端口 `0`（零触碰 `~/.paseo` 与 `6767`）、零密钥日志输出，且根工作区 `fmt`/`clippy`/`test` 与共享三 crate `wasm32` 检查全绿。

## Comments

- 已审阅核心实现（`relay_transport.rs`、`ws_transport.rs`、`tests/common/test_relay.rs`）并合入本地集成分支 `feat/slice-4-remote-connectivity-and-orchestration`（实现 commit `ae6c824` / `7c75247`，合并 commit `0761dda`，妥善保留 Ticket 05/06 的全部改动）。
- 集成支线独立验证通过：`cargo fmt --check`（exit 0）、`cargo clippy --workspace --all-targets -- -D warnings`（exit 0，0 warnings）、`slice4_ticket03_relay_noise_e2e`（12/12 passed，0.47s）、`slice4_ticket05_hub_triggers_e2e`（8/8 passed，1.45s）、`slice4_ticket06_network_tunnel_e2e`（7/7 passed，2.16s）、共享三 crate `wasm32-unknown-unknown` 检查（exit 0）。
- TLS 说明：已通过 `tokio-tungstenite = { version = "0.28", features = ["rustls-tls-webpki-roots"] }` 在 Windows 零 OpenSSL 构建通过（纯 Rust `rustls`/`ring`）；真实公网 `wss://` 自托管/官方 Relay 与 `https://` 代理端点未在离线测试中实测。
- 复用备注：`ws_transport.rs` 提取 `run_session_loop` 使直连与 Relay 共享完全一致的背压、lease、`0x31` 与 `RevocationBus` 会话引擎；`tests/common/test_relay.rs` 可直接复用于 Ticket 04 与 Ticket 07。
