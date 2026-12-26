# 项目注册表、Workspace/Worktree 生命周期、文件观察器与多 Forge（PR/MR）架构

Type: grilling
Status: resolved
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

## Answer

本单（Q1–Q6）已全部确认定稿，确定了纯 Rust **Daemon** 中 **Project** 注册表、**Workspace** / **Worktree** 全生命周期、双层文件观察器、安全归档恢复、Git/Diff/File-Transfer 以及多 **Forge** 集成的架构与测试契约。

### 1. Project 稳定身份、非递归 `.git` 根观察器与目录级 Git 运行时缓存

- **Project 注册表**：每个 **Project** 分配稳定本地 ID `prj_<16 hex>`（Git remote/branch 变化不改身份）与归一化 Git remote `projectKey` 等价键（专供跨 **Host** 分组，消费者禁止解析重推）；自定义图标存于 `$LYREL_HOME/projects/icons/`。
- **全局非递归 `.git` 根观察器**：对每个词法等价活跃 **Project** 根目录维护唯一非递归 watcher 仅监听根 `.git`（空 **Project** 与无客户端连接时同样运行）；通过 `.git` 一次性 canary 验证监听活性，失效时自动降级为 `5s` 翻倍至 `60s` 的退避轮询。
- **目录级内存 `WorkspaceGitRuntimeStore`**：按 `resolvedCwd` 键控缓存最新 Git/Forge 快照与 `staleCwds`（仅 `meta.refreshed == true` 清除 stale，Forge-only 轮询不误清）；仅当最后一个指向该目录的活跃 **Workspace** 移除时清理，确保重连客户端先瞬时获得已知快照再后台刷新。

### 2. Workspace kind vs Isolation、Worktree 生命周期与内置 `.worktreeinclude`

- 严格遵守 [GLOSSARY.md](../../../GLOSSARY.md)：持久化 **Workspace kind**（`directory` / `local_checkout` / `worktree`）反映磁盘实际形态，与创建期 **Isolation**（`Project directory` / `New worktree` / `Existing worktree`）及 **Branch off / Check out** 解耦。
- **托管 Worktree**：建于 `$LYREL_HOME/worktrees/` 并落盘 `lyrel/worktree.json`（兼容读取 `paseo/worktree.json`）所有权标记。
- **内置纯 Rust `.worktreeinclude` 拷贝钩子**（[ADR-0004](../../../docs/adr/0004-rust-builtins-and-lyrel-native-plugin-contract.md)）：跳过 `worktree.untrusted`；使用 `git -c core.fsmonitor=false -c safe.bareRepository=explicit check-ignore --stdin -z`（路径加 `./` 前缀防 pathspec magic 注入）校验源与目标均 gitignored+untracked；严格拒绝目标父目录及叶子 symlink；优先 CoW（macOS `clonefile` / Linux `FICLONE`）并回退常规拷贝。
- **项目配置与健康监控**：按 `lyrel.json` 优先并回退 `paseo.json` 读取（上限 `256 KiB`，`stat` 校验非 symlink）；写入校验乐观锁 `expectedRevision: { mtimeMs, size }`，冲突返回 **Stale-write conflict**（`stale_project_config`）；`ScriptHealthMonitor` 固定 `3s` 轮询、`500ms` 探测超时、`5s` 启动宽限、连续 `2` 次失败转 `unhealthy`。

### 3. 安全 Archive workspace、提交保护与恢复矩阵

| `WorkspaceBacking` 类型 | 非强制归档行为 | 强制归档行为 | 物理目录删除条件 |
| --- | --- | --- | --- |
| `ExternalDirectoryBacking` | 仅归档记录，保留目录 | 仅归档记录，保留目录 | **永不删除** |
| `ManagedDirectoryBacking`（严格匹配 `$LYREL_HOME/workspaces/<id>`） | 非空返回 `directory.not_empty` 警告 | 允许移除 | 无活跃 **Workspace** 引用且允许 |
| `WorktreeBacking`（Lyrel 托管或 worktree 插件创建） | 校验脏状态（`git diff --shortstat HEAD` + 最多 `500` 个/单文件 `<= 512 KiB` untracked） | 校验无嵌套 linked worktrees | 具备所有权证明且无其他活跃引用；否则保留目录并记 `directoryLeftBehind` |

- **提交保护（防 `git gc`）**：无论原生删除还是委托 worktree 插件删除前，先执行 `git update-ref refs/lyrel/kept-commits/<sha> <sha>`（恢复检查兼容识别旧 `refs/paseo/kept-commits/`），完整支撑 `workspace.recovery.inspect` / `restore` 与 `workspace.archive.undo`。

### 4. 跨平台递归 `FileObserverService` 与平台风险防线

- 基于 `notify` crate 建立单一 `FileObserverService`（`unsubscribe()` 与 `update_ignore()` 为 awaited barrier；`subscribe()` 支持取消与 `30s -> 5min -> 1h` + `20%` jitter 退避）：
  - **Linux**：禁止递归逐文件 watch，使用**目录级 inotify** + 全局 `fs-budget` `readdir`/`stat` 并发配额（扫描池与实时事件池隔离防饥饿、严禁嵌套取 permit 防死锁），启动扫描不发事件，rename 触发局部 scoped 修复。
  - **Windows / macOS**：单根原生递归 watcher + 忽略剪枝目录 inventory（每 root 上限 **`250,000`** 条目，超限抛 `FileObservationLimitError` 并由 `WorkspaceGit` 降级 `precision: "changes"`）、`32` 并发 `stat`、活动结束后 `30s` 安全审计（饥饿上限 `5min`）。
  - **Windows 根目录删除死循环防护**：显式监控被观察根目录存活（对标 `watch-directory.ts`），检测到根目录自身被删时立即关闭 handle 并发射 `ENOENT`，防止无限 `rename` 吃满单核 CPU。

### 5. Git 执行、`diff` 订阅与安全 `file-transfer`

- **Git 混合执行**：全部写操作（commit/merge/pull/push/stash/worktree/checkout）、用户 hooks、凭据管理器、SSH signing 与 reftable 兼容一律经 **`git` CLI（`shell: false`、`GIT_OPTIONAL_LOCKS=0`、`LC_ALL=C`）**；仅纯只读轻量元数据热路径（refs/HEAD，遇 reftable 自动 fail-closed 回退 `git` CLI）可选用 `gix`/直接文件读取加速。
- **`diff` 子系统**：按 `compare` 键聚合订阅 + 文件级 `RecordCache` + 复用 `WorkspaceGitService` watcher；Rust 侧生成语法高亮 runs 并按 **`256 KiB`** 切批编码为二进制 `diff` 帧（`0x40`–`0x42`）。
- **安全 `file-transfer`**：单一稳定文件句柄 `256 KiB` 顺序背压流式上传/下载（图片上限 `50 MiB`、文件名 `<= 255B`）；路径规范化并在文件预览/下载边界**硬拒绝** `$LYREL_HOME` 内部密钥及 `client-keypair.json*` 前缀文件，防范路径穿越与凭据泄露。

### 6. `directory_suggestions` 与多 Forge 注册表 + `auto-archive-on-merge`

- **`directory_suggestions`**：Discovery（过滤 gitignored/隐藏目录，白名单 `.agents`/`.claude`/`.codex`/`.cursor`/`.github`/`.opencode`/`.paseo`/`.lyrel`/`.vscode`，硬排除 `node_modules`/`target`/`dist`/`.git` 等；默认 `30` / 上限 `100` / 深度 `12` / 扫描上限 `20_000` / `5s` 超时）与 Retrieval（精确路径仅验 `root` 边界）严格分离；Windows 下禁用父目录 `mtime`/`ctime` 缓存校验。
- **多 Forge 注册表（`ForgeService` trait + 5 品牌 3 家族）**：三处注册制（协议 manifest + 服务端 `ForgeRegistry` + 客户端纯逻辑/视图模块），覆盖 **GitHub**（`gh` + 账户级 GraphQL 批量预算 + GHES）、**GitLab**（`glab` + 自托管 + `!` 前缀）、**Gitea / Forgejo / Codeberg**（`tea` + 共享 Gitea adapter 家族）。自托管探测**严禁**向远端未知 host 发匿名 HTTP 请求（仅允许已知 cloud host 或本地 CLI 已登录 host）；下发 `forgeWeb: { host, referenceRepository }`（fork 解析父仓库），保留 `status.github` 兼容镜像（`COMPAT` 标注至 `2027-01-17`）。
- **`auto-archive-on-merge` 五重安全门**：同时满足 ① `open -> merged` 无 `forge.error`、② `git.headSha == pr.headSha`、③ `!isDirty && ahead == 0 && behind == 0`、④ Lyrel 托管 worktree、⑤ 未对该 CR URL 自动归档过，才自动归档。

### 7. `git` 集成测试方案

1. **真实临时仓库测试**：覆盖 `Project` 稳定 ID、Worktree 创建/外部 Worktree 保护、`.worktreeinclude`（含 pathspec magic 与 symlink 攻击用例）、`refs/lyrel/kept-commits/` 恢复、dirty/nested worktree 归档拦截、`lyrel.json` 乐观锁 `stale_project_config` 与 `file-transfer` 拒读 `client-keypair.json*`。
2. **文件观察器跨平台测试**：`.git` canary 失效降级轮询、Linux 目录级 inotify 配额、250k 条目降级 `precision: "changes"`、Windows 根目录删除防 CPU 死循环与 `directory_suggestions` 缓存失效验证。
3. **多 Forge 离线合同测试**：基于 fake `gh`/`glab`/`tea` 与 HTTP fixture 覆盖 5 品牌解析、禁匿名探测守卫与 `auto-archive-on-merge` 五重门禁边界。
