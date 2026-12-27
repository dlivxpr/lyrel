# 09: 跨端 Workspace scripts / Services 面板、Service 公网隧道开关与 Sidebar 单槽位健康告警联动

**What to build:** 在 `src/automation/`、**Workspace** 视图与 Sidebar 交付 **Workspace scripts** 与长运行 **Services** 的完整交互面板，支持启停、查看实时输出、观测健康状态、一键开关 **Service** 公网隧道，并将异常 **Service** 状态直接联动至 Sidebar **Workspace** 行单槽位告警。

**Blocked by:** 07: ext/lyrel-native 内置浏览器与自动化（Scripts/Services/Schedules/Workflows）单写者 HostApi 桥接与 wasm32 契约

**Status:** ready-for-agent

- [x] 在 `src/automation/` 交付 **Workspace scripts** 与 **Services** 管理面板并接入 **Workspace** 视图与命令总线：清晰区分有限脚本与长运行 **Service**，展示分配端口、启动/停止/重启操作、有界实时输出视图及 `ScriptHealthMonitor` 健康药丸（`pending`/`healthy`/`unhealthy`）。
- [x] 接入 **Service** 公网隧道开关（复用 Slice 5 `TunnelManager` 与 `workspace.script.tunnel.*`），展示活跃暴露 URL、稳定性标识（`ephemeral`/`stable`）、一键复制、失败重试与权限门控提示。
- [x] 将 `script_status_update` 驱动的异常 **Service** 状态联动至 Sidebar **Workspace** 行单槽位告警指示，使用户无需逐个进入 **Workspace** 即可发现异常服务。
- [x] 严守 `src/ui/` 三条红线、Lucide `Icon`、`locales/en.yml` 与 `locales/zh-CN.yml` 100% 键对等及 `GLOSSARY.md` 术语；通过显式 `windows` 桌面与 `ios`/`android` 移动视口无头 `nsh/test` E2E 测试，以及 `nsh check`、`nsh build`、`nsh test`。

## Comments

合并提交：`a72bb3a`（原始 `a8b1679`）。
实现 `WorkspaceScriptsPanel`、Sidebar `WorkspaceServiceSlot` 单槽位告警、`directory_state.ts` 订阅 `onScriptStatusUpdate("*")`，并如实披露 Daemon 原始日志快照 RPC 尚未暴露。
验证：`scripts_surface.test.tsx` 6/6 通过，Windows 11 Light/Dark 截图复核清晰。
