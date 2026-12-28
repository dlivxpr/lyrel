# 03: CLI 自动化、远连治理、插件与语音命令组（schedule、heartbeat、provider、usage、host、hub、access、auth、permit、plugin、speech）

**What to build:** 在 `lyrel-cli` 中 1:1 补全剩余 11 个子命令组，使 `lyrel` 完整对齐 Paseo `v0.22.4` 全部 18 个子命令组、16 个顶级快捷别名、3 个顶级命令与隐式 `<dir>`，并落地真实的 `speech status|test-wav` 诊断子命令，通过真实 `lyrel` 进程黑盒测试验收。

**Blocked by:** 01: lyrel-cli 单一多角色二进制骨架、每 Host 独立 CLI 密钥、全局参数/退出码与 daemon/onboard/hooks

**Status:** resolved

- [x] 1:1 交付 `schedule`（`create`、`ls`、`inspect <id>`、`logs`、`pause <id>`、`resume <id>`、`delete <id>`、`run-once`、`update`）与 `heartbeat`（`create`、`update`、`delete <id>`）：`heartbeat` 作为 **Agent session** 作用域的 `schedule` 封装，优先读取 `LYREL_AGENT_ID` 并向后兼容 `PASEO_AGENT_ID`，强制 `requireOwnedHeartbeat` 归属权校验，越权或缺失环境变量返回明确退出码。
- [x] 1:1 交付 `provider`（`ls`、`models`、`diagnostic`）、`usage`（`ls`、`inspect`）、`host`（`ls`、`add <connection>`、`update <registration-id>`、`inspect <id>`、`enable <id>`、`disable <id>`、`rm <id>`）与 `hub`（`login`、`init`、`connect`、`status`、`disconnect`、`permissions (list | grant <perm> | revoke <perm>)`、`projects`、`export`、`deploy`、`run`、`logout`）子命令组。
- [x] 1:1 交付 `access`（`status`、`enable`、`disable`、`require-relay-invites`、`invite`、`ls`、`revoke`）、`auth`（`ls`、`login <source-id>`、`start <source-id>`、`observe <attempt-id>`、`input <attempt-id>`、`cancel <attempt-id>`、`disconnect <source-id>`、`revoke <source-id>`，面向 **Plugin** 认证源而非 **Daemon** 配对）与 `permit`（`ls`、`allow`、`deny`）子命令组。
- [x] 1:1 交付 `plugin` 子命令组全部 12 项（`init`、`ls [id]`、hidden `status [id]`、`logs <id>`、`install [id]` 含别名 `add`、`update`、`reload <id>`、`enable <id>`、`disable <id>`、`require`、`unrequire`、`remove <id>`），直接消费 Slice 8 的 `Plugins` 19 入 / 22 出 RPC 与有界脱敏日志接口。
- [x] 交付 `speech` 子命令组（`status` 与 `test-wav`），直接复用 Slice 7 本地语音诊断与离线合成 PCM16LE WAV 回归验证逻辑，支持 `--json` 与明确退出码。
- [x] 通过真实 `lyrel` 进程黑盒测试验证 18 组子命令完整解析、命令帮助/隐藏项约束、`heartbeat` 归属校验、`plugin`/`auth`/`access`/`speech` 端到端往返与退出码；根工作区 `fmt`/`clippy`/`test` 与共享三 crate `wasm32` 门禁全绿。

## Comments

- 已在本地集成分支 `feat/slice-9-cli-notifications-web-and-release` 完成并验证（提交 `a79c981 (merge b886db3, fix 010a22f)`）：完成 schedule/heartbeat(LYREL_AGENT_ID|PASEO_AGENT_ID+归属校验)/provider/usage/host/hub/access/auth/permit/plugin(12)/speech；code-review 修复 extended_rpc.rs 严格 requestId 匹配。 已通过本地 squash merge 合入 `main`（提交 `7c25ffd`）；临时分支、worktree 与中间截图目录已清理（未推送远端、未开 PR）。
