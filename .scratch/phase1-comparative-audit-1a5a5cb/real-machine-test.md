# Lyrel Phase 1 实机测试

被测版本 `1a5a5cbe12660aef7e40cd7c89615d7c2d901b38`。代码范围、两轴发现见 [代码审核](code-review.md)；Windows 设置、工作区和 Composer 见 [实窗审核](real-window-review.md)。未修改产品代码。以下 `<QA>` 是临时根，`<LYREL>` 是本次构建的 CLI，`<PASEO>` 是安装版自带 CLI。所有运行端点都是对应夹具的 loopback；命令中的 ID、路径和端点须从该夹具读取，不使用用户日常 daemon。

## 运行环境与结论

| 表面 | 已实际运行 | 结论 |
|---|---|---|
| Windows x64 · Lyrel 开发宿主 | CLI `0.1.0`，NSH `0.11.0 (02c8f4f)`；显式隔离 home 启动 daemon，用 Windows `nsh run` 启动并验证实际窗口 | 实窗及本地服务可用；不代表发布安装包可用 |
| Windows x64 · Paseo 安装版 | 文件版本 `0.22.4`，产品版本 `0.22.4.0`；独立离线和真实模型 profile；本地参考源为 `bc54926e57643c52c4552db095d5ed10a115909b` | 安装版和参考源分开取证；未验证该源码修订的发布 tag |
| Windows x64 · Lyrel 安装包 | `nsh package --target windows --offline --id dev.lyrel.phase1audit.l06rae --out <QA>/windows-package` | Rust crate 和 App bundle 已走完；`Building the release runner for Windows…` 到 420 秒截止。无可验证安装包，未验证安装、签名、初次唤醒或覆盖升级 |
| Linux · Kiri Docker | 构建 `lyrel-phase1-audit:l06rae`；`--network none`，UID `10001`，无 Node；CLI、daemon、mock 一轮及内置健康命令 | 通过；仅容器后端，不是 Linux 桌面，也不是 ARM、多架构或线上发布证明 |

## Windows 自动化检查

| 命令或选择 | 结果 | 覆盖边界 |
|---|---|---|
| `cargo build --locked --offline -p lyrel-cli --bin lyrel` | 通过 | CLI 开发构建，不是安装包 |
| `nsh check`、`nsh build` | 均通过；后者打包 98 项 assets | 类型、构建与 bundle；不等同于实窗或安装验证 |
| `cargo test --locked --offline -p lyrel-daemon`，以下 13 个 `--test` 目标分两批执行 | **79/79** | 仅所列 integration targets |
| `cargo test --locked --offline -p lyrel-daemon --lib 'providers::pi'` | **3/3** | Pi 单测；此前匹配 0 项的执行不计 |
| `nsh test --offline`，以下六个指定文件 | **15/16** | iOS 尺寸 headless Composer 等待 `/mock handled-command` 5000 ms 超时，界面为 `No daemon providers loaded` |
| `nsh test --offline src/composer/rich_composer_e2e.test.tsx` | **4/4** | 同文件单跑通过；不覆盖批次失败，未定位原因。无 iOS 或 Android 实机 |

Rust 第一批（41）：`fs_rpcs_and_transfer_e2e` 6、`slice1_ticket04_ws_e2e` 3、`slice6_ticket04_schedules_e2e` 6、`slice7_ticket05_speech_cli_e2e` 7、`slice8_plugin_runtime_e2e` 9、`slice9_t05_diagnostics_web_e2e` 4、`terminal_orchestration_e2e` 6。第二批（38）：`slice4_ticket04_connected_hosts_e2e` 12、`slice5_ticket04_external_mcp_e2e` 9、`slice5_ticket06_usage_core_e2e` 6、`slice6_ticket02_browser_tools_e2e` 4、`slice9_t04_notifications_e2e` 3、`worktree_lifecycle_e2e` 4。每批给 Cargo 对应的 `--test <name>` 参数。

NSH 文件：`App.test.tsx`、`src/components/shell.test.tsx`、`src/components/slice2_worktree_provider_e2e.test.tsx`、`src/composer/rich_composer_e2e.test.tsx`、`src/onboarding/onboarding.test.tsx`、`src/ui/themes.test.ts`。

## Windows 生产入口

| ID | 复验路径 | 观察与验收 |
|---|---|---|
| RT-01 · 默认 CMD 丢失 CWD | 隔离 daemon 中创建以合成仓库为目录的 CLI PTY，不指定 shell。发送 `echo QA_CWD_BEGIN & cd & if exist README.md (echo QA_FIXTURE_PRESENT) else (echo QA_FIXTURE_MISSING)` | **失败。** PTY 启动并能收发，但 CMD 对 `\\?\C:\…\sample-repo` 报「UNC 路径不受支持。默认值设为 Windows 目录。」交互回显 `C:\Windows` / `QA_FIXTURE_MISSING`，夹具确有 `README.md`。GUI PowerShell 落在项目目录，不能抵消这条失败。`crates/lyrel-cli/src/workflow_cmds.rs:144`、`crates/lyrel-daemon/src/terminal_service.rs:1274–1287`、`crates/lyrel-terminal-worker/src/pty_manager.rs:219–232,527–534` 是排查边界，未断言唯一来源。验收需证明默认 CMD 起在指定目录且相对路径可读；与 `STD-05` / `SPC-07` 的终端身份及附着问题分开。 |
| RT-02 · 目录和 worktree | `daemon run --home <QA>/cli-home --listen 127.0.0.1:0`、`status`、`project create`、`workspace create`；另 `workspace create --worktree --repo-root <QA>/sample-repo --project <id> --base main --branch qa-audit-worktree --title 'QA managed worktree' --json` | daemon、项目、目录工作区和新 worktree **通过**；返回 `kind=worktree`，`git worktree list --porcelain` 同时列 `main` 和 `qa-audit-worktree`。不是桌面项目入口的 worktree 验收（`UI-02` / `SPC-02`）。 |
| RT-03 · mock 与中断 | `provider models mock`；`agent run --provider mock` 后读 `agent logs`。另执行 `agent stop`、`agent attach` 和二次 `agent send --wait --json` | 模型发现、首轮、Markdown Timeline 及一个关联工作区的 `e2e-fast-stream` 会话 **通过**。停止 `ok=true`、附着读到 2 条；二次发送结果不能解析，既有记录未找到第二条提示，**后续轮次恢复未证实**。另一次默认 mock 等待到 25 秒截止，不归为已定位产品缺陷。 |
| RT-04 · 单次计划任务 | `schedule create --cwd <QA>/sample-repo --provider mock --prompt 'QA scheduled mock prompt' --name 'QA isolated one-shot' --every-ms 60000 --max-runs 1 --run-on-create --json`，再读计划任务列表 | **通过**：`status=completed, runCount=1`，列表也是 1。实窗只核验计划任务空状态，不是 GUI 创建。 |
| RT-05 · Web fallback / 路由边界 | `curl.exe --noproxy '*' -sS -o NUL -w '%{http_code} %{content_type}' <fixture-url>`，另读 `/` 正文，向 `/mcp` 发带 Origin 的 POST | `/`、`/settings/about` 为 `200 text/html; charset=utf-8`；未知 `/api/*`、`/_internal/*`、`/public/*` 和禁用的 `/mcp` 为 `404 application/json`；带 Origin 的 `POST /mcp` 为 `403 application/json`。首页正文是 `Self-hosted web interface fallback is running`，**完整 Web UI 未交付**（`SPC-06`）；未测 `STD-03` 的浏览器会话链路。 |
| RT-06 · 语音状态 | 隔离 daemon 查询 speech 状态 | `not_downloaded`，`sherpa-onnx-stub` / `sherpaLinked=false`。状态接口可用；真实下载、麦克风、转写、播放及延迟未测。 |
| RT-08 · 工作区 debug 警告 | Windows `nsh run --offline --target windows --background --port 0 --window-size 1200x800`；用隔离窗口操作工作区 | 宿主构建及运行退出 0；`src/components/WorkspaceScreen.tsx:161,163` 的 `setTabsForCurrent` 触发两条 `a signal was written in an effect`。只确认 debug 告警；未证明它导致 `UI-12`、批次超时或可感知性能回退。 |

## RT-07 · 同仓库、同模型、各自 Provider

两个产品均在同一合成 Git 仓库操作；请求只含用户批准的合成提示，不附项目文件。`git status --porcelain` 无输出，HEAD 仍为 `7119820`。下表的成功均要求实际发送、得到预期精确回复 `QA-K32-PARITY`，并读回持久化 Timeline；保留事件类型，不复制 reasoning 内容。共发出 **5/6 次获准请求**，Lyrel omp 未发送。

| Provider | Lyrel `1a5a5cb` | Paseo `0.22.4` |
|---|---|---|
| Pi | catalog 7 个，`k3.2-flash`；CLI 退出 0，Agent `idle`；Timeline 有用户、assistant、reasoning 类型及准确回复 | catalog 7 个，`kimi-coding/k3.2-flash`；CLI 退出 0，`completed`；Timeline 类型和回复符合预期 |
| Oh My Pi | 本机已安装，Lyrel 仍 `available=false`。对项目目录与 `omp` 强制刷新仍是 0 个模型；**阻塞，未发送**。实窗标「未安装」，未见可用的内置实例启用入口（`UI-11`） | 在隔离 profile 启用后 catalog 96 个，`kimi-code/k3.2-flash`；退出 0，`completed`，Timeline 类型和回复符合预期 |
| 独立 Kimi Code CLI | `provider ls` 初报 `available=true`，`provider models kimi --cwd <QA>/sample-repo --json` 成功但 `models=[]`。向隔离 daemon 的生产 `/ws` 发 **指定 `cwd` 与 `providers=["kimi","omp"]` 的 `refresh_providers_snapshot_request`** 后，Kimi `available=true`、33 个模型、无探测错误，发现 `kimi-code/k3.2-flash`；发送一次退出 0、Agent `idle`，Timeline 类型和回复符合预期 | 干净 profile 未注册时为 `PROVIDER_ERROR / Unknown provider: kimi`；仅在隔离 profile 以官方 catalog 条目 `extends: acp`、`command: [kimi, acp]` 注册后，得到 33 个模型及同一精确 ID；发送一次退出 0、`completed`，Timeline 类型和回复符合预期 |

复验用 `<LYREL> provider models <provider> --cwd <QA>/sample-repo --home <QA>/lyrel-home --json`，以及同 home 下的 `agent run --provider <provider> --model <exact-id> --workspace <id> --cwd <QA>/sample-repo --prompt <approved> --wait --json` 和 `agent logs <id> --json`。冷 catalog 可用 `hello` 后，在 `session` 封装内发送扁平的 `refresh_providers_snapshot_request`，仅请求所需 Provider 与项目 `cwd`，检查返回 `snapshot.entries` 后再实验；不是绕过产品 adapter 直跑上游。`provider_snapshots.rs:328–366` 会给冷的 `OnDemand` Provider 返回无 catalog 的占位项；`ws_agent_rpc.rs:2057–2084` 将其表现为 `models=[]`。强刷成功证明该次冷查询不是账号或 ACP 不兼容；设置页全局刷新与项目目录刷新不能混同。

参考使用 `<PASEO> provider models <provider> --host <fixture-listen> --json`、`agent run <approved> --provider <provider> --model <exact-id> --cwd <QA>/sample-repo --host <fixture-listen> --wait-timeout 18s --json`，再 `agent logs <id> --host <fixture-listen> --json`。以各自 Provider 角色区分，不用 Pi/omp 的 Kimi 模型替代独立 Kimi Code。五个已保存回合又在隔离 GUI 打开并核对提示和回复，见实窗 `UI-12`、`UI-13`；没有 GUI 真实发送。

## Linux 容器

默认构建得到同一镜像。隔离运行中 `id -u` 为 `10001`，`node` 不在 PATH；`lyrel --version` 为 `0.1.0`。动态 loopback 启动后，`lyrel status` 显示 `running=true`；`lyrel provider models mock --json` 有模型，`lyrel agent run --provider mock --cwd /tmp --prompt <synthetic> --wait --json` 得 `idle`；`lyrel daemon stop` 成功。未使用外部项目或账户。

另起同一镜像的健康检查容器，保留镜像内置命令 `lyrel status --host http://127.0.0.1:6789`，只改 `--health-start-period 0s --health-interval 1s` 便于观察。Docker 出现 `health_status: healthy`，检查记录 5 次退出 0，随后停止该容器。**没有**验证镜像原默认健康时序、Linux 真 GUI、默认 Web bundle、浏览器连接、联网真实 Provider，或 macOS / 移动安装与升级。

原始日志留在隔离测试目录，不附报告。证据索引：`windows-rust-targeted.log`、`windows-rust-breadth.log`、`pi-normalization.log`、`nsh-targeted.log`、`nsh-composer-isolated.log`、`nsh-run-windows.log`、`windows-cli-behavior.log`、`windows-http.log`、`lyrel-filtered-catalog-safe.json`、`linux-smoke.log`、`linux-health-events.log`、`nsh-package-windows.log`。
