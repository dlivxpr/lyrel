# 07: lyrel-daemon 补齐剩余 4 个独立 + 3 个 Provider 内嵌纯 Rust Usage sources（14 源完备）

**What to build:** 在既有 `UsageSource` trait 与 `UsageService` 上补齐剩余 4 个独立 **Usage sources** 与 3 个 **Provider** 内嵌 **Usage sources**，实现全部 11+3 个内置 **Usage sources** 纯 Rust 化完备覆盖并落实各自的平台与安全降级边界。

**Blocked by:** 06: lyrel-daemon 流式 UsageService、Check usage 门控与首批 7 个内置纯 Rust Usage sources

**Status:** resolved

- [x] 补齐剩余 4 个独立 **Usage sources**：`grok`（只读 `~/.grok/auth.json` 顶层 `access_token` 或嵌套 `key`）、`kimi`（区分 `.com` / `.ai` 域与 `kimi-code.json`）、`minimax`（国际/CN 端点与 `MINIMAX_API_KEY` / `~/.mmx/config.json`）、`zai`（环境变量与 `glm-acp-agent/credentials.json`）。
- [x] 补齐 3 个 **Provider** 内嵌 **Usage sources**：`antigravity`（子进程 `agy -p /usage --output-format json`，`shell: false`，仅 Google 登录有配额，API Key 模式诚实降级 `unavailable`）、`mistral-vibe`（`/v1/billing/budget` 与 `/v1/users/me/workspaces`，校验请求头字符并硬性禁止重定向以防 Bearer 泄漏）、`muse`（复用活跃 MSP 会话或只读 `usage/read`，按 `$XDG_CONFIG_HOME/muse` hash 分组）。
- [x] 验证全部 14 源的稳定 **Report ID** 合成、USD 辅币/余额归整、错误隔离（单源失败不影响其他源流式推送）、`ProxyConfig` 统一出站与零 Token 日志泄漏。
- [x] 通过离线本地 HTTP fixture、Fake CLI 与临时凭据夹具完成新增 7 源合同测试及 14 源聚合回归测试；根工作区 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` 与 `cargo test -p lyrel-daemon` 全部通过。

## Comments

- 已审查 `sources/mod.rs`、`service.rs` 与新增核心源码（`antigravity.rs`、`mistral_vibe.rs`、`muse.rs`）并执行 shell / 重定向旁路静态扫描，确认零旁路后合入本地集成分支 `feat/slice-5-external-mcp-tunnels-and-usage`（实现 commit `20f9c7f`，合并 commit `fdd61b2`）。
- 集成分支独立验证通过：`cargo fmt --check`（exit 0）、`cargo clippy --workspace --all-targets -- -D warnings`（exit 0，0 warnings）、`slice5_ticket07_usage_all14_e2e`（8/8 passed，0.58s）、`slice5_ticket06_usage_core_e2e`（6/6 passed，0.95s）。实现者同时在分支运行 `cargo test -p lyrel-daemon`（268/268 passed）。
- 审查亮点：`UsageService::new` 已切换至 `default_all_sources()`（11 独立 + 3 内嵌共 14 源）；`antigravity` 明确设为 `UsageRefresh::Manual` 并在 API key 模式下诚实返回 `unavailable/no_quota`；`mistral-vibe` 严格校验 header 字符并走 `UsageHttpClient` 硬禁重定向；`muse` 按 `$XDG_CONFIG_HOME/muse` hash 分组并支持注入活跃会话读取器或临时 `muse serve`。
- 备注：真实公网厂商 API 与真实 `agy` / `muse` CLI 未在测试中调用（全部使用隔离本地 fixture、Fake CLI 与临时凭据夹具）。
