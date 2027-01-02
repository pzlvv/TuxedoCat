---
owner: pzlvv
last_reviewed: 2026-11-29
---

# 用户故事分册：工具与技能

需求基线索引（附录 e2e 映射、未覆盖豁免段）见 [user-stories.md](../user-stories.md)。
本册收录 EP-7 工具与技能与 US-50 联网搜索（客户端工具）。

## EP-7 工具与技能

### US-27 斜杠命令与技能触发

作为用户，我希望用 `/技能名` 直接触发技能（含内置命令如 `/commit`、`/spin`），以便
把常用流程固化成一键操作。

验收标准：

1. 技能来自项目 `<cwd>/.agents/skills/` → 项目 `<cwd>/<configDir>/skills/` → 用户
   `~/.agents/skills/` → 用户 `~/<configDir>/skills/` → bundled，rank 越靠前越优先；
   同名只保留 rank 最小的一条，其余被忽略并给出 WARNING。
2. 内置命令不进 LLM 上下文，执行后 UI 收到 `commandDispatched` 做客户端动作
   （如 `/spin design` 打开设计器）。
3. 技能与内置命令同名时技能被忽略并给出 WARNING。
4. `user-invocable: false` 的技能不出现在斜杠菜单、`/name` 不匹配，但仍对模型可见；
   `disable-model-invocation: true` 的技能不进模型名单、模型调用被拒，但 `/name` 仍可触发。
5. 会话压缩后，本会话**调用过**的技能仍按当前文件内容对模型可见：正文在压缩时按磁盘重新
   渲染并受预算约束（单项 5,000 / 总量 25,000 token），技能的重复调用只重挂最近一次；
   技能文件已删除时压缩照常完成并在摘要里点名。

### US-28 工具执行与结果回填

作为用户，我希望助手执行工具（Bash/Read/Write/Edit/Grep/Glob/TodoWrite/子代理…）后
把结果带回下一轮推理，直到给出最终答复，以便一次指令完成多步任务。

验收标准：

1. 工具调用 → （按权限策略确认）→ 执行 → 结果作为 tool_result 回传 LLM → 循环直至
   最终文本，整轮以 `queryEnd` 结束。
2. 工具输出按卡片实时更新（流式输出、行数、耗时）。

### US-29 MCP 服务器开关

作为用户，我希望在功能菜单里逐个启用/禁用 MCP 服务器并看到连接状态，以便控制可用
的外部工具。

验收标准：

1. 菜单 MCP 分组每服务器一行开关；状态小字显示 连接中/N 个工具/连接失败。
2. 切换后宿主收到 `setMcpEnabled`，core 落盘并广播新状态。

### US-45 命令转入后台

作为用户，我希望把正在前台执行的 Bash / RemoteBash 命令转入后台继续运行，以便长命令不再挡住对话，
等它完成或我发新消息时再继续（`docs/features/background-bash.md` /
`docs/features/cross-workspace-remote-bash.md`）。

验收标准：

1. Bash / RemoteBash 卡片执行中在「复制命令」左侧显示「转后台」按钮，点击后宿主收到
   `backgroundBashTool`（会话 ID + 工具调用 ID）；卡片完成后按钮消失，重复点击无副作用。
2. 转换后结果照常作为 tool_result 回填（状态成功、带 `bg-auto-` 后台任务 ID），但本轮
   agent 循环暂停：不再发起下一次 LLM 请求，会话回到等待用户输入（终止按钮因仍有后台
   任务为黄）。
3. 队列有消息时立刻续跑：新用户消息、后台任务完成通知（或 reminder）到达即拉起新一轮，
   接续由队列消息触发；转后台结果本身不触发接续。

### US-67 命令脱离工具管理前须用户确认

作为用户，我希望模型想把命令进程跑成会话结束后仍存活的东西（如系统级服务）时先经我
确认，误用后台化写法会被拦截并被引导到正确通道（`docs/features/bash-detach.md`）。

验收标准：

1. `detach` 缺省时命令命中后台化构造（`nohup`、控制操作符 `&`、`setsid` / `disown` /
   `start /b` / `Start-Process`）直接失败，文案点名构造并给出「前台 /
   `run_in_background` / `detach: true`」三条出路；`&&`、引号内 `&`、`&>` 不误拦。
2. `detach: true` 且命中构造按危险操作走权限分级：manual / risk 弹 ⚠️ 确认框
   （场景 + 代价，选项「允许执行 / 拒绝」），auto 静默放行；豁免命令不进后台任务
   事实、abort 不杀、无完成通知。
3. `detach: true` 但无构造时字段惰性；未自我脱离的命令超时仍走既有自动转后台。

### US-76 后台等待不靠 sleep 轮询

作为用户，我希望模型等后台任务时不要用 `sleep` 轮询，而是结束本轮等完成通知接续，
这样结果一出来就继续，不会白等一段计时器（`docs/features/background-bash.md`）。

验收标准：

1. `restricted` 缺省为真时，命令按 `;` / `&&` / `||` / `|` / 换行切分后 `sleep` 段的总
   时长超出 8 秒、或时长解析不出来，使 Bash 调用直接失败、不执行；失败文案说明不要用
   sleep poll，应改条件 poll 或结束本轮等完成通知。前台 / `run_in_background` / `detach`
   三种形态一致，且不弹权限确认框。
2. 总时长不超过 8 秒（含恰好 8 秒）的 `sleep` 闸门放行，走既有权限路径判定（`sleep`
   不在只读白名单：`manual` 询问、`risk` / `auto` 放行）；引号内的 sleep 字样、`#` 注释段、
   heredoc 正文都不算命令，照常执行；显式 `restricted: false` 时 `sleep` 同样回到既有
   权限路径。

### US-77 工具 shell 自带 rg / fd 并优先使用

作为用户，我希望助手在工具 shell 里直接用随产品分发的 `rg` / `fd`，并按规则优先用它们
代替 `grep` / `find`，以便搜索行为不随目标机器装了什么而漂移。

验收标准：

1. `Bash` 工具 shell 的 PATH 前置内置 `rg` 与 `fd` 所在目录：模型执行 `command -v rg` /
   `command -v fd` 均命中产物目录内的那一份；用户自己装的同名命令在工具 shell 里被遮蔽。
2. 远端工作区经 SSH 引导后同样具备两份工具（落在 `~/.local/share/<core.deployPrefix>/`
   的共享位），远端工具 shell 里 `rg` / `fd` 可用。
3. 系统提示词写明优先 `rg` 代替 `grep`、`fd` 代替 `find`；单个搜索优先用 `Grep` / `Glob`
   工具（找内容不写 `rg`、找文件不写 `fd`），结果要喂给另一条命令或需要工具不暴露的
   旗标时才用 Bash 的 `rg` / `fd`。
4. 内置工具缺失时命令由 shell 自身报 `command not found`，普通命令照常执行。

### US-78 读文件优先用 Read 工具

作为用户，我希望模型看文件内容时用 `Read` 而不是 `cat` / `sed`（含 `cd` + `sed`），
这样读到的内容是结构化结果（行号、范围、xlsx / 图片分支），不是靠 `sed` 猜参数
（`docs/features/background-bash.md`）。

验收标准：

1. 去掉所有 `cd` 段后只剩 `sed`（读形态 `-n` 与写形态 `-i` 一视同仁）的命令照常执行，
   工具结果之后补发一条 Reminder 消息（模型可见、界面不展示），点名用 `Read` 读文件、
   `Edit` 改文件；提醒不混在工具结果文本里，命令失败时也不补发；`restricted` 的取值与
   这条判定无关。闸门同样不覆盖 `cat`：它是只读命令，还有 `cat > f <<EOF` 这类写形态。
2. 系统提示词的 Bash 段写明「用 `Read` 代替 `cat` / `sed` 看文件内容」并给出两条对照
   （`cat a.txt` → `Read` 的 `file_path`；`sed -n '1,40p' f` → `Read` 的
   `offset` / `limit`），同时保留例外：内容要流进另一条命令（管道 / 重定向）时照常用
   `cat` / `sed`。
3. 有上下游的文本加工照常执行且不补发提醒：`sed -n 1p f | head`、`rg x src | sed 's/a/b/'`、
   `git diff | sed -n '1,20p'`；`sed` 不在只读白名单，权限按既有口径判定
   （`manual` 询问、`risk` / `auto` 放行）。

### US-82 `RemoteBash` 跨工作区命令执行

作为用户，我希望模型能用 `RemoteBash` 把一条 shell 命令发到另一个已打开的工作区（本机或
SSH 远程）执行并拿回结果，以便跨工作区排查环境、跑构建或读取那一侧的文件，而不用在
当前工作区手工 `cd` / `ssh`。

验收标准：

1. `RemoteBash` 只在 Electron 宿主出现在工具清单与系统提示词中；入参为 `command` /
   `description` / `target`（必填）与 `cwd` / `detach`（可选），不存在 `restricted`
   （固定非 restricted，不受 Bash 的睡眠闸门约束）（specs/068 FR-001 / FR-006）。
2. `target` 是工作区代理身份：解析目标已打开工作区（排除当前工作区）并把命令交给该工作区
   的 Core 执行；本机与 SSH 工作区共用同一路径，目标未打开 / 歧义 / 未就绪 / 等于当前
   工作区时报错且不执行（specs/068 FR-002）。
3. 命令在目标工作区根目录（或显式 `cwd`）执行，输出与退出码按 Bash 口径返回；前台死线
   到达仍运行时自动转入后台（`bg-auto-*`），也可点击卡片「转后台」手动转换；`detach`
   沿用 Bash 的后台化构造闸门且无 `run_in_background`；前台与后台中止会经取消事件终止
   目标进程树（specs/068 FR-003 / FR-004，specs/069 FR-001 / FR-002 / FR-005 / FR-006）。
4. 只读命令免确认，其余按 `manual` / `risk` / `auto` 三档判定且文案含目标身份与命令；
   Explorer 角色不含该工具（specs/068 FR-005）。
5. 工具卡片展示目标工作区身份与 Bash 同形的输出呈现；前台运行中显示「转后台」按钮、完成后
   消失；失败显示错误原文；历史会话重开后一致（specs/068 FR-008，specs/069 FR-007）。
6. 转入后台后任务进入会话 `backgroundRunning` / `backgroundTasks` 事实（与 Bash 后台任务
   混排），完成时注入带目标身份与输出预览的完成通知，失败 / 目标不可达按失败通知收敛；
   周期 / 兜底提醒含任务与目标身份且不含 pid / kill 命令与部分输出；压缩清单包含该任务；
   前台空闲时 abort / 关闭会话经取消事件终止目标进程树（specs/069 FR-003 / FR-004 / FR-009）。

### US-83 电脑操控（Computer Use，Windows Core 集成 MCP 服务器）

作为用户，我希望在 Windows 上部署 / 准备 Core 后，`mcp.json` 自动出现默认未启用的
`computer-use` 服务器条目；启用后模型可读取指定窗口的 UI Automation 辅助功能树（含增量与
元素语义操作）、必要时截取该窗口，并通过窗口定向后台输入或系统级鼠标键盘输入完成操作，
应用访问与系统输入经由 MCP elicitation 由我授权，以便模型在看得见、问得清、随时可中断的
前提下帮我操作本机桌面应用（[docs/features/computer-use.md](../../features/computer-use.md)）。

验收标准：

1. Windows 上安装 / 升级 Core 或宿主准备本机 Core 后，配置目录的 `mcp.json` 增量出现
   `computer-use` 条目（默认未启用，保留既有条目与顺序，用户改写不覆盖）。
2. 在输入区 MCP 菜单开启该服务器后，下一轮请求的工具清单出现 `mcp__computer-use__*`，
   关闭后消失；系统提示词随启用状态带入服务器 `instructions`。
3. MCP 工具遵循询问模式（agent mode）：只读观察工具不弹确认框；其余工具在「总是」
   （manual）模式下展示完整入参并等我确认，在「关键」（risk）与「从不」（auto）模式下
   放行；我拒绝时服务器不被调用。
4. 首次访问应用与首次系统输入会分别弹授权询问（应用可选本次连接 / 始终允许 / 拒绝），
   截图结果在时间线显示 `[Image]` 且图片进入模型请求，历史重开后卡片一致。
5. 中止会话时在途调用被取消并释放按住的键与鼠标，卡片按取消收尾。
6. 真实 Windows UIA / 截屏 / 输入注入由假原生适配层单测与人工验证兜底（e2e 用桩 MCP
   服务器覆盖协议与界面链路）。

## 联网搜索（客户端工具）

### US-50 联网搜索与网页抓取（客户端工具）

作为用户，我希望 AI 回答时能联网搜索与抓取网页（DeepSeek Search / Fetch），且这一
能力对我配置的任何 API 协议（Completion / Anthropic / Responses）都可用，以便信息
不过时、也不被协议绑定。

验收标准：

1. 会话联网搜索开启时，模型可调用 `WebSearch`（按查询词搜索，返回逐条标题 / 链接 /
   摘要）与 `WebFetch`（抓取单个网页返回 Markdown 正文）两个工具；关闭时两个工具
   不出现在模型的工具清单里。
2. 设置页的联网搜索复选框不按默认模型的协议置灰：任何协议下都可勾选，保存后作为
   新对话默认值。
3. 两个工具调用在时间线渲染为工具卡片（搜索显示查询词、抓取显示 URL），成功 /
   失败状态与其它工具卡片一致。
4. 未配置 `api.deepseek.com` 服务商时，工具调用返回明确错误（指明需配置），会话不
   中断。

## 编辑时效

### US-74 读后失效的编辑被拒绝并提示重新读取

作为用户，我希望文件在我或外部进程改动之后，助手不会拿过期认知覆盖它，而是被拦下并重新
读取，以便改动基于磁盘上的当前内容（[docs/core/tool-read-guard.md](../../core/tool-read-guard.md)）。

验收标准：

1. 助手 Read 过某文件后，该文件在磁盘上被外部改写，随后 Edit / Write 返回工具错误、点名
   「文件在该次读取后被修改」并提示重新读取，磁盘内容不变。
2. 助手重新 Read 同一文件后，随后的 Edit / Write 正常执行。
3. 助手自己 Edit / Write 过的文件不算失效：同一会话里连续的多次 Edit 之间不需要插一次
   Read。
4. 本会话从未读过的已存在文件被 Edit 时返回错误并要求先 Read；Write 新建文件照常成功。
5. 只读了文件片段（`offset` / `limit`）也算读过：文件未变时窗口内编辑成功，变动落在窗口
   之外同样按第 1 条拒绝。
6. 被拒的 Edit 不弹权限确认框、卡片不出现 diff 预览（守卫在权限层前置拒绝，见
   [docs/core/tool-read-guard.md 第 3 节](../../core/tool-read-guard.md#3-拒绝时机与错误文案)）。
