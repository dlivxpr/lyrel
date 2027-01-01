# Lyrel「插件系统（Plugin System）与语音听写（Voice & Dictation）」Paseo 深度对齐验收图文报告

- **验收日期**：2027-01-01
- **目标仓库**：`c:\Users\dlivx\Documents\nsh\lyrel`（`lyrel-daemon` + `lyrel-plugin-sdk` + `lyrel-protocol` + `ext/lyrel-native` + `src/plugins/*` + `src/voice/*` + `plugin-examples/*`）
- **环境隔离**：严格仅使用 `~/.lyrel` 与 `6789` 端口；`~/.paseo` 与 `6767` 端口全程零写入、零监听、零干扰。实窗测试后 `~/.lyrel/plugins` 已恢复干净，遗留 `lyrel-daemon.exe` 进程数为 `0`。

---

## 一、总体交付与门禁结论

| 阶段 / 门禁 | 结论 | 关键实测数据 |
| --- | --- | --- |
| **阶段 0：全景审计与方案审查** | **PASS** | 产出 `.scratch/paseo-plugins-voice-parity/plan.md`，插件架构、语音 STT 方案与 2 个复现插件选型获用户批准。 |
| **阶段 1：并发切片实现与审查** | **PASS** | 切片 A / B / C 全部按 `.scratch/paseo-plugins-voice-parity/slice-{a,b,c}.md` 逐项打勾；Gate 2 两位冷启动 Reviewer 复审均 **0 blocking findings**。 |
| **阶段 2：独立 Auditor 实窗 E2E（`cua-driver`）** | **PASS（0 FAIL）** | 经 3 轮实窗验证与打回修复闭环，剧本 1（插件全生命周期）、剧本 2（UI 贡献点与 2 个复现插件）、剧本 3（语音听写交互）全部 **PASS**，保存实窗 PNG 截图 **43 张**。 |
| **阶段 3：全局回归与工具链检查** | **PASS** | `cargo clippy --workspace --all-targets -- -D warnings`（0 warnings）、`cargo clippy --manifest-path ext/lyrel-native/Cargo.toml --all-targets -- -D warnings`（0 warnings）、`nsh check`（0 errors）、`nsh build`（`4.8 MB js, 18.5 MB bytecode`）、`cargo test --workspace`（**723/723**）、`nsh test -j 1`（**830/831**，Plugins **40/40**、Voice **54/54**、Rust `ext/lyrel-native` **171/171**；仅 1 个无关 Slice 2 `waitFor` 15s 超时抖动，紧接着单跑 `nsh test src\components\slice2_worktree_provider_e2e.test.tsx` **3/3 通过**）。 |

---

## 二、随机选取复现的 2 个 Paseo 插件运行实测与截图

从 `https://paseo.sh/plugins/all` 经用户确认选取并复现的 2 个完整可安装插件位于 `plugin-examples/`：

1. **`plugin-examples/host-monitor`**（复现 `a31521424/host-monitor`）
   - **服务端（Rust `lyrel-plugin-sdk`）**：暴露 `host_monitor.snapshot`、`host_monitor.settings_info`、`host_monitor.push_sample` 与实时订阅流 `host_monitor.stream`，采集本机主机名、系统架构、CPU 核心/占用、内存、磁盘与 Top 进程。
   - **客户端（零 `eval` `client/contributions.json`）**：注册 Sidebar Footer 实时指标条、独立 `Host Monitor` Screen、`Host Monitor` 设置页、Command Center 命令与 JSON Schema `settingsSchema`。
2. **`plugin-examples/git-status`**（复现 `zzeitt/git-status`）
   - **服务端（Rust `lyrel-plugin-sdk`）**：暴露 `git_status.inspect`，执行 `git status --porcelain=v2 --branch` 与 `git worktree list --porcelain`（`shell: false`），返回分支、ahead/behind、dirty 文件列表与 worktrees。
   - **客户端（零 `eval` `client/contributions.json`）**：注册 Composer Pill（`Inspect Git Status` / `Insert Git Status Note`）、Sidebar Workspace Row Badge（`git`）、Workspace & Explorer 面板、`/git-status` 斜杠命令与 Command Center `workspace` 上下文命令。

### 2.1 `host-monitor` 正常运行实窗截图

**1）Sidebar Footer 实时摘要 + `Host Monitor` 独立页面（含格式化 `topProcesses` 进程列表与 `Refresh metrics`）：**

![Host Monitor 独立页面与 Sidebar Footer](screenshots/r2-03-host-monitor-screen.png)

- 截图路径：`c:\Users\dlivx\Documents\nsh\lyrel\.scratch\paseo-plugins-voice-parity\screenshots\r2-03-host-monitor-screen.png`

**2）`Host Monitor` 动态插件设置页（左侧设置导航 `Host Monitor` + 实时配置与表单）：**

![Host Monitor 插件设置页](screenshots/11-host-monitor-settings-screen.png)

- 截图路径：`c:\Users\dlivx\Documents\nsh\lyrel\.scratch\paseo-plugins-voice-parity\screenshots\11-host-monitor-settings-screen.png`

**3）`Settings > Plugins` 中基于 JSON Schema `settingsSchema` 渲染的内联配置表单：**

![Host Monitor 内联 Schema 设置表单](screenshots/08-host-monitor-inline-settings.png)

- 截图路径：`c:\Users\dlivx\Documents\nsh\lyrel\.scratch\paseo-plugins-voice-parity\screenshots\08-host-monitor-inline-settings.png`

**4）`host-monitor` 运行态热重载成功与脱敏日志（PID `17200` → `33784`，`plugin reloaded atomically to v0.1.0`）：**

![Host Monitor 热重载成功状态](screenshots/r3-02-host-monitor-reload-success.png)

![Host Monitor 脱敏日志抽屉显示原子重载记录](screenshots/r3-03-reload-logs.png)

- 截图路径：
  - `c:\Users\dlivx\Documents\nsh\lyrel\.scratch\paseo-plugins-voice-parity\screenshots\r3-02-host-monitor-reload-success.png`
  - `c:\Users\dlivx\Documents\nsh\lyrel\.scratch\paseo-plugins-voice-parity\screenshots\r3-03-reload-logs.png`

---

### 2.2 `git-status` 正常运行实窗截图

**1）真实 Git 仓库工作区中的 `Git Status` 面板 + Sidebar `git` Row Badge（正确识别 `isRepo: true`、`branch: main`、`ahead: 1`、`dirtyCount: 3`、`changedFiles`、`worktrees`）：**

![Git Status 真实仓库面板与 Row Badge](screenshots/r2-05-git-status-real-repo.png)

- 截图路径：`c:\Users\dlivx\Documents\nsh\lyrel\.scratch\paseo-plugins-voice-parity\screenshots\r2-05-git-status-real-repo.png`

**2）Composer 上方 `Git Status` Pill 与输入区斜杠命令 `/git-status` 补全运行态：**

![Git Status Composer Pill](screenshots/16-git-status-pill.png)

![Active Agent Composer 中输入 /git-status](screenshots/r2-04-slash-command-git-status.png)

- 截图路径：
  - `c:\Users\dlivx\Documents\nsh\lyrel\.scratch\paseo-plugins-voice-parity\screenshots\16-git-status-pill.png`
  - `c:\Users\dlivx\Documents\nsh\lyrel\.scratch\paseo-plugins-voice-parity\screenshots\r2-04-slash-command-git-status.png`

**3）`git-status` 运行态热重载成功（Windows `.run/<plugin_id>/<instance_id>/` 影子可执行隔离，零 `os error 5` 文件锁冲突）：**

![Git Status 热重载成功状态](screenshots/r3-01-git-status-reload-success.png)

- 截图路径：`c:\Users\dlivx\Documents\nsh\lyrel\.scratch\paseo-plugins-voice-parity\screenshots\r3-01-git-status-reload-success.png`

---

## 三、插件系统生命周期、UI 贡献点与核心组件实窗截图

### 3.1 本地目录检视/安装、Command Center、浅色主题与零残留卸载

**1）`Settings > Plugins` 本地目录快捷填入与 Manifest 清单预览：**

![本地目录检视与快捷填入](screenshots/05-host-monitor-inspect.png)

- 截图路径：`c:\Users\dlivx\Documents\nsh\lyrel\.scratch\paseo-plugins-voice-parity\screenshots\05-host-monitor-inspect.png`

**2）Command Center「插件操作」入口与上下文过滤：**

![Command Center 插件操作](screenshots/14-command-center-plugins.png)

- 截图路径：`c:\Users\dlivx\Documents\nsh\lyrel\.scratch\paseo-plugins-voice-parity\screenshots\14-command-center-plugins.png`

**3）浅色（Light）主题下插件组合运行态（Sidebar Footer + Row Badge + Composer Pill + Explorer 侧边面板）：**

![浅色主题下插件全组件协同运行](screenshots/28-workspace-light-plugins.png)

- 截图路径：`c:\Users\dlivx\Documents\nsh\lyrel\.scratch\paseo-plugins-voice-parity\screenshots\28-workspace-light-plugins.png`

**4）插件卸载后界面残留清零与错误边界安全兜底（Sidebar Footer、Row Badge、Composer Pill、Settings 导航全部清零，已打开面板安全回退「插件面板不可用」卡片且零崩溃）：**

![卸载后零残留与优雅错误边界](screenshots/r3-04-removed-zero-residue.png)

- 截图路径：`c:\Users\dlivx\Documents\nsh\lyrel\.scratch\paseo-plugins-voice-parity\screenshots\r3-04-removed-zero-residue.png`

### 3.2 插件 UI 贡献点与 27 个生命周期钩子核对矩阵

| 类别 | 对齐项 | Lyrel 落地点与实测结论 |
| --- | --- | --- |
| **运行时与 SDK** | 发现 / 目录安装 / 启用 / 禁用 / 原子重载 / 保留数据移除 / RPC 与订阅 / 崩溃隔离 | `PluginRuntimeService` + `sources.rs`（自动重写跨父目录 Cargo `path` 依赖）+ `process.rs`（Windows `.run/<id>/<instance>/` 影子可执行防锁）+ `client_loader.ts`（零 `eval` + `512 KiB` 预算 + SHA-256 校验）+ `host_sync.ts`（动态加载/热重载/卸载清零）；`slice8_*` **37/37** + `lyrel-plugin-sdk` **4/4** + TSX **23/23** 通过。 |
| **Sidebar 贡献点** | `sidebarHeaderItem` / `sidebarFooterItem` / `sidebarView` 替换 + `Settings > Sidebar` / `workspaceRowBadge` | `Sidebar.tsx`、`SettingsPage.tsx` 已全部接线并做多主机去重与 `try/catch` 隔离；实窗截图 `r2-03`、`r2-05`、`28-workspace-light-plugins` 验证通过。 |
| **面板与工作区** | `workspacePanel` / `agentPanel` / `explorer` / `filePanel`（`fileTakeover`）/ `headerButton` | `WorkspaceScreen.tsx`、`AgentSessionPane.tsx`、`PluginPanelHost.tsx` 已全部接线；`tab.state`/`revision` 按 `(hostId, pluginId, tabId)` 隔离持久化；`cwd` 按 `args -> params.cwd -> activePluginWorkspaceId()` 优先传递。 |
| **Composer 与对话** | `composerPill` / `composerPillItem` / `composerItem` / `chatFooterItem` / `slashCommand` / `attachmentSource` / `newWorkspaceItem` | `ComposerPluginSlots.tsx`、`AgentTimeline.tsx`、`RichComposer.tsx`（含活跃 Agent 内同时支持 `workspace` 与 `agent` 斜杠命令及 `/cmd args` 提交拦截）、`ProjectWorkspaceDialogs.tsx` 已全部接线。 |
| **命令、主题与设置** | `command` / `action` / `keybinding`（`Settings > Shortcuts` 重绑定）/ `settingsScreen` / `theme`（`Appearance`）/ `timeline*` / `codeBlockRenderer` / `markdownMatcher` | `CommandCenter.tsx`、`SettingsPage.tsx`、`AppearanceSection.tsx`、`AgentTimeline.tsx`、`TimelinePluginCard.tsx`、`PluginCodeBlock.tsx` 已全部接线；`deep_slots.test.tsx`（8/8）+ `paseo_plugins_parity.test.tsx`（3/3）通过。 |
| **27 钩子与 `AgentTool`** | 12 `blocking before` + 1 `blocking after` + 14 `fire-and-forget` + `launchWrap` 单值冲突拒绝 + `PluginRegistration.agent_tools` & `/_internal/mcp/agents` | `hooks.rs`、`agent_manager.rs`、`http_server.rs` 已对齐；`slice_e_lifecycle_parity.rs` **7/7** + `slice8_plugin_hooks_e2e.rs` **3/3** + `hooks` 单元测试 **6/6** 通过。 |

---

## 四、语音与听写全链路实测与截图

### 4.1 语音听写实窗截图

**1）`Settings > Voice` 设置页（听写开关、听写时静音 `muteAudioWhileDictating`、语音转文字与语音模式配置）：**

![语音设置页](screenshots/22-settings-voice.png)

- 截图路径：`c:\Users\dlivx\Documents\nsh\lyrel\.scratch\paseo-plugins-voice-parity\screenshots\22-settings-voice.png`

**2）`SpeechProviderSheet` 本地模型缺失诚实报错引导（绝不伪造转写或模型下载）：**

![SpeechProviderSheet 本地模型缺失引导](screenshots/24-speech-local-model-error.png)

- 截图路径：`c:\Users\dlivx\Documents\nsh\lyrel\.scratch\paseo-plugins-voice-parity\screenshots\24-speech-local-model-error.png`

**3）`SpeechProviderSheet` OpenAI-compatible 端点配置（自定义 `baseUrl` 免强制 API Key 热切换）：**

![SpeechProviderSheet OpenAI-compatible 配置](screenshots/25-speech-openai-provider.png)

- 截图路径：`c:\Users\dlivx\Documents\nsh\lyrel\.scratch\paseo-plugins-voice-parity\screenshots\25-speech-openai-provider.png`

**4）Composer `DictationControl` 实窗点击麦克风触发系统 `cpal` 音频校验（不绕过系统权限/设备检查，无输入设备时清晰展示解包后的 `no default input device found` 及重试/丢弃操作）：**

![Composer DictationControl 实窗状态流与错误兜底](screenshots/r2-06-dictation-clean-error.png)

- 截图路径：`c:\Users\dlivx\Documents\nsh\lyrel\.scratch\paseo-plugins-voice-parity\screenshots\r2-06-dictation-clean-error.png`

### 4.2 语音状态机、STT 后端与光标插入双轨验证结果

| 验证维度 | 实现与验证方式 | 结果 |
| --- | --- | --- |
| **OS 权限/设备非绕过门禁** | `CpalAudioBackend` (`audio_engine.rs`) + `VoiceBridge` (`voice_bridge.rs`) + `HostApi::start_dictation` (`host_runtime.rs`) 直接走系统音频栈，拒绝/无设备映射为 `permission_denied` / `device_unavailable`，**绝不静默回退 mock 音频**；实窗验证见 `r2-06-dictation-clean-error.png`。 | **PASS** |
| **可控 synthetic 双轨与波形驱动** | 显式 opt-in `useSynthetic` 管线 + 80ms PCM16LE 16kHz 抽样泵 + `AnimatedValue` 原生 RMS 电平驱动；`nsh test --target windows src/voice/composer_dictation_e2e.test.tsx` 实窗运行 **9/9 通过**（含波形渲染、流式 `partial` 与 `final`），无头全量 **14/14 通过**。 | **PASS** |
| **状态机、取消与静音联动** | 支持 `idle -> requesting_permission -> recording -> finalizing -> idle/empty/error`；`cancelledIds` 立即屏蔽晚到 `partial`/`final`；`outputMute.ts` 引用计数联动 `muteAudioWhileDictating`，并在 `VoiceBridge::suspend_local` / 断连时确保复位 `output_muted = false`。`dictationStore.test.ts` **14/14** + `voice_bridge` **6/6** 通过。 | **PASS** |
| **光标精确插入与智能空格** | `RichComposer.tsx` `injectDictatedText` 通过 `session.textBetween` 校验光标前后字符，自动补前导/尾随空格、仅替换当前选区、保持编辑器焦点并立即触发草稿持久化。 | **PASS** |
| **STT 后端（OpenAI-compatible & `--speech-worker`）** | `openai.rs` 支持官方严格 Key 校验与自定义兼容服务免 Key 热切；`local_worker.rs` 支持 `$LYREL_HOME/speech/models` 校验与 `LYREL_SPEECH_STT_CMD`（`shell: false`），缺模型诚实返回 `model_not_downloaded` / `sherpa_runtime_unavailable`。`slice7_*` **30/30** + `speech_settings_e2e.test.tsx` **10/10** + `realtime_voice_e2e.test.tsx` **13/13** 通过。 | **PASS** |

---

## 五、工具链全量验证清单（最终状态树）

- `cargo clippy --workspace --all-targets -- -D warnings`：exit `0`（0 warnings）
- `cargo clippy --manifest-path ext/lyrel-native/Cargo.toml --all-targets -- -D warnings`：exit `0`（0 warnings）
- `nsh check`：exit `0`（`Checked lyrel-native` + `Built the Rust crate lyrel-native` + `No type errors in .`）
- `nsh build`：exit `0`（`4.8 MB js, 18.5 MB bytecode, 269 assets`）
- `cargo test --workspace`：**723 passed, 0 failed, 0 ignored**
- `nsh test -j 1`：**830 passed, 1 failed**（`171` `ext/lyrel-native` Rust + `659` TSX 通过；Plugins **40/40**、Voice **54/54**；仅 `src\components\slice2_worktree_provider_e2e.test.tsx` 出现 1 次 15s `waitFor` 时序抖动，立即单独重跑 `nsh test src\components\slice2_worktree_provider_e2e.test.tsx` **3/3 通过**）
- `cargo build --release --manifest-path plugin-examples/host-monitor/Cargo.toml` & `plugin-examples/git-status/Cargo.toml`：均 exit `0`（0 warnings）
- **隔离与清理**：`~/.paseo` 未修改、6767 端口无连接/监听、`~/.lyrel/plugins` 已清理恢复、残留 `lyrel-daemon.exe` 数为 `0`；**43 张实窗 PNG 截图**完整保留于 `c:\Users\dlivx\Documents\nsh\lyrel\.scratch\paseo-plugins-voice-parity\screenshots\`。
