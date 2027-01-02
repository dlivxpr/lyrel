# Enforce unidirectional Daemon transport-domain layering, single-class NSH native facade delegation, and client store ownership

We will separate `lyrel-daemon` into a standalone composition root (`context` and `bootstrap`), transport adapters (`http`, `ws_rpc`, and `mcp_tools`), and transport-agnostic domain modules that never depend on the HTTP server or WebSocket outbound senders, pushing provider-specific session history import behind the `ProviderClient` seam. Across the NSH mixed boundary (`ext/lyrel-native`), we will retain a single thin `#[class] impl HostApi` facade and flat crate-root DTO re-exports (preserving the TSX contract and external `nsh test` probe modules) that delegate in one line to domain-named Rust submodules, while consolidating all shared client signals into single-owner domain stores so UI and page modules remain cycle-free.

## Considered Options

- **Split `HostApi` into multiple domain `#[class]` exports across `lyrel-native`:** Shrinks the per-class method count in generated TypeScript declarations, but breaks the public TSX/Rust module contract across dozens of client callers and test adapters, while multiple `#[class] impl HostApi` blocks are disallowed by NSH proc-macro class registration.
- **Gate `TestGitFixture`, `CryptoContract`, and `ProtocolContract` behind `#[cfg(test)]` in `ext/lyrel-native`:** Hides test helpers from generated TypeScript declarations, but breaks `nsh test` because the generated NSH native test runner links `lyrel-native` as an external library dependency without `--cfg test`.
- **Keep `SharedDaemonState` inside the HTTP module and colocate WebSocket RPC handlers inside domain modules:** Minimizes file moves, but perpetuates a 25-module reverse dependency onto the HTTP layer and duplicates business orchestration between WebSocket handlers and the MCP tool catalog runtime.

## Consequences

- Adding or changing a domain capability in `lyrel-daemon` happens once in the owning domain module and is consumed uniformly by WebSocket RPC handlers, HTTP endpoints, and the MCP tool executor.
- `lyrel-protocol` separates active `schedule/*` wire messages from unimplemented legacy slash stubs (`chat/*` and `loop/*`) in internal module layout without altering any Paseo `v0.22.4` wire tag string.
- All shared TSX state lives in single-owner domain store modules imported directly rather than through catch-all store barrels or module-level signals inside UI component modules.
