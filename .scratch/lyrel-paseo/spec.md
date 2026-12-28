# Lyrel Phase 1 总装蓝图（Paseo `v0.22.4` → 原生 NSH + 纯 Rust 全栈重构）

> **状态**：规划已定稿（22/22 Wayfinder 票据全部 `resolved`），可直接移交逐片实施。
> **参考基线**：`getpaseo/paseo` `v0.22.4`（commit `bc54926e5`，`Apache-2.0`）。
> **技术栈**：NSH `0.11.0`（`TSX + Rust nshm` 全端客户端：Desktop `windows`/`macos`/`linux`、Mobile `ios`/`android`、自托管 `web`）+ 单一纯 Rust 多角色二进制 `lyrel`（CLI / **Daemon** / 独立 **Terminal worker**）。
> **隔离纪律**：Lyrel 全程使用 `$LYREL_HOME`（默认 `~/.lyrel`）与默认端口 **`6789`**；严禁触碰、重启或修改 `~/.paseo` 与端口 `6767`。

## 权威文档索引

- 领域术语表：[GLOSSARY.md](../../GLOSSARY.md)
- 设计系统与 Motion Inventory：[DESIGN.md](../../DESIGN.md)
- Wayfinder 决策地图：[map.md](./map.md)
- 架构决策记录（ADR）：
  - [ADR-0001：全栈 Rust Daemon 并保持 Paseo Wire 协议兼容](../../docs/adr/0001-full-stack-rust-daemon-with-paseo-wire-compatibility.md)
  - [ADR-0002：混合模式 NSH 客户端与单一多角色后端二进制](../../docs/adr/0002-mixed-nsh-client-and-single-multirole-backend-binary.md)
  - [ADR-0003：零 Node.js 直连 Rust Provider 传输](../../docs/adr/0003-direct-rust-provider-transports-without-nodejs.md)
  - [ADR-0004：21 个内置插件纯 Rust 化与 Lyrel 原生插件契约](../../docs/adr/0004-rust-builtins-and-lyrel-native-plugin-contract.md)
  - [ADR-0005：工作区隔离与纯 Rust 协议缝](../../docs/adr/0005-workspace-isolation-and-pure-rust-protocol-seam.md)
- 一手源码调研报告：
  - [01：Wire 协议、二进制帧与 SQLite 存储](./research/01-paseo-wire-protocol-and-sqlite-schema.md)
  - [02：Agent Providers 传输协议与 21 个内置插件](./research/02-provider-transports-and-builtin-plugins.md)
  - [03：Terminal Worker、Git/Worktree/Forge 与 Daemon 子系统](./research/03-terminal-worker-git-forge-and-daemon-subsystems.md)
  - [04：NSH `0.11.0` 能力边界与 Paseo 客户端全界面映射](./research/04-nsh-011-capabilities-and-paseo-ui-surface-mapping.md)

---

## 1. 总体架构与工作区拓扑

### 1.1 两层 6-Crate 工作区拓扑（Ticket 05, [ADR-0002](../../docs/adr/0002-mixed-nsh-client-and-single-multirole-backend-binary.md), [ADR-0005](../../docs/adr/0005-workspace-isolation-and-pure-rust-protocol-seam.md)）

- **根 Cargo Workspace**（`Cargo.toml`）：`members = ["crates/*"]`，`exclude = ["ext/lyrel-native", ".nsh", "paseo"]`。
- **`ext/lyrel-native`**：保持独立 `[workspace]`（NSH 生成的 `.nsh/rust/Cargo.toml` 也是独立 workspace），通过相对路径依赖 `../../crates/{lyrel-protocol,lyrel-crypto}`。

| Crate | 层级 / 平台约束 | 职责边界 |
| --- | --- | --- |
| `crates/lyrel-protocol` | 共享 / `wasm32`-clean（零 `nsh-core`/`tokio` 依赖） | 强类型 DTO、Session RPC 两阶段分发、封闭枚举、`NegotiatedSessionCaps`、Sans-I/O `FrameTransport` (`0x31`)、6 类零拷贝二进制编解码器、Golden Fixtures |
| `crates/lyrel-crypto` | 共享 / `wasm32`-clean（零系统依赖） | 纯 Rust `Noise_NK_25519_ChaChaPoly_SHA256`、`protected-records`（`65513 B` 分片）、防重放计数、`zeroize`、向量校验 |
| `crates/lyrel-workflows` | 共享 / `wasm32`-clean | 零闭包 IR/DSL/YAML 工作流校验与执行引擎 |
| `crates/lyrel-daemon` | 原生后端 | Supervisor + Worker Daemon、SQLite、Auth/Permissions、Directory/Workspace/Git/Forge、AgentManager/Providers、MCP/Tunnels/Usage、Relay/Connected Hosts/Hub、Schedules/Speech/Plugins、自托管 Web SPA |
| `crates/lyrel-terminal-worker` | 原生后端 | 自拷贝版本化独立 PTY Worker、`alacritty_terminal` Headless VT、分片回放与隔离背压 |
| `crates/lyrel-cli` | 原生后端 | 单一二进制 `lyrel` 入口（`clap` 18 组子命令 + 顶级别名 + `--daemon`/`--terminal-worker` 角色分发） |
| `ext/lyrel-native` | NSH nshm（`#[cfg]` 隔离原生 crate 与 `wasm32`） | `HostRuntimeController`、LocalTransport（UDS/Named Pipe/SSH）、`ReplicaCache`（SQLite/IndexedDB）、`SecureStore` + Ed25519、Desktop 原生 `WebView`、三端 `AudioEngine` + `KeepAwake`、Mobile QR 扫码 & APNs/FCM Token、SVG 校验 |

### 1.2 单写者状态所有权矩阵（Ticket 11）

- **`ext/lyrel-native`（Rust 单一写者）**：网络连接与重连状态机、Noise `NK` E2EE、Directory/Timeline 同步、设备密钥与凭据、`ReplicaCache`、本地 Daemon 托管生命周期、原生音频与原生 WebView 会话。
- **TSX（`App.tsx` + `src/` 单一写者）**：页面路由（`src/router.ts`）、窗口/Dock/Sheet 布局、表单与 **Composer** 瞬态草稿、筛选/排序偏好、国际化词条与主题切换。
- **通信缝**：纯能力 `LyrelApi` + 只读访问器/事件订阅；跨边界严禁双写同一份状态。

---

## 2. 协议层、加密与兼容性契约

### 2.1 `lyrel-protocol` 演进与零拷贝契约（Tickets 01, 05）

- **两阶段 Tag 分发**：按领域拆分为 18 个子枚举并用 `Box<T>` 控制栈大小，覆盖 Paseo `v0.22.4` 全部 34 项 `CLIENT_CAPS`、159 项 `server_info.features` 与 286/322 条 Session RPC。
- **未知值演进纪律**：封闭枚举 + `SkipUnknownVec<T>`；**仅 `browser.automation.execute.request`** 执行严格未知字段拒绝。
- **能力协商**：`NegotiatedSessionCaps` 严格绑定物理源 Socket（跨重连绝不继承旧协商值）。
- **二进制帧与多路复用**：Sans-I/O `FrameTransport`（opcode `0x31`）与 6 类零拷贝 `bytes::Bytes` 二进制帧编解码器（含 `0x20`–`0x2f` 插件订阅与 `host-route`）。
- **配置双模型**：分离 `ProjectConfigWire`（原始外部 JSON）与 `ProjectConfigNormalized`（归一化强类型）。
- **Golden Fixtures**：在 `crates/lyrel-protocol` 内维护自包含 `v0.22.4` 线协议回归样例。

### 2.2 端到端加密与防降级（Ticket 17）

- `Noise_NK_25519_ChaChaPoly_SHA256`（prologue `paseo-relay-e2ee/1`），`protected-records` 单帧上限 `65513 B` 防 OOM，支持 `binaryCiphertext` 参数协商、重试缓存与防重放计数器；密钥材质强制 `zeroize` 且禁写日志。
- 以 `nk-25519-chachapoly-sha256.json` 测试向量 100% 验证。
- **彻底移除 legacy NaCl `box` 与 `requireProtectedSecurity: false` 回退开关**；客户端按 **Daemon** 公钥持久化 pin `minimumSecurityMode: "protected"`，严格落实关闭码 `1008` / `1011` / `4002` / `4003` 的拒绝与重配对语义。

### 2.3 历史 `COMPAT` 垫片到期窗口

| Compat 项 | 兼容说明 | 计划到期日 |
| --- | --- | --- |
| `lyrel worktree` CLI alias | 隐藏命令别名，映射到 `lyrel workspace` | `2027-01-17` |
| `status.github` | 旧 Forge 状态字段别名 | `2027-01-17` |
| `schedule.everyMs` | 旧周期调度字段别名 | `2027-01-17` |
| `POST /mcp/agents` | 外部 MCP 旧路径别名（隧道隔离监听器不含此路径） | `2027-06-14` |

---

## 3. 纯 Rust 后端子系统全览

### 3.1 Daemon 核心运行时、SQLite 与权限（Ticket 06）

- **Supervisor + Worker 私有 IPC**：POSIX `0700` UDS（遵守 macOS `103 B` / Linux `107 B` `sun_path` 预算与网络盘回退）；Windows owner-only Named Pipe（限制当前用户 DACL）。
- **单实例与防陈旧锁**：`lyrel.pid` 记录 `bootId`、`5_000 ms` 容差与 `30 s` 心跳；默认 `$LYREL_HOME`（`~/.lyrel`）、默认端口 **`6789`**。
- **SQLite 存储**：`rusqlite`（bundled），单写者线程 + 只读连接池 + 独立 `WalCheckpointer` 线程；11 模块 / 28 表 schema、只读 `min_reader_version` 门禁、`atomic_fs`（Windows `250 ms` 重试）。
- **HTTP/WS 管线**：`tokio` + `axum` 固定中间件顺序：`isHostnameAllowed`（DNS-rebinding）→ 外部 `/mcp`（带 `Origin` 硬拒 `403`）→ `/_internal/mcp/agents` & `/api/terminal-activity` → `/ws` → auth/CORS/自托管 SPA fallback。
- **连接与订阅**：`45 s` lease（`10 s` 检查）、`64 MiB` 出站高水位、`SourceId`/`DeliveryProof`/`CancellationToken` 强类型 `owned_subscriptions`。
- **权限与准入**：集中式 `AuthorizationService`（9 个语义权限，操作枚举而非字符串）、5 步准入顺序、`PasswordAttemptLimiter`（`argon2id` + `bcrypt` 兼容，队列满返回 `1013`）。
- **同步与幂等**：Directory Sync（`max_tombstones = 5_000`、`256` 环形历史）、`workspace-labels` 2PC 恢复、14 天幂等回执（绝不删除 pending/in-flight）。
- **进程管理**：弃用 Node `process-launcher`，统一原生 `shell: false` spawn + `ManagedProcessLedger`（仅凭账本清理，禁泛化进程名扫杀）+ Daemon 专属出站代理环境。

### 3.2 独立进程 Terminal Worker 与 VT 引擎（Ticket 07）

- 自拷贝版本目录 `$LYREL_HOME/terminal-worker/<ver>-<hash>/` + 短命 `--launch` Launcher 脱离 Supervisor 进程树（Windows 脱离 kill-on-close Job），解决全平台（含 Windows）更新锁 exe 文件与终端保活。
- 双文件状态记录：`<pid>.json`（worker 自写）与 `closing-<recordId>.json`（外部关闭标记，物理隔离）。
- 本地 IPC：`4 B u32 BE len + 1 B kind`（JSON 冻结控制信封 + 原始二进制 PTY 流）；N/N-1 排水策略，最多同时运行 2 个 Worker。
- `VtEngine` trait 默认纯 Rust `alacritty_terminal`（`10k` 行 / `16 MiB`、每终端 `catch_unwind` 隔离、Windows ConPTY `resizePullScrollback = false`）。
- 流控：`5 ms` coalescer（保留末块 revision）、`64 KiB` 分片回放、`4 MiB` 单连接隔离背压。
- Fail-open `lyrel hooks` 与 NSH `Terminal` `claim`/`update` 尺寸仲裁。

### 3.3 Agent Runtime、Timeline 与零 Node.js Providers（Ticket 08, [ADR-0003](../../docs/adr/0003-direct-rust-provider-transports-without-nodejs.md)）

- 窄 `ProviderClient` / `AgentSession` trait + `AgentManager` 双串行车道（`enqueueLifecycleMutation` 与前景替换车道）。
- `AgentTimeline` SQLite/内存双后端：真实序列化 JSON UTF-8 字节截断（工具调用 `64 KiB`、item `256 KiB`、插件卡片 `64 KiB`）、Append-only `{ seq, retireFromSeq }` Rewind、Mid-run Fork 克隆跨边界运行中工具调用为 `running`。
- **零 Node.js Provider 矩阵**：
  - Direct：Claude（直连 `stream-json`，含 60s stdin-close 退出保护以保障 OAuth 刷新、`perTaskStopAffordance`、`CLAUDE_AGENT_SDK_VERSION`）、Codex（`128 MiB` 行缓冲、`thread/fork` 替代 `0.156.0` 移除的 `thread/rollback`）、OpenCode v1/`v2 >= 2.0.10`（loopback HTTP 桥 + 最小 ESM 桥接目录由 OpenCode 自身加载 + `permission.assert`）。
  - 共享 `JsonlRpcProcess`：Pi、OMP（`loadMode: "essential"`、`parentSession` rewind、共享 daemon 禁 tree-kill）。
  - 共享 `AcpClient`：Copilot、Cursor、Kimi、Kiro、Trae、7 个原内置插件 ACP（Antigravity/FX/Goose/Hermes/Hoplite/Mistral Vibe 等）与自定义 ACP。
  - 其他：Muse MSP（`muse serve`）、Mock（确定性流式/权限/Rewind 压测）。
- 统一 `LyrelToolCatalog` / `ToolPolicy`（`unmatched: "deny"` 且拒绝消息非空，子代理不继承 `preapproved`）。
- 快照刷新：Direct 30min 错峰后台刷新、ACP 默认 `on_demand`（跨重启落盘 + `provider_snapshot_references` hash 去重）。

### 3.4 Projects / Workspaces / Git / Forges（Ticket 09）

- `prj_<16 hex>` ID、非递归 `.git` canary 观察器（`5 s → 60 s` 退避轮询）与按 `resolvedCwd` 键控的内存 `WorkspaceGitRuntimeStore`。
- Workspace kind 与 Isolation 解耦、内置纯 Rust `.worktreeinclude`（`core.fsmonitor=false`、拒目标 symlink、CoW 优先）、`lyrel.json`（兼容 `paseo.json`）`stale_project_config` 乐观锁与 `ScriptHealthMonitor`（`3s/500ms/5s/2`）。
- 3 类 `WorkspaceBacking` + `refs/lyrel/kept-commits/<sha>` 归档保护。
- 平台分离 `FileObserverService`：Linux 目录级 `inotify` + 配额（禁递归每文件 watch）；Windows/macOS 250k inventory + Windows 删目录防 `rename` CPU 死循环。
- `git` CLI（`shell: false`）承担写操作/Hooks/凭据；`256 KiB` 批量二进制 `diff`；`file-transfer` 硬拒 `$LYREL_HOME` 密钥与 `client-keypair.json*`。
- Discovery/Retrieval 搜索分离（Windows 禁用目录 mtime 缓存）。
- 5 品牌 3 家族 `ForgeService`（禁匿名探测自托管主机）+ 五重门 `auto-archive-on-merge`。

### 3.5 Relay / Connected Hosts / Hub / `network-tunnel`（Ticket 17）

- Opt-in 官方/自托管 `getpaseo/paseo-relay`（独立 `useTls`/`publicUseTls`），仅授权后发起出站连接；**Devices** 配对生成 `security=protected` 二维码/邀请链接（Owner/Operator/Viewer 展开为显式 `grants`）。
- Connected Hosts：`hosts.json`（`0600` 原子写）、单物理链路复用多虚拟会话（文本信封带 `channelId` + 零拷贝 `host-route` 二进制帧，上限 `100 MiB`）、pinned identity + 双向权限交集（严禁二跳与反向隐式授权）、`route:<principal>:<serverId>:<producer>` 溯源、SQLite 持久 `agent_subscriptions`。
- Hub 出站集成：双身份分离（人类 CLI vs Daemon 凭据）、默认零权限、显式 `hub.execute`、`4403` 精确区分（权限不匹配提示修复并退避重连 vs 其余永久吊销）、`.lyrel/triggers/`（兼容 `.paseo/triggers/`）。
- `network-tunnel`：`16 B` 流控头、并发上限、单通道溢出不影响兄弟会话、`4401` 实时吊销、完整 SSRF/IMDSv2 过滤（`169.254.0.0/16`、`100.100.100.200/32`、`fe80::/10`、`fd00:ec2::254/128`、`::ffff:0:0/96`、`metadata.google.internal`/`metadata.goog`）。

### 3.6 外部 MCP Server、内置隧道与 11+3 Usage（Ticket 18）

- `/mcp` 主端口挂于 DNS-rebinding 后与 CORS 前（带 `Origin` 硬拒 `403`、非 `POST` 返回 `405`、禁用返回 JSON `404` 不回退 SPA）；启用公网隧道时额外在 `127.0.0.1:0` 起独立临时 listener **仅暴露 `/mcp` 与 `/oauth/*`**；`publicUrl` 须 `https`（loopback 允许 `http`）、未知 Host 返回 `421`、严禁暴露 `heartbeat`/`voice`/`browser_*`。
- 双开关 `bearerTokens`（默认 `true`）与 `oauth`（默认 `false`），隧道开启时禁同时关闭；`pmcp_<16hex>_<43base64url>` SHA-256 常量时间校验（上限 `200`、`last_used_at` 1/min、拒 NUL）；OAuth 2.1 PKCE `S256` 无状态 HMAC `client_id`（`mcp_server_oauth_keys` 损坏返回 `503`）、auth code `60s`/`100` 无 refresh token、`ddd-ddd`（`3min`/`20`）与 `XXXXX-XXXXX` Crockford base32（`10min`/`10`）审批码、`access.manage` 防越权。
- 纯 Rust 内置隧道（`shell: false` + `ManagedProcessLedger`）：`cloudflared-tunnel`（仅 quick tunnel，排除 `api.trycloudflare.com`）与前台 `tailscale-funnel`（**严禁 `--bg`**，端口池 `[443, 8443, 10000]`）。
- 统一只读 `UsageSource` trait（11 个独立 + 3 个 Provider 内嵌）：统一出站代理、禁不安全重定向、禁 Token 日志、流式 `usage.list_reports.update` + `.response`。

### 3.7 Automation、Voice、Plugins、CLI & Push（Tickets 16, 19, 20, 21）

- **Automation（16）**：插件就绪后启用的单文件原子 `Schedules`（Loop 收束至 `schedule` + `lyrel-workflows`）、`crates/lyrel-workflows` 引擎、23 个内部 Browser Tools 反向 RPC。
- **Voice & Dictation（19）**：Dictation 默认开（`local`）、Voice mode 默认关；`local`（`sherpa-onnx`：Parakeet STT / Sherpa TTS / Silero VAD `silero_vad.onnx`）隔离于独立 Worker 子进程；`dictation-stream-manager`（`seq` 乱序重组、`15s` 自动分段、静音阈值 `300`、动态 finish 超时上限 `5min`）。
- **Plugins（20, [ADR-0004](../../docs/adr/0004-rust-builtins-and-lyrel-native-plugin-contract.md)）**：`lyrel-plugin.json`（纯 argv `build`、禁占 21 内置 ID、`pluginsEnabled` 默认 `false`、`required: true` 失败关闭、卸载保留 `<LYREL_HOME>/plugin-data/<pluginId>`）；服务端独立受控子进程（`plugin:<id>` + 语言无关二进制 IPC + 官方 `lyrel-plugin-sdk` + 1:1 覆盖 27 Hooks、单值 `launchWrap` fail-closed、仅顶层字节 `0x20`–`0x2f` 订阅、`WorktreeManagers` `120s`、双令牌桶通知）；Managed Sources（`directory`/`git` 预览确认/Open Registry 禁重定向泄密）与严格清洗 overview Markdown。
- **CLI（21）**：`crates/lyrel-cli` 1:1 覆盖 18 个子命令组（`agent`, `daemon`, `workspace`, hidden `worktree`, `project`, `terminal`, `script`, `schedule`, `heartbeat`, `provider`, `usage`, `host`, `hub`, `access`, `auth`, `permit`, `plugin`, `speech status|test-wav`）、16 顶级别名、`clone`/`hooks`/`onboard`（无参默认）与隐式 `<dir>` `open-project`；退出码 `0/1/2/3/4/130`；每 Host 独立密钥存 `$LYREL_HOME/client-keypair.json.hosts/`（`0600` 原子写，Daemon 文件服务硬拒暴露）。
- **Push 通知（21）**：`computeNotificationPlan`（`PRESENCE_THRESHOLD_MS = 180_000`，绝不让心跳门控 `agent_stream`）、Focus 抑制、未读 `finished` 去重、`hidePreviews` 服务端脱敏、Mobile APNs/FCM + `{ kind: "plugin", pluginId }` 过滤 + 冷启动等待 **Directory** 就绪。

---

## 4. NSH `0.11.0` 跨端客户端架构与设计系统

### 4.1 设计系统与 `src/ui/`（Ticket 10, [DESIGN.md](../../DESIGN.md)）

- 32 核心 NSH Token + ADE 扩展状态/Diff/Mode Token，Desktop Liquid Glass / Windows Mica / 自绘 `TitleBar`，双交互密度（Desktop/Web vs Mobile）。
- 三条红线：`src/pages/` 仅组合 `src/ui/` 与布局原语；`src/ui/` 1:1 包装 `nsh/base`；单向依赖绝不回引 pages/store。配 `src/ui/` Gallery 深浅色校验页。
- 图标三件套：Lucide UI 图标、构建期预处理 `material-icon-theme` 文件图标、经 `ext/lyrel-native` 安全校验的 Provider 图标；`nsh/i18n` 维持 `locales/en.yml` 与 `locales/zh-CN.yml` 100% 对等。

### 4.2 连接运行时、壳层与产品表面（Tickets 11–21）

| 领域 | 核心 NSH / Native 设计 |
| --- | --- |
| **HostRuntime & Cache (11)** | 5 候选传输、`desktopManaged` vs attach-only、`10s` ping + 双 `5s` 唤醒快连、`DAEMON_CONNECTION_LOST (outcome: "unknown")` 不重放非幂等写；Native SQLite / Web IndexedDB `ReplicaCache`（软上限 `128 MiB`、单调 seq 防覆盖）；每 Host `SecureStore` Ed25519 |
| **Shell & Actions (12)** | Desktop 自绘 `TitleBar` + `singleInstance` 多窗口 + `DockArea`；Mobile 平板 `SplitView` / 手机三栏手势 + 单一全局 `Sheet` 栈；`src/router.ts` 不透明 ID 路由；单一 `src/actions/registry.ts` 命令总线 + `keymap` |
| **Agent Timeline (13)** | 虚拟化 `List`（行内零持久化 signal、`maintainVisibleContentPosition`、`pane-find`）、Rust `16–32ms` delta 合并 + `TextView` 流式揭示、原生动效零 JS 帧循环、同类工具分组 + `measureScrollPosition()` 折叠锚定、有序权限/区分跳过取消问答卡、Fork/Rewind 脚部 |
| **Composer (14)** | `src/composer/` 统一基于 `RichEditor`（`@`/`/` 双 `suggestion` + 草稿幂等键）、`DraftOptionsModel` + 一次性解绑 **Agent profile**、7 类 **Attachment tray**、3 条 Track（Queue/Subagents/Tasks）+ 同会话 **Heartbeat** 药丸、Steer/Queue/Interrupt 权限先拒 |
| **Explorer / Diff / Editor / Forge (15)** | 严格 `(serverId, cwd)` vs `workspaceId` 双键控隔离、`Tree` Files/Changes 双树、`DiffView` 行内 Review 草稿注入 **Composer** + 大文件降级、`Editor` 多标签 + `fs.file.update` 冲突横幅、`BranchSwitcher` + AI 提交信息、多 Forge PR/MR 面板 |
| **Browser & Automation (16)** | Desktop `ext/lyrel-native` `#[native_components]` 原生多 Profile / SOCKS5 / OAuth Popup / Guest 键盘隔离（Mobile/Web 诚实降级）、每远程 Host 单 loopback SOCKS5；Scripts/Services 健康联动、Schedules 与 Workflows UI |
| **Devices / Usage / MCP (17–18)** | QR 配对（Mobile 原生相机扫码 / Desktop 与 Web 粘贴及图片解码）、Check usage 总开关、自适应侧栏 Usage 页脚（Skeleton + Pin 本地偏好）、`nsh/base/plot` Usage 模态框（无独立路由）、MCP 设置页与接入片段复制 |
| **Voice & Dictation (19)** | `ext/lyrel-native` 统一 16 kHz PCM16LE `AudioEngine` + `KeepAwake`（Desktop `cpal`+APM / Mobile 原生 `AVAudioEngine` & `AudioRecord` 硬件 AEC / Web `wasm32` `AudioWorklet`）、原生 `AnimatedRef` 波形（零 JS 帧循环）、按住/点击双模式与 Barge-in 双向 Timeline 同步 |
| **Plugins Client (20)** | 双层承载：富交互走 `nsh/extensions` 签名包（`trial` 自动回滚 + `LyrelPluginClientApi`），未签名远端 UI 走声明式 Schema + 严格 CSP 沙盒 `HtmlFrame`；深度冻结 `useLyrel()`、多 Host 去重 + Host Switcher、`(pluginId, sha256)` 缓存 |
| **Onboarding / Web / Packaging (21)** | 可跳过 Onboarding、`lyrel://` 白名单、自动脱敏诊断包、`nsh package --target web` 嵌入或 `--web-dir` 挂载 + 多阶段 Docker（端口 `6789`）、Desktop 携带同版本 `lyrel` sidecar + `nsh/updater`、Mobile 签名与符号表 `<Name>-<target>.map` |

---

## 5. 10 个垂直切片实施路线图（Slice 0–Slice 9）

> 每个 Slice 必须是一个**可独立构建、测试并端到端运行**的里程碑；与 [DESIGN.md](../../DESIGN.md) Motion Inventory 中的 Slice 标记一一对应。

| Slice | 名称与核心目标 | 主要 crate / 目录 | 前置依赖 | 退出标准与关键验证 |
| --- | --- | --- | --- | --- |
| **Slice 0** | **基座与契约**：根 Workspace、`wasm32`-clean 共享包与 `src/ui/` 组件库 | `Cargo.toml`, `crates/{lyrel-protocol,lyrel-crypto,lyrel-workflows}`, `src/ui/`, `locales/` | — | Golden Fixtures 与 Noise `NK` 向量全过；`wasm32` 编译干净；`src/ui/` Gallery 亮暗截图通过 |
| **Slice 1** | **最小端到端闭环 + 壳层实机门禁**：Daemon 核心 + `mock` Provider + 客户端壳层 + Timeline + Composer | `crates/lyrel-daemon`, `ext/lyrel-native`, `App.tsx`, `src/{pages,composer,timeline,actions,router.ts}` | Slice 0 | 临时 `$LYREL_HOME` + 动态端口跑通收发流式消息；核销 Shell/Command/Timeline/Composer Motion Inventory 与实机截图；排查并记录 `longbridge/nsh` 上游问题 |
| **Slice 2** | **真实 Coding Agents + Worktree + Terminal Worker** | `crates/lyrel-daemon` (providers/workspaces), `crates/lyrel-terminal-worker` | Slice 1 | 离线 Fake Executable 合同测试全过；`.worktreeinclude` & `refs/lyrel/kept-commits/` 回归；Terminal 升级保留/4 MiB 背压/`claim`/`update` 实测 |
| **Slice 3** | **代码工作流表面**：Explorer、DiffView、Editor、Forge | `crates/lyrel-daemon` (fs/git/forge), `src/{explorer,diff,editor,forge}/` | Slice 2 | Linux/Win 文件观察器专项测试；`DiffView` 行内 Review 注入 Composer；`Editor` 冲突横幅；Forge 五重门自动归档；核销 Explorer/Diff Motion Inventory |
| **Slice 4** | **安全远连与跨机编排**：Relay E2EE、Pairing、Connected Hosts、Hub、`network-tunnel` | `crates/lyrel-crypto`, `crates/lyrel-daemon`, `ext/lyrel-native`, `src/{devices,hosts}/` | Slice 1–2 | 本地测试 relay 端到端 Noise `NK` 与防降级 close code 测试；Connected Hosts 单链路复用与禁二跳；Hub `4403` 拆分；`network-tunnel` SSRF/IMDSv2 拦截与 `4401` 吊销 |
| **Slice 5** | **外部 MCP、内置隧道与 11+3 Usage 监控** | `crates/lyrel-daemon` (mcp/tunnels/usage), `src/{mcp-server,usage}/` | Slice 1, 4 | `/mcp` `Origin` `403`、`127.0.0.1:0` 物理隔离、PKCE/审批码/限流单测；`cloudflared`/`tailscale` 前台生命周期；11+3 Usage 只读/脱敏/流式；核销 Usage/MCP Motion Inventory |
| **Slice 6** | **内置浏览器与自动化**：多 Profile WebView、23 Tools、Scripts/Services、Schedules、Workflows | `ext/lyrel-native` (webview), `crates/lyrel-workflows`, `crates/lyrel-daemon`, `src/{browser,automation}/` | Slice 2, 4 | Desktop 原生多 Profile/SOCKS5/Popup/Guest 键盘隔离实测；23 浏览器工具反向 RPC；原子 Schedules 与 Workflows 测试；核销 Browser/Automation Motion Inventory |
| **Slice 7** | **语音交互子系统**：三端 `AudioEngine` + Dictation + Realtime Voice | `ext/lyrel-native` (audio), `crates/lyrel-daemon` (speech/dictation), `src/{audio,dictation,voice}/` | Slice 1, 2 | CI 合成 PCM16LE WAV + 乱序/丢包注入全过；`lyrel speech status|test-wav`；独立 `sherpa-onnx` Worker 崩溃隔离；核销 Voice Motion Inventory |
| **Slice 8** | **Lyrel 原生插件系统**：Manifest、子进程 SDK、`nsh/extensions` + `HtmlFrame`、Registry | `crates/lyrel-daemon` (plugins), `crates/lyrel-plugin-sdk`, `src/plugins/` | Slice 1–3 | 示例 Hello/Provider/Panel 插件端到端跑通；`required: true` 失败关闭与单值 `launchWrap` 测试；Registry 防重定向泄密与 SVG 清洗测试 |
| **Slice 9** | **全功能 CLI、通知推送、自托管 Web、Docker 与全平台发布** | `crates/lyrel-cli`, `crates/lyrel-daemon` (push/web), `Dockerfile`, `nsh.json` | Slice 1–8 | 18 组 CLI + 别名与退出码测试；Focus 抑制/脱敏/冷启动深链；**发布前确认替换 `com.example.lyrel`**；Web 内嵌/Docker（`6789`）；各宿主 OS 打包、`nsh/updater` 与符号表归档 |

---

## 6. 强制 CI 门禁、安全红线与性能预算

### 6.1 隔离测试环境与强制 CI 门禁

- **隔离测试基线**：全部测试使用临时 `$LYREL_HOME` + 动态端口、`mock` Provider 与本地测试 relay/HTTP fixture；禁用固定 `sleep`（统一 `waitFor`/`waitUntil`）与真实公网。
- **每次变更必跑门禁**：

```bash
# 根 Rust Workspace 与 wasm32 共享包
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test --workspace
cargo check --target wasm32-unknown-unknown -p lyrel-protocol -p lyrel-crypto -p lyrel-workflows

# NSH 原生扩展 crate
cargo fmt --manifest-path ext/lyrel-native/Cargo.toml --check
cargo clippy --manifest-path ext/lyrel-native/Cargo.toml --all-targets -- -D warnings

# NSH 类型检查、打包校验与全量测试（含 Rust cargo test 与显式 Desktop/Mobile viewport TSX 测试）
nsh check
nsh build
nsh test
```

### 6.2 核心安全红线

1. 绝不触碰 `~/.paseo`、端口 `6767` 或用户正在运行的 Paseo Daemon。
2. `/mcp` 携带 `Origin` 硬拒 `403`，公网隧道隔离在 `127.0.0.1:0`（仅 `/mcp` 与 `/oauth/*`），禁暴露 `heartbeat`/`voice`/`browser_*`。
3. `network-tunnel` 与代理出站严格执行 SSRF/IMDSv2 IP 与域名拦截。
4. `file-transfer` 硬拒 `$LYREL_HOME` 密钥与 `client-keypair.json*`；诊断包强制剔除与正则二次脱敏。
5. Noise `NK` 强制 `protected` 防降级，禁用 legacy NaCl `box`。
6. `pluginsEnabled` 默认 `false`；Registry 鉴权头禁止随 HTTP 重定向泄漏；所有日志管线禁止打印凭据或原始二进制帧。
7. 签名证书、更新密钥、OAuth/API Key 严禁入仓。

### 6.3 性能基线与资源预算（初始目标）

| 指标 | 目标预算 | 验证方式 |
| --- | --- | --- |
| Terminal 本地输入→回显延迟 | p95 `< 16 ms` | 实机端到端计时 |
| Terminal 输出合并 / 分片 / 背压 | `5 ms` / `64 KiB` / `4 MiB` | `lyrel-terminal-worker` 压测 |
| Terminal Headless VT 单实例上限 | `10,000` 行 / `16 MiB` | 单元测试与内存断言 |
| Agent Timeline 流式揭示 | Rust `16–32 ms` 合并、`>= 60 fps` | `nsh test --trace`（`mock` `bursty-stream`） |
| Agent Timeline 截断预算 | Tool call `64 KiB` / Item `256 KiB`（真实 UTF-8 字节） | `lyrel-daemon` 单元测试 |
| Long List 滚动与回收 | `1,000+` 行平滑滚动、零行内持久化 signal | Headless + 实机 trace |
| Daemon 出站高水位 / 路由帧上限 | `64 MiB` / `100 MiB` | 协议与背压测试 |
| `ReplicaCache` 软上限 | `128 MiB`（LRU 淘汰） | 缓存单测与大数据集基准 |
| Desktop 冷启动至首屏可交互 | `< 1.5 s`（本地已运行 Daemon 重连） | 宿主实机测量 |

---

## 7. 跨端 QA 验收矩阵、实施期追踪项与协作治理

### 7.1 六平台验收矩阵

| 平台 | 构建/打包宿主 | 功能与输入回归 | 浅/深色截图与 Finishing Checklist | 键盘 / 焦点 / 无障碍 | 诚实报告规则 |
| --- | --- | --- | --- | --- | --- |
| **Windows** | Windows 宿主 | ConPTY、Named Pipe、Mica、WebView2、Sidecar 更新保活 | 必检（`platform: "windows"`） | Tab/快捷键/焦点环 | 未跑项明确标未测 |
| **macOS** | macOS 宿主 | UDS `103 B`、Liquid Glass、WKWebView、Keychain、AVAudioEngine | 必检（`platform: "macos"`） | 菜单栏/快捷键/VoiceOver | 跨宿主未跑标未测 |
| **Linux** | Linux 宿主 | 目录级 `inotify`、WebKitGTK、Secret Service、AppImage/deb | 必检（`platform: "linux"`） | 键盘/焦点环 | 跨宿主未跑标未测 |
| **iOS** | macOS 宿主 | `SplitView`/三栏手势、`Sheet`、APNs、相机扫码、`AVAudioEngine` AEC | 必检（`platform: "ios"`） | Dynamic Type/VoiceOver | 跨宿主未跑标未测 |
| **Android** | Android SDK | 硬件返回、FCM/可选 F-Droid、CameraX、`AudioRecord` AEC | 必检（`platform: "android"`） | 触摸 `>=48dp`/TalkBack | 跨宿主未跑标未测 |
| **Web** | 任意宿主 | `wasm32` `panic=abort`、IndexedDB、AudioWorklet、自托管 SPA & Docker | 必检（宽/窄视口） | 键盘/焦点/ARIA | 明确标注桌面原生能力降级 |

> **硬性纪律**：headless 测试通过**不代表**颜色、布局或原生控件已正确渲染；每个 UI 切片收口前必须在目标平台实机验证浅/深色与 Normal/Reduced Motion。

### 7.2 转交实施期追踪的观察项

- **`DESIGN.md` Motion Inventory 逐屏实机核销**：在 Slice 1 / 3 / 4 / 5 / 6 / 7 各自验收时将 `Pending Slice N` 更新为实测结果与精细数值。
- **高负载性能基准校准**：在 Slice 1–3 实测 SQLite WAL checkpoint 策略、流式 delta 合并窗口与 `ReplicaCache` 淘汰阈值并微调。
- **上游 `longbridge/nsh` 缺陷观察表**：仅在 Slice 1 / 6 实机测试发现 NSH `0.11.0` 缺陷（且最小复现成立）时，单立跟踪票据或向上游提议 PR。
- **占位符替换门禁**：Slice 9 打包前经用户明确确认后再替换 `nsh.json` 中的 `com.example.lyrel`。

### 7.3 分支、PR 与语言治理（对齐 `AGENTS.md`）

- **分支与合并**：每个 Slice 或大特性使用独立并行 `feature` 分支，一分支一 PR，**仅使用 squash and merge** 保持严格线性提交历史。
- **语言分工**：Git commit、PR、Issue、`AGENTS.md`、`GLOSSARY.md`、`DESIGN.md`、`docs/`（含 `docs/adr/`）使用英文；`.scratch/` 本地工作文档使用简体中文；中英文 README 同步维护；Release Notes 先英文后简体中文。

## Comments

- **2026-12-27 — Slice 0 已完成并合入 `main`**：[Slice 0（基座与契约）](../slice-0-foundation/spec.md) 全部 12 张实施 ticket 已验收 `resolved` 并通过 squash merge 合入本地 `main`（提交 `a9e290a`）；10 项双工作区 / `wasm32` / Web 打包门禁与 Windows 11 实机 UI Gallery 核查通过，其余平台实机视觉验收仍待对应宿主验证。
- **2026-12-27 — Slice 1 已完成并合入 `main`**：[Slice 1（最小端到端闭环与跨平台壳层实机门禁）](../slice-1-e2e-shell/spec.md) 全部 12 张实施 ticket 与双轴 `code-review` 修复轮（原集成分支 `feat/slice-1-e2e-shell` @ `98a23bf`）已验收 `resolved` 并通过 squash merge 合入本地 `main`（提交 `7ea99f0`）；10 项双工作区 / `wasm32` / Web 打包门禁全绿（共 302 条测试通过），`DESIGN.md` Motion Inventory 6 行 `Pending Slice 1` 已如实更新（5 项桌面表面完成 Windows 11 实机浅/深色 × Normal/Reduced Motion 验收，`Mobile Shell` 仅完成 headless `ios`/`android` 验证，其余平台实机视觉未测），上游 NSH `0.11.0` 记录见 [upstream-nsh-011-notes.md](../slice-1-e2e-shell/upstream-nsh-011-notes.md)。
- **2026-12-27 — Slice 2 已完成并合入 `main`**：[Slice 2（真实 Coding Agents、Worktree 生命周期与独立 Terminal Worker）](../slice-2-providers-worktree-terminal/spec.md) 全部 12 张实施 ticket 与双轴 `code-review` 修复轮（原集成分支 `feat/slice-2-providers-worktree-terminal` @ `9cbfa32`）已验收 `resolved` 并通过 squash merge 合入本地 `main`（提交 `6c58aeb`）；10 项双工作区 / `wasm32` / Web 打包门禁全绿（共 460 条测试通过：根工作区 241 + `lyrel-native` 44 + TSX 175），`DESIGN.md` Motion Inventory `Terminal Pane` 行已更新为 Windows 11 实机浅/深色 × Normal/Reduced Motion 已验证（本地回显延迟 `interactive_20ms_gap` P95 `1.018ms` 通过 `< 16ms`，`back_to_back_0ms_gap` P95 `16.526ms` 受 Windows `15.625ms` 时钟粒度影响；其余平台实机视觉与真机 IME 未测），上游 NSH `0.11.0` 记录见 [upstream-nsh-011-notes.md](../slice-2-providers-worktree-terminal/upstream-nsh-011-notes.md)，尚未接入运行时的模块已登记为后续票据。
- **2026-12-27 — Slice 3 已完成并合入 `main`**：[Slice 3（代码工作流表面：Explorer sidebar、DiffView 代码评审、Editor、文件观察器与多 Forge PR/MR）](../slice-3-code-workflow-surfaces/spec.md) 全部 12 张实施 ticket 与双轴 `code-review` 修复轮（原集成分支 `feat/slice-3-code-workflow-surfaces` @ `3c5f03f`）已验收 `resolved` 并通过 squash merge 合入本地 `main`（提交 `0c42456`）；10 项双工作区 / `wasm32` / Web 打包门禁全绿（共 524 条测试通过：根工作区 292 + `nsh test` 232，Web 包 `15.2 MB`），`DESIGN.md` Motion Inventory `Explorer / Diff / Editor / Forge Panels` 行已更新为 Windows 11 实机浅/深色 × Normal/Reduced Motion 已验证（8 张 PNG 核查并修复 `Badge.tsx` 反应式子项与 `theme.json` 浅色 `warning` 对比度；其余平台实机视觉、Linux 真 `inotify` 与真实公网 Forge 账号未测），上游 NSH `0.11.0` 记录见 [upstream-nsh-011-notes.md](../slice-3-code-workflow-surfaces/upstream-nsh-011-notes.md)，延期项已登记于 Slice 3 `spec.md`。
- **2026-12-27 — Slice 4 已完成并合入 `main`**：[Slice 4（安全远连与跨机编排：Relay E2EE、Device 扫码配对、Connected host 复用、Hub 与 `network-tunnel`）](../slice-4-remote-connectivity-and-orchestration/spec.md) 全部 11 张实施 ticket 与双轴 `code-review` 修复轮（原集成分支 `feat/slice-4-remote-connectivity-and-orchestration` @ `ad42c4f`，代码验证 HEAD `d5c4e0f`）已验收 `resolved` 并通过 squash merge 合入本地 `main`（提交 `c0aba9f`）；10 项双工作区 / `wasm32` / Web 打包门禁全绿（共 627 条测试通过：根工作区 346 + `nsh test` 281，Web 包 `16.0 MB`），`DESIGN.md` Motion Inventory `Devices, Pairing & Connected Hosts` 行已更新为 Windows 11 实机浅/深色 × Normal/Reduced Motion 已验证（7 张 PNG 核查，终审修复后重拍 `devices-light-normal.png`、`revoke-alert-dark-normal.png`，像素测量确认 `Switch.tsx` 开启态滑块位于右侧；其余平台实机视觉、真机相机扫码、真实跨宿主 SSH 与真实公网 `wss://`/`https://` 端点未测），保留差异已登记于 Slice 4 `spec.md`。
- **2026-12-27 — Slice 5 已完成并合入 `main`**：[Slice 5（外部 MCP Server、内置纯 Rust 隧道与 11+3 Usage 配额监控）](../slice-5-external-mcp-tunnels-and-usage/spec.md) 全部 11 张实施 ticket 与双轴 `code-review` 修复轮（原集成分支 `feat/slice-5-external-mcp-tunnels-and-usage` @ `525de81`，代码验证 HEAD `41ee153`，终审修复 `123811d`）已验收 `resolved` 并通过 squash merge 合入本地 `main`（提交 `a4ce3aa`）；10 项双工作区 / `wasm32` / Web 打包门禁全绿（共 800 条测试通过：根工作区 394 + `lyrel-native` Rust 76 + TSX 330，Web 包 `17.0 MB`），`DESIGN.md` Motion Inventory `Usage Modal, Sidebar Footer & External MCP Settings` 行已更新为 Windows 11 实机浅/深色 × Normal/Reduced Motion 已验证（13 张 PNG 核查并修复桌面 `UsageModal` 折叠与深浅对比/文案问题；其余平台实机视觉、真实公网厂商配额 API、真实 `cloudflared`/`tailscale` 二进制与 Unix `SIGTERM` 分支未测），后续可选重构已登记于 Slice 5 `spec.md`。
- **2026-12-28 — Slice 6 已完成并合入 `main`**：[Slice 6（内置浏览器与自动化：多 Profile WebView、23 浏览器工具、Scripts/Services、Schedules 与 Workflows）](../slice-6-in-app-browser-and-automation/spec.md) 全部 12 张实施 ticket 与双轴 `code-review` 修复轮（原集成分支 `feat/slice-6-in-app-browser-and-automation` @ `15fc5f0`，实机修复 `e4b7684`，审查修复 `872538d` / `b86df2d`）已验收 `resolved` 并通过 squash merge 合入本地 `main`（提交 `a3152f2`）；Rust/wasm32/native/`nsh check`/`nsh build`/`nsh package --target web`（17.5 MB）均 exit `0`（全量 `nsh test` `371/374`，3 个并发负载抖动用例单独复跑均通过：`terminal_pane_e2e` 2/2、`rich_composer_e2e` 4/4；审查修复后回归 30/30、`slice6_ticket04_schedules_e2e` 6/6、`redaction_tests` 1/1 通过），`DESIGN.md` Motion Inventory `In-App Browser & Automation Panels (Scripts/Schedules/Workflows)` 行已更新为 Windows 11 实机浅/深色 × Normal/Reduced Motion 已验证（14 张 PNG 核查，含 WebView2 双隔离分区加载 `/healthz` `navOk:2` 及 `javascript:alert(1)` 拦截，修复 Profile Popover 对比度与 DirectComposition `outer`/`inner` 定位；`macOS WKWebView`、`Linux WebKitGTK`、`iOS`/`Android` 真机、实时 Web 视觉、公网站点与 OAuth IdP 未测），上游 NSH `0.11.0` 记录见 [upstream-nsh-011-notes.md](../slice-6-in-app-browser-and-automation/upstream-nsh-011-notes.md)，局部待续项（`BrowserAutomationDispatcher` 22 命令自动接线与 Workspace Scripts 原始日志快照 RPC）已登记于 Slice 6 `spec.md`。
- **2026-12-28 — Slice 7 已完成并合入 `main`**：[Slice 7（语音交互子系统：三端 AudioEngine、Dictation 流式听写与 Realtime Voice 语音代理）](../slice-7-voice-and-dictation/spec.md) 全部 11 张实施 ticket 与双轴 `code-review` 修复轮（原集成分支 `feat/slice-7-voice-and-dictation` @ `275e112`，代码验证 HEAD `841d621`，预合并修复 `3976cfb`，双轴审查修复 `f1a85f8` → `841d621`）已验收 `resolved` 并通过 squash merge 合入本地 `main`（提交 `54afff6`）；全部 10 项双工作区 / `wasm32` / Web 打包门禁均 exit `0`（根工作区 **461/461** + `nsh test` **440/440**，Web 包 `17.7 MB`，`wasm32` 零原生音频依赖泄漏，`voice.*` 中英 **156/156** 键 100% 对等），`DESIGN.md` Motion Inventory `Voice & Dictation (Composer Mic & Realtime Voice)` 行已更新为 Windows 11 实机浅/深色 × Normal/Reduced Motion 已验证（7 张 PNG 复核），上游 NSH `0.11.0` 记录与诚实 stub 边界（未接线物理麦循环、Mobile/Web 平台桥接契约、`sherpa-onnx` 未链接 FFI、Realtime Voice 确定性回声、`UnconfiguredDownloadSource`）及未测平台/声学硬件见 [upstream-nsh-011-notes.md](../slice-7-voice-and-dictation/upstream-nsh-011-notes.md)。Slice 8–9 保持待实施。
- **2026-12-28 — Slice 8 已完成并合入 `main`**：[Slice 8（Lyrel 原生插件系统：Manifest、受控子进程 SDK、双层 NSH UI 贡献沙箱与 Managed Sources / Open Registry）](../slice-8-lyrel-native-plugin-system/spec.md) 全部 12 张实施 ticket 与双轴 `code-review` 修复轮（原集成分支 `feat/slice-8-lyrel-native-plugin-system` @ `d594bc1`，代码验证 HEAD `970c8a9`，预合并修复 `f0bf07c`，双轴审查修复 `970c8a9`）已验收 `resolved` 并通过 squash merge 合入本地 `main`（提交 `7256e13`）；全部 10 项双工作区 / `wasm32` / Web 打包门禁均 exit `0`（根工作区、`ext/lyrel-native` 单测 **100/100** + `nsh test` **479/479**，Web 包 `18.2 MB`，`com.example.lyrel` 未改，中英 i18n **100%** 键对等），`DESIGN.md` Motion Inventory `Plugins Directory, Settings, Extension Panels & HtmlFrame` 行已更新为 Windows 11 实机浅/深色 × Normal/Reduced Motion 已验证（12 张 PNG 复核），上游 NSH `0.11.0` 记录见 [upstream-nsh-011-notes.md](../slice-8-lyrel-native-plugin-system/upstream-nsh-011-notes.md)；`macOS`/`Linux`/`iOS`/`Android` 真机视觉、实时 Web 浏览器视觉、`WebView2` 实时渲染外部未信任 HTML 与真实公网 Open Registry / Git 托管源未测。Slice 9 保持待实施。
- **2026-12-28 — Slice 9 已完成并合入 `main`（Phase 1 收官）**：[Slice 9（全功能 `lyrel` CLI、跨端推送与系统通知、自托管 Web 内嵌、Docker 与全平台打包发布体系）](../slice-9-cli-notifications-web-and-release/spec.md) 全部 11 张实施 ticket 与双轴 `code-review` 修复轮（原集成分支 `feat/slice-9-cli-notifications-web-and-release` @ `8226160`，代码验证 HEAD `a5ca2ec`，审查修复 `010a22f`）已验收 `resolved` 并通过 squash merge 合入本地 `main`（提交 `7c25ffd`）；全部 10 项双工作区 / `wasm32` / Web 打包门禁均 exit `0`（`nsh test` **532/532**，Web 包 `18.4 MB`，`com.example.lyrel` 未改，中英 i18n **2946/2946** 100% 键对等），真实 `nsh package --target web` ↔ `lyrel daemon` 双模式 13/13、真实 `nsh package --target windows` 打包与 75.2 MB Linux Docker 镜像冒烟（非 root、零 Node.js）均通过，`DESIGN.md` Motion Inventory `Onboarding, Notifications, Permission Guidance, Diagnostics & About/Updater` 行已更新为 Windows 11 实机浅/深色 × Normal/Reduced Motion 已验证（14 张 PNG 复核并修复 2 项真实缺陷），上游记录见 [upstream-nsh-011-notes.md](../slice-9-cli-notifications-web-and-release/upstream-nsh-011-notes.md)；`macOS`/`Linux`/`iOS`/`Android` 真机打包签名与实机视觉、真实 APNs/FCM/Expo Push 网关、真实公网更新服务器、实时 Web 浏览器视觉及 Unix `0o600` 实机权限断言未测。
