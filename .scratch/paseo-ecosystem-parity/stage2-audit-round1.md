# Stage 2 独立桌面 E2E 审计报告（Round 1）

- **审计时间**：2027-01-01T10:35Z – 10:48Z（UTC+8 18:35 – 18:48）
- **审计模式**：独立冷启动实窗审计（`cua-driver` + `nsh run --target windows` + `sidecar/windows/lyrel-daemon.exe` + `sidecar/windows/lyrel.exe`）
- **参考基准**：`ORIGINAL_REQUEST.md`、`plan.md`、`slice-*.md`、`c:\Users\dlivx\Documents\nsh\lyrel\paseo` 源码与本机 `paseo --help`
- **总体结论**：**NO-GO（3 PASS / 2 FAIL）** — 发现 **2 个阻断级缺陷**（切片 B Worktree 下 Workflows `path_forbidden` 阻断；切片 D 外部 `/mcp` 暴露 13 个非 Paseo 遗留工具且 `schedules_list/inspect/logs` 绕过 `automation.manage` 权限校验）及若干次要观察项，需打回对应切片修复后复测。

---

## 一、5 项 E2E 联调剧本结果总览

| 剧本 | 对应切片 | 结论 | 关键证据与截图 |
| --- | --- | --- | --- |
| **Playbook 1：Workspace Scripts** | 切片 A | **PASS** | `02-project-settings.png`、`03-workspace-scripts-running.png` |
| **Playbook 2：Schedules & Workflows** | 切片 B | **FAIL** | `04-schedule-logs.png`、`05-workflows-path-forbidden-bug.png`、`10-workflows-definitions.png`、`11-workflows-run-gate.png` |
| **Playbook 3：In-app Browser** | 切片 C | **PASS** | `06-browser-index.png`、`07-browser-error-state.png`、`08-browser-screenshot-attached.png`、`09-browser-annotate-attached.png` |
| **Playbook 4：`lyrel-cli` & External MCP** | 切片 D | **FAIL** | `12-mcp-server-settings.png` + `/mcp` HTTP JSON-RPC 实测 |
| **Playbook 5：Hosts, Devices & Forge** | 切片 E | **PASS** | `13-multi-host-list.png`、`14-host2-disconnected.png`、`15-devices-governance.png`、`16-forge-pr-empty.png` |

---

## 二、逐剧本实测细节与失败复现

### Playbook 1：Workspace Scripts（PASS）
- **实测路径**：
  1. 在隔离 git 仓库 `$sandbox\workspace-repo` 添加项目 `prj_c253685ca978a876`，打开项目设置配置 `worktree.setup`、`worktree.teardown`、`teardownTimeoutMs: 15000`、`servicePorts.range: 18200-18210`，并新增 `setup`（4 行流式输出脚本）与 `run`（`type: "service"`, `port: 18123` HTTP 服务）。
  2. 验证 `$sandbox\workspace-repo\lyrel.json` 正确将 `setup` 序列化为对象 `{ "command": "..." }`、`run` 序列化为 `{ "command": "...", "port": 18123, "type": "service" }`。
  3. 创建 Worktree 工作区 `ws_fab0bef1f5ae4041a41a24deaf8cc8bd`（分支 `e2e-scripts`），验证 `worktree.setup` 自动执行并在工作树写入 `setup-ran.txt`（内容 `setup-ok`）。
  4. 在「脚本与服务」面板运行 `setup`，确认状态流转 `已停止 -> 启动中... -> 已退出 (退出码 0)`，日志抽屉实时显示 Daemon ring buffer 输出 `stream-line-1` ~ `stream-line-4`。
  5. 运行 `run`，确认状态流转 `已停止 -> 启动中... -> 运行中 (健康, 端口 18123, PID 29376)`，实测 `http://127.0.0.1:18123/` 返回 HTTP 200 `svc-ok:18123`，日志实时输出 `SVC_READY:18123` 与 `SVC_TICK:...`；Header 脚本菜单显示 `localhost:18123` 并支持一键打开内置浏览器标签页。
  6. 点击「停止」，`run` 状态回到 `已停止`，确认子进程 `PID 29376` 彻底退出且端口 `18123` 释放；清理 untracked 文件后执行 `lyrel workspace archive` 验证 `worktree_dirty` 保护与干净归档（`directoryRemoved: true, directoryLeftBehind: false`）。
- **次要观察（非阻断）**：中文界面下 `Teardown timeout (ms)`、`Service ports range`、`Port allocation script` 与 `Live output from Daemon ring buffer (128 KiB bounded).` 仍为英文回退文案（`slice-a-scripts.md` 已注明待合流阶段统一补入 `locales/*.yml`）。

### Playbook 2：Schedules & Workflows（FAIL — 阻断缺陷）
- **Schedules（通过）**：
  - UI 创建计划任务 `e2e-audit-schedule`（`0 9 * * 1-5` UTC，`provider: mock`），手动「立即执行」后验证 `runCount: 1` 及运行日志弹窗（`run_9efd4933a6ab4616a0313173d1ec33c2`, `succeeded`）。
  - 强杀并重启沙盒主 Daemon（`$sandbox\lyrel-home`）后，验证 `$LYREL_HOME/schedules/dbbd2759.json` 持久化保留且客户端重连后 UI 同步正常；删除后文件彻底清除。
- **Workflows（FAIL — 缺陷 B-1）**：
  - **FAIL B-1（Worktree 工作区打开 Workflows 面板必现 `projectRoot path is forbidden`）**：
    - **复现步骤**：在任意由 Lyrel 管理的 git worktree 工作区（`cwd` 位于 `$LYREL_HOME/worktrees/<projectId>/<wtId>`，如 `ws_fab0bef1f5ae4041a41a24deaf8cc8bd`）中打开「命令中心 -> 工作流」。
    - **实际结果**：面板立即报错且无法加载定义列表（包括守护进程内保存的 `pr-pipeline`）：
      ```
      RPC_ERROR: {"code":"RPC_ERROR","message":"projectRoot path is forbidden","serverId":"srv_a38563fdbd834e3c8dee88188534a01f","requestId":"req_42","daemonCode":"path_forbidden","retryable":false}
      ```
    - **根因定位**：
      1. `src/components/WorkspaceScreen.tsx:4812` (`WorkspaceWorkflowsHost`) 将 `projectRoot: ws?.cwd ?? null` 传给 `WorkflowsPanel`（而非工作区对应的项目根目录 `ws?.repoRoot`）。
      2. `crates/lyrel-daemon/src/workflows_runtime.rs:2192,2686` 及 `triggers.rs:582` 调用 `is_forbidden_trigger_project_root`，该函数底层走 `DaemonStateGuard` 拦截一切 `$LYREL_HOME` 下路径——把合法位于 `$LYREL_HOME/worktrees/...` 的 worktree 目录也一并封杀。
    - **截图证据**：`.scratch/paseo-ecosystem-parity/screenshots/05-workflows-path-forbidden-bug.png`。
  - **非 Worktree（`项目目录`）工作区补充验证**：在 `ws_bb34bf4fd21a44c28e6fd5561f47564f` 中，无 BOM UTF-8 的 `.lyrel/triggers/e2e-audit.yml` 正常加载、手动触发经 `run_step -> approve_gate` 人工审批门完成（`succeeded`）、错误 YAML `broken.yml` 正确展示 `[UNKNOWN_INITIAL_STATE]` 与 `[UNKNOWN_TRANSITION_TARGET]` 诊断并禁用触发按钮、删除操作同步清理磁盘文件。（另注：带 UTF-8 BOM 的 YAML 文件会触发 `serde_yaml_ng` 报 `deserializing from YAML containing more than one document is not supported`，Windows 用户编辑触发器时建议在解析前剥离 UTF-8 BOM。）

### Playbook 3：In-app Browser（PASS）
- **实测路径**：
  1. 启动本地静态服务 `http://127.0.0.1:18080`（`/index.html`、`page2.html`）。
  2. 地址栏输入 `http://127.0.0.1:18080/index.html` 正常渲染 `Lyrel Browser Test Page`，再导航至 `/page2.html`，验证「后退」「前进」「刷新」按钮状态与地址栏 URL 严格同步。
  3. 导航至不可达本地端口 `http://127.0.0.1:18099`，验证诚实报错横幅 `浏览器错误：ERR_FAILED: http://127.0.0.1:18099/` 并结束加载态。
  4. 返回 `/index.html`，点击「截取截图」成功捕获 WebView2 页面截图并自动切换附着到 `新建智能体` Composer 附件栏（`screenshot-1798800114785.png`）；点击「标注元素」通过页面 JS 提取真实标题 `Lyrel E2E Index` 并向 Composer 注入 `<browser-element url="http://127.0.0.1:18080/index.html">...</browser-element>`。
- **次要观察（非阻断）**：
  - WebView2 首次冷启动创建 profile 时，从「脚本」菜单点击服务链接打开的首个标签页在 `CoreWebView2` 就绪前呈现空白，直到下一次导航完成才开始渲染。
  - `cua-driver` 未启用 `--foreground` 时，后台鼠标点击无法穿透进入 WebView2 子 HWND 内核元素，因此页内 `#btn`/`#next-link` DOM 点击未通过真实鼠标物理触发（地址栏导航、历史栈及 `evaluate` 读取页面标题已实窗验证）。

### Playbook 4：`lyrel-cli` 与外部 MCP Server（FAIL — 阻断缺陷）
- **`lyrel-cli`（通过）**：
  - 对比 `paseo --help` / `paseo <subcmd> --help`，`sidecar/windows/lyrel.exe` 在 `--home` 下实测 `--version`、`status`、`ls`、`workspace list`、`agent list`、`schedule list`、`host ls`、`provider ls`，以及 `-o table/json/yaml`、`--json`、`-q`、`--no-headers`、退出码（`0` 成功、`1` `--host 127.0.0.1:19999` 离线连接失败、`2` `--format yaml --json` / 多 `--host` 冲突、`4` `DAEMON_NOT_RUNNING` / `agent_not_found`）均与 Paseo 一致。
- **外部 MCP Server `/mcp`（FAIL — 缺陷 D-1 / D-2 / D-3）**：
  - **FAIL D-1（暴露 13 个非 Paseo 遗留/内部工具，且未按 Paseo `tool-metadata.ts` 对齐 40 工具契约）**：
    - `paseo/packages/server/src/server/agent/tools/tool-metadata.ts` 中外部 MCP (`scope: "both"`) 严格暴露 **40 个**标准工具。
    - 实测全权限令牌 `e2e-full` 调用 `tools/list` 返回 **53 个**工具，额外多出 13 个非 Paseo 遗留/内部工具：`orchestration_spawn_agent`、`orchestration_send_message`、`schedules_list`、`schedules_inspect`、`schedules_logs`、`schedules_create`、`schedules_update`、`schedules_pause`、`schedules_resume`、`schedules_delete`、`schedules_run_once`、`change_requests_get`、`change_requests_list`。
  - **FAIL D-2（权限绕过漏洞：`schedules_list` / `schedules_inspect` / `schedules_logs` 绕过 `automation.manage`）**：
    - **复现步骤**：在 UI 创建「只读」预设令牌 `e2e-readonly`（仅勾选 `daemon.read` + `workspace.read`，**无 `automation.manage`**）。
    - **实际结果**：`tools/list` 正确隐藏了 `list_schedules` / `inspect_schedule` / `schedule_logs`，**却仍向只读令牌暴露了 `schedules_list`、`schedules_inspect`、`schedules_logs`（以及 `change_requests_get` / `change_requests_list`）**；实测使用 `e2e-readonly` 调用 `tools/call {"name":"schedules_list","arguments":{}}` 返回 **HTTP 200 `isError: false`** 并直接读取计划任务列表！
  - **FAIL D-3（`create_schedule` Schema 与 Paseo 不一致）**：
    - `create_schedule` 的 `inputSchema` 要求扁平顶层参数 `prompt`、`cron`、`provider`，而非 Paseo 的嵌套 `{ cadence: { kind: "cron", ... }, target: { kind: "new_agent", ... } }` 结构，传入 Paseo 标准参数会报 `'cron' is required`。
  - **HTTP 协议与实调验证**：携带 `Origin` 头返回 `403`、未鉴权返回 `401`、`initialize` 返回 `protocolVersion: 2025-03-26`、`list_workspaces` / `list_hosts` / `list_providers` / `create_schedule`（扁平参数）/ `inspect_schedule` / `delete_schedule` / `create_agent`（`mock`）/ `get_agent_status` / `kill_agent` 均已真实执行通过。

### Playbook 5：Hosts、Devices 与 Forge（PASS）
- **实测路径**：
  1. 在设置 -> 主机中核对主沙盒主机 `ROUGE`（`ws://127.0.0.1:16789/ws`）及延迟探测按钮（`client-host-probe-btn`）。
  2. 启动 `host2` 守护进程（`$sandbox\host2-home`, `127.0.0.1:16790`），通过 UI「添加主机 -> 直接连接」成功接入，确认多主机列表、切换主机下拉框（`ROUGE` <-> `127.0.0.1:16790`）以及 `$sandbox\appdata-roaming\io.github.dlivxpr.lyrel\client_hosts.json` 持久化写入正常。
  3. 终止 `host2` 进程后，详情页立即展示断连错误横幅（`连接失败: socket error: IO error: 远程主机强迫关闭了一个现有的连接。 (os error 10054)`）与 `重新连接中` / `重试` 按钮，同时当前活动主机自动回切至 `ROUGE`；重新拉起 `host2` 并点击「重试」后成功重连恢复。
  4. 检查「设备」治理页（`security=protected`、9 项显式权限、回环绑定禁用直连提示、生成并吊销配对邀请 `inv_9824fd5bc8054cdaa344d8e1d143fed0`）及工作区 `PR / MR` 面板（无远程远端时诚实显示 `未检测到受支持的 Forge 远端。` 与 `当前分支暂无 Change request`）。

---

## 三、隔离与清理验证

- **沙盒进程与临时目录**：已终止全部 `nsh run`、`lyrel-daemon.exe`、`lyrel-terminal-worker.exe`、静态 HTTP `node.exe` 及脚本子进程；`16789`、`16790`、`18080`、`18123` 端口均已释放；`$env:TEMP\lyrel-eco-e2e-20270101-183503` 已彻底删除（`Test-Path` = `False`）。
- **基线零污染核验**：
  - `~/.paseo`：前后均为 `83` 项，最新修改时间仍为 `2027-01-01T14:20:26+08:00`；端口 `6767` / `6789` 全程无监听。
  - `%APPDATA%\io.github.dlivxpr.lyrel`：前后均为 `9` 项，最新修改时间仍为 `2027-01-01T16:27:03+08:00`。
  - `~/.lyrel`：注——测试 `lyrel.exe --host 127.0.0.1:19999 ls`（未传 `--home`）时 CLI 在 `~/.lyrel/client-keypair.json.hosts/` 生成了 1 个设备密钥文件；已在清理阶段精准移除该新增目录，确认 `~/.lyrel` 恢复为测试前的 `28` 项基线（最新修改时间 `16:28:54` 未变）。
