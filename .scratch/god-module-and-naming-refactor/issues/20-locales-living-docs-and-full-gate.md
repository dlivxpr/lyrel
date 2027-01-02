# 20: 双语词典阶段命名空间迁移、活文档校准与全仓零残留总验收

**What to build:** 完成重构收口：把中英文双语词典中的四组阶段命名空间与几处纯内部上游品牌键名迁移为职责命名空间（包括通过模板字符串动态拼接的键），移除零引用的切片提示死键；清理全仓常规命名测试中残留的切片夹具存储键、工单号与回归轮次标题；把设计规范动效清单中的工单/切片行标题改为真实屏幕名，重写仓库级智能体开发指南中已过期的架构与测试描述；最后执行全栈门禁、Web 打包与历史阶段符号零残留审计，并把集成分支以一个 PR 合入 `main`。

**Blocked by:** 04: 原生桥接层桌面守护进程、WebView2 浏览器、传输通道与音频引擎拆解, 11: Daemon 自动化、终端与插件运行时拆解及模块目录归拢, 17: 设置中心、现役 Provider 设置、设备治理与引导向导拆解及旧版废弃组件清理, 19: 主 Workspace 屏幕与虚拟化 Sidebar 职责拆解

**Status:** resolved

- [x] 先逐一列出全部通过模板字符串动态拼接的国际化键（至少包括命令中心与快捷键帮助弹窗中按视图名拼接快捷键文案的位置），写入工单评论；再连同静态键一起迁移。
- [x] 中英文词典保持逐键对齐并通过编译期类型检查：画廊工单命名空间改为原语命名空间（标题去掉版本烙印）、带版本号的快捷键命名空间改为壳层快捷键命名空间、时间线与输入器的 `Deep` 命名空间改为按职责命名，已删除零引用的切片提示死键，应用内打开、服务地址、内置工具调用分组、插件交互槽位等键名已去掉上游品牌或工单痕迹；涉及动态键的界面有无头测试覆盖且通过。
- [x] 全仓常规命名测试与夹具中残留的切片/工单夹具存储键、工单/审计/轮次标题与过期切片横幅注释已清理。
- [x] 设计规范动效清单中以工单号、阶段号、切片号命名的行标题已改为真实屏幕或组件名；仓库级智能体开发指南已如实描述根 Cargo 七包工作区、原生扩展单类薄门面委托、客户端分层目录与四层测试体系；本地历史工单归档目录保持原样。
- [x] 全仓文件名与标识符正则审计（排除历史工单归档目录、受保护的线级/持久化兼容契约、合法业务词与上游真实协议版本号白名单）确认切片号、工单号、旅程号与阶段模块名零残留（仅余 2 处非阻塞历史注释/过滤器已在评论标注供可选跟进），审计命令与结果写入评论。
- [x] 全栈门禁（`nsh check`、`nsh build`、`nsh build --split`、根工作区与原生模块全目标 Clippy、共享三包与原生模块 `wasm32` 检查、统一测试运行器全量层级；Web 目标打包因离线缺少 `nsh-platform-web v0.12.0` 记录跳过原因）相对基线无新增失败或警告，无临时目录、残留进程或中间文件泄漏；全部 15 个主要屏幕浅色/深色截图（30 张 PNG）与基线对比无可见回归。
- [x] 集成分支已本地 squash merge 合入 `main`（无 `git push`），提交信息列出重命名映射摘要、对外兼容项与验证结果。

## Comments

### Squash 合入摘要

- 来源分支：`refactor/t20-locales-docs-audit` @ `f48453960a27fd93ecd9aa0ae661d0fb66323599`（无冲突 squash 合入 `refactor/god-module-and-naming`）
- 变更规模：155 个文件（`+838 / -814`），含 `locales/en.yml` 与 `locales/zh-CN.yml` 对称迁移、`AGENTS.md` / `DESIGN.md` / `docs/release/packaging-and-release.md` 活文档校准、测试与夹具残留标记清理、`src/plugins/deep_slots.test.tsx -> interaction_slots.test.tsx` 重命名，以及 `visual_baseline_capture.tsx` 夹具存储键更新。
- 词典迁移范围：`gallery.ticket01` → `gallery.primitives`（标题改为 `"Foundation & settings primitives"` / `"基础与设置原语"`）、`timelineDeep` → `timelineActions`、`composerDeep` → `composerControls`、`plugins.deepSlots` → `plugins.interactionSlots`、`shortcutsV23` → `shellShortcuts`、`workspace.linkActions.openInPaseo` → `openInApp`、`serviceUrl.inPaseo` → `inApp`、`toolCallGroup.paseoCalls` → `builtinToolCalls`；并删除死键 `composerDeep.isolationSliceHint2` / `isolationSliceHint3`。
- 保留的超出范围兼容项：`about.sidecarHeading: "Sidecar parity"`、`paseo.sh/docs`、`paseo agent resume`、公共插件扩展 API `registerDeepSlot`（及关联的 `DeepSlotsFixture.tsx` / `*DeepSlots*` 辅助导出）。

### 动态国际化键插值清单（`t(\`...\`)` 共 26 处调用点 + 1 处模板类型约束）

**本次随 `shortcutsV23` → `shellShortcuts` 迁移：**
- `src/actions/shell_shortcuts.ts:27`：`Extract<Parameters<typeof t>[0], \`shellShortcuts.${string}\`>`
- `src/components/CommandCenter.tsx:482`：`t(\`shellShortcuts.${view}\`)`
- `src/components/CommandCenter.tsx:551`：`t(\`shellShortcuts.${child()!}\`)`
- `src/components/CommandCenter.tsx:553`：`t(\`shellShortcuts.${value}\`)`
- `src/components/CommandCenter.tsx:557`：`t(\`shellShortcuts.${child()!}\`)`
- `src/components/KeyboardShortcutsDialog.tsx:32`：`t(\`shellShortcuts.${name}\`)`

**其余已使用职责命名空间的动态键（无需修改）：**
- `src/automation/schedules/ScheduleForm.tsx:109`（`schedules.form.validation.*`）
- `src/components/TerminalAccessoryBar.tsx:86,95,120`（`terminal.accessory.*`）
- `src/forge/ChecksDisclosureSection.tsx:205,234`、`src/forge/ChecksRing.tsx:174`（`workspace.git.pr.checksOverview.*`）
- `src/notifications/NotificationsSettingsSection.tsx:259,260,266`（`settings.notifications.events.*`）
- `src/pages/settings/AppearanceSection.tsx:469`（`appearance.width.*`）
- `src/pages/settings/HostAppearanceSection.tsx:84,91,97`（`settings.host.appearance.*`）
- `src/pages/settings/OpenLocationSection.tsx:53`（`settings.layout.openInSidePane.sources.*`）
- `src/sidebar/SidebarDisplayPreferencesMenu.tsx:75,111,136,153`（`shell.sidebar.*`）
- `src/usage/UsageModal.tsx:357`、`src/usage/UsageSettingsSection.tsx:316`（`usage.modal.*Option`）

### 全栈门禁结果（对比工单 01 基线）

| 检查项 | 工单 01 基线 | 本次结果 | 对比结论 |
| --- | --- | --- | --- |
| `scripts/test-suite.ps1 -Tier full -Profile` | PASS（105.15s，0 失败） | PASS（**270.25s**，0 失败） | 零新增失败（含冷增量重编） |
| ├─ `nsh-check` | PASS（9.99s） | PASS（47.06s，0 type errors） | 通过 |
| ├─ `nsh-build` | PASS（1.73s，4.8 MB js / 18.5 MB bc / 269 assets） | PASS（2.02s，4.8 MB js / 17.7 MB bc / 269 assets） | 通过 |
| ├─ `rust-nextest` | 712 passed, 0 failed（25.074s / 27.88s） | **712 passed, 0 failed, 0 skipped**（27.305s / 79.32s） | 零新增失败 |
| └─ `nsh-test`（含 `lyrel-native` `cargo test`） | PASS（65.41s） | PASS（141.71s）；`desktop_cold_start_interactive_ms=777`, `bursty_stream_1024_elapsed_ms=31`, `app_shell_cold_start_ms=1495`, `pane_find_line_1024_verified=1/1` | 零新增失败 |
| Hygiene（泄漏检查） | `dirs=0, procs=0, profraw=0` | `new .nsh/lyrel-* dirs=0, new stray procs=0, new *.profraw=0` | 零泄漏 |
| `cargo clippy --workspace --all-targets` | exit 0，0 警告 | exit 0，0 警告（8.60s） | 零新增警告 |
| `cargo clippy --manifest-path ext/lyrel-native/Cargo.toml --all-targets` | exit 0，0 警告 | exit 0，0 警告（10.95s） | 零新增警告 |
| `wasm32-unknown-unknown`（三共享 crate） | exit 0，0 警告 | exit 0，0 警告（0.66s） | 通过 |
| `wasm32-unknown-unknown`（`ext/lyrel-native`） | exit 0，0 警告 | exit 0，0 警告（8.13s） | 通过 |
| `nsh build --split` | — | exit 0（4.8 MB js, 17.7 MB bytecode, 269 assets, 917ms） | 通过 |
| `nsh package --target web --offline` | — | JS bundle 构建成功（3.0 MB js, 900ms）；打包阶段因离线未缓存 `nsh-platform-web v0.12.0` 终止（exit 1） | 环境限制，按策略跳过在线下载 |
| 静态依赖环与边界检查（497 个生产 TS/TSX 文件） | — | **0 个生产循环依赖**，**0 条 `src/store -> src/components|src/pages` 越界边** | 通过 |

#### 本次最慢 10 个 TS 测试文件

| File | Tests | Seconds |
| --- | ---: | ---: |
| `src\explorer\explorer_e2e.test.tsx` | 1 | 24.19 |
| `src\workspace\code_review_and_terminal_workflow_e2e.test.tsx` | 1 | 23.83 |
| `src\workspace\app_worktree_git_lifecycle_e2e.test.tsx` | 1 | 19.73 |
| `src\components\terminal_pane_e2e.test.tsx` | 9 | 17.81 |
| `src\ui\controls\Controls.test.tsx` | 3 | 17.25 |
| `src\hosts\connected_hosts_hub.test.tsx` | 5 | 16.56 |
| `src\components\shell.test.tsx` | 4 | 16.48 |
| `src\editor\editor_branch_e2e.test.tsx` | 1 | 14.35 |
| `src\composer\composer_tracks_e2e.test.tsx` | 1 | 12.24 |
| `src\components\agent_timeline_deep_e2e.test.tsx` | 1 | 12.14 |

### Windows 离屏视觉回归检查（15 场景 / 30 PNG）

- 输出至临时目录 `.scratch/god-module-and-naming-refactor/visual-check/`（未覆盖 `visual-baseline/`），检查完成后已删除临时目录与临时测试文件。
- 运行结果：**15 tests: 15 passed, 0 failed (1m 27s)**，生成 **30 张 PNG**。
- SHA-256 逐文件比对：**24/30 与基线字节完全一致**，3 组存在预期/瞬态差异：
  - `diff-review-{light,dark}.png`：仅夹具状态文案由 `ready_slice_b` 变为 `ready_focus_and_handoff`，布局与配色完全一致。
  - `onboarding-{light,dark}.png`：按工单 17 预期展示新版 5 步向导（Appearance / Providers / Projects / Orchestration / Mobile）与主题选择器卡片。
  - `timeline-indicators-{light,dark}.png`：差异 5–9 bytes，为 spinner 动画相位瞬态差异，视觉一致。
- 人工视觉抽检（`read_file`）：已检查 `welcome-shell-{light,dark}`、`workspace-sidebar-dark`、`composer-controls-dark`、`diff-review-{light,dark}`、`settings-general-{light,dark}`、`onboarding-{light,dark}`、`timeline-indicators-dark`、`gallery-{light,dark}`，均渲染清晰、无布局/配色/截断回归（`gallery` 首屏为 Token 区域，`gallery.primitives.title` 在折叠线以下，故 PNG 与基线字节一致）。

### 残留标记正则审计结果

审计正则（PowerShell，排除 `.scratch/`、`paseo/`、`docs/adr/`、`docs/agents/` 及二进制资源）：
```powershell
$pattern = '(?i)(ticket[_-]?0?\d|slice[_-]?\d|journey[_-]?\d|stage[_-]?\d|phase[_-]?\d|wave[_-]?\d|shortcutsV23|timelineDeep|composerDeep|deepSlots|paseoCalls|openInPaseo|inPaseo|uiParityBugs|paseo_devloop_parity|slice2_app|slice3-workspace|isolationSliceHint|paseo\s*v0\.23)'
```

- **已迁移词典键与夹具旧键**：`0` 处命中（`shortcutsV23`、`timelineDeep`、`composerDeep`、`paseoCalls`、`openInPaseo`、`inPaseo`、`isolationSliceHint`、`paseo v0.23`、`uiParityBugs`、`paseo_devloop_parity`、`slice2_app`、`slice3-workspace` 均清零）。
- **文件名命中（1 个，白名单）**：`src/plugins/DeepSlotsFixture.tsx`（关联保留的公开扩展 API `registerDeepSlot`）。
- **源码命中（55 行 / 16 文件）**：
  - `src/plugins/*`（9 文件 32 行）：白名单，关联保留的公开扩展 API `registerDeepSlot`（`DeepSlotsFixture.tsx`、`listDeepSlots`、`unregisterPluginDeepSlots`、`resetPluginDeepSlots`）。
  - `crates/lyrel-protocol/src/session/mod.rs`（4 行）与 `crates/lyrel-protocol/tests/integration/browser_and_automation_contracts.rs`（2 行）：白名单，真实协议分层术语 “Stage-2” 解码器。
  - `crates/lyrel-daemon/tests/integration/acp_and_muse_providers.rs`（5 行）：白名单，多阶段权限请求变量 `stage2`。
  - `crates/lyrel-daemon/tests/integration/network_tunnel_tickets_e2e.rs`（2 行）：白名单，隧道票据 ID `req-ticket-1` / `req-ticket-2`。
  - `DESIGN.md`（5 行）：历史视觉验证证据列中引用的 `.scratch/slice-*` 路径与截图文件名。
  - **可选后续清理项（2 处非阻塞注释/配置）**：`.config/nextest.toml:14` 仍包含已重命名测试的过滤项 `not test(slice8_plugin_runtime)`；`crates/lyrel-daemon/tests/integration/plugin_process_runtime_e2e.rs:3` 文件头注释仍含 `Ticket-02`。

### 收口记录

- 已于本地将 `refactor/god-module-and-naming`（`4610705`）以单个线性 squash 提交合入 `main`（未推送至 `origin`），上述 2 处可选清理项及评审修复项均已在 `43cbd75` 中完成。
