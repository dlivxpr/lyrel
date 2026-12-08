# `push::VERSION = 4`、M4 多模态 `Block` 兼容包络与多端漫游语义

- 状态：amended by ADR-0015

## 背景与决策

M4 需要将 `Diff`、`Code`、`Markdown`、`Document`、`Webview` 与 `Plugin` 块正式纳入 `lyrel-runtime` 工作区权威并实现多端漫游，同时保证与 M3（`193aa420`）的相邻版本双向回滚兼容。实测 `193aa420` 暴露两项硬约束：① 现行 `push::VERSION = 3` 握手零能力位、`Command`/`Change` 无兜底变体且 `EVENTS` 仅附着单终端时才投递，无法在 v3 上增量协商工作区推送；② `lyrel_wire::workspace::Block` 仅识别 `terminal`、`remote`、`unknown`，且 `Workspaces` 对 `WorkspaceMutation` 序列化字节算 `Sha256` 校验 `op_id` 幂等。为此作出四项决策：

1. **升级公开线协议至 `push::VERSION = 4`（保留 v3 回退）**：复用 `Endpoint::connect_push` 现有版本降级框架，在 v4 引入连接级 `Hello { capabilities }` 握手、未知命令结构化 `Control::Error` 回复，以及独立于单终端 `Journal` 的**工作区级事件流**（零终端纯代码/Diff 工作区亦可实时同步 `WorkspaceLayout`）。保留 `VERSION_V3 = 3` 供 `M4 ↔ M3` 相邻版本兼容。
2. **新增块复用 `type: "unknown"` 线盘包络并原样保留 `raw_payload` 字节**：M4 在 `WORKSPACE_FORMAT_V1` 中将新增 5 类原生块与 `Plugin` 块统一以 M3 已认识的 `{ "type": "unknown", "kind": "core.code" | "core.diff" | ... | "plugin", "raw_payload": "<canonical-json>" }` 落盘与传输；M4 的强类型包装内部**原样保留未改动的 `raw_payload` 原始字节**（避免键重排或丢弃未来字段导致 `op_id` 幂等摘要误报 `OpIdReused`），仅在字段实际修改时重编码，并补齐真正的 catch-all 反序列化兜底。
3. **复用现有原生多模态 crate，以 TSP 统一 `Plugin` 块渲染**：不额外拆出六个 `lyrel-blocks-*` 空壳 crate，继续复用 `lyrel-workbench-editor`、`lyrel-markdown-editor`、`lyrel-document`、`lyrel-content-diff` 并在 `lyrel-app` 内以统一 `BlockView` 适配；`host.luau` 产出的 `Plugin` 块统一以受 `SAFE_KINDS` 约束的 `TSP` 节点文档描述界面，直接复用 GPUI `TSP` 渲染器。
4. **复用 `Screen::geometry_rev`、终端单控与非终端乐观协作**：不新造同义字段，直接令 `TakeControl` 同步递增已有的 `Screen::geometry_rev`，并新增结构化 `PointerInput { geometry_rev, bytes }`，Runtime 收到过期 `geometry_rev` 的 `?1016` 像素鼠标事件静默丢弃、键盘流不受阻塞。多端连同一托管远端工作区时，终端块保持单一控制端，非终端块（`Plugin`/`core.diff`/`core.code`）采用乐观并发（`WriteBaseline` / `base_oid` / `op_id` + `expected_block_rev`）自由协作，窗口焦点、滚动、折叠与文档草稿留在客户端本地。M4 漫游基于现有 UDS + `russh` 11B 多路复用通道，暂不引入 QUIC。

## 备选方案与取舍

- **放弃在 `push::VERSION = 3` 上硬加能力位或 `Change::WorkspaceLayout`**：实测会导致 M4↔M3 双向断连（`UnexpectedEof` / `unknown variant` / `noncontinuous reliable event stream`），且无法支持零终端工作区。
- **放弃升级 `WORKSPACE_FORMAT_V2` 并拆两版发布**：保留 `WORKSPACE_FORMAT_V1` + 原始字节透传的 `type: "unknown"` 包络即可直通 M3↔M4 无损回滚。
