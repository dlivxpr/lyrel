# 切片 A：Workspace Scripts 与 Project 配置对齐核对表

> 对照基准：`paseo/packages/protocol/src/paseo-config-schema.ts`、`paseo/packages/server/src/server/session/workspace-scripts/workspace-scripts-service.ts`、`paseo/packages/server/src/server/worktree-bootstrap.ts`、`paseo/packages/server/src/server/workspace-archive/`、`paseo/packages/server/src/server/workspace-service-env.ts`、`paseo/packages/server/src/server/workspace-service-port-allocator.ts`、`paseo/packages/server/src/utils/worktree.ts`、`paseo/packages/app/src/screens/project-settings-screen.tsx`、`paseo/packages/app/src/utils/project-config-form.ts`、`paseo/packages/app/src/screens/workspace/scripts/*`。

---

## 一、原子级核对清单（5 大领域）

### 1. 项目配置与编辑（`setup` / `scripts` / `teardown` / `teardownTimeoutMs` / `servicePorts`）
- [x] **双层配置文件读取与回退**：`lyrel.json` 优先、`paseo.json` 回退；拒绝符号链接/重解析点与超过 `256 KiB` 的配置文件（`project_config.rs`）。
- [x] **无损序列化与版本冲突**：`ProjectConfigWire` 保留未知字段与 `StringOrVec` 原始形态；`write_project_config` 校验 `expectedRevision`（`mtimeMs` + `size`）并返回 `stale_project_config`。
- [x] **修复 `ProjectSettingsScreen.tsx` 脚本对象序列化缺陷**：非 service 脚本此前被写为裸字符串（导致 `ProjectConfigWire::normalize()` 产生 warning 并跳过），现对齐 Paseo `project-config-form.ts`，统一保存为对象 `{ command, type?, port?, ...extra }`，保留原始字段与 `string`/`array` 形态。
- [x] **补齐 `ProjectSettingsScreen.tsx` 脚本端口与表单校验**：支持在脚本弹窗编辑可选 `port`（`1..=65535`）、开关 `type: "service"`、重复/空名称校验与行内端口提示显示。
- [x] **补齐 `ProjectSettingsScreen.tsx` `worktree.teardownTimeoutMs` 与 `worktree.servicePorts` 编辑**：支持配置 `teardownTimeoutMs`（`1..=2147483647` ms）、`servicePorts.range`（`start-end`，`1..=65535`）与 `servicePorts.portScript`，并在保存前执行校验、无损写回 `lyrel.json`/`paseo.json`。
- [x] **对齐 `metadataGeneration` 结构**：按 `{ branchName, commitMessage, pullRequest }.instructions` 读写（兼容旧 `prompts` 读取并保留 `title` 与未知字段）。

### 2. 手动启停重启与自动生命周期触发
- [x] **手动启停与重启**：`start_script` / `stop_script` / 前端 `restartScript`（先停后启）及防并发双提交保护。
- [x] **`worktree.setup` 自动与手动触发**：`NewWorktree` 创建时自动执行；`workspace.setup.run.request` 手动执行。`run_worktree_setup_commands` 与 `run_worktree_teardown_commands` 优先读取工作树内的 `lyrel.json`/`paseo.json`（与 base branch 对齐），不存在时回退 `repo_root`。
- [x] **`worktree.teardown` 与 `teardownTimeoutMs` 共享截止时间**：归档工作树时在受信任仓库内顺序执行 `teardown`，且整批命令共享同一个 `teardownTimeoutMs` 截止时间；任一命令失败或超时则保留 `kept_ref` 与目录并标记 `directory_left_behind: true`（不误删目录）。
- [x] **归档前清理与端口/账本释放**：停止工作区运行中脚本/服务、终止 Windows Job Object 进程树、释放 `reserved_ports` 与 `ManagedProcessLedger` 记录；即使脚本定义已从配置移除也能停止与释放。
- [x] **无显式端口配置时的动态端口分配**：当 `type: "service"` 未配置 `port`、`portScript` 或 `range` 时，回退分配本机可用随机端口（对齐 Paseo `findFreePort()`），同时避免 `range` 分配抢占其他服务声明的显式 `port`。
- [x] **环境变量对齐**：注入 `PORT`、`PASEO_PORT`、`LYREL_SERVICE_PORT`、`PASEO_URL`、`LYREL_SERVICE_URL`、`HOST=127.0.0.1` 及同工作区其他服务的 `PASEO_SERVICE_<NAME>_PORT/URL`；`setup`/`teardown` 注入 `PASEO_SOURCE_CHECKOUT_PATH`、`PASEO_ROOT_PATH`、`PASEO_WORKTREE_PATH`、`PASEO_BRANCH_NAME`、`LYREL_BRANCH_NAME`。

### 3. Windows 与跨平台命令执行（`shell: false` + `PATHEXT` / `PATH` 解析）
- [x] **共享可执行程序解析器 `resolve_command_program`（`project_config.rs`）**：保持 `shell: false`（不经过 `cmd /c <raw>` 避免 shell 注入），同时在 Windows 上：
  - 对相对/绝对路径先按 `cwd`（`worktree_path`）基准解析（解决 `CreateProcessW` 忽略 `current_dir` 导致 `./scripts/setup` 找不到的缺陷）；
  - 当命令无后缀（如 `npm`、`pnpm`、`bun`、`./node_modules/.bin/vite`）时，依据 `PATHEXT` 优先匹配 `.exe` / `.com` / `.cmd` / `.bat`（跳过无后缀 POSIX shell shim，避免 Windows `os error 193`）；
  - 对裸命令名按 `PATH` 目录顺序搜索可执行后缀。
- [x] **`project_config.rs` 与 `workspace_scripts.rs` 全路径统一接线**：`run_single_hook_command`（`setup`/`teardown`）、`start_script` 与 `run_port_script` 均通过 `resolve_command_program` 解析程序路径。
- [x] **Windows 进程树终止**：停止或超时清理时在 `terminate_child_gracefully` 后触发 `ledger.terminate_helper_job`，确保 `.cmd` 包装器拉起的子进程（如 `node.exe`）一并退出并释放端口与目录句柄。

### 4. UI 实时日志读取、流式更新与按钮状态联动
- [x] **接入 `HostApi.getWorkspaceScriptOutput` 与 `onScriptOutputUpdate`（`src/automation/scripts/store.ts`）**：
  - `ScriptsHostClient` 与 `createScriptsHostClient` 补齐 `getWorkspaceScriptOutput` 和 `onScriptOutputUpdate`；
  - 新增 `loadWorkspaceScriptOutput`（带请求序号防乱序覆盖）与 `applyScriptOutputUpdate`；
  - `subscribeWorkspaceScripts` 同时订阅状态与输出更新，并在脚本状态变更时刷新对应输出快照。
- [x] **`WorkspaceScriptsPanel.tsx` 实时日志拉取**：
  - 展开日志抽屉时立即调用 `loadWorkspaceScriptOutput` 拉取 Daemon 环形缓冲区真实日志；
  - 当展开的脚本处于运行/启动/停止中时按 1s 周期增量轮询拉取，退出/停止时再刷新一次确保末尾日志不丢失，卸载或折叠时清理定时器；
  - 抽屉内提供手动刷新按钮与复制按钮，去除过时的“Daemon log snapshot RPC 尚未暴露”提示。
- [x] **`WorkspaceScriptsButton.tsx` 完善**：
  - 仅在 `type === "service"` 且处于运行态（`running`）且 `port > 0` 时展示本机服务访问/复制行，使用 `http://localhost:<port>` 与远程直连 Host 解析；
  - 支持展示 `scriptActionError` 与 `tunnelActionError` 行内错误提示及一键跳转完整面板（`onOpenPanel`）；
  - 暴露可选 `client?: ScriptsHostClient` 以便在无头组件测试中覆盖全部交互。

### 5. 边界状态、错误恢复与清理
- [x] **不可信仓库拦截（Untrusted repo gate）**：`git config worktree.untrusted = true` 时，不仅跳过 `worktree.setup` 与 `worktree.teardown`，`WorkspaceScriptManager::start_script` 也显式拦截并返回稳定错误码 `untrusted_worktree`。
- [x] **端口冲突与清理**：显式端口冲突、`portScript` 异常输出/超时、`range` 耗尽均返回 `port_allocation_failed`；启动或 hook 失败立即释放预留端口；停服/退出释放端口与账本。
- [x] **配置并发冲突（`expectedRevision`）**：`stale_project_config` 提示重载并锁定保存按钮，重载后恢复编辑能力。
- [x] **空命令与失败退出码**：空命令与无效脚本条目发出可读警告并拒绝启动；非 0 退出码记录 `status = failed`、`exitCode` 与诊断信息并在按钮与面板展示。

---

## 二、已补齐的 i18n Key（`locales/en.yml` 与 `locales/zh-CN.yml`）

已在 `locales/en.yml` 与 `locales/zh-CN.yml` 补齐并接线以下双语 Key：
1. `settings.project.worktree.teardownTimeoutMs`: `"Teardown timeout (ms)"` / `"清理超时（毫秒）"`
2. `settings.project.worktree.teardownTimeoutAccessibility`: `"Worktree teardown timeout in milliseconds"` / `"Worktree 清理命令超时时间（毫秒）"`
3. `settings.project.worktree.teardownTimeoutInvalid`: `"Enter a positive integer up to 2147483647"` / `"请输入 1 到 2147483647 之间的正整数"`
4. `settings.project.worktree.servicePortsRange`: `"Service ports range"` / `"服务端口范围"`
5. `settings.project.worktree.servicePortsRangeAccessibility`: `"Service ports range"` / `"服务端口分配范围"`
6. `settings.project.worktree.servicePortsRangeFormatInvalid`: `"Enter an inclusive TCP port range like 4000-4999"` / `"请输入闭区间 TCP 端口范围，例如 4000-4999"`
7. `settings.project.worktree.servicePortsRangeBoundsInvalid`: `"Enter an inclusive TCP port range from 1-65535"` / `"请输入 1-65535 范围内的有效 TCP 端口区间"`
8. `settings.project.worktree.servicePortsScript`: `"Port allocation script"` / `"端口分配脚本"`
9. `settings.project.worktree.servicePortsScriptAccessibility`: `"Service port allocation script"` / `"服务端口分配脚本"`
10. `settings.project.scripts.duplicateName`: `"Script '%{name}' already exists"` / `"脚本“%{name}”已存在"`
11. `settings.project.scripts.portOptional`: `"Port (optional)"` / `"端口（可选）"`
12. `settings.project.scripts.portAccessibility`: `"Script port"` / `"脚本端口"`
13. `settings.project.scripts.portInvalid`: `"Port must be an integer between 1 and 65535"` / `"端口必须是 1 到 65535 之间的整数"`
14. `scripts.output.liveNote`: `"Live output from Daemon ring buffer (128 KiB bounded)."` / `"来自守护进程环形缓冲区的实时输出（上限 128 KiB）。"`
