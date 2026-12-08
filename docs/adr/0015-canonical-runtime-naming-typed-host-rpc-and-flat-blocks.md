# 正式运行时正名、强类型 Host RPC、扁平 `Block` 序列化与双轨文档列退役

- 状态：accepted

## 背景与决策

M4 完成一代 `lyrel-server` / `lyrel-core` / `lyrel-protocol` 物理清退后，仓内仍遗留三类过渡期债务：① 源码符号、配置/状态目录、端点文件名、环境变量、Windows 辅助目录、安装包身份与发行资产仍普遍带有 `next` / `v2` / `server` 过渡前缀；② M1–M4 为相邻未发版回滚保留的 `push v2/v3` 降级、`type: "unknown"` 双层转义 `Block` 包络、`m3_m4_compat`、`asset.rs` 旧跳板、`lyrel-cli` 重复实现的远端 `Host` 客户端、弱类型 `Command::Host { op, params }`（其中 `git` 子命令未区分读写权限且写文件走 `bytes_b64`），以及桌面壳与 `BlockView` 长期并存的旧文档列（`WorkbenchTab.code` / `document_column`）形成维护与安全隐患；③ 仓内文档、双语官网与内置智能体技能仍存在大量一代退役术语且尚未系统覆盖 M1–M4 新特性，增量 CI 依赖图也滞后于当前 23 个 workspace crate。为此锁定五项收官决策：

1. **全栈彻底正名与单身份正式版收敛**：以 `lyrel-foundation` 与 `lyrel-transport` 为单一常量源，将默认配置目录切回 `lyrel`（便携版 `data`），移除双身份隔离逻辑与 Windows 安装器 `/SIDE-BY-SIDE=1` 分支；运行时状态目录、端点文件、本地传输域标签、环境变量前缀、Windows 版本化辅助目录与 Release 资产包统一正名为 `{config}/runtime`、`runtime-endpoint.json` / `runtime-draining.json`、`lyrel-local-runtime`、`LYREL_RUNTIME_*`、`runtime/{version}` 与 `lyrel-runtime-*.zip`；CLI 以 `lyrel runtime` 为主命令并保留隐藏兼容别名 `server`。所有未发版 M1–M4 内部兼容分支（`push v2/v3` 降级、`qualify-next-rollbacks`、`m3_m4_compat`、`asset.rs` 旧 `lyrel-server` 跳板）与已退役的 `Legacy sessions` / `LYREL_LEGACY_DIR` 一并删除，仅保留对 `v0.5.x` 配置文件与数据目录的只读向前自动迁移。
2. **L0 纯 Host DTO 下沉、强类型 `HostRequest`、`BULK` 流写盘与 `lyrel-host` 特性分层**：将零平台 I/O 的纯 `serde` Host 数据原语下沉至 L0 `lyrel-wire::host`（由 `lyrel-foundation::host` 重导出，保持 `lyrel-wire` 零反向依赖）；将 `Command::Host` 升级为强类型 `HostRequest` / `HostResponse`，通过编译期穷尽的 `HostRequest::required_scope()` 收紧权限边界——特别对 `Git` 子命令实施安全白名单（禁用或以 `InjectPty` 限制可触发外部命令的参数，仅无副作用只读子命令允许 `ReadStatus`，写工作区子命令强制 `MutateWorkspace`）；废除内联 `bytes_b64` 写文件，所有远端写盘统一复用 `StartSave` + `BULK` `16 KiB` 窗口控流分片 + `FinishSave` 原子管线。在 `lyrel-host` 中将平台原生重依赖隔离至默认开启的 `native-backends` 特性，`lyrel-cli` 以 `default-features = false` 直接复用 `lyrel_host::RemoteHost` 并删除独立重复实现，由依赖图门禁继续保证 `lyrel-cli` 零 `tokio` / `russh` / `rusqlite` / `conpty` 泄露。
3. **剥离 M3 `Block` 双层字符串包络**：移除 `lyrel-wire::workspace::Block` 为兼容 M3 保留的 `type: "unknown"` 双层转义包络与各类型块内部的 `raw_payload` 缓存，升级为一等扁平标签枚举（`terminal`、`remote`、`diff`、`code`、`markdown`、`document`、`webview`、`plugin`），仅在遇到未知 `type` 时反序列化回退至 `Block::Unknown`。
4. **桌面双轨文档列退役、未命名草稿块契约与 `BlockView` 瘦身**：将 `CodeBlock.path` 改为 `Option<String>`，新建未命名代码/Markdown 文件统一作为漫游工作区中的 `Block` 呈现在 `BlockView` 中，未落盘正文保存在客户端实例本地 `DraftStore`（按 `(WorkspaceId, BlockId)` 索引，不进共享布局广播帧），首次保存落盘后通过 `MutateWorkspace` 写回 `path` 并迁移草稿键；彻底删除 `WorkbenchTab.code` 与旧文档列平行代码路径。同步移除 `BlockView::Diff` 的零读取字段、将 `BlockView::Code` 改为单次读盘互斥表面枚举，并将全仓生产代码中的无理由 `#[allow(dead_code)]` 清零或收束为精确平台/测试条件编译。
5. **CI 依赖图修复、全仓文档与官网构建门禁**：补齐增量 CI 脚本全部 23 个 workspace crate 的反向依赖闭包与真实原生测试触发路径；全量清理仓库文档、双语官网与内置智能体技能中的一代退役术语，按新架构重写架构/CLI 参考并新增 5 组中英对称新特性专题，在官网静态构建校验中启用退役术语禁用词门禁。

## 备选方案与取舍

- **放弃继续保留 `push v2/v3` 降级与 `Block` `unknown` 双层包络**：M1–M4 为内部开发里程碑从未面向终端用户正式发版，继续维护双层转义与历史降级路径徒增序列化开销与协议心智负担。
- **放弃为 `lyrel-cli` 单独保留精简版远端 Host 客户端或继续使用 `bytes_b64` 写文件**：双份实现已产生行为漂移，而 `Base64` 写文件绕过了 `BULK` 流控与原子校验；通过 `lyrel-host` 特性分层复用 `RemoteHost` 既能消除重复代码，又能通过 `workspace-graph` 守住 CLI 轻量依赖墙。
- **放弃为旧 `document_column` 保留未命名文件特例路径**：将 `CodeBlock.path` 升级为 `Option<String>` 并复用客户端 `DraftStore` 即可在保持多端漫游草稿隔离的同时彻底拔除整条旧侧栏代码轨。
