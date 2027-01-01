# Testing Architecture

Lyrel uses a four-tier, hermetic, parallel-first test architecture across the Rust workspace, `ext/lyrel-native`, and the NSH TSX application.

## 1. Test Pyramid

| Tier | Scope | Tooling | Typical Runtime |
| --- | --- | --- | --- |
| Tier 0: Static checks | Rust types, Clippy (`-D warnings`), WASM target checks, NSH strict TS check, bundler check | `nsh check`, `nsh build`, `cargo clippy` | ~2-4s incremental |
| Tier 1: Fast pure logic | Protocol contracts, crypto, workflow engine, TSX stores/parsers | `cargo nextest run -p lyrel-protocol -p lyrel-crypto -p lyrel-workflows`, targeted `nsh test` | ~2-5s |
| Tier 2: Full Rust suite | All workspace crates (unit + single-binary integration crates) and `ext/lyrel-native` | `cargo nextest run --workspace`, `cargo test --manifest-path ext/lyrel-native/Cargo.toml` | ~25-27s |
| Tier 3: Full TSX/E2E suite | Headless NSH component, control, accessibility, and real-daemon E2E suites | `nsh test --reporter json` | ~45-48s |

Combined Tier 2 + Tier 3 wall-clock runtime (`cargo nextest run --workspace` + `nsh test --reporter json`) runs in ~70s (down from the 700.65s baseline).

## 2. Hermetic Isolation & Hygiene

- **Process isolation:** Rust integration tests run under `LYREL_TEST_ISOLATED=1`. Child helpers spawned by tests are attached to a Windows Job Object (`HelperJobObject`) with `CREATE_NO_WINDOW`, guaranteeing clean teardown and zero orphaned background processes.
- **No `.nsh/` pollution:** TSX daemon E2E tests use `startIsolatedDaemon` (`src/test_support/daemon_harness.ts`), which allocates isolated OS-temporary daemon data directories, ephemeral ports, and returns `{ serverId, ... }`. Legacy `.nsh/lyrel-*` temp-home fallbacks have been eliminated across `src/`.
- **Leak detection:** `.config/nextest.toml` enforces `leak-timeout = "1s"`. `scripts/test-suite.ps1` snapshots `.nsh/lyrel-*` directories, `lyrel-daemon`/`lyrel-terminal-worker` processes, and `*.profraw` files before and after each run and fails on any newly leaked `.nsh/lyrel-*` directory or `*.profraw` file.
- **Git & binary isolation:** Tests resolve Git via `resolved_git_executable()` and clone from a process-cached `OnceLock` seed repository (`seed_git_repo`) instead of running slow repeated `git init` + commit sequences.

## 3. Parallel Topology & Single-Binary Integration Crates

- **Rust single-binary integration layout:** Each crate (`lyrel-crypto`, `lyrel-protocol`, `lyrel-cli`, `lyrel-terminal-worker`, `ext/lyrel-native`, `lyrel-daemon`) compiles all integration tests into a single `tests/integration/main.rs` binary rather than dozens of standalone binaries. This removes massive linker overhead and lets `cargo-nextest` schedule all 712 tests across every CPU core without cross-binary serialization.
- **Prebuilt multicall fake binary:** Instead of invoking `rustc`, `cargo build`, or PowerShell shims at test runtime, `lyrel-daemon` builds one `lyrel-test-fake` multicall binary (32 modes) once per test build and materializes aliases via hard-links (`crate::support::materialize_fake`).
- **Shared Rust daemon harness:** `crates/lyrel-daemon/tests/integration/support/mod.rs` centralizes `build_daemon_state`, `start_http_server`, `connect_ws`, `connect_ws_raw`, `connect_device_ws`, `send_session`, `recv_json`, `recv_session_matching`, and `send_and_wait_req`.
- **Shared TSX daemon harness:** Multi-test E2E files share one daemon instance per file (via `startIsolatedDaemon`) instead of cold-starting a daemon per test case. Zero-daemon UI suites consolidate compatible assertions per fixture `open()` call to avoid redundant 1.2-5.0 MB bundle startups.
- **Sequential rule:** Do not run Cargo builds of `lyrel-daemon` concurrently with `nsh test`, as both touch shared binaries/caches.
- **Keep `nsh` native runner cache warm:** `nsh test` already builds and executes `ext/lyrel-native`'s `cargo test`. Full runs execute `cargo nextest run --workspace` followed by `nsh test` (omitting a standalone `ext/lyrel-native` `cargo test` beforehand) to avoid invalidating `nsh`'s Rust build cache. Standalone `ext/lyrel-native` `cargo test` runs under `-Tier rust`.
- **Bounded TSX concurrency:** `scripts/test-suite.ps1` passes `-j min(10, ProcessorCount)` (override with `-NshJobs <N>`) to `nsh test`, preventing 20-way hyperthread/daemon thrashing while keeping physical cores saturated.

## 4. Unified Runner (`scripts/test-suite.ps1`)

The runner is Windows PowerShell 5.1 compatible:

```powershell
# Fast static + pure Rust logic loop
powershell -ExecutionPolicy Bypass -File scripts/test-suite.ps1 -Tier fast -Profile

# Full Rust suite (nextest + ext/lyrel-native)
powershell -ExecutionPolicy Bypass -File scripts/test-suite.ps1 -Tier rust

# Full TSX suite with slowest-file profile
powershell -ExecutionPolicy Bypass -File scripts/test-suite.ps1 -Tier ts -Profile

# Full gate (nsh check + nsh build + rust + ts)
powershell -ExecutionPolicy Bypass -File scripts/test-suite.ps1 -Tier full -Profile

# Auto-detect impacted tiers from git status/diff
powershell -ExecutionPolicy Bypass -File scripts/test-suite.ps1 -Tier changed

# Repeat full suite 3x for flake auditing
powershell -ExecutionPolicy Bypass -File scripts/test-suite.ps1 -Tier full -Repeat 3
```

## 5. Coverage Commands

### TypeScript / TSX
```powershell
nsh test --coverage --reporter json
```
Outputs LCOV data to `.nsh/coverage/lcov.info`. Passing `-Coverage` to `scripts/test-suite.ps1` runs TS/TSX coverage only.

### Rust
Rust `cargo-llvm-cov` is intentionally omitted from daily workflows in this repository to avoid `huacnlee/cargo` target-redirection conflicts that leave instrumented binaries and `*.profraw` files behind.
