# Packaging, Sidecar Coordination, Symbol Archival & Release Governance

This document defines the release engineering workflow for **Lyrel** (NSH `0.11.1` client + single multi-role pure-Rust `lyrel` binary). All release builds follow **ADR-0002** (one NSH client paired with one `lyrel` backend sidecar) and **ADR-0005** (strict isolation between the root Cargo workspace and `ext/lyrel-native`).

## 1. Confirmed Application ID & Unified Version

`nsh.json` uses the confirmed reverse-domain Application ID **`io.github.dlivxpr.lyrel`** and unified version **`0.1.0`** (matching the root Cargo workspace and `ext/lyrel-native/Cargo.toml`).

- Keep client (`nsh.json`) and backend sidecar (`crates/lyrel-cli` / workspace) versions strictly aligned on every release; `DesktopDaemon.inspectSidecarUpdate` refuses mismatched sidecars (`sidecarMismatch`).
- If the Application ID ever migrates in the future, list earlier IDs under `updater.replaces` in `nsh.json` and update `docs/release/fdroid-metadata.template.yml`.
- Verify `nsh build` and `nsh package --target <target>` emit zero placeholder-ID warnings.

### 1.1 Zero-Cost Unsigned Open-Source Distribution & Ed25519 Auto-Update

Lyrel ships **without paid OS code-signing certificates** while keeping in-app auto-updates cryptographically verified through NSH's built-in Ed25519 updater (`nsh/updater`):

- **`nsh.json` configuration:**
  ```json
  "updater": {
    "github": "dlivxpr/lyrel",
    "publicKey": "<contents of updater.pub>"
  }
  ```
  `nsh/updater` polls `releases/latest/download/latest.json` from GitHub Releases (no API rate limits) and strictly rejects manifests that lack a valid signature matching `publicKey`. Keep the corresponding `.secret` private key strictly offline outside this repository (never commit it).
- **Generating signed update manifests (`nsh update-manifest`):**
  1. Package each platform's desktop app, bundle `sidecar/lyrel.exe` (Windows) or `sidecar/lyrel` (macOS/Linux), and archive as `<Name>-<version>-<os>-<arch>.<ext>` (for example `Lyrel-0.1.0-windows-x86_64.zip`).
  2. Run:
     ```sh
     nsh update-manifest Lyrel-0.1.0-windows-x86_64.zip \
       --notes CHANGES.md \
       --key <outside-repo>/updater.secret \
       --base-url https://github.com/dlivxpr/lyrel/releases/download/v0.1.0 \
       -o dist/manifest
     ```
     (Optional: pass `--previous <prev-archive>` to emit zstd delta patches alongside the manifest.)
  3. Upload the archives, `SHA256SUMS.txt`, `latest.json`, and `latest.json.sig` together to the matching GitHub Release tag.
- **Per-platform behavior without paid OS certificates:**
  - **Windows:** portable `.zip` with `sidecar/lyrel.exe`; full in-app auto-update (SmartScreen may prompt on first run of a new unsigned binary: *More info → Run anyway*).
  - **Linux:** `.tar.gz`, `AppImage`, `.deb`, `.rpm`, or Flatpak; full in-app auto-update where user-writable.
  - **macOS:** `nsh package --target macos --sign -` (free ad-hoc signature; Gatekeeper requires `xattr -dr com.apple.quarantine` or right-click Open). Note: `nsh package` does not emit a macOS update archive without a paid Developer ID certificate; manually archive the `.app` if including macOS in `latest.json`.
  - **Android:** free local self-signed release keystore `.apk` (never commit the keystore) with `REQUEST_INSTALL_PACKAGES` or F-Droid official signing (`LYREL_DISABLE_FCM=1`).
  - **Web / Docker:** no OS code signing required; deploy updated container or static bundle.
  - **iOS:** local Xcode developer/simulator builds only (no public `.ipa` without an Apple Developer account).

## 2. Isolation Boundary

- Default Lyrel data directory: `$LYREL_HOME` (`~/.lyrel`).
- Default Daemon port: **`6789`**.
- Never connect to, modify, or restart `~/.paseo` or port `6767` during packaging, CI, or smoke tests.
- Automated verification must always pass an isolated temporary `--home <temp>` and dynamic port `0` (or ephemeral loopback port).

## 3. Per-Host Desktop Packaging & Sidecar Coordination

Each desktop target must be packaged on its **matching host OS** using `nsh package --target <target>`. Cross-host desktop packaging or signing is unsupported.

| Target | Host OS Required | Command | Outputs (in `.nsh/out/`) | Backend Sidecar |
| --- | --- | --- | --- | --- |
| Windows | Windows | `nsh package --target windows` (`--format msix` optional) | `Lyrel/Lyrel.exe`, `Lyrel/nsh/`, `Lyrel.zip`, `Lyrel.iss`, `Lyrel-setup.exe` | `sidecar/lyrel.exe` |
| macOS | macOS | `nsh package --target macos` (`--arch universal\|arm64\|x86_64`, `--sign <id>`, `--format pkg` optional) | `<Name>.app` + update archive (when signed) | `lyrel` |
| Linux | Linux | `nsh package --target linux` (`--format deb\|rpm\|appimage\|flatpak` optional) | Directory + `.tar.gz` (plus chosen package format) | `lyrel` |

### 3.1 Single `lyrel` Sidecar Bundling

`nsh package` packages only the NSH client runner and `ext/lyrel-native` — it does **not** automatically copy the workspace `lyrel` binary into `.nsh/out/`. For every desktop release:

1. Build the matching-version release backend binary:
   ```sh
   cargo build --release --locked -p lyrel-cli --bin lyrel
   ```
   (Optionally set `LYREL_EMBED_WEB_DIR` if the bundled desktop sidecar should also embed the self-hosted web bundle.)
2. Bundle the single `lyrel` binary in a dedicated `sidecar/` subdirectory next to the packaged desktop executable (`Lyrel/sidecar/lyrel.exe` on Windows — **never** beside `Lyrel.exe`, because Windows' case-insensitive filesystem treats `lyrel.exe` and `Lyrel.exe` as the same file!; `sidecar/lyrel` or adjacent `lyrel` on macOS/Linux) so `DesktopDaemon.resolveSidecar` locates it cleanly without colliding with the GUI executable or requiring Node.js.
   - Resolution order reported in `SidecarResolutionDto.source`: `"explicit"`, `"env"` (`LYREL_SIDECAR_EXE`), `"bundled"` (`sidecar/`, `bin/`, macOS `Resources/`), `"adjacent"` (excluding self-executable), or `"none"`.
3. Verify exact version parity (`lyrel --version` == client `expectedVersion`) before signing or archiving the installer.

### 3.2 Upgrade Preservation & Windows Executable Lock Avoidance

Desktop updates integrate `nsh/updater` (`checkForUpdate`, `downloadUpdate`, `promptForUpdate`, `installAndRestart`, `installOnQuit`) with `DesktopDaemon` in `ext/lyrel-native/src/desktop_daemon.rs`:

1. Call `DesktopDaemon.inspectSidecarUpdate(home, expectedVersion, explicitSidecarPath)` to inspect:
   - Bundled `lyrel` binary resolution and version parity (`sidecar.versionMatches`).
   - Running `$LYREL_HOME/lyrel.pid` ownership (`desktopManaged` vs external `attachOnly`).
   - Versioned terminal worker copies under `$LYREL_HOME/terminal-worker/<ver>-<hash>/` (`activeWorkerCopies`, `staleWorkerCopyCount`, `usesDetachedLauncher`).
2. Call `DesktopDaemon.prepareSidecarUpdate(home, expectedVersion, explicitSidecarPath, force)` to safely coordinate replacement:
   - Refuses to touch external attach-only daemons (`attachOnlyWarning`).
   - Refuses replacement when the bundled sidecar is missing or version-mismatched.
   - Requests `keep_terminals: true` so detached **Terminal workers** survive the daemon restart.
3. Because `lyrel-terminal-worker` self-copies into `$LYREL_HOME/terminal-worker/<ver>-<hash>/` (with optional `shell-integration/`) and launches detached outside the parent process tree (Windows: `CREATE_NEW_PROCESS_GROUP | DETACHED_PROCESS | CREATE_NO_WINDOW | CREATE_BREAKAWAY_FROM_JOB`; POSIX: `setsid`), replacing the app binary or bundled `lyrel.exe` **does not lock** live terminal worker executables on Windows.

**Update Smoke-Test Checklist (per desktop host):**

- [ ] Start a managed daemon and open a live **Terminal**; confirm `$LYREL_HOME/terminal-worker/<ver>-<hash>/` exists and `inspectSidecarUpdate` reports `usesDetachedLauncher: true` and `updateSafeWithoutLocking: true`.
- [ ] Replace the app/sidecar executable (or run `prepareSidecarUpdate`) with an upgraded build; verify no file-lock error occurs on Windows and the existing terminal stays attached/alive.
- [ ] Verify an external attach-only daemon is never killed or replaced by the desktop updater.

## 4. Self-Hosted Web Packaging & `lyrel daemon` Integration

1. Generate declarations and package the static web bundle:
   ```sh
   nsh check
   nsh package --target web
   ```
   On NSH `0.11.0`, this writes the static site to `.nsh/out/Lyrel/` (`index.html`, `manifest.webmanifest`, `app.<hash>.js`, `nsh.<hash>.js`, `nsh.<hash>.wasm`, `nsh-page.<hash>.css`, `nsh-math.*`, `nsh-syntaxes.*`, `nsh-woff.*`, `assets/` SVG icons, `browser.<hash>/`, `facades/`, `snippets.<hash>/`, plus `.br`/`.gz` precompressed siblings).
   - Required Content-Security-Policy note printed by `nsh package --target web`: `script-src 'self' 'wasm-unsafe-eval'; img-src 'self' blob: data:`.
2. Serve via `lyrel daemon` in either mode:
   - **Compile-time embedded mode:** set `LYREL_EMBED_WEB_DIR` to the absolute path of `.nsh/out/Lyrel` when compiling `lyrel-cli` (`crates/lyrel-daemon/build.rs` sets `EMBEDDED_WEB_IS_FALLBACK = false`).
   - **Runtime override mode:** pass `--web-dir <path>` to `lyrel daemon run` / `start` / `restart`. Runtime `--web-dir` always takes precedence over the compile-time embedded bundle.
3. Verify locked HTTP middleware invariants on both modes:
   - `/` and SPA client routes (e.g. `/settings/about`) return `200 text/html; charset=utf-8` with `Cache-Control: no-cache` and `X-Content-Type-Options: nosniff`.
   - Static JS/CSS/WASM/SVG assets return `200` with accurate `Content-Type` and `Cache-Control: public, max-age=300`.
   - Disabled `/mcp` returns JSON `404` (**never** SPA HTML).
   - `/mcp` with an `Origin` header returns JSON `403`.
   - `/api/*`, `/_internal/*`, and `/public/*` return JSON `404` (**never** SPA HTML).
   - Traversal attempts (e.g. `/%2e%2e/Cargo.toml`) return JSON `403` (`{"error":"forbidden","message":"Invalid path"}`).

> **Observed NSH `0.11.0` Packaging Notes (2026-12-28):**
> - `nsh package --target web` outputs 220 files totaling ~31 MB on disk (including precompressed `.br`/`.gz` siblings alongside raw assets). `build.rs` embeds all non-symlink files verbatim; optional `.br`/`.gz` filtering or `Content-Encoding` negotiation is a future optimization.
> - `.webmanifest` is mapped to `application/manifest+json` in `guess_content_type` (`crates/lyrel-daemon/src/http_server.rs`).

### 4.1 Docker Deployment

The root `Dockerfile` builds a minimal Debian slim runtime image:

- Stage 1 (`rust:1-bookworm`): copies the pre-packaged NSH Web bundle (`nsh package --target web` → `.nsh/out/Lyrel`) into `/src/web`, sets `ENV LYREL_EMBED_WEB_DIR=/src/web`, and builds `cargo build --release --locked --bin lyrel` so the default image embeds the full NSH Web app rather than the fallback HTML. Pass `--build-arg LYREL_WEB_BUNDLE_DIR=<path>` to override the bundle path at build time, or `--web-dir <path>` at runtime.
- Stage 2 (`debian:bookworm-slim`): installs only `git` and `ca-certificates` (zero Node.js), creates non-root user `lyrel` (`uid/gid 10001`), sets `LYREL_HOME=/home/lyrel/.lyrel`, declares `VOLUME ["/home/lyrel"]`, exposes `6789`, and configures `HEALTHCHECK` against `lyrel status --host http://127.0.0.1:6789`.

## 5. Mobile Packaging, Signing & Optional F-Droid Builds

| Target | Host OS & Prerequisites | Command | Signing / Notes |
| --- | --- | --- | --- |
| iOS | macOS + Xcode + Apple Developer certs | `nsh package --target ios --sign "<identity>" --profile "<file.mobileprovision>"` | Signed `.ipa` (unsigned `.app` if `--sign` omitted). Keep certs/profiles strictly out of git. |
| Android | Host with Android SDK/NDK + keystore | `nsh package --target android --format apk\|aab --keystore "<path>" --key-alias "<alias>"` | Pass password via `NSH_KEYSTORE_PASSWORD` env var (never commit keystores or passwords). Default ABIs: `arm64-v8a`, `armeabi-v7a`. |

### 5.1 Optional Android F-Droid Reproducible Source Build

For open-source F-Droid distribution without proprietary Google Firebase Cloud Messaging (FCM):

- Template metadata lives at [fdroid-metadata.template.yml](fdroid-metadata.template.yml).
- Build with `LYREL_DISABLE_FCM=1` and verify no `google-services.json` or proprietary FCM artifacts are bundled.
- In no-FCM builds, `PushBridge` (`ext/lyrel-native/src/push_bridge.rs`) reports `availability: "fcmDisabled"` and `fcmDisabled: true`, so the client gracefully degrades to live-connection local notifications without crashing or blocking startup.
- All release metadata uses confirmed Application ID `io.github.dlivxpr.lyrel` and unified version `0.1.0`.

## 6. Unified Symbol Archival Checklist

Store debug symbols and source maps **privately outside the git repository** for every tagged release `vX.Y.Z` so crash reports can be symbolicated:

| Artifact | Origin | Release Retention |
| --- | --- | --- |
| `<Name>-<target>.map` | NSH package symbol map when emitted (note: not emitted by default in NSH `0.11.0` `web` or `windows` runs on 2026-12-28; verify and archive whenever present in `.nsh/out/` or future NSH releases) | Archive per release & target in private symbol storage |
| `lyrel.pdb` / runner `.pdb` | Windows MSVC builds (e.g. `target/release/lyrel.pdb` or `$CARGO_TARGET_DIR`) | Archive alongside SHA-256 manifest |
| `*.dSYM` | macOS / iOS builds | Archive per arch/build number |
| Split debuginfo / `.debug` | Linux builds | Archive per distro/arch |
| `SHA256SUMS.txt` | Checksums of all published installers, `.zip`/`.tar.gz`, `lyrel` binaries, and OCI image digests | Publish alongside release notes |

## 7. Supply-Chain & Secret Audit Checklist

Run before every release tag and PR touching packaging or signing:

- [ ] **Zero signing/secret files tracked in git:** `.p12`, `.pfx`, `.keystore`, `.jks`, `.mobileprovision`, `.cer`, `.crt`, `.pem`, `.key`, `.asc`, `.p8`, `.env` (except `.env.example`), `id_rsa`, `id_ed25519`.
- [ ] **Zero credentials embedded in source:** scan `git grep` for private key headers, cloud access keys, GitHub/Slack/AI tokens, Apple notarization credentials, updater private keys, and real `pmcp_` tokens (excluding clearly synthetic test fixtures).
- [ ] **Zero build/symbol artifacts committed:** `.nsh/`, `target/`, `*.map`, `*.pdb`, `*.dSYM`, `*.exe`, `*.dll`, `*.apk`, `*.aab`, `*.ipa`, `*.msi`, `*.dmg`.
- [ ] **Application ID & version parity verified:** `nsh.json` uses `io.github.dlivxpr.lyrel` and matches the Cargo workspace / `ext/lyrel-native` release version (`0.1.0`).
- [ ] **CI/local verification gates green:** `nsh check`, `nsh build`, `nsh test`, `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, and `wasm32-unknown-unknown` check on `lyrel-protocol`, `lyrel-crypto`, and `lyrel-workflows`.

## 8. Documentation & Release Notes Policy

Per `AGENTS.md`:

- Keep `README.md` (English, default on GitHub) and `README.zh-CN.md` (Simplified Chinese) in sync.
- Keep all documents under `docs/` in English and local working notes under `.scratch/` in Simplified Chinese.
- Publish release notes using [release-notes-template.md](release-notes-template.md): **English first, followed by Simplified Chinese**, honestly listing untested hosts, mobile stores, real APNs/FCM push gateways, and public updater servers.
