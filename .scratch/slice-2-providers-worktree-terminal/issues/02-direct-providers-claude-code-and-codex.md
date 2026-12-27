# 02: Direct Providers（一）—— Claude Code 与 Codex 纯 Rust 适配器及离线合同测试

**What to build:** 让用户在零 Node.js 运行时下直接通过 Lyrel 启动、流式交互、控制权限、执行 **Steer** / Rewind / 中断并导入 **Claude Code** 与 **Codex** 历史会话，同时完整守住 OAuth 刷新防误杀、主回合限定中断、超长单行缓冲隔离与新版 Codex 兼容边界。

**Blocked by:** 01: lyrel-daemon 统一 LyrelToolCatalog、/_internal/mcp/agents 适配器、Provider Instances 与分层快照/更新基座

**Status:** resolved

- [x] 零 Node.js 直连实现 **Claude Code** 适配器（驱动 `claude` CLI `stream-json` stdio 控制协议、Windows 下 `shell: false`、支持 `launchWrap`）：清理残留 `CLAUDE_CODE_ENTRYPOINT` 且显式保留 `CLAUDE_AGENT_SDK_VERSION` 以维持 `ai-title` 自动标题；按 CLI 版本探测选择经 stdin control initialize 或 `--mcp-config` 注入 MCP；支持 `fast_mode` / `ultracode` live apply 与 `canStopRuntime()`。
- [x] **Claude Code** `model-discovery`（`10s` 握手超时、临时隔离目录）结束后仅关闭 stdin 并等待最多 `60s` 自行退出，严禁 `SIGKILL` 破坏 OAuth refresh token；声明 `perTaskStopAffordance: true`，仅在主会话回合（`system/init` ↔ `result`）允许中断且中断前撤回排队未读 **Steer**；通过 `command_lifecycle` 归属后台唤醒消息；支持 `~/.claude/projects/` JSONL 按 `1 MiB` 分块导入（子代理 token 取末条 assistant usage 而非累加）。
- [x] 零 Node.js 实现 **Codex** 适配器（驱动 `codex app-server` 行分隔 JSON-RPC stdio，自启动常驻进程登记至 `ManagedProcessLedger`）：支持 `128 MiB` 单行缓冲上限（超限且匹配响应 `id` 时仅令该请求报错而不杀死会话）；优雅退出 `2s` / 强杀 `1s`；仅 `service_tier` 与 `plan_mode` 支持 live apply（旧版 `fast_mode` 由 `AgentManager` 归一，覆盖 `extends: "codex"` 派生实例）。
- [x] **Codex** `turn/steer` 精确携带 `expectedTurnId`；Rewind 通过 `thread/fork` 实现（适配 `0.156.0` 移除 `thread/rollback`）；首 turn 前 `describe_persistence()` 返回 `None`；中断时主动收口未完成 `contextCompaction`；支持自定义 OpenAI-compatible 端点隔离前缀 `lyrel:<provider-id>` 与 rollout JSONL 历史导入。
- [x] 通过 `lyrel-daemon` 离线 Fake Executable + Golden Fixture 合同测试完整覆盖 **Claude Code** 与 **Codex** 的握手、流式、权限/问答、**Steer**/中断、`60s` 退出保护、`128 MiB` 超限单行容错、`thread/fork` 与历史导入场景；根工作区 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 与共享三 crate `wasm32` 检查全部通过。

## Comments

- 已于 `feat/slice-2-providers-worktree-terminal` 合入 `ticket/02-claude-codex` (`36dd2b9`) → merge `d4f0b8b`。
- 集成树独立验证结果（全部 exit `0`）：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`（含 `direct_providers_claude_codex` 12/12 全绿）、`cargo check -p lyrel-protocol -p lyrel-crypto -p lyrel-workflows --target wasm32-unknown-unknown`。
- 审查确认：Claude `model-discovery` 使用 `kill_on_drop(false)` + `wait_clean_exit_no_kill`（绝不调用 `SIGKILL`/`TerminateProcess`），`CLAUDE_CODE_ENTRYPOINT` 经 wrapper 后仍强制清除、`CLAUDE_AGENT_SDK_VERSION` 显式保留；Codex 超长行提取前 `4 KiB` 的 `"id"` 单请求报错而不中断会话，Rewind 使用 `thread/fork`；离线验证未调用真实外部 CLI 或网络。
