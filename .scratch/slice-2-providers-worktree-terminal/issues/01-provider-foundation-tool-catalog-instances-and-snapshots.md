# 01: lyrel-daemon 统一 LyrelToolCatalog、/_internal/mcp/agents 适配器、Provider Instances 与分层快照/更新基座

**What to build:** 为所有真实 **Provider** 建立统一的运行时契约与配套基座，使后续各协议族适配器能直接复用共享工具目录、HTTP MCP 回退桥、编排技能收敛、**Provider instances**、分层目录快照刷新与 CLI 安装/更新生命周期，而无需各自重复实现基础设施。

**Blocked by:** None (can start immediately)

**Status:** resolved

- [x] 扩展 `ProviderClient` 与 `AgentSession` 契约，支持 `launchWrap`、仅 `stat` 的 `binaryFingerprint`、`catalogRefresh`（`"background" | "on_demand"`）、`supportsNativePaseoTools` 与 `installation()` 生命周期钩子；所有由 Lyrel 拉起的常驻 **Provider** helper 进程在启动后立即可见地登记到既有 `ManagedProcessLedger`，外部复用的服务绝不登记、绝不杀停。
- [x] 落地统一 `LyrelToolCatalog`（覆盖 `voice`、`browser`、`orchestration`、`schedules`、`changeRequests` 分组，按 `paseoTools` 与 `internal` 策略过滤）；将 Slice 1 占位的 `/_internal/mcp/agents` 升级为绑定 per-agent token 并复用同一目录的真实 HTTP MCP 适配器，声明原生工具支持的 **Provider** 跳过 MCP 注入与 per-agent token 签发；内置 `handoff`、`advisor`、`committee` 与帮助技能通过原子目录收敛事务管理安装与卸载。
- [x] 实现 **Provider instances (`extends`)** 持久化（`provider_instances` 与独立凭据目录配置）及增删改查 WS RPC，使派生实例继承父 **Provider** 行为并维持各自独立的显示名、配置与快照键。
- [x] 升级 `ProviderSnapshotManager`：仅通过文件 `stat` 检测 `binaryFingerprint` 失效（禁止起进程）、限制单 **Provider** 并发探测上限为 `4`、刷新总超时 `120s`、经 `on_published` 原子提交防止迟到结果覆写、支持 `knownHashes` 哈希引用传输（`contentHash` 不含 `fetchedAt`），并落实分层刷新策略（Direct **Provider** 默认 `30min` 错峰单定时器且 `force: false`；ACP **Provider** 默认 `on_demand` 跳过后台轮询并跨重启落盘缓存）。
- [x] 实现 CLI 安装与更新生命周期 RPC：`inspect`（`20s` 超时 / `30s` 缓存）、`checkForUpdates`（`25s` 超时 / `1h` 缓存）以及 `update`（单 **Provider** 互斥、`64 KiB` 流式输出上限、仅 **Daemon** 停止时取消、Windows 全程 `shell: false`）。
- [x] 通过 `lyrel-daemon` 离线黑盒测试（临时 `$LYREL_HOME` + 动态端口 `0` + Fake Executable）验证上述全部契约与隔离边界；根工作区 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 与共享三 crate `wasm32` 检查全部通过。

## Comments

- 已于 `feat/slice-2-providers-worktree-terminal` 合入 `ticket/01-provider-foundation` (`b18335d`) → merge `6f218ba`。
- 集成树独立验证结果（全部 exit `0`）：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`（含 `provider_foundation` 6/6 全绿）、`cargo check -p lyrel-protocol -p lyrel-crypto -p lyrel-workflows --target wasm32-unknown-unknown`。
- 审查备注：生产代码无 `unsafe`、`todo!()` 或占位实现；`/_internal/mcp/agents` 已实施 `Origin` `403`、缺失 token `401`、常量时间 SHA-256 令牌校验 `403` 与 `1 MiB` 请求体限制；`delete` 仅删除 `owns_directory == true` 且非 symlink 的凭据目录。
