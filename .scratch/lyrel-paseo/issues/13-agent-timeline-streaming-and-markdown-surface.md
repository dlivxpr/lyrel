# Agent 对话流（虚拟化 List Timeline、流式平滑揭示、工具调用折叠与 TextView Markdown）

Type: grilling
Status: open
Blocked by: 08, 10, 11, 12

## Question

如何基于 NSH `0.11.0` 的虚拟化 `List` 与 `TextView` 原生构建高性能、可回收、不跳动的 **Agent session** 对话流，完整复刻 Paseo 的流式平滑揭示、工具调用折叠锚定、运行态指示器、交互式权限/问答卡片、Markdown 选区/文件链接与 **Fork** / Rewind 回合脚部操作？

### 职责边界与参考基线

- **接管模块**：`paseo/packages/app/src/{timeline/,agent-stream/,tool-calls/,assistant-file-links/,assistant-image/,assistant-selection-copy/,markdown-matchers/,chat-rail/,agent-presentation/,background-work/,pane-find/,archived-agents/}`、`paseo/packages/protocol/src/{paseo-tool-call-detail.ts,paseo-tool-presentation/,tool-call-display.ts,tool-groups.ts,timeline-identity.ts,timeline-turn.ts}`，以及 `paseo/docs/{timeline-sync.md,agent-stream-performance.md,agent-stream-disclosure.md,running-indicators.md,markdown-renderer.md,native-text-selection.md}`。
- **前置依赖**：[Agent 会话生命周期、Timeline 引擎与全量无 Node.js Provider 适配器架构](./08-agent-runtime-timeline-and-rust-providers.md)、[Lyrel NSH 设计系统（DESIGN.md、主题语义 Token、动效规范与 src/ui/ 组件库）](./10-nsh-design-system-tokens-motion-and-ui-layer.md)、[客户端连接运行时、ext/lyrel-native 单一拥有者状态边界与本地 Replica Cache 架构](./11-client-host-runtime-state-ownership-and-replica-cache.md)、[跨平台应用壳层原型验证（Desktop 多窗口/TitleBar/DockArea、Mobile 三栏手势/Sheet 与自托管 Web）](./12-prototype-cross-platform-shell-and-dock-layout.md)。

### 本单待决定的核心架构/设计问题

1. **虚拟化 `List` 行模型与复用安全**：以领域消息 `id` 为 key，展开态/折叠态/滚动锚点/选区全部存放在按 `id` 索引的外部状态中，严禁在复用 row/cell 内创建持久化 signal；设计向后分页加载完整回合（`wholeTurns`）与 gap recovery 时的可视位置锚定策略，以及 pane 内查找（`pane-find`）定位方案。
2. **流式文本聚合（Coalescing）与平滑揭示**：决定文本 delta 合并窗口与 paced reveal 节拍是在 Rust `ext/lyrel-native` 还是 TSX store 执行，确保既消除到达块卡顿又不产生不必要的 JS/UI commit 风暴（验证 `nsh test --trace` 目标指标）。
3. **运行态指示器与动效预算**：使用 NSH 原生 `Animated` / `Motion` / `Shader` 实现 loader、状态环与工具调用 shimmer，严格遵守 `reduceMotion`，避免 CSS keyframes 或常驻 JS `requestAnimationFrame` 唤醒。
4. **工具调用卡片、折叠锚定与交互式权限/问答**：将归一化 `ToolCallDetail`（shell/read/edit/write/search/MCP/Lyrel tool 等）分组渲染为折叠/展开卡片，落实 `agent-stream-disclosure.md` 的锚点保持契约；完整设计权限审批（Allow/Deny/ACP ordered chooser options）与多步 `question` 问答卡片 UI（含允许跳过可选输入 vs 取消整组对话框）。
5. **`TextView` Markdown、原生选区、图片与代码围栏渲染器**：核实 NSH `0.11.0` `TextView` 的流式增量更新性能、跨段落原生文本选择与复制、可点击工作区文件/行号链接与内联图片（受限 `data:`/本地代理路径），以及对接未来 **Plugin** **Code block renderer** 的扩展槽位。
6. **回合脚部操作、上下文 Usage 与 Fork / Rewind**：设计已结束回合的 Copy、耗时、上下文窗口与单 Agent **Usage report** 展示（Desktop hover card / Mobile sheet）、Rewind 确认与 `unknown` 错误提示，以及 **Fork** 菜单（“Fork in a new tab” / “Fork in a new workspace”：已结束回合锁定边界，运行中回合省略边界以捕获流式输出，并在 **Provider** 只读子代理窗格禁用）。

### 约束与交付出口

- **约束**：必须复用 NSH `List` 与 `TextView`（禁止手写 Markdown 解析器或用 `Scroll + Each` 渲染对话流）；遵循 [GLOSSARY.md](../../../GLOSSARY.md) 中 **Agent session**、**Steer**、**Fork**、**Usage report** 术语。
- **交付出口**：产出 Timeline reducer 与视图模型数据结构、展开锚点与滚动回收测试计划（含 `nsh test` 回收与长列表跳动测试）、权限/问答卡片与 Fork/Rewind 交互规格，以及 `DESIGN.md` 动效清册条目。
