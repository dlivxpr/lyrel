# 02: 协议斜杠模块解耦、CLI 命令域拆解与单一 RPC 客户端合并

**What to build:** 在保持所有 WebSocket 线级报文标签与 CLI 命令、参数、隐藏兼容别名及退出码完全不变的前提下，消除纯 Rust 协议包与命令行前端中的历史批次巨石和误用命名。协议层把现役唯一的 `schedule/*` 协议从历史斜杠兼容域中独立为正式的 **Schedule** 协议子域，只把未实现的 `chat/*` 与 `loop/*` 留在明确命名的废弃斜杠兼容子域，并拆开兼容到期登记表与 `lyrel.*` 扩展标签校验器；CLI 层把按切片批次堆砌的管理命令域和误用 **Workflow** 命名的日常命令集按真实命令职责拆解，把两套重复的 WebSocket 握手客户端合并为唯一的 **Daemon** RPC 客户端，并重命名协议与 CLI 下的切片与对齐批次集成测试。

**Blocked by:** 01: 测试与视觉基线、重构集成分支

**Status:** resolved

- [x] 协议包内 `schedule/*` 入站与出站定义已归入独立的 **Schedule** 会话协议子域，`chat/*` 与 `loop/*` 归入废弃斜杠兼容子域，所有 JSON `type` 标签字符串零变更，**Daemon** 侧分发与授权匹配同步对齐。
- [x] 兼容到期登记表与扩展命名校验器已分离，CLI 隐藏 `worktree` 别名的兼容登记标识在协议包与 CLI 间一致。
- [x] CLI 的批次扩展命令模块与误用 `workflow` 命名的命令模块已移除，按隐式目录打开、**Daemon** 生命周期、**Agent session**、**Workspace** 与 **Project**、**Terminal** 与 **Workspace script**、**Schedule** 与 **Heartbeat**、**Provider** 与 **Usage report**、**Connected host** 与 **Hub**、访问控制与认证授权、**Plugin**（含脚手架生成）、语音拆为独立职责子模块。
- [x] 两套重复实现目标解析与 `hello -> challenge -> proof` 握手的 RPC 客户端已合并为单一 **Daemon** RPC 客户端，流式订阅、通用请求与 **Heartbeat** 归属能力无损保留。
- [x] 协议包五个切片编号的协议契约测试与 CLI 两个批次/对齐命名的黑盒测试已按受测职责重命名，Paseo `v0.22.4` 黄金基准 JSON 样本保持不变。
- [x] 共享纯 Rust 包 `wasm32-unknown-unknown` 检查、协议与 CLI 全量测试、工作区 Clippy 通过，且相对基线无新增失败或警告。

## Comments

### Squash 合入记录

- 源分支/提交：`refactor/t02-protocol-cli` @ `4808d6bc3ae79f730800a39f4319e66cdd4aeaba`
- 合入目标：`refactor/god-module-and-naming`（`git merge --squash`，零冲突）
- 主要结构变更：
  - `lyrel-protocol`：拆出 `session/schedules.rs`（`schedule/*`）与 `session/deprecated_slash_compat.rs`（`chat/*`、`loop/*`），分离 `compat_registry.rs` 与 `extension_tags.rs`；5 个切片协议测试重命名为按职责命名（`access_and_hosts_contracts.rs`、`browser_and_automation_contracts.rs`、`mcp_tunnels_and_usage_contracts.rs`、`plugins_and_auth_contracts.rs`、`voice_and_speech_contracts.rs`）。
  - `lyrel-cli`：按职责拆出 `src/commands/` 下 11 个命令子模块及 `plugin_scaffold.rs`、`mod.rs`；合并 RPC 客户端为单一 `src/daemon_rpc_client.rs`；2 个黑盒测试重命名为 `cli_admin_and_automation_blackbox.rs` 与 `cli_command_contracts_blackbox.rs`。
  - `lyrel-daemon`：同步更新对新协议路径的导入与分发引用（10 个源码文件 + `slice6_ticket04_schedules_e2e.rs`）。
- 已确认删除旧文件：`crates/lyrel-protocol/src/session/legacy_slash.rs`、`crates/lyrel-protocol/src/compat.rs`、`crates/lyrel-cli/src/extended_cmds.rs`、`crates/lyrel-cli/src/workflow_cmds.rs`、`crates/lyrel-cli/src/extended_rpc.rs`、`crates/lyrel-cli/src/rpc_client.rs`（均不存在）。

### 合入后验证（对比工单 01 基线：0 失败、0 警告）

| 检查项 | 结果 | 备注 |
| --- | --- | --- |
| `cargo check --target wasm32-unknown-unknown -p lyrel-protocol -p lyrel-crypto -p lyrel-workflows` | PASS (exit 0) | 0 警告，0.42s |
| `cargo clippy --workspace --all-targets` | PASS (exit 0) | 0 警告，10.49s |
| `cargo nextest run -p lyrel-protocol -p lyrel-cli -p lyrel-daemon` | PASS (exit 0) | **653 passed, 0 failed, 0 skipped**（25.362s），含 `slice_b_real_host_monitor_and_git_status_plugins_e2e` 与全部 `protocol_audit` / 契约 / 黑盒测试 |
| 卫生检查 | PASS | `.nsh/lyrel-*` 目录数 = 0，`*.profraw` 文件数 = 0 |
| 不变量核对 | PASS | `schedule/*`、`chat/*`、`loop/*` 线级 JSON 标签零变更；Paseo 黄金基准样本无改动；`COMPAT(worktreeCli)` 标识在 `compat_registry.rs`、`cli.rs`、`commands/workspace_project.rs` 间一致；`hello -> challenge -> proof` 握手仅存于 `daemon_rpc_client.rs` |
