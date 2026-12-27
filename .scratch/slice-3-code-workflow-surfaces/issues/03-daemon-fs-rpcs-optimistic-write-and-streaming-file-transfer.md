# 03: lyrel-daemon 全量文件系统 RPC（FsInbound/FsOutbound）、乐观锁写回与流式 file-transfer 安全闭环

**What to build:** 打通 **Daemon** 全部文件浏览、实时文件订阅、乐观锁保存、目录项增删改复制与 `256 KiB` 流式上传/下载能力，并在所有文件系统与检索边界统一执行 `$LYREL_HOME` 密钥和路径穿越硬拒绝。

**Blocked by:** 02: lyrel-daemon 跨平台递归 FileObserverService（Linux inotify/fs-budget、Win/macOS 250k 索引与 Windows 根目录删除防死循环）

**Status:** resolved

- [x] 在 `lyrel-daemon` 全量接线 `FsInbound`（10 条）与 `FsOutbound`（11 条）Session RPC：`file_explorer_request`（`list`/`file` 模式、`acceptBinary`、`maxBytes`、`ifRevision` 条件读取）、`fs.entry.create`、`fs.entry.rename`、`fs.entry.duplicate`、`fs.entry.delete`，并保持 `directory_suggestions` Discovery/Retrieval 分离与 Windows 禁用目录 `mtime`/`ctime` 缓存校验。
- [x] 实现 `fs.file.subscribe.request` / `fs.file.unsubscribe.request` 与 `fs.file.update` 实时磁盘变更推送，经 `FileObserverService` 感知外部文件修改并绑定会话 `owned_subscriptions` 在连接断开或取消订阅时自动回收。
- [x] 实现 `fs.file.write.request` 乐观锁保存：严格校验 `expectedModifiedAt` 与 `expectedRevision`，磁盘已被外部修改时返回明确 **Stale-write conflict** 错误码而非静默覆盖；兼容 `utf-8` 与 `base64` 编码写入。
- [x] 完善单稳定文件句柄 `256 KiB` 顺序背压二进制流式上传/下载（图片上限 `50 MiB`、文件名 `<= 255B`）；在文件浏览、读取、订阅、写入、增删改、搜索与传输全部边界统一硬拒 `$LYREL_HOME` 内部密钥、`client-keypair.json*` 前缀文件、路径穿越与 symlink 逃逸。
- [x] 通过 `lyrel-daemon` 离线黑盒测试（临时 `$LYREL_HOME` + 动态端口 `0`）覆盖目录列举/条件读取、实时 `fs.file.update` 推送、乐观锁成功与 **Stale-write conflict** 拒绝、CRUD 操作、`256 KiB` 大文件流式上传/下载以及全部安全越界拒绝场景；根工作区 fmt / clippy / test 与 `wasm32` 检查全部通过。

## Comments

- 已审阅 diff 并合入本地集成分支 `feat/slice-3-code-workflow-surfaces`（实现 commit `71cdbd5`，merge commit `624547b`；另在 `c6109c4` 改为与 `DiffService` 共享同一个 `FileObserverService` 与全局 `FsBudget`）。
- 集成支线独立验证通过：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`fs_rpcs_and_transfer_e2e`（6/6 passed）、`file_observer`（11/11 passed）、共享三 crate `wasm32-unknown-unknown` 检查通过。
- 备注：Windows 11 宿主未执行 `#[cfg(unix)]` symlink-escape 测试路径及 Linux `inotify` 实测；既有 `slice1_ticket03_ws_e2e.rs` 中 `"ownedSubscriptions": true` 与 `ClientCapabilities` 的 snake_case 字段名不匹配，留待收口阶段核查。
