# 客户端连接运行时、ext/lyrel-native 单一拥有者状态边界与本地 Replica Cache 架构

Type: grilling
Status: open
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
