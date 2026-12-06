# Third-Party Notices

This repository incorporates or pins third-party components under their original licenses.
Additional asset-scoped notices remain in `assets/` and `crates/*/licenses/`.

## `tern-sdk` (v0.2.0)

- **Upstream**: https://github.com/stencil-hq/tern-sdk (`crates.io/crates/tern-sdk`, version `0.2.0`)
- **License**: MIT License
- **Copyright**: Copyright (c) Stencil Labs
- **Usage**: Pinned dev-only integration test fixture (`crates/lyrel-runtime/Cargo.toml`, `crates/lyrel-runtime/examples/tern_sdk_demo.rs`, `crates/lyrel-runtime/tests/tsp_v1_interop.rs`) verifying unmodified upstream `TSP v1` interoperability on Windows ConPTY (`OSC 877` + C1 escaping), Linux PTY, and managed SSH.

## `mlua` (v0.10.5) & Vendored `Luau` (`luau0-src` v0.12.3+luau663)

- **Upstream**:
  - `mlua`: https://github.com/mlua-rs/mlua (`crates.io/crates/mlua`, version `0.10.5`)
  - `Luau`: https://github.com/luau-lang/luau (vendored via `crates.io/crates/luau0-src`, version `0.12.3+luau663`)
- **License**: MIT License
- **Copyright**:
  - `mlua`: Copyright (c) Aleksandr Orlenko and contributors
  - `Luau`: Copyright (c) Roblox Corporation and contributors (derived from Lua 5.1, Copyright (c) 1994–2008 Lua.org, PUC-Rio)
- **Usage**: Sandboxed Dual-Half Luau plugin runtime (`crates/lyrel-luau`, consumed by `crates/lyrel-runtime`, `crates/lyrel-cli`, and `lyrel-app`) compiled statically with vendored C++17 Luau sources.
