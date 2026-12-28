# J04 Oracle：Composer 全链路（选模、Thinking、`@`/`/` 补全、`Ctrl+L` 聚焦、首条消息、流式、Stop、续轮与幂等）

## 1. Paseo 基线（实机 + `paseo/` 源码）
- **快捷键与聚焦**：`paseo/packages/app/src/core-actions/internal/bindings.ts:557-622` 绑定 `Cmd+L`/`Ctrl+L` 聚焦 Composer 输入框，界面展示 `Ctrl+L 聚焦`（实测截图 `j01-paseo-home-after-skip.jpg`）。
- **模型与 Thinking**：模型选择器与 Thinking 档位基于 `model.defaultThinkingOptionId` 默认选中，修改单一项时仅发送对应变更。
- **`@files` / `/commands` / `/skills`**：按 `Escape` 优先关闭补全浮层，绝不误中断正在运行的智能体；支持文件路径搜索与命令/技能插入。
- **流式、Stop、续轮与幂等**：`clientMessageId` 幂等键在断线/重试期间复用；运行中支持中途 Stop 中断并支持同会话续轮发送。
