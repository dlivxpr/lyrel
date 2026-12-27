# 02: lyrel-daemon Access 14 入 / 15 出 Session RPC 全量接线与实时吊销事件总线

**What to build:** 在 **Daemon** WebSocket 会话中全量接通 `Access` 域策略、账号、设备凭据、**Pairing invitation** 与活跃会话驱逐 RPC，并建立进程内实时吊销事件总线，使管理员可在线治理权限与配对邀请，且任意吊销操作瞬间作用于全部活跃会话及下游订阅子系统。

**Blocked by:** 01: lyrel-protocol 连接要约、Pairing invitation 链接与 Connected host / Hub 强类型契约

**Status:** resolved

- [x] 在 **Daemon** WebSocket 会话分发器完整接通 `Access` 域 14 条入站 / 15 条出站 RPC（`access.status.get`、`access.policy.set`、`access.accounts.list` 含 `observe` 与 `access.accounts.changed` 推送、`access.account.{update,avatar.set,avatar.get,revoke,upsert_external}`、`access.credential.revoke`、`access.invitation.{create,list,revoke}`、`access.session.{evict,set_scope}`）。
- [x] 全部 `Access` 操作严格经集中式 `AuthorizationService` 按解析后的领域操作枚举校验（严禁按原始 RPC 字符串判断）；Owner / Operator / Viewer 预设仅展开为 9 个语义权限的显式加法 `grants` 存储，永不持久化角色名。
- [x] 创建 **Pairing invitation** 时经 `lyrel-protocol` 自动组合并返回 `InviteLinks`（`app` / `relay` / 可拨号 `direct`）；邀请兑换与撤销共用 `consumed_at` 统一报 `invite_used`；明文邀请 token 绝不写入 SQLite 或任何日志。
- [x] 落地进程内实时吊销事件总线：按 `principalId`、`sessionId`、`credentialId`、密码变更/移除及非受保护中继撤销粒度广播吊销事件，立即驱逐匹配的活跃 WebSocket 会话，并为后续 **Connected host** 路由通道与 `network-tunnel` 提供无遗漏订阅钩子。
- [x] 通过 `lyrel-daemon` 独立进程黑盒集成测试（临时 `$LYREL_HOME` + 动态端口 `0`）验证权限矩阵正反用例、邀请创建/列举/撤销/重复兑换 `invite_used`、账号变更订阅推送及实时会话驱逐，且根工作区 `fmt`/`clippy`/`test` 全绿。

## Comments

- 已审阅核心文件（`revocation.rs`、`ws_access_rpc.rs`、`ws_transport.rs`、`http_server.rs`、`access.rs`）并合入本地集成分支 `feat/slice-4-remote-connectivity-and-orchestration`（实现 commit `08a04cf`，合并 commit `6e0741f`）。
- 集成支线独立验证通过：`cargo fmt --check`（exit 0）、`cargo clippy --workspace --all-targets -- -D warnings`（exit 0，0 warnings）、`slice4_ticket02_access_ws_e2e`（8/8 passed）、`revocation` 单测（1/1 passed）。
- 实现亮点：同时采用 `active_session_token.cancel` 直接取消 + `RevocationBus` 广播双保险实时关闭会话（`4401`）；严格拒绝在权限列表中传入角色名或未知字符串；头像上传经 magic-byte 校验（PNG/JPEG/GIF/WebP，`<= 1024x1024`，`<= 512 KiB`，拒 SVG）。
