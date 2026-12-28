# 10: 客户端深度交互槽位集成——Command Center / Actions / Slash commands / Composer / Attachment 源 / Timeline 卡片 / Code block renderers

**What to build:** 将 **Plugin** 的全部剩余客户端交互贡献槽位 1:1 接入宿主核心工作流，使插件能够安全参与命令检索、快捷键、斜杠命令、**Composer** 编辑与 **Attachment** 选择、**Agent session** Timeline 卡片变换/渲染以及 **Code block renderer**，同时严守大小上限与降级回退边界。

**Blocked by:** 09: 客户端双层扩展运行时（nsh/extensions + CSP HtmlFrame）、深度冻结 useLyrel()、核心页面/面板槽位与多 Host 切换（含 Panel 示例插件）

**Status:** resolved

- [x] 通过单一全局命令注册表接入 Command Center 项、Actions 与用户可改键位 Keybindings（支持 `global`/`workspace`/`agent` 上下文），避免重复突变逻辑。
- [x] 接线客户端 Slash commands（`workspace`/`agent` 作用域）、受限安全可移植 `RegExp` Markdown matchers、**Composer** 头部按钮/pills/pill items/items 以及新建 **Workspace** 项（通过受控句柄读写草稿、选项与元数据）。
- [x] 接线 **Attachment** 源并强制校验图标必须为可序列化描述符（硬拒绝组件函数引用，确保草稿可安全持久化与跨会话恢复）。
- [x] 接线 Timeline Transformers 与 Renderers（按 `kind` + `version` + Schema 渲染 `type: "plugin"` 卡片，单卡 `data` 硬上限 `64 KiB` 真实 UTF-8 字节）以及 **Code block renderers**（大小写不敏感语言接管，支持 `streaming`/`complete` 阶段，返回空时平滑回退默认渲染）。
- [x] 严守 `src/ui/` 三条红线与无障碍规范，在显式桌面（`windows`）与移动（`ios`/`android`）视口通过 `nsh/test` 覆盖各槽位触发、键盘路径、超限/畸形回退与空态。

## Comments

- **Resolved (2026-12-28)**: 已合入原集成分支 `feat/slice-8-lyrel-native-plugin-system`（`9f18a9a`，审查修复 `970c8a9` 补齐 `deep_slots.ts` `batch()` 及 `RichComposer.tsx` / `ProjectWorkspaceDialogs.tsx` 宿主槽位接线），并已 squash merge 合入本地 `main`（`7256e13`）。`deep_slots.test.tsx` 8/8 全绿。
