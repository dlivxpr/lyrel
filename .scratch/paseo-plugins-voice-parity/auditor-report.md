# Phase 2 Independent Real-Window E2E Audit Report (`cua-driver`)

- **Audit Date**: 2027-01-01 (Pass 1 Initial + Pass 2 Re-Audit + **Pass 3 Final Verification**)
- **Environment**: Windows (Session 3, interactive desktop), Lyrel `0.1.0` (`nsh run --target windows` + `sidecar/windows/lyrel-daemon.exe` on `127.0.0.1:6789` + `~/.lyrel`)
- **Isolation Check**: `~/.paseo` and port `6767` were **never touched or queried**. `~/.lyrel` was snapshotted before each pass and cleanly restored afterwards; all Lyrel/Cua processes spawned during the audit were stopped; all **43** PNG screenshots under `screenshots/` are preserved.
- **Final Overall Verdict (Pass 3)**: **PASS (0 FAIL)**

---

## Final Verification Matrix (Pass 1 → Pass 2 → Pass 3)

| Target | Pass 1 | Pass 2 | Pass 3 (Final) | Evidence |
| --- | --- | --- | --- | --- |
| **FAIL 1.1** (`plugins-settings-enabled-switch` stuck `enabled=false`) | FAIL | **PASS** | **PASS** | Pass 2 (`s00000009`..`s0000000c`) & Pass 3 (`s0000000f`): toggled ON -> confirmed trust dialog -> `selected=true` with switch interactive, clean toggle round-trip. |
| **FAIL 1.2 / 1.2b** (`重载` / Reload on `git-status` & `host-monitor` while running) | FAIL (`os error 3`) | FAIL (`os error 5`) | **PASS (FIXED)** | Pass 3 (`r3-01-git-status-reload-success.png`, `r3-02-host-monitor-reload-success.png`, `r3-03-reload-logs.png`): instance-scoped shadow executables spawned under `~/.lyrel/plugins/.run/git-status/{1->3}/git-status.exe` and `~/.lyrel/plugins/.run/host-monitor/{2->4}/host-monitor.exe`. Both `cargo build --release` reloads completed with zero `os error 5`, remained `运行中`, logged `plugin reloaded atomically to v0.1.0` (e.g. `host-monitor` PID `17200` -> `33784`), and kept zero duplicate UI entries. |
| **FAIL 2.1** (Real Git Workspace `cwd` overridden to `~/.lyrel`) | FAIL | **PASS** | **PASS** | Pass 2 (`r2-05-git-status-real-repo.png`) & Pass 3 (`s00000035`): in real git workspace `TEMP/你好呀`, `Git Status` inspected `cwd: C:\Users\dlivx\Documents\TEMP` (`isRepo: true`, `branch: main`, `upstream: origin/main`, `ahead: 1`, `dirty: true`, `dirtyCount: 3`, `changedFiles: books/, data/, nj_2026_12.xlsx`, `summary: main · 3 dirty · +1/-0 · 1 worktree(s)`). |
| **FAIL 2.2** (`/git-status` slash command missing in Agent Composer) | FAIL | **PASS** | **PASS** | Pass 2 (`r2-04-slash-command-git-status.png`) & Pass 3 (`s00000034:1` -> `s00000035`): typing `/git-status` surfaced `[id=slash-item-0]` `/git-status [cwd]` and invoking it opened/updated the `Git Status` workspace panel cleanly after Reload. |
| **Polish 1** (`PluginDeclarativeViews.tsx:216` effect-signal warning) | WARN | **PASS** | **PASS** | Pass 2 (`task-369.log`) & Pass 3 (`task-486.log`): **0** `PluginDeclarativeViews.tsx` reactive warnings. |
| **Polish 2** (`Host Monitor` `topProcesses` formatting) | Cosmetic | **PASS** | **PASS** | Pass 2 (`r2-03-host-monitor-screen.png`) & Pass 3 (`s00000026` on reloaded PID `33784`): cleanly numbered summary lines (`1. memoryMb: 755.7 · name: language_server · pid: 35180`, etc.). |
| **Polish 3** (`DictationControl` clean error unwrapping) | Cosmetic | **PASS** | **PASS** | Pass 2 (`r2-06-dictation-clean-error.png`): `[id=dictation-error-guidance]` renders clean unwrapped `no default input device found` instead of raw JSON. |
| **Scenario 3** (Voice & Dictation full flow + `--target windows`) | PASS | **PASS** | **PASS** | `Settings > Voice`, `SpeechProviderSheet`, real-window `DictationControl` OS device check, `--target windows` (`9/9` supported desktop tests), and headless `nsh test src/voice/composer_dictation_e2e.test.tsx` (`13/13`). |

---

## Final Scenario Breakdown (Pass 3)

| Scenario | Verdict | Verified Details |
| --- | --- | --- |
| **Scenario 1 — Plugin Full Lifecycle** | **PASS** | Trust gate (`plugins-settings-enabled-switch`), Local Directory inspect & install (`host-monitor` + `git-status`), enable trust prompts, live `重载` (Reload) on BOTH running plugins via `.run/<plugin_id>/<instance_id>/` shadow executables (`git-status` `1 -> 3`, `host-monitor` `2 -> 4`, `plugin reloaded atomically to v0.1.0`), redacted Logs drawer (`r3-03-reload-logs.png`), disable & uninstall cleanup (`.lyrel/plugins/` reduced solely to `registry.json` 41 bytes with `.run/` completely deleted; Sidebar footer, Settings nav item, Composer pill, and Workspace badges all removed with zero UI residue; an already-open workspace plugin tab safely displays the non-crashing `"插件面板不可用"` fallback card as shown in `r3-04-removed-zero-residue.png`). |
| **Scenario 2 — Plugin UI Contribution Points** | **PASS** | Verified both before and after live Reload: `host-monitor` Sidebar footer live metrics, `host-monitor — Lyrel` Screen (`pid: 33784` after reload) with formatted `topProcesses`, single `Host Monitor` Settings screen entry, and `git-status` Composer pill, Workspace row badge, `/git-status` slash command in active Agent Composer, real git repo `cwd` inspection (`isRepo: true`), error boundaries, Light & Dark themes, and zero `PluginDeclarativeViews` warnings. |
| **Scenario 3 — Voice & Dictation Interaction** | **PASS** | Verified `Settings > Voice` (`Mute audio while dictating`, Dictation toggle), `SpeechProviderSheet` (OpenAI-compatible URL without API key + honest local model missing guidance), real-window `DictationControl` OS device check (`no default input device found` cleanly unwrapped), plus `nsh test --target windows` (`9/9` desktop tests) and `nsh test src/voice/composer_dictation_e2e.test.tsx` (`13/13`). |

---

## Paseo Parity Comparison (Read-Only Source + Live-Behavior Audit)

Because `~/.paseo` and port `6767` are strictly isolated and untouched (no Paseo daemon running on `6767`), Paseo parity was verified against the in-repo Paseo reference (`paseo/docs/plugins.md` and `paseo/packages/app/e2e/browser/`):

- **Plugin Management & Trust (`paseo/packages/app/e2e/browser/plugin-management-and-hosts.spec.ts`, `plugin-directory.spec.ts`)**: Matches Paseo's host-scoped trust switch (`pluginsEnabled`), per-plugin enable/reload/logs/inspect/settings/remove lifecycle, local directory & Git install flows, and registry browse tab.
- **Plugin Contribution Surfaces (`plugin-composer-and-chat.spec.ts`, `plugin-workspace-surfaces.spec.ts`, `plugin-themes-and-modals.spec.ts`, `builtin-plugin-settings.spec.ts`)**: Matches Paseo's sidebar footer (`host-monitor`), standalone plugin screen & Settings sub-page, workspace row badge, composer pill + popover actions, workspace/explorer side-pane panels, slash commands (`/git-status`), Command Center filtering, and Light/Dark theming. Note: Lyrel executes plugins as native Rust binaries via JSON-RPC over stdio with Windows shadow `.run/<id>/<instance>/` isolation so hot-reload replaces running binaries atomically without `os error 5`.
- **Voice & Dictation (`voice-settings.spec.ts`, `dictation-decoupling.spec.ts`, `dictation-empty-result.spec.ts`, `dictation-save-recording.spec.ts`)**: Matches Paseo's `Settings > Voice` toggles, `SpeechProviderSheet` (OpenAI-compatible + local model options), live OS microphone permission/device error reporting (never faking microphone access), smart-cursor insertion, and cancel/discard/retry flows.

---

## Captured Screenshots (`c:\Users\dlivx\Documents\nsh\lyrel\.scratch\paseo-plugins-voice-parity\screenshots\`)

### Pass 3 Final Reload & Cleanup Screenshots
- `r3-00-check.png` — Initial unconnected pre-check frame before starting local daemon
- `r3-01-git-status-reload-success.png` — `Settings > Plugins` after live `重载` of running `git-status` (shadow instance `1 -> 3`, status `运行中`, zero `os error 5`)
- `r3-02-host-monitor-reload-success.png` — `Settings > Plugins` after live `重载` of running `host-monitor` (shadow instance `2 -> 4`, status `运行中`, zero duplicate sidebar/UI entries)
- `r3-03-reload-logs.png` — Redacted `插件日志 — host-monitor` drawer showing `host-monitor ready {"pid":17200}` -> `host-monitor ready {"pid":33784}` -> `plugin reloaded atomically to v0.1.0`
- `r3-04-removed-zero-residue.png` — Main shell after disabling & removing both plugins (zero Sidebar footer, zero Composer pill, zero Settings nav, graceful `"插件面板不可用"` fallback on previously-open panel tab)

### Pass 2 & Pass 1 Screenshots (Preserved — 43 PNGs Total)
- `r2-01-git-status-reload.png` .. `r2-06-dictation-clean-error.png` (Pass 2 verification of `FAIL 1.1`, `FAIL 2.1`, `FAIL 2.2`, `Polish 1-3`)
- `01-initial.png` .. `31-plugins-removed-zero-residue.png` (Pass 1 full lifecycle, Light/Dark themes, Voice & Dictation, Error Boundary, Relaunch Persistence)
