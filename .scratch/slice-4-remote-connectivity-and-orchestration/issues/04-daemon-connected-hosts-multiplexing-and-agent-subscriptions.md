# 04: lyrel-daemon Connected host 单物理链路复用、0x30 零拷贝路由与跨机 agent_subscriptions

**What to build:** 在 **Daemon** 中交付 **Connected host** 跨机互联引擎：以单一物理链路并发复用多条虚拟会话与零拷贝 `0x30` 二进制路由，强制执行身份钉扎、双向权限交集与禁二跳边界，并通过 SQLite 持久化跨机 `agent_subscriptions` 实现跨重启自动恢复。

**Blocked by:** 01: lyrel-protocol 连接要约、Pairing invitation 链接与 Connected host / Hub 强类型契约；02: lyrel-daemon Access 14 入 / 15 出 Session RPC 全量接线与实时吊销事件总线；03: lyrel-daemon Opt-in 出站 Relay 传输、Noise NK 防降级与本地测试 Relay 夹具

**Status:** resolved

- [x] 实现 `$LYREL_HOME/hosts.json` 持久化注册表（强制经 `atomic_fs` 以 `0600` / owner-only 原子写入）与全部 **Connected host** Session RPC（`hosts.list` 含 `observe` / `hosts.changed`、`hosts.add`、`hosts.update`、`hosts.remove`、`hosts.link.open`、`hosts.link.ack`、`hosts.route.{open,frame,close}`）；权限遵循 `tunnel.manage` 改标签/启停、原 `producer` 或 `access.manage` 改连接端点与元数据，跨路由注册来源统一限定为 `route:<principal>:<serverId>:<producer>`。
- [x] 实现单物理链路多虚拟会话复用（要求双端广告 `connectedHosts` + `hostMultiplexing`，支持直连与 **Relay** Noise `NK` 候选）：文本信封带 `channelId`/`routeId` 转发，二进制流量直接以零拷贝 `0x30` `host-route` 帧透传（负载上限 `100 MiB - 259` 字节，绝不转 base64，内层 `0x31` 已带 `FLAG_ENCODED` 时外层禁二次压缩）；单虚拟通道缓冲溢出仅发 `hosts.route.closed` 关闭该通道而不影响兄弟会话或物理链路。
- [x] 强制落地安全边界：① 持久化 pin 远端 **Daemon** 身份，身份变更/重复/鉴权失败停在 `error` 等待显式 `replaceIdentity`（瞬态断线置 `offline` 退避重试）；② 目标 **Daemon** B 按「物理链路 **Principal** 权限 ∩ 转发调用方 grants」交集鉴权；③ 严禁第二跳（路由会话发起 `hosts.route.open` 直接拒绝）与严禁反向隐式授权；④ 联动实时吊销总线关闭受影响路由通道。
- [x] 基于既有 SQLite `agent_subscriptions` 表实现跨机订阅持久化：重启或链路恢复后自动重新附着远端 **Agent session** 订阅，瞬态离线指数退避重试，仅在远端注册确认删除或目标归档/删除时终止；物理链路中断时未决非幂等写操作明确返回 `DAEMON_CONNECTION_LOST`（`outcome: "unknown"`, `serverId`）绝不自动重放。
- [x] 通过双独立 **Daemon**（A ↔ B，隔离临时目录与动态端口）黑盒集成测试覆盖多虚拟通道复用、`0x30` 零拷贝与单通道溢出隔离、身份冲突与 `replaceIdentity`、权限交集、禁二跳与禁反向授权、重启恢复 `agent_subscriptions` 及未知结果不重放，根工作区 `fmt`/`clippy`/`test` 全绿。

## Comments

- 已审阅核心实现（`connected_hosts.rs`、`agent_subscriptions.rs`、`ws_transport.rs`、`ws_hub_rpc.rs`、`http_server.rs`、`access.rs`）并合入本地集成分支 `feat/slice-4-remote-connectivity-and-orchestration`（实现 commit `8ddad4a`，合并 commit `4b8f87b`，0 冲突）。
- 集成支线独立验证通过：`cargo fmt --check`（exit 0）、`cargo clippy --workspace --all-targets -- -D warnings`（exit 0，0 warnings）、`slice4_ticket04_connected_hosts_e2e`（11/11 passed，含直连双 Daemon 与经 `test_relay.rs` 的 Noise `NK` 跨机链路）、`agent_subscriptions` 单测（1/1 passed）。
- 备注：实现者预合并测试中 `daemon_lifecycle_e2e::supervisor_returns_worker_fatal_when_worker_exits_before_connecting` 出现一次并行编译抢占波动，重跑 341/341 全绿。
