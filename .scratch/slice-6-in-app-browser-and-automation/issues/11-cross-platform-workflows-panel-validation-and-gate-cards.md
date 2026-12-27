# 11: 跨端 Durable Workflows 面板（YAML 实时校验、触发器与交互式 Gate 审批卡）

**What to build:** 交付跨端 Durable **Workflows** 管理面板，使用户能够浏览已注册工作流与项目级 `.lyrel/triggers/`（兼容 `.paseo/triggers/`）触发器、利用客户端 `wasm32`-clean 引擎实时校验 YAML 定义、观测步骤流转并直接响应人工 **Gate** 审批决策。

**Blocked by:** 07: ext/lyrel-native 内置浏览器与自动化（Scripts/Services/Schedules/Workflows）单写者 HostApi 桥接与 wasm32 契约

**Status:** ready-for-agent

- [x] 交付 **Workflows** 定义与触发器列表，清晰标注触发器来源（`.lyrel/triggers/` 或 `.paseo/triggers/`），并集成基于客户端 `wasm32`-clean `lyrel-workflows` 的 YAML/IR 实时校验面板（即时展示语法、引用与静态环安全性诊断）。
- [x] 提供手工触发、运行列表与详情视图（展示步骤尝试、状态、业务 `outcome` vs `engineResult` 与冲突策略徽章）以及运行取消操作。
- [x] 交付交互式人工 **Gate** 审批卡，展示标题、摘要、推荐项与选项按钮，明确呈现提交中/失败反馈以及 `resolved`/`expired` 终态。
- [x] 严守 `src/ui/` 三条红线、Lucide `Icon`、`locales/en.yml` 与 `locales/zh-CN.yml` 100% 键对等及 `GLOSSARY.md` 术语；通过显式 `windows` 桌面与 `ios`/`android` 移动视口无头 `nsh/test` E2E 测试，以及 `nsh check`、`nsh build`、`nsh test`。

## Comments

合并提交：`5649b21`（原始 `242fe65`），双轴 `code-review` 修复：`872538d`（`WorkflowGateCard` 显示解析后 choice label、`DockWorkflowsPanel` `computed` `projectRoot` 避免无关刷新重建 `HostApi`）。
实现 `WorkflowsPanel`、`WorkflowYamlValidator`（本地 `wasm32` `WorkflowValidator` 零往返校验）、`WorkflowGateCard` 与 `store`。
验证：`workflows_surface.test.tsx` 6/6 通过，Windows 11 Light/Dark 截图复核（含 `Resolved: Approve`）清晰。
