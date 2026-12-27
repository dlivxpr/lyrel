# 11: Slice 5 全栈收口验收（10 项双工作区/wasm32/Web 门禁、Windows 11 实机截图核销 DESIGN.md Motion Inventory 与零回归审计）

**What to build:** 完成 Slice 5 最终退出门禁——执行全部安全红线与 Slice 0–4 零回归静态审计，顺序全绿通过 10 项双工作区 / `wasm32` / Web 打包门禁，在当前 Windows 11 宿主实机采集浅/深色 × Normal/Reduced Motion 截图并核销 `DESIGN.md` Motion Inventory 对应行，如实记录未实测平台、真实公网厂商/隧道未测项及任何最小可复现的 NSH `0.11.0` 上游缺陷。

**Blocked by:** 07: lyrel-daemon 补齐剩余 4 个独立 + 3 个 Provider 内嵌纯 Rust Usage sources（14 源完备）；09: 跨端 Usage 监控表面（Check usage 开关、侧栏页脚摘要、Usage 模态框/Sheet 与单 Agent session 用量卡片）；10: 跨端外部 MCP Settings 与客户端接入指引表面

**Status:** resolved

- [x] 静态架构与安全红线审计及 Slice 0–4 零回归全数通过：`/mcp` 携带任意 `Origin` 必拒 `403`、隧道临时 listener 仅暴露 `/mcp` 与 `/oauth/*`、外部 `/mcp` 零暴露 `heartbeat`/`voice`/`browser_*`、`tailscale-funnel` 零 `--bg`、全部日志与错误管线零泄露令牌/OAuth key/Usage 凭据、`file-transfer` 持续硬拒 `$LYREL_HOME` 密钥与 `client-keypair.json*`；主题定义外零裸色值、`src/ui/` 外零直接导入 `nsh/base` 或 `nsh/base/plot`、`src/ui/` 零反向依赖页面/store；三个共享 Rust crate 零 `nsh-core`/`tokio` 依赖；应用清单保持占位 ID `com.example.lyrel` 未改动；零触碰 `~/.paseo` 与端口 `6767`；中英翻译键 100% 对等；UI Gallery 与 Slice 0–4 全部既有测试零回归。
- [x] 全部 10 项双工作区与跨目标强制门禁退出码均为 `0`：根工作区 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`、`cargo check -p lyrel-protocol -p lyrel-crypto -p lyrel-workflows --target wasm32-unknown-unknown`；`ext/lyrel-native` 的 `cargo fmt --check` 与 `cargo clippy --all-targets -- -D warnings`；以及 `nsh check`、`nsh build`、完整 `nsh test` 与 `nsh package --target web`。
- [x] 在当前 Windows 11 宿主通过 `nsh test --target windows` 实机运行并采集 `Usage Modal, Sidebar Footer & External MCP Settings`（Usage 模态框进出场与 `nsh/base/plot` 图表、侧栏页脚 Skeleton-to-Data 过渡、MCP 审批徽章与令牌单次揭示、撤销确认 `AlertDialog`）浅/深色 × Normal/Reduced Motion 截图，逐项审查 NSH Design Guides Finishing Checklist 与 Accessibility Checklist，更新 `DESIGN.md` Motion Inventory 对应行核销状态。
- [x] 严格遵守诚实报告纪律：未在对应宿主实测的平台（macOS / Linux / iOS / Android / Web 浏览器实机视觉）与真实公网厂商配额 API / 真实 `cloudflared` 与 `tailscale` 环境明确标为未测，严禁以 headless 或 Windows 运行替代其他平台验收。
- [x] 排查并整理实机验证中发现的任何 NSH `0.11.0` 本体缺陷：仅对具备最小复现的问题单立上游跟踪笔记，不在业务层堆砌脆弱 hack。

## Comments

- 已审查全量 diff 与核心实机截图（协调者亲自 via `read_file` 复检 `usage-modal-light-normal.png`、`usage-modal-dark-reduced.png`、`usage-sidebar-populated-light-normal.png`、`mcp-settings-light-normal.png`、`mcp-token-reveal-dark-reduced.png`、`mcp-revoke-alert-dark-normal.png`）并合入本地集成分支 `feat/slice-5-external-mcp-tunnels-and-usage`（实现 commit `6e2b349`，合并 commit `c8f6926`，0 冲突）。
- 10 项强制门禁全部 exit `0`：根工作区 `fmt`/`clippy -- -D warnings`/`cargo test --workspace -- --test-threads=2`（391 passed across 74 suites）/`wasm32` 检查；`ext/lyrel-native` `fmt`/`clippy -- -D warnings`；`nsh check`/`nsh build`/`nsh test`（76 Rust + 329 TSX passed）/`nsh package --target web`（17.0 MB）。
- 实机发现并修复 3 项真实问题：① `UsageModal` 桌面 `Dialog` 内 `<Scroll class="max-h-128 flex-1">` 坍缩为 0px 高（改用显式 `maxHeight` 并放宽 `maxWidth` 至 `720px` 后重采确认）；② Slice 4 测试 `slice4_ticket04_connected_hosts_e2e.rs` 中未 URL 编码 `?invite=` 导致标准 base64 `+` 解码失败；③ `connected_hosts_hub.test.tsx` 在 Settings 新增 MCP/Usage 区块后需先滚动定位。
- 实机截图与 `DESIGN.md`：全部 13 张 PNG 存放于会话 scratch 目录，已如实核销 `DESIGN.md` 中 `Usage Modal, Sidebar Footer & External MCP Settings` 行，并记录 NSH `0.11.0` 上游现象（Windows 深色 `AlertDialog` `Cancel` 按钮使用系统薰衣草色）。
- 未测范围：macOS / Linux / iOS / Android / Web 浏览器实机视觉、真实公网厂商配额 API、真实 `cloudflared` / `tailscale` 二进制及 Unix `SIGTERM` → `2_000ms` → `SIGKILL` 分支未在本机实测。
