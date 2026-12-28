# 04: Daemon 通知意图引擎（computeNotificationPlan）、Focus 抑制、Push 令牌持久化与离线 Mock Push 投递

**What to build:** 在 **Daemon** 端到端落地跨端通知路由引擎与远程推送服务——接线既有 `client_heartbeat`、`register_push_token`、`push.unregister.request` 协议消息与 Slice 8 `PluginNotificationDispatcher`，严格实现 Focus 抑制、单在线客户端投递、`hidePreviews` 服务端脱敏、插件过滤与失效令牌自动吊销，并通过真实 WS 客户端与本地 loopback Mock Push HTTP 服务黑盒验收。

**Blocked by:** None (can start immediately)

**Status:** resolved

- [x] 接线 `client_heartbeat` 在线存在跟踪，固定在线存在阈值 `PRESENCE_THRESHOLD_MS = 180_000`；强制保证 presence 心跳**绝不门控** `agent_stream` 订阅建立、事件推送或数据同步正确性（附回归测试验证零心跳客户端仍完整接收流式事件）。
- [x] 实现统一通知意图计算 `computeNotificationPlan`：
  - 若任一在线且 `appVisible === true` 的客户端正聚焦目标（`focusedAgentId` 或 `focusedTerminalId`），返回 `suppressedByFocus: true`，同时抑制应用内通知与远程推送；
  - 否则若有在线客户端，仅向最近活跃的 1 个客户端投递应用内通知，`shouldPush: false`；
  - 仅在无任何在线客户端时允许远程推送（`shouldPush: pushEligible`）；
  - 同一目标同一未读 `finished` 时间戳仅通知一次（被 focus 抑制的不写入已通知记录）。
- [x] 接线 `register_push_token` 与 `push.unregister.request` / `.response` 协议处理器及权限校验，以受限权限原子写入 `$LYREL_HOME` 持久化推送令牌与偏好；支持按 `{ kind: "plugin", pluginId }` 过滤 Slice 8 产出的规范化 `plugin.notification` 事件。
- [x] 实现远程推送隐私脱敏与出站投递：当令牌启用 `hidePreviews` 时，服务端在发出负载前剥离消息预览正文与本地路径，仅保留最小路由 ID（`serverId`/`workspaceId`/`agentId`/`terminalId`）；支持单批上限 `100` 条、默认高优先级（适配 Android Doze）及可配置网关地址（禁用不安全重定向且遵循统一出站代理）；收到 `DeviceNotRegistered` 或 `InvalidCredentials` 回执时自动吊销对应持久化令牌。
- [x] 通过真实 `lyrel-daemon` 独立进程 + 多 WS 客户端 + 本地 loopback Mock Push HTTP 服务黑盒集成测试覆盖全部通知分支、去重、脱敏、插件过滤、自动吊销与 `agent_stream` 零门控；根工作区 `fmt`/`clippy`/`test` 与共享三 crate `wasm32` 门禁全绿。

## Comments

- 已在本地集成分支 `feat/slice-9-cli-notifications-web-and-release` 完成并验证（提交 `14095eb (merge c5db516, fix 010a22f)`）：完成 compute_notification_plan、PRESENCE_THRESHOLD_MS=180_000、Focus 抑制、单在线投递、push-tokens.json 文件守卫、hidePreviews、插件过滤、batch=100、loopback Mock Push 自动吊销与 agent_stream 零门控；code-review 修复仅在投递/入队时记录 notified_finished。 已通过本地 squash merge 合入 `main`（提交 `7c25ffd`）；临时分支、worktree 与中间截图目录已清理（未推送远端、未开 PR）。
