# Packaging, Sidecar Coordination, Symbol Archival & Release Governance

This document defines the release engineering workflow for **Lyrel** (NSH `0.12.0` client + single multi-role pure-Rust `lyrel` binary). All release builds follow **ADR-0002** (one NSH client paired with one `lyrel` backend sidecar), **ADR-0005** (strict isolation between the root Cargo workspace and `ext/lyrel-native`), and **ADR-0007** (`nsh.json` native platform `assets` sidecar bundling).

## 1. Confirmed Application ID & Unified Version

`nsh.json` uses the confirmed reverse-domain Application ID **`io.github.dlivxpr.lyrel`**, unified version **`0.1.0`** (matching the root Cargo workspace and `ext/lyrel-native/Cargo.toml`), and the master opaque app icon **`assets/brand/app-icon.png`** (`1024×1024` 24-bit RGB, zero alpha channel). Repository branding banners and the `1280×640` GitHub social preview live beside it in `assets/brand/`.

- Keep client (`nsh.json`) and backend sidecar (`crates/lyrel-cli` / workspace) versions strictly aligned on every release; `DesktopDaemon.inspectSidecarUpdate` refuses mismatched sidecars (`sidecarMismatch`).
- If the Application ID ever migrates in the future, list earlier IDs under `updater.replaces` in `nsh.json` and update `docs/release/fdroid-metadata.template.yml`.
- Verify `nsh build` and `nsh package --target <target>` emit zero placeholder-ID warnings.

### 1.1 Zero-Cost Unsigned Open-Source Distribution & Ed25519 Auto-Update

Lyrel ships **without paid OS code-signing certificates** while keeping in-app auto-updates cryptographically verified through NSH's built-in Ed25519 updater (`nsh/updater`):

- **`nsh.json` configuration (NSH `0.12.0`):**
  ```json
  "updater": {
    "github": "dlivxpr/lyrel",
    "publicKey": "<contents of updater.pub>",
    "channels": {
      "beta": "https://github.com/dlivxpr/lyrel/releases/download/beta/latest.json"
    },
    "packages": {
      "roots": ["<contents of root.pub>"]
    },
    "replaces": []
  }
  ```
  - `nsh/updater` polls `releases/latest/download/latest.json` from GitHub Releases (no API rate limits) and strictly rejects manifests that lack a valid signature matching `publicKey`. Keep the corresponding `.secret` private key strictly offline outside this repository (never commit it).
  - `updater.channels` defines optional non-default full-app channels (such as `beta`) and **requires `publicKey`**.
  - `updater.packages.roots` lists root public keys (`nsh keygen`'s `root.pub`) trusted to sign TSX/UI over-the-air (OTA) `.nshpkg` packages; when omitted, `checkForPackage` returns `null`.
  - `updater.replaces` tracks any legacy Application IDs if the ID ever migrates in the future.
  - Current `nsh.json` keeps only `"github"` and `"publicKey"` configured until a dedicated `beta` feed and OTA root signing key are provisioned.
- **Generating signed update manifests (`nsh update-manifest`):**
  1. Stage the matching-version `lyrel` binary into `sidecar/<os>/` (see Section 3.1) before running `nsh package --target <target>`, so installers and update archives include the sidecar natively via `nsh.json` platform `assets`. Archive as `<Name>-<version>-<os>-<arch>.<ext>` (for example `Lyrel-0.1.0-windows-x86_64.zip`).
  2. Run:
     ```sh
     nsh update-manifest Lyrel-0.1.0-windows-x86_64.zip \
       --notes CHANGES.md \
       --key <outside-repo>/updater.secret \
       --base-url https://github.com/dlivxpr/lyrel/releases/download/v0.1.0 \
       --channel stable \
       -o dist/manifest
     ```
     (Pass `--channel <name>` matching a key in `updater.channels` for non-default release channels. Optional: pass `--previous <prev-archive>` to emit zstd delta patches alongside the manifest. For TSX/UI OTA packages, pass `--package <app.nshpkg>` and optional `--previous-package <prev.nshpkg>`; note that OTA packages **do not** carry `nsh.json` `assets` sidecars and `PackageCheckOptions` has no `channel` field.)
  3. Upload the archives, `SHA256SUMS.txt`, `latest.json`, and `latest.json.sig` together to the matching GitHub Release tag.
- **Per-platform behavior without paid OS certificates:**
  - **Windows:** portable `.zip` / installer with bundled `nsh\assets\sidecar\windows\lyrel.exe`; full in-app auto-update (SmartScreen may prompt on first run of a new unsigned binary: *More info → Run anyway*).
  - **Linux:** `.tar.gz`, `AppImage`, `.deb`, `.rpm`, or Flatpak with bundled `nsh/assets/sidecar/linux/lyrel`; full in-app auto-update where user-writable.
  - **macOS:** `nsh package --target macos --sign -` (free ad-hoc signature; Gatekeeper requires `xattr -dr com.apple.quarantine` or right-click Open). Stage `sidecar/macos/lyrel` beforehand so NSH signs the bundled executable from the inside out under `Contents/Resources/nsh/assets/sidecar/macos/lyrel`. Note: `nsh package` does not emit a macOS update archive without a paid Developer ID certificate; manually archive the `.app` if including macOS in `latest.json`.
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

| Target | Host OS Required | Command | Outputs (in `.nsh/out/`) | Bundled Sidecar Destination |
| --- | --- | --- | --- | --- |
| Windows | Windows | `nsh package --target windows` (`--format msix` optional) | `Lyrel/Lyrel.exe`, `Lyrel/nsh/`, `Lyrel.zip`, `Lyrel.iss`, `Lyrel-setup.exe` | `nsh\assets\sidecar\windows\lyrel.exe` |
| macOS | macOS | `nsh package --target macos` (`--arch universal\|arm64\|x86_64`, `--sign <id>`, `--format pkg` optional) | `<Name>.app` + update archive (when signed) | `Contents/Resources/nsh/assets/sidecar/macos/lyrel` |
| Linux | Linux | `nsh package --target linux` (`--format deb\|rpm\|appimage\|flatpak` optional) | Directory + `.tar.gz` (plus chosen package format) | `nsh/assets/sidecar/linux/lyrel` |

> **Linux XDG state & rolling log path (NSH `0.12.0`):** Packaged Linux desktop apps write rolling logs to `logs/app.log` inside the XDG state directory (`$XDG_STATE_HOME/io.github.dlivxpr.lyrel/logs/app.log`, default `~/.local/state/io.github.dlivxpr.lyrel/logs/app.log`) rather than the data directory.

### 3.1 Single `lyrel` Sidecar Bundling (ADR-0007)

Under **ADR-0007**, `nsh.json` declares per-platform native asset directories (`macos.assets: ["sidecar/macos"]`, `windows.assets: ["sidecar/windows"]`, `linux.assets: ["sidecar/linux"]`), and the local `sidecar/` staging root is `.gitignore`d:

- `nsh check`, `nsh build`, `nsh test`, `nsh run`, and non-desktop `nsh package --target web|ios|android` remain unaffected when `sidecar/` is absent on disk.
- Desktop `nsh package --target macos|windows|linux` fails fast when its matching staged `sidecar/<os>` directory is missing, preventing accidental sidecar-less releases.

For every desktop release:

1. Build the matching-version release backend binary:
   ```sh
   cargo build --release --locked -p lyrel-cli --bin lyrel
   ```
   (Optionally set `LYREL_EMBED_WEB_DIR` if the bundled desktop sidecar should also embed the self-hosted web bundle.)
2. Stage the single `lyrel` binary into the matching `.gitignore`d `sidecar/<os>/` directory **before** running `nsh package --target <target>`:
   - **macOS:** `mkdir -p sidecar/macos && cp target/release/lyrel sidecar/macos/lyrel && chmod +x sidecar/macos/lyrel` (packaged to `<App>.app/Contents/Resources/nsh/assets/sidecar/macos/lyrel`). When passing `--sign <identity>` (or `--sign -`), NSH signs nested executables from the inside out, covering the staged `lyrel` sidecar under Hardened Runtime without post-package repacking.
   - **Windows:** copy `target\release\lyrel.exe` to `sidecar\windows\lyrel.exe` (packaged to `<exe_dir>\nsh\assets\sidecar\windows\lyrel.exe`, including `Lyrel.zip`, `Lyrel-setup.exe`, and MSIX — never beside `Lyrel.exe`, because Windows' case-insensitive filesystem treats `lyrel.exe` and `Lyrel.exe` as the same file!).
   - **Linux:** `mkdir -p sidecar/linux && cp target/release/lyrel sidecar/linux/lyrel && chmod +x sidecar/linux/lyrel` (packaged to `<exe_dir>/nsh/assets/sidecar/linux/lyrel`, including `.tar.gz`, `.deb`, `.rpm`, AppImage, and Flatpak).
   - Resolution order reported in `SidecarResolutionDto.source`: `"explicit"`, `"env"` (`LYREL_SIDECAR_EXE`), `"bundled"` (0.12 native `nsh/assets/sidecar/<os>/` first, including macOS `Contents/Resources/nsh/assets/sidecar/macos/`, then legacy `sidecar/`, `bin/`, and macOS `Contents/Resources/`), `"adjacent"` (excluding self-executable), or `"none"`.
   - Local daemon launch resolution follows the same bundled priority and additionally falls back to workspace `target/{debug,release}/` builds during development.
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
   On NSH `0.12.0` (bundle layout previously verified on `0.11.0`; re-verify once the `web` runtime component is installed), this writes the static site to `.nsh/out/Lyrel/` (`index.html`, `manifest.webmanifest`, `app.<hash>.js`, `nsh.<hash>.js`, `nsh.<hash>.wasm`, `nsh-page.<hash>.css`, `nsh-math.*`, `nsh-syntaxes.*`, `nsh-woff.*`, `assets/` SVG icons, `browser.<hash>/`, `facades/`, `snippets.<hash>/`, plus `.br`/`.gz` precompressed siblings).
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

> **Historical NSH `0.11.0` Packaging Notes (2026-12-28; re-verify on `0.12.0` when `web` component is installed):**
> - `nsh package --target web` outputs 220 files totaling ~31 MB on disk (including precompressed `.br`/`.gz` siblings alongside raw assets). `build.rs` embeds all non-symlink files verbatim; optional `.br`/`.gz` filtering or `Content-Encoding` negotiation is a future optimization.
> - `.webmanifest` is mapped to `application/manifest+json` in `guess_content_type` (`crates/lyrel-daemon/src/embedded_web.rs`).

### 4.1 Docker Deployment

The root `Dockerfile` builds a minimal Debian slim runtime image:

- Stage 1 (`rust:1-bookworm`): copies the pre-packaged NSH Web bundle (`nsh package --target web` → `.nsh/out/Lyrel`) into `/src/web`, sets `ENV LYREL_EMBED_WEB_DIR=/src/web`, and builds `cargo build --release --locked --bin lyrel` so the default image embeds the full NSH Web app rather than the fallback HTML. Pass `--build-arg LYREL_WEB_BUNDLE_DIR=<path>` to override the bundle path at build time, or `--web-dir <path>` at runtime.
- Stage 2 (`debian:bookworm-slim`): installs only `git` and `ca-certificates` (zero Node.js), creates non-root user `lyrel` (`uid/gid 10001`), sets `LYREL_HOME=/home/lyrel/.lyrel`, declares `VOLUME ["/home/lyrel"]`, exposes `6789`, and configures `HEALTHCHECK` against `lyrel status --host http://127.0.0.1:6789`.

### 4.2 Build-Time Signed Client Extensions (Web Read-Only Runtime)

Starting with NSH `0.12.0`, self-hosted Web builds support signed client extensions (`nsh/extensions`) **at build time only**:

- Place signed client extension packages into the build-time extension directory consumed by `nsh package --target web` before building the static site bundle (and before embedding into `lyrel-cli` via `LYREL_EMBED_WEB_DIR` or Docker).
- At startup in the browser, `activateSignedExtensions` lists and activates all bundled extensions in id order using the same API-version gate and per-extension `try/catch` isolation as native targets.
- If a bundled extension fails to activate on Web, its registered slots, translations, and themes are cleaned up and its status is marked `"failed"`, **without** invoking native-only `Extensions.uninstall()` rollback.
- Runtime mutation APIs (`installSignedExtension` and `uninstallSignedExtension`) do not throw unhandled errors on Web; they return a structured `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM` result explaining that Web extensions are build-time managed.
- In Settings → Plugins → **Bundled Client Extensions**, Web displays a read-only **Build-time managed** badge with localized guidance and omits runtime install/uninstall controls. To add, update, or remove a Web client extension, rebuild and redeploy the static Web site bundle.

## 5. Mobile Packaging, Signing & Optional F-Droid Builds

| Target | Host OS & Prerequisites | Command | Signing / Notes |
| --- | --- | --- | --- |
| iOS | macOS + Xcode + Apple Developer certs | `nsh package --target ios --sign "<identity>" --profile "<file.mobileprovision>"` | Signed `.ipa` (unsigned `.app` if `--sign` omitted). Keep certs/profiles strictly out of git. **Opaque icon check (NSH `0.12.0`):** `assets/brand/app-icon.png` is exported as `1024×1024` `Format24bppRgb` (zero alpha channel) for App Store Connect compliance; re-verify after any icon replacement. |
| Android | Host with Android SDK/NDK + keystore | `nsh package --target android --format apk\|aab --keystore "<path>" --key-alias "<alias>"` | Pass password via `NSH_KEYSTORE_PASSWORD` env var (never commit keystores or passwords). Default ABIs: `arm64-v8a`, `armeabi-v7a`. **Tree-shaking/trimming (NSH `0.12.0`):** install the optional `android-link-kit` component to enable Android package trimming/tree-shaking during `nsh package --target android`. |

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
| `<Name>-<target>.map` | NSH package symbol map when emitted (note: not emitted by default in prior NSH `0.11.0` `web` or `windows` runs on 2026-12-28; verify and archive whenever present in `.nsh/out/` on NSH `0.12.0` or future releases) | Archive per release & target in private symbol storage |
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
