# J04 Findings：Lyrel 实机与代码对账问题清单

## 确认需修复的问题

### `J04-F01`（高 · `Escape` 无法关闭 `@`/`/` 补全弹窗且误触发 `agentInterrupt`）
- **位置**：`src/composer/RichComposer.tsx:381-395, 631-705`
- **现象**：`captureKeys` 缺少 `"Escape"`，导致按 `Escape` 时补全弹窗不关闭，且在智能体运行中穿透触发 `COMMAND_IDS.agentInterrupt` 强停智能体。
- **修复**：在 `mention` 和 `slash` 的 `captureKeys` 加入 `"Escape"`，在 `handleSuggestionUpdate` 中拦截 `Escape` 并关闭补全弹窗。

### `J04-F02`（高 · Windows 反斜杠路径在 `@files` 搜索中返回空）
- **位置**：`crates/lyrel-daemon/src/directory_suggestions.rs:159-161`
- **现象**：`query.contains('\\')` 直接返回空 Vec，导致 Windows 用户输入 `@src\index.ts` 无结果。
- **修复**：将 `query` 中的 `\` 归一化为 `/` 后再执行 `..` / `\0` 安全检查与路径匹配。

### `J04-F03`（高 · `NewWorkspaceScreen` 忽略 `model.defaultThinkingOptionId`）
- **位置**：`src/components/NewWorkspaceScreen.tsx:261-265, 307-309`
- **现象**：仅检查 `o.isDefault`，但后端各 Provider 均填充 `model.defaultThinkingOptionId`，导致新建工作区屏初始 Thinking 档位与 `draft_options.ts` 不一致。
- **修复**：优先读取 `model.defaultThinkingOptionId`，再回退 `o.isDefault` 与首项。

### `J04-F04`（高 · `RichComposer` `draftTextMirror` 不同步导致发送/语音按钮状态错乱）
- **位置**：`src/composer/RichComposer.tsx:346, 456, 876, 1030, 1152`
- **现象**：`draftTextMirror` 仅在编辑器手动输入 `onChange` 时更新；草稿恢复、听写注入、撤回重填或发送清空后 `draftTextMirror` 过期，导致 `paseoCompact` 下 Send 按钮被错误禁用或未重置。
- **修复**：在 `applyDraftToUI`、`confirmSent`、`refillRetractedSteers`、`injectDictatedText` 均同步更新 `draftTextMirror`。

### `J04-F05`（高 · `Ctrl+L` 聚焦快捷键未接通 + `AgentSessionPane` 单项修改触发多余 RPC 且跳过 `thinking === null`）
- **位置**：`src/actions/commands.ts`、`src/components/NewWorkspaceScreen.tsx`、`src/composer/RichComposer.tsx`、`src/components/AgentSessionPane.tsx:669-725`
- **修复**：
  1. 注册 `COMMAND_IDS.composerFocus` 并绑定 `mod+l` 聚焦当前活跃 Composer 输入框；
  2. `AgentSessionPane.handleOptionsChange` 仅对实际变更的字段发送对应 RPC，并正确传递 `thinking: null`。
