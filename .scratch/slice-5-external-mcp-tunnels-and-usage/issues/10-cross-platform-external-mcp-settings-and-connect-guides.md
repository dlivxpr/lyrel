# 10: 跨端外部 MCP Settings 与客户端接入指引表面

**What to build:** 在 `src/mcp-server/` 交付外部 MCP Server 完整设置与接入指引页面，让管理员能够安全启停服务、管理双开关鉴权与内置隧道、按预设创建与撤销 `pmcp_` 令牌、处理 OAuth `ddd-ddd` 实时审批与 `XXXXX-XXXXX` 预授权审批码，并一键复制带安全转义的客户端配置片段。

**Blocked by:** 08: ext/lyrel-native 外部 MCP / Tunnel / Usage 单写者 HostApi 桥接与 wasm32 契约

**Status:** resolved

- [x] 在 Settings 挂载外部 MCP 页面：支持总开关、活跃 `mcpUrls` 列表与一键复制、`bearerTokens` / `oauth` 双开关（含公网隧道防全关守卫内联提示与默认权限提示）、内置隧道 Provider 选择器（展示 `connecting`/`ready`/`error`/`closed` 状态、`ephemeral`/`stable` 说明与错误重试）及自定义 `publicUrl` 表单（`Field` 内联校验与防重复提交）。
- [x] 实现凭据与审批治理：Read-only / Orchestrate / Full 预设展开为显式权限勾选创建 `pmcp_` 令牌（明文仅单次展示对话框提示立即复制）；实时 `ddd-ddd` OAuth 审批队列（支持选择权限批准或拒绝）；生成一次性 `XXXXX-XXXXX` 预授权审批码并展示有效期；撤销任意凭据均经破坏性 `AlertDialog` 二次确认。
- [x] 实现客户端接入指引区：内置 **Claude Code**、**Codex** 与 **通用 HTTP MCP** 配置片段生成与一键复制，对 URL 与令牌执行安全的 POSIX shell 单引号与 YAML/JSON 字符串转义，避免特殊字符注入。
- [x] 严守 `src/ui/` 三条红线（零直接导入 `nsh/base`、零裸色值）、`locales/en.yml` 与 `locales/zh-CN.yml` 100% 键对等及 `GLOSSARY.md` 术语；在显式 `windows` 桌面与 `ios` / `android` 移动视口通过无头 UI E2E 测试（含键盘导航、焦点恢复、禁用态与错误态）；`nsh check`、`nsh build` 与 `nsh test` 全部通过。

## Comments

- 已审查全量核心文件（`src/mcp-server/{connect_apps.ts,permissions.ts,ExternalMcpSettingsSection.tsx}`、`src/pages/SettingsPage.tsx`）并合入本地集成分支 `feat/slice-5-external-mcp-tunnels-and-usage`（实现 commit `fac5e0a`，合并 commit `37d5aff`，0 冲突）。
- 集成分支独立验证通过：`nsh check`（exit 0，0 type errors）、`nsh build`（exit 0，`1.6 MB js, 6.1 MB bytecode`）、`nsh test src/mcp-server/connect_apps.test.ts`（8/8 passed，2.4s）、`nsh test src/mcp-server/mcp_server_surface.test.tsx`（9/9 passed，4.8s）。
- 审查亮点：纯 RFC-3986 `validatePublicUrl`（零 `URL` polyfill 依赖）、POSIX 单引号 `shellWord` + `yamlString` + 合法 JSON 转义；`pmcp_` 令牌与 `XXXXX-XXXXX` 审批码关闭/卸载即清空；`AlertDialog` 撤销二次确认；`src/ui/` 红线 0 违规；中英键 100% 对等（1927 keys）。
- 备注：Windows 11 实机浅/深色 × Normal/Reduced Motion 截图核销将在 Ticket 11 完成。
