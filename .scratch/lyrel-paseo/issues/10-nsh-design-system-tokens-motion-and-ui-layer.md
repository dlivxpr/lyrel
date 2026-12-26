# Lyrel NSH 设计系统（DESIGN.md、主题语义 Token、动效规范与 src/ui/ 组件库）

Type: grilling
Status: open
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
