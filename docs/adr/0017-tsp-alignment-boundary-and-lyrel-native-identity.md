# `TSP v1` 诚实对齐边界与 Lyrel 原生工作台职责分离

- 状态：accepted

## 背景与决策

ADR-0010 落地 `TSP v1` 互操作与命令透镜后，进一步对齐 `TSP v1` 协议（并改善 `omp` 等会话程序与交互式 CLI 的原生渲染体验）面临一个核心张力：若照搬 Tern 的 Web/CSS 渲染模式、工作台专属特性及宽泛节点通告，会导致 Lyrel 退化为 Tern 的克隆体，并冲击原生 GPUI 性能、等高终端网格选区坐标（**几何代次**）以及 ADR-0011/0012 确立的安全与工作台边界。为此确立以下长期对齐边界：

1. **严格「诚实协商」原则，收窄 `hello.kinds` 与零虚标 `hello.features`**：`hello.kinds` 仅通告已具备原生 GPUI 精画能力的受控核心集合（覆盖 `omp` 会话与常见 CLI 卡片/表格/列表/进度/弹窗，以及 `lyrel.ast_diff` / `lyrel.markdown`），移出尚未精画的长尾 kind，交由程序按 TSP 规范自动降级为基础节点或 `rows`；后续每精画一个再开放一个（渲染器内部仍保留温和的未知节点文本兜底）。`hello.features` 与前端实际能力严格 1:1 对齐，补齐 `scroll`/`reveal` 滚动与 `font: "sans"|"mono"` 字体切换，消除虚标。
2. **原生 GPUI / `gpui-kit` 语义组合优先，明确不实现 CSS `styles` 引擎**：只对齐 TSP 的语义结构与交互协议，不通告也不解析 `styles`（`s` 动词 CSS 样式表）。遵循 `gpui-kit` 的「Composition before invention」与「Desktop before web convention」原则，全面以 `gpui-kit` 现有语义组件与 Lyrel 既有能力替代裸 `div()` 手搓：
   - 标准 `md` 直接复用 `gpui_kit::component::text::TextView::markdown` 与 `insights.rs` 同源的 Markdown AST 安全过滤（原样展示不安全 HTML、禁用外链图片加载、仅允许安全链接），不另建 Markdown 解析渲染器；`lyrel.markdown` 保留现有 `MarkdownEditorState` 只读视图；
   - 标准 `code` 与 `diff` 优先复用 `gpui_kit::component::diff` 与 `lyrel-workbench-editor` 的 `highlight_code_spans`/`highlight_code_lines`，且**标准 `diff` 严格保持只读，绝不具备 `lyrel.ast_diff` 补丁审批卡的写盘权限**；
   - `kbd`、`badge`/`seg`、`spinner`/`shimmer`、`progress`/`meter`、`tabs`、`toast`、`icon`（命名图标）、`kv`、表单基础控件、分割线与工具提示分别优先映射至 `gpui-kit` 的 `Kbd`、`Badge`/`Tag`、`Spinner`/`ShimmerText`、`Progress`、`TabBar`、`Alert`、`Icon`/`IconName`、`DescriptionList`、`Checkbox`/`Radio`/`Separator`、`Tooltip`；
   - `image` 复用仓内 `decode_static` / `RenderImage` 与 `gpui_kit::img(...)`，经 `PushClient::read_blob` 拉取内存字节并带明确缓存失效归属；PUA `icon` span 优先使用终端配置的等宽/Nerd Font 字体并在缺失时回退可读 Unicode 符号。
3. **守住 Lyrel 工作台分工边界，不引入重叠的 Tern 专有特性**：永久维持零信任白名单拒绝 `web` 与 `media`（网页与本地预览归属 Lyrel 自身的**浏览器（侧面板）**与**HTML 预览**）；暂不引入与工作台**侧面板**、**窗格进程树**、**块（Block）**画布和**收件箱（Inbox）**职责重叠的 Tern 专有 UI 特性（`aside`/`prefs`、`tray`、`jobs`）。高频指针与弹窗交互聚焦 `tool` 审批按钮、`overlay` 锚定定位（结合 `Root` / `FocusTrapElement` / `Escape` 退出与 `actions.outside` 点击外部关闭）、`picker` 选择激活、基于 `ContextMenuExt`/`PopupMenu` 的原生右键 `actions.menu` 与 `dblclick`、以及 `actions.copy` / `actions.open`；其中 `actions.open` 与 `md` 链接复用现有安全打开通道：`http://`/`https://` 交由**系统浏览器**打开，本地/工作区路径路由至工作台作为只读/代码**块（Block）**打开（严禁对不可信 TSP 路径调用 `open_external_path`），拒绝其他危险 URI scheme。
4. **控制端权威同步动态环境、显式滚动所有权与 `flow` 独立面板**：遵循 ADR-0006 增量协商与 ADR-0008 控制端权威，以向后兼容的可选扩展方式由当前控制端窗口向 `lyrel-runtime` 同步真实 `cell` 像素尺寸、`dark` 主题、`hour12` 与窗口 `visible` 状态，由 runtime 统一驱动 `hello`、`resize`、`ev: "theme"` 与 `ev: "visible"`（多端漫游时本机与托管远端一致，以控制端为准），并修正 `unknown surface <sf>` 错误消息格式。前端通过持久 `ScrollHandle` 显式持有 `main` 与 `flow` 的滚动所有权，以驱动真实的 `scroll`/`reveal` op 并避免无所有权的嵌套滚动。`flow` 表面本轮保留独立底部面板形态以保护等高终端网格性能与**几何代次**坐标映射，按 `(anchor, surface_id)` 升序排列并提供单卡折叠/关闭与一键清空，clean-pane 期间自动隐藏、退出后恢复。
5. **终端侧原生选区编辑（`edit`/`undo`/`typeahead`）延后独立评估**：当前阶段键盘输入继续走标准 PTY 与 `splice` 增量同步，避免将复杂的原生文本选区、软换行光标映射与 IME 预编辑耦合进本轮协议对齐。

## 备选方案与取舍

- **放弃维持 70+ 宽白名单通告**：通告未精画的长尾 kind 会阻止 `tern-sdk` / 程序降级为可读的 `rows`，反而劣化用户体验；宁缺毋滥更符合 TSP 协议设计。
- **放弃在 GPUI 中引入 CSS 子集解析器或复刻 `tray`/`jobs`/`aside`**：在原生桌面框架中维护伪 CSS 盒模型成本高且视觉割裂；引入 Tern 专有托盘和侧停靠配置会与 Lyrel 的侧面板、进程树和收件箱形成双轨冲突。
- **放弃自建轻量 Markdown/Diff/菜单/图标组件或对所有标准 `md` 实例化 `Entity<MarkdownEditorState>`**：`gpui-kit 0.13.0` 已内置 `TextView::markdown`、`Diff`、`PopupMenu`、`IconName` 等全套语义组件且 `insights.rs` 已有安全 AST 过滤范式，直接复用既减少重复代码，又避免流式 `md` 气泡的编辑器 Entity 重建抖动与焦点抢占。
- **放弃本轮改造终端网格做 `flow` 行间可变高混排**：混排会重做终端滚动锚定、框选复制、查找高亮与**几何代次**鼠标坐标映射，风险与收益不成比例，留待后续独立架构演进评估。
- **放弃不改线协议而把 `dark`/`cell`/`hour12` 长期写死在 runtime**：托管远端终端无法读取桌面端主题与字体度量，控制端可选同步能在零破坏兼容的前提下修复跨机与明暗主题切换一致性。
