# 05: lyrel-native 单写者客户端运行时（HostRuntime、HostApi、DesktopDaemon、SecureStore 与 ReplicaCache）

**What to build:** 在独立的 NSH 原生扩展 `lyrel-native` 中建立单写者客户端运行时，使 TSX 界面能通过纯能力接口安全连接本地或直连 **Host**、托管或附着本地 **Daemon**、在睡眠唤醒与弱网断连下保持可靠保活与不重放故障语义、离线优先命中并安全对账本地缓存，并为每台 **Host** 维护独立的设备密钥与最小能力授权边界。

**Blocked by:** 03: lyrel-daemon Directory Sync、Workspace Labels 2PC、幂等回执与最小 Project/Workspace 目录层

**Status:** resolved

- [x] 坚守单一写入拥有者边界：`lyrel-native` 独家拥有 **Host** 连接调度、`FrameTransport` 与二进制多路复用、`owned_subscriptions`、Directory Sync 归一化实体、`ReplicaCache`、设备密钥与桌面托管 **Daemon**，通过 `Signal<T>` → `Accessor<T>` 与带 `Stop` 句柄的监听器同步至 TSX（约 `120ms` 热更新期间连接与订阅全存活），面向 TSX 的所有可恢复错误一律返回 `Result`（兼容 Web `panic = "abort"`）。
- [x] 导出窄领域 DTO Facade：`HostRuntime`（**Host** 列表信号、增删改、连接/断开、事件监听、前台恢复）、`HostApi`（实现不含连接生命周期的纯能力面 `LyrelApi`，开放动态载荷经 `JsonValue` 透传）、`DesktopDaemon`（门控于非 `wasm32`，严格区分 `desktopManaged: true` 与外部 attach-only **Daemon**、支持版本不匹配安全替换/退出策略/日志读取；Web 端稳定返回 `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM`）以及 `SecureStore`。
- [x] 实现 Direct TCP/WS 与 Desktop 本地 UDS/Named Pipe 传输（调度框架预留 **Relay** / SSH / **Connected host** 候选槽位）；每 `10s` 发送顶层 `ping`，前台恢复运行双 `5s` 窗口检测（丢弃跨挂起休眠窗口），确认僵死 socket 后无退避快连并自动重建 `owned_subscriptions`；严格区分单次 RPC 超时与连接死亡，断连导致结果未知的非幂等写返回 `DAEMON_CONNECTION_LOST (outcome: "unknown", server_id)` 且绝不自动重放。
- [x] 实现统一 `ReplicaRowStore` 离线优先 `ReplicaCache`（Native 使用内置 `rusqlite` WAL 存于 `nsh_core::data_dir()`，Web 经 `wasm-bindgen` 桥接 IndexedDB 并在异常时降级纯内存）：按需加载、目录实体与 checkpoint 同事务原子提交、单调 `generation`/`seq` 拦截迟到缓存防覆盖新网络态、每 **Host** 独立 `workspace-labels` 副本与跨 **Host** 确定性合并投影、单 **Host** LRU 与 `128 MiB` 软上限。
- [x] 实现每 **Host** 独立 Ed25519 设备密钥状态机（绝不回退共享全局密钥、持久化存储为唯一真相源防多 Tab 复活、拒连或取消配对不误删现有密钥、新认证仅在准入后落盘、移除 **Host** 在线先吊销远端凭据再删本地密钥、默认广告 `keeps_host_password: true` 且保存密码仅在显式移除或替换时清理）；在 NSH 应用清单显式声明最小 `capabilities` 白名单，客户端统一捕获并友好展示 `ERR_ACCESS_DENIED`。
- [x] 通过 `lyrel-native` 单元测试覆盖双 `5s` 唤醒挂起丢弃、`ReplicaCache` 事务原子性与单调防覆写、密钥防误删与先吊销状态机，并通过 `nsh/test` 对接真实隔离 `lyrel-daemon` 验证连接/重连/不重放/离线缓存与 `ERR_ACCESS_DENIED`；通过 `lyrel-native` fmt/clippy、`nsh check`、`nsh build`、`nsh test` 与 `nsh package --target web`。

## Comments

- 已将已批准分支 `ticket/05-native-host-runtime-cache` 通过 `git merge --no-edit`（Fast-forward）合并到本地分支 `feat/slice-1-e2e-shell`。
- 合并提交 SHA：`0b044230093f344233c8a31c308e3c93079a6bdd`（父提交：`f18e030`）。
- 合并后在 `feat/slice-1-e2e-shell` 上运行的验证门禁结果（全部退出码为 `0`）：
  - `cargo fmt --manifest-path ext/lyrel-native/Cargo.toml --check` → exit `0`
  - `cargo clippy --manifest-path ext/lyrel-native/Cargo.toml --all-targets -- -D warnings` → exit `0`
  - `nsh check` → exit `0`（`lyrel-native` 检查通过且无 TS 类型错误）
  - `nsh build` → exit `0`（`.nsh\out`：`301.0 KB js, 839.8 KB bytecode, 55 assets`）
  - `nsh test` → exit `0`，总计 `75 tests: 75 passed, 0 failed`（`2m 34s`）
    - `lyrel-native` Rust 单元测试：`26 passed`（`desktop_daemon` 2、`keepalive` 4、`replica_cache` 4、`secure_store` 3、`svg_sanitize` 13）
    - TSX 无头测试：`49 passed`（`App.test.tsx` 1、`Crypto-bridge.test.tsx` 1、`Protocol-bridge.test.tsx` 1、`src/runtime/errors.test.ts` 3、`src/runtime/host_runtime.test.tsx` 2、`src/ui/controls/Controls.test.tsx` 8、`src/ui/data/FeedbackData.test.tsx` 7、`src/ui/density.test.ts` 4、`src/ui/gallery/Gallery.test.tsx` 5、`src/ui/icons/Icons.test.tsx` 4、`src/ui/motion.test.ts` 4、`src/ui/overlays/Overlays.test.tsx` 9）
  - `$env:PATH = "C:\Program Files\LLVM\bin;$env:PATH"; nsh package --target web` → exit `0`（`wasm-bindgen 0.2.131`，产出 `.nsh\out\Lyrel`，`7.4 MB`）
- 说明：`ext/lyrel-native/Cargo.lock` 为验证过程生成的未跟踪文件，未暂存/未提交。
