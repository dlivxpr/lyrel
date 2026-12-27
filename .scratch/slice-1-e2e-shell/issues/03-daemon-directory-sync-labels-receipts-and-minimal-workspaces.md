# 03: lyrel-daemon Directory Sync、Workspace Labels 2PC、幂等回执与最小 Project/Workspace 目录层

**What to build:** 端到端交付可同步、可安全恢复的 **Project** 与纯目录 **Workspace** 后端目录层：用户可注册稳定 ID 的 **Project**、创建与安全归档纯目录 **Workspace**、精确维护 **Last prompt**、检索工作区路径建议并安全上传本地小文件，同时享有带可见性隔离的 Directory Sync、两阶段提交恢复的标签存储与防重复执行的 14 天幂等回执。

**Blocked by:** 02: lyrel-daemon HTTP/WS 安全管线、授权准入（9 权限/5 步准入/限流）与 owned_subscriptions

**Status:** resolved

- [x] 最小 **Project** 注册表分配稳定本地 ID `prj_<16 hex>`；纯目录 **Workspace** 支持创建、列表、切换与安全归档（创建期 **Isolation** 落地 **Project directory**，持久化 **Workspace kind** 为 `directory`，`ExternalDirectoryBacking` 归档永不删除物理目录）；**Last prompt** 仅在人类提交 prompt 时推进（含归档会话），自动化消息、代理间消息与查看不推进。
- [x] 提供 Discovery 与 Retrieval 严格分离的 `directory_suggestions` 查询（过滤忽略与隐藏目录，保留常见点目录白名单，硬排除构建输出与 `.git` 等目录，Windows 禁用父目录 mtime 缓存）以及基于二进制 `file-transfer` 的小文件上传，文件访问边界硬拒绝 `$LYREL_HOME` 敏感路径与 `client-keypair.json*` 前缀文件。
- [x] Directory Sync 维护单次启动共享 `generation` UUID 与可见性后缀隔离（`""` / `":background"` / `":background-workspaces"`），为 `projects` / `workspaces` / `agents` 维护独立单调 `seq`、`max_tombstones = 5_000` FIFO 淘汰与 `256` 近期环形缓冲；归档与队列同步复用统一 `<prefix>.sync.{request,response}` + `.update` 协议。
- [x] `workspace-labels` 使用独立 `generation`、`256` 变更日志与两阶段提交事务文件；**Daemon** 启动时必须在发布目录与工作区前完成事务恢复，状态不确定时 fail-closed 抛出 `workspace_label_storage_uncertain`。
- [x] Creation 与 Message Receipts 保留 `14` 天、每 `6h` 分批清理（批大小 `2000` / `5000`），仅存储请求 SHA-256 指纹与 ID（绝不保存 prompt 或密钥），且永不清理 `in_flight` 或 `pending` 记录；重启恢复或断连导致投递结果不确定时返回稳定错误码 `agent_request_outcome_unknown`。
- [x] 通过黑盒集成测试覆盖 **Project**/**Workspace** CRUD 与外部目录保留、**Last prompt** 边界、敏感文件硬拒、Directory Sync 游标过期/visibility 隔离/tombstone 淘汰、2PC 崩溃恢复与 fail-closed、以及幂等回执清理与 `agent_request_outcome_unknown`；根工作区 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 与共享三 crate `wasm32` 检查全部通过。

## Comments

- 已将已批准分支 `ticket/03-daemon-sync-labels-workspaces` 通过 `git merge --no-edit`（Fast-forward）合并到本地分支 `feat/slice-1-e2e-shell`。
- 合并提交 SHA：`ec11ac14c1175550f6e80e524aec92525e42427b`（父提交：`323d39cc309651953e304ddfd3e1734f6748e269`）。
- 合并后在 `feat/slice-1-e2e-shell` 上运行的验证门禁结果（全部退出码为 `0`）：
  - `cargo fmt --check` → exit `0`
  - `cargo clippy --workspace --all-targets -- -D warnings` → exit `0`
  - `cargo test --workspace` → exit `0`，总计 `131 passed; 0 failed; 0 ignored`
    - `lyrel-crypto`：`15 passed`（`device_auth` 2、`noise_vectors` 4、`protected_records` 4、`secure_channel` 5；单测/文档测试 0）
    - `lyrel-daemon`：`75 passed`（`access_admission` 8、`authorization` 7、`daemon_lifecycle_e2e` 4、`database_and_schema` 3、`directory_sync` 4、`file_guard_and_suggestions` 4、`http_ws_security` 10、`managed_processes` 2、`owned_subscriptions` 6、`password_limiter` 5、`paths_and_atomic_fs` 4、`pid_lock_and_ipc` 2、`projects_and_workspaces` 3、`proxy` 3、`receipts` 4、`slice1_ticket03_ws_e2e` 2、`workspace_labels_2pc` 4；单测/文档测试 0）
    - `lyrel-protocol`：`31 passed`（`binary_and_transport` 8、`core_session_rpcs` 6、`project_config` 4、`protocol_audit` 7、`protocol_contracts` 6；单测/文档测试 0）
    - `lyrel-workflows`：`10 passed`（`workflow_engine` 10；单测/文档测试 0）
  - `cargo check -p lyrel-protocol -p lyrel-crypto -p lyrel-workflows --target wasm32-unknown-unknown` → exit `0`
