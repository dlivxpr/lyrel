# 端到端加密 Relay（Noise NK）、设备扫码配对、Connected Hosts 跨机编排与 Paseo Hub 集成

Type: grilling
Status: resolved
Blocked by: 01, 03, 06, 11

## Question

如何在纯 Rust 中实现零知识加密 **Relay**（`Noise_NK_25519_ChaChaPoly_SHA256`）与二维码 **Device** 配对、**Daemon** 到 **Daemon** 的 **Connected host** 通道复用与跨机子代理订阅，以及 **Paseo Hub** 出站注册、权限授予与触发器即代码工作流？

### 职责边界与参考基线

- **接管模块**：`paseo/packages/relay/src/**`、`paseo/packages/server/src/server/{relay-transport.ts,connected-hosts/,hub/,network-tunnel/}`、`paseo/packages/protocol/src/{connection-offer*.ts,invite-links.ts,device-auth-transcript.ts,host-target.ts,hosts.ts,binary-frames/host-route.ts,network-tunnel/}`、`paseo/packages/app/src/{devices/,tunnels/,authentication/}`，以及 `paseo/docs/{relay-endpoint-security.md,connected-hosts.md,hub.md}`、`paseo/SECURITY.md`。
- **前置依赖**：[Paseo v0.22.4 Wire 协议、二进制帧与 SQLite 存储全景调研](./01-research-paseo-wire-protocol-and-sqlite-schema.md)、[Terminal Worker、Git/Worktree/Forge 与 Daemon 后台子系统调研](./03-research-terminal-worker-git-forge-and-daemon-subsystems.md)、[Rust Daemon 核心运行时、$LYREL_HOME SQLite 存储、权限模型与监督进程生命周期](./06-rust-daemon-core-storage-and-auth.md)、[客户端连接运行时、ext/lyrel-native 单一拥有者状态边界与本地 Replica Cache 架构](./11-client-host-runtime-state-ownership-and-replica-cache.md)。

### 本单待决定的核心架构/设计问题

1. **共享纯 Rust `lyrel-crypto` Noise `NK` 实现（兼容 `wasm32`）**：基于审计过的密码学 crate（如 `snow` 或 `x25519-dalek` + `chacha20poly1305` + `sha2` + `hmac`）实现 `Noise_NK_25519_ChaChaPoly_SHA256`（prologue `paseo-relay-e2ee/1`）、65513 字节分片 `protected-records`、参数协商（`binaryCiphertext`）、重试缓存与防重放计数器；通过 Paseo 现有 `nk-25519-chachapoly-sha256.json` 测试向量 100% 验证。
2. **防降级 Pinning、准入与 Legacy 模式取舍**：默认开启 `daemon.relay.requireProtectedSecurity: true`（拒绝 legacy NaCl `box`）；确认是否仍需为极老客户端提供显式 `false` 回退开关（如保留则隔离在独立模块并记录安全限制）；落实客户端按 **Daemon** 公钥 pin `minimumSecurityMode: "protected"` 及关闭码 `1008`/`1011`/`4002`/`4003` 的精确行为。
3. **Relay 连接、自托管配置与二维码 **Device** 配对**：支持配置官方/自托管 `getpaseo/paseo-relay` 地址（含 `useTls` / `publicUseTls` 独立开关）、仅在用户配对授权后启动出站 Relay 连接；设计 **Devices** 管理页面（生成带 `security=protected` 的二维码/链接 **Pairing invitation**、权限预设 Owner/Operator/Viewer 展开为显式 grants、撤销设备、Mobile 相机扫码桥接与 Desktop 手动粘贴回退）。
4. **Connected hosts（Daemon-to-Daemon 通道复用）**：实现 `hosts.json`（`0600` 原子写）管理、单一物理链路复用多虚拟会话（文本信封带 channelId + `host-route` 零拷贝二进制路由，总帧上限 100 MiB）、pinned identity 校验、双向权限交集（绝不允许第二跳和反向隐式授权）、`route:<principal>:<serverId>:<producer>` 溯源限定名，以及 SQLite 持久化跨机 `agent_subscriptions`（重启恢复与退避重试）。
5. **Paseo Hub 出站集成与 Triggers-as-Code**：实现 `hub connect/login/disconnect/logout/permissions` 独立身份（人类 CLI 登录 vs **Daemon** 关系凭据）、`hub.execute` 授权边界、断线退避与 `4403` 永久吊销；支持 `.lyrel/triggers/`（兼容 `.paseo/triggers/`）校验、部署与导出工作流。
6. **`network-tunnel` 传输与安全限流**：定义内置通用隧道帧（供远程 Browser SOCKS5 代理等复用）的流控、通道上限与溢出只关闭单通道语义。

### 约束与交付出口

- **约束**：遵循 [ADR-0001](../../../docs/adr/0001-full-stack-rust-daemon-with-paseo-wire-compatibility.md)；密钥清零（`zeroize`）、`0600` 权限、防日志泄漏；不自建多租户 SaaS `paseo-relay` 或 Cloud 后端（验证使用协议 fixture 或隔离的本地测试 relay）。
- **交付出口**：产出 `crates/lyrel-crypto` 接口与向量测试计划、Connected Hosts 路由/背压状态机、Pairing/Devices 跨端交互规格及 Hub 关系生命周期文档。

## Answer

用户已全部同意推荐项（Q1–Q6），锁定如下架构与安全契约：

1. **共享纯 Rust `crates/lyrel-crypto`（`wasm32`-clean）**：
   - 基于经过审计的纯 Rust 密码学 crate 实现 `Noise_NK_25519_ChaChaPoly_SHA256`（prologue `paseo-relay-e2ee/1`），与 `crates/lyrel-protocol` 一同保持零系统依赖、`wasm32-unknown-unknown` 可编译。
   - 落实 `protected-records` 单帧上限 `65513 B` 分片重组防 OOM、参数协商（`binaryCiphertext`）、重试缓存与单调防重放计数器，关键密钥材质使用 `zeroize` 及时清零且禁止写入日志。
   - 以 Paseo `v0.22.4` 既有 `nk-25519-chachapoly-sha256.json` 测试向量做 100% 往返与异常边界校验。

2. **移除 Legacy NaCl `box` 与防降级 Pinning**：
   - 直接放弃 legacy NaCl `box` 协议与 `requireProtectedSecurity: false` 回退开关，全栈强制 `protected` 安全模式（简化协议面并消除降级攻击面）。
   - 客户端按 **Daemon** 公钥持久化 pin `minimumSecurityMode: "protected"`，严格落实关闭码 `1008` / `1011` / `4002` / `4003` 的拒绝、提示与重配对行为。

3. **Opt-in 自托管 Relay 与跨端二维码 Device 配对**：
   - 支持配置官方或自托管 `getpaseo/paseo-relay` 地址（独立 `useTls` / `publicUseTls` 开关），仅在用户完成配对授权后才发起出站 Relay 连接。
   - **Devices** 管理面支持生成带 `security=protected` 的二维码与邀请链接（**Pairing invitation**），提供 Owner / Operator / Viewer 权限预设并展开为显式 `grants`，支持单设备撤销与二次确认（`AlertDialog`）。
   - 跨端扫码：Mobile 经 `ext/lyrel-native` 桥接原生相机扫码；Desktop / Web 支持粘贴邀请链接与二维码图片解码回退。

4. **Connected Hosts（Daemon-to-Daemon 单物理链路复用）**：
   - `hosts.json` 以 `0600` 权限原子写入（遵守 `atomic_fs` 规范）。
   - 单一物理链路复用多虚拟会话：文本信封携带 `channelId` + 零拷贝 `host-route` 二进制帧路由（总帧上限 `100 MiB`）。
   - 强制 pinned identity 校验与双向权限交集：禁止第二跳转发与反向隐式授权；溯源标识统一为 `route:<principal>:<serverId>:<producer>`。
   - 跨机 `agent_subscriptions` 持久化到 SQLite，支持 Daemon 重启后恢复与退避重试。

5. **Paseo Hub 出站集成与 Triggers-as-Code**：
   - 维护独立双身份（人类 CLI 登录态 vs **Daemon** 关系凭据），采用纯出站直连模式，默认授予零权限并按显式配置下发 `hub.execute` 边界。
   - 完整实现 `hub connect/login/disconnect/logout/permissions` 生命周期；精确区分 `4403` 永久吊销与可重试断线退避。
   - 支持 `.lyrel/triggers/`（兼容读取 `.paseo/triggers/`）的校验、部署与导出工作流。

6. **`network-tunnel` 流控与实时吊销**：
   - 内置通用 `network-tunnel`（供远程 Browser SOCKS5 代理等复用）采用 `16 B` 流控头、单通道配额与并发通道上限；缓冲区溢出只关闭对应单通道，不影响同链路其余会话。
   - 权限撤销即时生效并触发 `4401` 实时断开。

- 已同步在 [DESIGN.md](../../../DESIGN.md) Motion Inventory 登记 `Devices, Pairing & Connected Hosts` 行；验证仍以隔离的本地测试 relay 与协议 fixture 执行，不自建多租户 SaaS `paseo-relay` 或 Cloud 后端。
