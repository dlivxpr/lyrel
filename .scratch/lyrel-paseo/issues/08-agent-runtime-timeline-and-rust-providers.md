# Agent 会话生命周期、Timeline 引擎与全量无 Node.js Provider 适配器架构

Type: grilling
Status: resolved
Blocked by: 02, 06

## Question

如何在纯 Rust **Daemon** 中实现 `AgentManager` 串行生命周期、`AgentTimeline` SQLite/内存双后端、共享 Lyrel 工具目录与编排技能，并以**零 Node.js 依赖**直接驱动所有内置 **Providers**（含 Claude Code、Codex、OpenCode v1/v2、Pi、OMP、Muse 与 ACP 协议族）？

### 职责边界与参考基线

- **接管模块**：`paseo/packages/server/src/server/agent/**`（`agent-manager.ts`、`agent-sdk-types.ts`、`tool-policy.ts`、`timeline/`、`tools/`、`mcp-server.ts`、`provider-installation/`、`provider-registry.ts`、`providers/**`）、`paseo/packages/server/src/server/orchestration-skills/`、`paseo/plugins/{antigravity-provider,fx-provider,goose-provider,hermes-provider,hoplite-provider,mistral-vibe-provider,muse-provider}/`，以及 `paseo/docs/{agent-lifecycle.md,timeline-sync.md,providers.md,custom-providers.md}`。
- **前置依赖**：[全量 Agent Providers 传输协议与 21 个内置插件机制调研](./02-research-provider-transports-and-builtin-plugins.md)、[Rust Daemon 核心运行时、$LYREL_HOME SQLite 存储、权限模型与监督进程生命周期](./06-rust-daemon-core-storage-and-auth.md)。

### 本单待决定的核心架构/设计问题

1. **核心 trait 边界与串行生命周期车道**：定义 Rust `ProviderClient` / `AgentSession` trait，覆盖 `initializing → idle ⇄ running → error → closed` 状态机、`AgentManager` 每会话串行 lane（`open`/`reopen`/`applyOptions`/`setModel`/`setThinkingOption`/`setMode`/`close`/`archive` 绝不并发交叉）、`openOptionsPatch` 与旧字段（如 `fast_mode` → `service_tier`）归一转换，以及 `Background agent` 固定可见性与 `Subagent` `child_session` 归属。
2. **`AgentTimeline` 引擎与一致性不变量**：设计 `AgentTimelineBackend` trait（SQLite 持久化后端 + 内部/测试内存后端），固化 epoch 身份、单条 64 KiB (tool call) / 256 KiB (其他) 幂等截断、append-only 追加、Rewind 逻辑退役与重启后 `unknown` 结算、完整轮次（`wholeTurns` soft target 40）、`selectForkContextRows`（完成态 vs 运行中 mid-run **Fork**）及 `clientMessageId` 前台回显对齐规则。
3. **纯 Rust Provider 适配器矩阵（零 Node.js）**：逐一锁定通信与历史恢复方案（遵守 [ADR-0003](../../../docs/adr/0003-direct-rust-provider-transports-without-nodejs.md) 与 [ADR-0004](../../../docs/adr/0004-rust-builtins-and-lyrel-native-plugin-contract.md)）：
   - **Claude Code**：直接驱动 `claude` CLI `stream-json` stdio 控制协议（初始化 `model-discovery`、权限/问答回调、active-turn **Steer**、仅主回合运行中 `interrupt` + `perTaskStopAffordance`、`~/.claude/projects/` JSONL 导入）；
   - **Codex**：`codex app-server` 通信、`service_tier`/`plan_mode` 在线应用、`turn/steer`、compaction 收尾与 rollout JSONL 导入；
   - **OpenCode v1 & v2**：版本探测、复用外部服务 vs 受管 helper、`plugin.list` 预热、loopback 工具桥与 `session-mcp` / `permission.assert`（明确在无 Node.js 约束下 OpenCode 插件桥接的纯脚本/HTTP 形态）；
   - **Pi & OMP**：共享 JSONL 子进程传输，Pi 扩展适配器注册表、MCP 探测、图片落盘、`extension_ui_response`、`clear_queue`；OMP 分支式 rewind（`parentSession`）、`loadMode: "essential"` 原生工具与子代理；
   - **ACP 协议族 + Muse MSP + 7 个原内置 Provider 插件**：共享 `AcpClient` 基座承载 **Copilot**、**Antigravity**、**Mistral Vibe**、**Cursor**（`cursor/list_available_models`）、**Kimi**、**Kiro**、**Trae**、**Goose**、**Hermes**、**fx**、**Hoplite**、**Custom command providers** 与 **Provider instances**（`extends`）；**Muse Code** 实现 MSP 协议；保留 `mock` 压测/测试 Provider。
4. **`ToolPolicy`、共享工具目录与 Orchestration Skills**：落实 `unmatched: "deny"` 拒绝带消息及向 **Subagent** 继承；统一工具目录同时支持原生工具注入与 `/_internal/mcp/agents` HTTP MCP 回退（`internal` 与 `paseoTools` 策略过滤）；固化内置编排技能（`handoff`/`advisor`/`committee`）收敛事务。
5. **`ProviderSnapshotManager`、指纹失效与 CLI 安装/更新**：实现 `cacheKey`、`binaryFingerprint` 文件 stat 检测、30 分钟错峰刷新定时器、基于 `knownHashes` 的引用哈希快照传输，以及 `inspect` / `checkForUpdates` / `update` 生命周期与 Windows 启动器引号/脚本安全包装。
6. **Provider Helper 进程管理**：复用 [Rust Daemon 核心运行时、$LYREL_HOME SQLite 存储、权限模型与监督进程生命周期](./06-rust-daemon-core-storage-and-auth.md) 的受管进程账本，确保 spawn 后立即可见并受启动超时与退出清理管辖。

### 约束与交付出口

- **约束**：零 Node.js 运行时依赖（[ADR-0003](../../../docs/adr/0003-direct-rust-provider-transports-without-nodejs.md)）；外部 Provider 各自管理鉴权，Lyrel 不在测试或核心逻辑中伪造认证检查；每类适配器必须配合离线 fixture / fake executable 回归测试，禁止测试阶段直连真实付费更新器。
- **交付出口**：产出 `ProviderClient`/`AgentSession`/`AgentTimelineBackend` 接口规格、全部内置 Provider 能力矩阵表（`steer`/`rewind`/`nativeTools`/`launchWrap`/`import`）、Claude/OpenCode 无 Node 协议风险清单及合同测试套件规划。

## Answer

本单（Q1–Q6）已全部确认定稿，确立了纯 Rust **Daemon**（零 Node.js 运行时依赖，遵守 [ADR-0003](../../../docs/adr/0003-direct-rust-provider-transports-without-nodejs.md) 与 [ADR-0004](../../../docs/adr/0004-rust-builtins-and-lyrel-native-plugin-contract.md)）中 `AgentManager`、`AgentTimeline`、共享工具目录、全量内置 Provider 适配器以及快照/更新/测试契约。

### 1. 核心 Trait 边界与 `AgentManager` 串行车道

- **核心 Trait**：
  - `ProviderClient`：`id`、`contract()`、`probe_catalog(scope, cwd, force)`、`catalog_cache_key`、`binary_fingerprint`（仅 `stat`）、`open_session(config)`、`resume_session(handle)`、`import_history`、`installation()`。
  - `AgentSession`：覆盖 `initializing → idle ⇄ running → error | closed` 生命周期，暴露 `send_prompt`、`steer_active_turn`、`interrupt`、`apply_options`、`set_model`/`set_mode`/`set_thinking`、`rewind`、`describe_persistence`、`can_stop_runtime`、`events()` 异步流与 `close()`。
- **双串行车道（收敛并发，Provider 内部免加锁）**：
  - `enqueue_lifecycle_mutation(agent_id, op)`：串行化 `open`/`reopen`/`close`/`archive`/`native_restore`/`set_mode`/`set_model`/`set_thinking_option`/`apply_options`。
  - `replace_run_in_foreground_lane(agent_id, op)`：前景替换按到达顺序串行，等待 provider turn 启动时释放车道以便 `Stop` 随时介入。
- **集中规则**：`convert_legacy_options`（`fast_mode` → `service_tier`，`service_tier` 优先，同样覆盖 `extends: "codex"`）；SQLite 持久化消息队列（上限 100 条/agent；agent 消息 2s 静默/10s 上限合批；人类 `steer`/`interrupt` 不清扫队列；`Stop` hold 队列）；`resumeOnStartup`（默认关，并发 4，30s 让位）；1 小时空闲运行时清理（尊重 `can_stop_runtime()` 否决）；固定 `Background agent` 可见性与 `Subagent` `child_session` 归属。

### 2. `AgentTimeline` 双后端与一致性不变量

- **`AgentTimelineBackend` Trait**：实现 `SqliteTimelineBackend`（持久化 `lyrel.db` 6 张 v2 表，含 child scope 子代理历史）与 `MemoryTimelineBackend`（内部辅助 agent 及单测）。
- **真实序列化 JSON UTF-8 字节截断预算**（以 Paseo 源码而非滞后文档为准）：`TOOL_CALL_BUDGET = 64 KiB`、`ITEM_BUDGET = 256 KiB`、`PLUGIN_TIMELINE_DATA_MAX_BYTES = 64 KiB`；保留 `<= 1 KiB` 短字符串、`MAX_DEPTH = 64`、幂等 `…[truncated <size>]`、超长 `data:` URL 整体替换、数组裁尾不插哨兵。
- **Rewind、分页与 Mid-run Fork**：
  - 追加式 `{ seq, retire_from_seq }` 退休记录不物理删行；对无 `timeline_rewind_operations` 能力的旧客户端在 session 层派生新 wire epoch；重启后未结算投递返回 `unknown`。
  - `wholeTurns` 软目标 `40`；`clientMessageId` 前台回显对齐；`select_fork_context_rows` 丢弃 plugin 卡片并将跨 checkpoint 的运行中工具调用克隆重置为 `{ status: "running", error: null }`。

### 3. 全量纯 Rust Provider 能力矩阵（零 Node.js）

| Provider / 家族 | 底层纯 Rust 传输 | `steer` | `rewind` | `nativeTools` | `launchWrap` | `import` | 关键无 Node / 协议约束 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| **Claude Code** | 直连 `claude` CLI `stream-json` stdio 控制协议 | 是 | 文件+会话 | 否（MCP） | 是 | `~/.claude/projects/` JSONL | `shell: false`；保留 `CLAUDE_AGENT_SDK_VERSION` 促发 `ai-title`；`perTaskStopAffordance: true` 且仅主回合 `interrupt`；`model-discovery` 结束**仅关 stdin 等待 60s 退出**绝不 `SIGKILL` 防 OAuth token 登出；子代理取末条 assistant usage |
| **Codex** | `codex app-server` JSON-RPC stdio | 是（带 `expectedTurnId`） | `thread/fork`（适配 `0.156.0` 移除 `thread/rollback`） | 否（MCP） | 是 | Rollout JSONL | 单行上限 `128 MiB`（超限按 `id` 单请求报错不杀会话）；仅 `service_tier`/`plan_mode` live apply；首 turn 前 `describe_persistence()` 为 `None`；中断自收口 `contextCompaction` |
| **OpenCode v1 & v2** | HTTP/SSE + Daemon `127.0.0.1` loopback `/_internal/opencode` 桥 | 视版本 | 视版本 | 桥接 `paseo_*` | 是 | 会话 API | v1 与 `v2 >= 2.0.10` 版本门禁；优先复用健康外部服务（绝不停止）否则拉起受管 `opencode serve`（60s 空闲宽限）；`plugin.list` 50ms 轮询预热；以静态资产部署极简 ESM 桥接包到 `<OPENCODE_CONFIG_DIR>/plugins/lyrel-managed-bridge/`（由 OpenCode 自身加载，Lyrel 零 Node）；走 `session-mcp` + `2.0.29+` `permission.assert`，绝不写全局 `mcp.add` |
| **Pi** | 共享 `JsonlRpcProcess` (`pi --mode rpc`) | 是（中断前先 `clear_queue`） | 视扩展 | 否（内置/`pi-mcp-adapter` 探测） | 是 | JSONL 文件 | 11 项 `piExtensions` 注册表；`before_agent_start` 注系统提示；纯文本模型自动图片落盘 `[Image available at: <path>]`；`extension_ui_response` |
| **OMP** | 共享 `JsonlRpcProcess` (`omp --mode rpc-ui`) | 是 | 分支式（`parentSession` 新文件） | **是（`loadMode: "essential"`）** | 是 | `~/.omp/agent/sessions` | 默认禁用一等内置；跳过 `/_internal/mcp/agents`；`child_session` 子代理；优雅信号范围避开每用户共享 daemon |
| **ACP 协议族**（Copilot / Cursor / Kimi / Kiro / Trae / Antigravity / Mistral Vibe / fx / Goose / Hermes / Hoplite / Custom `extends: "acp"`） | 共享纯 Rust `AcpClient` (ndjson stdio) | 按能力 | 按能力 | 否（MCP） | 是 | 按能力 | Cursor 调 `cursor/list_available_models`；Kimi 逐模型探 `thought_level`；Kiro 监听 `_kiro.dev/commands/available`；`fx`/`goose`/`hermes`/`hoplite` 保持 `requiresConfiguration` opt-in；`hoplite` 为 `workspaceOnlyCatalog: true` |
| **Muse Code** | 纯 Rust MSP JSON-RPC 2.0 (`muse serve`) | 是 | 按能力 | 否（`sessionMcp`） | 是 | `session.list` | 校验 schema fingerprint + UUIDv7 `commandId`；多阶段审批与子代理事件投影 |
| **Provider instances (`extends`)** | 继承父 Provider 适配器 | 继承 | 继承 | 继承 | 继承 | 继承 | 独立显示名、配置与可选独立凭据目录（`provider_instances` + `provider_instance_secrets`） |
| **Mock / Mock-slow** | 内存压测实现 | 是 | 全支持 | 否 | 否 | 否 | `/mock handled-command`、突发与长流模型，专供压测/回归 |

### 4. `ToolPolicy`、统一工具目录与 Orchestration Skills

- **`ToolPolicy`**：在 `AgentManager` 集中拦截自动回答（不广播客户端）；`unmatched: "deny"` 强制携带非空 `denyMessage`（防 OpenCode v2 中止 turn）；**Subagent** 继承 `unmatched: "deny"` 但**不**继承 `preapproved`。
- **`LyrelToolCatalog`**：覆盖 `voice`、`browser`（23 工具）、`orchestration`、`schedules`、`changeRequests`，在目录层按 `paseoTools` 与 `internal` 策略过滤；声明 `supports_native_tools` 的 Provider 直注原生工具且跳过 `/_internal/mcp/agents` 注入与 per-agent token，其余复用同一目录上的 HTTP MCP 适配器。
- **Orchestration Skills**：内置 `handoff`/`advisor`/`committee` 及帮助技能通过原子目录收敛事务管理安装与卸载。

### 5. `ProviderSnapshotManager`、分层刷新与安装/更新

- `cacheKey`（不含 `force`）+ `binaryFingerprint`（仅 `stat` 文件、禁止起进程）+ 单 provider 并发探测上限 `4` + 总刷新超时 `120s` + `on_published` 原子提交防迟到探测覆写。
- **分层刷新**：Direct Providers 默认 `"background"`（**30 分钟错峰单定时器**，`force: false` 防 OpenCode 轮换共享 server）；ACP Providers 默认 **`"on_demand"`**（跳过后台轮询并跨重启落盘缓存）；支持 `knownHashes` 哈希引用快照传输（`contentHash` 不含 `fetchedAt`）。
- **CLI 安装/更新**：`inspect`（20s 超时 / 30s 缓存）、`checkForUpdates`（25s 超时 / 1h 缓存）、`update`（单 provider 互斥 / `64 KiB` 流式输出上限 / 仅 Daemon 停止时 abort）；Windows 全程 `shell: false`。

### 6. 受管 Helper 进程与离线合同测试套件

- 所有自启动常驻 Provider helper（`opencode serve`、`codex app-server`、常驻 ACP/MSP 进程）spawn 后立即可见地登记到 [票据 06](./06-rust-daemon-core-storage-and-auth.md) 的 `ManagedProcessLedger`；外部复用的 OpenCode 服务绝不登记/不停止。
- **离线合同测试套件（零真网、零真付费模型/更新器）**：基于 Golden Fixture + Fake Executable 覆盖 ① Claude `stream-json` 握手/60s 退出的 OAuth 保护/`perTaskStopAffordance`/Steer/Interrupt；② Codex `128 MiB` 超限单行容错与 `thread/fork`；③ OpenCode loopback 桥与 `permission.assert`；④ Pi/OMP `JsonlRpcProcess`（图片落盘、`loadMode: "essential"`、`parentSession`）；⑤ `AcpClient` & Muse MSP；⑥ `AgentTimeline` 真实 UTF-8 字节截断、Rewind 与 Mid-run Fork。
