# Full-stack Rust Daemon with Paseo wire protocol compatibility

We will rewrite Paseo's backend (**Daemon**, **Terminal worker**, and CLI) in pure Rust under an isolated local state home (`$LYREL_HOME`, defaulting to `~/.lyrel`, `lyrel.db`, and a non-`6767` default port, reading `lyrel.json` with fallback to `paseo.json`), while keeping the WebSocket JSON/binary frame protocol and Noise `NK` **Relay** record format wire-compatible with Paseo `v0.22.4` (`bc54926e5`). This lets Lyrel interoperate directly with `getpaseo/paseo-relay`, Paseo Hub, and Paseo protocol semantics without colliding with or corrupting an existing `~/.paseo` installation or running daemon on port `6767`.

## Considered Options

- **Reuse the Node.js `@getpaseo/server` daemon (NSH client only):** Fast initial slice, but keeps a permanent Node.js runtime dependency and leaves backend reliability, packaging, and single-binary deployment outside Rust.
- **Pure Rust backend with a brand-new private protocol:** Avoids schema-compatibility discipline, but loses direct interoperability with `paseo-relay`, Paseo Hub, and 1:1 behavioral parity testing against Paseo `v0.22.4`.
- **Share `~/.paseo` and port `6767` in place:** Creates high risk of SQLite schema/lock corruption and accidental disruption of a user's running Paseo daemon.

## Consequences

- All wire schemas must remain append-only and gate new behaviors on negotiated capabilities and `server_info.features.*`.
- Lyrel-specific extensions beyond Paseo `v0.22.4` evolve strictly through additive feature flags rather than breaking the shared envelope or binary frame headers.
- Existing `~/.paseo` data is never modified implicitly; any future import is an explicit user action.
