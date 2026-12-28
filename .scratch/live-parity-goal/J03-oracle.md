# J03 Oracle：项目级新建工作区全路径（目录工作区、新建 Worktree、附加既有 Worktree 及工作区移除）

## 1. 隔离实机采证环境
- Paseo 安装版：`C:\Program Files\Paseo\Paseo.exe`（`v0.22.4`）
- 合成 Git 仓库：`%TEMP%\lyrel-parity-env\demo-repo`（含 `main` / `feature/sample` 分支及既有外部 worktree `demo-existing-wt`）
- 证据截图：`evidence/j03-paseo-isolation-menu.jpg`

## 2. Paseo 真实行为基线
- 选中 Git 项目后，主区出现 `Workspace isolation` 控件（`项目目录` / `新建 worktree` / `已有 worktree`）。
- 无论通过目录工作区、新建 Worktree 还是附加既有 Worktree 创建，创建成功后均**立即关闭任何弹窗并自动导航进入新建的工作区视图**，侧栏同步高亮新工作区。
- 工作区归档支持脏工作树/非空目录预检提示与撤销，归档后立即从活跃侧栏移除且可从“已归档”恢复。
