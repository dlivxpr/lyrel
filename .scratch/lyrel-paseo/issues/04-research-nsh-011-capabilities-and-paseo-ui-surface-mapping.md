# NSH 0.11.0 全平台组件能力边界与 Paseo 客户端全界面映射调研

Type: research
Status: resolved

## Question

逐行核查本地 `.nsh/types/`（唯一 API 权威）与 `paseo/packages/{app,desktop,expo-two-way-audio}`，盘点 NSH `0.11.0` 高杠杆原语的精确 Props/Events/平台限制，产出 Paseo 全客户端界面与 Settings 矩阵（8 个 Client + 12 个 Host 分区）到 Desktop / Mobile / Web 的映射表，并实证所有需 `ext/lyrel-native` 或平台扩展补齐的能力缺口。

## Answer

- **完整调研报告**：[04-nsh-011-capabilities-and-paseo-ui-surface-mapping.md](../research/04-nsh-011-capabilities-and-paseo-ui-surface-mapping.md)（共约 4.5 万字符，每项 API 均标注 `.d.ts` 行号）。
- **高杠杆原生原语（免重造）**：`DockArea`（内置拖拽分屏、Zoom、`<600pt` 自动折叠抽屉/Sheet）、`SplitView`、`ResizablePanelGroup`、`NavStack`/`NavPage`、`Tabs`、`Terminal`（VT/ANSI，无 PTY）、`DiffView`（多文件 patch + 行内词级高亮 + Review `annotations` 槽位）、`Editor`（虚拟化、折叠、查找、LSP 钩子）、`RichEditor`（ProseMirror 级 `withMention` + 多 key `suggestion` + Markdown 导出）、`TextView`（`options.streaming: true` + `renderCodeBlock`/`renderMath`）、`Tree`、`List`（`maintainVisibleContentPosition` + `onLoadMoreAtStart`）、`Command`、`Sheet`、`Select`、`Menu`/`ContextMenu`/`Submenu`、`Popover`/`HoverCard`/`Tooltip`、`nsh/base/plot`、`nsh/desktop`（`Window`/`TitleBar`/`Tray`/`GlobalShortcut`/`Application`/`FileDialog`）、`nsh/mobile`（`TabBar`/`InputAccessoryView`/`BackHandler`/`Haptics`）、`nsh/updater`、`nsh/extensions` 与 32 个 `nsh/tokens` 语义 token。
- **关键平台语义差异**：`nsh/desktop` 的 `isAvailable` **窄于** `platform.desktop`（仅原生桌面 OS 为 `true`，浏览器/TUI 为 `false`）；`singleInstance` 与 `Tray` 已内置（且核实 Paseo `packages/desktop/src` 实际上并未实例化 Electron `Tray`）；`Storage` 为明文 KV 且上限 `5 MB`；`net` 仅支持 TCP（上限 32 条），无 Unix socket / Windows named pipe。
- **必须由 `ext/lyrel-native` / `#[native_components]` 补齐的实证缺口**：
  1. **In-app Browser 完整能力**：NSH `WebView` 无多 Profile Cookie 分区、无 SOCKS5 代理、无 `window.open` popup 隔离、无 guest 键盘拦截；`sendInput` 当前**仅 macOS** 且不支持 modifier/右键/双击。
  2. **全双工音频采集/播放与 AEC**：`AudioPlayer`/`Sound` 仅播放，无麦克风录音与回声消除。
  3. **Mobile 相机扫码**、**系统 Keychain + Ed25519/X25519 密钥对**（LLRT 无 `SubtleCrypto`）、**APNs/FCM 远端推送 Token**（`Notifications` 仅本地）、**SQLite/IndexedDB `ReplicaCache`**、**本地 Daemon 托管与 Unix Socket / Named Pipe / SSH 隧道**、**Mermaid/KaTeX 图表公式渲染**与 **KeepAwake**。
- **重大插件运行时差异**：NSH 仅支持 QuickJS 签名扩展包（`nsh/extensions`），无 DOM/React，印证 [ADR-0004](../../../docs/adr/0004-rust-builtins-and-lyrel-native-plugin-contract.md) 不兼容旧 Paseo RN 插件包的方向。
