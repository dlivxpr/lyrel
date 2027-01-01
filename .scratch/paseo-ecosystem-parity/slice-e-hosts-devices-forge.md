# Slice E：Hosts、Devices、Remote Connection 与 Forge 对齐清单

参考基线：`paseo/packages/app/src/screens/settings/client-hosts-page.tsx`、`host-page.tsx`、`host-connection-page.tsx`、`paseo/packages/app/src/hosts/*`、`paseo/packages/app/src/devices/*`、`paseo/packages/app/src/access/*`、`paseo/packages/app/src/panels/pull-request-panel.tsx`、`paseo/packages/server/src/server/connected-hosts/*`、`paseo/packages/server/src/server/access/*`、`paseo/packages/server/src/services/forge-service.ts` 与 `.scratch/paseo-ecosystem-parity/plan.md`。

状态图例：`[x]` 已对齐并有测试覆盖 / 本轮修复补齐；`[ ]` 存在差距，待本轮修复或记录依赖。

---

## 一、多 Host 配置、切换、状态探测与断线重连

### 1.1 多 Host 持久化与本地 Daemon 引导隔离
- [x] **服务端 Connected Hosts 配置持久化（`crates/lyrel-daemon/src/connected_hosts.rs`）**：支持 `hosts.json` 原子写入（含 `0600` 权限与损坏备份 `.bak`）与 `hosts.*` RPC CRUD、Pinned Identity（`serverId` 绑定 + `replaceIdentity` 显式解锁）、`hosts.badgePolicy.set` / `hosts.preferences.set`。
- [x] **客户端 Saved Hosts 配置持久化（`ext/lyrel-native/src/host_runtime.rs`）**：已在 `RuntimeCore` 按 `nsh_core::data_dir()` 隔离目录实现 `client_hosts.json` 原子读写（`add_host`/`update_host`/`remove_host`/`finish_connected_host`/`pair_and_connect` 自动保存并在新 `data_dir` 首次加载，绝不触碰 `~/.lyrel` 或 `~/.paseo`，并提供 `HostRuntime.reloadSavedHosts()`）。
- [x] **本地 Daemon 引导与测试隔离（`src/runtime/localDaemonBootstrap.ts`、`ext/lyrel-native/src/desktop_daemon.rs`）**：支持 `--home` 自定义数据目录与 `127.0.0.1:0` 动态端口，不污染默认 `~/.lyrel` 与 `6767`。

### 1.2 添加连接流程（`src/hosts/AddConnectionModal.tsx`）
- [x] **连接方式选择器（`choose`）**：支持 Direct connection（Local network or VPN）、Remote SSH（桌面端可用，Web/Mobile 诚实降级）、Paste invite link。
- [x] **Direct -> URI 模式传入邀请链接（`lyrel://` / `paseo://` / `relay://`）时标签修复**：`handleDirectSubmit` 改为先用 `QrCodec.parsePairingLink` 提取 `serverId`/`endpoint` 作为默认标签，并对异常经 `classifyClientHostError` 结构化提示。
- [x] **Remote SSH 提交时传输类型修复**：`handleSshSubmit` 已将 `transport: "directWs"` 修复为 `transport: "sshTunnel"`。
- [x] **Paste invite link 提交时传入空字符串标签修复**：`handleLinkSubmit` 改为由 `QrCodec.parsePairingLink(raw)` 提取 `serverId`/`endpoint`（缺省 `"Remote Host"`）作为非空标签。
- [x] **错误提示结构化展示**：新增 `classifyClientHostError`（`src/hosts/helpers.ts`），在 `AddConnectionModal` 与 `ClientHostDetailPage` 统一做密钥脱敏与友好拒绝分类展示（密码错误、邀请失效、SSH 不可用、超时/不可达等）。

### 1.3 Host 列表、切换、探测、断线重连与详细页（`src/pages/settings/ClientHostsPage.tsx`、`ext/lyrel-native/src/host_runtime.rs`、`src/hosts/ConnectedHostsPanel.tsx`）
- [x] **多 Host 列表与详情导航（`ClientHostsSection`、`ClientHostDetailPage`）**：展示 Host 列表、连接/断开、保存标签/地址、查看 `serverId`、协议版本与传输方式、移除确认对话框。
- [x] **Active Host 标记与切换交互**：`ClientHostsSection` 已基于 `props.activeHostId` 展示 Active `StatusPill`，`ClientHostsSection`/`ClientHostDetailPage` 均支持可选 `onSwitchHost` 快捷切换当前 Host（`client-host-detail-switch-btn`）。
- [x] **完整状态呈现与延迟探测（Latency Probe）**：`ClientHostsSection` 与 `ClientHostDetailPage` 均已完整区分 `connected`/`connecting`/`reconnecting`/`error`/`disconnected` 状态点与标签；Rust 端新增 `HostRuntime.probeLatency(hostId)`，详情页提供测速按钮（`client-host-probe-btn`）与手动重连按钮（`client-host-connect-btn`）。
- [x] **连接错误横幅与身份/密码恢复（`ClientHostDetailPage`、`transport.rs`）**：`ClientHostDetailPage` 已渲染 `errorMsg() ?? cur.lastError` 并经 `classifyClientHostError` 映射 `hostRefusal.*` / `pairing.*` 错误横幅；遇到 `password_required` / `incorrect_password` 时自动展开内联密码重试输入框（`client-host-password-retry-input`）。
- [x] **非主动断开时的指数退避重连与手动重试（`host_runtime.rs`）**：`ConnectionEvent::Disconnected` 在 `wants_connection == true` 且非认证/Pin 拒绝错误时进入 `Reconnecting` 并按指数退避（3s/6s/12s/24s/30s）自动重连，同时提供 `HostRuntime.reconnect(hostId)` 取消退避立即重试（`disconnect()` 递增 `conn_gen` 并终止退避）。

---

## 二、设备配对、加密同步与访问治理

### 2.1 配对邀请生成、兑换与 URI/QR 处理
- [x] **Daemon 访问控制服务（`crates/lyrel-daemon/src/access.rs`、`ws_access_rpc.rs`）**：支持 `access.policy.set`（开放模式、邀请模式、不可逆 `relayRequiresAuth` 单向锁存）、`access.invitation.create/list/revoke`（`new_account` / `existing_account`、9 项显式细粒度权限展开、单次兑换、TTL 上限）、账号/凭证更新与吊销、实时会话驱逐（`active_sessions.evict_*` + `daemon.clients.changed`）。
- [x] **Relay / Noise NK 加密通道与安全边界（`crates/lyrel-daemon/src/relay_transport.rs`、`crates/lyrel-crypto/*`）**：强制 `security=protected`（Noise NK + ChaCha20-Poly1305 AEAD + 2B length prefix/binary ciphertext），拒绝任何明文或降级握手（Close `4002` / `4003`），并在 `SecureStore` 验证 per-Daemon 公钥 Pin。
- [x] **客户端配对覆盖层（`src/devices/PairingInvitationOverlay.tsx`、`AddHostPairingPanel.tsx`、`SecurityRejectionAlert.tsx`）**：支持 Owner/Collaborator/Viewer 预设展开 9 项权限、生成 QR Data URL 与复制链接、粘贴链接 / 解码 QR 图片 / 移动端相机降级提示、脱敏错误展示、以及 `1008` / `4002` / `4003` / pin mismatch 阻断告警。
- [x] **配对浮层关闭后的状态清理**：`PairingInvitationOverlay` 关闭时已同步清理 `copiedKey`、`formError` 与 `actionNotice`。

### 2.2 Host 密码管理、策略开关与实时会话同步
- [x] **Daemon Host 密码后端与策略（`access.rs`、`ws_access_rpc.rs`）**：支持设置、修改、移除 Host 密码（bcrypt/scrypt 校验、72 字节上限、最短 8 字符、防爆破限流 `PasswordAttemptLimiter`），并在修改/移除时按规则驱逐仅凭密码认证的在线会话。
- [x] **密码对话框响应式渲染与提示补齐（`src/devices/DaemonPasswordDialog.tsx`）**：已使用 `{() => props.configured ? ... : ...}` 包裹当前密码输入框、移除密码按钮与变更提示（`devices.password.intro.change` / `set`），动态切换 `configured` 时完整重绘。
- [x] **设置/移除密码及访问策略变更后的会话同步（`src/devices/DevicesGovernanceSection.tsx`、`host_runtime.rs`）**：`handleSetPassword` 后会显示驱逐会话计数提示并调用 `await refreshAll()` 刷新客户端列表；`host_runtime.rs` 已转发 `access.accounts.changed` -> `accessAccountsChanged`，`DevicesGovernanceSection` 同时监听 `daemonClientsChanged` 与 `accessAccountsChanged`。
- [x] **Relay 与 Tailscale 状态展示与控制（`src/devices/RelayRow.tsx`、`TailscaleRow.tsx`、`crates/lyrel-daemon/src/tailscale_listeners.rs`）**：支持 opt-in Relay TLS/publicUseTls 配置、Tailscale 可用性/地址复制/开关及“经 Tailscale 连接时关闭二次确认”防误断。

---

## 三、PR / Forge 集成

### 3.1 多 Forge 识别、认证感知与安全探针
- [x] **5 品牌识别与兼容镜像（`crates/lyrel-daemon/src/forge/*`、`src/forge/registry.ts`）**：支持 `github`（含 GHES）、`gitlab`（含自建 GitLab）、`gitea`、`forgejo`、`codeberg`，保留 `status.forge` 与 `status.github` 兼容镜像，未知域名未登录 CLI 前零匿名探测（`probeBlocked`）。
- [x] **`pr_status` 认证状态识别（`crates/lyrel-daemon/src/forge/github.rs`、`gitlab.rs`、`gitea.rs`、`mod.rs`）**：新增 `is_unauthenticated_cli_error`，在 CLI 缺失（`CliUnavailable`）或返回未登录错误、以及 `pull_request.is_none()` 且当前 Host 不在 `auth_hosts` 时正确将 `authenticated` 置为 `false`。

### 3.2 Change Request 面板行为与错误恢复（`src/forge/ChangeRequestPanel.tsx`）
- [x] **PR/MR 基础能力**：查看 PR/MR 状态（Open / Draft / Merged / Closed）、CI Checks 展开详情（含 `traits`: `manual` / `action_required` / `warning`）、DiffView 跳转、创建 PR/MR、Approve、Merge（merge / squash / rebase + deleteBranch）、Auto-merge 开关、`forge_checkout` 搜索与检出（branch-off / check-out）、Merge 后自动归档与撤销。
- [x] **未登录 Host 的登录指引横幅（`src/forge/ChangeRequestPanel.tsx`）**：即使 `st.error` 为空，只要 `st.authenticated === false` 或 `st.probeBlocked` 均会渲染 `forge-unauthenticated-banner` / `forge-error-banner` 与 `forgePanel.panel.signInHint`（`gh auth login` / `glab auth login` / `tea login add`）。
- [x] **Forge Checkout 状态联动与 Timeline 错误恢复**：`ChangeRequestPanel.tsx` 已安全订阅 `HostRuntime.onCheckoutStatusUpdate`（带 `disposed` 清理）触发刷新，并在 `forge-timeline-error` 旁增加 `forge-timeline-retry-btn` 重试恢复按钮。
- [x] **Fork 上游 `forgeWeb` 展示**：头部 `forge-web-ref` 已展示 `formatForgeWebRef(st)`（如 `upstream/core#42`）。

---

## 四、本轮如需新增的 i18n Key 建议清单

> 根据文件所有权约束，本轮不直接修改 `locales/en.yml` 与 `locales/zh-CN.yml`；以下为补充状态展示与交互时建议后续同步补入词库的新 key（本轮 UI 中先复用既有词库 key，必要时通过既有带参数模板或安全 fallback 文本呈现）：

1. `hosts.detail.probeLatency` — `"Probe latency"` / `"探测延迟"`（本轮先使用 `common.actions.reload` / `devices.details.status` 组合展示）
2. `hosts.detail.latencyValue` — `"%{ms} ms"` / `"%{ms} 毫秒"`（已有 `ClientHostsPage.tsx` `formatLatency`）
3. `hosts.detail.reconnectNow` — `"Retry connection"` / `"重试连接"`（本轮先复用 `common.actions.retry`）
4. `hosts.detail.activeHostBadge` — `"Active"` / `"当前使用"`（本轮先复用 `settings.clientHosts.activeRoute`）
5. `hosts.detail.switchHostAction` — `"Use this host"` / `"设为当前 Host"`（本轮先复用 `settingsNav.switchHost`）
6. `forgePanel.panel.forkTarget` — `"Target repository: %{repo}"` / `"目标仓库：%{repo}"`（本轮暂通过既有 `forgePanel.panel.openInBrowser` 与副标题安全拼接展示）
