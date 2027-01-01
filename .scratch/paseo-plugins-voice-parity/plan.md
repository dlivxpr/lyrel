# Lyrel 插件系统与语音听写 Paseo 深度对齐方案（阶段 0 全景审计与切片计划）

> 隔离约束：严禁修改 `~/.paseo` 或干扰 `6767` 端口；Lyrel 仅使用 `~/.lyrel` 与 `6789` 端口。
> 前台约束：阶段 0–1 优先完成所有无需 `cua-driver` 前台抢占焦点的代码、测试与构建工作；阶段 2 独立 Auditor 使用 `cua-driver` 操作桌面窗口前必须先向用户申请并获批准。

---

## 一、全景源码审计与差异清单（Paseo vs Lyrel）

### 1. 插件系统运行时与 SDK 差异

| 维度 | Paseo 基准（`paseo/packages/*`） | Lyrel 现状（`crates/*`, `ext/*`, `src/plugins/*`） | 差异与断链结论 |
| --- | --- | --- | --- |
| Manifest 与清单 | `paseo-plugin.json`（含 `id`, `requirements.paseo`, `build`） | `lyrel-plugin.json`（`crates/lyrel-protocol/src/plugin_manifest.rs`），支持 `id`, `version`, `lyrel`, `server`, `client`, `build`（纯 argv）, `settingsSchema`, `actionsSchema` | **基础完备**；缺少供动态安装插件在零 `eval` 客户端直接加载的结构化 `client.contributions`（或等效客户端声明清单）字段 |
| 服务端编译与进程 | Node 子进程 + esbuild 编译 `index.server.ts` + `evalBundle`，支持 `@getpaseo/plugin/server` | `PluginRuntimeService`（Rust）以 `shell: false` 启动原生可执行文件 `manifest.server` + `lyrel-plugin-sdk` 长度前缀 IPC（`0x01` JSON / `0x02` 二进制） | **设计方向正确，但缺开箱即用链路**：缺少 `AgentTool` 注册/执行桥接、缺从本地源码/示例目录直接构建并运行的完整本地插件包、`get_plugin_catalog` 未下发客户端贡献描述 |
| 客户端加载与同步 | Daemon `plugin.catalog.get` 下发编译后 `index.client.js`，App 通过 `evaluatePluginSource`（`paseo-plugin://` 错误栈隔离）在 RN 运行时动态求值并支持热重载/卸载 | `ShellWindow.tsx` 仅启动时调 `activateSignedExtensions()`（只读构建期 `nsh/extensions`）；`PluginBundleCache`（SQLite/IDB）与 `HostApi` 已存在，但 **TSX 侧从未消费 Daemon Catalog 动态加载/重载/卸载插件** | **严重断链**：Settings 页安装/启用/重载/卸载本地插件后，客户端 UI 完全不会动态出现、刷新或卸载 |
| 插件管理 UI（Gallery / Settings） | `PluginsScreen`（Installed / Browse / Detail）与 `Settings > Plugins`（Enable/Disable/Reload/Required/Logs/Settings/Install source/Dir） | `PluginsGalleryScreen.tsx` + `PluginsSettingsSection.tsx` + `PluginDetailView.tsx` + `PluginLogsDrawer.tsx` 已实现核心界面 | **部分缺失**：Settings 页本地目录安装缺少“仓库示例插件一键填入/选择”或快速验证体验；启用/禁用/重载后未联动触发客户端 `PluginHostSync` 立即刷新 UI；缺少插件自身注册 `SettingsScreen` 在 `Settings > Plugins` 下的渲染入口 |
| 隔离与权限模型 | `pluginsEnabled` 开关 + `plugin:<id>` 服务账号 + `required` fail-closed + RPC `permissions` | Daemon 侧 `pluginsEnabled`、`plugin:<id>`、`required`、`PluginLogStore` 脱敏、`PluginSvgCache`、`HtmlFrame` CSP 已完成 | **客户端错误边界需补齐**：动态插件渲染、事件回调、异步 RPC 异常隔离以及卸载后残留清理（slots / themes / i18n / commands / subscriptions）需形成端到端闭环 |

### 2. 插件 UI 贡献点与生命周期钩子核对矩阵

| 贡献点 / 钩子 | Paseo API（`paseo-plugin`） | Lyrel 现有注册表 / 宿主渲染状态 | 差距（Slice B 需补齐） |
| --- | --- | --- | --- |
| Screen（独立页面） | `addScreen` + `openScreen({ screenId, params })` | `slots.ts` `registerPluginScreen` + `AppShell.tsx` `PluginScreenHost` 已接 | 补齐动态插件导航调用（`openScreen` / `openPanel` / `openAgent` / `openWorkspace`） |
| Sidebar Header Item | `addSidebarHeaderItem` | `slots.ts` 有 `slot: "header"`，**`Sidebar.tsx` 未渲染 `dedupedSidebarEntries("header")`** | 必须在 `Sidebar.tsx` 顶部渲染 Header items |
| Sidebar Footer Item / Icon | `addSidebarFooterItem` / `addSidebarFooterIcon` | `Sidebar.tsx:2184` 已渲染 `dedupedSidebarEntries("footer")` | 对齐 icon 呈现模式与多主机去重提示 |
| Sidebar View（替换列表） | `addSidebarView` + `Settings > Sidebar` 切换 | `Sidebar.tsx:2094` 仅在列表底部额外渲染按钮，**未支持替换主列表及在 Settings > Sidebar 选择** | 对齐 `sidebarView` 切换（替换工作区列表 / 恢复默认 + Settings > Sidebar 选择器 + `toggle/select` API） |
| Workspace Row Badge | `addWorkspaceRowBadgeItem` | `Sidebar.tsx:992` 已接入 `resolveWorkspaceRowPluginBadge` | 验证样式与禁用/卸载清理 |
| Workspace / Agent / Explorer / File Panel | `addWorkspacePanel`, `addAgentPanel`, `addFilePanel` | `WorkspaceScreen.tsx` 已接 `workspace` / `side` 面板与 `PluginPanelHost` | 补齐 **`agent` 上下文面板**、**Explorer 面板位置**、**`fileTakeover` 文件接管自动打开**与 `tab.state` 持久化隔离 |
| Workspace Header Button | `addHeaderButton`（`update` / `remove`） | `deep_slots.ts` 仅定义了 `composerHeaderButton`（放在 Composer 上方），**工作区顶部 Header 无插件按钮槽** | 新增工作区 Header Button 槽并渲染于 `WorkspaceScreen.tsx` Header（支持 action/menu/popover 及 `update/remove`） |
| Composer Pill / PillItem / Item | `addComposerPill`, `addComposerPillItem`, `addComposerItem` | `ComposerPluginSlots.tsx` 已渲染于 `RichComposer.tsx` 上方 | 补齐 `useComposer` 语义（读取/修改 prompt、model/mode/options/metadata、focus、响应式溢出收纳），确保不污染空白间隙 |
| Chat Footer Item | `addChatFooterItem` | **完全缺失**（`slots.ts`/`deep_slots.ts`/`AgentTimeline.tsx` 均无） | 新增 `registerPluginChatFooterItem` 并渲染在 `AgentTimeline.tsx` 对话底部（turn status 之前） |
| Command Center / Action / Keybinding | `addCommandCenterItem`, `addAction`, `addKeybinding` | `commandBus` 已接入 `CommandCenter.tsx` | 补齐 `Settings > Shortcuts` 展示与重绑定持久化、`action` scope 支持、快捷键显示 `<Shortcut />` |
| Client Slash Commands | `addSlashCommand`（`workspace` / `agent` scope） | `RichComposer.tsx:947,1037` 已接入 `listPluginSlashCommands` | 传递真实 `hostId`、支持带参数 `/cmd args` 解析与执行反馈（不再硬编码 `hostId: null`） |
| Markdown Matchers | `addMarkdownMatcher` | 仅 `RichComposer.tsx:2409` 匹配草稿文本；**`AgentTimeline.tsx` / `TextView` 未渲染聊天消息匹配** | 在 `AgentTimeline.tsx`（及 Markdown 文本渲染路径）接入安全正则匹配与点击动作 |
| New Workspace Items | `addNewWorkspaceItem` | `ProjectWorkspaceDialogs.tsx:1315` 已接入 `NewWorkspacePluginItems` | 确认 `useNewWorkspace` 字段（branch/base/isolation/metadata）同步到新建请求 |
| Attachment Sources | `addAttachmentSource` | `RichComposer.tsx:2383` 已接入 `AttachmentSourcesPluginList` | 确认可序列化 icon 校验、选区注入与清理 |
| Settings Screen | `addSettingsScreen` | `slots.ts` 有 `isSettings: true`，**`SettingsPage.tsx` 未渲染任何插件设置页** | 在 `SettingsPage.tsx` 左侧导航 / `Settings > Plugins` 下渲染所有插件注册的 Settings screens |
| Themes | `addTheme`（light / dark palette） | `themes.ts` 有 `registerPluginTheme` / `applyPluginTheme`，**`AppearanceSection.tsx` 完全未展示插件主题** | 在 `AppearanceSection.tsx` 列出并可应用/切换插件主题，卸载后自动回退 |
| Timeline Transformer / Renderer | `addTimelineTransformer`, `addTimelineRenderer` | `AgentTimeline.tsx:244,1549` 已接入 `applyPluginTimelineTransformers` 与 `TimelinePluginCard` | 验证流式更新、`64 KiB` 负载上限与异常隔离 |
| Code Block Renderer | `addCodeBlockRenderer` | `AgentTimeline.tsx:827,1387` 已接入 `PluginCodeBlock` | 验证 `streaming` / `complete` 阶段、回退默认代码块 |
| 27 个服务端生命周期钩子 | `server.addHook(...)`（含 `agent.open.before` `tools`/`mcpServers`/`appendSystemPrompt` 等） | `crates/lyrel-daemon/src/plugins/hooks.rs` 定义了全部 27 个钩子并在 `agent_manager.rs` / `ws_transport.rs` / `access.rs` / `terminal_service.rs` / `workspace_scripts.rs` 中分发 | 逐一核对阻断/修改/警告/超时语义与 `AgentTool` 执行链路完整性 |

### 3. 语音与听写全链路差异（Paseo vs Lyrel）

| 环节 | Paseo 基准 | Lyrel 现状 | 差距（Slice C 需补齐） |
| --- | --- | --- | --- |
| 麦克风采集与系统权限 | `AudioEngine` (`startCapture` / `onCaptureData` / `onVolumeLevel` / `onInterruption`)，真实请求麦克风权限并实时推流 | `ext/lyrel-native/src/audio_engine.rs` 已用 `cpal` 实现桌面采集 + `AudioEngine::create_synthetic()`；**但 `createHostApiDictationAdapter` 与 `HostRuntime` 从未调用 `AudioEngine` 采集！** | **核心断点**：点击 Mic 后 `next_seq` 恒为 0，`finishDictation` 直接取消并无结果。必须将 `AudioEngine` 真实采集（不可绕过系统权限检查）及可控 mock/synthetic 管线接入 `HostRuntime` / `DictationAdapter` |
| STT 转写引擎/后端 | 1) 本地 `sherpa-onnx`（Parakeet STT + Silero VAD）；2) OpenAI `/audio/transcriptions` | 1) `OpenAiSpeechProvider`（`openai.rs`）已实现，支持任何 OpenAI-compatible 端点；2) `--speech-worker`（`local_worker.rs`）为 `sherpa-onnx-stub`，`models.rs` 为 `UnconfiguredDownloadSource` | 确立双轨 STT 后端（详见第三节）：OpenAI-compatible（含本地 Whisper/Speaches 服务）+ 可配置本地 worker/CLI（`LYREL_SPEECH_STT_CMD` / `sherpa-onnx` 边界），缺模型或权限被拒时清晰报错与引导 |
| 听写状态机与录音静音 | `idle -> recording -> paused -> uploading -> failed/empty`，录音期间自动 `outputMute` | `dictationStore.ts` 已实现 `idle -> requesting_permission -> recording -> finalizing -> idle/error`，`SpeechSettingsSection` 有 `muteAudioWhileDictating` 开关但 **未联动静音输出** | 补齐 `empty`（无有效音频/无转写）提示、录音期间输出静音联动、录音波形 (`AudioLevelMeter`) 实窗驱动、取消时立即丢弃晚到 `final` |
| 光标插入与焦点衔接 | 在当前光标/选区处插入文本，自动处理前后空格衔接并恢复焦点 | `RichComposer.tsx:568` `injectDictatedText` 直接调用 `activeRef.insertText(text)`，**未处理前后空白拼接与选区边界** | 对齐智能空格衔接、在光标中间插入而非覆盖全段、自动聚焦并触发草稿持久化 |
| 设置页与模型管理 | `Settings > Voice`（Dictation 开关、Mute audio、Speech-to-text provider、Voice mode、Listening/Speaking） | `SpeechSettingsSection.tsx` + `SpeechProviderSheet.tsx` 已实现 UI 骨架 | 验证 OpenAI Base URL / API Key / Model 保存热切换、Local 模型状态与错误提示、权限拒绝引导 |

---

## 二、Lyrel 拟采用的插件机制方案（供用户审查确认）

### 1. Lyrel 拟采用的插件机制（遵循 NSH 最佳实践，不兼容 Paseo 插件格式）

Lyrel 是 **TSX（QuickJS/Web）+ Rust nshm（`lyrel-native`）+ Rust Daemon（`lyrel-daemon`）** 架构，**严禁使用 `eval` / `new Function` 动态执行外部 JS**，也不存在 React Native / Node 客户端运行时。因此 Lyrel 采用 **“Rust 独立子进程服务端 + 零 `eval` 声明式/扩展双轨客户端 + Host 实时状态同步”** 的 NSH 原生插件机制：

1. **包结构与清单（`lyrel-plugin.json`）**：
   - 每个插件为一个独立目录（支持本地目录安装、Git 仓库安装与 Open Registry 安装），根目录包含 `lyrel-plugin.json`（校验 ID、SemVer 范围、禁用 21 个内置保护 ID、纯 argv `build` 命令与路径防逃逸）。
   - **服务端入口**（可选或必选）：原生可执行文件（由 `lyrel-plugin-sdk` 编写并编译，或本地示例插件），通过 `stdin/stdout` 长度前缀帧协议（`0x01` JSON 控制帧 + `0x02` 零拷贝二进制帧）运行于受控隔离进程（`shell: false`，`ManagedProcessLedger` 托管，`plugin:<id>` 服务账号隔离）。
   - **客户端贡献入口**（`client.contributions` / `client/contributions.json`，SHA-256 校验并在 `PluginBundleCache` 中持久化缓存）：采用**零 `eval` 的结构化贡献描述**（Themes 语义 token、i18n 词典、Screens/SettingsScreens、Sidebar header/footer/view、Workspace/Agent/Explorer/File Panels、Workspace Row Badges、Workspace Header Buttons、Composer Pills/Items、Command Center/Actions/Keybindings、Slash Commands、Markdown Matchers、Chat Footer Items、Timeline Renderers/Transformers、Code Block Renderers），由宿主使用 `src/ui/` 组件树声明式渲染；需要复杂自定义可视化/画布的面板可嵌入严格 CSP 隔离的 `HtmlFrame`（WebView + 签名校验 `postMessage` ↔ 插件 Daemon RPC 桥）。
   - **构建期原生扩展通道**（`nsh/extensions` + `activateInProcessPlugin`）：与上述动态插件共用同一套 `LyrelPluginClientApi` 与 `slots.ts`/`deep_slots.ts`/`themes.ts`/`i18n.ts` 注册表。
2. **动态加载、热重载与卸载闭环（`PluginHostSync`）**：
   - 应用启动连接 Host 后（以及每次 `enable` / `disable` / `reload` / `remove` / `pluginsEnabled` 变更后），客户端 `PluginHostSync` 同步 `listPlugins()` 与 `getPluginCatalog()`：
     - **启用 / 安装**：校验 `client_contributions` 与 API 版本 → 注册全部客户端贡献点 → 绑定到对应 `hostId` 的 RPC/订阅通道。
     - **热重载**：Daemon 侧原子重建/重启新实例（失败保留旧健康实例），成功后客户端先按 `pluginId` 执行全量清理（注销 slots、themes、i18n、commands、keybindings、活跃 RPC 订阅），再加载新版本贡献，确保零状态/监听器泄漏。
     - **禁用 / 卸载**：立即注销客户端全部贡献点（界面零残留），并保留 `<LYREL_HOME>/plugin-data/<pluginId>` 数据目录。
3. **错误隔离**：
   - 服务端崩溃/超时不拖垮 `lyrel-daemon`（仅 `required: true` 触发 fail-closed）；
   - 客户端每个插件的激活、渲染、回调、正则匹配均包裹在独立错误边界中，单个插件抛错只展示受控错误卡片并记录到插件脱敏日志，绝不白屏或崩溃宿主窗口。

### 2. 该方案与 Paseo 插件机制的异同

| 对比维度 | Paseo 插件机制 | Lyrel 拟采用方案 |
| --- | --- | --- |
| **相同点** | • 均采用 Daemon-first 托管（`pluginsEnabled` 全局信任闸门 + `required` 策略）<br>• 均支持本地目录 / Git / Open Registry 安装、原子重载、保留数据卸载<br>• 均采用同一套前端 UI 贡献点语义（Sidebar/Panel/Composer/Command Center/Slash/Theme/Settings/Timeline）与 27 个生命周期钩子<br>• 均支持 RPC + 独占订阅 + Top-level 二进制流 + 脱敏日志 | 语义与用户体验**深度对齐** |
| **不同点** | • **语言与运行态**：Node 子进程 + esbuild 实时编译 TS/TSX；客户端通过 `new Function` + `paseo-plugin://` 在 RN/Hermes 求值任意 JS Bundle<br>• **兼容目标**：基于 `@getpaseo/plugin` npm 包生态 | • **纯 Rust + NSH 原生**：服务端为 `lyrel-plugin-sdk` 原生子进程（不依赖 Node 运行时）；客户端严格遵守 NSH 零 `eval` / QuickJS 安全红线，动态插件通过 SHA-256 校验的结构化贡献描述 + `src/ui/` + 沙盒 `HtmlFrame` 驱动，不兼容 Paseo npm/JS 插件包 |

### 3. 该方案与 Lyrel 目前已有插件机制的异同

| 对比维度 | Lyrel 目前已有机制 | 本方案升级点（保留与改造） |
| --- | --- | --- |
| **复用保留** | • `lyrel-daemon/src/plugins/*`（进程监管、27 钩子、RPC/订阅、Git/Registry/Dir 源、日志、通知）<br>• `lyrel-plugin-sdk` 基础框架<br>• `ext/lyrel-native`（`PluginBridge`, `PluginBundleCache`, `PluginSvgCache`）<br>• `src/plugins/`（`slots.ts`, `deep_slots.ts`, `themes.ts`, `i18n.ts`, `html_frame.tsx`, `PluginsGalleryScreen`, `PluginsSettingsSection`） | **全部保留并复用**，不推倒重来 |
| **核心补齐与改造** | • 目前 `ShellWindow` 仅调用构建期 `nsh/extensions`，**完全没有连接 Daemon Catalog 动态加载插件 UI**<br>• 目前缺少 `client_loader.ts` 与 `host_sync.ts`，安装/重载/卸载本地插件在前端无感知<br>• 缺少 `AgentPanel`、`ExplorerPanel`、`HeaderButton`、`ChatFooterItem`、`SidebarHeader`、`SidebarView` 切换、`Settings > Plugins` 贡献页、`Appearance` 插件主题接入 | • 新增 **Daemon-Synced Client Contribution Loader & HostSync**（零 `eval` 声明式贡献 + `PluginBundleCache` 缓存 + 一键热重载/清零卸载）<br>• 补齐全部缺失的 UI 宿主挂载点与 `lyrel-plugin-sdk` 高层接口<br>• 落地仓库本地示例插件 + 随机选取的 **2 个 `paseo.sh/plugins/all` 复现插件**作为活体验证 |

---

## 三、语音与听写全链路方案（Slice C 技术决策）

1. **麦克风采集与权限门禁**：
   - 在 `ext/lyrel-native` 与 `src/voice/dictationStore.ts` 中打通 `AudioEngine`（桌面端 `cpal` 真麦采集，16 kHz PCM16LE mono）→ `HostRuntime.sendDictationPcmBase64` → Daemon `DictationStreamManager`。
   - **权限红线**：`AudioEngine.start_capture` 直接经由系统音频栈请求/校验麦克风权限，遇系统拒绝严格映射为 `permission_denied` / `ERR_ACCESS_DENIED` 并显示引导（桌面提示检查系统隐私设置，移动端展示 `AppSettings` 跳转），**绝不绕过系统权限检查**。
   - **双轨可测试性**：当真实环境无物理麦克风或不可采集时，保留/暴露显式可控的 `AudioEngine.createSynthetic()` 合成/mock 音频管线，通过相同 `dictation_stream_start -> chunk -> finish -> partial/final` 协议流验证全链路与实窗 UI 状态机。
2. **转写引擎 / STT 后端方案**：
   - **云端 / 兼容服务通道**：`OpenAiSpeechProvider`（`/audio/transcriptions`）支持 OpenAI Whisper API 及任何兼容 OpenAI API 的本地 STT 服务（如本地 `whisper.cpp server` / `faster-whisper`），支持在 `Settings > Voice` 中热配置 `openaiBaseUrl`、`openaiApiKey`、`openaiSttModel`。
   - **本地隔离 Worker 通道（`--speech-worker`）**：保留进程隔离边界，增加可配置外部本地 STT 命令/Worker 钩子（`LYREL_SPEECH_STT_CMD` / `$LYREL_HOME/speech/models` 检查），在具备本地模型与运行时（或测试 mock worker）时直接完成离线转写；当本地运行时或模型未就绪时，诚实返回结构化 `model_not_downloaded` / `sherpa_runtime_unavailable` 错误并在 UI 给出清晰引导，绝不静默伪造转写文本。
3. **光标插入与输出静音**：
   - `RichComposer.injectDictatedText` 读取选区前后字符，按需自动补前导/尾随空格，在**当前光标位置**精确插入（替换选中文本）并保持焦点与草稿持久化。
   - 听写启动时读取 `lyrel.voice.muteAudioWhileDictating`，按需静音/恢复应用音频输出。

---

## 四、共享基线与互不重叠切片计划

> 流程：用户审查确认插件方案 → 总控先落地**共享基线** → 并发派发 **切片 A / 切片 B / 切片 C**（文件严格独占，0 冲突）→ 独立 **Auditor** 申请前台权限后串行实窗 E2E 验收 → 全部 0 FAIL 后全量回归交付。

### 阶段 0.5：共享接口基线（并发开工前总控统一落地）
- `crates/lyrel-protocol/src/plugin_manifest.rs` & `crates/lyrel-protocol/src/session/plugins.rs`：扩展 `PluginClientContributions` / `client_contributions` 结构化清单 DTO 与 catalog 传输字段（保持向后兼容）。
- `crates/lyrel-plugin-sdk/src/`（`lib.rs`, `protocol.rs`, `extensions.rs`, `context.rs`, `hooks.rs`, `runtime.rs`）：冻结 `AgentTool` 辅助宏/trait、`LyrelHandle` 便捷方法（timeline append / workspace / agent 查询）及本地插件构建清单约定。
- `ext/lyrel-native/src/slice8_dto.rs` & `ext/lyrel-native/src/host_runtime.rs`（仅 plugin catalog DTO 透传字段，之后对 Slice A/B 冻结）。
- `src/plugins/slots.ts`, `src/plugins/deep_slots.ts`, `src/plugins/index.ts`：补齐并冻结 `PluginChatFooterItemContribution`、`PluginWorkspaceHeaderButtonContribution`、active `sidebarView` 状态控制及统一 `unregisterPluginSlots`/`DeepSlots` 签名。

### 切片 A：插件运行时与 SDK（Builder A 独占文件）
- **独占文件**：
  - `crates/lyrel-daemon/src/plugins/{mod.rs,process.rs,store.rs,sources.rs,registry.rs,rpc.rs,settings.rs,logs.rs,notifications.rs}`
  - `crates/lyrel-daemon/src/ws_plugin_rpc.rs`, `crates/lyrel-daemon/src/ws_authentication_rpc.rs`
  - `crates/lyrel-plugin-sdk/{examples/*,tests/*}`
  - `ext/lyrel-native/src/{plugin_bridge.rs,plugin_bundle_cache.rs}`
  - `src/plugins/{extensions_runtime.ts,frozen_state.ts,i18n.ts,themes.ts,html_frame.tsx,client_loader.ts,host_sync.ts}`
  - `src/plugins/ui/*`（`PluginsSettingsSection.tsx`, `PluginsGalleryScreen.tsx`, `PluginDetailView.tsx`, `PluginLogsDrawer.tsx`, `PluginsDirectoryView.tsx`, `plugin_ui_client.ts`, `PluginIconBadge.tsx`, `markdown_sanitize.ts`）
  - `src/pages/ShellWindow.tsx`（接入 `PluginHostSync`）
  - 测试：`crates/lyrel-daemon/tests/slice8_*.rs`, `src/plugins/plugin_runtime.test.tsx`, `src/plugins/ui/plugins_ui.test.tsx`
- **核心交付**：
  - 完善插件发现、本地目录/示例插件/Git 安装、启用/禁用、原子热重载、数据保留卸载；
  - 实现 `client_loader.ts` + `host_sync.ts`（将 Daemon 下发的 `clientContributions` 经 `PluginBundleCache` 校验并实时注册/重载/卸载到客户端，零 `eval`）；
  - 补齐 `lyrel-plugin-sdk` 异常崩溃隔离、RPC/订阅双向通信、权限检查与回归测试。

### 切片 B：插件 UI 贡献点与生命周期钩子（Builder B 独占文件）
- **独占文件**：
  - `crates/lyrel-daemon/src/plugins/hooks.rs`, `crates/lyrel-daemon/src/{agent_manager.rs,workspaces.rs,worktrees.rs,terminal_service.rs,workspace_scripts.rs,access.rs}`（仅钩子与 AgentTool 挂载对齐）
  - `src/plugins/{PluginPanelHost.tsx,ComposerPluginSlots.tsx,TimelinePluginCard.tsx,PluginCodeBlock.tsx}`
  - `plugin-examples/`（仓库可安装示例插件 + 从 `https://paseo.sh/plugins/all` 随机选取复现的 2 个插件：`host-monitor` 复现 `a31521424/host-monitor`、`git-status` 复现 `zzeitt/git-status`）
  - `src/components/{Sidebar.tsx,WorkspaceScreen.tsx,AgentSessionPane.tsx,AgentTimeline.tsx,CommandCenter.tsx}`
  - `src/composer/ProjectWorkspaceDialogs.tsx`
  - `src/pages/SettingsPage.tsx`, `src/pages/settings/AppearanceSection.tsx`
  - 测试：`src/plugins/deep_slots.test.tsx`, `src/plugins/paseo_plugins_parity.test.tsx`, `crates/lyrel-daemon/tests/slice_e_lifecycle_parity.rs`
- **核心交付**：
  - 打通全部未接线的 UI 贡献点宿主渲染（Sidebar header/view 替换、Workspace/Agent/Explorer/File 面板、Workspace Header 按钮、Chat Footer、Settings > Plugins/Sidebar/Shortcuts、Settings > Appearance 主题、Timeline/CodeBlock/MarkdownMatcher、Command Center/Slash）；
  - 核对并修复 27 个生命周期钩子与 `AgentTool` 注入；
  - 复现 2 个 `paseo.sh/plugins/all` 插件（`host-monitor` + `git-status`）为完整可安装/启用/重载/卸载的本地插件目录并覆盖回归测试。

### 切片 C：语音与听写全链路（Builder C 独占文件）
- **独占文件**：
  - `crates/lyrel-daemon/src/speech/*`
  - `ext/lyrel-native/src/{audio_engine.rs,voice_bridge.rs,slice7_dto.rs,host_runtime.rs}`
  - `src/voice/*`
  - `src/composer/RichComposer.tsx`（仅听写光标插入、静音联动与 `DictationControl` 集成）
  - 测试：`crates/lyrel-daemon/tests/slice7_*.rs`, `src/voice/*.test.ts*`
- **核心交付**：
  - 打通 `AudioEngine` 真实麦克风采集（保留系统权限校验）+ 可控 synthetic/mock 音频管线双轨；
  - 完善 OpenAI-compatible & `--speech-worker` STT 后端与错误/缺模型引导；
  - 实现 `muteAudioWhileDictating` 输出静音联动、`AudioLevelMeter` 实时波形、`empty`/`failed`/取消状态机、以及 `RichComposer` 光标精确插入与智能空格衔接；
  - 补齐 Rust `#[test]` 与 TSX `*.test.tsx` 回归测试。

---

## 五、需要用户确认的事项（阶段 0 审查门禁）

请用户审阅以上方案，重点确认：
1. **插件机制方案**（第二章）：是否同意采用 **Rust 子进程服务端（`lyrel-plugin-sdk`）+ 零 `eval` 结构化贡献描述 / `HtmlFrame` 沙盒客户端 + `PluginHostSync` 实时同步** 的 NSH 原生方案（不兼容 Paseo JS/RN 插件包）？
2. **随机选取复现的 2 个 `paseo.sh/plugins/all` 插件**：拟选取 **`a31521424/host-monitor`**（Sidebar Footer + Screen + Settings + Daemon RPC/订阅）与 **`zzeitt/git-status`**（Composer Pill + Workspace Panel + Slash Command + Row Badge + Command Center），是否确认？
3. **语音 STT 后端方案**（第三章）：OpenAI-compatible API + 进程隔离 `--speech-worker`（支持外部本地 CLI/Worker 钩子与可控 mock 管线测试，无模型时明确报错不伪造转写），是否确认？
