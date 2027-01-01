# Slice A Atomic Checklist: Plugin Runtime & SDK (`builder-a`)

> Isolation: `~/.lyrel` and port `6789` only (never `~/.paseo` or port `6767`).
> Testing: Rust `#[test]` (`cargo test`) and headless TSX (`nsh test`), zero `cua-driver` / foreground popups, zero `eval` / `new Function`.

## 1. Paseo vs Lyrel Audit Summary (Slice A Scope)

| Area | Paseo Reference (`paseo/packages/*`) | Lyrel Current State | Slice A Action |
| --- | --- | --- | --- |
| Daemon catalog contributions | `plugin.catalog.get` delivers compiled client bundle for live UI registration | `PluginRuntimeService::catalog()` only emits inline `manifest.client.contributions`; ignores `manifest.client.contributions_path` | Resolve & validate `<install_dir>/<contributions_path>` (containment, `<= 512 KiB`, valid JSON) and populate `PluginCatalogEntry.client_contributions` |
| Local directory build & Windows `.exe` | Builds local plugins and starts server cleanly | `validate_plugin_root_entries` & `resolve_contained_plugin_path` require exact `server` match on disk even before `build` runs and lack Windows `.exe` fallback | Allow Windows `.exe` fallback in contained server/build binary resolution; defer missing `server` file error when pure argv `build` is declared and run `build` on `enable_plugin` if binary absent |
| SDK `AgentTool` loopback & runtime | Server SDK exposes `AgentTool` registration and invocation | `AgentToolDescriptor` & `invoke_agent_tool` exist in `lyrel-plugin-sdk`, but `loopback_protocol.rs` lacks `AgentTool` registration/invocation/error coverage | Add `AgentTool` registration, `__lyrel.agent_tool.*` invocation, and error loopback tests in `crates/lyrel-plugin-sdk/tests/loopback_protocol.rs` |
| Zero-`eval` Client Loader | `evaluatePluginSource` (`new Function` + error boundary) | `extensions_runtime.ts` only handles build-time `nsh/extensions` and `activateInProcessPlugin`; no declarative `clientContributionsJson` loader | Create `src/plugins/client_loader.ts` (512 KiB cap, prototype-pollution guard, `PluginBundleCache` SHA-256 verification, declarative registration for all UI slots, `PluginErrorCard` + redacted error boundary) |
| Host Catalog Sync | `startPluginCatalogSync` / `syncPluginCatalog` dynamically loads, atomically reloads, and cleanly removes host plugins | `ShellWindow.tsx` never syncs Daemon `getPluginCatalog` / `listPlugins` | Create `src/plugins/host_sync.ts` (`startPluginHostSync`, `refreshPluginHostSync`, multi-host tracking, atomic reload without subscription/slot leaks, zero-residue cleanup on disable/remove/disconnect) |
| Shell & Settings UI wiring | `PluginsScreen` + Settings refresh catalog immediately and support local dev examples | `ShellWindow.tsx` only calls `activateSignedExtensions()`; `PluginsSettingsSection.tsx` / `PluginsGalleryScreen.tsx` do not trigger host sync or offer example quick-fill | Wire `startPluginHostSync` in `ShellWindow.tsx`; call `refreshPluginHostSync` after mutations in `PluginsSettingsSection.tsx` & `PluginsGalleryScreen.tsx`; add quick-fill buttons for `plugin-examples/host-monitor` & `plugin-examples/git-status` |

---

## 2. Atomic Checklist & Verification Status

### A1. Daemon Catalog, Build, Lifecycle & Crash Isolation
- [x] **A1.1** **PASS** — `PluginRuntimeService::catalog()` (`crates/lyrel-daemon/src/plugins/mod.rs`): emits `manifest.client.contributions` if present, else safely resolves `<install_dir>/<contributions_path>` with symlink/traversal containment, `<= 512 KiB` limit, and JSON validation.
- [x] **A1.2** **PASS** — Windows `.exe` & pure argv `build` resolution (`crates/lyrel-daemon/src/plugins/{mod.rs,process.rs,sources.rs}`): resolves `<server>.exe` on Windows when cross-platform `server` omits `.exe`; allows unbuilt directory inspect/install when `manifest.build` is declared; runs pure argv `build` on `enable_plugin` if `server` binary is not built yet; includes `contributions` / `contributions_path` in `client_bundle_changed`.
- [x] **A1.3** **PASS** — Verified `PluginRuntimeService` crash isolation (`required: false` vs `required: true` fail-closed), RPC/subscription cleanup on stop & atomic reload, and `plugin-data/<pluginId>` preservation on `remove_plugin`.
- [x] **A1.4** **PASS** — Added Rust tests in `crates/lyrel-daemon/tests/slice8_plugin_runtime_e2e.rs` (11/11 passed) & `slice8_plugin_rpc_e2e.rs` (6/6 passed), plus `slice8_plugin_sources_registry_e2e.rs` (6/6), `slice8_plugin_hooks_e2e.rs` (3/3), `slice8_plugin_providers_worktree_tunnels_e2e.rs` (4/4), `slice8_plugin_auth_access_usage_e2e.rs` (3/3).

### A2. `lyrel-plugin-sdk` Verification
- [x] **A2.1** **PASS** — Added `AgentTool` registration (`agent_tools`), `is_valid_agent_tool_name`, `__lyrel.agent_tool.<name>` invocation, and `tool_not_found` loopback test in `crates/lyrel-plugin-sdk/tests/loopback_protocol.rs`.
- [x] **A2.2** **PASS** — `cargo test -p lyrel-plugin-sdk --all-targets`: 4/4 passed; all examples (`hello_plugin`, `hook_plugin`, `provider_plugin`) compiled cleanly.

### A3. Zero-`eval` Client Loader (`src/plugins/client_loader.ts`)
- [x] **A3.1** **PASS** — Safe JSON parsing (`<= 512 KiB`, prototype-pollution rejection for `__proto__`/`constructor`/`prototype`, strict zero `eval` / `new Function`).
- [x] **A3.2** **PASS** — `PluginBundleCache` SHA-256 verification when `clientBundle.sha256` is present (`getBase64` / `putBase64` rejecting `bundle_sha256_mismatch`).
- [x] **A3.3** **PASS** — Registers all declarative client contributions via `createPluginClientApi(pluginId)`: `themes` (synced to `src/ui/themes.ts` catalog), `i18n`, `screens`, `settingsScreens`, `sidebarHeaderItems`, `sidebarFooterItems`, `sidebarViews`, `sidebarItems`, `workspaceRowBadges`, `panels` (`HtmlFrame` / `DeclarativeSchemaForm` / RPC-backed data cards), `workspaceHeaderButtons`, `composerHeaderButtons`, `composerPills`, `composerPillItems`, `composerItems`, `chatFooterItems`, `commands`, `actions`, `keybindings`, `slashCommands`, `markdownMatchers`, `newWorkspaceItems`, `attachmentSources`, `timelineRenderers`, `timelineTransformers`, `codeBlockRenderers`.
- [x] **A3.4** **PASS** — Fault-isolated render/callback/RPC boundaries rendering `PluginErrorCard` + redacted logs (`safePluginErrorText`), tracking RPC subscriptions via `registerPluginCleanup` for deterministic teardown.

### A4. Host Sync & UI Wiring (`src/plugins/host_sync.ts`, `ShellWindow.tsx`, `src/plugins/ui/*`)
- [x] **A4.1** **PASS** — Implemented `startPluginHostSync` & `refreshPluginHostSync` syncing `hostsMirror()` connected hosts (`getPluginCatalog` + `listPlugins`), respecting `pluginsEnabled`, supporting multi-host ownership (`setPluginHosts`), atomically reloading changed versions/bundles/contributions without leaking subscriptions/slots, and calling `deactivatePlugin` + RPC unsubscribe on disable/remove/disconnect.
- [x] **A4.2** **PASS** — Wired `startPluginHostSync` lifecycle into `src/pages/ShellWindow.tsx` (`RootShell` + `cleanup`).
- [x] **A4.3** **PASS** — Triggered `refreshPluginHostSync` after plugin mutations in `PluginsSettingsSection.tsx` and `PluginsGalleryScreen.tsx`.
- [x] **A4.4** **PASS** — Added quick-fill local directory buttons (`plugin-examples/host-monitor`, `plugin-examples/git-status`) in `PluginsSettingsSection.tsx`.

### A5. TSX Tests & Final Verification
- [x] **A5.1** **PASS** — `nsh test src/plugins/plugin_runtime.test.tsx`: 12/12 passed (including `client_loader.ts`, `host_sync.ts`, active workspace `cwd` forwarding, and `requestOpenPluginPanel` queue).
- [x] **A5.2** **PASS** — `nsh test src/plugins/ui/plugins_ui.test.tsx`: 9/9 passed (including quick-fill + local directory inspect/install + standard JSON Schema `settingsSchema` parsing & inline form rendering for `host-monitor`).
- [x] **A5.3** **PASS** — `nsh check`: `✓ Checked lyrel-native`, `✓ No type errors in .` (0 errors repo-wide).

### A6. Gate 2 Repair Wave
- [x] **A6.1** **PASS** — Added `PluginPanelOpenRequest`, `requestOpenPluginPanel`, `pendingPluginPanelOpenRequest`, and `clearPluginPanelOpenRequest` to `src/plugins/host_sync.ts` and wired `onOpenPanel` in `src/pages/ShellWindow.tsx`.
- [x] **A6.2** **PASS** — Extended `parseDeclarativeSchemaJson` in `src/plugins/ui/plugin_ui_client.ts` to convert standard JSON Schema (`type: "object"`, `properties`, `required`, `boolean`/`number`/`integer`/`string`/`enum`, `minimum`/`maximum`, `title`, `default`, default `"apply"` action) so `PluginsSettingsSection` and `PluginsGalleryScreen` render `host-monitor`'s inline Settings form cleanly.
- [x] **A6.3** **PASS** — Updated `src/plugins/client_loader.ts` to resolve and forward the active workspace `cwd` from `useLyrel()` on `composerPills`, `composerPillItems`, `composerHeaderButtons`, `composerItems`, `commands`, `actions`, `slashCommands`, and `panels` RPC invocations.

### A7. Phase 2 Audit Repair Wave
- [x] **A7.1** **PASS** — Fixed `hostSeq` race locking `plugins-settings-enabled-switch` & row buttons in `src/plugins/ui/PluginsSettingsSection.tsx` (replaced `capturedSeq === hostSeq` around `await refreshAll()` with dedicated `trustOpSeq`/`rowOpSeq` + `capturedHostKey === resolvedHostKey()`), and hardened `handleEnablePlugins` in `src/plugins/ui/PluginsGalleryScreen.tsx` to lock `trustBusy` before `AlertDialog.show` and guard with `trustOpSeq`.
- [x] **A7.2** **PASS** — Fixed copied local Cargo plugin `reload_plugin` (`crates/lyrel-daemon/src/plugins/sources.rs`): `install_directory` now rewrites broken relative Cargo `path = "..."` dependencies in `<dest>/Cargo.toml` ONLY to canonical forward-slash absolute paths (with Windows `\\?\` prefix stripped) resolved against canonical `source_dir`, while leaving `source_dir/Cargo.toml` untouched and copying `Cargo.lock` (`cargo test -p lyrel-daemon --test slice8_plugin_runtime_e2e` 12/12 passed, including `install_directory_rewrites_parent_cargo_path_deps_for_offline_reload`).
- [x] **A7.3** **PASS** — Added `publishPluginActiveWorkspaceId` / `activePluginWorkspaceId` in `src/plugins/frozen_state.ts` (reset in `resetPluginStateSources()`), updated `resolveActiveWorkspaceCwd` in `src/plugins/client_loader.ts` to prioritize `activePluginWorkspaceId()`, and updated panel `DeclarativeSurfaceView` `contextData` to prefer `ctx.params.args` / `ctx.params.cwd` over `resolveActiveWorkspaceCwd({ hostId: ctx.hostId })`.
- [x] **A7.4** **PASS** — Polish in `src/plugins/ui/PluginDeclarativeViews.tsx`: deferred `loadData()` inside `effect(...)` via `queueMicrotask` to eliminate synchronous signal writes inside `effect()`, and formatted array-of-object metric fields (`topProcesses`, etc.) cleanly instead of raw JSON strings.

### A8. Phase 2 Re-Audit Repair (`FAIL 1.2b` — Windows `.exe` Shadow Copy)
- [x] **A8.1** **PASS** — On Windows (`#[cfg(windows)]`), `spawn_plugin_process` (`crates/lyrel-daemon/src/plugins/process.rs`) copies `.exe` and sibling `*.dll` files to instance-scoped `$LYREL_HOME/plugins/.run/<plugin_id>/<instance_id>/<exe_name>` (`ensure_private_dir`), spawns and registers the shadow executable in `ManagedProcessLedger` while keeping `current_dir(req.install_dir)` unchanged, cleans up the shadow dir on spawn/handshake failure and process exit, and prunes stale `.run/` entries on `PluginRuntimeService::new` and `remove_plugin` (`crates/lyrel-daemon/src/plugins/mod.rs`).
- [x] **A8.2** **PASS** — Added `reload_running_compiled_cargo_plugin_avoids_windows_exe_lock_and_cleans_shadow_dir` in `crates/lyrel-daemon/tests/slice8_plugin_runtime_e2e.rs` (13/13 passed) and verified `cargo clippy --workspace --all-targets -- -D warnings` clean.
