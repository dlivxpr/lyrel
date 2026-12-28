# Lyrel vs Paseo 全量实机对账执行总账本

- **分支**：`fix/paseo-live-parity`（基线提交 `ae6f999`）
- **参考对象**：
  - 本机安装版 Paseo：`C:\Program Files\Paseo\Paseo.exe`
  - 仓库参考源码：`paseo/`
  - Lyrel 规格：`AGENTS.md`、`DESIGN.md`、`GLOSSARY.md`、`docs/adr/0001..0005`、`.scratch/lyrel-paseo/spec.md`、`.scratch/slice-0..9*/`
- **裁决优先级**：1) ADR/Spec/NSH Guides → 2) `Paseo.exe` 实机表现 → 3) `paseo/` 源码细节

## 旅程状态总览

| ID | 旅程名称 | 状态 | Oracle 文档 | Findings 文档 | 回归测试 | 提交 Commit | 备注 / 阻塞说明 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| `J01` | 首次启动引导、窗口壳层、标题栏/菜单与外观设置 | `VERIFIED` | `J01-oracle.md` | `J01-findings.md` | `src/pages/J01Parity.test.tsx` (4/4) | `56cf5e2` | 已完成双端实窗采证、修复 F01-F05 及 Windows 实窗核销 |
| `J02` | 空态首页信息架构、项目 Picker/注册、侧栏分组/筛选/排序/折叠与虚拟化 | `VERIFIED` | `J02-oracle.md` | `J02-findings.md` | `src/components/J02Parity.test.tsx` (3/3) | `7bfd544` | 已修复弹窗自动关闭+预选、Windows 路径建议、跨 Host 折叠键、筛选空态与中文排序文案 |
| `J03` | 项目级新建工作区全路径（目录工作区、新建 Worktree、附加 Worktree、移除） | `VERIFIED` | `J03-oracle.md` | `J03-findings.md` | `relative_inside_root_handles_windows_mixed_slashes` + `J03Parity.test.tsx` | `bbb3ab8` | 已修复新建/附加自动关窗跳转、多 Host 绑定、项目重置与 Windows 混合斜杠，实窗核销全部 4 条路径 |
| `J04` | Composer 全链路（选模、Thinking、`@`/`/` 补全、`Ctrl+L`、发消息、流式、Stop、续轮、幂等） | `VERIFIED` | `J04-oracle.md` | `J04-findings.md` | `windows_backslash_query_matches_relative_file` + `J04Parity.test.tsx` | `2bd734d` | 已修复 Escape 关补全、Windows `@` 路径、defaultThinkingOptionId、draftTextMirror 同步与单字段 RPC diff |
| `J05` | 回合时间线与交互卡片（Reasoning、统计耗时、复制、Fork、Rewind、权限与问答卡） | `VERIFIED` | `J05-oracle.md` | `J05-findings.md` | `reasoning_delta_creates_reasoning_item_type` + `agent_timeline_deep_e2e.test.tsx` (3/3) | `136d462` | 已修复问答卡跨请求草稿重置、复制态自动复位、reasoning delta 分类与历史回合 token 重复显示 |
| `J06` | Workspace 多面板与 DockArea（拆分、重排、Zoom、切 Tab 保活、侧栏联动、外部 CLI 实时发现） | `VERIFIED` | `J06-oracle.md` | `J06-findings.md` | `src/components/J06Parity.test.tsx` (2/2) | `7648fb0` | 已修复 DockArea 增量合并保分屏、creatingTab 不卸载面板、路由同步侧栏高亮与过滤子代理 |
| `J07` | Terminal 全生命周期（默认 Shell/Profile、Windows 初始 CWD、切 Tab 不重建 PTY、附着回放） | `VERIFIED` | `J07-oracle.md` | `J07-findings.md` | `spawn_preserves_cwd` + `explicit_command_does_not_inherit_profile_args` + `terminal_pane_e2e.test.tsx` (2/2) | `acb8531` | 已修复 Windows `\\?\` 规范化、`-NoLogo` 泄露、Terminal 视口重建与路由孤儿 PTY |
| `J08` | 代码工作流表面（Files、Editor 保存/冲突、Changes 实时订阅与退订、Diff Review 注入草稿） | `VERIFIED` | `J08-oracle.md` | `J08-findings.md` | `slice3_native_dual_keying_e2e.test.tsx` (1/1) | `f81efde` | 已修复 diffSubscribe 提早销毁泄漏订阅与 DiffReviewPanel 刷新丢选中文件 |
| `J09` | Settings 各分区与多 Host 严格隔离（Providers、`omp` 开关、`kimi`/`pi` 刷新、双 Host 无串写、Devices 配对、MCP/Usage/Speech/Plugins/About） | `VERIFIED` | `J09-oracle.md` | `J09-findings.md` | `cargo clippy` + `audit_fixes.test.tsx` (8/8) + `J02Parity.test.tsx` (3/3) | `1f825a2` | 已修复 omp 运行时指纹、冷目录区分与 Providers/Usage/Devices 多 Host 隔离守卫 |
| `J10` | 内置 Browser / Automation（Schedules & Workflows）及 CLI 唤醒桌面路由（含空格路径 `open-project`） | `VERIFIED` | `J10-oracle.md` | `J10-findings.md` | `external_protocol_policy.test.ts` (7/7) + `schedules_surface.test.tsx` (8/8) + `browser_surface.test.tsx` (7/7) | `851e759` | 已修复 `+` 空格解码与 `argv[0]` `.exe` 跳过、`SchedulesPage` 响应式加载与 `BrowserTabPane` 异常兜底 |

## 隔离进程 PID 审计表

> 所有由本任务启动的隔离后台进程必须在此登记并在本轮结束时按精确 `PID` 清理，严禁按进程名批量终止。

| 旅程 | 进程用途 | PID | 隔离目录 / 端口 | 状态 |
| --- | --- | --- | --- | --- |
| — | （尚无） | — | — | — |
