# Composer 体系（RichEditor 输入、Agent controls、Attachment tray 与三条 Composer track）

Type: grilling
Status: open
Blocked by: 08, 10, 12, 13

## Question

如何基于 NSH `0.11.0` `RichEditor` 与 `src/ui/` 构建统一的 **Composer** 体系，完整承载 `@` 文件提及、`/` 命令补全、**Agent controls** 与 **Agent profiles**、**Attachment tray**、三条 **Composer track**（**Queue track** / **Subagents track** / **Tasks track**）、**Steer** 与打断语义、**Heartbeat** 药丸以及新建 **Workspace** / **Provider** 会话导入流程？

### 职责边界与参考基线

- **接管模块**：`paseo/packages/app/src/{composer/,agent-controls/,agent-commands/,agent-profiles/,agent-queue/,agent-skills/,attachments/,client-slash-commands/,create-agent-preferences/,new-workspace-launch/,provider-selection/,subagents/,rich-text/,project-suggestions/,add-project-flow/}`、`paseo/packages/app/src/screens/new-workspace-screen.tsx`，以及 `paseo/docs/{glossary.md,agent-lifecycle.md,providers.md}`。
- **前置依赖**：[Agent 会话生命周期、Timeline 引擎与全量无 Node.js Provider 适配器架构](./08-agent-runtime-timeline-and-rust-providers.md)、[Lyrel NSH 设计系统（DESIGN.md、主题语义 Token、动效规范与 src/ui/ 组件库）](./10-nsh-design-system-tokens-motion-and-ui-layer.md)、[跨平台应用壳层原型验证（Desktop 多窗口/TitleBar/DockArea、Mobile 三栏手势/Sheet 与自托管 Web）](./12-prototype-cross-platform-shell-and-dock-layout.md)、[Agent 对话流（虚拟化 List Timeline、流式平滑揭示、工具调用折叠与 TextView Markdown）](./13-agent-timeline-streaming-and-markdown-surface.md)。

### 本单待决定的核心架构/设计问题

1. **基于 `RichEditor` 的 **Composer input** 与草稿持久化**：设计 `@`（调用 Daemon `directory_suggestions` 搜索）、`/`（混合 **Provider** 命令与客户端 slash 命令，如 `/clear`）、粘贴/拖拽图片与文件、多行自适应高度与 Enter/Shift+Enter（Desktop vs Mobile）发送策略，以及按 `(workspaceId, agentId | draftId)` 键控的草稿与幂等 `idempotencyKey`/`messageId` 复用规则。
2. **Agent controls、DraftOptionsModel 与 Agent profiles**：落实草稿和运行中会话的 **Provider** / **Model** / **Mode** / Thinking / provider-native `controls` 与 `options` 联动（严格以 Daemon 返回为准，切换 Provider 重置、应用 **Agent profile** 一次性写入后不保留绑定与漂移追踪），以及 `agent-profiles` CRUD 与备注展示。
3. **Attachment tray 与多源附件管线**：支持本地文件（经二进制分片上传）、图片（含文本型 Pi/OMP 模型落盘提示兼容）、代码片段、**Forge** issue / **Change request**（PR/MR）、Review 草稿评论、**Fork** 的 `chat_history` 附件，以及未来 **Plugin** 贡献的附件源（保持图标可序列化 `PluginSerializableIcon`）。
4. **三条 **Composer track** 与 **Heartbeat** 药丸**：
   - **Queue track**（内嵌 Composer 车道，编辑/重排/移除/立即提升）；
   - **Subagents track**（悬浮药丸 + 面板，含跨 **Connected host** 子代理与只读 provider `child_session`，Mobile 以 **Sheet tab** 呈现）；
   - **Tasks track**（结构化任务清单）；
   - **Heartbeat** 药丸（当前 **Agent session** 同会话定时提醒的创建、修改 cron、删除）。
5. **Steer、Queue 与 Interrupt 交互契约**：清晰呈现运行中回合的 “Send and steer” vs 加入 **Queue track** vs Stop/Escape 中断语义；处理等待权限审批时发送 **Steer**（自动先拒绝阻塞权限）以及中断丢弃未读 steer 的 UI 反馈。
6. **Add Project、New Workspace 与 Provider 会话导入流程**：设计添加 **Project**、新建 **Workspace**（**Isolation**：**Project directory** / **New worktree** / **Existing worktree**；**Branch off / Check out**；启动目标选择 **Agent session** 或 **Terminal profile**；磁盘就绪即导航并观察异步创建进度），以及列出并导入外部 CLI 历史会话（`listImportableSessions` → `importSession`）。

### 约束与交付出口

- **约束**：Composer 内部逻辑严禁散落到无关页面组件中，统一收敛在 `src/composer/`；所有输入表单遵循 `forms.md` 非框架状态模型与加载态门控；必须适配 Desktop 键盘流与 Mobile 键盘安全区（`InputAccessoryView`）。
- **交付出口**：产出 `src/composer/` 模块边界、`RichEditor` 插件/建议契约、**Agent controls** 与三条 track 的状态转换表、新建工作区与会话导入流程规格以及交互测试清单。
