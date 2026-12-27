# Slice 3：代码工作流表面（Explorer sidebar、DiffView 代码评审、Editor、文件观察器与多 Forge PR/MR）

Status: resolved

> **参考基线**：`getpaseo/paseo` `v0.22.4`（commit `bc54926e5`，`Apache-2.0`）
> **技术栈**：NSH `0.11.0`（TSX + Rust nshm）、纯 Rust 后端 **Daemon**（Rust edition `2024`、Cargo `resolver = "3"`）
> **关联权威文档**：Phase 1 总装蓝图（`lyrel-paseo`）、`GLOSSARY.md`、`DESIGN.md`、ADR-0001、ADR-0002、ADR-0004、ADR-0005、Slice 0 规格（`slice-0-foundation`）、Slice 1 规格（`slice-1-e2e-shell`）、Slice 2 规格（`slice-2-providers-worktree-terminal`）
> **前置规划票据**：`09`（Project 等价键与 `.git` 根观察器、目录级 Git 运行时缓存、跨平台递归 `FileObserverService`、Git/Diff/流式 `file-transfer` 与多 **Forge** + `auto-archive-on-merge` 部分）、`15`（双键控隔离、**Explorer sidebar**、`DiffView` 行内评审草稿、`Editor` 多标签编辑与冲突横幅、`BranchSwitcher`、多 **Forge** PR/MR 面板与归档恢复）、`22`（Slice 3 退出标准、性能预算与跨端门禁）

## Problem Statement

Slice 0–2 已交付协议/加密/工作流基座、纯 Rust **Daemon** 核心、跨平台壳层、**Agent session** 对话流与 **Composer**、全量零 Node.js **Provider**、**Worktree** 生命周期以及独立 **Terminal worker**，但开发者在 Lyrel 中完成完整“编码—检视—修改—提交—合并”闭环仍存在五项核心缺口：

1. **缺乏实时目录与 Git 变更观测基础**：后端尚未具备跨平台递归文件观察器（含 Linux 目录级 `inotify` 配额隔离与 Windows 被删根目录防 CPU 死循环保护）、全局非递归 `.git` 根观察器（含 canary 失效自动降级轮询）以及按目录键控的内存 Git/Forge 快照缓存，导致界面无法即时感知外部文件改动与 Git 状态演化，断线重连也无法先呈现已知快照。
2. **缺乏完整的文件浏览、安全读写编辑与代码差异流**：用户无法在 **Workspace** 内通过 **Explorer sidebar** 浏览/筛选/管理文件与 Git 变更树，无法通过二进制 `diff` 帧高效审阅带语法高亮的多文件差异，也无法在多标签 `Editor` 中直接编辑保存文件、获得外部磁盘修改的 **Stale-write conflict** 冲突提示，或以单稳定句柄 `256 KiB` 背压流式上传/下载文件。
3. **缺乏行内代码评审到 Agent 修复的闭环与双键控隔离**：用户无法在 `DiffView` 中针对具体代码行撰写评审草稿并一键打包为 **Attachment** 注入 **Composer** 交由代理修复；当两个 **Workspace** 共享同一目录时，系统尚未在前端与桥接层强制隔离 **Directory-backed surface**（按 `(serverId, cwd)` 共享）与 **Workspace-owned state**（按 `workspaceId` 隔离）。
4. **缺乏日常 Git 写操作与合并冲突工作流**：用户无法在客户端完成分支搜索切换/创建（`BranchSwitcher`）、暂存/取消暂存/丢弃变更、提交（含调用内部代理生成提交信息）、Push/Pull/Fetch/Stash，以及在发生 **Git merge conflict** 时快速定位冲突文件并交由代理协助解决。
5. **缺乏多 Forge Change request（PR/MR）集成与合并后自动归档**：用户无法在 Lyrel 中统一查看与操作 GitHub / GitLab / Gitea / Forgejo / Codeberg（含自托管）的 **Change request** 状态、CI checks、评审对话时间线与 Approve/Merge/Auto-merge，无法从 PR/MR **Branch off / Check out** 创建 **Worktree**（`NewWorkspaceDialog` 中的 `forge_checkout` 仍处于门控态），也缺少满足五重安全门后自动归档托管 **Worktree** 的 `auto-archive-on-merge` 能力。

## Solution

Slice 3 在 Slice 2 已验收的后端运行时与跨端客户端壳层之上，交付完整的代码工作流后端基础设施与前端交互表面：

1. **交付 Project 等价键、双层文件观察器与目录级 Git 运行时缓存**：在 `lyrel-daemon` 中为 **Project** 补齐归一化 Git remote `projectKey` 等价键与自定义图标存储；落地全局非递归 `.git` 根观察器（一次性 canary 验证 + `5s → 60s` 退避轮询降级）、按 `resolvedCwd` 键控的 `WorkspaceGitRuntimeStore`（仅 `meta.refreshed == true` 清除 stale、最后活跃 **Workspace** 移除才释放）以及基于 `notify` 的跨平台递归 `FileObserverService`（Linux 目录级 `inotify` + `fs-budget` 隔离配额；Windows/macOS `250,000` inventory 上限降级 `precision: "changes"` + Windows 被删根目录立即关 handle 发射 `ENOENT` 防死循环）。
2. **交付完整文件系统 RPC、Git 操作、二进制 `diff` 订阅与安全 `file-transfer`**：在 `lyrel-daemon` 全量接通 `FsInbound`/`FsOutbound` 与 Checkout/Git/Diff Session RPC；所有 Git 写操作统一经 `git` CLI（`shell: false`、`GIT_OPTIONAL_LOCKS=0`、`LC_ALL=C`）执行；按 `compare` 键聚合 `diff` 订阅并在 Rust 侧生成 UTF-16 code unit 语法高亮 runs 与 `256 KiB` 二进制 `diff` 帧（`0x40`–`0x42`）；完善单稳定句柄 `256 KiB` 顺序背压上传/下载并继续硬拒 `$LYREL_HOME` 密钥与 `client-keypair.json*`。
3. **交付 5 品牌 3 家族多 Forge 架构与 `auto-archive-on-merge` 五重安全门**：在 `lyrel-protocol` 新增 `wasm32`-clean 的静态 `forge-manifest`（`FORGE_DEFINITIONS`），在 `lyrel-daemon` 落地 `ForgeService` trait 与 `ForgeRegistry`（GitHub / GitLab / Gitea / Forgejo / Codeberg 及自托管，严禁向未知远端 host 发匿名探测请求），下发 `forgeWeb`（fork 解析父仓库）与 `status.github` 兼容镜像（`COMPAT` 至 `2027-01-17`），支持 CR 摘要/CI checks（含 `traits` 与 `get_check_details`）/时间线/搜索/创建/合并/Auto-merge，并实现严格五重安全门的 `auto-archive-on-merge`。
4. **交付双键控隔离、共享 `DiffView`/`Editor` 包装与 Explorer / Diff / Editor / Git / Forge 全表面**：扩展 `lyrel-native` 单写者解码 `0x40`–`0x42` 二进制 `diff` 帧与 `HostApi` 文件/Git/Diff/Forge 能力；在共享 UI 层 1:1 包装 `nsh/base` `DiffView` 与 `Editor`；强制落地 `(serverId, cwd)` vs `workspaceId` 双键控隔离；构建 **Explorer sidebar**（Files & Changes 双树）、`DiffView` 行内 Review 草稿及一键注入 **Composer**、`Editor` 多标签编辑与 **Stale-write conflict** 横幅及非文本预览分流、`BranchSwitcher` 与 AI 提交信息生成、多 **Forge** PR/MR 面板，解除 `NewWorkspaceDialog` 的 `forge_checkout` 门控并联动 `archived-workspaces` 恢复，最终在当前宿主实机核销 `DESIGN.md` 中已登记的 `Explorer / Diff / Editor / Forge Panels` Motion Inventory。

## User Stories

### Project 身份、`.git` 根观察器、目录级 Git 缓存与跨平台 `FileObserverService`

1. 作为在多台 **Host** 上开发同一代码库的开发者，我希望每个 **Project** 在保持稳定本地 `prj_<16 hex>` ID 的同时具备归一化 Git remote `projectKey` 等价键（且消费者不自行解析重推），并支持自定义项目图标持久化，以便跨 **Host** 自动归组同名逻辑项目且不因分支或远端变动丢失身份。
2. 作为希望随时掌握仓库最新状态的开发者，我希望 **Daemon** 对每个词法等价的活跃 **Project** 根目录维护唯一的全局非递归 `.git` 观察器（即使没有客户端连接或 **Project** 暂无打开窗口也持续运行），并在 `.git` canary 探针检测到事件监听失效时自动降级为 `5s` 翻倍至 `60s` 的退避轮询，以便在各类文件系统上都不丢失分支或提交变更。
3. 作为在网络波动后重连客户端的用户，我希望 **Daemon** 在内存中维护按 `resolvedCwd` 键控的 `WorkspaceGitRuntimeStore` 快照缓存（仅当 `meta.refreshed == true` 时清除过期标记，Forge-only 轮询不误清，且仅在最后一个指向该目录的活跃 **Workspace** 移除时清理），以便重连瞬间即可看到最近已知的 Git/Forge 状态并在后台平滑刷新。
4. 作为 Linux 开发者，我希望 **Daemon** 的递归 `FileObserverService` 绝不使用递归逐文件 watch，而是采用目录级 `inotify` 配合全局 `fs-budget` 并发配额（隔离扫描池与实时事件池防饥饿、严禁嵌套获取 permit 防死锁、启动扫描不发射事件、rename 触发局部 scoped 修复），以便在大型 monorepo 中不会耗尽 `inotify` watch 上限或发生死锁。
5. 作为 Windows 或 macOS 开发者，我希望递归 `FileObserverService` 使用单根原生递归观察器与忽略剪枝目录索引（每 root 上限 `250,000` 条目，`32` 并发 `stat`，活动结束后 `30s` 安全审计且饥饿上限 `5min`），当超限时抛出 `FileObservationLimitError` 并由 Git 观察层优雅降级为 `precision: "changes"`，以便超大仓库不会拖垮系统内存或 CPU。
6. 作为 Windows 开发者，我希望当被观察的工作区根目录在外部被删除时，文件观察器立即识别根目录失效、关闭底层 handle 并发射 `ENOENT`，以便杜绝 Windows 原生目录监听紧循环发射 `rename` 吃满单核 CPU 的故障。
7. 作为面对权限抖动或瞬态错误的用户，我希望 `FileObserverService` 的 `unsubscribe()` 与 `update_ignore()` 具备 awaited barrier 语义、`subscribe()` 支持取消与 `30s → 5min → 1h`（含最高 `20%` jitter）退避重试，以便切换忽略规则或关闭观察时不出现幽灵事件或竞态泄漏。

### 文件系统 RPC、安全流式 `file-transfer` 与 `directory_suggestions`

8. 作为使用 **Explorer sidebar** 的开发者，我希望通过统一文件浏览 RPC 列出目录、按 `ifRevision` 条件读取文件内容与元数据，并通过 `fs.entry.{create,rename,duplicate,delete}` 完成新建文件/目录、重命名、复制与删除操作，以便无需离开 Lyrel 即可管理工作区文件。
9. 作为在 **Editor** 中编辑代码的开发者，我希望通过 `fs.file.subscribe` / `unsubscribe` 订阅正在打开文件的实时磁盘变更事件（`fs.file.update`），并在保存时经 `fs.file.write` 携带 `expectedModifiedAt` 与 `expectedRevision` 乐观锁，以便并发修改绝不会被静默覆盖。
10. 作为上传附件或下载工作区产物的用户，我希望 `file-transfer` 使用单一稳定文件句柄按 `256 KiB` 顺序背压流式上传/下载（图片上限 `50 MiB`、文件名 `<= 255B`），且所有文件预览、搜索与传输边界均硬拒 `$LYREL_HOME` 内部密钥、`client-keypair.json*` 前缀文件、路径穿越与 symlink 逃逸，以便大文件传输平稳且本机凭据零泄露风险。
11. 作为使用文件检索与 `@` 文件补全的用户，我希望 `directory_suggestions` 严格区分 Discovery（跳过 gitignored/硬排除目录、保留 `.agents`/`.claude`/`.codex`/`.cursor`/`.github`/`.lyrel`/`.opencode`/`.paseo`/`.vscode` 白名单、遵守 `30`/`100`/`12`/`20,000`/`5s` 预算）与 Retrieval（用户显式指定精确路径仅校验 `root` 边界），且在 Windows 下禁用依赖父目录 `mtime`/`ctime` 的目录缓存校验，以便新建或修改文件后搜索结果始终准确。

### Git 操作、单提交差异与二进制 `diff` 订阅子系统

12. 作为需要实时查看代码改动的开发者，我希望 **Daemon** 按 `compare` 键聚合 `diff` 订阅、复用文件级 `RecordCache` 与 Git 工作树观察器，在 Rust 侧生成符合 UTF-16 code unit 长度校验的语法高亮 runs 并按 `256 KiB` 切批编码为二进制 `diff` 帧（`0x40`–`0x42`），以便在桌面、移动与 Web 上均能流畅渲染大批量差异。
13. 作为查看历史提交的开发者，我希望列出当前分支提交记录并查询单次提交的文件差异（根提交正确对比 `empty`、自动跳过二进制文件且受输出字节上限保护），以便快速追溯任意提交的代码改动。
14. 作为执行日常版本控制的开发者，我希望所有 Git 写操作（暂存/提交、合并/从基础分支合并、拉取、推送、丢弃更改、切换/重命名分支、Stash 保存/弹出/列表）均由 **Daemon** 经本机 `git` CLI（`shell: false`、`GIT_OPTIONAL_LOCKS=0`、`LC_ALL=C`）执行，以便与我的 Git hooks、凭据管理器、SSH 签名与 reftable 仓库 100% 兼容。
15. 作为快速提交代码的开发者，我希望在提交界面一键触发 **Daemon** 内部代理依据当前变更生成提交信息（遵守项目配置中的 `metadataGeneration.commitMessage`），以便减少手写重复提交说明的负担。

### 多 Forge 注册表、安全探测与 `auto-archive-on-merge`

16. 作为使用不同代码托管平台的开发者，我希望 Lyrel 通过统一三处注册架构原生支持 **GitHub**（`gh` + 账户级 GraphQL 批量预算 + GHES）、**GitLab**（`glab` + 自托管 + `!` 前缀）与 **Gitea / Forgejo / Codeberg**（`tea` + 共享 Gitea adapter 家族），以便无论项目托管在哪个 **Forge** 都拥有一致的 **Change request** 体验。
17. 作为使用私有企业内网自托管仓库的安全敏感用户，我希望自托管 **Forge** 探测严禁向未知远端 host 发起任何匿名 HTTP 请求，仅允许与已知 `cloudHosts` 或本机 CLI 已登录认证的 host 通信，以便不会向任意衍生主机泄漏网络探测流量或内网信息。
18. 作为在 fork 仓库向开源上游提 PR/MR 的开发者，我希望 **Daemon** 主动解析上游父仓库并下发 `forgeWeb: { host, referenceRepository }`，且保留 `status.github` 兼容镜像（标注 `COMPAT` 至 `2027-01-17`），以便界面上的 `#123` / `!123` 链接准确指向目标仓库且不破坏兼容消费者。
19. 作为审查与合入代码的开发者，我希望通过统一 **Forge** RPC 获取 **Change request** 状态、CI checks（含开放 `traits`：`manual`/`action_required`/`warning` 与 `get_check_details`）、评审对话时间线、远程搜索，并执行创建、合并与设置 Auto-merge（同时兼容 `checkout.forge.*` 与历史 `checkout.github.*` 路由），以便在 Lyrel 内闭环完成合并流程。
20. 作为并行管理大量短期功能 **Worktree** 的开发者，我希望仅当同时满足五重安全门（① 观测到 `open → merged` 转换且无 `forge.error`；② `git.headSha == pr.headSha`；③ 工作树干净且 `ahead == 0 && behind == 0`；④ 为 Lyrel 托管 **Worktree**；⑤ 未对该 **Change request** URL 自动归档过）时，`auto-archive-on-merge` 才自动归档对应 **Workspace**，以便既自动清理已合入分支又绝不误删尚未推送或后续追加的新提交。

### 双键控缓存隔离与 **Explorer sidebar**

21. 作为在同一目录打开多个 **Workspace** 的开发者，我希望 Git status、Git diff 流、**Change request** 状态与时间线、文件预览内容与目录列表严格键控在 `(serverId, cwd)`（**Directory-backed surface**），确保两个 **Workspace** 始终看到一致真相而绝不分叉。
22. 作为在同一目录打开多个 **Workspace** 并行评审或对话的开发者，我希望行内 Review 草稿评论、工作区 diff 比较模式 override、**Composer** 附件与草稿、**Explorer sidebar** 展开路径与选定节点以及打开的 **Tab** 严格键控在 `workspaceId`（**Workspace-owned state**），确保彼此彻底隔离零泄漏。
23. 作为使用 **Explorer sidebar** 的用户，我希望在 **Files 树**中通过虚拟化 `Tree`（支持方向键 / Home / End / typeahead 与无障碍层级播报）浏览项目文件、看到构建期预处理的 Material 文件图标、按关键字过滤、单击预览 / 双击固定打开，并通过右键 `ContextMenu` 完成新建、重命名、复制、删除以及 `256 KiB` 二进制流上传与下载。
24. 作为准备提交更改的用户，我希望在 **Changes 树**中按暂存（staged）、未暂存（unstaged）与未跟踪（untracked）清晰分组查看变更文件，执行行内一键 stage / unstage / discard（丢弃变更必经破坏性 `AlertDialog` 确认），并在发生 **Git merge conflict** 时看到冲突文件置顶高亮。
25. 作为跨桌面与移动设备工作的用户，我希望 Desktop 上 **Explorer sidebar** 默认停靠在左 Dock 且可拖出为独立 **Side pane**，而 Mobile 上位于三栏布局右侧并通过瞬时 **Sheet tab** 打开文件或 Diff 而不污染持久 **Tab** 切换器。

### `DiffView` 代码评审、行内草稿注入 **Composer** 与大文件降级

26. 作为审阅代理改动代码的开发者，我希望在共享 UI 层基于 `nsh/base` `DiffView` 查看差异（Desktop 默认 `split` 可切换 `unified`，Mobile 默认 `unified` + `selectLineOnPress`），使用语义 Token 着色（`diff-add`/`diff-remove`），支持词级行内高亮、Hunk 折叠展开、overview ruler（`hunkBounds`）与 `revertHunk`/`acceptHunk` 快捷操作。
27. 作为希望给代理精准反馈的开发者，我希望在 `DiffView` 任意代码行通过 `annotations` 撰写、编辑与删除行内 Review 草稿评论（持久化在当前 `workspaceId` 下并按文件显示评论计数），并点击「一键打包注入 **Composer**」将全部草稿转为结构化 **Attachment** 送入 **Composer** 交由代理修复。
28. 作为遇到超大构建产物或二进制文件变更的开发者，我希望 `DiffView` 对 `diffTooLarge`、`omitted` 与二进制文件降级显示清晰的元信息卡并提供按文件手动按需展开入口，以便不会卡死主渲染线程。

### `Editor` 多标签编辑、外部磁盘冲突与非文本分流

29. 作为需要微调代码的开发者，我希望在共享 UI 层基于 `nsh/base` `Editor` 享受语法高亮、代码折叠、查找替换、软换行、未保存脏态指示、只读/可编辑切换与 `⌘S`/`Ctrl+S` 保存（经 `fs.file.write` 写回磁盘）。
30. 作为与代理或外部工具并发改文件的开发者，我希望 `Editor` 订阅 `fs.file.update`：当我没有本地未保存改动时静默刷新为磁盘最新内容；当我存在未保存编辑时在顶部弹出 **Stale-write conflict** 横幅，提供「Diff 对比」「重载磁盘版本」「覆盖保存」三个明确选项，以便永不静默丢弃任一方改动。
31. 作为浏览项目中非代码资产的用户，我希望打开文件时按 MIME/扩展名自动分流：Markdown 支持 `TextView` 预览与 `Editor` 源码视图切换；图片直接走 `Image` 预览；PDF 与其他二进制文件提供下载或在桌面端通过 `openPath`/`revealPath` 外部打开（Web/Mobile 诚实降级不崩溃）。

### `BranchSwitcher`、Git 操作与 **Git merge conflict** 引导

32. 作为切换或新建分支的开发者，我希望通过 `BranchSwitcher`（`Combobox`/`Select`）实时搜索分支、校验合法性（`validate_branch_request`）、切换或创建分支，并在面板中直接完成 Commit（含 AI 生成提交信息）、Push、Pull、Fetch 与 Stash 操作。
33. 作为遇到 **Git merge conflict** 的开发者，我希望在 Changes 树置顶看到冲突文件，在 `Editor`/`DiffView` 中快速定位冲突区块，并可通过「交由 Agent 解决」快捷入口将冲突上下文直接送入 **Composer**，以便高效化解合并冲突。

### 多 **Forge** PR/MR 面板、`forge_checkout` 解锁与已归档工作区恢复

34. 作为评审与跟踪 **Change request** 的开发者，我希望 **Forge** 面板严格遵循宿主 **Forge** 的术语与编号规范（GitHub / Gitea / Forgejo / Codeberg 显示 **PR** `#123`，GitLab 显示 **MR** `!123`），清晰展示摘要、CI checks（含 `manual`/`action_required`/`warning` 状态与展开查看 `get_check_details`）、评审对话时间线与关联 Diff 跳转，并支持 Approve、Merge 与开关 Auto-merge。
35. 作为需要检出同事 PR/MR 到本地验证或协作的开发者，我希望 `NewWorkspaceDialog` 解除 `forge_checkout` **Isolation** 门控，允许直接搜索选择 **Change request** 并通过 **Branch off / Check out** 创建独立 **Worktree**，以便一键进入对应评审环境。
36. 作为管理历史工作区的用户，我希望在 `archived-workspaces` 面板检索已归档 **Workspace**，触发撤回归档（`workspace.archive.undo`）或检查与恢复由 `refs/lyrel/kept-commits/` 保护的历史提交（`workspace.recovery.inspect`/`restore`），以便随时找回误归档或自动归档后的工作成果。

### 宿主实机视觉、无障碍与 `DESIGN.md` Motion Inventory 核销

37. 作为设计系统与无障碍负责人，我希望在当前宿主实机验证 **Explorer sidebar**、`DiffView`、`Editor` 与 **Forge** 面板的浅/深色 × Normal/Reduced Motion 渲染、语义 Token 一致性、键盘导航与焦点恢复，逐项核销 `DESIGN.md` 中已登记的 `Explorer / Diff / Editor / Forge Panels` Motion Inventory 行，并对未在对应宿主实测的平台如实标明未测。

## Implementation Decisions

### 1. Crate 边界与双工作区保持不变（ADR-0001、ADR-0004、ADR-0005）

- Slice 3 **不新增 Cargo crate**：
  - `lyrel-protocol`（保持零 `nsh-core`、零 `tokio`、`wasm32-unknown-unknown` 干净编译）新增静态 `forge-manifest`（`FORGE_DEFINITIONS` 5 品牌声明）并复核 `FsInbound`/`FsOutbound`、`CheckoutForgeInbound`/`CheckoutForgeOutbound` 及二进制 `diff` 帧（`0x40`–`0x42`）契约。
  - `lyrel-daemon` 承担全部后端文件系统观察、Git/Diff 订阅、流式文件传输与多 **Forge** + `auto-archive-on-merge` 子系统。
  - `lyrel-native` 保持独立 Cargo Workspace，作为客户端单一写者扩展二进制 `diff` 帧解码重组、`256 KiB` 文件传输与 `HostApi` 文件/Git/Diff/Forge 能力；桌面专属本机路径操作在 `wasm32` / 移动端返回稳定错误码 `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM`。
- 严守隔离纪律：全程仅操作 `$LYREL_HOME`（默认 `~/.lyrel`）与端口 `6789`（测试用临时目录与动态端口），严禁触碰 `~/.paseo` 与端口 `6767`。

### 2. Project 等价键、全局 `.git` 根观察器、目录级 Git 缓存与跨平台 `FileObserverService`

- **Project 注册表扩展**：在既有稳定本地 ID `prj_<16 hex>` 基础上持久化归一化 Git remote `projectKey` 等价键（供跨 **Host** 分组使用，消费者严禁反解析或自行重推），并支持自定义项目图标读写（存于 `$LYREL_HOME/projects/icons/`，配合安全校验与路径守卫）。
- **全局非递归 `.git` 根观察器与纯只读元数据快路径**：
  - 对每个词法等价活跃 **Project** 根目录维护唯一非递归观察器，仅监听根 `.git`（空 **Project** 与无客户端连接时同样运行）。
  - 通过 `.git` 一次性 canary 验证事件活性；若 canary 失效则自动降级为退避轮询（`5s` 起步翻倍至 `60s` 上限）。
  - 轻量只读 Git 元数据读取（topology/config/refs/merge-base）检测 reftable 后端时 fail-closed 自动回退 `git` CLI；所有写操作一律走 `git` CLI。
- **目录级内存 `WorkspaceGitRuntimeStore`**：
  - 按 `resolvedCwd` 键控缓存最新 Git/Forge 快照与 `staleCwds` 集合；仅当 `meta.refreshed == true` 时清除 stale（Forge-only 轮询或失效中的读取绝不误清）。
  - 仅在最后一个指向该 `resolvedCwd` 的活跃 **Workspace** 被移除时清理条目，确保重连客户端可立即读到上次快照并异步刷新。
- **跨平台递归 `FileObserverService`**：
  - 基于 `notify` 建立单一递归文件观察服务边界；`unsubscribe()` 与 `update_ignore()` 必须为 awaited barrier；`subscribe()` 支持取消与 `30s → 5min → 1h`（加最高 `20%` 随机 jitter）退避阶梯。
  - **Linux 后端**：禁用递归逐文件 watch，使用**目录级 `inotify`** + 全局 `fs-budget` `readdir`/`stat` 并发配额（扫描池与实时事件池分离防饥饿，严禁嵌套获取 permit 防死锁）；启动扫描不发射事件；rename 触发局部 scoped 修复。
  - **Windows / macOS 后端**：单根原生递归 watcher + 忽略剪枝目录 inventory（每 root 硬上限 **`250,000`** 条目，超限抛出 `FileObservationLimitError` 并由 Git 观察服务降级为 `precision: "changes"` 跳过 inventory）、`32` 并发 `stat` 准入控制、活动结束后 `30s` 安全审计（最小间隔 `30s`、饥饿上限 `5min`）。
  - **Windows 根目录删除死循环防护**：显式监控被观察根目录自身存活；一旦检测到根目录被删除，立即关闭底层 watcher handle 并发射 `ENOENT`，彻底消除紧循环 `rename` 吃满 CPU 的陷阱。

### 3. 文件系统 RPC、安全流式 `file-transfer`、Git 操作与二进制 `diff` 订阅

- **文件系统 RPC 全量接线**：在 `lyrel-daemon` 完整实现 `FsInbound` 10 条 / `FsOutbound` 11 条 RPC：
  - `file_explorer_request`（`list`/`file` 模式、`acceptBinary`、`maxBytes`、`ifRevision` 条件读取）；
  - `fs.file.subscribe.request` / `fs.file.unsubscribe.request` 与 `fs.file.update` 实时磁盘变更事件（绑定会话 `owned_subscriptions` 自动清理）；
  - `fs.file.write.request` 校验 `expectedModifiedAt` 与 `expectedRevision` 乐观锁（冲突返回明确 **Stale-write conflict** 错误码；兼容 `utf-8` 与 `base64` 编码）；
  - `fs.entry.{create,rename,duplicate,delete}.request` 全程经过路径规范化与 `DaemonStateGuard` 校验。
- **流式 `file-transfer` 完善**：保持单一稳定文件句柄 `256 KiB` 顺序背压流式上传/下载（图片上限 `50 MiB`、文件名 `<= 255B`），全部文件浏览、搜索、订阅与传输入口统一硬拒 `$LYREL_HOME` 密钥、`client-keypair.json*` 前缀、路径穿越与 symlink 逃逸。
- **`directory_suggestions` 联动**：复用既有 Discovery/Retrieval 分离实现（白名单 `.agents`/`.claude`/`.codex`/`.cursor`/`.github`/`.lyrel`/`.opencode`/`.paseo`/`.vscode`、硬排除 `node_modules`/`target`/`dist`/`.git` 等、预算 `30`/`100`/`12`/`20,000`/`5s`、Windows 禁用目录 `mtime`/`ctime` 缓存校验），向 Explorer 搜索与文件选择器提供一致检索。
- **Git 写操作与提交历史**：
  - 统一经 `git` CLI（`shell: false`、`GIT_OPTIONAL_LOCKS=0`、`LC_ALL=C`）实现 `checkout_status`、`checkout.refresh`、`checkout_commit`（支持调用内部代理按 `metadataGeneration.commitMessage` 生成提交信息）、`checkout_merge`、`checkout_merge_from_base`（精确报告 **Git merge conflict** 文件列表）、`checkout_pull`、`checkout_push`、`checkout.discard_changes`、`checkout_switch_branch`、`checkout.rename_branch`、`stash_save`、`stash_pop`、`stash_list`、`checkout.commits.list` 与 `checkout.commits.file_diff`（使用 `git rev-list --parents --max-count=1 --end-of-options <sha>` 解析父提交，根提交对比 `empty`，跳过二进制并受最大输出字节约束）。
- **二进制 `diff` 订阅子系统**：
  - 实现 `diff.subscribe.request` / `diff.unsubscribe.request`、`subscribe_checkout_diff_request` / `unsubscribe_checkout_diff_request` 与 `checkout.diff.get.request`。
  - 按 `compare` 键聚合订阅者，维护文件级 `RecordCache`（`identity` + `body` + `bytes`）与增量 `revision`/`committed`，复用工作树观察器触发重算。
  - 在 Rust 侧生成语法高亮 runs（长度严格按 **UTF-16 code units** 校验以匹配协议契约）并按 **`256 KiB`** 切批编码为二进制 `diff` 帧（`0x40` Begin / `0x41` Bodies / `0x42` End）；超大差异与二进制文件标记 `diffTooLarge` / `omitted` / binary 元信息供客户端降级展示。

### 4. 多 Forge 架构（5 品牌 3 家族）与 `auto-archive-on-merge` 五重安全门

- **三处注册架构（无封闭协议 union 分支）**：
  1. 协议层静态 `forge-manifest`（`FORGE_DEFINITIONS`）：声明 `id`、`displayName`、`changeRequestAbbrev`（`PR`/`MR`）、`changeRequestNoun`、`changeRequestNumberPrefix`（`#`/`!`）、`issueNumberPrefix`、`iconKind`、`signIn` CLI 配方与 `cloudHosts`。
  2. 服务端 `ForgeService` trait 与 `ForgeRegistry`：覆盖 5 品牌 3 套适配器家族——**GitHub**（`gh` + 账户级 GraphQL 批量预算 + GHES 探测）、**GitLab**（`glab` + 自托管 + `!` 前缀）、**Gitea / Forgejo / Codeberg**（`tea` + 共享 Gitea adapter 家族；`forgeSpecific.forge` 标记为 `"gitea"`，顶层 `status.forge` 保留具体 brand id）。
  3. 客户端拆分为纯逻辑模块（无 UI 依赖，注册于逻辑表）与视图模块（注册于视图表）。
- **安全探测边界与协议兼容**：
  - 自托管探测**严禁**向未知远端 host 发起匿名 HTTP 请求，只允许访问已知 `cloudHosts` 或本机 CLI 已认证的 host。
  - **Daemon** 主动解析 fork 父仓库并下发 `forgeWeb: { host, referenceRepository }`，避免客户端自行猜测 remote。
  - `forgeSpecific` 保持开放透传信封；CI check 保留开放 `traits` 数组（`manual`、`action_required`、`warning`）与 `checkout.forge.get_check_details`（兼容 `checkout.github.get_check_details`）。
  - 完整接线 `checkout_pr_status`、`pull_request_timeline`、`checkout_pr_create`、`checkout_pr_merge`、`checkout.forge.set_auto_merge`（兼容 `checkout.github.set_auto_merge`）与 `forge.search`（兼容 `github_search`）；保留 `status.github` 兼容镜像（`COMPAT` 标注至 `2027-01-17`）。
- **`auto-archive-on-merge` 五重安全门**：仅当以下五项条件**同时成立**时触发自动归档（遵循 Slice 2 的安全归档与 `refs/lyrel/kept-commits/` 提交保护事务）：
  1. 观测到 `open → merged` 转换且无 `forge.error`；
  2. `snapshot.git.headSha == pullRequest.headSha`（精确匹配）；
  3. `snapshot.git.isDirty == false` 且 `aheadOfOrigin == 0`、`behindOfOrigin == 0`（或为 null）；
  4. 目标目录经校验为 Lyrel 托管 **Worktree**（`allowed`）；
  5. 该 **Workspace** 未曾针对此 **Change request** URL 执行过自动归档。

### 5. 双键控隔离矩阵、`lyrel-native` 桥接、`src/ui/` 包装与产品面板

- **强制双键控隔离表（不可违反）**：

| 状态 / 数据域 | 强制键控 | 归属语义 | 共享 `cwd` 双 **Workspace** 行为 |
| --- | --- | --- | --- |
| Git status、Git diff 流、**Change request** 状态与时间线、文件预览内容、目录列表 | `(serverId, cwd)` | **Directory-backed surface** | 共享同一快照真相与底层订阅，绝不分叉 |
| Review 草稿评论、工作区 diff 比较基准 override、**Composer** 附件与草稿、**Explorer sidebar** 展开路径与选定节点、打开 **Tab** 列表 | `workspaceId` | **Workspace-owned state** | 严格隔离，绝不向同目录兄弟 **Workspace** 泄漏 |

- **`lyrel-native` 单写者桥接扩展**：
  - 持有二进制 `diff` 帧（`0x40`–`0x42`）解码重组、`256 KiB` `file-transfer` 流式收发与按 `(serverId, cwd)` 复用的底层订阅状态。
  - 在 `HostApi` 暴露类型化 Explorer、文件读写/订阅、Git 操作、Diff 订阅与 **Forge** 方法，不向 TSX 泄漏原始 wire 细节。
- **共享 UI 层新增包装（遵守 `DESIGN.md` 三条红线）**：
  - 在 `src/ui/` 中 1:1 包装 `nsh/base` `DiffView` 与 `Editor` 控件，全部颜色取自语义 Token（含 `diff-add` / `diff-add-foreground` / `diff-remove` / `diff-remove-foreground`）并纳入 `src/ui/` Gallery 检验；业务面板严禁直接导入 `nsh/base` 控件或硬编码色值。
  - 复用既有 `Tree`、`TextView`、`FileIcon`、`Combobox`、`Select`、`ContextMenu`、`AlertDialog`、`Dialog`、`Sheet`、`Tabs` 等共享组件。
  - 保持 `locales/en.yml` 与 `locales/zh-CN.yml` 100% 键对等，全部 UI 文案严格使用 `GLOSSARY.md` 规范术语。
- **产品面板交互规范**：
  - **Explorer sidebar**：Files 树（`Tree` + `FileIcon` + 搜索过滤 + `onItemPress` 预览 / `onAction` 固定 + `ContextMenu` 增删改复制与 `256 KiB` 上传/下载）与 Changes 树（staged/unstaged/untracked 分组、一键 stage/unstage/discard 含 `AlertDialog` 确认、冲突文件置顶）；Desktop 默认停靠左 Dock 并支持拖出为 **Side pane**，Mobile 位于三栏右侧并通过 **Sheet tab** 瞬时打开文件/Diff。
  - **`DiffView` 代码评审**：消费二进制 `diff` 帧投影或 patch；Desktop 默认 `split` 可切 `unified`，Mobile 默认 `unified` + `selectLineOnPress`；通过 `annotations`/`renderAnnotation`/`renderAddAnnotation` 挂载行内 Review 草稿，`hunkBounds` 驱动 overview ruler，提供 `revertHunk`/`acceptHunk`；草稿按 `workspaceId` 持久化并支持按文件计数及「一键打包为 **Attachment** 注入 **Composer**」；对 `diffTooLarge`/`omitted`/二进制文件展示降级元信息卡与按需展开。
  - **`Editor` 多标签编辑与预览分流**：支持语法高亮、折叠、查找替换、软换行、未保存脏态指示、只读/可编辑切换与 `⌘S`/`Ctrl+S` 保存；订阅 `fs.file.update`，无未保存改动时静默刷新，存在未保存编辑时展示顶部 **Stale-write conflict** 横幅（Diff 对比 / 重载磁盘 / 覆盖保存）；按 MIME/扩展名分流 Markdown（`TextView` 预览 ↔ `Editor` 源码）、图片（`Image`）与 PDF/二进制（下载或桌面 `openPath`/`revealPath`）。
  - **`BranchSwitcher`、Git 与合并冲突**：通过 `Combobox`/`Select` 搜索切换与创建分支（`validate_branch_request` 实时校验）、Commit（含一键调用内部代理生成提交信息）、Push/Pull/Fetch/Stash；发生 **Git merge conflict** 时在 Changes 树置顶高亮并在 `Editor`/`DiffView` 提供冲突区块定位与「交由 Agent 解决」入口。
  - **多 Forge PR/MR 面板、`forge_checkout` 解锁与 `archived-workspaces`**：按宿主 **Forge** manifest 渲染 **PR** `#123` 或 **MR** `!123`，展示摘要、CI checks 披露（含 `traits` 与 `get_check_details`）、评审对话时间线、关联 Diff 跳转与 Approve / Merge / Auto-merge；解除 `NewWorkspaceDialog` 的 `forge_checkout` **Isolation** 门控，支持从 PR/MR **Branch off / Check out** 新建 **Worktree**；串联 `archived-workspaces` 检索、`workspace.archive.undo` 与 `workspace.recovery.inspect`/`restore`。

## Testing Decisions

### 测试原则

- 仅测试外部可观察行为（Session RPC 与二进制帧、真实临时 Git 仓库与磁盘状态、离线 fake CLI 与本地 HTTP fixture 交互、UI 无障碍树交互、双键控隔离现象以及实机视觉截图），不测试私有实现细节，不 mock `nsh/base`。
- 全量自动化测试必须离线、确定性、隔离可复现：强制使用临时 `$LYREL_HOME` 与动态端口 `0`，严禁依赖真实公网、真实托管平台账号或在线 API，严禁触碰 `~/.paseo` 与端口 `6767`，严禁使用固定 `sleep`（统一 `waitFor`/`waitUntil`）。
- 无头 TSX 测试必须显式声明桌面（`platform: "windows" | "macos" | "linux"`）或移动（`platform: "ios" | "android"`）与对应视口，使用 `role:`、`label:`、`id:` 等可访问性选择器。
- **诚实报告纪律**：无头测试通过不代表颜色、布局、字形或原生控件渲染正确；Slice 3 必须在当前宿主实机采集浅/深色 × Normal/Reduced Motion 截图并核销 `DESIGN.md` 中的 `Explorer / Diff / Editor / Forge Panels` Motion Inventory 行；未在对应宿主实测的平台（以及非 Linux 宿主上无法运行的真 `inotify` 测试）必须显式标为未测。

### 两条已确认的最高层测试缝（零新增缝）

1. **缝 1（复用并扩展既有最高层后端缝）：`lyrel-daemon` 独立进程 + 协议 / 文件系统 / Git / Forge 黑盒边界缝（`cargo test -p lyrel-daemon`，配合 `cargo test --workspace` 覆盖 `lyrel-protocol` `forge-manifest` 与二进制 diff 编解码回归）**
   - **被测模块**：**Project** `projectKey` 与自定义图标、非递归 `.git` 根观察器与 `WorkspaceGitRuntimeStore`、跨平台递归 `FileObserverService`、全部文件系统 RPC 与流式 `file-transfer`、`directory_suggestions`、Git 写操作与单提交差异、二进制 `diff` 订阅子系统、多 **Forge** 注册表（5 品牌 3 家族）与 `auto-archive-on-merge` 五重安全门。
   - **覆盖范围**：
     - **Project 与双层观察器专项**：`projectKey` 归一化稳定分组、`.git` canary 失活降级 `5s → 60s` 轮询、`WorkspaceGitRuntimeStore` 仅 `meta.refreshed == true` 清 stale 与最后活跃 **Workspace** 移除才释放；`FileObserverService` `unsubscribe()`/`update_ignore()` awaited barrier、`fs-budget` 池分离与防嵌套死锁、250k inventory 阈值（可注入测试上限）触发 `FileObservationLimitError` → `precision: "changes"` 降级、**Windows 被观察根目录删除防无限 `rename` CPU 死循环（立即关 handle 发射 `ENOENT`）**；Linux 真目录级 `inotify` 在 Linux 宿主/CI 实测并在 Windows 宿主如实标注未测。
     - **FS RPC、安全 `file-transfer` 与搜索**：目录列举/条件读取、`fs.file.subscribe` 实时推送 `fs.file.update`、`fs.file.write` 乐观锁成功与 **Stale-write conflict** 拒绝、`fs.entry.{create,rename,duplicate,delete}`、`256 KiB` 单句柄流式上传/下载、硬拒 `$LYREL_HOME` 密钥与 `client-keypair.json*` 及 symlink/路径穿越、`directory_suggestions` Windows 禁用父目录元数据缓存回归。
     - **Git 写操作与二进制 `diff` 帧**：真实临时 Git 仓库验证 status/refresh/commit（含内部代理提交信息生成）/merge（含 **Git merge conflict** 检出）/pull/push/discard/switch & rename branch/stash/commits list & single-commit `file_diff`（含根提交与二进制跳过）；验证 `diff.subscribe` 按 `compare` 聚合、UTF-16 语法高亮 runs、`256 KiB` 二进制帧（`0x40`–`0x42`）分批传输以及 `diffTooLarge`/`omitted`/二进制降级。
     - **多 Forge 离线合同与 `auto-archive-on-merge` 五重门**：以离线 fake `gh`/`glab`/`tea` 与本地 HTTP fixture 覆盖 GitHub（含 GHES）/ GitLab / Gitea / Forgejo / Codeberg 解析、`forgeWeb` fork 父仓库解析、`status.github` 兼容镜像、自托管禁匿名远端 HTTP 探测守卫、CR 摘要/CI checks（`traits` 与 `get_check_details`）/timeline/search/create/merge/auto-merge，以及 **`auto-archive-on-merge` 五重安全门**（每项门禁独立构造破坏反例确认拦截，仅五项全满足时自动归档且保留 `refs/lyrel/kept-commits/`）。
   - **先例**：直接延续 Slice 1 与 Slice 2 的 `lyrel-daemon` 独立进程黑盒集成测试缝。

2. **缝 2（复用并扩展既有最高层客户端缝）：NSH 客户端应用缝（`nsh/test` `open(...)` + `ext/lyrel-native` `cargo test` + 宿主实机视觉与 `DESIGN.md` Motion Inventory 核销）**
   - **被测模块**：`lyrel-native` 二进制 `diff` 帧（`0x40`–`0x42`）解码重组与新增 `HostApi` 文件/Git/Diff/Forge 方法、`src/ui/` `DiffView`/`Editor` 包装与 Gallery 展示、双键控隔离状态层、**Explorer sidebar**、`DiffView` 行内评审闭环、`Editor` 多标签编辑与冲突横幅、`BranchSwitcher`、多 **Forge** PR/MR 面板、`NewWorkspaceDialog` `forge_checkout` 解锁与 `archived-workspaces` 联动。
   - **覆盖范围**：
     - **双键控隔离端到端回归**：在真实临时 Git 仓库同目录建立两个 **Workspace**，验证 Git status/diff/**Change request**/目录列表/文件预览按 `(serverId, cwd)` 同步一致零分叉，而 Review 草稿评论、diff 比较基准 override、**Composer** 附件、**Explorer sidebar** 展开树路径与打开 **Tab** 按 `workspaceId` 严格隔离零泄漏。
     - **评审与编辑全闭环**：`Tree` 键盘导航打开变更文件 → `DiffView` 新增/编辑/删除行内 Review 评论 → 一键打包注入 **Composer** 成为 **Attachment**（并覆盖 `diffTooLarge`/二进制降级卡）→ `Editor` 编辑后外部磁盘修改触发顶部 **Stale-write conflict** 横幅（Diff 对比 / 重载 / 覆盖保存）及 Markdown/图片/PDF 分流 → `BranchSwitcher` 校验建切分支、AI 生成提交信息与 **Git merge conflict** 交由代理入口 → **Forge** 面板 **PR** `#123` vs **MR** `!123` 名词切换、CI checks 披露、Approve/Merge/Auto-merge → `NewWorkspaceDialog` `forge_checkout` 创建 **Worktree** → `archived-workspaces` 检索与撤回/恢复；同时在 `ios`/`android` 视口验证 Mobile 三栏右侧 Explorer 与 **Sheet tab** 瞬时打开。
     - **宿主实机视觉与 Motion Inventory 门禁**：在当前 Windows 11 宿主运行真实窗口采集 **Explorer / Diff / Editor / Forge** 面板浅/深色 × Normal/Reduced Motion 截图，核销 `DESIGN.md` 中 `Explorer / Diff / Editor / Forge Panels` 行（`Tree` `reveal` spring、`DiffView` hunk 折叠与行内评审打开、**Stale-write conflict** 横幅、PR/MR check 披露），检查语义 Token、键盘/焦点与无障碍，并如实记录 macOS/Linux/iOS/Android/Web 浏览器实机未测状态。
   - **先例**：复用 Slice 1 与 Slice 2 的全栈 E2E 客户端缝与宿主实机截图核销流程。

### 双工作区与跨目标强制验收门禁

Slice 3 完成前必须全绿通过以下命令：

```bash
# 根 Cargo Workspace 与 wasm32 共享三 crate（含新增 forge-manifest）零系统依赖门禁
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo check -p lyrel-protocol -p lyrel-crypto -p lyrel-workflows --target wasm32-unknown-unknown

# NSH 原生扩展与跨端客户端全量门禁
cargo fmt --manifest-path ext/lyrel-native/Cargo.toml --check
cargo clippy --manifest-path ext/lyrel-native/Cargo.toml --all-targets -- -D warnings
nsh check
nsh build
nsh test
nsh package --target web
```

## Out of Scope

- **Relay** Noise `NK` 运行时连接、QR 扫码配对、**Connected host** 单链路多路复用、**Hub** 出站集成、SSH 隧道传输与 `network-tunnel` SSRF/IMDSv2 代理（Slice 4 范围）。
- 外部 MCP Server 业务端点、OAuth 2.1 + PKCE、临时隧道监听、内置 `cloudflared`/`tailscale` 隧道与 11+3 **Usage source** 配额监控（Slice 5 范围）。
- 内置浏览器原生 `WebView`、23 浏览器工具后端执行、**Workspace scripts** / **Services** 健康监控运行器（`ScriptHealthMonitor`）与面板、**Schedules** 与 **Workflows** 管理界面（Slice 6 范围）。
- 三端 `AudioEngine`、Dictation 听写与 Realtime Voice 语音代理（Slice 7 范围）。
- 第三方 **Plugin** 子进程运行时、SDK、`nsh/extensions` / `HtmlFrame` UI 承载与 Registry（Slice 8 范围）。
- 单一多角色 `lyrel` 完整 18 组 CLI 与顶级别名收口、推送通知、Onboarding、自托管 Web 内嵌托管、Docker 镜像、全平台打包签名、自动更新与替换占位应用 ID `com.example.lyrel`（Slice 9 范围）。
- Slice 2 结项中已单独登记为后续票据的非 Slice 3 接线项（如 `OrchestrationSkillsManager`、内置 Provider CLI 安装钩子、JSONL 历史导入暴露等），不在 Slice 3 作为副作用顺带扩张范围。
- Legacy NaCl `box` 与 `requireProtectedSecurity: false` 回退开关（永久移除）。
- NSH TUI 目标。
- 读取、修改、重启或干扰本机 `~/.paseo` 与端口 `6767`。
- 引入 Node.js 运行时或直接导入 `@getpaseo/*` Node 包。

## Further Notes

- **架构决议锁定**：Slice 3 严格遵循 ADR-0001（全栈 Rust **Daemon** + Paseo Wire 兼容 + 隔离 `$LYREL_HOME`/`6789`）、ADR-0002（混合 NSH 客户端架构）、ADR-0004（纯 Rust 内置能力与安全边界）与 ADR-0005（双工作区隔离 + 纯 Rust `wasm32`-clean 协议缝）。
- **版本、元数据与 `COMPAT` 窗口锁定**：保持 NSH `0.11.0` 与 Rust edition `2024` 不升级；不作为 Slice 3 副作用修改 `com.example.lyrel`（留待 Slice 9 发布前经用户确认后替换）；`status.github`、`checkout.github.set_auto_merge`、`checkout.github.get_check_details`、`github_search` 兼容垫片统一保留 `COMPAT` 标注（计划到期 `2027-01-17`）。
- **`DESIGN.md` Motion Inventory 核销纪律**：`DESIGN.md` 已预先登记 `Explorer / Diff / Editor / Forge Panels` 行（当前状态 `Pending Slice 3`）；若实施期间新增额外屏幕状态变化须先补充至该表再编码，收口时在当前宿主实机验证浅/深色 × Normal/Reduced Motion 后如实更新核销状态，未实测平台严禁虚报通过。
- **Slice 0–2 回归保护**：保留 UI Gallery 调试入口与 Slice 0 / Slice 1 / Slice 2 全部既有协议、加密、工作流、**Daemon**、**Terminal worker** 与壳层/对话流/Composer/Worktree/Terminal 测试，确保 Slice 3 零回归。
- **上游 `longbridge/nsh` 缺陷纪律**：实机验证 `nsh/base` `Tree`、`DiffView`、`Editor` 的渲染、折叠、annotation、搜索替换、虚拟化滚动或焦点恢复时，若确认存在 NSH `0.11.0` 本体缺陷且最小复现成立，延续 Slice 1 / Slice 2 的上游跟踪笔记机制单独记录，不在业务层堆砌脆弱 hack。
- **分支、PR 与语言治理**：在独立 `feature` 分支实施 Slice 3，一分支一 PR，仅使用 **squash and merge** 保持严格线性提交历史；Git commit、PR、Issue 与仓库英文文档使用英文，本地 `.scratch/` 工作文档使用简体中文。

## Comments

### 结项摘要（2026-12-27，仅本地集成，未推送远端/未开 PR/未合入 `main`）

- **集成分支与基线**：全部 12 张竖切片票据与双轴 `code-review` 修复轮原完成于本地集成分支 `feat/slice-3-code-workflow-surfaces`（`@ 3c5f03f`，代码验证 HEAD `43ca8c35bae2d08780ffea5bdea8a7b0de4d65db` / `43ca8c3`，自 `main` @ `36c1e7d` 切出；注：Slice 0 的 `feat/slice-0-foundation` 已合并删除，沿用 Slice 1/2 命名约定），现已通过本地 squash merge 合入 `main`（提交 `0c4245610a120248b4a7007a6e85c3c52671427b` / `0c42456`）；已清理 `feat/slice-3-code-workflow-surfaces`、全部 `ticket/s3-*` 分支、游离 ref `refs/remotes/local-base/feat-s3`、本会话临时 worktree 及临时截图目录，本 spec 与全部 12 张 Slice 3 ticket 均保持 `resolved` 关闭状态。**未执行 `git push`、未开 PR**。
- **票据结项状态（12/12 `Status: resolved`）**：
  - `01` (`b9c0045` / merge `6ad8cce` / 结项 `98cec8e`)：`forge-manifest`、`projectKey` 与自定义图标、全局非递归 `.git` 根观察器、`WorkspaceGitRuntimeStore`
  - `02` (`10cf233` / merge `eede27b` / 结项 `2cc2dd1`)：跨平台递归 `FileObserverService` 与 `FsBudget`
  - `03` (`71cdbd5` / merge `624547b` / 结项 `141ceca`)：全量 `FsInbound`/`FsOutbound` RPC、乐观锁写回与 `256 KiB` 流式 `file-transfer`
  - `04` (`539941a` / merge `bb68aaf` / 结项 `141ceca`)：Git 写操作、单提交差异与二进制 `diff` 订阅子系统（`0x40`–`0x42` + UTF-16 高亮；另在 `c6109c4` 合并复用单一 `FileObserverService`）
  - `05` (`8d2cbc3` / merge `c656972` / 结项 `3491495`)：多 **Forge** 5 品牌 3 家族注册表、禁匿名探测守卫、`forgeWeb`、`COMPAT` 垫片（`2027-01-17`）与五重安全门 `auto-archive-on-merge`
  - `06` (`2961bab` / merge `34bd659` / 结项 `ed4c999`)：共享 UI 层 `DiffView`/`Editor` 1:1 包装与 Gallery 演示节
  - `07` (`ac88385` / merge `5298c5a` / 结项 `156b27d`)：`lyrel-native` 单写者桥接（`0x40`–`0x42` 解码重组、`(serverId, cwd)` 多路复用、`256 KiB` 传输）与 `code_workflow_store` 双键控隔离层
  - `08` (`072f48d` / merge `28c5400` / 结项 `04f1fe6`)：跨端 **Explorer sidebar**（Files & Changes 双树、stage/unstage 扩展、Desktop Dock/Side pane 与 Mobile Sheet tab）
  - `09` (`b03ff50` / merge `04c69d7` / 结项 `ff48774`)：`DiffView` 代码评审面板、行内草稿注入 **Composer** 与大文件/二进制降级
  - `10` (`a58f72f` / merge `dc2d73b` / 结项 `44d4895`)：多标签 `Editor`、**Stale-write conflict** 横幅、非文本预览分流与 `BranchSwitcher`
  - `11` (`e02c53f` / merge `d58eda1` / 结项 `971e549`)：多 **Forge** PR/MR 面板、`forge_checkout` 解锁与 `archived-workspaces` 恢复联动
  - `12` (`d23e692` / merge `b35d983` / 结项 `e60c3a6`)：壳层按需面板接线、`Badge.tsx`/`theme.json` 浅色对比度修复、Windows 11 实机 8 张 PNG 核销 `DESIGN.md` Motion Inventory 与上游 `nsh` 记录
  - 双轴 `code-review` 修复轮：`aaffa55` → merge `43ca8c3`

### 最终整合 HEAD（`43ca8c3`）全量 10 项强制门禁（顺序独立执行，全数 exit `0`）

| # | 命令 | 结果 |
| --- | --- | --- |
| 1 | `cargo fmt --check` | exit `0` |
| 2 | `cargo clippy --workspace --all-targets -- -D warnings` | exit `0`（0 warnings） |
| 3 | `cargo test --workspace --no-fail-fast` | exit `0`，**292** passed, 0 failed, 0 ignored（`lyrel-crypto` 15、`lyrel-daemon` 205、`lyrel-protocol` 33、`lyrel-terminal-worker` 29、`lyrel-workflows` 10） |
| 4 | `cargo check -p lyrel-protocol -p lyrel-crypto -p lyrel-workflows --target wasm32-unknown-unknown` | exit `0` |
| 5 | `cargo fmt --manifest-path ext/lyrel-native/Cargo.toml --check` | exit `0` |
| 6 | `cargo clippy --manifest-path ext/lyrel-native/Cargo.toml --all-targets -- -D warnings` | exit `0`（0 warnings） |
| 7 | `nsh check` | exit `0`（`No type errors in .`） |
| 8 | `nsh build` | exit `0`（`1.3 MB js, 4.7 MB bytecode, 55 assets`） |
| 9 | `nsh test` | exit `0`，**232** tests: 232 passed, 0 failed（含 `ext/lyrel-native` Rust 单测与全部 TSX/E2E 测试） |
| 10 | `$env:PATH = "C:\Program Files\LLVM\bin;$env:PATH"; nsh package --target web` | exit `0`，`.nsh\out\Lyrel` `15.2 MB` |

### 双轴 `code-review`（`36c1e7d..e60c3a6`）与已合入修复（`aaffa55` → `43ca8c3`）

- `ext/lyrel-native/src/slice3_dto.rs`：加固 `validate_desktop_path`（剥离前导 `.` 拦截 `.client-keypair.json*`、阻断 `$LYREL_HOME` 全部敏感目录/文件名、解析 `read_link`/`canonicalize` 防 symlink 逃逸并剥离 Windows `\\?\` 前缀）+ 新增单测。
- `crates/lyrel-daemon/src/projects.rs`：在 `set_custom_icon` 落盘前执行严格 `validate_svg_payload` 校验，并修正原子顺序（先写新文件 → `persist_locked` 成功后再删旧图标，失败自动回滚）+ 新增恶意 SVG 拒入单测。
- `crates/lyrel-daemon/src/auto_archive.rs`：损坏/不可读历史 JSON 改为 **fail-closed** 阻断 Gate 5；改为 FIFO `VecDeque` + `BTreeSet` 索引按最旧记录淘汰；持久化失败如实传播错误并保留内存防重记录；新增 per-workspace `in_flight` 守卫关闭并发 TOCTOU 窗口 + 新增单测。
- `crates/lyrel-daemon/src/forge/mod.rs`：`probe_http_json_guarded` 增加 CRLF/控制字符路径拒绝与 `Transfer-Encoding: chunked` 解码；`executable()` 拒绝未知 CLI 名而非回退 `gh`；stdin 写入移至独立线程防大输入死锁 + 新增 3 项单测。
- `src/components/AppShell.tsx`：将 `editor:`/`diff:`/`branches:`/`forge:` 改为反应式包装组件避免 `renderPanel` 快照滞留 `cwd="."`；在 `DockDiffPanel` 接通实时 `checkoutDiffGet` + `diffSubscribe` + `onDiffEvent` → `applyDiffStreamEvent` + `cleanup` 退订；传递 `composerAgentId` 使打包评审附件写入活跃 `RichComposer`；在 `DockForgePanel` `onViewDiff` 中经 `setDiffCompareOverride` 保留 CR `base`/`head` 引用。
- `src/editor/EditorPanel.tsx`：`appKeymap.bind("mod+s", ...)` 限定到 `<Editor>` 焦点生命周期并校验 `GLOBAL_NON_OVERLAY_WHEN`；`subscribeFile` 增加 `subscribingPaths` 去重与创建期 `(hostId, cwd, workspaceId, subId)` 快照退订。
- `src/editor/BranchSwitcher.tsx` & `locales/{en,zh-CN}.yml`：修正切换分支失败误用 `createButton` 标签；将 `"Fetch / Refresh"` 更名为诚实的 `"Refresh status"` / `"刷新状态"`；替换 `explorer.dialogs.rootFolder` 中的 `"repository root"` 为 `"project root"`（遵循 `GLOSSARY.md`；EN/ZH `1405/1405` 键对等）。
- `src/components/WorkspaceArchiveFlow.tsx`：移除猜测性的 `as unknown as` DTO 强制转型，严格依赖 `ArchivedWorkspaceSummaryDto` 与显式 `autoArchivedWorkspaceIds`。

### 已诚实记录的延期项（不阻塞 Slice 3，留待后续票据）

- `lyrel-daemon` 原生 `checkout_pr_approve` RPC（`ChangeRequestPanel` 已在无 `onApprove` 时诚实禁用按钮并说明）。
- `checkout_commit` 异步调用内部 `AgentManager` 生成提交信息与提交前预览（当前离线确定性合成，按钮标为 `"Commit with AI message"` / `"AI 生成并提交"`）。
- 真实 `git fetch` 远端同步 RPC（按钮已诚实命名为 `"Refresh status"` / `"刷新状态"`）。
- `ArchivedWorkspaceSummaryDto` 由后端透出 `autoArchived` 字段。
- `ExplorerSidebar` 原生二进制文件选择器（底层 `HostApi.fileUpload` 已支持 `256 KiB` 二进制流式上传）及 `AppShell` 触发 HTTP 下载。
- `MobileShell` **Sheet tab** 真实挂载 `EditorPanel`/`DiffReviewPanel` 内容预览。
- `fs_service` / `diff_service` 由生产调用方启用 `Full` 精度以实际触发 `FileObservationLimitError` → `changes` 降级路径（观察器内部已实现并测通）。
- `https://` 自托管 Forgejo 经伴生 CLI 探测版本区分品牌。
- 超大模块拆分、`file_guard::is_symlink_or_reparse` 去重及 `code_workflow_store` 强类型 DTO 收窄。

### Windows 11 实机视觉核销、上游观察与未测平台

- **实机视觉与 `DESIGN.md`**：已逐张核查 8 张 Windows 11 实机 PNG（`explorer-{light,dark}-normal.png`、`diff-{light-normal,dark-reduced}.png`、`editor-stale-{light-normal,dark-reduced}.png`、`forge-{light-normal,dark-reduced}.png`）；已修复 `Badge.tsx` 反应式子项对比度与 `theme.json` 浅色 `warning`/`warning-foreground` 对比度并更新 `DESIGN.md` `Explorer / Diff / Editor / Forge Panels` 行。
- **NSH `0.11.0` 上游观察**：见 [upstream-nsh-011-notes.md](upstream-nsh-011-notes.md)（`DiffView` `renderHunkActions` 紧邻行内 `annotation` 时底部裁切 ~4–6px）。
- **未实测平台（不虚报通过）**：macOS / Linux / iOS / Android / Web 浏览器实机视觉、Linux 真目录级 `inotify` 测试以及真实公网 GitHub/GitLab/Gitea/Forgejo/Codeberg 账号。
