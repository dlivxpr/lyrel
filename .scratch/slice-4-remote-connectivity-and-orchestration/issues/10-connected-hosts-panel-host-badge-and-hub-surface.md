# 10: 跨端 Connected host 管理面板、侧栏三条件 Host badge 与 Hub / Triggers 管理面

**What to build:** 构建跨端 **Connected host** 跨机编排面板、侧栏工作区行三条件门控 **Host badge** 以及 **Hub** 关系与 Triggers-as-Code 状态管理面，让用户能直观管理多机连接、处理身份冲突与 SSH 隧道、清晰辨识跨机工作区归属并显式管控 **Hub** 的 `hub.execute` 授权边界。

**Blocked by:** 08: ext/lyrel-native 纯 Rust QR 编解码、Mobile 扫码桥接契约与 Devices / Hosts / Hub HostApi 门面

**Status:** resolved

- [x] 构建 **Connected host** 管理面板（集成至 Settings Host 区域，Desktop 使用 `Dialog` / 列表，Mobile 使用紧凑 `Sheet`）：支持列举、添加（含直连、**Relay** 与 Desktop 专属 SSH 隧道候选表单，Web/Mobile 诚实提示 SSH 不可用）、编辑标签/启停开关、移除确认（`AlertDialog`），实时展示 `connected`/`offline`/`error` 状态 pill 与退避信息；遇远端 pinned identity 冲突时提供明确的差异说明与显式 `replaceIdentity` 确认动作。
- [x] 在侧栏 **Workspace** 行落地 **Host badge** 并严格执行三条件联合门控（多 **Host** 可见性 ∧ 全局侧栏设置开关 ∧ 该 **Host** 自身显示模式），同时支持在多 **Host** 环境下浏览与切入经 **Connected host** 路由发现的远端 **Workspace** 与跨机 **Subagent** 状态。
- [x] 构建 **Hub** 关系与 Triggers-as-Code 管理面：支持连接/断开/强制断开 **Hub** 关系（默认零执行权限）、显式切换 `hub.execute` 授权开关、精确区分展示 `4403` 权限不匹配修复横幅与永久吊销状态原因，并展示当前项目 `.lyrel/triggers/`（兼容 `.paseo/triggers/`）的 `lyrel-workflows` 静态校验摘要。
- [x] 严守 `DESIGN.md` 与 `src/ui/` 红线（零直接 `nsh/base` 导入、零裸色值、全量语义 Token 与动效 Token、键盘无障碍与焦点恢复）以及 `locales/en.yml` / `locales/zh-CN.yml` 100% 键对等，严格使用 `GLOSSARY.md` 规范术语。
- [x] 编写并跑通显式桌面（`platform: "windows"`）与移动（`platform: "ios"` / `"android"`）视口的无头 TSX 端到端测试，覆盖 **Connected host** CRUD + 身份冲突 `replaceIdentity` + SSH 平台降级、**Host badge** 三条件门控组合切换以及 **Hub** 授权与两类 `4403` 横幅渲染，`nsh check`、`nsh build`、`nsh test` 通过。

## Comments

- 已审阅核心实现（`src/hosts/`、`src/components/Sidebar.tsx`、`src/components/directory_state.ts`、`src/pages/SettingsPage.tsx`、`locales/{en,zh-CN}.yml`）并执行红线静态扫描（零直接 `nsh/base` 导入、零裸色值、零 Unicode 字符图标、1728 翻译键 100% 对等），合入本地集成分支 `feat/slice-4-remote-connectivity-and-orchestration`（实现 commit `69b2b32` / `eff78c3`，合并 commit `4bb24b7`，0 冲突）。
- 集成支线独立验证通过：`nsh check`（exit 0）、`nsh build`（exit 0）、`devices` + `hosts` 联合套件（28/28 passed，12.7s）；实现者全量 `nsh test` 通过（仅 `terminal_pane_e2e.test.tsx` 出现一次瞬时 echo 时序波动，单独重跑 2/2 passed）。
- NSH `0.11.0` 观察记录：headless runner 中 `app.press()` 对 `BasePopover` 内 `Switch` 报告 `no pressable view matches`（即使 layout/accessibility 均有效），`ConnectedHostsPanel` 提供的 Settings `settings-global-host-badge-switch` 可正常操作。
- 实机截图核销留待 Ticket 11；另外 noted `src/components/directory_state.ts:110/111/114` 在 effect 内写入 signal 的 3 条 debug 警告（非本票引入，交由最终 code-review 排查）。
