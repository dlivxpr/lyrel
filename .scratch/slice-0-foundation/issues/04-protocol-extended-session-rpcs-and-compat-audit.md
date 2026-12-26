# 04: lyrel-protocol 扩展与治理 RPC（10 域）及全量 288/322 静态兼容性审计

**What to build:** 补齐 Paseo `v0.22.4` 剩余的 10 个扩展与治理域（`Access`、`Authentication`、`HostsHub`、`Tunnels`、`McpServer`、`BrowserAutomation`、`Plugins`、`ProvidersUsage`、`VoiceSpeech`、`LegacySlash`），达成 288 入站 / 322 出站 Session RPC（共 610 条）的 100% 覆盖，并通过静态规则审计与全量 Golden Fixtures 锁住演进与兼容红线。

**Blocked by:** 03: lyrel-protocol 两阶段 Session RPC 分发、核心 ADE 域（8 域）与双层项目配置

**Status:** resolved

- [x] 剩余 10 个子枚举（`Access`、`Authentication`、`HostsHub`、`Tunnels`、`McpServer`、`BrowserAutomation`、`Plugins`、`ProvidersUsage`、`VoiceSpeech` 以及涵盖 `chat/*`/`loop/*`/`schedule/*` 的 `LegacySlash`）全部接入两阶段分发器，完整覆盖 Paseo `v0.22.4` 全部 288 条入站与 322 条出站消息（共 610 条）。
- [x] `browser_automation` 中匹配 Paseo `.strict()` 的 4 个类型（`BrowserAutomationExecuteRequest`、`BrowserAutomationTabTarget`、`BrowserAutomationListTabsArgs`、`BrowserAutomationNewTabArgs`；注：`browser.automation.execute.request` 为 Daemon → Client 反向 RPC）作为全协议唯一允许严格拒绝未知字段的类型，遇到未知字段立即解码失败。
- [x] 静态审计测试自动校验三项红线：除上述 4 个 `browser_automation` 类型外无任何线协议对象使用 `deny_unknown_fields`；所有保留的兼容垫片均携带 `COMPAT(...)` 到期注释且与约定到期日一致（`projectMetadataAgentTitle` 为 `2026-12-16`，`worktreeCli`、`scheduleEveryMs` 与 `github*`/`forge*` 为 `2027-01-17`，`legacyExternalMcpPath` 与 `mcpServer*` 为 `2027-06-14`）；未来 Lyrel 扩展命名守卫禁止引入旧扁平或斜杠命名风格。
- [x] 自包含 Paseo `v0.22.4` Golden Fixtures 覆盖全部 18 个领域的代表性消息及 `browser.automation.execute.request` 严格拒绝用例；原生与 `wasm32-unknown-unknown` 构建、`cargo clippy` 与 `cargo test` 全部通过。

## Comments

- 已合入 `feat/slice-0-foundation`，合并提交 `be98026`（`be98026ff389d683e5c43e733cb2e50091cf8988`，来源分支 `ticket/04-protocol-ext-rpcs-audit`，零冲突）。
- 覆盖范围与静态审计摘要：
  - 新增 10 个扩展与治理域（117 入站 / 134 出站），叠加核心 8 域后全量共 `288` 条入站 / `322` 条出站 = `610` 条 Session RPC，`SessionInboundMessage` 与 `SessionOutboundMessage` 保持栈大小 `<= 64` 字节。
  - `deny_unknown_fields` 严格白名单审计：全 `lyrel-protocol/src/` 仅允许 `crates/lyrel-protocol/src/session/browser_automation.rs` 中 4 个类型（`BrowserAutomationExecuteRequest`、`BrowserAutomationTabTarget`、`BrowserAutomationListTabsArgs`、`BrowserAutomationNewTabArgs`），并确认 `browser.automation.execute.request` 为 Daemon → Client 反向 RPC。
  - 兼容垫片注册表 `COMPAT_REGISTRY`：12 个 `COMPAT(...)` 标记均在源码同处标注约定到期日（`projectMetadataAgentTitle`：`2026-12-16`；`worktreeCli`、`scheduleEveryMs`、`checkoutForgeSetAutoMerge`、`checkoutGithubSetAutoMerge`、`githubCheckDetails`、`forgeCheckDetails`、`forgeSearch`、`forgeProviders`：`2027-01-17`；`legacyExternalMcpPath`、`mcpServer`、`mcpServerOAuth`：`2027-06-14`）。
  - 扩展命名守卫 `validate_lyrel_extension_tag`：强制 `lyrel.` 前缀及至少 4 段小写点分命名，拒绝旧扁平 `snake_case` 与斜杠命名风格。
- 合并后验证全部通过（未暂存/提交未跟踪的 `ext/lyrel-native/Cargo.lock`）：
  - `cargo fmt --check`：通过（exit 0）
  - `cargo clippy --workspace --all-targets -- -D warnings`：通过（exit 0）
  - `cargo test --workspace`：56/56 通过（`lyrel-crypto` 15：`device_auth` 2 + `noise_vectors` 4 + `protected_records` 4 + `secure_channel` 5；`lyrel-protocol` 31：`binary_and_transport` 8 + `core_session_rpcs` 6 + `project_config` 4 + `protocol_audit` 7 + `protocol_contracts` 6；`lyrel-workflows` 10：`workflow_engine` 10；0 failed / 0 ignored）
  - `cargo check -p lyrel-protocol -p lyrel-crypto -p lyrel-workflows --target wasm32-unknown-unknown`：通过（exit 0）
