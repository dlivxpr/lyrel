<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/readme-banner-dark.svg" />
    <source media="(prefers-color-scheme: light)" srcset="assets/brand/readme-banner-light.svg" />
    <img alt="Lyrel — Native, cross-platform Agentic Development Environment" src="assets/brand/readme-banner-light.svg" width="480" />
  </picture>
</p>

# Lyrel

English | [简体中文](README.zh-CN.md)

Lyrel is a cross-platform Agentic Development Environment (ADE) rebuilt on [NSH](https://nsh.dev) (`0.12.0`) and pure Rust (edition `2024`, Cargo `resolver = "3"`). It pairs one shared TSX + Rust `nshm` client (`desktop`, `mobile`, and self-hosted `web`) with a single multi-role Rust backend binary (`lyrel`).

> **Release Metadata & Auto-Updates:** `nsh.json` uses the confirmed Application ID `io.github.dlivxpr.lyrel` and unified version `0.1.0` (matching the Cargo workspace and `ext/lyrel-native`). Releases distribute unsigned desktop packages with zero-cost Ed25519-signed `nsh/updater` manifests (`latest.json` + `latest.json.sig`) hosted on GitHub Releases (`dlivxpr/lyrel`). See [Packaging & Release Guide](docs/release/packaging-and-release.md).

## Architecture & Layout

```text
App.tsx                 Thin NSH application shell (mount + top-level window)
assets/brand/           Ember Ribbon app icon (1024×1024 opaque PNG), adaptive/tray SVGs, README banners, social preview
src/                    TSX UI modules, stores, routes, onboarding, diagnostics, and about/updater views
ext/lyrel-native/       Standalone Rust nshm crate (wasm32-compatible bridges, DesktopDaemon, PushBridge, DiagnosticsExporter)
crates/
├── lyrel-protocol/     Pure-Rust wire protocol & schema crate (zero tokio/nsh-core; wasm32 clean)
├── lyrel-crypto/       Pure-Rust E2EE & Ed25519 device-auth crate (zero tokio/nsh-core; wasm32 clean)
├── lyrel-workflows/    Pure-Rust workflow/state helpers (zero tokio/nsh-core; wasm32 clean)
├── lyrel-plugin-sdk/   Native plugin SDK contracts
├── lyrel-terminal-worker/ Detached versioned PTY worker (`$LYREL_HOME/terminal-worker/<ver>-<hash>/`)
├── lyrel-daemon/       Supervisor/worker daemon, SQLite, HTTP/WS server, notifications, diagnostics, embedded web
└── lyrel-cli/          Single multi-role `lyrel` binary (CLI, daemon, terminal worker, speech worker, hooks)
docs/
├── adr/                Architecture Decision Records (ADR-0001 through ADR-0007)
└── release/            Packaging, sidecar, symbol archival, F-Droid template, and release notes templates
Dockerfile              Multi-stage Debian slim image (zero Node.js, non-root `lyrel`, port `6789`, `/home/lyrel`)
nsh.json                App metadata, `singleInstance`, URL schemes, minimal `capabilities` allowlist
```

## Key Phase 1 Capabilities

- **Single multi-role `lyrel` binary (`crates/lyrel-cli`):**
  - Dispatches the full `clap` CLI frontend, `--daemon` (supervisor/worker), `--terminal-worker` (`--launch` / `--serve`), `--speech-worker`, and ultra-fast fail-open `hooks` (`hooks <agent> <event>`).
  - Covers 18 subcommand groups (`agent`, `daemon`, `workspace`, hidden compatibility `worktree`, `project`, `terminal`, `script`, `schedule`, `heartbeat`, `provider`, `usage`, `host`, `hub`, `access`, `auth`, `permit`, `plugin`, `speech`), 16 top-level shortcuts (`ls`, `run`, `import`, `attach`, `logs`, `stop`, `delete`, `send`, `inspect`, `wait`, `archive`, `start`, `status`, `restart`, `reload`, `pair`), `clone`, `onboard` (default when invoked with no arguments), and implicit `<dir>` desktop `open-project`.
  - Uses isolated `$LYREL_HOME` (default `~/.lyrel`) and default port `6789`, separate from `~/.paseo` and port `6767`.
  - Stores per-Host CLI Ed25519 keys under `$LYREL_HOME/client-keypair.json.hosts/` (`0600` atomic writes), blocked from daemon file transfer routes.
- **Cross-platform notifications & deep links:**
  - Daemon `computeNotificationPlan` (`PRESENCE_THRESHOLD_MS = 180_000`) with focus suppression, single active client in-app delivery, remote push fallback, unread `finished` deduplication, `hidePreviews` server-side redaction, plugin notification filtering, and invalid token revocation.
  - Desktop local notifications (with `actions` and `icon` support plus `hidePreviews` redaction), badge counts, and optional system `Tray`; Mobile APNs/FCM `PushBridge` (with explicit `fcmDisabled` graceful fallback to live-connection local notifications for no-FCM builds such as F-Droid) and cold-start routing awaiting **Directory** readiness; Web online browser notification fallback.
- **Onboarding, diagnostics, about & updater:**
  - Skippable Onboarding wizard (local provider CLI detection, managed daemon controls, optional Relay pairing).
  - Centralized external protocol policy for `lyrel://` and allowlisted `paseo://` pairing links, plus desktop `singleInstance` `<dir>` routing.
  - Two-layer redacted Diagnostics Center (structural secret-file exclusion + pattern scrubbing).
  - About view with embedded Changelog, `stable`/`beta` update channel selector, cross-platform signed TSX OTA package updates (`restartToPackage`), and Desktop `nsh/updater` integration coordinated with `DesktopDaemon` sidecar parity checks.
  - Desktop `nsh.json` platform `assets` bundle the matching `lyrel` sidecar natively into installers and update archives (**ADR-0007**); self-hosted Web builds treat bundled signed `nsh/extensions` client plugins as read-only build-time-managed extensions.
- **Production `nsh.json` capability allowlist:**
  - Explicit minimal `capabilities` allowlist validated by `nsh build`, paired with unified `ERR_ACCESS_DENIED` recovery guidance in the UI.
- **Self-hosted Web & Docker:**
  - `lyrel daemon` serves the packaged `nsh package --target web` bundle via compile-time embedding (`LYREL_EMBED_WEB_DIR`) or runtime override (`--web-dir <path>`), keeping `/mcp`, `/api/*`, `/_internal/*`, and `/public/*` strictly excluded from SPA fallback.
  - Default builds embed a minimal valid self-hosted SPA shell fallback when `LYREL_EMBED_WEB_DIR` is unset.

## Self-Hosted Web Deployment

Package the Web client and serve it through `lyrel daemon`:

```sh
# 1. Generate types and package the static web bundle into .nsh/out/Lyrel
nsh check
nsh package --target web

# 2a. Runtime override with --web-dir
lyrel daemon run --home "$LYREL_HOME" --listen 127.0.0.1:6789 --web-dir .nsh/out/Lyrel

# 2b. Or compile-time embedding into the single `lyrel` binary
LYREL_EMBED_WEB_DIR="$(pwd)/.nsh/out/Lyrel" cargo build --release -p lyrel-cli --bin lyrel
./target/release/lyrel daemon run --home "$LYREL_HOME" --listen 127.0.0.1:6789
```

On Windows PowerShell:

```powershell
$env:LYREL_EMBED_WEB_DIR = "$PWD\.nsh\out\Lyrel"
cargo build --release -p lyrel-cli --bin lyrel
```

## Docker Deployment

The root `Dockerfile` produces a minimal Debian slim runtime image containing only the single `lyrel` binary, `git`, and CA certificates (zero Node.js), running as non-root user `lyrel` with persistent volume `/home/lyrel`, port `6789`, and `/healthz` health check (`lyrel status --host http://127.0.0.1:6789`).

```sh
# Build with built-in SPA shell fallback
docker build -t lyrel:local .

# Or pass a prebuilt web bundle present in the build context
# (ensure it is copied into the image and set LYREL_EMBED_WEB_DIR)
docker run -d --name lyrel \
  -p 6789:6789 \
  -v lyrel-data:/home/lyrel \
  lyrel:local
```

## Development Commands

Run from the repository root:

| Command | Purpose |
| --- | --- |
| `nsh check` | Run `cargo check` for `ext/lyrel-native`, regenerate `.nsh/types/`, and type-check TS/TSX. |
| `nsh build` | Validate bundler, assets, `capabilities` allowlist spelling, and exports (does not type-check). |
| `nsh test` | Run `cargo test` in `ext/lyrel-native` and all headless `*.test.ts(x)` tests. |
| `nsh run` | Start the dev host for this machine (supports `--target windows`, `macos`, `linux`, `ios`, `android`, `web`). |
| `nsh package --target <target>` | Package into `.nsh/out/` on the corresponding host OS. |
| `cargo test --workspace` | Test the root Rust workspace (`lyrel-cli`, `lyrel-daemon`, `lyrel-terminal-worker`, shared crates). |
| `cargo check -p lyrel-protocol -p lyrel-crypto -p lyrel-workflows --target wasm32-unknown-unknown` | Verify the three shared pure-Rust crates stay `wasm32`-clean. |
| `cargo fmt --check` / `cargo clippy --workspace --all-targets -- -D warnings` | Format and lint the root Rust workspace. |
| `cargo fmt --manifest-path ext/lyrel-native/Cargo.toml --check` | Format-check the standalone `lyrel-native` crate. |

## Release & Governance Docs

- [Packaging & Release Guide](docs/release/packaging-and-release.md) — per-host desktop/mobile packaging, zero-cost Ed25519 `nsh/updater` auto-updates, `lyrel` sidecar update coordination, `$LYREL_HOME/terminal-worker/<ver>-<hash>/` lock avoidance, symbol archival, and secret audit.
- [Release Notes Template](docs/release/release-notes-template.md) — bilingual template (English first, Simplified Chinese second).
- [F-Droid Metadata Template](docs/release/fdroid-metadata.template.yml) — optional reproducible no-FCM Android source build metadata template.
- [Glossary](GLOSSARY.md) & [Design System](DESIGN.md) & [ADRs](docs/adr/).

## Optional Tooling Note

Standard Cargo works out of the box. The NSH toolchain also works smoothly with [huacnlee/cargo](https://github.com/huacnlee/cargo) for shared dependency caching across worktrees; installing it is optional and not required.
