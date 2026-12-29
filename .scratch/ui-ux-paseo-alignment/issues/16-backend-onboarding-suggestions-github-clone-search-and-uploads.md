# 16: `[需后端协同]` Onboarding 历史项目推荐、GitHub 搜库、自定义项目图标与远端文件拖拽上传

- `Status: ready-for-agent`
- `Wave: Wave 3`
- `Priority: P0`
- `Category: [需后端协同]`
- `Blocked by: 02, 04, 09`

## 目标与背景

闭环剩余 4 项跨前后端增强能力，消除 Wave 1 中预留的插槽：Onboarding 第 3 步历史项目目录扫描推荐、`AddProjectDialog` `Clone` Tab 的 GitHub 仓库实时搜索、`ProjectEditSheet` 自定义项目图标上传/URL 导入，以及 Terminal/Chat 针对远端 Host 的拖拽文件上传。

## Paseo 对照基准

- 参考文档：[paseo-ui-ux-reference.md 第 2.2、3.2、6 章](../paseo-ui-ux-reference.md)
- 对照截图：[03-onboarding-projects.png](../screenshots/03-onboarding-projects.png)、[05-add-project-dialog.png](../screenshots/05-add-project-dialog.png)
- 源码锚点：
  - `paseo/packages/app/src/project-suggestions/`
  - `paseo/packages/app/src/add-project-flow/`
  - `paseo/packages/app/src/components/project-edit-sheet.tsx`
  - `paseo/packages/app/src/terminal/drop/terminal-file-drop.ts`

## Lyrel 涉及文件与改动设计

1. **Onboarding 历史项目目录推荐**（`crates/lyrel-daemon/` → 接入 `src/onboarding/OnboardingWizard.tsx`）：
   - 扫描本地历史 Agent 工作目录（过滤不存在路径与重复项，附最后使用时间），支持开关勾选批量添加；底部 CTA 动态变为“添加所选 N 项”。
2. **Add Project `Clone` GitHub 实时搜库**（`crates/lyrel-daemon/` → 接入 `src/composer/ProjectWorkspaceDialogs.tsx`）：
   - 支持本地/GH CLI 凭证或公开 API 实时防抖搜索仓库并列出，无凭证或离线时优雅回退为直接粘贴仓库 URL/slug。
3. **自定义项目图标存储**（`crates/lyrel-daemon/`、`src/components/ProjectEditSheet.tsx`、`src/components/Sidebar.tsx`）：
   - 支持选择本地图片文件上传、输入图片 URL（安全校验证书/大小/类型）与重置为确定性 10 色身份色首字母；侧栏与标题栏实时同步。
4. **远端 Host 拖拽文件上传**（`ext/lyrel-native/`、`src/components/TerminalPane.tsx`、`src/composer/RichComposer.tsx`）：
   - 本地 Host 保持直接插入 shell 转义路径；远端 Host 走 Daemon 二进制文件上传接口返回远端临时路径并安全插入终端或挂为附件。

## 验收标准

- [ ] Onboarding 第 3 步与 `03-onboarding-projects.png` 一致，勾选历史目录点击主按钮可真实批量注册 **Project**。
- [ ] `AddProjectDialog` `Clone` Tab 在有网络/凭证时可搜索选择仓库，离线时可手动填写 URL 克隆。
- [ ] `ProjectEditSheet` 支持上传图片、URL 导入与重置首字母，重启应用图标仍持久化。
- [ ] 向远端 Host 的 Terminal 拖入本地文件时走上传通道并返回可用远端路径。

## 验证命令与视觉对账清单

- `cargo test --workspace`、`cargo clippy --workspace --all-targets`、`wasm32` 检查、`nsh check`、`nsh build`、`nsh test`。
- Windows 11 实机对比 `03`、`05` 验证推荐列表、搜索态、图标上传与远端拖传错误/成功反馈。
