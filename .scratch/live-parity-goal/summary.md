# Lyrel vs Paseo 全量实机对账与自主修复总结

- **执行分支**：`fix/paseo-live-parity`（基于 `main@ae6f999`，未执行 `git push`）
- **隔离纪律**：全程使用独立临时目录（`%TEMP%\lyrel-parity-env\*`）与随机空闲 loopback 端口，零触碰用户日常运行的 `Paseo.exe` 与 `~/.paseo` / `~/.lyrel`，全部临时进程均已按精确 `PID` 清理。
- **核心产物**：
  - 旅程总账本：[ledger.md](./ledger.md)（`J01`–`J10` 全部 `VERIFIED`）
  - Spec vs Paseo 设计差异台账：[spec-vs-paseo-divergences.md](./spec-vs-paseo-divergences.md)（共登记 25 条差异，含 16 条 `A-疑似规格误判/遗漏` 已按严重度置顶 + 9 条 `B-明确架构取舍`）
  - 各旅程 Oracle 与 Findings：`J01`–`J10-oracle.md`、`J01`–`J10-findings.md`

## 一、10 个原子修复 Commit 清单

| 旅程 | Commit | 修复内容摘要 |
| --- | --- | --- |
| `J01` | `56cf5e2` | 修复 `WindowDragBar` 响应式安全边距、`themeToggle` 同步 `appearance_store` 与持久化、重开 Onboarding 关闭不覆盖 `completed`、字号输入框草稿编辑、`system` 卡片双半预览与 `syntaxTheme` 实时配色 |
| `J02` | `7bfd544` | 修复 `AddProjectDialog` 成功后自动关闭并预选新项目、Windows 路径 `directorySuggestions` 拆分拼接、侧栏跨 Host 折叠隔离、筛选无结果空态与清除按钮、中文排序文案 |
| `J03` | `bbb3ab8` | 修复 `NewWorkspaceDialog` 创建/附加工作区成功后自动关闭并导航、多 Host `hostId` 透传、`NewWorkspaceScreen` 重置无项目选择、Windows 混合斜杠 `relative_inside_root` |
| `J04` | `2bd734d` | 修复 `Escape` 关闭 `@`/`/` 补全弹窗防止误中断智能体、Windows 反斜杠 `@files` 路径归一化、`defaultThinkingOptionId` 优先选中、`draftTextMirror` 全路径同步、`AgentSessionPane` 单字段按需发 RPC |
| `J05` | `136d462` | 修复 `QuestionStepCard` 跨请求草稿重置、`TurnFooterBar` 复制态 2s 自动复位、Rust `timeline_reducer` 保留 `reasoning_delta` 类型、避免历史回合重复展示会话总 token |
| `J06` | `7648fb0` | 修复 `creatingTab` 不卸载 `<DockArea>`、模块级 `dockLayoutByWorkspace` 与增量 `reconcileDockLayout` 保分屏/重排、路由同步侧栏高亮、外部 CLI 实时发现过滤 `parentAgentId` 子代理 |
| `J07` | `acb8531` | 修复 Windows `\\?\` 逐字前缀在 `pty_manager` 元数据与 `ListFilter::matches` 的规范化、阻断 PowerShell `-NoLogo` 泄露给显式命令、稳定 `<Terminal>` 视口不随状态/标题重建、路由附着未命中不建孤儿 PTY |
| `J08` | `f81efde` | 修复快速切工作区时 `diffSubscribe` in-flight 期间提前 `apiRef.dispose()` 导致的订阅泄漏、保留 `DiffReviewPanel` 实时刷新时的当前选中文件 |
| `J09` | `1f825a2` | 修复 `omp` `binary_fingerprint()` 读取运行时 `is_enabled()`、区分 `kimi`/`OnDemand` 冷目录与“0 模型”并保留版本显示、强化 Providers/Usage/Devices 多 Host 切换隔离与过期响应丢弃 |
| `J10` | `851e759` | 修复 `lyrel://open-project?dir=...` 中 `+` 空格解码还原与 `secondInstance` 跳过 Windows `.exe` `argv[0]`、`SchedulesPage` 响应式随 Host 连接加载、`BrowserTabPane` 异常兜底 |

## 二、新增回归测试索引

- `src/pages/J01Parity.test.tsx`（4 tests，Windows 1280×800 真实 `App.tsx` 入口）
- `src/components/J02Parity.test.tsx`（3 tests，含 Windows 路径拆分、跨 Host 折叠与 Popover 联动）
- `src/components/J03Parity.test.tsx` + `crates/lyrel-daemon/src/file_guard.rs` (`relative_inside_root_handles_windows_mixed_slashes`)
- `src/composer/J04Parity.test.tsx` + `crates/lyrel-daemon/src/directory_suggestions.rs` (`windows_backslash_query_matches_relative_file`)
- `ext/lyrel-native/src/timeline_reducer.rs` (`reasoning_delta_creates_reasoning_item_type`)
- `src/components/J06Parity.test.tsx`（2 tests：`reconcileDockLayout` 多分屏增量合并 & `filterAgentsForWorkspace` 子代理过滤）
- `crates/lyrel-daemon/src/terminal_profiles.rs` (`explicit_command_does_not_inherit_profile_args`) + `crates/lyrel-terminal-worker/src/pty_manager.rs` (`spawn_preserves_cwd_when_passed_canonicalized_path`)
- `src/router/external_protocol_policy.test.ts`（新增 `+` 编码带空格路径与 `argv[0]` `.exe` 跳过用例）

## 三、前后实窗对比截图索引（`evidence/`）

- `J01` Paseo：`j01-paseo-onboarding.jpg`、`j01-paseo-home-after-skip.jpg`、`j01-paseo-settings-general.jpg`、`j01-paseo-settings-appearance.jpg`
- `J01` Lyrel：`j01-lyrel-before-home.jpg`、`j01-lyrel-before-onboarding.jpg`、`j01-lyrel-before-appearance.jpg` → 修复后：`j01-lyrel-after-appearance.jpg`
- `J02` Paseo：`j02-paseo-display-prefs.jpg`、`j02-paseo-add-project.jpg`、`j02-paseo-project-added.jpg`
- `J02` Lyrel：`j02-lyrel-before-display-prefs.jpg`、`j02-lyrel-before-add-project-stuck.jpg`、`j02-lyrel-before-project-added.jpg` → 修复后：`j02-lyrel-after.jpg`
- `J03` Paseo：`j03-paseo-isolation-menu.jpg`
- `J03` Lyrel：`j03-lyrel-before-new-ws-dialog.jpg`、`j03-lyrel-before-ws-created-stuck.jpg` → 修复后：`j03-lyrel-after.jpg`、`j03-lyrel-after-archive.jpg`

## 四、需人工拍板的高优先 Spec 差异（节选）

1. **`DIV-001`（Onboarding）**：是否补齐 `hasProjects` 跳过门禁并纳入 Paseo 的 `外观`/`项目` 引导步骤。
2. **`DIV-004` / `DIV-005`（项目与会话入口）**：是否补齐 `Add Project` 的 `Clone`/`New folder` Tab 与独立的 `ImportSessionSheet`。
3. **`DIV-007` / `DIV-011`（新建工作区主屏）**：是否将 `NewWorkspaceScreen` 升级为 `RichComposer` 并内联 `Workspace isolation` 选择器。
4. **`DIV-013` / `DIV-014`（Rewind & Question 协议）**：是否补充 Rewind 范围选择 + 草稿回填，以及对齐 Paseo Question 线协议。
5. **`DIV-022` / `DIV-023` / `DIV-024`（配对深链、GUI Browser Host 与 Workflows 创建）**：是否对齐 `?invite=` 配对解析、接通 GUI `register_browser_host` 与 Workflows GUI 新建保存。
