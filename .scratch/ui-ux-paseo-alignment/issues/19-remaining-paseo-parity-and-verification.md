# 19: Paseo v0.23.0 剩余对齐与终验

- `Status: ready-for-agent`
- `Priority: P0/P1`
- `Category: 剩余功能与终验`

本轮实现已合入本地 `main`。工单 01–18 已归档，不代表满足原验收标准；继续以[原工单索引](../spec.md#工单索引表)的验收清单和[签收报告](../signoff-report.md)的已测/未测边界为依据。

## 验收标准

- [ ] 排查 `src/composer/rich_composer_e2e.test.tsx` 的两条失败：Mobile iOS 的 `DAEMON_CONNECTION_LOST` 与 `/mock handled-command` 缺失；Desktop Add Project 的 `id:add-project-success` 超时。两条路径独立通过后，执行[全量自动化门禁](18-final-ui-ux-parity-verification-gate-and-visual-signoff.md#具体验收内容)并记录结果。
- [ ] 对照 01–17 的原验收项，补齐或明确记录缺失能力，尤其是 Command Center 动态操作差异、编辑器探测与定位、Git 动作、Provider 认证、Browser 深路径及项目搜索/上传。不可用的动作保持能力门控。
- [ ] 使用隔离 Lyrel 与 Paseo v0.23.0 验证 [43 景参考](../paseo-ui-ux-reference.md)；覆盖真实工作区和 Pi 回合、Dock/Explorer/Diff/Terminal/Browser/Schedules/Plugins，以及键盘、焦点恢复和无障碍。逐景记录 Light/Dark、Normal/Reduced Motion 结果和已知差异。
- [ ] 按目标平台验证紧凑布局、真机交互和 Motion Inventory；明确列出任何未测平台，不以 headless 或 Windows 证据替代。
