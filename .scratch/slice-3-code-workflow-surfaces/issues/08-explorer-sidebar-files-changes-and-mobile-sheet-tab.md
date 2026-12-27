# 08: 跨端 Explorer sidebar（Files & Changes 双树、文件管理与上传下载、Desktop Dock/Side pane 与 Mobile Sheet tab）

**What to build:** 交付完整的跨端 **Explorer sidebar**，让开发者可在 Desktop 左侧 Dock / 独立 **Side pane** 与 Mobile 三栏右侧 / **Sheet tab** 中高效浏览项目文件、管理工作区文件、上传下载并操作 Git 变更树。

**Blocked by:** 07: lyrel-native 单写者 Diff/FS/Git/Forge 桥接与前端双键控缓存层（(serverId, cwd) vs workspaceId）

**Status:** resolved

- [x] 基于共享 UI 层 `Tree` 与 `FileIcon`（构建期预处理 Material 图标）交付 **Files 树**：支持键盘方向键/Home/End/typeahead 与无障碍层级播报、顶部搜索过滤、`onItemPress` 预览 / `onAction` 固定打开，以及 `ContextMenu` 新建文件/目录、重命名、复制、删除与 `256 KiB` 二进制流上传/下载。
- [x] 交付 **Changes 树**：按暂存（staged）、未暂存（unstaged）与未跟踪（untracked）分组呈现变更文件，支持行内一键 stage / unstage / discard（丢弃变更必经破坏性 `AlertDialog` 确认），并在发生 **Git merge conflict** 时将冲突文件置顶高亮。
- [x] 接线跨端容器布局偏好：Desktop 默认停靠左 Dock 且支持拖出为独立 **Side pane**；Mobile 位于三栏布局右侧并通过瞬时 **Sheet tab** 打开文件或 Diff 而不插入持久 **Tab** 切换器；展开路径与选中节点严格按 `workspaceId` 隔离。
- [x] 通过 `nsh/test` `open(...)`（直连隔离 `lyrel-daemon` + 真实临时 Git 仓库）在显式 Desktop（`windows`）与 Mobile（`ios`/`android`）视口验证键盘导航、过滤、文件 CRUD、stage/unstage/discard 确认、冲突置顶与 Mobile **Sheet tab** 打开；同步补齐 `locales/{en,zh-CN}.yml` 对等翻译，客户端门禁全绿。

## Comments

- 已审阅核心文件与 `AppShell.tsx`/`MobileShell.tsx`/`checkout_ops.rs` 接线并无冲突合入本地集成分支 `feat/slice-3-code-workflow-surfaces`（实现 commit `072f48d`，merge `bc68b30`）。
- 集成支线独立验证通过：`lyrel-daemon` fmt/clippy/build、`lyrel-native` fmt/clippy、`nsh check`、`nsh build`，以及 `explorer_types` + `explorer_e2e` + `shell` + `mobile_shell`（14/14 passed，31.9s）；`explorer:` 中英翻译 100% 对等。
- 备注：`UploadFileDialog` 当前编码 UTF-8 文本并经 `HostApi.fileUpload`（`0x10`–`0x12`）分片上传，二进制 `280 KiB` 流式上传已通过 E2E 实测；OS 原生二进制文件选择器可后续增强。实机截图核销留待 Ticket 12。
