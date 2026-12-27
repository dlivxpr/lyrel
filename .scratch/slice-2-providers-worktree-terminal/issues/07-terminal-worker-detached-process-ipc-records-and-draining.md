# 07: lyrel-terminal-worker 独立脱离进程、自拷贝目录、本地私有 IPC、双 Record 与 2-Worker 版本排水

**What to build:** 在根 Cargo Workspace 引入独立纯 Rust 进程 crate `lyrel-terminal-worker`，以自拷贝版本目录与脱离父进程树启动器让 **Terminal** 伪终端在 **Daemon** 崩溃、重启与升级（含 Windows 桌面版）期间持续存活，并通过私有 IPC、双 Record 隔离与 2-Worker 版本排水安全接管或退役旧版本 worker。

**Blocked by:** None (can start immediately)

**Status:** resolved

- [x] 在根 Cargo Workspace 新增 `lyrel-terminal-worker`（保持 `wasm32` 三共享 crate 零污染，并暴露可组合库入口与 `--launch` / `--serve --record-id` 参数分发边界供 Slice 9 收敛进单一多角色 `lyrel` 二进制）：启动前自拷贝可执行文件与 `shell-integration/` 至 `$LYREL_HOME/terminal-worker/<version>-<hash>/`；由短命 `--launch` Launcher 以脱离父进程树方式拉起真实 worker（POSIX `setsid` / Windows `CREATE_NEW_PROCESS_GROUP | DETACHED_PROCESS | CREATE_NO_WINDOW | CREATE_BREAKAWAY_FROM_JOB`，ready pipe 等待 `15s`、启动超时 `20s`，stderr 写 `$LYREL_HOME/terminal-worker.log`）；全平台（含 Windows 桌面版）在 `runtime.copied = true` 时支持 `keepTerminals` 升级保活。
- [x] 实现物理隔离的双 Record 文件：`<pid>.json`（worker 自写，owner-only 原子写）与 `closing-<recordId>.json`（外部清理存在未确认退出进程时独立写入，永不被 worker 覆写或再次接管）；全部清理强制核验 `record` + `bootId` + 命令行 `--record-id <recordId>` marker，严禁按进程名泛化扫杀，PID 复用或旧 boot 记录无信号退役；Windows 瞬态读/替换支持 `250ms`（`10ms` 步进）重试；落实孤儿自退条件（无 controller 且无终端、`30s` 首连接超时、`10s` 巡检、`shutdown`/`SIGTERM` 或 record 文件消失）。
- [x] 实现本地私有 IPC 与帧协议：POSIX `0700` UDS 严格遵守 macOS `103B` / Linux `107B` `sun_path` 字节预算与三候选目录回退（`$LYREL_HOME/terminal-worker/sock` → `$TMPDIR/lyrel-<uid>` → `/tmp/lyrel-<uid>`，仅核验非 symlink + 目录 + `uid` + `0700`，绝不 `chmod`，遇网络盘错误降级）；Windows 使用施加 owner-only DACL 的 Named Pipe（`\\.\pipe\lyrel-tw-<sha256(resolvedHome)[:16]>-<workerPid>-<recordId>`）；帧格式为 `4B u32 BE length`（上限 `256 MiB`）+ `1B kind`（`0x01` 冻结 UTF-8 JSON 控制信封含常量时间 `hello` secret 校验、`5s` 超时与 `helloAck`/`listTerminals`/`shutdown`/`setTitle`；`0x02` 原始二进制 PTY 载荷）。
- [x] 实现协议版本分类（从 `v1` 起步：`reported == N` → `current` 接管+建新；`reported == N - 1` → `previous` draining 仅保活旧终端、拒建新终端、末终端退出后自退；`reported <= N - 2` → `obsolete` 启动即关闭；`reported > N` 或非法 → `newer` 不接管并返回 `terminal_worker_incompatible`）与同一 `$LYREL_HOME` 硬上限 **2 个 worker**（计入不可达、`unknown` 与 `closing-*` 记录）。
- [x] 通过 `cargo test -p lyrel-terminal-worker` 真实子进程 + PTY/ConPTY + 本地 IPC 黑盒测试验证脱离父进程树（杀模拟父控进程后 PTY 存活可重连）、自拷贝副本不锁原路径、双 Record 清理、Secret 握手与 2-Worker 版本排水；根工作区 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 与共享三 crate `wasm32` 检查全部通过。

## Comments

- 已于 `feat/slice-2-providers-worktree-terminal` 合入 `ticket/07-terminal-worker`（核心实现 `ac84cd1`，合入 `2ba5260` 后 `1598b7c`）→ merge `1de9139`。
- 集成树独立验证结果（全部 exit `0`）：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`（`174 passed, 0 failed`，含 `lyrel-terminal-worker` 17/17 全绿）、`cargo check -p lyrel-protocol -p lyrel-crypto -p lyrel-workflows --target wasm32-unknown-unknown`。
- 技术要点与平台说明：采用 `portable-pty = "0.9"`（无 `tokio`）；Windows `OVERLAPPED` 全双工 Named Pipe + owner-only DACL、`PROC_THREAD_ATTRIBUTE_HANDLE_LIST` 防止管道泄漏、`CREATE_BREAKAWAY_FROM_JOB` 实机 `breakawayApplied: true`（受限环境记录 `false` 并落日志）；POSIX `setsid`/`SIGTERM`/真实 `0700` UDS 路径通过 `cfg` 编译门控，UDS 回退预算与禁 `chmod` 规则经 `UnixDirProbe` 在 Windows 确定性验证，未在 POSIX 宿主实机运行。
