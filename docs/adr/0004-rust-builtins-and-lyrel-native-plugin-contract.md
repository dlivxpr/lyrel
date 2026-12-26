# Rust built-in extensions and Lyrel-native Plugin contract

We will port all 21 built-in Paseo plugins (7 **Providers**, 11 **Usage sources**, 2 tunnel providers, and `worktree-include`) into native Rust modules compiled into `lyrel daemon`, and we will design a clean-slate Lyrel-native **Plugin** SDK and runtime rather than maintaining runtime compatibility with `@getpaseo/plugin` Node.js server bundles or React Native client bundles. The new contract must retain 1:1 coverage of every extension point Paseo exposes (backend RPCs, zero-copy binary subscriptions, lifecycle **Hooks** including launch wrapping, worktree managers, tunnel providers, authentication sources, **Usage sources**, notifications, and client UI slots).

## Considered Options

- **Embed Node.js and a React Native compatibility shim to run legacy Paseo plugins unchanged:** Preserves third-party Paseo plugin source compatibility, but drags Node.js and React Native semantics into a pure Rust + NSH application and defeats the architecture of the rewrite.

## Consequences

- All built-in **Providers**, **Usage sources**, tunnels, and `.worktreeinclude` handling ship zero-dependency inside the single `lyrel` binary and work offline/immediately without enabling untrusted third-party plugins.
- Existing third-party Paseo plugin packages will not load unchanged in Lyrel; porting them requires targeting Lyrel's native plugin manifest, server RPC/host contract, and NSH UI contribution slots.
- Third-party plugins remain explicitly opt-in and trusted (`pluginsEnabled` gate), isolated from built-ins in lifecycle, failure handling, and `<LYREL_HOME>/plugin-data/<pluginId>`.
