# `lyrel.ast_diff` 补丁服务端零模糊原子应用、权限隔离与客户端原生渲染边界

- 状态：accepted

## 背景与决策

M4 在 `TSP v1` 的 `hello.kinds` 白名单中正式开放 `lyrel.ast_diff` 与 `lyrel.markdown`，需要同时满足四项约束：堵住带内表面事件伪造审批回执的安全旁路、保护托管主机文件及工作区内敏感路径不被陈旧补丁或 Agent 静默写脏、不在 Git 之外失效，以及保持 `lyrel-runtime` 静态二进制轻量且不引入 Tree-sitter 多语言解析器。为此确立以下职责边界：

1. **服务端托管校验与纯 Rust 零模糊应用**：当当前控制端点击流内 `lyrel.ast_diff` 或分屏 `core.diff` 审批按钮时，审批请求强制走 `CONTROL` 通道受 `MutateWorkspace` 保护的专用 RPC，交由目标 `HostId` 对应的 `lyrel-runtime` 在单文件写锁下执行。Runtime 校验统一的磁盘原始字节基线指纹（`sha256:<hex>`，新建文件用 `absent`）与规范化 `patch_sha256`，并通过内置纯 Rust 严格应用器执行零模糊（zero-fuzz）补丁写入（不调用外部 `git apply`，拒绝上下文偏移）；默认单卡单文件，多文件批审批须全部基线校验通过后才依次原子替换。裸 SSH 终端因无远端 `lyrel-runtime` 降级为只读审阅。
2. **修补 `SURFACE = 4` 权限旁路、敏感路径确认与草稿保护**：`SURFACE = 4` 的 `SurfaceFrame::Event` 强制校验 `PermissionScope::InjectPty`，`encode_interaction_event` 拒绝客户端传入任何 `lyrel.*` 保留命名空间事件，防止只读连接向 PTY 伪造审批结果。审批按 `(surface_id, node_id, patch_sha256)` 与 `op_id` 幂等单次消费，只读观察者与历史回放永不可触发。写入路径超出工作区根目录、跨 `HostId`、命中 `.git/` 目录树 / submodule 配置 / `.vscode/tasks.json` 或发生符号链接穿越（逐级父目录校验 / `O_NOFOLLOW`）时强制二次显式确认；客户端发起审批前须检查本机同一 `(HostId, DocumentKey)` 是否存在未保存文档草稿，存在时先拦截由用户抉择而非静默覆写。写盘完成后由 Runtime 内部签发受信任结果（`applied` / `stale` / `hash_mismatch` 及新指纹）回传子进程。
3. **AST Diff 与 Markdown 渲染留在客户端**：生产者通过节点载荷（大载荷走 `blobs` / `BULK`）传递原文/补丁或 Markdown 文本，由客户端直接复用 `lyrel-content-diff` 与 `lyrel-markdown-editor` 只读视图计算 AST 语义 Diff 并渲染，`lyrel-runtime` 保持零 `lyrel-content-diff` 依赖。

## 备选方案与取舍

- **放弃 `git-blob:<hex>` 双轨指纹**：`.gitattributes` 与 Windows `core.autocrlf` 会导致 Git blob SHA-1 与磁盘原始字节不一致，产生跨平台假冲突；统一收敛为磁盘原始字节 `sha256:<hex>` + `absent`。
- **放弃由终端子进程自行 `git apply` 或客户端经 SFTP 直写**：前者无法保证用户显式点击与单写锁绑定且依赖目标机 `git` 版本，后者会破坏托管远端单一写入权威。
- **放弃在 `lyrel-runtime` 预计算 AST Diff IR**：会把 Tree-sitter 多语言语法树全量带入 `linux-musl` 静态服务端，显著膨胀远端部署体积。
