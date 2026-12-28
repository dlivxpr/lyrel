# 11: Slice 9 全栈收口验收（10 项双工作区/wasm32/Web 门禁、多角色 lyrel 安全红线审计与 Windows 11 实机视觉核销 DESIGN.md）

**What to build:** 完成 Slice 9 与 Phase 1 最终退出门禁——以真实单一多角色 `lyrel` 二进制、离线 Mock Push HTTP 服务、自托管 Web 产物与 NSH 客户端执行全栈回归与安全红线审计，全绿通过全部 10 项双工作区/`wasm32`/Web 打包门禁，并在当前 Windows 11 宿主实机采集浅/深色 × Normal/Reduced Motion 截图核销 `DESIGN.md` Motion Inventory，如实披露所有未实测平台与外部公网服务。

**Blocked by:** 02: CLI 核心编码工作流命令组（agent + 11 顶级别名、workspace、hidden worktree、project、terminal、script、clone 与隐式 <dir>）；03: CLI 自动化、远连治理、插件与语音命令组（schedule、heartbeat、provider、usage、host、hub、access、auth、permit、plugin、speech）；10: 全平台打包发布流水线、Web 产物接入 lyrel daemon 联调、符号表归档与发布治理检查表

**Status:** resolved

- [x] 完成真实单一多角色 `lyrel` 二进制 + 离线 Mock Push + 自托管 Web + NSH 客户端全链路端到端联调、Slice 0–8 零回归核查（含 UI Gallery 调试入口）及安全/架构红线全量审计：零触碰 `~/.paseo` 与端口 `6767`、`/mcp` 带 `Origin` 硬拒 `403` 且禁用绝不回退 SPA、`client-keypair.json*` 硬拒暴露、诊断包双层脱敏零泄露、`com.example.lyrel` 未私自变更、零签名/更新密钥入仓、`src/ui/` 三条红线与零裸色值、中英 i18n 100% 对等、4 项历史 `COMPAT` 垫片到期窗口明确无误。
- [x] 全部 10 项双工作区与跨目标强制门禁退出码均为 `0`：根工作区 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`、`cargo check -p lyrel-protocol -p lyrel-crypto -p lyrel-workflows --target wasm32-unknown-unknown`；`ext/lyrel-native` `cargo fmt --check`、`cargo clippy --all-targets -- -D warnings`；以及 `nsh check`、`nsh build`、完整 `nsh test` 与 `nsh package --target web`。
- [x] 在当前 Windows 11 宿主实机运行并采集 `Onboarding, Notifications, Permission Guidance, Diagnostics & About/Updater`（覆盖 Onboarding 向导、通知与 `ERR_ACCESS_DENIED` 引导、诊断导出面板、About / Changelog / Updater 界面）浅/深色 × Normal/Reduced Motion 截图；对照 NSH Design Guides Finishing Checklist 与 Accessibility Checklist 目视核查（含键盘导航、焦点恢复与语义色对比度），并如实更新 `DESIGN.md` Motion Inventory 对应行。
- [x] 严守诚实报告纪律：明确标注 macOS、Linux、iOS、Android 真机打包签名与实机视觉、真实 Apple APNs / Google FCM / Expo Push 网关、真实公网更新分发服务器、实时 Web 浏览器视觉以及宿主无 Docker 引擎时的容器实测为未测，绝不以 headless 或 Mock 替代对应实机验证；若实机验证发现可复现的 NSH `0.11.0` 上游缺陷，按最小复现归档于 Slice 9 上游观察记录文档。

## Comments

- 已在本地集成分支 `feat/slice-9-cli-notifications-web-and-release` 完成并验证（提交 `cbfe906 (merge 3e4f92a, review fix 010a22f / a5ca2ec)`）：10 项强制门禁全部 exit 0（含修复后复跑 nsh test 532/532）、红线审计全绿、Windows 11 实机 14 张 PNG 验收并核销 DESIGN.md；macOS/Linux/iOS/Android/实时 Web 浏览器/真实 APNs/FCM/公网更新器如实标未测。 已通过本地 squash merge 合入 `main`（提交 `7c25ffd`）；临时分支、worktree 与中间截图目录已清理（未推送远端、未开 PR）。
- **2026-12-28 — Phase 1 对比审查缺陷修复与零警告复验（保持 `resolved`，提交 `6e444c5`）**：针对基线 `1a5a5cb` 审查报告中确认存在的缺陷，已修复 `STD-01`..`STD-11`、`SPC-01`..`SPC-12`、`UI-01`/`02`/`08`/`10`/`11`/`12`/`13`、`RT-01`/`03`/`05`/`07`/`08`、6 文件批处理稳定性及 host/`wasm32` 全部 clippy 与编译警告（0 处 `[DEBUG-` 残留）。门禁复验：`cargo fmt --check` exit `0`，`cargo clippy --all-targets`（host + `wasm32`）exit `0` 且 0 警告，`cargo test --locked --offline`（workspace + `ext/lyrel-native`）exit `0` 且 0 警告，`nsh check` / `nsh build` exit `0` 且 0 警告，`nsh test --offline` **544/544** 通过，6 文件批处理连续 2 次 **16/16** 通过，`nsh package --target web` exit `0`（`.nsh/out/Lyrel/index.html`，18.5 MB）。有意保留未改：`com.example.lyrel` 占位 ID、`nsh.json`（`1.0.0`）与 `Cargo.toml`（`0.1.0`）版本差异、纯视觉对齐项；Windows 宿主未测项：真实 macOS 菜单/Dock reopen、真实远程 Push/Updater 服务端联调、Docker 引擎构建与桌面端签名/安装。GitHub 仓库 `dlivxpr/lyrel` 当前无 open/closed Issues；未推送远端。
