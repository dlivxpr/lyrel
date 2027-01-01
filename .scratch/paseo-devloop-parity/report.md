# Lyrel × Paseo 核心开发工作流（Git / Worktree / Diff / 文件树 / 编辑器 / 内置终端 / 全局效率交互）深度对齐验收报告

- **工作目录**：`c:\Users\dlivx\Documents\nsh\lyrel`
- **参考基准（只读）**：`paseo/` 源码与本机已安装 Paseo 应用（严格只读、未改动 `~/.paseo`、未触碰端口 `6767`）
- **实测环境**：Windows 宿主机（`x86_64-pc-windows-msvc`）+ 隔离后端（`~/.lyrel`，`127.0.0.1:6789`）+ 临时 Git 沙盒（`%TEMP%\lyrel-devloop-e2e`）
- **最终门禁结论**：**0 FAIL（全绿通过）**

---

## 一、全局验收结论总览

| 验收维度 | 检查项 / 覆盖范围 | 实测结果 | 关键证据 |
| :--- | :--- | :---: | :--- |
| **文档与切片规划** | 阶段 0 全景计划与 A–E 五切片原子核对表 | **PASS** | `.scratch/paseo-devloop-parity/plan.md`、`slice-{a..e}.md` |
| **Release 二进制构建与 Staging** | `lyrel.exe`、`lyrel-daemon.exe`、`lyrel-terminal-worker.exe` 与 `sidecar\windows\*.exe` SHA256 校验 | **PASS** | 3 份文件字节与 SHA256 完全一致（`ALL_MATCH_INITIAL=True`） |
| **Rust 静态检查 (`cargo clippy`)** | 主工作区 + `ext\lyrel-native`（`--all-targets -- -D warnings`） | **PASS** | 主工作区 `0` 告警；`lyrel-native` `0` 告警 |
| **Rust 单元测试与集成测试 (`cargo test`)** | `cargo test --workspace` + `ext\lyrel-native` | **PASS** | 主工作区 **684 passed, 0 failed**；`lyrel-native` **163 passed, 0 failed**（含 `archive_locked_handles_e2e.rs`、`vt` 等） |
| **TSX 类型检查与打包** | `nsh check` & `nsh build` | **PASS** | `Checked lyrel-native (1.7s)`、`No type errors in .`；`Built App.tsx into .nsh\out (4.6 MB js, 17.4 MB bytecode, 269 assets)` |
| **全量 Headless 回归 (`nsh test -j 2`)** | 全仓 Rust + TSX 自动化测试套件 | **PASS** | `lyrel-native` Rust `159+4` 全过；TSX headless **782 passed, 0 failed** |
| **Gate 2 冷启动代码审查** | 针对本轮 Rust 后端与 TSX 前端修改的只读架构/规范/可访问性审计 | **PASS** | 0 阻塞项；验证无 raw hex、受控 Popover 无 double-toggle、定时器与序列号防护完整 |
| **实窗端到端验收（剧本 1–4 + Diff R3 定向复验）** | `cua-driver` 独占 Windows 桌面在 `%TEMP%\lyrel-devloop-e2e` 全闭环实测 | **PASS (0 FAIL)** | `v2_*.png`（终端/编辑器/文件树/Worktree/命令面板）+ `v3_*.png`（Diff 7 项对齐 + Paseo 实窗对照），清理后 `PORT_6789=0`、`TEMP_EXISTS=False` |

---

## 二、实窗端到端剧本实测明细（0 FAIL）

### 剧本 1：Git & Worktree 生命周期 & Diff 审阅（含 Round 2 & Round 3 双重验收）
1. **Worktree 创建与隔离**：添加沙盒 Git 仓库 `%TEMP%\lyrel-devloop-e2e\repo`，在 `"新建工作树"` 对话框输入分支名实时校验（`"分支名称有效。"`），成功创建受管 Worktree（`~/.lyrel/worktrees/...`）。
2. **文件变更实时刷新**：在 Worktree 外部修改 `README.md` 与新增 `notes.ts`，右侧 `更改` 面板实时刷新列出 `unstaged` 与 `untracked` 项，Header 动作同步切换为 `"提交更改"`。
3. **Diff 审阅 UI/UX 7 项 Paseo 深度对齐（Round 3 专项验收）**：
   - **单行贴边无边框工具栏**：去掉圆角外框与窄分栏换行问题；左侧精简为 `[Scope 选择器] +<add> −<del>`，右侧全部为紧凑纯图标按钮（`Split`、`Unified`、`Ignore WS`、`Soft Wrap`、`Collapse All`、`Prev/Next Hunk`、`Add Comment`、`Send to Chat`），实测宽/窄分栏下均不换行、不截断。
   - **抑制静态草稿保存横幅**：新增并保存行内评论后不再挂出阻塞高度的 `已保存 ... 的评审草稿。` 静态横幅。
   - **Light/Dark 高对比度 File Chip**：活动 file chip（如 `README.md 1`）采用 `bg-brand-accent` 配 `text-brand-accent-foreground` 与 `bg-brand-accent-foreground/20`，修复 Light 模式下计数徽标对比度偏暗的问题。
   - **紧凑单行 `CommentRow`**：行内评论精简为单行微卡片（评论正文 + `L<n>` + 纯图标 `Pencil` / `Trash2`），去除大号蓝色 `评审草稿` 徽章和中文按钮行。
   - **单一底部主按钮 `ReviewFeedbackAction`**：移除 3 按钮并排胶囊条，0 草稿时不显示；有草稿时仅悬浮单一 `发送反馈 (N)` 主按钮，点击展开 Popover 菜单提供目标选择、`直接发送 (N)` 与 `注入草稿 (N)`。
   - **`DiffOverviewRuler` 纤细化**：改为 `w-2.5`（10px）无框细轨道与纤细着色 hunk 跳转标记，去除 `24px` 粗胶囊与底部 `"2"` 数字方框。
   - **`"展开上下文"` 分隔条**：改为带细边框与浅底色的整洁分隔条（`border-y border-border/50 bg-muted/35`）。
4. **行内/并排切换、评论反馈、暂存/丢弃/提交与归档清理**：
   - Split ↔ Unified 切换流畅无白屏；评论编辑与删除实时同步；点击 `注入草稿 (1)` 切换至 `"新建智能体"` 并向 Composer 注入 `Review (1)` 胶囊。
   - 分步暂存与 Header `"提交更改"` 成功提交（`bd1916b`），执行 `"归档工作区"` 后保留 `refs/lyrel/kept-commits/...`、彻底清除磁盘 Worktree 目录（`WT_EXISTS_NOW=False`，无 Windows `os error 32` 锁句柄失败），并在侧栏即时移除该工作区卡片。

### 剧本 2：文件树 & 代码编辑器
- 文件树支持目录展开、实时搜索过滤、单击预览（顶部可关闭 `正在预览 ...` 条，双击或编辑自动晋升固定标签且清除预览提示条）。
- 单行紧凑编辑器工具栏（与 Paseo `TextFileToolbar` 对齐），支持多标签编辑、脏状态标记与 `Ctrl+S` 落盘保存。
- 在 Composer 输入 `@` 触发实时文件提及弹窗并精准插入工作区路径。

### 剧本 3：内置 PTY 终端（Round 2 Paseo UI/UX 专项对齐）
- 从 TabStrip `+` 下拉菜单选择 Profile（`cmd.exe` / `Windows PowerShell`）新建并切换多标签终端；彻底移除重复的内层 `terminal-tabs-strip`、内层顶栏及调试徽标（`尺寸主控`/`被动查看`/`终端按键独占`），终端画布对齐 Paseo 纯净风格。
- 执行真实命令检验 ANSI 着色、长文本滚动、右上角浮层终端查找条（`terminal-find-bar`）、`Ctrl+Shift+C`/`Ctrl+Shift+V` 复制粘贴、窗口 Resize 自适应重绘及关闭清理。
- **桌面重连回放修复（F3.1）**：修复 `vt.rs` 尾部空行串行偏移导致的回放空白问题与前端无布局尺寸提前订阅导致的 0 列裁剪，实窗重启后 `V2_SURVIVE_MARKER` 与终端提示符完整复原并可继续输入交互。

### 剧本 4：全局效率交互
- `Ctrl+K` 唤起命令面板实现面板/主题/工作区跳转与工作区归档等操作。
- Composer 文件/图片粘贴与附件托盘交互、草稿持久化以及侧边栏未读/运行中状态展示正常。

---

## 三、关键修复与对齐清单

| 模块 / 文件 | 关键改动内容 | 验证状态 |
| :--- | :--- | :---: |
| **F1.1 安全归档与句柄释放**<br>`crates/lyrel-daemon/src/{ws_transport.rs,terminal_service.rs,git_cli.rs,worktrees.rs}`<br>`src/components/directory_state.ts` | 新增 `ArchivingScopeGuard` 拦截归档期间迟到订阅请求；`kill_terminals_for_workspace` 轮询 `exited_confirmed` 并配合 ConPTY 句柄让渡；`git.exe` 超时使用 `taskkill /T /F` 清树；Worktree 归档广播 `WorkspaceUpdate` 实时移除侧栏卡片；新增 `archive_locked_handles_e2e.rs` 与 `worktrees.rs` 单测 | **PASS**（Rust 集成测试 + R2/R3 实窗 `WT_EXISTS_NOW=False`） |
| **F3.1 / F3.2 & Paseo 终端对齐**<br>`crates/lyrel-terminal-worker/src/{pty_manager.rs,vt.rs}`<br>`src/components/{TerminalPane.tsx,TerminalPaneFixture.tsx,WorkspaceScreen.tsx,AppShell.tsx}` | `pty_manager` 释放 PTY 后等待读线程退出；`vt.rs` 裁剪尾部空行并使用相对行定位修复重连回放空白；`TerminalPane` 增加非零布局门控与点击夺取尺寸主控；`WorkspaceScreen` 使用 `showToolbar={false}` 与 `reattachExisting={false}`；`terminal-find-bar` 改为右上角悬浮条 | **PASS**（`vt` 单测 + `terminal_pane_e2e` 10/10 + R2 实窗 `V2_SURVIVE_MARKER`） |
| **Diff 审阅 7 项 Paseo UI/UX 对齐**<br>`src/diff/{DiffReviewPanel.tsx,DiffOverviewRuler.tsx,diff_review_e2e.test.tsx}` | 单行贴边工具栏、移除保存草稿静态横幅、Light/Dark 活动文件 chip 高对比度徽标、单行紧凑 `CommentRow`、底部单一 `发送反馈 (N)` 主按钮 + Popover 菜单、10px 纤细 `DiffOverviewRuler`、`renderSeparator` 细分隔带 | **PASS**（`diff_review_e2e` 9/9 + Gate 2 + R3 实窗 Light/Dark 验收） |
| **编辑器与文件树细节对齐**<br>`src/editor/EditorPanel.tsx`<br>`src/explorer/{ExplorerSidebar.tsx,explorer_e2e.test.tsx}` | 编辑器精简为单行紧凑工具栏；预览标签晋升或关闭时自动清除文件树顶部 `正在预览` 横幅 | **PASS**（`explorer_e2e` 5/5 + R2 实窗验证） |

---

## 四、截图对比证据索引（`.scratch/paseo-devloop-parity/screenshots/`）

### Round 3（Diff 审阅 UI/UX 对齐 & Paseo 本机实窗对照）
- `v3_s1_diff_dark_clean.png` — Dark 模式 0 评论初始态（单行贴边工具栏、纤细 Overview Ruler、无底部按钮、整洁 `"展开上下文"` 分隔带）
- `v3_s1_diff_dark_comment_saved.png` — 行内保存评论 `check line 1` 后（无静态横幅、单行紧凑 `CommentRow`、单一 `发送反馈 (1)` 主按钮）
- `v3_s1_diff_dark_comment_menu.png` — 点击 `发送反馈 (1)` 展开紧凑 Popover 菜单（`直接发送 (1)` / `注入草稿 (1)`）
- `v3_s1_diff_draft_injected.png` — 点击 `注入草稿 (1)` 后自动切换至 `"新建智能体"` 并注入 `Review (1)` 附件胶囊
- `v3_s1_diff_light_clean.png` — Light 模式下活动文件 chip (`README.md 1`) 高对比度与单行工具栏/单按钮布局
- `v3_s1_diff_light_unified.png` — Light 模式下行内（Unified）视图对比
- `v3_paseo_ref_main.png` / `v3_paseo_ref_diff.png` — 本机已安装 Paseo (`C:\Program Files\Paseo\Paseo.exe`) 只读实窗对照截图

### Round 2（终端 / 编辑器 / 归档清理）
- `v2_s3_light_terminal_ansi.png` — Light 模式内置终端纯净画布与 ANSI 彩色输出
- `v2_s3_relaunch_pty_typed.png` — 重启恢复后终端回放与继续键入交互
- `v2_s2_light_editor_dirty.png` — Light 模式编辑器单行工具栏与脏状态保存
- `v2_s1_archive_clean.png` — Worktree 安全归档后侧边栏实时移除与撤销提示

---

## 五、隔离红线核验结论

- **`paseo/` 源码与 `~/.paseo`**：全流程未做任何写入或修改（`git status -s -- paseo` 为空）。
- **端口 `6767`**：全流程未连接、未占用、未中止 `6767` 相关服务。
- **用户真实 Git 仓库 (`c:\Users\dlivx\Documents\nsh\lyrel`)**：未执行任何 `git commit`、`git reset` 或源码清理；仅操作 `%TEMP%\lyrel-devloop-e2e\repo`，并在验收结束后彻底清理。
- **残留检查**：`PORT_6789=0`、`REMAINING_LYREL_PROCS=0`、`TEMP_EXISTS=False`。
