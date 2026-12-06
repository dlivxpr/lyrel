# 带内流切分驱动 `lyrel-tsp`、零信任 `hello.kinds` 白名单与行折叠命令透镜

- 状态：accepted

## 背景与决策

M3a 需同时交付公开 `TSP v1` 全互操作（含 Windows `ConPTY` 的 `OSC 877` 反向封装与上游 `tern-sdk` 验收）与命令透镜（Command Lenses），同时维持 `lyrel-vt` 纯粹终端内核边界及 M2 的安全切点交接语义。结合仓内实测（`SafeCut::advance` 仅返回整批末尾切点、`resources.rs` 存在无条件 `MissingSurface` 占位，以及上游 `tern-sdk` 包含 77 种节点与 `inline`/`screen`/`flow` 三模式），作出五项核心决策：

1. **在 `lyrel-runtime` 喂入 `lyrel-vt` 前引入带内流切分器（Stream Splitter）**：`lyrel-vt` 仍对 TSP 完全无感知，但不再依赖批末 `SafeCut` 透出 APC。流切分器在字节流中遇到 `ESC _ tsp;... ESC \` 时：① 先将 APC 前的字节喂入 `lyrel-vt`、刷新前置查询回复并读取此刻精确的光标逻辑行锚点；② 立即驱动独立纯状态 crate `lyrel-tsp` 处理该条 APC（若是 `hello`/`blobs` 同步查询，以该 APC 结束字节偏移 `end` 先于后续 `DA1` 经 Holder `Request::Reply` 回写，杜绝 `DA1` 抢跑 `tsp;r`）；③ 再将 APC 之后的字节继续喂入 `lyrel-vt`。同时替换 `crates/lyrel-runtime/src/resources.rs` 中的 `Requirement::Surface` 占位实现，接入真实表面完整性校验。
2. **完整支持 `TSP v1` 三模式与三区域，并实施零信任 `hello.kinds` 白名单**：完整实现 `inline`（缺省默认模式）、`screen`、`flow` 三种表面模式及 `main` / `dock` / `layer` 三个布局区域。利用 `hello.kinds` 协商机制，M3a 明确声明**安全的首批核心节点白名单**，**对带内终端流默认剔除（不通告）`web`（任意 URL WebView）与 `media`（按路径读本机文件）**以杜绝远端 SSRF 与任意文件读取风险；其余长尾 kind 与未完工的 `lyrel.ast_diff` / `lyrel.markdown`（留待 M4）均不通告，由 `tern-sdk` 原生自动降级为基础节点或 `rows`。
3. **`flow` 表面按逻辑行锚点解耦存储与淘汰**：每个流内 `flow` 表面在 `lyrel-vt` 滚屏中仅占一个带表面引用 ID 的逻辑行锚点，实际表面快照与 Blob 独立存放于 `lyrel-runtime`（受 `64 MiB` 已结算 / `200,000` 活跃节点 / `24 MiB & 1s` 分块重组 / `256 MiB` Blob 配额及 `disk_history = false` 纯内存约束）；预算触顶淘汰时保留锚点并渲染轻量占位提示，不破坏相邻终端历史。
4. **`ev: ack` 控制端优先、可见观察窗口兜底**：优先采纳当前控制端的 `DisplayPainted` 确认；控制端不可见时自动采纳任一可见只读观察窗口的确认并按帧号去重，经控制端 `Request::Input` 回写（Windows 下封装 `OSC 877` 并转义 C1 `U+0080..U+009F`）；全部窗口不可见或分离时暂停 `ack`。交互事件仍严格限定为当前控制端。
5. **补齐 `OSC 133` / `OSC 7501` 解析，命令透镜采用“原字节入网格 + 逻辑行区间折叠”**：在流切分器中补齐 `OSC 133`（命令起止逻辑行锚点、真实命令行与退出码）与 `OSC 7501` 解析。命令原始输出字节**始终正常写入 `lyrel-vt` 权威网格**；命中的简单非交互命令由透镜在对应逻辑行区间打上折叠投影标记并渲染为内部 `TSP flow` 卡片，用户点击“切回原始终端输出”或子进程切入备用屏中止透镜时零拷贝解除折叠，无损恢复原始网格行。M3a 内置首批 Rust 透镜，M3b 的 `host.luau` 向同一透镜清单注册扩展。

## 备选方案与取舍

- **放弃仅靠批末 `SafeCut` 透出 APC**：单次读取包含 `hello` + `ESC [ c` + 后续换行时会导致 `DA1` 抢跑握手失败且 `flow` 行锚点漂移。
- **放弃盲目实现并通告全部 77 种上游 `kind::ALL`**：通告 `web`/`media` 会直接击穿远端零信任沙箱，且单阶段重写 TeX/CSS 等长尾节点工期不可控。
- **放弃命令输出分流绕过 `lyrel-vt`**：分流会导致中途进入备用屏或切回原始视图时无原文可退；原字节入网格 + 区间折叠兼顾零拷贝回退与无重复渲染。
