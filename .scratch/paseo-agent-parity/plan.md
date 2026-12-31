# Lyrel ↔ Paseo Agent / Provider 集成深度对齐计划 (`plan.md`)

- **目标**: 对标 Paseo 源码（`/Users/dlivxpr/Documents/nsh/lyrel/paseo`）与桌面端 `/Applications/Paseo.app`（`0.23.2`），自上而下打通 Lyrel（Rust `lyrel-protocol` / `lyrel-daemon` / `lyrel-native` + TSX）的 Agent / Provider 全链路集成，覆盖 5 个本地已安装核心 Agent（`omp`、`pi`、`kimi`、`opencode`、`antigravity`）及 Paseo 中的全部其余未本地安装 Provider，并经独立串行 Auditor 在隔离环境完成 4 大 E2E 场景 0 FAIL 验收。
- **环境与安全隔离红线**:
  - **严禁**读写、修改 `~/.paseo` 或连接/重启端口 `6767`。
  - Lyrel 仅使用 `~/.lyrel`（测试时使用独立 `$LYREL_HOME`）与端口 `6789`（及 E2E 测试临时目录 `/tmp/lyrel-agent-e2e`）。
  - 实时对话验收仅发送最小低成本消息（如 `"只回复 OK"`），禁止修改用户真实代码仓库。

---

## 一、Stage 0 全链路源码逆向与差距清单（Lyrel vs Paseo）

### 1. Slice A：共享契约、Provider 注册表、探测与 RPC 协议

| 对比维度 | Paseo 参考实现 | Lyrel 现状 | 关键差距 (Gap) |
| --- | --- | --- | --- |
| **Provider 元数据与默认排序** | `provider-manifest.ts` + `provider-registry.ts` 定义 `label`、`description`、`docsUrl`、`enabledByDefault`、`catalogRefresh`、`defaultModeId`、`modes`（含 `icon`/`colorTier`/`permissionTier`/`isUnattended`）；支持本地 `omp`、`pi`、`kimi`、`opencode`、`antigravity`、`claude`、`codex`、`copilot`、`cursor`、`kiro`、`trae`、`mistral-vibe`、`fx`、`goose`、`hermes`、`hoplite`、`muse` | `agent_types.rs` 中 `AgentModeDefinition` 缺少 `icon`、`color_tier`、`permission_tier`、`is_unattended`；`ProviderClient` 缺少 `label()`、`description()`、`docs_url()`、`default_mode_id()`；`get_providers_snapshot` 未透出完整 UI 元数据与 `status`（`ready`/`loading`/`error`/`unavailable`） | 补齐 `AgentModeDefinition`、`ProviderCatalog`/`ProviderSnapshotEntry` 元数据及 `ProviderClient` 描述/默认模式方法，并在 `ws_agent_rpc.rs` 与 `slice2_dto.rs` 透出 |
| **本地 CLI 探测 & 登录/可用性状态** | `checkAvailability()` + `getDiagnostic()` + `stat` 指纹；`antigravity-provider` 检查 `agy --version >= 1.5.1` 及 SSH 登录态提示；`omp` `enabledByDefault: false` 但不要求 `requiresConfiguration: true` | `omp.rs` 误设 `requires_configuration() -> true`；`ProviderSnapshotEntry` 缺少统一 `status` / `diagnostic` / `installed` / `enabled` 字段 | 修正 `OmpProvider::requires_configuration()` 为 `false`（仅 `requires_opt_in = true`），在 `ProviderClient` 与快照/列表 RPC 中统一透出 `installed`、`enabled`、`requiresOptIn`、`requiresConfiguration`、`status`、`diagnostic` |
| **会话切换与模型/模式/思考/选项 RPC** | `agent.provider.switch.request`、`set_agent_model_request`、`set_agent_mode_request`、`set_agent_thinking_request`、`agent.config.apply.request`；`AgentSession` 支持 `model_changed` / `openOptionsPatch` / `supportsThinking` / `listImportableSessions` | `lyrel-protocol` 定义了 `AgentProviderSwitchRequest`，但 `ws_agent_rpc.rs` 与 `agent_manager.rs` **完全未实现**，导致对话中切换 Provider 发消息必报 `not_implemented`；`HostApi` 缺少强类型切换方法 | 在 `lyrel-protocol`、`agent_manager.rs`、`ws_agent_rpc.rs`、`ext/lyrel-native` 完整定义并注册 `agent.provider.switch.request` / `response`、`set_agent_*` 响应格式、`list_importable_sessions`（`fetch_recent_provider_sessions_request` 聚合）及 `HostApi` 绑定 |
| **错误码与配置字段** | 规范化错误码（`agent_not_found`, `agent_busy`, `pending_permissions`, `provider_unavailable`, `invalid_message`, `stale_provider_session` 等） | 缺少切换冲突/忙碌/未就绪错误码与 `provider_instances` 配置字段（如 `enabled`、`order`、自定义环境变量/命令参数、`defaultModel`/`defaultMode`/`defaultThinking`） | 补齐错误码与 `DaemonConfigStore` Provider 首选项持久化（排序、启用、默认参数/自定义配置） |

### 2. Slice B：Settings → Providers 全链路

| 对比维度 | Paseo 参考实现 | Lyrel 现状 | 关键差距 (Gap) |
| --- | --- | --- | --- |
| **列表分组、排序、状态行与入口** | `provider-list.tsx` + `provider-row.tsx` + `row-summary.ts` + `provider-order.ts`：三栏 `SettingsListAndItem`、拖拽/序位持久化、状态文案区分 `Disabled` / `Not installed` / `Unavailable` / `Checking` / `Model count` / `Missing secret`、行右键/操作菜单（Enable/Disable, Refresh, Inspect/Diagnostics, Duplicate, Remove） | `ProviderSettings.tsx` 缺少部分 Paseo 分组/状态语义（如缺失密钥、未配置、诊断详情弹窗、自定义命令/环境表单、默认模型/模式/思考/参数配置面板、拖拽/顺序持久化、重命名）；存在 `ProvidersSettingsSection.tsx` 旧实现与 `ProviderSettings.tsx` 双份分散逻辑 | 按 Paseo 行为对齐 `ProviderSettings.tsx`（并统一 `ProvidersSettingsSection.tsx`）：补齐状态摘要、启用/禁用开关语义、诊断详情 (`DiagnosticSheet`)、模型展示列表与搜索、自定义环境变量/命令参数/默认模型参数配置表单、Duplicate & Custom Command (`extends: "acp"`) 创建/编辑/删除流程，遵循 NSH Design Guides |
| **认证与安装/更新交互** | `provider-settings-form.tsx` + `use-provider-installation.ts`：版本检测、检查更新、执行更新、实时进度、登录/凭据提示 | `ProviderAuthenticationSection.tsx` 依赖独立 auth source；缺少对各本地 CLI 诊断信息（如 `agy` SSH 提示、`kimi`/`opencode`/`pi`/`omp` 登录状态）与 `ProviderDetailPage` 的整合 | 在详情页整合 `diagnostic` + CLI 安装/版本/更新 + 认证提示 + 默认配置持久化 |

### 3. Slice C：5 个核心 Agent 适配器 + 全部未本地安装 Provider

| Provider | Paseo 参考实现 | Lyrel 现状 | 关键差距 (Gap) |
| --- | --- | --- | --- |
| **`omp` (`oh-my-pi`)** | `packages/server/src/server/agent/providers/omp/agent.ts`：`--mode rpc-ui`、模型/thinking/mode(`full`/`write`/`ask`)、`fast_mode` control、流式 `thinking`/`text`/`tool_call`/`tool_result`/`usage`/`error`、子代理 `child_session`、`parentSession` rewind、进程清理 | `crates/lyrel-daemon/src/providers/omp.rs` 基础框架完整，但需逐项核对：`omp --mode rpc-ui` 参数、真实 `omp` CLI `get_available_models` / `get_state` / `set_model` / `set_thinking_level` / `set_approval_mode` / `prompt` / `abort` 事件格式、进程退出与超时、与 `requires_configuration` 误标 | 逐行核对 Paseo `omp/` 与真实本地 `omp` CLI 协议（`thinking` / `text` / `tool_execution_*` / `message_update` / `turn_end` / `usage` / `error`），补全测试 |
| **`pi`** | `packages/server/src/server/agent/providers/pi/agent.ts`：`--mode rpc`、`set_model(provider, modelId)`、`set_thinking_level`、`steer`/`follow_up`、`clear_queue` before `abort`、`extension_ui_request` | `crates/lyrel-daemon/src/providers/pi.rs` 已实现主体，但需核对真实本地 `pi` CLI 的模型列表字段、thinking levels、`set_model` 参数格式（`provider` + `modelId` 拆分）、流式事件解析与进程清理 | 对齐 `pi/agent.ts` 模型 ID/thinking 解析、`set_model`/`set_thinking_level` 协议、流式工具/思考事件与退出清理 |
| **`kimi` (`kimi-code`)** | `packages/server/src/server/agent/providers/kimi-acp-agent.ts` + `acp-agent.ts`：`kimi acp`、`initialize` + `session/new`、按模型切换探测 `thought_level`、`session/set_config_option`、`session/set_mode`、流式事件与工具详情 | `acp_providers.rs` + `acp_client.rs` 已支持 `KimiProbeThoughtLevels`，需核对真实 `kimi acp` 的 `configOptions`、model/thought_level/mode 切换、工具调用与思考流解析、错误提取与进程清理 | 对齐 `kimi-acp-agent.ts` + `acp-agent.ts` 并用单元测试验证真实事件载荷与切换协议 |
| **`opencode`** | `packages/server/src/server/agent/providers/opencode-agent.ts` + `server-manager.ts`：自动按需拉起/复用 `opencode serve` 获取 `/config/providers` 模型与 `/agent` 模式、variants(`thinking`)、`auto_accept` control、SSE + message log 对账、权限回复 | `opencode/mod.rs` 的 `fetch_catalog` **仅调用 `probe_candidate`**，未运行服务时直接返回 `0 models` 和空 `modes`！且需核对 `/agent` 动态模式、`variants` thinkingOptions、`set_model`/`set_mode`/`set_thinking` 在 live session 中的实时切换与错误恢复 | 修复 `OpenCodeProviderClient::fetch_catalog` 按需拉起/复用 service 探测完整模型与动态 modes + thinking variants，核对 SSE 事件解析、权限审批、abort 与清理 |
| **`antigravity` (`agy`)** | `plugins/antigravity-provider/server/provider.ts` + `agy-cli.ts`：`agy acp`、`agy --version >= 1.5.1`、SSH 登录提示、`perModelThinkingOptions: true`、`waitForInitialCommands: true`、`full-access` 合成模式 + `modeMetadata`、`relayedSubagentToolCallId` 过滤、`deferTurnOnRunningTools`、`parseTurnError` | `acp_providers.rs` 仅一行 `AcpProviderSpec::new("antigravity", "Antigravity", "agy", vec!["acp"])`！缺少 `perModelThinkingOptions`、合成 `full-access` 模式、版本门禁、turn 错误提取、relayed 子代理调用过滤、`deferTurnOnRunningTools` | 按 `antigravity-provider` 完整补齐 `antigravity` ACP 规范与特化逻辑并加单元测试 |
| **未本地安装 Provider** | `claude`、`codex`、`copilot`、`cursor`、`kiro`、`trae`、`mistral-vibe`、`fx`、`goose`、`hermes`、`hoplite`、`muse` | 已存在于 `claude_code.rs`、`codex.rs`、`acp_providers.rs`、`muse_msp.rs`，需逐一核对参数、modes、capabilities、思考选项、流式解析、清理与单测覆盖 | 逐一核对 Paseo 源码，补齐参数/模式/事件差异与完整单元测试 |

### 4. Slice D：对话内切换与 Composer 集成（重点排查已知切换报错/异常）

| 对比维度 | Paseo 参考实现 | Lyrel 现状 | 关键差距 (Gap) |
| --- | --- | --- | --- |
| **跨 Provider 切换状态机** | `agent-manager.ts` (`switchAgentProvider`) + `provider-switch-turn.ts` + `provider-switch/store.ts`：前端 Composer 暂存切换（`stagedSwitch`），发送消息时调用 `agent.provider.switch.request`；后端在 lifecycle lane 上关闭旧会话、生成历史 handoff、插入 `provider_switch` timeline marker、启动目标 provider 会话、更新 `agent` 记录并发送首条消息 | `AgentSessionPane.tsx` 发送 `agent.provider.switch.request`，但 **daemon 根本未实现**，导致切换后发消息必报错！且 `stagedProviderSwitch` 显示原始 `provider` id 而非 label，切换时 `RichComposer` 的 `options` 与 `AgentControls` 未隔离/回显正确默认值 | 实现后端 `AgentManager::switch_agent_provider` + `ws_agent_rpc.rs` handler + handoff & `provider_switch` marker；前端对齐 `useStagedProviderSwitch` 状态机、错误恢复、快速连续切换去抖/竞态保护 |
| **同 Provider 切换（模型/思考/模式/选项）** | `AgentManager.applyAgentConfig` / `setAgentModel` / `setAgentMode` / `setAgentThinkingOption` 校验 `expectedProvider`；前端 `draft-options-model` 仅在用户实际交互时发送变更，不重复发送初始化 hydration；支持 `applyAgentConfig` 原子批量或有序变更；失败时回滚/提示且不丢选项 | `AgentSessionPane.tsx` 中 `lastAppliedOptions` 初值为 `null`，首次变更可能误触发全量 RPC；`void api.rawRpc(...)` 异步错误仅写入 `statusBanner`，`hydratedModel`/`hydratedMode`/`hydratedThinking` 未同步回写且 `RichComposer` `effect` 同步 props 与 `draftStore` 时易产生 stale options 或回弹覆盖！此外若切到不支持 thinking 或仅有特定 thinking 列表的模型，未及时同步回有效默认值 | 重构 `RichComposer.tsx` + `AgentControls.tsx` + `AgentSessionPane.tsx` + `draft_options.ts`：彻底分离 hydration 与 user edit，增加 `expectedProvider` 校验与失败回滚，修复已有对话切换模型/思考/模式/Agent 时的 stale options、并发竞态与错误提示 |
| **新建工作区 vs 已有对话** | `NewWorkspaceScreen` 与 `AgentSessionPane` 共用统一的 `AgentControls` 与 `DraftOptionsModel`；不把不支持的 mode/thinking 传给新会话 | `NewWorkspaceScreen.tsx` 与 `RichComposer.tsx` 均持有局部选项同步逻辑，需统一收敛 | 对齐新建与已有对话的选项归一化、默认值选择、禁用态与快捷键 (`Mod+/`) |

### 5. Slice E：会话生命周期、权限审批、Abort 与 Import

| 对比维度 | Paseo 参考实现 | Lyrel 现状 | 关键差距 (Gap) |
| --- | --- | --- | --- |
| **运行中 Stop / Abort** | 立即中断当前 turn、将 queue 置为 `held`、退回未读 steer 文本到 Composer、清理流式状态、允许立即重发新消息 | 需检查 `interrupt_agent` 在各类 adapter（ACP / OMP / Pi / OpenCode）中的取消传播、UI `isRunning` 状态清理与中断后立即重发 | 端到端验证并修复中断后卡在 `running`、进程残留或重发报错问题 |
| **工具权限审批卡片与多步提问** | 严格按服务端顺序渲染全部选项（多 allow 不得自动通过），支持 `allow_once` / `allow_always` / `reject_once` / `reject_always` 及 `question` 卡片跳过与取消 | `PermissionApprovalCard` / `QuestionStepCard` 与 `parse_permission_response_payload` 已存在，需核对权限响应后卡片消散、队列恢复、denied 错误展示与 ACP/OpenCode 审批桥接 | 补齐缺失的边界处理（权限阻塞时切换/停止、超时/重启恢复）与单测 |
| **错误恢复 / 重试 & 异常进程退出** | 子进程异常退出时发出错误事件、将 `status` 置为 `error`（可再次发送恢复）、展示清晰错误反馈而不崩溃 | 需核对 `AgentManager` 与各 adapter 在进程意外崩溃/退出码非零时是否能清理 runtime 并允许用户重试发送 | 补齐异常退出清理、错误展示与重试链路测试 |
| **Session Import & 历史回放** | `listImportableSessions` 从各 Provider 原生历史（Claude/Codex/OpenCode/Pi/OMP/ACP）拉取可导入会话并恢复 timeline；支持分页/搜索/重试 | `ws_agent_rpc.rs` 的 `FetchRecentProviderSessionsRequest` **只查了 Lyrel 自己的 `agents` 表**，并未调用 Provider 的原生历史发现！且 `ImportSessionSheet` 导入后历史回放与 timeline 渲染需对齐 | 在 `ProviderClient` / `ws_agent_rpc.rs` 接入真实原生会话列表发现与导入历史回放，完善 `ImportSessionSheet` 错误/重试/过滤状态 |

---

## 二、非重叠 Slice 划分与独占文件边界

> **执行顺序**: 先落地并编译通过 **Slice A**（共享契约与协议）→ 再并行派发 **Slice B / C / D / E**（注意 Slice D 与 Slice E 在共享文件 `agent_manager.rs`、`ws_agent_rpc.rs`、`AgentSessionPane.tsx` 上采用严格接力：Slice D 拥有这 3 个文件的切换与选项变更逻辑，Slice E 先并行开发其独占文件并在 Slice D 合入后收口这 3 个文件的生命周期/中断/导入联调）。

1. **Slice A（先导，独占文件）**:
   - `crates/lyrel-protocol/src/session/providers_usage.rs`, `crates/lyrel-protocol/src/session/agents_timeline.rs`（仅调整/兼容载荷字段，**严禁**修改 `INBOUND_TAGS`/`OUTBOUND_TAGS` 数量以免破坏 `protocol_audit.rs`）
   - `crates/lyrel-daemon/src/{agent_types,provider_snapshots,provider_installation,provider_instances,daemon_config,http_server,authorization,mock_providers}.rs`
   - `crates/lyrel-daemon/src/ws_agent_rpc.rs`（仅 `ProvidersUsageInbound`、`try_handle_lyrel_provider_*` 及 `AgentProviderSwitchRequest` 路由骨架）
   - `crates/lyrel-daemon/src/agent_manager.rs`（仅 `ModelChanged` 匹配分支与 `switch_agent_provider` 契约桩）
   - `crates/lyrel-daemon/tests/provider_foundation.rs`（兼容新默认字段）
   - `ext/lyrel-native/src/{slice2_dto,host_runtime,lib}.rs`
   - `locales/en.yml`, `locales/zh-CN.yml`（预置 Slices A–E 所需新增 i18n 键）
2. **Slice B（Settings → Providers 全链路，并行，保留 `ProvidersListAndItem` / `formatProviderName` / `ProvidersSettingsSection` / `sortProvidersForDisplay` 导出）**:
   - `src/pages/settings/ProviderSettings.tsx`
   - `src/components/ProvidersSettingsSection.tsx`
   - `src/components/ProviderAuthenticationSection.tsx`
   - `src/components/provider_auth_projection.ts` & `.test.ts`
   - `src/pages/settings/ProvidersSettingsParity.test.tsx`（新增）
   - `DESIGN.md`（若新增/变更 Providers 详情弹窗/表单动效清单）
3. **Slice C（5 核心 Adapter + 其余 Paseo Provider，并行）**:
   - `crates/lyrel-daemon/src/providers/mod.rs`
   - `crates/lyrel-daemon/src/providers/omp.rs`
   - `crates/lyrel-daemon/src/providers/pi.rs`
   - `crates/lyrel-daemon/src/providers/acp_client.rs`
   - `crates/lyrel-daemon/src/providers/acp_providers.rs`
   - `crates/lyrel-daemon/src/providers/opencode/**`
   - `crates/lyrel-daemon/src/providers/claude_code.rs`
   - `crates/lyrel-daemon/src/providers/codex.rs`
   - `crates/lyrel-daemon/src/providers/muse_msp.rs`
   - `crates/lyrel-daemon/src/providers/jsonl_rpc.rs`
   - `crates/lyrel-daemon/tests/providers_paseo_parity.rs`（新增）
4. **Slice D（对话内切换与 Composer 集成，并行于 B/C）**:
   - `crates/lyrel-daemon/src/agent_manager.rs`（切换 + 配置变更部分）
   - `crates/lyrel-daemon/src/ws_agent_rpc.rs`（切换 + 模型/模式/思考/配置 RPC）
   - `src/composer/draft_options.ts` & `.test.ts`
   - `src/composer/AgentControls.tsx`
   - `src/composer/ModelBrowserPopover.tsx`
   - `src/composer/CombinedModelSelector.tsx`
   - `src/composer/RichComposer.tsx`
   - `src/components/NewWorkspaceScreen.tsx`
   - `src/components/AgentSessionPane.tsx`（选项/切换状态机）
   - `src/composer/in_chat_switching.test.tsx`（新增）
5. **Slice E（会话生命周期、权限审批、Abort & Import）**:
   - 阶段 E1（与 B/C/D 并行，独占文件）:
     - `crates/lyrel-daemon/src/agent_timeline.rs`
     - `crates/lyrel-daemon/src/agent_queue.rs`
     - `ext/lyrel-native/src/timeline_reducer.rs`
     - `src/components/ImportSessionSheet.tsx` & `.test.ts`
     - `src/components/PermissionGuidance.tsx` & `src/components/permission_guidance.test.tsx`
     - `src/components/TimelineCards.tsx`
     - `src/components/ArchivedAgents.tsx`
   - 阶段 E2（紧接 Slice D 完成后收敛共享接口）:
     - `crates/lyrel-daemon/src/agent_manager.rs`（`import_agent` / `interrupt_agent` / 异常退出清理）
     - `crates/lyrel-daemon/src/ws_agent_rpc.rs`（`FetchRecentProviderSessionsRequest` 接入原生 `list_importable_sessions`、权限/中断边界）
     - `src/components/AgentSessionPane.tsx`（Abort 后恢复、权限/错误恢复联调）

---

## 三、Stage 2 串行 Auditor E2E 验证与打回闭环

- **独立重建**: 每次 Rust 改动后重新构建 `lyrel-daemon`、`lyrel-terminal-worker` 与 Lyrel 桌面端，设置独立 `LYREL_HOME`（保持 `$HOME` 不变以便本地 `omp`/`pi`/`kimi`/`opencode`/`agy` 正常读取各自的登录凭据，同时严格隔离不触碰 `~/.paseo` 与端口 `6767`）+ `127.0.0.1:6789`，并按 `PASEO_HOME="$(mktemp -d)"` + `PASEO_LISTEN="127.0.0.1:57943"` + `PASEO_DISABLE_SINGLE_INSTANCE_LOCK=1` 启动 `/Applications/Paseo.app` 对照。
- **每个 Slice 前置原子清单**: 各 Builder 必须在改代码前先写出 `.scratch/paseo-agent-parity/slice-<name>.md`（简体中文），并在变更页面/弹窗时同步更新 `DESIGN.md` 动效清单及验证亮/暗色视觉表现。
- **4 大 E2E 场景（零宽容，0 FAIL 才放行）**:
  1. **Scenario 1 (`Settings → Providers`)**: 逐项对比 Paseo 与 Lyrel 的 Provider 列表、状态、版本/模型数、配置持久化、启用/禁用开关。
  2. **Scenario 2 (5 核心 Agent 实机对话)**: 在 `/tmp/lyrel-agent-e2e` 中依次使用 `omp`、`pi`、`kimi`、`opencode`、`antigravity` 发送 `"只回复 OK"`，校验收发、thinking/tool 事件、无报错/闪烁/进程泄漏（若因本地登录/配额失败，则标记 FAIL 并输出精确 CLI/auth 诊断）。
  3. **Scenario 3 (已有对话内切换压力测试)**: 在已有对话中依次执行 同 Agent 切换模型 → 切换思考/权限模式 → 跨 Agent 切换（如 `omp` ↔ `kimi` / `pi` / `opencode` / `antigravity`）→ 继续发消息，验证与 Paseo 语义一致且零报错。
  4. **Scenario 4 (异常与 Abort)**: 流式输出中点击 Stop/Abort 后重新发消息，验证状态、队列、切换与刷新后一致性。
