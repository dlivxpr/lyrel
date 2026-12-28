# Lyrel Phase 1 代码审核

基点 `75a8285d082e83f8a311642675880df4baaa1c70`，被审版本 `1a5a5cbe12660aef7e40cd7c89615d7c2d901b38`。范围为 Slice 0–9 及最新桌面 UI、主题、本地 daemon 与 Pi 对齐，共 21 个提交；不是只审最后一次提交。两个独立 `reviewer`（`zicc/gpt-6.2-sol:xhigh`）并行做静态审核，未修改产品代码。规范依据：根 `AGENTS.md`、`DESIGN.md`、`GLOSSARY.md`、ADR 0001–0005、NSH Coding/Design Guides、发布指南、[Phase 1 总规格](../lyrel-paseo/spec.md)、各 Slice 规格及关联票据。以规范条文和当下生产入口为准，不以历史 `resolved`、fixture 或历次截图核销。

P1：重要流程不可用、目标错误或状态破坏，建议合并或发布前解决。P2：有明确触发条件的行为缺口，仍需修复。以下保持两轴各自排序；同一根因在两轴分别保留，修复任务应合并。实测另见 [Windows 实窗审核](real-window-review.md) 与 [实机测试](real-machine-test.md)。

## Standards

**`overall_correctness: incorrect` · 置信度 0.98。** 生产侧存在发布文件冲突、更新绕过协调、Web 传输未接通、Host 路由错误及面板身份缺失。

| ID | 优先级 | 位置、触发与影响 | 修复验收 |
|---|---|---|---|
| STD-01 | P1 | `ext/lyrel-native/src/desktop_daemon.rs:752–761,902–909`；发布指南 §3.1 把 `lyrel.exe` 放在 `Lyrel.exe` 旁边。默认 Windows 大小写不敏感，两者同路径；启动和版本检查都先取相邻候选，可能选中客户端自己，即使真正 sidecar 在 `sidecar/`。`src/runtime/localDaemonBootstrap.ts:87–99` 将选中路径交给 `startManaged`。 | 采用独立 Windows sidecar 路径，统一启动与版本查找并排除当前 EXE；用无环境覆盖的标准安装目录证明首次启动连上正确 daemon。未取得本轮安装包，风险来自静态证据。 |
| STD-02 | P1 | `src/about/updater.ts:85–97`；生产 `src/about/AboutSettingsSection.tsx:77–79,176–195` 无参建 adapter，`home` 为空时跳过 sidecar 检查。立即重启、退出安装、更新提示也未经过发布指南 §3.2 要求的准备流程。与 SPC-12 合并。 | 三个入口使用真实 daemon home 和同一协调路径；版本不符或文件缺失时阻止不安全替换，外置 daemon 保持 attach-only，受管 daemon 更新后可附着原终端。 |
| STD-03 | P1 | `ext/lyrel-native/src/host_runtime.rs:1360–1368,8251–8258`；Wasm `connect` 和通用 RPC 返回不可用，生产设置 `src/pages/SettingsPage.tsx:225–232` 调的正是该 `connect`。ADR-0002 的自托管共享客户端即使加载静态资源，仍无此连接路径。与 SPC-06 是两个门禁。 | 真浏览器通过自托管页面连 daemon，读取 Workspace 列表并接收后续更新，不以首页或 `/healthz` 成功代替。 |
| STD-04 | P1 | `src/pages/SettingsPage.tsx:851–859,958–973`；选择器写 `selectedHostId`，Speech、Usage、Plugins、Devices、MCP 未接目标而自行选第一个已连接 Host。选 B 仍可能向 A 读写，违反显式依赖和异步所有权。 | 双 Host 配置相异，选 B 后只读写 B；B 离线也不得回退到 A。 |
| STD-05 | P1 | `src/components/WorkspaceScreen.tsx:575–583`；终端 Tab 只有时间戳身份，不传 `initialTerminalId`，切回后可能另建 PTY，旧 PTY 仅退订。菜单 `terminalProfile` 和路由 `terminalId` 也过不了组件边界。与 SPC-07 合并。 | 切 Tab 不增 PTY；深链聚焦指定 PTY；命名配置启动对应 shell。 |
| STD-06 | P2 | `src/components/WorkspaceScreen.tsx:611–616,1148–1156`；两处 `DiffReviewPanel` 未传 `agentOrDraftId`。`src/diff/review_handoff.ts:246–255` 未写真实 Composer 所读草稿，尽管 UI 报打包成功。与 SPC-08 合并。 | 主 Tab 和侧栏都只向目标 Composer 交付，并验证发送负载包含附件。 |
| STD-07 | P2 | `src/hosts/ConnectedHostsPanel.tsx:192–200,302–320`；首次挂载才取目录，切 Host 既不重新获取也不作废旧结果，表单提交时按届时 Host 求 client。A 延迟返回后，旧记录可能被提交给 B。不是 STD-04 的同一接线错误。 | 人为让 A 后于 B 响应，只显示 B；旧表单不得提交到 B。 |
| STD-08 | P2 | `ext/lyrel-native/src/host_runtime.rs:6734–6741`；客户端无条件发 `lyrel.workflow.*`，`crates/lyrel-daemon/src/ws_transport.rs:294–322` 不声明 Workflow feature，不符合 ADR-0001 的扩展协商。 | Host 未声明能力时不发送扩展 RPC，呈现不可用，本地 YAML 校验仍可用。 |
| STD-09 | P2 | `src/plugins/ui/PluginsSettingsSection.tsx:339–347`；发起启用确认时未固定 Host，确认后重新选择第一个已连接 Host。A 断开时，确认可能应用到 B 的 `pluginsEnabled`。 | 确认框标明并绑定目标；A 离线后旧确认不得修改 B。 |
| STD-10 | P2 | `src/pages/ShellWindow.tsx:257–266`、`src/actions/registry.ts:344–354`；macOS 原生菜单初始化时取快照，语言/勾选不随状态更新，也没有 Dock `reopen`。 | macOS 实窗切换语言、Host badge 勾选，菜单同步；Dock 可恢复或聚焦主窗。 |
| STD-11 | P2 | `src/components/Sidebar.tsx:385–391,579–595`；平铺和分组都挂载视口外的全部工作区，违背按域 ID 虚拟化的仓库规范。静态工作量证据，未测延迟。 | 列表按 Host/Workspace 身份虚拟化；大目录只挂载视口附近行，重排和折叠不迁移选择。 |

**非阻断，不计入上表数量：** `src/voice/SpeechSettingsSection.tsx:344–357`、`src/usage/UsageSettingsSection.tsx:78–85` 普通开关等 RPC 后才反馈，应验证乐观更新和失败回滚；Usage 已有 `syncSeq`，不另报旧 GET 覆盖。`src/components/Sidebar.tsx:255–266` 字面字号应归入尺度；`src/components/slice2_worktree_provider_e2e.test.tsx:110–116` 的固定 200 ms 应由可观察状态代替。发布前需对齐 `nsh.json:4` (`1.0.0`) 与 `Cargo.toml:16` (`0.1.0`)。Fowler 建议：`WorkspaceScreen.tsx:65–80` 用可区分的 Tab 数据形状阻止 STD-05；`ws_transport.rs:1424–1466`、`workflows_runtime.rs:1618–1627` 避免重复分派、编解码；未据此声称存在实测性能回退。

## Spec

**`overall_correctness: incorrect` · 置信度 0.99。** 以下是书面要求与生产路径的缺口。`(a)` 未接通，`(c)` 行为不符。Paseo 视觉差异单独记录，不拿视觉兼容代替规格。

| ID | 优先级 | 规格与实际缺口 | 修复验收 |
|---|---|---|---|
| SPC-01 | P1 (c) | Slice 3 §`:66` 要求 Tab 严格按 `workspaceId`。`src/components/WorkspaceScreen.tsx:441–447,546–558` 按 ID **或** `cwd` 挂载 Agent；`src/components/AgentSessionPane.tsx:550–565` 仍将消息发给被误挂入的 Agent。 | 同目录建 A、B，各自有 Agent；重开 B 不显示或发送给 A。只有历史记录无 ID 时才考虑目录回退。 |
| SPC-02 | P1 (a) | Slice 2 `:58` 要求目录、新/现有 worktree 及 Branch off/Check out。`src/components/AppShell.tsx:815–823,856` 的对话框无生产打开入口；`src/components/NewWorkspaceScreen.tsx:308–315` 只建目录工作区。真正创建路径在 `ProjectWorkspaceDialogs.tsx:624–647`，fixture 直接开它。 | 从实际桌面项目入口创建新 worktree 并附加既有 worktree，核对目录与分支。见 UI-02。 |
| SPC-03 | P1 (c) | Slice 1 `:106` 要求断线复用幂等键。`src/components/NewWorkspaceScreen.tsx:308,364–400` 每次尝试重新生成工作区键、Agent 和首条消息 ID；任一确认丢失都可能重复创建或发送。Paseo 参考 `new-workspace-screen.tsx:445–519` 给首条发送稳定身份，行为参考而非实现要求。 | 分别丢弃工作区创建和首条消息已受理的响应，重试不增工作区、Agent 或首条消息。 |
| SPC-04 | P1 (c) | Slice 1 `:85` 要求 NSH DockArea 拆分、重排、Zoom、面板保活、拖出。`src/components/WorkspaceScreen.tsx:676–684,1000–1033` 仅显示当前 Tab；`AppShell.tsx:188–252,750–768` 的 Zoom、Terminal Side pane、Explorer Pop Out 被 Sidebar 或通用侧栏选择替代。 | 实窗拆分 Terminal、Zoom 当前 Pane、Tab 切回保活、拖出一窗；保留视觉而恢复行为。 |
| SPC-05 | P1 (a) | Slice 9 `:39,66` 和 Slice 4 `:48` 要求目录唤醒及 `lyrel://` / `paseo://` 配对。`crates/lyrel-cli/src/workflow_cmds.rs:157–173` 发 `open-project` URL；`src/router/external_protocol_policy.ts:255–267` 不识别；`src/pages/ShellWindow.tsx:134–143` 对已解析动作只存 pending、提示/聚焦或打开 Devices，`AddHostPairingPanel.tsx:31–35,79–97` 仍从空输入起步。 | 从带空格临时目录唤醒到对应工作区/明确添加流程；隔离邀请应进入保留用户确认的预览表单。 |
| SPC-06 | P1 (a) | Slice 9 `:78` 要求默认镜像嵌入真实 NSH Web。`Dockerfile:12–18` 默认空 `LYREL_EMBED_WEB_DIR`，既不打包也不复制 Web 文件；`crates/lyrel-daemon/build.rs:16–51,95–114` 生成 fallback，`http_server.rs:1734–1737` 默认使用它。实机确认返回的是占位页。 | 默认镜像不传 `--web-dir` 即加载真实应用与路由，另覆盖 STD-03 的会话连通。 |
| SPC-07 | P2 (c) | Slice 2 `:68` 要求存活终端接管回放。`src/components/AppShell.tsx:750–761` 抛弃路由 `terminalId`；`WorkspaceScreen.tsx:403–410,575–584` 有 Tab 时不打开目标，无 Tab 时新建；`TerminalPane.tsx:621–635` 无 ID 不走附着。 | 从已有 Agent Tab 的工作区打开两个 PTY 之一的路由，只附着指定终端并回放对应标记，不新增 PTY。 |
| SPC-08 | P2 (c) | Slice 3 `:74` 要求 Review 一键注入 Composer。`WorkspaceScreen.tsx:612–617,1148–1156` 缺目标，`src/diff/review_handoff.ts:248–261` 不更新目标草稿，`DiffReviewPanel.tsx:494–506` 仍提示成功。 | 目标有附件、其他 Tab 无；没有目标时引导选择，不报已注入。 |
| SPC-09 | P2 (c) | Slice 3 `:65,176` 要求 Git diff 流。`WorkspaceScreen.tsx:489–498` 只注册本地 event 回调和一次 `checkoutDiffGet`；`host_runtime.rs:4388–4418` 区分回调和 `diffSubscribe`，`diff_service.rs:2241–2265` 的 GET 只 `compute_once`。 | Changes 停留时编辑仓库看到新差异；切工作区/范围或关闭后释放对应订阅。 |
| SPC-10 | P2 (c) | Slice 9 `:64,160` 要求持久化首次引导。`src/pages/ShellWindow.tsx:209–215` 仅在自动附着返回 false 时检查，健康 daemon 在 `src/runtime/localDaemonBootstrap.ts:107–132` 返回 true；headless runner 不覆盖这个分支。 | 健康隔离 daemon 的干净首次打开也引导；跳过后重启不再展示，Settings 可重开。见 UI-01。 |
| SPC-11 | P2 (a) | Slice 8 `:72–73,166` 要求签名扩展受控加载。`src/components/AppShell.tsx:730–736` 的 Screen Host 只读注册表；`src/plugins/extensions_runtime.ts:304–308,375–411` 的签名激活仅见测试调用。 | 干净配置安装离线签名示例后直接从 `App.tsx` 进入并渲染实际 Screen，不由 fixture 预注册。 |
| SPC-12 | P2 (a) | Slice 9 `:194–195` 要求启动与更新版本协调。`src/runtime/localDaemonBootstrap.ts:83–91` 以存活复用，`desktop_daemon.rs:731–795` 只看候选文件存在；About 无生产调用 `prepareSidecarUpdate`。与 STD-02 合并。 | 两个入口注入版本不匹配的受管 sidecar，不能静默复用；外部 daemon 保持仅附着。 |

已明确延期的外部 MCP 工具执行器、浏览器完整反向命令、物理音频/ONNX、真实 Push 网关及正式 Application ID 不作为遗漏。未实测的协议、Provider 或平台不据静态覆盖宣称通过。

## 逐切片覆盖

| Slice | Standards 已审 | Spec 已审 | 未核销示例 |
|---|---|---|---|
| 0 · Foundation | Cargo/NSH 约束、主题和控件抽查 | 根入口、工作区边界、Gallery | Wasm 依赖图、协议全部分支 |
| 1 · Shell | 命令、Sidebar、交互测试 | daemon 附着、Dock、首发、停止、Timeline、恢复 | 全量授予/问答、Fork/Rewind、重连时序 |
| 2 · Provider/Worktree/Terminal | 启动、附着、Pi 与测试入口 | Provider 设置、worktree 生产入口、Terminal 路由 | 真实 Provider、尺寸仲裁、跨 OS 保活 |
| 3 · Code | Explorer/Editor 所有权、Review 交接 | Workspace、Files、Editor、Diff、Forge 入口 | Forge 完整流程、编辑冲突、二进制降级 |
| 4 · Remote | Host 选择与异步目录、Devices | Devices/Hosts/Hub、邀请表单、消息分发 | Relay、SSH、Hub 重连、撤销级联 |
| 5 · MCP/Tunnel/Usage | Usage capability 和设置序号 | MCP 客户端和服务端、Usage stream、Tunnel 分发 | OAuth/审批、真实隧道及全部 Usage sources |
| 6 · Automation | Workflow 协商、WebView 入口 | Browser、代理、Schedule/Workflow 执行入口 | 原生弹窗、脚本/Gate 的全部分支 |
| 7 · Voice | Speech 保存、音量计和测试入口 | Voice/Dictation、Daemon 分流和设置 | 录放音、权限、真实模型与设备 |
| 8 · Plugins | 信任确认、Daemon 写入、adapter | 插件 RPC、签名激活注册、Screen 消费 | 真实签名包、HtmlFrame 全槽位和 IPC 生命周期 |
| 9 · CLI/Release | Sidecar、更新、Web 会话、Docker、macOS 菜单 | CLI 唤醒、通知、引导、更新、Web 嵌入 | 实际安装/签名、真实更新服务/Push、全部 CLI 子命令 |
| 收尾 `1a5a5cb` | 终端路由、Settings/Sidebar、主题与 Pi 抽查 | 桌面生产重接线与行为回归 | 像素一致、Pi 真实 CLI 版本及账户调用 |

**Standards：11 项（5 P1 / 6 P2），首要 STD-01；Spec：12 项（6 P1 / 6 P2），首要 SPC-01。**
