# 跨平台应用壳层原型验证（Desktop 多窗口/TitleBar/DockArea、Mobile 三栏手势/Sheet 与自托管 Web）

Type: prototype
Status: resolved
Blocked by: 10, 11

## Question

在全面铺开功能页面之前，通过一个可运行的 NSH  throwaway 原型验证 Lyrel 在 Desktop（`windows`/`macos`/`linux`）、Mobile（`ios`/`android`）与 Web 三个平台家族上的核心壳层、分屏停靠、手势切换、浮层栈与全键盘命令路由是否按预期工作，以及是否存在需要反馈至上游 `longbridge/nsh` 的底层缺陷？

### 职责边界与参考基线

- **接管模块**：`paseo/packages/app/src/{app/,navigation/,shell-layout/,window-layout/,workspace-tabs/,mobile-panels/,sidebar-nav/,keyboard/,actions/,command-center/,core-actions/,workspace-switcher/,workspace-status/,workspace-labels/}`、`paseo/packages/desktop/src/{main.ts,windows}`，以及 `paseo/docs/{expo-router.md,mobile-panels.md,explorer-sidebar.md,keyboard-shortcuts.md,drag-reorder.md,floating-panels.md}`。
- **前置依赖**：[Lyrel NSH 设计系统（DESIGN.md、主题语义 Token、动效规范与 src/ui/ 组件库）](./10-nsh-design-system-tokens-motion-and-ui-layer.md)、[客户端连接运行时、ext/lyrel-native 单一拥有者状态边界与本地 Replica Cache 架构](./11-client-host-runtime-state-ownership-and-replica-cache.md)。

### 本单待验证与决策的核心问题

1. **Desktop 多窗口与自定义 `TitleBar`**：验证 `<Window titleBar={{ style: "hidden" }}>` + `TitleBar` 拖动/窗口控制避让（多窗格仅靠窗边缘窗格退让），以及混合 “land-on” 多窗口模型（`⌘⇧N`/`Ctrl+Shift+N`、`secondInstance`、`Open in new window` 各自携带待打开项目路径，首窗口持久化/恢复几何尺寸）。
2. **`DockArea` / `SplitView` / `ResizablePanelGroup` 工作区模型**：验证 **Tab**（Agent / Terminal / File / Diff / Browser / Plugin）、**Explorer sidebar**（左侧或专用停靠栏）与 **Side pane** 的拆分、拖拽重排、折叠、持久化恢复及焦点保持在 NSH `0.11.0` 下的真实表现。
3. **可配置 Sidebar 与状态聚合展示**：验证 **Sidebar items** Header/Footer 拖拽排序与显隐、**Host badge** 三重门控格（多主机 + 全局 `Show → Host` + 单主机 Name/Icon/Hidden）、**Service** 唯一健康槽位、**Last prompt** 排序以及多主机标签芯片按各自 Host 颜色解析。
4. **Mobile 紧凑三栏手势与单一 **Sheet** 栈**：验证 `platform.desktop === false` 时左（Sidebar）/中（Workspace）/右（Explorer/Info）三栏滑动切换、单一全局 **Sheet** 与 **Sheet tab** 叠加返回、`InputAccessoryView` 键盘附着条、Android `BackHandler` 退栈及 `44pt`/`48dp` 热区。
5. **Web URL 路由与深链恢复**：验证自托管 `web` 下 `/h/[serverId]/workspace/[workspaceId]`、`/h/[serverId]/agent/[agentId]` 等不透明 ID 路由、浏览器刷新/前进后退恢复与 `nsh/desktop` `isAvailable === false` 降级表现。
6. **统一 Action / Keybinding 注册表与 `Command` Center**：验证按钮、菜单、`Command` Palette 与快捷键共享同一领域命令；核实作用域名（scope）、浮层拦截与键盘冲突处理（如 Windows/macOS 差异与未来内嵌 Browser/Terminal 边界）。
7. **上游 NSH 缺陷排查与登记**：记录原型实测中任何与 `.nsh/types/` 或文档不符的渲染、焦点、手势或动画问题，明确是否需按 `nsh` skill 流程向 `longbridge/nsh` 提议修复 PR。

### 约束与交付出口

- **约束**：原型验证阶段使用 mock 数据与 `prototype` 独立目录/入口，不污染正式生产业务代码；先在 `DESIGN.md` 写入本壳层的 Motion Inventory 再验证动效；遵循 `nsh-design-guides` 的浅/深色截图与键盘可访问性检查。
- **交付出口**：产出原型链接/录屏与截图证据、已验证可行的壳层组件选型定稿（特别是 `DockArea` vs 自研 layout tree）、跨平台路由契约、快捷键注册表接口规格以及上游 NSH 兼容问题清单。

## Answer

本单（Q0–Q6）已全部确认定稿。按 Q0 决策，本单基于 [调研 04](../research/04-nsh-011-capabilities-and-paseo-ui-surface-mapping.md) 对 `.nsh/types/` 的逐行核查直接锁定跨平台壳层选型、路由与命令快捷键契约，并已在 [DESIGN.md](../../../DESIGN.md) 登记壳层 Motion Inventory；真实窗口 `nsh test --target windows --headless`（及 macOS/Linux/Mobile）浅/深色截图与潜在上游 `longbridge/nsh` 缺陷排查并入 **Slice 1 壳层落地首项准出硬门禁**。

### 1. Desktop 多窗口、自定义 `TitleBar` 与混合 "land-on" 模型

- 主窗口使用 `<Window id="main" titleBar={{ style: "hidden" }} restoreBounds>` + `TitleBar` / `titleBar()` 安全区；多窗格拆分布局下**仅靠窗口边缘的窗格**避让 macOS 红绿灯与 Windows/Linux 窗口控制按钮，避免中间分屏重复留白。
- `nsh.json` 开启 `"singleInstance": true`，通过 `Application.on("secondInstance")`、`Application.on("openFiles")`、`⌘⇧N`/`Ctrl+Shift+N` 与 `Open in new window` 实现混合 "land-on" 多窗口模型（各自携带待打开路径路由，首窗口持久化并恢复几何尺寸）。

### 2. 工作区布局选型：`DockArea` 主导（替代手写 Layout Tree）

- Desktop 与桌面 Web 直接采用 NSH `0.11.0` 内置 **`DockArea`** 作为工作区唯一布局内核（原生拖拽分屏/重排、按 panel `id` 保活状态、Zoom、Dock 折叠、`onPanelDropOutside` 拖出新窗口；Linux 下 `screenPoint` 为 `null` 时按居中/偏移回退），彻底替代 Paseo 手写的 `workspace-tabs` 布局树。
- 统一承载全部 **Tab** 类型（`agent`/`provider_subagent`/`terminal`/`file`/`working_diff`/`commit_diff`/`pull_request`/`browser`/`plugin`/`setup`/`new_tab`/`draft`）与 **Side pane**；左侧 **Explorer sidebar** 作为可折叠左 Dock（或 `ResizablePanelGroup` 持久左侧栏）。

### 3. 可配置 Sidebar 与工作区状态聚合契约

- **Sidebar items**：Header/Footer 支持拖拽重排与显隐配置。
- **Host badge 三重门控**：`多主机可见 && 全局 Show → Host && 单主机显示模式 (Name | Icon | Hidden)`。
- **Service 健康槽位**：工作区行保留单行唯一健康指示槽（聚合 `pending`/`healthy`/`unhealthy`）。
- **排序与多主机标签**：工作区按 **Last prompt**（仅人类提交的 prompt 推进，含归档会话）排序；标签芯片按所属 **Host** 的 `workspace-labels` 副本独立解析颜色。

### 4. Mobile 紧凑三栏手势与单一全局 `Sheet` 栈

- `platform.desktop === false` 时：平板优先采用原生 `SplitView`；手机窄屏采用左（Sidebar）/中（Workspace）/右（Explorer/Info）三栏原生手势切换（基于 `Scroll`/`PanResponder` + `AnimatedValue` 弹簧或 `DockArea compact`）。
- 全应用维护**单一全局 `Sheet` 栈**，支持 **Sheet tab** 瞬时展示文件或 **Subagent** 而不插入持久 **Tab** 列表。
- iOS 接入 `nsh/mobile` `InputAccessoryView`，Android 接入 `BackHandler` 逐层退栈（顶层浮层/Sheet → 回中栏 → 退 `NavStack`），所有触控目标硬守 `>= 44×44pt`（iOS）/ `>= 48×48dp`（Android）。

### 5. 跨平台不透明 ID 路由与自托管 Web 降级契约

- 建立轻量 `src/router.ts`，全端统一使用不透明 ID 路由：`/h/[serverId]/workspace/[workspaceId]`、`/h/[serverId]/agent/[agentId]`、`/settings/*`、`/plugins/*`、`/schedules` 等。
- Desktop/Mobile 接入 `UrlScheme.on("open")`（支持 `lyrel://` 并兼容解析 `paseo://` 深链）；自托管 `web` 双向同步 `UrlScheme.setUrl(..., { history })` / `on("change")` 与 `nsh/web` `<Head>`，并在 `nsh/desktop` `isAvailable === false` 时自动降级单窗模式（隐藏窗口菜单与原生 `FileDialog`）。

### 6. 统一 Action / Keybinding 注册表与 `Command` Center

- 建立单一领域命令总线 `src/actions/registry.ts`：按钮、原生应用菜单（`Menu.setApplicationMenu` / Win & Linux `MenuBar`）、右键 `ContextMenu`、`Command` Center（`Dialog` + `nsh/base` `Command` `filterable={false}` 异步聚合）与 `keymap` 快捷键 100% 路由至同一命令 ID。
- 通过 `keymap` context 谓词（`!overlay`、`!terminal`、`!browser_guest`）严格隔离作用域，保障浮层 `Escape` 优先关闭并恢复焦点、终端/内嵌浏览器聚焦时仅放行全局保留键，并抽象跨 macOS (`Cmd`) / Win & Linux (`Ctrl`) 主修饰键。

### 7. Slice 1 实机验证与上游 NSH 缺陷排查门禁

- **实机验证项**：在 Slice 1 壳层落地时于 Windows/macOS/Linux（及 Mobile 视口）执行 `nsh test --target <platform> --headless` 采集浅/深色截图，验证 `DockArea` 拆分保活、`TitleBar` 边缘避让、全局 `Sheet` 退栈、键盘全链路与 [DESIGN.md](../../../DESIGN.md) Motion Inventory。
- **上游 NSH 排查清单**：重点核查 `DockArea` Linux `onPanelDropOutside` 坐标回退、`DockArea compact` 与三栏手势边界、以及 `TextView`/`RichEditor`/`Terminal` 在不同平台的焦点与渲染一致性；若确认属 NSH 本体缺陷（最小复现成立），按 `nsh` skill 流程向 `longbridge/nsh` 提议上游修复。
