<a id="delegating-work-to-another-coding-agent"></a>
# 将工作委派给另一个编程智能体

窗格中的工作智能体是一个真实的智能体会话，用户可以观察、中断并接管它——这正是窗格优于 API 调用的地方。本操作指南按顺序介绍一次委派的完整流程：

1. [提供工作场所](#1-a-place-to-work)——独立的工作树和工作区
2. [交付任务](#2-handing-over-the-task)——使用交互模式，在提示词中约定交付要求
3. [确认已经启动](#3-prove-it-started)——已启动的工作智能体实际上没有运行的三种隐蔽情况
4. [等待并照看](#4-wait-and-babysit)——状态、`--changed`、回应提示
5. [通过 git 收集成果](#5-collect-through-git-not-the-screen)——屏幕用于诊断，不是交付物
6. [清理](#6-clean-up)

[并行分派](#running-several-workers)建立在相同的六个步骤之上，每个工作智能体都分别执行这些步骤。

<a id="1-a-place-to-work"></a>
## 1. 提供工作场所

写入文件的外部工作智能体使用独立 Git worktree 和分支，避免交叉改动与用户正在编辑的检出目录。

```bash
REPO=/path/to/repo
WT=/tmp/agent-wt/parser-tests
git -C "$REPO" worktree add "$WT" -b agent/parser-tests
read -r WS PANE < <(lyrel new --json "$WT" \
  | python3 -c 'import json,sys; d=json.load(sys.stdin); print(d["id"], "%%%d" % d["pane"])')
```

新建独立 Lyrel 工作区可保持用户原来的窗格布局。短时且需要观看的任务可以拆分自有窗格。只读任务可共享检出目录。用户要求共享写入同一检出目录时，先说明互相覆盖的风险并核对在途改动。

<a id="2-handing-over-the-task"></a>
## 2. 交付任务

使用智能体产品已确认的原生交互入口，便于用户观察、接管和追问。查阅[智能体概览](https://dlivxpr.github.io/lyrel/agents/overview/#which-agents)确认对应产品的投递方式。管道模式或 `-p` 可能不保留交互界面。投递失败时保留错误和任务内容。

在独立窗格里先启动交互入口，确认该入口就绪，再输入任务。投递多行前，用 `lyrel procs "$PANE" --json` 确认 `context.bracketed_paste` 为 `true`。将任务写入本次专用的文件后，用 `lyrel send "$PANE" --stdin --paste < "$TASK_FILE"` 发送。确认任务完整到达输入框后再提交。没有括号粘贴支持时，使用该产品已确认的投递方式。

每个任务提示词都应包含两项内容：

- **交付约定**。约定用 Git 工作树的差异交付。在用户授权提交时，指定当前分支和需要记录的验证，收集该分支的提交。参见[第 5 步](#5-collect-through-git-not-the-screen)。
- **边界**。传递任务范围、禁止推送、删除权限和验收要求。外部会话需要显式交接。

<a id="3-prove-it-started"></a>
## 3. 确认已经启动

刚刚启动的工作智能体可能因三种相互独立的原因而悄无声息地没有运行，以下检查可以分别发现它们：

| 故障 | 你看到的现象 | 检查方法 |
|---|---|---|
| 新 shell 吞掉 Enter | 启动命令仍完整停在提示符 | `lyrel capture "$PANE" --plain --tail 3` 核对后才补按 Enter |
| `lyrel agents` 状态陈旧 | 列表仍显示旧的 `working` 或 `done` | 对照窗格和本轮产出 |
| `lyrel procs` 无结果 | 进程树信息不足 | 核对 hook、窗格和本轮产出 |

首次向新窗格发送启动命令后，确认命令已经离开 shell 提示符，再等待智能体状态。

<a id="4-wait-and-babysit"></a>
## 4. 等待并照看

```bash
lyrel wait "$PANE" --until waiting,done --changed --timeout 1800
```

<a id="what-the-states-mean"></a>
### 各状态的含义

| 状态 | 窗格的情况 |
|---|---|
| `working` | 正在执行一轮任务 |
| `waiting` | **已停止，需要你介入**——例如权限提示或提问 |
| `done` | 已完成本轮任务 |
| `idle` | 智能体尚未开始一轮任务 |
| `free` | 进程树或提示符等证据表明窗格已回到空闲 shell |
| `no-agent` | 没有任何组件在此报告状态——可能是普通 shell，也可能是未安装钩子 |
| `exit` | 窗格已不存在；无论你是否指定此状态，它都会结束所有等待 |

默认值是 `--until waiting,done,exit`，因为这三个状态都表示“又轮到你了”。`idle` 是智能体对*自身*状态的描述——正在运行构建的窗格是 `no-agent`，绝不是 `idle`，因此 `--until idle` 绝不能用于询问“命令是否已经结束”；应使用 `free`。混用智能体状态与 `free` 是安全的：只有在未先匹配到任何具名智能体状态时，才会检查 `free`。

<a id="--changed-on-every-wait-that-follows-a-send"></a>
### 用 `--changed` 观察首次采样后的变化

`done` 和 `waiting` 是持续状态。`send` 后可用 `--changed` 减少误收上一轮状态，但基线是在 `wait` 首次轮询时取得的 `(status, activity)`。已经发生的转换可能被错过，同一状态内的活动也可能满足变化条件。超时后检查该窗格的当前状态、画面和本轮产出，再决定是否继续等待。首次检查已经启动且只派一轮任务的窗格时，可用普通 `wait` 读取现有状态。

<a id="the-babysit-loop"></a>
### 照看循环

看到 `waiting` 时先读提示。仅对授权范围内的请求回应。

```bash
lyrel capture "$PANE" --plain --tail 20
```

根据实际界面使用 `lyrel send "$PANE" --key KEY` 或发送已核对的文本。需要破坏性操作、扩大范围或提供凭据时，把窗格 ID 和当前请求交给用户接管。若需要中止自己启动的工作智能体，用 `lyrel send "$PANE" --key C-c`。

`wait` 返回 `0` 表示匹配，`124` 表示超时。遇到退出码 `1`，读取 JSON 的 `status`。`exit` 表示窗格先退出，`unknown` 表示等待空闲时缺少判定证据，原因见 `free_unknown`。

<a id="5-collect-through-git-not-the-screen"></a>
## 5. 通过 git 收集成果，而不是屏幕

记录派发时的基线提交 SHA，检查当前分支的提交、差异与未提交文件。

```bash
git -C "$WT" log --oneline "$BASE"..HEAD
git -C "$WT" diff "$BASE"...HEAD
git -C "$WT" status --short
```

审查实际差异及对应验证。若工作智能体完成却没有提交，检查工作树是否留下改动。可用画面排查失败原因。只有授权覆盖整合操作时才合并。只读任务按事先约定收结果。

<a id="6-clean-up"></a>
## 6. 清理

先确认清理获准，且临时窗格中没有用户仍需保留的进程。对本次创建的独立工作区用 `lyrel ws rm "$WS"`，拆分得到的工作窗格用 `lyrel pane close "$PANE"`。

用 `git worktree remove "$WT"` 移除干净的工作树。拒绝删除时先检查原因与未提交内容。按授权处理专用分支。删除前确认不会丢失尚未集成的改动。

<a id="running-several-workers"></a>
## 运行多个工作智能体

对每个 worker 执行同样的隔离和启动检查，分别记录窗格 ID、工作区、工作树和基线 SHA。用有界的 `lyrel wait --json --until waiting,done --timeout SECS` 轮流检查，避免一个窗格拖住全部收集。按实际结果处理。

- `done`：确认本轮产出，收集 Git 证据。
- `waiting`：读取提示，按授权答复或请用户接管。先核对提示已消失或本轮已有产出，再把该窗格放回检查队列。
- 超时（124）：检查当前状态及实际进展，稍后再看。持续无进展时诊断并报告用户。
- 失败（1）：读 JSON 的 `status` 和可选的 `free_unknown`，区分窗格退出和证据不足。

轮流检查时，worker 可能已经完成。读取保留的状态并核对本轮成果。刚回应提示后，短暂等待 `working --changed` 可能错过已经发生的转换。

不要构建这样的协作方式：工作智能体彼此通信，或将各自的分支相互合并。应保持星形拓扑——你分派互不重叠的任务，每个工作智能体交付到自己的分支，所有差异都依次经过你审查。两个工作智能体分支之间涉及多个部分的冲突，由你在合并时解决；这也正是任务一开始就不应重叠的原因。

<a id="when-a-worker-never-moves"></a>
## 工作智能体始终没有动静时

当 `wait` 超时且状态持续不变时，检查实际窗格内容和错误，再用 `lyrel doctor` 查看状态钩子。钩子可能尚未安装、尚未加载，或上报失败。需要安装时，指引用户打开「设置 → 集成」。

状态钩子通常通过 daemon socket 上报，控制终端只用于回退。`capture` 中是否出现 OSC 777 或 `tool-complete` 无法确认智能体的活性。结合 `lyrel agents` 的状态、末尾画面和本轮可核对的产出判断进展。

<a id="a-stuck-working-can-be-an-aborted-turn"></a>
### 卡在 `working` 可能是某轮任务意外中止

钩子报告的是每轮任务的边界，因此，如果某一轮因 API 错误、连接中断等原因终止，却没有报告边界，状态就会永远停留在 `working`，而你的 `wait` 会一直等待，无法察觉。实际情况要看屏幕：捕获末尾内容，检查输入框上方是否有错误行（`API Error: Connection closed mid-response` 及类似错误）。

恢复能力正是让工作智能体运行在交互模式中的原因：会话仍在提示符处存活，保留全部上下文以及所有未完成的编辑。告诉它继续工作——

```bash
lyrel send "$PANE" '你的上一轮因 API 错误而中断。请继续，并按要求完成任务。' --enter
```

——然后继续等待。

<a id="tail-enough-lines-to-see-the-spinner"></a>
### 保留足够多的末尾行，以便看到进度动画

用 `lyrel capture "$PANE" --plain --tail 20` 读取输入框上方的状态、进度或错误。TUI 即便正在工作，底部也可能一直显示输入框。启动阶段看到完整命令停在 shell 提示符，才是检查是否吞掉 Enter 的依据。