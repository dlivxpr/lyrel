# 内置浏览器（WebView 多 Profile、远程代理隧道与 Agent 浏览器工具）与自动化面板（Scripts、Services、Schedules、Workflows）

Type: grilling
Status: open
Blocked by: 03, 04, 07, 12

## Question

如何在 NSH `0.11.0` 中实现对齐 Paseo 的内置浏览器（多 Profile 会话分区、远程主机 SOCKS5 代理隧道、OAuth 弹窗隔离、Guest 键盘边界与 Agent 浏览器自动化 RPC），并构建 **Workspace scripts** / **Services**、**Schedules**、Loops 与纯 Rust Durable **Workflows** 引擎及管理面板？

### 职责边界与参考基线

- **接管模块**：`paseo/packages/desktop/src/features/browser-partition.ts`（及 browser guest preload/proxy/window opens）、`paseo/packages/server/src/server/browser-tools/`、`paseo/packages/protocol/src/browser-automation/`、`paseo/packages/server/src/server/schedule/`、`paseo/packages/protocol/src/{schedule/,loop/}`、`paseo/packages/workflows/src/**`、`paseo/packages/app/src/{schedules/,desktop/,html-frame/}`，以及 `paseo/docs/{architecture.md,browser-capture-harness.md}`。
- **前置依赖**：[Terminal Worker、Git/Worktree/Forge 与 Daemon 后台子系统调研](./03-research-terminal-worker-git-forge-and-daemon-subsystems.md)、[NSH 0.11.0 全平台组件能力边界与 Paseo 客户端全界面映射调研](./04-research-nsh-011-capabilities-and-paseo-ui-surface-mapping.md)、[独立进程 Terminal Worker、Headless VT 回放引擎与跨端 Terminal 桥接架构](./07-detached-terminal-worker-and-vt-engine.md)、[跨平台应用壳层原型验证（Desktop 多窗口/TitleBar/DockArea、Mobile 三栏手势/Sheet 与自托管 Web）](./12-prototype-cross-platform-shell-and-dock-layout.md)。

### 本单待决定的核心架构/设计问题

1. **内置浏览器（In-app Browser）多端架构与能力补齐**：对照 [NSH 0.11.0 全平台组件能力边界与 Paseo 客户端全界面映射调研](./04-research-nsh-011-capabilities-and-paseo-ui-surface-mapping.md) 中 `WebView` 的实际能力边界，决定在 Desktop（WebView2 / WKWebView / WebKitGTK）如何通过 `ext/lyrel-native` 或平台 `#[native_components]` 实现：
   - `(route, profile)` 会话分区（**Default** 与命名 Profile 独立 Cookie/Storage，支持清理与删除，与 `nsh.json` `capabilities.webview` 协调）；
   - 远程 **Host** 单 loopback SOCKS5 代理（复用 `network-tunnel` 二进制帧，每个 Host 一条隧道、多个 Profile 共享端口）；
   - 普通链接与 Shift 点击在工作区打开新标签并继承 Profile，而带 popup 特性/命名窗口/POST 的 OAuth/支付流程保留受控子窗口（`window.opener`、`postMessage`），拦截非法 URL scheme；
   - Guest 优先的键盘边界（`Cmd/Ctrl+T/L/R` 保留给浏览器壳层，其余快捷键先交页面处理再回落宿主；Agent `browser_keypress` 绝不泄漏到宿主 Composer）；
   - Mobile 与自托管 Web 的合理呈现/降级策略。
2. **Agent Browser Automation 工具面**：定义 `browser_new_tab` / `browser_list_tabs` / `browser_keypress` / 导航 / DOM 摘要 / 截图 RPC 与宿主窗口归属表（keyed by `(hostWindow, workspace)`），并与 Daemon 的 browser-tools 开关和权限策略对齐。
3. **Workspace scripts 与 Services 面板**：基于 `lyrel.json`（兼容 `paseo.json`）解析有限脚本与长运行 **Service**，实现端口分配、启动/停止/重启、实时日志流（复用 Terminal Worker 或专用输出）、健康状态观测（`healthy`/`unhealthy`/`null`）以及与 Sidebar **Workspace** 行单槽位告警联动。
4. **Schedules（定时新开 Agent）与 Loops**：实现 cron 调度持久化（`$LYREL_HOME/schedules/` 单文件原子 JSON）、启动停机恢复（cutoff 语义：在 **Plugin** 启动完成后才启动调度，保留停机窗口）、运行记录查看、暂停/恢复/单次执行 UI；并明确原版 `paseo` `v0.22.4` 中无独立 `loop/` 服务端模块（仅 `protocol/src/loop/` 与 `automation.manage` 语义），决定 Loop 是否收束进 `schedule`（`maxRuns`/`expiresAt`）与 `lyrel-workflows`。
5. **纯 Rust `lyrel-workflows` 引擎（对齐 `@getpaseo/workflows`）**：将 subject-keyed durable workflow 状态机、IR、DSL 与 YAML 编译器移植为纯 Rust crate，明确状态持久化、幂等步骤重放与触发器集成边界。

### 约束与交付出口

- **约束**：浏览器 guest 页面必须严禁访问任何宿主特权 API；若 NSH `0.11.0` 原生 `WebView` 无法满足多 Profile 分区或 proxy 挂载，须明确列出是做 `#[native_components]` 平台扩展还是向 `longbridge/nsh` 提议增强，不得含糊假设 `WebView` 已自带 Electron `<webview>` 能力。
- **交付出口**：产出 Browser 分区/代理/键盘/Popup 安全架构设计、Scripts/Services 状态机、Schedules/Loops/Workflows 引擎与 UI 规格，以及自动化浏览器回归测试方案。
