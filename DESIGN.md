# Lyrel Design System (`DESIGN.md`)

Normative visual language, semantic tokens, platform density, motion tokens, `src/ui/` control contract, icon/i18n rules, and per-screen Motion Inventory for Lyrel on NSH `0.11.0`. Every feature screen must follow these standards and pass the NSH Design Guides Finishing Checklist and Accessibility Checklist in light and dark modes before completion.

## 1. Visual Language & Platform Materials

- **Aesthetic**: Native, quiet, and precise. Content, hierarchy, and state clarity lead; decoration stays restrained.
- **Typography**: System UI font for interface copy (no decorative uppercase or loose letter-spacing on CJK text); monospace for code, identifiers, shortcuts, and aligned numeric data (`tabular-nums`). Base body text scales with `fontScale()` / Dynamic Type; never clip controls with rigid fixed heights (`min-h-*` over fixed `h-*`).
- **Desktop Title Bar**: Custom themed title bar (`titleBar: { style: "hidden" }` + `TitleBar` / `titleBar()` safe insets for macOS traffic lights and Windows/Linux window controls; `.window_drag(true)` on background, `.window_drag(false)` on interactive controls).
- **Materials & Surfaces**:
  - macOS / iOS 26+: Liquid Glass (`glassEffect`) selectively for floating surfaces over content, with `backdropFilter: "blur(20px)"` fallback.
  - Windows 11: Main window `backdrop: "window"` (Windows 11 Mica in NSH `0.11.0`) declared in `nsh.json` `"window"` (applied from frame 1); popovers/menus use Acrylic (`popupWindows`).
  - Linux & Web: Solid semantic token surfaces; frosted `backdropFilter` only where supported.
  - Borderless scroll edges use `fadingEdgeLength={12}` (never `maskImage`).

## 2. Semantic Theme Tokens (`nsh.json` `"theme"`)

All theme colors in `src/` and `ext/lyrel-native` must come from semantic tokens (`bg-*`, `text-*`, `token()`, `theme()`). Raw hex, RGBA/HSLA, and palette classes are forbidden outside theme definitions. Future plugin themes override this same token schema via `setTheme()`.

| Group | Tokens |
| --- | --- |
| **Core NSH Surfaces & Text (32 built-in)** | `background`, `foreground`, `card`, `card-foreground`, `popover`, `popover-foreground`, `primary`, `primary-foreground`, `secondary`, `secondary-foreground`, `muted`, `muted-foreground`, `accent`, `accent-foreground`, `destructive`, `border`, `input`, `ring`, `radius`, `chart-1`..`chart-5`, `sidebar`, `sidebar-foreground`, `sidebar-primary`, `sidebar-primary-foreground`, `sidebar-accent`, `sidebar-accent-foreground`, `sidebar-border`, `sidebar-ring` |
| **Lyrel ADE Status Roles** | `success`, `success-foreground`, `warning`, `warning-foreground`, `info`, `info-foreground` |
| **Diff & Code Review Roles** | `diff-add`, `diff-add-foreground`, `diff-remove`, `diff-remove-foreground` |
| **Agent Mode Safety Tiers** | `mode-planning`, `mode-moderate`, `mode-dangerous` |

## 3. Target Platform Families & Density

Phase 1 targets two graphic interaction families (CLI handles terminal workflows separately; NSH TUI is not a Phase 1 target):

| Dimension | Desktop & Desktop Web | Mobile (iOS, Android, Mac Catalyst, Mobile Web) |
| --- | --- | --- |
| **Primary input** | Pointer + keyboard first; visible focus rings; full Tab / Arrow / Enter / Space / Escape | Touch first; system back gesture & `BackHandler`; `Haptics` on key state shifts |
| **Control sizing** | Compact pointer (`24` / `28` / `32pt` buttons; `14`–`16pt` icons; `28`–`36pt` rows) | Touch targets `>= 44×44pt` (iOS) / `>= 48×48dp` (Android); body `>= 16pt`; `min-h-11` rows |
| **Secondary actions** | `isHovered \|\| revealsWithoutHover`; never hover-only for critical commands (always paired with keyboard + `ContextMenu`/`Menu`) | No hover or tooltips; visible actions, `Sheet`, or long-press `ContextMenu` with visible alternative |
| **Overlays & navigation** | `DockArea`, `ResizablePanelGroup`, anchored `Popover`/`Menu`, centered `Dialog` | `SplitView`/3-panel gestures, `NavStack`, modal bottom `Sheet` (`Select presentation="auto"`) |

## 4. Motion Tokens (`src/ui/motion.ts`)

Every state change uses native NSH motion primitives (transitions, springs, `LayoutAnimation`, `AnimatedValue`/`AnimatedRef`, `Shader`) — never JS timer frame loops.

| Token | Value | Usage | Reduced Motion Fallback |
| --- | --- | --- | --- |
| `duration.instant` | `0ms` | Immediate state ticks | `0ms` |
| `duration.fast` | `120ms` | Hover washes, focus ring, press feedback, tooltip fade | `0ms` or opacity-only |
| `duration.normal` | `200ms` | Popover/menu enter-exit, tab indicator, disclosure expand | Opacity fade (`120ms`) |
| `duration.slow` | `320ms` | Sheet/dialog transitions, layout split reveals | Opacity fade (`150ms`) |
| `scale.pressed` | `0.97` | Active button/pill press scale | `1.0` (color/opacity only) |
| `offset.popup` | `4pt` | Popover/menu entrance travel from trigger | `0pt` (opacity only) |
| `spring.snappy` | Tight critically-damped spring | Tab indicator (`spring_move`), toggle thumb, sheet detents | Instant snap / short fade |

## 5. `src/ui/` Layer Contract

1. **Strict boundary**: `src/pages/` and feature components compose exclusively from `src/ui/` + layout primitives (`View`, `Text`, `Scroll`, `List`). Direct imports of controls from `nsh/base` or ad-hoc color/radius/font overrides in feature code are forbidden.
2. **1:1 `nsh/base` wrapping**: Every `src/ui/` control wraps its semantic `nsh/base` counterpart and styles all visible parts (`Button`, `IconButton`, `Input`, `Textarea`, `Field`, `Select`, `Combobox`, `Checkbox`, `Switch`, `RadioGroup`, `ToggleGroup`, `Tabs`, `Menu`, `ContextMenu`, `Submenu`, `Popover`, `HoverCard`, `Tooltip`, `Dialog`, `AlertDialog`, `Sheet`, `Collapsible`, `Accordion`, `Toast`, `Badge`, `StatusPill`, `Avatar`, `Surface`, `ListItem`, `Separator`, `Empty`, `Skeleton`, `Spinner`, `DataTable`, `Tree`, `Command`, `ShortcutInput`).
3. **One-way dependencies**: `src/ui/` must never import from `src/pages/` or `src/store/`.
4. **Verification gallery**: Maintain a `src/ui/` Gallery debug view rendering every control across all variants, sizes, and states in both light and dark modes for visual inspection.

## 6. Icons & Internationalization

- **UI Icons (`src/ui/Icon`)**: Single SVG family (**Lucide**), imported as static `.svg` assets and tinted with semantic tokens inside centered fixed slots. Text glyphs (`▾ ✕ ✓ ☰`) and emoji are forbidden as GUI icons.
- **File Icons (`src/ui/FileIcon`)**: Build-time pre-desaturated and sanitized `material-icon-theme` static SVG asset map (zero runtime XML parsing, `wasm32`-clean).
- **Provider Icons (`src/ui/ProviderIcon`)**: Built-in provider/usage SVGs bundled statically; untrusted remote/plugin SVGs validated and sanitized in `ext/lyrel-native` (rejecting `<script>`, event handlers, and external references, matching `findSvgIconProblem`) with safe generic fallback.
- **i18n (`nsh/i18n`)**: `locales/en.yml` and `locales/zh-CN.yml` kept in 100% parity (compile-time checked via `.nsh/types/nsh/translations.d.ts`). All UI copy must use the canonical domain terms in [GLOSSARY.md](./GLOSSARY.md). Forms use `Field` with explicit pending/duplicate-submit/inline-error gating.

## 7. Motion Inventory (Per-Screen Registry)

> Rule: Add every screen's state-change rows here **before** writing that screen's code, then verify each row in the running app (light & dark, normal & reduced motion).

| Screen / Surface | State Change | NSH Motion Tool | Token(s) | Reduced Motion | Verified |
| --- | --- | --- | --- | --- | --- |
| `src/ui/` Core Controls | Hover / press / focus / popup enter-exit / tab indicator / switch thumb | CSS transitions + `spring_move` + `popupStartingClass`/`popupEndingClass` | `duration.fast`, `duration.normal`, `scale.pressed`, `offset.popup`, `spring.snappy` | Opacity-only / instant | Verified on Windows 11 (2026-12-26; Light/Dark × Normal/Reduced Motion via live nsh run --target windows; macOS/Linux/iOS/Android/Web browser visual runs untested) |
| Cross-Platform Shell (`DockArea` / Sidebar) | Dock collapse/expand, split resize, tab active indicator, panel drag preview | `DockArea` native layout + `Tabs` `spring_move` + `LayoutAnimation` | `duration.normal`, `spring.snappy` | Instant / opacity-only | Verified on Windows 11 (2026-12-26; Light/Dark × Normal/Reduced Motion via live nsh test --target windows; TitleBar safe-area inset fix verified; macOS/Linux/iOS/Android/Web browser visual runs untested) |
| Mobile Shell (3-Panel & Global `Sheet`) | 3-panel swipe settle, `Sheet` detent snap, backdrop dim, `NavStack` push/pop | `AnimatedValue` spring + `Sheet` native detents + `NavStack` system transition | `duration.slow`, `spring.snappy` | Opacity fade (`150ms`) | Headless ios/android behavior verified (2026-12-26); live iOS/Android/macOS/Linux/Web visual runs untested |
| Command Center & Menus | `Command` dialog enter/exit, highlight move, `ContextMenu` / `Submenu` cascade | `popupStartingClass`/`popupEndingClass` + transitions | `duration.fast`, `offset.popup` | Opacity-only (`120ms`) | Verified on Windows 11 (2026-12-26; Light/Dark × Normal/Reduced Motion via live nsh test --target windows; Dialog `m-auto` centering & Escape focus return verified; macOS/Linux/iOS/Android/Web browser visual runs untested) |
| Agent Timeline (Streaming & Indicators) | Active turn loader, status ring, tool-call shimmer, streaming caret | Native `AnimatedValue` / `AnimatedRef` / `Motion` / `Shader` (zero JS timer loops) | `duration.fast`, `duration.normal` | Static semantic badge / soft opacity pulse | Verified on Windows 11 (2026-12-26; Light/Dark × Normal/Reduced Motion via live nsh test --target windows; macOS/Linux/iOS/Android/Web browser visual runs untested) |
| Agent Timeline (Disclosure & Turn Actions) | Tool-call group expand/collapse with scroll anchor hold, turn footer hover card / sheet | `LayoutAnimation` + `measureScrollPosition()` anchor correction + `popupStartingClass` | `duration.normal`, `offset.popup` | Instant expand + anchor hold | Verified on Windows 11 (2026-12-26; Light/Dark × Normal/Reduced Motion via live nsh test --target windows; macOS/Linux/iOS/Android/Web browser visual runs untested) |
| Composer (`RichEditor` / Popups / Tracks) | `@`/`/` suggestion popover, attachment chip add/remove, Queue/Subagents/Tasks track expand & Heartbeat pill | `popupStartingClass`/`popupEndingClass` + `LayoutAnimation` + transitions | `duration.fast`, `duration.normal`, `offset.popup` | Opacity-only / instant | Verified on Windows 11 (2026-12-26; Light/Dark × Normal/Reduced Motion via live nsh test --target windows; Button reactive-child contrast fix verified; macOS/Linux/iOS/Android/Web browser visual runs untested) |
| Explorer / Diff / Editor / Forge Panels | `Tree` reveal expand/collapse, `DiffView` hunk fold & inline review editor open, stale-write conflict banner, PR/MR check disclosure | `Tree` `reveal` spring + `LayoutAnimation` + transitions | `duration.fast`, `duration.normal`, `spring.snappy` | Instant expand / opacity-only | Verified on Windows 11 (2026-12-27; Light/Dark × Normal/Reduced Motion via live `nsh test --target windows`; 8 PNGs: `explorer-light-normal.png`, `explorer-dark-normal.png`, `diff-light-normal.png`, `diff-dark-reduced.png`, `editor-stale-light-normal.png`, `editor-stale-dark-reduced.png`, `forge-light-normal.png`, `forge-dark-reduced.png`; `Badge` reactive-child contrast & light-mode `warning`/`warning-foreground` contrast fixed and re-captured; `DiffView` `renderHunkActions` overlay clipping next to line-1 annotation logged in upstream NSH `0.11.0` notes; macOS/Linux/iOS/Android/Web browser visual runs and real Linux `inotify` untested) |
| In-App Browser & Automation Panels (Scripts/Schedules/Workflows) | Browser profile switcher popover, service health status transition, schedule run log drawer/sheet, workflow gate card reveal | `popupStartingClass` + `Sheet` detents + transitions | `duration.fast`, `duration.normal`, `offset.popup` | Opacity-only / instant | Pending Slice 6 |
| Devices, Pairing & Connected Hosts | QR pairing dialog/sheet enter-exit, permission preset expand, host link status pill transition, revoke confirmation `AlertDialog` | `popupStartingClass` + `Sheet` detents + `LayoutAnimation` + transitions | `duration.fast`, `duration.normal`, `offset.popup` | Opacity-only / instant | Verified on Windows 11 (2026-12-27; Light/Dark × Normal/Reduced Motion via live `nsh test --target windows`; 7 PNGs: `devices-light-normal.png`, `pairing-qr-light-normal.png`, `pairing-qr-dark-reduced.png`, `revoke-alert-dark-normal.png`, `hosts-hub-light-normal.png`, `hosts-hub-triggers-light-normal.png`, `hosts-hub-dark-reduced.png`; pure-Rust QR `<Image>` quiet zone, `Switch` pixel geometry (36px track), status pills, identity conflict banner, Hub `4403` permission-mismatch banner, and Triggers diagnostics verified; upstream NSH `0.11.0` note: native Windows `AlertDialog` dark-mode `Cancel` button uses system lavender accent outside app tokens; macOS / Linux / iOS / Android including live camera QR scan / Web browser live visual runs / real cross-host SSH / live remote `wss://` & `https://` endpoints untested) |
| Usage Modal, Sidebar Footer & External MCP Settings | Usage dialog/sheet enter-exit, sidebar footer skeleton-to-data crossfade, MCP approval badge & token reveal, revoke confirmation `AlertDialog` | `popupStartingClass` + `Sheet` detents + transitions | `duration.fast`, `duration.normal`, `offset.popup` | Opacity-only / instant | Verified on Windows 11 (2026-12-27; Light/Dark × Normal/Reduced Motion via live `nsh test --target windows`; 13 PNGs: `usage-modal-light-normal.png`, `usage-modal-dark-reduced.png`, `usage-sidebar-cold-light-normal.png`, `usage-sidebar-populated-light-normal.png`, `usage-sidebar-populated-dark-normal.png`, `usage-sidebar-narrow-light-normal.png`, `mcp-settings-light-normal.png`, `mcp-settings-approvals-guides-light-normal.png`, `mcp-settings-guides-light-normal.png`, `mcp-settings-dark-reduced.png`, `mcp-token-reveal-light-normal.png`, `mcp-token-reveal-dark-reduced.png`, `mcp-revoke-alert-dark-normal.png`; fixed `UsageModal` desktop `Dialog` scroll-body `flex-1` height collapse and widened `Dialog` `maxWidth` up to `720px`, then re-captured and verified `UsageDistributionChart`, `QuotaGauge`, `QuotaBarChart`, `cold_start_2lines` `Skeleton`, narrow fold, `AgentSessionUsageCard`, `Switch` geometry, `482-917` approval badge, single-reveal `pmcp_` token `Dialog`, `AlertDialog`, and connect guide tabs/snippets; upstream NSH `0.11.0` note: native Windows `AlertDialog` dark-mode `Cancel` button uses system lavender accent outside app tokens; macOS / Linux / iOS / Android / Web browser live visual runs, real public vendor quota APIs, and real `cloudflared` / `tailscale` binaries untested) |
| Voice & Dictation (Composer Mic & Realtime Voice) | Recording state transition, native `AnimatedRef` audio level/waveform meter, Realtime voice floating panel / mobile `Sheet` enter-exit, barge-in interruption indicator | Native `AnimatedValue` / `AnimatedRef` (zero JS frame loops) + `Sheet` detents + transitions | `duration.fast`, `duration.normal`, `duration.slow`, `spring.snappy` | Static semantic recording dot & timer / opacity-only | Pending Slice 7 |
| Terminal Pane (Tab / Side pane / Mobile Accessory) | `cursorBlink` toggle gated by `reduceMotion`, terminal find bar reveal/dismiss, mobile accessory key bar enter/exit | `Terminal` native `cursorBlink` + `LayoutAnimation` + CSS transitions | `duration.fast`, `duration.normal`, `offset.popup` | Static cursor (`cursorBlink={false}`) / opacity-only instant reveal | Verified on Windows 11 (2026-12-27; Light/Dark × Normal/Reduced Motion via live `nsh test --target windows`, find bar + links bar + chunked replay; `TerminalPane` initial `resizeTerminal` race and pre-ref replay buffering fixed & re-captured; `NewWorkspaceDialog` pinned header/footer & `ArchivedWorkspacesDialog` recovery inspect verified; macOS/Linux/iOS/Android/Web browser visual runs and physical touch/IME composition untested) |
