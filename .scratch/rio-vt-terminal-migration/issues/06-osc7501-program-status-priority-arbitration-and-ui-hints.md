# 06: OSC 7501 Program status 协议接入、多源注意力优先级仲裁与紧凑进度/阻塞提示闭环

**What to build:** 在双端 `rio-vt` 与单写者应答通道之上端到端接入 OSC 7501 **Program status**（rev 0.4）协议，使运行在本地、容器或远程 SSH **Terminal** 中的编码智能体与构建工具（如 Claude Code、OpenCode、`omp`、`pi`、Terraform、Cargo）能够通过带内转义序列直接汇报 `working`、`blocked`（细分 `permission`、`question`、`auth`）、`done`、`error`、`clear`、进度百分比与提示消息。在 **Daemon** 中建立支持层级路径 `id` 的 **Program status** 记录表，并与既有 `/api/terminal-activity` HTTP **Hook** 及底层 Shell OSC 133 **Command zone** 实现严格的三级状态与注意力优先级融合，同时在客户端 **Terminal** 标签与工具栏紧凑呈现进度与阻塞原因提示。

**Blocked by:** 03: 单写者带内协议应答、主题调色板全链路同步、`oh-my-pi` / `pi` 开箱协商与断线 Kitty 图像快照恢复, 05: OSC 133 Command zone 状态流转、`lyrel.terminal.command_output` 查询与“复制最近命令输出”闭环

**Status:** resolved

- [x] **Terminal worker** 在每个终端实例上启用 `set_program_status_enabled(true)`：子进程发送 `OSC 7501 ; ? ST` 探测时由单写者通道即时返回标准支持声明，子进程上报状态、触发 OSC 133 `A`（`PromptStart`）或执行完全重置（RIS `Reset`）时在刷新输出缓冲后向 **Daemon** 发送 `TerminalProgramStatus` 控制消息。
- [x] **Daemon** 按可选斜杠路径 `id` 维护每终端的结构化 **Program status** 记录表，严格遵守整条记录覆写与生命周期清理规范：`state=clear` 清除目标路径及其子路径记录（无 `id` 时清空全部）；收到 `PromptStart`（OSC 133 `A`）时自动移除所有 `working` 与 `blocked` 记录并保留 `done`/`error`；收到 `Reset`（RIS）时清空全部记录。
- [x] 多源状态与注意力优先级仲裁严格生效：显式程序状态源（OSC 7501 **Program status** 与 `/api/terminal-activity` HTTP **Hook**）同享最高优先级（`Working` -> `working`；`Blocked { permission | question | auth }` -> `idle` + `needs_input`；`Done` / `Error` -> `idle` + `finished`）；底层 OSC 133 `finished`（`D`）事件绝不覆盖或清除当前激活的 `needs_input` 阻塞提醒，也不会在仍有显式 `working` 记录存活时将终端提前标为空闲；聚焦终端清除全部提醒、“标记为已读”仅清除 `finished` 提醒的既有契约保持不变。
- [x] `DaemonTerminalInfo` 与客户端 `TerminalInfoDto` / `TerminalActivityDto` 以向后兼容的可选字段携带当前聚合主 **Program status** 摘要（应用标识、阻塞细分类型、`0–100` 进度、标题与消息提示），既有 Paseo 协议客户端忽略未知可选字段零报错。
- [x] 先在 `DESIGN.md` 登记新增终端状态与进度指示的动效清单条目，再在客户端 **Terminal** 标签与工具栏基于语义主题令牌与共享图标组件紧凑展示进度百分比及阻塞原因提示（开启减少动态效果时禁用连续过渡动画，中英文词典 100% 键对齐，不新建独立侧边大面板）。
- [x] 覆盖 OSC 7501 特性探测、多路径记录覆写、`PromptStart`/RIS 自动清理、与 HTTP **Hook** 及 OSC 133 并发交错仲裁、以及客户端进度与阻塞 UI 展示的黑盒集成测试与无头端到端测试全部通过。

## Comments

- 已通过 `git merge --squash feat/rio-vt-t06` 将 Ticket 06 零冲突线性合并至 `feat/rio-vt-terminal-migration`（提交：`feat(terminal): add OSC 7501 program status, priority arbitration, and compact UI hints`）。
- 合并后在集成工作树完成定向验证：
  - `cargo build -p lyrel-terminal-worker -p lyrel-daemon`：通过。
  - `cargo nextest run -p lyrel-terminal-worker`：58/58 通过（含 `osc7501_query_replies_immediately_and_captures_reports_prompt_start_and_reset` 与 `osc7501_program_status_flushes_output_and_emits_control_messages_in_detached_worker`）。
  - `cargo nextest run -p lyrel-daemon -E 'test(terminal_orchestration) | test(activity)'`：16/16 通过（含 `osc7501_path_records_overwrite_subtree_clear_prompt_start_and_reset`、`osc7501_priority_arbitration_against_osc133_http_hook_focus_and_mark_as_read` 与 `osc7501_program_status_probe_priority_arbitration_and_legacy_compat_e2e`）。
  - `cargo clippy --workspace --all-targets`：通过，零警告。
  - `nsh check`：通过（`lyrel-native` 检查/构建与 TS 严格类型检查零错误）。
  - `nsh build`：通过（产出 `.nsh\out`，931ms）。
  - `cargo clippy --manifest-path ext/lyrel-native/Cargo.toml --all-targets`：通过，零警告。
  - `cargo test --manifest-path ext/lyrel-native/Cargo.toml`：157 单元 + 26 集成 + 4 SSH 隧道场景全部通过。
  - `nsh test src/components/terminal_pane_e2e.test.tsx`：17/17 通过（含客户端 OSC 7501 进度与阻塞原因提示及真实 Daemon+Worker 联调端到端测试）。
  - `nsh test src/components/terminal_utils.test.ts`：8/8 通过（含 OSC 7501 解析、校验、清理与提示格式化单元测试）。
