# Slice 0：基座与契约（Workspace、纯 Rust 共享层与 NSH 设计系统）

Status: resolved

> **参考基线**：`getpaseo/paseo` `v0.22.4`（commit `bc54926e5`，`Apache-2.0`）
> **技术栈**：NSH `0.11.0`（TSX + Rust nshm）、Rust edition `2024`、Cargo `resolver = "3"`
> **关联权威文档**：Phase 1 总装蓝图（`lyrel-paseo`）、`GLOSSARY.md`、`DESIGN.md`、ADR-0001、ADR-0002、ADR-0005
> **前置规划票据**：`01`、`04`、`05`、`10`、`16`（`lyrel-workflows` 部分）、`17`（`lyrel-crypto` 部分）、`22`（Slice 0 与门禁部分）

## Problem Statement

Lyrel 当前仍处于仅包含单个计数示例的最小混合脚手架阶段，缺乏支撑 Paseo Phase 1 后续垂直切片（Slice 1–9）所需的底层工程契约与设计基座。具体来说，开发者和用户目前面临以下障碍：

1. **缺乏跨平台共享的协议、加密与工作流契约**：仓库尚无根 Cargo Workspace，也未实现兼容 Paseo `v0.22.4` 的强类型 Wire 协议、端到端加密 `Noise_NK_25519_ChaChaPoly_SHA256` 分片记录层，以及可跨原生端与浏览器端（`wasm32`）复用的纯 Rust **Workflow** 引擎。
2. **缺乏原生扩展与 TSX 之间的稳健边界**：如果没有先锁定 `wasm32`-clean 共享层与独立原生扩展模块之间的单向 DTO 映射及 SVG 安全校验缝，后续业务代码极易将 600 余条原始线协议结构泄露到 TSX，或将 `nsh-core` / `tokio` / OS 依赖混入共享层导致 Web 编译失败。
3. **缺乏统一的设计系统、图标体系、双语基线与基础控件层**：当前无语义主题 Token、无动效 Token 与 Motion Inventory 验收载体、无 `nsh/base` 一一包装的基础控件层、无规范的 SVG 图标体系及中英双语翻译对齐机制。若直接编写业务页面，将迅速导致裸色值蔓延、手写非无障碍控件、视觉与键盘体验分裂，以及中英文术语漂移。

## Solution

Slice 0 在不引入任何具体业务页面或后端运行时的前提下，一次到位地建立起后续所有切片依赖的四项基座契约：

1. **双工作区隔离拓扑与纯 Rust 共享层**：建立排除原生扩展与只读参考目录的根 Cargo Workspace，交付三个零系统依赖、零 `tokio`、零 `nsh-core`、`wasm32-unknown-unknown` 干净编译的共享 crate（`lyrel-protocol`、`lyrel-crypto`、`lyrel-workflows`），并让独立的 NSH 原生扩展 `lyrel-native` 按相对路径复用 `lyrel-protocol` 与 `lyrel-crypto`，对外仅暴露窄 DTO Facade 与不信任 SVG 校验清洗接口。
2. **完整的 Paseo `v0.22.4` 协议、Noise `NK` 加密与 Durable Workflow 契约**：以自包含的 Golden Fixtures、`nk-25519-chachapoly-sha256.json` 官方向量与纯内存测试驱动，一次性固化全部线协议信封、两阶段 RPC 分发、能力协商、关闭码、上限常量、Sans-I/O `FrameTransport` (`0x31`)、6 类零拷贝二进制帧编解码器、双层项目配置归一化、移除 legacy NaCl `box` 后的强安全 Noise `NK` 记录帧与 **Device** 认证签名原文，以及零闭包 **Workflow** IR/YAML/状态机引擎。
3. **完整的 NSH `0.11.0` 设计系统基座**：配置浅/深色成对的 32 个核心语义 Token 与 Lyrel ADE 扩展语义角色（含 Windows 11 主窗 Mica 材质声明）、Desktop/Web 与 Mobile 双交互家族密度规范、原生动效 Token 与 `reduceMotion` 降级表、严守三条架构红线的 `nsh/base` 一一包装基础控件库与语义组合控件、三件套 SVG 图标体系（Lucide UI 图标、构建期预处理去饱和 Material 文件图标、内置及原生安全清洗的 **Provider** 图标），以及 100% 键名与参数对等的英语与简体中文 `nsh/i18n` 基线。
4. **交互式 UI Gallery 验收表面**：构建专用的 UI Gallery 调试视图，集中渲染全部基础控件在所有变体、尺寸、交互态、浅/深色主题及 Normal / Reduced Motion 下的表现，既用于无头 `nsh/test` 行为与键盘无障碍测试，也用于宿主实机截图核销 `DESIGN.md` Finishing Checklist 与 Motion Inventory。

## User Stories

### 工作区拓扑、隔离与跨平台编译

1. 作为 Lyrel 开发者，我希望仓库根 Cargo Workspace 管理共享纯 Rust crate 并显式排除独立原生扩展、生成产物与只读参考目录，以便后端依赖图与 NSH 原生扩展依赖图互不污染。
2. 作为 Lyrel 开发者，我希望 `lyrel-native` 保持独立 Cargo Workspace 并直接复用 `lyrel-protocol` 与 `lyrel-crypto`，以便 NSH 的构建与测试流程保持完整兼容且无需维护两套重复协议代码。
3. 作为 Web 端用户，我希望 `lyrel-protocol`、`lyrel-crypto` 与 `lyrel-workflows` 均能在 `wasm32-unknown-unknown` 目标下零系统依赖干净编译，以便未来的自托管浏览器客户端能复用完全一致的协议校验、加密与 **Workflow** 校验逻辑。
4. 作为现有 Paseo 用户，我希望 Lyrel 的所有契约与默认隔离纪律从 Slice 0 起即约定使用 `$LYREL_HOME`（默认 `~/.lyrel`）与端口 `6789`，以便永远不会误触、锁死或破坏本机 `~/.paseo` 与端口 `6767` 的 **Daemon**。
5. 作为 Lyrel 开发者，我希望 Slice 0 不提前创建空壳后端二进制 crate，以便仓库结构保持精简且每一项新增包都有真实代码与测试支撑。

### `lyrel-protocol` 线协议、演进、能力协商与二进制帧

6. 作为与 Paseo `v0.22.4` 互通的 **Daemon** 或客户端开发者，我希望顶层 WebSocket 信封严格区分入站、出站与隧道握手响应，并将顶层无载荷保活 `ping`/`pong` 与会话层带 `requestId` 的 `ping`/`pong` 物理隔离，以便保活租约与 RTT 探测不会互相混淆。
7. 作为协议层维护者，我希望 Session RPC 通过两阶段 Tag 分发路由到 18 个领域子枚举并使用堆分配控制大载荷栈帧大小，以便在覆盖全部 288 条入站与 322 条出站消息的同时保持可控的栈开销与 `wasm32` 包体积。
8. 作为 Paseo `v0.22.4` 兼容消费者，我希望 Wire 层原样保真历史扁平 `snake_case`、点分 `.request`/`.response` 与旧斜杠（`chat/*`、`loop/*`、`schedule/*`）三种命名风格，同时禁止未来 Lyrel 扩展引入扁平或斜杠命名，以便兼具向后兼容与演进秩序。
9. 作为跨版本客户端用户，我希望所有线协议对象默认忽略未知字段且仅 `browser.automation.execute.request` 所属的 4 个浏览器自动化严格 Schema 执行未知字段拒绝，以便未来服务端新增可选字段时客户端不会崩溃，同时防止浏览器自动化误操作旧标签字段。
10. 作为协议层维护者，我希望核心领域枚举保持封闭并通过 `SkipUnknownVec<T>` 在列表字段中跳过未知变体并记录被跳过路径，以便业务 `match` 保持编译期完备性的同时，列表元素演进不会令整个列表解码失败。
11. 作为协议层维护者，我希望已知变体缺少必填字段或类型损坏时仍严格整条报错，并将顶层/非列表未知变体错误与结构损坏错误明确区分，以便调用方能够准确区分版本演进与恶意或损坏帧。
12. 作为连接协调者，我希望 `lyrel-protocol` 完整建模全部 34 项 `CLIENT_CAPS`（含原先依赖透传的 10 项以及历史 `voice`/`pushNotifications` 兼容字段）和全部 159 项 `server_info.features`（含 5 个 `kebab-case` **Terminal** 键与 3 个未发射可选兼容字段），以便能力广告与检测零遗漏。
13. 作为 **Daemon** 或客户端连接层开发者，我希望 `NegotiatedSessionCaps` 绑定物理源 Socket、一次性计算且不可在连接存续期间重新协商，以便避免跨重连污染或半途切换编码语义。
14. 作为本地连接用户，我希望 `local` 传输在未显式覆写时跳过压缩，而经由其 `host-route` 转发的远端 **Connected host** 独立协商能力，以便本地低延迟链路不浪费 CPU 且远端链路仍能受益于压缩与分片。
15. 作为连接排错用户与开发者，我希望关闭码按 `DaemonCloseCode` 与 `RelayClientCloseCode` 拆分命名空间，清晰区分被复用的 `4002` 与 `4003` 语义，以便精确呈现握手失败、协议不兼容与加密记录校验失败的原因。
16. 作为系统稳定性负责人，我希望协议层统一固化全部大小与高水位常量（包括 `100 MiB` WS 上限、`32 MiB` **Relay** 帧上限、`64 MiB` 物理出站高水位、`256 B`/`259 B` 路由头、`65794 B` **Plugin** 帧头、`256 KiB` diff 批大小、`1024 B` 最小压缩阈值与 `256 KiB` 异步卸载阈值），以便所有层共享唯一真实源防止 OOM。
17. 作为传输层开发者，我希望位于 `demux` 之前的 Sans-I/O `FrameTransport`（`0x31`）使用跨原生与 `wasm32` 的纯 Rust `deflate-raw` 编解码器，并支持内嵌已编码帧跳过二次压缩、禁用分片时仍支持单帧压缩 `0x07`、禁止跨消息交错与中途翻转 `ENCODED` 位、`100 MiB` 解压炸弹拦截、重组后 UTF-8 校验及 `reset()` 清理半包，以便传输层可被任何异步或同步运行时安全复用。
18. 作为 **Terminal**、文件上传、**Plugin**、**Connected host** 与代码评审用户，我希望 `demux` 与 6 类二进制帧编解码器（`terminal`、`file-transfer`、`plugin`、`host-route`、`diff`、`network-tunnel`）均基于 `bytes::Bytes` 实现零拷贝编解码并严格校验帧头、长度、UTF-8 与禁止尾随字节约束，以便高吞吐二进制数据无需 base64 JSON 往返且抵御畸形帧。
19. 作为 **Project** 维护者，我希望项目配置（优先 `lyrel.json`，兼容回退 `paseo.json`）分离无损的 `ProjectConfigWire` 与归一化后的 `ProjectConfigNormalized`，在保留未知键的同时对单个损坏字段执行软降级并产出结构化警告，以便编辑保存不丢失用户字段且单一拼写错误不会阻塞整个 **Project** 加载。
20. 作为协议回归守护者，我希望 `lyrel-protocol` 自包含脱敏后的 Paseo `v0.22.4` Golden Fixtures 并通过静态审计测试验证 `deny_unknown_fields` 例外与 `COMPAT(...)` 到期注释，以便 CI 在无 Node.js 与无参考源码目录的情况下也能永久守住线协议兼容性。

### `lyrel-crypto` 端到端加密与防降级

21. 作为注重隐私的远程用户，我希望 `lyrel-crypto` 使用经审计的纯 Rust 密码学原语实现 `Noise_NK_25519_ChaChaPoly_SHA256`（prologue `paseo-relay-e2ee/1`），以便经 **Relay** 的所有会话具备可靠的端到端机密性与完整性保护。
22. 作为安全评审者，我希望 Noise 握手强制拒绝全零 DH 共享密钥并使用 2 字节加密参数载荷协商 `binaryCiphertext`，忽略未认证的外层能力字段且禁止响应方扩大协商范围，以便杜绝参数降级与弱密钥攻击。
23. 作为弱网移动用户，我希望握手重试缓存对完全相同的重传 `hello` 原样重发缓存的 `ready` 且不重置传输计数器，而对内容不同的重传 `hello` 立即以 `1008` 语义拒绝，以便在丢包重试下保持幂等同时阻断转录本篡改。
24. 作为高吞吐终端或大消息用户，我希望 `protected-records` 按 `65513 B` 最大分片载荷进行分片与重组（单块 `24 B` 固定开销）并严格限制最大重组帧长度，以便在 Noise `65535 B` 单消息上限下安全传输大帧且防范内存耗尽攻击。
25. 作为安全评审者，我希望发送方同步预留单调递增的 64 位小端 nonce（达到 `MAX_NONCE` 立即报错）、接收方仅在 AEAD tag 验证通过后才推进计数器，以便并发发送绝不复用 nonce 且重放或篡改密文被严格拒绝。
26. 作为安全评审者，我希望 `lyrel-crypto` 彻底移除 legacy NaCl `box` 与 `requireProtectedSecurity: false` 回退开关，以便全栈只接受强保护模式并彻底消除加密降级攻击面。
27. 作为注重凭据安全的用户，我希望所有密钥材质在释放或关闭时使用 `zeroize` 清零且绝不出现在任何日志或调试输出中，以便降低内存残留与日志泄露风险。
28. 作为 **Device** 配对用户，我希望 `lyrel-crypto` 封装 Paseo 兼容的 Ed25519 设备认证签名原文生成、签名与验签逻辑，并 100% 通过官方 `nk-25519-chachapoly-sha256.json` 测试向量验证，以便客户端与 **Daemon** 认证完全对齐。

### `lyrel-workflows` 零闭包工作流引擎

29. 作为自动化开发者，我希望 `lyrel-workflows` 作为纯 Rust、零闭包、零 `eval` 的 `wasm32`-clean 共享 crate 存在，以便客户端与 **Daemon** 共享同一套 **Workflow** 校验与预览语义。
30. 作为 **Workflow** 作者，我希望 IR 支持 `agent`、`integration`、`wait_workflow`、`gate` 与 `sleep` 五种步骤类型以及纯数据 `ExprNode` 表达式树，以便声明式描述复杂的自动化编排而无需执行任意脚本。
31. 作为 **Workflow** 作者，我希望业务 `outcome` 与引擎控制结果 `engineResult`（`timed_out`、`skipped`、`max_loops_exceeded`）严格分离且后者绝不落入 `*` 通配分支，以便超时或超限不会静默伪装成普通业务失败。
32. 作为 **Workflow** 作者，我希望引擎在加载时静态执行环安全性定理校验（移除所有 `maxLoops >= 1` 且带非自指 `onMaxLoopsExceeded` 的节点后剩余子图必为 DAG），以便在运行前拦截潜在死循环。
33. 作为 **Workflow** 作者，我希望冲突策略完整支持 `signal`、`queue`、`ignore` 与 `cancel_previous` 四种语义，且 YAML 编译器支持多状态与单状态 **Hub** trigger 简写以及 `snake_case`/`camelCase` 键名，以便精确控制并发触发行为并降低声明门槛。
34. 作为引擎测试者与 **Daemon** 集成方，我希望状态机通过窄存储、时钟与执行器 trait 注入副作用，以便在无数据库、无真实时间等待与无网络环境下进行确定性推进与重放测试。

### `lyrel-native` 边界缝与 SVG 安全清洗

35. 作为跨端客户端开发者，我希望 `lyrel-native` 保持独立并仅通过相对路径消费 `lyrel-protocol` 与 `lyrel-crypto`，不向共享层反向引入 `nsh-core`，以便两层架构边界在编译期自动守住。
36. 作为 Web 端用户，我希望 `lyrel-native` 将所有平台专属代码门控在非 `wasm32` 编译条件下，且全部导出函数以 `Result` 表达可恢复错误而不依赖 panic 捕获，以便在 Web `panic = "abort"` 运行时下安全可靠。
37. 作为 TSX 开发者，我希望 `lyrel-native` 通过编译期 `From` 映射仅向 TSX 导出窄而清晰的领域 DTO（开放载荷使用 `JsonValue`）并自动生成 TypeScript 声明作为唯一权威，以便消除双端手工类型漂移。
38. 作为安装第三方 **Plugin** 或远端 **Provider** 的用户，我希望不受信任的远端或插件 SVG 图标先经 `lyrel-native` 白名单校验与清洗（拒绝脚本、事件处理器、外部引用与畸形 XML）并在不安全时安全回退通用图标，以便界面展示既统一又抵御恶意 SVG。

### 设计系统、主题 Token、密度与动效

39. 作为 Lyrel 用户，我希望应用提供浅色与深色成对的 32 个 NSH 核心语义 Token 及 ADE 扩展语义角色（`success`/`warning`/`info` 及其 foreground、`diff-add`/`diff-remove` 及其 foreground、`mode-planning`/`mode-moderate`/`mode-dangerous`），以便在两种外观下均具备清晰对比度与一致的语义层级。
40. 作为 Windows 11 用户，我希望应用主窗口从首帧起声明 `backdrop: "window"`（Windows 11 Mica 材质），而 macOS、iOS、Linux 与 Web 则遵循各自平台材质或实色语义表面回退，以便呈现出安静、原生、精确的桌面与跨端质感。
41. 作为未来的 **Plugin** 主题作者与设计师，我希望业务代码严禁出现裸 hex、RGBA/HSLA 或调色板类名且所有颜色仅来自语义 Token schema，以便将来通过 `setTheme()` 无缝切换或覆写整套主题。
42. 作为桌面与移动端用户，我希望 Desktop/Web 采用紧凑指针密度（按钮 `24`/`28`/`32pt`、图标 `14–16pt`、行高 `28–36pt`）且关键操作具备键盘路径与菜单入口，而 Mobile 严格遵守最小触摸热区（iOS `44×44pt`、Android `48×48dp`）、正文 `>= 16pt` 并随 `fontScale()` 自适应不裁剪，以便两端都顺手易用。
43. 作为对动效敏感或追求流畅感的用户，我希望全部交互状态切换均通过集中定义的动效 Token 与 NSH 原生动画原语驱动（零 JS 定时器帧循环），并在开启 `reduceMotion` 时自动降级为瞬切或轻度透明度渐变，以便在流畅与可访问性之间取得平衡。

### `src/ui/` 基础控件库、图标体系、i18n 与 Gallery

44. 作为前端开发者，我希望所有业务界面仅组合 `src/ui/` 基础控件与布局原语、严禁直接导入 `nsh/base` 控件或回引页面与 store，以便确保全局视觉、键盘与无障碍契约集中可控。
45. 作为无障碍与键盘用户，我希望每个基础控件都 1:1 包装对应的 `nsh/base` 原语并完整样式化所有可见 part，支持完整 Tab/Arrow/Home/End/Enter/Space/Escape 键盘导航、清晰可见的焦点环以及浮层关闭后的焦点恢复。
46. 作为桌面端与移动端用户，我希望选择器、菜单与弹层按平台密度自适应（如 `Select` 与 `Menu` 在桌面呈 Popover、在移动端呈 **Sheet**），且次级操作永不依赖纯 hover，以便触屏与键鼠都能顺畅完成全部动作。
47. 作为前端开发者，我希望所有基础控件统一使用 `variant`、`size`、正向形容词状态（如 `open`、`disabled`、`selected`）与单对象事件负载，以便 API 可预测且无需记忆各异的命名约定。
48. 作为表单用户，我希望 `Field` 控件统一管理标签、控件、说明文字、内联错误、异步 pending 与防重复提交门控，以便表单交互清晰防误触且可恢复错误直接可见。
49. 作为视觉体验追求者，我希望所有 UI 图标均由单族 Lucide 静态 SVG 经 `Icon` 渲染并按语义 Token 着色，绝不在 GUI 中以字符符号（如 `▾`、`✕`、`✓`、`☰`）或 emoji 充当图标。
50. 作为使用文件树与 **Explorer sidebar** 的开发者，我希望 `FileIcon` 使用构建期离线预处理（色度收敛与安全清洗）的 `material-icon-theme` 静态 SVG 映射，以便在 `wasm32` 与离线环境下实现零运行时 XML 解析开销且视觉克制统一。
51. 作为使用多 **Provider** 的用户，我希望 `ProviderIcon` 对内置 **Provider** 与 **Usage source** 使用静态打包图标，对外部或插件来源走 `lyrel-native` 安全校验与通用回退图标，以便既准确识别品牌又不引入渲染风险。
52. 作为中英文用户，我希望英语（`en`）与简体中文（`zh-CN`）翻译词表保持 100% 键名与 `%{param}` 编译期对等，并且所有界面文案严格遵循 `GLOSSARY.md` 的权威术语（不混用同义词），以便切换语言后体验完整一致。
53. 作为设计系统审查者，我希望内置一个可运行的 UI Gallery 调试视图，集中展示全部控件的所有变体、尺寸与交互态（含 hover/pressed/focus/selected/disabled/loading/invalid），并支持在浅/深色外观与 Normal / Reduced Motion 模式下检查，以便在编写任何业务页面前完成全量验收。
54. 作为质量保证负责人，我希望 UI Gallery 既有覆盖交互与键盘无障碍的无头 `nsh/test` 用例，也有宿主实机采集的浅/深色截图证据，以便杜绝仅凭无头测试误判颜色、排版或原生控件渲染质量。

## Implementation Decisions

### 1. 双工作区拓扑与隔离纪律（ADR-0001、ADR-0002、ADR-0005）

- 在仓库根目录引入 Cargo Workspace（`resolver = "3"`），仅包含共享 `wasm32`-clean 的三个 crate：`lyrel-protocol`、`lyrel-crypto`、`lyrel-workflows`。
- 根工作区显式排除独立 NSH 原生扩展 `lyrel-native`、NSH 生成产物目录以及本地只读 Paseo 参考目录；`lyrel-native` 保持自身独立的 `[workspace]` 声明，避免把 `nsh-core`/`nsh-base` 拉入根工作区依赖图与锁文件。
- 三个原生后端 crate（`lyrel-daemon`、`lyrel-terminal-worker`、`lyrel-cli`）在 Slice 0 **不创建**空壳占位，留待后续对应切片落地。
- 全部共享包均须严格满足：零 `nsh-core`、零 `tokio`、零 OS 文件/网络/进程 I/O，以原生与 `wasm32-unknown-unknown` 双目标编译干净为硬性契约。
- 全仓遵循隔离纪律：默认状态目录为 `$LYREL_HOME`（默认 `~/.lyrel`），默认端口为 `6789`；绝不触碰 `~/.paseo` 与端口 `6767`。

### 2. `lyrel-protocol` 协议层架构与契约

`lyrel-protocol` 保持纯 Rust 无 I/O 深模块设计，按 9 个逻辑模块划分：

- **`envelope` 模块**：定义顶层 `WsInboundEnvelope`（`ping`、`hello`、`hello.proof`、`tunnel_hello`、`recording_state`、`session`）、`WsOutboundEnvelope`（`pong`、`session`、`hello.challenge`、`hello.rejected`）及隧道握手响应 `WsTunnelHandshakeResponse`（`tunnel_ready`、`tunnel_error`）。严格区分无载荷 WS 顶层 `ping`/`pong` 与会话层带 `requestId` 的 `ping`/`pong`。
- **`session` 模块**：采用两阶段 Tag 分发——阶段一解顶层信封获取原始 `Box<RawValue>`，阶段二仅读取一次 `"type"` 字段后经静态 `match` 分发至 18 个领域子枚举（`Daemon`、`Access`、`Authentication`、`HostsHub`、`Tunnels`、`McpServer`、`BrowserAutomation`、`Plugins`、`ProvidersUsage`、`AgentsTimeline`、`Projects`、`Workspaces`、`CheckoutForge`、`Fs`、`Terminals`、`VoiceSpeech`、`Sync`、`LegacySlash`），大载荷字段统一使用 `Box<T>` 控制枚举栈体积。覆盖 Paseo `v0.22.4` 全部 288 条入站与 322 条出站 Session RPC（共 610 条）；Wire 层原样保真旧扁平 `snake_case`、点分 `.request`/`.response` 与旧斜杠（`chat/*`、`loop/*`、`schedule/*`）三种风格，规定未来新增 Lyrel 扩展严禁使用扁平或斜杠命名。
- **`validation` 模块**：全协议对象默认忽略未知字段（禁止 `deny_unknown_fields`），**仅 `browser_automation` 中的 4 个严格 Schema（`BrowserAutomationExecuteRequest`、`BrowserAutomationTabTarget`、`BrowserAutomationListTabsArgs`、`BrowserAutomationNewTabArgs`；注：`browser.automation.execute.request` 为 Daemon → Client 反向 RPC）为唯一允许例外执行严格未知字段拒绝**。核心领域枚举保持封闭以确保穷尽匹配；列表字段采用专用 `SkipUnknownVec<T>`，跳过未知变体元素并记录跳过路径，但已知变体缺少必填字段或类型错误仍整条拒绝。明确区分 `WireDecodeError::UnknownVariant { tag }` 与 `WireDecodeError::Malformed`。
- **`capabilities` 模块**：完整建模全部 34 项 `CLIENT_CAPS`（补齐原依赖透传的 10 项以及历史 `voice`/`pushNotifications` 兼容字段与 `extra` 映射）和全部 159 项 `server_info.features`（含 5 个 `kebab-case` **Terminal** 键、将未发射的 `internalAgents`/`internalWorkspaces`/`agentTurnIdentity` 标为可选兼容字段以及 `extra` 映射）。提供绑定物理源 Socket、一次性计算且不可重新协商的 `NegotiatedSessionCaps::negotiate(client_caps, server_features, transport_locality)`，统一得出 `frame_codec`（`local` 传输未显式覆写时不压缩，经其 `host-route` 转发的远端 **Host** 独立协商）、`binary_chunking_v1`、`HelloRejectionMode`（`Evolvable`/`Legacy`/`CloseOnly`）、`SubscriptionOwnership`（`Modern`/`Legacy`）及 `TerminalReplayMode`（`Chunked`/`Restore`/`Unsupported`）。
- **`close_codes` 模块**：拆分为 `DaemonCloseCode` 与 `RelayClientCloseCode` 两个命名空间，显式消歧被复用的 `4002`（服务端 `InvalidHello` vs 中继客户端 `ProtectedHandshakeFailed`）和 `4003`（服务端 `IncompatibleProtocol` vs 中继客户端 `ProtectedRecordFailed`），并涵盖 `1001`、`1002`、`1008`、`1009`、`1011`、`1013`、`4001`、`4401`。
- **`limits` 模块**：统一固化线上常量——`WS_PROTOCOL_VERSION = 1`、`MAX_WEBSOCKET_MESSAGE_BYTES = 100 MiB`、`MAX_RELAY_WEBSOCKET_MESSAGE_BYTES = 32 MiB`、`MAX_PHYSICAL_SOCKET_BUFFERED_BYTES = 64 MiB`（出站高水位线）、`MAX_HOST_ROUTE_ID_BYTES = 256`、`MAX_HOST_ROUTE_HEADER_BYTES = 259`、`MAX_ROUTED_PAYLOAD_BYTES = 100 MiB - 259`、`MAX_HOST_CHANNEL_FRAME_BYTES = (32 MiB - 259) / 6`、`MAX_PLUGIN_FRAME_HEADER_BYTES = 65794`、`MAX_PLUGIN_PAYLOAD_BYTES = MAX_ROUTED_PAYLOAD_BYTES - 65794`、`DIFF_BATCH_BYTES = 256 KiB`、`DEFAULT_FRAME_COMPRESSION_MIN_BYTES = 1024`、`ASYNC_CODEC_OFFLOAD_THRESHOLD_BYTES = 256 KiB`。
- **`frame_transport` 模块**：位于 `demux` 之前的 Sans-I/O `FrameTransport` 状态机（opcode `0x31`、`version = 1`、`kind` 为 `0` 文本 / `1` 二进制、`flags` 为 `0x01 START` / `0x02 END` / `0x04 ENCODED`），通过 `FrameCodec` trait 默认提供原生与 `wasm32` 通用的纯 Rust `deflate-raw`。契约包括：`inner_already_encoded` 为真时跳过二次压缩；`outbound_chunking_enabled = false` 时仍支持单帧压缩 `0x07` 并拒绝超限单帧；解码严禁跨消息交错与序列中途翻转 `ENCODED` 位；`100 MiB` 解压硬上限防范压缩炸弹；完整重组后再验 UTF-8；提供 `reset()` 清理半包状态。超过 `256 KiB` 的异步压缩/解压卸载及 FIFO 刷新留由外层运行时承担。
- **`binary` 模块**：统一 `demux` 路由器与 6 类基于 `bytes::Bytes` 的零拷贝编解码器：
  - `terminal`（`0x01`–`0x08`）：2 字节头（`opcode`, `slot`），覆盖 `Output`、`Input`、`Resize`（`claim`/`update`）、`Snapshot`（仅保留 wire 声明）、`Restore`、`ReplayBegin`、`ReplayData`、`ReplayEnd`。
  - `file-transfer`（`0x10`–`0x12`）：覆盖 `FileBegin`（含 `u16 BE` 元数据长度）、`FileChunk` 与 `FileEnd`（严禁尾随字节）。
  - `plugin`（`0x20`–`0x22`，预留 `0x20`–`0x2f`）：覆盖 `Event`、`Output`、`Input`（含 `u16 BE` JSON 头）；载荷零拷贝直传不经 base64 JSON 往返，强制二进制值仅作顶层值发送而不得嵌套在 JSON 对象/数组内。
  - `host-route`（`0x30`）：`u16 BE` `routeIdLen`（`1..=256`）+ 严格 UTF-8 `routeId` + 原始内嵌载荷，保留完整 `100 MiB - 259` 空间。
  - `diff`（`0x40`–`0x42`，预留 `0x40`–`0x4f`）：`Begin`/`Bodies`/`End`，采用最多 8 字节的 LEB128 varint、严格 UTF-8 字符串、23 种高亮样式索引（`0..=22`）、run 长度总和精确校验、6 种错误码（`0..=5`）、禁尾随字节，并按 `256 KiB` 切批打包 `Bodies`。
  - `network-tunnel`（独立 WS）：固定 16 字节大端头（`version = 1`、`frameType` `1..=8`、`flags`、`streamId`、`payloadLength` 精确匹配、`reserved == 0`），完整覆盖 8 种帧类型（`Open`、`Opened`、`Data` ≤ `64 KiB`、`WindowUpdate`、`HalfClose`、`Close`、`Ping`/`Pong`）、12 种关闭原因（`0..=11`）与流控常量（初始流窗口 `512 KiB`、初始连接窗口 `4 MiB`、最大窗口 `0x7fffffff`、最大并发流 `256`）。
- **`project_config` 模块**：双层模型（`lyrel.json` 优先并兼容回退 `paseo.json`）——`ProjectConfigWire` 无损保留未知键与原始形态，`ProjectConfigWire::normalize()` 返回 `(ProjectConfigNormalized, Vec<ConfigWarning>)`，确保单一坏字段软降级而不阻断整份项目配置。
- **兼容地板与 `COMPAT(...)` 纪律**：以 Paseo `v0.22.4` 为兼容地板，不复刻远早于该版本且已废弃的运行时降级路径；所有保留的兼容垫片强制标注 `// COMPAT(<name>): added in ..., remove after ...`，登记已知到期窗口：`projectMetadataAgentTitle` 为 `2026-12-16`，`worktreeCli`、`scheduleEveryMs` 与 `github*`/`forge*` 兼容标记为 `2027-01-17`，`legacyExternalMcpPath`（`POST /mcp/agents`）与 `mcpServer*` 为 `2027-06-14`。
- **Golden Fixtures 契约**：维护脱敏且自包含的 Paseo `v0.22.4` 协议测试语料，使纯 Rust CI 无需 Node.js 或外部参考仓库即可长期校验字节级与 JSON 级兼容。

### 3. `lyrel-crypto` 密码学层架构与契约

- 保持纯 Rust、`wasm32`-clean 与零系统依赖，基于经过审计的密码学原语实现 `Noise_NK_25519_ChaChaPoly_SHA256`（prologue `paseo-relay-e2ee/1`）。
- 强制拒绝全零 DH 共享密钥；12 字节 ChaChaPoly nonce 固定为 4 字节全零前缀加 8 字节小端 `u64` 计数器（从 `0` 递增）；发送方同步预留 nonce 防止并发复用并在 `MAX_NONCE = 2^64 - 1` 时报错拒绝；接收方仅在 AEAD tag 验证成功后递增计数器。
- 握手加密载荷精确为 2 字节参数（`version = 0x01`，`flags` bit 0 为 `binaryCiphertext`，其余保留位置位即失败）；忽略未认证的外层 `capabilities`，客户端校验响应方不得扩大自身 offer 范围。
- 内置握手重试幂等转录本缓存：对完全相同的重传 `hello` 重发同一份 `ready` 且传输计数器持续递增不重置；对内容不一致的重传 `hello` 立即返回对应关闭码 `1008` 的协议错误。
- 实现 `protected-records` 分片与重组：`NOISE_MAX_MESSAGE_BYTES = 65535`、`NOISE_TAG_BYTES = 16`、`HEADER_BYTES = 6`、`LENGTH_PREFIX_BYTES = 2`、`MAX_CHUNK_DATA_BYTES = 65513`、`CHUNK_OVERHEAD_BYTES = 24`，严格限制重组帧上限以防范 OOM。
- 安全红线：**彻底移除 legacy NaCl `box` 与 `requireProtectedSecurity: false` 回退开关**；所有密钥材质在关闭或丢弃时执行 `zeroize` 且禁止写入任何日志。
- 提供 Paseo 兼容的 Ed25519 **Device** 认证签名原文（`paseo-device-auth/1\0{serverId}\0{daemonPublicKeyB64}\0{nonce}`）构造、签名与验签能力。

### 4. `lyrel-workflows` 零闭包工作流引擎架构与契约

- 保持纯 Rust、零闭包、零 `eval`、零 OS 依赖与 `wasm32`-clean，使客户端校验预览与服务端持久化执行共用同一套语义。
- 支持 5 类 `StepIR`（`agent`、`integration`、`wait_workflow`、`gate`、`sleep`）与纯数据 `ExprNode` 表达式求值器。
- 严格隔离业务 `outcome` 与引擎控制结果 `engineResult`（`timed_out`、`skipped`、`max_loops_exceeded`），保证 `engineResult` 永不落入 `*` 通配路由。
- 内置静态环安全性定理校验：移除所有满足 `maxLoops >= 1` 且带非自指 `onMaxLoopsExceeded` 的节点后，剩余子图必须为 DAG。
- 完整建模 4 种冲突策略（`signal`、`queue`、`ignore`、`cancel_previous`）与 YAML 编译器（支持多状态与单状态 **Hub** trigger 简写以及 `snake_case`/`camelCase` 键名）。
- 状态机推进核心仅通过窄存储、时钟与执行器 trait 与外部交互，不在 Slice 0 绑定 SQLite 或异步运行时。

### 5. `lyrel-native` 边界缝决策

- 保持独立 NSH 原生扩展 Workspace，按相对路径依赖 `lyrel-protocol` 与 `lyrel-crypto`；绝不向共享 crate 引入 `nsh-core`。
- 所有平台专属能力严格门控于非 `wasm32` 编译条件下；面向 TSX 的导出函数一律返回 `Result` 而非依赖 panic 捕获，兼容 Web 端 `panic = "abort"`。
- 承担编译期 `From` 映射职责，仅向 TSX 暴露窄领域 DTO Facade（`#[derive(JsObject)]` / `#[derive(PropEnum)]`），插件 RPC 与动态选项等开放载荷以 `JsonValue` 透传，避免 600 余条原始 wire 类型渗透至 TSX；生成声明为 TSX 侧唯一类型权威。
- 在 Slice 0 落地不信任 SVG 校验与清洗接口（对齐 `findSvgIconProblem`：拒绝 `<script>`、内联事件处理器、外部引用与畸形 XML），供 `ProviderIcon` 调用并在失败时安全回退通用图标。

### 6. NSH `0.11.0` 设计系统、Token、动效、图标、i18n 与 UI 控件层

- **语义主题 Token 与平台材质**：在 NSH 应用清单中成对定义浅/深色 32 个核心内置 Token（`background`、`foreground`、`card`、`popover`、`primary`、`secondary`、`muted`、`accent`、`destructive`、`border`、`input`、`ring`、`radius`、`chart-1`..`chart-5`、`sidebar*` 等）以及 Lyrel ADE 扩展语义角色（`success`/`warning`/`info` 及其 foreground、`diff-add`/`diff-remove` 及其 foreground、`mode-planning`/`mode-moderate`/`mode-dangerous`）。Windows 11 主窗声明 `backdrop: "window"`（对应 Windows 11 Mica，首帧生效）。严禁在主题定义以外出现裸 hex、RGBA/HSLA 或调色板类名；未来 **Plugin** 主题经 `setTheme()` 覆写同一 schema。
- **双目标交互家族密度**：Desktop/桌面 Web 采用紧凑指针密度（控件 `24`/`28`/`32pt`、图标 `14–16pt`、行高 `28–36pt`），次要行操作遵循 `isHovered || revealsWithoutHover` 且关键操作永远保留键盘路径与菜单入口；Mobile 采用触摸优先密度（iOS `44×44pt` / Android `48×48dp` 最小热区、正文 `>= 16pt`、`min-h-11` 行高并随 `fontScale()` 伸缩），禁用 hover-only 与 tooltip 依赖。无边框滚动边缘统一使用 `fadingEdgeLength={12}`。
- **动效 Token 与 `reduceMotion`**：在独立动效模块集中声明 `duration.instant` (`0ms`)、`duration.fast` (`120ms`)、`duration.normal` (`200ms`)、`duration.slow` (`320ms`)、`scale.pressed` (`0.97`)、`offset.popup` (`4pt`)、`spring.snappy` 及对应 `reduceMotion` 降级策略。所有动效仅使用 NSH 原生动画工具（transitions、springs、`LayoutAnimation`、`AnimatedValue`/`AnimatedRef`、`Shader`），严禁 JS 定时器帧循环。
- **`src/ui/` 三条红线与控件清单**：
  1. 业务表面只允许从 UI 层与基础布局原语（`View`、`Text`、`Scroll`、`List`）组合，严禁直接从 `nsh/base` 导入控件或在业务层覆盖颜色/圆角/字号；
  2. 每个控件必须 1:1 包装对应 `nsh/base` 原语并完整样式化所有可见 part（不得用 `Popover` 拼 `Select`、嵌套菜单必用 `Submenu`、不得用 `View` 拼 `Tabs`/`ToggleGroup`）；
  3. UI 层单向独立，严禁反向依赖页面或 store。
  - **直接 1:1 包装 `nsh/base` 的控件**：`Button`、`Input`、`Select`、`Combobox`、`Checkbox`、`Switch`、`RadioGroup`、`ToggleGroup`、`Tabs`、`Menu`、`ContextMenu`、`Submenu`、`Popover`、`HoverCard`、`Tooltip`、`Dialog`、`AlertDialog`、`Sheet`、`Collapsible`、`Accordion`、`Toast`、`Avatar`、`DataTable`、`Tree`、`Command`、`ShortcutInput`。
  - **基于基础原语与语义 Token 构建的组合控件**：`IconButton`、`Textarea`、`Field`、`Badge`、`StatusPill`、`Surface`、`ListItem`、`Separator`、`Empty`、`Skeleton`、`Spinner`。
  - 全部控件统一遵循 `variant`、`size`、正向形容词状态 prop 与单对象事件负载约定；`Field` 统一管理标签、控件、说明文字、内联错误、异步 pending 与防重复提交门控。
- **图标三件套**：
  - `Icon`：唯一 UI SVG 图标家族 **Lucide** 静态资产，语义 Token 着色，严禁使用文本符号或 emoji 充当 GUI 图标；
  - `FileIcon`：构建期离线预处理（色度收敛与安全清洗）的 `material-icon-theme` 静态 SVG 资产映射，零运行时 XML 解析，`wasm32` 干净兼容；
  - `ProviderIcon`：内置 **Provider** 与 **Usage source** 图标静态打包，不信任的远端或插件 SVG 经 `lyrel-native` 白名单校验清洗并安全回退通用图标。
- **国际化（`nsh/i18n`）**：维护英语（`en`）与简体中文（`zh-CN`）双语翻译词表并保持 100% 键名与 `%{param}` 编译期对等；全部 UI 文案严格遵循 `GLOSSARY.md` 权威术语。
- **UI Gallery 调试视图**：独立调试界面集中展示全部 `src/ui/` 控件在所有变体、尺寸、交互态（hover/pressed/focus/selected/disabled/loading/invalid）下的表现，支持浅/深色切换与 Normal / Reduced Motion 验收。

## Testing Decisions

### 测试原则

- 仅测试可观察的外部行为（输入、返回值、错误类型、用户可见状态与无障碍语义），不测试私有实现细节，不 mock `nsh/base` 或内部样式辅助函数。
- 全量测试须确定性、离线可复现：禁止依赖真实公网、禁止依赖本地 `~/.paseo` 与端口 `6767`、禁止使用固定 `sleep`（异步等待统一使用 `waitFor`/`waitUntil`）。
- 无头测试显式指定桌面 `platform: "windows" | "macos" | "linux"` 或移动端 `platform: "ios" | "android"` 及对应视口尺寸，统一采用 `role:`、`label:`、`id:` 等可访问性选择器。
- **诚实报告纪律**：无头测试通过绝不代表颜色、排版、材质或原生控件已正确渲染；UI Gallery 必须在宿主实机通过浅/深色与 Normal / Reduced Motion 截图核销 Finishing Checklist 与无障碍检查表，未验证平台明确标注未测。

### 两条已确认测试缝

1. **缝 1（复用现有缝）：NSH 无头应用与跨语言组件缝（`nsh/test` `open(...)`）+ 宿主 UI Gallery 实机验证**
   - **被测模块**：`src/ui/` 全套基础控件与组合控件、图标三件套（`Icon`、`FileIcon`、`ProviderIcon`）、`nsh/i18n` 双语词表、动效/主题接入，以及 `lyrel-native` 的 DTO Facade 与不信任 SVG 校验清洗导出。
   - **覆盖范围**：每个控件与浮层的 trigger → selection/submission → result；键盘导航（Tab/Arrow/Home/End/Enter/Space/Escape）与关闭回焦点；disabled/empty/loading/error/invalid 与 `Field` 防重复提交状态；Desktop 与 Mobile 视口密度契约；通过真实 `lyrel-native` 拒绝含 `<script>`/事件处理器/外部引用的非法 SVG 并回退通用图标；`en` ↔ `zh-CN` 实时切换；以及通过 `nsh run` 采集 UI Gallery 浅/深色与 Normal / Reduced Motion 截图，核销 `DESIGN.md` Motion Inventory 中的 `src/ui/ Core Controls` 行及 NSH Design Guides Finishing Checklist（`radius`、`typography`、`spacing`、`alignment`、`color`、`hover`、`pressed`、`states`、`motion`）与 Accessibility Checklist。
   - **先例**：复用仓库现有通过 `nsh/test` `open(...)` 驱动真实 TSX ↔ `lyrel-native` 跨语言交互的无头冒烟测试模式。

2. **缝 2（新建黑盒集成缝）：纯 Rust 共享层公开 API 契约缝（`cargo test --workspace`）**
   - **被测模块**：`lyrel-protocol`、`lyrel-crypto`、`lyrel-workflows`。
   - **覆盖范围**：
     - `lyrel-protocol`：基于自包含 Paseo `v0.22.4` Golden Fixtures 的信封/代表性 RPC 往返测试、`SkipUnknownVec` 列表裁剪与畸形已知变体拒绝、34 `CLIENT_CAPS` 与 159 `server_info.features` 完整性及 `NegotiatedSessionCaps` 不可重协商/本地不压缩规则、全部 6 类二进制帧（`terminal`/`file-transfer`/`plugin`/`host-route`/`diff`/`network-tunnel`）往返与非法输入拒绝、`FrameTransport` (`0x31`) 单帧直发/单帧压缩 `0x07`/多片/防二次压缩/禁交错/禁中途翻转 `ENCODED`/`100 MiB` 解压炸弹拦截/`reset()` 测试、`ProjectConfigWire::normalize()` 单字段软降级测试，以及静态审计测试（除 4 个 `browser_automation` 严格类型外无 `deny_unknown_fields`、`COMPAT(...)` 注解清单核对）。
     - `lyrel-crypto`：官方 `nk-25519-chachapoly-sha256.json` 测试向量 100% 校验、全零 DH 拒绝、加密参数协商与越界拒绝、重试转录本缓存与 `1008` 不一致拒绝、`protected-records` `65513 B` 分片重组/OOM 上限拦截、nonce 同步预留与防重放计数器验证、Ed25519 设备认证签名原文往返与验签失败路径。
     - `lyrel-workflows`：经由单一纯内存存储/时钟/执行器测试驱动覆盖 5 种 `StepIR`、纯数据 `ExprNode` 求值、业务 `outcome` 与 `engineResult`（绝不命中 `*`）隔离、静态环安全性 DAG 校验、4 种冲突策略以及 YAML 编译器多形态用例。
   - **先例**：对齐 Paseo `v0.22.4` 协议层演进测试、6 类二进制帧编解码测试与 Noise `NK` 测试向量套件。

### 双工作区与跨目标验证门禁

Slice 0 完成前必须全绿通过以下命令：

```bash
# 根 Cargo Workspace 与 wasm32 零系统依赖门禁
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo check -p lyrel-protocol -p lyrel-crypto -p lyrel-workflows --target wasm32-unknown-unknown

# NSH 原生扩展与客户端全量门禁
cargo fmt --manifest-path ext/lyrel-native/Cargo.toml --check
cargo clippy --manifest-path ext/lyrel-native/Cargo.toml --all-targets -- -D warnings
nsh check
nsh build
nsh test
nsh package --target web
```

## Out of Scope

- 原生后端二进制 crate（`lyrel-daemon`、`lyrel-terminal-worker`、`lyrel-cli`）的创建与实现（Slice 1/2/9 范围）。
- **Daemon** 运行时、SQLite 存储引擎、HTTP/WS 服务中间件、认证限流、Directory Sync 与 `mock`/真实 **Provider** 适配（Slice 1–2 范围）。
- 独立进程 **Terminal worker** 与 Headless VT 回放引擎（Slice 2 范围）。
- 业务应用壳层（`DockArea`、`SplitView`、自绘 `TitleBar`、三栏手势、全局 **Sheet** 栈）、路由、命令总线、全局 store、`HostRuntimeController`、`ReplicaCache`、`SecureStore` 与 `LocalTransport`（Slice 1 范围）。
- Agent Timeline、**Composer**、**Explorer sidebar**、`DiffView`、`Editor`、**Forge** PR/MR 面板（Slice 1/3 范围）。
- **Relay** 运行时、QR 配对 UI、**Connected host** 多路复用、**Hub** 出站集成与 `network-tunnel` 运行时（Slice 4 范围）。
- 外部 MCP Server、内置隧道与 11+3 **Usage source** 监控（Slice 5 范围）。
- 内置浏览器原生 `WebView` 封装、Scripts/Services/Schedules 运行时与 **Workflow** 管理 UI（Slice 6 范围）。
- 语音采集/播放 `AudioEngine` 与 Dictation / Realtime Voice（Slice 7 范围）。
- **Plugin** 子进程运行时、SDK、`nsh/extensions` / `HtmlFrame` UI 承载与 Registry（Slice 8 范围）。
- 推送通知、Onboarding、自托管 Web SPA 服务托管、Docker 镜像、桌面打包/自动更新及替换占位应用 ID `com.example.lyrel`（Slice 9 范围）。
- Legacy NaCl `box` 协议与 `requireProtectedSecurity: false` 回退开关（永久移除）。
- 远早于 Paseo `v0.22.4` 且无现有运行时的历史兼容降级路径。
- NSH TUI 交互目标。
- 原地读取、修改、重启或共享 `~/.paseo` 与端口 `6767`。
- 直接运行 Node.js 或原样执行 `@getpaseo/plugin` React Native 插件包。

## Further Notes

- **架构决议锁定**：Slice 0 必须严格遵循 ADR-0001（全栈 Rust + Paseo Wire 兼容 + 隔离目录/端口）、ADR-0002（混合 NSH 客户端 + 单一多角色后端二进制方向）与 ADR-0005（双工作区隔离 + 纯 Rust 协议缝）。
- **版本锁定**：保持 NSH `0.11.0` 与 Rust edition `2024` 不升级；不作为 Slice 0 的副作用更改 `com.example.lyrel`（留待 Slice 9 发布前经用户确认后替换）。
- **Motion Inventory 核销**：Slice 0 完成后，仅核销 `DESIGN.md` Motion Inventory 中的 `src/ui/ Core Controls` 一行；其余业务屏幕行保留至 Slice 1/3/4/5/6/7 对应切片验收。
- **分支与语言治理**：在独立 `feature` 分支实施 Slice 0，一分支一 PR，仅使用 **squash and merge** 保持线性提交历史；Git commit、PR、Issue 与面向仓库的英文文档使用英文，本地 `.scratch/` 工作文档使用简体中文。
- **上游问题追踪**：若在 `src/ui/` Gallery 实机测试或 `nsh package --target web` 中发现 NSH `0.11.0` 的真实缺陷，仅在具备最小复现时记录为独立跟踪项，不在 Slice 0 中通过侵入式 hack 绕过。

## Comments

- **2026-12-26 验收收口**：全部 12 张 Slice 0 ticket 均已在本地集成分支 `feat/slice-0-foundation` 完成实现、合并前人工 diff 审查与核销（`resolved`）；完成基于 `main` 的双轴 `code-review`（Standards / Spec）并合入 `ticket/code-review-fixes`（`00d05aa`）。
- **验证证据**：6 项静态架构边界审计全部零违规；双工作区、`wasm32-unknown-unknown` 与 Web 打包全部 10 项门禁均 exit `0`（`cargo test --workspace` 56/56、`nsh test` 57/57、`nsh package --target web` 7.6 MB）。
- **实机视觉验收**：已在当前宿主 Windows 11 上通过 `nsh run --target windows` 采集并审查浅/深色 × 正常/减弱动效 UI Gallery 截图（含修复 `Button` 选中+悬停对比度问题并复检确认），已更新 `DESIGN.md` Motion Inventory `src/ui/ Core Controls` 行；macOS / Linux / iOS / Android / Web 浏览器实机视觉验收未测。
- **范围与 Git 边界**：保留占位应用 ID `com.example.lyrel` 未改动；未触碰本机 `~/.paseo` 与端口 `6767`；未推送远端、未创建 GitHub PR。
- **收尾合入 `main`**：已通过 squash merge 合入本地 `main`（提交 `a9e290a` / `a9e290aa6871bf56d5f3302322a1e5354df104d8`）；已清理 `feat/slice-0-foundation`、全部临时 worktree / `ticket/*` 分支及未跟踪的 `ext/lyrel-native/Cargo.lock`；本 spec 与全部 12 张 Slice 0 ticket 均保持 `resolved` 关闭状态。
