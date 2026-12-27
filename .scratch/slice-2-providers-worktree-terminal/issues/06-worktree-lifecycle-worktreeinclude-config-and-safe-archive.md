# 06: lyrel-daemon Worktree 生命周期、内置纯 Rust .worktreeinclude、lyrel.json 乐观锁与安全归档恢复

**What to build:** 让用户在同一个 **Project** 下安全创建、附加、配置并归档隔离的 Git **Worktree** **Workspace**，自动拷贝 gitignored 本地文件、拒绝配置并发覆盖，并保证任何受管提交与外部 **Worktree** 都不会因误归档或 `git gc` 丢失。

**Blocked by:** None (can start immediately)

**Status:** resolved

- [x] 统一 `git` CLI 执行封装（`shell: false`、`GIT_OPTIONAL_LOCKS=0`、`LC_ALL=C`），严格解耦持久化 **Workspace kind**（`directory` / `local_checkout` / `worktree`）与创建期 **Isolation**（**Project directory** / **New worktree** 含 **Branch off / Check out** / **Existing worktree**）；托管 **Worktree** 创建于 `$LYREL_HOME/worktrees/` 并原子写入 `lyrel/worktree.json`（兼容读取 `paseo/worktree.json`）所有权标记，外部 **Worktree** 可发现并附加但永不被 Lyrel 删除。
- [x] 实现内置纯 Rust `.worktreeinclude` 拷贝钩子（ADR-0004）：跳过 `worktree.untrusted` 仓库；使用 `git -c core.fsmonitor=false -c safe.bareRepository=explicit check-ignore --stdin -z`（路径加 `./` 前缀防 pathspec magic 注入）校验源与目标均被 gitignore 且未追踪；严格拒绝目标父目录与叶子 symlink；优先 CoW（macOS `clonefile` / Linux `FICLONE`）并回退常规拷贝。
- [x] 实现 `lyrel.json`（兼容回退 `paseo.json`）配置读写与乐观锁：上限 `256 KiB`、`stat` 校验常规非 symlink 文件；写入校验 `expectedRevision: { mtimeMs, size }`，不匹配时返回 **Stale-write conflict**（错误码 `stale_project_config`）；解析归一化 `worktree.setup` / `teardown` / `teardownTimeoutMs`（上限 `2_147_483_647ms`）/ `terminals` / `servicePorts`，并在 **Worktree** 创建与归档边界执行 setup/teardown 命令。
- [x] 实现 3 类 `WorkspaceBacking` 安全 **Archive workspace**：`ExternalDirectoryBacking` 永不删除物理目录；`ManagedDirectoryBacking`（严格匹配 `$LYREL_HOME/workspaces/<id>`）非空且非强制归档时返回 `directory.not_empty`；`WorktreeBacking` 非强制归档检查脏状态（`git diff --shortstat HEAD`、unborn HEAD 回退 cached+unstaged 之和、扫描最多 `500` 个/单文件 `<= 512 KiB` 非二进制 untracked）且强制归档校验无嵌套 linked worktree，缺乏所有权证明或仍被其他活跃 **Workspace** 引用时保留目录并记录 `directoryLeftBehind`。
- [x] 物理删除任何托管 **Worktree** 前强制执行 `git update-ref refs/lyrel/kept-commits/<sha> <sha>` 防 `git gc` 回收（恢复检查兼容识别 `refs/paseo/kept-commits/`），并完整实现 `workspace.recovery.inspect`、`workspace.recovery.restore` 与 `workspace.archive.undo` WS RPC。
- [x] 在真实临时 Git 仓库上通过 `lyrel-daemon` 黑盒 WS 集成测试覆盖全部创建、`.worktreeinclude`（含 pathspec magic 注入与 symlink 攻击用例、`worktree.untrusted` 跳过）、`stale_project_config` 乐观锁冲突、3 类归档拦截与恢复场景；根工作区 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 与共享三 crate `wasm32` 检查全部通过。

## Comments

- 已于 `feat/slice-2-providers-worktree-terminal` 合入 `ticket/06-worktree-lifecycle`（初版 `229bf81` + 审查修复 `27b75d5`）→ merge `2ba5260`（与 Ticket 01 无冲突自动合并）。
- 审查并修复 4 项细节：`find_nested_linked_worktrees` 直接调用 `list_worktrees(worktree_path)` 兼容 bare/separate-git-dir；`.worktreeinclude` 致命错误改为显式记录 `hook_failed:<err>` 不再 `.ok()` 吞掉；`walk_source_candidates` 兼查 `is_dir=true` 以将目录级 symlink pattern 记录到 `rejected`；`ws_transport.rs` 全部阻塞 `git`/hook RPC 改为 `tokio::spawn` + `spawn_blocking` 执行，保留幂等回执与 `workspace_archive_sync` 语义。
- 集成树独立验证结果（全部 exit `0`）：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`（含 `worktree_lifecycle_e2e` 全绿）、`cargo check -p lyrel-protocol -p lyrel-crypto -p lyrel-workflows --target wasm32-unknown-unknown`。
- 平台备注：Windows 无特权环境下 NTFS 文件 symlink 与含 `:` 文件名测试按 `#[cfg]` / OS 能力条件运行，目标父目录 reparse junction 拒绝与 `./` 前缀防 pathspec 注入均在 Windows 实测通过；macOS `clonefile` 与 Linux `FICLONE` CoW 路径编译门控通过但未在本机执行。
