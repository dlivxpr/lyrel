# 04: OSC 7 / OSC 9;9 实时工作目录同步与分屏目录继承闭环

**What to build:** 打通从终端内 Shell 目录切换到用户界面的完整垂直链路：当 Shell 或命令行工具通过标准 OSC 7 或 Windows Terminal OSC 9;9 上报当前工作目录变更时，脱离式 **Terminal worker** 在严格对齐输出缓冲边界后向 **Daemon** 发送去重的目录变更通知，**Daemon** 更新受管 **Terminal** 元数据与持久化镜像并复用既有 Paseo 兼容的 `terminals_changed` 事件广播给客户端；客户端在 **Terminal** 标签与工具栏实时呈现最新工作目录，且当用户从当前终端触发向右/向下分屏或新建同目录终端时自动继承该实时工作目录（若目录未知或已清空则安全回退至所属 **Workspace** 根目录）。

**Blocked by:** 01: Terminal worker `rio-vt` 核心引擎切换、零解压预算与 LZ4 压缩历史、ConPTY 两阶段缩放与无损快照回放

**Status:** resolved

- [x] **Terminal worker** 监听 `rio-vt` 去重后的工作目录变更（同时覆盖标准 `file://` OSC 7 与 Windows 路径格式的 OSC 9;9，包括空载荷清空目录），在刷新对应槽位输出合并缓冲后向 **Daemon** 发送 `TerminalCwdChanged` 控制消息（含 `revision`），相同目录重复上报不产生冗余通知。
- [x] **Daemon** 接收目录变更后同步更新受管 **Terminal** 的 `cwd` 字段（含 **Daemon** 重启接管所需的列表快照元数据）并广播既有 `terminals_changed` 会话事件，不破坏任何 Paseo `v0.22.4` 线级协议字段契约。
- [x] 客户端 **Terminal** 面板实时消费 `terminals_changed` 中的最新 `cwd`，在工具栏/标签提示中展示当前目录；若本次新增可见目录切换状态变化，对应过渡规则同步登记至 `DESIGN.md` 动效清单且双语文案键 100% 对齐。
- [x] 从某活跃 **Terminal** 发起分屏或同目录新建终端操作时，创建请求优先使用该活跃 **Terminal** 最新同步的非空 `cwd`，为空时自动回退至当前 **Workspace** 根目录。
- [x] **Daemon** WebSocket 黑盒测试与客户端终端面板无头交互测试覆盖 OSC 7 / OSC 9;9 目录更新及分屏目录继承场景并全部通过。

## Comments

- 已通过 `git merge --squash feat/rio-vt-t04` 将 Ticket 04 线性合并至 `feat/rio-vt-terminal-migration`（提交：`feat(terminal): sync live OSC 7 and OSC 9;9 cwd and inherit cwd on split`），已合并解决 `src/components/terminal_pane_e2e.test.tsx` 尾部的增量用例冲突（完整保留 Ticket 02 Kitty `U=1` 测试与 Ticket 04 OSC 7 / OSC 9;9 测试），并修复 `crates/lyrel-terminal-worker/tests/integration/detached_worker_e2e.rs` 中 Windows ConPTY 提前到达的 PTY 帧与 `CreateTerminalResult` 竞态。
- 实现方在特性分支上完成 Rust 工作区 607/607 全量测试及前端端到端回归验证。
- 合并后在集成工作树完成定向验证：
  - `cargo nextest run -p lyrel-terminal-worker`：48/48 通过（含 `osc7_and_osc9_9_track_deduplicate_and_clear_working_directory` 与 `detached_worker_emits_deduplicated_osc7_and_osc9_9_cwd_changes_after_flushed_output`）。
  - `cargo nextest run -p lyrel-daemon -E 'test(terminal_orchestration)'`：8/8 通过（含 `osc7_and_osc9_9_broadcast_terminals_changed_and_survive_daemon_restart`）。
  - `cargo clippy --workspace --all-targets`：通过，零警告。
  - `nsh check`：通过（`lyrel-native` 检查/构建及 TS 严格类型检查零错误）。
  - `nsh build`：通过（产出 `.nsh\out`，1.2s）。
  - `nsh test src/components/terminal_utils.test.ts`：7/7 通过。
  - `nsh test src/components/terminal_pane_e2e.test.tsx`：12/12 通过（涵盖 Ticket 02 Kitty 端到端用例、Ticket 04 Mock 与真实 Daemon+Worker OSC 7 / OSC 9;9 实时目录同步及分屏目录继承用例）。
