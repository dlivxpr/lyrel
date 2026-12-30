# Lyrel × Paseo v0.23.0 UI/UX 对齐终验签收报告

> 生成时间：2026-12-30
> 分支：`integration/ui-ux-paseo-v023`
> 验证窗口：当前分支构建的 Windows host；未触碰用户现有 `C:\Users\dlivx\.lyrel`。

## 结论

工单 18 仍**不能签收为 43 景全量 Paseo v0.23.0 视觉对齐完成**。本轮完成了维护修复、当前 integration 分支 Windows 实窗的可达路径验证、Light/Dark 与 Normal/Reduced Motion 的 Gallery 组合验证、AX/键盘检查，以及旧验收进程和 `ovnfs` 残留清理。真实工作区、Pi 对话、Dock/Explorer/Diff/Browser/Schedules 等依赖工作区或更深后端协议的场景仍未完成。

本轮实现已 squash 合入本地 `main`。工单 18 已归档，未签收的验收项目由 [工单 19](issues/19-remaining-paseo-parity-and-verification.md) 继续跟踪。本报告只把有实窗或命令输出证据的范围写为已验证，不把 headless projection 或旧截图扩展为全量签收。

## 本轮代码维护

- `src/components/NewWorkspaceScreen.tsx`：effect 读取 host/project 后，将 isolation 异步加载移出 effect 执行上下文，并保留 sequence cancellation、dispose 和 loading 状态。
- `src/composer/RichComposer.tsx`：`bindDictationToggle` 的 registration/cleanup signal write 使用 `untracked`，保持立即注册和 teardown 语义。
- `src/components/WorkspaceSwitcherHud.tsx`：overlay/keymap setup 使用 guarded microtask；lifecycle cancellation 延迟到 microtask，并使 `cancel()` 的 signal write 通过 `untracked` 执行。
- `src/components/AppShell.tsx`：Command Center 打开时，`Ctrl+B` 不再修改侧栏状态。
- `src/components/shell.test.tsx`：等待实际 sidebar/collapsed toggle 状态后再执行 shell 键盘路径。

## 自动化验证

| 检查 | 结果 | 证据 |
|---|---:|---|
| `nsh check`（合并前） | 通过 | `.scratch/ui-ux-paseo-alignment/runtime/review-fixes/check-final-maintenance.log` |
| `nsh build`（合并前） | 通过 | `.scratch/ui-ux-paseo-alignment/runtime/review-fixes/build-final-maintenance.log` |
| focused tests | 35 中 33 通过、2 失败 | `.scratch/ui-ux-paseo-alignment/runtime/review-fixes/focused-final-maintenance.log` |
| `src/components/shell.test.tsx` | 该文件场景全部通过 | 同上；`Desktop shell`、Command Center、Settings、workspace switcher、sidebar display preferences 均通过 |
| dictation、Gallery、Controls、themes | 通过 | 同上 |

### 最终 focused failures

1. `src/composer/rich_composer_e2e.test.tsx` Mobile iOS：`/mock handled-command` 未出现；屏幕同时显示 `Refresh failed: Error: DAEMON_CONNECTION_LOST`。这是 isolated daemon connection loss，未伪报为通过。
2. `src/composer/rich_composer_e2e.test.tsx` Desktop 1280x800：fixture 未出现 `id:add-project-success`，屏幕停在 `Project & Workspace Creation Fixture`、`Open Add Project`、`Open New Workspace`、`Projects: 1`。未修改业务行为绕过该失败。

最终最后一次 focused 命令结果为 35 中 33 通过、2 失败；中间一次 rerun 得到 34/35，按最后一次真实输出记录。

### Signal warning 结果

隔离 Windows 服务第一次启动时仍打印过一次旧 bundle 的：

```text
warn Windows: a signal was written in an effect at cancel (WorkspaceSwitcherHud.tsx:25:34)
```

随后应用 hot reload 两次；修复后的 rebuild 没有再次打印该 warning。最后一次 `nsh check` 和 focused test 日志中没有 `signal was written in an effect`。服务日志保留在 `.scratch/ui-ux-paseo-alignment/runtime/review-fixes/windows-current-service.log`，其中的首条 warning 属于修复前的初始 build，不能单独作为修复后失败证据。

## 当前分支 Windows 实窗证据

- host executable：`C:\Users\dlivx\Documents\nsh\lyrel\.nsh\rust\target\debug\nsh-app-lyrel-native-windows-host.exe`
- dev server：隔离端口 `18910`
- isolated homes：`.scratch/ui-ux-paseo-alignment/runtime/final-windows-current/{lyrel-home,paseo-home,paseo-user-data}`
- native Host：`ROUGE`
- 当前实窗尺寸：`1200×799` 内容区域约 `1275×802` 截图 frame
- 运行时截图目录：`.scratch/ui-ux-paseo-alignment/runtime/final-windows-current/screenshots/`

### 已完成的真实 UI/AX 路径

- Welcome / empty sidebar：观察到 `切换侧栏`、`命令中心`、`新建工作区`、`暂无工作区`、`添加项目`、`导入会话`、Host/Provider/Model/Mode/Thinking、Composer、Dictation 和快捷键提示。
- Settings：真实进入并观察到 `此设备` 8 个分组（通用、主机、外观、侧边栏、聊天与面板、快捷键、通知、关于）以及 Host 下的提供商、智能体配置文件、工具与提示词、项目、工作区、语音、使用情况、终端、插件、设备、MCP 服务器、守护进程。
- Command Center：真实打开 `全部`、`工作区`、`已归档`、`操作` 四个 Tab；`已归档` 显示 `没有已归档的工作区`；`Escape` 返回壳层；`Ctrl+B` 在 Command Center 打开时保持浮层和侧栏状态；`Shift+/` 打开快捷键窗口并显示焦点搜索框与快捷键列表。
- UI Gallery：真实切换并截图四种组合，AX 明确显示 `动效状态：正常` 或 `动效状态：已减弱`：
  - `gallery-light-normal.png`
  - `gallery-dark-normal.png`
  - `gallery-light-reduced.png`
  - `gallery-dark-reduced.png`
- Project flow：在隔离运行目录创建并通过 UI 注册 `demo-repo`；Add Project 的 `已有目录`、`克隆仓库`、`新建文件夹` 三种入口均真实打开；New Workspace 真实显示 `Project directory` 和 `New worktree`，后者显示 `Branch off / Check out` 与新分支输入框。未发送 prompt、未触发真实 Pi 请求。
- Settings/Usage/Plugins/Host detail 的 Light/Dark 页面均已通过实窗 AX 读取并保存截图；页面中的 unsupported/empty 文案按实际显示记录，未伪造外部能力。

主要截图证据包括：

```text
welcome-empty-light.png
empty-shell-dark.png
settings-general-light.png
settings-appearance-dark.png
command-center-light.png
command-center-dark.png
shortcuts-dark.png
gallery-light-normal.png
gallery-dark-normal.png
gallery-light-reduced.png
gallery-dark-reduced.png
add-project-existing-light.png
add-project-clone-light.png
add-project-new-folder-light.png
workspace-isolation-menu-light.png
new-workspace-demo-light.png
new-workspace-new-worktree-light.png
new-workspace-new-worktree-dark-settled.png
settings-host-providers-dark.png
settings-host-projects-dark.png
settings-host-plugins-dark.png
settings-host-devices-dark.png
settings-host-mcp-dark.png
settings-host-daemon-dark.png
```

## Paseo v0.23.0 实机对照

本轮按要求启动了隔离的 `C:\Program Files\Paseo\Paseo.exe`，版本 `0.23.0`，使用独立 `PASEO_HOME`、`PASEO_ELECTRON_USER_DATA_DIR` 和 `127.0.0.1:57943`；没有读取或操作已有的用户 Paseo 窗口/daemon。Paseo 已跳过隔离 onboarding，仅用于同场景观察。

| 场景 | Paseo 实机证据 | Lyrel 当前分支证据 | 对齐结论 |
|---|---|---|---|
| 空壳 / New Workspace | `runtime/paseo-reference-current/screenshots/paseo-empty-shell-light.png`、`paseo-empty-shell-dark.png` | `runtime/final-windows-current/screenshots/welcome-empty-light.png`、`empty-shell-dark.png` | 左侧工作区导航、空态、中央新建工作区和 Composer 层级一致；窗口尺寸/侧栏宽度因 host frame 不同未做像素级等尺寸裁切。 |
| Settings → 通用 | `paseo-settings-light.png`、`paseo-settings-dark.png` | `settings-general-light.png`、`settings-appearance-dark.png` 及 Settings Host group 截图 | Settings 左侧分组、通用 detail card、Host 分组名称和空/unsupported 表达保持同一信息架构；Lyrel 额外显示自己的能力投影字段。 |
| Command Center | `paseo-command-center-light.png`、`paseo-command-center-dark.png` | `command-center-light.png`、`command-center-dark.png` | 四个根 Tab、居中浮层、遮罩和键盘关闭路径一致；Paseo 的默认操作列表与 Lyrel 的 capability-aware command list 不完全相同，不能声称逐项文案一致。 |
| Gallery / motion | Paseo 主题菜单实机观察 | `gallery-light-normal.png`、`gallery-dark-normal.png`、`gallery-light-reduced.png`、`gallery-dark-reduced.png` | Lyrel 四种主题/动效组合均由当前窗口 AX 显示 `动效状态：正常/已减弱`；Paseo 本轮仅作为 Light/Dark 视觉 oracle，未把 Paseo 的内部 reduced-motion 状态伪写为已测。 |

对照结果：当前可达壳层和 Settings IA 与 Paseo 的布局层级、控件密度和主题材料一致性已得到实机证据；Command Center 的动态操作内容存在能力差异，真实 workspace 深路径尚未完成，因此总体仍是**部分对齐，不是 43 景签收**。

## 未完成或不可达范围

- 参考目录的 43 张 Paseo 截图未完成逐景 Light/Dark × Normal/Reduced Motion 像素级对照；本轮证据是当前 Lyrel 实窗的可达子集，不是全量 signoff。
- 未创建真实 workspace，也未发送 Pi prompt；因此 Files、Changes、Commits、Diff、HTML/Image/Markdown preview、Terminal workspace tab、Browser 14 viewport/DevTools、Schedules、Workflows、workspace Dock 多标签和完整 workspace header 未能在当前安全范围内实测。
- 未完成真实 Pi tool-call、IndentRail、TurnFooter、ContextRing、ModelBrowser、Queue/Subagents/Tasks tracks、Realtime Voice 等有后端交互的场景。
- Onboarding 5 步、Sidebar hover/context/batch Toast、ProjectEditSheet、Workspace Scripts/Git 15 actions、Plugins 5-tab detail、外部编辑器探测和真实 plugin discovery 未完成当前分支实窗签收。
- `macOS`、`Linux`、`Web`、真机 iOS/Android 的视觉、IME、滚动回收和键盘验证未运行。
- `nsh test` 全量门禁仍未通过；当前仅有 focused 33/35 结果。根工作区 `cargo test --workspace`、`cargo clippy --workspace --all-targets` 与 wasm 共享 crate 检查也未作为本轮实窗签收的替代品运行。

## 清理与安全

- 已停止旧 `lyrel-ticket01-live` 服务树 PID `29440`；该树明确引用旧验收脚本。
- 已确认旧 `omp-ticket01-ccd1a4` worktree 的改动属于已进入当前分支历史的旧 UI commit，未发现其相对当前分支的独有未提交内容；已执行 `ovnfs rm -f omp-ticket01-ccd1a4`，`ovnfs ls` 无该残留 checkout。
- `lyrel-windows-current` 与隔离 Paseo 对照进程已停止；当前 host、隔离 daemon 和 Paseo 临时 daemon 均已退出。
- 当前 runtime 中的 `daemon-keypair.json`、SQLite DB/WAL/SHM、PID、server-id、daemon log 和中间复验产物已清理。最终截图与签收日志仅本地保留，未入 Git。用户现有 Paseo 进程未被本轮停止或操作。
- 未删除或修改 `C:\Users\dlivx\.lyrel`，未触碰用户现有 Paseo daemon，未执行 push、PR、外部发送、真实账号操作或权限变更。
