# Lyrel NSH 设计系统（DESIGN.md、主题语义 Token、动效规范与 src/ui/ 组件库）

Type: grilling
Status: resolved
Blocked by: 04

## Question

如何在编写任何业务页面前，严格按照 NSH Design Guides 与 Coding Guides，建立 Lyrel 自有的 `DESIGN.md`、`nsh.json` 语义主题与动效 Token、单族 SVG 图标体系、中英双语 i18n 基线以及包裹 `nsh/base` 的 `src/ui/` 全套样式化基础组件库？

### 职责边界与参考基线

- **接管模块**：`paseo/docs/{design.md,hover.md,forms.md,menus.md,floating-panels.md,running-indicators.md,file-icons.md,i18n.md}`、`paseo/packages/app/src/{styles/,components/ui/,i18n/,appearance/}`，对照 NSH 规范（`nsh-design-guides` 与 `nsh` Coding Guides）与 `.nsh/types/nsh/{tokens,base,i18n}.d.ts`。
- **前置依赖**：[NSH 0.11.0 全平台组件能力边界与 Paseo 客户端全界面映射调研](./04-research-nsh-011-capabilities-and-paseo-ui-surface-mapping.md)。

### 本单待决定的核心架构/设计问题

1. **视觉方向与 `nsh.json` 语义 Theme Tokens**：定义 Lyrel 浅色/深色（light/dark）全套语义色阶、圆角、排版（等宽代码字体与 UI 字体层级）、间距与阴影/毛玻璃层次（macOS/iOS Liquid Glass、Windows Acrylic、Linux/Web 回退策略），以及面向未来 **Plugin** 主题覆写的 token schema。严禁业务层出现裸 hex/RGB/调色板类。
2. **三端目标家族密度与交互规范**：确定 Desktop/Web（紧凑指针控件、hover 揭示语义 `isHovered || revealsWithoutHover`、visible focus ring、键盘 Tab/Arrow/Enter/Space/Escape 导航）与 Mobile（iOS/Android 44pt/48dp 最小热区、Bottom Sheet 优先、系统返回键与 Haptics 反馈）的共享语义与差异尺寸表。
3. **Motion Tokens 与 `DESIGN.md` 动效清册规范**：定义全局 duration、easing、spring、位移动画距离与缩放比例 token；约定每个新增或改动屏幕必须在 `DESIGN.md` 先行登记 Motion Inventory（状态变化 → NSH 原生工具：transitions/motions/springs/`LayoutAnimation`/`Shader` → token → `reduceMotion` 降级），杜绝生硬瞬切与无意义 JS 帧循环。
4. **`src/ui/` 核心控件清单与 `nsh/base` 一一映射**：锁死所有业务页面只允许从 `src/ui/` 组合、禁止直接消费 `nsh/base` 控件或局部重写样式：逐一规划 `Button`、`IconButton`、`Input`/`Textarea`、`Select`、`Combobox`、`Checkbox`/`Switch`/`RadioGroup`、`Tabs`、`Menu`/`ContextMenu`/`Submenu`、`Popover`/`HoverCard`/`Tooltip`、`Dialog`/`AlertDialog`/`Sheet`、`Collapsible`/`Accordion`、`Toast`/`Badge`/`Skeleton`/`StatusPill`、`DataTable`、`Tree`、`Command` 等组件的 `variant`、`size`、状态样式与内部 part 样式完整性。
5. **单族 SVG `Icon`、`ProviderIcon` 与 Material 文件图标体系**：选定唯一 SVG 图标家族（如 Lucide）封装 `src/ui/Icon`（严禁 GUI 使用字符或 emoji 充当图标）；制定 `ProviderIcon` 回退与 SVG 安全校验规则（对齐 `findSvgIconProblem`）；设计基于 Material Icon Theme 的文件/目录图标索引方案并确保支持 `wasm32` / 离线打包。
6. **国际化（`nsh/i18n`）与文案规范**：确认首发语言集合（至少 English 与 Simplified Chinese 全量对齐，兼顾后续扩展）及 `GLOSSARY.md` 权威术语在 UI 文案中的强制映射规则（避免同义词漂移），以及非 React 表单校验/加载状态门控模式（对齐 `paseo/docs/forms.md`）。

### 约束与交付出口

- **约束**：遵循 `nsh-design-guides` 的 Finishing Checklist（radius、typography、spacing、alignment、color、hover、pressed、states、motion）与无障碍检查表；`src/ui/` 严禁反向依赖 `src/pages/` 或 `src/store/`；不在此 ticket 内手写业务页面代码。
- **交付出口**：产出可落盘的 `DESIGN.md` 骨架与 Token 表、`src/ui/` 组件 API 契约清单、图标与 i18n 目录规范，以及基于 `nsh test` + 浅/深色截图的设计基座验收标准。

## Answer

本单（Q1–Q6）已全部确认定稿，并已落盘根目录权威设计规范 [DESIGN.md](../../../DESIGN.md)。

### 1. 视觉方向、语义 Theme Tokens 与平台材质

- **核心语义 Token（`nsh.json` `"theme"` 浅/深色成对定义）**：完整使用 NSH 自动生成的 32 个核心语义 Token（`background`/`foreground`/`card`/`popover`/`primary`/`secondary`/`muted`/`accent`/`destructive`/`border`/`input`/`ring`/`radius`/`chart-1..5`/`sidebar*`），并扩展 Lyrel ADE 专用语义角色（`success`/`warning`/`info` 及其 foreground、`diff-add`/`diff-remove`、`mode-planning`/`mode-moderate`/`mode-dangerous`）。严禁业务代码出现裸 hex/RGB/调色板类；未来 **Plugin** 主题覆写统一经 `setTheme()` 走同一 schema。
- **字体与材质分层**：UI 正文采用系统平台字体（禁用 CJK 装饰性大写/过大字距），代码/标识/快捷键/对齐数字（`tabular-nums`）使用等宽字体；桌面默认自绘标题栏（`titleBar: { style: "hidden" }` + `TitleBar`/`titleBar()` 安全区）；macOS/iOS 26+ 浮层按需用 Liquid Glass（`backdropFilter: "blur(20px)"` 降级）；Windows 11 主窗在 `nsh.json` `"window"` 声明 `backdrop: "mica"`、浮层用 Acrylic；Linux/Web 用实色语义表面；无边框滚动边缘统一使用 `fadingEdgeLength={12}`。

### 2. 双目标交互家族密度与交互规范

Phase 1 聚焦 **Desktop/桌面 Web** 与 **Mobile（iOS/Android/Mac Catalyst/移动 Web）** 两大图形家族（CLI 独立承担终端工作流，暂不设 NSH TUI 目标）：
- **Desktop / 桌面 Web**：指针与键盘优先；紧凑尺寸（按钮 `24/28/32pt`、图标 `14–16pt`、行高 `28–36pt`）；次要行操作采用 `isHovered || revealsWithoutHover` 且关键动作永远具备键盘路径与 `ContextMenu`/`Menu` 入口；完整可见 focus ring 与 Tab/Arrow/Enter/Space/Escape 导航。
- **Mobile**：硬守触摸热区下限（iOS `44×44pt` / Android `48×48dp`）、正文 `>= 16pt`、控件按内容与 `min-h-11` 随 `fontScale()` 伸缩；次级选单与面板优先走 `Sheet` / `NavStack`（`Select presentation="auto"`）；接入系统返回手势、`BackHandler` 与 `Haptics`，禁用 hover-only 与 tooltip 依赖。

### 3. Motion Tokens、`DESIGN.md` 动效清册与 UI Gallery

- **`src/ui/motion.ts`**：集中声明 `duration`（`instant 0ms` / `fast 120ms` / `normal 200ms` / `slow 320ms`）、`easing`、`spring.snappy`、`scale.pressed = 0.97`、`offset.popup = 4pt` 及完整 `reduceMotion` 降级策略；仅使用 NSH 原生动画工具（transitions/springs/`LayoutAnimation`/`AnimatedValue`/`Shader`），严禁 JS 定时器帧循环。
- **开发硬门禁**：每个新增或改动屏幕编码前必须先在 [DESIGN.md](../../../DESIGN.md) 登记 Motion Inventory；并内置 `src/ui/` Gallery 调试页集中展示全控件变体、尺寸、交互态（hover/pressed/focus/selected/disabled/loading/invalid）以供浅/深色截图审查。

### 4. `src/ui/` 组件 API 契约清单与三条架构红线

- **三条红线**：① 业务页面仅允许从 `src/ui/` 与基础布局原语（`View`/`Text`/`Scroll`/`List`）组合，严禁直接从 `nsh/base` 导入控件或在业务层覆盖颜色/圆角/字号；② 每个 `src/ui/` 控件必须一一包装对应 `nsh/base` 原语并完整样式化所有可见 part（`Select` 不得用 `Popover` 拼、`Menu` 嵌套必用 `Submenu`、`Tabs`/`ToggleGroup` 不得用 `View` 拼）；③ `src/ui/` 严禁反向依赖 `src/pages/` 或 `src/store/`。
- **首批核心控件清单（统一暴露 `variant`/`size`/正向状态 props 与单对象事件负载）**：
  - 图标：`Icon`、`FileIcon`、`ProviderIcon`
  - 操作与输入：`Button`、`IconButton`、`Input`、`Textarea`、`Field`、`ShortcutInput`
  - 选择与开关：`Select`、`Combobox`、`Checkbox`、`Switch`、`RadioGroup`、`ToggleGroup`
  - 导航与浮层：`Tabs`、`Menu`、`ContextMenu`、`Submenu`、`Popover`、`HoverCard`、`Tooltip`、`Dialog`、`AlertDialog`、`Sheet`、`Collapsible`、`Accordion`
  - 反馈与数据展示：`Toast`、`Badge`、`StatusPill`、`Avatar`、`Surface`、`ListItem`、`Separator`、`Empty`、`Skeleton`、`Spinner`、`DataTable`、`Tree`、`Command`

### 5. 单族 SVG 图标体系与 `nsh/i18n` 双语基线

- **图标三件套（严禁 GUI 文本字符/emoji 充当图标）**：① `src/ui/Icon` 统一采用 **Lucide** 静态 `.svg` 资产与 token 着色；② `src/ui/FileIcon` 采用构建期离线预处理（色度收敛 + 安全清洗）的 `material-icon-theme` 静态映射，保证 `wasm32` 与离线零开销；③ `src/ui/ProviderIcon` 内置图标静态打包，远端/插件不受信任 SVG 经 `ext/lyrel-native` 白名单清洗校验（对齐 `findSvgIconProblem`）并安全回退通用图标。
- **国际化与表单规范**：启用 `nsh/i18n` 下的 `locales/en.yml` 与 `locales/zh-CN.yml` 全量对齐（由 `.nsh/types/nsh/translations.d.ts` 提供编译期键名与 `%{param}` 检查）；所有文案严格遵守 [GLOSSARY.md](../../../GLOSSARY.md) 术语映射；表单统一用 `Field` 管理 label/control/description/error 与 pending/防重复提交/可恢复错误内联提示。

### 6. 设计基座验收标准

1. **行为与无障碍测试（`nsh test`）**：覆盖每个 `src/ui/` 控件与浮层的 trigger → selection/submission → result、键盘焦点顺序/Escape 回焦点、disabled/empty/error/loading 状态（显式声明 `platform: "windows" | "macos" | "linux"` 与 Mobile viewport）。
2. **视觉与 Finishing Checklist 验收**：运行 `src/ui/` Gallery 采集 Desktop 与 Mobile 浅/深色截图，逐组核销 NSH Design Guides Finishing Checklist（`radius`、`typography`、`spacing`、`alignment`、`color`、`hover`、`pressed`、`states`、`motion`）与 Accessibility Checklist。
