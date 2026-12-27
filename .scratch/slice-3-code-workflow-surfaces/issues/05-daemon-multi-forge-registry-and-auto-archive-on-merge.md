# 05: lyrel-daemon 多 Forge 注册表（5 品牌 3 家族）、安全探测、forgeWeb 与 auto-archive-on-merge 五重安全门

**What to build:** 在 **Daemon** 中交付统一的多 **Forge** 后端架构，完整支持 GitHub、GitLab、Gitea、Forgejo、Codeberg（含自托管）的 **Change request** 生命周期与安全探测，并在满足全部五重安全门条件时自动归档已合入的托管 **Worktree**。

**Blocked by:** 01: lyrel-protocol 静态 forge-manifest 与 lyrel-daemon Project 等价键 / .git 根观察器 / WorkspaceGitRuntimeStore；04: lyrel-daemon Git 写操作、单提交差异与二进制 diff 订阅子系统（0x40–0x42 + UTF-16 语法高亮）

**Status:** resolved

- [x] 落地 `ForgeService` trait 与 `ForgeRegistry`，按三处注册架构覆盖 5 品牌 3 套适配器家族：**GitHub**（`gh` + 账户级 GraphQL 批量预算 + GHES 探测）、**GitLab**（`glab` + 自托管 + `!` 前缀）与 **Gitea / Forgejo / Codeberg**（`tea` + 共享 Gitea adapter 家族；`forgeSpecific.forge` 标记为 `"gitea"`，顶层 `status.forge` 保留具体 brand id）。
- [x] 严格执行自托管安全探测守卫：**严禁**向任何未知远端 host 发起匿名 HTTP 请求，仅允许访问已知 `cloudHosts` 或本机 CLI 已认证 host；主动解析 fork 父仓库并下发 `forgeWeb: { host, referenceRepository }`；保留 `status.github`、`checkout.github.set_auto_merge`、`checkout.github.get_check_details`、`github_search` 兼容垫片（均标注 `COMPAT` 至 `2027-01-17`）。
- [x] 全量接线 **Forge** Session RPC：`checkout_pr_status`、`pull_request_timeline`、`checkout_pr_create`、`checkout_pr_merge`、`checkout.forge.set_auto_merge`、`checkout.forge.get_check_details`（支持开放 CI check `traits`: `manual`/`action_required`/`warning`）、`forge.search`，并支持从 **Change request** **Branch off / Check out** 创建托管 **Worktree**。
- [x] 实现 `auto-archive-on-merge` 五重安全门（联动 Slice 2 安全归档与 `refs/lyrel/kept-commits/` 提交保护）：仅当同时满足 ① `open → merged` 转换且无 `forge.error`、② `snapshot.git.headSha == pullRequest.headSha`、③ `!isDirty && aheadOfOrigin == 0 && behindOfOrigin == 0`、④ Lyrel 托管 **Worktree**（`allowed`）、⑤ 未对该 **Change request** URL 自动归档过时，才自动归档对应 **Workspace**。
- [x] 通过 `lyrel-daemon` 离线合同测试（本地 fake `gh`/`glab`/`tea` 可执行文件 + 本地 HTTP fixture）覆盖 5 品牌解析、`forgeWeb` fork 父仓库解析、禁匿名远端探测守卫、CR 全操作，以及对五重安全门逐一破坏的反例拦截测试；根工作区 fmt / clippy / test 与 `wasm32` 检查全部通过。

## Comments

- 已审阅核心文件与 `file_guard.rs`/`ws_transport.rs` diff 并合入本地集成分支 `feat/slice-3-code-workflow-surfaces`（实现 commit `8d2cbc3`）。
- 修复真实 E2E 发现的边界问题：在 `file_guard.rs` 的 `USER_CONTENT_DIRECTORIES` 加入 `"worktrees"`（与 `"workspaces"` 同级），允许对 `$LYREL_HOME/worktrees/<id>` 托管工作树执行 Git/Forge RPC，同时保留全部密钥目录、`client-keypair.json*`、穿越与 symlink 硬拒绝。
- 集成支线独立验证通过：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`multi_forge_and_auto_archive`（6/6）、`fs_rpcs_and_transfer_e2e`（6/6）、`git_ops_and_diff_stream`（7/7）、共享三 crate `wasm32-unknown-unknown` 检查通过。
- 说明：`probe_http_json_guarded` 仅对已认证 `http://` 宿主做纯 Rust 探测，`https://` 自托管请求走伴生 CLI；未测试真实公网 GitHub/GitLab/Gitea/Forgejo/Codeberg 账号与 Linux/macOS 宿主。
