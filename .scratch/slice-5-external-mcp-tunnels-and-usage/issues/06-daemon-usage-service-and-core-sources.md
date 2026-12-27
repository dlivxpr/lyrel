# 06: lyrel-daemon 流式 UsageService、Check usage 门控与首批 7 个内置纯 Rust Usage sources

**What to build:** 按 ADR-0004 在 `lyrel-daemon` 建立只读纯 Rust `UsageSource` trait、流式 `UsageService` 与主机级 **Check usage** 总开关，并交付首批 7 个核心独立 **Usage sources**（`claude`、`codex`、`copilot`、`cursor`、`omp`、`opencode-go`、`openrouter-host`），支持安全出站代理、限流退避保留旧快照与流式上报。

**Blocked by:** 01: lyrel-protocol 外部 MCP Server、Tunnels 与 Usage 强类型协议契约与能力标记

**Status:** resolved

- [x] 定义纯 Rust 只读 `UsageSource` trait（`discover(scope)` + `fetch(input)`）与 `UsageService`：实现主机级 **Check usage** 门控（`usage.enabled`，关闭即停止发现与厂商请求并返回空/禁用状态）、稳定 **Report ID** 合成与 **Provider instance** 映射、按登录 locator 429 指数退避并保留 `lastSuccessful` + `refreshDeferred`、`manual` 源 `not_fetched` 与 `loginErrors`。
- [x] 全部 HTTP 请求统一走 **Daemon** `ProxyConfig` 并禁用不安全跨源重定向（防止 Authorization / Cookie 泄漏），严格只读（不修改用户 CLI 凭据文件），日志与错误详情零泄露任何 Token、Key 或原始凭据。
- [x] 落地首批 7 个独立 **Usage sources**：`claude`（Anthropic OAuth 配额与按登录 locator 429 退避）、`codex`、`copilot`、`cursor`（遇 `cursor-safe-storage:v1:` 加密凭据诚实返回 `unavailable`）、`omp`（子进程 `omp usage --json`，`shell: false`，`10s` 超时，`4 MiB` stdout / `256 KiB` stderr 上限）、`opencode-go` 与 `openrouter-host`（保持 `openrouter-host` ID 避让未来第三方插件 `openrouter`）。
- [x] 在 `ws_transport` + `AuthorizationService` 接通流式 `usage.list_reports.request` → 逐条 `usage.list_reports.update` + 收尾 `usage.list_reports.response`（支持 `agentId`、`reportIds`、`forceRefresh`）、`status.usage_report_changed` 以及兼容 `provider.usage.list.request` / `.response`。
- [x] 使用隔离本地 HTTP fixture、Fake CLI 与临时凭据夹具完成黑盒测试（零真实公网请求、不读取用户本机凭据或 `~/.paseo`），验证 USD 辅币/小数精度（`< $1` 保留最多 4 位小数）与快源先出不阻塞；根工作区 `fmt`、`clippy` 与 `cargo test -p lyrel-daemon` 全部通过。

## Comments

- 已审查核心文件（`crates/lyrel-daemon/src/usage/{http.rs,service.rs,sources/omp.rs,sources/cursor.rs,sources/openrouter_host.rs}`、`daemon_config.rs`、`http_server.rs`、`ws_agent_rpc.rs`、`ws_transport.rs`）并合入本地集成分支 `feat/slice-5-external-mcp-tunnels-and-usage`（实现 commit `85febfe`，合并 commit `649b228`）。
- 集成分支独立验证通过：`cargo fmt --check`（exit 0）、`cargo clippy --workspace --all-targets -- -D warnings`（exit 0，0 warnings）、`cargo test -p lyrel-daemon --test slice5_ticket06_usage_core_e2e`（6/6 passed，0.90s）。实现者同时在分支运行 `cargo test -p lyrel-daemon`（260/260 passed）。
- 审查亮点：零新增 `Cargo.lock` crate（复用既有 `httpdate`、`rustls`、`tokio-rustls`、`webpki-roots`）；`UsageHttpClient` 强制经 `ProxyConfig`（含 `http://` 与 `CONNECT` 隧道）、严格拒绝全部 `301/302/303/307/308` 重定向、CRLF/NUL 头校验、`2 MiB` 响应上限与错误脱敏；`Cursor` 对 `cursor-safe-storage:` 诚实返回 `unavailable/no_quota`；`omp` 严格 `shell: false` / `10s` 超时 / `4 MiB` & `256 KiB` 上限；`DaemonConfigStore` 落地 `$LYREL_HOME/lyrel.json` 并兼容只读回退 `paseo.json`。
- 备注：真实公网厂商 API 未在测试中连接（全部使用隔离本地 fixture 与 Fake CLI）。
