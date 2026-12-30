# 11: 顶层多 Host `PluginsScreen`、5-Tab `PluginPage` 与补齐 12 处客户端插件 UI 槽

- `Status: wontfix`
- `Wave: Wave 1`
- `Priority: P0`
- `Category: 纯客户端`
- `Blocked by: 01, 03, 06, 08, 10`

## 目标与背景

严格遵守 `ADR-0004`（纯 Lyrel-native 插件契约，不加载 Node/RN Bundle），将插件管理界面从单主机 Settings 子页升级为 Paseo `v0.23.0` 同款顶层多 Host `PluginsScreen` 与 **5-Tab `PluginPage`**，收纳 Lyrel 独有的 `PluginLogsDrawer` 与两阶段 Git 更新预览，并补齐全部 12 处缺失/未挂载的客户端插件 UI 扩展槽。

## Paseo 对照基准

- 参考文档：[paseo-ui-ux-reference.md 第 6 章（Plugins）](../paseo-ui-ux-reference.md)
- 对照截图：[17b-plugins-gallery.png](../screenshots/17b-plugins-gallery.png)
- 源码锚点：
  - `paseo/packages/app/src/plugins/gallery/{plugins-screen.tsx, browse-tab.tsx, installed-tab.tsx, plugin-page.tsx, plugin-scorecard.tsx, plugin-updates.tsx, plugin-sidebar.tsx, install-sheet.tsx}`
  - `paseo/packages/app/src/plugins/execution-approval/sheet.tsx`
  - `paseo/packages/plugin/src/client/contracts.ts`
  - `paseo/packages/app/src/html-frame/`

## Lyrel 涉及文件与改动设计

1. **顶层多 Host `PluginsScreen`**（新建 `src/plugins/ui/PluginsScreen.tsx`，侧栏底栏直达，Settings→Host→Plugins 跳转）：
   - `SegmentedControl` 切换 `已安装 · N` / `浏览` + 搜索 + `更多插件操作`（从本地目录 / Git 安装）。
   - `浏览` Tab：聚合多 Host 状态，`分类` 筛选、`排序`（安装最多/最近/名称）、`精选` 4 卡横向条、`全部插件` 列表。
   - `已安装` Tab：顶部 `可更新` 区 + 跨 Host 聚合行（显示在各主机的启用/禁用/失败/待审批状态）。
2. **5-Tab `PluginPage` 详情页**（新建 `src/plugins/ui/PluginPage.tsx`）：
   - 2 栏布局（主区 + 侧边信息栏）：媒体截图条 + `AttachmentLightbox`。
   - 5 个 Tab：`设置`（同时挂载 Declarative JSON 表单与自定义 TSX `addSettingsScreen`）、`概览`（Markdown README）、`评分卡`（4 段健康度 `SemaphoreBar` 与可展开审查发现）、`更新`（修订记录 + 收纳 Lyrel **两阶段 Git 更新预览→应用**）、`详情`（版本/兼容/许可/平台/作者/每主机启停/移除 + 收纳 Lyrel **`PluginLogsDrawer`**）。
   - 多 Host `InstallPluginSheet`（复选目标主机 + 未沙箱代码警示）。
3. **Lyrel-native 信任审批队列**（新建 `src/plugins/ui/PluginTrustApprovalQueue.tsx`，挂于 `AppShell`）：
   - 严格遵循 `ADR-0004`：仅面向 Lyrel-native 插件信任、`HtmlFrame`/脚本授权与权限变更确认（队列化展示 `Step X of Y`），不引入 JS/Node Bundle 执行。
4. **补齐全部 12 处缺失/未挂载插件 UI 扩展槽**（`src/plugins/slots.ts`、`src/plugins/deep_slots.ts` 及对应宿主组件）：
   - **新增 6 类**：`addHeaderButton`（挂 `WorkspaceScreen` 顶栏）、`addChatFooterItem`（挂 `AgentTimeline` 尾部）、`addSidebarFooterIcon`（挂 `SidebarFooter`）、`addAgentPanel`（`{ agentId }` 作用域）、`addTheme`（连通 `SettingsPage` 外观目录）、`onNotificationOpen` / `playAudio` / `workspaceLayout` 客户端回调。
   - **挂载已定义但未接入的 6 类**：`addNewWorkspaceItem` → `NewWorkspaceScreen`；`addMarkdownMatcher` → `AgentTimeline` Markdown；`addAttachmentSource` → `RichComposer` `+` 菜单与 `AttachmentTray`；`addSidebarView` → `Sidebar` 视图切换器；`addSettingsScreen` → `PluginPage` 设置 Tab；`addFilePanel` → `EditorPanel`/`WorkspaceScreen` `Open With…` 与 `FilePanelPicker`。
5. **`HtmlFrame` 增强**（`src/plugins/html_frame.tsx`）：
   - 增加自动内容高度回报（`contentHeight` 自适应）与消息 `outbox` 队列。

## 验收标准

- [ ] 侧栏底栏点击 `插件` 进入顶层多 Host `PluginsScreen`，Settings→Host→Plugins 统一跳转至该路由。
- [ ] `PluginPage` 完整包含 5 Tab、`PluginLogsDrawer` 与两阶段 Git 更新预览。
- [ ] 12 处缺失/未挂载扩展槽均在对应宿主组件有真实挂载点与自动化回归测试。
- [ ] `HtmlFrame` 支持自动高度同步且严格保留 CSP、域名白名单与消息大小限制。
- [ ] 全程未引入任何 Node/React Native 插件 Bundle 兼容代码（严守 `ADR-0004`）。

## 验证命令与视觉对账清单

- `nsh check`、`nsh build`、`nsh test`（含 12 处扩展槽挂载测试、审批队列顺序测试、HtmlFrame 高度与 outbox 测试）。
- Windows 11 实机对比 `17b` 截取 Light/Dark 下 `PluginsScreen`、`PluginPage` 5 Tab 与 `PluginLogsDrawer`。

## Comments

- 已完成有界客户端切片：现有 `slot: "footer"` 侧栏贡献项渲染到固定 Sidebar footer，并保留跨 Host 去重后的 Host 上下文；新增定向投影测试，不宣称完整工单完成。
- 本切片未新增 Lyrel 自有可见文案，插件贡献项继续使用现有插件本地化 `t` 回调，因此无需新增 locale key。
- 未运行 Windows 11 `17b` 对照和视觉/无障碍验证；PluginsScreen/PluginPage、信任审批队列、其他扩展槽、HtmlFrame 高度/outbox 及后端协议工作仍未实现。

- **2026-12-30 — 归档关闭**：本轮已有实现已 squash 合入本地 `main`。本票不再单独推进；原验收清单及验证记录保留，未完成项由 [工单 19](19-remaining-paseo-parity-and-verification.md) 继续跟踪。归档不代表全量验收通过。
