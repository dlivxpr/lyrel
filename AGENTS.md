# Repository Guidelines

## Project Overview

- Lyrel aims to be an ADE (Agentic Development Environment): the first phase rebuilds `getpaseo/paseo` with NSH, with further enhancements later; all refactoring must follow NSH best practices.
- The repository is still a **TSX + Rust nshm (mixed) scaffold**: the root `App.tsx` contains a counter example, and `ext/lyrel-native/` provides sample exports. There is no Paseo domain code, `src/` application modules, or migration checklist yet.
- Migrate in vertical slices defined by verifiable user behavior and protocol contracts; do not translate React Native, Expo, Electron, or Node implementations directly. The Paseo reference source is not in this repository; before starting a slice, confirm the reference revision, behavioral scope, and licensing requirements.
- The repository does not yet record a global decision between reusing the Paseo daemon and rewriting the backend; do not expand the migration scope as a side effect of feature work.

## Language and Git workflow

- **Language:** Write Git commit messages, `AGENTS.md`, documentation under `docs/`, and GitHub issues and pull requests in English. Write local working documents under `.scratch/` in Simplified Chinese. Publish release notes with English first, followed by Simplified Chinese. Maintain English and Simplified Chinese READMEs in sync, with English in the default `README.md` shown on GitHub.
- **Feature branches and PRs:** Develop large or long-lived features on parallel feature branches and merge them into `main` via GitHub pull requests, one PR per feature branch.
- **Linear history:** Merge pull requests with **squash and merge** only to keep a strictly linear commit graph; never introduce merge-commit forks.

## Architecture & Data Flow

### Current Structure

- `App.tsx` owns `mount`, the top-level `Window`, and the example page, importing `Badge`, `Counter`, and `Format` from `lyrel-native`.
- `#[native_module("lyrel-native")]` in `ext/lyrel-native/src/lib.rs` registers components, modules, and classes; Rust signatures and doc comments generate `.nsh/types/lyrel-native.d.ts` for TSX.
- Example data flow: press → Rust `BadgeEvent::Press` → TSX `onPress` → `Counter.increment()` → `count.set(...)` → JSX binding update → `Format.times(count())`. A plain Rust getter is not a reactive signal, so TSX is not automatically notified of subsequent changes.

### Target Refactoring Boundaries

- Keep `App.tsx` as a thin app shell; as features grow, establish `src/pages/`, `src/components/`, `src/store.ts`, and `src/ui/`. Dependencies flow shell → pages → components/store; shared UI must not depend back on pages or the store.
- TSX owns page composition, navigation, and transient UI; Rust `ext/<crate>/` owns heavy computation, parsing, storage, long-lived sessions, and system capabilities. Each piece of state has exactly one owning side; the other side holds a synchronized view through an accessor, listener, or method return value.
- Establish `src/ui/` before feature pages: it wraps `nsh/base` behavior, keyboard, and accessibility contracts, while the application owns themes and styling. Pages compose only this layer instead of scattering custom controls throughout feature code.
- Native module specifiers and exports form the public TSX/Rust contract. Keep import paths stable during internal refactoring, and update every caller and test when signatures change.

## Key Directories

| Path | Purpose |
| --- | --- |
| `ext/lyrel-native/` | The only Rust nshm crate at present; it has a standalone `[workspace]` and is not a member of a root Cargo workspace. |
| `.nsh/` | NSH-generated declarations, runners, and build artifacts; ignored, read-only, and never edited manually or committed. |
| `src/` | Planned root for TSX application modules; it does not exist yet. |
| `src/ui/` | Planned home for application-owned styled controls, tokens, motion, and icons; establish it before the first Paseo feature page. |

There are currently no `scripts/`, `docs/`, dedicated `tests/`, or `.github/` directories; do not reference nonexistent scripts or CI. Colocate TSX tests with the code they cover.

## Development Commands

Run commands from the repository root:

| Command | Purpose and notes |
| --- | --- |
| `nsh run` | Run the development host for the current machine; TSX updates hot, while Rust changes rebuild and restart. Select targets explicitly with options such as `--target windows` or `--target web`. |
| `nsh check` | Run `cargo check --all-targets` for each crate, then strictly type-check TS/TSX; refreshes generated declarations. |
| `nsh build` | Check bundler, assets, capabilities, and export diagnostics; it **does not type-check** and is not a substitute for `nsh check`. |
| `nsh test` | Run `cargo test` for each Rust crate, then all `*.test.ts(x)` headless tests. |
| `nsh test App.test.tsx` | Run only the specified TSX test; **skips Rust `cargo test`**. |
| `cargo test --manifest-path ext/lyrel-native/Cargo.toml` | Test this Rust crate alone; there is no root `Cargo.toml`, so do not run bare `cargo test` from the repository root. |
| `cargo fmt --manifest-path ext/lyrel-native/Cargo.toml` | Format this crate with rustfmt. |
| `cargo clippy --manifest-path ext/lyrel-native/Cargo.toml --all-targets` | Lint Rust; resolve warnings instead of hiding them behind broad `allow` attributes. |
| `nsh package --target <target>` | Package into `.nsh/out/`; requires the target platform toolchain, and the placeholder application id must be replaced before release. |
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
| `App.tsx` | TSX entry point and app shell; keep its root location and `mount` wiring. |
| `App.test.tsx` | The only headless test at present, covering the TSX ↔ Rust counter path. |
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

- The test frameworks are `nsh/test` and Rust `cargo test`, not Jest, Vitest, or Playwright. Currently, the only test is the press smoke test in `App.test.tsx`; Rust has no `#[test]` tests. No coverage threshold or CI gate has been established.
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
