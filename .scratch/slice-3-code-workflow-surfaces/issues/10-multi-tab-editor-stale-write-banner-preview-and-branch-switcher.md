# 10: 多标签 Editor、外部磁盘 Stale-write conflict 横幅、非文本预览分流与 BranchSwitcher/Git 合并冲突引导

**What to build:** 交付多标签文件编辑与非文本预览分流工作区面板（含外部磁盘变更的 **Stale-write conflict** 横幅），并集成 `BranchSwitcher`、日常 Git 写操作、AI 生成提交信息与 **Git merge conflict** 解决引导。

**Blocked by:** 06: 共享 UI 层 DiffView 与 Editor 1:1 包装（语义 Token、无障碍与 UI Gallery 检验）；07: lyrel-native 单写者 Diff/FS/Git/Forge 桥接与前端双键控缓存层（(serverId, cwd) vs workspaceId）

**Status:** resolved

- [x] 基于共享 UI 层 `Editor` 交付多标签代码编辑面板：支持语法高亮、代码折叠、查找替换、软换行、未保存脏态指示、只读/可编辑切换与 `⌘S`/`Ctrl+S` 保存（经 `fs.file.write` 携带乐观锁写回磁盘）。
- [x] 订阅 `fs.file.update` 实时感知外部磁盘变更：本地无未保存改动时静默刷新为最新磁盘内容；存在未保存编辑时在顶部展示 **Stale-write conflict** 横幅，提供「Diff 对比」「重载磁盘版本」「覆盖保存」三种明确处置路径。
- [x] 实现按 MIME/扩展名的非文本预览分流：Markdown 支持 `TextView` 预览与 `Editor` 源码视图切换；图片使用 `Image` 预览；PDF 与其他二进制文件提供下载或在桌面端通过 `openPath`/`revealPath` 外部打开（Web/Mobile 诚实降级不崩溃）。
- [x] 交付 `BranchSwitcher`（`Combobox`/`Select` 搜索切换与创建分支，调用 `validate_branch_request` 实时校验）、Commit（含一键调用内部代理生成提交信息）、Push/Pull/Fetch/Stash，以及 **Git merge conflict** 冲突区块定位与「交由 Agent 解决」快捷注入 **Composer** 入口。
- [x] 通过 `nsh/test` `open(...)`（直连隔离 `lyrel-daemon` + 真实临时 Git 仓库）验证多标签编辑保存、外部磁盘修改触发 **Stale-write conflict** 横幅三条处置路径、Markdown/图片/二进制分流、`BranchSwitcher`、AI 提交信息生成与 **Git merge conflict** 引导；同步维护中英翻译对等，客户端门禁全绿。

## Comments

- 已审阅核心文件并无冲突合入本地集成分支 `feat/slice-3-code-workflow-surfaces`（实现 commit `a58f72f`）。
- 集成支线独立验证通过：`nsh check`、`nsh build`、`editor_utils.test.ts`（7/7 passed）、`editor_branch_e2e.test.tsx`（3/3 passed，17.6s）；`editorPanel:` 与 `diffReview:` 中英键 100% 对等（1176 键一致）。
- 备注：`checkout_commit_request` 在省略 `message` 时直接提交，因此按钮标注为 **"Commit with AI message"** / **"AI 生成并提交"**；实机 `openPath`/`revealPath` 启动及截图核销留待 Ticket 12。
