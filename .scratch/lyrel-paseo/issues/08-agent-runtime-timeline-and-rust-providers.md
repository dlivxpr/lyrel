# Agent 会话生命周期、Timeline 引擎与全量无 Node.js Provider 适配器架构

Type: grilling
Status: open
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
