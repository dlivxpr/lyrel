# Align UI/UX with Paseo v0.23.0 while retaining NSH native kernels

We will adopt the locally installed Paseo `v0.23.0` desktop application as Lyrel's authoritative visual and UX parity target (using the `paseo/` `v0.22.4` checkout at `bc54926e5` as structural and state-machine reference), while retaining NSH `0.11.0` native rendering kernels (`DockArea` including native right docks, virtualized `List`, `DiffView`, `Editor`, and native platform window chrome/Mica), preserving `ADR-0001` additive wire compatibility and `ADR-0004` Lyrel-native **Plugin** boundaries, and codifying four intentional behavioral boundaries: (1) explicit `Ctrl+S` editor saving with 3-action **Stale-write conflict** protection, (2) floating multi-agent Diff Review handoff defaulting to draft injection with an explicit send-now option, (3) Paseo-style inline **Composer**-footer Realtime Voice replacement paired with an expandable diagnostics/captions drawer, and (4) AI CLI default **Terminal profiles** (`Claude Code`, `Codex`, `OpenCode`, `Pi`).

## Considered Options

- **Lock strictly to `paseo/` `v0.22.4` source and ignore `v0.23.0` UX changes:** Simplifies source-only comparisons, but leaves Lyrel diverging from the installed `v0.23.0` application on visible behaviors such as the `Ctrl+J` terminal shortcut, the 14 bindable Git actions group, and row-level enable switches on all installed **Providers**.
- **Replace NSH `DockArea` and virtualized `List` with custom JS split/scroll layouts:** Mimics Electron/RNW DOM structure more literally, but abandons NSH native drag/resize/compact-drawer mechanics, window materials, and virtualization performance for large **Workspace** and timeline lists.
- **Drop Lyrel's explicit editor save safety and unique incremental surfaces (`Workflows`, `Schedule` run logs, `Plugin` redacted logs):** Produces a literal 1:1 clone, but increases silent overwrite risk during concurrent agent edits and discards valuable existing capabilities.

## Consequences

- Any `v0.23.0` UI capability requiring new **Daemon** or wire fields must be additively capability-gated per `ADR-0001`; UI surfaces must never render dead/unbacked buttons (`[需后端协同]` items ship in dedicated backend+UI waves).
- Upstream NSH `0.11.0` limits (no built-in Vim mode on `<Editor>`, no DOM Mermaid runtime) follow explicit honest degradation rather than brittle JS key-handler emulations.
- **Workflows**, **Schedule** run logs, and **Plugin** redacted logs remain first-class features restyled strictly in Paseo's visual primitives and information architecture.
