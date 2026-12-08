<a id="delegating-work-to-another-coding-agent"></a>
# 将工作委派给另一个编程智能体

## 概览

在 Lyrel 独立工作区或窗格中运行外部编程智能体，可以让用户随时观察、审阅、中断并接管真实 TUI 会话；同时通过 **Inbox 优先协作**、**双栈状态与 `OSC 7577` 恢复机制** 以及 **Git 工作树隔离**，保证多智能体并行开发安全、可追溯且不互相覆盖。

完整委派流程分为六个阶段：

1. [隔离工作场所](#1-a-place-to-work) — 独立 Git worktree 与工作区
2. [交付任务与权限边界](#2-handing-over-the-task) — 优先 Inbox / 确认交互入口与作用域
3. [确认启动与双栈恢复机制](#3-prove-it-started) — 核对进程、钩子与 `OSC 7577` 签名恢复
4. [等待与照看循环](#4-wait-and-babysit) — 任务代次、`--changed` 与人工接管边界
5. [基于 Git 与补丁审批收集成果](#5-collect-through-git-not-the-screen) — 以仓库差异为唯一交付依据
6. [清理与多 Worker 星形编排](#6-clean-up) — 回收临时工作区与工作树

---

<a id="1-a-place-to-work"></a>
## 1. 隔离工作场所

写入文件的外部工作智能体必须运行在独立的 Git worktree 与分支上，避免与用户当前检出目录或其他 worker 产生交叉修改：

```bash
REPO=/path/to/repo
WT=/tmp/agent-wt/parser-tests
git -C "$REPO" worktree add "$WT" -b agent/parser-tests

# 一次创建独立工作区与首窗格，同时拿到工作区 UUID 与 %PANE
read -r WS PANE < <(lyrel new --json "$WT" \
  | python3 -c 'import json,sys; d=json.load(sys.stdin); print(d["id"], "%%%d" % d["pane"])')

# 记录派发前的基线提交，便于第 5 步精确核对差异
BASE=$(git -C "$WT" rev-parse HEAD)
```

- 独立工作区不会破坏用户当前窗口的分屏布局；需要让用户实时观看时可加 `--open`。
- 只读调研任务可共享检出目录；若用户明确要求共享同一写目录，须先说明覆盖风险并核对未提交改动。

---

<a id="2-handing-over-the-task"></a>
## 2. 交付任务与权限边界

1. **优先使用结构化 Inbox**：若目标智能体已接入 `lyrel mcp` 或定期读取本 Block 收件箱，优先通过 `lyrel inbox deliver "$BLOCK_ID" ... --kind task` 下发任务，不向 PTY 强行注入按键。
2. **原生交互入口投递**：若目标智能体需要经原生 TUI 接收任务，先启动其交互入口（参考[智能体概览](https://dlivxpr.github.io/lyrel/agents/overview/#which-agents)），不要用会丢失交互界面的 `-p`/纯管道模式。
3. **检查括号粘贴与 PTY 授权**：
   - 发送多行任务前，用 `lyrel procs "$PANE" --json` 确认 `context.bracketed_paste` 为 `true`。
   - 将任务写入临时文件，使用 `lyrel send "$PANE" --stdin --paste < "$TASK_FILE"`（若连接受作用域限制，需提供用户签发的 `--pty-token` 或经控制端交互确认的 `--confirm-id`）。
   - 核对任务完整到达输入框后再单独执行 `lyrel send "$PANE" --enter` 提交。
4. **提示词中写明两项硬约束**：
   - **交付约定**：明确在当前分支通过 Git 提交或工作树差异交付，并记录实际运行的验证命令与结果。
   - **安全边界**：明确修改范围、禁止 `git push` 或破坏性清理，并约定遇到超出授权的决定时停下等待确认。

---

<a id="3-prove-it-started"></a>
## 3. 确认启动与双栈状态 / `OSC 7577` 恢复机制

刚派发后，以下三类静默故障须逐一排除：

| 故障现象 | 排查方式 | 处理建议 |
|---|---|---|
| 新 shell 初始化吞掉 Enter | `lyrel capture "$PANE" --plain --tail 3` | 仅当整条启动命令仍停在 shell 提示符时，再补一次 `lyrel send "$PANE" --enter` |
| `lyrel agents` 状态陈旧 | 对照 `capture --plain --tail 20` 与本轮产物 | 结合屏幕进度和文件变更核验，勿盲信旧状态 |
| 钩子缺失或过期导致不报状态 | `lyrel doctor --json` 查看 `hooks` 字段 | 提示用户在桌面端「设置 → 集成」安装或刷新钩子 |

### 底层机制：双栈状态上报与 `OSC 7577` 程序恢复

- **状态上报双栈**：受支持智能体的状态钩子优先通过 `lyrel-runtime` 本地端点直接上报（`agent.hook`），在无直连通道时退回到控制终端带内序列（如 `OSC 7501`）。因此不要通过 `capture` 文本里是否出现转义序列来判断智能体是否活跃，应以 `lyrel agents`、`lyrel wait` 与实际画面/产物为准。
- **双栈 `OSC 7577` 会话恢复协议**：
  - `lyrel-runtime` 为每个终端窗格注入独立的每窗格密钥（`LYREL_OSC7577_TOKEN`）。
  - 支持恢复的智能体（如 `pi` 等集成桥接）在持久化会话建立或切换时输出带内 `ESC ] 7577 ; <JSON> BEL`（`op: "set"`，包含 `cwd` 与安全 `argv`），在正常退出时输出 `op: "clear"`。
  - 每条载荷使用 `HMAC-SHA256`（域分离前缀 `lyrel-osc-7577-v1\0`）认证，并在运行时校验 MAC、进程归属与时间戳重放窗口，防止终端输出中的非受信文本伪造恢复命令。
  - 若目标进程以非 TUI / RPC 模式运行，桥接不会发出 `OSC 7577`，也不会覆盖正常交互会话的恢复记录。

---

<a id="4-wait-and-babysit"></a>
## 4. 等待与照看循环

```bash
lyrel wait "$PANE" --until waiting,done --changed --timeout 1800 --json
```

### 状态语义与任务代次

| 状态 | 含义 |
|---|---|
| `working` | 智能体正在执行当前轮次 |
| `waiting` | **已暂停等待输入**（权限确认、澄清问题等） |
| `done` | 已完成本轮任务 |
| `idle` | 智能体空闲（注意：普通 shell 跑命令时状态是 `no-agent`，等待普通命令完成须用 `free`） |
| `free` | 进程树与提示符证据表明窗格已回到空闲 shell |
| `no-agent` | 无智能体状态上报 |
| `exit` | 窗格已退出（无论是否列入 `--until` 都会结束等待） |

- `--changed` 结合任务代次与 `(status, activity)` 避免直接命中上一轮遗留的 `done`/`waiting`；若转换发生在首次采样之前，可用无 `--changed` 的 `wait` 或检查 `stale` 字段配合 `capture` 核对。
- 看到 `waiting` 时先执行 `lyrel capture "$PANE" --plain --tail 20` 读清界面提示：
  - 在既有授权范围内：按界面要求发送 `--key` 或核对后的回复。
  - 涉及扩大范围、破坏性操作、凭据或代码审批：把窗格 ID 与当前提示交给用户接管。
- **识别意外中止的 `working`**：若长时间无进展，抓取末尾 20 行检查输入框上方是否出现 API 断连或速率限制错误；此时交互会话上下文仍然完好，可在确认安全后发送继续指令恢复。

---

<a id="5-collect-through-git-not-the-screen"></a>
## 5. 基于 Git 与补丁审批收集成果

终端屏幕只用于诊断，交付验收以真实 Git 证据为准：

```bash
git -C "$WT" log --oneline "$BASE"..HEAD
git -C "$WT" diff "$BASE"...HEAD
git -C "$WT" status --short
```

- 核对提交记录、实际差异、未提交文件与测试结果；必要时通过桌面端内容感知 Diff 或补丁审批卡由用户审阅变更。
- 仅在用户授权整合时才将 worker 分支合并回目标分支。

---

<a id="6-clean-up"></a>
## 6. 清理与多 Worker 星形编排

确认成果已收齐且无用户需保留的进程后执行清理：

```bash
lyrel ws rm "$WS"              # 关闭本次创建的临时工作区及其窗格
git -C "$REPO" worktree remove "$WT"
```

若同时运行多个 worker：
- 始终采用**星形拓扑**：由协调者分配互不重叠的任务与独立分支，worker 之间不互相合并分支或直接互相注入 PTY。
- 协调者用有界超时的 `lyrel wait --json --until waiting,done --timeout 60` 轮询各 worker，或让各 worker 完成后统一向协调者 Block 发送 `lyrel inbox deliver` 汇报，再由协调者逐一按 Git 证据验收合并。
