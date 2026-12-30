# 07: Agent 对话时间线、交互卡片、Turn Footer 与 `ImportSessionSheet`

- `Status: wontfix`
- `Wave: Wave 1`
- `Priority: P0`
- `Category: 纯客户端`
- `Blocked by: 01, 06`

## 目标与背景

将 **Agent session** 对话时间线、交互卡片、回合页脚与会话导入弹层全面对齐 Paseo `v0.23.0`（以实跑 `Pi` 截图 `08b`、`08c` 为直接视觉标杆）。Mermaid 遵循 `ADR-0006` 诚实降级策略（桌面沙箱 `HtmlFrame`/离线静态渲染 + 源文本回退，移动/受限降级代码块）。

## Paseo 对照基准

- 参考文档：[paseo-ui-ux-reference.md 第 5.1 节](../paseo-ui-ux-reference.md)
- 对照截图：[08b-workspace-live-chat-pi.png](../screenshots/08b-workspace-live-chat-pi.png)、[08c-tool-call-expanded.png](../screenshots/08c-tool-call-expanded.png)、[26-workspace-dark-mode.png](../screenshots/26-workspace-dark-mode.png)
- 源码锚点：
  - `paseo/packages/app/src/agent-stream/{view.tsx, bottom-anchor-controller.ts, turn-footer.tsx, turn-collapse/, chat-outline/, chat-find/}`
  - `paseo/packages/app/src/tool-calls/detail-level/overview/view.tsx`
  - `paseo/packages/app/src/components/{message.tsx, tool-call-details.tsx, question-form-card.tsx, rewind/, archived-agent-callout.tsx, import-session-sheet.tsx, markdown/}`

## Lyrel 涉及文件与改动设计

1. **滚动锚定与大纲导览**（`src/components/AgentTimeline.tsx`、`src/components/ChatOutlineRail.tsx`）：
   - 实现 `BottomAnchorController` 语义（`sticky-bottom` vs `detached`）：滚离底部时出现居中 `48×48` 悬浮回底按钮；展开/折叠工具组或长消息保持阅读锚点不跳屏。
   - 新增左侧/右侧留白区 **`ChatOutlineRail`**（≥ 2 条提示词时展示，悬停预览 / 长列表滚动弹窗跳转任意用户消息）。
2. **全部 10 类时间线条目对齐**（`src/components/AgentTimeline.tsx`、`src/components/TimelineCards.tsx`）：
   - `user_message`：右对齐气泡（`surface3`、`rounded-2xl`、右上小圆角）；内置 **`PromptText`** 渲染 `@"path"` 与 `/command` 胶囊；渲染已附附件缩略图与 `AttachmentLightbox`；超长消息 `EdgeFade` 折叠展开；悬停行含时间、能力门控 **`RewindMenu`**（`conversation`/`files`/`both` + 自动回填原文本与附件到 Composer）与复制。
   - `assistant_message`：全宽无气泡 Markdown（可点击绿色工作区文件链接、`#123` Forge 链接、右键 `LinkMenu`、代码复制、Mermaid 沙箱渲染+源码回退/缩放、`AttachmentLightbox` 全屏缩放图片）。
   - `thought`：受 `autoExpandReasoning` 控制；未全局展开时归入 `ToolCallRunRow`。
   - `tool_call`：统一 1..N **`ToolCallRunRow`**（单条增长为混合多条组不卸载组件，聚合摘要如“读取了 1 个文件 / 编辑了 2 个文件…” + `LabelShimmer`）；展开按 `ToolCallDetail.type` 走分类型 **`ToolCallDetailsContent`**（`edit` 语法 Diff、`shell` 黑底 `$ cmd`、`read/write` 带行号、`search`、`paseo` 内部工具）；`plan` → `PlanCard`、`speak` → 语音气泡。
   - `turn_summary`：完成后按设置折叠为单行摘要，展开沿连续垂直 **`IndentRail`** 缩进呈现（严格对齐 `08c-tool-call-expanded.png`：`Thinking → Read src/index.ts → Thinking`）。
   - `compaction` / `provider_switch`：居中分割线（剪刀/迁移图标 + `preTokens` + 可展开上下文迁移摘要卡）。
3. **Permission & Question 卡片**：
   - `PermissionApprovalCard`：流内尾部渲染，计划审批用 `PlanCard`，普通权限复用分类型 `ToolCallDetailsContent`（告别裸 JSON）。
   - `QuestionFormCard`：最高 `45%` 视口内部滚动，多题时带 **带勾选标示的标题 Tab (`QuestionNav`)**、单选圆/多选框、Markdown 选项文案与可选 `option.preview` 代码对比块。
4. **`TurnFooter` 与底部替代提示条**：
   - 运行态移至流尾部（`SyncedLoader` + **运行中实时 Fork** + `LiveElapsed`）；完成态固定 `24px` 高防跳动，含富文本复制、Fork（新标签/新工作区）、`TurnMetricsButton` 与悬停切结束时间戳的耗时文本（如 `工作了 3s, ended 19:13`）。
   - 新增 **`ArchivedAgentCallout`**（一键取消归档）与 **`ParentAgentCallout`**（子智能体跳回父智能体）替换底部 Composer。
5. **`ImportSessionSheet` 升级**（`src/components/ImportSessionSheet.tsx`）：
   - 动态 Daemon Provider 目录 + 图标（去硬编码 5 项下拉）、按 Provider 并行查询与单源失败重试横幅、200ms 搜索、当前工作区/全局切换、分页 `Load More`、`alreadyImported` 计数与草稿页 `ComposerImportPill`。

## 验收标准

- [ ] 实跑一轮 `Pi` 对话时，气泡、绿色文件链接、折叠 `读取了 1 个文件`、展开 `IndentRail`、`工作了 Xs`、`TurnFooter` 按钮与 `08b`/`08c`/`26` 视觉高度一致。
- [ ] 滚离底部出现 `48×48` 悬浮回底按钮；展开/折叠工具组时视口锚点稳定无剧烈跳动。
- [ ] `RewindMenu` 支持三档范围并能把原提示词与附件回填进 Composer。
- [ ] `QuestionFormCard` 支持多题 Tab 导航、Markdown 选项渲染与 `option.preview` 预览块。
- [ ] `ImportSessionSheet` 支持动态多源并行加载、单源重试、全局/工作区切换与分页。

## 验证命令与视觉对账清单

- `nsh check`、`nsh build`、`nsh test`（涵盖 `BottomAnchorController`、混合工具组聚合、Rewind 草稿回填、Question 多题 Tab 与 ImportSession 并行/错误态测试）。
- Windows 11 实机对比 `08b`、`08c`、`26` 截取 Light/Dark 时间线、工具展开、Permission/Question、Rewind 与 `ImportSessionSheet`。

## Comments

- 已集成 `575a2f4e174d1b5e83fb6b3c1575157064ec6a1f` 与 `c1db4fdfb7925ae4f92a0c7466389deccaddcb0f`：Timeline sticky/detached bottom anchor 与 reduced-motion 回底、TurnFooter worked/ended 指标、动态 Provider ImportSession（并行源、单源失败重试、200ms 搜索、当前工作区/全局、客户端 Load More、already-imported 计数）。
- 集成后已运行：`nsh check` 通过；`nsh test src/components/timeline_utils.test.ts src/components/ImportSessionSheet.test.ts --offline` 通过，10/10；`git diff --check` 通过。
- Import Session 分页使用现有 API 的递增 limit，未伪造 cursor 协议；ChatOutlineRail、完整 PromptText/附件 lightbox/Markdown Mermaid、Permission/Question 全量对齐、Archived/Parent callout 和 Windows 实机视觉/键盘/屏幕阅读器验收仍未完成，保持 `Status: ready-for-agent`。

- **2026-12-30 — 归档关闭**：本轮已有实现已 squash 合入本地 `main`。本票不再单独推进；原验收清单及验证记录保留，未完成项由 [工单 19](19-remaining-paseo-parity-and-verification.md) 继续跟踪。归档不代表全量验收通过。
