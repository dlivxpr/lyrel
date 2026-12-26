# Mixed NSH client and single multi-role backend binary

We will build Lyrel's client for desktop (`windows`, `macos`, `linux`), mobile (`ios`, `android`), and self-hosted `web` as one NSH `TSX + Rust nshm` application (`App.tsx`, `src/`, and `wasm32`-compatible `ext/lyrel-native`), while compiling CLI, **Daemon**, and detached **Terminal worker** into one multi-role native Rust binary (`lyrel`). Shared pure-Rust crates (`lyrel-protocol`, `lyrel-crypto`) compile for both `wasm32-unknown-unknown` and native targets. Even on desktop, local operations always go through a managed or attached **Daemon** session rather than embedding a second daemon implementation inside `ext/lyrel-native`.

## Considered Options

- **Pure Rust NSH UI (no TSX / QuickJS):** Eliminates QuickJS on native targets, but slows UI iteration (rebuilds instead of ~120ms hot updates) and departs from the repository's existing mixed-mode scaffold.
- **Separate executables for CLI, Daemon, and Terminal worker:** Cleaner per-binary names, but complicates desktop sidecar bundling, Docker images, self-copying upgrades, and version-skew prevention.
- **Daemonless in-process desktop backend inside `ext/lyrel-native`:** Removes local IPC overhead, but splits state ownership into two diverging backend paths and prevents surviving daemon restarts or cross-device access.

## Consequences

- `ext/lyrel-native` must keep platform-only code (process spawning, SSH tunnels, local sockets/named pipes) strictly behind `#[cfg(not(target_arch = "wasm32"))]` gates so `--target web` compiles cleanly.
- Desktop installers ship `lyrel` as their sole backend sidecar, and `lyrel daemon` serves the packaged `nsh package --target web` static output for self-hosted browser deployments.
- Detached **Terminal workers** launch from a self-copied versioned directory under `$LYREL_HOME/terminal-worker/` so binary upgrades do not break live shells.
