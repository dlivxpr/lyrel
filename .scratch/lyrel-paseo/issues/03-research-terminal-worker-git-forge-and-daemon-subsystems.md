# Terminal Worker、Git/Worktree/Forge 与 Daemon 后台子系统调研

Type: research
Status: resolved

## Question

查明 `paseo`（`v0.22.4` / `bc54926e5`）中脱离进程树的 `terminal-worker`（Protocol v8）、三层 Git/文件观察器、Worktree/Forge/`auto-archive-on-merge`、`schedule`/`heartbeat`/`loop`/`@getpaseo/workflows`、`speech`/`dictation`、外部 `/mcp` Server + OAuth 2.1、`connected-hosts`、`hub`、`permissions`、`push`、`browser-tools`、`network-tunnel` 以及 CLI 全部命令组的精确源码事实与跨平台约束。

## Answer

- **完整调研报告**：[03-terminal-worker-git-forge-and-daemon-subsystems.md](../research/03-terminal-worker-git-forge-and-daemon-subsystems.md)（共约 3.8 万字符，含全部 18 个 CLI 子命令组 + 20 个顶级命令清单与跨平台风险表）。
- **Terminal Worker (v8)**：经 launcher `--launch` 启动并立即退出实现重托管脱离 `tree-kill`；自拷贝至 `$PASEO_HOME/terminal-worker/<version>-<hash>/`；记录分离 `<pid>.json` 与 `closing-<recordId>.json`（Windows 读重试 250ms）；POSIX socket 字节预算 macOS `103B`/Linux `107B`，上限 2 个 worker；冻结信封允许关闭更新版本 worker；默认 `libghostty-vt` WASM（10k 行 / `16 MiB`），64 KiB 分片回放 + 4 MiB 单查看者隔离；Windows 桌面更新器锁 exe，故每次 stop 关闭终端。
- **文件观察器与 Forge**：Linux **禁用** `fs.watch({ recursive: true })` 改用目录级 `inotify`；Windows 防范目录被删无限 `rename` CPU 死循环且禁用目录 `mtime` 缓存校验；归档删除 Worktree 前强制写 `refs/paseo/kept-commits/<sha>`；已注册 5 个 Forge 品牌（`github`/`gitlab`/`gitea`/`forgejo`/`codeberg`，3 套 adapter 家族）。
- **自动化与 Workflows**：`schedule` 按单文件原子 JSON 持久化；`heartbeat` 是 `schedule` 的 agent-scoped 封装；源码中**无独立 `loop/` 服务端模块**；`@getpaseo/workflows` 是零闭包 JSON IR + 静态有界环检查 + TS DSL / YAML 双前端的 durable 状态机。
- **Speech/MCP/Hosts/Hub/Permissions/Tunnel/Browser**：
  - `dictation` 默认开（`local` `sherpa-onnx` + Silero VAD 置于独立 worker），`voice` 默认关；**CLI `commands/speech/index.ts` 在 v0.22.4 中仅为 5 行空占位命令组**。
  - `/mcp` 挂在 DNS-rebinding 之后、CORS 之前（禁 `Origin` 403），隧道配独立 `127.0.0.1:0` listener；`pmcp_` 存 SHA-256 哈希（上限 200），OAuth 2.1 强制 PKCE `S256`、`ddd-ddd` / `XXXXX-XXXXX` 审批码。
  - `hub` 遇 `4403` 且 reason 为 `daemon session permissions do not match enrollment` 时**不吊销**而是退避重连等待授权对齐。
  - `network-tunnel` 内置完整云元数据/SSRF 黑名单（`169.254.0.0/16`、`100.100.100.200/32`、`fd00:ec2::254/128` 等）；`browser-tools` 共注册 23 个内部 agent 工具。
- **CLI 命令全景**：18 个子命令组（含 hidden `worktree` 兼容别名）+ 16 个快捷入口 + `clone`/`hooks`/`onboard` + 隐式 `<dir>` 路由。
