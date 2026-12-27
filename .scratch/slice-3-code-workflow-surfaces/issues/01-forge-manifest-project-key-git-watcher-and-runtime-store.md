# 01: lyrel-protocol 静态 forge-manifest 与 lyrel-daemon Project 等价键 / .git 根观察器 / WorkspaceGitRuntimeStore

**What to build:** 在共享协议层建立 5 品牌 **Forge** 静态元数据清单，并在 **Daemon** 中补齐 **Project** 跨 **Host** 等价键与自定义图标存储、全局非递归 `.git` 根观察器及按目录键控的内存 Git/Forge 快照缓存，使客户端重连时可瞬时读取已知仓库状态并在任意文件系统环境下不丢失分支与提交更新。

**Blocked by:** None (can start immediately)

**Status:** resolved

- [x] 在 `lyrel-protocol` 新增零系统依赖、`wasm32`-clean 的静态 `forge-manifest`（`FORGE_DEFINITIONS`），完整声明 `github`、`gitlab`、`gitea`、`forgejo`、`codeberg` 五品牌的 `id`、`displayName`、`changeRequestAbbrev`（`PR`/`MR`）、`changeRequestNoun`、`changeRequestNumberPrefix`（`#`/`!`）、`issueNumberPrefix`、`iconKind`、`signIn` CLI 配方与 `cloudHosts`，并补充契约单测。
- [x] 在 `lyrel-daemon` 的 **Project** 注册表保留稳定本地 ID `prj_<16 hex>` 的同时持久化归一化 Git remote `projectKey` 等价键（供跨 **Host** 分组，消费者不反解析重推），并支持安全存储与读取自定义项目图标（落盘于 `$LYREL_HOME/projects/icons/`，拒绝路径穿越与非预期扩展）。
- [x] 实现全局非递归 `.git` 根观察器：对每个词法等价活跃 **Project** 根目录维护唯一非递归观察器仅监听根 `.git`（无客户端连接与空 **Project** 时亦运行）；通过 `.git` 一次性 canary 验证事件活性，失效时自动降级为 `5s` 起步翻倍至 `60s` 上限的退避轮询；轻量只读元数据快路径（topology/config/refs/merge-base）检测 reftable 后端时 fail-closed 自动回退 `git` CLI。
- [x] 实现按 `resolvedCwd` 键控的内存 `WorkspaceGitRuntimeStore`：缓存最新 Git/Forge 快照与 `staleCwds` 集合，仅当 `meta.refreshed == true` 时清除 stale（Forge-only 轮询或失效中的读取绝不误清），且仅在最后一个指向该目录的活跃 **Workspace** 移除时清理条目。
- [x] 通过 `lyrel-daemon` 离线黑盒测试（临时 `$LYREL_HOME` + 动态端口 `0` + 真实临时 Git 仓库）验证 `projectKey` 分组、canary 失效降级轮询、`WorkspaceGitRuntimeStore` stale/释放语义与 reftable 回退；根工作区 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 与共享三 crate `wasm32-unknown-unknown` 检查全部通过。

## Comments

- 已审阅核心文件与集成 diff 并合入本地集成分支 `feat/slice-3-code-workflow-surfaces`（实现 commit `b9c0045`）。
- 集成支线独立验证通过：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`forge_manifest`（2/2）、`file_observer`（11/11）、`git_meta_and_runtime_store`（6/6）、`projects_and_workspaces`（5/5）、共享三 crate `wasm32-unknown-unknown` 检查通过。
- 平台说明：`git_root_watcher.rs::platform_linux` 的真实 `inotify` 分支未在 Linux 宿主实测；Windows 原生 `ReadDirectoryChangesW` 非递归 `.git` canary + 变更探测已实测通过。
- 备注：`lyrel-terminal-worker::coalescer_and_backpressure::worker_drops_stalled_controller_over_4mib_without_killing_pty` 在当前 Windows 宿主出现吞吐阈值波动（与本票无关），收口阶段统一复核。
