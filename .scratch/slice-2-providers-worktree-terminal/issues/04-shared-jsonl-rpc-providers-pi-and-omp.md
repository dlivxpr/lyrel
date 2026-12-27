# 04: 共享 JsonlRpcProcess 与 Pi / OMP 纯 Rust 适配器及离线合同测试

**What to build:** 建立可复用的纯 Rust `JsonlRpcProcess` 传输基座，并让用户能够直接运行 **Pi** 与 **OMP** 编码代理，完整支持扩展适配、原生工具注入、纯文本模型图片落盘、`parentSession` 分支式 Rewind 与共享 daemon 安全退出隔离。

**Blocked by:** 01: lyrel-daemon 统一 LyrelToolCatalog、/_internal/mcp/agents 适配器、Provider Instances 与分层快照/更新基座

**Status:** resolved

- [x] 构建可复用纯 Rust `JsonlRpcProcess` 传输基座（行分隔 JSONL stdio 子进程、`shell: false`、控制面 `30s`–`60s` 超时与长回合无超时区分、可配置优雅关闭信号范围）。
- [x] 实现 **Pi** 适配器（驱动 `pi --mode rpc`）：覆盖 11 项扩展的适配器注册表、经生成扩展的 `before_agent_start` 注入系统提示、通过 `get_commands` 自动探测 `builtin:mcp` 与 `pi-mcp-adapter`、`extension_ui_request`/`extension_ui_response` 问答权限映射、中断前先发 `clear_queue` 再发 `abort`、纯文本 **Model** 自动图片落盘转化为 `[Image available at: <path>]` 以及 JSONL 历史导入。
- [x] 实现 **OMP** 适配器（默认禁用一等内置，驱动 `omp --mode rpc-ui`）：声明原生工具支持跳过 `/_internal/mcp/agents` 与 per-agent token，全部宿主工具定义显式携带 `loadMode: "essential"`；支持 `parentSession` 分支式新文件 Rewind、`child_session` **Subagent** 映射、后台异步作业状态监控与 `canStopRuntime()`、未包裹时 `gracefulSignalScope` 限定单进程以避开共享每用户 daemon 误杀，以及从会话目录导入。
- [x] 通过 `lyrel-daemon` 离线 Fake Executable 合同测试覆盖 **Pi** 与 **OMP** 全部协议交互、扩展注册表、MCP 探测、图片落盘、`clear_queue`、`loadMode: "essential"`、`parentSession` 分支 Rewind、`child_session` 与信号范围隔离；根工作区 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 与共享三 crate `wasm32` 检查全部通过。

## Comments

- 已于 `feat/slice-2-providers-worktree-terminal` 合入 `ticket/04-pi-omp` (`3c29ea3`) → merge `5844e44`（解决 `providers/mod.rs` 与 `http_server.rs` 冲突，并补齐 `pi.rs`/`omp.rs` 中 `AgentCapabilityFlags::per_task_stop_affordance: false`）。
- 集成树独立验证结果（全部 exit `0`）：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`（含 `jsonl_rpc_pi_omp` 5/5 全绿）、`cargo check -p lyrel-protocol -p lyrel-crypto -p lyrel-workflows --target wasm32-unknown-unknown`。
- 平台备注：POSIX 进程组隔离真实信号测试按 `#[cfg(unix)]` 门控，Windows 上已覆盖 `effective_signal_scope` 策略逻辑与 `CREATE_NO_WINDOW`/`CREATE_NEW_PROCESS_GROUP` 优雅关闭路径；离线验证未调用真实 `pi`/`omp` 二进制。
