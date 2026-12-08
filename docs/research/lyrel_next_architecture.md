> **已归档（历史调研与演进方案）**：本文件记录了 Lyrel 从 v0.5.x 单体架构向三层保活运行时收敛期间的调研与设计方案，相关里程碑（M1–M4 及 ADR-0015 规范化收敛）均已完成并合入主线。文中出现的过渡期名称（如 `Lyrel Next`、`lyrel-server`、`lyrel-core`、`lyrel-protocol`）仅作历史背景保留。
>
> 最新正式架构说明请查阅官方[项目架构指南](https://dlivxpr.github.io/lyrel/developers/architecture/)（仓库内源文件：[`website/src/content/docs/developers/architecture.mdx`](../../website/src/content/docs/developers/architecture.mdx)）与 [ADR-0015](../adr/0015-canonical-runtime-naming-typed-host-rpc-and-flat-blocks.md)。

# Lyrel Next 现代化终端工作台激进重构方案（二审修订终稿 v3）

**架构总纲**：坚持跨代激进重构路线，打破 `lyrel` 现有历史包袱与局部决策约束，将 Lyrel 从“重型单体桌面壳 + 双端 VT 原始字节回放 + 封闭枚举协议 + 仅容终端的分屏树”彻底升级为**“全平台统一三层保活内核（`lyrel-holder` ↔ `lyrel-runtime` ↔ 薄客户端）+ 单一服务端权威 VT（先以现有 `rio-vt` 首期立柱，再无缝切换净室 `8-byte Cell` 与加密冷历史换出）+ 万物皆 `Block` 的并行多模态画布 + 严格对齐 `TSP v1` 的带内语义表面协议 + 双半区沙箱 Luau 与收件箱优先的多 Agent 编排系统”**。本稿已合入二审契约核验与仓内真实 `lyrel-server` / `rio-vt v0.5.32` 补充实验订正。

## 一、 五大现代终端标杆深度剖析与合规红线

五个现代终端项目分别攻克了下一代终端工作台的五个正交核心命题：

| 维度 | Rex (Superlogical) | Diri (`AGPL-3.0`) | Muxy 2.x (`Apache-2.0`) | Herdr 2 (`Apache-2.0`) | Tern (`SDK: MIT`) | Lyrel 现状 (`v0.5.6`) |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **进程与保活拓扑** | Personal / Shared / Login 三模 Server + 多端 Client | Unix 脱离式 `HolderManager` / Win 每会话 `diri-holder.exe` / 远端 `diri-remote` | 单 `muxy-server`（每会话独立线程）+ 多端纯协议 Client | `herdr-app` ↔ `herdr-core` ↔ **Holder 池**（旧构建自动 `DRAIN`） | Session Daemon（含 Host Worker 线程）+ Desktop/iOS/WebGPU | 单体 `lyrel-server`（仅 Unix `execve`，Windows 与崩溃均丢会话） |
| **终端数据面** | 服务端持有 `libghostty` 屏幕与历史 | **Core v2 `8-byte Cell`** + 近 `64 KiB` 行页（120 列为 64 行）+ `128 KiB` 冷历史映射加密换出 | 单线程 `libghostty-vt` + `16ms` **`StyleRun` 脏行帧** + POSIX SHM 图像 | Core 持有 `ghostty-vt` 权威屏 + `Relay` 过滤字节流 + 滞后重绘 | 服务端持有屏幕与 **`TSP` 表面文档树**（`64 MiB` 保留预算） | **双端重复 `rio-vt`** + `8 MiB` 字节环（空闲裁至 `256 KiB`） |
| **线协议与演进** | 自描述 JSON Schema（`rex api list/describe`） | 版本化帧协议 + `engineInstanceId` 游标回放 | **11 字节帧头**多通道（外层编号 CBOR `V2`，屏幕行负载 `postcard`） | **9 字节帧头**多路复用 + **单表 OpenRPC**（`256 KiB` 信用窗口） | 带内 APC `ESC _ tsp;...`（Win 反向 `OSC 877`，可见窗口 `ack`） | 每附着窗格独立流 + 封闭枚举 `CONTROL_VERSION = 32` |
| **布局与多模态** | `Session -> Window -> Block`（前缀 UUID 永不复用） | 侧边栏会话树 + Worktree 审查 + Notes | Server 管 `Project/Session`，App 私有 `Workspace/Tab` + WebKit 扩展 | 机器共享 `Document` + 屏幕私有 `View` + `gpui-kit` 热重载 Mod | **宿主 Lua Block + 命令透镜（Lens）+ 流内 `flow` 表面** | `PaneSlot` 仅限终端；多模态被锁在侧栏与全屏遮罩层 |
| **可编程与 Agent** | `init.lua` + `OSC 7501` / `OSC 7577 v0.6` + `rex.ui.pick` | 内置 `dirijor-mcp` + 22 个声明式 Agent 清单 + `mlua` | 内置屏幕规则 + JavaScriptCore/WebKit 扩展市场 | 权威 `OSC 7501` + `hc wait/send` 父子协同 + `AGENTS.md` 自改 UI | **Host/Window 双半区沙箱 Luau**（帧预算 `4ms/50ms/2s`） | 硬编码 Agent 钩子与第三方库读取，无脚本扩展层 |

### 1. 各项目的核心架构精髓与二审源码核验发现

- **[Rex](https://www.superlogical.com/rex/docs/)（开放带内协议与自描述 API 典范）**：确立了不可变的 `Session -> Window -> Block` 分类学；制定了通用的 [Program Status Protocol (OSC 7501)](https://www.superlogical.com/rex/docs/build/program-status) 与 [Program Resume Protocol (OSC 7577)](https://www.superlogical.com/rex/docs/build/program-resume)（每窗格独立 `OSC7577_TOKEN` + 尾部 `SHA-256(body:token)` + 60 秒重放窗口 + `clear` 清理语义）；通过 `rex api list/describe` 动态输出当前版本的 JSON Schema，配合 `rex.ui.pick/input` 实现多端竞态弹窗。
- **[Diri](https://diri.sh/docs/)（[cristicretu/diri](https://github.com/cristicretu/diri)，高密度网格与逐格差分验证）**：通过 `ssh -T` 纯二进制流按构建号幂等拉起远端 Helper；Core v2 将单元格压缩为 `8-byte u64 Cell`，按列数选取接近 `64 KiB` 的 2 的幂次行块作为 `Page`（120 列时恰为 64 行 / `61 KiB`，见 `core-v2.md`），密封历史块写入独立 `128 KiB` 匿名映射区并在空闲 60 秒后加密换出；其升级门禁采用新旧双核在同一输入流下的**逐格全状态等价断言（Cell-for-Cell Differential Check）**，且保持线协议与渲染层完全解耦。
- **[Muxy 2.x](https://github.com/muxy-app/muxy)（编译期依赖防火墙与 `StyleRun` 单流复用）**：在根 `Cargo.toml` 声明 `allowed-dependencies` 物理禁止客户端链接服务端与终端解析器；使用 11 字节帧头在单条流上复用 `Channel 0`（永久字段编号 CBOR `V2`）与 `Channel 1..N`（CBOR 外层包络 + `postcard` 编码的 `StyleRun` 脏行帧）；**二审边界核验**：Muxy 的 `Outbox` 采用严格单帧在途（`credit: bool`），在本地极省内存，但在 `80 ms` WAN RTT 链路上理论帧率上限会被锁死在 `12.5 FPS`，Lyrel Next 须升级为带版本基线的自适应窗口流控。
- **[Herdr 2](https://herdr.dev/)（[herdr-core](https://github.com/herdrdev/herdr-core) + [herdr-app](https://github.com/herdrdev/herdr-app) 的跨代重生）**：`herdr-core`（`5.7 万行`）由独立 Holder 池持有 PTY（升级时旧构建进入 `DRAIN`），一份 `methods!` 宏单表生成 OpenRPC 与 CLI；`herdr-app` 将全部界面拆成声明式 `layouts/*.json` 与面板组件。**二审源码核验关键缺陷**：在 `herdr-core/src/runtime/holders.rs:230-235` 中，收养逻辑仅凭 `let exact = saved.is_some()` 即标记 `exact`，并用 `saved_offset.saturating_sub(raw_offset)` 计算回放起点——若计划交接期间高频输出冲过 Holder 的 `1 MiB` 尾部（`raw_offset > saved_offset`），饱和减法归零会导致中间 `[saved_offset, raw_offset)` 字节静默丢失、跨边界 UTF-8 破损为 `U+FFFD`，却依然谎报 `screen = "exact"`。Lyrel Next 必须以数学不变量根除此漏洞。
- **[Tern](https://docs.stencil.so/tern/)（[stencil-hq/tern-sdk](https://github.com/stencil-hq/tern-sdk)，带内原生 UI 表面协议与双半区 Luau）**：通过带内 APC 协议 `TSP v1`（[Handshake](https://www.google.com/search?q=https%3A%2F%2Fdocs.stencil.so%2Ftern%2Fprotocol%2Fhandshake.html) · [Documents](https://www.google.com/search?q=https%3A%2F%2Fdocs.stencil.so%2Ftern%2Fprotocol%2Fdocuments.html) · [Operations](https://www.google.com/search?q=https%3A%2F%2Fdocs.stencil.so%2Ftern%2Fprotocol%2Foperations.html) · [Transport](https://www.google.com/search?q=https%3A%2F%2Fdocs.stencil.so%2Ftern%2Fprotocol%2Ftransport.html)）发送语义组件增量帧；插件采用 Host Half（`host.luau`）与 Window Half（`window.luau`）双半区隔离。**二审互操作细节核验**：公开 `TSP v1` 中可绘制节点类型由 `hello` 回复的 **`kinds`** 列表协商（`features` 仅协商行为特性）；`ev: ack` 确认的是**可见窗口已实际完成绘制**的帧序号（全部窗口分离时必须暂停 `ack`）；Windows 下因 `ConPTY` 输入解析器会吞掉 `APC`，终端发往程序的反向消息必须改走 **`ESC ] 877;tsp;... ESC \`** 并转义 C1 控制码点 `U+0080..U+009F`。

### 2. 开源许可证与净室实现红线（License Firewall）

- **严格净室隔离 `Diri`（`AGPL-3.0-only`）**：Lyrel 采用 `Apache-2.0` 许可证，与 `AGPL-3.0-only` 不兼容。**严禁复制、改写或衍生移植 Diri 的任何源码、位域排布或测试用例**；紧凑 `8-byte Cell`、分块冷历史加密换出与跨平台 Holder 均基于公开行为规格与 Lyrel 自有基准净室实现。
- **合规复用边界**：`herdr-core`、`herdr-app`、`muxy` 均为 `Apache-2.0`，上游 `tern-sdk` 为 `MIT`；任何获批外部源码片段均须锁定具体提交哈希、许可证与 `THIRD-PARTY-NOTICES`。

## 二、 Lyrel 源码现状诊断与仓内真实引擎补充实验

基于 `lyrel` 基线（`90564c6` / `v0.5.6`，`1,208` 个 `.rs` 文件，`830,234 LOC` = 生产 `379,834 LOC` + 测试 `450,400 LOC`；`rio-vt = 0.5.32`）的静态审计与三组真实进程/网格实测：

1. **完整保留并升格的核心护城河**：原生 GPUI 多模态引擎群（`lyrel-markdown-editor`、`lyrel-document` PDF/EPUB/SQLite/Draw.io、`lyrel-content-diff` Tree-sitter AST Diff、`lyrel-workbench-editor` 代码与 LSP，共 `95,175 LOC` 生产代码）、纯 Rust `russh` 密钥内存不落地体系、`\x1b_25a1` 矢量字形与 Kitty/iTerm2/Sixel 图形栈、60 秒活进程 `Undo Close`、两阶段安全休眠与预测性缩放（`resize_reconcile.rs`）。
2. **必须通过跨代重构根除的四项结构性债务**：双端重复 `rio-vt` + `ReplayRing` 原始字节回放；仅支持 Unix `execve` 且崩溃即死全家的 `handoff.rs`；分屏叶子锁死终端导致桌面壳膨胀至 `149,610 LOC`（如 `diff_overlay.rs` `8,850 LOC`）；封闭枚举 `CONTROL_VERSION = 32` 与非单流管道局限。桌面 4 包（`lyrel` 根包、`lyrel-terminal`、`lyrel-workbench-editor`、`lyrel-updater`）真正的 `lyrel-core` 生产调用点合计仅 **`133` 处**（已剔除测试与 `lyrel-protocol` 重导出），以 CI 生产依赖图（升级 `workspace-graph.cjs`）做各平台硬门禁即可干净切断。

### 1. 实验一（订正与深化）：真实 `lyrel-server` + `rio-vt v0.5.32` 视口附着与 `64 KiB` / `256 KiB` 历史分页实测

在 `120×40` 网格下输入确定性编号构建日志 `ROW-0001..ROW-6000` 叠加底部 3 行 `20 Hz` 状态栏原地重绘（`ESC 7` + `ESC[38..40;1H` + `ESC[2K` + `ESC 8`），并直接核查真实 GUI 客户端 `lyrel-terminal/src/remote/reader.rs:156,967-1022` 与服务端 `replay.rs:506,610`：

| 工况场景（`120×40`，`6,000` 行构建日志 + `20 Hz` 3 行状态栏重绘） | 历史区存活编号行 | 可见屏编号行 (`0..36`) | 首屏正确行数 | 实测数据与二审口径订正说明 |
| :--- | ---: | ---: | ---: | :--- |
| **1. 持续已连接窗口（90s 真值基准）** | `5,961` 行 | `37` 行 (`ROW-5962..5998`) | `40 / 40` 行 | 底部 3 行被状态栏原地覆盖，完整终端共保有 `5,998 / 6,000` 行编号输出。 |
| **2. 现行 `ViewportCheckpoint (32 KiB)` 首屏 + 后台历史拉取** | 首屏 `0` 行 | 首屏 **`0` 行** | **`3 / 40` 行（`37` 行空白）** | **口径订正与更严峻真相**：服务端单页上限为 `256 KiB`（`replay.rs:610`），此前自定义客户端按 `256 KiB` 请求需 `4` 页越过 `780.95 KiB` 状态栏重绘区（全量 `5` 页）；而**真实生产 GUI（`reader.rs:156`）每页仅请求 `64 KiB`**（在 `917.60 KiB` 实测轨迹下需 **`14` 页**，在 `1,218.86 KiB` 轨迹下需 **`19` 页**，满 `8 MiB` 环时高达 **`128` 页**）。更致命的是，`reader.rs:980-990` 因原始 VT 字节无法逆序解析，**必须攒齐全部历史页（`!need_more`）后才一次性调用 `rebuild_with_history`**——在 `80 ms` 跨国 SSH 满环场景下，新窗口前 `37` 行将持续空白长达 **`~10.2 秒`**！ |
| **3. 静默 30s 触发 `reclaim_idle`（留盘成功且输出游标未变时提交）或崩溃读 `256 KiB` 快照** | **`0` 行** | **`0` 行** | **`4 / 40` 行（`36` 行空白）** | 内存环被裁至尾部 `256 KiB` 后，早期滚屏与停留在屏幕第 `0..36` 行的构建输出均被状态栏重绘字节永久挤出。 |
| **4. 持续 20 分钟活跃重绘下的 `8 MiB` 内存环** | **`0` 行** | **`0` 行** | **`3 / 40` 行（`37` 行空白）** | 即便从不休眠，`10.59 MiB` 原地重绘也会将 `8 MiB` `ReplayRing` 彻底冲空。 |
| **5. 目标方案：服务端唯一权威网格快照（首期直接复用 `rio-vt`）** | **`5,961` 行** | **`37` 行 (`ROW-5962..5998`)** | **`40 / 40` 行** | 服务端编码首屏脏行帧仅约 `3.1 KiB`（帧构造耗时 `~18 µs`，端到端 TTFI 另计单次传输 RTT + GPUI 栅格化），重连首帧即 `40 / 40` 行精确一致，彻底消灭后台全量字节重放。 |

### 2. 实验二（新增）：Holder 计划交接溢出、跨边界 UTF-8 与查询单次应答实测

构造包含前置 `DA1` 查询（`ESC [ c`）、恰在快照切点 `next_needed = 3,025` 处被截断的三字节中文字符（`"中"` 首字节 `0xE4` 在快照前，后两字节 `0xB8 0xAD` 在交接增量中）、交接窗口 `1.13 MiB` 突发输出（冲过 `1 MiB` 固定环）以及交接期内新发 `DA1` 查询的确定性流（总长 `head = 1,191,091 B`），对比实测：
- **Herdr 2 参考实现（`holders.rs:230-235`）**：因仅凭 `saved.is_some()` 判定 `exact = true` 且 `3025u64.saturating_sub(142515) == 0`，**静默丢失 `139,490 B`（`136.2 KiB`）输出**，重置解析器导致跨切点中文损坏产生 `U+FFFD` 替换符，却仍错误上报 `exact = true`。
- **Lyrel Next v3 契约**：计划交接启用有界 `handover_spill` 钉住 `[next_needed, head)` 并回退/携带未完结 UTF-8/APC 解析前缀，实测 **`lost_bytes = 0`、无 `U+FFFD`、旧 `DA1` 仅应答 `1` 次、交接期新 `DA1` 由新 Runtime 应答 `1` 次、可见屏与连续运行真值 `40/40` 完全一致**；当强制注入越过预算崩溃使 `next_needed (3,025) < first_kept (142,515)` 时，自动证伪 `Exact` 并精确报告 `Inexact { gap: 3025..142515 }` 且抑制全部重放应答。

### 3. 实验三（新增）：`80 ms` WAN / `50 Mbps` 单管道多路复用流控与分片调度仿真

在同一条 `stdio` 管道上并发运行 `40 Hz` 按键回显（`Ch 0`）、`60 Hz` 终端脏行重绘（`Ch 1`，每帧 `1.2 KiB`）与 `4 MiB` 大文件/远端 Diff 传输（`Ch 2`）：
- **未分片 `256 KiB` 批量帧 + 单帧在途（`credits = 1`）**：队头阻塞导致按键回显 `p95` 额外激增 **`+35.40 ms`**（总 `115.40 ms`），且终端画面帧率被锁死在 **`12.5 FPS`**。
- **`16 KiB` 批量分片量子 + 单帧在途（类 Muxy）**：回显排队延迟降至 **`+2.56 ms`**（`p95 = 82.56 ms`），但跨洋画面依然卡在 **`12.5 FPS`**。
- **Lyrel Next v3（`16 KiB` 批量量子 + WDRR + RTT 自适应 `4-Credit` 基线增量帧）**：按键回显排队延迟仅 **`+2.32 ms`**（`p95 = 82.32 ms`），同时终端渲染帧率跃升至 **`50.0 FPS`**，内存队列全程受控。

## 三、 Lyrel Next 六大激进重构支柱设计（二审加固版）

### 支柱一：全平台统一三层保活拓扑与数据可证的精确接管（取代 `handoff.rs`）

将 macOS、Linux、Windows 与托管远程主机统一至 **`客户端 ↔ lyrel-runtime ↔ lyrel-holder`** 三层故障隔离模型：

```mermaid
flowchart LR
    APP["lyrel-app / lyrel-cli"] <-->|"11B 多通道帧流 (UDS / russh stdio / QUIC)"| RT["lyrel-runtime"]
    APP -->|"本机文件读写直通快路"| LOCALFS["Host::Local (进程内)"]
    RT <-->|"代次围栏 (writer_epoch) + AF_UNIX"| H1["lyrel-holder（每个 PTY/ConPTY 一个进程）"]
    RT <-->|"独立工作线程"| LUA["Host Luau VM (Block / Lens)"]
    RT <-->|"页索引交接 + 加密页文件"| SWAP["冷历史跨平台换出"]
```

1. **`lyrel-holder` 的 PTY 所有权与写入代次围栏（`writer_epoch`）**
   - 每个活跃的本机或托管终端实例由一个独立 Holder 进程持有其 PTY/ConPTY。多个窗口附着同一终端时共用这个 Holder。单个 Holder 退出时，Runtime 向附着窗口报告该终端可核实的进程与连接状态，其他终端继续接受输入。Holder 进程数随活跃终端实例数增长。VT 解析与业务模块归 Runtime 所有。
   - Windows 加载随包锁定的 `conpty.dll` 和 `OpenConsole.exe`，绑定可脱离的 Job Object，分别记录并上报受限外层 Job 环境、Holder 退出与操作系统重启。
   - **唯一写入者围栏**。每个 Holder 在实际转移写权时原子递增并签发该终端的 `writer_epoch: u64`。旧 Runtime 迟到的输入、尺寸变更、信号或查询回复均按过期代次拒绝。发送中途发生崩溃且结果未决时，向调用方返回 `OutcomeUnknown`。
2. **三偏移数学不变量与资源完整性证明（超越 Herdr 的 `Exact` 契约）**：
   - Holder 对同一终端实例代次维护单调字节偏移 `first_kept`（仍可读的首字节）与 `head`（下一个输出字节的偏移）。`next_needed` 是从检查点恢复后需要续读的首字节。M1 从初始状态重放事件前缀，能还原尚未结束的解析状态。M2 的完整逻辑状态检查点取在安全切点，`[0, next_needed)` 中的 UTF-8 字符和控制序列均已结束。在实验二已读到 `3,025` 的时刻发起交接，新 Runtime 从首字节 `0xE4` 之前的完整逻辑状态续读，整个「中」字由同一个解析器处理。未闭合的 CSI、OSC 或 APC 同理。[M1 检查点格式](../../crates/lyrel-wire/src/holder.rs)
   - M2 遇到未终结的长 DCS、Sixel、OSC 或 APC 时沿用上一个完整切点。准备期间为连续字节、尺寸记录及已接收的资源数据计费。额度或期限先到就报告阻塞原因、中止准备，由旧 Runtime 继续解析。验收覆盖序列跨过准备额度后仍能正常结束，以及结束后重试交接成功。截取几个前缀字节不足以恢复流式图像解码器状态。
   - Holder 逐次记录实际生效的尺寸变更及其相对输出的顺序。同一字节偏移可能有多次尺寸变更，检查点同时标明已应用到哪一次。接管时，新 Runtime 将后续尺寸变更按原序作用于恢复中的 VT。
   - **计划交接的准备范围**。同一源 Runtime 管理的全部本机或托管终端共同准备一次切换，其他主机独立升级，裸 SSH 连接按下述规则排空。`PREPARE_HANDOVER` 期间，各 Holder 在有界交接缓冲（如 `16 MiB` `handover_spill`）中钉住自 `next_needed` 起的连续输出与尺寸记录，旧 Runtime 保有写权。提交切换决定前，任一终端的必需检查点写入失败或交接额度耗尽，整次准备中止，所有参与终端解除本次钉住并由旧 Runtime 继续服务。
   - **切换决定与中断恢复**。新 Runtime 追平并复核全部参与终端就绪后，先记录能在协调进程退出后读回的同一份切换决定，再逐个 Holder 执行 `CLAIM`。决定标明参与的终端实例和目标 Runtime 代次，终端内容按各自的检查点策略保管。若协调进程在部分认领成功后退出，恢复时核对各 Holder 的实际归属，沿已提交的决定完成剩余认领。已完成认领的终端沿用其 `writer_epoch`。全部写权到位后才报告本次切换完成，画面精度仍逐终端判定。
   - **关闭磁盘历史时的检查点**。从 M1 起，`disk_history = false` 时由 Runtime 生成完整终端检查点，交给 Holder 按原样保管。每个终端保留最近一份完整提交的检查点，与交接缓冲一起受内存额度约束。检查点、交接缓冲和随附的终端内容均只使用内存。仅 Runtime 退出时，继任者可从存活的 Holder 取回检查点，按下述条件判定 `Exact`。Holder 也退出时，这份内存状态随之释放。
   - **`Exact` 判定与查询应答**。唯有同时满足 `first_kept <= next_needed <= head`、检查点之后的尺寸记录完整、权威网格与 `TSP` 表面/样式/Blob 资源可读、同代图像与冷历史换出密钥已移交时，才标记 `screen = "exact"`。恢复时从 `next_needed` 续读，Runtime 识别查询，Holder 按终端实例代次和查询结束偏移记录回复的 PTY 写入结果。该标识跨 `writer_epoch` 有效。若写入成功后确认丢失，继任 Runtime 重试取得原结果，子进程只收到一份回复。部分写入且结果未决时返回 `OutcomeUnknown` 并抑制自动重发。
   - **`Inexact` 与重放期间的副作用**。输出截断至 `next_needed < first_kept` 时，报告缺失字节区间 `[next_needed, first_kept)`。尺寸记录或必需资源缺失时，报告相应缺失项。分别上报进程存活状态、画面精度（`inexact`）与历史保留范围。历史尾部重放只恢复视觉状态，全程抑制终端查询应答（`DA1`/`OSC`/`XTGETTCAP`）、`TSP` 事件、插件动作与 Agent 投递。
   - **运行中令牌移交**：通过受保护的本机/同宿主交接信封移交存活窗格的 `LYREL_RESUME_TOKEN` / `OSC7577_TOKEN` 校验材料，确保升级前已启动的子进程在升级后发出的新报告继续通过验签。
3. **托管远端与零安装裸 SSH 的保活边界**。托管远端运行 `lyrel-runtime + lyrel-holder`，计划升级时由新 Runtime 接管 Holder，旧 Runtime 退出，原终端进程继续运行。零安装裸 SSH（`core.ssh_terminal`）的 `russh` 连接由发起它的本机 Runtime 持有。计划升级时，该 Runtime 进入 `DRAIN`，仅服务存量连接。新 Runtime 接收新连接，通过本机通道访问存量连接。排空的 Runtime 在最后一条连接结束后退出。持有连接的 Runtime 被强杀时，报告对应裸 SSH 连接已终止。
   - 同一 Next 实例最多保留一个为裸 SSH 排空的旧 Runtime。如果本次升级会产生第二个排空中的 Runtime，在切换前列出阻塞升级的裸 SSH 终端，继续由当前版本服务。待其中一代的连接排空后即可重试升级。

### 支柱二：三缝独立版本化、公平分片调度与自适应流控线协议（`lyrel-wire`）

1. **三道协议缝独立版本化与客户端物理隔离**：
   - `lyrel-wire` 仅暴露帧信封、方法表与版本化纯数据类型（零异步运行时、零平台代码，`OSC` 最终执行授权归属 `lyrel-runtime`）；严格独立版本化三条演进边界：**① `Client ↔ Runtime` 公开线协议**、**② `Runtime ↔ 存量 Holder` 接管协议**、**③ 支持相邻版本 `N+1 → N` 回滚的持久化工作区/检查点格式**。
   - **相邻版本分两版启用必需字段**。若新增字段影响精确恢复，`N+1` 先发布其读取能力，继续写 `N` 能精确恢复的格式，`N+2` 才启用新写法。回滚验收使用两个相邻版本的真实 Next 二进制，由旧版读新版刚写出的检查点、接管存活终端，并与连续运行的终端逐格比对。
   - 清除桌面端 `133` 处 `lyrel-core` 生产依赖，本机编辑器文件读写与 `notify` 监视保留进程内 `Host::Local` 零 IPC 快路。
2. **11 字节单流多路复用、批量分片量子与 RTT 自适应帧信用**：
   - 采用 `[length: u32 LE][version: u16 LE][channel: u32 LE][kind: u8]` 11 字节帧头，一条二进制管道即可穿透本机 `AF_UNIX`（Unix 与 Win11 SID-DACL）、`russh` 一次启动的远端 `--stdio`、`--via "wsl.exe ..."` 与容器管道；在 QUIC 传输下直接将逻辑通道映射至独立底层 QUIC 流以彻底消除队头阻塞。
   - **单流防饥饿分片调度**：在单一 `stdio` / TCP 流上，所有大体积通道（文件读写、Git 补丁、远端 LSP、流式图像）强制按 **`16 KiB` 最大帧量子（Bulk Quantum）** 切片并限制在途字节上限，采用加权赤字轮询（WDRR）确保 `Channel 0`（控制与回显）和 `Channel 1..N`（画面帧）毫秒级抢占插队。
   - **带 `base_rev` 的自适应画面信用窗口**：每份增量 `StyleRun` 帧携带 `base_rev -> rev` 画面版本号与稳定的逻辑行锚点（客户端若因丢基线失步则自动请求全量快照）；本地连接使用 `1` 帧信用（`16 ms` 合并预算），高 RTT 远程连接自动扩展为 `2..4` 帧在途窗口以突破 `12.5 FPS` 瓶颈；慢观察者仅合并视觉帧，而**进程退出、输入确认与授权变更事件严格按序可靠交付**。
   - **几何控制权绑定与同机图像认证**：`resize_epoch` 同时绑定当前控制端身份与网格几何，像素鼠标事件（`?1016`）严格按对应 `resize_epoch` 的几何解释；同机共享内存图像（Unix `shm_open` / Win 命名文件映射）须先通过已认证的本机实例凭据握手（严格区分真实同机映射与 SSH 端口/套接字转发），并绑定资源代次、ACK 释放时机与断线流式重取回退。
3. **带幂等结果查询的自描述方法表**：
   - `methods!` 单表宏声明每个方法的所需能力、权限级别、请求 `request_id` 与幂等重试语义；未知只读字段安全跳过，**未知的必需写约束显式拒绝**（绝不静默忽略安全条件）。
   - 对 `spawn`、`send --submit`、`layout.apply` 等状态变更请求支持携带客户端生成的 `op_id` 去重键，断线重连后可查询明确结果（`Applied` / `Rejected` / 超出保留窗口或崩溃未决时返回 `Unknown`），且 CBOR、JSON、CLI 与 MCP 全入口共享同一套结构化错误码与授权模型。

### 支柱三：服务端唯一权威 VT（首期 `rio-vt` 立柱 → 净室紧凑网格平滑换芯）

客户端与检查点使用逻辑行、`StyleRun` 和稳定锚点。M2 通过 v2 公开协议补齐这些语义，内部单元格位域、页级索引和压缩算法均留在 `lyrel-vt` 中。

1. **三种明确分离的输出契约（平滑退役 GUI 字节回放）**：
   - **实时画面与快照**：输出带 `rev` 版本、稳定逻辑行锚点与 `resize_epoch` 的 `StyleRun` 脏行帧及全量快照。
   - **有界历史分页查询**：客户端按逻辑行锚点分页拉取与搜索历史，响应明确标注最早可用行锚点与 `history_truncated` 淘汰区间。
   - **命令级实时原始字节订阅与 `capture` 迁移契约**：为 `lyrel run`、`lyrel exec --raw` 与命令透镜提供**自命令启动起的有界原始字节流订阅**（保留写入后擦除等转义细节）；将 `lyrel capture`（及 `capture --ansi`）正式定义为**服务端当前权威网格与保留历史的纯文本 / 合成 ANSI 表示**，在迁移说明中明确记录默认语义从“原始回放环抓取”向“权威画面导出”的演进并提供录制开关。
2. **净室紧凑 `8-byte Cell` 网格与跨平台隐私一致的冷历史换出**：
   - 在首期用现有 `rio-vt v0.5.32` 跑通完整权威链路后，于 `lyrel-vt` 内部切换净室 `8-byte Cell` + 页级样式/超链接/字素簇表 + 自适应行块压缩，并以**与 `rio-vt` 同输入逐格比对（覆盖宽字符、组合字素、软换行重排、主备屏、图形锚点与光标）**作为上线硬门禁。
   - **计划交接可读、配额确定且尊重隐私策略的冷历史**：空闲 60 秒密封页经 `AES-256-GCM` 写入专属交换文件；计划升级时通过受保护交接信封移交临时密钥与页索引（或转存承诺保留页），使升级后冷历史 100% 继续可读；清扫旧交换文件时按 `instance_id` 代次避开仍在 `DRAIN` 的实例；当内存与磁盘配额均触顶淘汰唯一副本时精确置位 `history_truncated`；**当用户关闭磁盘历史（`disk_history = false`）时，文字滚屏、图像缓存与 `TSP` 表面快照统一遵守纯内存不落盘策略**。

### 支柱四：万物皆 `Block`（并行落地）+ 严格对齐 `TSP v1` 互操作 + 命令透镜

1. **统一 `Block` 身份、文档归属与多窗口无冲突布局修订**：
   - `BlockId` 标识工作区内容节点，底层文档由 **`(HostId, DocumentKey)`** 唯一确定，每个窗口独立持有本地视图状态（焦点、选区、折叠、滚动位置）；未识别的新增块类型装入 `UnknownBlock { kind, raw_payload }` 保真容器。
   - **文档草稿**。同一客户端实例的窗口共享同一 `(HostId, DocumentKey)` 的未保存修改，各视图保留独立的焦点、选区、折叠与滚动位置。关闭最后一个代码分屏后，仍可从「已打开文件」找到该草稿，保存至原 Host、另存或放弃。
   - **条件保存**。同一 Host 的协作客户端实例通过同一个写入端核对基线版本并提交。两份草稿从同一文件版本并发保存时，先提交的一方成功，另一方收到版本冲突并保留修改。后端无法验证版本时，普通保存停止写入并保留草稿。远端提示「无法验证远端版本」，由用户选择另存或显式覆盖。
   - **按布局修订提交操作**。为避免 `machine_mirror.rs` 中整树拉取与本地修改交错的竞态，每个工作区维护一个 `layout_rev`。窗口提交 `SplitBlock`、`MoveBlock`、`CloseBlockLeaf` 等原子操作。服务端先按 `op_id` 查回同一请求的原结果，再对新请求校验 `expected_layout_rev`。修订相符时，将布局变更、新修订与操作回执作为一次持久化提交，成功后再广播增量并向发起窗口确认。修订过期时返回冲突和当前修订，窗口刷新后由用户决定是否重做。若甲在乙看到变更后、收到自己的回包前断线，即使随后回滚到上一版，甲在回执保留期内重试也能取得首次结果及当时的修订号。
   - **核心定稿验收场景**：窗口甲查看远端主机已暂存的 AST Diff（`core.diff`，承接 `diff_overlay.rs:5814` 的远端索引隔离能力），窗口乙同时编辑同一远端路径且持有未保存草稿（`core.code`，承接 `saving.rs:54` 的 `SaveIdentity { host, path, epoch }`）；当甲移动或关闭其分屏叶子时，乙的编辑会话、草稿与远端保存目标毫发无损，随后正式删除 `8,850 LOC` 的全屏模态 `diff_overlay.rs`。流内或分屏 AST Diff 审批按钮点击时强绑定 `(HostId, base_oid, patch_sha256)`，底层文件一旦变更即拒绝陈旧补丁并要求重新审阅。
2. **100% 对齐公开 `TSP v1` 规范的三项核心契约**：
   - **`hello.kinds` 节点协商**：将 Lyrel 扩展的 `lyrel.ast_diff` 与 `lyrel.markdown` 放入 `hello` 回复的 **`kinds`** 数组声明（`features` 仅声明 `blobs`、`settle`、`adopt`、`dock`、`flow`、`font` 等行为特性）；生产者遇不支持的 `kind` 自动回退标准节点或 `rows`，未收到 `tsp;r` 先收到 `DA1` 时回退自身 ANSI 渲染。
   - **基于真实可见绘制的 `ack` 流控与单控制端交互**：严格区分 `StyleRun` 线传输确认与 `TSP` 表面 `ev: ack`——`TSP` `ack` 仅在至少一个附着窗口**实际绘制完对应帧**后按可见主确认源去重回传；当**所有窗口分离（Detached）时立即暂停发送 `ack`**，让生产者自然合并待发 `ops`（`listen: false` 表面永不发 `ack` 或事件）；只读观察窗口可参与可见性推进，但**唯有持有控制权的窗口才能向程序提交按钮点击/表单等交互事件**。
   - **Windows `ConPTY` `OSC 877` 反向封装与多级资源上限**：在 Windows 上，程序 → 终端保持 `APC`（依托随包 `conpty.dll` + `OpenConsole.exe` 原样透传），终端 → 程序的回复与事件统一封装为 **`ESC ] 877;tsp;<verb>;<body> ESC \`** 并将 `U+0080..U+009F` 转义为 `\u0080..\u009f`（与 `tern-sdk/rust/src/input.rs` 字节级对齐）。除单窗格 `64 MiB` 已结算文档保留预算外，对**未结算活跃节点数（`200,000`）、单条分块重组暂存区（`24 MiB` / `1 s` 超时）、单屏 Blob（`256 MiB`）与全局 Runtime 表面总内存**施加硬上限；重建表面与历史回放仅恢复纯视觉展示，任何文件读写或补丁应用均须当前用户显式点击触发。
3. **声明式命令透镜（Command Lenses）**：由 `lyrel-runtime` 结合清单、真实简单命令行与主备屏状态判定（管道、复杂复合命令、缺失命令文本或进入备用屏/交互模式时一律原样显示终端输出），并支持一键切回原始终端视图。

### 支柱五：声明式窗口壳（`layouts/*.json`）+ 双半区沙箱 Luau + 预加载逃生舱

1. **声明式窗口骨架与双半区权限模型**：顶层窗口由 `~/.config/lyrel/layouts/*.json` 动态拼装；插件由 `lyrel-runtime` 侧 `host.luau`（独立工作线程，产生可跨端重建的自定义 `Block` 与透镜状态）与窗口侧 `window.luau`（仅处理本地格式化与路由，严禁同步阻塞 I/O，耗时操作走可取消异步任务并在插件重载/卸载时自动撤销未决任务）组成。
2. **帧级总预算与双层安全逃生舱（`--safe-mode` + 热键）**：
   - `--!strict` 仅负责静态类型检查，宿主能力授权（可访问的 `HostId`、路径范围、网络、子进程与目标 `BlockId`）由 `plugin.toml` 声明并经 Runtime 安全策略强制执行；除单插件时间与内存上限外，对**同一 UI 帧内全部 `window.luau` 回调总耗时及同一 Runtime 内全部 `host.luau` 总内存**施加全局硬配额。
   - **前置命令行逃生入口**：针对窗口 UI 线程一旦死锁连快捷键也无法响应的极端场景，提供在**加载任何自定义布局与插件之前**即生效的 **`lyrel-app --safe-mode`** 启动参数（状态写入独立的恢复状态文件，绝不覆写用户的手写配置），同时保留窗口存活时的不可重绑定热键 **`Ctrl+Alt+Shift+Esc`**，配合 `~/.config/lyrel/runtime-api/` 只读生成文档与 `check` / `shot` 构建闭环。

### 支柱六：收件箱优先的多 Agent 编排运行时（双栈 `OSC 7577` + 原子订阅等待 + MCP）

1. **原子状态游标订阅与双栈 `OSC 7577` 防重跑**：
   - `lyrel wait` 采用**单次调用原子获取“当前状态快照 + 后续事件流游标”**的设计，杜绝极短命子任务在订阅间隙退出导致的漏检；状态报告携带**任务代次、信号来源（`osc7501` / `osc133` / `hook`）与新鲜度（断连时显式返回 `unknown`）**，并将 `process_exited`、`turn_completed`、`block_closed`、`terminal_hibernated` 区分为独立生命周期事件。
   - **先验签再归一化 + 存活进程跳过恢复**：对 Lyrel JSON（`HMAC-SHA256`）与 Rex `v0.6` 冒号键值对（`SHA-256(body:token)`，含 `clear`、必需键与每所有者单调时间戳校验）先分别对原始报文完成密码学验签，再归一化进入 `authorize_accept → authorize_store → authorize_execute` 管线；**当 `lyrel-holder` 已成功收养存活原进程时，强制跳过 `OSC 7577` 恢复命令执行**，严防拉起第二份重复 Agent 任务。
2. **默认投递 Runtime 收件箱，严控普通 PTY 直接注入**：
   - 鉴于普通交互式 PTY 程序在未收到回车时也可能因单个按键或多行文本立即执行危险动作，**Agent 结构化报告 `<lyrel from="...">` 默认投递至 `lyrel-runtime` 管理的每个目标块专属收件箱（Inbox）**，接收方通过消息 ID、`lyrel wait` 或 MCP 主动领取；发件人身份由经过认证的调用连接填充（`$LYREL_BLOCK_ID` 仅作寻址，不可伪造来源）。
   - 仅当目标显式协商支持草稿输入（如声明 `TSP` `features: ["send"]` 且目标输入框处于 `sendable: true` 状态，或原生可编辑 `Block` 草稿区），或经当前持有控制权的用户/策略显式授予当次 PTY 写入权限（`--inject-pty` / `--submit` 配合 `draft_wait` 静默保护）时，才向目标输入区写入。MCP 复用同一套细粒度授权（状态只读、投递收件箱、修改工作区、注入终端输入四权分立）。

## 四、 四层 Crate 架构与双轨并行换代路线图

```mermaid
flowchart TD
    A["基石契约 (lyrel-wire): 会话/Block 身份、事件游标、控制权与三缝版本化"] --> B["主干 M1a: 三端 lyrel-holder + writer_epoch 围栏与交接缓冲"]
    A --> C["主干 M1b: 基于现有 rio-vt 的服务端唯一权威网格、StyleRun 与薄客户端"]
    B --> D["里程碑 1 门禁: 计划升级 Exact、越界崩溃 Inexact 与 N+1→N 回滚实证 (退役 handoff.rs 与字节回放)"]
    C --> D
    D --> E["里程碑 2 (内核换芯): 净室 8-byte Cell、自适应压缩页、跨平台加密换出与同机认证图像 (逐格等价门禁)"]
    A --> F["并行轨 B1: 通用 BlockId、(HostId, DocKey) 文档归属与按修订号原子布局操作"]
    F --> G["并行轨 B2: 远端 Staged Diff 与脏缓冲代码编辑器分屏同框 (退役 diff_overlay.rs)"]
    C --> H["里程碑 3a: 公开 TSP v1 互操作 (hello.kinds / 可见 ack / Win OSC 877) 与命令透镜"]
    F --> I["里程碑 3b: 声明式 layouts/*.json、--safe-mode 与双半区沙箱 Luau"]
    A --> J["并行轨 C: 原子游标 lyrel wait、默认 Agent 收件箱、双栈 OSC 7577 与分权 MCP"]
    G --> K["里程碑 4 (完全体汇合): 流内交互式 AST Diff 审批卡、可编程多模态工作台与多机无缝漫游"]
    H --> K
    I --> K
    J --> K
```

### 四层目标 Crate 职责边界（编译期 `allowed-dependencies` 硬约束）

| 层级 | 目标 Crate | 核心职责与解耦约束 |
| :--- | :--- | :--- |
| **L0 纯协议与类型层** | `lyrel-wire` | 11 字节多通道分帧、单表 `methods!` 描述符、`StyleRun` 与 `TSP v1` 消息模型、带 `op_id`/`expected_rev` 的布局操作、`UnknownBlock` 容器。**零运行时、零平台 I/O、不包含执行态策略** |
| **L1 保活与权威内核** | `lyrel-holder` · `lyrel-vt` · `lyrel-runtime` | `lyrel-holder` 三端 PTY/ConPTY 保活与 `writer_epoch` 围栏；`lyrel-vt` 纯终端权威网格（M1 封装 `rio-vt`，M2 净室 `8-byte Cell` + 冷历史换出，与插件解耦）；`lyrel-runtime` 会话与 `TSP` 表面协调、`OSC` 授权管线、`russh` 托管/裸连、Host Luau、Agent 收件箱与 MCP |
| **L2 薄客户端与本机快路** | `lyrel-client` | `16 KiB` 公平分片调度器、RTT 自适应 `base_rev` 帧接收器、同机认证共享内存图像读取器，以及供本机编辑器直通的 `Host::Local`。**各目标平台生产构建物理禁止链接 L1** |
| **L3 多模态块与工作台** | `lyrel-blocks-*` · `lyrel-app` · `lyrel-cli` | 平权封装 `terminal`、`diff`、`code`、`markdown`、`document`、`webview` 六大原生 `Block`；`lyrel-app` 实现前置 `--safe-mode`、`layouts/*.json` 与异步隔离 `window.luau` |

### 从 `v0.5.x` 切入 Next 的平滑过渡与四阶段硬门禁

- **首个 Next 版本与 `v0.5.x` 共存**。两代使用独立本地端点与版本化状态目录，保留 `v0.5.x` 工作区备份以支持回滚。Next 的「存量会话」入口启动配套旧客户端，由它连接原端点，用户可以继续查看输出和输入命令。旧客户端及其运行文件保留至最后一条存量终端会话自然结束。新建终端直接进入 Next 三层架构。`UnknownBlock` 跨版本读写保真承诺自首个 Next 版本生效。
- **里程碑 1（端到端权威立柱 + 并行通用 `Block` 破壁）**：
  - **建议开发顺序**。先在 `lyrel-wire` 定下终端实例身份、控制权和布局操作的共享契约，再并行打通两条可运行路径。内核线先用一个真实前台程序贯通 Holder、Runtime 和薄客户端，再在同一程序上注入交接故障并扩展到各平台。工作台线先让两个窗口通过同一工作区提交布局操作、查回回执，再把远端 Diff 和编辑草稿接入这条路径。
  - **内核线**。以现有 `rio-vt` 建立服务端唯一权威网格与 `StyleRun` 推送，打通 macOS / Linux / Windows / 跨 SSH 托管远端的 Holder。在持续输出、跨切点 `DA1` 查询与 UTF-8 字符的前台任务上，分别注入计划升级、越过 `1 MiB` 尾部的 Runtime 强杀及 `N+1 → N` 回滚。核对原进程存活、旧 `writer_epoch` 的迟到输入被拒。`Exact` 接管时由前台程序计数，旧查询累计只收到一次回复，交接期间的新查询也收到一次。`Inexact` 历史重放期间回复计数保持原值。另在两次尺寸变更之间保持输出静默，核对接管后的光标、软换行与历史行和连续运行一致。达标后退役 `handoff.rs` 与 GUI 字节回放。
  - **Holder 故障隔离验收**。启动甲、乙两个终端，核对它们分别由两个不同的 Holder 进程持有。在第二个窗口也附着甲，核对两个窗口看到同一终端实例及同一 Holder。结束甲的 Holder 后，检查两个窗口对甲报告的状态，并让乙的原前台进程回显一笔新输入。
  - **多终端计划交接验收**。甲准备就绪、乙耗尽交接额度时，检查两个 `writer_epoch` 均保持原值，旧 Runtime 仍可向两个原进程输入。另在两者就绪并提交切换决定后，选在甲已认领、乙尚未认领时结束协调进程。恢复后检查甲沿用已签发的代次、乙完成认领、两个原进程均能交互，且两个 Holder 均拒绝旧代次的迟到写入。
  - **工作台并行线**。以 `BlockId`、`(HostId, DocumentKey)` 与布局修订跑通两窗远端用例。甲关闭远端 Staged Diff 分屏后，乙仍可将同文件的草稿保存至原 Host。甲关闭最后一个共享代码分屏后，乙仍可从「已打开文件」完成保存。再让两窗基于同一版本同时保存，核对一次成功、一次版本冲突，以及冲突方保留的草稿内容。达标后退役 `diff_overlay.rs`。
  - **过渡验收**。从旧版启动一个仍在运行的终端任务，再启动首个 Next。从「存量会话」打开该任务，验证原进程继续输出并接受输入，同时在 Next 端点新建终端。相邻 Next 版本的回滚则以新版已经产生的终端检查点和布局回执为验收输入。
- **里程碑 2（`lyrel-vt` 净室紧凑换芯与网络流控加固）**：上线净室 `8-byte Cell`、行页压缩、可移交密钥的跨平台加密换出（含 `disk_history = false` 全链路隐私一致性）与同机认证共享内存图像；以双核逐格等价测试与受限链路（并发传大文件 + `60 Hz` 重绘 + 慢观察者接入）下的按键回显 `p95` 及队列峰值作为放行门禁。
  - **macOS 验收安排**。重构期间，各里程碑的 macOS 门槛为对应修订的 CI 通过，并记录运行链接。原生交互、跨版本制品、冷历史故障和受限链路实测集中登记，待 M1 至 M4 全部实现后统一在 Mac 上执行。[macOS 验收清单 #597](https://github.com/dlivxpr/lyrel/issues/597#issuecomment-7451778249)
  - **换芯与逐格验收**。`lyrel-vt` 沿用 M1 的 VT 解析器，净室实现网格、行页和页级字素、样式、超链接存储。用 Lyrel 自有的输出和尺寸变更轨迹分别驱动 M1 引擎与新引擎。先逐格核对字素、宽字符占位、样式与链接，再在同一切点分别恢复，继续输入并核对退出备用屏、缩放重排和组合字符续写后的画面、历史、图像锚点、光标及查询回复。双核并行仅用于验证，生产终端只有一个权威引擎。
  - **对照基线**。先修正 M1 网格向客户端的投影，使未写入的普通格显示为单个空格，保留其样式和列宽。宽字符续格仍为空文本，真实输入与内部重排所需的空白状态保持独立。以投影、纯文本和合成 ANSI 导出验收。重排时分别比较显示格、软换行和拼接后的逻辑行文本，M1 随列宽变化的物理行号不参与稳定身份断言。[网格投影](../../crates/lyrel-runtime/src/grid.rs) · [文本导出](../../crates/lyrel-client/src/lib.rs)
  - **相邻版本回滚**。以 M1 为 `N`。`N+1` 具备读取并恢复 M2 逻辑状态、冷页索引及密钥的能力，继续写 `N` 可恢复的格式，只启用两端能履约的能力。`N+2` 开始写完整逻辑状态并启用冷页交接，作为 M2 交付版本。持久格式号单独分配，已有磁盘格式 `2` 仍表示带初始尺寸的事件前缀。三份真实制品分别验证 `N+1 → N` 旧格式与 `N+2 → N+1` 新格式，连同各自存活的 Holder 一起接管。后者新增累计输出超过 `1 MiB`、滚屏已换出、UTF-8 字符中途发起交接的用例，继续核对字符、历史和查询回复。[三版本制品验收](../../scripts/qualify-next-rollbacks.sh) · [现有回滚夹具](../../crates/lyrel-runtime/tests/recovery/rollback.rs)
  - **历史搜索与分页**。v2 显示行携带逻辑行锚点和起始字素偏移，向前翻页使用同一终端代次内排他的 `(anchor, grapheme_offset)`。服务端返回下一游标或结束标志，按行数和编码字节限额分段，每个非末页严格前进。120 列缩到 80 列时，软换行可切开 `error[E0382]`，按原字素区间仍能选中完整文本。用一条跨越 64 个显示行的逻辑行验证翻页期间改宽度、压缩、换出与交接后无跳过或重复。淘汰时返回 `history_truncated` 和最早可读位置。历史响应另带可分页的缺失区间及原因，单页损坏时两侧健康历史仍可读取。
  - **准备期间的历史保留**。按各终端开始准备时的历史保留范围钉住旧页。正常滚动照常执行，给被挤出但仍需交接的旧页单列有界准备额度，重复引用同一页只计一次，连同事件缓冲受全局交接上限约束。接管方能按原锚点读回整个范围才提交，准备额度耗尽则整组中止并解除钉住，旧 Runtime 继续服务。对持续输出的 v2 终端，按有序输出与尺寸记录的明确位置验证追平，随后从钉住的连续尾部续读，取消 M1 对输出静默窗口的依赖。`disk_history = false` 的所有内容和准备额度只使用内存。[终端历史保留范围](../../GLOSSARY.md)
  - **存量 Holder 分流**。通过已认证端点及实例登记选择 Holder 方言，缺少版本字段的旧登记走 `HOLDER_VERSION = 1`，仅发送 v1 已知请求。v1 检查点必须从 `Position::INITIAL` 连续推进，每个输出事件除内容外计 `64 B`，每次缩放计 `64 B`，合计限 `1 MiB`。精确交接还须有效基线覆盖保留尾部的字节和尺寸序号，资源及准备条件齐备。无检查点时基线为 `INITIAL`。条件不足则显示具体阻塞原因并维持旧进程，按已有显式例外策略处理 `Inexact`。[v1 校验](../../crates/lyrel-wire/src/holder.rs) · [准备判定](../../crates/lyrel-runtime/src/group.rs)
  - **Holder v2**。Runtime 负责解释和验证逻辑检查点。Holder 保管有长度上限的不透明内容与恢复凭据，核对终端代次、写权、完整提交以及显式 `pin_from: Position` 的字节和尺寸序号，钉住之后的有序事件。旧 Holder 上的长任务继续接受输入。只有支持冷页保管的 Holder 确认对应页索引及恢复材料后，Runtime 才可释放最后一份内存页。相邻版本测试覆盖持久格式、Holder 方言和旧客户端端点的实际组合。
  - **冷页写入与恢复**。每个新写入者在 Holder 围栏下取得新的写入密钥代次，即使恢复流程沿用同一 `writer_epoch` 也须保证写入密钥与 nonce 组合唯一。同一写入密钥下单调分配 nonce，已分配值不回收，计数耗尽先换钥。旧钥仅供读取已提交页。页认证绑定终端代次、页身份与版本、逻辑范围。完整写入不可变页后，向 Holder 原子提交已认证索引及其对应的恢复材料，确认后再释放原内存页。丢失确认时先查已提交代次。仅在原进程的可恢复状态中明确承诺 Runtime 崩溃恢复，机器断电持久性另计。
  - **冷历史故障验收**。分别在写页后、提交索引后及释放内存页后结束 Runtime。继任者经认证取回最近完整索引和只读旧钥，按原锚点读回已承诺的页，忽略未提交页，后续写入使用新写入代次。另行损坏中间一页，核对其逻辑行范围及损坏原因、两侧历史仍可读、原进程继续接受输入。
  - **公开协议 v2**。通过版本化端点选择 `CLIENT_VERSION = 2`，保留 v1 连接的原方言。v2 为控制、画面和批量传输启用独立逻辑通道，客户端并发接收服务端推送、操作回执与文件片段。`StyleRun` 编为连续 UTF-8 文本并保存逐格边界及宽格续位。保存大文件走有总量及在途字节上限的二进制流，片段最多 `16 KiB`。收全后校验长度、内容摘要和保存基线，成功才提交替换和回执，中断可按 `op_id` 查回结果。v1 文档与帧上限继续生效。托管 SSH 验收在同一条管道上交错发送，不用额外连接绕过排队。[v1 帧信封](../../crates/lyrel-wire/src/frame.rs) · [文档协议](../../crates/lyrel-wire/src/file.rs)
  - **网络与图像验收顺序**。网络线与换芯并行，先用 M1 引擎在真实 Runtime 与客户端之间建立每个附着客户端独立的画面信用。在 `80 ms RTT / 50 Mbps` 链路上并发传输 `4 MiB` 文件并以 `60 Hz` 重绘，让慢观察者停止确认。控制端记录按键到可见回显的绝对 `p95`，相对同设备、同链路空载时的 `p95` 增量须不超过 `10 ms`。前台持续产生不同画面时，控制端每秒须实际绘制至少 `40` 个不同画面版本。文件须完整传输并通过内容校验。每连接和整个 Runtime 的队列字节峰值均须在测试前声明的各自预算内。达标后接入同机认证共享内存图像，用同一慢观察者场景验证图像资源按预算释放。
  - **图像身份与驻留额度**。从已授权附着的终端按 `(ResourceId, resource_gen)` 取同一版本的内容。纯文本重绘不使其失效，同一 ID 替换内容则换代。可证明同机的已认证客户端才接收只读映射，其余走分片流。区分映射接收确认、画面确认和解除映射。对未确认映射按字节、连接、全局预算及租期计账。租期或额度先到即撤销旧映射要约、释放服务端引用并使该客户端图像基线失效，保留可靠订阅。客户端已经持有的视图仍占资源，未确认解除时限制后续映射分配，恢复后只重取最新可读代次。验收用持续读取可靠事件但停止画面确认的观察者，分别覆盖映射前、映射后、客户端退出及断线流式重取。`2 s` 可作为候选租期参与平台实测。
  - **慢观察者断开与续读**。可靠事件游标记录该订阅已连续确认到的事件位置。观察者只停止确认画面时合并视觉帧，并按映射额度与租期回收图像。可靠事件也停止读取、队列达到上限时，仅结束该观察者的订阅。重连从最后确认的游标之后按序补发，超过保留期则报告缺口并返回当前进程状态和权限快照，客户端按 `op_id` 查询未决操作。两种情况下，另一控制窗口均应能输入命令并接收退出事件。
  - **评审证据与验收样本**。Gemini 在 `cbc90fd` 二进制上报告 `4 MiB` 保存样本编码为 `16,777,371 B`，`1,136,017 B` 输出样本交接受阻，`LOG-020` 缩放后由显示行 `19` 移至 `38`，全屏 JSON 样本为 `18.47 KiB`。这些读数限定于各自输入和保留配置。分页模型中，一条 `10,403` 个单列字素的日志以 80 列、每页最多 64 个显示行分三页读完，分页间切换到 120 列仍能还原全文并选中跨行命中。等长页模型中，正常历史已占满 `4 MiB`，独立 `256 KiB` 准备额度可保留四个被挤出的 `64 KiB` 旧页，第五页触发准备中止。实现验收还须计入元数据、索引、事件及资源。[历史分页验收 #609](https://github.com/dlivxpr/lyrel/issues/609) · [整组交接验收 #611](https://github.com/dlivxpr/lyrel/issues/611)
- **里程碑 3（`TSP v1` 全互操作 + 声明式 Luau 壳 + Agent 收件箱编排）**：按 **`M3a → M3c → M3b`** 三段交付并分别设门禁，跑通未经修改的上游 `tern-sdk` 在本机、SSH、Windows `ConPTY`（`OSC 877` + 随包 `conpty.dll`）及非 TSP 终端回退下的完整互操作，交付命令透镜、`layouts/*.json`、`--safe-mode`、双半区沙箱 Luau 与默认收件箱的 `lyrel wait/send` + 双栈 `OSC 7577` + 分权 MCP。[ADR-0009](../adr/0009-next-v3-wire-and-local-workspace-authority.md) · [ADR-0010](../adr/0010-tsp-isolation-and-command-lens-unification.md) · [ADR-0011](../adr/0011-inbox-first-agent-orchestration-and-dual-half-luau.md)
  - **公开协议 v3 与工作区权威**。升级 `push::VERSION = 3`（保留 v2 回滚兼容），新增轻量通道 `SURFACE = 4`（单帧 `≤ 64 KiB`，仅传单步增量 `ops`、可见绘制 `ack` 与交互事件），大表面快照与 Blob 一律走 `BULK = 3` 的 `16 KiB` 二进制分片（同机复用认证文件映射），并引入 `methods!` 单表宏统一运行时、CLI 与 MCP 方法及权限。`BlockId`、工作区布局树、`layout_rev` 与 `op_id` 回执迁入 `lyrel-runtime`，**按工作区归属主机划分布局权威**（本机工作区归本机 `lyrel-runtime`，托管远端工作区归远端主机 `lyrel-runtime`，仅本机混排工作区通过 `(HostId, RemoteTarget)` 引用跨机单块）。扩展 Holder 分块内存页/匿名共享内存移交通道承接超过 `2.25 MiB` 的纯内存表面与收件箱交接，明确 `disk_history = false` 单终端内存交接总配额（如 `72 MiB`）。同步放宽 `.github/scripts/workspace-graph.cjs` 允许 `lyrel-cli` 生产依赖 `lyrel-wire` 与 `lyrel-client`。
  - **M3a（带内流切分驱动 `TSP v1` + 行折叠命令透镜）**。在 `lyrel-runtime` 喂入 `lyrel-vt` 前设置带内流切分器：遇 `ESC _ tsp;... ESC \` 先刷前置字节与精确光标逻辑行锚点，同步查询（`hello`/`blobs`）以 APC 结束偏移先于后续 `DA1` 经 Holder `Request::Reply` 回写；`lyrel-vt` 保持对 TSP 无感知，全部表面树、预算（`64 MiB` 已结算 / `200,000` 活跃节点 / `24 MiB & 1s` 分块重组 / `256 MiB` Blob）与交接由独立 `lyrel-tsp` 承载，替换 `resources.rs` 中无条件 `MissingSurface` 占位。完整支持 `inline`（默认）、`screen`、`flow` 三种表面模式与 `main`/`dock`/`layer` 三区域；`hello.kinds` 实施零信任首批核心白名单，**默认剔除 `web` 与 `media`**（`lyrel.ast_diff` / `lyrel.markdown` 留待 M4 通告）。`ev: ack` 采纳控制端优先、任一可见只读观察窗口兜底去重回传（经控制端 `Request::Input`，Windows 封装 `OSC 877` 并转义 C1 `U+0080..U+009F`），全分离暂停。流切分器补齐 `OSC 133` 与 `OSC 7501` 解析；命令原始字节始终写入 `lyrel-vt` 权威网格，命令透镜在对应逻辑行区间附加折叠投影标记并渲染为内部 `TSP flow` 卡片，支持零拷贝切回原始输出。锁定未修改的上游 `tern-sdk`（MIT）作为集成验收夹具覆盖 Windows/Linux/SSH/分离暂停/非 TSP 回退。
  - **M3c（收件箱优先 Agent 编排 + `lyrel-cli` 切换 + 分权 MCP）**。`lyrel-runtime` 为每个 `BlockId` 维护有界 FIFO 收件箱（默认 `256` 条 / `4 MiB`，支持显式 `ack`、随交接迁移、遵守 `disk_history = false`、随 `block_closed` 回收）；普通 PTY 注入默认拒绝，仅允许预授权作用域令牌或当前控制端弹窗放行，`--submit` 强制走 `draft_wait` 与备用屏守卫。`lyrel wait` 按 `osc7501 > hook > osc133` 裁决块状态并独立推送 `process_exited`、`turn_completed`、`block_closed`、`terminal_hibernated`；双栈 `OSC 7577` 接入完整鉴权管线且存活 Holder 跳过恢复。先补齐 `lyrel-runtime` 独立托管 SSH 引导与全量命令映射，将 `lyrel-cli` 核心命令切至 Next v3（保留 `cp`/`forward`/`worktree`/`preview`/`-m` 可用性，`v0.5.x` 存量会话隔离在 `lyrel legacy`），并以薄 `stdio` 子命令 `lyrel mcp` 暴露四权分立 MCP（默认仅开 `read_status,deliver_inbox`）。
  - **M3b（顶层槽位 `layouts/*.json` + 双层逃生舱 + 双半区沙箱 Luau）**。`layouts/*.json` 负责顶层窗口区域槽位、内置原生组件 ID 挂载与 Luau 面板嵌入；`lyrel-app --safe-mode` 在加载任何用户布局与插件前切回内置默认布局，运行期不可重绑定热键 `Ctrl+Alt+Shift+Esc` 取消全部窗口侧任务并热切回默认布局且不中断终端，均写入独立 `recovery-state.json`。新建 `crates/lyrel-luau`（vendored `mlua`），**第 0 步即跑通双架构 `linux-musl` `cargo zigbuild` + `assert-static.sh` 静态门禁**；`host.luau`（`50 ms` 同步 / `2 s` 异步 / 单插件 `32 MiB` / 全局 `128 MiB`）与无 I/O `window.luau`（`2 ms` 回调 / `4 ms` 帧总预算 / 单插件 `16 MiB` / 全局 `64 MiB` / 格式化文本 `≤ 1 KiB` 与模式回溯限制）彻底隔离，单插件越界原地熔断。交付 `~/.config/lyrel/runtime-api/` 只读生成声明、`lyrel plugin/layout check` 与 `lyrel shot` 闭环。
- **里程碑 4（完全体汇合与旧包清退）**：打通流内交互式 `lyrel.ast_diff` 补丁哈希绑定审批卡、可编程多模态 Block 与多端无缝漫游，完成相邻发布二进制双向兼容门禁后彻底清退全部一代遗留胶水代码。[ADR-0012](../adr/0012-ast-diff-patch-approval-and-client-side-rendering.md) · [ADR-0013](../adr/0013-m4-block-envelope-compatibility-and-multi-client-roaming.md) · [ADR-0014](../adr/0014-legacy-crate-retirement-via-foundation-and-host-split.md)
  - **M4a（底座抽离、远端自动部署与安全升级基础设施）**：保持 `lyrel-wire` L0 纯协议/零平台 I/O，拆出 **`lyrel-foundation`**（配置 schema/路径、原子 IO、校验和/代理、Git/Worktree、SSH profile/keychain/`known_hosts`、Agent hooks/history、`DocumentVersion`/`WriteBaseline`、`program_resume`，零守护进程协议与零 GPUI）与 **`lyrel-host`**（`Host` trait、`LocalHost` 零 IPC 快路、`host::sqlite`、LSP `StdioProcessHandle`、基于 `lyrel-client` Next v4 RPC + `BULK` 16 KiB 分片的 **`NextRemoteHost`**、面向 `lyrel-runtime + lyrel-holder` 与 Windows 远端 ConPTY / WSL musl 资产的**远端自动部署与升级器**，以及从 `lyrel-terminal` 迁出的裸 SSH `SftpHost`）。同步切断 `lyrel-runtime`、`lyrel-sftp`、`lyrel-updater`、`lyrel-insights`、`lyrel-workbench-editor`、`lyrel-ui-base` 对 `lyrel-protocol`/`lyrel-core` 的依赖；Windows 下将 `lyrel-runtime.exe` 与 `lyrel-holder.exe` 部署至**版本化目录 `{app}\server\next\<version-or-build-id>\`** 并加入 Inno `CloseApplicationsFilterExcludes`（由启动钩子清理已退出的旧代目录），`lyrel-updater` 启动探活、macOS `codesign` 核验与 Windows 更新钩子统一切向 `lyrel-runtime` 计划交接。
  - **M4b（完全体能力汇合与 `push::VERSION = 4`）**：
    - **公开线协议升级 `push::VERSION = 4`（保留 v3 回退）**：新增连接级 `Hello { capabilities }` 握手、未知命令结构化 `Control::Error` 与独立于单终端 `Journal` 的**工作区级事件流**（零终端纯代码/Diff 工作区也可实时同步 `WorkspaceLayout`）；保留 `VERSION_V3 = 3` 供 `M4 ↔ M3` 相邻版本降级。
    - **流内/分屏 `lyrel.ast_diff` 补丁审批与 `lyrel.markdown`**：在 `hello.kinds` 正式开放 `lyrel.ast_diff` 与 `lyrel.markdown`；AST Diff 计算（`lyrel-content-diff`）与 Markdown 渲染（`lyrel-markdown-editor` 只读视图）留在客户端侧，`lyrel-runtime` 零 `lyrel-content-diff` 依赖。修补 `SURFACE = 4` 权限旁路：`SurfaceFrame::Event` 强制校验 `PermissionScope::InjectPty` 并禁止客户端传入 `lyrel.*` 保留事件；补丁审批强制走 `CONTROL` 通道受 `MutateWorkspace` 保护的专用 RPC，由目标 `HostId` 的 `lyrel-runtime` 在单写锁下执行内置纯 Rust **零模糊（zero-fuzz）** 补丁应用器，统一校验磁盘原始字节**基线指纹**（`sha256:<hex>` 或 `absent`）与规范化 `patch_sha256`；单卡单文件为主、多文件全检后原子批应用；按 `(surface_id, node_id, patch_sha256)` + `op_id` 单次幂等消费；越出工作区根目录、跨 `HostId`、命中 `.git/` 目录树 / submodule / `.vscode/tasks.json` 或符号链接穿越（逐级父目录校验 / `O_NOFOLLOW`）均强制二次显式确认；本机存在未保存**文档草稿**时客户端先拦截提示；裸 SSH 降级为只读审阅；写盘完成后由 Runtime 内部签发受信任结果（`applied` / `stale` / `hash_mismatch`）回传子进程。
    - **多模态 `Block` 权威切流、`lyrel-terminal` 去核留壳与可编程 `Plugin` 块**：在 `lyrel_wire::workspace::Block` 扩充 `Diff`、`Code`、`Markdown`、`Document`、`Webview` 与 `Plugin` 强类型视图，复用现有原生多模态 crate 并在 `lyrel-app` 以统一 `BlockView` 适配；新增块在 `WORKSPACE_FORMAT_V1` 中复用 M3 已认识的 `{ "type": "unknown", "kind": "core.code" | ... | "plugin", "raw_payload": "<canonical-json>" }` 包络，且**原样保留未改动 `raw_payload` 字节**以守住 `op_id` 幂等摘要（仅在字段真实变更时重编码），同时补齐 catch-all 反序列化兜底。`Plugin` 块画布统一复用受 `SAFE_KINDS` 约束的 `TSP` 节点文档与 GPUI `TSP` 渲染器。**保留 `lyrel-terminal` 作为纯 GPUI 终端 UI 组件包**（留住 `boxdraw`、CJK 选词、搜索、命令输入补全、剪贴板截图粘贴、超链接与 Toast/AUMID），剥离其 `src/remote*`、客户端 `rio-vt` 镜像、`sftp_client.rs`、`forward_client.rs` 及旧包依赖并嫁接到 `NextTerminal`，删除 `next_terminal::enabled()` 分支并将整窗测试迁至 Next 链路。
    - **多端无缝漫游与 `lyrel-cli` 全量切流**：基于现有 UDS + `russh` 11B 多路复用通道（M4 不引入 QUIC），复用已有 `Screen::geometry_rev`（令 `TakeControl` 同步递增）并新增结构化 `PointerInput { geometry_rev, bytes }`，过期 `geometry_rev` 的 `?1016` 像素鼠标事件静默丢弃、键盘流不阻塞；终端块维持单一控制端，非终端块（`Plugin`/`core.diff`/`core.code`）采用乐观并发（`WriteBaseline` / `base_oid` / `op_id` + `expected_block_rev`）自由协作，焦点/选中块/滚动/折叠/草稿留在客户端本地。将 `lyrel-cli` 剩余高频子命令（`cp`/`forward`/`worktree`/`preview`/`agents`/`skill`/`status`/`doctor`/`server`/`launch`/`-m`）全量迁至 Next v4 RPC / `BULK` / `lyrel-host`，`ws`/`tab`/`pane` 收敛至 `block`/`layout`；将单实例唤醒 `forward_open_path` 与 `$BROWSER` 回调 `browser-open` 迁入 `lyrel-runtime`。
  - **M4c（双向兼容门禁与一代全仓清退）**：先在 CI 中以 M3（`193aa420`）↔ M4 真实二进制完成相邻版本双向兼容与回滚门禁（覆盖 `push::VERSION = 4 → 3` 降级、`UnknownBlock` 逐字节无损往返、计划交接与冷历史）；门禁全绿后彻底删除 `lyrel-server`、`lyrel-core`、`lyrel-protocol`、`lyrel legacy`、`src/daemon.rs`（及 `--daemon`/`--stop-daemon`/`--legacy-sessions`）、`src/ui/{legacy_sessions,machine_mirror,diff_overlay,tree_sync,parked_deck*,pending_pane*,pane,pane_binding,pane_liveness,pane_ghost,pane_sidecar,remote_workspace*}.rs`、M1 过渡端点 `terminal-runtime-v1.json` 与 `HOLDER_VERSION = 1`、客户端 `rio-vt` 生产依赖与 `next-format-v2` feature、`t-protocol`/`t-core` Cargo 别名；重构 `lyrel-test-support` 驱动 Next 内核，将 CI/发版/安装脚本与 WSL 随包资产全量切换为 `lyrel-runtime + lyrel-holder`，并将 `website/` 协议常量导入切至 `lyrel-wire`，在 `.github/scripts/workspace-graph.cjs` 封禁旧包及客户端直连 `rio-vt`。M1–M4 全部落地后在 Mac 上集中执行真机验收清单 `#597`。
