# 11: Daemon 自动化、终端与插件运行时拆解及模块目录归拢

**What to build:** 完成 **Daemon** 剩余巨石的职责拆解：持久化 **Workflow** 运行时、**Schedule** 服务、**Terminal** 编排服务、**Plugin** 进程运行时与源码安装器。随后把原本平铺在包根的八十余个 **Daemon** 模块按领域归拢到子目录（保持现有公开性，不收紧可见性，CLI 与集成测试可访问的入口不变），并把剩余全部以切片、工单、字母批次命名的 **Daemon** 集成测试与插件 Fake 模块重命名为职责名。

**Blocked by:** 08: Provider 历史会话导入接缝下沉、`AgentManager` 与五大巨型 Provider 适配器拆解, 09: Daemon Git 检出、Worktree、Diff 流与多 Forge 领域拆解, 10: Daemon 访问控制、授权策略与跨机互联对端模块拆解

**Status:** resolved

- [x] **Workflow** 运行时已拆为基于既有元数据表的 SQLite 存储、桥接 `AgentManager` 的智能体步骤执行器、`.lyrel/workflows` 与兼容 `.paseo/triggers` 扫描加载器、状态机恢复调度运行时；**Schedule** 已拆为五段 Cron 解析、持久化存储与就绪门控调度服务。
- [x] **Terminal** 服务已拆为与 **Terminal worker** 通信的 IPC 重连客户端、会话与回放编排、Profile、Shell **Hook**、活动上报模块；终端 Profile 中的旅程工单测试模块已按受测职责重命名。
- [x] **Plugin** 运行时已拆出进程握手与热重载生命周期、`Cargo.toml` 相对路径重写器、本地目录安装与托管 Git 两阶段预览/应用升级；源码中过期的“未来切片/波次”注释已清理。
- [x] **Daemon** 包根模块已按领域子目录归拢，CLI 引用的入口与单二进制集成测试无需额外改动公开性即可编译。
- [x] 剩余切片/工单/字母批次命名的集成测试（外部 MCP 与 OAuth、用量核心与内置源、浏览器工具、**Workspace script**、**Schedule**、**Workflow**、语音核心/听写/实时语音/语音 CLI、六个 **Plugin** 测试、通知与推送、诊断与嵌入式 Web、会话与插件生命周期）及钩子工具插件 Fake 已全部重命名。
- [x] Rust 全量门禁（工作区测试、原生模块测试、全目标 Clippy、共享包 `wasm32` 检查）相对基线无新增失败或警告，且无进程或临时文件泄漏。

## Comments

### Squash 合入摘要

- 来源分支：`refactor/t11-daemon-layout` @ `915d18cab5228c3b5145919f5099d9248da9e4ac`
- 合入目标：`refactor/god-module-and-naming`（基线 `d1f487d6f3b306e4a11ea1ec935a9e3a4d5116cb`）
- 变更范围：仅 `crates/lyrel-daemon/`（137 个文件，+5996 / -5772）及本工单文档；`src/`、`locales/`、`ext/` 零改动。

### 结构拆解与命名核验

- **旧巨石已删除**：`workflows_runtime.rs`、`schedules.rs`、`terminal_service.rs`、`terminal_profiles.rs`、`terminal_hooks.rs`、`terminal_activity.rs`、`test_support/fakes/slice_b_hook_tool.rs` 均确认不存在。
- **模块目录归拢**：`crates/lyrel-daemon/src/` 按领域归拢至 `access/`、`agents/`、`automation/`、`connectivity/`、`fs/`、`git_forge/`、`http/`、`mcp/`、`mcp_tools/`、`plugins/`、`providers/`、`speech/`、`storage/`、`terminals/`、`usage/`、`ws_rpc/`。
- **关键拆分**：
  - `automation/workflows/`：`sqlite_store.rs`（432 行）、`agent_step_executor.rs`（234 行）、`directory_loader.rs`（326 行，保留 `.lyrel/triggers` 与兼容 `.paseo/triggers` 扫描回退）、`runtime.rs`（836 行）。
  - `automation/schedules/`：`cron_parser.rs`（330 行）、`storage.rs`（170 行）、`service.rs`（1483 行）。
  - `terminals/`：`worker_ipc_client.rs`（542 行）、`session_service.rs`（1800 行）、`profiles.rs`（630 行，原旅程工单测试模块已重命名为 `explicit_command_and_shell_discovery_tests`）、`hooks.rs`（458 行）、`activity.rs`（301 行）。
  - `plugins/`：`lifecycle.rs`（1039 行）、`cargo_manifest_rewriter.rs`（262 行）、`git_source_installer.rs`（1211 行）。
- **文件名扫描**：`crates/lyrel-daemon/` 下匹配 `(slice|parity|j0\d|wave)` 的文件名数量为 **0**；21 个集成测试及 `hook_and_tool_plugin.rs` Fake 已重命名为职责名。
- **留待工单 20 字符串清理的细微遗留**：
  - `crates/lyrel-daemon/tests/integration/session_and_plugin_lifecycle_e2e.rs:1592` 的测试函数名 `slice_b_real_host_monitor_and_git_status_plugins_e2e`。
  - `crates/lyrel-daemon/src/plugins/mod.rs:602` 的一行注释提及 `(used by Wave 3 RPC/hooks)`。

### 合入后验证（对比工单 01 基线）

| 检查项 | 结果 | 详情 |
| --- | --- | --- |
| `scripts/test-suite.ps1 -Tier rust` | PASS (exit 0) | 总耗时 99.37s；Hygiene：`new .nsh/lyrel-* dirs=0`, `new stray procs=0`, `new *.profraw=0` |
| `rust-nextest`（工作区） | PASS | **712 passed, 0 failed, 0 skipped**（基线 712/712，24.834s） |
| `ext/lyrel-native` `cargo test` | PASS | 单元测试 **145 passed, 0 failed**；`integration` **26 passed, 0 failed**；`ssh_tunnel_integration` 4/4 scenarios passed（基线 145+26） |
| `cargo clippy --workspace --all-targets` | PASS (exit 0) | 0 警告（8.58s） |
| `cargo clippy --manifest-path ext/lyrel-native/Cargo.toml --all-targets` | PASS (exit 0) | 0 警告（24.33s） |
| `cargo check --manifest-path ext/lyrel-native/Cargo.toml --tests` | PASS (exit 0) | 通过（9.13s） |
| `cargo check --target wasm32-unknown-unknown -p lyrel-protocol -p lyrel-crypto -p lyrel-workflows` | PASS (exit 0) | 通过（0.44s） |
