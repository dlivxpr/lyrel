# 10: Settings（本机 8 项 + 主机 12 项）全量 IA 重构与 Usage 3 表面对齐

- `Status: wontfix`
- `Wave: Wave 1`
- `Priority: P0`
- `Category: 纯客户端`
- `Blocked by: 01, 05, 08, 09`

## 目标与背景

使用工单 `01` 建立的 `src/ui/settings/` 行原语族与 `AdaptiveModalSheet`，将 `SettingsPage` 重构为 Paseo `v0.23.0` 的完整 2 栏/3 栏 `SettingsListAndItem` 信息架构与 3 个独立钻取详情页，对齐 App 8 分组、Host 12 分组与 Usage 全部 3 个表面（Provider OAuth 交互登录流由 Wave 2 工单 `14` 补齐）。

## Paseo 对照基准

- 参考文档：[paseo-ui-ux-reference.md 第 7 章](../paseo-ui-ux-reference.md)
- 对照截图：[16-usage-modal.png](../screenshots/16-usage-modal.png)、[18-settings-general.png](../screenshots/18-settings-general.png)、[19a-settings-appearance-dark.png](../screenshots/19a-settings-appearance-dark.png)、[20a-settings-sidebar.png](../screenshots/20a-settings-sidebar.png)、[20b-settings-chat.png](../screenshots/20b-settings-chat.png)、[21a-settings-shortcuts.png](../screenshots/21a-settings-shortcuts.png)、[21b-settings-notifications.png](../screenshots/21b-settings-notifications.png)、[22-settings-host-providers.png](../screenshots/22-settings-host-providers.png)、[22b-settings-host-provider-detail.png](../screenshots/22b-settings-host-provider-detail.png)、[23a-settings-host-profiles.png](../screenshots/23a-settings-host-profiles.png)、[23b-settings-host-tools.png](../screenshots/23b-settings-host-tools.png)、[24-settings-host-projects.png](../screenshots/24-settings-host-projects.png)、[25a-settings-host-voice.png](../screenshots/25a-settings-host-voice.png)、[25b-settings-host-devices.png](../screenshots/25b-settings-host-devices.png)、[25c-settings-host-mcp.png](../screenshots/25c-settings-host-mcp.png)、[25d-settings-host-daemon.png](../screenshots/25d-settings-host-daemon.png)
- 源码锚点：
  - `paseo/packages/app/src/screens/{settings-screen.tsx, projects-screen.tsx, project-settings-screen.tsx}`
  - `paseo/packages/app/src/components/settings/list-and-item.tsx`
  - `paseo/packages/app/src/provider-settings/`、`agent-profiles/settings/`、`usage/`、`mcp-server/`、`devices/`

## Lyrel 涉及文件与改动设计

1. **Settings 导航框架与未保存保护**（`src/pages/SettingsPage.tsx`）：
   - 实现 `SettingsListAndItem` 响应式 2 栏（`>= 720`）/ 3 栏（`>= 1280`，`providers`/`projects` 左 `320` 列表 + 右 `>= 640` 详情）；全局 **`SettingsLeaveGuard`** 拦截未保存草稿离开。
   - 顶部 `HostPicker` 带状态点、连接类型与底部 `Add host`。
2. **此设备（App-level）8 分组**：
   - `通用`：语言（`system` + `en` + `zh-CN`）、重新打开欢迎指南、插件审批跳过开关（持久化 + 破坏性确认弹窗 + 失败重试）、外部应用链接白名单、真实 CLI 安装/卸载开关。
   - `主机` → 钻取 **`ClientHostDetailPage`**（多路由延迟探针、主机外观 Icon/Color/Badge 预览、移除主机）+ 多方式 `AddHostMethodModal`（扫码/链接/Form-URI 智能解析/SSH）。
   - `外观`：合并插件主题 `resolveThemeCatalog`、胶囊 `SegmentedControl` 内容宽度、字体族失焦提交+sanitize。
   - `侧边栏`：视图选择器 + 底部 `使用情况` 开关（与 `20a` 一致）+ 插件项管理。
   - `聊天与面板`：发送快捷键/默认发送、始终展开推理/聊天显示/聊天大纲、打开位置 7 项配置、编辑器 Vim（诚实标注依赖上游 NSH 能力）、终端回滚行数、文件面板关联、**迁入 `Browser profiles`（彩色头像/重命名/清理/删除/新建）**。
   - `快捷键`：交互式多键和弦录制、冲突/拒绝提示、Clear/Reset/Reset all（接入工单 `05` store）。
   - `通知`：总开关 + 5 事件独立开关 + 插件静音 + 系统通知权限 + 播放声音 + 发送测试通知 + 麦克风权限。
   - `关于`：Release channel（`stable`/`nightly`）/ 自动更新策略 / `ChangelogSheet` / 分步 `AppDiagnosticSheet` / `Test audio` / `CommunityLinks`。
3. **主机（Host-level）12 分组**：
   - `提供商`：`DraggableList` 排序 + **所有已安装 Provider 行级启停开关**（对齐 `v0.23.0`）+ 3 步 `AddProviderSheet` + 钻取 **`ProviderDetailPage`**（动态配置、安装/更新、环境变量、自定义模型、发现模型搜索与 `ShownModelsBar` 策展勾选；OAuth 流由 `14` 补齐）。
   - `智能体配置文件`：独占 3 列宽表 + 搜索 + 拖拽排序 + 右侧停靠/浮层 Inspector Drawer（`CombinedModelSelector`、图标色板、Mode/Thinking、System prompt、Notes、动态 Provider Options）。
   - `工具与提示词`：系统提示词 Sheet、主开关 `启用工具` + 4 子分组折叠（`orchestration`/`schedules`/`changeRequests`/`browser`）、`AgentSkillsSection`。
   - `项目` → 钻取 **`ProjectSettingsScreen`**（乐观锁冲突横幅、重命名/图标、Worktree 初始化/清理脚本、Scripts CRUD、分支/提交/PR 元数据生成 prompt、移除项目）。
   - `工作区`：合并后自动归档 + 元数据生成模型与指令。
   - `语音`：2 卡 3 入口（听写 STT / 语音聆听 STT / 语音朗读 TTS）弹出 `SpeechProviderSheet`（单选无线电本地模型 + InfoTip + `Set by ENV_VAR` 锁定）。
   - `使用情况`：共享完整报告卡片视图。
   - `终端`：Terminal Agent Hooks 开关 + Profiles 弹窗编辑/排序/图标/删除确认。
   - `插件`：跳转顶层 `/plugins`（由 `11` 提供）。
   - `设备`：标题栏右上 `连接其他设备`、主机密码 Sheet、访问控制影响预览、设备列表、中继与 Tailscale 卡片。
   - `MCP 服务器`：按主机 `mcpServer` 能力显隐；4 卡清爽拆分 + `CustomUrlSheet`/`TokenSheet`/`ApprovalCodeSheet`/`ConnectAppSheet` + 根级全局 OAuth 审批浮窗。
   - `守护进程`：状态徽章+PID、托管/保活开关、日志路径与查看、CLI 状态、重启后恢复智能体、释放空闲智能体、危险区（重启 / 重启并关闭终端）。
4. **Usage 3 表面对齐**（`src/usage/`）：
   - `UsageSidebarItem`：离屏测量 5 档无跳动自适应（`meters/labels/compact/values/wrapped`），**按单窗口/单余额粒度 Pin**。
   - `UsageModal`（`640px` 居中 Dialog）：齿轮 `UsageOptions`（切 Host/源显隐/侧栏显示/已用或剩余）、卡片拖拽排序、`usagePace` 耗尽预测、单卡刷新。
   - `AgentSessionUsageCard`：补充可选单卡刷新与进度条。

## 验收标准

- [ ] Settings 全部 App 8 分组与 Host 12 分组无占位空壳，3 个钻取详情页（Host/Provider/Project）在 `>= 1280` 呈现 3 栏、`720–1279` 切换 2 栏返回面包屑。
- [ ] `SettingsLeaveGuard` 正确拦截项目与配置文件未保存更改。
- [ ] `Browser profiles` 已从 `守护进程` 迁至 `此设备 → 聊天与面板` 底部且支持色板与标签计数。
- [ ] 所有已安装 Provider 均展示行级启停开关并可拖拽排序。
- [ ] Usage 支持单窗口粒度 Pin、`UsageOptions` 齿轮与 `usagePace` 耗尽预测。

## 验证命令与视觉对账清单

- `nsh check`、`nsh build`、`nsh test`。
- Windows 11 实机逐页对照 `16`、`18`、`19a`、`20a`、`20b`、`21a`、`21b`、`22`、`22b`、`23a`、`23b`、`24`、`25a`、`25b`、`25c`、`25d` 截取 Light/Dark 截图核验。

## Comments

- 已集成 `12350eb23d` 与集成类型修复 `d06e673677`：Settings App/Host IA 投影、720/1280 响应式 list/detail/back 规则、快捷键 Reset all、Usage Host/source/display/sidebar 选项与 usagePace helper。
- 集成后已运行：`nsh check` 通过；`nsh test src/pages/settings_projection.test.ts src/usage/options.test.ts src/usage/usage_surface.test.tsx --offline` 通过，12/12；`git diff --check` 通过。
- Provider OAuth、完整 Host/Provider/Project 详情页和 Windows Light/Dark 视觉签收仍未实现或未验证；保持 `Status: ready-for-agent`。

- **2026-12-30 — 归档关闭**：本轮已有实现已 squash 合入本地 `main`。本票不再单独推进；原验收清单及验证记录保留，未完成项由 [工单 19](19-remaining-paseo-parity-and-verification.md) 继续跟踪。归档不代表全量验收通过。
