# 10: 客户端 Worktree 创建/归档恢复与多 Provider / Provider Instances UI 接线（lyrel-native + TSX）

**What to build:** 让用户能够在跨端客户端界面中完整使用 **Worktree** 隔离（创建、附加、脏状态警告归档、撤销与恢复）并自由切换与管理多 **Provider**、**Provider instances**、**Custom command providers**、目录快照刷新与 CLI 安装/更新状态。

**Blocked by:** 01: lyrel-daemon 统一 LyrelToolCatalog、/_internal/mcp/agents 适配器、Provider Instances 与分层快照/更新基座；06: lyrel-daemon Worktree 生命周期、内置纯 Rust .worktreeinclude、lyrel.json 乐观锁与安全归档恢复

**Status:** resolved

- [x] 在 `lyrel-native` 扩展 `HostApi` 窄领域 DTO 契约，覆盖 **Worktree** 分支列表、**New worktree**（**Branch off / Check out**）、**Existing worktree** 发现与附加、**Archive workspace** 脏状态详情/强制归档/`workspace.archive.undo`/`workspace.recovery.inspect`·`restore`、`lyrel.json` `stale_project_config` 冲突透传，以及多 **Provider** / **Provider instances** CRUD、快照刷新与 CLI `inspect` / `checkForUpdates` / `update`（严格维持单写者所有权与 Web 侧 `Result` 安全降级）。
- [x] 在新建 **Workspace** 对话框中解除 `worktree` **Isolation** 门控，跑通 **New worktree**（选择基础 **Branch** 与 **Branch off / Check out**）及 **Existing worktree** 附加与异步进度展示，同时保持 `forge_checkout` 清晰门控至 Slice 3；所有控件严格出自共享 UI 层与语义 Token，中英 `nsh/i18n` 词条 100% 对等且遵守 `GLOSSARY.md` 术语。
- [x] 完善 **Archive workspace** 交互闭环：非强制归档遇脏工作树或非空托管目录展示清晰警告与 `AlertDialog` 强制确认，归档结果如实提示 `directoryLeftBehind`，并提供撤销归档与基于 `refs/lyrel/kept-commits/` 的恢复入口。
- [x] 在 **Agent controls** 与设置视图接通多 **Provider**、**Provider instances** 与 **Custom command providers** 切换、目录快照手动刷新、可用/不可用状态反馈以及 CLI `inspect` / `checkForUpdates` / `update` 展示（包含防重复提交与内联错误处理）。
- [x] 通过 `nsh/test` `open(...)` 直连隔离 `lyrel-daemon`（真实临时 Git 仓库 + 确定性/fake **Provider**）在显式 Desktop（`windows`）与 Mobile（`ios` / `android`）视口验证全部创建、归档恢复与多 **Provider** 交互路径；`lyrel-native` fmt/clippy、`nsh check`、`nsh build`、完整 `nsh test` 与 `nsh package --target web` 全部通过。

## Comments

- 已于 `feat/slice-2-providers-worktree-terminal` 合入 `ticket/10-client-worktree-provider-ui`（初版 `a96f4db` + 路径遍历/symlink 安全加固 `e43e038`），并合入集成修复（冷全局 `get_snapshot` 跳过未缓存 `OnDemand` 进程探测并并发刷新 `futures_util::future::join_all`、`RichComposer` 优先回退 `available` provider 并实时刷新已打开 `/` 弹窗、`ProvidersSettingsSection` 拆分 `loadLists()` 不再被慢快照阻塞）。
- `DESIGN.md` 红线审计全部 `0` 违规，`locales/en.yml` 与 `locales/zh-CN.yml` `876/876` 键 100% 对齐；`nsh.json` 占位 ID `com.example.lyrel` 未改动。
- 集成树独立验证 10 项门禁全部 exit `0`：4 项根工作区 Cargo + `ext/lyrel-native` fmt/clippy + `nsh check` + `nsh build` + `nsh test`（**162/162** 全绿，含 37/37 `lyrel-native` 单测与 Desktop Windows / Mobile iOS / Android E2E）+ `nsh package --target web`（`13.6 MB`）。
- 备注：实机视觉截图核销将在 Ticket 12 执行。
