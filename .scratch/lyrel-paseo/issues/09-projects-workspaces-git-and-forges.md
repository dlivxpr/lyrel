# 项目注册表、Workspace/Worktree 生命周期、文件观察器与多 Forge（PR/MR）架构

Type: grilling
Status: open
Blocked by: 03, 06

## Question

如何在纯 Rust **Daemon** 中重建 **Project** 注册表、**Workspace** 与 **Worktree** 完整生命周期、目录级 Git 运行时缓存与双层文件观察器、安全归档恢复、文件系统搜索以及多 **Forge**（GitHub / GitLab / Gitea / Forgejo 及自托管）**Change request** 集成？

### 职责边界与参考基线

- **接管模块**：`paseo/packages/server/src/git-metadata/**`、`paseo/packages/server/src/server/{checkout,worktree,diff,file-observer,file-explorer,file-download,file-upload,workspace-archive,workspace-runtime-store,auto-archive-on-merge}/`、`paseo/packages/server/src/utils/{worktree*.ts,search-filesystem.ts,watch-directory.ts,run-git-command*.ts}`、`paseo/plugins/worktree-include/`，以及 `paseo/docs/{file-observation.md,forge-providers.md,glossary.md}`。
- **前置依赖**：[Terminal Worker、Git/Worktree/Forge 与 Daemon 后台子系统调研](./03-research-terminal-worker-git-forge-and-daemon-subsystems.md)、[Rust Daemon 核心运行时、$LYREL_HOME SQLite 存储、权限模型与监督进程生命周期](./06-rust-daemon-core-storage-and-auth.md)。

### 本单待决定的核心架构/设计问题

1. **Project 身份与非递归 `.git` 根观察器**：固定 `prj_<16 hex>` 本地 ID 与归一化 Git remote `projectKey` 等价键规则（消费者不得解析或重推），维护 Daemon 全局非递归 `.git` root watcher（无客户端连接与空 **Project** 时亦运行）及慢速补扫回退，支持自定义项目图标存储。
2. **Workspace kind vs Isolation 与 Worktree 生命周期**：严格区分持久化 **Workspace kind**（`directory` / `local_checkout` / `worktree`）与创建期 **Isolation**（**Project directory** / **New worktree** / **Existing worktree**）及 **Branch off / Check out**；设计 `$LYREL_HOME/worktrees/` 标记验证、内置 Rust `.worktreeinclude` 拷贝钩子、setup/teardown 命令运行器，以及 `lyrel.json`（兼容回退 `paseo.json`）的 **Stale-write conflict** 检测（`stale_project_config`）。
3. **安全 Archive workspace 与恢复保证**：定义非强制归档校验（保护外部 Worktree 与普通目录，只回收无活跃引用且可恢复的 Lyrel 托管目录）、`refs/lyrel/kept-commits/<sha>`（兼容识别 `refs/paseo/kept-commits/`）提交保留以及 `workspace.recovery.inspect` / `restore` 事务。
4. **目录级 Git 运行时存储与递归文件观察器**：实现 Daemon 级 `(cwd)` 键控的内存 Git/Forge 快照缓存（最后一个活跃 **Workspace** 移除时才清理，支撑断线重连先出旧快照）；选定 `notify` crate + refcounted 递归工作树 watcher 架构，解决 Linux `inotify` 限制、忽略目录策略、去抖与卸载顺序不变量。
5. **Git/Diff RPC 与二进制文件传输**：确定 `git` CLI 包装 vs `gix`/`git2` 混合策略（确保 hook、凭据、Windows 路径引号与 SSH signing 行为与用户环境完全一致）；设计 `diff` 子系统与二进制 `diff` 帧编码、`file-transfer` 256 KiB 流式上传/下载（单一稳定文件句柄 + 顺序背压 + 拒绝 `$LYREL_HOME` 敏感路径如 `client-keypair.json`）。
6. **`directory_suggestions` 搜索与多 Forge 注册表**：统一服务端文件系统检索策略（忽略隐藏目录规则、有无 `cwd` 双模式）；设计 `ForgeService` trait 与注册/manifest 架构，完整覆盖 GitHub (`gh`/API)、GitLab (`glab`/API)、Gitea/Forgejo (`tea`/API) 与自托管/GHES 的双层事实缓存、PR/MR 状态/checks/timeline/auto-merge 及 `auto-archive-on-merge` 自动归档。

### 约束与交付出口

- **约束**：严格遵守 [GLOSSARY.md](../../../GLOSSARY.md) 中 **Project** / **Workspace** / **Worktree** / **Forge** / **Change request** 术语与 [ADR-0001](../../../docs/adr/0001-full-stack-rust-daemon-with-paseo-wire-compatibility.md) / [ADR-0004](../../../docs/adr/0004-rust-builtins-and-lyrel-native-plugin-contract.md)；外部目录安全边界必须防范路径穿越与访问 `$LYREL_HOME` 密钥文件。
- **交付出口**：产出 Git/Worktree 状态机与归档恢复矩阵、文件观察器生命周期与跨平台（含 Windows/Linux）风险清单、多 Forge trait 与适配器契约，以及 `git` 集成测试方案。
