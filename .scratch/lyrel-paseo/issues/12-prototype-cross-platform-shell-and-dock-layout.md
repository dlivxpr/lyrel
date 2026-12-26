# 跨平台应用壳层原型验证（Desktop 多窗口/TitleBar/DockArea、Mobile 三栏手势/Sheet 与自托管 Web）

Type: prototype
Status: open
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
