# 05: 共享 AcpClient 协议族（Copilot/Cursor/Kimi/Kiro/Trae/7 原内置插件/Custom ACP）与 Muse Code MSP

**What to build:** 以共享纯 Rust `AcpClient` 统一承载全部 ACP 协议族、原 Paseo 内置插件 **Provider** 与用户 **Custom command providers**，同时接入 **Muse Code** MSP 适配器，让用户无需安装任何第三方 Node 插件即可使用完整多 **Provider** 生态。

**Blocked by:** 01: lyrel-daemon 统一 LyrelToolCatalog、/_internal/mcp/agents 适配器、Provider Instances 与分层快照/更新基座

**Status:** resolved

- [x] 构建共享纯 Rust ndjson stdio `AcpClient` 基座（支持有界行流、`session/new` / `session/load` / `session/resume`、流式输出、按序渲染权限选项且同 allow 多选绝不自动放行、ACP 终端与动态配置项、默认 `on_demand` 快照刷新并跨重启落盘缓存、常驻进程登记至 `ManagedProcessLedger`）。
- [x] 基于 `AcpClient` 完整接入核心及厂商特化 **Provider**：**Copilot**（`copilot --acp`、完整 URI **Mode**、`selectInitialModelExplicitly: true`、`allow-all`）、**Cursor**（调用 `cursor/list_available_models` 避免污染 CLI 偏好与历史、`fast`）、**Kimi**（逐 **Model** 探测 `thought_level`）、**Kiro**（监听 `_kiro.dev/commands/available`）与 **Trae**（`10s` 等待初始命令列表）。
- [x] 按 ADR-0004 纯 Rust 内置化原内置插件对应的 **Provider**（Antigravity、Mistral Vibe，以及保持 `requiresConfiguration` opt-in 的 fx、Goose、Hermes 与 `workspaceOnlyCatalog: true` 的 Hoplite）并支持用户配置 **Custom command providers**（`extends: "acp"`）。
- [x] 实现纯 Rust **Muse Code** MSP JSON-RPC 2.0 适配器（`muse serve`、schema fingerprint 校验、UUIDv7 `commandId`、`sessionMcp`、多阶段审批与子代理事件投影、`session.list`）。
- [x] 通过 `lyrel-daemon` 离线 Fake Executable 合同测试覆盖共享 `AcpClient`（含同 allow 多选不自动放行）、各厂商特化路径、原内置插件 **Provider**、**Custom command provider** 与 **Muse Code** MSP；根工作区 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 与共享三 crate `wasm32` 检查全部通过。

## Comments

- 已于 `feat/slice-2-providers-worktree-terminal` 合入 `ticket/05-acp-muse` (`4475937`) → merge `aac1f3b`（解决 `providers/mod.rs` 冲突，补齐 `acp_client.rs`/`muse_msp.rs` 中的 `per_task_stop_affordance: false`，并将 11 个内置 ACP **Provider** 与 `MuseMspProvider` 全部注册进 `SharedDaemonState::initialize`）。
- 同时合入 `AgentManager` 修复：即使在 `ToolPolicy { unmatched: Allow }` 下，出现多个 `allow` 类型选项时也绝不自动放行。
- 集成树独立验证结果（全部 exit `0`）：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`（含 `acp_and_muse_providers` 12/12 全绿；首轮并发高负载下 `daemon_lifecycle_e2e::supervisor_returns_worker_fatal_when_worker_exits_before_connecting` 偶发 `2.263s > 2s`，重跑全绿）、`cargo check -p lyrel-protocol -p lyrel-crypto -p lyrel-workflows --target wasm32-unknown-unknown`。
- 备注：`MuseMspConfig::expected_schema_fingerprint` 当前使用占位默认值 `DEFAULT_MUSE_SCHEMA_FINGERPRINT`，接入真实 `muse` 版本时需对齐；离线测试未调用真实外部 CLI 或网络。
