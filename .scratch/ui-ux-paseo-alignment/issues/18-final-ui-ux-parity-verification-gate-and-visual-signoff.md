# 18: 全量 UI/UX 对齐终验门禁与实机视觉回归签收

- `Status: wontfix`
- `Wave: Wave 3`
- `Priority: P0/P1`
- `Category: 终验门禁`
- `Blocked by: 01, 02, 03, 04, 05, 06, 07, 08, 09, 10, 11, 12, 13, 14, 15, 16, 17`

## 当前验证事实（2026-12-30）

- 已修复并在最后一次 `nsh check` 后验证 `WorkspaceSwitcherHud`、`NewWorkspaceScreen`、`RichComposer` 的本轮 reactive write maintenance；focused tests 中不再出现 signal-write warning。
- 当前 integration 分支 Windows host 已真实运行于隔离 `LYREL_HOME`，并完成 Welcome/empty sidebar、Settings IA、Command Center、Keyboard Shortcuts、UI Gallery 四种主题/动效组合、Add Project 三标签和 New Workspace `Project directory`/`New worktree` 入口的 AX/截图观察。
- 已按最终对比要求启动隔离 `C:\Program Files\Paseo\Paseo.exe` `v0.23.0`，完成空壳、Settings 通用页和 Command Center 的 Light/Dark 对照截图；共同的壳层/Settings IA/四根 Tab 已记录，Paseo 与 Lyrel 的动态操作列表差异已明确标注，未宣称逐项文案一致。
- 旧 `lyrel-ticket01-live` 进程树和已确认无独有未提交内容的 `omp-ticket01-ccd1a4` `ovnfs` checkout 已清理。
- 43 景逐景对照、真实 workspace/Pi turn、Dock/Explorer/Diff/Browser/Schedules/Plugins 深路径和全量 `nsh test` 尚未完成；以 [工单 19](19-remaining-paseo-parity-and-verification.md) 为后续验收入口。

## 目标与背景

作为整个 Paseo `v0.23.0` UI/UX 对齐工程的最终验收关口，逐景对照 [paseo-ui-ux-reference.md](../paseo-ui-ux-reference.md) 中的 **43 张实机截图**与实时隔离运行的 `Paseo.exe`（`v0.23.0`），完成全量自动化门禁、视觉像素级人工/AI 复核、键盘与无障碍复核以及 `DESIGN.md` Motion Inventory 终验签收。

## Paseo 对照基准

- 参考文档：[paseo-ui-ux-reference.md 全文](../paseo-ui-ux-reference.md)
- 对照截图目录：`../screenshots/`（全部 43 张 PNG）
- 设计规范：[DESIGN.md](../../../DESIGN.md)（Finishing Checklist & Accessibility Checklist & Motion Inventory）

## 具体验收内容

1. **全量自动化门禁**：
   - `nsh check`（零 TS/Cargo 错误）
   - `nsh build`（打包、资源、能力白名单零错误）
   - `nsh test`（全量 Rust `cargo test` + 全量 TSX headless 测试）
   - 根工作区 `cargo test --workspace`、`cargo clippy --workspace --all-targets` 与共享 crate `--target wasm32-unknown-unknown` 检查
   - `locales/en.yml` 与 `locales/zh-CN.yml` 100% 键对齐，检查零残余硬编码中文/英文漏翻
2. **Windows 11 实机逐景对比（Light/Dark × Normal/Reduced Motion）**：
   - 隔离启动 `Paseo.exe`（`v0.23.0`）与 `nsh run --target windows` 同屏/同场景逐一核对全部核心界面：
     - Onboarding 5 步 + 0-Host 欢迎页 + 空侧栏
     - Add Project 3-Tab + ProjectEditSheet + New Workspace 内联表单
     - 侧栏分组/排序/显示偏好/HoverCard/MetaRow/多选 Toast/底栏溢出
     - Command Center 4-Tab + Archived + MRU `Ctrl+Tab` HUD + `?` 快捷键弹窗
     - 工作区顶栏（Scripts/编辑器/Git 15 动作）+ 标签栏 + 右侧多标签 Dock + Focus mode
     - 实跑 `Pi` 对话回合（气泡/工具展开 `IndentRail`/TurnFooter/ContextRing/ModelBrowser/Tracks/听写与语音覆盖层）
     - Files/Changes/Commits/Diff（隐藏空白/换行/Review 双动作）/HTML/Image/Markdown 预览/Terminal/Schedules/Workflows/Browser（14 视口+元素批注）
     - Settings 全部 8+12 分组 + 3 钻取详情页 + Usage 3 表面 + 顶层多 Host `PluginsScreen` + 5-Tab `PluginPage`
     - `< 600pt` 窄窗紧凑布局（`PhoneSidebarChrome`、`MobileWorkspaceTabSwitcher`、`TerminalAccessoryBar`）
3. **无障碍、键盘与边界状态清单**：
   - 全站核心路径可纯键盘完成，焦点环可见，浮层关闭后焦点准确回归触发器。
   - 检查所有加载/空态/错误/禁用/离线/拒绝态均明确呈现且无假按钮。
   - 逐行更新 `DESIGN.md` 第 7 节 Motion Inventory 验证记录与日期；未实测平台（如 macOS/Linux/真机 iOS/Android）如实标注为未测。
4. **文档与仓库清洁收口**：
   - 验证临时隔离目录与隔离 daemon/app 进程清理干净。
   - 产出终验签收报告 `.scratch/ui-ux-paseo-alignment/signoff-report.md`（记录前后对比截图路径、剩余已知上游 NSH `0.11.0` 限制与未测平台声明）。

## 验收标准

- [ ] 全部自动化检查与测试 100% 通过。
- [ ] Windows 11 43 景逐项对照完成，所有 P0 视觉/交互偏差清零（或显式标注上游 NSH `0.11.0` 限制）。
- [ ] `DESIGN.md` Motion Inventory 全部新增/变更行已更新真实核验结果。
- [ ] 终验签收报告落盘，临时测试进程与目录零残留。

## Comments

- **2026-12-30 — 归档关闭（未签收）**：本轮对齐实现已 squash 合入本地 `main`。Windows 实窗对照仅覆盖可达子集；focused tests 33/35，43 景、真实工作区/Pi、完整后端路径与跨平台验收均未完成。未通过或未验证项移交 [工单 19](19-remaining-paseo-parity-and-verification.md)，上方验收清单不改为通过。
