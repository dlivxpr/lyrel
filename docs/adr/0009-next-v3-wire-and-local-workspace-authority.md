# Next 公开协议 v3（轻量 `SURFACE` + `BULK` 分片）与按主机划分的工作区权威

- 状态：amended by ADR-0015

## 背景与决策

M3 引入了 `TSP v1` 带内表面、收件箱优先的多 Agent 编排、分权 MCP 以及声明式/Luau 块，这些能力都要求以不可复用的 `BlockId` 寻址并共享统一的方法与权限表。结合仓内实测（`MAX_FRAME = 8 MiB`、`LOGICAL_STATE_BYTES = 3 MiB`、`workspace-graph.cjs` 依赖墙与现有工作区权威路由），作出四项结构性决策：

1. **升级 `push::VERSION = 3`，区分轻量 `SURFACE = 4` 与分片 `BULK = 3`**：保留 v2 方言以维持相邻版本 `N+1 → N` 回滚兼容。`SURFACE = 4` 严格限定为轻量 JSON 帧（单帧 `≤ 64 KiB`），仅承载单步增量 `ops`、可见绘制 `ack` 与交互事件；超过阈值的大表面快照（最高 `64 MiB`）与 Blob 传输一律走 `BULK = 3` 的 `16 KiB` 二进制分片通道（同机认证客户端复用 M2 已落地的共享内存/文件映射机制），既不撞 `MAX_FRAME = 8 MiB` 硬限，又守住 `80 ms` 跨洋链路的 `p95` 回显门禁。同时在 `lyrel-wire` 落地 `methods!` 单表宏，作为 `lyrel-runtime`、`lyrel-cli` 与 MCP 共享的唯一方法与权限声明源。
2. **保持轻量通道为 JSON 编码**：`CONTROL`/`EVENTS`/`SURFACE` 沿用 11 字节帧头 + JSON 载荷，`BULK` 保持原始二进制分片，与 `TSP v1` 原生 JSON、CLI `--json`、OpenRPC 自描述及 MCP JSON-RPC 2.0 零转换对齐；M3 不引入 CBOR 第三套编解码器。
3. **按工作区归属主机划分布局权威**：将 `BlockId`、工作区布局树、`layout_rev` 与 `op_id` 回执迁入 `lyrel-runtime`（旧 `lyrel-server` 仅保留给 `v0.5.x` 存量会话），并保留按归属主机划分权威的多机漫游模型——**本机工作区**由本机 `lyrel-runtime` 持有布局权威，**托管远端工作区**直接由该远端主机上的 `lyrel-runtime` 持有布局权威（多设备连上同一托管远端天然共享分屏与回执）；仅在本机混排工作区挂载跨机单块时通过 `(HostId, RemoteTarget)` 引用远端实体。
4. **扩展 Holder 内存态交接能力与依赖墙白名单**：针对 `disk_history = false` 场景下 `64 MiB` 表面快照、`4 MiB` 收件箱超过现行 `LogicalCheckpoint`（Base64 后 `3 MiB` / 原始约 `2.25 MiB`）上限的问题，在 Holder 协议中新增分块内存页/匿名共享内存移交通道，并为 `disk_history = false` 明确单终端内存交接总配额（如 `72 MiB`）。同步放宽 `.github/scripts/workspace-graph.cjs`，允许 `lyrel-cli` 生产依赖 `lyrel-wire` 与 `lyrel-client`（继续物理禁止链接 L1 内核）。

## 备选方案与取舍

- **放弃将大表面快照直发 `SURFACE = 4` 或硬塞入现有 `LogicalCheckpoint`**：实测会直接触发 `oversize Next frame`（`> 8 MiB`）与 `LogicalCheckpoint::valid_for() == false`（`> 3 MiB` Base64），并导致跨洋队头阻塞。
- **放弃由本机 `lyrel-runtime` 独占全部工作区布局树**：那会使托管远端工作区在换机漫游时丢失分屏、远端 Diff 与编辑器同框布局。
- **放弃在 M3 过渡使用 `TerminalId` 或提前引入 CBOR**：前者会导致 M4 全量返工，后者徒增协议转换复杂度。
