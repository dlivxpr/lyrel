# 05: lyrel-daemon Durable Workflows 非破坏性持久化、触发器衔接与 lyrel.workflow.* RPC

**What to build:** 将纯 Rust `wasm32`-clean 的 `lyrel-workflows` Durable 状态机引擎接入 **Daemon** 运行时与非破坏性持久化层，打通触发器目录加载、`60s` parked 重试、人工 **Gate** 审批与 `lyrel.workflow.*` 会话 RPC，使长周期多步骤自动化跨重启可靠推进。

**Blocked by:** 01: lyrel-protocol 内置浏览器、Scripts/Services、Schedules 与 Workflows 强类型协议契约与能力标记

**Status:** ready-for-agent

- [x] 通过窄 `WorkflowStore`、`WorkflowClock` 与 `WorkflowExecutor` trait 将 `lyrel-workflows` 状态机（5 类 `StepIR`：`agent`/`integration`/`wait_workflow`/`gate`/`sleep`、纯数据 `ExprNode`、业务 `outcome` 与 `engineResult` 严格分离、静态环安全性验证及 `signal`/`queue`/`ignore`/`cancel_previous` 4 种冲突策略）接入 `lyrel-daemon`。
- [x] 在 `lyrel.db` 中以非破坏性方式持久化工作流定义、运行实例、步骤尝试、已发布输出与 **Gate** 状态，确保既有 11 模块 / 28 表的 `min_reader_version` 向下兼容不受破坏。
- [x] 实现同步 `publishOutput` 防重入保护、`PARKED_RETRY_MS = 60_000` 停泊重试调度与可提前唤醒的 `advance()`；桥接 `agent` 步骤至 `AgentManager`、桥接人工 `gate` 步骤至打开/审批/超期状态机、桥接 `sleep` 与 `wait_workflow`，并对未知外部 `integration` 提供清晰的等待/错误语义（留待 Slice 8 插件扩展）。
- [x] 衔接项目级 `.lyrel/triggers/`（兼容回退 `.paseo/triggers/`）已校验 YAML 触发器的发现与注册，接通 `lyrel.workflow.*` Session RPC（列表/详情、YAML 校验、手工触发、取消运行、解决 **Gate** 及状态事件推送）并受 `AuthorizationService` 鉴权。
- [x] 通过覆盖静态环安全（拒绝无界环与自指 `onMaxLoopsExceeded`）、4 种冲突策略、重启恢复、`60s` parked 重试、人工 **Gate** 解决与超时以及触发器集成的 `lyrel-daemon` 黑盒测试，并通过根工作区检查与共享三 crate `wasm32-unknown-unknown` 编译门禁。

## Comments

合并提交：`7bfb1cc`（原始 `5d0e7e9`）。
实现非破坏性 `agent_storage_meta` 持久化（保持 11 模块/28 表 `schema.rs` 与 `min_reader_version` 不变）、`publish_output` 线程局部重入守卫、`PARKED_RETRY_MS = 60_000`、`.lyrel/triggers/`（兼容 `.paseo/triggers/`）与 7 in / 8 out `lyrel.workflow.*` RPC。
验证：`slice6_ticket05_workflows_e2e` 8/8 通过。
