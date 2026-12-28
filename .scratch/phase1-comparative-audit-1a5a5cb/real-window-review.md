# Lyrel / Paseo Windows 实窗审核

Lyrel `1a5a5cb`、NSH `0.11.0 (02c8f4f)` Windows 开发宿主，对照 Paseo `0.22.4` Windows 安装版、参考源码 `bc54926e57643c52c4552db095d5ed10a115909b`。两个产品均使用隔离实例，未操作用户已有 Paseo。截图分别约 1275×802 和 1195×801，导航宽度是画面量测，不做像素公差判定；灰块屏蔽身份或路径。实窗依据可见画面与窗口 accessibility 树；后台点击投递不算完成。书面规格见 [代码审核](code-review.md)，复验命令见 [实机测试](real-machine-test.md)。

## 书面规格偏差

### UI-01 · 健康 daemon 附着后跳过首次引导（P2，SPC-10）

1. 为两个应用分别配置独立数据与客户端目录、动态 loopback 端口；Lyrel 预置可用的隔离 daemon。
2. 参考窗口打开五步引导，有九张主题卡；通过 UI 点击「跳过设置」后出现「新建工作区」。见 [Paseo 首启](evidence/paseo-01-onboarding.png) 和 [Paseo 跳过后首页](evidence/paseo-02-new-workspace-light.png)。
3. 本轮 Lyrel 首帧直接为「新建工作区」，已见在线主机；之后设置和 Provider 可用。见 [Lyrel 首帧](evidence/lyrel-01-startup.png)。为避免把 Windows 用户偏好目录重定向当成历史状态清零证明，完整首次状态结论由生产分支佐证：`src/pages/ShellWindow.tsx:209–215` 仅在附着失败时检查引导；`src/runtime/localDaemonBootstrap.ts:107–132` 健康附着返回 `true`。初期「尚未加载 Daemon Provider」是本轮观察到的暂态，不是持久故障。

**验收：** 用明确空的客户端持久化配置与健康本地 daemon 启动，首启仍显示引导；跳过后重启不再弹出，Settings 可重新打开。不要求把 Paseo 五步原样搬进 Lyrel；以 Slice 9 的步骤为准。

### UI-02 · 项目入口没有选择 worktree 的路径（P1，SPC-02）

1. 给隔离 Lyrel daemon 注册一个只含 `README.md` 的 Git 项目。项目显示在 Windows 侧栏。
2. 点击项目旁的「新建工作区」，检查当前项目与「选择启动内容」。实窗可选「聊天」或「终端」，没有目录／新建 worktree／已有 worktree 或分支选择。切换「终端」并点击「创建」成功进入工作区，启动 PowerShell；daemon 报告对应项目、`kind=local_checkout`。见 [项目启动界面](evidence/lyrel-10-project-launch-terminal.png)。
3. 同一合成项目后来通过参考 CLI 进入 Paseo 的实窗并打开已存会话，但不是 Picker 注册成功的证明，也未在 Paseo 实窗操作 worktree。参考源码 `paseo/packages/app/src/screens/new-workspace-screen.tsx:205–247` 定义隔离和已有 worktree 路径。Lyrel `src/components/NewWorkspaceScreen.tsx:294–359` 只走 `createDirectoryWorkspace`，`src/components/AppShell.tsx:815–823,856` 的 worktree 对话框未被生产入口打开。Lyrel CLI 已实测能够创建 worktree，不是后端缺失。

**验收：** 在真实桌面项目入口选择新 worktree 并核对分支，另选已有 worktree 并核对实际目录；不等同于 fixture 直接打开旧对话框。

## 逐项 UI / UX 对照

下列差异也纳入对齐验收；未关联 `SPC-*` 的项目不是两轴审核新增项。首页图一深一浅，只比较结构和控件，不比较颜色。已注册项目和空白项目不是同一状态。

| ID | Paseo 实窗 | Lyrel 实窗 | 对齐验收或分类 |
|---|---|---|---|
| UI-03 · Mock 选模 | 本轮比较真实 Provider，不以参考不存在相同 mock 夹具判缺陷。 | 设置显示 Mock 8 个、Pi 7 个；存在真实 catalog 时首页只给真实模型，加载完成的首页显示 `Pi / Kimi K3.2 Flash / Max`。 | **可测性限制。** `NewWorkspaceScreen.tsx:65–88` 优先取 `realOptions`；用 mock-only 夹具复验 GUI 首发，不把已保存回合误计为 GUI 发送。 |
| UI-04 · 空项目侧栏 | 两行主要入口：「添加项目／打开文件夹或仓库」「导入会话／继续过去的智能体会话」。 | 首帧未呈现同样两张带说明的入口；添加项目等动作在侧栏底部。 | **信息架构。** 在无项目、无会话时呈现同等显著的两个入口，不只比较是否有底部图标。 |
| UI-05 · 空态布局、底栏 | 左栏约 320 px；「新建工作区」标题字重较轻。 | 左栏约 262 px；搜索、加号与底栏工具组随侧栏边缘左移，主标题更粗更大。 | **尺寸与层级。** 两者都有输入框下方的「导入会话」，「使用情况」也都在底部工具行上方；差异是布局比例与 `UI-04` 的侧栏快捷入口。 |
| UI-06 · 空态 Composer | 显示「选择模型」；框内右上角有 `Ctrl+L 聚焦`。 | 初始显示「尚未加载 Daemon Provider」，加载后直接预选 Pi/Kimi 和 Max；未见框内快捷键提示。 | **默认选模与快捷键提示。** 两者提示都含 `@files`、`/commands`、`/skills`，右下都用麦克风和圆形回车箭头。发送键色态是在不同主题或 catalog 状态下取得，不判交互不符。未测 Lyrel `Ctrl+L` 实际行为。 |
| UI-07 · Settings 框架 | 左导航约 320 px；标题字重较轻，导航行更紧密，浅色 Providers 行约 70 px。 | 左导航约 240 px；主标题更粗，导航行与主题卡留白不同，Provider 列表行约 65 px。 | **排版与密度。** 以同窗口、同缩放对比栏宽、字重、行高、列表位置与留白。[Paseo 外观](evidence/paseo-03-appearance-light.png) · [Lyrel 外观](evidence/lyrel-03-appearance-light.png)。 |
| UI-08 · 外观配置 | 「界面字体」「代码字体」输入与字号同区；另有「高亮主题」、实时排版与语法预览。主题缩略图内有更多横线细节。 | 所查页面有三个字号及内容宽度，未见字体族、高亮主题选择或同样的实时预览；缩略图、边框、留白和选中轮廓样式不同。已实际切换浅色。 | **设置能力与展示。** 双方都是相同的九套主题，两行排成 5+4；选中的主题不同不算差异。字体族、字号、高亮与排版应以同一预览场景核对。参考 `appearance-section.tsx`，Lyrel `src/pages/SettingsPage.tsx:419–500`。 |
| UI-09 · Provider 排序和状态表达 | 当前列表 Claude/Codex/Copilot 先于 OpenCode、Pi、Oh My Pi；OpenCode 行显示 CLI 版本及模型数，Pi 显示版本。 | 可用 Provider 排前，包含测试夹具 Mock；Pi 显示 7 模型而非版本，行尾是状态点与展开箭头；有全局「刷新快照」。 | **信息层级。** 比照稳定顺序与同等状态字段；不把 Mock 注册或第三方 catalog 大小当视觉 bug。[Paseo Providers](evidence/paseo-04-providers-light.png) · [Lyrel Providers](evidence/lyrel-04-providers-light.png)。 |
| UI-10 · Kimi 冷目录 | 独立 Kimi Code CLI 是参考的可添加条目；真实隔离 profile 注册后有 33 个模型。 | 冷设置界面只标「已安装」，项目模型查询 0 项；生产项目级强刷后同样发现 33 项并完成真实一轮。 | **发现和反馈差异，不是 Kimi 运行失败。** 分开显示「已安装」「目录未探测」「无模型」「探测错误」，提供有效的项目级刷新。见 `RT-07`。 |
| UI-11 · omp 启用与状态 | 行上显示「已禁用」且有开关；离线隔离实窗实际由未选变为已选。另一个真实 profile 启用后有 96 个模型并完成一轮。 | 本机 `omp` 在 PATH，但行上显示「未安装」、无同等行级开关；生产强刷仍 0 项。 | **启用入口和误导状态。** 保持默认关闭的产品选择；用户可明确 opt-in，重启保留启用，探测模型并成功发送。`providers/mod.rs:71–92` 固定默认值，`provider_instances.rs:557–575` 将可用性/目录委派给同一父 adapter；实例不能越过门禁。见 `RT-07`。 |
| UI-12 · 外部会话发现 | 隔离项目中三个 CLI 会话从已加载侧栏逐个打开；标题从 `main` 待查看行进入对应 Agent，用户消息与回复均出现。 | 已打开的 Terminal 工作区不自动呈现后来 CLI 创建的会话；离开、返回仍只见 Terminal。关闭该夹具 Terminal Tab、离开再进入后，出现关联的 Kimi、Pi、mock 三个 Tab。 | **状态同步差异。** 保留 Terminal 并使同工作区新增 Agent 可发现；不依赖关闭当前 Tab。`src/components/WorkspaceScreen.tsx:411–451` 有已有 Tab / hydration guard；未证明它是唯一原因。不是 `SPC-01` 的跨工作区串挂。 |
| UI-13 · 已保存回合与 Composer | Pi、omp、Kimi 三个真实会话都显示原提示和 `QA-K32-PARITY`。Pi Composer 直接露出 `Kimi K3.2 Flash`、`High`、附件、上下文；其回合有 `Thinking`、`回合统计` 和结束耗时。omp 和 Kimi 显示 `K3.2 Flash`，Thinking 分别为 `High`、`Thinking high`。 | Pi/Kimi 切 Tab 后显示原提示和相同回复；再切回 Kimi 仍显示。可见的回合按钮为「推理过程」「复制回合」「分叉」「用量报告」「回退」。已保存 Pane 的外露控件有「刷新目录」、听写和实时语音，未见参考同样的可访问模型/Thinking/上下文按钮。 | **回合呈现与操作可发现性。** 在相同模型、相同 Thinking、已完成回合下核对标签、统计/耗时与选模入口。未展开真实推理、未发送续轮、未确认所有菜单项。默认 Thinking 未做等值配置，不因值不同判模型错误。 |

## 已完成操作与未覆盖边界

- **UI-14 · 显示偏好：** Paseo 弹层实见「排序 创建时间」；Lyrel 实见筛选、项目分组、排序，`Escape` 关闭并还焦「显示偏好」。未完成全菜单的同项对照、Tab/Enter、窄窗或 Paseo 还焦，不能据此判某项缺失。
- **UI-15 · 项目 Picker 和启动入口：** Paseo 实窗打开 Add Project、写入合成路径并出现 `Open this path` 候选；未看到注册完成，后续 CLI 注册不补录为 Picker 通过。Lyrel 验证的是已有项目的「终端」启动并实际创建目录工作区（`UI-02`），不是同一手动 Picker 流程。未对照双方从路径选择到 worktree 的动作序列。
- **Lyrel 工作区：** 实见 Files 树的合成 `README.md`、[Changes 空态](evidence/lyrel-08-workspace-panels.png)、PowerShell 提示符在项目目录、[计划任务空态](evidence/lyrel-09-schedules.png)；不是编辑、实时 diff、Review attachment、计划任务 GUI 创建或终端重连的证明。已存 mock Tab 可打开；没有从 GUI 发起 mock 或真实提示。
- **真实模型：** 两侧五次成功发送均由各自 CLI → 隔离 daemon，经产品真实 adapter。上述实窗另验证这五次的**保存后回放**，不覆盖 GUI 选中精确模型并发送、流式过程、取消、失败重试、重启恢复、omp 在 Lyrel 的发送。问答与授权弹窗、Fork/Rewind 行为、Dock 窗口操作、Browser/WebView2、macOS/Linux GUI 也未核销。
- **规格允许的取舍：** `UI-01` 的规格要求是可持久化的首启，不规定复制参考的五步；默认关闭 omp 本身不报错。NSH 与安装版窗口框架、尺寸、主题状态和测试夹具不同，不据此判逐像素不符。
