# J08 Oracle：代码工作流表面（Files、Editor 保存/冲突、Changes 实时订阅与退订、Diff Review 注入草稿）

## Paseo & Spec 基线
- **Files & Editor**：支持目录树展开、文件查看、编辑保存（Lyrel Spec 为显式 `Ctrl+S` + `fs.file.update` 外部修改冲突三动作横幅）。
- **Changes 实时 Diff 订阅与退订**：工作区磁盘改文件后自动推送 Diff 更新；关闭/切换工作区时必须彻底退订释放 `FileObserverService`，不得泄漏。
- **Diff Review 打包注入**：行内 Review 批注打包并精准注入目标 Composer 草稿（按 `(workspaceId, agentId)` 隔离）。
