# J05 Findings：Lyrel 实机与代码对账问题清单

## 确认需修复的问题

### `J05-F01`（高 · `QuestionStepCard` 跨请求残留草稿状态）
- **位置**：`src/components/TimelineCards.tsx:190-193`
- **现象**：当连续出现两个问答请求复用同一 `QuestionStepCard` 时，`stepIndex`/`answersById`/`draftSingle`/`draftMulti` 不会随 `props.request.permissionId` 变更重置，导致上一个问题的草稿串入新问题。
- **修复**：通过 `effect` 监听 `props.request.permissionId` 变化（首次挂载不重置），切换请求时干净重置所有草稿信号。

### `J05-F02`（中 · `TurnFooterBar` 复制按钮状态卡死在 `"copied"` 永不复位）
- **位置**：`src/components/TimelineCards.tsx:460-470`
- **现象**：点击复制回合后 `copyStateByTurnId[turnId]` 置为 `"copied"` 后从未复位。
- **修复**：2 秒后自动复位为 `"idle"` 并在 `cleanup` 时清理定时器。

### `J05-F03`（中 · Rust `timeline_reducer.rs` 将先到的 reasoning delta 误分类为 `assistant_message`）
- **位置**：`ext/lyrel-native/src/timeline_reducer.rs:677-686`
- **现象**：当流式 reasoning delta 先于 `item.added` 到达时，reducer 硬编码创建 `item_type: "assistant_message"`，导致思考过程错渲染为普通回复。
- **修复**：根据 delta 的 `item_type`（或 `reasoning` 标记）动态设置初始 `item_type`，并补充 Rust 单元测试。

### `J05-F04`（中 · `AgentTimeline` 每条历史回合重复渲染会话总 token）
- **位置**：`src/components/AgentTimeline.tsx:346-352`
- **现象**：将 session 级 `inputTokens`/`outputTokens` 无条件传给每一个历史回合的 `TurnFooterBar`，导致每个回合显示相同的累计总 token。
- **修复**：仅在最新已完成回合显示会话级 token 统计，历史回合不重复伪造相同总计。
