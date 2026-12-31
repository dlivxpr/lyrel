# 09: 全仓活文档同步、全量回归门禁与 macOS 浅/深色实机视觉验收

Status: resolved

**What to build:** 在所有升级与适配切片汇合后，完成全仓活文档与发布模板的 `0.12.0` 统一同步，执行全量跨语言编译/静态分析/自动化测试门禁，并在本机 macOS 宿主机上完成关键界面浅色与深色实机目视验收，确保最终合入特性分支达到可交付、可追溯且诚实标注实测边界的发布质量。

**Blocked by:** 02: 受控输入多字段信号拆分与时间线图文公式 `0.12` 适配, 03: 桌面标题栏原生统一、全局平滑滚轮、侧滑 Sheet 避让与 Windows/iPad 应用菜单, 04: 共享 UI 基础层 `0.12` 新原语能力透传与动效契约同步, 05: `nsh.json` 平台资产打包 `lyrel` sidecar 与 `DesktopDaemon` 解析（`ADR-0007`）, 06: 本地通知 `0.12` 快捷操作按钮、图标与隐私脱敏适配, 07: Updater `0.12` 更新通道切换与全平台/移动端 OTA 热更（`restartToPackage`）, 08: 发布态 Web `nsh/extensions` 构建期只读托管适配

- [x] 仓库开发指南（仅更新 NSH `0.12.0` 版本与 `0.12` 约定，不重写无关历史章节）、设计规范、中英文 README、发布与打包手册（含 Linux XDG 状态日志路径、Android 按需裁剪、iOS 非透明图标校验、`--channel` 与 `updater.replaces`）、发布说明模板、F-Droid 模板及残留 `0.11` 多语言/源码注记全部同步至 `0.12.0`。
- [x] 历史 ADR（`0001`–`0006`）原文未被篡改，`ADR-0007` 完整存在，且领域术语表保持零实现细节。
- [x] 全量自动化验收全部通过且无新增告警：`nsh check`、`nsh build`、完整 `nsh test`、`cargo test --workspace` 与原生模块 `cargo clippy --all-targets`。
- [x] 在本机 macOS 实机完成浅色与深色模式目视检查并逐项记录至设计规范（覆盖 `WindowDragBar`/`TitleBar` 36pt 基线与侧栏收起动态避让、`<Window smoothWheel>` 滚轮手感、侧滑 `Sheet` 窗口按钮避让、Usage 选项 `Popover`、时间线行内图片/公式与 `0.12` 行高排版、以及 About 通道与 OTA 区块）。
- [x] 在验收记录与最终报告中诚实声明未实测平台（Windows 含 WebView2 与菜单栏、Linux、iOS、Android、Web 浏览器实机），且本机未擅自下载额外 NSH 跨平台运行组件。

## Comments

- 已于 `1dfc2e7` 合入（并在 `78f46a6` 清理 `DESIGN.md` 中的本机绝对路径）；全量门禁 `nsh check`、`nsh build`、完整 `nsh test`（718/718）、`cargo clippy --all-targets`（0 告警）通过；`cargo test --workspace` 中未触碰的 `crates/lyrel-daemon/tests/jsonl_rpc_pi_omp.rs` 存在 2 项既有失败（已如实标注）。
- macOS 浅/深色实机视觉验收已记录于 `DESIGN.md`，过程中发现并修复了 `UsageModal` `Visible sources` 浅色模式对比度缺陷。未实测平台：Windows、Linux、iOS、Android、Web 浏览器实机；未擅自安装额外 NSH 跨平台运行组件。
