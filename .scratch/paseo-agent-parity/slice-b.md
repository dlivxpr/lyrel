# Slice B 实施清单：`Settings → Providers` 全链路对齐 Paseo

- **对应计划**: `.scratch/paseo-agent-parity/plan.md` & `SPEC.md`
- **参考源码**: `/Users/dlivxpr/Documents/nsh/lyrel/paseo/packages/app/src/provider-settings/internal/*`
- **独占文件范围**:
  - `.scratch/paseo-agent-parity/slice-b.md`（本清单）
  - `src/pages/settings/ProviderSettings.tsx`
  - `src/components/ProvidersSettingsSection.tsx`
  - `src/components/ProviderAuthenticationSection.tsx`
  - `src/components/provider_auth_projection.ts` & `src/components/provider_auth_projection.test.ts`
  - `src/pages/settings/ProvidersSettingsParity.test.tsx`（新增）
  - `DESIGN.md`（同步补充 DiagnosticSheet / Preferences / Reorder / Custom ACP 动效清单）
- **不可破坏的导出契约**:
  - `src/pages/settings/ProviderSettings.tsx`: `ProvidersListAndItem`, `formatProviderName`
  - `src/components/ProvidersSettingsSection.tsx`: `ProvidersSettingsSection`, `sortProvidersForDisplay`

---

## 一、Paseo vs Lyrel 逐项字段与行为对比

| 维度 | Paseo 参考实现 | Lyrel 现状 | Slice B 对齐目标 |
| --- | --- | --- | --- |
| **Provider 状态模型** | `provider-status.ts` + `blocker.ts` + `row-summary.ts` 区分 `available` / `disabled` / `not_installed` / `requires_configuration` / `missing_secret` / `checking` / `error` / `updateAvailable` / `updating` | `ProviderSettings.tsx` 仅粗糙区分 `disabled` / `available` / `notInstalled`，未消费 `p.status`、`p.requiresConfiguration`、`p.diagnostic`、`p.docsUrl` 及更新状态 | 抽象统一纯函数投影：严格区分 `Available`、`Disabled`、`Not installed`、`Needs setup`、`Unavailable`（含错误详情）、`Checking...`、`Update available`，列表行与详情页状态保持单一事实来源 |
| **排序与持久化** | `provider-order.ts` + `SortableList` 持久化展示顺序 | 仅硬编码 `CANONICAL_PROVIDER_ORDER`，未读取/写入 `getProviderPreferences().order` 与 `setProviderOrder` | `sortProvidersForDisplay` 兼容无 `order` 参数的既有单测，同时新增支持 `customOrder` 的排序逻辑；列表支持 `Move up` / `Move down` 调序并调用 `api.setProviderOrder` 持久化 |
| **列表行交互与菜单** | `ProviderRow` 含图标、名称、状态摘要、⋮ 操作菜单（Check again / Diagnostic / Enable-Disable / Move / Duplicate / Remove）、开关、选中高亮条 | 仅有整行点击与 Switch，缺少行级操作菜单与诊断入口 | 为列表行补齐 `Menu` 操作菜单（`Check again`、`Diagnostic`、`Enable/Disable`、`Move up`、`Move down`）与准确的 `StatusPill` / 摘要行（含版本号与模型数） |
| **详情页诊断与文档** | `ProviderHeaderStatus` + `DiagnosticSheet`（调用 `getProviderDiagnostic`，支持复制与重测）+ `Docs` 链接 + CLI/SSH/Sign-in 提示 | 无 `DiagnosticSheet`，未展示 `docsUrl` 与 `p.diagnostic` | 详情页集成 `Diagnostic` 按钮与 `DiagnosticSheet`（`AdaptiveModalSheet` + `api.getProviderDiagnostic` + `Clipboard.writeText` + 刷新），并展示 `Docs` 外链（`openUrl`）与错误 `Alert` |
| **Provider 默认偏好配置** | 默认模型、模式、思考强度、自定义参数与环境变量持久化 | 详情页完全缺失偏好设置表单 | 新增 **Preferences / Default Settings** 区块，对接 `getProviderPreferences` / `setProviderPreferences`：`defaultModel`、`defaultMode`、`defaultThinking`（随模型动态联动 `thinkingOptions`）、`customArgs`、`customEnv`，带独立 draft signals、脏状态追踪、保存与重置 |
| **认证区块整合** | `ProviderAuthentication` 整合到详情页，实时响应登录源与尝试状态 | `ProviderAuthenticationSection.tsx` 存在 NSH 响应式 bug（信号未包在 `{() => ...}` 内）、切换 provider 不重加载、缺少断开/撤销入口 | 修复响应式绑定与 `effect` 重加载，支持 `disconnectAuthSource` / `revokeAuthSource`（当源已连接且协议支持时），保持全部既有 `testID` |
| **CLI 安装与更新** | `ProviderInstallationSection` 展示版本、检查更新、执行更新与截断提示 | 已有基础按钮，但缺少 `is_binary_installed` 与更新状态同步及输出截断提示 | 补齐自动版本展示、检查更新、执行更新、截断提示，并在操作后刷新 snapshot 与 list |
| **模型列表展示** | `ProviderModels` 支持搜索、加载/空状态、模型数与更新时间 | 基础搜索与列表存在，缺少默认模型徽标、Thinking 能力徽标与刷新状态区分 | 展示默认模型 `Badge`、Thinking 徽标、自定义模型/发现模型提示及 `Refresh catalog` |
| **Duplicate & Custom ACP** | `AddProviderSheet` 分步引导，`CustomCommandForm` 友好的 `command` / `args` / `env` 表单与合法性校验 | `AddProviderSheet` 与详情页实例编辑仅暴露裸 `configJson` `<Textarea>`，缺少 ACP 专用字段 | `AddProviderSheet` 与 `ProviderDetailPage` 对 `extends: "acp"` 提供友好表单（`command`、`args`、`env`、`credentialsDirEnv`、`workspaceOnlyCatalog`）及引号/`NAME=val`/`~` 校验，同时保留 Duplicate 高级 JSON 覆盖 |

---

## 二、原子化实施步骤

1. **纯投影与表单工具函数（可在 `provider_auth_projection.ts` 或局部纯模块验证）**:
   - 完善 `provider_auth_projection.ts` 与 `provider_auth_projection.test.ts`（认证源匹配、尝试状态归一化、Provider 状态/偏好解析与自定义 ACP 命令/环境变量解析纯函数测试）。
2. **更新 `ProviderAuthenticationSection.tsx`**:
   - 将所有信号读取包裹在 `{() => ...}` 函数子元素中，确保异步加载/流式更新实时刷新 UI。
   - 使用 `effect` 监听 `props.hostId` 与 `props.providerId` 变更并正确清理旧订阅与 `HostApi` 实例。
   - 在已连接状态下提供安全的 Disconnect 操作（带禁用态防重复提交）。
3. **升级 `src/pages/settings/ProviderSettings.tsx`**:
   - 保留 `ProvidersListAndItem` 与 `formatProviderName` 导出，优先使用 `p.label` / `p.displayName` 与规范名称映射。
   - 实现 `DiagnosticSheet`（`AdaptiveModalSheet` + `getProviderDiagnostic` + 复制 + 刷新）。
   - 实现 `ProviderPreferencesSection`（`defaultModel`, `defaultMode`, `defaultThinking`, `customArgs`, `customEnv` 的独立 draft signals、dirty tracking、`setProviderPreferences`）。
   - 对齐列表排序（读取 `getProviderPreferences().order`，支持 Move Up / Move Down 并调用 `setProviderOrder`）、行状态摘要与操作菜单（遵循 NSH 0.12 `Menu` 无嵌套 `<Button>` 规则）。
   - 升级 `AddProviderSheet` 与 `ProviderDetailPage`：对 `extends: "acp"` 提供友好字段表单与校验，对 Duplicate 提供基础 Provider 选择、可选 `defaultModel` / JSON 覆盖与凭据目录隔离。
   - 确保仅使用 `src/ui/` 组件与语义 tokens，无裸色值。
4. **同步协调 `src/components/ProvidersSettingsSection.tsx`**:
   - 保留 `ProvidersSettingsSection` 与 `sortProvidersForDisplay` 导出，保持 `slice2_worktree_provider_e2e.test.tsx` 与 `audit_fixes.test.tsx` 既有 `testID`（如 `provider-row-*`、`provider-opt-in-switch-*`、`provider-instance-new-btn`、`provider-instance-form` 等）与排序行为完全兼容，并同步状态摘要、`formatProviderName` 与偏好顺序支持。
5. **更新 `DESIGN.md`**:
   - 在 Section 7 Motion Inventory 记录 `DiagnosticSheet`、Provider 偏好表单与行操作菜单/排序的动效与 reduced-motion 策略。
6. **编写并运行测试**:
   - 新增 `src/pages/settings/ProvidersSettingsParity.test.tsx`（`platform: "macos"`，`1440x800` 及紧凑视口测试），基于真实隔离 `DesktopDaemon` 覆盖：
     - 列表状态展示（Disabled / Not installed / Available）与偏好排序持久化（`setProviderOrder`）
     - 启用/禁用开关（`setProviderEnabled`）与 `DiagnosticSheet`（`getProviderDiagnostic`）
     - Provider Preferences（`defaultModel` / `defaultMode` / `defaultThinking` / `customArgs` / `customEnv`）保存与重新进入后持久化回显
     - Duplicate 实例创建/编辑/删除 与 Custom Command (`extends: "acp"`) 友好表单创建与编辑
   - 运行 `nsh check`、`nsh build`、`nsh test src/components/provider_auth_projection.test.ts`、`nsh test src/components/audit_fixes.test.tsx`、`nsh test src/pages/SettingsPage.test.tsx`、`nsh test src/components/slice2_worktree_provider_e2e.test.tsx`、`nsh test src/pages/settings/ProvidersSettingsParity.test.tsx`。


---

## 三、Repair Wave 1 修复记录

1. **桌面端 `Settings → Providers` 彻底隐藏 `mock` / `mock-slow`**:
   - `ProviderSettings.tsx`（`ProvidersListAndItem`）在存在真实 Provider（`hasReal`）时严格过滤 `mock` 与 `mock-slow`。
   - `ProvidersSettingsSection.tsx`（仅由 `Slice2WorktreeProviderFixture.tsx` / `slice2_worktree_provider_e2e.test.tsx` 使用）过滤 `mock-slow`，并按既有 E2E 契约保留可用的 `mock` 行（除非后续迁移该 E2E 测试不再依赖 `provider-row-mock`）。
2. **后台并发探测 CLI 版本号**:
   - `ProvidersListAndItem.loadAll` 与 `ProvidersSettingsSection.loadLists` 并发拉取 `getProvidersSnapshot` 与 `inspectProviderInstallation`（针对 `(p.installed || p.available) && p.hasInstallationHooks` 的真实 Provider，按每批 4 个并发），不再阻塞在冷快照探测之后，行副标题直接展示 `<version> · <N> 个模型`。
3. **Custom models（自定义模型）与排序**:
   - 在 `ProviderDetailPage` 中新增 `ProviderCustomModelsSection` + `AddCustomModelSheet`（基于 `providerPreferences.providerOptions.customModels` 持久化，并与 `Default model` 选择器联动）。
   - 行操作菜单保留 `Move up` / `Move down`（`setProviderOrder`），支持键盘聚焦与无障碍操作。
4. **修复未本地化及非 ACP 文案**:
   - 刷新策略徽标映射至 `settings.providers.refreshPolicyBackground` / `refreshPolicyOnDemand`。
   - 思考档位徽标改为 `settings.providers.thinkingLevelCount`。
   - 非 ACP Provider（`OpenCode`/`Pi`/`Oh My Pi`/`Claude`/`Codex` 等）的环境变量提示改用 `settings.providers.customEnvGenericHint`，自定义参数使用 `settings.providers.customArgsLabel` / `customArgsPlaceholder`。
5. **更新 `ProvidersSettingsParity.test.tsx` 与 `DESIGN.md`**:
   - 测试覆盖隐藏 `mock`/`mock-slow`、CLI 版本副标题、本地化文案、自定义模型增删持久化、偏好配置保存与重回显、Custom ACP 与 Duplicate 创建/编辑/删除。
