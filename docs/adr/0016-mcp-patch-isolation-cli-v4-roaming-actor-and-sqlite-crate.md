# MCP 补丁隔离、CLI v4 契约收敛、漫游后台 Actor 与独立 `lyrel-sqlite` 分层

- 状态：accepted

## 背景与决策

ADR-0015 完成正式运行时正名与单身份收敛后，全仓审计暴露出四类涉及跨层契约与长期边界的缺口：① `METHODS` 单表将 `patch.apply` 随 `mutate_workspace` 暴露给 `lyrel mcp`，但 `mcp.rs` 未接线且其 `params_schema` 与线协议 DTO 脱节，若直接放开则会让仅为布局操作获批 `mutate_workspace` 的外部 Agent 绕过 ADR-0012 人类审批卡直接落盘；② `lyrel-cli` 残留大量未被消费的一代幽灵参数（`wait --until/--changed/--interval`、`send --key/--paste`、`capture --plain`、`procs` 进程树宣称、`%42` 短地址与空操作 `ws rename`），与 `PushClient` 12 秒硬超时及 `lyrel exec` 500 毫秒截断叠加，导致 Agent 编排脚本行为失真；③ 桌面 `RoamingWorkspace` 在 GPUI 主线程同步建连阻塞 RPC、订阅断连不重连，且托管远端（`ManagedSsh`）标签页误传本机 `state_dir` 将远端布局变更写入本机 `lyrel-runtime`；④ `lyrel-host` 与 `lyrel-runtime` 重复维护千余行只读 SQLite 浏览引擎，且 `lyrel-runtime` 全局共享 `SqliteService` 在连接断开时不回收视图。为此确立四项边界决策：

1. **`METHODS` 显式声明 MCP 暴露边界，隔离 `patch.apply`**：在 `lyrel-wire::methods` 单表中新增显式 `mcp_exposed` 元数据。`workspace.update_block` 与 `workspace.resize_split` 补齐 `lyrel mcp` 路由；`patch.apply` 保留在 `METHODS` 供桌面审批卡与 `lyrel api` 使用并修正其 `params_schema` 对齐 `PatchApplyRequest` DTO，但显式标记为不向 `lyrel mcp` 暴露，守住 ADR-0012“人类控制端点击审批卡”边界；`cli_mcp` 契约测试强制遍历验证所有 `mcp_exposed` 方法必有派发分支。
2. **`lyrel-cli` v4 唯一契约收敛与原子游标分片等待**：CLI 全面收敛至 Block UUID + Inbox-first + `agent.wait` 原子游标唯一契约。服务端对单次 `AgentHub::wait` 阻塞时长做安全切片上限（`5s`，使用溢出安全时间计算），客户端（`PushClient::agent_wait`、`lyrel wait`、`lyrel exec`、`lyrel mcp`）沿 `since_cursor` 原子衔接直至满足总超时；`PushClient::control()` 超时即毒化并关闭连接，`lyrel mcp` 自动重建连接并重施加 `restrict_scopes` 以杜绝持久连接帧流错位。真正实现 `lyrel send --key` / `--paste` 并纳入 ADR-0011 fail-closed `InjectPty` 门控；非法目标（如 `%42`）直接报错拒绝；`lyrel wait` 移除 `--until`/`--changed`/`--interval`，未传 `--timeout` 时持续等待且所有超时统一返回退出码 `124`；`lyrel capture` 明确纯文本输出并移除误导性 `--plain`；`lyrel procs` 如实对齐活跃终端列表与 `OSC 7577` 恢复状态；`lyrel pane split` 接通 `--ratio` 并输出纯新 `block_id`；移除空操作占位 `ws rename`。
3. **`RoamingWorkspace` 按 `Route` 收口为后台连接 Actor 与权威优先断连对齐**：桌面端将工作区首帧水合、布局变更提交与事件订阅统一收口至按 `Route`（本机或 `ManagedSsh` 经 `PushClient::prefer_managed`）建连的后台工作区 Actor，彻底移除 GPUI 主线程同步建连阻塞并修复托管远端误写本机权威的缺陷。订阅断连后采用指数退避自动重连；重连成功时，对断连期间未确认的 `op_id` 先核查 `workspace_receipt` 确认是否已落盘，随后拉取权威 `workspace_snapshot` 覆盖本地布局，不对未送达的离线旧变更做盲目自动重放，避免多端漫游时覆写其他设备的最新布局。
4. **抽离独立无 GUI crate `lyrel-sqlite` 并按连接回收视图**：将 `lyrel-host` 与 `lyrel-runtime` 重复的只读 SQLite 浏览与分页引擎抽离为独立无 GUI crate `lyrel-sqlite`（纳入 `workspace-graph.cjs` 显式白名单），保持 `lyrel-foundation` 100% C-free 定位与 `lyrel-cli` 零 `rusqlite` 依赖边界；同时在 `lyrel-runtime` 推送连接层按连接追踪并归属其打开的 SQLite 视图句柄，连接退出时立即释放。

## 备选方案与取舍

- **放弃在 `lyrel mcp` 暴露 `patch.apply`**：与 `workspace.*` 共享 `mutate_workspace` 作用域会导致“仅授权编排分屏”的外部 Agent 隐式获得直接改盘能力，违背 ADR-0012 人类显式审批前提；若未来确需 Agent 自主直写补丁，应单设独立高危作用域而非复用布局权限。
- **放弃升级 `CONTROL` 线协议引入请求 ID 以修复长 `wait` 超时**：利用既有 `since_cursor` 做客户端 `5s` 原子分片叠加控制超时即断连重连，可在零线协议破坏的前提下同时解决 `serve()` 长期阻塞冻结与 MCP 帧流错位。
- **放弃向后保留 `%42`、`wait --until/--changed` 等一代 CLI 参数壳子或补齐远端进程树/端口 RPC**：维护双套地址与幽灵参数已导致静默发空收件箱等高危误操作，收敛为单一 Block UUID 与实际运行时能力一致的契约更利于人和 Agent 长期依赖。
- **放弃断连重连后自动 Rebase 重放离线布局变更**：多端漫游场景下另一客户端可能已在断连窗口重构分屏树，自动重放极易制造意外布局回退；核对幂等回执后以权威快照为准并提示用户行为更可预测。
- **放弃将 SQLite 引擎作为可选特性下沉至 `lyrel-foundation`**：`lyrel-foundation` 承担全仓无 C 编译链的纯契约底座，引入 `bundled` C 源码的 `rusqlite` 会破坏该不变量；独立 `lyrel-sqlite` crate 边界更清晰且易于依赖门禁验证。
