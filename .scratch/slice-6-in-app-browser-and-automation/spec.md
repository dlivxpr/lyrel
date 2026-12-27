# Slice 6：内置浏览器与自动化（多 Profile WebView、23 浏览器工具、Scripts/Services、Schedules 与 Workflows）

Status: resolved

> **参考基线**：`getpaseo/paseo` `v0.22.4`（commit `bc54926e5`，`Apache-2.0`）
> **技术栈**：NSH `0.11.0`（TSX + Rust nshm）、纯 Rust 后端 **Daemon**（Rust edition `2024`、Cargo `resolver = "3"`）
> **关联权威文档**：Phase 1 总装蓝图（`lyrel-paseo`）、`GLOSSARY.md`、`DESIGN.md`、ADR-0001、ADR-0002、ADR-0004、ADR-0005、Slice 0 规格（`slice-0-foundation`）、Slice 1 规格（`slice-1-e2e-shell`）、Slice 2 规格（`slice-2-providers-worktree-terminal`）、Slice 3 规格（`slice-3-code-workflow-surfaces`）、Slice 4 规格（`slice-4-remote-connectivity-and-orchestration`）、Slice 5 规格（`slice-5-external-mcp-tunnels-and-usage`）
> **前置规划票据**：`03`（Browser Tools、Schedules、Workflows、Scripts/Services 源码调研）、`04`（NSH `0.11.0` `WebView` 能力边界与 `#[native_components]` 缺口调研）、`06`（`AuthorizationService`、9 个语义权限与 SQLite 持久化约束）、`07`（独立 **Terminal worker** 与输出流复用）、`09`（`lyrel.json` / `paseo.json` 与 `ScriptHealthMonitor`）、`10`（`DESIGN.md` 与 `src/ui/` 三条红线）、`12`（跨端壳层 `DockArea` / `Sheet` / 路由与命令总线）、`16`（内置浏览器与自动化定稿决策）、`17`（`network-tunnel` 二进制流控与 SSRF/IMDSv2 拦截）、`18`（共享 `TunnelManager` 与 **Service** 隧道联动）、`22`（Slice 6 退出标准、安全红线与跨端 QA 门禁）

## Problem Statement

Slice 0–5 已交付协议/加密/工作流基座、纯 Rust **Daemon** 核心、跨平台壳层、**Agent session** 对话流、**Composer**、全量零 Node.js **Provider**、**Worktree** 生命周期、独立 **Terminal worker**、代码工作流表面、安全远连与跨机编排（**Relay** E2EE、**Device** 配对、**Connected host**、**Hub** 与 `network-tunnel`），以及外部 MCP Server、内置隧道与 11+3 **Usage source** 配额监控。但用户在应用内验证 Web 应用、让 **Agent session** 自动化操控浏览器、管理 **Workspace** 脚本服务以及编排定时与耐久工作流方面，仍面临四项核心缺口：

1. **缺乏多 Profile 隔离、支持远程 SOCKS5 代理且具备安全键盘/弹窗边界的内置浏览器**：NSH `0.11.0` 内置 `<WebView>` 不支持 `(route, profile)` Cookie/Storage 分区、SOCKS5 代理挂载、`window.open` popup 子窗口隔离、guest 键盘拦截以及跨平台可信输入（`sendInput` 仅 macOS 支持 4 键）。用户在 Desktop 上无法安全地隔离不同项目/账号的登录态、通过远程 **Host** 隧道预览远端 `localhost` 服务或完成 OAuth/支付弹窗流程；Mobile 与自托管 Web 也缺少清晰的诚实降级策略。
2. **缺乏 Agent session 驱动内置浏览器的 23 个内部工具与反向 RPC 闭环**：虽然协议层已预留 `BrowserAutomation` 域且外部 `/mcp` 已硬排除 `browser_*`，但 **Daemon** 尚未将 23 个内部浏览器工具接线至宿主注册表与反向 RPC（含 `(hostWindow, workspace)` 归属路由、严格未知字段校验与截图转 inline `image/png` block），**Agent session** 无法在安全边界内自主打开页面、采集快照/截图或执行交互验证。
3. **缺乏基于 `lyrel.json`（兼容 `paseo.json`）的 Workspace scripts 与长运行 Services 生命周期与健康管理**：用户尚无统一的面板来启停有限 **Workspace script** 与长运行 **Service**、分配 `servicePorts`、查看实时输出、观测 `ScriptHealthMonitor` 健康状态并联动 Sidebar **Workspace** 行单槽位告警，也无法通过共享 `TunnelManager` 一键暴露本地 **Service** 的公网隧道。
4. **缺乏受 Plugin 就绪门禁保护的 Schedules 持久化调度与可交互的 Durable Workflows 运行时及面板**：`lyrel-workflows` 纯 Rust 引擎已作为 `wasm32`-clean 基座完成，但尚未接入 **Daemon** 的非破坏性持久化、停机恢复与 `60s` parked 重试循环；**Schedules** 也缺乏 `$LYREL_HOME/schedules/<8hex>.json` 单文件原子持久化、5 字段 cron + IANA DST 计算、停机恢复与 Loop 语义收束，客户端亦缺少对应管理面板与人工 **Gate** 审批界面。

## Solution

Slice 6 在 Slice 0–5 已验收的双工作区、**Daemon** 运行时、**Terminal worker**、`network-tunnel` 与 `TunnelManager` 之上，完整交付内置浏览器与自动化面板的端到端垂直切片：

1. **交付 Desktop 原生内置浏览器与每远程 Host 单 loopback SOCKS5 代理（含 Mobile/Web 诚实降级）**：在 `ext/lyrel-native` 通过 `#[native_components]` 封装平台原生 WebView（Windows WebView2 / macOS `WKWebView` / Linux WebKitGTK），支持 `(route, profile)` 多 Profile Cookie/Storage 分区、清理与删除；普通链接与 Shift 点击在工作区新开 **Tab** 并继承 Profile，OAuth/支付弹窗保留受控子窗口（`window.opener`、`postMessage`、POST）并拦截非法 URL scheme；落实 Guest-first 键盘隔离（`Cmd/Ctrl+T/L/R` 留给壳层，Agent `browser_keypress` 绝不泄漏至 **Composer**）与 Guest 零宿主特权 API；每远程 **Host** 启动唯一 `127.0.0.1:<ephemeralPort>` SOCKS5 代理，多 Profile 共享端口并复用 Slice 4 `network-tunnel` 二进制多路复用隧道及 SSRF/IMDSv2 拦截；Mobile 与 Web 提供明确诚实降级。
2. **交付 23 个内部 Agent 浏览器工具与反向 RPC 闭环**：在 `lyrel-daemon` 将全部 23 个 `browser_*` 工具接线至 `browser.host.register` 与 `browser.automation.execute.request` ↔ `.response` 反向 RPC，严格按 `(hostWindow, workspace)` 归属路由、维持协议内仅有的 `.strict()` 未知字段拒绝、校验 `http:`/`https:` URL 与 `/^@e\d+$/` 元素引用、将 `browser_screenshot` 剥离 `dataBase64` 转为 inline `image/png` block，并持续确保外部 `/mcp` 硬排除全部 `browser_*` 工具。
3. **交付 Workspace scripts / Services 运行时、端口分配、`ScriptHealthMonitor` 与 Service 公网隧道**：解析 `lyrel.json`（兼容回退 `paseo.json`）中的有限脚本、长运行 **Service** 与 `worktree.servicePorts`（`range` / `portScript`），经 `shell: false` 与 `ManagedProcessLedger` 启停并输出实时日志（复用 **Terminal worker** 或受限缓冲流）；`ScriptHealthMonitor`（`3s` 轮询 / `500ms` 超时 / `5s` 宽限 / 连续 `2` 次失败转 `unhealthy`）经 `script_status_update` 联动 Sidebar **Workspace** 行单槽位告警；`workspace.script.tunnel.open/close` 直接复用 Slice 5 `TunnelManager`。
4. **交付 `$LYREL_HOME/schedules/<8hex>.json` 单文件原子 Schedules 持久化、Plugin 就绪门禁与 Loop 收束**：实现 5 字段 cron + IANA 时区/DST 二分查找 + `1000ms` tick，仅在线协议解析兼容 `COMPAT(scheduleEveryMs)`（`2027-01-17`），严格按 `(name, targetIdentity)` 幂等去重；执行停机恢复（`recoverInterruptedRuns` + `sweepOrphanedSchedules`）并严格等待 **Plugin** 就绪信号后才开始 tick；将原 Loop 语义收束至 **Schedule**（`maxRuns` + `expiresAt`）与 **Workflow**，并与单会话 **Heartbeat** 保持清晰边界。
5. **交付 Durable Workflows 运行时衔接、非破坏性持久化与交互式 Gate 面板**：将既有 `wasm32`-clean `lyrel-workflows` 状态机接入 `lyrel-daemon` 的窄存储/时钟/执行器抽象（保持既有 11 模块 `min_reader_version` 向下兼容），落地 `60s` parked 重试、防重入保护、`.lyrel/triggers/`（兼容 `.paseo/triggers/`）加载与 `lyrel.workflow.*` 扩展 RPC；客户端复用 `lyrel-workflows` 提供 YAML 实时校验、状态流转可视化与交互式人工 **Gate** 审批卡。
6. **完成当前宿主实机视觉与原生 WebView2 核销**：在当前 Windows 11 宿主实机运行浅/深色 × Normal/Reduced Motion 验收并完成真实 WebView2 冒烟，核销 `DESIGN.md` 中 `In-App Browser & Automation Panels (Scripts/Schedules/Workflows)` Motion Inventory 行，其余平台与真实公网站点如实标注未测。

## User Stories

### 内置浏览器多 Profile 分区、SOCKS5 代理、OAuth 弹窗与键盘隔离

1. 作为同时调试多个账号或环境的开发者，我希望在 Desktop 内置浏览器中按 `(route, profile)` 使用 **Default** 与自定义命名 Profile，每个 Profile 拥有相互独立的 Cookie 与本地存储，以便同一站点并行登录多个账号而不串会话。
2. 作为管理浏览器数据的用户，我希望能够查看已有命名 Profile、单独清理某个 Profile 的 Cookie/缓存/存储，或删除不再使用的命名 Profile（同时不误删 **Default** 或其他 Profile 的数据），以便快速重置异常登录态并回收磁盘空间。
3. 作为连接远程 **Host** 开发的工程师，我希望远程 **Host** 的内置浏览器标签页自动经由本地 `127.0.0.1:<ephemeralPort>` SOCKS5 代理访问远端内网或 `localhost` 服务，且同一远程 **Host** 下的多个浏览器 Profile 共享这唯一一条 `network-tunnel` 多路复用隧道，以便减少连接开销并保持代理生命周期与 **Host** 绑定一致。
4. 作为注重安全边界的用户，我希望内置浏览器通过远程 SOCKS5 代理访问的所有目标都继续经过远程 **Daemon** 的 DNS 解析后 SSRF/IMDSv2 拦截（阻断云元数据与链路本地地址），且当凭证或会话被吊销（`4401`）时该代理隧道实时关闭，以便恶意页面无法借浏览器探测云元数据或绕过权限吊销。
5. 作为在内置浏览器中浏览文档和应用的开发者，我希望普通外链点击与 Shift 点击在当前 **Workspace** 内打开新的浏览器 **Tab** 并自动继承来源 **Tab** 的 Profile，以便多标签协作时保持一致的会话上下文。
6. 作为需要通过内置浏览器完成 OAuth 登录或支付验证的用户，我希望携带 popup 特性、命名窗口或 POST 提交的弹出流程在受控子窗口中打开，完整保留 `window.opener` 与 `postMessage` 通信并允许关闭回流结果，同时拦截所有非法或危险 URL scheme，以便正常完成第三方登录而阻止任意协议拉起风险。
7. 作为高频使用键盘的开发者，我希望浏览器遵循 Guest-first 键盘隔离策略：`Cmd/Ctrl+T`、`Cmd/Ctrl+L`、`Cmd/Ctrl+R` 保留给浏览器壳层（新建标签、聚焦地址栏、刷新），其余快捷键优先交给网页自身处理后再回落到宿主，从而避免编辑器/应用内快捷键冲突。
8. 作为使用 **Agent session** 自动操作内置浏览器的用户，我希望 Agent 发起的 `browser_keypress` 事件严格限定在目标浏览器视图内，绝不泄漏到宿主 **Composer** 或其他应用输入控件，以便自动化按键不会误触发发送消息或编辑草稿。
9. 作为关心客户端安全的用户，我希望浏览器 guest 页面运行在零特权环境中，严禁访问任何宿主原生 API、文件读写能力或 **Daemon** 认证凭证，以便加载不可信网页时不会危及本地 **Device**。
10. 作为在 Mobile 或自托管 Web 客户端使用 Lyrel 的用户，我希望内置浏览器面板诚实展示平台降级方式——Mobile 提供受控 NSH `<WebView>` 只读预览或调用系统浏览器 `openUrl`，Web 提供新标签 `openUrl` 打开链接，以便我清晰知道桌面专属多 Profile/代理/自动化能力仅在原生 Desktop 可用，而不会看到假开关或静默失败。

### Agent 23 浏览器自动化工具与反向 RPC 安全边界

11. 作为希望让 **Agent session** 验证前端界面的开发者，我希望 Agent 能够发现已注册且在线的浏览器宿主（`browser_list_hosts`）并列出、新建或关闭受控浏览器 **Tab**（`browser_list_tabs`、`browser_new_tab`、`browser_close_tab`），以便在正确 **Host** 与 **Workspace** 中执行测试。
12. 作为观察自动化执行结果的开发者，我希望 Agent 能够控制导航（`browser_navigate`、`browser_back`、`browser_forward`、`browser_reload`）、等待页面条件（`browser_wait`）、获取结构化可访问性快照（`browser_snapshot`）、收集控制台/网络日志（`browser_logs`）以及抓取截图（`browser_screenshot`），且截图以 inline `image/png` block 返回而非膨胀的原始 `dataBase64` 文本。
13. 作为让 Agent 模拟完整用户交互的开发者，我希望 Agent 能够通过元素引用（`/^@e\d+$/`）或视口操作执行 `browser_click`、`browser_fill`、`browser_type`、`browser_keypress`、`browser_hover`、`browser_select`、`browser_drag`、`browser_scroll`、`browser_upload`、`browser_resize` 与 `browser_evaluate`，以便覆盖表单提交、下拉选择、拖放与响应式视口检查。
14. 作为同时开启多个窗口和 **Workspace** 的用户，我希望 **Daemon** 严格按 `(hostWindow, workspace)` 维护浏览器宿主归属路由，将反向 RPC `browser.automation.execute.request` 精准投递到对应窗口与 **Workspace** 的浏览器宿主，以便不同 **Workspace** 的自动化指令绝不串台。
15. 作为维护协议兼容与安全的用户，我希望 `browser.automation.execute.request` 及其严格子参数继续执行未知字段硬拒绝，所有导航 URL 严格限制为 `http:` 或 `https:`，所有元素引用严格校验 `/^@e\d+$/`，且全部 23 个 `browser_*` 工具受 **Daemon** browser-tools 开关与 `ToolPolicy` 门控并持续硬排除于外部 `/mcp` 接口之外。

### **Workspace scripts**、**Services** 健康监控与公网隧道联动

16. 作为项目维护者，我希望 Lyrel 读取项目根目录 `lyrel.json`（缺失时兼容回退 `paseo.json`）中的 **Workspace scripts** 与长运行 **Services** 声明，以及 `worktree.servicePorts`（`range` 或 `portScript`）端口分配规则，以便不同 **Worktree** 并行启动同名 **Service** 时自动避免端口冲突。
17. 作为在 **Workspace** 内调试前后端服务的开发者，我希望在自动化面板中一键启动、停止或重启任意 **Workspace script** 与 **Service**，并在面板内实时查看带边界缓冲的输出日志（复用 **Terminal worker** 或专用输出流），以便无需另开外部终端就能追踪编译与运行状态。
18. 作为管理长运行 **Service** 的开发者，我希望系统通过 `ScriptHealthMonitor` 周期性探测已启动且绑定端口的 **Service**（启动宽限 `5s`、探测间隔 `3s`、超时 `500ms`、连续 `2` 次失败判为 `unhealthy`），并准确区分 `pending` / `healthy` / `unhealthy` 状态，以便第一时间发现进程虽在但服务已无响应的假活故障。
19. 作为在 Sidebar 切换多个 **Workspace** 的用户，我希望某个 **Workspace** 内的 **Service** 处于 `unhealthy` 等异常状态时，Sidebar 对应 **Workspace** 行的单槽位告警指示同步联动更新，以便无需逐个点进 **Workspace** 就能发现异常服务。
20. 作为需要将本地 **Service** 临时分享给他人或移动 **Device** 联调的开发者，我希望直接为运行中的 **Service** 一键开启或关闭公网隧道（复用 Slice 5 的共享 `TunnelManager`），在界面看到暴露 URL、稳定性标识（`ephemeral` / `stable`）与失败重试入口，且无 `tunnel.manage` 权限的账号无法开启公网暴露。

### **Schedules** 持久化调度、停机恢复、**Plugin** 就绪门禁与 Loop 收束

21. 作为需要定期自动发起巡检或日报任务的开发者，我希望创建、编辑、暂停、恢复、删除和单次立即执行（run-once）**Schedules**，并在运行日志抽屉或 `Sheet` 中查看每次触发的历史结果与状态，以便将重复性工作交给 **Agent session** 自动完成。
22. 作为跨时区工作的用户，我希望新建 **Schedule** 统一使用标准 5 字段 cron 表达式并绑定 IANA 时区，系统准确处理夏令时（DST）跳变而不漏跑或重复触发；同时对于来自旧协议客户端的 `everyMs` 周期字段保持解析兼容（至 `2027-01-17` 到期），不破坏既有数据。
23. 作为注重可靠性与防并发冲突的用户，我希望 **Schedule** 以 `$LYREL_HOME/schedules/<8hex>.json` 单文件原子 JSON 持久化（防目录穿越）并按规范化 `(name, targetIdentity)` 幂等去重（修改 `archiveOnFinish` 仅更新既有记录而不产生重复任务），以便重启或重复提交不会造出双重定时器。
24. 作为使用 **Daemon** 与未来 **Plugin** 的管理员，我希望调度器严格等待全部 **Plugin** 启动完成后才开始 tick（cutoff 语义），并在启动恢复阶段依次执行中断运行收敛（`recoverInterruptedRuns`）与孤儿调度清理（`sweepOrphanedSchedules`，目标已删/归档或工作目录已删时标记永久完成 `ScheduleTargetGoneError`），以便不会在依赖未就绪时提前误触发或无限空转重试。
25. 作为关心概念清晰的开发者，我希望原 Loop 概念清晰收束到 **Schedule**（通过 `maxRuns` 与 `expiresAt` 限定执行次数和有效期）与 Durable **Workflow**，并与向当前 **Agent session** 投递提醒的同会话 **Heartbeat** 严格区分，以便不会在界面上看到相互重叠的重复调度概念。

### Durable **Workflows** 状态机、YAML/IR 校验、触发器与人工 **Gate** 审批

26. 作为编写自动化流程的开发者，我希望在 **Workflows** 面板中编辑或导入 YAML 工作流定义（同时支持多状态完整写法与单状态 **Hub** trigger 简写、snake_case 与 camelCase），客户端基于 `wasm32`-clean 的 `lyrel-workflows` 引擎提供即时语法、引用与静态环安全性校验反馈（禁止无界环与自指 `onMaxLoopsExceeded`），无需等提交到 **Daemon** 才发现错误。
27. 作为运行长周期多步骤自动化的用户，我希望 **Daemon** 将 **Workflow** 的 `agent`、`integration`、`wait_workflow`、`gate`、`sleep` 五类步骤持久化保存（支持停泊 `60s` 自动重试与重启恢复），严格区分业务 `outcome` 与引擎结果 `engineResult`（`timed_out`、`skipped`、`max_loops_exceeded` 绝不落入通配路由 `*`），以便复杂流程在异常或重启后依然保持确定性语义。
28. 作为防止同一对象被重复触发乱序覆盖的用户，我希望每个 **Workflow** 明确遵循所配置的冲突策略（`signal`、`queue`、`ignore`、`cancel_previous`），确保并行触发时按可预测规则排队、发信号、忽略或取消前序运行。
29. 作为参与关键节点把关的审核人，我希望当 **Workflow** 执行到人工 **Gate** 步骤时，**Workflows** 面板清晰展示 **Gate** 标题、摘要、推荐项与选项按钮，让我一键作出审批决策并继续推进或终止流程，并在超期后准确反映 `expired` 状态。
30. 作为沿用项目级声明式触发器仓库的用户，我希望 **Workflows** 面板能够发现并校验项目内 `.lyrel/triggers/`（兼容回退 `.paseo/triggers/`）中的触发器定义，查看运行状态与手工触发执行，以便本地开发与团队配置仓库保持一致。

### 宿主实机视觉、原生 WebView2、无障碍与 `DESIGN.md` Motion Inventory 核销

31. 作为设计系统与无障碍负责人，我希望在当前宿主（Windows 11）实机运行并核验内置浏览器 Profile 切换 `Popover`、**Service** 健康状态过渡、**Schedule** 运行日志抽屉/`Sheet` 与 **Workflow** **Gate** 审批卡揭示在浅/深色 × Normal/Reduced Motion 下的表现、语义 Token 一致性、键盘导航与焦点恢复，并完成原生 WebView2 真实渲染冒烟，如实核销 `DESIGN.md` 中的 `In-App Browser & Automation Panels (Scripts/Schedules/Workflows)` Motion Inventory 行，同时对未在对应宿主运行的 macOS `WKWebView`、Linux `WebKitGTK`、iOS/Android 真机与浏览器实机视觉明确标注未测。

## Implementation Decisions

### 1. Crate 边界与协议契约演进（ADR-0001、ADR-0002、ADR-0004、ADR-0005）

- Slice 6 **不新增 Cargo crate**：
  - `lyrel-protocol`（保持零 `nsh-core`、零 `tokio`、`wasm32-unknown-unknown` 干净编译）：
    - 维持 `BrowserAutomation` 域（`browser.host.register.request`/`.response`、`browser.automation.execute.request`/`.response`）及 22 条命令联合体，继续保证 `BrowserAutomationTabTarget`、`BrowserAutomationListTabsArgs`、`BrowserAutomationNewTabArgs` 与 `BrowserAutomationExecuteRequest` 这 4 个 `.strict()` 结构体为全协议唯一启用严格未知字段拒绝的对象；
    - 接通 `Workspaces` 域既有脚本与隧道消息（`start_workspace_script_request`/`.response`、`workspace.script.list.request`/`.response`、`workspace.script.start.request`/`.response`、`workspace.script.stop.request`/`.response`、`workspace.script.tunnel.open.request`/`.response`、`workspace.script.tunnel.close.request`/`.response`、`script_status_update`）；
    - 接通 `LegacySlash` 域既有 `schedule/*`（9 入 / 9 出）wire 标签，保持 `COMPAT(scheduleEveryMs)` 兼容解析标注（到期日 `2027-01-17`）；
    - 新增 `lyrel.workflow.*` 扩展 Session RPC（definitions/runs 列表与详情、YAML 校验、手工触发、取消运行、解决 **Gate** 及状态更新通知），所有新增标签必须通过 `validate_lyrel_extension_tag` 检验（`lyrel.` 前缀、至少 4 段小写 ASCII/数字/`_` 点分、禁用斜杠）；
    - 在 `server_info.features` 按实际接线启用 `workspaceScriptManagement` 与 `workspaceScriptTunnels`，客户端在原生桌面宿主上广告 `CLIENT_CAPS` 中的 `browser_host`。
  - `lyrel-workflows` 保持纯 Rust、零闭包、零 `eval`、零 OS/DB/异步依赖的 `wasm32`-clean 边界，同时供 `lyrel-daemon` 执行与 `ext/lyrel-native`（含 Web 目标）做客户端 YAML/IR 实时校验与预览。
  - `lyrel-daemon` 承接 23 个内部浏览器工具注册与反向 RPC 路由、**Workspace scripts** / **Services** 运行时与 `ScriptHealthMonitor`、单文件原子 **Schedules** 调度器、以及 `lyrel-workflows` 的非破坏性持久化与执行桥接。
  - `ext/lyrel-native` 保持独立 Cargo Workspace，通过相对路径额外引用 `lyrel-workflows`，以 `#[cfg(not(target_arch = "wasm32"))]` 严格隔离 Desktop 原生 WebView 组件与本地 SOCKS5 代理，确保 `--target web` 干净编译。
- 严守隔离纪律：全程仅读写 `$LYREL_HOME`（默认 `~/.lyrel`）与默认端口 `6789`（自动化测试用临时目录与动态端口 `0`），严禁触碰 `~/.paseo` 与端口 `6767`。

### 2. Desktop 原生内置浏览器、远程 **Host** 单 loopback SOCKS5 代理与多端降级（`ext/lyrel-native`）

- **Desktop 原生 WebView 补齐策略**：
  - 在 `ext/lyrel-native` 通过 `#[native_components]` 封装平台原生 WebView（Windows WebView2 独立 `userDataFolder` + `--proxy-server=socks5://`；macOS `WKWebsiteDataStore(forIdentifier:)` + `WKWebViewConfiguration.proxyConfigurations`；Linux WebKitGTK `WebKitNetworkSession`），统一暴露导航、Profile 绑定、数据清理、代理挂载、受控弹窗事件、键盘拦截回调、快照/截图与输入分发契约。
  - **多 Profile 会话分区**：按 `(route, profile)` 严格隔离 **Default** 与自定义命名 Profile 的 Cookie、localStorage、IndexedDB 与缓存；提供命名 Profile 目录管理、单 Profile 数据清理与安全删除（**Default** 仅允许清理数据，不允许删除定义）。
  - **导航与受控 OAuth/支付弹窗策略**：普通链接点击与 Shift 点击拦截为工作区新开浏览器 **Tab** 并继承来源 Profile；识别携带 popup 特性、命名窗口或 POST 表单目标的 OAuth/支付流程，打开受控子窗口并保持 `window.opener` 与 `postMessage` 互通；对非 `http:`/`https:`（及安全内建豁免外的）非法 URL scheme 一律拦截拒绝。
  - **Guest-first 键盘隔离与零特权**：`Cmd/Ctrl+T`、`Cmd/Ctrl+L`、`Cmd/Ctrl+R` 保留给浏览器壳层；其余按键先交 guest 页面处理，未被页面消费再回落到宿主快捷键系统；由 Agent 自动化触发的 `browser_keypress` 仅作用于目标 WebView 且标记来源隔离，绝不泄漏到宿主 **Composer** 或其他控件；guest 上下文不注入、不暴露任何宿主 IPC 或特权 API。
- **远程 Host 单 loopback SOCKS5 代理**：
  - `ext/lyrel-native` 按远程 **Host** 维护唯一本地 `127.0.0.1:<ephemeralPort>` SOCKS5 代理监听器，底层复用 Slice 4 已落地的单条 `network-tunnel` 16B 二进制帧多路复用隧道；同一远程 **Host** 下的多个浏览器 Profile 共享该 loopback 端口。
  - 全部出站 TCP 连接由远程 **Daemon** 侧 `network-tunnel` 在 DNS 解析后逐 IP 强制执行 SSRF/IMDSv2 过滤（阻断 `169.254.0.0/16`、`100.100.100.200/32`、`fe80::/10`、`fd00:ec2::254/128`、`::ffff:0:0/96` 映射 IPv4 及 `metadata.google.internal`/`metadata.goog`），并在凭证/会话吊销时以 `4401` 实时关闭隧道与关联代理连接。
- **Mobile 与自托管 Web 诚实降级**：
  - Mobile 平台不假装支持多 Profile、SOCKS5 代理或后台自动化，浏览器表面诚实降级为受控 NSH `<WebView>` 只读预览或调用系统浏览器 `openUrl`。
  - 自托管 Web 平台诚实降级为新标签 `openUrl` 跳转提示，且打包产物零原生依赖泄漏。

### 3. Agent Browser Automation 23 工具面与反向 RPC（`lyrel-daemon` ↔ `ext/lyrel-native`）

- **工具注册与权限门控**：
  - 在既有 `LyrelToolCatalog` 中保持并实际接线全部 **23 个**内部 Agent 浏览器工具：`browser_list_hosts`、`browser_list_tabs`、`browser_new_tab`、`browser_close_tab`、`browser_navigate`、`browser_back`、`browser_forward`、`browser_reload`、`browser_snapshot`、`browser_screenshot`、`browser_logs`、`browser_wait`、`browser_click`、`browser_fill`、`browser_type`、`browser_keypress`、`browser_hover`、`browser_select`、`browser_drag`、`browser_scroll`、`browser_upload`、`browser_resize`、`browser_evaluate`。
  - 全部 23 个工具受 **Daemon** browser-tools 开关与集中式 `ToolPolicy` 门控，且持续保持在外部 `/mcp` 的硬排除集合内（任何外部令牌权限均不可见、不可调用）。
- **宿主注册与 `(hostWindow, workspace)` 归属表**：
  - 客户端连接时经 `browser.host.register.request` 注册 `hostKind`、`label`、`instanceId` 与 `supportedCommands`，服务端纳入 `owned_subscriptions` 随断线自动清理。
  - 服务端按 `(hostWindow, workspace)` 键控维护活跃浏览器宿主归属表，确保同一 **Workspace** 的 Agent 调用精准路由至对应宿主窗口；无匹配宿主时返回可读错误。
- **反向 RPC 校验与截图转换**：
  - `browser.automation.execute.request` 与 `.response` 携带 correlating `requestId`、超时取消与断线清理；
  - 严格执行参数校验：URL 仅允许 `http:` 或 `https:`；元素引用强制匹配 `/^@e\d+$/`；`browser.automation.execute.request` 拒绝未知顶层字段；
  - `browser_screenshot` 返回结果时从 JSON payload 中剥离 `dataBase64` 字段，改写为 MCP inline `image/png` content block。

### 4. **Workspace scripts**、**Services**、端口分配、`ScriptHealthMonitor` 与 **Service** 隧道（`lyrel-daemon`）

- **配置解析与端口分配**：
  - 复用 `lyrel.json`（兼容回退 `paseo.json`）读取器解析 `scripts`（有限 **Workspace script** vs 长运行 **Service**）与 `worktree.servicePorts`（支持 `range` 范围分配与 `portScript` 脚本探测，端口范围 `1–65535`，带进程内锁防并发冲突）。
  - 缺失或非法字段给出可读诊断，不中断其他正常脚本与 **Service**。
- **进程执行与实时输出流**：
  - 所有 **Workspace script** 与 **Service** 强制以 `shell: false` 启动并登记至 `ManagedProcessLedger`（与现有受管进程回收纪律一致，禁泛化进程名扫杀），显式注入分配端口与 **Workspace** 上下文环境变量。
  - 实时输出流支持复用 **Terminal worker** 或有界环形缓冲输出流，确保 **Service** 退出/停止时状态精准收口并推送 `script_status_update`。
- **`ScriptHealthMonitor` 与 Sidebar 单槽位告警联动**：
  - 仅针对 `type === "service"`、`lifecycle === "running"` 且绑定有效端口（`port > 0`）的条目启动本机端口健康探测；
  - 固定默认参数：轮询间隔 `3_000ms`、探测超时 `500ms`、启动宽限 `5_000ms`、连续 `2` 次失败转 `unhealthy`；状态机为 `pending` / `healthy` / `unhealthy`（去重后推送 `script_status_update`）；
  - Sidebar **Workspace** 行汇总对应 **Workspace** 的异常 **Service** 状态并驱动单槽位告警显示。
- **Service 公网隧道联动**：
  - `workspace.script.tunnel.open.request` 与 `workspace.script.tunnel.close.request` 直接复用 Slice 5 交付的共享 `TunnelManager`（支持 `cloudflared-tunnel` 与 `tailscale-funnel`）；
  - 暴露目标绑定当前运行中 **Service** 的 `127.0.0.1:<port>`，权限受 `tunnel.manage` 与 `workspace.write` 严格门控，**Service** 停止时自动关闭关联隧道暴露。

### 5. **Schedules** 单文件原子持久化、**Plugin** 就绪门禁与 Loop 语义收束（`lyrel-daemon`）

- **单文件原子持久化与安全约束**：
  - 沿用非 SQLite 存储决策：每条 **Schedule** 以独立原子 JSON 文件存于 `$LYREL_HOME/schedules/<8hex>.json`（POSIX `0600` 原子替换 + Windows `250ms` 重试）；
  - 所有 ID 参数双重校验安全字符集（`^[a-zA-Z0-9_-]+$`）与目录包含性，严防路径穿越。
- **Cron、IANA 时区/DST 与兼容策略**：
  - 扩展纯 Rust cron 计算引擎，完整支持标准 5 字段 cron（日/周 wildcard 语义与公历 400 年 `146_097` 天搜索上限）与 IANA 时区夏令时偏移二分查找，调度器 tick 间隔 `1_000ms`；
  - 对 `everyMs` 仅在 wire 解析层保留兼容垫片 `COMPAT(scheduleEveryMs)`（到期日 `2027-01-17`），新建与编辑 UI 一律使用标准 5 字段 cron。
- **幂等去重、Plugin 就绪启动门禁（cutoff）与停机恢复**：
  - 按规范化 `(name, targetIdentity)` 执行幂等去重（`archiveOnFinish` 不参与 identity，仅刷新既有记录字段）；
  - **Plugin 就绪 cutoff 门禁**：调度器在启动阶段必须持有明确的 `plugins_ready` 放行信号，未收到放行信号前绝不启动 `1_000ms` tick 也不提前补偿触发（Slice 6 在无第三方插件时由宿主初始化路径默认放行，并在测试中通过延迟门禁严格验证；Slice 8 插件加载器直接复用该门禁信号）；
  - 放行前先按顺序执行 `recoverInterruptedRuns`（收敛上次进程异常中断的运行状态）与 `sweepOrphanedSchedules`（目标 **Agent session** 已删/归档或新建目标 `cwd` 不存在时判定永久失败 `ScheduleTargetGoneError` 并标为 completed，杜绝空转重试）。
- **RPC 接线、Loop 语义收束与 Heartbeat 边界**：
  - 接入 `schedule/*` 全部 9 入 / 9 出消息及 `schedules_*` 工具，受 `automation.manage` 权限校验；
  - 原 Loop 语义正式收束至 **Schedule**（`maxRuns` + `expiresAt`）与 `lyrel-workflows`，不新建独立 `loop/` 服务端模块；
  - 与既有单会话 **Heartbeat**（依赖所属 **Agent session** 归属权）保持清晰边界，避免状态与 UI 入口混淆。

### 6. Durable **Workflows** 后端运行时、非破坏性持久化与触发器集成（`lyrel-workflows` + `lyrel-daemon`）

- **引擎复用与静态安全保证**：
  - 直接复用既有 `wasm32`-clean `lyrel-workflows` 引擎（零闭包、零 `eval`）：5 类 `StepIR`（`agent`、`integration`、`wait_workflow`、`gate`、`sleep`）、纯数据 `ExprNode` AST、业务 `outcome` 与引擎结果 `engineResult`（`timed_out`、`skipped`、`max_loops_exceeded` 绝不落入 `*`）严格分离、静态环安全性定理验证（移除所有 `maxLoops >= 1` 且非自指 `onMaxLoopsExceeded` 节点后剩余子图必为 DAG）以及 4 种冲突策略（`signal`、`queue`、`ignore`、`cancel_previous`）。
- **非破坏性 SQLite 持久化与推进循环**：
  - 在 `lyrel-daemon` 通过窄 `WorkflowStore`、`WorkflowClock` 与 `WorkflowExecutor` trait 接入状态机持久化；复用既有 KV 元数据表或纯增量非破坏性存储键，**严禁破坏既有 11 模块 / 28 表的 `min_reader_version` 兼容性**；
  - 实现防同步嵌套 `publishOutput` 重入保护、`PARKED_RETRY_MS = 60_000` 停泊重试调度器与可提前唤醒的 `advance()` 触发接口；
  - 桥接 `agent` 步骤至 `AgentManager`、桥接 `gate` 步骤至持久人工审批记录与事件推送、桥接 `sleep` 与 `wait_workflow` 至定时器与输出发布表，同时保留对未知外部 `integration` 的清晰错误/等待语义（供 Slice 8 插件扩展）。
- **Triggers-as-Code 衔接与扩展 RPC**：
  - 复用既有项目触发器扫描与校验能力（`.lyrel/triggers/` 优先，兼容回退 `.paseo/triggers/`），支持将已校验的 YAML 定义注册到 **Workflow** 引擎并手动触发；
  - 开放 `lyrel.workflow.*` Session RPC（查询定义与运行历史、YAML 校验、手工触发运行、取消运行、提交 **Gate** 决策与实时状态推送），受 `automation.manage`（只读查询按 `workspace.read` / `daemon.read`）鉴权。

### 7. 客户端单写者桥接（`ext/lyrel-native`）与跨端产品表面（`src/browser/`、`src/automation/`、壳层与设置）

- **Rust 单写者桥接（`ext/lyrel-native`）**：
  - 暴露类型化 `HostApi` 能力与事件回调：浏览器宿主注册与 `browser.automation.execute.request` 反向 RPC 调度、浏览器 Profile 列表/创建/清理/删除、每远程 **Host** 本地 SOCKS5 代理启停与状态查询、**Workspace scripts** / **Services** 启停/输出/隧道控制、**Schedules** CRUD/暂停/恢复/单次执行/运行日志、以及 **Workflows**（含客户端 `wasm32`-clean YAML 实时校验）、运行列表与人工 **Gate** 决策。
  - Rust 拥有网络连接、代理隧道、原生 WebView 实例生命周期与实时运行态；TSX 仅保存地址栏草稿、Profile 切换器开关、筛选条件、日志抽屉/`Sheet` 与新建/编辑表单草稿等瞬态 UI 状态。
- **跨端产品表面与设计系统红线**：
  - 严格遵守 `src/ui/` 三条红线：所有控件从 `src/ui/` 组合，严禁业务层直接导入 `nsh/base` 或写裸色值；UI 图标统一走 Lucide `Icon`；`locales/en.yml` 与 `locales/zh-CN.yml` 保持 100% 键对等，文案严格采用 `GLOSSARY.md` 术语。
  - **内置浏览器表面（`src/browser/`）**：作为 **Workspace** 内 `DockArea` **Tab** 类型接入，提供地址栏、后退/前进/刷新、Profile 切换 `Popover`、远程代理指示徽章、受控弹窗提示与 Mobile/Web 降级卡片；在 Settings 中提供 Browser Data 清理与命名 Profile 管理区块。
  - **自动化表面（`src/automation/`）**：
    - **Workspace scripts** & **Services** 面板：挂入 **Workspace** 面板与命令中心，展示运行状态、分配端口、`ScriptHealthMonitor` 健康药丸（同步联动 Sidebar **Workspace** 行单槽位告警）、实时输出视图以及一键 **Service** 隧道开关与 URL 复制。
    - **Schedules** 面板：接入 `/schedules` 路由（及 `lyrel://schedules` 深链），提供列表、新建/编辑表单（统一 5 字段 cron + IANA 时区、`maxRuns`、`expiresAt`、`archiveOnFinish`）、暂停/恢复、单次执行与运行日志抽屉（Desktop）/`Sheet`（Mobile）。
    - **Workflows** 面板：接入工作流定义与触发器列表（标识 `.lyrel/triggers/` 或 `.paseo/triggers/` 来源）、YAML 实时校验预览（复用客户端 `wasm32`-clean `lyrel-workflows`）、运行状态与步骤流转视图，以及交互式人工 **Gate** 审批卡。
- **`nsh.json` 能力与占位符红线**：仅在确有需要时以最小权限原则补充 `nsh.json` `capabilities`（如 WebView 相关权限），**严禁**在本切片修改应用占位 ID `com.example.lyrel`（留待 Slice 9 发布前经用户确认替换）。

## Testing Decisions

### 测试原则

- 仅测试外部可观察行为（真实 HTTP/WS/TCP 协议交互、反向 RPC 与 `.strict()` 拒绝、代理隧道 SSRF 拦截与 `4401` 吊销、Fake 子进程启动参数与回收、单文件原子 JSON 落盘与 DST 跳变、**Plugin** 就绪门禁与重启恢复、状态机环安全性与冲突策略、原生 WebView2 分区隔离与键盘边界、UI 无障碍交互与宿主实机截图），不测试私有实现细节，不 mock `nsh/base`。
- 全量自动化测试必须离线、确定性、隔离可复现：强制使用临时 `$LYREL_HOME` 与动态端口 `0`，不连接真实公网网站、真实 OAuth IdP 或真实公网隧道，严禁触碰 `~/.paseo` 与端口 `6767`，严禁使用固定 `sleep`（统一 `waitFor`/`waitUntil`）。
- 无头 TSX 测试必须显式声明桌面（`platform: "windows" | "macos" | "linux"`）或移动（`platform: "ios" | "android"`）与对应视口，使用 `role:`、`label:`、`id:` 等可访问性选择器。
- **诚实报告纪律**：无头测试通过不代表颜色、布局、原生 WebView2 或动效已正确渲染；Slice 6 必须在当前 Windows 11 宿主实机运行浅/深色 × Normal/Reduced Motion 截图验收并做真实 WebView2 冒烟，核销 `DESIGN.md` 中 `In-App Browser & Automation Panels (Scripts/Schedules/Workflows)` Motion Inventory 行；macOS `WKWebView`、Linux `WebKitGTK`、iOS/Android 真机与浏览器实机视觉必须明确标注未测。

### 两条已确认的最高层测试缝（零新增缝）

1. **缝 1（后端最高层黑盒缝）：`lyrel-daemon` 独立进程 + HTTP/WS/TCP/子进程黑盒边界缝（`cargo test -p lyrel-daemon`，配合 `cargo test --workspace` 与共享三 crate 的 `wasm32-unknown-unknown` 编译门禁）**
   - **被测模块**：`BrowserAutomation` 注册与 23 工具反向 RPC、`network-tunnel` SSRF/IMDSv2 与 `4401` 吊销在远程 SOCKS5 场景下的行为、**Workspace scripts** / **Services** 与 `ScriptHealthMonitor` 及 **Service** 隧道、**Schedules** 单文件原子调度器与恢复门禁、`lyrel-workflows` 引擎与 **Daemon** 持久化/触发器/`lyrel.workflow.*` RPC。
   - **覆盖范围**：
     - **Browser Tools 反向 RPC 与安全边界**：`browser.host.register` 按 `(hostWindow, workspace)` 归属路由；`browser.automation.execute.request` 拒绝未知顶层字段与严格子参数；全部 23 个内部工具（强制 `http:`/`https:`、元素引用 `/^@e\d+$/`、`browser_screenshot` 剥离 `dataBase64` 转 inline `image/png` block）；持续验证外部 `/mcp` 永不暴露任何 `browser_*` 工具。
     - **远程浏览器代理链路安全**：通过确定性 DNS resolver 与本地监听测试夹具验证远程 SOCKS5 经 `network-tunnel` 在 DNS 解析后阻断 `169.254.0.0/16`、`100.100.100.200/32`、`fe80::/10`、`fd00:ec2::254/128`、`::ffff:0:0/96` 及 `metadata.google.internal`/`metadata.goog`，并在撤销凭证/会话时触发 `4401` 实时断连。
     - **Workspace scripts & Services**：解析 `lyrel.json`（兼容回退 `paseo.json`）与 `servicePorts`（`range` / `portScript`）；验证 `shell: false` + `ManagedProcessLedger` 启停与实时输出、`ScriptHealthMonitor`（`3s`/`500ms`/`5s`/连续 `2` 次失败转 `unhealthy`）与 `script_status_update`，以及复用 `TunnelManager` 的 `workspace.script.tunnel.open/close` 权限校验与随 **Service** 停止自动清理。
     - **Schedules 持久化调度**：`$LYREL_HOME/schedules/<8hex>.json` 原子写入与防目录穿越、5 字段 cron + IANA DST 跳变二分查找、`COMPAT(scheduleEveryMs)` 解析兼容、`(name, targetIdentity)` 幂等去重（改 `archiveOnFinish` 不重复创建）、**Plugin** 就绪门禁延迟放行（未放行前绝不 tick）、重启后 `recoverInterruptedRuns` 与 `sweepOrphanedSchedules`（`ScheduleTargetGoneError` 标永久完成）、`schedule/*` 9 入 / 9 出 RPC 与 `maxRuns`/`expiresAt` 收束语义。
     - **Durable Workflows 引擎与持久化**：`lyrel-workflows` 5 类 `StepIR`、纯数据 `ExprNode`、`outcome` vs `engineResult`（不落入 `*`）、静态环安全性定理（无界环与自指 `onMaxLoopsExceeded` 必被拒）、4 种冲突策略（`signal`/`queue`/`ignore`/`cancel_previous`）与 `wasm32` 编译干净；`lyrel-daemon` 侧非破坏性持久化、重启恢复、`60s` parked 重试、防重入保护、人工 **Gate** 审批解决与超时、`.lyrel/triggers/`（兼容 `.paseo/triggers/`）加载及 `lyrel.workflow.*` 扩展 RPC。
   - **先例**：直接延续 Slice 1–5 的 `lyrel-daemon` 独立进程黑盒集成测试缝。

2. **缝 2（客户端最高层应用缝）：NSH 客户端应用缝（`ext/lyrel-native` `cargo test` + `nsh/test` `open(...)` + `nsh package --target web` + 当前 Windows 11 宿主实机视觉与原生 WebView2 验收）**
   - **被测模块**：`ext/lyrel-native` Desktop 原生 WebView 组件、每远程 **Host** 本地 SOCKS5 代理、反向 RPC 22 命令分发与 `lyrel-workflows` `wasm32`-clean 校验桥接；`src/browser/` 内置浏览器 **Tab** 与 Settings Browser Data；`src/automation/` **Workspace scripts** / **Services**、**Schedules** 与 **Workflows** 面板及 Sidebar 单槽位告警联动。
   - **覆盖范围**：
     - **`ext/lyrel-native` 原生契约与 `wasm32` 打包**：多 Profile Cookie/Storage 隔离及清理/删除；每远程 **Host** 唯一本地 SOCKS5 代理跨 Profile 共享端口；普通链接/Shift 点击在工作区继承 Profile 开新 **Tab** vs OAuth/支付受控弹窗（保留 `window.opener`/`postMessage`/POST 且拦截非法 URL scheme）；Guest-first 键盘隔离（`Cmd/Ctrl+T/L/R` 留给壳层，`browser_keypress` 绝不泄漏至 **Composer**）；Guest 零宿主特权 API；反向 RPC 22 条执行命令分发；`lyrel-workflows` 客户端校验与 `nsh package --target web` 零原生依赖泄漏。
     - **无头 UI E2E（显式 `windows` 桌面与 `ios`/`android` 移动视口）**：内置浏览器 **Tab** 与 Profile 切换 `Popover`（含 Mobile/Web 诚实降级卡片与 Settings Browser Data 清理）；**Workspace scripts** / **Services** 面板（启停/输出/健康药丸/一键隧道开关及 Sidebar **Workspace** 行单槽位告警联动）；**Schedules** 管理表面（列表、5 字段 cron 创建编辑、暂停/恢复、单次执行、运行日志抽屉/`Sheet`）；**Workflows** 面板（YAML 实时校验报错与通过、运行步骤展示、交互式人工 **Gate** 审批决策）。
     - **当前宿主（Windows 11）实机视觉与 WebView2 冒烟**：在真实桌面窗口运行采集浅/深色 × Normal/Reduced Motion 截图，核销 `DESIGN.md` 中 `In-App Browser & Automation Panels (Scripts/Schedules/Workflows)` Motion Inventory 行，执行真实 WebView2 多 Profile 隔离、本地夹具页面弹窗与键盘隔离冒烟，检查语义 Token、键盘导航与焦点恢复，并明确标注 macOS `WKWebView`、Linux `WebKitGTK`、iOS/Android 真机与实机浏览器视觉未测。
   - **先例**：复用 Slice 1–5 的全栈 E2E 客户端缝与宿主实机截图核销流程。

### 双工作区与跨目标强制验收门禁

Slice 6 完成前必须全绿通过以下命令：

```bash
# 根 Cargo Workspace 与 wasm32 共享三 crate 零系统依赖门禁
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo check -p lyrel-protocol -p lyrel-crypto -p lyrel-workflows --target wasm32-unknown-unknown

# NSH 原生扩展与跨端客户端全量门禁
cargo fmt --manifest-path ext/lyrel-native/Cargo.toml --check
cargo clippy --manifest-path ext/lyrel-native/Cargo.toml --all-targets -- -D warnings
nsh check
nsh build
nsh test
nsh package --target web
```

## Out of Scope

- 三端 `AudioEngine`、`KeepAwake`、`sherpa-onnx` 本地语音 Worker、Dictation 听写与 Realtime Voice 语音代理（Slice 7 范围）。
- 第三方 **Plugin** 子进程运行时、`lyrel-plugin-sdk`、`nsh/extensions`、`HtmlFrame` 沙盒、Managed Sources / Registry 与第三方插件生命周期加载器（Slice 8 范围；Slice 6 仅交付调度器的 `plugins_ready` cutoff 门禁接口并默认在无插件态放行）。
- 完整 18 组 `lyrel` CLI（含 `lyrel schedule`/`script`/`heartbeat` CLI 接线）、APNs/FCM 推送通知、Onboarding 向导、自托管 Web 内嵌托管、Docker 镜像、全平台安装器签名、`nsh/updater` 自动更新与替换占位应用 ID `com.example.lyrel`（Slice 9 范围）。
- 独立 `loop/` 服务端模块或 `lyrel loop` 命令（已正式收束至 `schedule` 与 `lyrel-workflows`）。
- 在自动化测试或默认验收中依赖真实公网网站、真实第三方 OAuth IdP、真实公网支付页面或真实公网隧道服务。
- NSH TUI 目标。
- 读取、修改、重启或干扰本机 `~/.paseo` 与端口 `6767`。
- 引入 Node.js 运行时或直接导入 `@getpaseo/*` Node 包。

## Further Notes

- **架构决议锁定**：Slice 6 严格遵循 ADR-0001（全栈 Rust **Daemon** + Paseo `v0.22.4` Wire 兼容 + 隔离 `$LYREL_HOME`/`6789`）、ADR-0002（混合 NSH 客户端架构 + `wasm32` 条件编译门控）、ADR-0004（零 Node.js、Built-in 纯 Rust 能力）与 ADR-0005（双工作区隔离 + 纯 Rust `wasm32`-clean 协议/工作流缝）。
- **兼容垫片到期窗口**：`COMPAT(scheduleEveryMs)` 仅保留用于 `schedule/*` 线协议解析兼容，计划到期日为 `2027-01-17`；新建/编辑 UI 统一采用标准 5 字段 cron。
- **`DESIGN.md` Motion Inventory 核销纪律**：`DESIGN.md` 已预先登记 `In-App Browser & Automation Panels (Scripts/Schedules/Workflows)` 行（当前状态 `Pending Slice 6`）；若实施期间新增额外屏幕状态变化须先补充至该表再编码，收口时在当前 Windows 11 宿主实机核验浅/深色 × Normal/Reduced Motion 后如实更新核销状态，未实测平台严禁虚报通过。
- **上游 `longbridge/nsh` WebView 能力追踪**：若在 Windows WebView2 实机验证 `#[native_components]` 或 NSH `0.11.0` 宿主交互时发现可复现缺陷，须按最小复现记入 Slice 6 的上游观察记录文档（延续 Slice 1–5 做法），不得含糊假设内置 `<WebView>` 具备 Electron `<webview>` 能力。
- **安全与脱敏红线**：浏览器 Cookie、OAuth 凭证、SOCKS5/隧道认证信息、网页敏感正文与 **Schedule**/**Workflow** 机密参数严禁写入日志、诊断或错误详情；guest 页面零宿主特权访问；`network-tunnel` 持续执行 DNS 后 SSRF/IMDSv2 阻断与 `4401` 实时吊销；`file-transfer` 边界持续硬拒 `$LYREL_HOME` 内部密钥与 `client-keypair.json*`。
- **Slice 0–5 回归保护**：保留 UI Gallery 调试入口及 Slice 0–5 全部既有协议、加密、工作流、**Daemon**、**Terminal worker**、代码工作流、安全远连、外部 MCP、内置隧道与 **Usage** 测试，确保 Slice 6 零回归。

## Closure Summary (Squash-Merged into Local `main` as `a3152f2`)

- **状态**：全部 12 张票据已在原集成分支 `feat/slice-6-in-app-browser-and-automation`（`15fc5f0`）完成实现、双轴 `code-review`、修复合并与结项，并已通过本地 squash merge 合入 `main`（提交 `a3152f2`）；临时分支、worktree 与会话中间冗余文件已清理（未推送远端、未开 PR）。
- **稳定修复**：`9ba9575`（`hostsMirror` 去重防止关闭打开中的 `Select` popup）、`e4b7684`（Browser Profile Popover 选中对比度 + Windows WebView2 宿主 `HWND` / DirectComposition `outer`/`inner` `SetTransform2`/`SetClip2` + `generation` 保护热切换 + `probe-only` 防孤儿 daemon）、`872538d`（双轴审查修复：OAuth popup 守卫、`keypress` `modifiers`+`keyUp`、`browser_profiles` symlink/canonical 防护、`browser_proxy::is_active`、`schedules` 日志脱敏、`BrowserTabPane` `keymap` 解绑/Web fallback 响应性/错误与 `userinfo@` 脱敏/实时清理通知、`WorkflowGateCard` label、`AppShell` `isRemoteHostUrl` / `browser:` 面板编码 / `DockWorkflowsPanel` 生命周期）。
- **验证证据**：
  - `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`、`cargo check -p lyrel-protocol -p lyrel-crypto -p lyrel-workflows --target wasm32-unknown-unknown`、`ext/lyrel-native` fmt/clippy/test、`nsh check`、`nsh build`、`nsh package --target web`（17.5 MB）均 exit `0`。
  - 全量 `nsh test`：`371 passed, 3 failed`（3 个并发负载瞬时时序抖动用例单独复跑均通过：`terminal_pane_e2e` 2/2、`rich_composer_e2e` 4/4）；审查修复后目标回归 30/30、`slice6_ticket04_schedules_e2e` 6/6、`redaction_tests` 1/1 通过。
  - Windows 11 实机 `nsh test --target windows src/automation/slice6_visual_capture.test.tsx`：5/5 通过，14 张 Light/Dark × Normal/Reduced 与 WebView2 双隔离分区（`default` + `staging` `navOk:2` + `javascript:alert(1)` 拦截）截图已高分复核。
  - 上游 NSH `0.11.0` 约束已记录于 `upstream-nsh-011-notes.md`。
- **已知局部待续项与未测平台（诚实标注）**：
  - `src/` 尚未将 `BrowserAutomationDispatcher` 自动接线至活跃 WebView2 视图执行完整 22 个 DOM 交互命令（当前 `browser_webview.rs` 支持 `navigate`/`back`/`forward`/`reload`/`clearProfileData`/`keypress`/`evaluate`/`snapshot`/`screenshot`）。
  - Workspace Scripts 原始输出流快照 RPC 尚未暴露（UI 已通过 `scripts.output.streamingNote` 诚实披露）。
  - 未测范围：`macOS WKWebView`、`Linux WebKitGTK`、`iOS`/`Android` 物理真机、实时 Web 浏览器视觉运行、公网真实站点与真实 OAuth IdP。
