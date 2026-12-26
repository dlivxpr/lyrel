# Composer 体系（RichEditor 输入、Agent controls、Attachment tray 与三条 Composer track）

Type: grilling
Status: resolved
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

## Answer

本单（Q1–Q6）已全部确认定稿，已在 [DESIGN.md](../../../DESIGN.md) 登记 Composer 与三条轨道的 Motion Inventory，并锁定了 `src/composer/` 模块边界、`RichEditor` 契约、`DraftOptionsModel`、七类附件管线、Steer/Queue/Interrupt 交互以及新建工作区/会话导入流程。

### 1. `src/composer/` 模块边界与 `RichEditor` 契约

- 全部输入、补全、控件、附件与轨道逻辑统一收敛于 `src/composer/`（严禁散落到无关页面组件）。
- **Composer input**：基于 NSH `0.11.0` `RichEditor` + `createRichEditor` + `withMention` + 双 `suggestion` 键：
  - `@` 键：调用 Daemon `directory_suggestions` 搜索工作区文件并插入 mention 节点；
  - `/` 键：合并 **Provider** 命令与客户端斜杠命令（如 `/clear`），启用 `captureKeys` 拦截上下/回车/Escape 防冒泡。
- **粘贴、拖拽与发送策略**：`onPasteFiles` 与拖拽接收图片/文件（超长粘贴文本自动折叠为文本片段附件）；Desktop 默认 Enter 发送 / Shift+Enter 换行（遵循 Chat 设置），Mobile 软键盘换行 + 显式发送按钮并接入 iOS `InputAccessoryView`。
- **草稿与幂等键**：按 `(workspaceId, agentId | draftId)` 键控存储草稿并绑定稳定 `idempotencyKey`/`messageId`；断线重试复用同一幂等键，确认送达后旋转新键。

### 2. `Agent controls`、`DraftOptionsModel` 与 `Agent profiles`

- 统一由 `DraftOptionsModel` 管理 **Provider** / **Model** / **Mode** / Thinking / provider-native `controls` 与 `options`（严格以 Daemon 返回的能力与目录快照为准，禁止客户端硬编码模型清单）。
- 切换 **Provider** 自动重置不兼容的模型/模式/选项；应用 **Agent profile** 遵循 [GLOSSARY.md](../../../GLOSSARY.md) **一次性填入控件后立即解绑**（不保留持续绑定或漂移追踪）；提供完整 `agent-profiles` CRUD 与编排备注展示。Desktop 走 `Select`/`Popover`，Mobile 自动切 `Sheet`（`Select presentation="auto"`）。

### 3. `Attachment tray` 七类多源附件管线

水平可滚动的 **Attachment tray** 位于 **Composer input** 上方，统一承载：
1. 本地文件（经二进制 `file-transfer` 分片上传）；
2. 图片（大小/MIME 校验，兼容纯文本 Pi/OMP 模型自动落盘文本路径提示）；
3. 长粘贴文本/代码片段；
4. **Forge** issue / **Change request**（PR/MR 选择器）；
5. Diff Review 草稿评论批注；
6. **Fork** 的 `chat_history` 上下文摘要；
7. 未来 **Plugin** 贡献的附件源（图标强制使用可序列化 `PluginSerializableIcon`）。

### 4. 三条 `Composer track` 与 `Heartbeat` 药丸（`src/composer/tracks/`）

| 轨道 / 控件 | 位置与载体 | 状态与核心操作 |
| --- | --- | --- |
| **Queue track** | 内嵌于 Composer | 查看/编辑/重排/移除/立即 promote；显式区分 `Stop` 后的 `held` 暂停态与待发态 |
| **Subagents track** | 悬浮药丸 + 展开列表 | 展示跨 **Connected host** 子代理与只读 Provider `child_session`（隐藏 `Background agent`）；Desktop 切窗格/Side pane，Mobile 走 **Sheet tab** |
| **Tasks track** | 底部任务条 + 展开清单 | 展示结构化代理任务进度清单 |
| **Heartbeat** 药丸 | 当前会话工具栏/轨道旁 | 仅针对当前 **Agent session** 创建/修改 cron/删除同会话提醒（与跨会话 **Schedule** 清晰区分） |

### 5. `Steer`、Queue 与 Interrupt 交互契约

- 运行中回合在 **Composer toolbar** 清晰区分「加入 **Queue track**」与「**Steer**（注入当前活跃回合，受 Provider `steer` 能力门控）」。
- 会话正等待权限审批时用户触发 **Steer**，UI 明确提示并由后端先拒绝阻塞权限再注入 steer。
- 点击 Stop / 按 Escape 中断时显式反馈 `Queue track` 进入 `held` 状态（不丢弃人类排队消息）；若存在被撤回的未读 steer，弹出可一键回填到输入框的提示条防用户输入丢失。

### 6. Add Project、New Workspace 与 Provider 会话导入流程

- **Add Project**：Desktop 用 `FileDialog.openFolder`，远端/Web 用 `directory_suggestions` 检索，支持 `project.github.clone` 与新建目录。
- **New Workspace**：严格按 [GLOSSARY.md](../../../GLOSSARY.md) 选择 **Isolation**（**Project directory** / **New worktree** / **Existing worktree**）、**Branch off / Check out**（分支或 **Change request** 基底）与启动目标（**Agent session** 或 **Terminal profile**）；磁盘/记录就绪即导航，并通过 `workspace.create.update` / `workspace_setup_progress` 异步观察 setup 进度。
- **Provider 会话导入**：调用 `fetch_recent_provider_sessions_request` 列表检索并选择目标 **Workspace**，一键 `import_agent_request` 转为受管 **Agent session**。

### 7. 交互测试清单（`nsh test` Desktop & Mobile viewport）

1. `RichEditor` `@` 文件提及与 `/` 命令补全键盘流（输入触发 → 方向键选择 → 回车插入 → Escape 取消），长粘贴折叠与图片附件上传回显。
2. `DraftOptionsModel` 切换 Provider 重置验证、`Agent profile` 应用后单次解绑验证、三条 Track 的 promote/编辑/held 态切换及 Mobile **Sheet tab** 打开子代理。
3. 运行中回合 Steer vs Queue、权限阻塞先拒再 steer、中断未读 steer 回填保护，以及 New Workspace 异步创建进度与外部会话导入闭环。
