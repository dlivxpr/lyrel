# Slice B 原子检查清单：插件 UI 贡献点、27 生命周期钩子与示例插件复现

> 隔离约束：严禁修改 `~/.paseo` 或干扰 `6767` 端口；Lyrel 仅使用 `~/.lyrel` 与 `6789` 端口；禁止触发 `cua-driver` 前台抢占窗口；严格限定在 Slice B 独占文件内修改。

---

## 一、Paseo vs Lyrel 差距审计（Slice B 范围）

### 1. Host UI 贡献点对照
| 序号 | 贡献点 | Paseo 基准行为 | Lyrel 现状 | Slice B 目标修复 | 状态 |
| --- | --- | --- | --- | --- | --- |
| B1 | `Sidebar` Header Items | 渲染 `sidebarHeader` 项（含动态标题、多主机去重 `hostIds`、错误隔离） | `Sidebar.tsx` 仅渲染 `footer` 与列表底部 `view`，**未渲染 `dedupedSidebarEntries("header")`** | 在 `Sidebar.tsx` 顶部渲染 `dedupedSidebarEntries("header")`，带错误边界与 `hostIds` 传递 | [x] |
| B2 | `Sidebar` View 替换与切回 | `activeSidebarView` 非空时替换主工作区列表为插件视图，并提供恢复默认视图入口 | `Sidebar.tsx:2094` 仅在列表底部展示导航按钮，**未消费 `getActivePluginSidebarView()` 替换主列表** | 消费 `getActivePluginSidebarView()`，替换主工作区列表为选中插件 View（含错误回退/切回默认视图控制及 `dismiss` 处理） | [x] |
| B3 | `WorkspaceScreen` 顶部 Header 按钮 | `addHeaderButton` 渲染在工作区顶部 Header，支持 `action` / `menu` / `popover`、`update` / `remove` 与溢出 | `deep_slots.ts` 已有 `listPluginWorkspaceHeaderButtons`，**`WorkspaceScreen.tsx` 顶部 Header 未渲染** | 在 `WorkspaceScreen.tsx` `workspace-header-bar` 渲染 `listPluginWorkspaceHeaderButtons()`，支持 `action`、`menu`、`popover`、disabled 与错误隔离 | [x] |
| B4 | `agent` 上下文面板 & `explorer` 面板位置 & `fileTakeover` | `addAgentPanel` 绑定当前 Agent，`locations: ["explorer"]` 停靠侧栏，`fileTakeover` 打开匹配文件时自动接管为插件面板 | `WorkspaceScreen.tsx` `openEditorTab` 仅打开 `EditorPanel`；侧栏 `plugin` 仅读取第一个主标签；无 `agent` 上下文面板直达入口与 `explorer` 位置面板列举 | 1) `openEditorTab` 先检查 `resolveFileTakeoverPanel(norm)`，命中时自动打开 `PluginPanelHost`（传递 `filePath`）<br>2) `WorkspaceScreen` 支持 `listPluginPanels("workspace")`、`listPluginPanels("explorer")` 与 `listPluginPanels("file")` 及侧栏/主区挂载<br>3) `AgentSessionPane` / `WorkspaceScreen` 支持 `agent` 上下文面板与 `PluginPanelHost` 联动 | [x] |
| B5 | `AgentTimeline` Chat Footer Items | `addChatFooterItem` 渲染在对话时间线底部（turn status 之前），零横向额外内边距、独立错误边界 | `AgentTimeline.tsx` 未渲染 `listPluginChatFooterItems()` | 在 `AgentTimeline.tsx` footer 中 turn status (`timeline-running-indicator`) 之前渲染 `listPluginChatFooterItems()`，传 `hostId`/`workspaceId`/`agentId`/`lyrel`/`t` 并包错误边界 | [x] |
| B6 | `AgentTimeline` Markdown Matcher | `addMarkdownMatcher` 匹配聊天消息文本并渲染交互标签/链接 | 仅 `RichComposer.tsx` 匹配草稿；`AgentTimeline.tsx` 未接入 `matchPluginMarkdownText` | 在 `AgentTimeline.tsx` 的 `assistant_message` 与 `user_message` 渲染路径安全接入 `matchPluginMarkdownText`（零持久信号，安全错误边界，不破坏 `TextView` 原有渲染） | [x] |
| B7 | `ComposerPluginSlots.tsx` 对齐 `useComposer` | `useComposer` 语义（读写草稿文本、追加、options、metadata、focus、溢出收纳与禁用态） | `ComposerPluginSlotsBar` 已有基础 button/pill/item，缺少 `focus` / 响应式溢出收纳与完整 `options`/`metadata` 同步展示 | 在 `ComposerPluginSlots.tsx` 扩展 `onFocusComposer` / 溢出收纳 Menu / 安全错误边界与无空白间距渲染 | [x] |
| B8 | `CommandCenter.tsx` 验证与对齐 | 展示插件命令、尊重 `when` context、显示 `<Shortcut />` 键位提示 | `CommandCenter.tsx` 已读取 `listPluginCommands()`，但 `plugins` 子视图仅显示 `pluginCommands`、根列表将其排除且未按 `when` 过滤或提供可点击提示 | 对齐 `CommandCenter.tsx` 插件命令在 `all`/`actions`/`plugins` 视图的 `when` 上下文过滤、`group` 分组、`<Shortcut />` 展示与执行 | [x] |
| B9 | `ProjectWorkspaceDialogs.tsx` 新建工作区插件项 | `NewWorkspacePluginItems` 将标题/options/metadata 同步进新建工作区请求 | `ProjectWorkspaceDialogs.tsx` 已接入 `NewWorkspacePluginItems` 与 `pluginNewWorkspaceHandle` | 核对并确保 `title`、`options`、`metadata`（含 branch/base/isolation 等字段）同步到 `createWorkspace` RPC 载荷中 | [x] |
| B10 | `SettingsPage.tsx` 插件设置屏 / Shortcuts / Sidebar 切换 | 1) `Settings` 导航渲染插件注册的 `SettingsScreen`<br>2) `Settings > Shortcuts` 展示与重绑定插件快捷键<br>3) `Settings > Sidebar` 提供默认视图 / 插件视图切换器 | 1) `SettingsPage.tsx` 未渲染 `listPluginScreens({ settingsOnly: true })`<br>2) `Shortcuts` 尚未绑定 `setPluginKeybindingOverride` 联动<br>3) `Sidebar` 偏好页缺少 `SidebarViewPicker` | 1) 在 `SettingsPage.tsx` 侧栏增加插件 Settings screens 入口并渲染 `PluginScreenHost`<br>2) 在 `Shortcuts` 区块展示并支持编辑/重置 `listPluginKeybindings()`（调用 `setPluginKeybindingOverride`）<br>3) 在 `Sidebar` 偏好页新增 View 切换器（`selectPluginSidebarView` / `selectDefaultSidebarView`） | [x] |
| B11 | `AppearanceSection.tsx` 插件主题 | 列出插件主题、点击应用、点击内置主题或卸载插件后自动恢复 | `AppearanceSection.tsx` 仅展示 9 个内置主题 | 列出 `listPluginThemes()`、展示选中状态并可应用 `applyPluginTheme` / 重置 `resetPluginTheme`，切换内置主题时自动复位，插件卸载后自动回退 | [x] |

### 2. 27 个生命周期钩子与 `AgentTool` 接线审计
| 序号 | 项 | 现状与问题 | 目标修复 | 状态 |
| --- | --- | --- | --- | --- |
| H1 | 12 个阻塞 `before` 钩子核对 | 已分布于 `ws_transport.rs`、`agent_manager.rs`、`terminal_service.rs`、`workspace_scripts.rs`、`access.rs`、`ws_access_rpc.rs` | 核对 `agent.message.before`（支持 `patch.text` 修改与阻断）、`agent.permission.before`、`agent.create.before`（支持 `title`/`model`/`mode`/`thinking`/`labels` patch）、`agent.open.before`、`workspace.*`、`worktree.*`、`terminal.create.before`、`command.run.before`、`access.*` 的 payload、阻断、修改与超时语义 | [x] |
| H2 | 1 个阻塞 `after` 钩子（`worktree.create.after`） | `ws_transport.rs` 在创建后顺序等待；失败返回 RPC 错误 | 验证其顺序阻塞与错误传播语义 | [x] |
| H3 | 14 个 Fire-and-Forget 钩子核对 | 由 `emit_fire_and_forget` 异步派发，超时 5s | 验证 `agent.create.after`、`agent.close.after`、`agent.archive.after`、`agent.turn.before`、`agent.turn.after`、`agent.permission.after`、`workspace.*`、`access.*` 在慢插件/崩溃插件下不阻塞主流程 | [x] |
| H4 | `AgentTool` 注册与执行接线 | `lyrel-plugin-sdk` 已有 `PluginRegistration.agent_tools` 与 `__lyrel.agent_tool.<name>`，但 **`plugins/hooks.rs` 与 `agent_manager.rs` 未汇集/暴露/执行插件 `AgentTool`** | 在 `hooks.rs` 与 `agent_manager.rs` 及授权的 `http_server.rs` (`internal_agent_mcp_handler`) 打通：<br>1) 汇总运行中插件声明的 `PluginRegistration.agent_tools` + `agent.open.before` `open_patch.tools`<br>2) 校验 tool name (`is_valid_agent_tool_name`) 并隔离去重<br>3) 在 `PluginHookDispatcher` 实现 `invoke_agent_tool`（通过 `RpcInvokeRequest` 调用 `__lyrel.agent_tool.<name>` 并在 `handle_control_message` 接收 `RpcInvokeResponse`）<br>4) 在 `AgentManager` 暴露 `list_plugin_tools_for_agent` / `invoke_plugin_tool_for_agent` 并写入 `AgentSessionConfig.open_patch`；在 `/_internal/mcp/agents` 暴露 `tools/list` + `tools/call` 并强制校验 `ToolPolicy`（外部 `/mcp` 保持隔离） | [x] |

### 3. `plugin-examples/` 复现 2 个 `paseo.sh/plugins/all` 插件
| 序号 | 插件 | 复现对象 | 组成与贡献点 | 状态 |
| --- | --- | --- | --- | --- |
| P1 | `plugin-examples/host-monitor/` | `a31521424/host-monitor` | `lyrel-plugin.json`（纯 argv `["cargo", "build", "--release"]`）+ `client/contributions.json`（零 `eval`：Sidebar Footer + Screen + Settings schema + Commands）+ Rust `lyrel-plugin-sdk` 二进制（采集真实宿主机 CPU/内存/磁盘/进程指标，支持 `host_monitor.snapshot` / `host_monitor.settings_info` / `host_monitor.push_sample` RPC 与 `host_monitor.stream` 订阅，兼容 Windows/macOS/Linux） | [x] |
| P2 | `plugin-examples/git-status/` | `zzeitt/git-status` | `lyrel-plugin.json`（纯 argv `["cargo", "build", "--release"]`）+ `client/contributions.json`（零 `eval`：Composer Pill + Workspace Row Badge + Workspace/Explorer Panel + Slash Command `/git-status` + Command Center Item）+ Rust `lyrel-plugin-sdk` 二进制（执行真实 `git status --porcelain=v2 --branch` & `git worktree list --porcelain` 返回分支/ahead/behind/dirty/worktrees，支持 `git_status.inspect` RPC） | [x] |

### 4. 跨切片协作用例记录
- `RichComposer.tsx`（Slice C 所有）：已提交给总控 (`41956489-e336-4d21-b8c8-bee461f94eb1`) 并转交 Builder C 修复。
- `http_server.rs` (`internal_agent_mcp_handler`)：已获总控授权仅修改该 handler，将 `list_plugin_tools_for_agent` 与 `invoke_plugin_tool_for_agent` 接入 `/_internal/mcp/agents`（未触碰外部 `/mcp` `tool_catalog.rs`）。

### 5. 测试与验证门禁
- [x] `cargo test -p lyrel-daemon --test slice_e_lifecycle_parity`（7 passed, 0 failed）
- [x] `cargo test -p lyrel-daemon --test slice8_plugin_hooks_e2e`（3 passed, 0 failed）
- [x] `nsh test src/plugins/deep_slots.test.tsx`（8 passed, 0 failed）
- [x] `nsh test src/plugins/paseo_plugins_parity.test.tsx`（3 passed, 0 failed）
- [x] `nsh check`（0 errors）
- [x] `nsh build`（exit 0）
- [x] `cargo clippy -p lyrel-daemon --tests -- -D warnings`（0 warnings）

### 6. Gate 1/2 修复波（Repair Wave）
- [x] `R1` `crates/lyrel-daemon/tests/slice_e_lifecycle_parity.rs:1954`：修复 `clippy::len_zero`（`.len() >= 1` -> `!.is_empty()`）。
- [x] `R2` `src/components/WorkspaceScreen.tsx` & `src/components/AgentSessionPane.tsx`：接入 `pendingPluginPanelOpenRequest()` / `clearPluginPanelOpenRequest(seq)` 自动打开/聚焦插件面板，向主区及侧栏 `PluginPanelHost` `rawParams` 转发 `cwd: ws.cwd`，向 `<RichComposer>` 显式传 `hostId`，并在 `renderTabIcon` 新增 `case "plugin"` 渲染面板注册图标。
- [x] `R3` `src/composer/ProjectWorkspaceDialogs.tsx` & `src/components/AppShell.tsx`：通过 `extractPluginWorkspaceLabels` / `applyPluginWorkspaceCreationExtras` 在工作区创建后实际应用插件 `options`/`metadata` 标签分配，并在 `AppShell.tsx` `onWorkspaceCreated` 消费 `options` (`autoNavigate`/`initialTabKind`/`statusBanner`) 与 `metadata`。
- [x] `R4` `src/components/Sidebar.tsx`：`sidebar-plugin-footer-items` 接入与 header 一致的 `try/catch` 错误隔离边界及 `activeHostForPlugin(...)` 查找。
- [x] `R5` `src/plugins/paseo_plugins_parity.test.tsx` & `src/plugins/PaseoPluginsParityFixture.tsx`：补充插件 tab 图标、`cwd` 转发、`pendingPluginPanelOpenRequest`、`Sidebar` footer 错误隔离、`NewWorkspaceDialog` labels/options/metadata 提交转发回归断言并全部通过。
- [x] `R6` Phase 2 Audit FAIL 2.1：`src/components/WorkspaceScreen.tsx` 通过 `effect` 与 `cleanup` 调用 `publishPluginActiveWorkspaceId` / `activePluginWorkspaceId`，同步发布并在卸载时安全清理当前激活工作区 ID；重新验证 `plugin-examples/{host-monitor,git-status}` release 构建（含 `Cargo.lock`）。
