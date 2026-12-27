# 09: lyrel-daemon Terminal 编排、二进制帧多路复用、Terminal Profiles 与 Fail-Open Shell Agent Hooks

**What to build:** 在 `lyrel-daemon` 中打通客户会话到 `lyrel-terminal-worker` 的全部控制 RPC 与二进制流多路复用，支持 **Terminal profiles** 启动模板、跨重启 `stop --keep-terminals` 接管以及默认关闭、全程 fail-open 的终端内代理活动检测钩子。

**Blocked by:** 08: lyrel-terminal-worker Headless VT（alacritty_terminal）、5ms 合并、64 KiB 分片回放与 4 MiB 多层背压

**Status:** resolved

- [x] 在 `lyrel-daemon` 完整接通协议层既有 10 条入站 / 9 条出站 Terminal Session RPC 与 `0x01`–`0x08` 二进制流多路复用（含 per-client `5ms` 合并器、外层 `64 MiB` 物理连接高水位兜底与 `AuthorizationService` 权限校验），支持 `Resize (0x03)` `intent: "claim" | "update"` 尺寸所有权仲裁与 `stop --keep-terminals` 重启后自动接管存活 worker。
- [x] 支持 **Terminal profiles** 配置、查询与命名启动模板（覆盖 bash、zsh、fish、PowerShell 等常用 shell）。
- [x] 落地 `TerminalActivityTracker` 与 `POST /api/terminal-activity`（校验 `terminalId` 与 token；`working -> idle` 写入 `attentionReason: finished`，`needs-input` 写入 `state: idle` + `attentionReason: needs_input`，聚焦终端清除 attention 而 `Mark as read` 不清除 `needs_input`）。
- [x] `daemon.enableTerminalAgentHooks` 默认 `false`（opt-in），启用后向受管终端注入 `LYREL_TERMINAL_ID`、`LYREL_ACTIVITY_TOKEN`、`LYREL_TERMINAL_ACTIVITY_URL`、`LYREL_HOOK_CLI`（并兼容透传 `PASEO_*`），提供 bash/zsh/fish/PowerShell shell integration 与 Claude / Codex（POSIX + `commandWindows`）/ OpenCode 幂等 marker 安装。
- [x] 提供独立可调用的 fail-open 钩子入口（解析 agent 事件并上报 `/api/terminal-activity`，缺失环境、解析失败或网络不可达均静默退出 `0`，预留 Slice 9 并入 `lyrel hooks` CLI）。
- [x] 通过 `lyrel-daemon` ↔ 真实 `lyrel-terminal-worker` 隔离黑盒集成测试覆盖全部 Terminal RPC、`0x01`–`0x08` 二进制收发、分片回放、双 viewer `claim`/`update` 仲裁、`/api/terminal-activity` 状态转换、fail-open 钩子静默退出 `0` 与 `stop --keep-terminals` 重连恢复；根工作区 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 与共享三 crate `wasm32` 检查全部通过。

## Comments

- 已于 `feat/slice-2-providers-worktree-terminal` 合入 `ticket/09-daemon-terminal-orchestration` (`980f528`) → merge `1f3da88`（零冲突）。
- 集成树独立验证结果（全部 exit `0`）：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`（含 `terminal_orchestration_e2e` 6/6 全绿）、`cargo check -p lyrel-protocol -p lyrel-crypto -p lyrel-workflows --target wasm32-unknown-unknown`，并已重建 `lyrel-daemon` 与 `lyrel-terminal-worker` 可执行文件。
- 审查亮点：`POST /api/terminal-activity` 强制 `Origin` `403`、auth-before-body-parse（`401`/`403`）与常量时间 token 校验；修复 `portable-pty 0.9` Windows ConPTY `killer.kill()` 返回 `raw_os_error() == Some(0)` 误报问题；POSIX PTY/UDS 编译门控通过但未在 POSIX 宿主实机运行。
