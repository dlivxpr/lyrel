# 06: 服务端扩展点接线——AuthenticationSources、AccessAuthenticators 与只读 UsageSources

**What to build:** 将 **Plugin** 提供的认证来源、连接准入鉴权器与配额数据源安全接入 **Daemon** 既有的 `Authentication` RPC、5 步准入状态机与只读 `UsageService`，让企业级登录认证与自定义 **Usage source** 无需修改内核即可接入且严守安全门控顺序。

**Blocked by:** 02: Daemon 受控子进程运行时、pluginsEnabled 门控、required: true 失败关闭、reload/remove 与有界脱敏日志

**Status:** resolved

- [x] 完整接线 `Authentication` 域 7 入 / 9 出 Session RPC（`authentication.list_sources`、`start`、`observe_attempt`、`input`、`cancel`、`disconnect`、`revoke` 及 `sources.update`、`attempt.update`）至 **Plugin** 注册的 `AuthenticationSources`，落实权限校验与断线清理。
- [x] 用 **Plugin** 注册的 `AccessAuthenticators` 替换 `AccessService` 中的既有空实现 `NoopSignInPluginHook`，接入 5 步连接准入的第 ② 步（支持允许、拒绝与弃权），并严格维持密码限流队列满时在调用 **Plugin** 钩子之前以 `1013` 快速失败的既定顺序。
- [x] 将 **Plugin** 注册的 **Usage sources** 接入只读 `UsageService`：仅在 **Host** 开启 **Check usage** 时触发 `discover` 与 `fetch`，延续凭据脱敏规范，并且绝不触发任何生命周期 **Hooks**。
- [x] 在缝 1 端到端验证多凭据源交互式登录流程、第 ② 步准入放行/拒绝/弃权与 `1013` 快拒优先级，以及 **Check usage** 关闭时不发请求且零 **Hook** 触发保证。

## Comments

- **Resolved (2026-12-28)**: 已合入原集成分支 `feat/slice-8-lyrel-native-plugin-system`（预合并修复 `f0bf07c`，合入 `5f6a0f0`，审查修复 `970c8a9` 补齐 `access_authenticators.rs` 注册失败告警日志），并已 squash merge 合入本地 `main`（`7256e13`）。`slice8_plugin_auth_access_usage_e2e` 3/3 与 `http_ws_security` 10/10 全绿。
