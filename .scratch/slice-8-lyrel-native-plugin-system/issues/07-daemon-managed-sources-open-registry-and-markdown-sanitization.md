# 07: Managed Sources（directory / git preview→apply）、Open Registry 防重定向泄密与 overview Markdown 清洗

**What to build:** 让 **Host** 管理员能够安全地从本地目录、Git 仓库（含 `:subdir`、`--ref` 与显式两段式预览确认更新）或 Open Registry 检视、安装与更新 **Plugin**，确保鉴权请求头绝不随跨源 HTTP 重定向泄漏给外部产物主机，并将未安装 **Plugin** 的 overview Markdown 严格清洗后再呈现。

**Blocked by:** 02: Daemon 受控子进程运行时、pluginsEnabled 门控、required: true 失败关闭、reload/remove 与有界脱敏日志

**Status:** resolved

- [x] 通过 `DaemonManage` 权限接线 `plugin.directory.inspect/install`、`plugin.source.install/status/update/update.preview/update.apply` 与 `plugin.registry.list/get` RPC。
- [x] 实现本地 `directory` 检视与安装（路径规范化与防目录穿越）以及 `git` 受管源（支持 `:subdir` 子目录与 `--ref` 指定分支/标签/提交，所有 `git` 调用一律 `shell: false`），并强制落实两段式更新：`preview` 生成可审阅变更提案（目标版本/ref、差异摘要、客户端包变更），用户确认后 `apply` 应用并触发安全原子重载。
- [x] 实现兼容 Open Registry 协议的客户端（读取 `lyrel.json` 的 `pluginRegistries`，复用 **Daemon** 出站代理与 SSRF 拦截），严格执行鉴权头 origin 绑定——仅当目标 `scheme + host + port` 与配置来源完全一致时才附带鉴权头，发生任何跨源 HTTP 重定向时立即剥离敏感请求头，杜绝令牌泄漏给产物主机。
- [x] 对所有来自外部 Registry 或未安装目录的 overview Markdown 执行严格清洗：剥离全部裸 HTML、脚本、事件处理器与样式标签；仅允许 `https://` 绝对链接，硬拒绝相对 URL 与 `javascript:`/`data:`/`file:` 等危险协议。
- [x] 在缝 1 使用离线本地目录、本地 bare Git 仓库（覆盖 `:subdir`/`--ref`/preview→apply）与 loopback Mock Open Registry（模拟跨源 `302` 重定向）完成端到端验证，断言敏感鉴权头绝不出现在重定向目标请求中。

## Comments

- **Resolved (2026-12-28)**: 已合入原集成分支 `feat/slice-8-lyrel-native-plugin-system`（`ca6d9eb`，审查修复 `970c8a9` 补齐 `registry.rs` `RootCertStore` 缓存、畸形配置告警与 `debug_assertions` 守卫），并已 squash merge 合入本地 `main`（`7256e13`）。`slice8_plugin_sources_registry_e2e` 6/6 全绿。
