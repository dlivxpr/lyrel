# 11: Slice 4 全栈收口验收（10 项双工作区/wasm32/Web 门禁、Windows 11 实机截图核销 DESIGN.md Motion Inventory 与零回归审计）

**What to build:** 完成 Slice 4 最终退出门禁——执行全量安全红线与 Slice 0–3 零回归审计，全绿通过 10 项双工作区 / `wasm32` / Web 打包门禁，在当前 Windows 11 宿主采集 **Devices, Pairing & Connected Hosts** 浅/深色 × Normal/Reduced Motion 实机截图并核销 `DESIGN.md` Motion Inventory 对应行，如实记录未测平台与任何最小可复现的 NSH `0.11.0` 上游缺陷。

**Blocked by:** 09: 跨端 Devices 访问治理、Relay 自托管配置与 QR Pairing invitation 面板；10: 跨端 Connected host 管理面板、侧栏三条件 Host badge 与 Hub / Triggers 管理面

**Status:** resolved

- [x] 静态架构与安全红线审计及 Slice 0–3 零回归全数通过：零 legacy NaCl `box` 与零 `requireProtectedSecurity: false`；全部日志与错误管线零泄露密钥/邀请 token/密码/**Hub** 凭据/隧道票据；`file-transfer` 持续硬拒 `$LYREL_HOME` 密钥与 `client-keypair.json*`；主题定义外零裸色值；共享 UI 层外零直接 `nsh/base` 控件导入且共享 UI 层零反向依赖页面/store；三个共享 Rust crate 零 `nsh-core`/`tokio` 依赖；应用清单保持占位 ID `com.example.lyrel` 未改动；零触碰 `~/.paseo` 与端口 `6767`；中英翻译键 100% 对等；UI Gallery 与 Slice 0–3 全部既有测试零回归。
- [x] 全部 10 项双工作区与跨目标强制门禁退出码均为 `0`：根工作区 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`、`cargo check -p lyrel-protocol -p lyrel-crypto -p lyrel-workflows --target wasm32-unknown-unknown`；`lyrel-native` 的 `cargo fmt --check` 与 `cargo clippy --all-targets -- -D warnings`；以及 `nsh check`、`nsh build`、完整 `nsh test` 与 `nsh package --target web`。
- [x] 在当前 Windows 11 宿主通过 `nsh test --target windows` 实机运行并采集 **Devices, Pairing & Connected Hosts**（QR 配对弹窗进出场、Owner/Operator/Viewer 权限预设展开、**Connected host** 连接状态 pill 过渡、撤销确认 `AlertDialog` 与 **Hub** 状态面板）浅/深色 × Normal/Reduced Motion 截图，逐项审查 NSH Design Guides Finishing Checklist 与 Accessibility Checklist，更新 `DESIGN.md` Motion Inventory 的 `Devices, Pairing & Connected Hosts` 行核销状态。
- [x] 严格遵守诚实报告纪律：未在对应宿主实测的平台（macOS / Linux / iOS / Android 含真机相机扫码 / Web 浏览器实机视觉以及跨宿主真实 SSH 环境）必须明确标为未测，严禁以 headless 或 Windows 运行替代其他平台验收。
- [x] 排查并整理实机验证中发现的任何 NSH `0.11.0` 本体缺陷：仅对具备最小复现的问题单立上游跟踪笔记，不在业务层堆砌脆弱 hack。

## Comments

- 已合入本地集成分支 `feat/slice-4-remote-connectivity-and-orchestration`（实现 commit `6e10681`，合并 commit `fa481c2`，0 冲突）。
- 10 项强制门禁在 Ticket 11 顺序执行全部退出码 `0`：根 `fmt`/`clippy`、`cargo test --workspace`（343/343 passed）、共享三 crate `wasm32-unknown-unknown`、`ext/lyrel-native` `fmt`/`clippy`、`nsh check`、`nsh build`、`nsh test`（279/279 passed）、`nsh package --target web`（16.0 MB）；合并后独立校验 `nsh check`/`nsh build` 退出码 `0`。
- Windows 11 实机采集 7 张 PNG（均经人工逐张 `read_file` 复核）：`devices-light-normal.png`、`pairing-qr-light-normal.png`、`pairing-qr-dark-reduced.png`、`revoke-alert-dark-normal.png`、`hosts-hub-light-normal.png`、`hosts-hub-triggers-light-normal.png`、`hosts-hub-dark-reduced.png`，已更新 `DESIGN.md` Motion Inventory `Devices, Pairing & Connected Hosts` 行。
- 人工复核与终审修复：① `Switch.tsx` 经 Spec 审查 `System.Drawing.Bitmap` 程序化像素测量证实滑块渲染正确（`checked=true` 在右侧、`checked=false` 在左侧，无需改动 `Switch.tsx`）；② `Slice4VisualFixture.tsx` 中示例权限字符串 `agent.execute` 已在终审修复（`d5c4e0f`）替换为规范权限名 `workspace.manage` / `workspace.write` 并重拍复核；③ NSH `0.11.0` 上游观察：深色模式下 Windows 原生 `AlertDialog` `Cancel` 按钮使用系统淡紫色焦点底色（`AlertDialog.show` 未暴露主题色定制）。
- 未实测平台已诚实标注：macOS / Linux / iOS / Android（含真机相机扫码）/ Web 浏览器实机渲染 / 真实跨宿主 SSH / 真实公网 `wss://` 与 `https://` 端点。
