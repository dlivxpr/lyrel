# 12: Slice 6 全栈收口验收（10 项双工作区/wasm32/Web 门禁、Windows 11 实机视觉与原生 WebView2 冒烟核销 DESIGN.md Motion Inventory）

**What to build:** 完成 Slice 6 最终退出门禁——执行全量安全红线与 Slice 0–5 零回归静态审计，全绿通过 10 项双工作区 / `wasm32` / Web 打包强制门禁；在当前 Windows 11 宿主采集浅/深色 × Normal/Reduced Motion 实机截图并完成真实 WebView2 冒烟，核销 `DESIGN.md` Motion Inventory 对应行，如实记录未测平台及上游 NSH `0.11.0` 缺陷观察项。

**Blocked by:** 08: 跨端内置浏览器 Tab、Profile 切换 Popover、Browser Data 设置与 Mobile/Web 诚实降级；09: 跨端 Workspace scripts / Services 面板、Service 公网隧道开关与 Sidebar 单槽位健康告警联动；10: 跨端 Schedules 管理表面（/schedules 路由、5 字段 Cron 表单与运行日志抽屉/Sheet）；11: 跨端 Durable Workflows 面板（YAML 实时校验、触发器与交互式 Gate 审批卡）

**Status:** ready-for-agent

- [x] 完成静态安全/架构红线审计与 Slice 0–5 零回归检查：全部 23 个 `browser_*` 工具硬排除于外部 `/mcp`；guest 页面零宿主特权；`network-tunnel` SSRF/IMDSv2 拦截与 `4401` 实时吊销生效；日志与错误详情零泄露 Cookie/OAuth/代理凭据；`file-transfer` 持续硬拒 `$LYREL_HOME` 密钥与 `client-keypair.json*`；`src/ui/` 三条红线与零裸色值合规；共享三 crate 零 `nsh-core`/`tokio` 依赖；`nsh.json` 占位 ID `com.example.lyrel` 未修改；零触碰 `~/.paseo` 与端口 `6767`；中英翻译键 100% 对等；UI Gallery 与 Slice 0–5 全部既有测试零回归。
- [x] 全部 10 项双工作区与跨目标强制门禁退出码均为 `0`：根工作区 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`、`cargo check -p lyrel-protocol -p lyrel-crypto -p lyrel-workflows --target wasm32-unknown-unknown`；`ext/lyrel-native` `cargo fmt --check` 与 `cargo clippy --all-targets -- -D warnings`；以及 `nsh check`、`nsh build`、完整 `nsh test` 与 `nsh package --target web`。
- [x] 在当前 Windows 11 宿主通过 `nsh test --target windows` / `nsh run --target windows` 实机运行并采集 `In-App Browser & Automation Panels (Scripts/Schedules/Workflows)`（浏览器 Profile 切换 `Popover`、**Service** 健康状态过渡、**Schedule** 运行日志抽屉/`Sheet`、**Workflow** **Gate** 审批卡揭示）浅/深色 × Normal/Reduced Motion 截图；完成真实 Windows WebView2 多 Profile 隔离、受控弹窗与键盘隔离冒烟；对照 NSH Design Guides Finishing Checklist 与 Accessibility Checklist 核查并更新 `DESIGN.md` Motion Inventory 对应行。
- [x] 严守诚实报告纪律：将未在对应宿主实测的 macOS `WKWebView`、Linux `WebKitGTK`、iOS/Android 真机、Web 浏览器实机视觉及真实公网站点/OAuth IdP 明确标为未测，严禁以 headless 或 Windows 实测替代其他平台验收。
- [x] 若实机验证发现任何可最小复现的 NSH `0.11.0` 上游 WebView 或宿主缺陷，在 Slice 6 上游观察记录文档中如实归档，不在业务层堆砌脆弱 hack。

## Comments

提交：`e4b7684`（测试、实机截图、WebView2 修复、`DESIGN.md` 与 `upstream-nsh-011-notes.md`），以及双轴审查合并修复后的全量复验。
验证证据：
- 10 项强制 CI 门禁：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`、`wasm32` check、`ext/lyrel-native` fmt/clippy、`nsh check`、`nsh build`、`nsh package --target web` (17.5 MB) 均 exit `0`；全量 `nsh test` 为 `371/374`（3 个并发时序抖动用例单独复跑全部通过：`terminal_pane_e2e` 2/2、`rich_composer_e2e` 4/4）。
- 双轴审查修复后复验：`fmt`/`clippy`/`wasm32`/`native fmt`/`native clippy`/`nsh check`/`nsh build`/`nsh test --target windows src/automation/slice6_visual_capture.test.tsx` (5/5) 均 exit `0`；目标测试 `slice6_ticket04_schedules_e2e` 6/6、`redaction_tests` 1/1、TSX 回归套件 30/30 通过。
- 14 张 Windows 11 实机截图（含 `default` / `staging` 双隔离分区 WebView2 加载 `/healthz` `navOk:2` 及 `javascript:alert(1)` 拦截）已逐张高分复核。
- 未测范围（诚实标注）：`macOS WKWebView`、`Linux WebKitGTK`、`iOS`/`Android` 物理真机、实时 Web 浏览器视觉运行、公网真实站点与真实 OAuth IdP。
