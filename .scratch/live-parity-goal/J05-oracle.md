# J05 Oracle：回合时间线与交互卡片（Reasoning、统计耗时、复制、Fork、Rewind、权限与问答卡）

## Paseo 基线（`paseo/` 源码）
- **Reasoning**：`paseo/packages/app/src/agent-stream/view.tsx:475, 986-1025` 支持 `autoExpandReasoning`、流式 reveal 与折叠锚定。
- **Turn Footer**：`turn-footer.tsx:136-143`、`message.tsx:500-518, 635-700` 展示每回合独立统计/耗时，复制按钮提示“已复制”后自动复位，Rewind 附在用户消息支持 `conversation`/`files`/`both` 并恢复草稿。
- **Permission & Question Cards**：`question-form-card.tsx:459-476` 支持单选/多选 + 自定义自由文本输入，按请求 ID 严格隔离草稿。
