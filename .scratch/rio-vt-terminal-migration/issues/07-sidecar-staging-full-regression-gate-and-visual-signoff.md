# 07: 桌面 Sidecar 同步、全仓多层级防泄漏回归门禁与明暗主题实机视觉验收

**What to build:** 在全部 `rio-vt` 核心引擎、NSH `TerminalEmulatorFactory` 图像终端与 OSC 7 / 133 / 7501 协议切片合入后，重新编译并同步桌面平台暂存目录中的最新 `lyrel` / **Terminal worker** sidecar 二进制，按严禁共享构建缓存并发的规范串行跑通全仓多层级自动化门禁与防泄漏检查，并在本机目标桌面平台启动真实应用，在浅色与深色两套主题下完成 `oh-my-pi` / `pi` 行内 Kitty 图像渲染、键盘焦点无障碍、实时工作目录、最近命令输出复制与 **Program status** 进度/阻塞提示的实机视觉验收与文档闭环。

**Blocked by:** 03: 单写者带内协议应答、主题调色板全链路同步、`oh-my-pi` / `pi` 开箱协商与断线 Kitty 图像快照恢复, 04: OSC 7 / OSC 9;9 实时工作目录同步与分屏目录继承闭环, 05: OSC 133 Command zone 状态流转、`lyrel.terminal.command_output` 查询与“复制最近命令输出”闭环, 06: OSC 7501 Program status 协议接入、多源注意力优先级仲裁与紧凑进度/阻塞提示闭环

**Status:** resolved

- [x] 重新构建最新的 `lyrel` 多角色二进制及 **Terminal worker** sidecar 并同步至本机平台暂存目录，确认桌面应用启动托管 **Daemon** 与脱离式 **Terminal worker** 时加载的均为包含 `rio-vt` 的最新版本二进制，且全仓检索确认不再残留任何对 `alacritty_terminal` 的直接依赖或过期说明。
- [x] 串行执行并通过全部静态与构建门禁：`nsh check`、`nsh build`（含 `--split` 代码分割诊断零告警）、根工作区 `cargo clippy --workspace --all-targets`、原生桥接层 `cargo clippy --all-targets`、以及纯共享协议/加密/工作流包的 `wasm32-unknown-unknown` 编译检查。
- [x] 运行统一验证脚本 `full` 层级（覆盖根工作区 `cargo nextest`、原生桥接层 `cargo test` 与全量 TSX 无头测试）：全部用例通过，且自动泄漏检查确认新增 `.nsh/lyrel-*` 临时目录、残留 `lyrel-daemon` / `lyrel-terminal-worker` 孤儿进程与 `*.profraw` 文件数量均为 `0`。
- [x] 在本机目标平台上运行真实应用，在浅色与深色主题（及开启/关闭减少动态效果）下实机核验并截图检查：① `oh-my-pi` / `pi`（或等效 Kitty `U=1` 与直接放置图像输出）在终端内清晰渲染且无 `U+10EEEE` 乱码、切换 **Tab** / 重连后正常恢复；② OSC 7 目录更新与分屏目录继承；③ OSC 133“复制最近命令输出”菜单与工具栏交互；④ OSC 7501 进度与阻塞提示的对比度、字号间距、悬停/按下/焦点态与键盘可达性。
- [x] 按 NSH Design Guides 收尾检查清单（圆角、排版、间距、对齐、色彩令牌、悬停、按下、空/错/加载态、动效）将本机实机核验结果及未在本机实测的其他平台说明如实登记至 `DESIGN.md` 与本工单评论中。

## 验收记录（2027-01-02 · Windows 11）

- **残余 `alacritty` 审计**：全仓检索（排除 `paseo/` 与历史 `.scratch/`）确认零残余代码/依赖/配置/当前文档引用（仅保留 `docs/adr/0009-*.md` 中的历史迁移背景说明）。
- **Windows Sidecar 与示例插件构建**：已发布构建并暂存 `sidecar/windows/{lyrel.exe, lyrel-daemon.exe, lyrel-terminal-worker.exe}`（`lyrel --version` 输出 `lyrel 0.1.0`，二进制字符串均包含 `rio-vt` / `PI_FORCE_IMAGE_PROTOCOL` 且不含 `alacritty_terminal`），同时完成 `plugin-examples/{host-monitor, git-status}` release 构建。
- **静态与全量回归门禁**：`nsh check`、`nsh build --split`、根工作区与 `ext/lyrel-native` `cargo clippy --all-targets -- -D warnings`、共享 crate 与 `ext/lyrel-native` `wasm32-unknown-unknown` 检查全部 0 告警通过；`scripts/test-suite.ps1 -Tier full` 全量通过（根工作区 `740/740`、`ext/lyrel-native` `183/183`、TSX `561/561` 覆盖 `111` 个测试文件），自动泄漏检查：`new .nsh/lyrel-* dirs=0, new stray procs=0, new *.profraw=0`。
- **Windows 实机视觉与无障碍验收（`1280×800`，Light/Dark × Normal/Reduced Motion）**：通过 `.scratch/rio-vt-terminal-migration/visual_signoff_capture.tsx` 采集并逐张人工核验 10 张 PNG（`01-kitty-images-{light,dark}`、`02-osc7-osc133-feedback-{light,dark}`、`03-osc133-actions-menu-{light,dark}`、`04-osc7501-blocked-perm-progress-{light,dark}`、`05-osc7501-reduced-motion-{light,dark}`）。验收中发现并修复 1 处真实视觉瑕疵：`TerminalPane` 标签按钮为胶囊圆角（`rounded-full`），但外层进度条容器使用了 `rounded-md` 且未内缩，导致底部进度条在胶囊左下弧边探出——已修复为 `rounded-full` 外层裁剪配合 `left-3 right-3 bottom-0.5` 内缩圆角轨道并重拍复检通过。
- **未在本机实测平台**：`macOS`、`Linux`、`iOS`、`Android` 及真实浏览器 `Web` 实机视觉验收未在当前 Windows 宿主机执行，已在 `DESIGN.md` 中如实登记。

## Comments

- 已将 `feat/rio-vt-t07` 通过 `git merge --squash` 无冲突合入集成分支 `feat/rio-vt-terminal-migration`。
- 已将最新 Windows release sidecar（`lyrel.exe`、`lyrel-daemon.exe`、`lyrel-terminal-worker.exe`）同步至 `sidecar/windows/`，并验证 `sidecar/windows/lyrel.exe --version` 输出 `lyrel 0.1.0`。
- 合入后串行复检全部通过：`nsh check`（无类型与原生检查错误）、`nsh build --split`（4.9 MB js / 17.9 MB bytecode / 269 assets，0 报错）、`nsh test src/components/terminal_pane_e2e.test.tsx`（`17/17` 通过）。

### 双轴代码审查修复闭环

- 已通过 `git merge --squash feat/rio-vt-review-fixes` 无冲突合入针对 Standards + Spec 双轴代码审查发现的 11 项修复：
  1. **Worker 稀疏主屏与备用屏追赶快照保真**：重构 `vt.rs` 稀疏主屏与慢客户端 `500` 行备用屏追赶序列化，完整保留双屏、VT 模式、直接放置 Kitty 图像与矮视口防顶出语义，同时追赶模式跳过图像重传。
  2. **Worker IPC 大快照与目录清理治理**：放宽 `framing.rs` / `server.rs` 中 `capture_terminal` 超过 `4 MiB` 滚动历史时的 IPC 帧传输上限，避免 worker 连接被误断；修复 `pty_manager.rs` 按子路径匹配目录清理及 `input_mode.rs` 冗余状态清理。
  3. **Daemon 重启跨进程恢复与多源优先级仲裁**：在 `pty_manager.rs` 与 `activity.rs` 补齐 `ProgramStatus` 与最近退出码快照，经 `restore_worker_state` 支持 `keep_terminals` **Daemon** 重启后无损恢复；并加固 HTTP **Hook** `working` 态不被 OSC 133 `finished` 或 OSC 7501 清理误覆写。
  4. **Daemon 死代码与扩展 RPC 健壮性**：清理 `session_service.rs` 遗留的旧版 `strip_ansi_sequences` 与无用模块导入，收紧 `ws_rpc/terminals.rs` 的 `lyrel.terminal.*` 扩展 RPC 参数与回放模式处理。
  5. **客户端 `RioTerminalSurface` 键盘与图像层加固**：补全 `rio_terminal/keys.rs` 的 Kitty CSI-u 修饰组合键编码矩阵与单测，并在 `emulator.rs` / `mod.rs` 细化图像图集布局与桥接生命周期同步。
  6. **客户端注意力抑制、请求防乱序与统一标签辅助**：在 `TerminalPane.tsx` / `WorkspaceScreen.tsx` / `TerminalToolbar.tsx` / `terminal_utils.ts` / `workspace_tabs_store.ts` 统一 `formatBlockedKindLabel` 与 `normalizeBlockedKind`，为 `command_output` 请求增加递增序号防过期覆盖，修复聚焦终端对来袭 `finished` 注意力的抑制同时保留未聚焦 `finished` 与聚焦 `needs_input`，并修正 `locales/zh-CN.yml` 中文文案。
- **Windows Sidecar 重建与暂存**：已使用 `--release --locked` 重新构建并同步 `sidecar/windows/{lyrel.exe, lyrel-daemon.exe, lyrel-terminal-worker.exe}`（`lyrel --version` 输出 `lyrel 0.1.0`），确认 `plugin-examples/{host-monitor, git-status}` release 二进制齐备。
- **最终串行全量门禁结果**：
  - `cargo clippy --workspace --all-targets -- -D warnings`：0 告警通过。
  - `cargo clippy --manifest-path ext/lyrel-native/Cargo.toml --all-targets -- -D warnings`：0 告警通过。
  - `cargo check --target wasm32-unknown-unknown -p lyrel-protocol -p lyrel-crypto -p lyrel-workflows` 与 `ext/lyrel-native` `wasm32-unknown-unknown`：均通过。
  - `nsh build --split`：通过（`4.9 MB js, 17.9 MB bytecode, 269 assets, 959ms`）。
  - `scripts/test-suite.ps1 -Tier full`：全步 Exit `0`（总耗时 `255.82s`：`nsh-check` `12.81s`、`nsh-build` `2s`、`rust-nextest` `745/745` 通过 / `0` 跳过、`nsh-test` `151.22s` 全量通过；复核 `ext/lyrel-native` `cargo test` `157 + 26 = 183` passed + `ssh_tunnel_integration` 4/4 通过）。
  - **自动防泄漏检查**：`Hygiene: new .nsh/lyrel-* dirs=0, new stray procs=0, new *.profraw=0`。
