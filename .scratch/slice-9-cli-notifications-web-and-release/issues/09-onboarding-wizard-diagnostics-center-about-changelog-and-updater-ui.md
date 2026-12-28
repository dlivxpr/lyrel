# 09: 可跳过 Onboarding 向导、一键脱敏诊断中心与 About / Changelog / nsh/updater 界面

**What to build:** 严格基于 `src/ui/` 交付首次上手与运维支持三项核心客户端界面——可跳过且可重进的 Onboarding 向导、一键导出双层自动脱敏诊断包中心、以及包含版本号、`shellInfo`、内嵌可读 Changelog 与 Desktop `nsh/updater` 更新流的 Settings `about` 页面，全量遵循 `DESIGN.md` 动效规范、无障碍检查与中英 100% i18n 对等。

**Blocked by:** 05: Daemon 自动脱敏诊断（diagnostics.request）、自托管 Web 内嵌 / --web-dir 覆盖与轻量多阶段 Dockerfile；06: lyrel-native 移动端 APNs/FCM Push Token 桥接、Desktop Sidecar lyrel 更新协同与客户端脱敏诊断导出；07: DESIGN.md Slice 9 动效登记、生产级 nsh.json 最小 capabilities、ERR_ACCESS_DENIED 统一引导与外部协议白名单策略

**Status:** resolved

- [x] 交付可跳过的 Onboarding 向导（首次启动展示、随时一键跳过并可从 Settings 重新打开）：包含 ① 本机已安装 **Provider** CLI 自动探测与可用态展示；② 本地托管 **Daemon**（端口 `6789`）启停与健康状态反馈；③ 可选 **Relay** 配对引导（复用 Slice 4 配对/二维码流程）。
- [x] 交付一键自动脱敏诊断中心：触发服务端 `diagnostics.request` 并经 `lyrel-native` 双层强制脱敏导出器合并客户端摘要，导出前向用户明示脱敏范围（剔除密钥文件并二次擦除令牌/Bearer Header），显式覆盖加载、成功、取消与失败恢复态。
- [x] 交付 Settings `about` 页面：展示应用版本、壳运行时信息（`shellInfo`）、内嵌可读 Changelog 列表、诊断导出入口以及 Desktop `nsh/updater` 更新交互（检查更新、进度下载、提示安装重启/退出安装，并与 `DesktopDaemon` sidecar 版本协同联动；Web 与开发态优雅隐藏/禁用不适用安装按钮）。
- [x] 严格遵守 `src/ui/` 三条红线（仅组合 `src/ui/` 与布局原语、禁直接导入 `nsh/base`、禁裸色值）、Lucide 统一图标、显式键盘焦点路径与 Mobile 全局单一 `Sheet` 栈规范；`locales/en.yml` 与 `locales/zh-CN.yml` 保持 100% 键对等并全部使用 `GLOSSARY.md` 术语。
- [x] 编写显式 `platform: "windows"` 桌面与 `platform: "ios"` / `"android"` 移动视口无头 TSX 交互测试，覆盖 Onboarding 全步/跳过/重开、诊断导出脱敏结果断言、About/Changelog 渲染与 `nsh/updater` 状态流；`nsh check`、`nsh build` 与完整 `nsh test` 全绿。

## Comments

- 已在本地集成分支 `feat/slice-9-cli-notifications-web-and-release` 完成并验证（提交 `68217f2 (merge 8839147, fix cbfe906 & 010a22f)`）：完成可跳过 3 步 Onboarding 向导、一键双层脱敏诊断中心、Settings about/Changelog 与 nsh/updater 集成；Ticket 11 修复滚动区域裁剪，code-review 补齐 push-tokens.json* 脱敏披露标签。 已通过本地 squash merge 合入 `main`（提交 `7c25ffd`）；临时分支、worktree 与中间截图目录已清理（未推送远端、未开 PR）。
