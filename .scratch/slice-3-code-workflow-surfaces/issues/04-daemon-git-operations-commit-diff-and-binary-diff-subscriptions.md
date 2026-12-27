# 04: lyrel-daemon Git 写操作、单提交差异与二进制 diff 订阅子系统（0x40–0x42 + UTF-16 语法高亮）

**What to build:** 在 **Daemon** 中交付完整的 Git 日常读写操作、提交历史与单提交文件差异查询，以及按 `compare` 聚合、带 Rust 侧 UTF-16 语法高亮与 `256 KiB` 二进制帧推送的实时 `diff` 订阅子系统。

**Blocked by:** 01: lyrel-protocol 静态 forge-manifest 与 lyrel-daemon Project 等价键 / .git 根观察器 / WorkspaceGitRuntimeStore；02: lyrel-daemon 跨平台递归 FileObserverService（Linux inotify/fs-budget、Win/macOS 250k 索引与 Windows 根目录删除防死循环）

**Status:** resolved

- [x] 统一经本机 `git` CLI（`shell: false`、`GIT_OPTIONAL_LOCKS=0`、`LC_ALL=C`）实现 Checkout/Git Session RPC：`checkout_status`、`checkout.refresh`、`checkout_commit`（支持按项目配置 `metadataGeneration.commitMessage` 调用内部代理生成提交信息）、`checkout_merge`、`checkout_merge_from_base`（精确报告 **Git merge conflict** 文件列表）、`checkout_pull`、`checkout_push`、`checkout.discard_changes`、`checkout_switch_branch`、`checkout.rename_branch`、`stash_save`、`stash_pop`、`stash_list`，并与 `WorkspaceGitRuntimeStore` 联动刷新状态。
- [x] 实现提交历史与单提交文件差异 RPC：`checkout.commits.list` 与 `checkout.commits.file_diff`（使用 `git rev-list --parents --max-count=1 --end-of-options <sha>` 解析父提交，根提交正确对比 `empty`，自动跳过二进制文件并受最大输出字节上限约束）。
- [x] 交付二进制 `diff` 订阅子系统（`diff.subscribe.request`/`unsubscribe`、`subscribe_checkout_diff_request`/`unsubscribe`、`checkout.diff.get.request`）：按 `compare` 键聚合监听者、维护文件级 `RecordCache`（`identity` + `body` + `bytes`）与增量 `revision`/`committed`，复用工作树观察器触发重算并绑定会话 `owned_subscriptions` 自动清理。
- [x] 在 Rust 侧生成符合 **UTF-16 code units** 长度校验的语法高亮 runs，按 `256 KiB` 切批编码发送二进制 `diff` 帧（`0x40` Begin / `0x41` Bodies / `0x42` End）；超大差异与二进制文件按协议标记 `diffTooLarge` / `omitted` / 二进制元信息以支撑客户端降级展示。
- [x] 通过 `lyrel-daemon` 离线黑盒测试（真实临时 Git 仓库 + WS 文本/二进制帧）覆盖全部 Git 写操作、**Git merge conflict** 检出、单提交（含根提交与二进制跳过）查询、`diff` 订阅重算、UTF-16 高亮校验与 `256 KiB` 二进制帧分批解码；根工作区 fmt / clippy / test 与 `wasm32` 检查全部通过。

## Comments

- 已审阅核心文件与 `ws_transport.rs` 接线并合入本地集成分支 `feat/slice-3-code-workflow-surfaces`（实现 commit `539941a`；另在 `c6109c4` 改为与 `fs_subscriptions` 共享同一个 `FileObserverService` 实例）。
- 集成支线独立验证通过：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`git_ops_and_diff_stream`（7/7 passed，8.52s）、`git_meta_and_runtime_store`（6/6）、`projects_and_workspaces`（5/5）、共享三 crate `wasm32-unknown-unknown` 检查通过。
- 说明：`checkout_commit_request` 的提交信息生成当前离线确定性合成并遵守 `metadataGeneration.commitMessage.instructions`；Linux 真 `inotify` 与 macOS 行为未在 Windows 宿主实测。
