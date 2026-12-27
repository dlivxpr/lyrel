# 内置浏览器（WebView 多 Profile、远程代理隧道与 Agent 浏览器工具）与自动化面板（Scripts、Services、Schedules、Workflows）

Type: grilling
Status: resolved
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

## Answer

本单（Q1–Q6）已全部确认定稿，已在 [DESIGN.md](../../../DESIGN.md) 登记浏览器与自动化面板 Motion Inventory，明确了基于平台原生组件补齐 NSH `0.11.0` `WebView` 缺口的路径以及 Scripts/Services/Schedules/Workflows 全栈规格。

### 1. In-App Browser 多端架构与原生补齐方案

- **NSH `0.11.0` `<WebView>` 能力边界**：[调研 04](../research/04-nsh-011-capabilities-and-paseo-ui-surface-mapping.md) 实证内置 `<WebView>` 不支持多 Profile 分区、SOCKS5 代理、`window.open` popup 隔离、guest 键盘拦截与跨平台可信输入（`sendInput` 仅 macOS 支持 4 键）。
- **分层落地策略**：
  - **Desktop（`macos`/`windows`/`linux`）**：在 `ext/lyrel-native` 通过 `#[native_components(macos/windows/linux)]` 封装平台原生 WebView（macOS `WKWebsiteDataStore(forIdentifier:)` + `WKWebViewConfiguration.proxyConfigurations` / Windows WebView2 独立 `userDataFolder` + `--proxy-server=socks5://` / Linux WebKitGTK `WebKitNetworkSession`），完整实现：
    1. `(route, profile)` 会话分区（Default 与命名 Profile 独立 Cookie/Storage，支持清理与删除）；
    2. 普通链接与 Shift 点击在工作区新开标签并继承 Profile；带 popup 特性/命名窗口/POST 的 OAuth/支付流保留受控子窗口（`window.opener`/`postMessage`），拦截非法 URL scheme；
    3. Guest-first 键盘隔离（`Cmd/Ctrl+T/L/R` 留给浏览器壳层，其余先交页面再回落宿主；Agent `browser_keypress` 绝不泄漏至宿主 Composer）；
    4. Guest 页面零访问任何宿主特权 API。
  - **Mobile 与自托管 Web**：诚实降级——Mobile 用 NSH `<WebView>` 只读预览或 `openUrl` 系统浏览器；Web 走新标签 `openUrl`。
  - **切片顺序**：早期切片用 NSH `<WebView>` 承载 HTML Frame 只读预览；内置浏览器切片再交付完整 `#[native_components]`（并视情况向上游 `longbridge/nsh` 提议多 Profile/代理能力增强）。

### 2. 远程 Host 单 loopback SOCKS5 代理隧道与 SSRF 防线

- `ext/lyrel-native` 按远程 **Host** 启动唯一本地 `127.0.0.1:<ephemeralPort>` SOCKS5 代理，底层复用单条 `network-tunnel` 16B 二进制帧多路复用隧道，同 **Host** 下多个浏览器 Profile 共享端口。
- Daemon 侧 `network-tunnel` 在 DNS 解析后逐 IP 强制阻断云元数据与链路本地地址（`169.254.0.0/16`、`100.100.100.200/32`、`fe80::/10`、`fd00:ec2::254/128`、`::ffff:0:0/96` 映射 IPv4 及 `metadata.google.internal`/`metadata.goog`），并支持按 `principalId`/`sessionId`/`credentialId` 实时吊销。

### 3. Agent Browser Automation 23 工具面

- 完整实现 Paseo `v0.22.4` 全部 **23 个**内部 Agent 浏览器工具（`browser_list_hosts`、标签页 3 个、导航 4 个、`snapshot`/`screenshot`/`logs`/`wait`、交互 9 个、`resize`/`evaluate`，永不暴露给外部 `/mcp`）。
- 宿主窗口归属表严格按 `(hostWindow, workspace)` 键控；沿用 Daemon 发起 `browser.automation.execute.request`（全协议唯一严格拒绝未知字段的对象）的反向 RPC；强制 URL 仅限 `http:`/`https:`、元素引用匹配 `/^@e\d+$/`、`browser_screenshot` 剥离 `dataBase64` 转 inline `image/png` block。

### 4. Workspace scripts 与 Services 面板

- 解析 `lyrel.json`（兼容回退 `paseo.json`）中的有限 **Workspace script** 与长运行 **Service**，支持 `servicePorts`（`range` / `portScript`）端口分配、启动/停止/重启、实时输出流（复用 `lyrel-terminal-worker` 或专用输出流）。
- `ScriptHealthMonitor`（`3s` 轮询、`500ms` 超时、`5s` 宽限、连续 `2` 次失败转 `unhealthy`）直接驱动 Sidebar **Workspace** 行单槽位告警，并衔接 Service 隧道开关（[票据 18](./18-external-mcp-server-tunnels-and-usage-monitoring.md)）。

### 5. Schedules 持久化调度与 Loop 语义收束

- **Schedules**：单文件原子 JSON 存于 `$LYREL_HOME/schedules/<8hex>.json`（防目录穿越），5 字段 cron + IANA 时区/DST 二分查找 + `1000ms` tick，`(name, targetIdentity)` 幂等去重；**严格在全部插件启动完成后才启用调度器**，执行停机恢复（`recoverInterruptedRuns` + `sweepOrphanedSchedules`），面板支持创建/编辑/暂停/恢复/单次执行/日志查看。
- **Loop 与 `everyMs` 决策**：鉴于 Paseo `v0.22.4` 已无独立 `loop/` 服务端模块，将循环调度收束至 **`schedule`（`maxRuns` + `expiresAt`）与 `lyrel-workflows`**；对 `schedule.everyMs` 仅保留 wire 解析兼容（`COMPAT(scheduleEveryMs)` 标注 `2027-01-17`），新建 UI 统一走标准 5 字段 cron。

### 6. 纯 Rust `crates/lyrel-workflows` Durable 状态机引擎（`wasm32`-clean）

- 共享纯 Rust crate `crates/lyrel-workflows` 保持零闭包、零 `eval`、零 OS 依赖（可编译至 `wasm32-unknown-unknown` 供客户端做 YAML/IR 校验与预览）：
  - 支持 5 种 `StepIR`（`agent` / `integration` / `wait_workflow` / `gate` / `sleep`）、纯数据 `ExprNode` AST、业务 `outcome` 与 `engineResult`（`timed_out`/`skipped`/`max_loops_exceeded` 绝不落入 `*`）严格分离；
  - 执行静态环安全性定理验证（移除所有 `maxLoops >= 1` + 非自指 `onMaxLoopsExceeded` 节点后剩余子图必为 DAG）与 4 种冲突策略（`signal`/`queue`/`ignore`/`cancel_previous`）；
  - 提供 YAML 编译器（支持多状态与单状态 Hub trigger 简写 + snake/camelCase），Daemon 侧经窄存储/时钟/执行器 trait 注入 SQLite 持久化与 `60s` parked 重试。

### 7. 回归测试方案

1. **Browser 安全与自动化回归**：验证多 Profile Cookie 隔离与清理、远程 SOCKS5 经 `network-tunnel` SSRF 阻断云元数据 IP、OAuth popup `window.opener` 保持与非法 scheme 拦截、guest 键盘隔离不泄向 Composer，以及 23 个自动化工具反向 RPC 契约测试。
2. **Automation & Workflows 测试**：cron DST 跳变单测、插件启动前不提前触发调度 cutoff 测试、`lyrel-workflows` 环安全性与 `wasm32` 编译测试、以及 Scripts/Services 健康状态切换 UI 测试。

## Comments

- **2026-12-28 — 实施完成并已合入本地 `main`（保持 `resolved`）**：[Slice 6 spec](../../slice-6-in-app-browser-and-automation/spec.md) 全部 12 张实施票据（`01`–`12`）与双轴 `code-review` 修复轮（原集成分支 `feat/slice-6-in-app-browser-and-automation` @ `15fc5f0`，实机修复 `e4b7684`，审查修复 `872538d` / `b86df2d`）已通过本地 squash merge 合入 `main`（提交 `a3152f2`）；`cargo fmt`/`clippy`/`cargo test --workspace`/`wasm32`/`ext/lyrel-native` fmt & clippy & test/`nsh check`/`nsh build`/`nsh package --target web`（17.5 MB）均 exit `0`（全量 `nsh test` `371/374`，3 个并发时序抖动用例单独复跑全部通过：`terminal_pane_e2e` 2/2、`rich_composer_e2e` 4/4；审查修复后定向回归 30/30、`slice6_ticket04_schedules_e2e` 6/6、`redaction_tests` 1/1 通过），Windows 11 实机 `nsh test --target windows src/automation/slice6_visual_capture.test.tsx` 5/5 通过且 14 张 PNG（含 WebView2 双隔离分区加载 `/healthz` `navOk:2` 及 `javascript:alert(1)` 拦截）已高分复核并更新 [DESIGN.md](../../../DESIGN.md)；上游 NSH `0.11.0` 约束见 [upstream-nsh-011-notes.md](../../slice-6-in-app-browser-and-automation/upstream-nsh-011-notes.md)。局部待续项（`BrowserAutomationDispatcher` 22 命令自动接线与 Workspace Scripts 原始日志快照 RPC）及未测平台（`macOS WKWebView`、`Linux WebKitGTK`、`iOS`/`Android` 真机、实时 Web 浏览器视觉、公网站点/OAuth IdP）均已如实标注。相关临时分支、worktree 与会话中间冗余文件已清理；未推送远端、未开 PR。
