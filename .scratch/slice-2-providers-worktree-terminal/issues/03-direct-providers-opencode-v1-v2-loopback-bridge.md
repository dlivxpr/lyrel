# 03: Direct Providers（二）—— OpenCode v1 & v2 >= 2.0.10、Loopback 工具桥与 session-mcp / permission.assert

**What to build:** 让用户在零 Node.js 约束下无缝接入 **OpenCode** v1 与 `v2 >= 2.0.10`：自动复用已有外部健康服务而不误杀、按需拉起受管服务，并通过安全 loopback 工具桥与 `session-mcp` / `permission.assert` 使用 Lyrel 统一工具目录与结构化输出而不污染全局 `mcp.add`。

**Blocked by:** 01: lyrel-daemon 统一 LyrelToolCatalog、/_internal/mcp/agents 适配器、Provider Instances 与分层快照/更新基座

**Status:** resolved

- [x] 实现 **OpenCode** 主版本探测与 `v2 >= 2.0.10` 门禁（拒绝过低 v2 版本），同时支持 v1 与 v2 运行时路径；严格按优先级选择服务（显式 URL → 本地健康已注册外部 v2 服务且绝不杀停或入账本 → 受管 `opencode serve` 登记至 `ManagedProcessLedger`、`60s` 空闲宽限、`30s` 启动超时、`45s` SSE 就绪超时）。
- [x] 实现 v2 `plugin.list` `50ms` 轮询预热（单次 `5s`、总超时 `30s`）；禁用长时易超时的 `session.wait`，改以 HTTP/SSE 事件流结合持久消息日志对账回合终态并维护跨停止累积的取消结算门（cancel settlement gate）。
- [x] 在 `127.0.0.1` 随机端口落地带 `32B` 随机令牌与 `1 MiB` 请求体上限的 `/_internal/opencode` loopback 工具桥，并将极简静态 ESM 桥接包目录部署至 OpenCode 配置插件目录（由 OpenCode 自身加载，Lyrel 零 Node.js），实现 `session-mcp`（绝不写全局 `mcp.add`）、`2.0.29+` `permission.assert`（更低版本直接拒绝 MCP 工具创建）与结构化输出桥接。
- [x] 通过 `lyrel-daemon` 离线 fake HTTP/SSE OpenCode v1 & v2 服务合同测试验证版本门禁、服务选择优先级、外部服务不杀停、`plugin.list` 预热、SSE 事件对账、loopback 桥鉴权、静态 ESM 包部署与 `permission.assert` 门禁；根工作区 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 与共享三 crate `wasm32` 检查全部通过。

## Comments

- 已于 `feat/slice-2-providers-worktree-terminal` 合入 `ticket/03-opencode` (`f4a0c6a`) → merge `f713eac`（解决 `providers/mod.rs` 与 `http_server.rs` 合并冲突，并补齐合入 Ticket 02 后新增的 `AgentCapabilityFlags::per_task_stop_affordance: false`）。
- 确保 `OpenCodeProviderClient` 在加载 `provider_instances` 前注册，使 `extends: "opencode"` 派生实例启动即继承。
- 集成树独立验证结果（全部 exit `0`）：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`（含 `direct_provider_opencode` 12/12 全绿）、`cargo check -p lyrel-protocol -p lyrel-crypto -p lyrel-workflows --target wasm32-unknown-unknown`。
- 离线验证未连接真实外部 OpenCode 服务或公网。
