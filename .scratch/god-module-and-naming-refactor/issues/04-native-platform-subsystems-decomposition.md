# 04: 原生桥接层桌面守护进程、WebView2 浏览器、传输通道与音频引擎拆解

**What to build:** 在不改变 `lyrel-native` 任何跨语言导出签名与跨平台（桌面、移动、Web/WASM）编译门控的前提下，把其余四个两千余行的混合职责平台子系统按各自独立的变更原因拆成职责清晰的子模块：桌面守护进程管理、Windows 原生浏览器视图、客户端传输通道与音频引擎。

**Blocked by:** 03: 原生桥接层单类薄门面委托与领域 DTO 全面去切片化

**Status:** resolved

- [x] 桌面守护进程管理已拆为跨平台 Sidecar 路径定位、受管本地 **Daemon** 进程启停与版本替换、脱离式 **Terminal worker** 版本目录暂存审计、用户 Shell 配置 CLI 跳板安装/卸载四个子模块。
- [x] Windows 浏览器视图已拆为 DirectComposition 视觉树合成、受控弹窗与快捷键隔离策略、浏览器自动化命令注入驱动三个子模块，非 Windows 与 WASM 门控完好。
- [x] 客户端传输通道已拆为 **Relay** 与 **Connected host** 端点解析、本地命名管道/Unix 套接字 IPC、Noise 安全通道分块握手、WebSocket 会话连接句柄、入站二进制流（**Terminal**、Diff、**Plugin**、文件传输）解复用五个子模块。
- [x] 音频引擎已拆为软件 DSP 重采样与电平计量、合成测试后端、桌面硬件后端、移动/Web 平台桥接契约，导出类接口不变。
- [x] 原生模块测试、Clippy、`nsh check`、`nsh build` 与 Web 打包检查通过，相对基线无新增失败或警告；Windows 上内置浏览器与语音听写做一次手动冒烟确认可用。（注：Windows WebView2 内置浏览器实时冒烟已通过；GUI 麦克风语音听写无法在无头环境自动验证，见评论说明。）

## Comments

### 合入记录

- 来源分支：`refactor/t04-native-subsystems` @ `cf581be196a2695b1fae378599d600ea558262b3`
- 合入方式：`git merge --squash` 合入 `refactor/god-module-and-naming`（基线起点 `e0deb063bb46b026f4ac0b28aa847a2ada373158`）
- 跨工单导入冲突修复：`ext/lyrel-native/tests/integration/browser_proxy_integration.rs` 第 30 行仍引用已被工单 06（`e0deb06`）移除的 `lyrel_daemon::ws_transport::ServerTimingConfig`，已合并至第 21 行 `use lyrel_daemon::context::{ServerTimingConfig, SharedDaemonState};`（未改动 `crates/`、`src/` 或 `locales/`）。

### 拆分结果

旧单文件已全部删除：`ext/lyrel-native/src/{desktop_daemon.rs, browser_webview.rs, transport.rs, audio_engine.rs}`。

| 子系统目录 | 子模块与行数 |
| --- | --- |
| `ext/lyrel-native/src/desktop_daemon/` | `mod.rs` (1183), `managed_process.rs` (634), `sidecar_locator.rs` (396), `shell_cli_installer.rs` (292), `terminal_worker_staging.rs` (219) |
| `ext/lyrel-native/src/browser_webview/` | `mod.rs` (50), `automation_driver.rs` (1435), `windows_compositor.rs` (678), `popup_policy.rs` (506) |
| `ext/lyrel-native/src/transport/` | `mod.rs` (32), `ws_connection.rs` (1514), `noise_channel.rs` (416), `binary_demux.rs` (411), `endpoint.rs` (194), `local_ipc.rs` (96) |
| `ext/lyrel-native/src/audio_engine/` | `mod.rs` (1162), `desktop_cpal.rs` (382), `dsp_level.rs` (354), `platform_bridges.rs` (241), `synthetic_backend.rs` (175) |

### 合并后验证（相对工单 01 基线）

| 检查项 | 结果 | 耗时/详情 | 对比基线 |
| --- | --- | --- | --- |
| 旧文件删除与新目录核对 | PASS | 4 个旧文件均不存在，4 个子目录及全部子模块就绪 | — |
| `cargo clippy --manifest-path ext/lyrel-native/Cargo.toml --all-targets` | PASS (exit 0) | 0 警告（2.00s） | 持平（0 警告） |
| `cargo check --manifest-path ext/lyrel-native/Cargo.toml --target wasm32-unknown-unknown` | PASS (exit 0) | 0 警告（8.04s） | 持平（0 警告） |
| `cargo test --manifest-path ext/lyrel-native/Cargo.toml` | PASS (exit 0) | 单元 **145/145**（0.29s），集成 **26/26**（2.14s），`ssh_tunnel_integration` **4/4** | 持平（0 新增失败） |
| `nsh check` | PASS (exit 0) | `lyrel-native` checked 10.8s / built 20.8s，`No type errors in .` | 持平 |
| `nsh build --split` | PASS (exit 0) | 4.8 MB js, 18.2 MB bytecode, 269 assets（903ms） | 持平 |
| `nsh test -j 8` | PASS (exit 0) | **719 passed, 0 failed**（2m 1s） | 持平（719/719） |
| Windows WebView2 live smoke（临时副本 `scripts/_tmp_wv2_smoke.test.tsx`，跑后已清理） | PASS (exit 0) | **1 passed, 0 failed**（3.6s）：受管 `lyrel-daemon.exe` 启停、多 profile（`default`/`staging`）初始化、`/healthz` 加载及 `javascript:alert(1)` 拦截均通过 | — |
| Hygiene 检查 | PASS | `.nsh/lyrel-*` 目录数 `0`，`*.profraw` 文件数 `0` | 持平 |

### 冒烟限制与既有问题备注

1. **GUI 麦克风语音听写冒烟**：无头测试环境无真实麦克风设备与交互式 GUI，本次未自动化实测麦克风采集听写；音频引擎的软件 DSP、合成后端、热插拔恢复与模拟 WS 听写集成测试均已通过，真实麦克风听写留待人工桌面验收时确认。
2. **`scripts/visual_capture.tsx` 既有问题（本次未越界修改）**：直接复制运行 `--target windows --headless` 时暴露两处既有差异：① 外层测试脚本沙箱未提供 `TEMP`/`TMPDIR`/`TMP`，导致 `makeIsolatedTempDir` 报错；② `scripts/visual_capture.tsx` 使用 `"lyrel.test.webview2.smoke.config"`，与 `src/browser/WebView2SmokeFixture.tsx` 导出的 `"lyrel.smoke.webview2.config"` 不一致。本次仅在临时副本中注入显式 OS 临时目录路径及匹配 key 以完成 WebView2 真实冒烟，并在 `finally` 中彻底清理临时脚本与目录。
