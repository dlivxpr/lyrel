# 客户端连接运行时、ext/lyrel-native 单一拥有者状态边界与本地 Replica Cache 架构

Type: grilling
Status: resolved
Blocked by: 05, 06, 10

## Question

在 `TSX + Rust nshm`（含 `wasm32` Web 端）混合架构下，如何在 `ext/lyrel-native` 与 TSX `src/store/` 之间切分**单一写入拥有者（One write owner）**边界，并设计支持多 **Host** 候选传输、断线重连保活、离线优先 Replica Cache 与安全设备密钥存储的客户端运行时？

### 职责边界与参考基线

- **接管模块**：`paseo/packages/client/src/**`、`paseo/packages/app/src/{runtime/,stores/,hosts/,sync/,storage/,bootstrap-app-runtime.ts,lib/}`、`paseo/packages/desktop/src/features/`（daemon 托管与 SSH/本地传输边界），以及 `paseo/docs/{architecture.md,data-model.md,timeline-sync.md,permissions.md}`。
- **前置依赖**：[Cargo 工作区拓扑、lyrel-protocol 强类型协议层与二进制多路复用架构](./05-workspace-topology-and-protocol-crate.md)、[Rust Daemon 核心运行时、$LYREL_HOME SQLite 存储、权限模型与监督进程生命周期](./06-rust-daemon-core-storage-and-auth.md)、[Lyrel NSH 设计系统（DESIGN.md、主题语义 Token、动效规范与 src/ui/ 组件库）](./10-nsh-design-system-tokens-motion-and-ui-layer.md)。

### 本单待决定的核心架构/设计问题

1. **Rust `ext/lyrel-native` vs TSX `src/store/` 状态拥有者矩阵**：逐项划清每块状态的唯一写入侧与同步通道（Rust `Signal<T>` → `Accessor<T>`、带 `Stop` 清理的监听器镜像、或纯 TSX 瞬态信号）：传输连接/加密/帧多路复用、Directory Sync 归一化实体、Timeline 投影缓存、Composer 草稿、工作区布局状态、UI 弹窗/筛选状态。确保热更新（~120ms）不丢失会话连接，且禁止双写漂移。
2. **`HostRuntimeController` 与多候选连接抽象**：统一管理 **Host** 保存列表与候选传输（Direct TCP/WS、Noise `NK` **Relay**、Desktop 本地 Unix socket / Windows named pipe、SSH 隧道至已运行远端 **Daemon**、跨 **Connected host** 发现路由）；设计 Desktop 托管本地 `lyrel daemon` 启动/探测/版本不匹配替换/退出规则（严格区分 `desktopManaged` 与用户手动启动的 attach-only **Daemon**，且全部在 `#[cfg(not(target_arch = "wasm32"))]` 下实现）。
3. **前后台切换保活与唤醒检测**：落实 10s 应用层 `ping`/`pong` 租约与前台恢复时的双 5s 窗口检测（丢弃跨挂起延时的窗口），确保 JS 挂起后僵死 `OPEN` socket 能无退避快速重连；区分单次 RPC 超时与连接死亡；处理 `DAEMON_CONNECTION_LOST` 与 `outcome: "unknown"` 语义。
4. **按需离线优先 `ReplicaCache`**：设计统一缓存接口与双端后端（Native 使用 Rust SQLite/文件存储；Web `wasm32` 使用 IndexedDB 桥接），覆盖 `projects`/`workspaces`/`agents` 目录行与 checkpoint 同事务原子提交、focused timeline 行缓存、`workspace-labels` 每 **Host** 独立序列副本及跨 **Host** 确定性合并投影（确保不同 **Host** 同名标签各自保留颜色）。保证延迟到达的本地缓存读取绝不覆盖已到达的网络新数据。
5. **每 Host 独立设备密钥与凭据存储**：对齐 `permissions.md` 的安全契约——每个 **Host** 独立密钥对（原生使用系统 Keychain/安全存储或受保护文件，Web 使用安全存储方案），禁止回退至共享全局密钥；保存密码仅在显式移除或替换时清理；配对取消与拒绝连接不误删现有密钥；移除 **Host** 时在线先吊销再删本地密钥。
6. **高内聚 `LyrelApi` 能力边界**：为客户端内部页面、未来 **Plugin** `useLyrel()` 沙箱以及 CLI 复用设计只暴露能力（不含连接生命周期）的统一客户端接口层，遵循 `protocol-compatibility.md` 的 capability ownership 规则。

### 约束与交付出口

- **约束**：遵守 [ADR-0001](../../../docs/adr/0001-full-stack-rust-daemon-with-paseo-wire-compatibility.md)、[ADR-0002](../../../docs/adr/0002-mixed-nsh-client-and-single-multirole-backend-binary.md)；严禁在 TSX 中直接暴露未经追踪的 Rust getter；严禁引入 Node 专属依赖（如 `@getpaseo/client`）；`nsh.json` 需明确最小 `capabilities` 声明规划。
- **交付出口**：产出单写拥有者边界表、`ext/lyrel-native` 导出的 `#[module]`/`#[class]` 签名草案、`ReplicaCache` 存储接口与淘汰预算、重连与密钥状态机，以及含断线/乱序/离线冷启动的测试规格。

## Answer

本单（Q1–Q6）已全部确认定稿，确立了 `ext/lyrel-native` 与 TSX `src/store/` 之间的单一写入拥有者边界、`HostRuntimeController` 多候选传输与 Desktop Daemon 托管模型、按需离线优先 `ReplicaCache`、每 **Host** 独立安全密钥存储以及纯能力接口 `LyrelApi`。

### 1. 单一写入拥有者（One Write Owner）状态矩阵

| 状态域 | 唯一写入拥有者 | 同步给另一侧的通道 | 热更新（~120ms）行为 |
| --- | --- | --- | --- |
| **Host** 连接/候选传输/Noise `NK` E2EE/`FrameTransport`/二进制帧/`owned_subscriptions` | Rust `ext/lyrel-native` | `Signal<T>` → `Promise<Accessor<T>>` + 带 `Stop` 的事件监听 | **连接与订阅全存活** |
| **Directory Sync**（`projects`/`workspaces`/`agents`/`workspace-labels`）与 `ReplicaCache` | Rust `ext/lyrel-native` | `Accessor<T>` / `Stop` 监听器镜像 | 保持内存与缓存态 |
| **Timeline** 权威流对账、序号去重与焦点缓存 | Rust `ext/lyrel-native` | 按 `agentId` 订阅 `Stop` 监听器（列表源更新） | 保持订阅与已载页 |
| 设备密钥对（Ed25519/X25519）、`SecureStore`、Desktop `DaemonManager`/`LocalTransport`/`SshTunnel` | Rust `ext/lyrel-native` | `async` 命令与受控状态 `Accessor` | 全存活 |
| 高频数值流（语音音量电平/滚动指标） | Rust `ext/lyrel-native` | `AnimatedRef` 原生驱动（不唤醒 JS） | 全存活 |
| 页面路由、Workspace **Tab** / `DockArea` 布局、展开树路径、搜索筛选、Composer 草稿/附件、Review 草稿评论、浮层开关 | TSX `src/store/` 或页面组件 | 私有 signal + 导出只读/命令函数；通过 `LyrelApi` 请求 Rust 变更 | 按 NSH 规则保留顶层 signal |

- **红线**：严禁在 JSX 中直接读取未经追踪的 Rust getter；严禁双侧同时写入同一份状态；严禁在 TSX 引入 Node 专属依赖（如 `@getpaseo/client`）。

### 2. `ext/lyrel-native` 导出签名草案（纯领域 DTO Facade）

- `#[module] HostRuntime`：`hosts_signal(cx) -> Signal<Vec<HostSummaryDto>>`、`add_host(spec)`、`remove_host(server_id)`、`connect(server_id)`、`disconnect(server_id)`、`on_host_event(server_id, cb) -> Stop`、`foreground_resume()`。
- `#[class] HostApi`（实现 `LyrelApi` 纯能力面，不含连接生命周期）：`observe_directory(scope, cb) -> Stop`、`observe_timeline(agent_id, cb) -> Stop`、`observe_terminal(terminal_id, slot, cb) -> Stop`、`send_prompt(...)`、`steer(...)`、`create_workspace(...)`、`archive_workspace(...)`、`invoke_plugin_rpc(...)` 等（大/开放载荷以 `JsonValue` 透传）。
- `#[module] DesktopDaemon`（`#[cfg(not(target_arch = "wasm32"))]`，Web 端返回 `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM`）：`ensure_managed_daemon()`、`status()`、`replace_if_mismatched()`、`handle_quit_request()`、`read_logs(...)`。
- `#[module] SecureStore`：每 **Host** 独立密钥对生成/签名/吊销与主机密码受控存取。

### 3. 多候选传输、Desktop 托管与双 5s 唤醒保活

- **五类候选传输**：Direct TCP/WS、Noise `NK` **Relay**、Desktop 本地 POSIX UDS / Windows Named Pipe（`LocalTransport`）、SSH 端口转发至已运行远端 **Daemon**（`SshTunnel`）、经 **Connected host** 发现路由；均在 `HostRuntimeController` 内按优先级与健康度统一调度。
- **Desktop Daemon 托管规则**：通过 `$LYREL_HOME/lyrel.pid` 严格区分 `desktopManaged: true`（桌面端拉起、版本不匹配安全替换、按 `QuitRequest` 决定退出行为）与用户手动启动的外部 **Daemon**（严格 attach-only，绝不杀停或篡改）；本地桌面操作依然 100% 经 Daemon 会话执行（[ADR-0002](../../../docs/adr/0002-mixed-nsh-client-and-single-multirole-backend-binary.md)）。
- **保活与唤醒快连**：应用层每 `10s` 发送 WS 顶层 `{ type: "ping" }`（对齐 Daemon `45s` 租约）；前台恢复 / 系统唤醒时运行**双 5s 窗口检测**（丢弃跨挂起休眠产生的大间隔窗口），确认僵死 `OPEN` socket 后**无退避立即重连**并按 `owned_subscriptions` 自动恢复全部活跃订阅。严格区分单次 RPC 超时（不杀连接）与连接死亡；断连期间未收到响应的非幂等写操作向上抛出 `DAEMON_CONNECTION_LOST`（`outcome: "unknown"`, `server_id`），绝不自动重放。

### 4. 按需离线优先 `ReplicaCache` 与淘汰预算

- **统一 Trait `ReplicaRowStore`**：
  - Native（Desktop + iOS + Android）：`ext/lyrel-native` 内置 `rusqlite`（bundled）存于 `nsh_core::data_dir()/replica-cache.db`（WAL 模式）。
  - Web（`wasm32`）：`#[cfg(target_arch = "wasm32")]` 下经 `wasm-bindgen` 桥接 IndexedDB（异常时安全降级纯内存）。
- **核心不变量**：
  - 按需加载：启动与连上 **Host** 不主动拉取全量目录或安装副本；界面产生需求时先渲染合法缓存命中，再走网络对账（离线保留缓存）；目录实体行与 checkpoint 同事务提交。
  - **防旧数据覆盖**：严格比对单调 `generation`/`seq`，延迟到达的本地缓存读取**绝不**覆盖已到达的实时或权威网络数据。
  - **`workspace-labels` 隔离**：每 **Host** 独立维护标签副本与颜色，跨 **Host** 过滤页仅做确定性投影合并。
  - **淘汰预算**：按单 **Host** LRU + 字节软上限（初始 `128 MiB`，[票据 22](./22-master-vertical-slice-roadmap-and-qa-matrix.md) 实机压测校准）。

### 5. 每 Host 独立设备密钥状态机与 `nsh.json` 最小 `capabilities`

- **每 Host 独立密钥**：每台 **Host** 独立生成 Ed25519 密钥对，**严禁回退至共享全局密钥**；存储（Desktop 系统 Keychain / Mobile Keychain & Keystore / Web 带风险提示的 IndexedDB）为唯一真相源，防止多 Tab 复活已删密钥。
- **防误删约束**：拒绝连接与配对取消绝不误删现有密钥；每次邀请或新密码登录均签发新密钥且仅在 Daemon 准入后落盘；移除 **Host** 时在线先吊销远端凭据再删本地密钥；客户端默认广告 `keeps_host_password: true`，保存密码仅在显式移除或替换时清理。
- **纯能力 `LyrelApi` 与最小 `capabilities`**：内部页面与未来 **Plugin** `useLyrel()` 沙箱仅消费 `LyrelApi`（不含连接管理）；`nsh.json` 显式声明最小 `capabilities` 白名单（`network.hosts`/`network.sockets`/`clipboard`/`picker`/`notifications`/`statusBar`/`windows`/`application`/`openUrl.schemes` 等），客户端统一捕获并友好展示 `ERR_ACCESS_DENIED`。

### 6. 测试规格

1. **Rust 单测（`cargo test`）**：覆盖 `ReplicaRowStore` 事务原子性、迟到缓存不覆盖新网络态、双 5s 窗口挂起丢弃与快速重连状态机、`DAEMON_CONNECTION_LOST (outcome: "unknown")` 不重放语义、以及设备密钥防误删/在线先吊销状态机。
2. **TSX 混合集成测试（`nsh test`）**：通过 `open(..., { modules / network })` 验证离线冷启动缓存命中 → 网络对账无闪回、热更新状态不漂移、以及 `ERR_ACCESS_DENIED` 优雅反馈；`nsh package --target web` 验证 `wasm32` 条件编译无 OS 依赖泄漏。
