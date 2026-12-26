# 05: lyrel-crypto Noise NK 端到端加密、protected-records 分片与 Ed25519 设备认证

**What to build:** 交付 `wasm32`-clean 的纯 Rust `lyrel-crypto` crate，实现 `Noise_NK_25519_ChaChaPoly_SHA256`、`protected-records` 有界分片重组以及 Paseo 兼容的 Ed25519 **Device** 认证签名原文能力，彻底移除 legacy NaCl `box` 与降级开关，并接通 `lyrel-native` 在原生与 Web 双端编译验证。

**Blocked by:** 01: 根 Workspace、lyrel-protocol 基础契约与 lyrel-native 边界打通

**Status:** resolved

- [x] 使用经审计的纯 Rust 密码学原语实现 `Noise_NK_25519_ChaChaPoly_SHA256`（rev 34，prologue `paseo-relay-e2ee/1`），保持零系统依赖与 `wasm32`-clean；拒绝全零 DH 共享密钥；100% 通过官方 `nk-25519-chachapoly-sha256.json` 测试向量。
- [x] 握手加密载荷严格限定为 2 字节参数（`version = 0x01`，bit 0 为 `binaryCiphertext`，保留位置位即失败），忽略未认证的外层 `capabilities` 并校验响应方不得扩大客户端 offer 范围。
- [x] 内置握手重试幂等转录本缓存：完全相同的重传 `hello` 重发同一份缓存 `ready` 且不重置传输 nonce；内容不同的重传 `hello` 立即返回对应关闭码 `1008` 的错误语义。
- [x] `protected-records` 严格落实分片常量（`NOISE_MAX_MESSAGE_BYTES = 65535`、`NOISE_TAG_BYTES = 16`、`HEADER_BYTES = 6`、`LENGTH_PREFIX_BYTES = 2`、`MAX_CHUNK_DATA_BYTES = 65513`、`CHUNK_OVERHEAD_BYTES = 24`）及防 OOM 重组上限；发送方同步预留 12 字节 nonce（4 字节零前缀 + 8 字节小端 `u64` 计数器，`MAX_NONCE = 2^64 - 1` 报错），接收方仅在 AEAD tag 验证成功后推进计数器。
- [x] 彻底不含任何 legacy NaCl `box` 代码与 `requireProtectedSecurity: false` 回退开关；密钥材质在关闭或释放时经 `zeroize` 清零且绝不出现在 `Debug` 或日志输出中。
- [x] 提供 Paseo 兼容的 Ed25519 **Device** 认证签名原文（`paseo-device-auth/1\0{serverId}\0{daemonPublicKeyB64}\0{nonce}`）构造、签名与验签能力。
- [x] `lyrel-native` 按相对路径依赖 `lyrel-crypto`；`cargo test -p lyrel-crypto`、`cargo check -p lyrel-crypto --target wasm32-unknown-unknown`、`nsh check`、`nsh test` 与 `nsh package --target web` 全部通过。

## Comments

### 2026-12-26 合并与验证记录

- 已无冲突合并 `ticket/05-crypto-noise-nk-auth`（`a05cbec62d851c4650266cc0b714766f976fdfaa`）至 `feat/slice-0-foundation`，合并提交：`d93ddfd6036f48770d4c06fa6ac1ff7647b46089`。
- 已确认 Ticket 03 的 `crates/lyrel-protocol/src/session/` 与 `crates/lyrel-protocol/src/project_config.rs` 完整保留且无改动。
- 验证结果：
  - `cargo fmt --check`：通过
  - `cargo clippy --workspace --all-targets -- -D warnings`：通过
  - `cargo test --workspace`：49/49 通过（`lyrel-protocol` 24、`lyrel-workflows` 10、`lyrel-crypto` 15）
  - `cargo check -p lyrel-protocol -p lyrel-crypto -p lyrel-workflows --target wasm32-unknown-unknown`：通过
  - `cargo fmt --manifest-path ext/lyrel-native/Cargo.toml --check`：通过
  - `cargo clippy --manifest-path ext/lyrel-native/Cargo.toml --all-targets -- -D warnings`：通过
  - `nsh check`：通过
  - `nsh build`：通过（64.3 KB js，128.0 KB bytecode）
  - `nsh test`：16/16 通过
  - `nsh package --target web`：通过（`.nsh\out\Lyrel`，5.9 MB）
