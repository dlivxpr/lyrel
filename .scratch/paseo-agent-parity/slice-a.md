# Slice A 实施清单：共享契约、Provider 注册表、探测、自定义 ACP 与首选项、协议与原生桥接

> **规范依据**：`SPEC.md`、`.scratch/paseo-agent-parity/plan.md`、Paseo 参考源码（`/Users/dlivxpr/Documents/nsh/lyrel/paseo`）。
> **安全红线**：严禁读写/修改 `~/.paseo` 或连接端口 `6767`；严格保持 `lyrel-protocol` 中 Paseo `v0.22.4` `INBOUND_TAGS`/`OUTBOUND_TAGS` 计数不变（`288`/`322`，`ProvidersUsage` `15`/`19`，`AgentsTimeline` `45`/`51`）。

---

## 一、协议与配置字段对齐表（Lyrel vs Paseo）

| 领域 / 类型 | Paseo 参考定义 | Lyrel 现状 | 差距 / 不一致项 | Slice A 修复方案 |
| --- | --- | --- | --- | --- |
| `AgentModeDefinition` (`agent_types.rs`) | 含 `icon`、`colorTier`、`permissionTier`、`isUnattended` | 仅有 `id`、`label`、`description` | 缺少模式图标、颜色等级、权限等级及无人值守标记 | 派生 `Default` 并补充 `#[serde(default, skip_serializing_if = "Option::is_none")]` 的 `icon`、`color_tier`、`permission_tier`、`is_unattended`；更新所有结构体字面量使用 `..Default::default()` |
| `ProviderClient` (`agent_types.rs`) | 暴露 `label`、`description`、`docsUrl`、`defaultModeId`、`enabledByDefault`、`modeVisuals`、`listImportableSessions` | 仅暴露 `provider_id`、`capabilities`、`requires_opt_in`、`is_enabled`、`set_enabled`、`is_binary_installed` | 缺少展示元数据与原生会话列表发现方法 | 在 `ProviderClient` 添加带安全默认实现的 `label()`、`description()`、`docs_url()`、`default_mode_id()`、`enabled_by_default()`、`mode_visuals()`、`list_importable_sessions()`，并定义 `ImportableProviderSession` |
| `AgentStreamEvent` (`agent_types.rs` / `agent_manager.rs`) | 支持 `model_changed` 更新运行时模型/思考/模式 | 无 `ModelChanged` 变体 | 无法把会话运行中动态切模型回传给 `AgentManager` | 新增 `AgentStreamEvent::ModelChanged { model, thinking, mode }` 并在 `agent_manager.rs` 补充匹配分支与 `AgentUpdated` / `AgentStream` 广播 |
| `ProviderSnapshotEntry` & `ListAvailableProvidersResponse` (`provider_snapshots.rs` / `ws_agent_rpc.rs`) | 透出 `label`、`description`、`docsUrl`、`defaultModeId`、`enabled`、`requiresOptIn`、`requiresConfiguration`、`installed`、`hasInstallationHooks`、`status`（`ready`/`loading`/`error`/`unavailable`）、`diagnostic`、`extends`、`catalogRefresh` 及装饰后的 `modes` | 仅返回最小字段；`ProviderSnapshotEntry` 缺少 UI 元数据、`status` 与模式视觉装饰 | Settings 列表与模型选择器无法获知真实状态、模式权限等级、文档链接及默认模式 | 构建内置 Paseo 清单（含 `claude`、`codex`、`copilot`、`opencode`、`pi`、`omp`、`antigravity`、`kimi`、`cursor`、`kiro`、`trae`、`mistral-vibe`、`fx`、`goose`、`hermes`、`hoplite`、`muse-code`、`mock`、`mock-slow`），透出全部元数据与 `status`/`diagnostic`，并装饰 `catalog.modes` |
| Provider ID 规范化 | Paseo 部分配置使用 `traecli` / `muse` | Lyrel 使用规范 ID `trae` / `muse-code` | 别名查找可能失败 | 保持 `trae` 和 `muse-code` 为 Lyrel 规范 ID，提供 `normalize_provider_id` 在查询/快照/`extends` 解析时兼容 `traecli` → `trae`、`muse` → `muse-code` |
| Custom ACP (`provider_instances.rs` / `http_server.rs` / `ws_agent_rpc.rs`) | 允许 `extends: "acp"`，校验 `command`/`args`/`env`/`credentialsDirEnv`/`workspaceOnlyCatalog` | `provider_instances.rs` 强制要求在 `snapshots` 找到名为 `"acp"` 的父 Provider 导致创建必败；`http_server.rs` 启动和 CRUD 未调用 `build_custom_acp_provider` | 自定义 ACP 命令无法创建与持久化重载 | `extends == "acp"` 跳过父级查找并校验 `config`；在 `http_server.rs` 启动加载和 `ws_agent_rpc.rs` `lyrel.provider_instance.{create,update,delete}` 接入 `build_custom_acp_provider` |
| `ProviderPreferences` (`daemon_config.rs` / `ws_agent_rpc.rs` / `authorization.rs`) | 支持排序 `order` 与每 Provider 首选项（`enabled`、`env`、`args`、`defaultModel`、`defaultMode`、`defaultThinking`、`providerOptions`） | 仅支持 `providers.<id>.enabled` | 缺少排序持久化、环境变量/参数覆盖、默认模型/模式/思考配置及 RPC | 在 `daemon_config.rs` 定义 `ProviderPreferences` 与 `ProviderPreferenceEntry`；在 `ws_agent_rpc.rs` 暴露 4 段式扩展 RPC：`lyrel.provider.preferences_get.request`/`response`、`lyrel.provider.preferences_set.request`/`response`、`lyrel.provider.order_set.request`/`response`；在 `authorization.rs` 集中鉴权并同步刷新 `ProviderSnapshotManager` |
| Provider Switch 契约 (`agent_manager.rs` / `ws_agent_rpc.rs`) | `agent.provider.switch.request` / `response` | 协议有定义但 `ws_agent_rpc.rs` 落入 `not_implemented` | Slice D 无法直接接通跨 Provider 切换 | 定义 `SwitchAgentProviderInput` 与 `AgentManager::switch_agent_provider` 契约桩（由 Slice D 完整实现），并在 `ws_agent_rpc.rs` 接通路由 |
| Native Bridge (`ext/lyrel-native`) | 强类型客户端方法与 DTO | `AvailableProviderDto` 缺少 `label`/`description`/`docsUrl`/`defaultModeId`/`status`/`diagnostic`；`HostApi` 缺少强类型切换/配置/偏好/诊断方法 | TSX 只能依赖脆弱的 `rawRpc` | 丰富 `AvailableProviderDto`，新增 `SwitchAgentProviderInputDto`、`ApplyAgentConfigInputDto`、`ProviderDiagnosticDto`、`ProviderPreferencesDto`、`SetProviderPreferencesInputDto` 与对应 `HostApi` 方法 |

---

## 二、5 大核心 Agent 能力与元数据矩阵

| Provider ID | 显示名 (`label`) | 刷新策略 (`catalogRefresh`) | 默认启用 (`enabledByDefault`) | 默认模式 (`defaultModeId`) | 模式清单与视觉等级 (`modes`) | 原生能力要点 |
| --- | --- | --- | --- | --- | --- | --- |
| `omp` | `Oh My Pi` | `Background` | `false` (`requires_opt_in = true`) | `"full"` | `full` (`ShieldOff`, `dangerous`, unattended)、`write` (`ShieldAlert`, `moderate`)、`ask` (`ShieldCheck`, `safe`) | `omp --mode rpc-ui`，原生工具注入 (`supports_native_paseo_tools`)，需要用户 opt-in 但 `requires_configuration = false`（Slice C 修正 `omp.rs`） |
| `pi` | `Pi` | `Background` | `true` | `None` | 动态/默认模式 | `pi --mode rpc`，支持流式推理/工具、steer、session persistence |
| `kimi` | `Kimi` | `OnDemand` | `true` | `None` | ACP 动态模式 + 视觉兜底 | `kimi acp`，支持按模型探测 `thought_level`（`KimiProbeThoughtLevels`） |
| `opencode` | `OpenCode` | `Background` | `true` | `None` | `build` (`Shield`, `moderate`)、`plan` (`ShieldEllipsis`, `planning`) + 动态 `/agent` | `opencode serve` 按需拉起/复用，支持 variants thinking 与 SSE 对账 |
| `antigravity` | `Antigravity` | `OnDemand` | `true` | `"full-access"` | `default` (`Shield`, `safe`)、`plan` (`ShieldEllipsis`, `safe`)、`accept-edits` (`ShieldPlus`, `moderate`)、`auto` (`ShieldAlert`, `dangerous`, `isUnattended: false`)、`full-access` (`ShieldOff`, `dangerous`, `isUnattended: true`) | `agy acp`，需 `agy >= 1.5.1`（Slice C 补齐），SSH 登录提示、`perModelThinkingOptions` |

---

## 三、边界与错误情况处理

1. **CLI 未安装**：
   - `is_binary_installed()` 返回 `false`，`available = false`，`status = "unavailable"`，允许在列表展示并提示“未安装 / Not installed”，不可直接作为可用 Provider 创建会话。
2. **CLI 已安装但未登录 / 版本过旧 / 探测失败**：
   - `installed = true`；若目录探测/可用性检查返回错误，`status = "error"` 且 `diagnostic` / `error` 保留可读排障建议，不静默伪造 `ready`；若 `OnDemand` 尚未触发探测，冷快照保持 `available = false`、`catalog = None`（守恒 `provider_foundation.rs` 不变式）同时报告 `installed = true` 与 `status = "ready"`（或禁用时 `"unavailable"`）。
3. **无效自定义 ACP 命令 (`extends: "acp"`)**：
   - `instance_id` 不合法（非 `[a-z0-9][a-z0-9_-]{0,63}`）或与内置保留 ID 冲突时返回明确错误码；
   - `config.command` 为空、含 `\0`、非字符串/非空字符串数组，`args` 非字符串数组，`env` 非字符串键值对象，`credentialsDirEnv` 非字符串，或 `workspaceOnlyCatalog` 非布尔时拒绝写入并返回 `invalid_custom_provider_config`。
4. **快照缓存与偏好设置失效**：
   - 修改 `lyrel.provider.preferences_set.request` 或 `lyrel.provider.order_set.request` 后，同步更新 `ProviderSnapshotManager` 内存偏好并调用 `invalidate_provider` 清理受影响条目与磁盘缓存；
   - `provider_instances` CRUD（含 `extends: "acp"`）立即 `upsert_provider` / `remove_provider` 并清除旧快照。
5. **`protocol_audit` 标签计数守恒**：
   - 严禁修改 `lyrel-protocol` 中 `INBOUND_TAGS` / `OUTBOUND_TAGS` 列表与数量（保持 `288` / `322`、`ProvidersUsage` `15` / `19`、`AgentsTimeline` `45` / `51`）。
   - 所有新增偏好设置协议使用 `lyrel.provider.preferences_get.request`/`response`、`lyrel.provider.preferences_set.request`/`response`、`lyrel.provider.order_set.request`/`response`（4 段式合法扩展标签，经 `validate_lyrel_extension_tag` 校验）。
