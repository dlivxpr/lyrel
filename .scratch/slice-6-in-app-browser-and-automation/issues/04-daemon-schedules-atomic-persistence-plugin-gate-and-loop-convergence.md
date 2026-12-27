# 04: lyrel-daemon Schedules 单文件原子持久化调度、Plugin 就绪门禁与 Loop 语义收束

**What to build:** 在纯 Rust **Daemon** 中交付可靠、防路径穿越且受 **Plugin** 就绪门禁保护的 **Schedules** 定时调度引擎，支持标准 5 字段 cron 与夏令时计算、重启恢复与孤儿清理，并将原 Loop 语义清晰收束至 **Schedule**（`maxRuns` + `expiresAt`）且与同会话 **Heartbeat** 保持边界清晰。

**Blocked by:** 01: lyrel-protocol 内置浏览器、Scripts/Services、Schedules 与 Workflows 强类型协议契约与能力标记

**Status:** ready-for-agent

- [x] 以非 SQLite 的单文件原子 JSON 将每条 **Schedule** 持久化至 `$LYREL_HOME/schedules/<8hex>.json`（POSIX `0600` 原子替换 + Windows `250ms` 重试），对所有 ID 严格执行安全字符集（`^[a-zA-Z0-9_-]+$`）与目录包含性双重校验以防目录穿越。
- [x] 实现纯 Rust 5 字段 cron 与 IANA 时区夏令时（DST）偏移二分查找的下次触发计算（公历 400 年 `146_097` 天搜索上限）及 `1_000ms` tick 调度循环；仅在线协议解析层保留 `COMPAT(scheduleEveryMs)`（`2027-01-17`）兼容支持。
- [x] 执行规范化 `(name, targetIdentity)` 幂等去重（`archiveOnFinish` 不参与 identity，仅刷新既有记录）与 `maxRuns` / `expiresAt` 的 Loop 收束语义；不新建独立 `loop/` 服务端模块，并与依赖所属 **Agent session** 归属权的同会话 **Heartbeat** 严格区分。
- [x] 落实 **Plugin** 就绪启动门禁（cutoff 语义）：未收到 `plugins_ready` 信号前绝不启动 `1_000ms` tick 或触发执行（无插件场景由初始化路径默认放行，测试支持注入延迟门禁）；放行前依次执行 `recoverInterruptedRuns` 与 `sweepOrphanedSchedules`（目标 **Agent session** 已删/归档或新代理 `cwd` 已删标为 `ScheduleTargetGoneError` 永久完成）。
- [x] 接通全部 `schedule/*`（9 入 / 9 出）Session RPC 与 `schedules_*` 工具并受 `automation.manage` 鉴权；通过覆盖 DST 跳变、延迟 **Plugin** 门禁、重启恢复、幂等去重与防路径穿越的 `lyrel-daemon` 黑盒测试，以及根工作区 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`。

## Comments

合并提交：`6934179`（原始 `49905e0`），双轴 `code-review` 修复：`872538d`（4 处 `eprintln!` 日志脱敏 `redact_log_message`）。
实现单文件原子 JSON `/schedules/<8hex>.json`、双 ID 与 symlink 校验、5 字段 Vixie cron + `chrono-tz` DST、`PluginsReadyGate`、重启恢复与孤儿清理、9 in / 9 out `schedule/*` RPC 与 `schedules_*` 工具。
验证：`slice6_ticket04_schedules_e2e` 6/6、`redaction_tests` 1/1 通过。
