# 01: lyrel-daemon 存储引擎（SQLite 28 表、atomic_fs）与 Supervisor/Worker 生命周期及进程治理

**What to build:** 在根 Cargo Workspace 引入纯 Rust 原生后端 `lyrel-daemon`，端到端跑通隔离于 `$LYREL_HOME`（默认 `~/.lyrel`）与默认端口 `6789` 的 Supervisor/Worker 双进程私有控制通道、防陈旧锁接管、安全防降级的 SQLite 11 模块 28 表存储引擎、原子私有文件落盘、受管进程账本与后台孤儿回收，以及不污染子进程环境的 **Daemon** 专属出站代理策略。

**Blocked by:** None (can start immediately)

**Status:** resolved

- [x] 根 Cargo Workspace 新增纯 Rust `lyrel-daemon`（复用既有 `wasm32`-clean 共享 crate，严禁引入 `nsh-core`，不在 Slice 1 提前创建空的 `lyrel-terminal-worker` 或 `lyrel-cli`）；默认使用 `$LYREL_HOME`（`~/.lyrel`）与端口 `6789`，绝不读写、连接或中断 `~/.paseo` 与端口 `6767`。
- [x] Supervisor 与 Worker 分离运行并通过私有本地 IPC 通信（POSIX 使用 `0700` UDS 并严格遵守 macOS `103B` / Linux `107B` 路径字节预算与临时目录回退；Windows 使用仅当前用户 DACL 的 Named Pipe）；`lyrel.pid` 记录 `pid`、`startedAt`、`hostname`、`uid`、`listen`、`ownerEndpoint`、`serverId`、`desktopManaged`、`heartbeat: true` 与 `bootId`，每 `30s` 刷新 mtime 心跳，结合启动标识与 `5_000ms` 启动时间容差安全接管陈旧锁并防止 PID 复用误杀；控制帧完整承载 `reload`、`stop`、`stop --keep-terminals` 与 `desktopManaged` 替换。
- [x] 存储层基于 `rusqlite`（bundled）运行「单写者专属线程 + 只读连接池（`SQLITE_OPEN_READ_ONLY`、`query_only = ON`）+ 独立后台 `WalCheckpointer` 线程」；启动先只读校验 `schema_versions.min_reader_version`，遇到更高版本立即返回 `DatabaseSchemaTooNewError` 且不修改数据页、不创建 WAL sidecar；固化运行 PRAGMA（`busy_timeout = 5000`、`auto_vacuum = INCREMENTAL`、`journal_mode = WAL`、`synchronous = NORMAL`、`checkpoint_fullfsync = ON`、`foreign_keys = ON`、`temp_store = MEMORY`、`journal_size_limit = 64 MiB`、`wal_autocheckpoint = 10000` 且退出回退 `1000`），数据库与 `-wal`/`-shm` 每次打开均收紧为 `0600` / owner-only；完整落地对齐 Paseo `v0.22.4` 的 11 模块 28 张表迁移。
- [x] `atomic_fs` 通过同目录 `0600` / owner-only 临时文件、`sync_all` 与原子替换持久化所有私有 JSON 状态与锁文件，Windows 读/替换附加 `EPERM`/`EBUSY`/`EACCES` `250ms`（`10ms` 步进）重试。
- [x] 全程采用原生 `shell: false` spawn；`ManagedProcessLedger` 持久化受管子进程记录并在启动时后台非阻塞回收孤儿（`5s` 优雅 → `1s` 强杀），按 PID + 启动时间 + 命令行身份二次验身，且绝不将未来独立的 **Terminal worker** 纳入 **Daemon** 的 kill-on-close Job Object。
- [x] 启动时一次性解析 HTTP/HTTPS/NO_PROXY 出站代理环境变量（POSIX 小写优先、Windows 忽略大小写、强制绕过 loopback、非法 URL 脱敏告警忽略），仅作用于 **Daemon** 自身出站客户端且绝不修改子进程环境。
- [x] 在隔离临时 `$LYREL_HOME` 与动态端口 `0` 下通过黑盒测试覆盖启动/热 `reload`/`stop`/`stop --keep-terminals`、陈旧锁接管、`desktopManaged` 替换、高版本 `min_reader_version` 只读拒启、孤儿回收与代理隔离；通过 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 与三个共享 crate 的 `wasm32-unknown-unknown` 编译检查。

## Comments

- 已将已批准分支 `ticket/01-daemon-storage-supervisor` 通过 `git merge --no-edit`（Fast-forward）合并到本地分支 `feat/slice-1-e2e-shell`。
- 合并提交 SHA：`12ffea10cbef51cde350bdac998fb29a34f7b983`（父提交：`974c47be4d8722525870c2b0007d0f50c06c5be8`）。
- 合并后在 `feat/slice-1-e2e-shell` 上运行的验证门禁结果（全部退出码为 `0`）：
  - `cargo fmt --check` → exit `0`
  - `cargo clippy --workspace --all-targets -- -D warnings` → exit `0`
  - `cargo test --workspace` → exit `0`，总计 `74 passed; 0 failed; 0 ignored`
    - `lyrel-crypto`：`15 passed`（`device_auth` 2、`noise_vectors` 4、`protected_records` 4、`secure_channel` 5；单测/文档测试 0）
    - `lyrel-daemon`：`18 passed`（`daemon_lifecycle_e2e` 4、`database_and_schema` 3、`managed_processes` 2、`paths_and_atomic_fs` 4、`pid_lock_and_ipc` 2、`proxy` 3；单测/文档测试 0）
    - `lyrel-protocol`：`31 passed`（`binary_and_transport` 8、`core_session_rpcs` 6、`project_config` 4、`protocol_audit` 7、`protocol_contracts` 6；单测/文档测试 0）
    - `lyrel-workflows`：`10 passed`（`workflow_engine` 10；单测/文档测试 0）
  - `cargo check -p lyrel-protocol -p lyrel-crypto -p lyrel-workflows --target wasm32-unknown-unknown` → exit `0`
