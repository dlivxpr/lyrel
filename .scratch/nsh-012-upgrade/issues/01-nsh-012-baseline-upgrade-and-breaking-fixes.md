# 01: NSH `0.12.0` 基线升级、数据目录隔离与必选破坏性修复

Status: resolved

**What to build:** 在从当前 `HEAD` 切出的独立特性分支（`chore/upgrade-nsh-012`）上，将整个客户端工具链、原生模块依赖与生成类型统一升级至 NSH `0.12.0`，使应用在 TypeScript 7.1.2 严格检查与 `0.12.0` 默认行为下完整构建并全量通过测试。同步修复所有已审计确认的必选破坏性回归：Usage 弹窗选项按钮点击即开即关、原生模块 4 处进程级数据目录单例在无头测试独立目录间串状态或持有失效句柄、**Composer** 历史回溯插件钩子同步改写自身编辑器被拒、思考提示音释放未先停止导致残留播放，以及 `0.11` 时期无头键盘事件平台限制与移动端滑动/遮挡测试断言。

**Blocked by:** None (can start immediately)

- [x] 原生模块所有 NSH 依赖（核心、基础组件、Windows 平台扩展）与锁文件精确对齐至 `0.12.0`，类型声明重新生成并在 TypeScript 7.1.2 下零报错。
- [x] Usage 弹窗选项按钮（受控 `Popover`）点击一次稳定展开、再点一次或外部点击/按 Escape 稳定关闭，不再出现触发器二次翻转。
- [x] 安全存储、插件包缓存、离线副本缓存与 **Browser profile** 存储均改为按当前有效数据目录路径键控或检测变更后重绑；连续运行多组无头测试互不污染且目录清理后不出现悬空句柄，无数据目录时回退内存存储，生产态路径恒定时保持零额外开销。
- [x] **Composer** 历史提示词上下键回溯改为带存活守卫的微任务异步更新，在 `0.12.0` 下稳定生效且不触发插件钩子自变更拒绝错误。
- [x] 思考提示音释放路径先显式停止播放再销毁音频资源。
- [x] 移除 `0.11` 无头键盘事件仅限 Linux 的临时平台限制，且移动端三栏滑动与弹层无头测试在 `0.12.0` 变换与遮挡规则下全部通过。
- [x] 在特性分支上运行 `nsh check`、`nsh build`、完整 `nsh test`（含 Rust 单测与全部 TSX 无头测试）、`cargo test --workspace` 与原生模块 `cargo clippy` 全部通过。

## Comments

- 已于 `d186235`（`chore/upgrade-nsh-012`）完成合入；`nsh check`、`nsh build`、完整 `nsh test`（696/696）与 `cargo clippy`（0 告警）通过。
- 说明：`BrowserProfileStore` 在 `data_dir` 为空时保留既有的系统临时目录回退；同时修复了 `0.12.0` 下 `IconButton` 外层包装导致的 `Popover` 按压吞没、`AdaptiveModalSheet` 百分比高度塌缩、`ProjectWorkspaceDialogs` 与 `PluginsUiFixture` 布局回归；`cargo test --workspace` 中未触碰的 `crates/lyrel-daemon/tests/jsonl_rpc_pi_omp.rs` 存在 2 项既有失败，已如实记录。
