# Lyrel ↔ Paseo Desktop UI/UX Parity Alignment Plan (`plan.md`)

- **Goal:** Achieve microscopic, zero-discrepancy UI/UX parity across ALL Lyrel desktop pages, components, dialogs, settings, and global shell against `/Applications/Paseo.app` (`v0.23.1`) and `paseo/` source (`paseo/packages/app/src/`, `paseo/packages/desktop/src/`).
- **Team Reminder:** Align **every single area**, especially fine-grained detail elements (icons, copy, badges, border/radius/color tokens, line counts, alignment spines, cursors) and interactive behaviors (focus, shortcuts, 3x toggle stability, streaming stability, scroll anchoring, popup positioning).
- **Implementation Rule:** Implement natively in NSH `0.11.1` (`src/ui/**`, Tailwind semantic tokens, `nsh/base` wrappers, `lyrel-native`). Never copy React Native, Electron, or Node code from `paseo/`.

---

## 1. Environment Isolation, Launch & State Seeding

1. **Strict Isolation Invariants:**
   - `~/.paseo` MUST NEVER be touched, read, or modified.
   - Port `6767` MUST NEVER be bound, connected to, or interfered with.
   - Lyrel runs exclusively against `~/.lyrel` (`$LYREL_HOME`) and `127.0.0.1:6789` (and `127.0.0.1:0` with isolated `TestGitFixture` temp homes in headless `nsh test`).
   - **macOS URL-Scheme Collision Note:** `nsh.json` registers `"schemes": ["lyrel", "paseo"]`. Never trigger OS-level `paseo://` deep links while `/Applications/Paseo.app` is installed/running; verify deep links via `lyrel://` and router unit/headless tests.
2. **Verified `/Applications/Paseo.app` (`v0.23.1`) Isolated Launch:**
   - Set `PASEO_DISABLE_SINGLE_INSTANCE_LOCK=1` (`paseo/packages/desktop/src/main.ts:155,1130`) so Electron never collides with or quits into any user `~/.paseo` instance.
   - Note Paseo has **no** `--skip-onboarding` CLI flag; onboarding state lives in `@paseo:onboarding` inside `PASEO_ELECTRON_USER_DATA_DIR`, and `OnboardingHost` auto-skips once projects are seeded on the isolated host (`paseo/packages/app/src/onboarding/onboarding-host.tsx`, `completion-storage.ts`).
   - Pre-populate `$PASEO_HOME/config.json` (matching `paseo/packages/desktop/e2e/packaged-app-smoke.js:183-196`):
     ```json
     {
       "version": 1,
       "daemon": {
         "listen": "127.0.0.1:57943",
         "relay": { "enabled": false },
         "mcp": { "enabled": false, "injectIntoAgents": false }
       }
     }
     ```
   - Ensure the user's shell startup files do not export `PASEO_HOME` (since `login-shell-env.ts` reads shell rc env). Launch the binary directly (not bare `open -a`):
     ```bash
     PASEO_HOME="$(mktemp -d /tmp/paseo-ref-home-XXXXXX)"
     PASEO_ELECTRON_USER_DATA_DIR="$(mktemp -d /tmp/paseo-ref-userdata-XXXXXX)"
     # Write $PASEO_HOME/config.json above first
     PASEO_HOME="$PASEO_HOME" \
     PASEO_ELECTRON_USER_DATA_DIR="$PASEO_ELECTRON_USER_DATA_DIR" \
     PASEO_LISTEN="127.0.0.1:57943" \
     PASEO_DISABLE_SINGLE_INSTANCE_LOCK=1 \
     /Applications/Paseo.app/Contents/MacOS/Paseo
     ```
3. **Seeding & Switching States Under `~/.lyrel` & `127.0.0.1:6789` (and Paseo `127.0.0.1:57943`):**
   - **Built-in Deterministic `mock` Provider (`crates/lyrel-daemon/src/mock_providers.rs`, registered in `http_server.rs`):** Models `five-minute-stream`, `ten-second-stream`, `thirty-minute-stream`, `bursty-stream` (1,024 lines), `max-only-thinking-stream`, tool-call groups, subagents, tasks, `[plugin]` cards, `[heartbeat]`, permissions, questions, steer, rewind. Rebuild daemon binary with `cargo build -p lyrel-daemon` if needed.
   - **Four Reproducible Audit States (seeded via WS RPC / `lyrel-cli`):**
     - **State A (Empty / Onboarding):** Reset `lyrel.onboarding.state.v1` for onboarding, or `"skipped"` with 0 projects for empty Welcome/Sidebar.
     - **State B (Populated Workspaces & Code Panels):** Seed isolated git repos under `~/.lyrel/projects/parity-fixture-*` with directory + worktree workspaces, pinned/labeled/archived entries, uncommitted diff files, PR/MR metadata, scripts/schedules/workflows, and browser profiles.
     - **State C (Active Streaming & Rich Timeline):** Active `mock` turns (`ten-second-stream` / `thirty-minute-stream`), tool groups, subagents, task track, queue items, permission/question cards, context ring data.
     - **State D (Error & Conflict States):** Disconnected secondary host, invalid input errors, `stale_project_config` / editor stale-write conflict banner, `ERR_ACCESS_DENIED`.

---

## 2. Execution Phases & Non-Overlapping Slice Partition

### Phase 0 → Wave 0: `slice-1-foundation` (MUST Land First)
All parallel feature slices depend on `slice-1-foundation` landing and passing `nsh check && nsh build && nsh test` first.

- **Exclusive Lyrel Files:**
  - `theme.json`, `locales/en.yml`, `locales/zh-CN.yml`, `DESIGN.md`
  - `src/ui/**` *(explicitly including `src/ui/icons/assets/**`)*, `src/store/**`, `src/actions/**`, `src/router/**`, `src/pages/GalleryPage.tsx`
- **Paseo Reference:**
  - `paseo/packages/app/src/styles/**`, `components/ui/**`, `components/ui/stepped-slider.tsx`, `components/settings/**` (primitives & `list-and-item.tsx`), `actions/**`, `core-actions/**`, `stores/**`, `i18n/**`, `navigation/**`, `appearance/**`
- **Up-Front Deliverables Required Before Wave 1:**
  - 9 theme presets + OKLCH border/surface ladders + identity colors; full `src/ui/` controls + `SettingsListAndItem` (3-column list+detail primitives in `src/ui/settings/`) + `SteppedSlider` (in `src/ui/controls/`) + `TextViewDocument`/`TextViewInline` re-exports from `src/ui/chat/` (so `AgentTimeline.tsx` drops direct `nsh/base` imports); audit and bundle any missing Paseo Lucide icons into `src/ui/icons/Icon.tsx` & `src/ui/icons/assets/lucide/`; motion & density tokens; canonical `COMMAND_IDS`; `en.yml` ↔ `zh-CN.yml` 100% parity; `GalleryPage.tsx`.

---

### Phase 1 → Wave 1: Parallel Feature Slices (100% Disjoint File Ownership)

> **Shared-File, New-File & Prop-Freeze Rules:**
> 1. **Read-Only Shared Infrastructure:** `src/runtime/**`, `ext/lyrel-native/**`, `crates/**`, and desktop-excluded mobile files (`MobileShell.tsx`, `MobileInputAccessory.tsx`, `MobileSheetStack.tsx`, `mobile_shell.test.tsx`) are read-only to parallel feature slices.
> 2. **Serialized Post-Wave-0 Patch Rule:** Wave-1 Builders MUST NOT edit `theme.json`, `locales/*.yml`, `src/ui/**`, or `DESIGN.md` concurrently. Log draft Motion Inventory rows in `.scratch/paseo-parity/slice-<name>.md` and escalate any missing shared token, locale key, Lucide icon, or `src/ui/` variant to the orchestrator for serialized application + branch sync.
> 3. **New-File Rule:** Wave-1 slices may only create new files inside their owned directories or matching their explicitly assigned component domains inside `src/components/` / `src/pages/` with zero collisions.
> 4. **Cross-Slice Prop Freeze:** Exported props on cross-slice components remain frozen; any new props MUST be optional with defaults unless coordinated through the orchestrator.

#### 1. `slice-2-shell-sidebar`
- **Exclusive Lyrel Files:**
  - `App.tsx` *(must remain a thin shell: `mount`, `reopen` above `<Window>`, `Window` bounds/titleBar wiring, `RootShell`)*, `src/pages/ShellWindow.tsx`, `src/pages/J01Parity.test.tsx`
  - `src/components/AppShell.tsx`, `src/components/Sidebar.tsx`, `src/components/WelcomeScreen.tsx`, `src/components/NewWorkspaceScreen.tsx`, `src/components/ProjectEditSheet.tsx`, `src/components/WorkspaceArchiveFlow.tsx`, `src/components/WorkspaceLabelManagerModal.tsx`, `src/components/WorkspaceSwitcherHud.tsx`, `src/components/CommandCenter.tsx`, `src/components/command_center_*`, `src/components/KeyboardShortcutsDialog.tsx`, `src/components/shell_shortcuts.ts`, `src/components/directory_state.ts`, `src/components/shell.test.tsx`, `src/components/J02Parity.test.tsx`, `src/components/J03Parity.test.tsx`, `src/components/ImportSessionSheet*`
  - `src/composer/ProjectWorkspaceDialogs*` *(imported directly by path; MUST NOT edit `src/composer/index.ts`)*
  - `src/onboarding/**`
  - New files: `src/components/accounts/**` (`EditAccountSheet`, `HostAccountAvatar`), `src/components/WorkspaceHoverCard.tsx`, `src/components/WorkspaceSetupDialog.tsx`
- **Paseo Reference:** `desktop/src/window/**`, `desktop/src/features/menu.ts`, `app/src/components/sidebar/**`, `left-sidebar.tsx`, `welcome-screen/**`, `workspace-hover-card.tsx`, `workspace-setup-dialog.tsx`, `worktree-setup-callout-source.tsx`, `accounts/**` (`edit-account-sheet.tsx`, `host-account-avatar.tsx`), `screens/new-workspace/**`, `screens/new-workspace*.ts(x)`, `add-project-flow/**`, `project-edit-sheet.tsx`, `workspace/archive-undo/**`, `workspace-labels/**`, `workspace-switcher/**`, `command-center/**`, `keyboard-shortcuts-dialog.tsx`, `import-session-sheet*`, `onboarding/**`.

#### 2. `slice-3-workspace-timeline`
- **Exclusive Lyrel Files:**
  - `src/components/WorkspaceScreen.tsx`, `src/components/WorkspaceView.tsx`, `src/components/AgentSessionPane.tsx`, `src/components/AgentTimeline.tsx`, `src/components/AgentTimelineFixture.tsx`, `src/components/TimelineCards.tsx`, `src/components/timeline_utils*`, `src/components/PaneFindBar.tsx`, `src/components/PermissionGuidance*`, `src/components/BasicComposer.tsx`, `src/components/agent_timeline*.test.tsx`, `src/components/timeline_perf_trace.test.tsx`, `src/components/permission_guidance.test.tsx`, `src/components/audit_fixes.test.tsx`, `src/components/ui_parity_bugs.test.tsx`, `src/components/UiParityBugsFixture.tsx`, `src/components/J06Parity.test.tsx`
  - New files: `ArchivedAgent*`, `ParentAgent*`, `WorkspaceTabRenameModal.tsx`, `AttachmentLightbox.tsx` under `src/components/`
- **Paseo Reference:** `app/src/screens/workspace/**` (incl. `workspace-tab-rename-modal.tsx`), `screens/agent/**`, `agent-stream/**`, `timeline/**`, `tool-calls/**`, `archived-agents/**` (menu, launcher, `archived-agent-callout.tsx`), `subagents/parent/**` (`callout.tsx`, `pill.tsx`), `components/attachment-lightbox.tsx`, `message.tsx`, `markdown/**`, `user-message/**`, `indent-rail.tsx`, `turn-metrics.tsx`, `assistant-turn-footer-label.ts`, `assistant-fork-menu.tsx`, `rewind/**`, `question-form-card.tsx`, `pane-find/**`, `chat-rail/**`.

#### 3. `slice-4-composer-voice`
- **Exclusive Lyrel Files:**
  - `src/composer/**` *(EXCEPT `src/composer/ProjectWorkspaceDialogs*`; keeps `src/composer/index.ts` re-exports backwards-compatible)*
  - `src/voice/**`
- **Paseo Reference:** `app/src/composer/**`, `agent-controls/**`, `agent-commands/**`, `agent-profiles/**` (picker), `agent-skills/**` (`selection-sheet.tsx`, `legacy-migration.tsx`), `agent-queue/**`, `background-work/**`, `attachments/**`, `components/model-browser*`, `context-window-*`, `combined-model-selector.tsx`, `compact-attachments/**`, `dictation/**`, `voice/**`, `components/dictation-*`, `realtime-voice-overlay.tsx`, `volume-meter.tsx`.

#### 4. `slice-5-code-panels`
- **Exclusive Lyrel Files:**
  - `src/explorer/**`, `src/diff/**`, `src/editor/**`, `src/forge/**`, `src/git/**`
  - `src/components/TerminalPane*`, `src/components/terminal_pane_e2e.test.tsx`, `src/components/terminal_utils*`, `src/components/TerminalAccessoryBar.tsx`
  - `src/components/slice2_*`, `src/components/Slice2*`, `src/components/slice3_*`, `src/components/Slice3*`
- **Paseo Reference:** `app/src/file-explorer/**`, `file-pane/**`, `file-panels/**`, `components/file-explorer-pane.tsx`, `diff-viewer.tsx`, `diff-stat.tsx`, `branch-switcher.tsx`, `git/**`, `review/**`, `panels/**`, `terminal/**`, `components/terminal-*`, `desktop/src/features/editor-targets/**`.

#### 5. `slice-6-browser-automation`
- **Exclusive Lyrel Files:**
  - `src/browser/**`, `src/automation/**`
- **Paseo Reference:** `app/src/desktop/browser/**`, `components/viewport-window/**`, `components/zoomable-viewport/**`, `desktop/src/features/browser-*`, `app/src/schedules/**`, `components/schedules/**`, `screens/schedules-screen*`, `screens/workspace/scripts/**`.

#### 6. `slice-7-settings-about-usage`
- **Exclusive Lyrel Files:**
  - `src/pages/SettingsPage.tsx` *(must implement 3-column `triple` layout at `>=1280pt` matching `settings_projection.ts`)*, `src/pages/settings_projection*`
  - `src/components/HostSettingsSections.tsx`, `src/components/ProvidersSettingsSection.tsx`, `src/components/ProviderAuthenticationSection.tsx`, `src/components/provider_auth_projection*`
  - `src/about/**`, `src/notifications/**`, `src/usage/**`
  - New files: settings subpage modules under `src/pages/settings/` or `Settings*` / `ProjectSettings*` / `ProviderDetail*` / `AgentProfile*` / `ClientHost*` in `src/components/`
- **Paseo Reference:** `app/src/screens/settings/**` (`client-hosts-page.tsx`, `host-appearance-section.tsx`, `metadata-generation-page.tsx`, `open-location/open-location-section.tsx`, `files-section.tsx`, `editor-section.tsx`, `idle-runtime-cleanup-card.tsx`, `restart-recovery-card.tsx`, `terminal-profile-edit-modal.tsx`, `appearance/**`, `chat/**`, `general/**`, `sidebar/**`, `terminal/**`, `voice/**`), `screens/projects-screen.tsx`, `screens/project-settings-screen.tsx`, `app/settings/**`, `components/settings/**`, `provider-settings/internal/**` (`provider-list.tsx`, `provider-detail-page.tsx`, `add-provider-sheet.tsx`, `add-provider-action.tsx`), `agent-profiles/settings/**` (`agent-profiles-section.tsx`, `agent-profile-page.tsx`, `agent-profile-editor.tsx`), `desktop/components/` (`integrations-section.tsx`, `desktop-permissions-section.tsx`, `external-app-links-row.tsx`), `desktop/permissions/**`, `components/community-links.tsx`, `authentication/**`, `changelog/**`, `diagnostics/**`, `components/app-diagnostic-*`, `push-notifications/**`, `usage/**`.

#### 7. `slice-8-hosts-devices-mcp-plugins`
- **Exclusive Lyrel Files:**
  - `src/hosts/**`, `src/devices/**`, `src/mcp-server/**`, `src/plugins/**` *(consumes `slice-2` `HostAccountAvatar` read-only if referenced)*
- **Paseo Reference:** `app/src/hosts/**`, `components/hosts/**`, `devices/**`, `mcp-server/**`, `tunnels/provider-picker.tsx`, `plugins/**`, `app/plugins/**`, `html-frame/**`.

---

## 3. Four-Dimension Atomic Checklist Template (`.scratch/paseo-parity/slice-<name>.md`)

Every slice Builder MUST create `.scratch/paseo-parity/slice-<name>.md` before modifying code:

```markdown
# Slice Parity Checklist: <slice-name>

- **Paseo Reference Files:** <paths in paseo/packages/...>
- **Lyrel Owned Files:** <exclusive paths>

## 1. Element & Style Details
| ID | Region / Component | Paseo Spec (Icon, Copy EN/ZH, Badges, Radius/Border/Color Tokens, Typography, Alignment Spine) | Lyrel Status | Fix Notes |
| --- | --- | --- | --- | --- |

## 2. Static State Matrix
| Component / Surface | Default | Focus (Cursor/Ring) | Hover | Pressed | Disabled | Empty / Error | Expanded / Collapsed | Light & Dark |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |

## 3. Interaction Behavior Scripts
- [ ] **Script 1 (<name>):** Steps → Expected result (shortcuts, Enter/Escape, 3x consecutive toggle 0px layout shift, streaming stability, scroll anchor, popup placement)

## 4. Close-Up Detail Checkpoints
- [ ] **Close-Up 1 (<seam/region>):** What to verify at 1:1 inspection against `/Applications/Paseo.app`

## 5. Draft `DESIGN.md` Motion Inventory & Shared Escalations
- Draft Motion Inventory rows (State Change, Tool, Tokens, Reduced Motion) + any escalated Wave-0 token/locale/icon/UI requests.
```

---

## 4. Per-Slice Gate & Phase 3 Global Delivery

1. **Builder Pre-Audit Gate:**
   - All 4 checklist dimensions filled and verified against `paseo/` source.
   - Colocated `*.test.ts(x)` regression tests added for key interaction scripts.
   - `nsh check`, `nsh build`, and slice `nsh test` pass with 0 errors.
2. **Serial `cua-driver` GUI Audit Gate (0 FAIL Required):**
   - Single GUI Auditor runs `nsh run --target macos` (against `~/.lyrel` & `127.0.0.1:6789`) and isolated `/Applications/Paseo.app` (`127.0.0.1:57943`).
   - Captures side-by-side full-window & close-up screenshots in Light and Dark modes, runs every Script in Dimension 3, and audits every item in Dimensions 1–4.
   - Any single discrepancy (even 1px misalignment, clipped label, missing cursor/hover/shortcut, or layout jump on 3x toggle) → **FAIL** with evidence → Builder rework → re-audit until **0 FAIL**.
3. **Phase 3 Global Regression & Final Report:**
   - Merge all 0-FAIL slices; run full `nsh check`, `nsh build`, and full `nsh test`.
   - Deliver final visual comparison report with per-slice pass rates, Paseo vs. Lyrel screenshot comparisons, and any honest platform/upstream NSH limitations.
