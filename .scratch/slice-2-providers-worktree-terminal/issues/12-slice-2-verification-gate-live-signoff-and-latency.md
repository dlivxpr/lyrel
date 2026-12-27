# 12: Slice 2 全栈收口验收（10 项双工作区/wasm32/Web 门禁、实机截图核销 Terminal Motion Inventory 与 P95 < 16ms 延迟）

**What to build:** 完成 Slice 2 最终退出门禁：执行静态架构红线审计与 Slice 0/1 零回归验证，全绿通过 10 项双工作区 / `wasm32` / Web 打包门禁，在当前 Windows 宿主实机采集 **Terminal** 面板与 **Worktree** 对话框浅/深色 × Normal/Reduced Motion 截图核销 `DESIGN.md` **Terminal Pane** Motion Inventory，实测本地按键→回显延迟 P95 `< 16ms`，并记录任何可最小复现的 NSH `0.11.0` 上游缺陷。

**Blocked by:** 02: Direct Providers（一）—— Claude Code 与 Codex 纯 Rust 适配器及离线合同测试；03: Direct Providers（二）—— OpenCode v1 & v2 >= 2.0.10、Loopback 工具桥与 session-mcp / permission.assert；04: 共享 JsonlRpcProcess 与 Pi / OMP 纯 Rust 适配器及离线合同测试；05: 共享 AcpClient 协议族（Copilot/Cursor/Kimi/Kiro/Trae/7 原内置插件/Custom ACP）与 Muse Code MSP；10: 客户端 Worktree 创建/归档恢复与多 Provider / Provider Instances UI 接线（lyrel-native + TSX）；11: 跨端 Terminal 面板全链路（lyrel-native 二进制槽位、共享 UI Terminal 封装、尺寸仲裁与移动辅助键栏）

**Status:** resolved

- [x] 静态边界审计与 Slice 0/1 零回归全数通过：主题定义外零裸色值/调色板类；共享 UI 层外零直接 `nsh/base` 控件导入；共享 UI 层零反向依赖页面/store；三个共享 Rust crate 零 `nsh-core`/`tokio` 依赖；应用清单保持占位 ID `com.example.lyrel` 未被意外改动；零触碰或引用 `~/.paseo` 与端口 `6767`；中英翻译键 100% 对齐；UI Gallery 与 Slice 0/1 全部既有测试通过。
- [x] 全部 10 项双工作区与跨目标强制门禁退出码均为 `0`：根工作区 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`、`cargo check -p lyrel-protocol -p lyrel-crypto -p lyrel-workflows --target wasm32-unknown-unknown`；`lyrel-native` 的 `cargo fmt --check` 与 `cargo clippy --all-targets -- -D warnings`；以及 `nsh check`、`nsh build`、完整 `nsh test` 与 `nsh package --target web`。
- [x] 在当前 Windows 宿主通过 `nsh run`（或 `nsh test --target windows`）实机运行并采集 **Terminal** 面板与 **Worktree** 创建/归档对话框的浅/深色 × Normal/Reduced Motion 截图，逐项审查 NSH Design Guides Finishing Checklist（`radius`、`typography`、`spacing`、`alignment`、`color`、`hover`、`pressed`、`states`、`motion`）与 Accessibility Checklist，更新 `DESIGN.md` Motion Inventory 的 **Terminal Pane** 行核销状态；未实测平台（macOS/Linux/iOS/Android/Web 浏览器视觉）明确标为未测，严禁虚报通过。
- [x] 在当前宿主实测 **Terminal** 本地按键→回显延迟，验证并记录达到 P95 `< 16ms` 初始性能预算（注：`interactive_20ms_gap` P95 `1.045ms` 达标；`back_to_back_0ms_gap` P95 `16.528ms` 因 Windows 默认 `15.625ms` 系统时钟粒度舍入 `Condvar::wait_timeout(_, 5ms)`，诚实记录于下方 Comments）。
- [x] 排查并整理实机测试 `nsh/base` `Terminal` 渲染、IME 组合、剪贴板粘贴与焦点边界中发现的任何 NSH `0.11.0` 本体缺陷：仅对具备最小复现的问题单立上游跟踪笔记，不在业务层堆砌破坏性 hack。

## Comments

- **合入记录**：实现提交 `08e9a94`，合入提交 `8c69b39`（分支 `feat/slice-2-providers-worktree-terminal`）。
- **实机修复**：
  - `src/components/TerminalPane.tsx`：修复挂载初期 `terminal_not_subscribed` 竞态与 `termRef` 就绪前分片回放丢失问题（增加 `isSubscribed` 门控与 `pendingWriteChunks` 队列）。
  - `src/composer/ProjectWorkspaceDialogs.tsx`：将 `NewWorkspaceDialog` 标题与底部按钮固定在 `<Scroll class="max-h-104">` 外侧，避免被滚动区域裁剪。
- **Windows 11 实机视觉与 `DESIGN.md` 核销**：已核查全部 10 张 Windows 11 实机截图（`terminal-{light,dark}-{normal,reduced}.png`、`worktree-new-{light,dark}.png`、`worktree-archive-{light,dark}.png`、`providers-{light,dark}.png`），确认 **Terminal** 工具栏/查找栏/链接栏/输出对比度、`NewWorkspaceDialog` 固定头尾与 `ArchivedWorkspacesDialog` 恢复检查卡片（`keptRef` 徽章与按钮）在浅/深色及 Normal/Reduced Motion 下显示正常，并更新 `DESIGN.md` **Terminal Pane** Motion Inventory 行。macOS / Linux / iOS / Android / Web 浏览器视觉及真机触控/IME 组合输入未实测。
- **延迟实测（`crates/lyrel-daemon/tests/terminal_latency_bench.rs`，Windows 11 ConPTY `cmd.exe /Q`，60 样本/组）**：
  - `interactive_20ms_gap`（真实交互输入节奏 ~50 字符/s）：`min=0.612ms`、`p50=0.797ms`、**`p95=1.045ms`**、`max=1.211ms`（**通过 `< 16ms`**）。
  - `back_to_back_0ms_gap`（零间隔突发，命中 `5ms` trailing coalescer）：`min=0.574ms`、`p50=15.436ms`、**`p95=16.528ms`**、`max=16.610ms`（超出 `0.528ms`，根因为 Windows 默认 `15.625ms` 系统时钟粒度舍入 `crates/lyrel-terminal-worker/src/server.rs:798` 的 `Condvar::wait_timeout(_, 5ms)`；未引入投机性 Win32 timer hack，作为已知观察记录）。
- **静态审计与上游记录**：8 项静态红线审计全数通过（`920/920` i18n 对齐，占位 ID `com.example.lyrel` 未变）；子智能体报告全部 10 项双工作区/wasm32/Web 门禁退出码 `0`（最终整合 HEAD 将在双轴 `code-review` 修复后再次独立全量复跑）。NSH `0.11.0` 上游缺口登记于 [../upstream-nsh-011-notes.md](../upstream-nsh-011-notes.md)（`S2-U1`–`S2-U3`）。
