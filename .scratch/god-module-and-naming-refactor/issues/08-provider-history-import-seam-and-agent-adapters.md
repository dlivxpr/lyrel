# 08: Provider 历史会话导入接缝下沉、`AgentManager` 与五大巨型 Provider 适配器拆解

**What to build:** 修复 `AgentManager` 绕过抽象、直接硬编码七家外部厂商历史日志格式的问题：把外部历史会话枚举与时间线归约统一放到 `ProviderClient` 接口之后，由各 **Provider** 自己的子模块实现。同时把四千八百行、上百方法的 `AgentManager` 与宽泛的智能体类型集按职责拆解，把 ACP、Pi、OMP、Claude Code、Codex 五个两千至四千行的适配器各自拆成传输、发现、实时会话与历史导入子模块，并重命名智能体与 **Provider** 领域的阶段/对齐测试与 Fake 模块。

**Blocked by:** 07: Daemon MCP 工具目录拆解

**Status:** resolved

- [x] `ProviderClient` 已包含统一的外部历史会话读取与标准化时间线导入契约，原 `AgentManager` 中 Claude、Codex、OpenCode、ACP、Muse、Pi、OMP 七家的归约实现已下沉到各适配器。
- [x] `AgentManager` 与公共类型已拆为模型与接口、前景/生命周期双通道调度与空闲回收、SQLite 持久化、轮次与权限问答协调、会话内跨 **Provider** 热切换、消息队列协调、**Heartbeat** 调度、历史导入协调、流事件归约模块。
- [x] 五个巨型适配器均已按传输、发现、实时会话、流事件翻译与历史导入拆分，OpenCode v1/v2 等上游协议分支完好。
- [x] WebSocket 会话轮次、会话内 **Provider** 切换、**Provider** 协议契约相关测试及 ACP Fake 中的切片号与对齐命名已按受测职责重命名；标识上游真实协议版本的 OMP v19、OpenCode v2.7、Pi v1.12 Fake 命名保持不变。
- [x] 全量 Rust 工作区测试与 Clippy 通过，相对基线无新增失败或警告。

## Comments

### 合入与验证结果

- 分支：`refactor/t08-providers-agents` (`e4b9b0b890208027eebe1f93c4a81e8e00758f21`) 以 squash 方式合入 `refactor/god-module-and-naming`（基线 `a20f3bcddc6a9e6ee157514ae02c198bb028ac87`），无冲突。
- 变更范围：103 个文件，全部位于 `crates/lyrel-daemon/`（另含本工单状态更新）；`src/`、`locales/`、`ext/` 零改动。

#### 结构与契约核验

- 旧巨型文件已删除：`agent_manager.rs`、`agent_types.rs`、`providers/acp_client.rs`、`providers/pi.rs`、`providers/omp.rs`、`providers/claude_code.rs`、`providers/codex.rs` 均不存在。
- `agents/` 拆分模块：`mod.rs`、`model.rs`、`traits.rs`、`manager.rs`、`session_lanes.rs`、`persistence.rs`、`turn_coordinator.rs`、`provider_handoff.rs`、`queue_coordinator.rs`、`heartbeat_scheduler.rs`、`history_import.rs`、`stream_reducer.rs`。
  - 注：`agent_timeline.rs`、`agent_skills.rs`、`agent_subscriptions.rs` 暂保留在 `crates/lyrel-daemon/src/` 根路径，并通过 `agents/mod.rs` 重导出为 `timeline`、`skills`、`subscriptions`，留待工单 11 统一归组。
- `providers/` 拆分模块：`history_common.rs`、`acp/{mod,ndjson_transport,provider,session,terminal_manager,vendor_quirks,vendor_specs,history_import}.rs`、`claude_code/{mod,provider,session,stream_events,history_import}.rs`、`codex/{mod,provider,session,stream_events,history_import}.rs`、`omp/{mod,provider,session,stream_events,history_import}.rs`、`pi/{mod,extensions,provider,session,stream_events,history_import}.rs`、`opencode/history_import.rs`；`muse_msp.rs` / `claude_code/provider.rs` / `codex/provider.rs` / `omp/provider.rs` / `pi/provider.rs` 实现 `ProviderClient::import_session_history`。
- 测试与 Fake 重命名：`fake_acp_parity.rs` → `fake_acp_agent.rs`、`slice1_ticket04_ws_e2e.rs` → `agent_session_turn_ws_e2e.rs`、`in_chat_switching_parity.rs` → `in_session_provider_switching_e2e.rs`、`providers_paseo_parity.rs` → `provider_wire_contracts_and_catalog_e2e.rs`；旧名均已移除，`fake_omp_v19.rs`、`fake_opencode_v27.rs`、`fake_pi_v1_12.rs` 保持未改。
- 分层检查：`agents/` 与 `providers/` 下零 `crate::http`、`crate::ws_rpc`、`OutboundSender` 引用（仅 `providers/opencode/bridge.rs` 保留自身回环桥接所需的 `axum::http`）。

#### 门禁命令结果（对比工单 01 基线）

| 检查项 | 结果 | 对比基线 |
| --- | --- | --- |
| `cargo clippy --workspace --all-targets` | PASS (exit 0, 0 警告, 9.09s) | 持平（0 警告） |
| `cargo nextest run --workspace` | PASS (exit 0, **712 passed, 0 failed, 0 skipped**, 24.816s) | 持平（712/712 passed, 0 failed） |
| Hygiene | `.nsh/lyrel-*` = 0，`*.profraw` = 0 | 持平（0 泄漏） |
