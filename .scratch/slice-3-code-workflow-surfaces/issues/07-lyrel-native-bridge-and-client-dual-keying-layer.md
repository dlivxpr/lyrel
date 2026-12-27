# 07: lyrel-native 单写者 Diff/FS/Git/Forge 桥接与前端双键控缓存层（(serverId, cwd) vs workspaceId）

**What to build:** 扩展客户端原生单写者层以消费二进制 `diff` 帧与后端文件/Git/Forge RPC，并在客户端建立不可违反的 `(serverId, cwd)` vs `workspaceId` 双键控状态隔离层，确保同目录双 **Workspace** 共享目录真相且绝不互相泄漏工作区私有状态。

**Blocked by:** 03: lyrel-daemon 全量文件系统 RPC（FsInbound/FsOutbound）、乐观锁写回与流式 file-transfer 安全闭环；04: lyrel-daemon Git 写操作、单提交差异与二进制 diff 订阅子系统（0x40–0x42 + UTF-16 语法高亮）；05: lyrel-daemon 多 Forge 注册表（5 品牌 3 家族）、安全探测、forgeWeb 与 auto-archive-on-merge 五重安全门

**Status:** resolved

- [x] 在 `lyrel-native` 实现二进制 `diff` 帧（`0x40`–`0x42`）解码重组与按 `(serverId, cwd)` 复用的订阅管理、`256 KiB` `file-transfer` 流式收发，并在 `HostApi` 暴露类型化 Explorer、文件读写/订阅、Git 操作、Diff 订阅与 **Forge** 方法（不向 TSX 泄漏原始 wire 细节）。
- [x] 保证 `lyrel-native` 在 `wasm32` 目标下编译干净且零 panic；桌面专属本机路径操作在不支持平台上稳定返回 `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM`。
- [x] 建立客户端双键控隔离状态层：将 Git status、Git diff 流、**Change request** 状态与时间线、文件预览内容与目录列表严格键控于 `(serverId, cwd)`（**Directory-backed surface**）；将 Review 草稿评论、工作区 diff 比较基准 override、**Composer** 附件与草稿、**Explorer sidebar** 展开路径与选定节点、打开 **Tab** 严格键控于 `workspaceId`（**Workspace-owned state**）。
- [x] 通过 `ext/lyrel-native` `cargo test` 与 `nsh/test` `open(...)`（直连隔离 `lyrel-daemon` + 真实临时 Git 仓库）执行双 **Workspace** 共享同 `cwd` 端到端隔离回归：证实 Git status/diff/CR/文件预览同步一致零分叉，而 Review 草稿、比较基准 override 与树展开状态彼此零泄漏；`lyrel-native` fmt/clippy、`nsh check`、`nsh build`、完整 `nsh test` 与 `nsh package --target web` 全部通过。

## Comments

- 已审阅核心模块与变更清单并合入本地集成分支 `feat/slice-3-code-workflow-surfaces`（实现 commit `ac88385`）。
- 集成支线独立全量验证通过：`lyrel-native` `cargo fmt --check`、`cargo clippy --all-targets -- -D warnings`、`nsh check`、`nsh build`、`nsh test`（**192/192 passed**，含全部 52 项 `lyrel-native` Rust 单测、`code_workflow_store` 3 项单测与 `slice3_native_dual_keying_e2e` 真实守护进程双工作区隔离回归）、`nsh package --target web`（`15.0 MB`）。
- 备注：未测试 macOS/Linux/iOS/Android/浏览器实机运行；`openPath`/`revealPath` 已测平台回退错误码与路径守卫，未在无头测试触发真实 OS Shell 启动；未提交未追踪的 `ext/lyrel-native/Cargo.lock`。
