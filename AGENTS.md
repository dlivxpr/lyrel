# Repository Guidelines

## Project Overview

- Lyrel is a native, cross-platform ADE (Agentic Development Environment) built with **NSH `0.12.0` (TSX + Rust `nshm`)** and a **Rust backend workspace** implementing the Paseo `v0.22.4` wire protocol and ADE workflows.
- The root repository contains a 7-crate Rust Cargo workspace (`crates/`) alongside the standalone `ext/lyrel-native` NSH mixed-mode extension crate and the layered TSX client (`App.tsx` + `src/`).
- Canonical domain vocabulary lives in `GLOSSARY.md` and architectural decisions live in `docs/adr/` (including `ADR-0008` on Daemon layering, single-class native facade delegation, and client store ownership).
- Preserve all external compatibility contracts documented in `crates/lyrel-protocol` and `docs/` (wire tags, `/mcp/agents`, SQLite schemas, `lyrel.*.v1` / `usage-*` storage keys, `.paseo` / `paseo.json` / `PASEO_*` fallbacks, CLI aliases such as `lyrel worktree`, and `PLUGIN_UI_KIT`).

## Language and Git workflow

- **Language:** Write Git commit messages, `AGENTS.md`, documentation under `docs/`, and GitHub issues and pull requests in English. Write local working documents under `.scratch/` in Simplified Chinese. Publish release notes with English first, followed by Simplified Chinese. Maintain English and Simplified Chinese READMEs in sync, with English in the default `README.md` shown on GitHub.
- **Feature branches and PRs:** Develop large or long-lived features on parallel feature branches and merge them into `main` via GitHub pull requests, one PR per feature branch.
- **Linear history:** Merge pull requests with **squash and merge** only to keep a strictly linear commit graph; never introduce merge-commit forks.

## Architecture & Data Flow

### Current Structure

- **Root Rust workspace (`Cargo.toml`, 7 crates, excluded: `ext/lyrel-native`, `.nsh`, `paseo`):**
  - `crates/lyrel-protocol`: wire types, versioned protocol contracts, `COMPAT_REGISTRY`, and `lyrel.*` extension tag validators (`wasm32`-clean).
  - `crates/lyrel-crypto`: Noise NK, Ed25519/X25519, and pairing crypto primitives (`wasm32`-clean).
  - `crates/lyrel-workflows`: declarative workflow YAML parser, validator, and IR (`wasm32`-clean).
  - `crates/lyrel-daemon`: multi-role background server layered into composition root (`context.rs`, `bootstrap.rs`), transport adapters (`http/`, `ws_rpc/`, `mcp_tools/`), inter-host/HTTP transport bridges (`connectivity/`, `mcp/`, `providers/opencode/bridge.rs`), and transport-agnostic business domain modules (`agents/`, `providers/`, `git_forge/`, `fs/`, `terminals/`, `access/`, `automation/`, `plugins/`, `speech/`, `usage/`, `storage/`). Business domain modules must never depend on `http/` or `OutboundSender`/`ws_rpc/`. Provider history import lives behind `ProviderClient`.
  - `crates/lyrel-terminal-worker`: detached PTY companion worker surviving daemon restarts.
  - `crates/lyrel-plugin-sdk`: SDK crate for trusted Lyrel backend plugins.
  - `crates/lyrel-cli`: `lyrel` CLI organized under `src/commands/` with a single `daemon_rpc_client.rs`.
- **NSH native bridge (`ext/lyrel-native/`, standalone `[workspace]`):**
  - `#[native_module("lyrel-native")]` in `src/lib.rs` registers components, modules, classes, and flat crate-root DTO re-exports from `src/dto/*`.
  - `src/host_api/mod.rs` keeps a **single** thin `#[class] impl HostApi` facade delegating each exported method in 1–2 lines to domain submodules under `src/host_api/`.
  - `src/runtime/` splits QuickJS engine dispatch, host registry persistence, and connection lifecycle; `desktop_daemon/`, `browser_webview/`, `transport/`, and `audio_engine/` are split by concern with `wasm32` / non-`wasm32` `#[cfg]` gates intact.
  - Test/contract probes (`TestGitFixture`, `CryptoContract`, `ProtocolContract`) and gallery smoke exports (`Badge`, `Counter`) remain registered because `nsh test` links `lyrel-native` without `--cfg test`.
- **Layered TSX client (`App.tsx` + `src/`):**
  - `App.tsx` owns `mount` and the top-level `<Window>`; `src/runtime/` handles app bootstrap and global side effects; `src/pages/` hosts shells and settings pages; `src/components/` and feature directories (`workspace/`, `sidebar/`, `agent_session/`, `timeline/`, `composer/`, `git/`, `diff/`, `editor/`, `explorer/`, `forge/`, `terminal/`, `browser/`, `automation/`, `plugins/`, `mcp-server/`, `hosts/`, `devices/`, `usage/`, `voice/`, `notifications/`, `onboarding/`, `about/`) compose UI surfaces.
  - Shared reactive state lives in single-owner domain store submodules under `src/store/` (imported by specific submodule path rather than appending to `src/store/index.ts`). `src/ui/` wraps `nsh/base` controls, tokens, motion, and icons without importing back from `src/pages/` or `src/store/`.

### Core Boundaries

- Keep `App.tsx` as a thin shell; dependencies flow shell → pages → feature surfaces/store; `src/ui/` stays one-way and self-contained.
- TSX owns page composition, navigation, and transient UI; Rust (`ext/lyrel-native/` and `crates/lyrel-daemon/`) owns heavy computation, parsing, storage, long-lived sessions, and system capabilities. Each piece of state has exactly one owning side.
- Native module specifiers and exports form the public TSX/Rust contract. Keep import paths stable during internal refactoring, and update every caller and test when signatures change.

## Key Directories

| Path | Purpose |
| --- | --- |
| `crates/` | 7-crate root Cargo workspace (`lyrel-protocol`, `lyrel-crypto`, `lyrel-workflows`, `lyrel-daemon`, `lyrel-terminal-worker`, `lyrel-plugin-sdk`, `lyrel-cli`). |
| `ext/lyrel-native/` | Standalone Rust `nshm` bridge crate (excluded from root workspace); single thin `HostApi` facade delegating to domain submodules and `src/dto/*`. |
| `src/` | Layered TSX client modules: `pages/`, `components/`, `store/`, `ui/`, `actions/`, `runtime/`, `router/`, `mobile/`, and domain feature folders (`workspace/`, `sidebar/`, `agent_session/`, `timeline/`, `composer/`, `git/`, `diff/`, `editor/`, `explorer/`, `forge/`, `terminal/`, `browser/`, `automation/`, `plugins/`, `mcp-server/`, `hosts/`, `devices/`, `usage/`, `voice/`, `notifications/`, `onboarding/`, `about/`, `projects/`, `providers/`). |
| `locales/` | Bilingual `en.yml` and `zh-CN.yml` dictionaries kept in 100% key parity (compile-time checked via `.nsh/types/nsh/translations.d.ts`). |
| `scripts/` | Unified PowerShell verification runner (`test-suite.ps1`) and repository helper scripts. |
| `docs/` | Architecture decision records (`docs/adr/`), release/packaging docs, and agent workflow docs. |
| `plugin-examples/` | Real reference backend plugin binaries used by integration tests. |
| `.nsh/` | NSH-generated declarations, runners, and build artifacts; ignored, read-only, and never edited manually or committed. |

Colocate TSX tests (`*.test.ts(x)`) with the code they cover; Rust integration tests live under each crate's `tests/integration/`.

## Development Commands

Run commands from the repository root:

| Command | Purpose and notes |
| --- | --- |
| `nsh run` | Run the development host for the current machine; TSX updates hot, while Rust changes rebuild and restart. Select targets explicitly with options such as `--target windows` or `--target web`. |
| `nsh check` | Run `cargo check --all-targets` for `ext/lyrel-native`, then strictly type-check TS/TSX; refreshes generated declarations. |
| `nsh build` | Check bundler, assets, capabilities, and export diagnostics (`--split` verifies code-splitting); it **does not type-check** and is not a substitute for `nsh check`. |
| `scripts/test-suite.ps1 -Tier <fast\|rust\|ts\|full\|changed>` | Unified verification runner with temp-dir, stray-process, and `.profraw` leak checks (`-Profile` reports slowest TS test files). |
| `cargo nextest run --workspace` | Run the 7-crate root Rust workspace test suite in parallel. |
| `cargo clippy --workspace --all-targets` | Lint the root Rust workspace; resolve warnings instead of hiding them behind broad `allow` attributes. |
| `cargo check --target wasm32-unknown-unknown -p lyrel-protocol -p lyrel-crypto -p lyrel-workflows` | Verify pure shared crates stay `wasm32`-clean. |
| `nsh test` | Run `cargo test` for `ext/lyrel-native`, then all `*.test.ts(x)` headless tests. |
| `nsh test path/to/file.test.tsx` | Run only the specified TSX test; **skips Rust `cargo test`**. |
| `cargo test --manifest-path ext/lyrel-native/Cargo.toml` | Test `ext/lyrel-native` alone. |
| `cargo fmt --manifest-path ext/lyrel-native/Cargo.toml` | Format `ext/lyrel-native` with rustfmt (`cargo fmt --all` formats the root workspace). |
| `cargo clippy --manifest-path ext/lyrel-native/Cargo.toml --all-targets` | Lint `ext/lyrel-native`. |
| `nsh package --target <target>` | Package into `.nsh/out/` (e.g., `--target web`); requires the target platform toolchain. |
| `cargo new --lib ext/<name>`, then `nsh add --path ext/<name>` | Create and register a new nshm; the new crate root must define `#[native_module("<name>")]`. |

No standalone TSX formatter or linter is configured, and there are no `package.json` scripts. Use `nsh check`/`nsh build`; do not invent `npm run`, `bun run`, or direct `tsc` workflows.

## Code Conventions & Common Patterns

- **Check the guides and types first.** Before editing, read the nearest implementation, tests, and public exports; follow the [Coding Guides](https://nsh.dev/docs/coding-guides.md) for NSH code and the [Design Guides](https://nsh.dev/docs/design-guides.md) for visible interfaces. Treat `.nsh/types/` and the current Rust crate sources as the API authority; do not guess APIs from React or React Native conventions.
- **Naming and typing.** Use `PascalCase` for TSX components and `camelCase` for props, functions, and locals; use `UpperCamelCase` for Rust types and `snake_case` for functions and fields. Events use a single object payload, such as `onChange({ value })` or `onOpenChange({ open, reason })`; name states with positive adjectives such as `open`, `disabled`, and `selected`.
- **Reactive lifecycle.** Component bodies run only once. Read props and signals in JSX, closures, or bindings; do not expect snapshots read in a component body to update, and do not destructure props. Use `computed` for derived values and `batch` for coherent multi-field updates. Do not create signals/effects inside a binding or write back to a signal that the binding reads.
- **State ownership.** Keep domain state in the store or Rust, and transient state such as page drafts in the owning component. Keep store signals private and export read/update functions. Across Rust/TSX, allow only one write owner; synchronize a TSX mirror exclusively through a Rust accessor, listener, or call result.
- **Dependency injection and commands.** There is no DI container; inject dependencies through explicit parameters, props, stores, and context, reading context inside the component body. Use `#[class]` for stateful Rust services and `#[module]` for stateless utilities. Buttons, menus, the command palette, and keyboard shortcuts must invoke the same domain command rather than duplicating mutations.
- **Async work and errors.** Start asynchronous work from an event, effect, or `resource`; bind it to an owner and handle cleanup, cancellation, duplicate submissions, and stale responses. Keep synchronous Rust exports fast; use `async fn`/Promise for expensive work. Represent loading, empty, error, and cancellation states explicitly. Give recoverable errors stable `code` values and surface feedback in the UI instead of only logging them.
- **Native exports.** Register components, modules, or classes in `#[native_module]`, and write doc comments for every public export and prop. Edit Rust sources only, never generated `.d.ts` files. Extend public APIs compatibly, and use explicit `dispose()`/`using` when an instance's lifecycle requires it.
- **UI and styling.** Centralize semantic tokens, variants, sizes, states, and motion in the `nsh.json` theme and `src/ui/`. Colors come from tokens such as `bg-primary`/`theme().primary`, and spacing and typography come from scales; raw color values belong only in the theme. Render icons through one shared `Icon` component using a single SVG icon family.
- **Semantic controls and accessibility.** Wrap the corresponding `nsh/base` controls for `Button`, `Menu`, `Select`, `Dialog`, and similar elements instead of rebuilding them with bare `View.onPress`; the template `Badge` is not a general-purpose control pattern. Every action needs a keyboard path, visible focus, an accessible name, and complete overlay focus restoration.
- **Collections and identity.** Use a virtualized `List` by default for growing collections such as sessions, messages, files, and logs, keyed by domain `id`. Store row state in data indexed by id; do not create persistent signals inside reusable rows/cells.

## Important Files

| File | Purpose |
| --- | --- |
| `App.tsx` | TSX entry point and top-level `Window` mount. |
| `Cargo.toml` | Root 7-crate Cargo workspace (excludes `ext/lyrel-native`, `.nsh`, `paseo`). |
| `GLOSSARY.md` | Canonical domain vocabulary enforced across UI copy and module names. |
| `DESIGN.md` | Visual language, semantic tokens, motion tokens, and per-screen Motion Inventory. |
| `scripts/test-suite.ps1` | Unified multi-tier test runner (`fast`, `rust`, `ts`, `full`, `changed`) with leak checks. |
| `nsh.json` | Application metadata and local nshm dependencies; the future configuration point for theme/capabilities. |
| `nsh.lock` | NSH dependency lockfile; maintained by NSH tooling and does not record the CLI version. |
| `tsconfig.json` | Extends the generated `.nsh/tsconfig.json`, enables strict TS, and includes all TS/TSX files. |
| `ext/lyrel-native/Cargo.toml` | Crate metadata and `nsh-* = 0.12.0` dependencies. |
| `ext/lyrel-native/src/lib.rs` | nshm registry, native components/modules/classes, and their public contracts. |
| `.nsh/types/lyrel-native.d.ts` | Generated native interface declarations for TSX; use it to inspect signatures, never edit it. |
| `README.md` | Mixed-mode layout, commands, title-bar example, and toolchain notes; its examples do not imply that features are already integrated. |

## Runtime/Tooling Preferences

- Use the project's corresponding `nsh` CLI and Rust/Cargo; the current generated cache and application crates use **0.12.0**, with Rust edition 2024. When upgrading the CLI, align every `nsh-*` dependency and read the Breaking Changes for all intermediate releases; do not upgrade as a side effect of ordinary feature work.
- **NSH 0.12 runtime conventions.** Use `TitleBar` (backed by `titleBar()` dynamic insets) for desktop title/drag bars and enable `smoothWheel` on desktop windows. Do not synchronously mutate a `RichEditor` from its own plugin hook (defer asynchronously with a liveness guard). Avoid double-toggling controlled `Popover`/`Menu` triggers, isolate draft signals for controlled inputs backed by multi-field signals, and key native singleton data-dir stores by effective data directory path.
- TSX runs on QuickJS in native targets and on the browser engine on the web; there is no DOM, Node, or npm UI environment. Use only NSH standard modules and declared nshm modules; do not import Node dependencies such as `@getpaseo/client` directly into TSX.
- `.nsh/` and `target/` are generated artifacts; in a clean environment, run `nsh check` first to generate declarations. Do not copy `.nsh/` across machines or edit its runners, tsconfig, or declarations.
- Select platform targets explicitly per feature and verify their prerequisite toolchains; each desktop target can only be packaged on its corresponding host. When adding network, clipboard, or similar capabilities, configure a minimal `capabilities` allowlist in `nsh.json` and handle `ERR_ACCESS_DENIED`.
- `io.github.dlivxpr.lyrel` in `nsh.json` is the confirmed Application ID (unified version `0.1.0`); do not change metadata incidentally during unrelated refactoring.
- The README recommends the optional `huacnlee/cargo` caching tool, but standard Cargo works as well. Do not automatically execute remote installation scripts, replace the global Cargo binary, or install/upgrade toolchains.
- If a task involves an external Paseo checkout or daemon, use an isolated data directory and port for verification. Without explicit authorization, do not connect to, restart, or interrupt the user's existing daemon.

## Testing & QA

- The test frameworks are `cargo nextest` (root workspace), `cargo test` (`ext/lyrel-native`), and `nsh/test` (`*.test.ts(x)`), coordinated by `scripts/test-suite.ps1` across `fast`, `rust`, `ts`, `full`, and `changed` tiers:
  - `fast`: `nsh check`, `nsh build`, and `cargo nextest run -p lyrel-protocol -p lyrel-crypto -p lyrel-workflows`.
  - `rust`: `cargo nextest run --workspace` plus `cargo test --manifest-path ext/lyrel-native/Cargo.toml`.
  - `ts`: bounded-parallel `nsh test` across all `*.test.ts(x)` files (also runs `ext/lyrel-native` `cargo test`).
  - `full`: `nsh check` + `nsh build` + `rust` + `ts`, with automatic `.nsh/lyrel-*` temp dir, stray process (`lyrel-daemon`, `lyrel-terminal-worker`), and `*.profraw` leak verification.
- Do not run root Cargo builds and `nsh test` concurrently against shared build caches.
- Name TSX tests `*.test.ts(x)` and colocate them with the code under test. Test pure state/parsing logic at the lowest layer, use headless tests for components and cross-language behavior, and use `--target` or `nsh run` for real input, native views, and appearance.
- For code changes, run at least `nsh check` and `nsh build`, followed by tests covering the change. Finish Rust changes with a full `nsh test`, because single-file and `--target` forms skip `cargo test`.
- Use selectors such as `role:button[Save]`, `label:Close`, or a stable `id:` in interaction tests, and wait for a user-visible result after each action. Use `waitFor`/`waitUntil` for asynchronous results and `open(..., { network: ... })` stubs for network requests; avoid fixed sleeps and real networks.
- For every new control or overlay, test trigger → selection/submission → result, including keyboard, focus, disabled, empty, and error states. Test pending, failure, and out-of-order responses for asynchronous work; test scrolling, recycling, and visible position for long lists.
- Headless tests default to iOS; desktop ADE tests must explicitly set `platform: "windows" | "macos" | "linux"` and an appropriate viewport. Passing headless tests does not prove that colors, layout, or controls were actually rendered.
- `nsh test --coverage` can generate a TS/JS report at `.nsh/coverage/lcov.info`; it excludes Rust and enforces no minimum percentage. Prioritize critical behavior over coverage numbers.
- For every added or changed screen, first write a motion inventory in `DESIGN.md` covering state changes, tools, tokens, and reduced motion. After implementation, inspect light/dark screenshots on the target platform, keyboard/accessibility behavior, and the Design Guides finishing checklist; groups that were not checked must not be reported as passing.

## Agent skills

### Issue tracker

Issues and specs live as local Markdown files under `.scratch/<feature>/`. See `docs/agents/issue-tracker.md`.

### Triage labels

The five canonical triage labels are used unchanged as `Status:` values (`needs-triage`, `needs-info`, `ready-for-agent`, `ready-for-human`, `wontfix`). See `docs/agents/triage-labels.md`.

### Domain docs

Single-context layout: root `GLOSSARY.md` and `docs/adr/`. See `docs/agents/domain.md`.
