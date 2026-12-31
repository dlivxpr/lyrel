# Slice D：对话内切换与 Composer 集成（`slice-d.md`）

## 目标与范围

对标 Paseo（`agent-manager.ts` `switchAgentProvider` / `applyAgentConfig`、`provider-switch-turn.ts`、`composer/provider-switch/store.ts`、`agent-controls/draft-options-model.ts`、`composer/agent-mutations.ts`），彻底打通 Lyrel 对话内同 Provider 选项切换与跨 Provider 切换的端到端状态机，消除已知的 UI 报错、过期选项残留、Hydration 回弹覆盖及会话状态失同步问题。

---

## 一、核心状态机设计

### 1. 同 Provider 切换（`model` / `thinking` / `mode` / `options`）

- **状态来源分层**：
  1. **服务端真相（Hydrated State）**：`hydratedProvider`、`hydratedModel`、`hydratedMode`、`hydratedThinking`、`hydratedOptions`，来源于 `fetch_agent_request`、`agent_update` 通知、`agent_stream` (`model_changed`) 以及配置 RPC 成功响应。
  2. **草稿/交互视图（Composer State）**：`RichComposer` 内部 `options` 信号。
- **Hydration 与用户编辑严格分离**：
  - `RichComposer` 仅在用户主动操作 `AgentControls` / `ModelBrowserPopover` / `CombinedModelSelector` / 快捷键切换时触发 `onOptionsChange`；初始化 `applyDraftToUI`、`getProvidersSnapshot` 解析及 `initial*` props 同步**绝不**触发 `onOptionsChange`。
  - `AgentSessionPane` 的 `handleOptionsChange` 将用户新选择与当前 **Hydrated State** 做精确差分（不再使用 `lastAppliedOptions = null` 导致首次点击并发全量 RPC）。
  - 所有配置变更通过 `HostApi` 强类型方法（`setAgentModel` / `setAgentMode` / `setAgentThinking` / `applyAgentConfig`）串行排队发送，且强制携带 `expectedProvider: liveProvider` 防护跨 Provider 竞态。
- **模型切换与 Thinking 联动**：
  - `switchModel` 在同 Provider 下切换模型时，检查新模型的 `thinkingOptions`：
    - 若新模型无 thinking 能力，立即将 `thinking` 置为 `null`；
    - 若当前 `thinking` 在新模型下无效，回落到新模型的 `defaultThinkingOptionId` / `isDefault` / 首项；
    - 若同时改变了 `model` 与 `thinking`，优先使用单次 `applyAgentConfig` 原子/有序下发（`model -> mode -> thinking -> options`）。
- **失败回滚**：
  - 若后台 RPC 返回错误（如模型无效、模式不受支持、`stale_provider_session` 等），`AgentSessionPane` 立即展示清晰错误提示，并递增同步版本/通知 `RichComposer` 回滚回服务端 `Hydrated State`，绝不残留脏选项或错误 `hydrated*` 状态。
- **休眠/已回收 Runtime 兼容**：
  - 当目标 Agent 当前无活跃 `LiveRuntime`（例如 1 小时空闲回收或冷重启后尚未唤醒）时，`set_model_checked` / `set_mode_checked` / `set_thinking_checked` / `apply_agent_config` 直接更新 SQLite 中的 `AgentRecord` 并广播 `AgentUpdated`，不抛出找不到 session 的错误；下次唤醒 `start_provider_session` 时自动生效。

### 2. 跨 Provider 切换（如 `omp` ↔ `kimi` / `pi` / `opencode` / `antigravity`）

- **暂存阶段（Staged Switch）**：
  - 用户在已有对话中跨 Provider 选中目标模型/Provider 时，`switchProvider` 自动按目标 Provider 的 catalog 重置不兼容的 `model`、`mode`（优先 `defaultModeId`）、`thinking` 与 `options`，并在 `AgentSessionPane` 中写入 `stagedSwitch`，不立即销毁旧会话。
  - 横幅 `staged-provider-switch-banner` 展示可读的 `providerLabel` 与 `modelLabel`（而非裸 ID）。
  - 在发送消息前，用户可继续编辑目标 Provider 的 `model` / `mode` / `thinking` / `options`，或点击“取消”清除 `stagedSwitch` 并**立即将 Composer 选项恢复为当前 live 会话的 `Hydrated State`**。
  - 在 `stagedSwitch` 期间，若后台收到旧会话的 `AgentUpdated` 或 `initial*` props 刷新，不得覆盖用户正在编辑的暂存草稿。
  - 若暂存期间发现目标为冷缓存的 `OnDemand`（ACP）Provider（如 `kimi` / `antigravity` 且本地已安装），`ModelBrowserPopover` 自动触发单 Provider `refreshProvidersSnapshot(cwd, [provider])` 拉取真实模型列表。
- **发送时原子切换（`AgentManager::switch_agent_provider`）**：
  - 在 `enqueue_lifecycle_mutation(agent_id, ...)` 串行通道中执行：
    1. 前置校验：拒绝已归档（`agent_archived`）、未知/禁用/不可用 Provider（`provider_unavailable`）、同 Provider（`already_on_provider`）、运行中且未请求中断（`agent_busy`）、存在未决权限且未允许清理（`pending_permissions`）。
    2. 若处于运行中且 `interrupt_running == true`，先干净中断当前 turn（如允许清理则清空未决权限）。
    3. 基于近期活跃 Timeline（最多 80 条非推理/非通知记录）构建 `<chat-history-summary>` 上下文交接摘要（受字符预算保护并标注省略提示）。
    4. 先在目标 Provider 上创建新会话（`create_session`）；若创建失败则**完整保留旧会话与旧持久化句柄**。
    5. 新会话就绪后：关闭旧 `LiveRuntime`、更新 `agent_provider_sessions` 持久化句柄、写入并广播 `provider_switch` 时间线标记（`{ type: "provider_switch", fromProvider, toProvider, fromModel, toModel, fromSessionId, toSessionId, context }`）、保存新 `AgentRecord`（含 `pending_handoff`）、安装新 `LiveRuntime` 并广播 `AgentUpdated` / `AgentStatus(Idle)`。
    6. 紧随其后的首条 `send_message`（或队列出队 `drain_next_if_idle`）自动将 `chat_history` 交接附件注入新会话的 `prompt.attachments` 并清除 `pending_handoff`。
  - 前端收到切换成功响应后更新 `Hydrated State`、清空 `stagedSwitch`，若切换失败则保留 `stagedSwitch`、撤回乐观消息并恢复输入草稿。

### 3. 新建工作区 vs 已有对话对齐

- `draft_options.ts` 的 `normalizeDraftOptions` 在冷缓存（`models.length === 0` / `modes.length === 0`）时不覆盖已水合的模型/模式/思考选项；并在 `models.length > 0` 时严格校验和归一默认值（`defaultModeId`、`defaultThinkingOptionId`）。
- `NewWorkspaceScreen` 与 `AgentSessionPane` 共用同一套 `parseProviderSnapshots` 与默认选项解析逻辑，绝不将 `null` / 空字符串或目标模型不支持的 `mode` / `thinking` 传给 `createAgent`。

---

## 二、修改文件清单（严格限定 Slice D 范围）

- [x] `.scratch/paseo-agent-parity/slice-d.md`
- [x] `crates/lyrel-daemon/src/agent_manager.rs`
- [x] `crates/lyrel-daemon/src/ws_agent_rpc.rs`
- [x] `crates/lyrel-daemon/tests/in_chat_switching_parity.rs`（新增）
- [x] `src/composer/draft_options.ts` & `src/composer/draft_options.test.ts`
- [x] `src/composer/AgentControls.tsx`
- [x] `src/composer/ModelBrowserPopover.tsx`
- [x] `src/composer/CombinedModelSelector.tsx`
- [x] `src/composer/RichComposer.tsx`
- [x] `src/components/NewWorkspaceScreen.tsx`
- [x] `src/components/AgentSessionPane.tsx`
- [x] `src/composer/in_chat_switching.test.tsx`（新增）

---

## 三、验证计划

1. Rust 单测与集成测试：
   - `cargo test -p lyrel-daemon --lib`
   - `cargo test -p lyrel-daemon --test in_chat_switching_parity`
   - `cargo clippy -p lyrel-daemon --all-targets`
2. 类型检查与构建：
   - `nsh check`
   - `nsh build`
3. TSX 测试（显式 `platform: "macos"`）：
   - `nsh test src/composer/draft_options.test.ts`
   - `nsh test src/composer/in_chat_switching.test.tsx`
   - `nsh test src/composer/rich_composer_e2e.test.tsx`
