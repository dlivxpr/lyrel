# Upstream NSH `0.11.0` Notes — Slice 8

Observed during Ticket 12 Windows 11 live visual verification (`nsh test src/plugins/slice8_visual_capture.test.tsx --target windows`, 2026-12-27):

1. **Windows native `AlertDialog` `Cancel` button system accent** (previously observed in Slices 4 & 5):
   - In `plugins-trust-alert-light-normal.png` and `plugins-trust-alert-dark-normal.png`, the native Windows `AlertDialog` renders its `Cancel` action with the system purple/lavender accent outside Lyrel's `theme.json` semantic tokens.
   - Repro: Call `AlertDialog.show({ title, description, actions: [{ id: "cancel", role: "cancel" }, { id: "confirm", role: "destructive" }] })` on Windows 11.
   - Status: Upstream native dialog styling in NSH `0.11.0`; app tokens unaffected everywhere else.

2. **`nsh test --target windows` does not forward custom `process.env` variables into the QuickJS runner**:
   - Passing `$env:LYREL_VISUAL_CAPTURE_DIR = "<abs-path>"` before `nsh test src/plugins/slice8_visual_capture.test.tsx --target windows` left `process.env.LYREL_VISUAL_CAPTURE_DIR` undefined inside QuickJS, causing `shotDir()` to fall back to `.nsh/slice8-screenshots`.
   - Workaround used for Ticket 12: pre-create `.nsh/slice8-screenshots` before running `nsh test --target windows`, then copy captured PNGs out of `.nsh/slice8-screenshots` to the external inspection directory.
   - Also note: `app.screenshot(path)` returns `os error 3` if the parent directory does not already exist.

3. **`HtmlFrame` WebView fallback in test runner**:
   - In `plugins-panel-htmlframe-light-normal.png` and `plugins-panel-htmlframe-dark-reduced.png`, `HtmlFrame` correctly displays the strict CSP fallback notice (`WebView rendering is unavailable on this runtime; strict CSP sandbox remains enforced.`) alongside the full rendered CSP header inside the Windows test runner. Live WebView2 rendering for arbitrary untrusted plugin HTML remains scoped to the Layer 2 CSP contract and was not exercised against real external origins.
