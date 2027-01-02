# 09: Daemon Git 检出、Worktree、Diff 流与多 Forge 领域拆解

**What to build:** 把 **Daemon** 中已迁出 WebSocket 处理器的四个代码仓库领域巨石（Git 检出操作、**Worktree** 全生命周期、二进制 Diff 流与语法高亮、多品牌 **Forge** 集成）按独立业务职责拆成子模块，保持 Paseo 兼容行为、`.paseo` **Worktree** 标记识别与保留提交引用、索引锁退避以及多订阅 Diff 合并性能不变。

**Blocked by:** 07: Daemon MCP 工具目录拆解

**Status:** resolved

- [x] Git 检出已拆为仓库级异步互斥与索引锁退避重试、Porcelain v2 状态与 **Git merge conflict** 解析、启发式提交说明生成、暂存/提交/储藏/合并/分支核心操作四个子模块。
- [x] **Worktree** 已拆为发现与所有权标记（兼容 `.lyrel` 与 Paseo 标记）、分支创建挂载与 `.worktreeinclude`/初始化脚本执行（保留 `LYREL_*` 与 `PASEO_*` 环境变量双写）、脏工作树审计、保留提交引用安全归档与孤儿恢复四个子模块。
- [x] Diff 服务已拆为对比规格解析、Git Diff 执行、语法高亮 UTF-16 区间生成、LRU 缓存与多订阅者合并组四个子模块。
- [x] **Forge** 已拆为五品牌远端 URL 解析、CLI 子进程执行器、GitHub 旧版兼容镜像字段、GitHub / GitLab / Gitea（含 Forgejo）品牌实现。
- [x] 相关集成测试内散落的切片与工单标识字符串已清理；全量 Rust 工作区测试与 Clippy 通过，相对基线无新增失败或警告。

## Comments

### Squash 合入记录

- 源分支：`refactor/t09-git-worktree-forge` @ `aba6b97f5bb2aaaf3f1bf7d96224c9ed03bf4312`
- 目标分支：`refactor/god-module-and-naming`（合入前 HEAD `e1d51a0e7bd463ae59b51dbdec47eae88b6ee93c`）
- 合并方式：`git merge --squash refactor/t09-git-worktree-forge`（零冲突；26 个变更文件均位于 `crates/lyrel-daemon/`，零 `src/`、`locales/`、`ext/` 改动）。
- 模块拆分核验：
  - 旧巨石文件已删除：`crates/lyrel-daemon/src/{checkout_ops.rs, worktrees.rs, diff_service.rs}` 均不存在。
  - 新子模块目录：
    - `checkout_ops/`: `mod.rs`, `repo_locks.rs`, `status_parser.rs`, `commit_message_heuristics.rs`, `operations.rs`
    - `worktrees/`: `mod.rs`, `discovery.rs`, `lifecycle.rs`, `dirty_audit.rs`, `archive_recovery.rs`
    - `diff_service/`: `mod.rs`, `compare_spec.rs`, `git_diff_runner.rs`, `syntax_highlighter.rs`, `subscription_service.rs`
    - `forge/`: `mod.rs`, `remote_url.rs`, `cli_runner.rs`, `github_compat_mirror.rs`, `github.rs`, `gitlab.rs`, `gitea.rs`
- 兼容标记核验：
  - `worktrees/mod.rs`、`worktrees/discovery.rs` 保留 `LYREL_WORKTREE_MARKER_REL`（`lyrel/worktree.json`）与 `PASEO_WORKTREE_MARKER_REL`（`paseo/worktree.json`）。
  - `git_cli.rs` 保留 `LYREL_KEPT_COMMITS_PREFIX` / `PASEO_KEPT_COMMITS_PREFIX`（`refs/paseo/kept-commits/`），并由 `worktrees/archive_recovery.rs` 调用 `find_kept_commit_ref`。
  - `project_config.rs`、`workspace_scripts.rs` 未改动，继续保留 `LYREL_*` 与 `PASEO_*` 环境变量双写。
  - `forge/github_compat_mirror.rs` 保留并通过 `forge/mod.rs` 与 `forge/github.rs` 挂载。
- 集成测试备注：`git_meta_and_runtime_store.rs`、`git_ops_and_diff_stream.rs`、`multi_forge_and_auto_archive.rs`、`worktree_lifecycle_e2e.rs` 中切片/工单注释与 `server_id` 已清理；`crates/lyrel-daemon/tests/integration/git_meta_and_runtime_store.rs:494` 仍留有一处 `"clientId": "s3-t01-client"`（仅测试夹具客户端 ID，不影响行为）。

### 合入后验证（对比工单 01 基线）

| 检查项 | 结果 | 耗时 | 与基线对比 |
| --- | --- | ---: | --- |
| `cargo clippy --workspace --all-targets` | PASS (exit 0), 0 warnings | 28.33s | 与基线一致（0 警告） |
| `cargo nextest run --workspace` | PASS (exit 0), **712 passed, 0 failed, 0 skipped** | 28.040s | 与基线一致（712/712 passed） |
| Hygiene 检查 | `*.profraw=0`, `.nsh/lyrel-*=0` | — | 零泄漏 |
