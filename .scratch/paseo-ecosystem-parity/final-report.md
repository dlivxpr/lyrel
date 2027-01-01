# Lyrel 自动化与连接生态 Paseo 深度对齐汇总验收报告

- **交付时间**：2027-01-01T12:03Z（UTC+8 20:03）
- **工作区**：`c:\Users\dlivx\Documents\nsh\lyrel`
- **参考基准**：`c:\Users\dlivx\Documents\nsh\lyrel\paseo` 源码与本机 `paseo` CLI
- **总体验收结论**：**PASS（全切片 0 FAIL，Gate 1 + Gate 2 全部通过，Stage 2 独立实窗 5/5 剧本 0 FAIL）**

---

## 一、交付文档与核对清单索引

| 文档 | 用途 | 路径 |
| --- | --- | --- |
| 全景切片计划 | 阶段 0 差异清单与文件互斥分工 | `.scratch/paseo-ecosystem-parity/plan.md` |
| 切片 A 核对表 | Workspace Scripts 原子核对与验证 | `.scratch/paseo-ecosystem-parity/slice-a-scripts.md` |
| 切片 B 核对表 | Schedules & Workflows 原子核对与验证 | `.scratch/paseo-ecosystem-parity/slice-b-schedules-workflows.md` |
| 切片 C 核对表 | In-app Browser 原子核对与验证 | `.scratch/paseo-ecosystem-parity/slice-c-browser.md` |
| 切片 D 核对表 | `lyrel-cli` & External MCP 原子核对与验证 | `.scratch/paseo-ecosystem-parity/slice-d-cli-mcp.md` |
| 切片 E 核对表 | Hosts, Devices & Forge 原子核对与验证 | `.scratch/paseo-ecosystem-parity/slice-e-hosts-devices-forge.md` |
| Stage 2 Round 1 报告 | 独立桌面 E2E 首轮审计（3 PASS / 2 FAIL） | `.scratch/paseo-ecosystem-parity/stage2-audit-round1.md` |
| Stage 2 Round 2 报告 | 独立桌面 E2E 复测审计（5 PASS / 0 FAIL） | `.scratch/paseo-ecosystem-parity/stage2-audit-round2.md` |
| Stage 3 Gate 1 证据 | 最终冻结树全量 Clippy / Build / Test 报告 | `C:\Users\dlivx\.gemini\antigravity\scratch\teamwork\0df59c9c-0cbc-480f-a1bb-8bc7ab6ac824\.agents\teamwork\GATE_RESULT.md` |

---

## 二、分切片核心修复清单

### 1. 共享协议与基础层（Stage 0.5 & 稳定化修复）
- **脚本流式输出与 WS 桥接**：在 `crates/lyrel-protocol/src/session/workspaces.rs` 新增 `lyrel.script.output.request/.response` 与 `script_output_update` 协议载荷，同步扩展 `ext/lyrel-native/src/{slice6_dto,lib,host_runtime}.rs`。
- **生命周期与 UI 竞态修复**：
  - `ext/lyrel-native/src/host_runtime.rs`：新增 `host_id_from` 在全部 `HostApi` 入口检查 `this.is_disposed()`，根除组件销毁期的 `HostApi is disposed` panic。
  - `src/components/NewWorkspaceScreen.tsx`：将项目/隔离模式/分支选项提升为 `computed`，避免异步加载 worktree 选项时重挂载 `<Select>`。
  - `src/components/Sidebar.tsx`：`<List>` 使用 `rowStructureKey = computed(...)` + `untracked(() => item())` 与惰性闭包，避免悬停/选中状态变化重挂载 `<ContextMenu>` 与 `<WorkspaceHoverCard>`。
  - `src/components/WorkspaceScreen.tsx`：提取 `showEmptyFocusExitBar` 与 `showLoadingEmptyOverlay` 为 `computed`，避免空标签页 Focus Mode 退出按钮在 `currentTabs()` 更新时重挂载。

### 2. 切片 A：Workspace Scripts（`442d4255`）
- `crates/lyrel-daemon/src/project_config.rs`：实现 Windows `PATHEXT` / `PATH` 的 `shell: false` 命令解析（`resolve_command_program`）、`teardownTimeoutMs` 共享超时与 worktree 配置优先解析。
- `crates/lyrel-daemon/src/workspace_scripts.rs` & `worktrees.rs`：补齐不可信 worktree 门禁、Windows Job Object 进程树强杀、动态服务端口分配与 `PASEO_*` 环境变量、失败 teardown 保留目录标记（`directory_left_behind=true`）。
- **Gate 2 P1-1 & P1-3 修复**：新增 `WorkspaceScriptManager::stop_all_for_workspace`（扫描运行时活跃条目，即使脚本定义已从 `lyrel.json`/`paseo.json` 移除仍可停止释放），并在 `stdout_task`/`stderr_task` 新增 `output_events_tx` 实时广播 `lyrel.script.output.update`（由 `crates/lyrel-daemon/src/ws_transport.rs` 转发）。
- `src/automation/scripts/*`、`src/pages/settings/ProjectSettingsScreen.tsx`、`locales/{en,zh-CN}.yml`：无损保存对象格式脚本与 `port`/`teardownTimeoutMs`/`servicePorts`；补齐 14 组中英双语 i18n Key；修复 `WorkspaceScriptsButton.tsx` 在 `script_status_update` 时保持 `<Popover>` 稳定挂载；消除 `HostApi is disposed` 前端竞态。

### 3. 切片 B：Schedules, Heartbeats & Workflows（`53b81ce5`）
- `crates/lyrel-daemon/src/{agent_manager,heartbeat,http_server,schedules}.rs`：实现 `HeartbeatStore` cron 调度、`AgentManager::start_heartbeat_scheduler` 后台巡检循环及归档/关闭清理；补齐定时任务完成态去重与 `archiveOnFinish` turn 等待收敛。
- `crates/lyrel-daemon/src/{workflows_runtime,triggers}.rs` & `crates/lyrel-workflows/src/{machine,yaml}.rs`：实现守护进程重启恢复（`recover_interrupted_runs`）、定义删除与 YAML 读取。
- **Stage 2 B-1 & BOM 修复**：`src/components/WorkspaceScreen.tsx`（`WorkspaceWorkflowsHost`）优先解析受管 worktree 所属项目的 `rootPath`；`triggers.rs`（`is_forbidden_trigger_project_root`）放行 `$LYREL_HOME/worktrees/<project>/<wt>` 同时仍拒绝 `$LYREL_HOME` 内部状态目录与 `~/.paseo`；在 `yaml.rs` / `triggers.rs` / `workflows_runtime.rs` 统一剥离 UTF-8 BOM（`\u{FEFF}`）。
- `src/automation/schedules/{ScheduleForm,SchedulesPage}.tsx`、`src/automation/workflows/WorkflowsPanel.tsx`、`src/components/AgentSessionPane.tsx`：完善定时任务与工作流创建/编辑/触发/历史/删除 UI 与双路 Heartbeat 合并，修复 `ScheduleForm.tsx` 从预设切换自定义时区的初始值清零问题。

### 4. 切片 C：内置浏览器 In-app Browser（`66fd7e8d`）
- `ext/lyrel-native/src/{browser_rpc,browser_webview}.rs` & `crates/lyrel-daemon/src/browser_tools.rs`：修正 `canGoBack`/`canGoForward` 初值与 WebView2 `HistoryChanged`/`NavigationCompleted`/`Stop()` 状态同步、bare loopback 规范化、`Page.captureScreenshot` 与 `ExecuteScript` 解包、元素标注与页面反馈回传 Composer，以及反向 RPC 自动化指令校验。
- `src/browser/BrowserTabPane.tsx`：新增 `createColdNavigationController()` 处理冷启动 WebView2 就绪前导航排队与瞬态 `about:blank` 防护，避免从服务链接首次打开内置浏览器出现白屏或重复加载。

### 5. 切片 D：`lyrel-cli` 与外部 MCP Server（`d54c5323`）
- `crates/lyrel-cli/src/{cli,lib,output,daemon_cmds,workflow_cmds,extended_cmds}.rs`：对齐 `-o/--format <table|json|yaml>`、`--json`、`-q/--quiet`、`--no-headers`、`--no-color`、`ls`/`list` 别名、`-a`/`-g` 及退出码契约（保留 Lyrel 默认端口 `6789` 与 `~/.lyrel`）。
- `crates/lyrel-daemon/src/{tool_catalog,mcp_server}.rs`、`src/mcp-server/connect_apps.ts`：
  - **Stage 2 D-1/D-2/D-3 修复**：外部 `/mcp` `tools/list` 与 `tools/call` 严格暴露与 Paseo `tool-metadata.ts`（`scope: "both"`）1:1 对齐的 **40 个**工具，彻底剔除 13 个非 Paseo 遗留/内部工具（`schedules_*`、`change_requests_*`、`orchestration_*`），所有工具在 `tools/list` 与 `tools/call` 执行一致的 `DaemonPermission` 权限门禁；`create_schedule`/`update_schedule` 补全与 `paseo-tools.ts`（第 3532–3600、3861–3930 行）一致的扁平字段执行（`timezone`、`isolation`、`archiveOnFinish`、`maxRuns`、`expiresIn`、`clearExpires`）。
  - **Gate 2 P1-1 & P1-2 修复**：`exec_archive_workspace` 接入 `PreArchiveCleanupFn` 清理脚本/终端/文件监听后归档；`LiveCatalogRuntime` 经 `ConnectedHostsService::open_route` + `ws_transport.rs`（`lyrel.mcp.tool_call.request`）实现真实跨主机 `serverId` MCP 工具转发（保持调用者权限交集、防环路、RAII 路由释放）。

### 6. 切片 E：Hosts, Devices & Forge（`b7af2d01`）
- `ext/lyrel-native/src/host_runtime.rs`：实现 `client_hosts.json` 持久化、指数退避自动重连、`HostRuntime.reconnect` / `probeLatency`、`accessAccountsChanged` 转发。
- `crates/lyrel-daemon/src/forge/{mod,github,gitlab,gitea}.rs`：修正未认证宿主识别（`authenticated: false`），避免对未授权未知 Forge 主机探测。
- `src/hosts/{AddConnectionModal,helpers}.ts(x)`、`src/pages/settings/ClientHostsPage.tsx`、`src/devices/DaemonPasswordDialog.tsx`、`src/forge/ChangeRequestPanel.tsx`：修复多主机切换、延迟探测、断连错误横幅、内联密码重试、设备配对治理与 Forge 未认证/空状态交互，并去重 `devices_surface.test.tsx`。

---

## 三、CLI 与外部 MCP 契约对照表

### A. `lyrel-cli` vs Paseo CLI 契约对照

| 维度 | Paseo 参考契约 | Lyrel 实现与实测（`sidecar/windows/lyrel.exe`） | 状态 |
| --- | --- | --- | --- |
| 默认端口 / 数据目录 | `6767` / `~/.paseo` | 保留产品默认 **`6789`** / **`~/.lyrel`**（支持 `--home` / `LYREL_HOME` / `--host` 隔离） | PASS |
| 输出格式与全局参数 | `-o/--format <table\|json\|yaml>`、`--json`、`-q/--quiet`、`--no-headers`、`--no-color` | 全量对齐，`--format yaml --json` 等互斥参数返回退出码 `2` | PASS |
| 核心子命令与别名 | `status`、`ls`/`list`、`workspace`、`agent`、`schedule`、`host`、`provider`、`plugin`、`speech` 等 11 组 | 全部对齐，`lyrel_cli` 32/32 单测+黑盒测试与 Stage 2 CLI 实测全通过 | PASS |
| 退出码契约 | `0` 成功、`1` 连接/通用失败、`2` 用法冲突、`3` 认证拒绝、`4` Daemon 未运行或资源不存在 | 已在 `cli_blackbox` / `cli_paseo_parity` 与 Stage 2 实机命令验证 `0/1/2/3/4` | PASS |

### B. 外部 `/mcp` Server vs Paseo MCP 契约对照

| 检查项 | Paseo 参考（`tool-metadata.ts` & `paseo-tools.ts`） | Lyrel 实测（`/mcp` Streamable HTTP JSON-RPC） | 状态 |
| --- | --- | --- | --- |
| 外部 `/mcp` 工具总数 | 严格 `scope: "both"` **40 个**工具 | 全权限令牌 `tools/list` 返回 **40/40**（`EXTRA_TOOLS=""`、`MISSING_TOOLS=""`） | PASS |
| 硬排除工具集 | 内部语音 `speak`、全部 23 个 `browser_*`、`create/delete_heartbeat`、`subscribe_*` 等 | 全部硬排除；遗留 `schedules_*` / `change_requests_*` / `orchestration_*` 全部不暴露 | PASS |
| 权限投影与越权拦截 | `tools/list` 与 `tools/call` 同源权限校验 | 只读令牌（无 `automation.manage`）仅可见 14 个读工具；调 `list_schedules` / `create_schedule` / `schedules_list` 等均返回 `-32602` | PASS |
| `create_schedule` / `update_schedule` | 扁平字段（`prompt`, `cron`, `timezone`, `name`, `provider`, `cwd`, `isolation`, `archiveOnFinish`, `maxRuns`, `expiresIn`, `clearExpires`） | `inputSchema` 与实调执行 1:1 对齐，支持 `null` 清除及 `expiresIn` 解析 | PASS |
| 跨主机 `serverId` 路由 | 经已连接主机将 MCP 工具转发到目标 `serverId` | 经 `ConnectedHostsService::open_route` + `lyrel.mcp.tool_call.request` 实通（双实机 Daemon 回归测试验证） | PASS |

---

## 四、Stage 2 独立桌面 E2E 验收与实窗截图清单

- **审计模式**：独立冷启动 Auditor（`478a500a`）独占桌面与 `cua-driver` 在完全隔离沙盒环境（`LYREL_HOME`、`APPDATA`、`LOCALAPPDATA`、临时端口 `16789`/`16790`/`18080`/`18123`）串行实测。
- **Round 2 总体结果**：**5/5 Playbooks 全部 PASS，0 FAIL**：
  1. **Playbook 1 (Workspace Scripts)** — PASS：中文配置页、`worktree.setup` 自动触发、实时日志、`18123` 服务启停（`PID 36548` 强杀释放端口）与 worktree 归档。
  2. **Playbook 2 (Schedules & Workflows)** — PASS：定时任务 CRUD / 手动触发 / 跨 Daemon 重启持久化；受管 worktree 下 Workflows 面板正常加载 `.lyrel/triggers/*.yml`（含 UTF-8 BOM）与 `pr-pipeline`、`approve_gate` 人工审批及删除清理。
  3. **Playbook 3 (In-app Browser)** — PASS：冷启动 WebView2 从服务链接首开直出页面（无白屏）、`/index.html` ↔ `/page2.html`、前进后退刷新、`18099` 错误态、截图附件回传 Composer 与元素标注注入。
  4. **Playbook 4 (`lyrel-cli` & External MCP)** — PASS：CLI 子命令/格式/退出码、40 工具精确匹配、只读权限隔离、`create_schedule`/`update_schedule` 扁平契约与实调全通。
  5. **Playbook 5 (Hosts, Devices & Forge)** — PASS：`ROUGE` 延迟探测、`host2` (`16790`) 添加与切换、`client_hosts.json` 持久化、断连 `os error 10054` 错误展示与重试重连、设备配对治理与 Forge `PR / MR` 状态。
- **代表实窗截图路径（`.scratch/paseo-ecosystem-parity/screenshots/`）**：
  - `r2-01-project-settings-zh.png`（项目设置脚本与 Worktree 中文 UI）
  - `03-workspace-scripts-running.png`（脚本与服务运行中 + 实时输出抽屉）
  - `04-schedule-logs.png`（计划任务运行日志弹窗）
  - `r2-03-worktree-workflows-bom.png`（受管 Worktree 下 Workflows 面板与 UTF-8 BOM 定义加载）
  - `11-workflows-run-gate.png`（Workflows 运行与 Human Gate 审批流）
  - `r2-02-cold-webview2-service.png`（冷启动 WebView2 服务链接首屏直出）
  - `06-browser-index.png` / `07-browser-error-state.png` / `08-browser-screenshot-attached.png` / `09-browser-annotate-attached.png`（内置浏览器导航、错误态、截图与元素标注回传）
  - `r2-04-mcp-settings.png`（外部 MCP Server 设置与连接引导）
  - `13-multi-host-list.png` / `14-host2-disconnected.png` / `15-devices-governance.png` / `16-forge-pr-empty.png`（多主机切换、断连错误恢复、设备治理与 Forge 面板）

---

## 五、Stage 3 最终冻结树全局回归、Gate 2 审查与隔离验证

在全部修复与最终 release 二进制编译（`sidecar/windows/` 更新时间戳 `2027-01-01 19:33:09`）完成后，于**同一冻结代码树**执行 Gate 1（`24e2ca67`）与 Gate 2 双分片（`c1cc7dce`、`bfca14c5`），全部 **PASS**：

| 检查项目 | 命令 / 分片 | 结果 | 耗时 / 统计 |
| --- | --- | --- | --- |
| Workspace Clippy | `cargo clippy --workspace --all-targets` | **PASS**（exit `0`） | `5.38s`，`0` 警告 |
| Native Clippy | `cargo clippy --manifest-path ext/lyrel-native/Cargo.toml --all-targets` | **PASS**（exit `0`） | `2.56s`，`0` 警告 |
| Workspace Rust 测试 | `cargo test --workspace` | **PASS**（exit `0`） | `247.13s`，`715` passed / `0` failed / `0` panicked（含 `lyrel-cli`: 32, `lyrel-crypto`: 15, `lyrel-daemon`: 551, `lyrel-plugin-sdk`: 3, `lyrel-protocol`: 63, `lyrel-terminal-worker`: 39, `lyrel-workflows`: 12） |
| NSH 静态类型检查 | `nsh check` | **PASS**（exit `0`） | `3.27s`，`0` 类型错误 |
| NSH 应用打包构建 | `nsh build` | **PASS**（exit `0`） | `1.75s`，产出 `.nsh\out`（`4.7 MB` JS） |
| NSH 全量测试 | `nsh test -j 2` | **PASS**（exit `0`） | `329.06s`，`808` passed（`168` `lyrel-native` Rust + `640` TS/TSX 共 `115` 文件），`0` failed，`0` panicked |
| Gate 2 Shard 1 | Rust / CLI / MCP / 安全审查（`c1cc7dce`） | **PASS** | `0 P0 / 0 P1`（已验证 P1-1/P1-2/P1-3 全部关闭及新增双 Daemon/WS 实流回归测试） |
| Gate 2 Shard 2 | TSX / NSH 规范 / i18n / 截图审查（`bfca14c5`） | **PASS** | `0 P0 / 0 P1 / 0 P2`（已验证全量组件响应式、i18n 对称 `7346` key 与 Focus Mode 修复） |
| 进程 / 端口 / 隔离检查 | 只读 PowerShell 核验 | **PASS** | `0` 残留测试进程；`6767`/`6789` 无监听；`~/.paseo`（83 项，`14:20:26`）、`~/.lyrel`（28 项，`18:48:02`）与 `%APPDATA%\io.github.dlivxpr.lyrel`（9 项，`16:27:03`）均未受污染 |
