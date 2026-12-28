# 10: 全平台打包发布流水线、Web 产物接入 lyrel daemon 联调、符号表归档与发布治理检查表

**What to build:** 打通自托管 Web 打包产物与 `lyrel daemon` 的端到端真实联调，固化 Desktop（`windows`/`macos`/`linux` 各自宿主 + 同版本 `lyrel` sidecar + 更新终端保活）、Mobile（`ios`/`android` 签名与可选 F-Droid 可复现源码构建元信息）、`<Name>-<target>.map` 与 Rust 调试符号归档清单、零密钥入仓审计、`com.example.lyrel` 占位符替换前确认门禁，以及中英文 README 同步与先英后中 Release Notes 发布治理文档。

**Blocked by:** 05: Daemon 自动脱敏诊断（diagnostics.request）、自托管 Web 内嵌 / --web-dir 覆盖与轻量多阶段 Dockerfile；08: 跨端通知路由与交互（Desktop 通知/setBadge/可选 Tray、Mobile 冷启动等待 Directory 深链、Web 降级）；09: 可跳过 Onboarding 向导、一键脱敏诊断中心与 About / Changelog / nsh/updater 界面

**Status:** resolved

- [x] 执行真实 `nsh package --target web`，并将实际打包生成的静态 Web 产物接入真实 `lyrel daemon --web-dir` 及默认内嵌模式完成端到端冒烟验证（确认首页与静态资产返回 `200`、前端路由回退 `index.html`、且 `/mcp` 与 `/api/*` 保留路径绝不回退 SPA）。
- [x] 固化 Desktop 全平台（`windows`/`macos`/`linux`）各自宿主 `nsh package --target <target>` 打包与同版本唯一 `lyrel` sidecar 随包集成规范，明确配合 `$LYREL_HOME/terminal-worker/<ver>-<hash>/` 实现全平台（含 Windows）更新不锁文件且保活活跃 **Terminal** 的验证步骤；在当前 Windows 11 宿主验证可行的本地打包/归档检查（绝不私自替换 `com.example.lyrel`）。
- [x] 固化 Mobile（`ios`/`android`）签名发布流与可选 Android F-Droid 可复现源码构建元信息（明确无闭源 FCM 时的降级构建配置），并形成 `<Name>-<target>.map` 映射文件与 Rust 调试符号统一归档清单。
- [x] 完成供应链与发布安全检查表及自动化审计项：确认仓库内零签名证书、零公证凭据、零更新私钥、零 Push/OAuth/API Key，确认 `nsh.json` 中 `com.example.lyrel` 保持原样并记录发布前需经用户明确确认替换的目标反向域名模板（如 `dev.lyrel.app`）。
- [x] 对齐 `AGENTS.md` 文档与发布治理规范：同步更新中英文 README（英文为主 `README.md`，中文同步），建立先英文后简体中文的 Release Notes 模板与全平台打包发布检查表（所有 `docs/` 文档使用英文，`.scratch/` 本地记录使用简体中文）。

## Comments

- 已在本地集成分支 `feat/slice-9-cli-notifications-web-and-release` 完成并验证（提交 `23b5fbb (merge 549f5a7)`）：完成真实 nsh package --target web ↔ lyrel daemon 双模式 13/13 联调、Windows 实包验证（Lyrel.exe+Lyrel-setup.exe，保留 com.example.lyrel）、docs/release/ 文档与 F-Droid 模板、中英文同步 README 与零密钥审计。 已通过本地 squash merge 合入 `main`（提交 `7c25ffd`）；临时分支、worktree 与中间截图目录已清理（未推送远端、未开 PR）。
