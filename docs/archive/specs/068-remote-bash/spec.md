---
status: 已收敛
---

# 改动规格：RemoteBash 跨工作区命令执行与 Electron 能力收紧

在 Electron 多工作区宿主上新增内置工具 `RemoteBash`：以工作区代理身份寻址另一个已打开
的工作区，把 shell 命令交给目标工作区的 Core 执行，执行完成后把结果返回发起方会话；目标
工作区既可以是本机目录，也可以是 SSH 远程工作区。`RemoteBash` 复刻 `Bash` 的执行能力与
权限边界，但没有 `restricted` 入参、固定不受 `sleep` 闸门约束。该工具只在 Electron 宿主
注入并生效。同时把既有 `Transfer` 工具从「全宿主恒定注入、仅执行时报错」收紧为「只在
Electron 宿主注入并生效」，并修订 `@` 工作区命令的 reminder 文案，补充 `RemoteBash` 的
能力描述。VS Code、TUI、PyCharm 宿主不提供 `Transfer` 与 `RemoteBash`。

## 影响基线

| 基线文档 | 章节 | 变更 | 说明 |
| --- | --- | --- | --- |
| [docs/architecture/events.md](../../docs/architecture/events.md) | [第 2 节](../../docs/architecture/events.md#2-事件词汇表) / [第 2.1 节](../../docs/architecture/events.md#21-coreeventcore--ui单向) / [第 2.2 节](../../docs/architecture/events.md#22-corerequestcore--ui请求-响应) / [第 2.3 节](../../docs/architecture/events.md#23-uieventui--core单向) | 修改 | 新增 `CoreRequest.crossWorkspaceRemoteBashRequested`、`UiRequest.remoteBashRequested`、`CoreEvent.crossWorkspaceRemoteBashCancelRequested`、`UiEvent.remoteBashCancelRequested`；`hostEnvironmentProvided` 增必选字段 `crossWorkspaceRemoteBash` 并改写 `crossWorkspaceTransfer` 的「只作用于执行」说明；汇总数量随联合类型重算 |
| [docs/core/standalone-core.md](../../docs/core/standalone-core.md) | [第 4 节](../../docs/core/standalone-core.md#4-契约) | 修改 | `UiRequest` 清单与数量加入 `remoteBashRequested`（异步慢请求） |
| [docs/hosts/webview-ui.md](../../docs/hosts/webview-ui.md) | [第 3 节](../../docs/hosts/webview-ui.md#3-总线注册) | 修改 | `onCoreEvents` 数量与名单加入 `crossWorkspaceRemoteBashCancelRequested` |
| [docs/features/cross-workspace-agent.md](../../docs/features/cross-workspace-agent.md) | [第 1 节](../../docs/features/cross-workspace-agent.md#1-用户场景与验收标准) / [第 2 节](../../docs/features/cross-workspace-agent.md#2-功能需求) | 修改 | `@` reminder 文案同时点名 `Agent` 与 `RemoteBash` 并描述后者能力（AC-23 与 FR-008 同步） |
| [docs/features/cross-workspace-transfer.md](../../docs/features/cross-workspace-transfer.md) | [功能需求](../../docs/features/cross-workspace-transfer.md#功能需求) / [边界与错误路径](../../docs/features/cross-workspace-transfer.md#4-边界与错误路径) / [非目标](../../docs/features/cross-workspace-transfer.md#5-非目标) / [追溯矩阵](../../docs/features/cross-workspace-transfer.md#7-追溯矩阵) | 修改 | FR-005 从「工具定义与提示词恒定注入」改为「能力位为真（Electron）才注入工具与提示词」，非 Electron 宿主清单与提示词均不出现 `Transfer`；执行侧保留宿主不支持错误 |
| [docs/features/background-bash.md](../../docs/features/background-bash.md) | [第 2 节](../../docs/features/background-bash.md#2-功能需求) | 修改 | 注明 `restricted` 闸门只服务 `Bash`；`RemoteBash` 无该字段、固定非 restricted |
| [docs/features/user-stories/desktop.md](../../docs/features/user-stories/desktop.md) | [US-57](../../docs/features/user-stories/desktop.md#us-57--工作区补全与提醒注入) / [US-60](../../docs/features/user-stories/desktop.md#us-60-跨工作区文件传输) | 修改 | US-57 验收 3 补 `RemoteBash` reminder；US-60 验收 4 改为 Electron-only |
| [docs/features/user-stories/tools.md](../../docs/features/user-stories/tools.md) | [EP-7 工具与技能](../../docs/features/user-stories/tools.md#ep-7-工具与技能) | 修改 | 新增 US-82 `RemoteBash` 跨工作区命令执行（desktop.md 已触 500 行上限，落在工具分册） |
| [docs/features/user-stories.md](../../docs/features/user-stories.md) | [附录：US 与 e2e 场景用例映射](../../docs/features/user-stories.md#附录us-与-e2e-场景用例映射) | 修改 | 登记 US-82 的 e2e 落点 |
| [docs/README.md](../../docs/README.md) | [地图](../../docs/README.md#地图) | 修改 | 地图新增 `docs/features/cross-workspace-remote-bash.md` |
| `docs/features/cross-workspace-remote-bash.md` | — | 新增 | `RemoteBash` 独立特性规格（工具形态、宿主路由、目标执行、中止、能力位、提示词与卡片） |

## 用户场景与验收标准

- 场景 1：`RemoteBash` 工具面与入参
  - **AC-1**（FR-001）：GIVEN Electron 宿主组装会话工具定义与系统提示词 WHEN 读取 `RemoteBash` 定义 THEN 必填入参为 `command` / `description` / `target`，可选入参为 `cwd` / `detach`，不存在 `restricted` 字段，且 `Skill` 仍是工具清单最后一项。
  - **AC-2**（FR-001）：GIVEN 任意宿主调用 `RemoteBash` WHEN `command` 缺失 / 为空或纯空白 / 超过 10000 字符、`target` 缺失 / 为空或纯空白、或携带 `restricted` 等未声明字段 THEN 入参校验失败，不向宿主发出执行请求。
- 场景 2：目标工作区解析与本地 / SSH 执行
  - **AC-3**（FR-002）：GIVEN Electron 打开两个本地工作区 A 与 B、会话属于 A WHEN 调用 `RemoteBash` 指向 B 执行 `pwd` THEN 命令在 B 的 Core 中执行，返回结果等于 B 的根目录，A 中不执行该命令。
  - **AC-4**（FR-002）：GIVEN 打开集合同时包含本地与 SSH 远程工作区 WHEN 在本地↔SSH、SSH↔本地、SSH↔SSH 任一方向调用 `RemoteBash` THEN 命令在目标工作区所在机器的 Core 中执行并返回结果，宿主不直接执行 shell，也不要求两台机器互相可达。
  - **AC-5**（FR-002）：GIVEN `target` 未命中打开集合 / 匹配多个身份 / 目标工作区 Connection 未就绪 / `target` 等于发起会话所属工作区 WHEN 调用 `RemoteBash` THEN 返回对应类别的工具错误，命令在任何工作区都不执行。
  - **AC-6**（FR-002）：GIVEN 命令在目标工作区执行期间目标工作区被关闭或其 Core 链路断开 WHEN 等待结果 THEN 工具返回点名目标不可用的错误，不永久挂起。
- 场景 3：目标工作区执行语义
  - **AC-7**（FR-003）：GIVEN 目标工作区 B WHEN `cwd` 缺省或为空串 THEN 命令在 B 的工作区根目录执行；传入绝对路径或相对路径 `cwd` THEN 分别在目标机器上按该路径（相对路径相对 B 根目录）执行；目录不存在 THEN 工具错误且不启动 shell。
  - **AC-8**（FR-003）：GIVEN 命令同时写出 stdout 与 stderr 并分别以 0 / 非 0 退出 WHEN 执行完成 THEN 结果文本与 Bash 同口径（`stdout\nstderr` 合并、空输出为 `(无输出)`、非零追加 `Exit code: N` 且工具状态为 error）；输出超过 4K 时按既有信封裁剪并把完整输出落到发起方 Core 的持久化输出文件。
  - **AC-9**（FR-003）：GIVEN 命令包含 `sleep 30` WHEN 调用 `RemoteBash` THEN 不触发 Bash 的 `restricted` 睡眠闸门（固定非 restricted），超时死线仍按既有 sleep 时长口径后移。
  - **AC-10**（FR-003）：GIVEN 不含 `sleep` 的前台命令超过默认超时 WHEN 死线到达 THEN 目标机器上的进程树被终止，工具以超时失败收尾（退出码 124，文案点名超时）。
  - **AC-11**（FR-003）：GIVEN 命令含 `nohup` / `setsid` / `disown` / `start /b` / 控制操作符位 `&` 且 `detach` 缺省或为假 WHEN 调用 `RemoteBash` THEN 工具失败并点名命中的构造、引导用 `detach: true` 重跑；GIVEN `detach: true` THEN 命令照常执行，不登记后台任务、不发完成通知或提醒。
  - **AC-12**（FR-003）：GIVEN 发起会话是 Overlay（`isolated`）归属 WHEN `RemoteBash` 指向另一工作区 B THEN 命令在 B 的真实磁盘上执行，发起会话的叠加视图不被修改；GIVEN 成功执行的是 `cd` + `sed` 读 / 改文件写法 THEN 不注入 Bash 的 `sed` Reminder 消息。
- 场景 4：中止、并发与权限
  - **AC-13**（FR-004）：GIVEN `RemoteBash` 正在目标工作区 B 执行 WHEN 发起方会话被中止 THEN 目标进程树经取消事件被终止，发起方工具结果按 Bash 中断形态收尾（追加 `Command was interrupted`、退出码 130）。
  - **AC-14**（FR-004）：GIVEN 同一发起会话并发两次 `RemoteBash` 且各自 `executionId` 不同 WHEN 其中一次被中止或先完成 THEN 另一次的进程与结果不受影响；重复或迟到的取消对已结束的执行幂等忽略。
  - **AC-15**（FR-005）：GIVEN 只读命令 WHEN 进入权限判定 THEN 直接放行不弹确认框；GIVEN 非只读命令在 `manual` 模式 THEN 弹确认框且内容含目标工作区身份与命令；`risk` 模式对破坏性命令与 detach 逃生询问、其余非只读放行；`auto` 模式放行；入参非法直接拒绝且不弹框。
  - **AC-16**（FR-005）：GIVEN Electron 宿主的 Explorer 子代理 WHEN 组装可用工具 THEN 清单不含 `RemoteBash`，Master 与普通会话含 `RemoteBash`；`RemoteBash` 的并发安全判定与 Bash 同口径（只读命令可并行，其余串行）。
- 场景 5：Electron 能力位与 `Transfer` 收紧
  - **AC-17**（FR-006）：GIVEN Electron 宿主下发 `crossWorkspaceTransfer: true` 与 `crossWorkspaceRemoteBash: true` WHEN 组装会话工具与提示词 THEN `Transfer` 与 `RemoteBash` 都出现在工具清单与系统提示词中且可执行。
  - **AC-18**（FR-006）：GIVEN VS Code / TUI / PyCharm 宿主（对应能力位为 false 或缺省） WHEN 组装会话工具与提示词 THEN `## Tool Usage` 与 `## Tool Details` 均不出现 `Transfer` 与 `RemoteBash`；若模型仍直接构造这两个工具的调用 THEN 返回「当前宿主不支持」工具错误，零传输、零命令执行。
  - **AC-19**（FR-006）：GIVEN 旧宿主下发 `hostEnvironmentProvided` 缺少 `crossWorkspaceRemoteBash` 字段 WHEN Core 接收 THEN 该能力位按 false 处理，`RemoteBash` 不进该宿主的工具清单。
- 场景 6：提示词与 `@` reminder
  - **AC-20**（FR-007）：GIVEN Electron 宿主且用户发送以 `@<身份>` 开头的消息 WHEN 该消息进入模型上下文 THEN 用户消息之后紧跟一条 silent reminder，点名 `target="<身份>"`、`Agent` 工具与 `RemoteBash` 工具，并描述 `RemoteBash` 可在该工作区执行 shell 命令并返回结果；reminder 全英文、保留「理解用户意图后自主决定」口径、不修改用户消息原文。
  - **AC-21**（FR-007）：GIVEN 非 Electron 宿主且用户发送以 `@<身份>` 开头的消息 WHEN 该消息进入模型上下文 THEN 不注入 `@` reminder（既有能力边界不变）。
  - **AC-22**（FR-007）：GIVEN Electron 宿主组装系统提示词 WHEN 读取 `## Tool Details` THEN 含 `### RemoteBash` 段（说明参数、`target` 指向另一已打开工作区、无 `restricted` 参数且不受睡眠闸门约束）；GIVEN 非 Electron 宿主 THEN 提示词不出现 `RemoteBash` 或 `Transfer` 的段与工具名。
- 场景 7：工具卡片与确认框
  - **AC-23**（FR-008）：GIVEN 一次 `RemoteBash` 调用进入消息区 WHEN 渲染工具卡片 THEN 展示目标工作区身份、命令、描述与与 Bash 同口径的输出折叠 / ANSI / 持久化输出；卡片没有「转后台」按钮；失败时显示错误原文；历史会话重开后展示与调用当时一致。
  - **AC-24**（FR-008）：GIVEN `manual` 模式下 `RemoteBash` 需要确认 WHEN 渲染确认框 THEN 文案包含目标工作区身份与命令，并提供与 Bash 一致的允许 / 拒绝选项。

## 功能需求

### FR-001：`RemoteBash` 工具定义与入参

- 新增内置工具 `RemoteBash`，定义放在 `Transfer` 之后、`AskUserQuestion` 之前（`Skill` 仍是最后一项）。
- 入参：
  - `command`（string，必填）：要执行的 shell 命令；空 / 纯空白或超过 10000 字符按入参校验失败处理（与 Bash 同口径）。
  - `description`（string，必填）：必填的非空短描述（与 Bash 同口径）。
  - `target`（string，必填）：目标工作区代理身份 `<hostname>:<path>`，格式与 `Agent.target` 同源；缺失、空串或纯空白是入参错误；执行时由宿主解析，必须命中一个**不同于**发起会话所属工作区的已打开工作区。
  - `cwd`（string，可选）：目标机器上的工作目录；缺省或空串 = 目标工作区根目录；相对路径在目标机器上相对目标工作区根目录解析。
  - `detach`（boolean，可选，缺省 `false`）：沿用 Bash 的后台化构造闸门与豁免语义，失败文案按 `RemoteBash` 适配（只引导 `detach: true`，不提供 `run_in_background`）。
- 不提供 `restricted` 入参：工具定义与提示词都不列出该字段；模型传入未声明字段（含 `restricted`、`run_in_background`）按严格对象校验报 `unrecognized_keys` 入参错误，不执行。运行期行为固定为非 restricted：Bash 的 `sleep` 闸门永不生效。
- 执行前的语义校验：`command` / `description` / `target` 非空、命令长度上限；任一失败直接返回入参错误，不向宿主发请求。
- 工具是否进入 LLM 可见清单与系统提示词由宿主能力位决定（FR-006）；在 Electron 以外的宿主上不注入。

### FR-002：目标解析与宿主路由

- 发起方 Core 执行 `RemoteBash` 时生成唯一 `executionId`，向宿主发出
  `CoreRequest.crossWorkspaceRemoteBashRequested`，载荷包含 `sessionId`（发起方会话）、
  `executionId`、`targetWorkspaceId`、`command`、`cwd`（`string | null`，`null` = 未指定）、
  `detach`（boolean），并等待宿主应答。
- 宿主（`WebViewUI`）按发起会话解析来源工作区引用，再按与 `Agent.target` 同一份身份算法
  （`resolveMachineName` / `workspaceAgentId` / `resolveCrossWorkspaceTarget`）解析目标：
  - `target` 等于发起会话所属工作区身份：错误 `target workspace must be another workspace; use Bash for the current workspace`；
  - 未命中：`target workspace is not open: <target>`；
  - 命中多项：`target workspace identity is ambiguous: <target>`；
  - 目标 Connection 不存在 / 未就绪：与 `Agent.target` 同族错误（`not connected` / `not ready`）。
  - 以上任一失败都返回 `{ error }`，不创建会话、不执行命令、不产生副作用。
- 解析成功时，宿主向目标工作区的 Connection 发 `UiRequest.remoteBashRequested`，载荷包含
  `executionId`、`workspacePath`（目标工作区根路径）、`command`、`cwd`、`detach`，等待目标
  Core 应答后原样回传发起方 Core。
- 目标工作区是已打开工作区之一：本机工作区指向本机 Core 进程，SSH 远程工作区指向远端
  Core 的既有链路。本地↔本地、本地↔SSH、SSH↔本地、SSH↔SSH 四种组合共用这一条路径，
  宿主只做路由与身份解析，不自己执行 shell，也不要求两台机器互相可达或持有对方凭证。
- 目标 Core 同样校验 `crossWorkspaceRemoteBash` 能力位，为假时返回当前宿主不支持。

### FR-003：目标工作区执行语义

- 命令由目标工作区的 Core 在其所在机器上以前台方式执行，复用 Bash 的 shell 选择、用户
  终端 PATH（`shell_env`）、stdin 置空、stdout / stderr 并发收集与解码口径。
- 工作目录：缺省或空串取目标工作区根目录；显式 `cwd` 在目标机器上解释，相对路径相对
  目标工作区根目录解析；目录不存在或类型不是目录时返回工具错误，不启动 shell。
- 结果文本与 Bash 前台同口径：stdout 在前、stderr 追加在后，空输出为 `(无输出)`，非零退出
  追加 `Exit code: N`，工具状态在非零退出 / 超时 / 中断时为 error；退出码原样保留。
- 输出上限沿用统一 4K 裁剪与持久化输出信封，由发起方 Core 落盘到发起方会话目录；
  卡片与模型看到裁剪后的信封。
- 超时：默认值与 sleep 后移口径与 Bash 一致；到死线时终止目标机器上的整个进程树，并以
  超时失败收尾（退出码 124、文案点名超时）。`RemoteBash` 是一次请求-响应，不进入 Bash
  的「超时自动转后台」路径。
- `detach` 闸门与 Bash 同源（同一 `find_detach_construct` / heredoc 屏蔽口径）：
  - 缺省或 false 且命中后台化构造：工具失败、命令不执行，文案点名命中的构造并引导
    `detach: true`；
  - true：命令放行，不登记后台任务、不产生完成通知与提醒；工具仍在前台等 shell 退出
    （超时与中止按既有进程树规则处理）；字段在没有命中构造时惰性。
- 固定非 restricted：`restricted_sleep_blocked` 对 `RemoteBash` 永不生效；
  `sleep` 命令只受权限分级与超时口径约束。
- 命令只在目标工作区的真实文件系统上执行：不存在「目标工作区的对话叠加视图」这一端；
  发起方会话即使归属 Overlay（`isolated`），也不把叠加视图传给目标工作区。
- 不注入 Bash 的 `sed` 读 / 改文件 Reminder（该提醒引导的 `Read` / `Edit` 作用于发起方
  工作区，对已发生在目标工作区的命令不成立）。

### FR-004：中止、并发与失败收敛

- 发起方会话中止时：
  - 若调用尚未发出请求：不向宿主发请求，直接按中断收尾；
  - 若正在等待宿主 / 目标 Core 应答：发起方 Core 停止等待并发出
    `CoreEvent.crossWorkspaceRemoteBashCancelRequested`（`sessionId`、`targetWorkspaceId`、
    `executionId`），宿主解析目标工作区后向目标 Connection 发
    `UiEvent.remoteBashCancelRequested`（`executionId`）；目标 Core 置位该执行的取消标记并
    终止进程树。
  - 发起方工具结果按 Bash 被中止的形态收尾（追加 `Command was interrupted`、退出码 130），
    随后走既有查询中止收尾路径。
  - 目标工作区不可达 / 请求已结束时取消事件记录日志并丢弃；未知或重复的 `executionId`
    取消是幂等的 no-op；迟到的执行应答不再影响已中止的发起方工具调用。
- 目标执行失败（shell 启动失败、PATH 解析失败、`cwd` 非法、目标 Connection 在中途关闭 /
  Core 链路断开）一律转为点名原因的工具错误，不挂起等待。
- 并发：每次调用有独立 `executionId`，结果与取消互不串扰；同一批工具里 `RemoteBash` 的
  并发安全判定与 Bash 相同（`is_read_only_command` 为真时可与相邻工具并行，否则串行）。
- 目标工作区在命令运行期间被关闭：发起方按目标不可用错误收敛（若发起方已先中止则按
  中断形态收敛）。

### FR-005：权限与角色

- `RemoteBash` 的权限判定在发起方 Core 执行、发送请求之前完成，规则与 Bash 一致但不含
  `restricted` 闸门：
  - 只读命令（同一 `is_read_only_command`）：允许，不弹确认框；
  - 其余命令：进入 `ask`，由 `agentMode` 加工——`manual` 保持询问，`risk` 对破坏性命令与
    detach 逃生询问、其余非只读放行，`auto` 放行；
  - 确认文案展示目标工作区身份与命令；破坏性命令 / detach 逃生使用与 Bash 相同的 ⚠️ 文案
    与「允许执行 / 拒绝」选项；
  - 入参非法（命令 / target 缺失或非法）直接拒绝，不弹确认框，也不发宿主请求。
- `is_concurrency_safe` 与 Bash 同口径（按命令是否为只读判定）。
- 角色白名单：Explorer 角色的工具白名单不含 `RemoteBash`；Master 与普通会话在 Electron
  宿主上含 `RemoteBash`。`Transfer` 与 `Agent` 的既有角色绑定不变。

### FR-006：宿主能力位与 Electron-only 工具清单

- `hostEnvironmentProvided` 新增必选字段 `crossWorkspaceRemoteBash: boolean`：Electron 为
  true，VS Code 为 false，TUI / PyCharm 为 false（旧宿主缺字段按 false 处理）。
  `bootstrapCore` 的启动选项同步增加该必选字段。
- `crossWorkspaceTransfer` 的语义改为同时约束工具暴露与执行：能力位为假时，`Transfer`
  不再进入会话工具定义与系统提示词；Electron 为 true 时照常注入并可执行。
- `crossWorkspaceRemoteBash` 同时约束 `RemoteBash` 的暴露与执行：
  - Electron（true）：`RemoteBash` 与 `Transfer` 都进入普通会话与 Master 子代理的工具清单
    与提示词，执行可用；
  - VS Code / TUI / PyCharm（false 或缺省）：两个工具都不出现在工具清单与系统提示词中；
    若模型仍构造同名调用，执行侧返回「当前宿主不支持」的工具错误（`current host does not
    support cross-workspace remote bash` / `current host does not support cross-workspace
    transfer`），不发生任何命令执行或文件传输。
- 能力位按宿主进程固定，不在会话中途变更；同一会话内的工具清单保持稳定。Core 只读能力
  位，不做宿主类型嗅探。

### FR-007：提示词与 `@` reminder

- Electron 宿主的系统提示词在 `## Tool Details` 中按工具是否存在选择拼接：`### Transfer`
  仅在 `Transfer` 存在时出现；新增 `### RemoteBash` 段仅在 `RemoteBash` 存在时出现。
  非 Electron 宿主的提示词不再包含这两个工具的说明段，提示词与工具清单保持同步。
- `### RemoteBash` 段说明：在另一个已打开工作区执行 shell 命令并返回结果；参数
  `command` / `description` / `target` / `cwd` / `detach`；`target` 必填且必须指向另一
  已打开工作区；能力与 Bash 一致但固定不受 Bash 的 restricted 闸门约束（不列出
  `restricted` 入参）。
- `@` 工作区命令的 reminder（`build_mention_reminder`）修订为同时覆盖 `Agent` 与
  `RemoteBash`：
  - 仍以 `<Reminder>` 包装、正文全英文、注入位置在用户消息之后且用户消息原文不变；
  - 点名 `target="<身份>"`、`Agent` 工具（把任务派给该工作区的子代理）与 `RemoteBash`
    工具（在该工作区执行 shell 命令并返回结果）；
  - 保留「理解用户意图后自主决定」口径，不强制调用、不禁止在当前工作区完成；
  - 仅当宿主支持跨工作区代理时注入；宿主同时支持 `RemoteBash` 时补充后者描述，仅有
    `Agent` 能力时保持只描述 `Agent` 的降级形态。
- `core-rs/fixtures/systemPrompt.json` 与静态提示词对照表同步更新（加入 `RemoteBash`
  工具定义与详情段、`Transfer` 详情段的条件语义）。

### FR-008：工具卡片与确认框呈现

- 消息区的 `RemoteBash` 卡片沿用 Bash 卡片的输出呈现（命令、描述、复制、ANSI 渲染、
  折叠 / 展开、持久化输出解析），并展示目标工作区身份；不再提供 Bash 卡片的「转后台」
  按钮（`RemoteBash` 无后台转换能力）。
- 卡片状态与 Bash 同形：运行中 / 成功 / 失败；失败态显示工具返回的错误原文；历史会话
  重开时只从工具入参与结果文本重建（目标身份来自 `args.target`，不依赖额外会话状态）。
- 权限确认框展示目标工作区身份与命令；破坏性 / detach 逃生的警告形态与 Bash 一致。
- 用户可见文案走 webview i18n（`zh` / `en`）。

## 边界与错误路径

- `command` / `description` / `target` 缺失、空串、纯空白，或 `command` 超过 10000 字符：
  入参错误，不向宿主发请求。
- `target` 与 `Agent.target` 同格式：未命中、歧义、等于发起工作区、目标未就绪均按 FR-002
  的错误文案返回，任一情况零执行。
- 目标工作区在调用前已关闭、或执行中 Connection 关闭 / Core 退出：工具错误点名目标不可用；
  不自动重新打开工作区。
- 目标 `cwd` 不存在 / 不是目录 / 无权限：工具错误，不启动 shell。
- 目标 shell 启动失败、PATH 解析失败：工具错误点名原因。
- 超时：终止进程树，返回超时失败（退出码 124）；不自动转后台。
- 会话中止：取消事件按 FR-004 路由；目标进程树被终止；重复 / 迟到取消幂等；取消时目标
  不可达记录日志。`detach: true` 且命令已自我脱离时，被终止的是受管理的 shell 进程树，
  已脱离的孙进程是否存活与 Bash detach 同口径（不追踪）。
- 非 Electron 宿主：`Transfer` / `RemoteBash` 不在工具清单与提示词中；直接调用返回宿主
  不支持错误，零副作用。旧宿主缺 `crossWorkspaceRemoteBash` 字段按 false。
- 目标工作区为 SSH：复用既有 Connection 的 daemon 链路，不新增端口与凭证；链路断开按
  目标不可用错误收敛。
- 发起方会话是 Overlay 归属：不改变目标工作区真实磁盘语义；目标工作区执行不读写发起方
  叠加视图。
- 结果输出极大：先按既有上限裁剪并落持久化文件（位于发起方 Core 数据目录），再进模型
  上下文与 UI。

## 非目标

- 在 VS Code / TUI / PyCharm 宿主提供 `Transfer` 或 `RemoteBash`。
- `RemoteBash` 的后台执行：`run_in_background`、前台超时自动转后台、手工转后台、跨工作区
  后台任务完成通知与周期提醒、执行进度流式上报（本工具只做一次请求-响应，目标执行完成后
  返回结果）。
- `RemoteBash` 同工作区执行：`target` 缺省 / 等于当前工作区一律报错，同工作区请用 Bash。
- 修改 Bash 的 `restricted` 参数及其睡眠闸门行为。
- 修改 `Transfer` 的传输语义、卡片与提示词简详形态（本次只收紧宿主范围）。
- 在目标工作区叠加视图（Overlay 对话）里执行 RemoteBash 命令，或把发起方叠加视图带过去。
- 跨实例工作区发现、自动打开未打开的工作区、新增 SSH 认证方式或跨机器路径翻译。
- 持久化远程任务注册表、断线重连后续跑命令。

## 对需求基线的影响

- 新增 **US-82 `RemoteBash` 跨工作区命令执行**，落在
  [tools.md EP-7](../../docs/features/user-stories/tools.md#ep-7-工具与技能)：以工作区
  代理身份指定另一个已打开工作区（本机或 SSH），在该工作区执行 shell 命令并返回结果；
  工具只在 Electron 宿主出现，固定非 restricted，无后台任务。
- 修改 [US-57](../../docs/features/user-stories/desktop.md#us-57--工作区补全与提醒注入)
  验收 3：`@` reminder 同时点名 `Agent` 与 `RemoteBash`；修改
  [US-60](../../docs/features/user-stories/desktop.md#us-60-跨工作区文件传输) 验收 4：
  `Transfer` 只在 Electron 宿主注入与生效。
- e2e 落点：`e2e/electron/crossWorkspaceRemoteBash.spec.ts`（本地↔本地往返、目标解析错误、
  中止、卡片与 `@` reminder）；`e2e/electron/remoteSshExecution.spec.ts`（本地↔真实 SSH
  工作区的往返，沿用 `electron-ssh` 车道）。US-82 登记进
  [user-stories.md 附录](../../docs/features/user-stories.md#附录us-与-e2e-场景用例映射)。
- 新增特性文档 `docs/features/cross-workspace-remote-bash.md` 并登记进
  [docs/README.md 地图](../../docs/README.md#地图)；事件词汇表、`UiRequest` 清单与
  `onCoreEvents` 数量由 docsLint 对照同步。

## 追溯矩阵

| 需求 | 实现落点 | 测试落点 | 覆盖 |
| --- | --- | --- | --- |
| FR-001 | `core-rs/src/tools.rs`（definitions / execute / validate_input）、`core-rs/src/tool_input.rs`（remote_bash_fields）、`core-rs/fixtures/toolSchema.json` | `core-rs/src/tools_remote_bash_tests.rs`（schema 与入参校验矩阵）、`core-rs/src/tools_parity_tests.rs` | 自动 |
| FR-002 | `src/shared/AssistantEventBus.ts`（CoreRequest / UiRequest）、`src/host/WebViewUI.ts`（requestCrossWorkspaceRemoteBash）、`src/host/crossWorkspaceRouting.ts`、`core-rs/src/engine/` 的 RemoteBash 钩子 | `src/test/crossWorkspaceRemoteBash.test.ts`、`core-rs/src/engine_cross_workspace_tests.rs`、`e2e/electron/crossWorkspaceRemoteBash.spec.ts` | 自动 |
| FR-003 | `core-rs/src/tools/bash.rs`（共享前台执行 / 超时 / detach 闸门）、`core-rs/src/ui_request.rs`（remoteBashRequested 应答）、`core-rs/src/frame_loop.rs`（慢请求） | `core-rs/src/tools_remote_bash_tests.rs`、`core-rs/src/main_tests.rs` | 自动 |
| FR-004 | `core-rs/src/ui_event.rs`（remoteBashCancelRequested）、`core-rs/src/engine/` 取消事件、`src/host/WebViewUI.ts`（取消路由） | `core-rs/src/tools_remote_bash_tests.rs`、`core-rs/src/main_tests.rs`、`src/test/crossWorkspaceRemoteBash.test.ts` | 自动 |
| FR-005 | `core-rs/src/permission.rs`（RemoteBash 分支、is_operation_risky / is_detach_escape / ask_message / ask_choices）、`core-rs/src/tools.rs`（is_concurrency_safe） | `core-rs/src/permission_tests.rs`、`core-rs/src/tools_remote_bash_tests.rs` | 自动 |
| FR-006 | `src/shared/AssistantEventBus.ts`、`src/host/bootstrapCore.ts`、`src/extension.ts`、`electron/main.ts`、`tui-rs/src/host.rs`、`pycharm-plugin/src/main/kotlin/pycharm/host/PanelController.kt`、`core-rs/src/config.rs`、`core-rs/src/engine/query_loop.rs` | `src/test/bootstrapWiring.test.ts`、`core-rs/src/main_tests.rs`、`core-rs/src/prompt_tests.rs`、`core-rs/src/tools_agent_transfer_tests.rs` | 自动 |
| FR-007 | `core-rs/src/prompt.rs`（RemoteBash 段、Transfer 条件段）、`core-rs/src/engine/command.rs`（build_mention_reminder）、`core-rs/fixtures/systemPrompt.json` | `core-rs/src/prompt_tests.rs`、`core-rs/src/engine_runtime_mention_tests.rs` | 自动 |
| FR-008 | `src/webview/tools/RemoteBash.tsx`、`src/webview/messages/itemParts.ts`、`src/webview/tools/index.ts`、`src/webview/i18n/zh.ts` / `en.ts` | `src/test/remoteBashCard.test.ts`、`e2e/electron/crossWorkspaceRemoteBash.spec.ts` | 自动 |

## 待澄清

（无）

## 收敛记录

- 已满足：
  - FR-001 / AC-1～AC-2 → `core-rs/src/tools.rs` 的 `definitions` / `execute` / `validate_input` / `is_concurrency_safe`；`core-rs/src/tool_input.rs` 的 `remote_bash_fields`；`core-rs/src/tools/remote_bash.rs` 的 `validate_remote_bash_input`；测试 `core-rs/src/tools_remote_bash_tests.rs` 的 `remote_bash_definition_position_and_schema` / `remote_bash_input_validation_matrix` 与 `core-rs/src/tools_parity_tests.rs`。
  - FR-002 / AC-3～AC-6 → `core-rs/src/engine/subagent.rs` 的 `remote_bash_hook`；`src/host/WebViewUI.ts` 的 `requestCrossWorkspaceRemoteBash`；`src/host/crossWorkspaceRouting.ts`；测试 `core-rs/src/engine_cross_workspace_tests.rs` 的 `remote_bash_hook_roundtrip_and_cancel`、`src/test/crossWorkspaceRemoteBash.test.ts`（14 项解析 / 路由 / 取消）、`e2e/electron/crossWorkspaceRemoteBash.spec.ts` 3 项实跑通过；真实 SSH 用例已新增于 `e2e/electron/remoteSshExecution.spec.ts`。
  - FR-003 / AC-7～AC-12 → `core-rs/src/tools/remote_bash.rs` 的 `execute_remote_bash_request` / `execute_foreground_command`；`core-rs/src/ui_request.rs` 的 `remoteBashRequested` 分支；`core-rs/src/frame_loop.rs` 慢请求分流；测试 `execute_remote_bash_request_runs_in_target_workspace` / `execute_remote_bash_request_cancel_and_timeout_paths` / `remote_bash_is_fixed_non_restricted_and_gates_detach` / `remote_bash_ignores_origin_overlay_and_sed_reminder` 与 `core-rs/src/main_tests.rs` 的 `remote_bash_ui_request_and_cancel_event`。
  - FR-004 / AC-13～AC-14 → `core-rs/src/engine.rs` 的 `remote_bash_cancels` / `cancel_remote_bash`；`core-rs/src/engine/subagent.rs` 取消事件；`core-rs/src/ui_event.rs` 的 `remoteBashCancelRequested` 分支；`src/host/WebViewUI.ts` 的 `onCrossWorkspaceRemoteBashCancelRequested`；测试 `remote_bash_hook_roundtrip_and_cancel`、`remote_bash_ui_request_and_cancel_event`、`src/test/crossWorkspaceRemoteBash.test.ts` 取消路由。
  - FR-005 / AC-15～AC-16 → `core-rs/src/permission.rs` 的 `RemoteBash` 分支 / `is_operation_risky` / `is_detach_escape` / `ask_message` / `ask_choices`；`core-rs/src/tools.rs` 并发安全；测试 `remote_bash_permission_matrix`（含 Explorer 白名单断言）。
  - FR-006 / AC-17～AC-19 → `core-rs/src/config.rs` / `core-rs/src/ui_event.rs` / `core-rs/src/engine/query_loop.rs` / `core-rs/src/prompt.rs`；`src/shared/AssistantEventBus.ts` / `src/host/bootstrapCore.ts` / `src/extension.ts` / `electron/main.ts` / TUI / PyCharm 发送点；测试 `src/test/bootstrapWiring.test.ts`、`transfer_and_remote_bash_follow_host_capabilities`、`host_environment_event_populates_config`。
  - FR-007 / AC-20～AC-22 → `core-rs/src/prompt.rs` 的 `REMOTE_BASH_DETAILS` / `tool_usage_section`；`core-rs/src/engine/command.rs` 的 `build_mention_reminder`；`core-rs/fixtures/systemPrompt.json`；测试 `remote_bash_details_follow_tool_presence`、`system_prompt_static_text_matches_the_shared_table`、`mention_reminder_names_target_and_agent_tool`、e2e `@` reminder 用例。
  - FR-008 / AC-23～AC-24 → `src/webview/remoteBashCard.ts`、`src/webview/tools/Bash.tsx`、`src/webview/tools/RemoteBash.tsx`、`src/webview/messages/itemParts.ts`、i18n；测试 `src/test/remoteBashCard.test.ts`、e2e 卡片目标身份与无「转后台」按钮断言。
  - 验证：`npm run check-types`、`npm run check-types:e2e`、`npm run lint`、`npm run fmt:rust:check`、`npm run test:unit`（156 通过 / 0 失败 / 2 环境跳过）、`npm run build:core:host && npm run test:core`（exit 0）、`npm run test:unit -- docs-lint` 全绿；`npm run test:e2e:electron -- crossWorkspaceRemoteBash`（3 passed）。
- 偏差：
  - US-82 落在 `docs/features/user-stories/tools.md`（EP-7 工具与技能）而非 `desktop.md` EP-9：`desktop.md` 原已 498 行，追加会越过 500 行上限；已同步修订本 spec 的「影响基线」与「对需求基线的影响」，并在 `docs/features/user-stories.md` 目录与附录登记。
- 未做：
  - 无阻塞项。唯一未在本机实跑的是 `e2e/electron/remoteSshExecution.spec.ts` 新增的 US-82 真实 SSH 用例（本机无 `e2e/environments.json` 远端环境），已通过 `npm run check-types:e2e`，由 CI `electron-ssh` 车道执行。
