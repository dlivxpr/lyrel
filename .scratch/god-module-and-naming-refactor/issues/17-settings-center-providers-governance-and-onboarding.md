# 17: 设置中心、现役 Provider 设置、设备治理与引导向导拆解及旧版废弃组件清理

**What to build:** 把设置主页内联的七个分区拆为独立组件，把错放在通用组件目录的宿主工具与终端设置迁回设置目录；拆解近三千行的现役 **Provider** 设置与认证投影模块，迁移遗留测试后删除零生产引用的千行旧版 **Provider** 设置组件；拆解项目配置无损编解码、设备与访问治理、**Hub** 与触发器校验、关于与更新面板、五步引导向导（移除旧三步测试后门），并把主题模块中纯内部的上游品牌前缀符号改为预设主题命名。

**Blocked by:** 12: 客户端单一所有权领域 Store 归位与四条循环依赖破除

**Status:** resolved

- [x] 设置主页只保留响应式主从导航与 **Host** 选择器，常规、侧栏、聊天与面板、快捷键、工作区等分区已独立；宿主工具设置（内部上游品牌技能开关状态改为宿主技能命名）与宿主终端设置已迁入设置目录并分开。
- [x] 现役 **Provider** 设置已拆为显示排序、CLI 诊断弹窗、添加向导、默认偏好、模型目录、自定义模型、派生 **Provider instance** 与 Custom ACP、详情页、主从列表；认证投影已拆为认证状态投影、Shell 参数与环境变量解析、Custom ACP 编解码；旧版组件的测试迁移到现役组件后，旧组件已删除。
- [x] 项目配置无损解析回写引擎已独立；设备治理已拆出 **Relay**/Tailscale 卡、主机密码弹窗、账户与会话卡；**Hub** 与触发器校验面板已拆开；关于页已拆出整包更新卡与 OTA 卡，两处外部帮助链接与 `"Sidecar parity"` 文案保持原样。
- [x] 引导向导已移除旧三步测试分支并按五步拆子视图；主题内部上游品牌前缀的类型与函数已改为预设主题命名，持久化的九个主题 ID 字符串不变。
- [x] 以切片号、旅程编号、对齐命名的设置、主题、工作树/Provider 测试与夹具已按受测职责重命名。
- [x] `nsh check`、`nsh build` 与设置、设备、主机、引导测试相对基线无新增失败；设置中心主要分区、**Provider** 列表与详情、设备治理、引导向导浅色/深色截图与基线对比无可见回归。

## Comments

### Squash Merge 与验证记录

- 源分支：`refactor/t17-settings-providers` @ `c8c422112014352a230051865c703b5a992ccd91`（父基线 `1e5ab617cffb6b293ca3159628be36f1b63e5566`）
- 范围核查：63 个文件变更（`7174 insertions, 8130 deletions`），`crates/` 与 `ext/` 下 **0** 文件变更。
- 冲突处理：仅 `src/components/CommandCenter.tsx` 自动合并，无人工冲突。

#### 静态与不变量检查

- 已确认 9 个旧文件删除：`src/components/ProvidersSettingsSection.tsx`、`src/components/HostSettingsSections.tsx`、`src/components/provider_auth_projection.ts`、`src/pages/settings/ProviderSettings.tsx`、`src/components/Slice2WorktreeProviderFixture.tsx`、`src/components/slice2_worktree_provider_e2e.test.tsx`、`src/components/slice2_app_worktree_e2e.test.tsx`、`src/pages/J01Parity.test.tsx`、`src/pages/settings/ProvidersSettingsParity.test.tsx`。
- 越界不变量保留：`"Sidecar parity"`（`locales/en.yml`: 1 处）、`paseo.sh/docs`（`src/automation/schedules/SchedulesPage.tsx`: 1 处、`src/pages/settings/MetadataGenerationPage.tsx`: 1 处）。
- 残留引用扫描：`PaseoTheme`、`PASEO_THEME_OPTIONS`、`paseoSkillsEnabled`、`legacyThreeStep`、`ProvidersSettingsSection` 均为 **0** 处。
- 静态导入环与分层检查（404 个生产文件）：`production_cycles=0`，`store_to_components_or_pages=0`。

#### 权威门禁（对比 Ticket 01 基线）

| 检查项 | 结果 | 详情 |
| --- | --- | --- |
| `nsh check` | PASS (exit 0) | `lyrel-native` 14.6s；`No type errors in .` |
| `nsh build` | PASS (exit 0) | `App.tsx` → `.nsh\out`（4.8 MB js, 18.2 MB bytecode, 269 assets, 906ms） |
| `nsh test -j 8` | PASS (exit 0) | **719 passed, 0 failed (1m 11s)**（相对合入前基线 721/721，减少 2 项来自移除旧三步引导测试） |
| 卫生检查 | PASS | `*.profraw` 残留 0；临时目录 `visual-check/` 已清理 |

#### Windows 离屏截图对比（1280×800，浅色/深色）

- `settings-general-{light,dark}`：与 `visual-baseline/` 视觉一致，无回归。
- `settings-devices-{light,dark}`：与 `visual-baseline/` 视觉一致，无回归。
- `onboarding-{light,dark}`：预期变更。基线为已移除的旧三步测试视图（`2. Providers / 2. Daemon / 3. Relay pairing`），合入后为正式五步向导（`1 Appearance / 2 Providers / 3 Projects / 4 Orchestration / 5 Mobile`），首屏展示 9 个预设主题卡片，浅/深色渲染清晰、无裁切或溢出。
- 未覆盖 `visual-baseline/`，对比完成后已删除临时 `visual-check/` 目录。
