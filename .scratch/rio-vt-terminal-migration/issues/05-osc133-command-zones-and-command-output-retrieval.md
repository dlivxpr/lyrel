# 05: OSC 133 Command zone 状态流转、`lyrel.terminal.command_output` 查询与“复制最近命令输出”闭环

**What to build:** 打通基于 OSC 133 **Command zone** 的普通 Shell 命令生命周期感知与一键命令输出提取全链路：当 Shell 发出 OSC 133 提示符、输入、命令开始与命令结束标记时，**Terminal worker** 上报带退出码与耗时的 `TerminalCommandEvent`，使未配置外部 HTTP **Hook** 的普通 Shell 也能在命令运行期间驱动 **Terminal** `working` 状态并在命令完成且未聚焦时亮起 `finished` 注意力提示；同时由 **Terminal worker** 基于 `rio-vt` 语义命令区直接提供最近一条命令的干净输出读取，经 **Daemon** 新增的四段式扩展 RPC `lyrel.terminal.command_output.request` / `.response`、MCP 只读查询能力与原生桥接 `HostApi` 方法暴露给智能体与前端，并在客户端 **Terminal** 右键上下文菜单及工具栏交付“复制最近命令输出”动作。

**Blocked by:** 01: Terminal worker `rio-vt` 核心引擎切换、零解压预算与 LZ4 压缩历史、ConPTY 两阶段缩放与无损快照回放

**Status:** resolved

- [x] **Terminal worker** 在刷新输出缓冲后向 **Daemon** 发送 `TerminalCommandEvent`（覆盖 `prompt`、`input`、`running`、`finished` 阶段及可选 `exit_code`、`duration_ms` 与 `revision`），并支持按需查询最近一个 **Command zone** 的输出文本、退出码、是否仍在运行以及是否因滚动历史淘汰而截断。
- [x] 在无更高优先级阻塞注意力的情况下，OSC 133 `running` 将受管 **Terminal** 活动状态切为 `working`，`finished` 将其切回 `idle` 并按既有注意力规则触发 `finished` 提醒与 `terminals_changed` / `terminal_attention_required` 广播（同时记录最近退出码）。
- [x] **Daemon** 新增通过四段式扩展标签校验的 `lyrel.terminal.command_output.request` / `lyrel.terminal.command_output.response` WebSocket RPC，并在 MCP 工具目录与执行器中同步提供对应的只读最近命令输出查询能力，授权校验与既有 `capture_terminal` 保持一致。
- [x] 原生桥接层单一薄 `HostApi` 门面导出类型化的最近命令输出查询方法与结果 DTO，生成的 TypeScript 类型声明文档注释完整无告警。
- [x] 客户端在 **Terminal** 右键上下文菜单与工具栏新增“复制最近命令输出”动作（具备完整键盘可达性与无障碍名称，中英文词典 100% 键对齐）：存在命令输出时将不含提示符与命令行的干净输出写入系统剪贴板，尚未产生 OSC 133 命令输出时给出明确的非阻断空态反馈。
- [x] 覆盖 OSC 133 状态流转、软折行与滚入历史后的命令输出提取、扩展 RPC / MCP 查询及前端菜单复制动作的后端黑盒测试与客户端无头测试全部通过。

## Comments

- 已通过 `git merge --squash feat/rio-vt-t05` 将 Ticket 05 线性合并至 `feat/rio-vt-terminal-migration`（已无损解决 `crates/lyrel-terminal-worker` 中 6 处与 Ticket 03 叠加的导入/结构冲突，保留 `VtEventCollector` 对 OSC 7/9;9 与 OSC 133 的双事件收集、`reset()`/`rebuild_clean()` 跨重置保留 `reply_sink` 与默认调色板，以及 `TerminalPane.tsx` 的调色板同步与复制最近命令输出全部能力；提交：`feat(terminal): add OSC 133 command zones, command output RPC/MCP, and copy action`）。
- 合并后在集成工作树完成全套定向验证：
  - `cargo build -p lyrel-terminal-worker -p lyrel-daemon`：通过。
  - `cargo nextest run -p lyrel-protocol -p lyrel-terminal-worker`：121/121 通过（含 `roundtrips_terminal_command_output_extension_messages`、`vt_osc133_tracks_command_phases_exit_code_and_clean_output_across_soft_wrap_and_scrollback`、`worker_e2e_emits_osc133_command_events_after_output_flush_and_answers_get_command_output` 及全部 Ticket 03/04 回归测试）。
  - `cargo nextest run -p lyrel-daemon -E 'test(terminal_orchestration) | test(external_mcp_server)'`：22/22 通过（含 `osc133_command_zone_activity_transitions_ws_rpc_and_mcp_command_output` 与 `terminal_single_responder_palette_sync_env_defaults_kitty_replay_and_plain_capture`）。
  - `cargo clippy --workspace --all-targets`：通过，零警告。
  - `cargo check --target wasm32-unknown-unknown -p lyrel-protocol -p lyrel-crypto -p lyrel-workflows`：通过。
  - `nsh check`：通过（`lyrel-native` 检查/构建与 TS 严格类型检查零错误）。
  - `nsh build`：通过（产出 `.nsh\out`，898ms）。
  - `cargo clippy --manifest-path ext/lyrel-native/Cargo.toml --all-targets`：通过，零警告。
  - `cargo check --manifest-path ext/lyrel-native/Cargo.toml --target wasm32-unknown-unknown`：通过。
  - `cargo test --manifest-path ext/lyrel-native/Cargo.toml`：156 单元 + 26 集成 + 4 SSH 隧道场景全部通过。
  - `nsh test src/components/terminal_pane_e2e.test.tsx`：15/15 通过（含 OSC 133 右键菜单/工具栏/空态反馈复制测试，以及 Kitty 图像恢复、调色板同步与 OSC 7/9;9 实时工作目录回归测试）。
