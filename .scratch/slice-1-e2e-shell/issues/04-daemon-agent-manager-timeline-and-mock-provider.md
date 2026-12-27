# 04: lyrel-daemon AgentManager、AgentTimeline 双后端与确定性 mock/mock-slow Provider

**What to build:** 在 `lyrel-daemon` 交付完整的 **Agent session** 调度与持久化对话流引擎，并内置覆盖全部核心交互场景的确定性 `mock` 与 `mock-slow` **Provider**，使后续客户端及测试无需任何外部模型或网络即可端到端验证流式输出、工具分组、权限审批、多步问答、**Steer**、队列、Rewind、**Fork**、**Subagent**、任务清单与同会话 **Heartbeat**。

**Blocked by:** 03: lyrel-daemon Directory Sync、Workspace Labels 2PC、幂等回执与最小 Project/Workspace 目录层

**Status:** resolved

- [x] 定义窄 `ProviderClient` 与 `AgentSession` trait，覆盖 `initializing → idle ⇄ running → error | closed` 全状态机；`AgentManager` 通过每会话双串行车道消除并发竞争（`enqueue_lifecycle_mutation` 串行生命周期与配置变更；`replace_run_in_foreground_lane` 串行前景替换且在等待 turn 启动时释放车道允许 `Stop` 随时介入）；落地 `convert_legacy_options`（`fast_mode` → `service_tier`）、SQLite 持久化消息队列（单会话上限 `100`、agent 消息 `2s` 静默/`10s` 上限合批、人类 **Steer**/Interrupt 不清队列、`Stop` 置 `held` 态）、`resumeOnStartup`（默认关、并发 `4`、`30s` 让位）、`1` 小时空闲运行时清理（尊重 `can_stop_runtime()` 否决）、固定 **Background agent** 可见性与 **Subagent** `child_session` 归属、集中式 `ToolPolicy`（`unmatched: "deny"` 必带非空拒绝原因、子代理不继承 `preapproved`），以及 `ProviderSnapshotManager` 骨架（`cacheKey`、`knownHashes` 哈希引用传输、`contentHash` 不含 `fetchedAt`）。
- [x] `AgentTimelineBackend` 实现 `SqliteTimelineBackend`（持久化 6 张 v2 表含 child scope）与 `MemoryTimelineBackend`；按真实序列化 JSON UTF-8 字节执行幂等截断（工具调用 `64 KiB`、普通条目 `256 KiB`、插件卡片 `64 KiB`、`<= 1 KiB` 短字符串保留、`MAX_DEPTH = 64`、幂等 `…[truncated <size>]`、超长 `data:` URL 整体替换、数组裁尾不插哨兵）。
- [x] 实现 Append-only `{ seq, retire_from_seq }` Rewind（不物理删行、旧客户端派生新 wire epoch、重启后未结算投递返回 `unknown`）、`wholeTurns` 软目标 `40` 的完整回合向后分页、`clientMessageId` 前台回显对齐，以及 `select_fork_context_rows`（丢弃 plugin 卡片并将跨边界运行中工具调用克隆重置为 `{ status: "running", error: null }`）。
- [x] 内置确定性 `mock` 与 `mock-slow` **Provider**，完整支持标准流式 Markdown/代码/工作区链接/安全内联图片、突发长流 `bursty-stream`（`1,000+` 行）、多类型归一化 `ToolCallDetail` 分组、有序权限审批选项（含同 allow 多选）、多步可选/必填 `question` 问答、active-turn **Steer**（含权限阻塞先拒再注入）、Interrupt、Rewind、完成态与运行中 Mid-run **Fork**、只读子代理 `child_session`、结构化 **Tasks track**、同会话 **Heartbeat** 触发以及 `/mock handled-command`。
- [x] 通过隔离黑盒 WS/IPC 测试覆盖双串行车道与 `Stop` 抢占、`ToolPolicy` 继承边界、UTF-8 字节截断幂等性、Rewind/旧 epoch/`unknown`、Mid-run **Fork** 以及 `mock`/`mock-slow` 全部脚本化流程；根工作区 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 与共享三 crate `wasm32` 检查全部通过。

## Comments

- 已将已批准分支 `ticket/04-daemon-agent-timeline-mock` 通过 `git merge --no-edit`（Fast-forward）合并到本地分支 `feat/slice-1-e2e-shell`。
- 合并提交 SHA：`76b81c8ad15309b491f41f5fb3f6f986dd65053e`（父提交：`05aeabf57bf8f41caa0b4647629458c3c552ecf5`）。
- 合并后在 `feat/slice-1-e2e-shell` 上运行的验证门禁结果（全部退出码为 `0`）：
  - `cargo fmt --check` → exit `0`
  - `cargo clippy --workspace --all-targets -- -D warnings` → exit `0`
  - `cargo test --workspace` → exit `0`，总计 `143 passed; 0 failed; 0 ignored`
    - `lyrel-crypto`：`15 passed`（`device_auth` 2、`noise_vectors` 4、`protected_records` 4、`secure_channel` 5；单测/文档测试 0）
    - `lyrel-daemon`：`87 passed`（`access_admission` 8、`agent_timeline_and_policy` 9、`authorization` 7、`daemon_lifecycle_e2e` 4、`database_and_schema` 3、`directory_sync` 4、`file_guard_and_suggestions` 4、`http_ws_security` 10、`managed_processes` 2、`owned_subscriptions` 6、`password_limiter` 5、`paths_and_atomic_fs` 4、`pid_lock_and_ipc` 2、`projects_and_workspaces` 3、`proxy` 3、`receipts` 4、`slice1_ticket03_ws_e2e` 2、`slice1_ticket04_ws_e2e` 3、`workspace_labels_2pc` 4；单测/文档测试 0）
    - `lyrel-protocol`：`31 passed`（`binary_and_transport` 8、`core_session_rpcs` 6、`project_config` 4、`protocol_audit` 7、`protocol_contracts` 6；单测/文档测试 0）
    - `lyrel-workflows`：`10 passed`（`workflow_engine` 10；单测/文档测试 0）
  - `cargo check -p lyrel-protocol -p lyrel-crypto -p lyrel-workflows --target wasm32-unknown-unknown` → exit `0`
