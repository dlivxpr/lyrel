# 02: CLI 核心编码工作流命令组（agent + 11 顶级别名、workspace、hidden worktree、project、terminal、script、clone 与隐式 <dir>）

**What to build:** 在 `lyrel-cli` 中 1:1 交付日常编码与工作区运维命令，让开发者通过单一 `lyrel` 二进制直接管理 **Agent session**、**Workspace**、**Worktree**、**Project**、**Terminal**、**Workspace script**、仓库克隆与隐式目录唤醒桌面端，并通过真实多角色 `lyrel` 进程与隔离 **Daemon** 完成端到端黑盒验收。

**Blocked by:** 01: lyrel-cli 单一多角色二进制骨架、每 Host 独立 CLI 密钥、全局参数/退出码与 daemon/onboard/hooks

**Status:** resolved

- [x] 1:1 交付 `agent` 子命令组全部 16 个子命令（`ls`、`run`、`import`、`attach`、`logs`、`open`、`stop`、`delete`、`send`、`inspect`、`wait`、`mode [id] [mode] [--list]`、`archive`、`reload`、`detach`、`update [--name] [--thinking] [--label]`）以及全部 11 个顶级快捷别名（`ls`、`run`、`import`、`attach`、`logs`、`stop`、`delete`、`send`、`inspect`、`wait`、`archive`），均支持 `--json` 与一致退出码。
- [x] 1:1 交付 `workspace` 子命令组（`setup`、`create`、`ls`、`rename`、`archive`），并保留隐藏 COMPAT 别名 `worktree`（`ls`、`create`、`archive`，明确标注计划到期日 `2027-01-17`，直接映射到 `workspace` 语义）。
- [x] 1:1 交付 `project`（`create`、`ls`、`rename`、`delete`）、`terminal`（`ls`、`create`、`kill`、`capture`、`send-keys`）与 `script`（`ls`、`start <name>`、`stop <name>`）子命令组，完整对接真实 **Daemon** 与独立 **Terminal worker**。
- [x] 交付顶级 `clone <repo> --dir <path> [--protocol https|ssh]` 命令：所有 `git` 调用强制 `shell: false`，克隆完成后向 **Daemon** 注册对应 **Workspace** 并返回结构化结果。
- [x] 交付隐式 `<dir>` 参数分类器（非子命令名）：当首个位置参数为现有目录路径时路由为桌面端 `open-project` 唤醒（路径规范校验防穿越，绝不执行任意外部命令，且支持可测试的唤醒分发边界）。
- [x] 在隔离 `$LYREL_HOME`、动态端口 `0` 与离线本地 bare Git 仓库 / `mock` **Provider** 环境下，通过真实 `lyrel` 进程黑盒测试覆盖上述命令组、顶级别名、`worktree` 兼容别名、`--json`、不存在目标返回退出码 `4` 及越权返回退出码 `3`；根工作区 `fmt`/`clippy`/`test` 与共享三 crate `wasm32` 门禁全绿。

## Comments

- 已在本地集成分支 `feat/slice-9-cli-notifications-web-and-release` 完成并验证（提交 `68a52ea (merge 38f2b23)`）：完成 agent(16)+11 顶级别名、workspace/hidden worktree(2027-01-17)、project/terminal/script/clone 与隐式 <dir>；补齐 5 个 AuthorizationService 门控 Daemon RPC 及自拷贝 --serve/--launch 快速路径，合并时同步将 Ticket 03 11 组命令纳入 KNOWN_TOP_LEVEL_COMMANDS。 已通过本地 squash merge 合入 `main`（提交 `7c25ffd`）；临时分支、worktree 与中间截图目录已清理（未推送远端、未开 PR）。
