<a id="lyrel-command-reference"></a>
# `lyrel` 命令参考

用 `lyrel <命令> --help` 核对当前二进制的语法、标志和默认值。本离线参考补充 JSON 字段、边界及组合用法。

- [全局标志](#global-flags)
- [环境变量](#environment)
- [退出码](#exit-codes)
- [顶层子命令](#top-level-verbs)
- [`ws` — 工作区](#ws--workspaces)
- [`tab` — 标签页](#tab--tabs)
- [`pane` — 窗格](#pane--panes)
- [`machine` — 远程机器](#machine--remotes)
- [`server` — 守护进程](#server--the-daemon)
- [尚未实现](#not-implemented-yet)

<a id="global-flags"></a>
## 全局标志

可放在命令行的任何位置，子命令之前或之后均可。

| 标志 | 作用 |
|---|---|
| `-m, --machine <MACHINE>` | 经本地 daemon 的已有远程连接路由受支持的请求。完整连接键或主机名均可。不会自行连接，且会忽略本机的 `LYREL_PANE` 和 `LYREL_WS`，目标须显式指定。 |
| `--json` | 结构化结果写入 stdout。`events` 输出 NDJSON。 |
| `-q, --quiet` | 成功时不输出任何内容。错误仍输出到 stderr。 |

<a id="environment"></a>
## 环境变量

这些变量在每个 lyrel 窗格内设置，并由你从窗格中启动的所有程序继承。

| 变量 | 含义 |
|---|---|
| `LYREL_PANE` | 此窗格的 ID，例如 `71` 或 `%71`（两种形式均可接受）。它是 `split`、`send`、`exec`、`capture`、`procs`、`wait`、`pane close` 的默认目标。 |
| `LYREL_WS` | 此窗格的工作区 ID。它是 `run --keep`、`tab new`、`tab ls`、`ws tree` 的默认值。 |
| `LYREL_CONFIG_DIR` | 用这个环境变量让 `lyrel` CLI 定位指定实例的服务器套接字。未设置时按便携模式和平台默认目录查找。`--config-dir` 属于 GUI 和 server 入口。开发实例通常使用 `.lyrel-dev`。 |

在 lyrel shell 之外，需要目标地址的子命令会失败并报告：
`not inside a lyrel shell — pass an explicit %pane/@tab/workspace`。

<a id="exit-codes"></a>
## 退出码

| 退出码 | 含义 |
|---|---|
| 0 | 成功 |
| 1 | 命令失败；原因以一行文本输出到 stderr，前缀为 `lyrel:` |
| 2 | 用法错误（clap）——未知子命令、缺少参数、类型错误 |
| 124 | `lyrel wait` 或 `lyrel exec` 放弃等待——遵循 `timeout(1)` 的惯例，以便区分“尚未完成”和“发生故障” |
| 141 | 仅限 Unix：读取方关闭了连接（`| head -1`），SIGPIPE 终止了进程，与终止 `cat` 的方式完全相同。这不算失败。Windows 没有可模拟的对应信号，同样情况下报告 0。 |
| *其他* | 仅来自 `lyrel run` 和 `lyrel exec`，它们会透传所运行命令的退出码 |

如果 `run` 或 `exec` 无法获知命令的退出码，会向 stderr 输出一条提示，以 1 退出，并在 JSON 中设置 `"exit_code_known": false`——据此可以区分真正的退出码 1 与替代值。

<a id="top-level-verbs"></a>
## 顶层子命令

<a id="lyrel-path"></a>
### `lyrel [PATH]`

不指定子命令即表示操作 GUI。若已有运行中的窗口，会请求它置于前台并在 `PATH` 处打开一个标签页；若没有已注册的窗口，则启动应用。不提供 `PATH` 时，只激活应用。不接受 `-m`——此命令控制的是*本机*的 GUI。JSON：`{"path","delivered","launched"}`。

如果此位置的单词不是路径，则会将其视为拼错的子命令并拒绝，而不是悄悄打开窗口。

<a id="lyrel-ls"></a>
### `lyrel ls`

等同于 `ws ls`。表格：`WORKSPACE NAME TABS PANES ATTACHED`。
JSON：`{"workspaces":[{"id","name","tabs","panes","attached"}]}`。

ATTACHED 表示持有工作区的主机——可能是 GUI 窗口，也可能是其他客户端——无人持有时为 `-`。这里只显示主机名；用于证明持有权的令牌绝不会离开拥有它的连接。

<a id="lyrel-run---keep---cwd-dir---ws-workspace----cmd"></a>
### `lyrel run [OPTIONS] -- CMD...`

在新 PTY 中直接运行 `--` 后的 argv。默认等待命令，流式输出到 stdout 并透传退出码。加 `--json` 时，终端输出走 stderr，stdout 只有一个结果对象。

- `--keep` 需要 `--ws` 或 `LYREL_WS`，将窗格放入工作区的标签页。`--focus` 可以请求附着的 GUI 聚焦该标签页，默认不抢焦点。
- `--wait=false` 立即返回 pane ID，命令继续运行。需要在 GUI 中找到该窗格时同时用 `--keep`。
- `--cwd` 设置工作目录。`--ws` 指定窗格的工作区上下文。中断 `run` 可能留下仍在运行的孤立窗格，用 `pane ls --all` 检查。

JSON 字段为 `pane`、`pane_id`（如 `"%6"`）、`kept`、`focus`、`waiting`。等待模式另有 `exit` 和 `exit_code_known`。`waiting: false` 表示仅创建了窗格。

<a id="lyrel-exec-pane---timeout-secs---raw----cmd"></a>
### `lyrel exec [%PANE] [--timeout SECS] [--raw] -- CMD...`

在现有窗格的 shell 中运行 `CMD`，并阻塞直到提示符重新出现：`--` 后的各个词会用空格连接，在提示符处作为一行输入，然后按 Enter，因此由该 shell 解释它们——请为 `&&`、`|` 和 `>` 加上引号，避免被你当前的 shell 解释。打印命令的输出，并以其退出码退出。目标窗格（默认为 `$LYREL_PANE`）会保留其工作目录、环境和历史记录，这正是它与 `run` 的区别：`run` 为一组 argv 创建新窗格，`exec` 则使用你已有的 shell。

shell 集成的 OSC 133 标记界定了命令范围：输出是窗格在命令开始（`C`）与结束（`D`，同时携带退出码）之间打印的内容。以下情况会拒绝执行，且不会输入任何内容：

- 窗格的 shell 尚未发送过提示符标记——没有集成，就永远不会有信号表明命令已结束；可运行 `lyrel doctor`，或改用 `send` + `wait --until free`
- 窗格当前不在提示符处——已有程序在其中运行（你自己的窗格总是如此：它正在运行 `lyrel exec`）
- 输入行包含控制字符（换行符、制表符、ESC），行编辑器会执行这些字符的动作，而不是将其作为文本输入——请用 `;` / `&&` 连接命令

| 标志 | 作用 |
|---|---|
| `--timeout SECS` | 在 SECS 秒后放弃等待，以 124 退出。命令仍继续运行；可用 `send %N --key C-c` 停止它。不设置超时则一直等待命令结束 |
| `--raw` | 按窗格接收到的原样输出，保留转义序列。默认会通过终端将其回放为文本，与 `capture --plain` 的读取方式相同——这也会擦除 zsh 在结束标记之前绘制的 PROMPT_SP |

如果 shell 始终未开始执行该行——例如未闭合的引号导致它等待续行提示符——就永远不会结束；超时消息会提示这可能是原因。如果 shell 直接拒绝该行（语法错误），则以 1 退出，设置 `"exit_code_known": false`，并将 shell 的报错作为输出。输出超过 8 MiB 时，会从开头丢弃超出部分，并向 stderr 输出提示。

JSON：`{"pane","command","exit","exit_code_known","timed_out","pane_exited","output","bytes","elapsed_ms"}`
——`output` 是打印形式的输出，`bytes` 是原始长度。

<a id="lyrel-new-path---open"></a>
### `lyrel new [PATH] [--open]`

创建工作区及其第一个标签页和 shell；如果给定 `PATH`，则以其为工作目录。打印工作区 ID。JSON：`{"id","pane","opened"}`。

如果本机正在运行 GUI，`--open` 还会为该工作区打开一个窗口——当你创建工作区是为了让别人查看时，请明确指定此选项。即使不指定，工作区仍会列在 GUI 的切换器中，只是在那里等待被打开。

<a id="lyrel-split-pane---v--h---ratio-r"></a>
### `lyrel split [%PANE] (--v|--h) [--ratio R]`

`pane split` 的别名。拆分 `%PANE`（默认为 `$LYREL_PANE`），并在相同工作目录中启动 shell。必须且只能指定一个方向——`--v`/`--vertical` 将新窗格放在下方，`--h`/`--horizontal` 将其放在右侧。`--ratio`（默认为 0.5）表示*原有*窗格保留的比例，会被限制到 0.05–0.95——`--ratio 70` 会静默变为 0.95，而不是报错。打印 `%NN`。JSON：`{"pane"}`。

<a id="lyrel-send-pane-text----stdin----from-file-path---paste---enter---key-key"></a>
### `lyrel send [%PANE] [TEXT | --stdin | --from-file PATH] [--paste] [--enter] [--key KEY]…`

`--enter` 在文本后按 Enter，也可单独使用。单个位置参数通常是发给当前窗格的文本。数字和 `%数字` 会优先按目标地址处理。用 `lyrel send %83 --enter` 按 Enter，用 `lyrel send %83 42 --enter` 发送数字文本。无效的数字地址（如 `%3x`）不会回退为向当前窗格发文本。
JSON：`{"pane","sent","source","bytes","paste","bracketed","bracketed_paste_mode","enter","keys"}`
——`source` 为 `argument`、`stdin`、`file` 或 `none`。

`--stdin` 或 `--from-file` 从相应来源读取字节，唯一的位置参数是窗格地址，JSON 的 `sent` 为 `null`。这能让获准传入的秘密避开 argv 和 shell 历史。先确认接收程序不会回显。用 `printf %s` 可避免附带换行提交。与 `--paste` 组合时遵循下述粘贴转换规则。

`--paste` 按 GUI 粘贴的方式发送文本。如果窗格已启用括号粘贴模式（模式 2004——处于提示符的 shell 和大多数 TUI 都会启用），文本会被包裹在 `ESC[200~ … ESC[201~` 中，CRLF 会转换为 LF，且每个 ESC 字节都会被移除，以防文本提前结束粘贴；这样，多行文本会作为一个整体落入窗格，而不是逐行执行。如果窗格未启用该模式，则不添加包裹标记，每个换行都作为 Enter 发送——这与向此类窗格粘贴时一贯的行为相同——同时会向 stderr 输出提示。`bracketed` 表示实际采用哪种发送方式；`bracketed_paste_mode` 表示窗格报告的模式状态（服务器过旧、无法报告时为 `null`）。在 `--paste` 之后使用 `--enter` 会提交粘贴的文本块。

`--key` 用于按键，而不是输入字符——例如权限提示所需的方向键、关闭 TUI 的 `escape`、停止构建的 `C-c`。可重复指定，按顺序发送，并可与 `TEXT` 组合使用（先发送文本）。

| 类别 | 按键 |
|---|---|
| 命名按键 | `enter` `escape` `tab` `backtab` `space` `backspace` `delete` `up` `down` `right` `left` `home` `end` `pageup` `pagedown` |
| 组合键 | `C-<char>`（Ctrl：`C-c`、`C-d`、`C-z`，以及 `C-@ C-[ C-\ C-] C-^ C-_ C-?`），`M-<char>`（Alt = 添加 ESC 前缀） |
| 别名 | `return` `cr` `esc` `del` `bs` `shift-tab` `pgup` `pgdn` `pgdown` |

不区分大小写，但有一个例外：Alt 是添加 ESC 前缀，因此字符会严格按原样发送，`M-X` 不等于 `M-x`（Ctrl 不受影响：`C-c` 和 `C-C` 是同一个字节）。未知名称会触发用法错误（退出码 2），且发生在写入任何内容之前，因此错误按键绝不会把半截序列发送到正在运行的窗格。每次按键都作为独立事件发送，与前一次写入间隔 200 ms，以防原始模式的 TUI 将序列当成粘贴；第一次写入没有延迟，因此中断会立即生效。

<a id="lyrel-capture-pane---plain---scrollback---tail-n"></a>
### `lyrel capture [%PANE] [--plain] [--scrollback] [--tail N]`

获取窗格的回放。有三个相互独立的选择：**读取多少内容**——默认读取最新的回滚分段，使用 `--scrollback` 则读取整个环形缓冲区（调整尺寸时会对环形缓冲区分段，因此对于从未调整过尺寸的窗格，两者相同）——**采用什么形式**，以及**保留多少行**。

默认范围的边界是窗格上一次*调整尺寸*的位置，而调整尺寸是窗口事件，不是窗格输出中的事件：调整尺寸会封存包含此前全部输出的分段；在 Unix 上，shell 会响应 SIGWINCH，在新分段中重绘提示符——因此刚调整尺寸后，最新分段可能只有这次重绘，没有其他内容，而命令输出仍位于前一个分段中。字节流中没有任何信息能区分重绘与真正的输出，因此 `capture` 无法替你判断。读取窗口尺寸可能变化过的窗格时——GUI 中的窗格都属于这种情况——请使用 `--scrollback`；如果只需要末尾内容，再用 `--tail N` 截取。

不使用 `--plain` 时，会得到存储的字节，完整保留 ANSI 转义序列，并按 UTF-8 解码（无效字节替换为 U+FFFD）。这是忠实保留的形式：它就是窗格实际输出的内容。

使用 `--plain` 时，这些字节会通过终端网格回放——使用与 GUI 渲染窗格相同的解析器和版本——返回由此产生的文本。它与自行剥除转义序列的区别在于：

- shell 按窗格宽度自动折行的一行会以**一行**返回，不会被人为添加的换行符拆开
- `\r` 会**覆盖**而不是换行，因此进度条呈现最终值，带语法高亮的 shell 也不会回显成 `eecho …echo`
- 光标定位（`ESC[5;80H`）会把文本放在**应用实际放置的位置**
- 宽字符在每对单元格中保留一个字符；组合标记保持原位
- 每个分段都按**自身的**宽度渲染，这也是尺寸信息随分段保存的原因；网格在输出上下留下的空行会被移除

只要是为了让人阅读输出，就应使用它。不过，它仍然只是屏幕：滚出顶部的内容已经消失，退出码也从未显示在屏幕上——如果你需要的是结果而不是画面，请重定向到文件。

`--tail N` 至少保留一行，在渲染后裁剪。它不改变向 daemon 请求的回放范围。

返回的是订阅时的快照。支持 replay-end 标记时，终端字节与窗格状态无需等待图像回放。确认完成前断开连接会报错。

JSON：`{"pane","text","bytes"}`。`bytes` 是本次回放携带的字节数，在渲染或裁剪之前计数。`bytes: 0` 表示本次未回放任何字节。按 `--plain` 渲染后画面为空但字节数大于零时，stderr 会提示该情况。

<a id="lyrel-procs-pane"></a>
### `lyrel procs [%PANE]`

显示窗格内的进程树，按深度缩进，前台进程带有 `*`——随后以第二张表列出这些进程正在监听的端口。两者均为空时打印 `nothing running in this pane`。

JSON：`{"procs":[{"pid","name","depth","foreground"}],"ports":[{"port","pid","name","addr"}],"context":{…}}`，
其中 `addr` 是套接字绑定的地址（`*`、`0.0.0.0`、`127.0.0.1`、`[::1]` 或某个特定接口）。`context` 是窗格报告的自身信息：`local_pty`、`remote`（其指向的主机）、`at_prompt`（来自 shell 集成的标记；首个标记到达之前不存在）、`remote_prompt_seen`，以及 `bracketed_paste`（窗格是否开启模式 2004——即 `send --paste` 读取的状态）。

空进程列表不足以判断命令是否结束，尤其是 SSH 窗格和命令本身就是根进程时。用 `wait --until free` 判断交互 shell 是否空闲，用 `run` 或 `exec` 获取本次命令结果。

<a id="lyrel-agents"></a>
### `lyrel agents`

列出所有正在运行已识别编程智能体的窗格。表格：`PANE AGENT STATUS MESSAGE`，状态为 `idle` / `working` / `waiting` / `done` 之一。
JSON：`{"agents":[...]}`；如果某个运行中的智能体缺少状态钩子或钩子已过期，还会附带 `"diagnostics"`——这正是智能体可能永远停留在某个状态的原因。每条诊断为：
`{"kind":"agent_status_hooks_unavailable","agent","hooks_state","action"}`。

<a id="lyrel-wait-pane---until-state---changed---timeout-secs---interval-ms"></a>
### `lyrel wait [%PANE] [--until STATE,…] [--changed] [--timeout SECS] [--interval MS]`

阻塞直到窗格进入指定状态之一。这是编排的基础操作：`lyrel wait %3 && lyrel capture %3 --plain`。

| 标志 | 默认值 | 作用 |
|---|---|---|
| `--until` | `waiting,done,exit` | 以逗号分隔；参见下方状态 |
| `--changed` | 关闭 | 要求当前状态或活动计数与首次轮询不同。等待 `free` 时须先观察到忙碌 |
| `--timeout` | 无 | N 秒后放弃等待，以 124 退出 |
| `--interval` | 500 | 轮询间隔，单位为 ms（50–3,600,000） |

| 状态 | 含义 |
|---|---|
| `idle` `working` `waiting` `done` | 智能体通过自身钩子报告的状态 |
| `no-agent` | 此处没有程序报告状态——可能是普通 shell，也可能未安装钩子 |
| `free` | 进程树或 shell 提示符等证据表明窗格已回到空闲 shell |
| `exit` | 窗格已消失。无论是否指定，都会结束所有等待 |

JSON：`{"pane","status","matched","stale","activity","message","session_id"}`。
`stale: true` 表示结果相对首次采样没有变化，可能属于上一轮。使用 `--changed` 仍可能错过首次采样前就已发生的转换。结合当前输出和本轮产出检查结果。

退出码 `0` 表示匹配，`124` 表示超时。退出码 `1` 时检查 `status`。`exit` 表示窗格先退出，`unknown` 表示仅等待空闲或退出时无法判断空闲，`free_unknown` 会说明原因。

以下细节决定循环能否正常工作：

- **`idle` 不表示“命令已完成”。** 它是*智能体*对自身状态的描述。运行构建的窗格没有智能体，会报告 `no-agent`。等待命令时请使用 `free`。
- **检查 `free` 每轮轮询需要额外发起一次请求**，因此只有明确指定时才检查，而且仅在你请求的智能体状态均未先匹配时才检查——组合使用 `waiting,done,free` 不会漏掉 `waiting`。
- **等待 `free` 时，`--changed` 要求先观察到忙碌。** 在首次采样前或两次采样间已完成的命令可能触发超时。需要命令退出码时，使用 `lyrel exec` 或 `lyrel run`。
- **空闲判断依赖进程树和 Shell 提示符标记。** 只能观测到 SSH 连接本地端时，使用远端提示符标记。没有可用证据时，结果可能为 `unknown`。

<a id="lyrel-events"></a>
### `lyrel events`

持续输出服务器事件，直到被中断，每行一个——包括窗格退出、智能体状态变化、工作区控制权被抢占、布局增量变化。`--json` 会将输出变为 NDJSON。它会一直阻塞；请设置超时运行，或放到后台。

<a id="lyrel-status"></a>
### `lyrel status`

等同于 `server status`：显示 PID、运行时长、窗格数、通信方言版本、构建信息、套接字路径。JSON 就是 `ServerStatus` 对象本身（`pid`、`uptime_secs`、`panes`、`control_version`、`protocol_version`、`build`、`socket`）。

<a id="lyrel-doctor"></a>
### `lyrel doctor`

检查安装情况：三个环境变量、服务器是否响应、其控制/协议版本是否与当前二进制匹配、PID/运行时长/窗格数、机器连接数量，以及各智能体状态钩子的情况。如果当前不在 lyrel shell 中，还会添加提示。
JSON：`{"context":{"config_dir","workspace","pane"},"server":{"reachable","dialect_ok","build","status","routes"},"hooks":{"installed","outdated","not_installed"}}`
——上下文字段是布尔值，而不是实际的配置值；每个 `hooks` 字段都是智能体 slug 的列表。

钩子行能解释为什么智能体一直不变：没有钩子就不会报告状态，因此 `lyrel agents` 会显示它停滞不变，`lyrel wait` 则只会不断超时。钩子安装在本地，因此使用 `-m` 时，该行显示 `unknown`，而不是对其无法查看的安装情况妄下结论。

<a id="ws--workspaces"></a>
## `ws` — 工作区

工作区是服务器持续维护的一棵命名树，由标签页和窗格组成。可按名称、完整 ID 或唯一 ID 前缀指定工作区（通常使用 `lyrel ls` 打印的 8 字符前缀）。名称或前缀存在歧义时会报错，并列出候选项。

| 命令 | 作用 | JSON |
|---|---|---|
| `ws ls` | 列出所有工作区 | `{"workspaces":[...]}` |
| `ws tree [WORKSPACE]` | 以树形显示一个工作区：标签页、拆分方向及比例、窗格及其工作目录 | 完整工作区对象：`{"id","name","last_active","tabs":[{"id","name","sidebar_group","root",...}]}`，其中 `root` 是嵌套的拆分树 |
| `ws new [NAME]` | 创建空工作区（没有标签页，也没有窗格） | `{"id","name"}` |
| `ws rename WORKSPACE NAME` | 命名或重命名 | `{"id","name"}` |
| `ws rm WORKSPACE` | 删除工作区并挂断其窗格 | `{"removed"}` |
| `ws attach WORKSPACE` | 成为其控制客户端 | `{"attached","took_over_from"}` |
| `ws detach WORKSPACE` | 释放控制权，不中断任何运行内容 | `{"detached"}` |

`ws rm` 会挂断工作区持有的窗格，因此仅删除临时工作区就足以完成清理；如果它报告某些窗格无法挂断，这些窗格会继续运行，并作为孤立窗格出现在 `pane ls --all` 中。另一种泄漏来自被中断的 `lyrel run`：该窗格会继续运行，却没有任何对象引用它。`pane ls --all` 可以找到这些窗格。

需要可直接使用的工作区时，优先使用 `lyrel new <path>`，而不是 `ws new`：`ws new` 只会留下一个需要你继续填充的空工作区，而 `lyrel new --json <path>` 会返回 `{"id","pane"}`——一次获得两个地址。

`ws tree --json` 中的 `root` 节点采用外部标签形式，因此叶节点为 `{"Leaf":{"pane":31}}`，拆分节点为 `{"Split":{"axis","ratio","a","b"}}`，其中 `a`/`b` 以相同方式嵌套。`d["tabs"][0]["root"]["pane"]` 无法使用。

<a id="tab--tabs"></a>
## `tab` — 标签页

`@N` 按树顺序为**整台机器**上的标签页编号，从 `@1` 开始连续递增。任何工作区或标签页的创建或删除都会改变编号，因此应在使用前立即解析。也可使用完整的标签页 UUID：`@<uuid>`。

| 命令 | 作用 | JSON |
|---|---|---|
| `tab ls [WORKSPACE]` | 列出工作区的标签页 | `{"workspace","tabs":[{"ordinal","id","name","label","agent","group","panes":[..]}]}` |
| `tab new [WORKSPACE] [--cwd DIR]` | 添加带有新 shell 的标签页 | `{"tab","pane"}` |
| `tab close @TAB` | 关闭标签页及其中所有窗格 | `{"closed"}` |
| `tab rename @TAB NAME` | 命名或重命名 | `{"tab","name"}` |
| `tab move @TAB INDEX` | 在所属工作区内调整位置 | `{"tab","to"}` |

GROUP 是 GUI 侧边栏用于归类标签页的分组标题，显示其最后一个路径段（JSON 中的 `group` 是完整值）。此处只读：使用默认的仓库分组方式时，GUI 会根据标签页的工作目录重新计算它，因此从外部写入的任何内容都会在下一次渲染时被覆盖。

NAME 列与 JSON 的 `label` 优先使用设置的名称，再使用运行中的智能体、工作目录最后一段或前台进程。JSON 的 `name` 保留实际名称，不包含替代值。

<a id="pane--panes"></a>
## `pane` — 窗格

| 命令 | 作用 | JSON |
|---|---|---|
| `pane ls [WORKSPACE]` | 列出窗格及其工作区、标签页、工作目录、存活标志 | `{"panes":[...]}` |
| `pane ls --all` | 列出服务器的完整窗格注册表，包括不被任何工作区持有的孤立窗格 | `{"panes":[...],"orphans":N}` |
| `pane split ...` | 与顶层 `split` 相同 | `{"pane"}` |
| `pane close [%PANE…]` | 关闭窗格；挂断其 shell | `{"closed":[...]}` |
| `pane close --orphans` | 关闭所有不被任何工作区持有的窗格 | `{"closed":[...]}` |

`--all` 用于显示泄漏的窗格。每个条目为
`{"pane","workspace","orphan","owner","title","cwd","live"}`：`owner` 是允许附加到该窗格的工作区 ID（如果没有工作区可以附加，则此字段不存在——例如尚未由 `--keep` 归入工作区的独立 `lyrel run` 窗格），`orphan: true` 表示没有工作区持有它。被中断的 `lyrel run` 会留下这种窗格。

`close` 一次接受多个 ID，即使某个失败也会继续尝试其余 ID，并以 1 退出，返回 `{"closed":[...],"failed":[...]}`，让你知道还剩哪些。`--orphans` 只关闭 `pane ls --all` 标记为孤立的窗格；没有需要处理的窗格时返回空列表，而不是报错。

**`--orphans` 是用户的清理工具，不是你可以自行使用的工具。** 它会关闭机器上的所有遗留窗格，而遗留窗格可能仍在运行某人的命令。请向用户指出这个选项，不要擅自运行。

`title` 是窗格当前的标题——通常是正在运行的命令，因此会显示为 `omp`、`nvim`、`cargo`——这使得 `pane ls --all --json` 成为快速查找“正在运行 X 的窗格”的方法，无需捕获任何内容。

<a id="machine--remotes"></a>
## `machine` — 远程机器

`machine ls` 列出本地机器以及服务器持有的所有连接：
`MACHINE KIND CONNECTED`。JSON：`{"machines":[{"key","kind","connected"}]}`。

`machine connect` / `machine disconnect` 尚未实现——连接由 GUI 的连接管理器管理。

<a id="server--the-daemon"></a>
## `server` — 守护进程

| 命令 | 作用 |
|---|---|
| `server status` | 等同于 `lyrel status` |
| `server logs` | 一次输出日志路径和末尾最多 40 行。默认日志级别为 `info`，`LYREL_LOG=off` 可禁用 |
| `server start` | 在本机启动服务器 |
| `server stop` | 停止服务器——**机器上的所有窗格都会终止** |
| `server restart [--hard]` | 本机支持 handoff 时默认尝试原位重启，可能保留 PTY。`--hard` 或本机不支持 handoff 时会停止再启动。`-m` 可重启已连接的远程 `lyrel-server`。 |

不要擅自运行 `start`、`stop` 或 `restart`。它们会改变或销毁用户 GUI 当前附加的服务器状态。

<a id="not-implemented-yet"></a>
## 尚未实现

以下命令可被解析，但随后会以 1 退出并说明原因：

- `ws stop`——控制方言尚无停止工作区的请求
- `machine connect` / `machine disconnect`——请使用 GUI