# Upstream NSH `0.11.0` Notes — Slice 9

Observed during Ticket 11 Windows 11 live visual verification (`nsh test src/about/slice9_visual_capture.test.tsx --target windows`, 2026-12-28):

1. **`nsh test --target windows` does not forward custom `process.env` variables into the QuickJS runner** (same quirk previously documented in Slice 8):
   - Passing custom env vars (e.g. `LYREL_VISUAL_CAPTURE_DIR`) leaves them undefined inside QuickJS, so `src/about/slice9_visual_capture.test.tsx` defaults to `.nsh/slice9-screenshots`.
   - `app.screenshot(path)` requires the parent directory to exist beforehand (`os error 3` otherwise).
   - Workaround used for Ticket 11: pre-create `.nsh/slice9-screenshots` before running `nsh test src/about/slice9_visual_capture.test.tsx --target windows`, then copy captured PNGs into `.scratch/slice-9-visual-tmp/` for visual inspection (uncommitted).

2. **Parallel load sensitivity in headless E2E suites**:
   - Under heavy parallel CPU load on Windows 11, 1 workspace test (`provider_usage_host_hub_access_auth_permit_roundtrips` with named-pipe `os error 233`) and 4 headless NSH E2E suites (`terminal_pane_e2e`, `composer_tracks_e2e`, `rich_composer_e2e`, `editor_branch_e2e`) experienced transient timing/IPC failures; re-running `cargo test --workspace -- --test-threads=4` and full `nsh test` cleanly without competing builds passed 100% (529/529 NSH tests, full Rust workspace green).

No new blocking NSH `0.11.0` rendering bugs were discovered across the 14 Slice 9 Windows 11 screenshots.
