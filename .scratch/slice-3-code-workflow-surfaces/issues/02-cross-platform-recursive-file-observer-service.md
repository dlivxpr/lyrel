# 02: lyrel-daemon 跨平台递归 FileObserverService（Linux inotify/fs-budget、Win/macOS 250k 索引与 Windows 根目录删除防死循环）

**What to build:** 在 **Daemon** 中建立单一的跨平台递归文件观察服务边界，既能在大型仓库中安全高效地感知工作树改动，又能在 Linux 避免耗尽 `inotify` 配额、在 Windows/macOS 防止超大目录索引失控、并在 Windows 上彻底根治被观察根目录删除导致的单核 CPU 死循环。

**Blocked by:** None (can start immediately)

**Status:** resolved

- [x] 基于 `notify` 建立单一 `FileObserverService` 服务边界：`unsubscribe()` 与 `update_ignore()` 具备 awaited barrier 语义（返回后不再发射旧观察或旧规则事件）；`subscribe()` 支持取消以及 `30s → 5min → 1h`（附加最高 `20%` 随机 jitter）退避重试阶梯。
- [x] 实现 Linux 目录级 `inotify` 后端（严禁递归逐文件 watch）与全局 `fs-budget` `readdir`/`stat` 并发配额：扫描池与实时事件池分离防止 rewalk 饥饿，严禁单 permit 嵌套获取防止死锁，启动初始扫描不发射事件，目录 rename 触发局部 scoped 修复。
- [x] 实现 Windows / macOS 单根原生递归观察器 + 忽略剪枝目录 inventory：每 root 强制硬上限 `250,000` 条目（可注入测试阈值），超限时抛出 `FileObservationLimitError` 并支持消费层降级为 `precision: "changes"` 跳过 inventory；落实 `32` 并发 `stat` 准入控制与活动结束后 `30s` 安全审计（最小间隔 `30s`、饥饿上限 `5min`）。
- [x] 实现 Windows 被观察根目录删除死循环防护：显式监控被观察根目录存活，检测到根目录自身被外部删除时立即关闭底层 watcher handle 并发射 `ENOENT`，杜绝紧循环 `rename` 吃满单核 CPU。
- [x] 通过 `lyrel-daemon` 离线黑盒测试验证 awaited barrier、`fs-budget` 池分离与防死锁、超限触发 `FileObservationLimitError` 降级、退避取消与 Windows 根目录删除立即发射 `ENOENT`（Linux 真 `inotify` 测试按目标平台门控并在非 Linux 宿主如实标注未测）；根工作区 fmt / clippy / test 与 `wasm32` 检查全部通过。

## Comments

- 已审阅完整代码并合入本地集成分支 `feat/slice-3-code-workflow-surfaces`（实现 commit `10cf233`）。
- 集成支线独立验证通过：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test -p lyrel-daemon --test file_observer`（11/11 passed，0.15s）、共享三 crate `wasm32-unknown-unknown` 检查通过。
- 平台说明：Linux 真目录级 `inotify` 测试（`#[cfg(target_os = "linux")]`）及 macOS 原生 FSEvents 观察器在当前 Windows 宿主未实测，仅验证跨平台扫描与 scoped 修复逻辑。
- 备注：子智能体报告 `lyrel-terminal-worker::coalescer_and_backpressure::worker_drops_stalled_controller_over_4mib_without_killing_pty` 在当前 Windows 宿主吞吐波动未达 `5.5 MiB`（与本票无关），后续在收口阶段统一复核。
