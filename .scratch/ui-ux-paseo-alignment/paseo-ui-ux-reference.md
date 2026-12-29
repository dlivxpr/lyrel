# Paseo 全量 UI/UX 对照参考手册（Lyrel 对齐设计基线）

> [!IMPORTANT]
> **文档定位**：本文档汇总了 Paseo 源码仓库（`paseo/`，`v0.22.4` @ `bc54926e5`）与本机实装应用（`C:\Program Files\Paseo\Paseo.exe`，`v0.23.0`）的全量 UI/UX 盘点与 **43 张实机原生分辨率（1200×799）截图**。
> **使用纪律**：本文件供后续方案评审与分切片实现时作为索引与对照基线；**后续具体实现阶段仍必须同步查阅实时运行的 `Paseo.exe` 应用与 `paseo/` 源码，不能仅仅依赖本文档或静态截图**。
> **本会话范围**：仅完成调研、采证与方案设计，不包含任何 Lyrel 代码修改。

---

## 0. 文档基准信息与 `v0.22.4` 源码 vs `v0.23.0` 实装版实测差异

| 基准项 | 值 / 说明 |
| --- | --- |
| 源码仓库版本 | `paseo/` → `v0.22.4`（commit `bc54926e5`） |
| 实装桌面应用 | `C:\Program Files\Paseo\Paseo.exe` → `v0.23.0` |
| 采证环境 | 隔离 `PASEO_HOME` / `PASEO_ELECTRON_USER_DATA_DIR` / loopback 随机端口 `57943`（零触碰 `~/.paseo`、port `6767` 与 `%APPDATA%\Paseo`） |
| 种子演示仓库 | Git 仓库 `demo-repo`（`README.md` 含 YAML front matter、`src/index.ts` 未提交变更、`src/notes.md` 未跟踪文件、`preview.html`、`src/styles.css`、`paseo.json` 含 `check` 与 `dev` service 脚本、2 条提交记录、额外分支 `feat/ui-preview`） |
| 实机对话采证 | 使用本机 `Pi`（模型 `Kimi K3.2 Flash` / `High`）完成一轮真实读取 `src/index.ts` 并输出 Markdown 总结的对话 |
| 截图目录 | `./screenshots/`（共 **43 张** 1200×799 原生 PNG，涵盖 Light 与 Dark `深色` 两套外观） |

### 实测 `v0.22.4` 源码 vs `v0.23.0` 实装版差异清单

1. **新建终端快捷键变更**：`v0.22.4` 源码中 `CORE_BINDINGS` 将 Windows/Linux 新建终端绑定为 `Ctrl+Shift+\``，而实装 `v0.23.0` 的 `+` 新建标签页菜单与快捷键弹窗均显示为 **`Ctrl+J`**。
2. **快捷键弹窗新增独立 `Git` 分组（14 个可绑定动作）**：`v0.23.0` 在 `通用` 与 `项目和工作区` 之后新增完整 `Git` 快捷键分组（`获取`/`拉取`/`拉取（变基）`/`推送`/`强制推送`/`同步`/`提交`/`提交并推送`/`提交、推送并创建 PR`/`创建 PR`/`查看 PR`/`合并 PR`/`合并分支`/`从基础分支更新`，默认均为 `未设置`）。
3. **`Add project` 3-Tab 弹窗在简体中文环境下仍显示英文文案**：`Add project`、`Existing`、`Clone`、`New folder`、`Search folders`、`Browse`、`Ctrl+1–3 Switch`、`Open project` 在 `v0.23.0` 中文界面仍未本地化。
4. **Settings → 侧边栏（Sidebar）精简状态与视图切换**：`v0.23.0` 默认无插件时仅显示 `视图: 默认视图` 与 `底部 → 使用情况` 开关（无头部导航项重排列表显示，待确认是空项折叠还是 `0.23.0` 精简）。
5. **Settings → 聊天与面板（Chat & panes）包含 Browser Profiles 入口**：`v0.23.0` 确认 `浏览器配置文件`（`默认` / `清除数据` / `新建配置文件`）位于 `此设备 → 聊天与面板` 最底部。
6. **Settings → 主机 → 提供商行级开关与详情页**：所有已安装提供商（`OpenCode`、`Pi`、`Oh My Pi`、`Antigravity`）均提供行级启停 `Switch`、拖拽排序手柄与 kebab 操作菜单；点击行进入独立详情页（`Pi` 页含版本 `1.12.0`、`更新`、环境变量、`自定义模型`、发现模型列表与 `在选择器中显示全部模型` 策展勾选）。
7. **Composer 选中模型后的动态工具栏控件**：选择 `OpenCode / DeepSeek V4.1 Flash 1214 Free` 后动态出现 `Default` 思考、`Build` 模式与 `Auto-accept: 关闭`；切换至 `Pi / Kimi K3.2 Flash` 后出现 `High` 思考选项、无模式下拉，首轮回复后出现 `上下文窗口已使用 1%` 圆环按钮与右侧 `启用语音模式` 圆形按钮。
8. **内置浏览器工具栏完整按钮**：`后退`、`前进`、`刷新`、`浏览器 URL`、`浏览器配置文件：默认`、`设备尺寸`、`打开浏览器开发者工具`、`标注元素`、`截图元素`。
9. **全局快捷键 `显示键盘快捷键` 文本**：`v0.23.0` 显示为 `?`（带提示“焦点不在文本输入框或终端内时可用”），且包含 `Pin chat (Ctrl+Shift+P)` 与 `Undo archive workspace (Ctrl+Z)`（部分条目仍为英文）。
10. **新工作区空态右侧与聊天界面细节**：中文界面下 `Workspace project` / `Workspace isolation` 保留了部分无障碍英文 label，且桌面 `Ctrl+L 聚焦` 提示在输入框空且失焦/聚焦时内联呈现。

---

## 第 1 章：设计系统、视觉 Token、密度与基础原语

### 1.1 主题目录与 OKLCH 派生阶梯
- **核心文件**：`paseo/packages/app/src/styles/{theme.ts, derive-colors.ts, density.ts, identity-colors.ts, unistyles.ts}`、`appearance/{theme-catalog.ts, theme-picker.tsx, provider.tsx}`。
- **9 套内置主题预设** + 插件主题（`pluginLight` / `pluginDark`）：
  1. `system`（**默认**，分半预览卡片；跟随 OS：浅色用 `lightTheme`，深色用 `darkPureBlackTheme` `#000000`）
  2. `light`（画布 `#ffffff`，侧栏 `#f4f4f5`，主强调 `#20744A`）
  3. `dark`（Paseo 标志性暗青灰：画布 `#181b1a`，侧栏 `#141716`，强调 `#20744A` / `#7ccba0`）
  4. `zinc`（画布 `#18181b`，侧栏 `#131316`，强调 `#e4e4e7`）
  5. `midnight`（画布 `#161820`，侧栏 `#121420`，强调 `#3b6fcf`）
  6. `claude`（画布 `#1f1f1e`，侧栏 `#1a1918`，强调 `#d97757`）
  7. `ghostty`（画布 `#282c34`，侧栏 `#21252d`，强调 `#3570e0`）
  8. `nikus`（画布/侧栏 `#222222`，暖米白文字 `#dad7cb`，金色强调 `#e1cd81`）
  9. `pureBlack`（画布/侧栏 `#000000`，`surface1 #0a0a0a`，`surface2 #181818`，强调 `#20744A`）
- **派生阶梯与语义分离**：
  - **三阶半透明边框梯**（`deriveBorderLadder`）：`border`（暗 `1.09` / 亮 `1.12`）、`borderAccent`（`1.16` / `1.20`）、`borderFocus`（`1.36` / `1.44`）。
  - **表面交互阶梯**（`deriveSurfaceStates` / `derivePageSurfaceStates`）：暗色 hover/selected `1.11 / 1.245`，亮色主区 `1.11 / 1.21`，亮色侧栏 `1.15 / 1.35`，另含 `surface4`、`foregroundExtraMuted`、`treeGuide`。
  - **双阶状态色**：语义状态色（`statusSuccess/Danger/Warning/Merged`，Light `L=0.50` / Dark `L=0.70`）搭配低透明 `status*Tint`（Light `12%` / Dark `16%`）用于徽章；状态圆点（`statusDot*`）独立使用高饱和色阶（90% 色域）保障 6pt 圆点 3:1 对比度。
  - **10 色身份色板**（`identity-colors.ts`）：分离 fill（对白字 4.2–4.8:1）与 foreground（`L=0.50` / `0.70`）两张表，用于项目首字母图标、Browser Profile 与工作区标签。

### 1.2 断点、尺寸与基础控件几何
| 类别 | 精确规范 | 来源 |
| --- | --- | --- |
| 断点 | `xs: 0`, `sm: 576`, `md: 600`（compact↔dock）, `lg: 992`（内联重命名）, `xl: 1200`；Settings 2 栏最小 `720`，3 栏最小 `1280` | `unistyles.ts`, `layout.ts` |
| 顶栏高度 | 桌面指针 `BAR_HEIGHT.pointer = 36pt`；触控 `44pt`；移动紧凑头 `56pt`（随 `fontScale` 伸缩） | `constants/layout.ts` |
| 侧栏宽度 | 默认 `320`（最小 `200`，最大 `600`，保证主区至少 `400`）；Explorer 树轨默认 `260`（`180`–`600`） | `panel-store/state.ts`, `solver.ts` |
| 内容宽度 | `DEFAULT_CONTENT_MAX_WIDTH = 820`；紧凑内容阈值 `500` | `styles/theme.ts` |
| 字号阶梯 | `code: 12`, `sm: 12`, `base: 14`, `content: 15`, `lg: 16`, `xl: 18`, `2xl: 20`, `3xl: 22`, `4xl: 26` | `styles/theme.ts` |
| 间距 / 圆角 | 间距 `0..128`；圆角 `sm:2, base:4, md:6, lg:8, xl:12, 2xl:16, full:9999` | `styles/theme.ts` |
| 图标尺寸 | 指针 `xs:12 sm:14 md:16 lg:20`（stroke `1.5`）；触控 `14/18/20/24`（stroke `1.75`） | `control-geometry.ts` |
| 按钮 & 分段控件 | **`Button` 与 `SegmentedControl` 均为全胶囊圆角 (`full`)**；纯图标按钮正圆；变体 `default`/`secondary`/`outline`/`ghost`/`destructive` | `button.tsx`, `segmented-control.tsx` |
| 控件高度 | `sm`: 指针 `28` / 触控 `32`；`md`: 指针 `32` / 触控 `44`；`Switch`: 指针 `34×20` / 触控 `44×26` | `control-geometry.ts`, `switch.tsx` |
| 弹层原语 | `AdaptiveModalSheet`：桌面居中 `surface0` 圆角 `12`（默认 `maxWidth: 520`, `maxHeight: 85%`, 遮罩 `rgba(0,0,0,0.55)`，Header `minHeight: 64`）；移动自动切 Bottom Sheet | `adaptive-modal-sheet.tsx` |
| Settings 行原语 | `SettingsCard`（`surface1`, `borderRadius: 8`, 自动行分隔）、`SettingsRow`（4 种 `controlLayout`: `intrinsic`/`fill`/`paired`/`stacked`）、`SettingsSwitch`、`SettingsSelect`、`SettingsInput`、`SettingsDetailRow`、`SettingsItemRow`、`SettingsAddRow`、`SettingsCollapsibleRow`、`SettingsDetailHeader`、`SettingsInfoTip` | `components/settings/` |

![外观设置 - 深色模式](./screenshots/19a-settings-appearance-dark.png)
![外观设置 - 浅色模式](./screenshots/19b-settings-appearance-light.png)
![工作区主界面 - 深色模式](./screenshots/26-workspace-dark-mode.png)
![工作区主界面 - 浅色模式](./screenshots/08b-workspace-live-chat-pi.png)

---

## 第 2 章：窗口壳层、标题栏/菜单、欢迎页与 Onboarding

### 2.1 窗口壳层、原生菜单与外部编辑器目标
- **根壳层与约束求解**：`paseo/packages/app/src/app/_layout.tsx` + `shell-layout/solver.ts`（`solveShellLayout`、`ResizableDockFrame` 拖拽时仅挂载 `DragWidthSpacer` 不卸载子组件）+ `window-layout/model.ts`（支持折叠屏单竖向铰链 `WindowLayoutDivisionGap`）。
- **Electron 窗口**（`paseo/packages/desktop/src/window/{chrome.ts, window-manager.ts}`）：
  - 默认 `1200 × 800`，位置/尺寸 400ms 防抖持久化（最大化/还原即时落盘，退出同步刷写）。
  - macOS：`titleBarStyle: "hidden"` + `trafficLightPosition: { x: 16, y: 14 }`（动态 Y 偏移）。
  - Windows：`frame: false` + 右上自定义 3 个 `46×35` 矩形按钮（关闭按钮红底 `rgba(232,17,35,0.9)`）；Linux：`36×35` + `24×24` 圆形 hover。
  - **无系统托盘（Tray）**。
- **原生应用菜单**（`desktop/src/features/menu.ts`）：
  - `File`: `New Window`（`CmdOrCtrl+Shift+N`）
  - `Edit`: `Undo`/`Redo`（经 IPC 优先交富文本编辑器，1000ms 回退 Chromium）、`Cut`/`Copy`/`Paste`/`Select All`
  - `View`: `Zoom In/Out/Actual Size`（录快捷键时自动禁用）、`Reload`/`Force Reload`（智能路由到聚焦的内嵌浏览器 webview）、`Toggle DevTools`、`Toggle Full Screen`
  - `Window`: `Minimize`/`Zoom`/`Close`（Windows/Linux 显式移除 `Ctrl+W` accelerator，将关标签权交给 Paseo）
- **25 个外部编辑器目标**（`desktop/src/features/editor-targets/registry.ts`）：VS Code / Insiders / VSCodium / Cursor / Zed / Trae / Kiro / Antigravity / JetBrains 全家桶 / Xcode / Android Studio / Finder / Explorer / Linux 文件管理器。

### 2.2 欢迎页（0 Host）与 5 步 Onboarding 引导
- **Welcome Screen**（`components/welcome-screen/index.tsx`）：无任何 Host 时展示居中 `420pt` 单栏（Logo + CLI 安装指引 + 连接按钮 + 版本号 + 右上设置齿轮）。
- **Onboarding Modal**（`onboarding/internal/{onboarding-modal.tsx, model.ts, setup-card.ts}`）：桌面 `880 × 640` 固定框 + 左侧 `200pt` 步骤导航轨；仅桌面/Web 在 `isConnected && hasHydratedWorkspaces && !hasProjects` 且未完成/未跳过时自动弹出（手机端不自动弹出，且去掉第 5 步）：
  1. **外观**：9 套主题网格（`系统` 默认分半预览）。
  2. **提供方**：已安装 CLI 列表，支持行内启停开关、排序手柄、操作菜单与进入详情。
  3. **项目**：`添加项目` 按钮 + 读取历史智能体工作目录的**推荐项目列表**（开关勾选，底部按钮动态变为“Add N selected”）。
  4. **编排**：`启用工具`、`Paseo 技能`（带 `选择技能` 入口）、`安装 Paseo CLI` 三个开关（默认全开）。
  5. **移动端**（仅桌面/宽屏）：App Store / Google Play 链接 + `WaysToConnect` 配对二维码。

![Onboarding - 步骤 1 外观](./screenshots/01-onboarding-appearance.png)
![Onboarding - 步骤 2 提供方](./screenshots/02-onboarding-providers.png)
![Onboarding - 步骤 3 项目推荐](./screenshots/03-onboarding-projects.png)
![Onboarding - 步骤 4 编排](./screenshots/03b-onboarding-orchestration.png)
![跳过引导后的空侧栏与新建工作区](./screenshots/04-empty-shell-new-workspace.png)

---

## 第 3 章：侧边栏、项目流、新建工作区与全局浮层

### 3.1 侧边栏（桌面与手机）完整解剖
- **桌面顶栏**（`components/left-sidebar.tsx`）：`36pt` 可拖拽条，左为侧栏折叠按钮（无 macOS 红绿灯时），右为 `搜索`（`Ctrl+K`）与 `新建工作区`（`Ctrl+N`）。
- **统一投影列表**（`components/sidebar/workspaces/internal/{projection.ts, sidebar-list.tsx, sidebar-workspace-row.tsx}`）：
  - 分区：**Pinned**（上限 20 + `Show more`）+ **Workspaces**（按 `project` / `status` / `none` 分组；每组默认 7 行，非 `done` 状态例外不截断，折叠组下当前激活工作区仍透出）。
  - **项目组头**（`30pt` 指针 / `44pt` 触控）：自定义 `ProjectIconView`（图片或确定性身份色首字母）+ 悬停显示 `+` 新建工作区按钮 + 折叠箭头 + 右键菜单（项目设置 / 文件管理器打开 / 新窗口打开 / 移除项目）。
  - **工作区行**：前置状态指示（选择框 / 状态圆点 / `StatusRing` / `StatusWaitingRing` / 同步加载器）+ 标题（支持 `Title`/`Branch` 切换、`>= 992pt` 桌面内联重命名）+ 尾随 diff 统计或相对时间 + 快捷键角标 `1–9` + 悬停渐变遮罩（`TrailingActionScrim`）下的**一键归档**与 `⋮` 菜单；次行 `WorkspaceMetaRow`（分支、项目、扁平 Host 徽标、可点 PR/MR 号、CI check、运行中服务摘要、`WorkspaceLabelChip`、插件行徽章）；悬停弹出 `WorkspaceHoverCard`。
  - **批量多选**：菜单选 `Select` 进入批量模式，底部浮出 `WorkspaceSelectionToast`（数量 + 批量归档 + `Esc` 退出）。
- **显示偏好菜单**（`width: 232`，支持页内钻取）：`分组`（项目/状态/无）、`排序`（手动拖拽/创建时间/最近提示/状态/状态变更）、`标题`（标题/分支）、`显示`（8 个 Meta 项开关 + CI 样式 + 尾随 Diff/时间 + 插件徽章）、`主机筛选`、`项目筛选`、`标签筛选` + `管理标签`、`显示后台工作区`。
- **空态**：筛选无结果提供清除按钮；无项目渲染两张与工作区行同宽高的动作卡（`添加项目` + `导入会话`）。
- **底栏**（`sidebar-footer-layout.ts`）：上方 `UsageSidebarItem` + 插件 footer 行；底部图标条（`添加项目`、`主机`、`计划`、`已归档`、`插件` | `帮助与支持`、宽度不足时的**响应式溢出菜单**、`设置`）；`HostPicker` 支持搜索与 RTT 延迟；`HelpMenu` 含快捷键弹窗、Changelog、诊断、Discord/GitHub 与多 Host 版本号。
- **手机端侧栏 Chrome**（`components/sidebar/phone/`）：顶部 Paseo Lockup + 右上悬浮胶囊（显示偏好 + 主机），底部悬浮胶囊（搜索/设置/更多 Sheet）+ 右下长按 `180ms` 可划出最近 3 个 `(project, host)` 的 `FloatingPlusLauncher` FAB。

![侧栏显示偏好菜单](./screenshots/07-sidebar-display-prefs.png)

### 3.2 Add Project 3-Tab 流、Edit Project 与 New Workspace 内联表单
- **Add Project**（`add-project-flow/index.tsx`，桌面高固定 `560pt`）：头部多 Host `HostPill`（离线保草稿），3 个 Tab（`Ctrl+1–3` 切换）：`Existing`（目录实时搜索 + 原生 Browse）、`Clone`（GitHub 仓库搜索 + 父目录选择）、`New folder`（新建文件夹名 + 父目录）；底部 `↑↓` / `Enter` 快捷键提示与主按钮。
- **Edit Project Sheet**（`project-edit-sheet.tsx`，`maxWidth: 440`）：重命名 + 自定义图标（文件上传 / URL / 恢复默认首字母）。
- **New Workspace**（`screens/new-workspace/form/index.tsx`）：**内联** Project 选择器（含 `No project` 与 `Add project`）、Host 选择器、**Isolation** 选择器（`项目目录` / `新建 worktree` / `已有 worktree`）、**Base Ref** 选择器（分支与 PR/MR，`Branch off` vs `Check out`，已检出警告）、插件扩展字段、启动模式（聊天 vs 终端配置）、`导入会话` 按钮与内联 Composer（支持空提示词直接建空工作区）。

![Add Project 3-Tab 弹窗](./screenshots/05-add-project-dialog.png)
![New Workspace 内联隔离选择](./screenshots/06-new-workspace-isolation.png)
![New Workspace Isolation 下拉选项](./screenshots/06b-new-workspace-isolation-menu.png)

### 3.3 全局浮层：Workspace Switcher HUD、Command Center 与快捷键矩阵
- **MRU Workspace Switcher HUD**（`workspace-switcher/`）：`Ctrl+Tab` / `Ctrl+Shift+Tab`（按住切换释放跳转，或点按浏览），居中卡片展示 `52pt` 行、数字键帽 `1–5` 快速直达。
- **Archived Workspaces**：不设独立弹窗，统一收编进 Command Center 的 **`已归档`** Tab（`Ctrl+Y`）及 `全部` 页预览区，支持多 Host 搜索与一键 `Unarchive`。
- **Command Center**（`command-center/`）：桌面 `640 × 560`（顶部留白 `48pt`），含 4 个根 Tab（`全部` / `工作区` / `已归档` / `操作`，`Tab`/`Shift+Tab` 切换）与子列表钻取（文件搜索 `Ctrl+P`、切模型、主题、插件子列表），支持模糊匹配高亮与远端搜索加载态；手机端为全屏反转列表 + 底部悬浮搜索框。
- **Keyboard Shortcuts Dialog**（`components/keyboard-shortcuts-dialog.tsx`）：按 `?`（焦点不在输入框/终端内）或从 Help / Command Center 打开，按域 + 插件分组，支持搜索。

![Command Center 命令中心](./screenshots/14-command-center.png)
![Keyboard Shortcuts 快捷键弹窗](./screenshots/15-shortcuts-dialog.png)

| 操作 | macOS 桌面 | Windows/Linux 桌面 | Web |
| --- | --- | --- | --- |
| 命令中心 / 搜索文件 / 已归档 | `Cmd+K` / `Cmd+P` / `Cmd+Y` | `Ctrl+K` / `Ctrl+P` / `Ctrl+Y` | 同右 |
| 打开项目 / 新建工作区 | `Cmd+O` / `Cmd+N` | `Ctrl+O` / `Ctrl+N` | 同右 |
| MRU 切换 / 跳 1–9 / 上下工作区 | `Ctrl+Tab` / `Cmd+1..9` / `Cmd+[/]` | `Ctrl+Tab` / `Ctrl+1..9` / `Ctrl+[/]` | `Alt+\`` / `Alt+1..9` / `Alt+[/]` |
| 置顶 / 归档 / 撤销归档 | `Cmd+Shift+P` / `Cmd+Shift+⌫` / `Cmd+Z` | `Ctrl+Shift+P` / `Ctrl+Shift+⌫` / `Ctrl+Z` | 同右 |
| 新建标签 / 关标签 / 重开标签 | `Cmd+T` / `Cmd+W` / `Cmd+Shift+T` | `Ctrl+T` / `Ctrl+W` / `Ctrl+Shift+T` | `Alt+Shift+W/T` |
| 智能体 / 终端 / 差异 / 浏览器 / 文件 | `Cmd+Shift+A` / `Ctrl+Shift+\`` (`v0.23.0`: 待核) / `G` / `B` / `E` | `Ctrl+Shift+A` / **`Ctrl+J` (`v0.23.0` 实测)** / `G` / `B` / `E` | 同右 |
| 左/右/双侧栏 / 专注模式 | `Cmd+B` / `Cmd+E` / `Cmd+.` / `Cmd+Shift+F` | `Ctrl+B` / `Ctrl+E` / `Ctrl+.` / `Ctrl+Shift+F` | 同右 |
| 最大化窗格 / 设置 / 切主题 | `Cmd+Shift+⏎` / `Cmd+,` / `Cmd+Alt+T` | `Ctrl+Shift+⏎` / `Ctrl+,` / `Ctrl+Alt+T` | 同右 |
| 聚焦输入框 / 切模型 / 思考 / 模式 | `Cmd+L` / `Cmd+/` / `Cmd+Shift+/` / `Shift+Tab` | `Ctrl+L` / `Ctrl+/` / `Ctrl+Shift+/` / `Shift+Tab` | 同右 |
| 听写 / 语音 / 静音 / 中断 / 帮助 | `Cmd+D` / `Cmd+Shift+D` / `Space` / `Esc` / `?` | `Ctrl+D` / `Ctrl+Shift+D` / `Space` / `Esc` / `?` | 同右 |

---

## 第 4 章：工作区界面、标签栏、分屏与右侧 Dock

- **Workspace Header**（`screens/workspace/header/`）：
  - 左：侧栏折叠 + 标题（副标题显示项目名）+ `工作区操作 (⋯)`（复制路径、复制分支、导入会话、嵌套 `已归档的智能体 ›`、显示设置）。
  - 右：`HostRefusalHeaderButton` + 插件头按钮 + **`工作区脚本`**（运行状态着色 + 内联 Start/Stop/Restart/终端/打开 URL/复制 URL + 嵌套 Tunnel 选择）+ **打开外部编辑器 Split Button**（感知当前文件与行号）+ **智能 Git 操作 Split Button** + **侧边面板切换**（`Ctrl+E`）。
- **Focus Mode**：桌面 `Ctrl+Shift+F` 隐藏顶栏与侧栏，仅保留当前聚焦窗格与退出按钮。
- **Tab Strip**（`screens/workspace/tabs/`）：
  - 宽 `64–160pt`，支持滚轮横向滚动、边界渐隐与拖拽重排。
  - 标签内含：状态环/等待点图标（精确匹配背景色挖空）、单行截断标题、未保存修改圆点（`未保存的更改`）、悬停 `TrailingActionScrim` + `×`、中键关闭、**Agent 富 Tooltip**（完整标题 + 7 位 ID + 最近活动时间）。
  - **完整右键菜单**：复制恢复命令、复制 ID、重命名、关闭左侧/右侧/其他、重载智能体、文件操作 + `Open With…` 子菜单、关闭。
  - **`+` 新建标签页菜单**：`智能体`、`终端`、`差异`、`浏览器`、`重新打开已关闭的标签页`、`已归档的智能体 ›`、以及全部**终端配置（含图标与 `编辑配置`）**。
- **递归分屏与全功能右侧 Dock**（`components/split-layout.tsx`, `explorer-sidebar/dock.tsx`）：
  - 任意嵌套水平/垂直 `SplitGroup`，拖拽标签到任意窗格预览 **5 区落点**（center/left/right/top/bottom）；`RetainedPanel` 保证分屏/最大化不卸载活面板。
  - 右侧 **Explorer Sidebar Dock** 与主区共享完全一致的 `WorkspaceTabs` + `WorkspacePanelHost`，支持多标签（文件/更改/PR/终端/智能体/插件面板）及跨区自由拖拽。
- **移动端工作区**：`CompactWorkspaceHeader`（带标签计数按钮打开可搜索 `MobileWorkspaceTabSwitcher` Sheet）+ `SheetPane` 临时浏览面板（带 Back 与 `Open as Tab` 提升按钮）。

![新建工作区后的空新建标签页](./screenshots/07b-workspace-new-tab-empty.png)
![+ 新建标签页菜单](./screenshots/10a-new-tab-menu.png)
![工作区脚本顶栏下拉菜单](./screenshots/10b-workspace-scripts-menu.png)

---

## 第 5 章：Agent 对话时间线、交互卡片、Composer 与语音

### 5.1 时间线架构与全部 10 类条目
- **滚动与锚定**：`BottomAnchorController` 显式区分 `sticky-bottom` 与 `detached`（滚离底部显示居中 `48×48` 悬浮回底按钮）；`useDisclosureHold` 保证展开/折叠工具组或长消息时不跳屏；左侧/右侧留白区显示 `ChatOutlineRail` 缩略导览条（≥ 2 条提示词时）；`Mod+F` 使用服务端搜索 + CSS Custom Highlight API 跨页跳转。
- **10 类条目**：
  1. `user_message`：右对齐气泡（`surface3`，右上小圆角），内置 `PromptText`（将 `@"path"` 与 `/command` 渲染为内联胶囊）、附件缩略图与 `AttachmentLightbox`、超长 `EdgeFade` 折叠展开；尾随悬停行含时间、`RewindMenu`（按能力过滤 `conversation`/`files`/`both` 并自动回填草稿与附件）与复制。
  2. `assistant_message`：全宽无气泡 Markdown（支持 LaTeX 数学公式、语法高亮代码块复制、内置 **Mermaid 图表渲染与全屏缩放**、可点击工作区文件/行号链接、`#123` Forge 链接、右键 `LinkMenu`、富文本+纯文本选区复制）。
  3. `thought`：受 `autoExpandReasoning` 控制，关闭时并入 `ToolCallRunRow` 分组。
  4. `tool_call`：统一 1..N `ToolCallRunRow`（单条增长为多条混合调用组不卸载组件，摘要聚合“读取了 1 个文件 / 编辑了 2 个文件…”并带 `LabelShimmer`）；展开后按 `ToolCallDetail.type` 走专用渲染（`edit` 语法高亮 Diff、`shell` 黑底 `$ cmd`、`read/write` 带行号代码、`search`、`paseo` 内部工具），特例 `plan` → `PlanCard`、`speak` → 语音气泡。
  5. `turn_summary`：完成后折叠中间工具/思考为单行摘要，展开沿垂直 **`IndentRail`** 缩进呈现（如 `Thinking → Read src/index.ts → Thinking`）。
  6. `notification`：info/warning/error 内联提示行。
  7. `todo_list`：结构化任务清单卡。
  8. `compaction`：居中分割线 `─── ✂ Compacted context (preTokens) ───`。
  9. `provider_switch`：居中分割线 + 可展开上下文迁移摘要卡。
  10. `plugin`：插件自定义时间线卡片与 `ChatFooterItem`。
- **交互卡片与回合页脚**：
  - `PermissionRequestCard`：流内尾部渲染，计划审批内嵌 `PlanCard`，普通权限直接复用分类型 `ToolCallDetailsContent`（非原始 JSON）。
  - `QuestionFormCard`：最高 `45%` 视口内部滚动，多题时带 **带勾选标示的标题 Tab (`QuestionNav`)**、单选圆/多选框、Markdown 选项文案与可选 `option.preview` 代码对比块。
  - `TurnFooter`：运行中显示 `SyncedLoader` + **运行中实时 Fork** + `LiveElapsed`；完成后固定 `24px` 高度防跳动，含富文本复制、Fork（新标签/新工作区）、`TurnMetricsButton`（桌面 HoverCard / 移动 Sheet）及悬停切结束时间戳的耗时文本。
  - 底部替代提示条：`ArchivedAgentCallout`（一键取消归档）与 `ParentAgentCallout`（子智能体跳回父智能体）。
  - `ImportSessionSheet`：按 Provider 并行查询（单源错误可重试）、200ms 搜索、当前工作区/全局切换、分页 `Load More`、`alreadyImported` 计数与草稿页 `ComposerImportPill`。

### 5.2 Composer 全量解剖与语音交互
- **输入区（`PromptEditor`）**：单字符串驱动将 `@"file"` 与 `/command`/`/skill` 渲染为原子内联胶囊（支持句中 `/skill` + `Skill` 徽章与客户端 `/exit` `/clear`）；右上 **`Maximize2` 全屏展开**（不卸载实例与状态）；空框 `↑/↓` 历史回溯；智能 HTML→Markdown 粘贴与文件拖拽；可配 `Enter` / `Mod+Enter` 发送及运行中 `interrupt`/`steer`/`queue` 默认行为；暂存切换 Provider/模型横幅。
- **附件 `+` 菜单与自适应托盘**：`Add Image`、`Paste Image`、`Add Issue or PR`（远程搜索 + 自动关联当前分支 PR）、插件附件源、`Add File`；托盘按实测宽度将溢出项折叠为摘要胶囊，图片点击放大 `AttachmentLightbox`。
- **5 档响应密度 `AgentControls` 与 2 栏 `ModelBrowser`**：`full` → `condensed` → `tight` → `compact` → `iconOnly`（12px 滞后）；宽屏双栏 `560pt` 模型选择器（左栏 `192px` `配置文件` + 各 Provider + 齿轮直达设置，右栏策展/展开更多 + 每行快速新建配置 + 全键盘导航）；窄屏退化为多页 `AgentSettingsDrawer`；右侧比例 **SVG `ContextWindowRing`** 圆弧（`<70%` 灰 / `70–90%` 琥珀 / `>90%` 红，HoverCard 含费用/指标/Host 用量刷新）。
- **Tracks 轨道**：Composer **上方透明悬浮 `ComposerTrackBar`**（`BackgroundWorkTrack`、`AgentHeartbeatsTrack`、`ParentAgentPill`、`AgentTaskList`、`SubagentsTrack` [多状态段计数 + 批量归档完成项 + Detach/Archive + 页内钻取]、插件 Pills、`WorkspaceDiffStatPill`）；Composer 内部停靠 `ComposerQueueTrack`（编辑恢复文本+附件+暂存切模型、立即发送、取消）。
- **语音与听写**：听写触发后 **`DictationOverlay` 内联替换 Composer 底栏**（取消 + `VolumeMeter` + 计时 + **双提交按钮：`插入` 与 `插入并发送`**）；实时语音 **`RealtimeVoiceOverlay`** 同位置替换底栏（`VolumeMeter` + 静音圆钮 + 红色停止圆钮 + 等待提示音 `thinking-cue`）。

![工作区草稿与 Composer](./screenshots/08-workspace-chat-composer.png)
![2 栏模型与配置文件选择器](./screenshots/09-model-browser-popover.png)
![Pi 真实对话回合（浅色）](./screenshots/08b-workspace-live-chat-pi.png)
![工具调用与思考分组展开（IndentRail）](./screenshots/08c-tool-call-expanded.png)

---

## 第 6 章：代码工作流表面（Explorer、Git/Diff/Review、Editor、Terminal、Scripts、Schedules、Browser、Plugins）

- **Files 树**：排序（名称/修改时间/大小）、隐藏文件切换、新建文件/文件夹/刷新、**树内行内输入新建与重命名**（无模态框）、远程搜索切扁平结果（含 `Reveal in Files`）、拖拽文件到聊天、分组完整右键菜单。
- **Changes 树与 Git Actions**：`BranchSwitcher` + `WorkspaceBaseBranchPicker`（`branch -> baseRef`）+ PR/MR `#N` 徽章；`DiffModeMenu`（`All`/`Uncommitted`/`Committed`）；单子目录路径压缩 + 目录级 `+/-` 统计；底部可折叠 `CommitsSection`；顶栏 **15 动作智能 `GitActionsSplitButton`**（commit/pull/push/pull-and-push/pr/merge-pr-*/auto-merge/merge-branch/merge-from-base/archive-workspace）。
- **Forge PR/MR 面板**：`ChecksRing` 进度环 + 按状态分桶检查列表（含**“将日志添加到聊天”**）+ 活动时间线（含**“将评论/评审/全部添加到聊天”**）。
- **文件面板体系**：内置 `builtin:markdown`（YAML front-matter 表格 + 工作区相对链接）、`builtin:html`（CSP 沙箱 Preview ↔ Source）、`builtin:image`（可平移缩放 `ZoomableImage` + 浮层工具条）、`builtin:source`（CodeMirror 6 ≤1 MiB，可选 **Vim 键位** + `Ln/Col` 状态栏 + `FileConflictAlert`）；支持 `Open With…` 与首次选择 `FilePanelPicker` + `Settings → 文件`。
- **Diff 查看器与内联审阅**：工具栏含刷新、折叠所有文件、并排/统一切换、**隐藏空白差异**、**自动换行长行**；桌面 `TreeRail` / 移动 `JumpToFile` FAB；行号悬停 `+` 写评注，悬浮 **`Send N comments`** 选择目标智能体直接发送。
- **统一浮角 `PaneFind`**：`340px` 自动避让角标（重叠高亮时自动上下翻转角落），共享给 Editor（含 Replace）、Terminal 与 Chat。
- **Terminal**：本地路径/`:row:col`/URL 识别、剪贴板贴图、远端拖拽上传、可配回滚行数（默认 `10000`）；移动端 3 套响应式虚拟按键栏（粘性 `Ctrl/Alt/Shift` + `Enter` + 键盘显隐切换 + 选区悬浮 `Copy` 胶囊）。
- **Schedules**：多 Host 聚合、`Active`/`Ended` 分段、可视化 `CadenceEditor` + `CombinedModelSelector` + `local|worktree` 隔离。（注：Paseo 无独立日志抽屉。）
- **Workflows**：Paseo `v0.22.4` **无 Workflows GUI**（仅存在后端库 `packages/workflows`）。
- **In-App Browser**：常驻 WebView 池、**14 种设备视口预设**、**DOM 元素选择器/批注**（悬停高亮 + React 源码定位 + 编号遮罩 + 截图 → 添加到聊天）、**一键截图**、**开发者工具**、彩色多 Profile 管理。
- **Plugins Gallery & 24 类扩展槽**：顶层多 Host `PluginsScreen`（`已安装` / `浏览`、搜索、分类、排序、`精选` 4 卡条、`全部插件`）；**5 Tab `PluginPage`**（Settings/Overview/Scorecard [4 段健康度条]/Updates/Details）；多 Host 安装 Sheet；根级 **`PluginExecutionApprovalSheet`**（客户端 Bundle 执行确认队列）；24 类扩展槽覆盖 Screen/Settings/Sidebar View/Header & Footer Item/Footer Icon/Workspace Row Badge/Workspace & Agent & File Panel/Header Button/Composer Pill & Item/Attachment Source/New Workspace Item/Chat Footer/Code Block Renderer/Markdown Matcher/Timeline/Command Center/Action & Keybinding/Slash Command/Theme 等。

![右侧资源管理器 - 文件树](./screenshots/11-workspace-explorer-files.png)
![右侧资源管理器 - 更改树](./screenshots/12a-workspace-explorer-changes.png)
![主区差异查看器 + 右侧更改树](./screenshots/12-workspace-explorer-changes-diff.png)
![终端标签页](./screenshots/13a-terminal.png)
![内置浏览器工具栏](./screenshots/13b-browser.png)
![计划任务页面](./screenshots/17a-schedules.png)
![顶层多 Host 插件商店](./screenshots/17b-plugins-gallery.png)

---

## 第 7 章：Settings（本机 + 主机）全量信息架构与 Usage

### 7.1 Settings 路由与分栏
- **App-level（此设备）8 项**：`通用`、`主机`（可钻取 `ClientHostDetailPage`：多路由延迟、主机外观 Icon/Color/Badge 预览、移除主机）、`外观`、`侧边栏`、`聊天与面板`（发送、详细程度、打开位置、编辑器 Vim、终端回滚、浏览器配置文件）、`快捷键`（可交互多键和弦录制 + 冲突检测 + Reset all）、`通知`（总开关、5 个事件独立开关、插件静音、系统权限、声音、测试通知、麦克风权限）、`关于`（版本、Changelog Sheet、稳定/nightly 渠道、自动更新策略、实时分步 `AppDiagnosticSheet`、测试音频、社区链接）。
- **Host-level（主机）12 项**（顶部 `HostPicker` 切换）：
  1. `提供商` → 拖拽排序 + 行级启停 + 3 步 `AddProviderSheet` + 钻取 **`ProviderDetailPage`**（动态配置、OAuth/Device Code 登录流、安装/更新、环境变量、自定义模型、发现模型搜索与策展勾选）
  2. `智能体配置文件` → 独占 3 列宽表 + 右侧停靠/浮层 Inspector Drawer（`CombinedModelSelector`、图标色板、Mode、Thinking、System prompt、Notes、动态 Provider options）
  3. `工具与提示词` → 系统提示词 Sheet、主开关 `启用工具` + 4 子分组折叠、`Paseo 技能` 选择 Sheet
  4. `项目` → 钻取 **`ProjectSettingsScreen`**（乐观锁冲突横幅、重命名/图标、Worktree 初始化/清理脚本、Scripts CRUD、分支/提交/PR 元数据生成 prompt、移除项目）
  5. `工作区` → 合并后自动归档 + 元数据生成模型与指令
  6. `语音` → 极简 2 卡 3 入口（听写 STT、语音聆听 STT、语音朗读 TTS）弹出 `SpeechProviderSheet`（各自独立 Local/OpenAI + 单选模型列表 + InfoTip + `Set by ENV_VAR` 锁定）
  7. `使用情况` → 与 `UsageModal` 共享完整报告卡片视图
  8. `终端` → Terminal Agent Hooks 开关 + Terminal Profiles CRUD（弹窗编辑、排序、图标）
  9. `插件` → 跳转顶层 `/plugins`
  10. `设备` → 访问状态、主机密码 Sheet、访问控制开关（含断开影响预览）、此设备列表、`连接其他设备`（两步 QR/链接/Tailscale）、中继与 Tailscale 卡片
  11. `MCP 服务器` → 4 张清爽卡片（服务器开关/URL+隧道+自定义 URL/Bearer+OAuth+审批队列/设置指南抽屉）+ 根部全局 OAuth 审批浮窗
  12. `守护进程` → 状态徽章 + PID、托管开关、退出后保活、日志路径/查看、CLI 完整状态、重启后恢复智能体、释放空闲智能体、危险区域（重启 / 重启并关闭终端）
- **Usage 3 表面**：① **Sidebar Footer**（离屏测量 5 档无跳动自适应 `meters/labels/compact/values/wrapped`，按**单窗口/单余额粒度 Pin**）；② **`UsageModal`**（`640px` 居中 Dialog，齿轮 `UsageOptions` 支持切 Host/源显隐/侧栏显示/已用或剩余、卡片拖拽排序、`usagePace` 耗尽预测、单卡刷新）；③ **`AgentUsage`**（嵌在上下文窗口详情内的紧凑卡片）。

![Usage 使用情况弹窗](./screenshots/16-usage-modal.png)
![Settings - 通用](./screenshots/18-settings-general.png)
![Settings - 侧边栏](./screenshots/20a-settings-sidebar.png)
![Settings - 聊天与面板](./screenshots/20b-settings-chat.png)
![Settings - 快捷键](./screenshots/21a-settings-shortcuts.png)
![Settings - 通知](./screenshots/21b-settings-notifications.png)
![Settings Host - 提供商列表](./screenshots/22-settings-host-providers.png)
![Settings Host - Pi 提供商详情](./screenshots/22b-settings-host-provider-detail.png)
![Settings Host - 智能体配置文件](./screenshots/23a-settings-host-profiles.png)
![Settings Host - 工具与提示词](./screenshots/23b-settings-host-tools.png)
![Settings Host - demo-repo 项目设置](./screenshots/24-settings-host-projects.png)
![Settings Host - 语音](./screenshots/25a-settings-host-voice.png)
![Settings Host - 设备](./screenshots/25b-settings-host-devices.png)
![Settings Host - MCP 服务器](./screenshots/25c-settings-host-mcp.png)
![Settings Host - 守护进程](./screenshots/25d-settings-host-daemon.png)

---

## 第 8 章：当前 Lyrel 现状与全量差距总览矩阵

| 域 | 分类 | 差距摘要（Paseo vs Lyrel 现状） | 后端/桌面协同 |
| --- | --- | --- | --- |
| **A. 壳层与原语** | 视觉/原语 | `Button`/`SegmentedControl` 为矩形圆角而非全胶囊；缺少 `AdaptiveModalSheet`、`src/ui/settings/` 统一行原语族、双档 `Switch`、半透明 `status*Tint` 胶囊徽章、3 阶边框梯与 10 色 `identity-colors` | 纯客户端 |
| **A. 壳层与原语** | 布局/IA | 桌面顶栏 `40pt` vs `36pt`；侧栏宽度未持久化（默认 `300` vs `320`）；无 `Focus Mode (Ctrl+Shift+F)`；无 0-Host `WelcomeScreen`；原生菜单缺 `View` 缩放/重载/全屏/DevTools；无 25 个外部编辑器探测 | 菜单/外部编辑器 `[需后端协同]` |
| **A. Onboarding** | 布局/IA | Lyrel 3 步顶 Tab（Providers/Daemon/Relay）vs Paseo 5 步左轨（外观/提供方/项目推荐/编排/移动端） | 历史项目推荐 `[需后端协同]` |
| **A. 侧边栏** | 布局/IA | 缺 Pinned 分区与置顶、缺 `Status` 分组与 5 排序/手动拖拽、缺显示偏好钻取子菜单（8 Meta 开关/项目&标签筛选/后台工作区）、缺 `WorkspaceHoverCard`/悬停一键归档/内联重命名/批量多选 Toast/项目右键菜单、缺 `SidebarFooterOverflowMenu` 与 `HostPicker` 延迟搜索 | 标签持久化与排序视协议情况 |
| **A. 项目/新建** | 交互/IA | `AddProjectDialog` 缺 `Ctrl+1–3`/GitHub 实时搜索/固定高度；缺 `ProjectEditSheet`；`NewWorkspaceScreen` 缺内联 Isolation/Worktree/Base Ref/PR/Terminal Profile/插件项 | GitHub 搜库/图标 `[需后端协同]` |
| **A. 浮层/快捷键** | 交互/IA | 缺 `WorkspaceSwitcherHud (Ctrl+Tab)`；Archived 未集成进 Command Center（`Ctrl+Y`）；Command Center 缺 4-Tab/子列表钻取/高亮/最近项；缺约 25+ 全局快捷键与可交互录制弹窗；移动端侧栏缺悬浮胶囊与长按 `+` FAB | 纯客户端 |
| **B. 工作区/标签** | 交互/IA | 标签栏缺右键菜单（ID/恢复命令/重命名/批量关闭/Reload/Open With）、缺状态环/未保存点/富 Tooltip/中键关闭；缺 `Split Down` 与 5 区跨区拖拽分屏预览；右侧栏是固定按钮切换而非全功能多标签 `ExplorerSidebarDock`；缺紧凑 `MobileWorkspaceTabSwitcher`/`SheetPane` | 保持 NSH `DockArea` 内核前提下补齐 |
| **B. 时间线/卡片** | 交互/IA | 缺悬浮回底按钮、`ChatOutlineRail`、`TurnSummaryLine` + `IndentRail`；工具调用缺统一 1..N `ToolCallRunRow` 与分类型 `ToolCallDetailsContent`；用户气泡缺附件/`PromptText` 胶囊/长消息折叠；Markdown 缺 Mermaid/`LinkMenu`/`AttachmentLightbox`；`PermissionCard`/`QuestionFormCard` 缺 `PlanCard`/多题 Tab/Markdown 选项/Preview；`TurnFooter` 缺运行中 Fork 与富文本复制；缺 `ArchivedAgentCallout`/`ParentAgentCallout` | 部分字段依赖后端 |
| **B. Composer/语音** | 交互/IA | 缺全屏展开、历史回溯 `↑/↓`、暂存切模型、`Enter`/`Mod+Enter` 与 `interrupt/steer/queue` 设置；缺 `+` 菜单图片/粘贴图片/Forge PR 搜索；缺 5 档响应密度与 `AgentSettingsDrawer`；`ModelBrowser` 缺全键盘/策展折叠/重试/i18n；`ContextWindowRing` 仅静态边框；缺 `BackgroundWorkTrack` 与 `ParentAgentPill`；`SubagentsTrack` 缺批量归档/Detach；听写缺底栏替换双提交（插入 vs 插入并发送） | `BackgroundWork`/Forge 搜 `[需后端协同]` |
| **C. Explorer/Git/Forge** | 交互/IA | Files 树缺排序/隐藏文件/行内新建重命名/拖入聊天/右键菜单；Changes 缺内联 `BranchSwitcher + BaseBranch`、Diff 模式菜单、`CommitsSection`、目录压缩；顶栏 Git 缺 15 动作智能 Split Button；Forge 缺 `ChecksRing` 与日志/评论一键加入聊天 | 智能 Git/外部编辑器 `[需后端协同]` |
| **C. Editor/Diff/Find** | 交互/IA | 缺 HTML 沙箱预览、可缩放 `ZoomableImage`、Markdown front-matter 表格、文件关联 `Open With`/`FilePanelPicker`/Settings→Files、Vim 模式；Diff 缺隐藏空白/换行/右键菜单/移动 `JumpToFile`；`PaneFind` 分散未统一为自动避让浮角 | 纯客户端（Editor 需核 NSH API） |
| **C. Terminal/脚本/计划** | 交互/IA | Terminal 缺回滚行数设置、剪贴板贴图、远端拖拽上传、3 布局移动按键条（缺 `Alt/Shift/Enter`/键盘切换/悬浮 Copy）；Scripts 缺顶栏下拉快速操作；Schedules 缺多 Host 聚合、可视化 `CadenceEditor` 与 `CombinedModelSelector` | 远端上传 `[需后端协同]` |
| **C. Browser/Plugins** | 交互/IA | Browser 缺 14 视口预设、DOM 元素选择器/批注、一键截图、DevTools、Profile 色板；Plugins 缺顶层多 Host Gallery、`5-Tab PluginPage`（含 Scorecard）、`PluginExecutionApprovalSheet`；6 类插件槽缺失（`addHeaderButton`/`addChatFooterItem`/`addSidebarFooterIcon`/`addAgentPanel`/`addTheme` 等），6 类已定义但未挂载主界面；`HtmlFrame` 缺自动测高与 `outbox` | Browser 批注/多 Host 插件 `[需后端协同]` |
| **D. Settings/Usage** | 布局/IA | 缺 `SettingsListAndItem` 三栏与移动推栈、缺 `SettingsLeaveGuard`、缺 3 个独立钻取详情页（`ClientHost`/`Provider`/`Project`）；General 缺 9 语言与真实 CLI 安装开关；Sidebar/Chat & Panes/Shortcuts/Notifications/Daemon 多处精简或占位；Providers/Profiles/Tools/Workspaces/Terminals/Voice/Devices/MCP 需对齐 Paseo 卡片+抽屉 IA；Usage 缺单窗口 Pin/5 档自适应测量/`UsageOptions` 齿轮/耗尽预测/拖拽排序 | 9 语言/OAuth 登录流 `[需后端协同]` |
| **Lyrel 独有优势项** | 待统一风格 | **`WorkflowsPanel`**（`WorkflowGateCard` + `WorkflowYamlValidator`）、**`ScheduleLogsView`**（计划任务运行日志抽屉）、**`PluginLogsDrawer`**（脱敏实时日志）与两阶段 Git 插件更新预览、**`RealtimeVoicePanel`** 丰富诊断控台 | 已存在，建议保留并收编进 Paseo 原语视觉体系 |
| **架构取舍分歧项** | 待拍板 | 1) Editor 显式 `Ctrl+S` + 冲突横幅 vs 800ms 自动保存；2) Diff Review 注入草稿附件 vs 直接发送给选中 Agent；3) Realtime Voice 独立浮窗 vs Composer 底栏内联替换；4) 内置 Terminal Profile 为 Shell 模板 vs CLI 工具模板；5) 底层保留 NSH `DockArea` 与虚拟化 `<List>` | 见下一轮 `/grill-with-docs` 讨论 |
