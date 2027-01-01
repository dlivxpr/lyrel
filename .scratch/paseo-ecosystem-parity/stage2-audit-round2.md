# Stage 2 独立桌面 E2E 复测审计报告（Round 2）

- **审计时间**：2027-01-01T10:58Z – 11:07Z（UTC+8 18:58 – 19:07）
- **审计模式**：独立冷启动全量复测（`cua-driver` + `nsh run --target windows` + 重建后的 `sidecar/windows/lyrel-daemon.exe`、`lyrel.exe`、`lyrel-terminal-worker.exe`）
- **沙盒目录**：`$env:TEMP\lyrel-eco-e2e-round2-20270101-185810`（主 Daemon `127.0.0.1:16789`，`host2` `127.0.0.1:16790`，静态服务 `127.0.0.1:18080`）
- **总体结论**：**GO — 5/5 Playbooks 全部 PASS，0 FAIL**

---

## 一、Round 2 复测总览

| 剧本 | 对应切片 | Round 1 | Round 2 | 关键验证点与证据 |
| --- | --- | --- | --- | --- |
| **Playbook 1：Workspace Scripts** | 切片 A | PASS | **PASS** | `zh-CN` 完整本地化（`清理超时（毫秒）`、`服务端口范围`、`端口分配脚本`、`来自守护进程环形缓冲区的实时输出（上限 128 KiB）。`）、`worktree.setup` 自动运行、服务 `PID 36548` 启停与 `workspace archive` 清理（`r2-01-project-settings-zh.png`） |
| **Playbook 2：Schedules & Workflows** | 切片 B | FAIL (B-1) | **PASS** | **B-1 已修复**：在托管 worktree 工作区（`$LYREL_HOME/worktrees/<project>/<wt>`）直接打开 Workflows 无 `path_forbidden` 报错；UTF-8 BOM（`239,187,191`）`.lyrel/triggers/bom-audit.yml` 与守护进程 `pr-pipeline` 并存加载、手动触发、`approve_gate` 审批、删除清理与 Schedules 创建/运行/删除均通过（`r2-03-worktree-workflows-bom.png`） |
| **Playbook 3：In-app Browser** | 切片 C | PASS | **PASS** | **冷启动 WebView2 首开队列修复已验证**：从未打开过内置浏览器时点击服务链接 `http://localhost:18123`，首屏直接渲染 `Service 18123 Ready`（无白屏）；`18080/index.html` ↔ `/page2.html`、后退、18099 错误态与截图回传 Composer 均通过（`r2-02-cold-webview2-service.png`） |
| **Playbook 4：`lyrel-cli` & External MCP** | 切片 D | FAIL (D-1/D-2/D-3) | **PASS** | **D-1/D-2/D-3 全部验证通过**：`tools/list` 精确暴露 Paseo 40 个 `scope: "both"` 工具（0 多余、0 缺失）；只读令牌仅暴露 14 个读工具且 9 个禁调工具全部拒绝为 `-32602`；`create_schedule`/`update_schedule` Schema 与实时执行 1:1 对齐 `paseo-tools.ts`；CLI 命令与退出码正常（`r2-04-mcp-settings.png`） |
| **Playbook 5：Hosts, Devices & Forge** | 切片 E | PASS | **PASS** | `ROUGE` 延迟探测、新增并连接 `host2`（`127.0.0.1:16790`）、`client_hosts.json` 持久化、终止 `host2` 后 `os error 10054` 错误展示与切回、`host2` 重启后点击「重试」重连成功、设备治理页与 Forge `PR / MR` 空/无远端状态均通过 |

---

## 二、Round 1 缺陷关闭核验细节

### 1. B-1 & UTF-8 BOM 修复验证（Playbook 2）
- 在 `$sandbox\workspace-repo\.lyrel\triggers\bom-audit.yml` 写入带 UTF-8 BOM（首字节 `239,187,191`）的工作流 YAML。
- 在托管 worktree 工作区 `ws_307a8a8ce892451ba9a967f149093da8`（位于 `$LYREL_HOME/worktrees/prj_747da9040a4af00d/wt_40b0da7ef2d1`）内通过命令中心打开「工作流」面板：
  - 零 `RPC_ERROR` / `path_forbidden` 错误；
  - `bom-audit-wf`（`.lyrel/triggers/`）与新建保存的 `pr-pipeline`（`守护进程`）同时正常显示；
  - 触发 `bom-audit-wf`（主题 `bom-1`）进入 `approve_gate` 待审批状态，点击 `Approve` 后流转为 `已完成`；删除操作同步移除磁盘 `.yml` 文件与守护进程定义。

### 2. D-1 / D-2 / D-3 验证与参考基线核对（Playbook 4）
- 对照 `paseo/packages/server/src/server/agent/tools/tool-metadata.ts` 与 `paseo-tools.ts`（第 3532–3600、3861–3930 行）：
  - **D-1（工具清单 40/40 精确对齐）**：全权限令牌 `r2-full` 调用 `/mcp` `tools/list` 返回 `FULL_COUNT=40`、`EXTRA_TOOLS=""`、`MISSING_TOOLS=""`，彻底消除 `schedules_*`、`change_requests_*`、`orchestration_*` 泄漏。
  - **D-2（严格权限投影与拒绝）**：只读令牌 `r2-readonly`（仅 `daemon.read` + `workspace.read`）`tools/list` 返回 `RO_COUNT=14`；实调 `list_schedules`、`inspect_schedule`、`schedule_logs`、`create_schedule` 及旧名 `schedules_list`、`schedules_inspect`、`schedules_logs`、`change_requests_get`、`orchestration_spawn_agent` 全部返回 JSON-RPC `-32602 Unknown tool`。
  - **D-3（`create_schedule` & `update_schedule` 1:1 对齐）**：扁平 Schema（`prompt`、`cron`、`timezone`、`name`、`provider`、`cwd`、`isolation`、`archiveOnFinish`、`maxRuns`、`expiresIn`、`clearExpires`、可空 `maxRuns`/`model`/`mode`/`name`）与 `paseo-tools.ts` 完全一致；实调 `create_schedule`（含 `timezone: "America/New_York"`, `isolation: "local"`, `archiveOnFinish: true`, `maxRuns: 3`, `expiresIn: "2d"`）→ `update_schedule`（`maxRuns: null`, `expiresIn: "5d"`）→ `delete_schedule` 全链路成功。

### 3. 切片 A / C 细节打磨验证（Playbook 1 & 3）
- **切片 A 中文文案**：项目设置内 `清理超时（毫秒）`、`服务端口范围`、`端口分配脚本`、脚本弹窗 `端口（可选）` 及脚本面板 `来自守护进程环形缓冲区的实时输出（上限 128 KiB）。` 均已本地化。
- **切片 C 冷启动 WebView2**：首次打开 `http://localhost:18123` 服务链接标签页无需二次导航即完整渲染 `Service 18123 Ready`。

---

## 三、隔离与清理验证

- 所有临时后台任务与子进程（`nsh run`、主/备 `lyrel-daemon.exe`、`lyrel-terminal-worker.exe`、静态 HTTP `node.exe`、脚本子进程）均已终止，`16789`、`16790`、`18080`、`18123`、`6767`、`6789` 端口均无监听。
- 沙盒目录 `$env:TEMP\lyrel-eco-e2e-round2-20270101-185810` 已删除（`SANDBOX_EXISTS=False`）。
- 零污染核验前后完全一致：
  - `~/.paseo`：`83` 项（最新时间 `2027-01-01T14:20:26+08:00`）；
  - `~/.lyrel`：`28` 项（最新时间 `2027-01-01T16:28:54+08:00`，Round 2 全部 `lyrel.exe` 调用均显式传入 `--home`）；
  - `%APPDATA%\io.github.dlivxpr.lyrel`：`9` 项（最新时间 `2027-01-01T16:27:03+08:00`）。
