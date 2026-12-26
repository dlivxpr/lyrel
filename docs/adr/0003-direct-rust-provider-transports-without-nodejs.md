# Direct Rust Provider transports without Node.js

We will drive every coding agent **Provider** directly from the Rust **Daemon** over each agent's native CLI stdio, JSON-RPC, or HTTP/SSE protocol—including driving the `claude` CLI `stream-json` control protocol directly in Rust instead of wrapping `@anthropic-ai/claude-agent-sdk`. Users will not need Node.js installed to run the Lyrel **Daemon** or any supported **Provider** (beyond whatever runtime an individual third-party CLI itself ships with).

## Considered Options

- **Bundle or invoke a Node.js shim for SDK-wrapped providers (notably Claude Code):** Saves reverse-engineering effort on Claude's control handshake, but violates the zero-Node.js goal and adds a second runtime, packaging burden, and IPC hop.

## Consequences

- Each **Provider** adapter must maintain explicit wire-protocol fixtures and contract tests covering discovery, streaming, permission callbacks, active-turn **Steer**, interrupt cancellation, and history import/resume.
- Upstream CLI protocol changes (such as `claude` CLI, `codex app-server`, `pi`, `omp`, or `opencode` v1/v2) require updating our Rust adapters directly and gating behavior on detected CLI versions/capabilities.
