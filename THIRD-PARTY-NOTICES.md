# Third-Party Notices

This repository incorporates or pins third-party components under their original licenses.
Additional asset-scoped notices remain in `assets/` and `crates/*/licenses/`.

## `tern-sdk` (v0.2.0)

- **Upstream**: https://github.com/stencil-hq/tern-sdk (`crates.io/crates/tern-sdk`, version `0.2.0`)
- **License**: MIT License
- **Copyright**: Copyright (c) Stencil Labs
- **Usage**: Pinned dev-only integration test fixture (`crates/lyrel-runtime/Cargo.toml`, `crates/lyrel-runtime/examples/tern_sdk_demo.rs`, `crates/lyrel-runtime/tests/tsp_v1_interop.rs`) verifying unmodified upstream `TSP v1` interoperability on Windows ConPTY (`OSC 877` + C1 escaping), Linux PTY, and managed SSH.
