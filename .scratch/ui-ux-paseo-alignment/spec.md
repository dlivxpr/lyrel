# Lyrel 全量 UI/UX 对齐 Paseo (`v0.23.0`) 总规格说明书（`spec.md`）

- **状态**：已拍板（待按工单依次实现）
- **基准文档**：[paseo-ui-ux-reference.md](./paseo-ui-ux-reference.md)（含 `./screenshots/` 下 43 张 1200×799 实机截图）
- **关联决策**：[ADR-0006](../../docs/adr/0006-paseo-v023-ui-ux-alignment-and-nsh-kernel-boundary.md)、[ADR-0001](../../docs/adr/0001-full-stack-rust-daemon-with-paseo-wire-compatibility.md)、[ADR-0004](../../docs/adr/0004-rust-builtins-and-lyrel-native-plugin-contract.md)、[GLOSSARY.md](../../GLOSSARY.md)
- **本会话范围**：仅完成方案设计与工单落盘，不包含任何 Lyrel 业务代码修改。

---

## 1. 对齐基准与强制协作纪律

| 基准 | 版本 / 路径 | 职责 |
| --- | --- | --- |
| **视觉与交互最终基准** | 本机实装 `C:\Program Files\Paseo\Paseo.exe`（`v0.23.0`）+ [paseo-ui-ux-reference.md](./paseo-ui-ux-reference.md) | 视觉密度、按钮形态、配色对比度、菜单层级、快捷键（如 `Ctrl+J` 新建终端、14 项 Git 动作）、Provider 行开关与最终实机验收标准 |
| **组件结构与状态机参考** | 仓库 `paseo/`（`v0.22.4` @ `bc54926e5`） | 交互状态机、边界条件、派生色公式、键盘焦点恢复与无障碍契约 |

> [!IMPORTANT]
> **强制实现纪律**：后续执行每张工单时，**必须**同步对照实时运行的 `Paseo.exe`（`v0.23.0`）、`paseo/` 源码与对应 `./screenshots/*.png` 截图，不得仅凭本文档或记忆猜测细节。若 `Paseo.exe` 需运行，必须使用隔离 `PASEO_HOME`、`PASEO_ELECTRON_USER_DATA_DIR` 与临时端口。

---

## 2. 已确认的核心架构与边界决策（Q1–Q15）

### 2.1 对齐哲学与 NSH `0.11.0` 原生内核边界
- **表层 1:1 对齐 Paseo**：语义 Token、OKLCH 派生阶梯、全胶囊 `Button`/`SegmentedControl`、正圆 `IconButton`、无边框半透明 `StatusBadge`、36pt 桌面顶栏、`AdaptiveModalSheet`、`src/ui/settings/` 行原语族、信息架构与交互流全面对齐 Paseo `v0.23.0`。
- **底层保留 NSH `0.11.0` 原生内核**：
  - 列表使用 NSH 虚拟化 `<List>`（禁止改回非虚拟化 `ScrollView`）。
  - 工作区布局与右侧 **Explorer sidebar** 使用 NSH 原生 `<DockArea>`（已核验 `.nsh/types/nsh/base.d.ts:4214-4295` 原生支持多标签组、右侧 Dock、跨区拖拽保活 state、`renderDropIndicator`、`renderDragPreview` 与 `< 600pt` 自动紧凑抽屉）。
  - Diff 查看器直连 NSH `<DiffView>` 原生属性（`ignoreWhitespace`、`softWrap`、`expandAll`、`patch` + `renderFileHeader`/`toggleFile` 与内联批注）。
  - 桌面窗口保留 NSH 原生窗口控制按钮与 Windows 11 Mica（`backdrop: "window"`）。

### 2.2 4 项明确的交互行为边界（写入 `ADR-0006`）
1. **Editor 保存策略**：保留 Lyrel **显式 `Ctrl+S` 保存 + 3 动作 Stale-write conflict 横幅（含内联 Diff 对比）**，避免并发 Agent 改文件时静默覆盖。
2. **Diff Review 评论移交**：采用 Paseo 悬浮 **`Send N comments` + Agent 选择器**，但默认动作为 **“注入草稿（不自动发送）”**，并显式提供 **“直接发送”** 选项。
3. **Realtime Voice 形态**：常规语音通话对齐 Paseo，使用紧凑内联 **`RealtimeVoiceOverlay`** 直接替换 **Composer** 底栏（`VolumeMeter` + 静音圆钮 + 红色停止圆钮 + `thinking-cue`），将 Lyrel 的实时字幕、Barge-in 计数与错误引导折叠进可展开抽屉或错误弹层。
4. **默认内置 Terminal profiles**：对齐 Paseo 改为 4 个 AI CLI 模板（`Claude Code`、`Codex`、`OpenCode`、`Pi`）；新建普通终端仍直接启动当前 OS 默认 Shell。

### 2.3 Lyrel 独有增量能力与设置归属落位
- **`WorkflowsPanel`**：作为工作区 `+` 新建标签页菜单与 Command Center 的一等面板项保留（改用 Paseo 原语，不占用工作区顶栏默认按钮位）。
- **`Browser profiles` / Data**：从当前的 `Host → 守护进程` 迁回 Paseo 同款位置 **`此设备 → 聊天与面板`** 最底部，补齐彩色 Profile 增删改与打开标签计数。
- **`ScheduleLogsView`**：保留在 `SchedulesScreen` 每行 kebab 菜单（`查看运行日志`）中，以统一 `AdaptiveModalSheet` 呈现。
- **`PluginLogsDrawer` 与两阶段 Git 更新预览**：收纳进顶层 **`5-Tab PluginPage`** 详情页内。

### 2.4 3 处 NSH `0.11.0` 上游能力边界的诚实降级策略
1. **`<Editor>` 无内置 Vim 模式**：`.nsh/types/nsh/base.d.ts:4395-4465` 无 Vim prop。在 `Settings → 聊天与面板` 中不造残缺的 TSX 键盘拦截假 Vim；诚实标注“依赖上游 NSH 能力”或默认禁用并登记上游追踪说明。
2. **Markdown 内置 Mermaid 图表**：桌面端通过沙箱 `HtmlFrame` / 离线静态渲染器呈现（支持全屏缩放与源码回退）；移动/受限环境诚实降级为语法高亮代码块 + 一键复制按钮。
3. **`ContextWindowRing` 与 `ChecksRing`**：使用动态 SVG 圆弧路径绘制真比例进度环（`<70%` 中性 / `70–90%` 琥珀 / `>90%` 危险红），不使用静态纯色边框替代。

### 2.5 快捷键、语言与插件契约边界
- **快捷键**：全量对齐 `v0.23.0` 实测矩阵（Windows/Linux 新建终端 **`Ctrl+J`**、14 项可绑定 Git 动作、`Ctrl+Tab` MRU Switcher HUD、`?` 帮助弹窗、`Ctrl+Z` 撤销归档与多键和弦录制/冲突检测）。
- **国际化（i18n）**：保持 `system` + `en` + `zh-CN` 100% 严格双语对齐（补齐 `v0.23.0` 中文版漏翻的 `Add project` 等英文文案）；其余 7 种语言不作为本轮阻塞项。
- **插件契约（`ADR-0004`）**：升级为顶层多 Host `PluginsScreen` + 5-Tab `PluginPage` + 全部 24 类客户端 UI 扩展槽；根级审批队列仅面向 **Lyrel-native** 插件信任与 `HtmlFrame`/脚本授权，不引入 Node/React Native Bundle 兼容层。

### 2.6 `[需后端协同]` 纪律
- 任何依赖新 Daemon / Desktop Native / Wire 协议能力的条目均显式标注 `[需后端协同]`，严格按 `ADR-0001` 以追加式能力门控（`server_info.features.*`）演进，**禁止渲染无后端支撑的假按钮**。

---

## 3. 视觉设计规范与 Token 矩阵（同步更新 `DESIGN.md`）

| 维度 | 目标规范（对齐 Paseo `v0.23.0`） |
| --- | --- |
| **默认主题** | `system`（跟随 OS；浅色系统 → `light`，暗色系统 → `pureBlack` `#000000`） |
| **主题目录** | 9 套内置（`system`, `light`, `dark`, `zinc`, `midnight`, `claude`, `ghostty`, `nikus`, `pureBlack`）+ 插件主题合并（`resolveThemeCatalog`） |
| **派生边框梯** | `border`（暗 `1.09` / 亮 `1.12`）、`borderAccent`（`1.16` / `1.20`）、`borderFocus`（`1.36` / `1.44`） |
| **表面交互阶梯** | `surface0..4`、暗色 hover/selected `1.11 / 1.245`、亮色主区 `1.11 / 1.21`、亮色侧栏 `1.15 / 1.35`、`treeGuide`、`foregroundExtraMuted` |
| **状态与身份色** | 双阶状态色（`status*` + 半透明 `status*Tint` 无边框胶囊徽章 vs 独立高饱和 `statusDot*`）+ 10 色 `identity-colors`（fill/fg 双表） |
| **顶栏与侧栏** | 桌面顶栏 `36pt`（`BAR_HEIGHT.pointer = 36`）；侧栏默认 `320`（`200–600`，持久化，保障主区 `>= 400`） |
| **控件形态与尺寸** | `Button` / `SegmentedControl` **全胶囊圆角 (`full`)**；纯图标按钮正圆；`sm`: 指针 `28`/触控 `32`，`md`: 指针 `32`/触控 `44`；`Switch`: 指针 `34×20` / 触控 `44×26` |
| **断点** | `600`（compact↔dock）、`720`（Settings 2 栏）、`992`（侧栏内联重命名）、`1280`（Settings 3 栏 `ListAndItem`） |
| **弹层与设置行** | 统一 `AdaptiveModalSheet`（桌面居中 `maxWidth: 520`, `maxHeight: 85%`, `borderRadius: 12`, Header `minHeight: 64`；移动 Bottom Sheet）；统一 `src/ui/settings/` 行原语族 |

---

## 4. 全量 3 波次（18 张原子工单）蓝图与依赖拓扑

```mermaid
flowchart TD
  I01["01 Token / 主题 / src/ui 原语"]
  I02["02 壳层 / 菜单 / 欢迎页 / 5步引导"]
  I03["03 侧栏全功能对齐"]
  I04["04 Add/Edit Project & 内联 New Workspace"]
  I05["05 Command Center / MRU / 快捷键"]
  I06["06 Workspace 顶栏 / 标签 / 右侧多标签 Dock"]
  I07["07 Agent 时间线 / 卡片 / Turn Footer / 导入"]
  I08["08 Composer / 密度 / 模型选择器 / Tracks / 语音"]
  I09["09 Explorer / Diff / 文件面板 / Terminal / Schedules"]
  I10["10 Settings 全量 IA & Usage 3 表面"]
  I11["11 顶层多 Host 插件商店 & 12 处扩展槽"]

  I12["12 [后端] 25 个外部编辑器 & 文件管理器"]
  I13["13 [后端] 智能 15 动作 Git Split Button"]
  I14["14 [后端] Provider OAuth & BackgroundWorkTrack"]

  I15["15 [后端] Browser 14 视口 / 元素批注 / DevTools"]
  I16["16 [后端] Onboarding 历史推荐 / GitHub 搜库 / 上传"]
  I17["17 P1 移动端 & <600pt 紧凑视口对齐"]
  I18["18 全量 UI/UX 对齐终验门禁与签收"]

  I01 --> I02
  I01 --> I03
  I02 --> I03
  I03 --> I04
  I02 --> I05
  I03 --> I05
  I05 --> I06
  I06 --> I07
  I07 --> I08
  I08 --> I09
  I05 --> I10
  I08 --> I10
  I09 --> I10
  I03 --> I11
  I10 --> I11

  I03 --> I12
  I06 --> I12
  I09 --> I12
  I05 --> I13
  I06 --> I13
  I09 --> I13
  I08 --> I14
  I10 --> I14

  I06 --> I15
  I08 --> I15
  I10 --> I15
  I02 --> I16
  I04 --> I16
  I09 --> I16
  I01 --> I17
  I03 --> I17
  I05 --> I17
  I06 --> I17
  I07 --> I17
  I08 --> I17
  I09 --> I17
  I10 --> I17

  I11 --> I18
  I12 --> I18
  I13 --> I18
  I14 --> I18
  I15 --> I18
  I16 --> I18
  I17 --> I18
```

### 工单索引表

| 编号 | 波次 | 优先级 | 类别 | 前置依赖 | 工单文件 |
| --- | --- | --- | --- | --- | --- |
| `01` | Wave 1 | P0 | 纯客户端 | 无 | [01-design-tokens-themes-and-paseo-ui-primitives.md](./issues/01-design-tokens-themes-and-paseo-ui-primitives.md) |
| `02` | Wave 1 | P0 | 纯客户端 | `01` | [02-app-shell-menus-welcome-screen-and-5-step-onboarding.md](./issues/02-app-shell-menus-welcome-screen-and-5-step-onboarding.md) |
| `03` | Wave 1 | P0 | 纯客户端 | `01, 02` | [03-sidebar-full-parity-grouping-prefs-rows-labels-and-footer.md](./issues/03-sidebar-full-parity-grouping-prefs-rows-labels-and-footer.md) |
| `04` | Wave 1 | P0 | 纯客户端 | `01, 03` | [04-add-project-edit-project-and-inline-new-workspace-form.md](./issues/04-add-project-edit-project-and-inline-new-workspace-form.md) |
| `05` | Wave 1 | P0 | 纯客户端 | `01, 02, 03` | [05-command-center-4-tabs-mru-switcher-and-v023-shortcuts.md](./issues/05-command-center-4-tabs-mru-switcher-and-v023-shortcuts.md) |
| `06` | Wave 1 | P0 | 纯客户端 | `01, 02, 05` | [06-workspace-header-tab-strip-and-native-dockarea-explorer-dock.md](./issues/06-workspace-header-tab-strip-and-native-dockarea-explorer-dock.md) |
| `07` | Wave 1 | P0 | 纯客户端 | `01, 06` | [07-agent-timeline-cards-turn-footer-and-import-session-sheet.md](./issues/07-agent-timeline-cards-turn-footer-and-import-session-sheet.md) |
| `08` | Wave 1 | P0 | 纯客户端 | `01, 06, 07` | [08-composer-density-model-browser-tracks-and-inline-voice.md](./issues/08-composer-density-model-browser-tracks-and-inline-voice.md) |
| `09` | Wave 1 | P0 | 纯客户端 | `01, 06, 08` | [09-explorer-changes-diff-file-panels-terminal-and-schedules.md](./issues/09-explorer-changes-diff-file-panels-terminal-and-schedules.md) |
| `10` | Wave 1 | P0 | 纯客户端 | `01, 05, 08, 09` | [10-settings-full-ia-drilldown-pages-and-usage-surfaces.md](./issues/10-settings-full-ia-drilldown-pages-and-usage-surfaces.md) |
| `11` | Wave 1 | P0 | 纯客户端 | `01, 03, 06, 08, 10` | [11-top-level-plugins-gallery-5-tab-page-and-12-ui-slots.md](./issues/11-top-level-plugins-gallery-5-tab-page-and-12-ui-slots.md) |
| `12` | Wave 2 | P0 | `[需后端协同]` | `03, 06, 09` | [12-backend-external-editor-targets-and-file-manager-integration.md](./issues/12-backend-external-editor-targets-and-file-manager-integration.md) |
| `13` | Wave 2 | P0 | `[需后端协同]` | `05, 06, 09` | [13-backend-smart-15-action-git-split-button-and-git-shortcuts.md](./issues/13-backend-smart-15-action-git-split-button-and-git-shortcuts.md) |
| `14` | Wave 2 | P0 | `[需后端协同]` | `08, 10` | [14-backend-provider-oauth-device-code-and-background-work-track.md](./issues/14-backend-provider-oauth-device-code-and-background-work-track.md) |
| `15` | Wave 3 | P0 | `[需后端协同]` | `06, 08, 10` | [15-backend-in-app-browser-viewports-element-annotator-and-devtools.md](./issues/15-backend-in-app-browser-viewports-element-annotator-and-devtools.md) |
| `16` | Wave 3 | P0 | `[需后端协同]` | `02, 04, 09` | [16-backend-onboarding-suggestions-github-clone-search-and-uploads.md](./issues/16-backend-onboarding-suggestions-github-clone-search-and-uploads.md) |
| `17` | Wave 3 | P1 | 纯客户端（移动端） | `01, 03, 05, 06, 07, 08, 09, 10` | [17-mobile-and-compact-viewport-600pt-paseo-alignment.md](./issues/17-mobile-and-compact-viewport-600pt-paseo-alignment.md) |
| `18` | Wave 3 | P0/P1 | 终验门禁 | `01..17` | [18-final-ui-ux-parity-verification-gate-and-visual-signoff.md](./issues/18-final-ui-ux-parity-verification-gate-and-visual-signoff.md) |

`01`–`18` 已随本轮合入归档，不代表全量验收通过。尚未完成的原工单验收项统一转入 [工单 19：剩余对齐与终验](./issues/19-remaining-paseo-parity-and-verification.md)。

---

## 5. 统一工程与视觉验收门禁（每张工单必检）

1. **动效登记**：涉及新增/变更界面前，先在 `DESIGN.md` 第 7 节 Motion Inventory 补齐状态变化、NSH 动效原语、Token 与 Reduced Motion 回退。
2. **代码边界**：遵守 `AGENTS.md`（`src/ui/` 不反向依赖 `src/pages/` 或 `src/store/`；业务代码不裸调 `nsh/base`；不散落原始 hex 色值；`locales/en.yml` 与 `locales/zh-CN.yml` 100% 键对齐）。
3. **自动检查**：每次变更执行 `nsh check`、`nsh build` 与对应测试；触及 Rust（`crates/` 或 `ext/lyrel-native/`）时必须补跑 `nsh test`、`cargo test --workspace`、`cargo clippy --workspace --all-targets` 及共享 crate `--target wasm32-unknown-unknown` 检查。
4. **实机视觉对比**：在 Windows 11 执行 `nsh run --target windows` / `nsh test --target windows` 截取 **Light/Dark × Normal/Reduced Motion** 实窗截图，对照本机 `Paseo.exe`（`v0.23.0`）与 `./screenshots/*.png`；未实测平台必须如实标注未测试，不得虚报通过。
5. **分支与合并**：每个大功能切片独立 feature branch + GitHub PR，使用 **squash and merge** 保持线性提交历史。
