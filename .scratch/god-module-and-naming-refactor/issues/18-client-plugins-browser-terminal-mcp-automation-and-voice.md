# 18: 客户端 Plugin 体系拆解及内置浏览器、Terminal、外部 MCP、自动化与语音面板拆解

**What to build:** 去掉客户端 **Plugin** 系统中的工单期模块名 `deep_slots`，按扩展槽职责拆分，拆开声明式加载器与网页沙箱混装结构，保持注入给插件的受控 UI 组件白名单与扩展 API 版本不变；从生产插件入口与生产 UI 基础层入口中移除示例插件与调试画廊重导出，把画廊中的工单原语分区改名为 `PrimitivesSection`。同时拆解内置浏览器、**Terminal** 面板、外部 MCP 设置、**Workspace script** 面板与 Store，移除 **Schedule** 视图的废弃属性，并把语音音量表的上游品牌变体改为按视觉形态命名。

**Blocked by:** 12: 客户端单一所有权领域 Store 归位与四条循环依赖破除

**Status:** resolved

- [x] `deep_slots` 已移除，按预算与原型安全守卫、ReDoS 安全正则、命令与快捷键、受控草稿/新建工作区句柄、斜杠命令、顶栏与输入器槽位、附件源、时间线卡片、代码块渲染拆为子模块；插件公开入口导出的符号保持兼容，且不再导出示例插件。
- [x] 声明式加载器已拆为规格类型、无 `eval` 清单解析、宿主 RPC 桥、签名包缓存加载、全槽位绑定；网页沙箱已分离 CSP/Origin/消息安全策略、`HtmlFrame` 组件与原生声明式表单生成器；插件设置已拆出信任确认、已装插件管理、本地/Git 安装与两阶段更新弹窗。受控 UI 组件白名单内容不变。
- [x] 生产 UI 基础层入口不再重导出调试画廊；画廊工单分区及其测试 ID 已改为原语分区命名，画廊测试同步更新。
- [x] 内置浏览器已拆出冷启动导航控制器与二十三工具后台自动化协调器（无视图依赖）以及工具栏、视口与 **Browser profile** 弹层；**Terminal** 面板已拆出多实例焦点快捷键路由、PTY 会话恢复、尺寸所有权仲裁，原生终端实例不异常重挂载。
- [x] 外部 MCP 设置已拆为类型守卫、监听与隧道卡、认证安全守卫卡、单次令牌弹窗、OAuth 审批卡、凭据吊销卡与接入指南；**Workspace script** 已拆出输出环形缓冲、RPC 客户端与行卡片；**Schedule** 视图不在白名单内的废弃日志覆盖属性已移除；语音音量表变体已改为三竖条命名。
- [x] 以切片号宿主接口与插件对齐命名的测试和夹具已按受测职责重命名；`nsh check`、`nsh build` 与相关测试相对基线无新增失败；浏览器、**Terminal**、MCP 设置、**Plugin** 设置与画廊浅色/深色截图与基线对比无可见回归。

## Comments

### 合入记录（Ticket 18）

- 来源分支：`refactor/t18-plugins-panels` @ `d2568e0062adeb1cb79b78725f06069b809abf5f`
- 合入目标：`refactor/god-module-and-naming`（基线 `cebb30cb357f0c59772e425eb071ae8d17356323`），方式：`git merge --squash`（自动合入 `src/ui/gallery/Gallery.tsx` 与 `src/ui/index.ts`，完整保留工单 17 的 `PresetTheme` 重命名）。
- 边界检查：共 82 项变更，全部位于 `src/` 与本工单文档；`crates/`、`ext/`、`locales/` 下 **0** 文件被修改或暂存。

### 静态断言与依赖检查

- 旧文件已全部删除：`src/plugins/deep_slots.ts`、`src/plugins/client_loader.ts`、`src/plugins/html_frame.tsx`、`src/ui/gallery/Ticket01Section.tsx`、`src/runtime/slice4_host_api.test.tsx`、`src/runtime/slice5_host_api.test.tsx`、`src/plugins/PaseoPluginsParityFixture.tsx`、`src/plugins/paseo_plugins_parity.test.tsx`。
- 重导出检查：`src/ui/index.ts` 不再重导出 `Gallery`；`src/plugins/index.ts` 不再重导出 `panel_example`。
- 契约不变：`PLUGIN_UI_KIT` 与 `HOST_EXTENSION_API_VERSION = "1.0"` 未改动。
- 残留引用扫描：`src/` 下 `deep_slots`、`Ticket01Section`、`gallery-ticket01`、`variant="paseo"`、`PASEO_BAR_`、`forceLogsPresentation` 均为 **0** 处。
- `src/browser/automation_coordinator.ts` 无视图依赖；`src/automation/schedules/{ScheduleLogsView,SchedulesPage}.tsx` 无 `forceLogs` / `logsPresentation` 残留。
- 静态循环依赖扫描（467 个生产文件，1388 条运行时依赖边）：**0** 条生产循环依赖、**0** 条 `src/store -> src/components|src/pages` 违例。

### 验证结果（对比工单 01 基线）

| 命令 | 结果 | 说明 |
| --- | --- | --- |
| `nsh check` | PASS (exit 0) | `lyrel-native` 25.4s，构建 1.6s，`No type errors in .` |
| `nsh build` | PASS (exit 0) | `App.tsx` → `.nsh\out`（4.8 MB js, 18.0 MB bytecode, 269 assets, 877ms） |
| `nsh test -j 8` | PASS (exit 0) | **719 passed, 0 failed**（2m 2s），相对基线 719/719 零新增失败 |
| Hygiene 检查 | PASS | 新增 `.nsh/lyrel-*` 目录 = 0，新增 `*.profraw` = 0 |

### Windows 离屏视觉检查

- 复跑 `visual_baseline_capture.tsx` 临时副本（未改动 `visual-baseline/`），覆盖 5 组共 10 张 PNG（`1280×800`，全部 **5 passed, 0 failed**, 19.1s），已逐张与 `visual-baseline/` 并排核对：
  - `gallery-{light,dark}.png`：与基线 SHA-256 完全一致（`150,407` / `151,047` bytes）。
  - `browser-{light,dark}.png`、`terminal-{light,dark}.png`、`settings-mcp-{light,dark}.png`、`plugins-settings-{light,dark}.png`：肉眼核对布局、文案、色彩、图标与控件均一致，无黑屏/白屏/错位/缺失；0.8%–2.9% 采样像素差异源于字形渲染子像素对齐（如 `terminal-light` 基线 `#ababaf`/`#bebec2` 抗锯齿 vs 本次整数对齐 `#71717a`，文字与背景色值完全未变）。
- 临时目录 `.scratch/god-module-and-naming-refactor/visual-check/` 与临时测试文件已在提交前清理。
