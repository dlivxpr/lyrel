# Lyrel Wayfinder 全景地图（Paseo v0.22.4 → 原生 NSH + Rust 全栈重构）

`wayfinder:map`

## Destination

完成将 `getpaseo/paseo`（`v0.22.4` @ `bc54926e5`，`Apache-2.0`）重构为原生 **Lyrel**（NSH `0.11.0` `TSX + Rust nshm` 全端客户端：Desktop `windows`/`macos`/`linux` + Mobile `ios`/`android` + 自托管 `web`，以及纯 Rust 单一多角色二进制 `lyrel`：CLI / **Daemon** / 独立 **Terminal worker**）的 **Phase 1 全部架构、协议、设计系统、跨端缺口与实施切片决策**，最终沉淀为可直接移交逐片实施的 `.scratch/lyrel-paseo/spec.md` 总蓝图、根 [GLOSSARY.md](../../GLOSSARY.md)、`docs/adr/` 与 `DESIGN.md`；不在本张地图内直接编写生产业务代码。

## Notes

- **参考基线与隔离纪律**：本地只读参考仓库 `paseo/` 位于 `v0.22.4`（commit `bc54926e5`，`Apache-2.0`）。Lyrel 全程使用隔离的 `$LYREL_HOME`（默认 `~/.lyrel`）与非 `6767` 默认端口，绝不触碰、重启或原地篡改本机 `~/.paseo` 或运行中的 Paseo Daemon。
- **领域术语与已锁定顶层 ADR**：
  - 领域术语表：[GLOSSARY.md](../../GLOSSARY.md)
  - [ADR-0001：全栈 Rust Daemon 并保持 Paseo Wire 协议兼容](../../docs/adr/0001-full-stack-rust-daemon-with-paseo-wire-compatibility.md)
  - [ADR-0002：混合模式 NSH 客户端与单一多角色后端二进制](../../docs/adr/0002-mixed-nsh-client-and-single-multirole-backend-binary.md)
  - [ADR-0003：零 Node.js 直连 Rust Provider 传输](../../docs/adr/0003-direct-rust-provider-transports-without-nodejs.md)
  - [ADR-0004：21 个内置插件纯 Rust 化与 Lyrel 原生插件契约](../../docs/adr/0004-rust-builtins-and-lyrel-native-plugin-contract.md)
- **每个推进会话必读 Skills**：`nsh`、`nsh-design-guides`、`grilling`、`domain-modeling`、`codebase-design`（以及本地权威 `.nsh/types/`，禁止按 React/React Native 经验臆造 API）。
- **语言与跟踪约定**：本目录（`.scratch/lyrel-paseo/`）使用简体中文（技术标识/路径/命令/RPC 保留英文）；`GLOSSARY.md`、`docs/adr/`、`docs/`、提交与 PR 使用英文。未决票据存于 `.scratch/lyrel-paseo/issues/`，通过 `Status:` 与 `Blocked by:` 查询推进前沿（**不要在此处重复列出开放票据清单**）。
- **架构拓扑分层（5 层 22 单，覆盖 Paseo v0.22.4 100% 版图）**：
  1. *一手调研层（已解决）*：Wire 协议与 SQLite、Providers 与内置插件、Terminal/Git/Forge/Daemon 子系统与 CLI、NSH `0.11.0` 能力与客户端映射；
  2. *基座契约层*：Cargo Workspace 与 `lyrel-protocol`、Rust Daemon 核心/存储/权限、NSH 设计系统（`DESIGN.md` & `src/ui/`）；
  3. *核心运行时层*：Terminal Worker & VT、Agent Runtime & 全量 Rust Providers、Projects/Workspaces/Git/Forge、客户端 HostRuntime & `ReplicaCache`、跨平台壳层原型；
  4. *产品表面与生态层*：Agent Timeline、Composer、Explorer/Diff/Editor/Forge、内置浏览器/Scripts/Schedules/Workflows、Relay E2EE/Pairing/Connected Hosts/Hub、外部 MCP/Tunnels/Usage、Voice/Dictation、Lyrel 原生插件系统、全功能 CLI/通知/打包发布；
  5. *总装收口层*：全栈垂直切片总装蓝图与跨端 QA 验收矩阵（产出 `spec.md`）。
- **调研报告落盘策略**：所有源码调研报告保存在本地 `.scratch/lyrel-paseo/research/`，**不向远端 `origin` 推送临时 `research/*` 分支**。

## Decisions so far

- [Paseo v0.22.4 Wire 协议、二进制帧与 SQLite 存储全景调研](./issues/01-research-paseo-wire-protocol-and-sqlite-schema.md): 盘清 34 项 `CLIENT_CAPS`、159 项 `server_info.features`、286/322 条 Session RPC、含 `FrameTransport` (`0x31`) 在内的二进制帧字节布局、Noise `NK` 记录帧及 11 模块 `paseo.db` schema，并核实出站高水位线为 `64 MiB` 及 7 处文档与源码差异（详录于 [01-paseo-wire-protocol-and-sqlite-schema.md](./research/01-paseo-wire-protocol-and-sqlite-schema.md)）。
- [全量 Agent Providers 传输协议与 21 个内置插件机制调研](./issues/02-research-provider-transports-and-builtin-plugins.md): 盘清 Claude SDK 去 Node 化关键契约、Codex `128 MiB` 行上限与 `0.156.0` 移除 `thread/rollback`、OpenCode v1/v2 loopback 桥、Pi/OMP RPC 与扩展契约、ACP 协议族、全部 21 个无 `client` 入口内置插件以及 `@getpaseo/plugin` 27 个 Hooks 与二进制订阅扩展面（详录于 [02-provider-transports-and-builtin-plugins.md](./research/02-provider-transports-and-builtin-plugins.md)）。
- [Terminal Worker、Git/Worktree/Forge 与 Daemon 后台子系统调研](./issues/03-research-terminal-worker-git-forge-and-daemon-subsystems.md): 盘清 `terminal-worker` v8 进程模型与 Windows 更新锁约束、Linux/Windows 文件观察器陷阱、5 Forge 品牌注册、`workflows` 零闭包 IR/DSL/YAML、`dictation`/`speech`、`/mcp` 隔离与 OAuth 2.1、`connected-hosts`、`hub` `4403` 区分逻辑、`network-tunnel` SSRF 防护、23 个 browser tools 及 18 组 CLI 子命令（核实 `speech` CLI 为占位且无独立 `loop/` 服务端模块，详录于 [03-terminal-worker-git-forge-and-daemon-subsystems.md](./research/03-terminal-worker-git-forge-and-daemon-subsystems.md)）。
- [NSH 0.11.0 全平台组件能力边界与 Paseo 客户端全界面映射调研](./issues/04-research-nsh-011-capabilities-and-paseo-ui-surface-mapping.md): 逐行核查 `.nsh/types/` 确认 `DockArea`/`DiffView`/`Editor`/`RichEditor`/`TextView`/`Terminal`/`List`/`Tree`/`Command`/`Sheet`/`Plot`/`nsh/desktop`/`nsh/updater`/`nsh/extensions` 可高杠杆复用，并实证 `WebView` 多 Profile/SOCKS5/Popup、全双工录音/AEC、相机扫码、Keychain/Ed25519、APNs/FCM Token 与 SQLite/IndexedDB 缓存等需 `ext/lyrel-native` 补齐的缺口（详录于 [04-nsh-011-capabilities-and-paseo-ui-surface-mapping.md](./research/04-nsh-011-capabilities-and-paseo-ui-surface-mapping.md)）。

## Not yet specified

- **各具体页面的精细动效参数表（Motion Inventory 数值细化）**：需在 [Lyrel NSH 设计系统（DESIGN.md、主题语义 Token、动效规范与 src/ui/ 组件库）](./issues/10-nsh-design-system-tokens-motion-and-ui-layer.md) 与 [跨平台应用壳层原型验证（Desktop 多窗口/TitleBar/DockArea、Mobile 三栏手势/Sheet 与自托管 Web）](./issues/12-prototype-cross-platform-shell-and-dock-layout.md) 验证后逐屏填入 `DESIGN.md`。
- **上游 `longbridge/nsh` 缺陷修复清单**：仅在跨平台壳层原型与 `WebView`/`Terminal`/`RichEditor` 实测中若发现 NSH `0.11.0` 本身缺陷（且最小复现成立）时，再决定是否向 `longbridge/nsh` 提议 PR 或设立临时 workaround 票据。
- **高负载性能调优阈值**：SQLite WAL checkpoint 策略、Multi-Agent 流式揭示合并窗口与 `ReplicaCache` 淘汰字节上限的精确阈值，需结合实机基准测试在 [全栈垂直切片总装蓝图、协议兼容性门禁与跨端 QA 验收矩阵](./issues/22-master-vertical-slice-roadmap-and-qa-matrix.md) 前后锁定。
- **历史 `COMPAT` 垫片取舍窗口**：Paseo 中标注 `2027-01-17` / `2027-06-14` 到期的 legacy 字段（`worktree` CLI alias、`status.github`、`schedule.everyMs`、`/mcp/agents`）在 Lyrel 的保留周期，随各对应票据逐一敲定。

## Out of scope

- **Paseo 营销官网 (`paseo/packages/website`)**：不在 Lyrel ADE 重构目标内。
- **多租户云端服务端（`getpaseo/paseo-relay` SaaS 集群与 Paseo Cloud 后端）**：Lyrel 实现完整客户端与 Daemon 侧 Relay/Hub 端点并做本地/自托管验证，不重建官方多租户云服务集群。
- **原样执行旧 `@getpaseo/plugin` React Native / Node.js 插件包**：已被 [ADR-0004](../../docs/adr/0004-rust-builtins-and-lyrel-native-plugin-contract.md) 明确排除（改由纯 Rust 化内置模块 + Lyrel 原生插件契约替代）。
- **原地共享或修改 `~/.paseo/paseo.db` 与 `6767` 端口**：已被 [ADR-0001](../../docs/adr/0001-full-stack-rust-daemon-with-paseo-wire-compatibility.md) 明确排除。
- **超越 Paseo `v0.22.4` 的 Phase 2 自创功能**：待 Phase 1 完整重构闭环后再另起规划。
- **在 Wayfinder 票据内直接编写生产业务代码**：本张地图遵循 *Plan, don't do*，产出的完整规格移交后续逐片实施。
