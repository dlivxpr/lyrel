# 08: ext/lyrel-native 外部 MCP / Tunnel / Usage 单写者 HostApi 桥接与 wasm32 契约

**What to build:** 在 `ext/lyrel-native` 中将外部 MCP Server、内置隧道与流式 **Usage report** 能力封装为类型化 `HostApi` 接口与实时订阅桥接，严守 Rust 单写者所有权与 `wasm32`-clean 条件编译隔离，供跨端 **Usage** 与 MCP 设置表面消费。

**Blocked by:** 05: lyrel-daemon 外部 MCP OAuth 2.1 PKCE（S256）、ddd-ddd 实时审批队列与 XXXXX-XXXXX 预授权审批码；06: lyrel-daemon 流式 UsageService、Check usage 门控与首批 7 个内置纯 Rust Usage sources

**Status:** resolved

- [x] 在 `ext/lyrel-native` 暴露带完整 doc comment 的类型化 `HostApi` 方法与事件订阅：外部 MCP（`getStatus`/`observe`、`configure` 三态清除、`listAccess`/`observe`、`createToken`、`revokeCredential`、`decideApproval`、`createApprovalCode`）、Tunnels（`listProviders`、`listExposures`/`observe`）与 Usage（流式 `listUsageReports` 增量更新与完成回调、`status.usage_report_changed`、**Check usage** 配置补丁）。
- [x] 严守单写者状态边界（Rust 持有网络/订阅与实时快照真相，TSX 仅消费只读视图与事件回调），完整处理并发、断线、组件卸载取消清理与稳定错误码，且日志严禁泄露任何 `pmcp_` 令牌明文或凭据。
- [x] 在隔离临时 `$LYREL_HOME` 与动态端口 `lyrel-daemon` 上运行跨语言端到端集成测试，覆盖 MCP 配置与隧道守卫、令牌单次返回、OAuth 审批决策、Tunnel 列表观察以及 Usage 流式 `update` → `response` 增量回调与断线清理。
- [x] `cargo fmt --manifest-path ext/lyrel-native/Cargo.toml --check`、`cargo clippy --manifest-path ext/lyrel-native/Cargo.toml --all-targets -- -D warnings`、`nsh check`、`nsh build`、`nsh test` 与 `nsh package --target web` 全部通过（零原生依赖泄漏至 `wasm32`）。

## Comments

- 已审查全量核心文件（`ext/lyrel-native/src/{slice5_dto.rs,transport.rs,lib.rs}` 及 `host_runtime.rs` 接口契约）并合入本地集成分支 `feat/slice-5-external-mcp-tunnels-and-usage`（实现 commit `833e398`，合并 commit `0e24dcc`，0 冲突）。
- 集成分支独立验证通过：`cargo fmt --manifest-path ext/lyrel-native/Cargo.toml --check`（exit 0）、`cargo clippy --manifest-path ext/lyrel-native/Cargo.toml --all-targets -- -D warnings`（exit 0）、`slice5_host_api_integration`（2/2 passed，0.36s）、`nsh check`（exit 0，0 type errors）、`nsh build`（exit 0）、`nsh test src/runtime/slice5_host_api.test.tsx`（1/1 passed，265ms）、`nsh package --target web`（exit 0，17.0 MB，`wasm-bindgen 0.2.131`）。
- 审查亮点：34 个完整 doc-comment `JsObject` DTO；`pmcp_` 令牌与 `XXXXX-XXXXX` 审批码在 `Debug` 中严格脱敏；`StreamCleanupGuard` 保证取消/超时/断线时清理全部挂起流式等待者。
- 调用说明（供 Ticket 09/10）：生成 TS 类型中 `HostServerFeaturesDto.mcpServerOauth` 使用小写 `auth`（Rust 解析线协议 `"mcpServerOAuth"`）；Rust `Option::None` 跨 QuickJS 为 `null`。
