# Paseo v0.22.4 (`bc54926e5`) 全量调研报告：Agent Providers 传输协议、AgentManager/Timeline 引擎、21 个内置插件与 `@getpaseo/plugin` 扩展面

> **调研基准**：`c:\Users\dlivx\Documents\nsh\lyrel\paseo`，版本 `0.22.4`，提交 `bc54926e5` (`feat(app): [settings-providers 10/13] Drag to reorder providers (#14943)`)。  
> **目标**：为 Lyrel（NSH + 纯 Rust 后端）提供 1:1 协议契约、状态机语义、内置插件清单与插件扩展面参考，显式剥离 Node.js SDK 封装假设，并标注文档与源码不一致处及 Rust 重写边界陷阱。

---

## 1. 核心 Agent Provider 纯传输协议细节

核心 Provider 注册表位于 `paseo/packages/server/src/server/agent/provider-registry.ts`，Manifest 定义位于 `paseo/packages/protocol/src/provider-manifest.ts`：
- **核心内置 Provider（6 个）**：`claude`、`codex`、`copilot`、`opencode`、`pi`、`omp`（全部在 `PROVIDER_CONTRACTS` 中声明 `supportsLaunchWrap: true`）。
- **开发/测试 Provider（2 个）**：`mock`、`mock-slow`（`DEV_AGENT_PROVIDER_DEFINITIONS`）。
- **自定义 / ACP 包装类**：`generic-acp-agent.ts`（`extends: "acp"`），以及 `cursor-acp-agent.ts`、`kimi-acp-agent.ts`、`kiro-acp-agent.ts`、`trae-acp-agent.ts`（均继承 `GenericACPAgentClient`）。
- **迁移说明**：`paseo/packages/server/src/server/agent/former-acp-providers.ts` 记录了从 `extends: "acp"` 迁移至内置插件的 3 个 Provider：`goose`（v0.17.0）、`hermes`（v0.17.4）、`mistral-vibe`（v0.22.0）。

### 1.1 Claude Code (`paseo/packages/server/src/server/agent/providers/claude/`)

**重要实现边界**：Paseo 当前并非手写 `stream-json` stdio 编解码，而是唯一在 `query.ts` 中通过 `@anthropic-ai/claude-agent-sdk`（注释标注版本 `0.3.246`）的 `query()` 启动 `claude` 进程，并通过自定义 `spawnClaudeCodeProcess` 回调接管子进程 spawn 与环境变量。纯 Rust 重写时需直接对接 `claude` CLI 的 stdin/stdout `stream-json` 与 control request/response 协议。

- **进程启动与 Env 控制**（`providers/claude/query.ts`、`providers/claude/agent.ts`）：
  - 若 `runtimeSettings.command` 为 `default`，沿用 SDK 传入命令；`append` 追加参数；`replace` 用 `argv[0]` 替换并拼接 SDK 参数。
  - 若 SDK 传入默认运行时 `"node"` / `"bun"`，替换为 daemon 自身 `process.execPath`（`buildSelfNodeCommand`）。
  - Windows 下显式设置 `shell: false`：避免 `cmd.exe` 破坏 `--mcp-config` 的内联 JSON 双引号。
  - 支持 `wrap`（`[...wrap, command, ...args]`）；版本探测 `probeClaudeLaunchVersion` 也运行在 workspace 与相同 `wrap` 下，执行 `--version`（超时 5,000 ms）。
  - Env 清理与保留：`CLAUDE_CODE_ENTRYPOINT` 仅取 `launchEnv?.CLAUDE_CODE_ENTRYPOINT`（清除父会话/SDK 残留身份）；显式保留 SDK 注入的 `CLAUDE_AGENT_SDK_VERSION`（否则 CLI 会将其标记为裸 `sdk-cli` 并停止向 transcript 写入自动标题 `ai-title`）。
  - 核心启动选项（`agent.ts:4720-4825`）：`includePartialMessages: true`、`allowDangerouslySkipPermissions: true`、`enableFileCheckpointing: true`、`forwardSubagentText: true`、`perTaskStopAffordance: true`、`settingSources: CLAUDE_SETTING_SOURCES`、`systemPrompt: { type: "preset", preset: "claude_code", append, snapshot?: false }`（未变化时保留记录，避免使 prompt cache 和早期 thinking 失效）。
  - MCP 注入：检测 CLI 版本（`supportsClaudeMcpServersViaInitialize`），支持时使用 `mcpServersDelivery: "initialize"` 经 stdin control initialize 传递，否则走 `--mcp-config`。
  - `providerOptions` 严格 Schema（`options.ts`）：`fast_mode`、`ultracode`、`allowedTools`、`disallowedTools`、`additionalDirectories`、`extraArgs`、`sandbox`（含 `network` / `filesystem`）、`settings`（`permissions` / `sandbox`）。启动后仅 `fast_mode` 与 `ultracode` 允许 live apply（`docs/providers.md`），其余选项读取于 query 启动期。
  - ToolPolicy 原生提示：`applyClaudeToolPolicy()` 将 `preapproved` 的 MCP 工具编码为 `mcp__<server>__<tool>`，普通工具按原名并入 `allowedTools`。

- **Model Discovery (`providers/claude/model-discovery.ts`)**：
  - 在临时目录（`os.tmpdir()/paseo-claude-model-discovery-*`）启动一次性 `persistSession: false`、`tools: []`、`mcpServers: {}`、`strictMcpConfig: true`、`settingSources: ["user"]`、`settings: { disableAllHooks: true }` 的 query，仅调用 `initializationResult()` 握手（超时 `CLAUDE_DISCOVERY_WAIT_MS = 10_000`）。
  - 提取字段：`models[]`（含 `value`、`resolvedModel`、`displayName`、`description`、`overflow`、`supportsEffort`、`supportedEffortLevels`、`supportsAdaptiveThinking`、`supportsFastMode`、`supportsAutoMode`、`supportsThinkingOff`）、`claude_code_version`、`account.apiProvider`、`fast_mode_disabled_reason`。
  - `model-manifest.ts` 仅作补全（上下文窗口、默认 effort、`[1m]` 变体、COMPAT 别名）与离线回退；超时/失败回退时标记 `ProviderCatalog.incomplete = true`。
  - **关键边界陷阱**：握手结束后不能立即 `SIGKILL` 未退出的 discovery 进程！CLI 可能正在轮换 OAuth refresh token，强杀会导致旧 token 失效把用户登出（`#9314`）。Paseo 关闭 stdin 并等待其自行退出，宽限期 `DISCOVERY_EXIT_GRACE_MS = 60_000`。

- **Control Request / Permission / Turn 路由**：
  - 权限回调绑定 `canUseTool: this.handlePermissionRequest`（`agent.ts:4773, 6478`），并通过 `setPermissionMode` 动态切换 `plan` / `default` / `acceptEdits` / `auto` / `bypassPermissions`。
  - 主会话 turn 界定（`providers/claude/main-session-runs.ts`）：仅 `system/init` 和 `result` 界定主会话 turn；`session_state_changed` 在任一后台子代理存活期间始终为 `running`（2.1.280），不能用于开启 turn，但其 `idle` 可关闭 turn。
  - **Prompt 归属与 `command_lifecycle`**：2.1.207+ 下 `command_lifecycle` 帧（`state: "queued" | "started" | "completed" | "cancelled"`）区分后台唤醒与显式 prompt，避免将唤醒输出误归属给排队的 prompt；早于 2.1.207 无此帧时回退为“最新 prompt 认领下一段输出”。
  - **Active-turn steer 与 Interrupt / `perTaskStopAffordance`**：
    - `steerActiveTurn` 将 steer 消息写入当前活跃 SDK query 输入；隔离的 control command 返回 `unavailable`。
    - Claude 自身在 interrupt 时**不会**丢弃已排队未读的 steer，适配器必须先撤回未启动消息，再仅在主会话 turn 运行中（`system/init` 与 `result` 之间）调用 `query.interrupt()`。
    - 必须声明 `perTaskStopAffordance: true`，否则 interrupt 会连带杀死所有后台子代理（`TaskStop` 工具由 Claude 自行停止单个任务）。
  - **子代理与任务协议**（`docs/agent-lifecycle.md`、`providers/claude/task-state.ts`、`subagents/`）：
    - 监听 `task_started` / `task_updated` / `task_notification` / `task_progress`；仅 `local_agent` 与 `local_workflow` 进入子代理轨道（忽略 `local_bash` 及 `skip_transcript`）。
    - Task ID 为 session-scoped 而非 turn-scoped；`is_backgrounded`（`task_started` 或 `task_updated.patch`）标记后台子代理；后台子代理的帧不带 `parent_tool_use_id`。
    - Effort 仅通过 hooks（`buildSubagentEffortHooks()`）可观测，在 `agent_id` 旁边报告实际降级后的 effort。
    - `canStopRuntime()` 依赖 CLI 2.1.292+ 的进程内 background roster 与待处理完成通知。

- **JSONL 历史文件位置与导入**（`providers/claude/project-dir.ts`、`providers/claude/transcript-history.ts`）：
  - 路径：`<configDir>/projects/<encodedCwd>/<sessionId>.jsonl`，`<configDir>` 默认 `~/.claude`（受 `CLAUDE_CONFIG_DIR` 覆盖）。
  - `<encodedCwd>` 算法：`realpath`（macOS 下做 Unicode NFC 归一化）后将 `[^a-zA-Z0-9]` 替换为 `-`；长度 `> 200` 时截断至 200 字符并追加 `-<abs(javaHashCode).toString(36)>`。若原路径不存在，则遍历 `<configDir>/projects/*/<sessionId>.jsonl` 查找。
  - 子代理回放位于 `<session>/subagents/`，按已证明的父子代际逐层准入（通过 `toolUseId` 匹配）；注意回放中的 `totalTokens` 取**最后一条** assistant message 的 usage block，而非逐条累加（否则会放大数倍）。
  - `transcript-history.ts` 按 1 MiB chunk 流式扫描记录字节偏移，每 `REPLAY_SLICE_MS = 10` 让出事件循环。

### 1.2 Codex (`providers/codex-app-server-agent.ts`, `providers/codex/`)

- **传输协议**：启动 `[...launchPrefix.args, "app-server"]`（`codex-app-server-agent.ts:9171`），走 stdin/stdout 行分隔 JSON-RPC（`providers/codex/app-server-transport.ts`）。
  - 单行最大允许 **`CODEX_PROVIDER_LINE_BYTES = 128 MiB`**（实测长线程 resume 可达 19.75 MB）；超过上限且头部匹配 `^\{"id":(\d+),"result":` 时仅令对应请求失败，保持会话存活。
  - 退出错误分类：`exitCode === 1` 且 stderr 含 `failed to initialize sqlite state runtime` 归类为 `sqlite_state_initialization`。
  - 优雅关闭超时 2,000 ms，强杀超时 1,000 ms。
  - `initialize` 握手携带 `clientInfo: CODEX_NON_ORIGINATING_APP_SERVER_CLIENT_INFO`（防止 Codex 将 Paseo 客户端名当成模型请求 originator）。
- **已调用的 JSON-RPC 方法全集**（从 `codex-app-server-agent.ts` 与 `providers/codex/*.ts` 提取）：
  - 会话与线程：`initialize`、`thread/start`、`thread/resume`、`thread/fork`（含 `beforeTurnId`）、`thread/read`、`thread/list`、`thread/loaded/list`、`thread/archive`、`thread/unarchive`、`thread/rollback`、`thread/turns/list`、`thread/items/list`、`thread/inject_items`、`thread/compact/start`、`thread/backgroundTerminals/list`、`thread/goal/set`、`thread/goal/clear`
  - Turn 控制：`turn/steer`、`turn/interrupt`
  - 目录与配置：`model/list`、`collaborationMode/list`、`skills/list`、`config/read`、`getUserSavedConfig`
  - 通知监听示例：`mcpServer/startupStatus/updated`（`CODEX_MCP_STARTUP_STATUS_METHOD`）
- **选项、模式与 Live Apply**：
  - `approvalPolicy` 与 `sandbox` 在线程启动时固定，运行时不可变；仅 **`service_tier`** 与 **`plan_mode`** 支持 live apply（`codex-app-server-agent.ts:5631`）。
  - 旧版 `fast_mode` 由 `AgentManager` 的 `convertLegacyOptions` 转换：`true -> "fast"`、`false -> "default"`（同输入中 `service_tier` 优先），对 `extends: "codex"` 的派生 Provider 同样生效。
  - 沙盒预设：`read-only`、`workspace-write`（保留 `sandbox_workspace_write`）、`danger-full-access`。
  - 自定义 OpenAI-compatible 端点（`docs/custom-providers.md`、`codex-app-server-agent.ts:3921-3955`）：注入 `model_provider = "paseo:<provider-id>"` 与 `[model_providers."paseo:<provider-id>"]`（`base_url` 自动补 `/v1`、`wire_api = "responses"`、`env_key = "OPENAI_API_KEY"`、`requires_openai_auth = false`），避免覆盖 Codex 内置 provider ID。
- **Steer / Rewind / Archive / Rollout**：
  - `turn/steer` 必须携带精确的 provider `expectedTurnId` 和客户端用户消息 ID（`codex-app-server-agent.ts:5376-5404`）；`turn/steer` 会忽略 skill items，skills 仅在 turn start 时解析。中断时 Codex 会自行清空 pending input。
  - **Rewind 与 0.156.0 变更陷阱**：Codex 在 `0.156.0` 移除了 `thread/rollback`（`codex-app-server-agent.ts:254`），需留意 `thread/fork`（`beforeTurnId`）与旧版 rollback 的分叉。
  - **Rollout 持久化时机**：新建线程的 rollout 文件直到**第一轮 turn** 才落盘；在此之前其他 app-server 无法 resume 该线程，因此 `describePersistence()` 必须返回 `null`（`codex-app-server-agent.ts:4009`）。Fork 出来的线程则立即写入 rollout（`6021`）。归档错误含 `no archived rollout found for thread id <id>`。历史回放遇未完成 rollout 时会提示 `codex migrate-rollouts --apply --thread <id>`（Codex 0.148+，`codex/thread-history.ts:159`）。
  - 结束时若在 compaction 中途中断，Codex 可能省略完成的 `contextCompaction` 项，适配器必须在发出 turn 终态前自行收口。

### 1.3 OpenCode (`providers/opencode/` v1 & v2)

- **启动与版本探测**（`opencode/runtime-client.ts`、`opencode/server-manager.ts`、`opencode/v2/service-selection.ts`）：
  - 服务选择顺序（`selectOpenCodeService`）：
    1. 显式 `PASEO_OPENCODE_SERVER_URL`（配 `PASEO_OPENCODE_SERVER_PASSWORD`，Basic Auth 用户名为 `opencode`）；
    2. 健康的本地已注册 v2 服务（读取 `${XDG_STATE_HOME:-~/.local/state}/opencode/service.json`，仅当 `env` 未包含除连接/发现变量外的自定义覆盖时复用，且必须为本地主机地址）；
    3. Paseo 自启动 helper：`opencode serve --port <port>`（`server-manager.ts:457`）。
  - 版本约束：`openCodeMajorVersion()` 解析 `opencode vX.Y.Z`；v1 走 `opencode-agent.ts`（目标 v1.14.46），v2 要求 **`>= 2.0.10`**（`MINIMUM_V2 = [0, 10]`），更低版本直接拒绝；其他主版本报错。
  - 自启动 server 必须登记进 `ManagedProcessRegistry`；空闲宽限 `OPENCODE_SERVER_IDLE_GRACE_MS = 60_000`；启动超时 `30_000` ms，SSE 就绪超时 `45_000` ms。被复用的服务绝不被 Paseo 停止。
- **V2 HTTP/SSE 事件流与 Turn 完成判定**（`v2/turns.ts`、`v2/api.ts`）：
  - 监听事件：`session.execution.started`、`session.execution.succeeded`、`session.execution.failed`、`session.execution.interrupted`。
  - **禁止使用 `session.wait`**：长 turn 超过 HTTP headers 超时会导致传输层报错而 OpenCode 仍在运行。
  - 实时事件流**无重放**，心跳是 SSE comment；需结合 `session.get`（检查 `outcome`、`time.idle`、`time.busy`）与持久消息日志对账（`order: "desc"`，2.1+ 先读 `idle.error.message`，2.0.10-2.0.x 回退读最新 assistant error）。
  - V2 无原生 archive/unarchive API，归档仅影响 Paseo 侧记录；V1 保留原生归档。
  - 停止边界：OpenCode 的 `session.abort`/`session.interrupt` 是**会话级取消**，适配器必须在自身维护 `stopping` 状态与跨 stop 累积的 cancel settlement gate（见 `docs/providers.md` Gotchas）。
- **`plugin.list` 预热与就绪探测**（`v2/readiness.ts`）：
  - OpenCode v2.0.4 移除了冷启动激活端点，异步加载配置驱动的命令/技能/provider。
  - `waitForLocationReady` 与 `awaitPaseoPlugin` 以 50 ms 轮询 `client.plugin.list({ location })`（单次请求 5,000 ms，总超时 30,000 ms）；空数组表示仍在预热；要求桥接插件时须等到 `plugin.id === "paseo"` 的 `state.status === "active"`（`failed` 立即报错）。
- **Loopback Tool Bridge（v1 & v2）**（`opencode/bridge.ts`、`v2/bridge-provisioning.ts`、`v2/shared-bridge-plugin.mjs`）：
  - V1 可经 `OPENCODE_CONFIG_CONTENT` 直接传插件文件；V2 会静默跳过单文件，必须提供包含 `package.json`（`exports: { "./server": "./server.js" }`）、`state.mjs`、`server.js` 的包目录（自动部署至 `<OPENCODE_CONFIG_DIR>/plugins/paseo-managed-bridge/`）。
  - Daemon 监听 `127.0.0.1:<port>`（随机 32-byte hex token），路由前缀 `/_internal/opencode`，请求体上限 1 MiB：
    - `GET /_internal/opencode/tools`（全局未绑定 manifest，使用 agent-scoped schemas）
    - `GET /_internal/opencode/sessions/:sessionId/context[?tools]`
    - `POST /_internal/opencode/sessions/:sessionId/tools/:toolName`（桥接后注册为 `paseo_<name>`）
    - `POST /_internal/opencode/sessions/:sessionId/mcp-tools/:toolName`
    - `POST /_internal/opencode/sessions/:sessionId/descendants/:childId`（子会话在首次 `context` hook 前向 daemon 申请收养）
  - V2 的 prompt API 无原生 structured-output format，即使禁用原生 Paseo 工具，也需注入 `structured-output-plugin.mjs` 提供 schema 校验的 final-answer 工具。
  - 跨机/复用服务支持 `PASEO_OPENCODE_BRIDGE_PORT` 与 `PASEO_OPENCODE_BRIDGE_URL`。
- **`session-mcp` 与 `permission.assert`**（`v2/session-mcp.ts`、`v2/shared-bridge-plugin.mjs`）：
  - OpenCode 的 MCP 配置是 location 作用域的，Paseo **绝不**调用 `mcp.add` 写入单会话 MCP，而是由 daemon 自己连接该会话的 MCP 服务器（`SessionMcp.connect`），通过桥接插件暴露为 `<normalize(server)>_<normalize(tool)>`（非 `[a-zA-Z0-9_-]` 替换为 `_`）。
  - 插件通过 `context.session.hook("context", ...)` 与 `compaction` 按根会话绑定动态注入工具定义、过滤其他会话的 `paseo_*` 工具，并追加 `<mcp_instructions>` XML 块。
  - 权限检查：从 OpenCode **2.0.29+** 起插件存在 `context.permission.assert`，桥接插件在执行每个 MCP 工具和 `paseo_*` 工具前调用 `assertPermission`；更旧版本缺乏该 API 时，MCP 工具会直接拒绝创建（`features.mcpTools`）。

### 1.4 Pi (`providers/pi/`)

- **传输协议**：共享 `providers/jsonl-rpc-process.ts`（行分隔 JSONL stdio 子进程），默认启动 `pi --mode rpc`（`pi/runtime.ts:121-162`），可选参数 `--model`、`--thinking`、`--session <file>` 或 `--no-session`、`--mcp-config <path>`、`--extension <path>`。
  - `JsonlRpcProcess` 默认控制面超时 30,000 ms（Pi 层可经 `params.rpcTimeoutMs` 覆写为默认 60 s）；`prompt` / `compact` 等长阻塞 RPC 传 `JSONL_RPC_NO_TIMEOUT = null`。
  - **RPC 命令集合**（`pi/rpc-types.ts`）：`prompt`（默认带 `streamingBehavior: "followUp"`）、`steer`、`clear_queue`、`compact`、`set_auto_compaction`、`abort`、`get_state`、`get_messages`、`get_available_models`、`set_model`、`set_thinking_level`、`get_session_stats`、`get_commands`。
- **Extension Adapter 契约**（`pi/extensions/contract.ts`、`pi/extensions/registry.ts`）：
  - `agent.ts` / `history-mapper.ts` / `tool-call-mapper.ts` 不硬编码扩展名，全部通过注册表 `piExtensions` 适配（当前 11 个适配器）：
    `piAskUser`、`edxethPiSubagents`、`piSubagents`、`tintinwebPiSubagents`、`gotgenesPiSubagents`、`piMcpAdapter`、`piCodemode`、`rpivTodo`、`piExampleTodo`、`piGoalX`、`rpivAskUserQuestion`。
  - 契约接口 `PiExtension`：`id`、`runtimeBridge?`（注入 Paseo 生成的扩展 JS，通过 `ctx.ui.notify` 上报 RPC 流缺失状态）、`createSession()` → `mapToolCall`、`mapRuntimeNotification`、`poll`、`mapCustomMessage`、`onToolStart`、`onToolEnd`、`mapDialog`、`respondToPermission`。
  - 嵌套工具调用（如 `codemode`）携带 `parentToolCallId` 且不持久化，不单独创建 timeline row，仅更新父行并由适配器处理问题/todo/子代理/workspace refresh。
- **System Prompt 注入**：不传 `--append-system-prompt`（会替换 Pi 的 `APPEND_SYSTEM.md` 自动发现），而是在生成的集成扩展的 `before_agent_start` 钩子中写入 `sections.paseo_system_prompt`。
- **MCP 探测（Built-in vs `pi-mcp-adapter`）**（`pi/agent.ts:540, 742, 872-879`）：
  - 通过 `get_commands` 探测 `mcp` 命令的 `sourceInfo`：
    - `sourceInfo.path === "builtin:mcp"`（Pi 0.99+ 内置）：在生成扩展内调用 `pi.registerMcpServer(name, config)`。**限制**：拒绝 SSE 服务与非 `[a-zA-Z0-9_-]` 名称；Pi `mcp.json` 中同名服务优先。
    - `sourceInfo` 序列化含 `"pi-mcp-adapter"`：生成单 agent 配置文件并用 `--mcp-config` 传入（需先合并保留 `<Pi agent dir>/mcp.json`，并为本地 `/_internal/mcp/agents` 显式写 `auth: false, oauth: false` 禁用 adapter OAuth）。
- **`extension_ui_response`、`steer`/`clear_queue` 与 Image Materialization**：
  - `extension_ui_request`（`select` / `input` / `editor` / `confirm`）映射为 Paseo question permission，用 `extension_ui_response` 回传 `{ id, value?, confirmed?, cancelled? }`；支持 `ask_user` 的 `allowComment: true` 链式弹窗合并（自动应答后续可选 `input`）。
  - `steer` RPC 不接受 `messageId`（回显按文本关联）；斜杠命令在 steer 路径返回 `unavailable`。中断前须先发 `clear_queue` 再发 `abort`（兼容层识别旧版 `"Unknown command: steer"` / `"Unknown command: clear_queue"`，`pi/agent.ts:291-298`）。
  - **Image Materialization**（`pi/agent.ts:400-445`）：仅当 `model.input?.includes("image") === true` 时才直传 RPC `images`；纯文本模型会拒绝图片并把失败记录写入 JSONL 历史，因此必须先落盘临时文件并转为文本提示 `[Image available at: <path>]`。
- **历史导入**：Pi RPC 无会话列表命令，直接读取持久化 JSONL 文件；resume 仍以文件路径作为 `nativeHandle` 启动 `pi --mode rpc --session <file>`。

### 1.5 OMP (`providers/omp/`)

- **传输协议**：默认禁用的一等内置 Provider，共享 `JsonlRpcProcess`，启动 **`omp --mode rpc-ui`**（`omp/cli-runtime.ts`、`omp/runtime.ts`），命令列表 RPC 为 `get_available_commands`。
  - 启动时注入临时扩展文件 `--extension <path>`（退出清理）；因 OMP 多会话共享每用户 daemon，优雅退出使用 `gracefulSignalScope: launch.wrap ? "tree" : "process"`，避免误杀共享 daemon。
  - `OmpAgentMessageSchema`（`omp/rpc-types.ts`）除基础角色外还覆盖 `developer`、`pythonExecution`、`hookMessage`、`branchSummary`、`compactionSummary`、`fileMention`。
  - 后台作业监控（`docs/providers.md` Gotchas、`omp/background-work-extension.ts`）：轮询 `ctx.getAsyncJobSnapshot()` 并经 `ctx.ui.setStatus("paseo:background-work", ...)` 回传；Stop 发送 `/jobs kill <id>`。17.2.0 前无列表，17.2.0–18.8.7 只读无 Stop，18.8.8+ 支持 Stop。
  - `canStopRuntime()` 依赖 `get_state` 返回 `isSettled: true` 且 `hasPendingAsyncWork: false`。
- **分支式 Rewind (`parentSession`)**：
  - 调用 `branch(entryId)` 并非原地编辑，而是写入一个**新的会话文件**，其 header 中 `parentSession` 指向旧文件，旧文件保留不动（`docs/providers.md`）。因此 OMP 选中并打开的文件才是权威源，不能按最新修改时间推断。
- **原生 Paseo 工具注册 (`loadMode: "essential"`)**（`omp/host-tools.ts:34-46`）：
  - `supportsNativePaseoTools: true`，跳过 `/_internal/mcp/agents` 注入。
  - 所有 host 工具定义必须显式设置 **`loadMode: "essential"`**；否则 OMP 会把非内置工具挂载到 `xd://` 命名空间下而非直接可调用工具。
  - 帧类型：`host_tool_call`、`host_tool_cancel`、`host_tool_update`。
- **子代理 (`child_session`)**：OMP 的 task 子代理通过 `child_session` 事件上报，子会话文件路径约定为 `<stripExtension(parentSessionFile)>/<basename(id)>.jsonl`（`omp/history.ts:285`），由 `AgentManager` 导入为子代理记录，运行时仍由 OMP 进程拥有。
- **会话导入**：从 `~/.omp/agent/sessions` 读取；注意导入列表返回文件路径，持久化时须将 resume 后 OMP 返回的 `sessionId` 作为身份、文件路径作为 `nativeHandle`。

### 1.6 ACP 协议族

- **基类 `ACPAgentClient`**（`providers/acp-agent.ts`）：基于 `@agentclientprotocol/sdk` 的 `ClientSideConnection` 与 ndjson 流（`createBoundedNdJsonStream`），处理进程拉起、stdio 传输、`session/new` / `session/load` / `session/resume`、流式输出、权限请求（按序渲染 `optionId`，同 allow 类型的多选问题不被 auto-accept 自动通过）、ACP 终端、配置项与目录探测。
- **Copilot (`providers/copilot-acp-agent.ts`)**：唯一的核心内置 ACP Provider。
  - 命令：`["copilot", "--acp"]`。
  - 模式 ID 为完整 URI：`https://agentclientprotocol.com/protocol/session-modes#agent`、`...#plan`、`...#autopilot`，另有 `allow-all`（映射 config option `allow_all: "on" | "off"`）。
  - 自定义 Agent 暴露为 select config option `{ id: "agent", category: "_agent" }`。
  - `selectInitialModelExplicitly: true`（避免首轮自行换模型）。
  - `transformCopilotToolSnapshot` 从首个更新的标题 `<server>-<tool>` 推断 MCP 身份。
  - 更新机制：`copilot update`，无远端版本检查源（更新逻辑内置于二进制）。
- **Generic ACP (`providers/generic-acp-agent.ts`)**：用于用户 `config.json` 中 `extends: "acp"` 的自定义 Provider。不声明 `installation`。默认 `waitForInitialCommands: true`。支持注入：`clientCapabilityMeta`、`configFeatureOptions`、`extensionCommandsParser`、`catalogModelResolver`。
- **Cursor (`providers/cursor-acp-agent.ts`)**：继承 `GenericACPAgentClient`，`usageProvider: "cursor"`，声明 `clientCapabilityMeta: { parameterizedModelPicker: true }` 和 `configFeatureOptions: [CURSOR_FAST_FEATURE_OPTION]`（`id: "fast"`）。
  - **关键厂商 RPC**：`cursor/list_available_models`（`extMethod`）——避免像探测切换模型那样污染 Cursor CLI 保存的偏好与选择历史；遇到 `-32601` 时提示升级 Cursor CLI。
- **Kimi (`providers/kimi-acp-agent.ts`)**：继承 `GenericACPAgentClient`。因 Kimi 仅暴露当前选中模型的 `thought_level`，其 `catalogModelResolver` 在探针会话中逐个调用 `setSessionConfigOption` 收集全部模型的 thinking options。
- **Kiro (`providers/kiro-acp-agent.ts`)**：继承 `GenericACPAgentClient`。通过非标扩展通知 `_kiro.dev/commands/available` 异步发布 `commands`（去除前导 `/`）与 `prompts`（`serverName` 以 `skill:` 开头则标为 `kind: "skill"`）。
- **Trae (`providers/trae-acp-agent.ts`)**：继承 `GenericACPAgentClient`，仅启用 `waitForInitialCommands: true`（10,000 ms 等待 `available_commands_update`）。

### 1.7 Mock Provider (`providers/mock-load-test-agent.ts`)

- 开发/压测专用直接实现（`MOCK_LOAD_TEST_PROVIDER_ID = "mock"`，另有 `mock-slow-provider.ts`）。
- 宣称全部能力（含 `supportsRewindConversation` / `supportsRewindFiles` / `supportsRewindBoth`），默认模式 `load-test`，内置斜杠命令 `/mock handled-command`（演示 out-of-band 不开启 turn 的命令路径）。
- 预设流模型：`five-minute-stream`（默认，40 ms 间隔，含 `legacy-five-minute-stream` 不可选别名）、`thirty-minute-stream`、`one-minute-stream`、`bursty-stream`（突发流量）、`ten-second-stream`；用于滚动锚点、coalescing、rewind 与权限测试。

---

## 2. `AgentManager` 生命周期车道、`AgentTimeline` 与工具目录

### 2.1 生命周期状态机与串行 Lane

- **状态机**（`docs/agent-lifecycle.md`）：`initializing` → `idle` ⇄ `running` → `error` / `closed`（`closed` 表示持久化可恢复但无活跃运行时进程）。
- **串行车道**（`packages/server/src/server/agent/agent-manager.ts`）：
  - **`enqueueLifecycleMutation(agentId, ...)`**（`5768`）：每 agent 唯一的串行队列，覆盖 `open`、`reopen`、`close`、`archive`、`native restore`、`setMode`、`setModel`、`setThinkingOption`、`applyOptions`。任意 Provider 配置变更在运行中不会并发重叠，Provider 实现自身**不需要**加锁或队列。
  - **`replaceRunInForegroundLane`**（`6652, 6833, 6842`）：按到达顺序串行化前景替换，等待 provider turn start 时释放车道以便 Stop 介入。
- **消息队列与 Active-Turn 行为**（`docs/agent-lifecycle.md`）：
  - 持久化在 `$PASEO_HOME/paseo.db`（最多 100 条/agent，先落盘再回执）。
  - 3 种行为：`queue`（等待 turn 结束，agent 消息有 2 s 静默合批窗口、上限 10 s；人类消息直接发）、`steer`（agent 发送与 finish 通知默认，合并早先 agent-queued 消息但不动人类队列）、`interrupt`（非 agent 默认）。
  - 人类直发 `steer`/`interrupt` **不**清扫队列；`Stop` 会 hold 队列但不丢弃消息。
  - 恢复机制：开启 `agents.resumeOnStartup` 时仅恢复 `running` 状态 agent（并发度 4，单 agent 30 s 让位），默认关闭。
  - 空闲运行时回收（`idle-runtime-cleanup/`）：`idle`/`error` 无挂起工作且无 `canStopRuntime()` 否决时，**1 小时**后释放进程，保留持久化记录和 timeline。

### 2.2 `ToolPolicy` (`packages/server/src/server/agent/tool-policy.ts`)

- 在权限/问题请求到达 `AgentManager` 时集中拦截回答，被策略自动回答的请求**不**向客户端广播。
- 匹配规则（`refersTo`）：`kind: "tool"` 仅匹配 `!request.mcp && request.name === ref.name`；`kind: "mcp"` 严格匹配 `server` + `tool`。
- 拒绝消息绝不为空（默认 `DEFAULT_DENY_MESSAGE`），避免 OpenCode v2 在无消息拒绝时中止 turn。
- `inheritToolPolicy`：父 agent 为 `unmatched: "deny"` 时，子代理继承 `unmatched: "deny"`（及 `denyMessage`），但**不**继承 `preapproved` 授权。

### 2.3 `AgentTimeline` 引擎与 Fork 裁剪

- **Owned History & Epoch**（`timeline/`、`docs/timeline-sync.md`）：
  - SQLite 后端持久化（内部辅助 agent 用 memory backend），每 agent 单一有序只追加序列，`epoch` 在创建时生成且跨重启稳定。
  - 子代理历史以同一 agent 下的 child scope 存储。
- **体积截断预算**（`packages/server/src/server/agent/agent-timeline-content.ts:10-11`）：
  - **`TOOL_CALL_BUDGET = 64 * 1024`（64 KiB）**，**`ITEM_BUDGET = 256 * 1024`（256 KiB）**；插件卡片 `data` 上限 **`PLUGIN_TIMELINE_DATA_MAX_BYTES = 64 * 1024`**。
  - 保留 `<= 1 KiB` 的短字符串（保证 ID/路径完整），最大深度 `MAX_DEPTH = 64`，超长文本截断为 `…[truncated <size>]`，超长 `data:` URL 被整体替换，数组裁剪尾部且不插哨兵元素，幂等。
  - > **⚠️ 文档与源码不一致**：`docs/timeline-sync.md` 声称 *"The budget does not bound wide objects or multi-byte text."*，但源码 `agent-timeline-content.ts:8-12, 52-120` 明确按**真实序列化 JSON UTF-8 字节数**（含多字节字符、surrogate pair、JSON 转义控制字符、对象键名与数组）执行预算限制！Rust 重写请以源码为准。
- **Rewind Retirements**：
  - 追加式 `{ seq, retireFromSeq }` 退休记录，同一 epoch 内将锚点落在 `[retireFromSeq, seq)` 的活跃行与关联子代理退休（不物理删行）。
  - 旧客户端无 `timeline_rewind_operations` 能力时，由 session 层派生新 wire epoch 触发破坏性替换。
- **Fork 裁剪 `selectForkContextRows`**（`packages/server/src/server/agent/activity-curator.ts:264-320`）：
  - 校验 `cursor.epoch === timelineEpoch` 并定位 `seqEnd === cursor.seq`（或按 `boundaryMessageId` 回退）。
  - 过滤规则：丢弃 plugin 卡片；`row.seqEnd <= boundarySeq` 完整保留；跨过 checkpoint 的工具调用（`row.seqStart <= boundarySeq && row.seqEnd > boundarySeq`）克隆并重置为 `{ status: "running", error: null }`（因为投影仅保留最新状态）。
  - 拼装 `<chat-history-summary>` 包裹，超预算时从最新往前填充并保留截断标记。

### 2.4 共享工具目录 vs `/_internal/mcp/agents` 与 Orchestration Skills

- **共享工具目录**（`packages/server/src/server/agent/tools/paseo-tools.ts`、`tool-metadata.ts`）：
  - 按 `agents.providers.<provider>.paseoTools` 在目录注册时按调用方过滤，**MCP 只是 fallback 适配器**（`mcp-server.ts` 包装同一份 `PaseoToolCatalog`）。
  - 若 Provider 声明 `supportsNativePaseoTools: true`（如 OMP），`AgentManager` 跳过 `/_internal/mcp/agents` 注入且不签发 per-agent MCP token；否则注入 HTTP MCP endpoint。`internal: true` 会话或用户自配 `mcpServers.paseo` 跳过原生工具。
  - 工具分组（`tool-metadata.ts`）：
    - `voice`：`speak`
    - `browser`：`browser_list_hosts`、`browser_list_tabs`、`browser_new_tab`、`browser_snapshot`、`browser_click`、`browser_fill`、`browser_wait`、`browser_type`、`browser_keypress`、`browser_navigate`、`browser_back`、`browser_forward`、`browser_reload`、`browser_screenshot`、`browser_upload`、`browser_hover`、`browser_select`、`browser_drag`、`browser_logs`、`browser_evaluate`、`browser_scroll`、`browser_resize`、`browser_close_tab`
    - `orchestration`：`list_hosts`、`create_workspace`/`list_workspaces`/`inspect_workspace`/`archive_workspace`/`rename_workspace`/`update_workspace`、`create_agent`/`send_agent_prompt`/`subscribe_agent`/`unsubscribe_agent`/`get_agent_status`/`get_agent_activity`/`list_agents`/`cancel_agent`/`archive_agent`/`kill_agent`/`update_agent`/`set_agent_mode`、`list_pending_permissions`/`respond_to_permission`、`list_providers`/`list_models`/`list_profiles`/`inspect_provider`、`list_workspace_scripts`/`start_workspace_script`/`stop_workspace_script`、`list_terminals`/`create_terminal`/`kill_terminal`/`capture_terminal`/`send_terminal_keys`
    - `schedules`：`create_schedule`/`create_heartbeat`/`delete_heartbeat`/`list_schedules`/`inspect_schedule`/`pause_schedule`/`resume_schedule`/`delete_schedule`/`update_schedule`/`schedule_logs`/`run_schedule_once`
    - `changeRequests`：PR/MR 监听与查询工具。
- **Orchestration Skills**（`paseo/skills/`）：
  - `paseo-handoff/SKILL.md`：零上下文交接任务给新 agent（支持 `--profile` 与 worktree 隔离）。
  - `paseo-advisor/SKILL.md`：拉起单个独立顾问 agent 提供第二意见（优先不同 provider 家族）。
  - `paseo-committee/SKILL.md`：并行拉起两个不同 provider 家族的高推理 agent 做根因分析与规划（硬约束：禁止修改文件）。
  - 另有 `paseo/`、`paseo-help/`、`paseo-plugin/`。

### 2.5 `ProviderSnapshotManager` 与 CLI 安装/更新

- **缓存键与二进制指纹**（`provider-snapshot-manager.ts`、`docs/providers.md`）：
  - `getCatalogCacheKey(options)` 决定存储等价性（不含 `force`），探测仍按真实 `{ scope: "global" | "workspace", cwd, force }` 执行。
  - `getCatalogBinaryFingerprint(options)` 仅允许 `stat` 文件（禁止起进程）；daemon 读缓存时比对指纹，变化则重新探测（失败也记录指纹避免反复重试）。
  - 单 provider 并发探测上限 4；默认刷新总超时 `DEFAULT_REFRESH_TIMEOUT_MS = 120_000`（可经 `agents.catalogRefreshTimeoutMs` 或 `PASEO_PROVIDER_REFRESH_TIMEOUT_MS` 覆盖）。
  - 探测结果通过 `ProviderCatalog.onPublished` 原子提交，避免迟到/被拒探测覆盖新目录。
- **30 分钟错峰刷新**（`provider-refresh-schedule.ts`）：
  - `PROVIDER_BACKGROUND_REFRESH_INTERVAL_MS = 30 * 60_000`；单定时器以 `interval / enabledProviders.size` 间隔 tick，每次最多刷新距今最久的一个 provider，且传 `force: false`（避免 OpenCode 轮换共享 server）。
  - 未变更结果保持原 `fetchedAt`；`incomplete` 或非 ready 结果不会覆盖已发布的 ready 目录。
  - > **⚠️ 文档与源码补充差异**：`packages/plugin/src/server/provider.ts` 已新增 `catalogRefresh?: "background" | "on_demand"`（ACP provider 默认 `"on_demand"`，跳过后台定时器并跨重启落盘缓存；direct provider 默认 `"background"`），而 `docs/providers.md` 仅描述了 30 分钟全局轮询。
- **Hash 引用快照（Wire 协议）**：
  - 支持 `provider_snapshot_references` 能力的客户端携带 `knownHashes`，daemon 返回目录→`contentHash` 映射（不包含 `fetchedAt`）及独立 `fetchedAt`；内容未变则只传 hash 不重传模型体；旧客户端仍收完整内联响应。
- **CLI Installation / Update**（`provider-installation/provider-installations.ts`）：
  - `inspect`：超时 `20_000` ms，缓存 `30_000` ms；版本字符串视为不透明展示文本。
  - `checkForUpdates`：超时 `25_000` ms（刻意低于插件 RPC 的 30 s 超时），成功结果缓存 **`60 * 60_000`（1 小时）**（依赖 `inspect` 返回的版本未变）。
  - `update`：无超时、流式输出上限 **`64 * 1024`（64 KiB）**，仅在 daemon 停止时 abort；每 provider 同时只允许一个 running update。

---

## 3. 21 个内置插件全量清单 (`paseo/plugins/`)

`paseo/packages/server/src/server/plugins/builtin/index.ts` 中 `builtinPlugins` 恰好列出全部 **21 个内置插件**（分类：**7 Provider**、**11 Usage Source**、**2 Tunnel**、**1 Worktree Hook**）。**注**：全部 21 个内置插件均**无 client 入口**（`client = false`），除 3 个非 provider/usage 插件（`cloudflared-tunnel`、`tailscale-funnel`、`worktree-include`）外其余 18 个均含 `icon.svg`。

| # | 插件目录 ID | 类别 | `paseo` 版本要求 | `requiresConfiguration` | 传输协议 / 数据源端点 / 凭据来源 | `icon.svg` | `client` 入口 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | `antigravity-provider` | Provider (+Usage) | `>=0.16.2` | 否 | ACP over `agy acp`（要求 CLI `>=1.5.1`）；Usage 执行 `agy -p /usage --output-format json`（仅 Google 登录有配额，API Key 无配额） | 是 | 否 |
| 2 | `fx-provider` | Provider | `>=0.11.0` | **是** | ACP over `fx acp`（Vercel Labs agent，含 `fileToolTransformer`） | 是 | 否 |
| 3 | `goose-provider` | Provider | `>=0.17.0` | **是** | ACP over `goose acp`（`getCatalogCacheKey` 纳入 `gooseConfigFingerprint`） | 是 | 否 |
| 4 | `hermes-provider` | Provider | `>=0.17.3` | **是** | ACP over `hermes acp`（含 `terminalCommand`、`legacyModes` 转换及 `full-access` 映射至原生 `ask`） | 是 | 否 |
| 5 | `hoplite-provider` | Provider | `>=0.11.0` | **是** | ACP over `hoplite acp`（`workspaceOnlyCatalog: true`，含 `runPhaseTransformer` 与 `installation`） | 是 | 否 |
| 6 | `mistral-vibe-provider` | Provider (+Usage) | `>=0.22.0-beta.1` | 否 | ACP over `vibe-acp`；Usage 调 `https://api.mistral.ai/v1/billing/budget` 与 `/v1/users/me/workspaces`（拦截重定向防 Bearer 泄露） | 是 | 否 |
| 7 | `muse-provider` | Provider (+Usage) | `>=0.11.0` | 否 | **MSP** over `muse serve`（每会话一进程，要求 `>=1.3.0`，`launchWrap: true`）；Usage 调 MSP `usage/read`（或复用活跃会话读数），凭据来自 `muse login` / `META_API_KEY` | 是 | 否 |
| 8 | `claude-usage-source` | Usage Source | `>=0.9.2` | — | `https://api.anthropic.com/api/oauth/<path>`（非公开 OAuth 端点，429 指数退避按登录 locator 计）；凭据：macOS Keychain `Claude Code-credentials` / `~/.pi/agent/auth.json`（受 `PI_CODING_AGENT_DIR` 覆盖）等 | 是 | 否 |
| 9 | `codex-usage-source` | Usage Source | `>=0.11.0` | — | `https://chatgpt.com/backend-api/wham/usage`；凭据：`auth.json` / OS keyring（`keyring-login.ts`）/ OpenCode v1 `auth.json` 与 v2 SQLite `opencode.db` / Pi `auth.json` | 是 | 否 |
| 10 | `copilot-usage-source` | Usage Source | `>=0.9.2` | — | `https://api.github.com/copilot_internal/user`；凭据：`COPILOT_TOKEN` / `GITHUB_TOKEN` / `GITHUB_PAT` / `%APPDATA%\GitHub CLI\hosts.yml` / `~/.config/gh/hosts.yml`（及 OpenCode `github-copilot*`） | 是 | 否 |
| 11 | `cursor-usage-source` | Usage Source | `>=0.9.2` | — | `https://api2.cursor.sh/aiserver.v1.DashboardService/GetCurrentPeriodUsage`；凭据：Cursor 桌面端 `state.vscdb`（`node:sqlite` 读 `cursorAuth/accessToken`，若为 `cursor-safe-storage:v1:` 加密则无法解密）或 `cursor-agent` Keychain `cursor-access-token`（account `cursor-user`）/ `auth.json` | 是 | 否 |
| 12 | `grok-usage-source` | Usage Source | `>=0.9.2` | — | `https://cli-chat-proxy.grok.com/v1/billing?format=credits`；凭据：`~/.grok/auth.json`（顶层 `access_token` 或 `https://auth.x.ai::*` 嵌套 `key`） | 是 | 否 |
| 13 | `kimi-usage-source` | Usage Source | `>=0.9.2` | — | `https://api.kimi.com/coding/v1`（`auth.kimi.com`）与 `https://api.kimi.ai/coding/v1`（`auth.kimi.ai`）；凭据：Kimi CLI 槽位 `kimi-code.json`（`access_token`/`refresh_token`） | 是 | 否 |
| 14 | `minimax-usage-source` | Usage Source | `>=0.9.2` | — | `https://api.minimax.io/v1/token_plan/remains`（国际）与 `https://api.minimaxi.com/v1/token_plan/remains`（CN）；凭据：`MINIMAX_API_KEY`（+ `MINIMAX_BASE_URL`）或 `~/.mmx/config.json`（含 `oauth`） | 是 | 否 |
| 15 | `omp-usage-source` | Usage Source | `>=0.11.0` | — | 子进程执行 `omp usage --json`（超时 10 s，stdout 上限 4 MiB，stderr 上限 256 KiB） | 是 | 否 |
| 16 | `opencode-go-usage-source` | Usage Source | `>=0.9.2` | — | `https://opencode.ai/console/api/go/status` 与 `https://opencode.ai/zen/go/v1/usage`；凭据：`${XDG_DATA_HOME:-~/.local/share}/opencode/auth.json`（`opencode-go` key）及 Console 登录态 | 是 | 否 |
| 17 | `openrouter-host-usage-source` | Usage Source | `>=0.11.0` | — | `https://openrouter.ai/api/v1/key` 与 `/credits`；凭据：环境变量 `OPENROUTER_API_KEY` / `OPENROUTER_MANAGEMENT_KEY`（注意 ID 为 `openrouter-host` 以避让 marketplace 的 `openrouter`） | 是 | 否 |
| 18 | `zai-usage-source` | Usage Source | `>=0.9.2` | — | `https://api.z.ai/api/biz/subscription/list`；凭据：`Z_AI_API_KEY` / `ZAI_API_KEY` / `GLM_API_KEY` 或 `glm-acp-agent/credentials.json`（`z_ai_api_key`） | 是 | 否 |
| 19 | `cloudflared-tunnel` | Tunnel | `>=0.17.6` | — | `cloudflared tunnel --no-autoupdate --url http://<host>:<port>`（仅 quick tunnel；正则排除 `api.trycloudflare.com` 错误回显）；支持插件设置 `binaryPath` | 否 | 否 |
| 20 | `tailscale-funnel` | Tunnel | `>=0.17.6` | — | 前台运行 `tailscale funnel --https=<port> http://<host>:<port>`（**禁止 `--bg`** 防止崩溃后公网残留）；经 `tailscale status --json` 与 `funnel status --json` 在 `[443, 8443, 10000]` 中加锁分配空闲端口 | 否 | 否 |
| 21 | `worktree-include` | Worktree Hook | `>=0.14.0-beta.1` | — | `server.addHook("worktree.create.after", ...)`；忽略 `worktree.untrusted`；复制 `.worktreeinclude` 匹配且在源与目标均 gitignored+untracked 的文件（禁 `core.fsmonitor`、拒目标 symlink、优先 `COPYFILE_FICLONE` CoW） | 否 | 否 |

### 关键内置插件补充细节

- **`muse-provider`（MSP 协议）**（`plugins/muse-provider/server/{provider,connection,options,wire,usage}.ts`）：
  - 启动参数：`muse serve --sandbox-network <proxy-only|restricted|enabled> [--disable-sandbox] [--trust-workspace]`。
  - JSON-RPC 2.0 握手：`initialize` 声明 `clientInfo: { name: "paseo", version: "1" }`、`requestedCapabilities: ["sessionMcp", "sessionListStream"]`，校验 schema fingerprint `sha256:e0e163db6ccf00dbe68402ce55d6319b3edc33c421f31e9583b587b2de8a118f`（不匹配写 stderr 警告），随后发 `initialized` 通知。
  - 声明能力：`prompt.message`、`prompt.command`、`prompt.image`、`prompt.steer`、`session.configure`、`session.launch_wrap`、`session.persistence`、`permission`、`session.list`。
  - 使用 UUIDv7 生成 `commandId`；支持多阶段审批（`subject.stages[]` + `currentRequirementId`）与子代理事件投影（`subagentOrigin` + `childSessionId`）。
  - `account/read` 检查 `state === "loggedOut"`；更新检测读取 Muse 渠道发布信息（`updates.ts`）；Usage 按 `XDG_CONFIG_HOME/muse` hash 分组（MSP 1.4.1 无稳定 account ID）。
- **`antigravity-provider`**：兼容旧版 `stream-json` 会话（`COMPAT(antigravityStreamJson)`）：旧 `conversationId` 迁移与 `<model>-<effort>` 拆分；将 `end_turn` 里的特定错误文本转成 Turn 失败（`parseTurnError`）；`plan` 标记为 `"safe"`（会询问确认），`auto` 标记为 `"dangerous"` 但 `isUnattended: false`。
- **`mistral-vibe-provider`**：从 `model.metadata.thinking_levels` 生成 thinking options；将所有事件中的原始 `-32000` 经 `mapVibeProviderError` 映射为友好错误；`usage.ts` 通过单一 `authenticatedGet` 边界校验 header 可发送字符并禁用重定向。
- **`fx-provider` / `goose-provider` / `hermes-provider` / `hoplite-provider`**：均为 `requiresConfiguration: true` 的目录 opt-in ACP 插件（不在 `agents.providers` 中声明则不进入探测）；其中 `hoplite` 设置 `workspaceOnlyCatalog: true` 且提供 `installation` 声明。
- **`cloudflared-tunnel` / `tailscale-funnel`**：均为 `shell: false` 启动（避免 Windows 下 `cmd.exe` 本地化错误信息掩盖 `ENOENT`），终止时先 `SIGTERM` 并在 2,000 ms 后 `SIGKILL`。
- **`worktree-include`**：使用 `git -c core.fsmonitor=false -c safe.bareRepository=explicit check-ignore --stdin -z`（每路径加 `./` 前缀避免 pathspec magic 注入），且对目标父目录及叶子节点执行严格的 symlink 拒绝策略。

---

## 4. `@getpaseo/plugin` 全量扩展点清单（1:1 能力对齐参考）

SDK 源码位于 `paseo/packages/plugin/src/`，严格划分 3 个运行时边界：`@getpaseo/plugin`（纯共享）、`@getpaseo/plugin/server*`（Node 子进程 / 内置同进程）、`@getpaseo/plugin/client*`（App 端）。

### 4.1 服务端扩展能力 (`@getpaseo/plugin/server`)

入口签名为 `export default function contribute(server: PluginServerContext): PluginCleanup | Promise<PluginCleanup>`。

| 能力域 | API / 类型 | 关键契约与限制 |
| --- | --- | --- |
| **上下文属性** | `server.host`、`server.dataDir`、`server.paseo` | `dataDir` 为 `<PASEO_HOME>/plugin-data/<pluginId>`（reload/disable/remove 均保留）；`server.paseo` 为 `plugin:<id>` 服务账号句柄 |
| **RPC 与 Binary Subscription** | `server.handle(rpcContract \| subContract, handler)` | `Input`/`Output`/`Event` 均用 Zod 双端校验；**字节规则**：仅顶层 `Uint8Array` 允许作为二进制帧传输（WebSocket opcode `0x20`–`0x2f` 零拷贝透传），嵌套 `Uint8Array` 抛校验错误；每个订阅者独占 handler 调用，无 fan-out；handler 可读 `context.paseo`（按调用账号鉴权）、`context.account`、`context.origin` |
| **插件设置** | `server.registerSettings(def)` | 返回 `{ read(), subscribe(listener) }`，状态 `ready`（含 `revision`、`values`）/ `invalid` |
| **生命周期 Hooks（27 个）** | `server.addHook(name, handler)` | **等待型 `before`（请求/检查）**：`workspace.create.before`、`workspace.archive.before`（返回 warnings）、`worktree.create.before`、`agent.create.before`、`agent.open.before`（可贡献 `env`/`tools`/`mcpServers`/`appendSystemPrompt`/`wrap`）、`agent.permission.before`、`agent.message.before`、`terminal.create.before`、`command.run.before`、`access.admit.before`、`access.policy.before`、`access.invitation.before`；<br>**等待型 `after`**：`worktree.create.after`；<br>**非等待型事件 `after`/`before`**：`workspace.create.after`、`workspace.archive.after`、`agent.create.after`、`agent.close.after`、`agent.archive.after`、`agent.turn.before`、`agent.turn.after`、`agent.permission.after`、`access.admit.after`、`access.session.close.after`、`access.account.change.after`、`access.invitation.change.after`、`access.policy.change.after`、`access.denied.after`。<br>*兼容旧 API `on`/`before` 计划于 2027-04-30 移除。* |
| **Launch Wrap** | `wrap: [absExe, ...args]` | 仅允许在 `agent.open.before`、`terminal.create.before`、`command.run.before` 返回；**单次 open 只允许一个 wrap**（后续 hook 可省略或同值，异值失败）；Provider 需声明 `launchWrap: true` 与连接能力 `session.launch_wrap`，否则以 `launch_wrap_unsupported` fail closed |
| **Worktree Managers** | `server.registerWorktreeManager({ create, remove?, restore? })` | 120 s 超时；运行于 `worktree.create.before` 与 `worktree.create.after` 之间；标记 `worktreeManagerPluginId`；`remove`/`restore` 拒绝时回退内置 Git |
| **Tunnel Providers** | `server.registerTunnelProvider({ id, label, status, open })` | 报告 `connecting` / `ready`（含 `stability: "ephemeral" | ...`），`signal` 中止时须回收进程 |
| **Authentication Sources** | `server.registerAuthenticationSource(source)` + `server.authentication` | 管理多凭据类型与登录流，返回 `{ changed() }` 通知刷新 |
| **Access Authenticators** | `server.registerAccessAuthenticator(auth)` | 自定义 daemon 连接鉴权器（搭配 `access.*` hooks） |
| **Usage Sources** | `server.registerUsageSource(source)` | 声明 `discover(scope)` 与 `fetch(input)`；仅在 host 开启 Check usage 时触发；绝不运行生命周期 hooks |
| **Agent Providers** | `server.registerProvider(reg)`（及 `/server/acp` 的 `runAcpProvider`） | 支持协议版本 `1`；全量能力常量 `PROVIDER_CAPABILITIES`（21 项）：`prompt.message`、`prompt.command`、`prompt.image`、`prompt.output_schema`、`prompt.steer`、`session.can_stop_runtime`、`session.archive`、`session.configure`、`session.launch_wrap`、`session.list`、`session.metrics`、`session.persistence`、`session.revert.{both,conversation,files}`、`session.subsession`、`session.unarchive`、`permission`、`permission.tool_policy`、`request.cancel`、`timeline.plugin`；支持 `catalogRefresh: "background" | "on_demand"`、`requiresConfiguration`、`instance`（多实例 hooks）、`installation`、`getCatalogCacheKey` |
| **Notifications** | `server.notifications.send(input)` | 限制：`title <= 160` chars、`body <= 500` chars、`key <= 128` chars、`open`/`data <= 1,024` UTF-8 bytes；60 s key 去重；令牌桶限流（单作用域 burst 10 / 6 s refill 1；插件总上限 burst 60 / 1 s refill 1） |
| **进程工具与 Agent 工具定义** | `spawnProcess` / `execCommand` / `terminateProcess`、`defineAgentTool` | 共享跨平台 Windows launcher 逻辑；可执行工具体留在插件进程，仅元数据跨 IPC |
| **`paseo` API (`PaseoApi`)** | `server.paseo` / `context.paseo` | 与客户端 `usePaseo()` 共享同一接口面：projects、workspaces、agents、terminals、providers、daemon config（不含连接生命周期） |

### 4.2 客户端扩展点与 UI 贡献槽位 (`@getpaseo/plugin/client` & `/client/ui`)

入口签名为 `export default function contribute(client: PluginClientContext): PluginCleanup`。

| 分类 | API | 说明 |
| --- | --- | --- |
| **屏幕与设置页** | `addScreen`、`addSettingsScreen`（兼容别名 `addSurface`） | 屏幕 params 通过 URL query `param.*` 传递；`title` 可为静态或 `(params) => Text` |
| **侧边栏槽位** | `addSidebarView`、`addSidebarHeaderItem`、`addSidebarFooterIcon`、`addSidebarFooterItem`、`addWorkspaceRowBadgeItem`（兼容别名 `addSidebarItem`） | 另提供 `client.sidebarView` 控制器（`isActive`/`select`/`selectDefault`/`toggle`/`subscribe`）；UI 组件 `SidebarRow`、`SidebarFooterIcon`、`SidebarSeparator`、`WorkspaceRowBadge` |
| **工作区 / Explorer / 文件面板** | `addWorkspacePanel`、`addAgentPanel`、`addFilePanel` | `locations?: ("workspace" \| "explorer")[]`（默认仅 `"workspace"`）；支持 `params` Zod schema、`identity(params)` 标签去重键、`minWidth`；组件接收 `tab` 句柄（持久 `tab.state`/`setState`、`setModified`、`setTitle`）及 `revision`；`addFilePanel` 按扩展名/文件名接管文件视图 |
| **会话底栏 / 按钮 / 胶囊** | `addHeaderButton`、`addComposerPill`、`addComposerPillItem`、`addComposerItem`、`addNewWorkspaceItem`、`addChatFooterItem` | `ComposerPill` 支持锚定 popover / 移动端 bottom sheet；`addComposerItem` 通过 `useComposer()` 操控提示词/附件/model/mode/thinking/options/metadata；`addNewWorkspaceItem` 通过 `useNewWorkspace()` 操控 isolation/baseRef/branch/metadata |
| **嵌入组件（`@getpaseo/plugin/client/ui`）** | `AgentChat`、`Markdown`、`StreamedText`、`HtmlFrame`、`DocumentFrame`、`Icon`、`ProviderIcon`、`ProjectIcon`、`Modal`、`useToast`、`Shortcut`、`ScrollView`、`FlatList`、`TextInput`、`Settings*`、`ExternalLink`、`Toggle`/`Select`/`Action`/`Combobox` | `AgentChat` 嵌入真实会话链（`composer?: false \| { controls?: "all" \| "none", placeholder? }`），通过 `useViewedAgent` 共享单一订阅；`HtmlFrame` 提供严格 CSP 沙盒（`resourceDomains`/`connectDomains`）与 `postMessage` |
| **Command Center / Actions / 快捷键** | `addAction`、`addKeybinding`、`addCommandCenterItem` | 支持 `global` / `workspace` / `agent` 上下文；支持 `useActionScope`、`useActionHandler` 与用户可改键位 |
| **斜杠命令 & Markdown 匹配器** | `addSlashCommand`、`addMarkdownMatcher` | Client slash command 限 `workspace`/`agent`；Markdown matcher 接收受限可移植 `RegExp` 使匹配文本可点击 |
| **附件源** | `addAttachmentSource`（配 `defineAttachmentSource`） | 必须使用可序列化的 `PluginSerializableIcon`（禁止组件，需随草稿持久化）；返回 `{ items: PluginAttachmentItem[] }` |
| **Timeline 扩展** | `addTimelineTransformer`、`addTimelineRenderer` | Transformer 按 `itemType` 变换；Renderer 按 `kind`（符合插件 ID 规范）+ `version` + Zod `schema` 渲染 `type: "plugin"` 卡片（数据上限 64 KiB） |
| **代码块渲染器** | `addCodeBlockRenderer` | 按 `languages`（大小写不敏感）接管 fenced code block（含 `phase: "streaming" \| "complete"`，返回 `null`/`undefined` 回退） |
| **主题与国际化** | `addTheme`、`client.i18n`、`defineTranslations`、`useTranslation` | 主题含 `appearance: "light" \| "dark"` 与色板；翻译随连接客户端语言切换，不经 RPC 传 locale |
| **通知、音频、布局、多宿主 & 状态** | `onNotificationOpen`、`playAudio`、`workspaceLayout(id)`、`useWorkspaceLayout`、`subscribe`、`useRpc`、`useSubscription`、`useSettings`、`useTabState`、`useHosts`、`getPaseoClient`、`openExternalUrl`、`usePaseo`、`useAgent(s)`、`useWorkspace(s)`、`useProject(s)`、`useTerminal(s)`、`useFileText/Bytes/Url` | Snapshot DTO 均为深度只读且运行时 `freeze`；选择器 hook 采用 shallow equality |

---

## 5. 文档与源码不一致处及纯 Rust 重写边界陷阱汇总

### 文档与源码不一致处
1. **`AgentTimeline` 截断预算**：`docs/timeline-sync.md` 称 *"The budget does not bound wide objects or multi-byte text"*，但 `packages/server/src/server/agent/agent-timeline-content.ts` 实际按**真实 JSON UTF-8 字节**（含多字节、转义、键名、数组）执行 64 KiB / 256 KiB 限制。
2. **Provider 目录后台刷新策略**：`docs/providers.md` 只描述了全局 30 分钟错峰定时器；`packages/plugin/src/server/provider.ts` 源码支持 `catalogRefresh: "background" | "on_demand"`（ACP 默认 `"on_demand"` 跳过定时器并跨重启缓存）。
3. **新增 Provider 指南自相矛盾**：`docs/providers.md` 开头明确要求新 Provider 走 `plugins/<id>/` 插件机制，但后文 ACP/Direct Checklist 仍保留了修改核心 `provider-manifest.ts` / `provider-registry.ts` / `provider-icons.ts` 的旧步骤，且 `allProviders` 示例遗漏了 `omp`。
4. **Codex `thread/rollback` 演进**：`docs/providers.md` 与能力旗标仍体现 rollback 语义，而 `codex-app-server-agent.ts:254` 注释明确指出 Codex 0.156.0 已移除 `thread/rollback`。

### 纯 Rust（NSH）重写关键边界陷阱
1. **Claude Code 去 SDK 化**：Paseo 的 Claude 适配依赖 `@anthropic-ai/claude-agent-sdk` 封装，Lyrel 若纯 Rust 重写需直接实现 CLI `stream-json` 与 control request/response（含 `initialize` 模型发现与 OAuth refresh 60 s 退出宽限期、Windows `shell: false` 保护 `--mcp-config` JSON、`CLAUDE_AGENT_SDK_VERSION` 标题触发标记、`perTaskStopAffordance: true` 与撤回未读 steer）。
2. **Codex 大帧与 Rollout 时机**：单行 JSON-RPC 必须支持至少 128 MiB 缓冲（不能用常规 1–4 MiB line reader）；未发生首轮 turn 的线程绝不能暴露持久化 handle；0.156.0+ 需关注 `thread/fork` 替代 `thread/rollback`。
3. **OpenCode v2 严禁 `session.wait` 与单会话 `mcp.add`**：必须靠 SSE 执行事件 + `session.get` + 倒序日志对账；MCP 只能走 daemon 托管连接 + 插件桥接注入 + `permission.assert`（2.0.29+）；取消必须是会话级 `stopping` gate。
4. **Pi / OMP 细节**：Pi 纯文本模型必须先落盘图片再传路径文本，避免污染 JSONL；OMP 的 `host_tool` 注册必须带 `loadMode: "essential"`，且 rewind 产生 `parentSession` 新文件链，不能按 mtime 猜最新文件；OMP 共享用户级 daemon，正常关闭绝不能 tree-kill。
5. **插件与隧道进程卫生**：`tailscale-funnel` 严禁 `--bg`；所有长期 helper 进程必须在 spawn 后立刻写入 managed-process ledger（含平台进程身份），启动时仅凭账本对账清理，绝不做泛化进程名扫杀。
6. **Binary Subscription 与字节边界**：`@getpaseo/plugin` 强制“仅顶层 `Uint8Array` 走零拷贝二进制帧”，在 Lyrel 原生 Rust 插件契约设计中应保持相同约束，防止大二进制被 JSON 序列化放大或阻塞事件循环。
