# 08: 跨端通知路由与交互（Desktop 通知/setBadge/可选 Tray、Mobile 冷启动等待 Directory 深链、Web 降级）

**What to build:** 打通客户端跨平台通知与冷启动深链完整体验——Desktop 在线长连接弹出本地系统通知、同步未读角标与可选系统 `Tray` 图标/菜单；Mobile 同步 APNs/FCM Token 与插件/隐私偏好至 **Daemon**，并在冷启动点击通知进入 App 时等待 **Directory** 首次同步就绪后再准确路由至目标 **Agent session**；Web 端按浏览器权限优雅降级；全量覆盖显式 Desktop 与 Mobile 视口无头交互测试。

**Blocked by:** 04: Daemon 通知意图引擎（computeNotificationPlan）、Focus 抑制、Push 令牌持久化与离线 Mock Push 投递；06: lyrel-native 移动端 APNs/FCM Push Token 桥接、Desktop Sidecar lyrel 更新协同与客户端脱敏诊断导出；07: DESIGN.md Slice 9 动效登记、生产级 nsh.json 最小 capabilities、ERR_ACCESS_DENIED 统一引导与外部协议白名单策略

**Status:** resolved

- [x] 客户端定期向已连接 **Host** 上报 presence `client_heartbeat`（含 `appVisible` 与当前聚焦 `focusedAgentId`/`focusedTerminalId`），同时确保心跳失败或延迟绝不影响 `agent_stream` 订阅与实时渲染。
- [x] Desktop 端落地本地通知展示（`Notifications.show()`）、未读数同步（`setBadge`）、通知点击经 `external-protocol-policy` 路由目标 **Agent session** / **Terminal**，以及可选系统 `Tray` 图标与状态菜单（遵守平台限制：Windows 托盘不依赖 `title` 文本，Linux 容忍无 `bounds`；权限拒收时联动 `ERR_ACCESS_DENIED` 引导）。
- [x] Mobile 端通过 `lyrel-native` 桥接同步 APNs/FCM Token 至 **Daemon**（`register_push_token` / `push.unregister.request`），在 Settings Notifications 区块支持配置 `hidePreviews` 与 `{ kind: "plugin", pluginId }` 插件通知过滤，无闭源 FCM 时平滑降级为长连接本地通知；实现冷启动通知点击路由守卫——先挂起待决深链并等待 **Directory** 首次就绪后再跳转目标 **Agent session**（目标不存在时给出可恢复提示）。
- [x] Web 端实现在线浏览器通知降级逻辑（无原生 APNs/FCM 与系统 `Tray` 依赖，权限拒收时优雅提示）。
- [x] 补齐 `locales/en.yml` 与 `locales/zh-CN.yml` 100% 对等词条，并编写显式 `platform: "windows"` 桌面与 `platform: "ios"` / `"android"` 移动视口无头 TSX 测试（覆盖 Desktop 本地通知/角标/Tray 切换、Mobile 冷启动等待 **Directory** 就绪后跳转、目标缺失回落、`hidePreviews` 与 `{ kind: "plugin", pluginId }` 偏好切换、权限拒收引导）；`nsh check`、`nsh build` 与完整 `nsh test` 全绿。

## Comments

- 已在本地集成分支 `feat/slice-9-cli-notifications-web-and-release` 完成并验证（提交 `ac53280 (merge 2e7812c, fix cbfe906 & 010a22f)`）：完成 fail-open client_heartbeat、Desktop Notifications/setBadge/可选 Tray、Mobile PushBridge 同步与 fcmDisabled 降级、冷启动等待 Directory 深链守卫与 Web 降级；Ticket 11 修复 ERR_ACCESS_DENIED 状态胶囊同步，code-review 改用 HostApi.sendNotification。 已通过本地 squash merge 合入 `main`（提交 `7c25ffd`）；临时分支、worktree 与中间截图目录已清理（未推送远端、未开 PR）。
