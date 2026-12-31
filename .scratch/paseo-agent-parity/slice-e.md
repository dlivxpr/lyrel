# Slice E 实施清单：会话生命周期、权限审批、Abort 中断与 Session Import

> **规范依据**：`SPEC.md`、`.scratch/paseo-agent-parity/plan.md`、Paseo 参考源码（`/Users/dlivxpr/Documents/nsh/lyrel/paseo`）。
> **安全红线**：严禁读写/修改 `~/.paseo` 或连接端口 `6767`；仅使用 `~/.lyrel`（测试使用独立 `LYREL_HOME`）与端口 `6789` / `127.0.0.1:0`；实时测试仅在 `/tmp/lyrel-agent-e2e` 使用最小提示词（`"只回复 OK"`）。
> **协同边界**：
> - **Phase E1（本阶段，与 Slice B/C/D 并行）**：仅修改独占文件 `.scratch/paseo-agent-parity/slice-e.md`、`crates/lyrel-daemon/src/{agent_timeline,agent_queue}.rs`、`ext/lyrel-native/src/timeline_reducer.rs`、`src/components/{ImportSessionSheet.tsx,ImportSessionSheet.test.ts,PermissionGuidance.tsx,permission_guidance.test.tsx,TimelineCards.tsx,ArchivedAgents.tsx}`。
> - **Phase E2（待 Slice D 合入后串行收口）**：`crates/lyrel-daemon/src/agent_manager.rs`（`import_agent` 原生历史回放、子进程异常退出清理、`interrupt_agent`）、`crates/lyrel-daemon/src/ws_agent_rpc.rs`（`FetchRecentProviderSessionsRequest` 接入原生 `list_importable_sessions`）、`src/components/AgentSessionPane.tsx`（Abort/错误恢复/Import 联调）。

---

## 一、协议与配置字段对齐表（Lyrel vs Paseo）

| 领域 / 协议 | Paseo 参考实现 | Lyrel 现状 | 差距 / 不一致项 | Slice E 修复方案 |
| --- | --- | --- | --- | --- |
| **Stop / Abort 与队列保持 (`cancel_agent_request` / `interrupt_agent`)** | 立即中断当前 turn（不阻塞前台 lane）、将消息队列置为 `held = true` 且**永不清空**队列、退回未读 `steer` 文本供 Composer 回填、释放运行状态以便立即重发 | `agent_queue.rs::promote` 内部无条件写入 `held = 0`（破坏暂停屏障）；需核对 `interrupt_agent` 在各适配器下的超时与状态重置及 Composer 重发 | `promote` 破坏 `held` 不变式；需在 E2 核对各适配器中止后立即重发与状态归零 | **E1**：修复 `agent_queue.rs::promote` 保留 `held` 语义并补全单测；**E2**：在 `agent_manager.rs` / `AgentSessionPane.tsx` 校验 Stop→退回 steer→held 保留→立即重发与恢复队列 |
| **权限审批与多步提问 (`permission_requested` / `reply_permission` / `reply_question`)** | 严格按服务端顺序渲染所有选项（`allow_once` / `allow_always` / `reject_once` / `reject_always` 及 ACP 选项），**多个 allow 选项绝不自动批准**；`question` 明确区分“跳过此步”(`skipped: true`) 与“取消全部”(`cancelled: true`)；MCP 请求使用格式化标题 | `PermissionApprovalCard` / `QuestionStepCard` 已具备主体，但 `options` 为空时缺少兜底取消入口且不支持 `mcp` 标题；`PermissionGuidance` 需覆盖 macOS 桌面行为 | 边界兜底与卡片职责可更贴合 Paseo | **E1**：在 `TimelineCards.tsx` 补齐 `PermissionApprovalCard` 空选项取消兜底与 `mcp` 标题解析，在 `permission_guidance.test.tsx` 增加 macOS 桌面回归测试 |
| **时间线标记与状态归约 (`provider_switch` / `model_changed` / `error` / `agent.timeline.replacement`)** | `provider_switch` 作为独立分界标记渲染为可展开分割线（含 `fromProvider`/`toProvider`/`fromModel`/`toModel`/上下文转移摘要）；`model_changed` 更新会话元数据而不产生多余条目；`turn_completed` 正确透出 `error` / `interrupted` | `timeline_reducer.rs` 的 `ingest_stream_event("timeline")` 仅认 `seqStart` 包装行，遇到 Paseo `{ seq, item }` 形式会静默丢弃；未显式处理 `model_changed` 与 `agent.timeline.replacement`；`turn_completed` 对 `interrupted`/`error` 均写 `"idle"`；`TimelineCards.tsx` 缺少独立可复用的 `ProviderSwitchCard` / `TimelineErrorCard`；`agent_timeline.rs::continues_turn` 可能把无 `turnId` 的 `provider_switch` 粘连进上一轮 | 流式与回放存在静默丢弃、状态不准确及分界粘连风险 | **E1**：在 `agent_timeline.rs` 把 `provider_switch`/`compaction` 设为独立分页边界；在 `timeline_reducer.rs` 支持双格式 `timeline`、`provider_switch` 搜索索引、`model_changed`、`error`、`turn_completed(interrupted/error)` 及 `agent.timeline.replacement`；在 `TimelineCards.tsx` 新增 Paseo 对齐的 `ProviderSwitchCard` 与 `TimelineErrorCard` |
| **最近会话发现 (`fetch_recent_provider_sessions_request` / `response`)** | 请求支持 `providers[]` / `cwd` / `query` / `limit`（上限 200）；响应返回 `entries`（含 `providerId`、`providerHandleId`、`providerLabel`、`title`、`firstPromptPreview`、`lastPromptPreview`、`cwd`、`lastActivityAt`）、`filteredAlreadyImportedCount`、`providerErrors[]`；调用 `listImportableSessions` | **Daemon 端 (`ws_agent_rpc.rs`) 仅查询 Lyrel 自有 `agents` 表**；**前端 (`ImportSessionSheet.tsx`)** 仅读 `payload.sessions`、用 `workspaceId` 误过滤导致原生会话全部隐藏、`"Load more"` 与 `"alreadyImported"` 未包响应式闭包导致永远不更新、`providerErrors` 未解析、单源重试清空其它源、未释放 `loadProviders` 的 `HostApi` | 无法发现本地 CLI 原生历史且 UI 多处响应式/过滤失效 | **E1**：全面修复 `ImportSessionSheet.tsx` 对齐 Paseo 数据模型、作用域路径匹配、部分失败独立重试、分页上限 200、响应式闭包、空状态区分与资源释放；**E2**：在 `ws_agent_rpc.rs` 接入 `ProviderClient::list_importable_sessions` 与原生去重 |
| **会话导入与历史回放 (`import_agent_request` / `import_agent`)** | 校验 `cwd` 与重复导入冲突，写入持久化句柄后回放原生历史到 `timeline`（保留 `provider_switch`/工具/推理/消息）与会话指标 | `agent_manager.rs::import_agent` 仅创建记录并启动 session，**未将原生会话历史回放写入 `timeline`**；导入后前端仅看到空白时间线 | 导入后历史缺失 | **E2**：在 `agent_manager.rs::import_agent` 回放原生历史到 `AgentTimelineBackend`（含幂等去重与错误回滚），并在 `AgentSessionPane.tsx` 完成联调 |
| **异常退出与归档恢复 (`ArchivedAgents` / 进程崩溃)** | 子进程非零退出或通道断开时发送错误时间线项、清理 runtime、将状态置为 `error` 以允许立即重发恢复；外部取消归档同步刷新缓存 | `ArchivedAgents.tsx::refreshArchivedAgents` 在 `listAgents` 返回已激活会话时未从本地归档缓存剔除；`agent_manager.rs` 进程异常退出需确保不卡在 `running` | 缓存残留及异常退出卡死风险 | **E1**：在 `ArchivedAgents.tsx` 刷新时自动剔除已激活条目；**E2**：在 `agent_manager.rs` 校验并加固子进程异常退出清理与 `error` 恢复 |

---

## 二、5 大核心 Agent 生命周期、审批、中断与导入矩阵

| Provider | 运行中 Stop / Abort | 权限审批 / Question | 异常退出恢复 | 原生会话发现与导入回放 |
| --- | --- | --- | --- | --- |
| **`omp`** (`oh-my-pi`) | 发送 `abort` RPC + 取消运行令牌；保留 `held` 队列；支持中止后立即发送新 turn | 支持 `allow_once` / `allow_always` / `reject_once` / `reject_always` 与多步 `question`（跳过单步 / 取消全部）；多 allow 不自动放行 | 子进程退出向事件泵发送 `StatusChanged(Error)` + 错误说明并清理 runtime，允许下一条消息重启会话 | 通过 `~/.omp/agent/sessions`（`list_importable_sessions`）发现历史文件并回放 `user`/`assistant`/`thinking`/`tool_call` |
| **`pi`** | `clear_queue` + `abort`；保留 Lyrel 端 `held` 队列与未读 steer 退回；支持立即重发 | 映射 `extension_ui_request` 为标准权限/提问卡；拒绝/取消通知 `pi` 进程解除阻塞 | 子进程异常退出清理运行态与待审批列表，置为 `Error` 并展示可重试卡片 | 从 `~/.pi/agent/sessions` 枚举并导入回放历史对话 |
| **`kimi`** (`kimi-code`) | 发送 ACP `session/cancel`；置队列 `held = true`；立即允许新 prompt | 映射 ACP `session/request_permission` 选项数组（严格保序）；取消时下发 ACP cancel | ACP stdio EOF / 非零退出触发 runtime 清理与 `Error` 状态，允许重发拉起新进程 | 通过 ACP 会话目录/本地存储发现并恢复上下文（受限于 CLI 原生能力时保留手动导入回退） |
| **`opencode`** | 调用 `POST /session/:id/abort` 并停止 SSE 轮次；保留 `held` 队列 | 映射 `/permission`（`once`/`always`/`reject`）与 `/question` 卡片；防止多 allow 自动通过 | SSE 断线/服务异常退出时自动回收句柄、重置 `is_running`、暴露重试卡片 | 通过 `opencode` 服务列出既有会话并在导入时将历史消息与工具调用回放至 `timeline` |
| **`antigravity`** (`agy`) | 发送 ACP `session/cancel` 并遵守 `deferTurnOnRunningTools` 收尾；保留 `held` 队列 | 严格按 `agy acp` 选项顺序呈现审批；未安装/未登录/`agy < 1.5.1` 时透出清晰错误与诊断 | 异常退出（含 SSH 未登录 / 版本过低）清理 runtime 并允许修复后重试 | 支持 `agy` 原生会话发现（若存在）与手动 `Session ID` 导入回退 |

---

## 三、边界与错误场景清单（Phase E1 + E2 全覆盖）

1. **运行中点击 Stop / Abort**：
   - 队列中待发送消息**绝不丢失**，全部标记 `held = true`；
   - 对话中已发但未读取的 `steer` 文本随 `TurnCompleted { retracted_steer_texts }` 退回 Composer；
   - 对被暂停的队列执行 `promote`、`edit_text`、`reorder` 或继续入队新消息时，`held = true` 必须保持不被破坏；
   - 用户点击“继续队列”(`resume_queue`) 或直接发送新消息时，队列正常按 `seq` 顺序释放。
2. **工具权限审批边界**：
   - 存在 2 个及以上 allow 类选项（如 `allow_once` 与 `allow_always`）时，`isMultiAllowPermission` 返回 `true`，**严禁**任何自动放行；
   - 严格按服务端返回顺序渲染全部选项；选项为空时提供安全取消按钮；
   - 多步 `QuestionStepCard`：必填步未填时禁用下一步/提交；选填步提供“跳过此步”(`{ id, skipped: true }`)；任意步骤支持“取消全部”(`cancelled: true`)；
   - NSH `ERR_ACCESS_DENIED` 触发 `PermissionGuidance`，脱敏 URL 查询敏感参数，桌面端隐藏 `AppSettings` 按钮，移动端仅对支持的权限展示并支持重试/关闭。
3. **错误恢复与异常退出**：
   - 流式输出报错（`turn_failed`、`turn_completed { error }`、`kind: "error"`）或子进程崩溃时，终止流式光标，展示错误卡片（带重试入口），且不阻断下一次消息发送；
   - `provider_switch` 标记与 `model_changed` 在流式、分页加载、Rewind（前后分段）与导出/导入回放中均稳定归约，不产生空条目、ID 冲突或列表闪烁。
4. **Session Import 边界**：
   - 工作区作用域：既匹配 `workspaceId`，也通过规范化路径匹配原生发现条目中的 `cwd`（外部 CLI 会话通常无 `workspaceId`）；
   - 全局作用域：不传 `cwd` 限制，展示全部可导入会话并显示对应目录/模型信息；
   - 部分 Provider 失败：合并成功源的结果，在顶部横幅列出失败 Provider 及单独重试按钮；点击单源重试仅刷新该 Provider 的列表与错误状态，不覆盖其它已加载源；
   - 分页（`Load more`）随请求上限递增（最高 `200`）且使用响应式闭包控制可见性；
   - 空状态清晰区分：搜索无匹配 / 单 Provider 无会话 / 全部已导入 / 暂无最近会话，并始终保留手动导入兜底。
