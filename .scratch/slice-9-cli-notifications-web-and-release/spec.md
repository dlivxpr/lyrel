# Slice 9：全功能 `lyrel` CLI、跨端推送与系统通知、自托管 Web 内嵌、Docker 与全平台打包发布体系

Status: resolved

> **参考基线**：`getpaseo/paseo` `v0.22.4`（commit `bc54926e5`，`Apache-2.0`）
> **技术栈**：NSH `0.11.0`（TSX + Rust nshm 全端客户端：Desktop `windows`/`macos`/`linux`、Mobile `ios`/`android`、自托管 `web`）+ 单一纯 Rust 多角色后端二进制 `lyrel`（Rust edition `2024`、Cargo `resolver = "3"`）
> **关联权威文档**：Phase 1 总装蓝图（`lyrel-paseo`）、`GLOSSARY.md`、`DESIGN.md`、ADR-0001、ADR-0002、ADR-0004、ADR-0005、Slice 0–8 规格（`slice-0-foundation` 至 `slice-8-lyrel-native-plugin-system`）
> **前置规划票据**：`03`（Terminal Worker、Push 通知与 Focus 抑制、CLI 18 组命令全景调研）、`04`（NSH `0.11.0` `nsh/desktop` / `nsh/mobile` / `nsh/updater` / `capabilities` / 通知与打包能力边界调研）、`06`（**Daemon** 核心运行时、SQLite 与权限模型）、`07`（独立进程 **Terminal worker** 版本化目录与升级保活）、`08`（**Agent session** 与零 Node.js **Provider**）、`09`（**Project** / **Workspace** / **Worktree** / **Forge**）、`12`（跨平台壳层、`singleInstance`、`open-project` 与深链路由）、`17`（**Relay** E2EE、配对、**Connected host** 与 **Hub**）、`18`（外部 MCP Server、内置隧道与 **Usage** 监控）、`19`（语音交互与 `speech` 诊断）、`20`（Lyrel 原生 **Plugin** 系统与 `plugin.notification`）、`21`（全功能 `lyrel` CLI、通知推送、Onboarding/深链/诊断、生产级 `nsh.json`、自托管 Web/Docker 与全平台打包更新定稿决策）、`22`（Slice 9 退出标准、安全红线与六平台 QA 验收矩阵）

## Problem Statement

Slice 0–8 已完整交付协议/加密/工作流基座、纯 Rust **Daemon** 核心、跨平台壳层、**Agent session** Timeline、**Composer**、零 Node.js **Provider** 矩阵、**Worktree** 生命周期、独立 **Terminal worker**、代码工作流表面、安全远连与跨机编排、外部 MCP Server 与 11+3 **Usage source** 监控、内置浏览器与自动化面板、语音交互子系统以及 Lyrel 原生 **Plugin** 系统。作为 Phase 1 收官切片，用户在命令行运维、跨端消息触达、首次上手与排障、自托管 Web/容器部署以及全平台交付更新方面仍面临六项核心缺口：

1. **缺乏统一多角色 `lyrel` 二进制与 1:1 全功能 CLI**：目前根工作区尚未建立 `lyrel-cli` crate，命令行仍停留在最小后台入口，尚未将 CLI、**Daemon**（Supervisor/Worker）、独立 **Terminal worker**、独立语音 Worker 与极速 fail-open `hooks` 收口为 ADR-0002 规定的单一 `lyrel` 二进制，也尚未 1:1 覆盖 Paseo `v0.22.4` 全部 18 个子命令组、16 个顶级快捷别名、3 个顶级命令、隐式 `<dir>` 唤醒桌面端、稳定退出码约定与独立每 **Host** CLI 设备密钥存储。
2. **缺乏服务端通知意图计算、远程推送投递与跨端冷启动深链**：协议层虽已定义 `client_heartbeat`、`register_push_token` 与 `push.unregister.request`，但 **Daemon** 尚未落地基于 `PRESENCE_THRESHOLD_MS = 180_000` 的 `computeNotificationPlan`（含 Focus 抑制、单在线客户端投递、未读 `finished` 去重、`hidePreviews` 服务端脱敏、插件通知过滤 `{ kind: "plugin", pluginId }` 与无效 Token 自动吊销）；客户端亦缺少 Desktop 系统通知/`setBadge`/可选 `Tray`、Mobile 原生 APNs/FCM Token 桥接与等待 **Directory** 就绪的冷启动深链路由，以及 Web 在线通知降级。
3. **缺乏首次上手 Onboarding、受控外部协议策略（`lyrel://`）、自动脱敏诊断中心与 About/Changelog**：新用户启动客户端时缺乏可跳过的本地 **Provider** CLI 检测、托管 **Daemon** 启停与可选 **Relay** 配对引导；外部 URL 协议与单实例启动参数尚未收口到集中式动作白名单策略；用户尚无法一键导出自动剔除并二次擦除密钥/令牌的诊断包，也缺少内嵌版本信息、更新日志与 `nsh/updater` 交互入口。
4. **缺乏生产级 `nsh.json` 最小 `capabilities` 白名单与 `ERR_ACCESS_DENIED` 可恢复引导**：客户端尚未补全面向生产打包的元数据、最小能力白名单与统一 `ERR_ACCESS_DENIED` UI 引导，且需严格落实正式打包前经用户明确确认再替换应用占位 ID `com.example.lyrel` 的发布门禁。
5. **缺乏自托管 Web UI 内嵌与轻量多阶段 Docker 部署**：**Daemon** 虽已预留静态目录 SPA 回退位置，但尚未默认嵌入 `nsh package --target web` 静态产物并支持 `--web-dir` 外部覆盖，也未提供零 Node.js、非 root、持久化 `/home/lyrel` 与端口 `6789` 的多阶段 `Dockerfile`。
6. **缺乏全平台打包、Sidecar `lyrel` 更新保活、符号表归档与 Phase 1 终验收口**：Desktop 安装包尚未与同版本唯一 `lyrel` sidecar 二进制、`nsh/updater` 及版本化 `$LYREL_HOME/terminal-worker/<ver>-<hash>/` 保活机制打通；Mobile 签名与可选 F-Droid 可复现源码构建元信息、`<Name>-<target>.map` 与 Rust 调试符号归档检查表尚未固化；Slice 9 新增客户端表面亦需在 `DESIGN.md` 登记并完成 Windows 11 实机视觉核销。

## Solution

Slice 9 在 Slice 0–8 已验收的全栈基础之上，交付 Phase 1 的最后一个端到端垂直切片，实现可独立安装、可命令行驱动、可跨端推送触达、可自托管 Web/Docker 部署并具备全平台发布规范的完整 Lyrel 1.0 基线：

1. **交付单一多角色 `lyrel` 二进制与 1:1 全功能 CLI（`lyrel-cli`）**：新增根工作区成员 `lyrel-cli`，统一承载全部 18 个子命令组（含 `worktree` 兼容别名至 `2027-01-17`、`heartbeat` 兼容 `LYREL_AGENT_ID`/`PASEO_AGENT_ID`、`speech status|test-wav`）、16 个顶级快捷别名、`clone`/`hooks`（极速 fail-open）/`onboard`（无参默认 `onboard`）、隐式 `<dir>` 唤醒桌面端 `open-project`，以及 `--daemon`、`--terminal-worker`、`--speech-worker` 内部角色入口；支持全局 `--home`、`--host`（冲突报 `TARGET_AMBIGUOUS`）、`--json`、`-v/--version`、TTY/管道自适应输出与统一退出码（`0`/`1`/`2`/`3`/`4`/`130`）；落地独立每 **Host** CLI Ed25519 密钥存储（`$LYREL_HOME/client-keypair.json.hosts/`，`0600` 原子写），并确保 **Daemon** 文件服务硬拒绝暴露。
2. **交付跨端通知意图路由、Focus 抑制与冷启动深链**：在 **Daemon** 落地 `computeNotificationPlan`（`PRESENCE_THRESHOLD_MS = 180_000`，严禁让 presence 心跳门控 `agent_stream` 正确性）、Focus 抑制、单在线客户端投递、无在线时远端推送、未读 `finished` 去重、`hidePreviews` 服务端脱敏、`{ kind: "plugin", pluginId }` 插件过滤与无效 Token 自动吊销；在客户端打通 Desktop 本地 `Notifications.show()`/`setBadge`/可选系统 `Tray`、Mobile 经 `lyrel-native` 注册 APNs/FCM Push Token（支持无闭源 FCM 降级为长连接本地通知）与冷启动点击等待 **Directory** 就绪后再路由至目标 **Agent session**、以及 Web 在线浏览器通知降级。
3. **交付可跳过 Onboarding、外部深链白名单策略、自动脱敏诊断中心与 About/Changelog**：实现可跳过的首次引导向导（探测本地 **Provider** CLI、启停托管 **Daemon** `6789`、可选 **Relay** 配对）；通过集中式外部协议策略校验 `lyrel://`（并白名单兼容导入 `paseo://` 配对链接）与单实例 `<dir>` 唤醒，拒绝未知 scheme 或任意本地执行；实现服务端与客户端协同的一键自动脱敏诊断包导出（强制剔除并正则二次擦除 `hosts.json` 凭据、`daemon-keypair.json`、`client-keypair.json*`、`pmcp_` 令牌、OAuth 密钥与 Bearer Header）；提供 About、Changelog 与 `nsh/updater` 更新交互界面。
4. **交付生产级 `nsh.json` 最小 `capabilities` 白名单与 `ERR_ACCESS_DENIED` 统一引导**：补齐应用元数据与最小 `capabilities` 白名单（以 `nsh build` 强校验拼写），为每类 `ERR_ACCESS_DENIED` 提供统一可恢复 UI 引导；遵循占位符门禁纪律，规划与验证阶段保留 `com.example.lyrel` 占位符不动，固化正式发布前经用户明确确认再替换正式反向域名 Application ID（推荐模板 `dev.lyrel.app`）的门禁与检查表。
5. **交付自托管 Web UI 内嵌、`--web-dir` 覆盖与轻量多阶段 Docker 镜像**：将 `nsh package --target web` 静态产物默认嵌入 `lyrel` 二进制并支持 `--web-dir` 外部覆盖，严格挂载在既有 HTTP 管线末位 SPA fallback（受 `daemon.listen`/`daemon.hostnames`/DNS-rebinding/Auth 保护，禁用的 `/mcp`、带 `Origin` 的 `/mcp` 与 `/api`/`/_internal`/`/public` 绝不回退 SPA）；提供轻量多阶段 `Dockerfile`（Debian slim、单一 `lyrel` 二进制 + `git` + CA 证书、非 root `lyrel` 用户、默认端口 `6789`、持久卷 `/home/lyrel`）。
6. **交付全平台打包、Sidecar `lyrel` 协同更新、符号表归档与 Windows 11 实机视觉核销**：打通 Desktop `lyrel` sidecar 同版本校验、`nsh/updater` 更新流与版本化 `$LYREL_HOME/terminal-worker/<ver>-<hash>/` 升级保活终端；固化 Desktop（`windows`/`macos`/`linux`）与 Mobile（`ios`/`android` 含可选 F-Droid 可复现构建元信息）打包、`<Name>-<target>.map` 与 Rust 调试符号归档及零密钥入仓规范；在编写新 UI 前先于 `DESIGN.md` 登记 Slice 9 Motion Inventory 行，并在当前 Windows 11 宿主完成浅/深色 × Normal/Reduced Motion 实机截图验收，对其余未实测宿主平台与真实公网推送/更新服务如实标注未测。

## User Stories

### 单一多角色 `lyrel` 二进制与全功能 CLI

1. 作为日常在终端工作的开发者，我希望只需安装一个 `lyrel` 单一二进制即可完成 CLI 操作、启停 **Daemon**、承载独立 **Terminal worker** 与语音 Worker 以及执行终端 `hooks`，无需额外安装 Node.js 或维护多个分散可执行文件，以便部署和版本管理简单可靠。
2. 作为从 Paseo 迁移过来的老用户，我希望 `lyrel` 1:1 提供全部 18 个子命令组（`agent`、`daemon`、`workspace`、隐藏兼容 `worktree`、`project`、`terminal`、`script`、`schedule`、`heartbeat`、`provider`、`usage`、`host`、`hub`、`access`、`auth`、`permit`、`plugin`、`speech`）和 16 个顶级快捷别名（`ls`/`run`/`import`/`attach`/`logs`/`stop`/`delete`/`send`/`inspect`/`wait`/`archive`/`start`/`status`/`restart`/`reload`/`pair`），以便我的现有肌肉记忆和自动化脚本能够平滑迁移。
3. 作为刚装好 `lyrel` 的新用户，我希望直接运行无参数的 `lyrel`（或仅附带 `--relay`/`--no-relay`）时自动进入 `onboard` 引导流程完成初始化、启动 **Daemon** 并输出配对信息，以便零查文档即可完成首次配置。
4. 作为习惯在目录中打开 IDE 的开发者，我希望直接运行 `lyrel <dir>`（传入现有目录路径）即可唤醒桌面客户端打开对应 **Project** / **Workspace**，以便从终端无缝切入图形界面。
5. 作为需要在自动化脚本中控制 Lyrel 的工程师，我希望所有命令统一支持 `--home`、`--host`、`--json` 与 `-v/--version`，在 `--host` 参数冲突时明确报 `TARGET_AMBIGUOUS`，自动区分 TTY 交互式终端与非交互管道输出，并返回稳定可预期的退出码（`0` 成功、`1` 通用/远端错误、`2` 参数/冲突、`3` 权限/鉴权拒绝、`4` 目标不存在、`130` 中断），以便 CI 和 Shell 脚本能可靠解析结果。
6. 作为在多个 **Agent session** 内使用周期性提醒的代理或开发者，我希望 `lyrel heartbeat create|update|delete` 识别 `LYREL_AGENT_ID` 并向后兼容读取 `PASEO_AGENT_ID`，同时强制校验目标归属权，以便仅能操作当前 **Agent session** 自身的 **Heartbeat**。
7. 作为排查本地语音故障的用户，我希望 `lyrel speech status` 和 `lyrel speech test-wav` 落地真实的本地语音状态检查与离线 WAV 测试能力（超越原版空占位命令），以便无需打开图形界面也能快速验证语音子系统。
8. 作为启用了终端代理钩子的用户，我希望 `lyrel hooks <agent> <event>` 启动极快且全程 fail-open——无论环境变量缺失、参数解析失败还是 **Daemon** 不可达都静默无报错退出，以便绝不会卡住或破坏我的日常 Shell 交互。
9. 作为希望通过命令行快速克隆并接入仓库的开发者，我希望使用 `lyrel clone <repo> --dir <path> [--protocol https|ssh]` 克隆仓库并自动注册 **Workspace**，以便一步完成拉代码到启动代理的准备工作。
10. 作为依赖旧脚本的过渡期用户，我希望隐藏的 `lyrel worktree ls|create|archive` 兼容别名在 `2027-01-17` 到期窗口前继续映射到 `lyrel workspace`，以便旧自动化流程不会突然中断。
11. 作为管理多台远程 **Host** 的安全工程师，我希望 CLI 的 Ed25519 设备密钥按 **Host** 分文件存于 `$LYREL_HOME/client-keypair.json.hosts/`（`0600` 原子写），与图形客户端 `SecureStore` 相互隔离，且 **Daemon** 文件预览与下载接口硬拒绝暴露任何 `client-keypair.json*` 文件，以便密钥绝不会被意外读取或跨机器串用。

### 跨端通知意图计算、Focus 抑制与远程推送

12. 作为同时在桌面和手机使用 Lyrel 的用户，我希望当我正盯着某个活跃的 **Agent session** 或 **Terminal** 时（客户端在线、可见且聚焦于该目标），系统同时抑制应用内弹窗与手机推送通知，以免我在看屏幕时反复被打扰。
13. 作为在多个窗口或 **Device** 上保持在线的用户，我希望当我未聚焦目标但仍有至少一个客户端在 `180_000 ms` 存在阈值内在线时，仅向最近活跃的 1 个客户端投递应用内通知而不触发手机推送，以便避免多端同时弹窗轰炸。
14. 作为离开电脑等待长任务完成的用户，我希望在所有客户端都不在线时，**Daemon** 通过远程推送通知我 **Agent session** 完成、需要审批或 **Terminal** 需要输入，并且同一未读 `finished` 时间戳只推送一次（之前被 focus 抑制的不误记为已推送），以便及时获知进展且不被重复提醒。
15. 作为注重消息一致性的开发者，我希望 presence 心跳仅用于通知决策，绝不门控 `agent_stream` 订阅或数据正确性，以便哪怕心跳延迟或暂缺，对话流与状态同步也完全不受影响。
16. 作为注重锁屏隐私的用户，我希望开启 `hidePreviews` 偏好后，**Daemon** 在发出远程推送前在服务端彻底剥离消息正文预览与本地路径，仅保留最小路由 ID，以便锁屏界面与第三方推送通道绝不接触敏感代码或对话内容。
17. 作为安装了多个 **Plugin** 的移动端用户，我希望能够按 `{ kind: "plugin", pluginId }` 粒度控制是否接收特定 **Plugin** 的推送通知，以便只保留真正重要的扩展提醒。
18. 作为长期使用移动端推送的用户，我希望当远程推送网关返回 `DeviceNotRegistered` 或 `InvalidCredentials` 时，**Daemon** 自动吊销本地持久化的失效 Push Token，以便避免反复向作废设备重试推送。
19. 作为桌面端用户，我希望在在线长连接下收到本地系统通知、同步窗口/Dock/Taskbar 未读角标，并可选择启用系统 `Tray` 图标与菜单快速查看状态和切回主窗口，以便后台运行 Lyrel 时也能第一时间感知待办事件。
20. 作为移动端用户，我希望 App 通过原生能力注册 APNs（iOS）或 FCM（Android）Push Token，并且当我从冷启动点击通知栏消息进入 App 时，客户端先等待 **Directory** 同步就绪再准确路由到目标 **Agent session**，以便不会落入空白页或无效会话。
21. 作为注重开源纯净度的 Android F-Droid 用户，我希望在不含闭源 FCM 服务的源码构建变体中，通知功能优雅降级为长连接本地通知而不报错崩溃，以便在无 Google 服务环境下稳定使用。
22. 作为使用自托管 Web 端的用户，我希望在浏览器在线时按浏览器通知权限降级展示本地通知（无原生 APNs/FCM 依赖），以便在 Web 端也能及时获知代理状态变化。

### Onboarding、外部深链协议（`lyrel://`）、脱敏诊断与 About/Changelog

23. 作为首次打开 Lyrel 客户端的新用户，我希望看到清晰且随时可跳过的 Onboarding 向导，帮我自动检测本机已安装的 **Provider** CLI、启停本地托管 **Daemon**（端口 `6789`）并提供可选的 **Relay** 配对指引，以便快速进入可用状态而不被强制流程卡住。
24. 作为从外部浏览器、终端或邀请链接唤起 Lyrel 的用户，我希望 `lyrel://` 深链（以及白名单兼容导入的 `paseo://` 配对链接）统一经由 `external-protocol-policy` 校验动作白名单，直接拦截并拒绝未知 scheme、路径穿越或任何试图触发任意本地命令执行的链接，以便点击外部链接安全可控。
25. 作为通过命令行或文件管理器多次打开目录的桌面端用户，我希望在 `"singleInstance": true` 下重复启动不会开出冲突的孤立实例，而是将合法 `<dir>` 路由交给已运行的桌面实例打开对应 **Project** / **Workspace**，以便保持工作区整洁统一。
26. 作为遇到故障需要提交反馈的用户，我希望在设置中一键导出自动脱敏诊断包，系统自动剔除 `daemon-keypair.json`、`client-keypair.json*` 与 `hosts.json` 凭据段，并对日志与快照做正则二次擦除（覆盖 `pmcp_` 令牌、OAuth 密钥、Bearer Header 等），以便我可以放心把诊断包发给维护者而不泄露任何凭据。
27. 作为关心版本迭代的用户，我希望在 About 页面清晰查看当前客户端版本、壳运行时信息、本地可读 Changelog，并能在桌面端通过 `nsh/updater` 检查、下载与安装更新（Web 与开发态诚实隐藏安装控件），以便随时了解新能力并安全升级。

### 生产级 `nsh.json`、`capabilities` 白名单与 `ERR_ACCESS_DENIED` 引导

28. 作为安全审查人员，我希望 `nsh.json` 明确声明生产级最小 `capabilities` allowlist（仅开放客户端实际需要的网络、剪贴板、文件选择、语音、音频、通知、外链、窗口与应用能力），并由 `nsh build` 在每次构建中强校验拼写正确性，以便杜绝过宽权限或静默失效的能力声明。
29. 作为遇到权限受限的终端用户，我希望客户端针对每一种 `ERR_ACCESS_DENIED` 都呈现统一、清晰且可操作的恢复引导（解释受限原因与如何授权/跳转系统设置），而不是抛出原始英文错误码或静默无响应，以便我能自助解除阻碍。
30. 作为仓库维护者，我希望在正式发布打包前未经我明确确认绝不擅自修改 `nsh.json` 中的 `com.example.lyrel` 占位符 ID，同时在发布检查表中清晰记录正式反向域名 ID 模板（如 `dev.lyrel.app`）与替换门禁，以便发布标识受控可追溯。

### 自托管 Web UI 内嵌与轻量多阶段 Docker 部署

31. 作为自托管部署者，我希望 `lyrel daemon` 默认内嵌并同源提供 `nsh package --target web` 静态产物，同时支持 `--web-dir <path>` 覆盖外部静态目录，并严格受 `daemon.listen`、`daemon.hostnames`、DNS-rebinding 校验与鉴权保护，以便开箱即可通过浏览器安全访问我的 **Daemon**。
32. 作为运维安全工程师，我希望自托管 Web SPA fallback 严格挂载在 `/mcp`、`/_internal/*`、`/ws`、`/api/*` 与 `/public/*` 之后——当 `/mcp` 被禁用或携带 `Origin` 头时返回精确 JSON `404`/`403` 而绝不回落到 SPA HTML，且静态文件服务硬拦截目录穿越与符号链接逃逸，以便消除路由混淆与敏感接口探测风险。
33. 作为习惯容器化运维的工程师，我希望仓库提供开箱即用的轻量多阶段 `Dockerfile`（基于精简 Debian slim，仅含单一 `lyrel` 二进制、`git` 与 CA 证书，零 Node.js 运行时，以非 root `lyrel` 用户运行，暴露端口 `6789` 并持久化 `/home/lyrel`），以便用一条命令即可在服务器或 NAS 上安全拉起 Lyrel。

### 全平台打包、Sidecar 更新保活、符号表归档与视觉核销

34. 作为桌面端用户，我希望各平台安装包在对应宿主 OS 上构建并随包携带同版本唯一 `lyrel` sidecar 二进制；当通过 `nsh/updater` 升级应用时，客户端配合版本化的 `$LYREL_HOME/terminal-worker/<ver>-<hash>/` 目录实现全平台（含 Windows）不锁可执行文件且尽可能保留活跃 **Terminal** 会话，以便升级过程平滑不中断手头任务。
35. 作为移动与桌面发布负责人，我希望发布流程规范化归档每次构建的 `<Name>-<target>.map` 映射文件与 Rust 调试符号，支持可选 F-Droid 可复现构建元信息，且严禁将任何签名证书、公证凭据、更新私钥或 API Key 写入仓库，以便崩溃可回溯且供应链安全合规。
36. 作为设计系统与无障碍负责人，我希望在编写 Slice 9 新客户端表面之前先于 `DESIGN.md` Motion Inventory 新增条目，并在当前 Windows 11 宿主实机核验 Onboarding 向导、通知与 `ERR_ACCESS_DENIED` 引导、诊断导出以及 About/Changelog/Updater 界面在浅/深色 × Normal/Reduced Motion 下的视觉质量、键盘导航、焦点恢复与语义色对比度，同时对未在对应宿主实测的平台与真实公网服务如实标注未测。

## Implementation Decisions

### 1. 工作区拓扑、单一多角色二进制与隔离红线（ADR-0001、ADR-0002、ADR-0005）

- 根 Cargo Workspace 新增第 7 个成员 crate **`lyrel-cli`**，编译产出 ADR-0002 规定的单一多角色原生 Rust 二进制 **`lyrel`**，统一承载：
  - 全功能 `clap` CLI 前端；
  - `--daemon`（Supervisor 与 Worker **Daemon**）；
  - `--terminal-worker`（`--launch` 短命脱离启动器与 `--serve` 独立 **Terminal worker**）；
  - `--speech-worker`（独立本地语音 Worker 子进程）；
  - 极速 `hooks`（终端代理活动 fail-open 上报）。
- 保持根 Cargo Workspace 与独立 `lyrel-native` Workspace 的严格隔离；`lyrel-protocol`、`lyrel-crypto` 与 `lyrel-workflows` 继续保持零 `nsh-core`、零 `tokio` 且在 `wasm32-unknown-unknown` 下编译干净。
- 严守隔离红线：全部 CLI、**Daemon**、推送令牌、诊断与打包验证状态仅使用 `$LYREL_HOME`（默认 `~/.lyrel`）与默认端口 **`6789`**（自动化测试一律使用临时目录与动态端口 `0`），严禁触碰、读取或重启 `~/.paseo` 与端口 `6767`。
- **占位符 ID 门禁**：规划、实现与日常验证阶段保持 `nsh.json` 中现有的 `com.example.lyrel` 占位符不变，严禁在未获用户明确确认前私自修改；发布文档与门禁检查表中记录正式反向域名 Application ID 模板（推荐 `dev.lyrel.app`）及替换前确认步骤。

### 2. 全功能 `lyrel` CLI（`clap`）命令树、退出码与每 Host 独立密钥

- **1:1 对齐 Paseo `v0.22.4` 命令全集**：
  - **18 个子命令组**：
    - `agent`：`ls`、`run`、`import`、`attach`、`logs`、`open`、`stop`、`delete`、`send`、`inspect`、`wait`、`mode [id] [mode] [--list]`、`archive`、`reload`、`detach`、`update [--name] [--thinking] [--label]`；
    - `daemon`：`start`、`run`、`status`、`stop`、`restart`、`reload`、`pair`、`config (get [path] | set <path> <value> | unset <path>)`、`set-password [--remove]`（并支持 `--web-dir <path>` 覆盖自托管 Web 静态目录）；
    - `workspace`：`setup`、`create`、`ls`、`rename`、`archive`；
    - `worktree`（hidden COMPAT 别名，计划到期 `2027-01-17`）：`ls`、`create`、`archive`，直接映射到 `workspace`；
    - `project`：`create`、`ls`、`rename`、`delete`；
    - `terminal`：`ls`、`create`、`kill`、`capture`、`send-keys`；
    - `script`：`ls`、`start <name>`、`stop <name>`；
    - `schedule`：`create`、`ls`、`inspect <id>`、`logs`、`pause <id>`、`resume <id>`、`delete <id>`、`run-once`、`update`；
    - `heartbeat`：`create`、`update`、`delete <id>`（基于 `schedule` 的 **Agent session** 作用域封装，优先读取 `LYREL_AGENT_ID` 并向后兼容 `PASEO_AGENT_ID`，强制 `requireOwnedHeartbeat` 归属校验）；
    - `provider`：`ls`、`models`、`diagnostic`；
    - `usage`：`ls`、`inspect`；
    - `host`：`ls`、`add <connection>`、`update <registration-id>`、`inspect <id>`、`enable <id>`、`disable <id>`、`rm <id>`；
    - `hub`：`login`、`init`、`connect`、`status`、`disconnect`、`permissions (list | grant <perm> | revoke <perm>)`、`projects`、`export`、`deploy`、`run`、`logout`；
    - `access`：`status`、`enable`、`disable`、`require-relay-invites`、`invite`、`ls`、`revoke`；
    - `auth`：`ls`、`login <source-id>`、`start <source-id>`、`observe <attempt-id>`、`input <attempt-id>`、`cancel <attempt-id>`、`disconnect <source-id>`、`revoke <source-id>`（面向 **Plugin** 认证源，与 **Daemon** 配对区分）；
    - `permit`：`ls`、`allow`、`deny`；
    - `plugin`：`init`、`ls [id]`、hidden `status [id]`、`logs <id>`、`install [id]`（别名 `add`）、`update`、`reload <id>`、`enable <id>`、`disable <id>`、`require`、`unrequire`、`remove <id>`（直接消费 Slice 8 落地的 `Plugins` 19 入 / 22 出 RPC 与日志接口）；
    - `speech`：`status`、`test-wav`（直接复用 Slice 7 本地语音诊断与离线 WAV 测试能力）。
  - **16 个顶级快捷别名**：`ls`（`agent ls`）、`run`（`agent run`）、`import`（`agent import`）、`attach`（`agent attach`）、`logs`（`agent logs`）、`stop`（`agent stop`）、`delete`（`agent delete`）、`send`（`agent send`）、`inspect`（`agent inspect`）、`wait`（`agent wait`）、`archive`（`agent archive`）、`start`（`daemon start`）、`status`（`daemon status`）、`restart`（`daemon restart`）、`reload`（`daemon reload`）、`pair`（`daemon pair`）。
  - **3 个顶级命令与隐式 `<dir>`**：
    - `clone <repo> --dir <path> [--protocol https|ssh]`：克隆仓库并向 **Daemon** 注册 **Workspace**（所有 `git` 调用一律 `shell: false`）；
    - `hooks <agent> <event>`：极速冷启动且全程 fail-open，缺环境、解析错误或网络不可达时静默退出 `0` 绝不阻塞终端；
    - `onboard`：首次初始化、启动托管 **Daemon** 并输出配对信息；无参数或仅传 `--relay`/`--no-relay` 时默认执行 `onboard`；
    - 隐式 `<dir>`：参数分类器识别为现有目录路径时路由为桌面端 `open-project` 唤醒（经外部协议/单实例策略校验，绝不执行任意外部命令）。
- **全局选项、交互模式与稳定退出码**：
  - 全局支持 `--home`、`--host`（重复或矛盾指定报 `TARGET_AMBIGUOUS`）、`--json`、`-v`/`--version`。
  - 区分交互式 TTY 与非交互管道输出（管道或 `--json` 下输出纯结构化文本/JSON，禁止 ANSI 控制符污染与无限交互阻塞）。
  - 全 CLI 统一退出码：`0` 成功、`1` 通用/远端错误、`2` 参数校验或目标冲突（含 `TARGET_AMBIGUOUS`）、`3` 权限或鉴权拒绝、`4` 目标资源不存在、`130` 中断信号（SIGINT）。
- **每 Host 独立 CLI 设备密钥存储**：
  - CLI 使用独立于图形 App `SecureStore` 的每 **Host** Ed25519 密钥对，按规范化目标分文件存于 `$LYREL_HOME/client-keypair.json.hosts/`，采用临时文件 + `0600` 权限原子替换写入；只读兼容历史单文件（绝不删改）。
  - **Daemon** 文件守卫与 `file-transfer` 服务保持对 `client-keypair.json*` 前缀文件的硬拒绝，永不通过 HTTP/WS 暴露。

### 3. 跨端通知路由、Focus 抑制与冷启动深链

- **服务端 `computeNotificationPlan` 与存在判定**：
  - 复用 `lyrel-protocol` 既有的 `client_heartbeat`、`register_push_token` 与 `push.unregister.request` / `.response` 契约，在 **Daemon** 落地通知路由引擎与受限权限磁盘令牌存储。
  - 在线存在阈值固定为 **`PRESENCE_THRESHOLD_MS = 180_000`**（3 分钟内活跃）；**强制纪律：presence 心跳仅用于通知路由决策，绝不门控 `agent_stream` 订阅或数据同步正确性**。
  - 决策分支：
    1. 若任一在线且 `appVisible === true` 的客户端正聚焦于目标（`focusedAgentId` 或 `focusedTerminalId`），返回 `suppressedByFocus: true`，同时抑制应用内通知与远程推送；
    2. 否则若存在至少一个在线客户端，仅选择最近活跃的 1 个客户端投递应用内通知，`shouldPush: false`；
    3. 仅在无任何在线客户端时允许远程推送（`shouldPush: pushEligible`）。
  - 未读 `finished` 去重：按目标记录最近已通知的未读完成时间戳，同一时间戳仅通知一次；被 Focus 抑制的事件不写入已通知记录。
  - `hidePreviews` 服务端脱敏：当某令牌偏好启用 `hidePreviews` 时，服务端在发出远程推送负载前彻底移除预览文本与文件路径，仅保留最小路由标识（`serverId` / `workspaceId` / `agentId` / `terminalId`）。
- **Push 投递、插件通知过滤与失效吊销**：
  - 消费 Slice 8 `PluginNotificationDispatcher` 输出的规范化 `plugin.notification` 事件，支持按令牌偏好 `{ kind: "plugin", pluginId }` 过滤；
  - 远程推送出站客户端支持可配置端点（生产默认走推送网关、测试指向本地 loopback mock HTTP 服务，遵循统一出站代理与禁用不安全重定向纪律），单批上限 `100` 条、默认高优先级（降低 Android Doze 延迟）；收到 `DeviceNotRegistered` 或 `InvalidCredentials` 回执时自动吊销对应持久化令牌。
- **三端客户端通知承载与冷启动深链**：
  - **Desktop**：在线长连接时调用 NSH `Notifications.show()`、`setBadge` 更新未读角标，并提供可选系统 `Tray` 图标/菜单（遵循平台约束：Windows 托盘不依赖 `title` 文本，Linux 容忍 `bounds` 为空）。
  - **Mobile**：在 `lyrel-native` 暴露原生 APNs（iOS）/ FCM（Android）Push Token 桥接契约与回调（`#[cfg]` 隔离原生平台，`wasm32` 编译干净）；无闭源 FCM 的构建变体（如可选 F-Droid 构建）自动降级为长连接本地通知；冷启动点击通知深链时先暂存待决路由，等待 **Directory** 首次同步就绪后再解析并跳转目标 **Agent session**（若目标已不存在则给出可恢复提示并落回安全视图）。
  - **Web**：在线状态下按浏览器通知权限降级为本地通知提示。

### 4. Onboarding、外部深链协议（`lyrel://`）、自动脱敏诊断中心与 About/Changelog

- **可跳过 Onboarding 向导**：
  - 首次启动展示并支持随时跳过（可从 Settings 重新触发），覆盖三项核心步骤：
    1. 探测本机已安装的 **Provider** CLI 可用状态并展示快捷安装说明；
    2. 启停本地托管 **Daemon**（端口 `6789`）并反馈健康状态；
    3. 可选 **Relay** 配对引导（复用 Slice 4 的二维码/配对邀请流）。
- **集中式外部深链策略（`external-protocol-policy`）**：
  - 正式支持 `lyrel://` 深链，同时按白名单兼容导入 `paseo://` 配对邀请链接；
  - 所有外部 URL、系统 `openFiles` 与 Desktop `"singleInstance": true` 的 `secondInstance` 参数必须通过集中式白名单动作策略校验（仅允许合法不透明 ID 路由、配对导入与经规范校验的 `<dir>` `open-project`），硬拒绝未知 scheme、路径穿越、控制字符与任何任意本地命令执行。
- **自动脱敏诊断包导出**：
  - 接线 `diagnostics.request` / `diagnostics.response` 与客户端本地运行摘要，执行双层强制脱敏导出：
    1. **文件/结构级剔除**：绝不纳入 `daemon-keypair.json`、`client-keypair.json*`、`hosts.json` 凭据段、OAuth 签名密钥与未脱敏认证头；
    2. **正则二次擦除**：对全部日志文本、配置摘要与元数据执行二次正则擦除，覆盖 `pmcp_<16hex>_<43base64url>` 令牌、`Authorization: Bearer` 凭据、API Key、私钥块与敏感 Query Token。
- **About、Changelog 与 `nsh/updater` 集成**：
  - 在 Settings `about` 页面展示客户端版本、壳信息（`shellInfo`）、内嵌可读 Changelog、一键导出脱敏诊断包入口与更新检查状态；
  - Desktop 接入 `nsh/updater`（`checkForUpdate`、`downloadUpdate`、`promptForUpdate`、`installAndRestart`、`installOnQuit`）；Web 与开发态优雅隐藏/禁用不适用操作。

### 5. 生产级 `nsh.json` 元数据、最小 `capabilities` 白名单与 `ERR_ACCESS_DENIED` 引导

- 完善 `nsh.json` 面向生产的元数据模板（应用名称、图标与启动屏资源声明、`"singleInstance": true`、`schemes: ["lyrel", "paseo"]`、Windows `backdrop` 与自绘 `titleBar`）及最小 `capabilities` 白名单（按需精确声明 `network`、`webview`、`clipboard`、`picker`、`speech`、`audio`、`notifications`、`openUrl`、`windows`、`application` 等），由 `nsh build` 作为 CI 强制门禁校验所有字段拼写与合法性。
- 保留 `com.example.lyrel` 占位符不变，直至正式发布打包前获用户明确确认后再替换为目标反向域名 Application ID（如 `dev.lyrel.app`）。
- 建立统一的 `ERR_ACCESS_DENIED` 错误映射与可恢复 UI 引导组件：当剪贴板、文件选择器、通知、外链、语音/音频、窗口或网络能力被拒收时，向用户清晰说明受限能力与恢复步骤（Mobile 提供跳转系统应用设置入口）。

### 6. 自托管 Web UI 内嵌、`--web-dir` 覆盖与轻量多阶段 Docker 部署

- **自托管 Web 同源托管**：
  - `lyrel daemon` 默认内嵌 `nsh package --target web` 产出的静态资源（支持编译期嵌入式资产与运行时 `--web-dir <path>` 外部覆盖）；
  - 严格维持锁定 HTTP 中间件顺序：① DNS-rebinding `Host` 校验 → ② 外部 `/mcp` 与兼容 `/mcp/agents`（带 `Origin` 硬拒 `403`、禁用返回 JSON `404` 绝不回退 SPA）→ ③ `/_internal/mcp/agents` 与 `/api/terminal-activity` → ④ `/ws` → ⑤ `/healthz`、Bearer Auth/CORS 与静态资源 / SPA fallback；
  - 保留前缀（`/api`、`/mcp`、`/_internal`、`/public`）绝不回退 `index.html`；静态文件读取强制拦截 `..`、反斜杠、NUL 字节与符号链接逃逸，并输出准确 `Content-Type` 与缓存策略。
- **轻量多阶段 `Dockerfile`**：
  - 多阶段构建：构建阶段产出 release 单一 `lyrel` 二进制与自托管 Web 静态产物；运行阶段采用精简 Debian slim 镜像，仅安装 `git` 与 CA 证书，零 Node.js 运行时；
  - 以非 root `lyrel` 用户运行，默认暴露端口 **`6789`**，声明持久卷 **`/home/lyrel`**，配置容器 `/healthz` 健康检查与清晰环境变量说明（`$LYREL_HOME`、监听地址与外置 `--web-dir`）。

### 7. 全平台打包、Sidecar `lyrel` 更新保活、符号表归档与发布治理

- **Desktop（`windows` / `macos` / `linux`）**：
  - 每个桌面目标必须在各自对应宿主 OS 上通过 `nsh package --target <target>` 构建，随包携带同版本唯一 `lyrel` sidecar 二进制；
  - 客户端 `DesktopDaemon` 启动与更新协同逻辑校验 sidecar 版本一致性，并与版本化 `$LYREL_HOME/terminal-worker/<ver>-<hash>/` 目录及脱离进程树启动器配合，实现全平台（含 Windows）更新时不锁旧可执行文件并尽可能保留活跃 **Terminal**。
- **Mobile（`ios` / `android`）**：
  - 遵循原生签名构建流程（iOS 须 macOS 宿主，Android 须 Android SDK）；
  - Android 补充可选 F-Droid 可复现源码构建元信息与构建说明（剔除闭源 FCM 后优雅降级至长连接本地通知）。
- **符号表归档、密钥红线与文档治理**：
  - 每次发布打包强制归档 `<Name>-<target>.map` 映射文件与 Rust 调试符号；
  - 签名证书、公证凭据、更新私钥、OAuth/API Key 严禁入仓；
  - 发布检查表涵盖中英文 README 同步维护与“先英文后简体中文”的 Release Notes 规范。

### 8. 设计系统、`src/ui/` 红线与 `DESIGN.md` Motion Inventory 核销

- 严格遵守 `src/ui/` 三条红线（页面与特性组件仅组合 `src/ui/` 与布局原语，严禁直接导入 `nsh/base` 或写裸色值）；图标统一走 Lucide `Icon`；`locales/en.yml` 与 `locales/zh-CN.yml` 保持 100% 键对等，所有界面文案严格采用 `GLOSSARY.md` 规范术语。
- 在编写任何 Slice 9 新客户端界面前，先于 `DESIGN.md` Motion Inventory 中新增 `Onboarding, Notifications, Permission Guidance, Diagnostics & About/Updater` 行（明确状态变化、原生动画工具、Token 与 Reduced Motion 回退），收口时按 Windows 11 实机结果如实核销。

## Testing Decisions

### 测试原则

- 仅测试外部可观察行为（真实 `lyrel` 多角色进程 CLI 交互与退出码、独立每 **Host** 密钥权限与文件服务防暴露、真实 WS 心跳/Push Token 与 loopback mock Push 网关路由、Focus 抑制与 `hidePreviews` 脱敏、真实 HTTP 自托管 Web 与保留前缀隔离、双层诊断包脱敏、冷启动等待 **Directory** 就绪深链、Onboarding / 外部协议白名单 / `ERR_ACCESS_DENIED` 引导 / `nsh/updater` 交互、`nsh package` 打包产物联调与 Windows 11 实机浅/深色截图），不测试私有实现细节，不 mock `nsh/base`。
- 全量自动化测试必须离线、确定性、隔离可复现：强制使用临时 `$LYREL_HOME` 与动态端口 `0`，不连接真实公网推送网关（APNs/FCM/Expo）、更新服务器或外部仓库，严禁触碰 `~/.paseo` 与端口 `6767`，严禁使用固定 `sleep`（统一 `waitFor` / `waitUntil`）。
- 无头 TSX 测试必须显式声明桌面（`platform: "windows" | "macos" | "linux"`）或移动（`platform: "ios" | "android"`）与对应视口，使用 `role:`、`label:`、`id:` 等可访问性选择器。
- **诚实报告纪律**：无头测试通过不代表颜色、布局、通知/向导弹窗或动效已正确渲染；Slice 9 必须在当前 Windows 11 宿主实机运行浅/深色 × Normal/Reduced Motion 截图验收，核销 `DESIGN.md` 新增 Motion Inventory 行；macOS、Linux、iOS、Android 真机打包签名与实机视觉、真实 APNs/FCM 通道、公网更新服务器以及实时 Web 浏览器视觉必须明确标注未测。

### 两条已确认的最高层测试缝（零新增内部缝）

1. **缝 1（后端、多角色 `lyrel` 二进制与自托管 Web/Docker 最高层黑盒缝）：真实编译出的单一多角色 `lyrel` 二进制进程 + 隔离临时 `$LYREL_HOME` / 动态端口 `0` + 离线 loopback Mock Push HTTP 服务 + 静态 Web 产物目录（`cargo test -p lyrel-cli -p lyrel-daemon`，配合 `cargo test --workspace`、三共享 crate `wasm32-unknown-unknown` 门禁及 `Dockerfile` 校验）**
   - **被测模块**：`lyrel-cli` 单一多角色入口、全部 18 个子命令组 + 16 个顶级快捷别名 + `clone`/`hooks`/`onboard` + 隐式 `<dir>`、全局参数与退出码、每 **Host** 独立 CLI 密钥存储；`lyrel-daemon` 通知意图引擎（`computeNotificationPlan`）、Push 令牌存储与投递/吊销/脱敏/插件过滤、自托管 Web 内嵌与 `--web-dir` SPA 中间件、`diagnostics.request` 服务端脱敏；多阶段 `Dockerfile`。
   - **覆盖范围**：
     - **多角色分发与全量 CLI 契约**：真进程执行 `lyrel` 验证 CLI、`--daemon`、`--terminal-worker`、`--speech-worker` 与极速 fail-open `lyrel hooks`；覆盖 18 组子命令（含 hidden `worktree` 兼容、`heartbeat` 兼容 `LYREL_AGENT_ID`/`PASEO_AGENT_ID`、`speech status|test-wav`）、16 顶级别名、无参默认 `onboard`、隐式 `<dir>` 分类；验证 `--home`/`--host`（冲突 `TARGET_AMBIGUOUS`）/`--json`/`-v`、TTY vs 管道输出与全部退出码（`0`/`1`/`2`/`3`/`4`/`130`）；验证 `$LYREL_HOME/client-keypair.json.hosts/` 原子写与 **Daemon** 文件服务硬拒绝读取 `client-keypair.json*`。
     - **通知路由、Focus 抑制与 Push 投递**：通过真实 WS 客户端发送 `client_heartbeat`、`register_push_token`、`push.unregister.request` 并对接本地 loopback mock Push HTTP 服务，验证 `PRESENCE_THRESHOLD_MS = 180_000`、Focus 抑制（同时抑应用内与推送）、单在线客户端应用内投递、无在线时远端推送、未读 `finished` 去重、`hidePreviews` 服务端剥离正文与路径、`{ kind: "plugin", pluginId }` 过滤、`DeviceNotRegistered`/`InvalidCredentials` 自动吊销，且断言缺失心跳绝不影响 `agent_stream` 正常订阅与增量投递。
     - **自托管 Web SPA 与安全边界**：验证内嵌静态产物与 `--web-dir` 覆盖正常返回 SPA 资源并受 `daemon.hostnames`/DNS-rebinding/Auth 保护；验证禁用 `/mcp` 返回 JSON `404`、带 `Origin` 的 `/mcp` 返回 `403`、`/api/*` 与 `/_internal/*` 绝不回退 SPA；验证目录穿越与 symlink 逃逸被拦截。
     - **诊断包脱敏与容器构型**：调用 `diagnostics.request` 验证 `hosts.json` 凭据、`daemon-keypair.json`、`client-keypair.json*`、`pmcp_` 令牌、OAuth 密钥与 Bearer Header 零泄露；校验 `Dockerfile` 多阶段结构、非 root `lyrel` 用户、端口 `6789`、持久卷 `/home/lyrel` 与健康检查（宿主具备 Docker 引擎时补充构建与 `/healthz` 实测，否则如实标未测）。
   - **先例**：自然延续 Slice 1–8 的独立进程黑盒集成测试缝，并将被测进程收口为 ADR-0002 单一 `lyrel` 二进制。

2. **缝 2（客户端全栈、通知/引导/诊断/更新 UI 与跨目标打包门禁最高层应用缝）：既有 NSH 客户端应用缝（`ext/lyrel-native` `cargo test` + `nsh/test` `open(...)` 显式 Desktop/Mobile 视口 + `nsh check` / `nsh build` / `nsh package --target web` 及当前 Windows 11 宿主打包与实机视觉核销）**
   - **被测模块**：`lyrel-native` Mobile APNs/FCM Push Token 桥接、Desktop sidecar `lyrel` 版本校验与升级保活协同、客户端诊断包二次正则脱敏导出与 `wasm32` 条件隔离；客户端通知路由与冷启动 **Directory** 等待、Onboarding 向导、外部协议白名单策略（`lyrel://`/`paseo://`/`secondInstance` `<dir>`）、诊断导出、About/Changelog/`nsh/updater`、生产级 `nsh.json` 最小 `capabilities` 与 `ERR_ACCESS_DENIED` UI 引导；Web/Desktop 打包与符号表检查。
   - **覆盖范围**：
     - **原生边界与 `wasm32` 隔离**：验证 Mobile Push Token 注册/吊销与无 FCM 降级契约、Desktop sidecar 版本一致性与 `terminal-worker/<ver>-<hash>/` 协同、客户端诊断导出双层脱敏（确认密钥/令牌/Bearer Header 零残留），以及 `wasm32` 零原生依赖泄漏。
     - **跨端 UI 与交互（显式 `windows` 桌面与 `ios`/`android` 移动视口）**：验证 Desktop 本地通知/`setBadge`/可选 `Tray` 交互、Mobile 冷启动通知点击等待 **Directory** 就绪后再路由目标 **Agent session**、Web 浏览器通知降级；验证 Onboarding 向导完整路径与一键跳过；验证 `external-protocol-policy` 放行合法 `lyrel://` 与 `paseo://` 配对链接并拒绝非法 scheme/路径穿越/本地执行，以及桌面 `secondInstance` `<dir>` 唤醒；验证诊断导出、About/Changelog、`nsh/updater` 提示流以及各类 `ERR_ACCESS_DENIED` 可恢复 UI 引导。
     - **打包联调与当前宿主（Windows 11）实机视觉核销**：执行 `nsh build` 校验 `nsh.json` 最小 `capabilities` 拼写；执行 `nsh package --target web` 并将真实打包产物接入 `lyrel daemon --web-dir` 端到端冒烟验证；核查符号表 `<Name>-<target>.map` 归档与零签名/更新密钥入仓及 `com.example.lyrel` 未被私自篡改；在 Windows 11 宿主采集浅/深色 × Normal/Reduced Motion 截图，核销 `DESIGN.md` 新增 Slice 9 Motion Inventory 行（含键盘导航、焦点恢复与语义色对比度），对未测宿主平台与真实公网服务如实标注未测。
   - **先例**：直接复用 Slice 1–8 的 NSH 全栈应用缝与 Windows 11 实机视觉核销流程。

### 双工作区与跨目标强制验收门禁

Slice 9 完成前必须全绿通过以下命令：

```bash
# 根 Cargo Workspace 与 wasm32 共享三 crate 零系统依赖门禁
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo check -p lyrel-protocol -p lyrel-crypto -p lyrel-workflows --target wasm32-unknown-unknown

# NSH 原生扩展与跨端客户端全量门禁
cargo fmt --manifest-path ext/lyrel-native/Cargo.toml --check
cargo clippy --manifest-path ext/lyrel-native/Cargo.toml --all-targets -- -D warnings
nsh check
nsh build
nsh test
nsh package --target web
```

## Out of Scope

- 未经用户明确确认即替换 `nsh.json` 中的应用占位 ID `com.example.lyrel`（本切片保持占位符不动，并固化发布前人工确认门禁）。
- 将任何平台签名证书、Apple 公证凭据、更新器私钥、Push 网关密钥或第三方 API/OAuth Key 提交到代码仓库。
- 在 CI 或默认自动化验收中连接真实公网 Apple APNs、Google FCM、Expo Push 生产网关、真实公网更新分发服务器或公网中继。
- 在单一宿主 OS（如 Windows 11）上跨宿主构建或声称通过 macOS、Linux、iOS、Android 的原生安装包签名、真机通知/扫码或实机视觉验收（未在对应宿主实测项一律诚实标注未测）。
- NSH TUI 目标。
- 读取、修改、重启或干扰本机 `~/.paseo` 与端口 `6767`。
- 在单一 `lyrel` 二进制或 Docker 运行镜像中重新引入 Node.js 运行时。

## Closure Summary (Local Integration Branch `feat/slice-9-cli-notifications-web-and-release`, Code HEAD `a5ca2ec`)

- **状态**：全部 11 张票据（`01`–`11`）已在本地集成分支 `feat/slice-9-cli-notifications-web-and-release`（代码验证 HEAD `a5ca2ec`）完成实现、逐票预合并审查与合入、Windows 11 实机浅/深色 × Normal/Reduced Motion 截图目视核验（14 张 PNG，修复 2 项真实缺陷）、双轴 `code-review`（`Standards` ∥ `Spec`，对比 `main` `688c562` → `3e4f92a`）、统一修复提交（`010a22f`，合入 `a5ca2ec`）以及本地 `.scratch/` 结项；未推送远端、未开 PR、未合入 `main`。
- **关键提交记录**：
  - `cc51b7d` (`f33ca89`) — Ticket 01：`crates/lyrel-cli` 单一多角色 `lyrel` 二进制、每 Host Ed25519 密钥、`daemon`/5 快捷别名/`onboard`/fail-open `hooks`
  - `38f2b23` (`68a52ea`) — Ticket 02：`agent`（16）+ 11 顶级别名、`workspace`/hidden `worktree`（`2027-01-17`）、`project`/`terminal`/`script`/`clone`/隐式 `<dir>`，补齐 5 个 `AuthorizationService` 门控 Daemon RPC 及自拷贝 `--serve`/`--launch` 快速路径
  - `b886db3` (`a79c981`) — Ticket 03：剩余 11 组 CLI（`schedule`/`heartbeat`/`provider`/`usage`/`host`/`hub`/`access`/`auth`/`permit`/`plugin` 12 项/`speech`）
  - `c5db516` (`14095eb`) — Ticket 04：`compute_notification_plan`、`PRESENCE_THRESHOLD_MS = 180_000`、Focus 抑制、单在线投递、`hidePreviews`、插件过滤、batch `100`、loopback Mock Push 自动吊销与 `agent_stream` 零门控
  - `27e99fd` (`fa49d62`) — Ticket 05：`diagnostics.request` 双层脱敏、默认内嵌 Web SPA / `--web-dir` 覆盖、轻量多阶段非 root 零 Node.js `Dockerfile`（实测 75.2 MB Linux 镜像构建与 `/healthz`/`/`/`POST /mcp` `404` 冒烟通过）及 Linux/`--release` 编译修复
  - `1bf1c6a` (`9aa72c8`) — Ticket 06：`ext/lyrel-native` `PushBridge`、`DesktopDaemon` sidecar 更新保活协同与 `DiagnosticsExporter` 双层脱敏导出
  - `9a07ea7` (`146a0bb`) — Ticket 07：`DESIGN.md` Motion Inventory 登记、`nsh.json` `notifications: true`（保留 `com.example.lyrel`）、`PermissionGuidance` 与 `external-protocol-policy`
  - `2e7812c` (`ac53280`) — Ticket 08：跨端通知路由、fail-open `client_heartbeat`、Desktop `Notifications`/`setBadge`/可选 `Tray`、Mobile `PushBridge` 同步与 `fcmDisabled` 降级、冷启动等待 **Directory** 深链守卫与 Web 降级
  - `8839147` (`68217f2`) — Ticket 09：可跳过 3 步 Onboarding 向导、一键脱敏诊断中心、Settings `about`/Changelog 与 `nsh/updater` 集成
  - `549f5a7` (`23b5fbb`) — Ticket 10：真实 `nsh package --target web` ↔ `lyrel daemon`（`--web-dir` 与 `LYREL_EMBED_WEB_DIR`）13/13 联调、真实 `nsh package --target windows` 打包验证、`docs/release/` 发布治理文档与中英文同步 README
  - `3e4f92a` (`cbfe906`) — Ticket 11：10 项强制门禁、红线审计与 Windows 11 实机 14 PNG 截图验收，修复 `OnboardingWizard` 滚动裁剪与 `NotificationService.captureError` 状态胶囊不同步，核销 `DESIGN.md` Motion Inventory
  - `a5ca2ec` (`010a22f`) — 双轴 `code-review` 修复：`HostApi.sendNotification` 替换无响应帧 `rawRpc`、三端诊断脱敏对齐（`push-tokens.json*`、`pmcp_` `>= 8`、`.env*`/`secure-store.json*`/`id_*`/JWT/`Cookie`、Unix `0600` 创建前设权）、`extended_rpc.rs` 严格 `requestId` 匹配、`notifications.rs` 未读 `finished` 仅在投递/入队时标记、`.webmanifest` MIME 与 `build.rs` 跳过冗余 `.br`/`.gz`
- **最终 10 项强制门禁（`010a22f` / `a5ca2ec`，全部 exit `0`）**：
  - 根工作区 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace -- --test-threads=4`、`cargo check -p lyrel-protocol -p lyrel-crypto -p lyrel-workflows --target wasm32-unknown-unknown`
  - `ext/lyrel-native` `cargo fmt --check`、`cargo clippy --all-targets -- -D warnings`
  - `nsh check`、`nsh build`、`nsh test`（**532/532** 通过）、`nsh package --target web`（18.4 MB）
- **保留说明与未测项**：
  - `nsh.json` 继续保留占位符 `"id": "com.example.lyrel"`，未擅自修改；图标/启动屏/`window.titleBar`/`webview` 模板字段待真实品牌素材与正式发布确认前按 `docs/release/packaging-and-release.md` 补齐。
  - `macOS`、`Linux`、`iOS`、`Android` 真机打包签名与实机视觉、真实 Apple APNs / Google FCM / Expo Push 网关、真实公网更新分发服务器、实时 Web 浏览器视觉、以及 `write_file_atomic` Unix `0o600` 实机权限断言均诚实标注为未测。

## Further Notes

- **架构决议锁定**：Slice 9 严格遵循 ADR-0001（纯 Rust 后端 + Paseo `v0.22.4` Wire 兼容 + 隔离 `$LYREL_HOME` / `6789`）、ADR-0002（单一多角色 `lyrel` 二进制 + 混合 NSH 全端客户端 + `lyrel daemon` 托管自托管 Web 产物）、ADR-0004（内置能力零第三方依赖 + 受信任第三方插件通知消费）与 ADR-0005（双工作区隔离 + 纯 Rust `wasm32`-clean 协议缝）。
- **历史 `COMPAT` 垫片到期窗口**：
  - `lyrel worktree` 隐藏 CLI 别名、`status.github`、`schedule.everyMs`：计划到期日 `2027-01-17`；
  - `POST /mcp/agents` 外部 MCP 旧路径别名（隧道隔离监听器不含此路径）：计划到期日 `2027-06-14`。
- **`DESIGN.md` Motion Inventory 纪律**：编写任何 Slice 9 客户端界面代码前，必须先于 `DESIGN.md` 登记 `Onboarding, Notifications, Permission Guidance, Diagnostics & About/Updater` 行；收口时仅将实际完成实机核查的平台（Windows 11）标为已验证，其余平台与外部服务如实标注未测。
- **Phase 1 收官与文档治理**：保留 UI Gallery 调试入口及 Slice 0–8 全部回归测试确保零回归；Phase 1 收口发布前按 `AGENTS.md` 核对中英文 README 同步更新以及先英文后简体中文的 Release Notes 规范，并在用户确认正式 Application ID 后再执行正式发布打包。
