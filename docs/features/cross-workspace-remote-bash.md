---
owner: pzlvv
last_reviewed: 2026-12-19
---

# 规格：跨工作区命令执行（`RemoteBash` 工具）

本规格界定 Electron 多工作区宿主上的内置工具 `RemoteBash`：以工作区代理身份寻址另一个
已打开的本地或 SSH 工作区，把 shell 命令交给目标工作区的 Core 执行，执行完成后把结果返回
发起方会话。前台执行在前台死线到达、通知驱动或用户点击卡片「转后台」时转入后台，任务接入
会话的统一后台任务事实、完成通知、周期 / 兜底提醒、压缩清单与中止链；后台运行期间不提供
部分输出预览。工具只在 Electron 宿主注入与生效，固定不受 Bash 的 `restricted` 闸门约束。
同一能力位体系同时把既有 `Transfer` 工具收紧为只在 Electron 宿主注入与生效。
VS Code、TUI、PyCharm 宿主不提供 `RemoteBash` 与 `Transfer`。

交叉引用：工作区身份与 `Agent.target` 口径见
[docs/features/cross-workspace-agent.md](cross-workspace-agent.md)；
`Transfer` 的跨工作区边界见 [docs/features/cross-workspace-transfer.md](cross-workspace-transfer.md)；
Bash 的 `restricted` 闸门与 detach 闸门见 [docs/features/background-bash.md](background-bash.md) 与
[docs/features/bash-detach.md](bash-detach.md)；后台任务的注册 / 完成通知 / 提醒 / 中止语义
与 Bash 共用一套，差异见本规格；事件与载荷见
[docs/architecture/events.md 第 2 节](../architecture/events.md#2-事件词汇表)；
连接模型与工作区引用见 [docs/core/client-connection.md](../core/client-connection.md)。

## 用户场景与验收标准

- 场景 1：Electron 宿主调用 `RemoteBash`
  - **AC-1**（FR-001）：GIVEN Electron 宿主组装会话工具定义 WHEN 读取 `RemoteBash` 定义 THEN 必填入参为 `command` / `description` / `target`，可选入参为 `cwd` / `detach`，不存在 `restricted` 或 `run_in_background` 字段，且 `Skill` 仍是工具清单最后一项。
  - **AC-2**（FR-001）：GIVEN 调用 `RemoteBash` WHEN `command` 缺失 / 为空或纯空白 / 超过 10000 字符、`description` 为空、`target` 缺失 / 为空或纯空白、或携带未声明字段 THEN 入参校验失败，不向宿主发请求。
  - **AC-3**（FR-002）：GIVEN Electron 打开两个本地工作区 A 与 B、会话属于 A WHEN 调用 `RemoteBash` 指向 B 执行 `pwd` THEN 命令在 B 的 Core 中执行，返回结果等于 B 的根目录，A 中不执行该命令。
  - **AC-4**（FR-002）：GIVEN 打开集合同时包含本地与 SSH 远程工作区 WHEN 在本地↔SSH、SSH↔本地、SSH↔SSH 任一方向调用 `RemoteBash` THEN 命令在目标工作区所在机器的 Core 中执行并返回结果，宿主不直接执行 shell，也不要求两台机器互相可达。
  - **AC-5**（FR-002）：GIVEN `target` 未命中打开集合 / 匹配多个身份 / 目标 Connection 未就绪 / `target` 等于发起会话所属工作区 WHEN 调用 `RemoteBash` THEN 返回对应类别的工具错误，命令在任何工作区都不执行。
  - **AC-6**（FR-002）：GIVEN 命令执行期间目标工作区被关闭或其 Core 链路断开 WHEN 等待结果 THEN 工具返回点名目标不可用的错误，不永久挂起。
- 场景 2：执行语义与结果
  - **AC-7**（FR-003）：GIVEN 目标工作区 B WHEN `cwd` 缺省或为空串 THEN 命令在 B 工作区根目录执行；传入绝对路径或相对路径 `cwd` THEN 在目标机器上按该路径（相对路径相对 B 根目录）执行；目录不存在 THEN 工具错误且不启动 shell。
  - **AC-8**（FR-003）：GIVEN 命令同时写出 stdout 与 stderr 并分别以 0 / 非 0 退出 WHEN 执行完成 THEN 结果文本与 Bash 同口径（空输出为 `(无输出)`、非零追加 `Exit code: N` 且状态为 error）；超过 4K 的输出按既有信封裁剪并把完整输出落到发起方 Core 的持久化输出文件。
  - **AC-9**（FR-003）：GIVEN 命令包含 `sleep 30` WHEN 调用 `RemoteBash` THEN 不触发 Bash 的 `restricted` 睡眠闸门，前台死线按既有 sleep 时长口径后移。
  - **AC-10**（FR-003）：GIVEN 前台命令在发起方死线前自然退出 WHEN 返回 THEN 按既有前后台结果口径返回（成功 / 非零退出 / 中断），不创建后台任务；目标 Core 不自行超时。
  - **AC-11**（FR-003）：GIVEN 命令含 `nohup` / `setsid` / `disown` / `start /b` / 控制操作符位 `&` 且 `detach` 缺省或为假 WHEN 调用 `RemoteBash` THEN 工具失败并点名命中的构造、引导用 `detach: true` 重跑；GIVEN `detach: true` THEN 命令照常执行，已自我脱离的孙进程不被追踪，未自我脱离的命令到死线仍自动转入后台。
  - **AC-12**（FR-003）：GIVEN 发起会话是 Overlay（`isolated`）归属 WHEN `RemoteBash` 指向另一工作区 B THEN 命令在 B 的真实磁盘上执行，发起会话的叠加视图不被修改；GIVEN 成功的 `cd` + `sed` 写法 THEN 不注入 Bash 的 `sed` Reminder。
- 场景 3：中止、并发与权限
  - **AC-13**（FR-004）：GIVEN `RemoteBash` 正在目标工作区执行 WHEN 发起方会话被中止 THEN 目标进程树经取消事件被终止，发起方工具结果按 Bash 中断形态收尾（追加 `Command was interrupted`、退出码 130）。
  - **AC-14**（FR-004）：GIVEN 同一发起会话并发两次 `RemoteBash` 且各自 `executionId` 不同 WHEN 其中一次被中止或先完成 THEN 另一次的进程与结果不受影响；重复或迟到的取消幂等忽略。
  - **AC-15**（FR-005）：GIVEN 只读命令 WHEN 进入权限判定 THEN 直接放行；GIVEN 非只读命令在 `manual` 模式 THEN 弹确认框且内容含目标工作区身份与命令；`risk` 模式对破坏性命令与 detach 逃生询问、其余非只读放行；`auto` 模式放行；入参非法直接拒绝且不弹框。
  - **AC-16**（FR-005）：GIVEN Explorer 子代理 WHEN 组装可用工具 THEN 清单不含 `RemoteBash`，Master 与普通会话含 `RemoteBash`；`RemoteBash` 的并发安全判定与 Bash 同口径（只读命令可并行，其余串行）。
- 场景 4：Electron 能力位、提示词与卡片
  - **AC-17**（FR-006）：GIVEN Electron 宿主下发 `crossWorkspaceTransfer: true` 与 `crossWorkspaceRemoteBash: true` WHEN 组装会话工具与提示词 THEN `Transfer` 与 `RemoteBash` 都出现在工具清单与系统提示词中且可执行。
  - **AC-18**（FR-006）：GIVEN VS Code / TUI / PyCharm 宿主（能力位为 false 或缺省） WHEN 组装会话工具与提示词 THEN `## Tool Usage` 与 `## Tool Details` 均不出现 `Transfer` 与 `RemoteBash`；直接构造调用 THEN 返回「当前宿主不支持」工具错误，零副作用。
  - **AC-19**（FR-006）：GIVEN 旧宿主下发 `hostEnvironmentProvided` 缺少 `crossWorkspaceRemoteBash` 字段 WHEN Core 接收 THEN 该能力位按 false 处理。
  - **AC-20**（FR-007）：GIVEN Electron 宿主且用户发送以 `@<身份>` 开头的消息 WHEN 消息进入模型上下文 THEN 用户消息之后紧跟一条 silent reminder，点名 `target="<身份>"`、`Agent` 工具与 `RemoteBash` 工具，并描述 `RemoteBash` 可在该工作区执行 shell 命令并返回结果；reminder 全英文、保留「理解用户意图后自主决定」口径、用户消息原文不变。
  - **AC-21**（FR-007）：GIVEN 非 Electron 宿主且消息以 `@<身份>` 开头 WHEN 进入模型上下文 THEN 不注入 `@` reminder；提示词不出现 `RemoteBash` / `Transfer` 的段与工具名。
  - **AC-22**（FR-007）：GIVEN Electron 宿主组装系统提示词 WHEN 读取 `## Tool Details` THEN 含 `### RemoteBash` 段（说明参数、`target` 必填且指向另一已打开工作区、无 `restricted` 与 `run_in_background` 参数、前台长命令可能自动转后台且完成后会通知、不要 sleep 轮询；固定不受 Bash 的 restricted 闸门约束）；GIVEN 非 Electron 宿主 THEN 两个工具的说明段都不出现。
  - **AC-23**（FR-008）：GIVEN 一次 `RemoteBash` 调用 WHEN 渲染工具卡片 THEN 展示目标工作区身份、命令、描述与与 Bash 同口径的输出折叠 / ANSI / 持久化输出；运行中显示与 Bash 同位置 / 图标的「转后台」按钮，进入任何完成态后按钮消失；失败时显示错误原文；历史会话重开后一致。
  - **AC-24**（FR-008）：GIVEN `manual` 模式下 `RemoteBash` 需要确认 WHEN 渲染确认框 THEN 文案包含目标工作区身份与命令，并提供与 Bash 一致的允许 / 拒绝选项。
- 场景 5：自动 / 手动转后台与后台任务生命周期
  - **AC-25**（FR-003）：GIVEN 前台 `RemoteBash` 到达发起方死线（默认 60 秒，含 `sleep` 时按总时长后移）仍运行 WHEN 死线到达 THEN 转入后台（任务 ID `bg-auto-*`），工具成功返回转入后台结果（含任务 ID、已运行时长、目标身份、输出文件位置与通知承诺），目标命令继续执行；不返回退出码 124，不向目标发取消。
  - **AC-26**（FR-003）：GIVEN 前台 `RemoteBash` 运行期间同会话有后台任务完成或子代理 Reply 投递 WHEN 命令含 `sleep` THEN 立即转后台；否则在已运行不少于 3 秒后转后台；自动转后台不暂停下一轮 LLM 请求。
  - **AC-27**（FR-003）：GIVEN 自动转后台时创建输出文件 / 登记任务失败 WHEN 转换失败 THEN 向目标发取消事件终止目标进程树并返回工具错误，不残留 `backgroundRunning` 与后台任务。
  - **AC-28**（FR-009）：GIVEN 前台 `RemoteBash` 运行中 WHEN 用户点击卡片「转后台」 THEN 宿主发既有 `UiEvent.bashBackgroundRequested`，发起方 Core 按 `toolUseId` 命中并转入后台：结果成功进入上下文、暂停下一轮 LLM 请求、任务标记已兜底；命令已结束 / 已自动转后台 / 未知 ID / 重复点击一律幂等忽略。
  - **AC-29**（FR-009）：GIVEN 转后台后的 RemoteBash 任务 WHEN 查看运行时快照 THEN `backgroundRunning` 为真、`backgroundTasks` 按注册序与 Bash 后台任务混排（`taskId` / `description` / `command` / `startedAt`）；abort 按钮黄 / 红判定与悬停明细（含已执行时间）覆盖该任务；压缩运行中任务章节列出其 `taskId`、描述、命令与目标身份。
  - **AC-30**（FR-009）：GIVEN 后台 RemoteBash 在目标工作区完成 WHEN 目标应答到达 THEN 完整输出写入发起方任务输出文件、运行中记录移除、后台事实同步，并注入既有后台完成通知（含任务 ID、描述、耗时、目标工作区身份、退出码与输出前 500 字符预览）；源会话空闲时被通知唤醒；被中止后迟到的应答丢弃且不发通知。
  - **AC-31**（FR-009）：GIVEN 后台 RemoteBash 执行返回错误或目标工作区关闭 / 链路断开 WHEN 收敛 THEN 按失败后台任务移除记录、同步后台事实，并注入含目标身份与底层错误的失败通知；不永久挂起。
  - **AC-32**（FR-009）：GIVEN RemoteBash 后台任务运行中 WHEN 周期提醒到 5 / 15 / 35 / 65 分钟档或查询结束命中兜底门槛（满 3 分钟 / 含 `sleep` 未兜底） THEN 提醒含任务 ID、描述、命令、目标身份与已执行时间，不含 pid、kill 命令与输出预览；提醒时钟沿用 Bash 的空闲累计与暂停口径，手工转后台任务已预置兜底抑制。
  - **AC-33**（FR-004）：GIVEN 前台空闲且仍有 RemoteBash 后台任务 WHEN 用户点击 abort（黄色）或关闭 / 删除会话 THEN 先移除任务再按 `executionId` 发既有取消事件，目标 Core 终止进程树；被中止任务不发完成通知；前台有其他查询时红色 abort 只中止前台、后台任务保持运行；关闭 / 删除会话与目标关闭按既有清理链收敛。
  - **AC-34**（FR-006）：GIVEN 目标 Core 执行 `UiRequest.remoteBashRequested` WHEN 命令运行超过 60 秒且未收到取消 THEN 目标 Core 不自行超时或杀进程，等待自然退出；成功结果为 `{ output, exitCode, canceled }` 或 `{ error }`，契约不含 `timedOut` 字段；取消事件仍终止整个进程树并返回 `canceled: true`。

## 功能需求

### FR-001：`RemoteBash` 工具定义与入参

- 内置工具 `RemoteBash` 的定义放在 `Transfer` 之后、`AskUserQuestion` 之前（`Skill` 仍是
  最后一项）。
- 入参：`command`（string，必填，非空且 ≤10000 字符）、`description`（string，必填）、
  `target`（string，必填，工作区代理身份 `<hostname>:<path>`，格式与 `Agent.target` 同源）、
  `cwd`（string，可选，目标机器上的工作目录）、`detach`（boolean，可选，默认 `false`）。
- 无 `restricted` 入参；严格对象校验拒绝未声明字段（含 `restricted` / `run_in_background`）。
  运行期固定非 restricted：Bash 的 `sleep` 闸门永不生效。
- 入参语义校验（`core-rs/src/tools/remote_bash.rs` 的 `validate_remote_bash_input`）失败时
  直接返回入参错误，不向宿主发请求。

### FR-002：目标解析与宿主路由

- 发起方 Core 生成唯一 `executionId`，发 `CoreRequest.crossWorkspaceRemoteBashRequested`
  （`sessionId` / `executionId` / `targetWorkspaceId` / `command` / `cwd` / `detach`）给宿主
  并阻塞等待；`cwd` 用 `null` 表示未指定。
- 宿主（`WebViewUI.requestCrossWorkspaceRemoteBash`）按发起会话解析来源工作区，再按与
  `Agent.target` 同一份身份算法（`resolveMachineName` / `workspaceAgentId` /
  `resolveCrossWorkspaceTarget`）解析目标：等于来源工作区报错并提示用 Bash；未打开 /
  歧义 / 未连接 / 未就绪按对应文案报错，零执行。
- 解析成功时宿主向目标 Connection 发 `UiRequest.remoteBashRequested`（`executionId` /
  `workspacePath` / `command` / `cwd` / `detach`），等待目标 Core 应答后原样回传。发起方
  Core 转入后台后由后台等待线程继续等同一应答；请求-响应链路与宿主路由不新增事件。
- 本机↔本机、本机↔SSH、SSH↔本机、SSH↔SSH 共用这一条路径：目标 Connection 的 Core 运行在
  目标机器上，宿主只做路由与身份解析，不直接执行 shell。

### FR-003：目标工作区执行语义

- 目标 Core 的 `UiRequest.remoteBashRequested` 分支（`core-rs/src/ui_request.rs`）登记取消
  标记后调用 `execute_remote_bash_request`，复用 Bash 的 shell 选择、用户 PATH、并发管道
  收集、解码与进程树终止口径。目标 Core 不自行超时：命令执行到自然退出或被取消。
- 工作目录：缺省/空串 = 目标工作区根；显式 `cwd` 在目标机器上解释，相对路径相对目标
  工作区根解析；目录不存在或非目录时返回错误，不启动 shell。
- 结果文本与 Bash 前台同口径：stdout + stderr 合并、空输出为 `(无输出)`、非零追加
  `Exit code: N`；非零 / 中断时工具状态为 error。
- 前台死线由发起方 Core 按 `default_bash_timeout_ms`（60 秒，含 `sleep` 时按总时长后移）
  掌握；死线到达仍运行时转为后台（`bg-auto-*`），工具成功返回转入后台结果，目标命令
  继续执行。通知驱动的自动转后台沿用 Bash 判据：含 `sleep` 时本会话后台任务完成或
  子代理 Reply 投递即转，其余命令在任意后台任务完成后且已运行不少于 3 秒时转。
  转换失败时向目标发取消事件终止进程树并返回工具错误。
- `detach` 闸门与 Bash 共用 `find_detach_construct`：缺省/false 命中后台化构造即失败并引导
  `detach: true`；`detach: true` 放行并豁免闸门，不豁免前台死线自动转后台；已自我脱离的
  孙进程不被追踪。
- 命令只在目标工作区的真实文件系统上执行；发起方是 Overlay 归属时也不影响目标端，且不
  注入 Bash 的 `sed` Reminder（`Read` / `Edit` 作用于发起方工作区，提醒不成立）。
- 输出超过统一上限时由发起方 Core 的 `cap_tool_result` 落持久化文件并回信封。

### FR-004：中止、并发与失败收敛

- 发起方在调用前已中止：不发请求，直接按中断收尾（`(无输出)\nCommand was interrupted`，
  退出码 130）。
- 等待期间中止：`remote_bash_hook` 退出等待并发
  `CoreEvent.crossWorkspaceRemoteBashCancelRequested`（`sessionId` / `targetWorkspaceId` /
  `executionId`）；宿主路由为 `UiEvent.remoteBashCancelRequested`；目标 Core 置位
  `Core::remote_bash_cancels` 中该 `executionId` 的标记并终止进程树。
- 已转入后台的任务经同一表登记中止回调：前台空闲时点击 abort（黄色）、关闭 / 删除会话的
  清理链调用 `abort_tasks_for_session` 时先移除记录再发取消事件；被中止任务不发完成通知。
  前台有其他查询时红色 abort 只中止前台，已转入后台的 RemoteBash 任务保持运行。
- 前台转后台与中止并发时同一执行只收敛一次：取消先到按中断收尾且无后台任务；转换先完成
  则由后续中止清理后台任务。重复 / 迟到的取消与完成应答幂等。
- 未知 / 重复的取消幂等；目标不可达时前台返回点名原因的工具错误，后台任务按失败收尾并
  注入失败通知；每次调用独立 `executionId`，结果与取消互不串扰。

### FR-005：权限与角色

- 权限判定在发起方 Core 执行、发请求之前完成，与 Bash 同路径但不过 `restricted` 闸门：
  只读命令放行；其余走 `ask` 并由 `agentMode` 加工（`manual` 询问、`risk` 对破坏性命令与
  detach 逃生询问、`auto` 放行）。确认文案带目标工作区身份与命令；入参非法直接 deny。
- `is_concurrency_safe` 与 Bash 同口径（按 `is_read_only_command` 判定）。
- Explorer 角色白名单不含 `RemoteBash`；Master 与普通会话在 Electron 宿主含该工具。

### FR-006：宿主能力位与 Electron-only 工具清单

- `hostEnvironmentProvided` 含必选字段 `crossWorkspaceRemoteBash: boolean`：Electron 为
  true，VS Code / TUI / PyCharm 为 false（旧宿主缺字段按 false）。Electron 同时下发
  `crossWorkspaceTransfer: true`。
- `query_loop.rs` 按能力位过滤会话工具清单：`Transfer` 跟随 `cross_workspace_transfer`，
  `RemoteBash` 跟随 `cross_workspace_remote_bash`；非 Electron 宿主两工具都不进
  `## Tool Usage` 与 `## Tool Details`。直接构造调用在 `run_transfer` / `run_remote_bash`
  返回「当前宿主不支持」错误。
- 能力位按宿主进程固定，Core 只读能力位、不做宿主类型嗅探。

### FR-007：提示词与 `@` reminder

- `prompt.rs` 的 `tool_usage_section` 按工具清单条件拼接 `### Transfer` 与
  `### RemoteBash`（与 WebSearch 同型）；`### RemoteBash` 说明参数、`target` 必填且指向
  另一已打开工作区、固定不受 Bash 的 restricted 闸门约束，并说明前台长命令可能自动转入
  后台、后台任务完成时会通知、不要用 sleep 轮询；不列出 `run_in_background` 入参。
- `engine/command.rs` 的 `build_mention_reminder` 在宿主支持 `RemoteBash` 时同时描述
  `Agent` 与 `RemoteBash`（含 `target="<身份>"` 与 RemoteBash 能力），否则保持只描述
  `Agent` 的降级形态；reminder 仍为全英文 `<Reminder>` silent 消息，注入位置与用户消息
  原文不变。
- `core-rs/fixtures/systemPrompt.json` 与静态提示词对照表同步（含 `RemoteBash` 工具与
  详情段）。

### FR-008：工具卡片与确认框呈现

- `RemoteBash` 复用 Bash 卡片输出呈现（命令、描述、复制、ANSI、折叠 / 展开、持久化输出
  解析），并展示目标工作区身份；`src/webview/remoteBashCard.ts` 的
  `bashCardPresentation` 决定标题、目标行与转后台按钮显隐——运行中展示与 Bash 同位置 /
  同图标的「转后台」按钮，进入任何完成态后按钮消失。
- 卡片状态与 Bash 同形（正常 / 运行中 / 成功 / 失败）；失败态显示错误原文；历史会话
  重开时只从工具入参与结果文本重建。
- 权限确认框展示目标身份与命令；用户可见标签走 webview i18n。

### FR-009：手动转后台、后台任务生命周期与提醒

- 手动转后台：`RemoteBash` 卡片点击发既有 `backgroundBashTool` → 宿主翻译为
  `UiEvent.bashBackgroundRequested { sessionId, toolUseId }`；发起方 Core 复用前台手工转后台
  登记表按 `toolUseId` 置位，由 `remote_bash_hook` 转入后台。转后台结果进入上下文并暂停
  下一轮 LLM 请求；该任务预置为已兜底提醒；无匹配执行、命令已结束 / 已自动转后台或重复
  点击幂等忽略。
- 后台任务登记进发起方会话与 Bash 共用的后台任务事实：`backgroundRunning` 为真；
  `backgroundTasks` 按注册序混排（`taskId` / `description` / `command` / `startedAt`）；
  abort 按钮三态与悬停已执行时间、压缩运行中任务章节（任务 ID / 描述 / 命令 / 目标身份）
  直接读同一份清单。
- 输出：转后台时在发起方 Core 创建任务输出文件（沿用 Bash 后台任务输出目录约定），转后台
  工具结果给出任务 ID、目标身份、已运行时长与输出文件位置；后台运行期间不产出部分输出，
  目标应答到达时写完整输出。完成通知复用既有 `Background task completed` 格式，并带
  `Workspace:` 目标行与输出前 500 字符预览；被中止后迟到的应答丢弃、不发通知；目标返回
  错误或链路断开时移除记录、同步事实并注入含错误原因的失败通知。
- 提醒：RemoteBash 后台任务参与与 Bash 共用的周期提醒（5 / 10 / 20 / 30 分钟后每 30 分钟、
  仅会话前台空闲时累计）与查询结束兜底提醒（距上次访问满 3 分钟，或命令含 `sleep` 且尚未
  兜底；提醒拉起的轮次不复兜底）。提醒含任务 ID、描述、命令、目标工作区身份与已执行时间；
  不含 pid、kill 命令与输出预览；停止经会话中止 / 关闭清理链。

## 行为规格

### 2.1 术语与事实来源

| 术语 | 含义 | owner |
| --- | --- | --- |
| `target` | 目标工作区代理身份 `<机器名>:<工作区路径>`，与 `Agent.target` 同一算法 | Electron 主进程（`workspaceIdentity.ts`） |
| 远程执行请求 | `CoreRequest.crossWorkspaceRemoteBashRequested` → 宿主 → `UiRequest.remoteBashRequested` | 发起方 Core（等应答）/ 目标 Core（执行） |
| `executionId` | 单次 `RemoteBash` 调用的唯一标识，取消事件按它寻址 | 发起方 Core 生成，宿主与目标 Core 原样透传 |
| 取消标记 | `Core::remote_bash_cancels` 的 `executionId → AtomicBool` 映射，执行收尾注销 | 目标 Core |
| RemoteBash 后台任务 | 发起方会话的后台任务表中的一项（`target_workspace_id` 非空），与 Bash 后台任务共用 `backgroundRunning` / `backgroundTasks` / 提醒时钟 / 中止链；`on_kill` 发跨工作区取消事件 | 发起方 Core（`bash_task.rs` 注册表） |

### 2.2 契约成员

- `CoreRequest.crossWorkspaceRemoteBashRequested`：`sessionId`、`executionId`、
  `targetWorkspaceId`、`command`、`cwd: string | null`、`detach`；
  结果 `{ output, exitCode, canceled } / { error }`（不含 `timedOut`；目标 Core 不自行超时）。
- `UiRequest.remoteBashRequested`：`executionId`、`workspacePath`、`command`、
  `cwd: string | null`、`detach`；结果同形（目标 Core 的 `dispatch_ui_request` 分支）。
- `CoreEvent.crossWorkspaceRemoteBashCancelRequested`：`sessionId`、`targetWorkspaceId`、
  `executionId`（`engine/subagent.rs` 的 `remote_bash_hook` 与后台任务中止回调发出）。
- `UiEvent.remoteBashCancelRequested`：`executionId`；`ui_event.rs` 消费并调用
  `Core::cancel_remote_bash`。
- `UiEvent.bashBackgroundRequested`：`sessionId`、`toolUseId`（Bash 与 RemoteBash 卡片共用，
  `on_bash_background_requested` 经共享手工转后台登记表按 `toolUseId` 命中前台执行）。
- `hostEnvironmentProvided.crossWorkspaceRemoteBash`：Electron true，其余宿主 false
  （缺字段按 false），同时约束工具暴露、执行与 `@` reminder。
- 后台任务复用既有 `CoreEvent.message` 完成通知（`origin='bash'`）、`backgroundRunning` /
  `backgroundTasks` 运行时快照与周期 / 兜底提醒通道，不新增事件类型或载荷成员。

### 2.3 不变量

- `RemoteBash` 的入参 schema 不存在 `restricted` 与 `run_in_background`；
  `restricted_sleep_blocked` 不参与其权限与执行路径。
- 目标解析失败、入参校验失败或能力位为假时，目标机器上不产生任何进程。
- 取消与结果按 `executionId` 一一对应；目标 Core 的执行收尾必定注销取消登记。
- 前台转后台与正常完成 / 中止竞争时同一执行只收敛一次：结果先到按前台结果返回；转后台
  先生效则后续完成走后台通知；中止先到则不发完成通知。
- 后台任务记录是发起方 Core 的进程内事实（不落盘、不跨重启）；完整输出只在目标应答到达
  时写入发起方任务输出文件，运行中不提供部分输出。

## 边界与错误路径

- `command` / `description` / `target` 缺失、空串、纯空白，或 `command` 超过 10000 字符：
  入参错误，不向宿主发请求。
- `target` 等于发起工作区、未打开、歧义、目标未连接 / 未就绪：工具错误，零执行；不自动
  打开工作区。
- 目标工作区在执行前已关闭：迎面工具错误；执行中前台链路断开：工具错误点名目标不可用；
  已转入后台后链路断开：后台任务按失败收尾并注入含目标身份与错误原因的通知。
- `cwd` 不存在 / 不是目录 / 无权限：工具错误，不启动 shell。
- 前台死线到达：转入后台并继续执行（不杀进程、不返回退出码 124）；转后台时输出文件创建 /
  任务登记失败：发取消事件终止目标进程树并返回工具错误，不残留后台事实。
- 手动点击与自动触发 / 正常完成并发：同一执行只转换一次，迟到或重复点击幂等忽略。
- 中止后台任务：先移出注册表再发取消事件；迟到的完成应答丢弃且不发通知；重复取消幂等；
  `detach: true` 已自我脱离的孙进程不被追踪（与 Bash detach 同口径）。
- 后台完成通知输出为空时省略 `Output` 段；非空最多预览前 500 字符，完整输出在任务输出
  文件；提醒不含 pid、kill 命令与部分输出。
- 非 Electron 宿主：两工具不在清单与提示词；直接调用返回宿主不支持错误，零副作用。
- 目标为 SSH 工作区：复用既有 Connection 的 daemon 链路，不新增端口与凭证；链路断开按
  目标不可用错误收敛。
- 发起方是 Overlay 归属：不改变目标工作区真实磁盘语义；目标执行不读写发起方叠加视图。

## 非目标

- VS Code / TUI / PyCharm 宿主的 `RemoteBash` / `Transfer`。
- 显式 `run_in_background: true` 入参（本规格只覆盖在跑前台命令的自动 / 手动转后台）。
- 后台运行期间的增量输出流式上报 / 实时输出预览；周期与兜底提醒不含部分输出。
- 在发起方展示目标 pid 或提供按 pid kill 单个远程后台任务的命令；停止走会话中止 / 关闭。
- `RemoteBash` 后台任务的跨 Core 重启持久化、宿主重连续跑或目标 Core 崩溃后的自动重认领。
- `RemoteBash` 同工作区执行（`target` 缺省 / 等于当前工作区一律报错，同工作区用 Bash）。
- 修改 Bash 的 `restricted` 参数行为、后台任务机制、`Transfer` 的传输语义与卡片。
- 在目标工作区的对话叠加视图里执行命令，或把发起方叠加视图带过去。
- 跨实例工作区发现、自动打开未打开工作区、新增 SSH 认证、跨机器路径翻译。

## 对需求基线的影响

- 新增 [US-82](user-stories/tools.md#us-82-remotebash-跨工作区命令执行)（EP-7 工具与技能）：
  `RemoteBash` 跨工作区命令执行与自动 / 手动转后台；扩展
  [US-45](user-stories/tools.md#us-45-命令转入后台)的卡片「转后台」入口覆盖 RemoteBash；
  e2e 落点 `e2e/electron/crossWorkspaceRemoteBash.spec.ts`（本地↔本地 / `@` reminder /
  同工作区守卫 / 手动转后台与完成通知）与 `e2e/electron/remoteSshExecution.spec.ts`
  （真实 SSH 远端往返）。
- 修改 [US-57](user-stories/desktop.md#us-57--工作区补全与提醒注入)：`@` reminder 同时点名
  `Agent` 与 `RemoteBash`；修改 [US-60](user-stories/desktop.md#us-60-跨工作区文件传输)：
  `Transfer` 只在 Electron 宿主注入与生效。
- 事件词汇表、`UiRequest` 清单与 `onCoreEvents` 数量由 docsLint 对照代码同步。

## 追溯矩阵

| 需求 | 实现落点 | 测试落点 | 覆盖 |
| --- | --- | --- | --- |
| FR-001 | `core-rs/src/tools.rs` 的 `definitions` / `validate_input` / `is_concurrency_safe`；`core-rs/src/tool_input.rs` 的 `remote_bash_fields`；`core-rs/src/tools/remote_bash.rs` 的 `validate_remote_bash_input` | `core-rs/src/tools_remote_bash_tests.rs` 的 `remote_bash_definition_position_and_schema` / `remote_bash_input_validation_matrix`；`core-rs/src/tools_parity_tests.rs` | 自动 |
| FR-002 | `core-rs/src/engine/subagent.rs` 的 `remote_bash_hook`；`src/host/crossWorkspaceRouting.ts`；`src/host/WebViewUI.ts` 的 `requestCrossWorkspaceRemoteBash` | `core-rs/src/engine_cross_workspace_tests.rs` 的 `remote_bash_hook_roundtrip_and_cancel`；`src/test/crossWorkspaceRemoteBash.test.ts`；`e2e/electron/crossWorkspaceRemoteBash.spec.ts`；`e2e/electron/remoteSshExecution.spec.ts` | 自动 |
| FR-003 | `core-rs/src/tools/remote_bash.rs` 的 `execute_remote_bash_request` / `execute_foreground_command`；`core-rs/src/engine/subagent.rs` 的前台死线与通知驱动转后台；`core-rs/src/ui_request.rs` 的 `remoteBashRequested` 分支；`core-rs/src/frame_loop.rs` 的慢请求分流 | `core-rs/src/tools_remote_bash_tests.rs` 的 `execute_remote_bash_request_runs_in_target_workspace` / `execute_remote_bash_request_cancel_and_unbounded_run` / `remote_bash_is_fixed_non_restricted_and_gates_detach`；`core-rs/src/engine_cross_workspace_tests.rs` 的 `remote_bash_hook_auto_backgrounds_on_deadline_and_notifies_on_completion` / `remote_bash_hook_notification_driven_backgrounds_sleep_immediately` / `remote_bash_hook_detach_true_still_auto_backgrounds_on_deadline` / `remote_bash_hook_conversion_failure_cancels_target_and_errors`；`core-rs/src/main_tests.rs` 的 `remote_bash_ui_request_and_cancel_event` | 自动 |
| FR-004 | `core-rs/src/engine.rs` 的 `remote_bash_cancels` / `cancel_remote_bash` / `abort_background_tasks`；`core-rs/src/bash_task.rs` 的 `abort_tasks_for_session` 远程回调；`core-rs/src/engine/subagent.rs` 的取消事件；`core-rs/src/ui_event.rs` 的 `remoteBashCancelRequested` 分支；`src/host/WebViewUI.ts` 的 `onCrossWorkspaceRemoteBashCancelRequested` | `core-rs/src/engine_cross_workspace_tests.rs` 的 `remote_bash_hook_roundtrip_and_cancel` / `remote_bash_background_abort_emits_cancel_and_suppresses_late_notification`；`core-rs/src/bash_task_tests.rs` 的 `remote_task_abort_invokes_kill_callback_and_suppresses_completion`；`core-rs/src/main_tests.rs` 的 `remote_bash_ui_request_and_cancel_event`；`src/test/crossWorkspaceRemoteBash.test.ts` | 自动 |
| FR-005 | `core-rs/src/permission.rs` 的 `RemoteBash` 分支 / `is_operation_risky` / `is_detach_escape` / `ask_message` / `ask_choices`；`core-rs/src/tools.rs` 的 `is_concurrency_safe` | `core-rs/src/tools_remote_bash_tests.rs` 的 `remote_bash_permission_matrix`；`e2e/electron/crossWorkspaceRemoteBash.spec.ts` | 自动 |
| FR-006 | `src/shared/AssistantEventBus.ts` 的 `crossWorkspaceRemoteBash`；`src/host/bootstrapCore.ts` / `src/extension.ts` / `electron/main.ts` / `tui-rs/src/host.rs` / `pycharm-plugin/src/main/kotlin/pycharm/host/PanelController.kt`；`core-rs/src/config.rs`；`core-rs/src/engine/query_loop.rs` | `src/test/bootstrapWiring.test.ts`；`core-rs/src/engine_turn_tests.rs` 的 `transfer_and_remote_bash_follow_host_capabilities`；`core-rs/src/main_tests.rs` 的 `host_environment_event_populates_config` | 自动 |
| FR-007 | `core-rs/src/prompt.rs` 的 `REMOTE_BASH_DETAILS` / `tool_usage_section`；`core-rs/src/engine/command.rs` 的 `build_mention_reminder`；`core-rs/fixtures/systemPrompt.json` | `core-rs/src/prompt_tests.rs` 的 `remote_bash_details_follow_tool_presence` / `system_prompt_static_text_matches_the_shared_table`；`core-rs/src/engine_runtime_mention_tests.rs` 的 `mention_reminder_names_target_and_agent_tool`；`e2e/electron/crossWorkspaceRemoteBash.spec.ts` | 自动 |
| FR-008 | `src/webview/remoteBashCard.ts`；`src/webview/tools/Bash.tsx`；`src/webview/tools/RemoteBash.tsx`；`src/webview/messages/itemParts.ts`；`src/webview/i18n/zh.ts` / `en.ts` | `src/test/remoteBashCard.test.ts`；`e2e/electron/crossWorkspaceRemoteBash.spec.ts` | 自动 |
| FR-009 | `core-rs/src/tools/remote_bash.rs` 的转后台结果与手工登记；`core-rs/src/bash_task.rs` 的 `register_remote_task` / `finish_remote_task` / `build_remote_background_reminder_text`；`core-rs/src/engine/background.rs` / `core-rs/src/engine/command.rs`；`core-rs/src/compact.rs` | `core-rs/src/tools_remote_bash_tests.rs` 的 `remote_bash_background_outcome_pauses_only_when_manual` / `remote_bash_manual_background_registry_roundtrip`；`core-rs/src/engine_cross_workspace_tests.rs` 的 `remote_bash_hook_manual_flag_backgrounds_with_manual_marker` / `remote_bash_background_failure_notifies_target_error` / `remote_bash_background_periodic_reminder_names_target_without_pid_or_output`；`core-rs/src/bash_task_tests.rs` 的 `remote_task_register_finish_notifies_with_target_and_output_file` / `remote_task_failure_notification_names_error_and_target` / `remote_reminder_text_omits_pid_kill_and_output_but_names_target` / `remote_running_tasks_section_lists_target_workspace`；`core-rs/src/engine_context_reminder_tests.rs` 的 `fallback_reminder_for_remote_task_names_target_without_pid_or_kill`；`e2e/electron/crossWorkspaceRemoteBash.spec.ts` | 自动 |
