# 01: lyrel-protocol 外部 MCP Server、Tunnels 与 Usage 强类型协议契约与能力标记

**What to build:** 在共享协议层建立 `wasm32`-clean 的外部 MCP Server、Tunnels 与 Usage 强类型协议契约，使 `lyrel-daemon` 与 `ext/lyrel-native` 基于同一套零 OS 依赖的协议真相源互通，并准确广告 `mcpServer`、`mcpServerOAuth` 与 `usageSetting` 能力标记。

**Blocked by:** None (can start immediately)

**Status:** resolved

- [x] 将 `McpServerConfigureRequest` 的可空字段（`tunnelProviderId`、`publicUrl`）升级为三态可空补丁（明确区分“缺省不改”与“显式 `null` 清除”）；补齐 `McpServer` 域（7 入 / 9 出）强类型状态、鉴权、凭据、审批与预设常量（`MCP_SERVER_PERMISSION_PRESETS`：`read` / `orchestrate` / `full` 及 `matchMcpServerPermissionPreset`）。
- [x] 补齐 `Tunnels` 域（5 入 / 6 出）强类型 `TunnelProviderInfo`、`TunnelProviderAvailability`、`TunnelExposure`、`TunnelStability`（`ephemeral` | `stable`）与 `TunnelExposureState`（`connecting` | `ready` | `reconnecting` | `error` | `closed`）。
- [x] 补齐 `ProvidersUsage` 域的 `UsageReportEntry`、`UsageRefresh`（`automatic` | `manual`）、`not_fetched`、`refreshDeferred`、`lastSuccessful`、`loginErrors`、`usage.list_reports.{request,update,response}`、`status.usage_report_changed` 与主机级 `usage.enabled`（**Check usage**）配置补丁语义。
- [x] 在 `server_info.features` 中支持 `mcpServer`、`mcpServerOAuth` 与 `usageSetting` 能力标记，保留 `COMPAT(legacyExternalMcpPath)`（计划到期日 `2027-06-14`）与 `COMPAT(usageSetting)` 兼容注释。
- [x] 补充 Golden 样例往返与畸形输入拒绝单测；保持零 `nsh-core`、零 `tokio`，根工作区 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 与 `cargo check -p lyrel-protocol -p lyrel-crypto -p lyrel-workflows --target wasm32-unknown-unknown` 全部通过。

## Comments

- 已审查全量 diff 与核心文件（`crates/lyrel-protocol/src/session/{mcp_server,tunnels,providers_usage,daemon}.rs`、`crates/lyrel-protocol/tests/slice5_protocol_contracts.rs`）并合入本地集成分支 `feat/slice-5-external-mcp-tunnels-and-usage`（实现 commit `4a58433`，合并 commit `7b48370`）。
- 集成分支独立验证通过：`cargo fmt --check`（exit 0）、`cargo clippy --workspace --all-targets -- -D warnings`（exit 0，0 warnings）、`cargo test -p lyrel-protocol`（exit 0，44/44 passed，含 6 组 `slice5_protocol_contracts` 及 `protocol_audit`）、共享三 crate `wasm32-unknown-unknown` 检查（exit 0）。实现者同时在分支运行 `cargo test --workspace`（352/352 passed）。
- 审查亮点：`deserialize_double_option` 实现 `McpServerConfigureRequest` 精确三态补丁（缺省 `None` / 显式 `null` `Some(None)` / 字符串 `Some(Some(v))`）；保留 `Outbound` 枚举 `payload: Value` 约定确保 `SessionInboundMessage`/`SessionOutboundMessage` 保持栈紧凑（`<= 64` bytes）且不破坏 Slice 0–4 调用方；无 `deny_unknown_fields` 滥用。
