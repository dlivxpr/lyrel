# Slice C: 5 个核心 Agent 适配器与全部未安装 Paseo Provider 深度对齐分析

> 参考基准：Paseo `packages/server/src/server/agent/providers/` 与 `plugins/*-provider/`；并对照本机实际安装的 5 个 CLI（`omp/19.9.1`、`pi 1.12.0`、`kimi 2.11.1`、`opencode v2.7.0`、`agy 1.6.7`）实测线协议。

## 一、5 个已安装核心适配器对齐矩阵

### 1. `omp` (`crates/lyrel-daemon/src/providers/omp.rs`)
- **注册与生命周期契约**：
  - `requires_opt_in() -> true`（与 Paseo `oh-my-pi-provider` `enabledByDefault: false` 一致）。
  - **Bug 修复**：`requires_configuration()` 误返回 `true`（导致无需配置的 OMP 在快照里被标成未配置）；改为 `false`。
  - **Bug 修复**：`diagnostic()` 使用静态 `self.config.enabled` 而非 `self.is_enabled()`。
- **启动参数与握手**：
  - Paseo & 本机实测 `omp/19.9.1`：`omp --mode rpc-ui`（启动后立即输出 `{"type":"ready","protocolVersion":1,"supportedProtocolVersions":[1,2],...}`）；catalog 探测可附带 `--no-skills --no-session --no-title`，审批模式对应 `--approval-mode yolo|write|ask`。
- **模型、思考深度与控制项发现**：
  - **Bug 修复**：catalog 探测原本发送 `{ "type": "get_commands" }`，而实测 `omp/19.9.1` 返回 `Unknown command: get_commands`；应发送 `{ "type": "get_available_commands" }`（同时保留对旧 mock `get_commands` 的兼容回退），并解析 `available_commands_update` / `commands`。
  - 解析模型 `thinking.efforts` / `thinking.defaultLevel` 与控制项 `fast_mode`（`parse_omp_controls`、`get_state` 中的 `fastModeSupported` / `fastModeEnabled`）。
- **权限模式与实时切换**：
  - 模式映射：`full -> yolo`（`Full access`）、`write -> write`（`Write access`）、`ask -> ask`（`Ask`）。
  - 实时控制：`set_model`、`set_thinking`（`set_thinking_level`）、`set_mode`（支持动态审批模式切换）、`apply_options`（支持 `fast_mode`）。
  - Host tools 注册：优先发送 `set_host_tools`（本机 `omp/19.9.1` 线协议），若远端返回 `Unknown command` 则兼容回退 `register_host_tools`。
- **流式事件与错误提取**：
  - 支持 `thinking_start/delta/end`、`text_start/delta/end`、`tool_execution_start/update/end`、`usage`、`message_end` / `agent_end.messages` 终态错误与 abort 提取、`child_session` / `extension_ui_request`。
- **会话导入 & 清理**：
  - 实现 `list_importable_sessions`，扫描 `sessions_dir` / `$PI_CODING_AGENT_SESSION_DIR` / `$XDG_DATA_HOME/omp/sessions` / `~/.omp/agent/sessions`，按 `cwd`、`query`、`limit` 返回 `ImportableProviderSession`。
  - 退出时关闭单个 `SingleProcess` 进程。

### 2. `pi` (`crates/lyrel-daemon/src/providers/pi.rs`)
- **启动参数与握手**：
  - `pi --mode rpc`（支持 `--no-session`、`--session <path>`、`--continue`、`--provider`、`--model`、`--thinking`、`--tools`、`--extension`）。
- **模型、思考深度与默认标记**：
  - 实测 `pi 1.12.0` 的 `get_available_models` 返回 `provider` + `id` + `reasoning` + `input` + `contextWindow` + `maxTokens`，且 `get_state` 返回当前 `{ model: { provider, id }, thinkingLevel }`。
  - **缺口修复**：当上游存在 `provider` 字段且 `id` 不含 `/` 时，`parse_pi_models` 规范化模型 ID 为 `provider/id`（保留无 `provider` 测试桩的裸 ID 兼容），同时在 `fetch_catalog` 中调用 `get_state` 标记 `is_default: Some(true)`。
- **实时切换与队列**：
  - `set_model` 拆分 `provider/modelId`（或查表 `model_providers`）发送 `{ type: "set_model", provider, modelId }`；支持 `set_thinking_level`、`steer`、`follow_up`、`abort` 前先发 `clear_queue`、`extension_ui_request`（11 种扩展 UI 适配器）。
- **流式事件、会话导入与清理**：
  - 支持 `agent_end.messages` 错误/中断提取与 `usage` 提取；实现 `list_importable_sessions`（扫描 `$PI_CODING_AGENT_SESSION_DIR` / `$PI_CODING_AGENT_DIR/sessions` / `~/.pi/agent/sessions`）；退出时优雅终止 RPC 子进程。

### 3. `kimi` (`crates/lyrel-daemon/src/providers/acp_providers.rs` + `acp_client.rs`)
- **启动参数与握手**：
  - `kimi acp`（实测 `kimi 2.11.1` 返回 ACP `initialize` + `session/new` 的 `modes` 与 `configOptions`）。
- **模型、思考深度发现与实时切换**：
  - 实测 `kimi 2.11.1` 返回 `configOptions`: `id="model", category="model"`、`id="thinking", category="thought_level"`、`id="mode", category="mode"`。
  - **关键 Bug 修复**：`AcpSession::set_thinking` 原硬编码 `"configId": "thought_level"`，但 Kimi 实际 `configOption.id` 为 `"thinking"`！同理 `set_model` / `set_mode` 均应先从 `configOptions` 按 `category`（`is_thought_level()` / `is_model()` / `is_mode()`）查找真实 `configOption.id`，再回退默认字符串。
  - 保留 `KimiProbeThoughtLevels` 探测策略与 `modes`（`default`/`plan`/`auto`/`yolo`）。
- **流式事件、会话导入与清理**：
  - 支持 `agent_thought_chunk`、`agent_message_chunk`、`tool_call`、`tool_call_update`、usage、turn error；支持通过 ACP `session/list` 实现 `list_importable_sessions`（当 agent 声明 `sessionCapabilities.list`）；`shutdown()` 关闭子进程。

### 4. `opencode` (`crates/lyrel-daemon/src/providers/opencode/*`)
- **双协议版本兼容（v1 + 本机 `opencode v2.7.0`）**：
  - 本机实测 `opencode v2.7.0` 启动 `opencode serve --hostname 127.0.0.1 --port <ephemeral>` 后：
    1. 在 stdout 打印 `server listening on http://...` 与 `server password <pw>`（也支持预设环境变量 `OPENCODE_PASSWORD`）。
    2. 对 `/global/health`、`/config/providers`、`/agent` 等非 `/api/*` 路径返回 SPA HTML（`text/html`），真正 JSON API 均挂载在 `/api/*`：`/api/server`、`/api/plugin`、`/api/model`、`/api/provider`、`/api/agent`、`/api/command`、`/api/session`、`/api/session/:id/message`、`/api/session/:id/prompt`、`/api/session/:id/abort`、`/api/permission/:id/reply`、`/api/event`。
    3. 要求 HTTP Basic Auth：`Authorization: Basic base64("opencode:<password>")`。
  - 同时保留现有 `direct_provider_opencode.rs` 中的 v1/测试路由（`/global/health`、`/config/providers`、`/plugin`、`/global/event`、`/session`）：先探测或从 `/api/server` / `/global/health` 区分协议，并携带 Basic Auth（若配置/读取到 password）。
- **核心 Bug 修复 — `fetch_catalog` 按需拉起探测服务**：
  - 原实现仅调用 `probe_candidate()`，当无外部服务运行时直接返回空模型与硬编码模式！
  - 修复后：当 `probe_candidate()` 返回 `None` 且本地 binary 或外部服务配置可用时，安全执行 `acquire_service()` -> 查询真实模型（含 `variants` 转 `AgentThinkingOption`）、动态模式（`/api/agent` 或 `/agent`，过滤 `primary`/`all` 且 `!hidden`）、slash commands（`/api/command` 或 `/command`）与 `auto_accept` 控制项 -> 无论成功、错误还是取消都通过 RAII / 清理路径调用 `release_service()` 关闭托管进程。
- **实时切换、事件流与清理**：
  - 支持 `set_model`（向 session 持久化/发送 `{ providerID, modelID, variant }`）、`set_mode`（切换到选中 agent 模式）、`set_thinking`（选择模型 `variant`）、`apply_options`（切换 `auto_accept` 自动审批开关）。
  - 支持 SSE（`/api/event` & `/global/event`）与消息日志对齐（`reasoning`、`tool`、`text`、`step-finish` usage、`session.error`、`session.idle`）、权限确认（`once`/`always`/`reject`）、`abort`、`list_importable_sessions`。

### 5. `antigravity` (`crates/lyrel-daemon/src/providers/acp_providers.rs` + `acp_client.rs`)
- **版本校验与 SSH 诊断**：
  - 参照 `plugins/antigravity-provider/server/agy-cli.ts` & `installation.ts`：要求 `agy --version >= 1.5.1`（实测本机 `agy 1.6.7` 通过）；若未认证且存在 `SSH_CONNECTION`/`SSH_CLIENT`/`SSH_TTY` 环境变量时返回清晰的 SSH 登录提示。
- **模型、按模型思考深度与元数据**：
  - 启用 `per_model_thinking_options = true`（catalog 探测时按模型切换探测 `thought_level` 选项，在运行期 `set_model` 后同步刷新可用思考选项）。
  - 启用 `wait_for_initial_commands = true`（等待 `available_commands_update` 就绪）。
  - 在 `session/new` / `session/load` 的 `_meta` 中注入 `antigravity.systemPrompt.append`（当 `initialize._meta.antigravity.systemPrompt.append` 或对应系统提示存在时）。
- **合成 `full-access` 模式与权限映射**：
  - 对照 `plugins/antigravity-provider/server/provider.ts`：将原生 `"default"` 映射/补充为合成 `"full-access"`（`Full access`）与原生 `"default"` 语义，并在激活合成 `"full-access"` 时自动批准 `session/request_permission`，底层仍发原生模式 ID `"default"`。
- **事件流、子 Agent 过滤与错误解析**：
  - 过滤 `relayedSubagentToolCallId`（匹配 `^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}:.+`，来自子 Agent 的工具调用不混入主 timeline）。
  - 对照 `turn-error.ts` 解析 `turnEnd` 错误详情（`error.message` / `error.code` / `stopReason`）。
  - 支持 `defer_turn_on_running_tools` 与 `steer_pending_prompt` 兼容。

---

## 二、全部未安装 Paseo Provider 逐一审计表

| Provider ID | 协议族 | 启动参数与模式 | 思考等级 / 控制项 / 元数据 | `list_importable_sessions` & 清理 |
| --- | --- | --- | --- | --- |
| `claude` | JSONL stream (`claude_code.rs`) | `claude --output-format stream-json --verbose --input-format stream-json --permission-mode <default\|acceptEdits\|plan\|bypassPermissions>` | `effort`: `low/medium/high/max`；`set_model` / `set_permission_mode` / `set_thinking` / `control_request` | 扫描 `~/.claude/projects/` 导入历史会话；进程组干净退出 |
| `codex` | App Server JSONL (`codex.rs`) | `codex app-server`；`approval_policy` + `sandbox` 模式 | `reasoning_effort` (`low/medium/high/xhigh`)；`thread/start` / `thread/resume` / `turn/steer` / `turn/interrupt` | 经 `thread/list` 或 `~/.codex/sessions` 导入历史会话；子进程关闭 |
| `copilot` | ACP (`acp_providers.rs`) | `copilot --acp` | `wait_for_initial_commands`、`configOptions` (`model`/`mode`) | ACP `session/list`（若支持）+ 子进程退出 |
| `cursor` | ACP (`acp_providers.rs`) | `agent acp` | **修复**：`wait_for_initial_commands = true` + `clientCapabilityMeta.parameterizedModelPicker = true` + `CursorListAvailableModels`（不误发 `session/new`） | ACP `session/list` + 子进程退出 |
| `kiro` | ACP (`acp_providers.rs`) | `kiro-cli acp` | 模式切换 + `session/set_mode` | ACP `session/list` + 子进程退出 |
| `trae` | ACP (`acp_providers.rs`) | `trae-cli acp serve` | `default_model_wait = 10s`、`supports_session_loading = false` | 子进程退出 |
| `mistral-vibe` | ACP (`acp_providers.rs`) | `vibe-acp` | **修复**：`wait_for_initial_commands = true`、模式标签与 `thinking_levels` 透传 | ACP `session/list` + 子进程退出 |
| `fx` | ACP (`acp_providers.rs`) | `fx-acp` | 标准 ACP 握手与 `configOptions` | ACP `session/list` + 子进程退出 |
| `goose` | ACP (`acp_providers.rs`) | `goose acp` | 标准 ACP 握手、`goose` 模式语义 | ACP `session/list` + 子进程退出 |
| `hermes` | ACP (`acp_providers.rs`) | `hermes acp` | **修复**：合成 `full-access` -> 原生 `ask`（自动批准工具权限） | ACP `session/list` + 子进程退出 |
| `hoplite` | ACP (`acp_providers.rs`) | `hoplite acp` | 标准 ACP 握手与权限 | ACP `session/list` + 子进程退出 |
| `muse-code` | MSP (`muse_msp.rs`) | `muse msp` | `supports_thinking = true`、`supports_plan_mode = true` | **修复**：实现 `ProviderClient::list_importable_sessions`（包装 `list_sessions`）；退出关闭 |

---

## 三、改动计划与验证清单

1. 修复 `omp.rs`、`pi.rs`、`acp_client.rs`、`acp_providers.rs`、`opencode/*`、`claude_code.rs`、`codex.rs`、`muse_msp.rs` 中的上述缺口，保持既有测试桩向后兼容。
2. 新建 `crates/lyrel-daemon/tests/providers_paseo_parity.rs`，为 5 个核心适配器（以高保真 mock CLI 复现本机实测线协议）与全部 12 个未安装 Paseo provider 建立完整离线契约测试。
3. 运行：
   - `cargo test -p lyrel-daemon --lib`
   - `cargo test -p lyrel-daemon --test providers_paseo_parity`
   - `cargo test -p lyrel-daemon --test acp_and_muse_providers`
   - `cargo test -p lyrel-daemon --test jsonl_rpc_pi_omp`
   - `cargo test -p lyrel-daemon --test direct_provider_opencode`
   - `cargo test -p lyrel-daemon --test direct_providers_claude_codex`
   - `cargo clippy -p lyrel-daemon --all-targets`
