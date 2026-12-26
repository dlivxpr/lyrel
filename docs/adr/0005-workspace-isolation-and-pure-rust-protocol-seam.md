# Workspace isolation and pure-Rust protocol seam

We will keep the root Cargo workspace (`members = ["crates/*"]`) explicitly isolated from `ext/lyrel-native` (`exclude = ["ext/lyrel-native", ".nsh", "paseo"]`), organize shared `wasm32-unknown-unknown`-clean crates (`lyrel-protocol`, `lyrel-crypto`, `lyrel-workflows`) separately from native backend crates (`lyrel-daemon`, `lyrel-terminal-worker`, `lyrel-cli`), and keep `crates/lyrel-protocol` 100% free of `nsh-core` and `tokio`. `crates/lyrel-protocol` implements Paseo `v0.22.4` wire compatibility via two-stage tag dispatch into domain sub-enums, closed enums with list-level `SkipUnknownVec<T>` pruning, sans-I/O `FrameTransport` (`0x31`), zero-copy `bytes::Bytes` binary frame codecs, and an immutable source-bound `NegotiatedSessionCaps` gate; `ext/lyrel-native` references shared crates by relative path and exposes a narrow, compile-time-mapped `#[derive(JsObject)]` / `#[derive(PropEnum)]` domain DTO facade to TSX.

## Considered Options

- **Include `ext/lyrel-native` in the root Cargo workspace:** Unifies `cargo clippy --workspace`, but pulls `nsh-core`/`nsh-base` into the backend `Cargo.lock` and test graph even though `.nsh/rust/` still generates its own isolated workspace and lockfile.
- **Add an optional `nsh` feature on `lyrel-protocol` to derive `JsObject` directly on wire structs:** Eliminates `From` mapping structs, but couples the shared backend protocol crate to NSH `0.11.0`, `JsObject` derive constraints, and `.d.ts` doc-comment rules, and leaks 608 raw wire RPC shapes toward TSX.
- **Model all 608 Session RPCs as a single flat `#[serde(tag = "type")]` enum with `Unknown(Value)` fallback variants:** Simpler declarations, but forces `serde` internal buffering of every message, bloats stack frames and `wasm32` code size, and leaks unknown-variant handling into every downstream `match`.

## Consequences

- Verification runs two explicit Rust gates: root workspace checks (`cargo check/test/clippy --workspace` plus `--target wasm32-unknown-unknown` on the three shared crates) and NSH client checks (`nsh check`, `nsh build`, `nsh test`, `nsh package --target web`).
- `crates/lyrel-protocol` stays portable across the multi-role `lyrel` binary, `ext/lyrel-native` (native and `wasm32`), and any standalone Rust tooling, while async codec offloading (`> 256 KiB`) and FIFO queue flushing stay in the outer runtime.
- `ext/lyrel-native` owns the compile-time `From` boundary from wire types to TSX-facing DTOs; dynamic payloads (such as plugin RPC values and provider-specific options) cross as `JsonValue`.
