# 01: lyrel-cli 单一多角色二进制骨架、每 Host 独立 CLI 密钥、全局参数/退出码与 daemon/onboard/hooks

**What to build:** 在根 Cargo Workspace 新增第 7 个成员 crate `lyrel-cli` 并编译产出 ADR-0002 规定的单一多角色原生 Rust 二进制 `lyrel`：统一承载 `--daemon`（Supervisor/Worker）、`--terminal-worker`（`--launch`/`--serve`）、`--speech-worker` 与极速 fail-open `lyrel hooks`；落地全局参数、TTY/管道自适应输出、稳定退出码与独立每 **Host** CLI Ed25519 密钥存储，并端到端打通 `daemon` 全子命令、5 个顶级快捷别名（`start`/`status`/`restart`/`reload`/`pair`）与 `onboard`（含无参默认 `onboard`），在隔离临时 `$LYREL_HOME` 与动态端口完成真进程黑盒验证。

**Blocked by:** None (can start immediately)

**Status:** resolved

- [x] 在根 Cargo Workspace 注册新成员 crate `lyrel-cli`（保持与独立 `lyrel-native` Workspace 严格隔离，且 `lyrel-protocol`/`lyrel-crypto`/`lyrel-workflows` 继续零 `nsh-core`/零 `tokio` 并维持 `wasm32-unknown-unknown` 干净编译），产出单一多角色二进制 `lyrel`，正确分发 `--daemon`、`--terminal-worker`（`--launch`/`--serve`）、`--speech-worker`、`hooks` 与交互式 CLI 入口。
- [x] 支持全部全局选项：`--home`（默认 `$LYREL_HOME` 或 `~/.lyrel`，默认端口 `6789`，绝不触碰 `~/.paseo` 与端口 `6767`）、`--host`（重复或矛盾目标立即返回稳定错误码 `TARGET_AMBIGUOUS`）、`--json`、`-v`/`--version`；自动区分 TTY 交互式输出与非交互管道输出（管道或 `--json` 下无 ANSI 控制符污染且不卡死在交互提示）。
- [x] 全 CLI 严格执行稳定退出码映射：`0`（成功）、`1`（通用/远端错误）、`2`（参数校验错误或 `TARGET_AMBIGUOUS` 冲突）、`3`（权限/鉴权拒绝）、`4`（目标资源不存在）、`130`（中断信号 SIGINT）。
- [x] 实现独立于客户端 `SecureStore` 的每 **Host** CLI Ed25519 设备密钥存储：按规范化目标分文件保存于 `$LYREL_HOME/client-keypair.json.hosts/`，采用临时文件 + `0600` 权限原子替换写入；只读兼容历史单文件而不删改；通过黑盒测试验证 **Daemon** 文件预览与 `file-transfer` 服务硬拒绝暴露任何 `client-keypair.json*` 前缀文件。
- [x] 端到端交付 `daemon` 子命令组全部子命令（`start`、`run`、`status`、`stop`、`restart`、`reload`、`pair`、`config (get [path] | set <path> <value> | unset <path>)`、`set-password [--remove]`）、5 个顶级快捷别名（`start`/`status`/`restart`/`reload`/`pair`）、`onboard`（无参数或仅传 `--relay`/`--no-relay` 时默认进入 `onboard` 初始化、启动 **Daemon** 并输出配对信息）以及极速 fail-open `hooks <agent> <event>`（缺环境、解析错误或 **Daemon** 不可达时静默退出 `0` 绝不阻塞终端）。
- [x] 通过真实编译出的 `lyrel` 二进制进程执行黑盒集成测试（隔离 `$LYREL_HOME` 与动态端口 `0`），验证全部多角色入口、密钥隔离、参数冲突、退出码与 `daemon`/`onboard`/`hooks` 路径；根工作区 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 与共享三 crate `wasm32-unknown-unknown` 检查全绿。

## Comments

- 已在本地集成分支 `feat/slice-9-cli-notifications-web-and-release` 完成并验证（提交 `f33ca89 (merge cc51b7d)`）：完成 crates/lyrel-cli 单一多角色 lyrel 二进制、每 Host 0600 原子密钥存储、全局参数与 0/1/2/3/4/130 退出码、daemon/5 快捷别名/onboard/fail-open hooks 及 9 项黑盒测试。 已通过本地 squash merge 合入 `main`（提交 `7c25ffd`）；临时分支、worktree 与中间截图目录已清理（未推送远端、未开 PR）。
