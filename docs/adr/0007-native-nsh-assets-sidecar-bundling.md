# Bundle the desktop `lyrel` sidecar through NSH `0.12` `nsh.json` platform `assets`

We will bundle the single multi-role `lyrel` backend binary into desktop releases using NSH `0.12`'s per-platform `nsh.json` `assets` (`macos.assets`, `windows.assets`, `linux.assets` pointing at a `.gitignore`d `sidecar/<os>` staging directory) and teach `DesktopDaemon` to resolve `nsh/assets/sidecar/<os>/lyrel(.exe)` (and `Contents/Resources/nsh/assets/sidecar/macos/lyrel` on macOS) as the highest-priority bundled source, while preserving backward-compatible fallbacks for `sidecar/`, `bin/`, adjacent paths, and development `target/` builds. This evolves the post-packaging copy step originally used under `ADR-0002` so installers, update archives, and macOS code signing include the sidecar natively.

## Considered Options

- **Keep post-`nsh package` manual/CI copying into `sidecar/` (`ADR-0002` baseline):** Avoids pre-staging binaries before `nsh package`, but excludes `lyrel` from NSH-generated installers (`Lyrel-setup.exe`, MSIX, `.deb`, `.rpm`, AppImage, Flatpak), update archives, and macOS inside-out `--sign` Hardened Runtime signing unless repacked externally.
- **Embed `lyrel` bytes inside `ext/lyrel-native` and extract at runtime:** Removes staging coordination, but bloats the client binary, breaks OS code-signing verification on extracted executables, and complicates antivirus/Gatekeeper trust.

## Consequences

- `nsh check`, `nsh build`, `nsh test`, `nsh run`, and non-desktop `nsh package --target web|ios|android` remain unaffected when `sidecar/<os>` is absent.
- Desktop `nsh package --target macos|windows|linux` fails fast if the matching release `lyrel` binary has not been staged into `sidecar/<os>`, preventing accidental sidecar-less releases.
- Release pipelines must compile `lyrel` and copy it into `sidecar/<os>` before invoking `nsh package`; `DesktopDaemon` version-parity and detached **Terminal worker** invariants from `ADR-0002` remain unchanged.
