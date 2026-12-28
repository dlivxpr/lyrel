# 全功能 lyrel CLI（18 组子命令与顶级命令对齐）、推送与系统通知、自托管 Web 内嵌与全平台打包更新体系

Type: grilling
Status: resolved
Blocked by: 03, 04, 06, 07, 08, 09, 12, 17, 18, 20

## Question

如何设计单一二进制 `lyrel` 中的全部 18 组子命令及顶级快捷命令（1:1 对齐 Paseo）、跨 Desktop/Mobile/Web 的系统与推送通知路由、生产级 `nsh.json` 能力白名单与自托管 Web 静态资源内嵌、Docker 镜像以及全平台安装包与自动更新管线？

### 职责边界与参考基线

- **接管模块**：`paseo/packages/cli/src/**`、`paseo/packages/server/src/server/push/`、`paseo/packages/app/src/{push-notifications/,gpui-notifications/,notification-open/,external-protocol/,diagnostics/,onboarding/,fdroid/,changelog/}`、`paseo/packages/desktop/`（打包/安装/更新/dock badge）、`paseo/docker/`，`paseo/docs/{notifications.md,docker.md,android.md,release.md}`。
- **前置依赖**：[Terminal Worker、Git/Worktree/Forge 与 Daemon 后台子系统调研](./03-research-terminal-worker-git-forge-and-daemon-subsystems.md)、[NSH 0.11.0 全平台组件能力边界与 Paseo 客户端全界面映射调研](./04-research-nsh-011-capabilities-and-paseo-ui-surface-mapping.md)、[Rust Daemon 核心运行时、$LYREL_HOME SQLite 存储、权限模型与监督进程生命周期](./06-rust-daemon-core-storage-and-auth.md)、[独立进程 Terminal Worker、Headless VT 回放引擎与跨端 Terminal 桥接架构](./07-detached-terminal-worker-and-vt-engine.md)、[Agent 会话生命周期、Timeline 引擎与全量无 Node.js Provider 适配器架构](./08-agent-runtime-timeline-and-rust-providers.md)、[项目注册表、Workspace/Worktree 生命周期、文件观察器与多 Forge（PR/MR）架构](./09-projects-workspaces-git-and-forges.md)、[跨平台应用壳层原型验证（Desktop 多窗口/TitleBar/DockArea、Mobile 三栏手势/Sheet 与自托管 Web）](./12-prototype-cross-platform-shell-and-dock-layout.md)、[端到端加密 Relay（Noise NK）、设备扫码配对、Connected Hosts 跨机编排与 Paseo Hub 集成](./17-relay-e2ee-pairing-connected-hosts-and-hub.md)、[外部 MCP Server（OAuth 2.1 + PKCE + 临时隧道隔离）、隧道 Provider 与 11 个内置 Usage 配额监控面板](./18-external-mcp-server-tunnels-and-usage-monitoring.md)、[Lyrel 原生插件系统（服务端插件运行时、客户端 NSH UI 贡献沙箱、Registry 安装与安全边界）](./20-lyrel-native-plugin-system-and-registry.md)。

### 本单待决定的核心架构/设计问题

1. **全功能 `lyrel` CLI（`clap`）命令树对齐**：1:1 对齐 Paseo 全部 18 个子命令组与顶级快捷命令（`ls`/`run`/`attach`/`send`/`import`/`logs`/`stop`/`delete`/`inspect`/`wait`/`archive`/`start`/`status`/`restart`/`reload`/`pair`, `agent`, `daemon`, `workspace`, hidden `worktree` 兼容别名, `project`, `terminal`, `script`, `schedule`, `heartbeat`, `provider`, `usage`, `host`, `hub`, `access`, `auth`, `permit`, `plugin`, `speech`（注：原版 `commands/speech/index.ts` 在 `v0.22.4` 为 5 行空占位，Lyrel 决定是否落地实际诊断/测试子命令）, `clone`, `hooks`, `onboard`, 隐式 `<dir>` `open`）；支持 `--home`、`--host`、`--json`、交互式/非交互式区分、以及独立于 App 的每 **Host** CLI 密钥存储（`$LYREL_HOME/client-keypair.json.hosts/`，永不被 Daemon HTTP 服务暴露）。
2. **跨端通知与 Push 路由**：设计统一通知意图计算（结合客户端 presence 心跳焦点抑制，但绝不让心跳门控 `agent_stream` 正确性）：Desktop 系统通知、`Tray` 图标/菜单、Dock/Taskbar 未读角标与进度；Mobile APNs/FCM Token 注册、插件通知过滤 `{ kind: "plugin", pluginId }`、冷启动点击等待目录就绪后再路由至目标 **Agent session**；Web 浏览器通知降级。
3. **Onboarding、外部深链协议与诊断中心**：定义首次启动引导（检测本地已安装 **Provider** CLI、启停托管 **Daemon**、可选 Relay 配对引导）、`lyrel://` 深链策略（`external-protocol-policy`）、诊断包导出（自动脱敏 `hosts.json`/`daemon-keypair.json`/token 等敏感文件）及更新日志页。
4. **生产级 `nsh.json` 元数据与最小 `capabilities` 白名单**：规划正式应用 ID（替换占位符 `com.example.lyrel`）、图标/启动屏、最小权限 allowlist（`network`、`webview`、`clipboard`、`picker`、`speech`、`notifications`、`openUrl`、`host`），明确每个权限拒收 `ERR_ACCESS_DENIED` 的 UI 引导文案。
5. **自托管 Web UI 内嵌与 Docker 部署**：将 `nsh package --target web` 静态产物内嵌或挂载到 `lyrel daemon` 同源 HTTP 服务（受 `daemon.listen` / `daemon.hostnames` / Auth 保护），定义轻量多阶段 Docker 镜像与持久卷 `/home/lyrel` 布局。
6. **Desktop / Mobile 打包签名与自动更新**：设计 `windows` / `macos` / `linux` 安装包如何随包携带唯一 `lyrel` sidecar 二进制并接入 `nsh/updater`（及 `lyrel` 自身版本校验与升级替换）；设计 `ios` / `android`（含可选 F-Droid 可复现源码构建元信息）发布流与符号表（`<Name>-<target>.map`）归档策略。

### 约束与交付出口

- **约束**：遵循 [ADR-0002](../../../docs/adr/0002-mixed-nsh-client-and-single-multirole-backend-binary.md)；打包阶段不在未获明确授权前替换占位符 `com.example.lyrel`；桌面每目标只能在对应宿主 OS 上打包；更新器与签名密钥严禁入仓。
- **交付出口**：产出完整 `lyrel` CLI 命令矩阵与退出码约定、通知冷启动路由序列图、`nsh.json` 生产配置模板、自托管 Web/Docker 方案，以及跨平台构建/签名/更新发布检查表。

## Answer

用户已全部同意推荐项（Q1–Q6），锁定如下全功能 CLI、通知路由、自托管 Web/Docker 与全平台发布契约（遵循 [ADR-0002](../../../docs/adr/0002-mixed-nsh-client-and-single-multirole-backend-binary.md)）：

1. **全功能 `lyrel` CLI（`clap`）命令树、退出码与每 Host 独立密钥**：
   - `crates/lyrel-cli` 1:1 覆盖 Paseo 全部 **18 个子命令组**（`agent`、`daemon`、`workspace`、hidden COMPAT `worktree` 到期 `2027-01-17`、`project`、`terminal`、`script`、`schedule`、`heartbeat` 兼容 `LYREL_AGENT_ID`/`PASEO_AGENT_ID`、`provider`、`usage`、`host`、`hub`、`access`、`auth`、`permit`、`plugin`、`speech` 落地 `status|test-wav`）、**16 个顶级快捷别名**、**3 个顶级命令**（`clone`/`hooks` 极速 fail-open/`onboard`，无参数默认 `onboard`）以及**隐式 `<dir>` 路径**唤醒桌面端 `open-project`。
   - 全局支持 `--home`、`--host`（冲突报 `TARGET_AMBIGUOUS`）、`--json`、`-v/--version`，区分 TTY 与非交互管道输出，统一稳定退出码（`0` 成功、`1` 通用/远端错误、`2` 参数/冲突、`3` 权限/鉴权拒绝、`4` 目标不存在、`130` 中断）。
   - CLI 设备密钥按 Host 分文件存于 `$LYREL_HOME/client-keypair.json.hosts/`（`0600` 原子写），独立于 App `SecureStore`，由 Daemon 文件服务硬拒绝暴露。

2. **跨端通知路由、Focus 抑制与冷启动深链**：
   - 严格对齐 `computeNotificationPlan`（`PRESENCE_THRESHOLD_MS = 180_000`），绝不让 presence 心跳门控 `agent_stream` 订阅或数据正确性。
   - 在线且可见客户端聚焦目标时同时抑制应用内通知与远程推送；否则有在线客户端仅投递最近活跃 1 个做应用内通知；无在线客户端走远程推送（未读 `finished` 去重；`hidePreviews` 服务端剥离预览与路径仅留路由 ID）。
   - Desktop：本地 `Notifications.show()` + `setBadge` + 可选系统 `Tray`；Mobile：经 `ext/lyrel-native` 注册原生 APNs/FCM Push Token（失效自动吊销、支持 `{ kind: "plugin", pluginId }` 过滤、冷启动点击等待 **Directory** 就绪后再路由）；Web：在线浏览器通知降级。

3. **Onboarding、外部深链协议（`lyrel://`）与自动脱敏诊断中心**：
   - 可跳过 Onboarding 向导：检测本地 **Provider** CLI、启停托管 **Daemon**（端口 `6789`）、可选 Relay 配对引导。
   - 外部深链采用 `lyrel://`（白名单兼容导入 `paseo://` 配对链接），统一经 `external-protocol-policy` 校验动作白名单，拒绝未知 scheme 或任意本地执行。
   - 一键导出自动脱敏诊断包（强制剔除并正则二次擦除 `hosts.json` 凭据、`daemon-keypair.json`、`client-keypair.json*`、`pmcp_` 令牌、OAuth 密钥与 Bearer Header）；About 页提供版本与 Changelog。

4. **生产级 `nsh.json` 元数据与最小 `capabilities` 白名单**：
   - 规划正式反向域名 Application ID（如 `dev.lyrel.app`，规划阶段保留当前 `com.example.lyrel` 占位符不动，待正式打包前经确认替换），声明图标/启动屏、`"singleInstance": true`、Windows `backdrop: "mica"`、自定义 `titleBar` 与最小 `capabilities` allowlist。
   - 为各类 `ERR_ACCESS_DENIED` 提供统一可恢复 UI 引导，以 `nsh build` 作为 CI 强制门禁校验 `capabilities` 拼写。

5. **自托管 Web UI 内嵌与多阶段 Docker 部署**：
   - `nsh package --target web` 静态产物默认嵌入（支持 `--web-dir` 外部覆盖）至 `lyrel daemon` 同源 HTTP 服务，作为最终 SPA fallback 挂载于 `/mcp`、`/_internal/*`、`/ws`、`/api/*` 之后（受 `daemon.listen`/`daemon.hostnames`/DNS-rebinding/Auth 保护，禁用的 `/mcp` 绝不回退 SPA）。
   - 提供多阶段轻量 `Dockerfile`（Debian slim 运行时，单一 `lyrel` 二进制 + `git` + CA 证书，非 root `lyrel` 用户，默认暴露端口 `6789` 与持久卷 `/home/lyrel`）。

6. **Desktop / Mobile 打包、Sidecar `lyrel` 协同与 `nsh/updater` 自动更新**：
   - Desktop（`windows`/`macos`/`linux`）在各自宿主 OS 上用 `nsh package --target <target>` 构建，随包携带同版本唯一 `lyrel` sidecar 二进制并接入 `nsh/updater`，配合版本化 `terminal-worker/<ver>-<hash>/` 实现全平台（含 Windows）更新保留终端不锁文件。
   - Mobile（`ios`/`android`）走原生签名构建发布（Android 可选 F-Droid 可复现源码构建元信息，无闭源 FCM 时降级为长连接本地通知）；签名/更新密钥严禁入仓，每次发布归档 `<Name>-<target>.map` 与 Rust 调试符号。

## Comments

- **2026-12-28 — 实施完成并已合入本地 `main`（保持 `resolved`）**：[Slice 9 spec](../../slice-9-cli-notifications-web-and-release/spec.md) 全部 11 张实施票据（`01`–`11`）与双轴 `code-review` 修复轮（原集成分支 `feat/slice-9-cli-notifications-web-and-release` @ `8226160`，代码验证 HEAD `a5ca2ec`，审查修复 `010a22f`）已通过本地 squash merge 合入 `main`（提交 `7c25ffd`）。全部 10 项强制验收门禁均 exit `0`（根工作区 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace -- --test-threads=4`、`wasm32-unknown-unknown` 共享三 crate、`ext/lyrel-native` `fmt` & `clippy`、`nsh check`、`nsh build`、`nsh test` **532/532**、`nsh package --target web` **18.4 MB**）；真实 `lyrel` CLI（18 组子命令 + 16 顶级别名 + `clone`/`hooks`/`onboard` + 隐式 `<dir>`）、真实 `nsh package --target web` ↔ `lyrel daemon` 双模式 13/13 联调、真实 `nsh package --target windows` 打包及 75.2 MB 多阶段 Linux Docker 镜像冒烟（非 root `uid=10001(lyrel)`、零 Node.js、`/healthz` & `/` `200`、`POST /mcp` `404`）均已验证。`nsh.json` 继续保留 `"id": "com.example.lyrel"` 占位符待发布前人工确认；Windows 11 实机 14 张浅/深色 × Normal/Reduced Motion PNG 已核验并更新 [DESIGN.md](../../../DESIGN.md)。诚实边界与未测项：`macOS`/`Linux`/`iOS`/`Android` 真机打包签名与实机视觉、真实 APNs/FCM/Expo Push 网关、真实公网 `nsh/updater` 服务器、实时 Web 浏览器视觉及 `write_file_atomic` Unix `0o600` 实机权限断言未测。相关临时分支、worktree 与中间截图目录已清理；未推送远端、未开 PR。
