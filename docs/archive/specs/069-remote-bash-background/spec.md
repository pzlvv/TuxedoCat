---
status: 已收敛
---

# 改动规格：RemoteBash 的自动 / 手动转后台机制

为 `RemoteBash` 补上与 Bash 同形的自动 / 手动转后台能力：前台执行在超时或通知驱动下
自动转入后台，用户在工具卡片上点击「转后台」时手动转入后台。转入后台后，任务纳入发起方
会话的后台任务事实、完成通知、周期 / 兜底提醒、压缩清单与中止链；目标工作区 Core 负责把
命令跑完或取消，前台超时由发起方 Core 掌握。显式 `run_in_background` 入参与后台运行期间
的增量输出流式上报不在本次范围。

## 影响基线

| 基线文档 | 章节 | 变更 | 说明 |
| --- | --- | --- | --- |
| [docs/features/cross-workspace-remote-bash.md](../../docs/features/cross-workspace-remote-bash.md) | [用户场景与验收标准](../../docs/features/cross-workspace-remote-bash.md#用户场景与验收标准) / [功能需求](../../docs/features/cross-workspace-remote-bash.md#功能需求) / [行为规格](../../docs/features/cross-workspace-remote-bash.md#行为规格) / [边界与错误路径](../../docs/features/cross-workspace-remote-bash.md#边界与错误路径) / [非目标](../../docs/features/cross-workspace-remote-bash.md#非目标) / [追溯矩阵](../../docs/features/cross-workspace-remote-bash.md#追溯矩阵) | 修改 | 新增自动 / 手动转后台与后台任务生命周期、提醒、中止语义；超时从「终止并报 124」改为转入后台；卡片恢复「转后台」按钮；结果契约去掉 `timedOut`；非目标保留 `run_in_background` 与增量输出流式上报两项 |
| [docs/features/background-bash.md](../../docs/features/background-bash.md) | [第 2 节](../../docs/features/background-bash.md#2-功能需求) | 修改 | 说明 RemoteBash 复用同一套后台任务注册 / 完成通知 / 提醒 / 中止机制，差异（无 pid / kill 命令、无运行中输出预览）指向 RemoteBash 规格 |
| [docs/architecture/events.md](../../docs/architecture/events.md) | [第 2.2 节](../../docs/architecture/events.md#22-corerequestcore--ui请求-响应) / [第 2.3 节](../../docs/architecture/events.md#23-uieventui--core单向) | 修改 | `crossWorkspaceRemoteBashRequested` 结果去掉 `timedOut`；`bashBackgroundRequested` 的触发点与消费方覆盖 RemoteBash 卡片 |
| [docs/core/standalone-core.md](../../docs/core/standalone-core.md) | [第 4 节](../../docs/core/standalone-core.md#4-契约) | 修改 | `remoteBashRequested` 在目标 Core 上不再自行超时，执行到结束或取消；结果去掉 `timedOut` |
| [docs/core/session-runtime.md](../../docs/core/session-runtime.md) | [第 1 节](../../docs/core/session-runtime.md#1-来源与调用点) / [第 2 节](../../docs/core/session-runtime.md#2-对外快照) | 修改 | `backgroundRunning` / `backgroundTasks` / 两类后台提醒的来源覆盖 RemoteBash 后台任务 |
| [docs/features/abort-button.md](../../docs/features/abort-button.md) | [第 2 节](../../docs/features/abort-button.md#2-功能需求) | 修改 | 「后台任务」范围扩到 RemoteBash 后台任务：黄色 / 红色判据、悬停明细与中止范围共用同一份事实 |
| [docs/features/compaction.md](../../docs/features/compaction.md) | [第 2 节](../../docs/features/compaction.md#2-功能需求) | 修改 | FR-006 的运行中后台任务章节包含 RemoteBash 后台任务（taskId / 描述 / 命令） |
| [docs/features/user-stories/tools.md](../../docs/features/user-stories/tools.md) | [EP-7 工具与技能](../../docs/features/user-stories/tools.md#ep-7-工具与技能) | 修改 | US-45 的「转后台」入口覆盖 RemoteBash 卡片；US-82 验收补自动 / 手动转后台与后台任务生命周期 |
| [docs/features/user-stories.md](../../docs/features/user-stories.md) | [附录：US 与 e2e 场景用例映射](../../docs/features/user-stories.md#附录us-与-e2e-场景用例映射) | 修改 | 更新 `crossWorkspaceRemoteBash.spec.ts` 覆盖的后台化场景说明 |

## 用户场景与验收标准

- 场景 1：前台执行自动转入后台
  - **AC-1**（FR-001）：GIVEN 目标工作区上的前台 `RemoteBash` 超过前台死线（默认 60 秒；命令含 `sleep` 时按总时长后移）仍在运行 WHEN 死线到达 THEN 工具成功返回转入后台结果，含 `bg-auto-` 任务 ID、已运行时长与目标工作区身份；目标命令继续执行，不返回超时失败 / 退出码 124，`backgroundRunning` 与 `backgroundTasks` 置位。
  - **AC-2**（FR-001）：GIVEN 同一会话有另一个后台任务完成（或子代理 Reply 投递）且前台 `RemoteBash` 正在运行 WHEN 命令含 `sleep` THEN 立即转入后台；不含 `sleep` 时在已运行不少于 3 秒后转入后台；转入结果进入上下文后不暂停下一轮 LLM 请求。
  - **AC-3**（FR-001）：GIVEN 前台 `RemoteBash` 在死线到达前正常结束 WHEN 目标 Core 返回结果 THEN 按既有前后台结果口径返回（成功 / 非零退出 / 中断），不创建后台任务、不置位后台事实。
  - **AC-4**（FR-001）：GIVEN `RemoteBash` 携带 `detach: true` 且命令未自我脱离、死线到达 WHEN 仍在运行 THEN 仍自动转入后台（与 Bash detach 同口径）。
  - **AC-5**（FR-001）：GIVEN 转后台时无法创建发起方任务输出文件或登记后台任务 WHEN 转换失败 THEN 向目标 Core 发取消请求终止其进程树，工具返回错误，不残留后台事实。
- 场景 2：手动转入后台
  - **AC-6**（FR-002）：GIVEN `RemoteBash` 处于前台运行中 WHEN 渲染消息区工具卡片 THEN 在「复制命令」左侧显示「转后台」按钮（与 Bash 同位置、同图标、同 i18n 标题）；卡片进入任何完成态后按钮消失，重复点击不产生额外效果。
  - **AC-7**（FR-002）：GIVEN 前台 `RemoteBash` 正在运行 WHEN 点击「转后台」 THEN 宿主翻译为既有 `UiEvent.bashBackgroundRequested`，发起方 Core 按 `toolUseId` 命中该次执行并在下一个轮询点转入后台：工具结果为成功、带 `bg-auto-` 任务 ID 与已运行时长，任务登记进后台任务表；下一轮 LLM 请求暂停，队列有消息时由既有入队路径接续，且该任务视为已兜底提醒。
  - **AC-8**（FR-002）：GIVEN 命令已结束 / 已自动转入后台 / 未知 `toolUseId` WHEN 点击或重复点击「转后台」 THEN 发起方 Core 幂等忽略，不补发工具结果、不新增后台任务、不置位后台事实。
- 场景 3：后台任务生命周期与完成通知
  - **AC-9**（FR-003）：GIVEN 一次前台 `RemoteBash` 已转入后台 WHEN 查看会话运行时快照 THEN `backgroundRunning` 为真、`backgroundTasks` 按注册序包含该任务的 `taskId` / `description` / `command` / `startedAt`；与本地 Bash 后台任务混合时按同一注册序排列；abort 按钮三态与悬停明细覆盖该任务及其已执行时间。
  - **AC-10**（FR-003）：GIVEN 后台 `RemoteBash` 在目标工作区执行完成 WHEN 目标 Core 返回结果 THEN 发起方 Core 把完整输出写入发起方 Core 的任务输出文件、移除运行中记录并同步 `backgroundRunning`、向发起方会话注入既有「Background task completed」完成通知（含任务 ID、描述、耗时、目标工作区身份、退出码与输出前 500 字符预览）；空闲会话被通知唤醒接续一轮。
  - **AC-11**（FR-003）：GIVEN 后台任务执行目标返回错误或目标工作区关闭 / Core 链路断开 WHEN 收敛 THEN 任务按失败收尾：移除记录、同步后台事实，并注入点名目标和底层原因的失败完成通知；不永久挂起。
  - **AC-12**（FR-003）：GIVEN 压缩开始时本会话有运行中的 RemoteBash 后台任务 WHEN 生成摘要消息 THEN 运行中后台任务章节列出这些任务的 `taskId`、描述与命令（与 Bash 后台任务同一份清单、同一上限与注册序）。
  - **AC-13**（FR-003）：GIVEN 后台命令尚未完成 WHEN 查看转后台工具结果或周期提醒 THEN 不含远程命令的部分输出（目标侧输出仅在完成时随通知 / 输出文件返回）；完成通知输出预览最多 500 字符，完整输出在发起方任务输出文件。
- 场景 4：后台任务提醒
  - **AC-14**（FR-004）：GIVEN RemoteBash 后台任务处于运行中且会话前台空闲 WHEN 周期提醒时钟到达 5 / 15 / 35 / 65 分钟档 THEN 投递包含任务 ID、描述、命令、目标工作区身份、已执行时间的周期提醒；不包含 pid 与 kill 命令、不包含输出预览；提醒文本说明任务完成时会通知、不要轮询。
  - **AC-15**（FR-004）：GIVEN 查询结束时 RemoteBash 后台任务距上次访问满 3 分钟（或命令含 `sleep` 且尚未兜底过）WHEN 投递查询结束兜底提醒 THEN 逐项列出任务 ID、描述、命令与目标工作区身份，不列 pid / kill 命令；由 reminder 拉起的轮次收尾不再接力兜底；手动转后台成功的任务当次即标记已兜底。
  - **AC-16**（FR-004）：GIVEN 会话执行查询或压缩 WHEN 时钟推进 THEN 后台提醒时钟暂停累计，与 Bash 后台任务同一套空闲判定与调度。
- 场景 5：中止、会话关闭与目标不可达
  - **AC-17**（FR-005）：GIVEN 会话前台空闲且仍有 RemoteBash 后台任务 WHEN 用户点击 abort（黄色） THEN 任务先从运行中表移除，再按 `executionId` 向目标工作区发既有取消事件；目标 Core 终止进程树，被中止任务不再向 LLM 注入完成通知，`backgroundRunning` 同步归假。
  - **AC-18**（FR-005）：GIVEN 会话前台有其他查询在跑、同时存在已转入后台的 RemoteBash 任务 WHEN 用户点击 abort（红色） THEN 只中止前台查询，已转入后台的 RemoteBash 任务保持运行（与既有 abort 范围一致）。
  - **AC-19**（FR-005）：GIVEN 只有前台 RemoteBash 在跑 WHEN 用户中止 THEN 按既有前台取消路径发取消事件并返回中断结果，不创建后台任务、不发完成通知。
  - **AC-20**（FR-005）：GIVEN 关闭 / 删除会话时仍有 RemoteBash 后台任务 WHEN 清理链执行 THEN 按 AC-17 同一取消链终止目标进程树并清理后台事实；重复或迟到的取消 / 完成事件幂等。
  - **AC-21**（FR-005）：GIVEN 前台转后台与用户中止同时发生 WHEN 两条路径竞争 THEN 结果收敛为唯一一种：取消胜出则无后台任务、按中断收尾；转换先完成则随后的中止终止该后台任务且不发完成通知；不出现双工具结果或重复通知。
- 场景 6：目标 Core 执行语义、契约与提示词 / 卡片
  - **AC-22**（FR-006）：GIVEN 目标 Core 收到 `UiRequest.remoteBashRequested` WHEN 命令运行超过 60 秒且未收到取消 THEN 目标 Core 不自行超时或杀进程，等待命令自然退出；成功结果为 `{ output, exitCode, canceled }` 或 `{ error }`，契约中不再有 `timedOut` 字段。
  - **AC-23**（FR-006）：GIVEN 目标 Core 收到 `remoteBashCancelRequested` WHEN 命令仍在运行 THEN 终止目标机器上的整个进程树并以 `canceled: true` 返回；命令已结束或 `executionId` 未知时幂等忽略。
  - **AC-24**（FR-007）：GIVEN Electron 宿主组装 `RemoteBash` 的系统提示词段 WHEN 读取 `### RemoteBash` THEN 说明前台长命令可能被自动转入后台、完成后会收到通知（不要用 sleep 轮询）；不列出 `run_in_background` 入参；工具入参 schema 保持不含 `run_in_background`。
  - **AC-25**（FR-007）：GIVEN 后台任务完成通知与既有 Bash 完成通知 WHEN 在消息区渲染 THEN 复用既有后台完成消息卡片；RemoteBash 后台完成卡片可见目标工作区身份与任务描述；前台 `RemoteBash` 卡片的目标身份行与输出折叠行为不变。

## 功能需求

### FR-001：前台执行自动转入后台

- 发起方 Core 负责 `RemoteBash` 的前台死线：取与 Bash 相同的默认值（60 秒；命令含 `sleep`
  时按 `sleep` 总时长后移，见 `default_bash_timeout_ms`）；目标 Core 不自带超时。
- 死线到达且目标命令仍在运行时，把该次执行转为后台任务而不是失败：
  - 在发起方会话注册后台任务（任务 ID 以 `bg-auto-` 开头，沿用 Bash 自动转后台的 ID 前缀）；
  - 工具成功返回转入后台结果，包含任务 ID、已运行时长、目标工作区身份、任务输出文件位置
    与「完成后会通知、不要轮询」提示；不向目标 Core 发取消；
  - 目标命令继续在目标工作区执行，由发起方继续等待结果（见 FR-003）。
- 通知驱动的自动转后台沿用 Bash 的判据：前台 `RemoteBash` 运行期间，同一会话有后台任务
  完成（或子代理 Reply 投递到该会话）时——命令含 `sleep` 立即转换，其余命令在已运行不少于
  3 秒后转换；此路径不暂停下一轮 LLM 请求。
- 转换与正常返回竞态：目标结果在触发条件生效前到达时按前台结果返回，不创建后台任务；
  触发条件先生效则进入后台，后续结果由后台完成路径处理（见 FR-003）。
- `detach: true` 只豁免后台化构造闸门，不豁免前台超时自动转后台（与 Bash detach 同口径）。
- 转换失败（无法在发起方 Core 创建输出文件 / 登记任务）时向目标 Core 发取消事件终止
  目标进程树，并返回工具错误；不残留后台任务或 `backgroundRunning` 事实。
- 自动转后台不注入 `sed` Reminder（沿用 RemoteBash 既有规则）。

### FR-002：手动转入后台

- `RemoteBash` 卡片在前台运行中显示「转后台」按钮：位置、图标与 i18n 标题与 Bash 卡片一致；
  卡片进入完成态后按钮消失。
- 点击发既有 `backgroundBashTool` 消息，宿主翻译为既有
  `UiEvent.bashBackgroundRequested { sessionId, toolUseId }`；发起方 Core 按 `toolUseId`
  在前台 RemoteBash 执行登记表中查找目标执行，置位转换请求标记，由前台等待循环在下一个
  轮询点转入后台。
- 手动转换与 Bash 手工转后台同语义：
  - 工具结果照常进入上下文（成功、`auto_backgrounded` 语义、任务 ID 为 `bg-auto-*`、含
    已运行时长、目标工作区身份与输出文件位置）；
  - 暂停下一轮 LLM 请求：本批工具结果入上下文后不发起新的 LLM 请求，队列有新用户消息 /
    后台完成通知 / reminder 时按既有入队路径接续；
  - 该任务在转换成功时即标记为已兜底提醒，查询结束兜底不为它立刻补提醒。
- 无匹配的前台 RemoteBash（已结束、已自动转入后台、未知 `toolUseId`）时幂等忽略：不补
  工具结果、不创建后台任务、不置位后台事实。

### FR-003：后台任务生命周期与完成通知

- 转入后台后，目标命令在目标工作区继续执行；发起方 Core 继续等待该次
  `crossWorkspaceRemoteBashRequested` 的最终应答，期间不阻塞会话的其它轮次。
- 后台任务登记进发起方会话的**同一份**后台任务事实（与 Bash 共用）：
  - `backgroundRunning` 在至少存在一个运行中 Bash / RemoteBash 后台任务时为真；
  - `backgroundTasks` 快照按注册序列出所有运行中任务（`taskId` / `description` /
    `command` / `startedAt`），RemoteBash 与 Bash 任务混排；
  - abort 按钮的黄色 / 红色判据与悬停运行明细（描述、命令、已执行时间）直接复用这份
    快照，无需新增 UI 概念。
- 输出与落盘：
  - 转入后台时在发起方 Core 的任务输出目录创建该任务的输出文件（与 Bash 后台任务同一
    目录约定，随会话删除 / 空间清理回收）；转后台工具结果给出任务 ID 与输出文件位置；
  - 远程命令运行期间不产出部分输出（没有后台期间的增量流式上报）；目标 Core 返回最终
    结果时把完整输出写入该文件；
  - 完成通知复用既有后台完成通知形态（`Background task completed` 头、`Task:` /
    `Description:` / `Duration:` / 可选 `Output (first 500 chars):`），并带目标工作区
    身份；输出预览最多 500 字符，完整输出留在任务输出文件。
- 完成收敛：
  - 任务记录仍在运行中表时：写入输出文件、移除记录、同步 `backgroundRunning`，并向
    发起方会话注入完成通知（空闲时唤醒消费循环接续一轮）；
  - 任务记录已被中止路径移除时：丢弃结果与输出，不发完成通知（与 Bash 后台任务一致）；
  - 目标返回错误或目标工作区关闭 / Core 链路不可达：按失败后台任务收敛——移除记录、
    同步后台事实、注入点名目标身份与底层原因的失败通知；
  - 完成 / 失败 / 中止对同一任务只生效一次，迟到或重复应答幂等丢弃。
- 压缩：运行中后台任务章节按压缩开始时注册表现算，RemoteBash 后台任务与 Bash 后台任务
  同列（`taskId`、描述、命令），沿用同一上限与注册序。

### FR-004：后台任务提醒

- RemoteBash 后台任务与 Bash 后台任务共用周期提醒与查询结束兜底提醒的调度、门槛与
  接续机制：
  - 周期提醒档位（5 / 10 / 20 / 30 分钟后每 30 分钟）、只在会话前台空闲时累计、查询 /
    压缩期间暂停累计；
  - 查询结束兜底门槛（距上次访问满 3 分钟，或命令含 `sleep` 且未兜底过）、reminder 拉起
    的轮次收尾不接力兜底、手工转后台成功时任务预置已兜底。
- 提醒文案对 RemoteBash 后台任务：
  - 包含任务 ID、描述、命令、目标工作区身份与已执行时间；
  - **不含** pid 与 kill 命令（发起方 Core 不持有目标机器 pid；停止方式为用户中止会话 /
    关闭会话）；
  - 运行中不含远程输出预览（没有部分输出来源），提示完成时会收到通知、不要轮询。
- 周期提醒与兜底提醒共用同一个任务快照与时钟表；一个会话中混有 Bash / RemoteBash 后台
  任务时按同一注册序列出。

### FR-005：中止、会话关闭与目标不可达

- 中止后台任务的既有入口（前台空闲时点击 abort、关闭 / 删除会话的清理链）覆盖 RemoteBash
  后台任务：
  - 先从运行中表移除任务并同步后台事实，再按 `executionId` 发出既有
    `CoreEvent.crossWorkspaceRemoteBashCancelRequested`（宿主路由为既有
    `UiEvent.remoteBashCancelRequested`）；
  - 目标 Core 置位取消标记并终止目标机器上的进程树；被中止任务不再注入完成通知。
- 中止范围沿用既有 abort 三段判定：前台有工作时点击 abort 只中止前台（不杀已转入后台
  的 RemoteBash 任务）；前台无工作时中止全部后台任务（含 RemoteBash）与子代理。
- 仅前台 RemoteBash 在跑时中止：按既有前台取消路径收尾（发取消事件、返回中断结果），
  不创建后台任务、不发完成通知。
- 前台转后台与中止并发：同一执行只有一次状态转换。取消先到则按中断收尾且无任务；转换
  先完成则后续中止清理该后台任务且不发完成通知。
- 目标工作区在后台运行期间关闭 / 连接断开：后台任务按 FR-003 失败收敛并通知；目标取消
  与完成事件重复 / 迟到一律幂等。
- `detach: true` 且命令已自我脱离时，被终止的是受管理的目标 shell 进程树；已脱离的孙进程
  不被追踪（与 Bash detach 同口径）。

### FR-006：目标 Core 执行语义与结果契约

- 目标 Core 的 `UiRequest.remoteBashRequested` 不再自行计时或超时：命令一直执行到自然
  退出或被 `UiEvent.remoteBashCancelRequested` 取消；取消时终止整个进程树并返回
  `canceled: true`。
- 结果契约改为：成功 `{ output, exitCode, canceled }`，失败 `{ error }`；从
  `CoreRequestResultMap.crossWorkspaceRemoteBashRequested` 与
  `UiRequestResultMap.remoteBashRequested` 中移除 `timedOut` 字段（请求载荷不变，不新增
  总线事件 / 事件成员）。
- 前台死线只由发起方 Core 计算与触发；目标 Core 不因耗时杀命令。其余执行语义（shell /
  PATH / `cwd` / 输出拼装 / `detach` 闸门 / 非 restricted）保持不变。

### FR-007：提示词与工具卡片

- `### RemoteBash` 提示词段补充后台化说明：前台长命令可能被自动转入后台，后台任务完成时
  会收到通知，不要用 `sleep` 轮询；不列出 `run_in_background` 入参（该入参不在本次范围）。
- `RemoteBash` 工具入参 schema 不变（无 `run_in_background`、无 `restricted`）。
- 工具卡片：
  - 运行中的 `RemoteBash` 卡片显示与 Bash 相同的「转后台」按钮；
  - 目标工作区身份行、命令 / 描述 / 输出折叠 / ANSI / 持久化输出行为保持不变；
  - 后台任务的完成通知复用既有后台完成消息卡片；RemoteBash 后台完成通知中可见目标工作区
    身份，且卡片与通知不依赖额外会话状态（历史重开可重建）。

## 边界与错误路径

- 前台死线到达与正常完成同时发生：以已产出结果的路径为准；不得既返回前台结果又创建
  后台任务。
- 手动点击与自动触发 / 正常完成同时发生：同一执行只转换一次，后续触发为目标状态 no-op。
- 转后台失败（输出文件创建失败 / 任务登记失败）：取消目标进程树并返回工具错误，不残留
  后台事实。
- 后台任务目标返回错误（shell 启动失败、`cwd` 非法在启动前已拒绝、执行中链路断开）：
  失败通知点名目标身份与原因；不挂起、不重复通知。
- 后台任务被中止后收到目标完成 / 取消应答：记录已移除，丢弃输出与通知，不复活任务。
- 目标 Core 在后台任务运行期间退出 / 目标工作区关闭：失败收敛；目标 Core 重启后不恢复
  旧任务（非目标）。
- 后台输出文件很小 / 为空：完成通知省略 `Output` 段（与 Bash 相同）；非空最多预览前 500
  字符，完整内容在输出文件。
- 后台任务提示文案中不含 pid / kill 命令；不要生成会在发起方机器上误杀进程的命令。
- 后台任务运行时原输出文件尚无内容：周期提醒 / 兜底提醒不渲染输出预览；完成时写入完整
  输出。
- 并发多任务（本地 Bash + RemoteBash、多个 RemoteBash）：各自独立任务 ID、时钟、取消
  标记与完成通知，互不串扰。
- 后台期间 `detach: true` 的已脱离孙进程不随取消死亡（与 Bash detach 同口径）。
- 非 Electron 宿主：`RemoteBash` 仍不在清单与提示词（既有能力边界不变）。
- 历史会话重开：`backgroundTasks` 为进程内运行时事实，Core 重启后为空（与 Bash 后台任务
  一致）；转后台的工具结果与输出文件保留在磁盘。

## 非目标

- 显式 `run_in_background: true` 入参（本次只做在跑前台命令的自动 / 手动转后台；如需
  从一开始就后台运行另行开 spec）。
- 远程后台任务运行期间的增量输出流式上报、实时输出预览或进度百分比；周期 / 兜底提醒
  不含部分输出。
- 在发起方展示 / 操作目标机器 pid，或为模型提供按 pid kill 单个远程后台任务的命令；
  停止 RemoteBash 后台任务走会话中止 / 关闭清理链。
- RemoteBash 后台任务的跨 Core 重启持久化、宿主重连续跑、目标 Core 崩溃后的自动重连与
  重认领。
- 修改 Bash 的 `run_in_background`、自动 / 手动转后台、提醒或 `restricted` / `detach`
  语义；修改 `@` reminder 文案。
- 在目标工作区内为 RemoteBash 后台任务提供独立任务面板或目标端任务清单。
- VS Code / TUI / PyCharm 宿主提供 RemoteBash。

## 对需求基线的影响

- 不新增 US：扩展既有 [US-82](../../docs/features/user-stories/tools.md#us-82-remotebash-跨工作区命令执行)
  验收（超时自动转后台、手动转后台、后台任务事实 / 通知 / 提醒 / 中止），并扩展
  [US-45](../../docs/features/user-stories/tools.md#us-45-命令转入后台)的「转后台」卡片入口
  覆盖 RemoteBash。
- e2e 落点：扩展 `e2e/electron/crossWorkspaceRemoteBash.spec.ts`（运行中卡片的「转后台」
  按钮、手动转后台后的后台任务事实与完成通知）；超时 / 通知驱动自动转后台与提醒由 Core
  单测覆盖（不依赖等待 60 秒真实超时）。真实 SSH 后台化复用同一链路，由
  `electron-ssh` 车道既有用例环境覆盖或登记豁免。
- 更新 `docs/features/user-stories.md` 附录中 `crossWorkspaceRemoteBash.spec.ts` 的覆盖
  说明；事件表 / 契约结果说明与 session-runtime / abort-button / compaction 的后台任务
  口径同步。

## 追溯矩阵

| 需求 | 实现落点 | 测试落点 | 覆盖 |
| --- | --- | --- | --- |
| FR-001 | `core-rs/src/engine/subagent.rs` 的 RemoteBash 前台等待与转换；`core-rs/src/tools/remote_bash.rs`；`core-rs/src/bash_task.rs`（后台任务登记 / 输出文件） | `core-rs/src/tools_remote_bash_tests.rs`（超时 / 通知驱动 / 正常完成 / detach / 转换失败）、`core-rs/src/engine_cross_workspace_tests.rs` | 自动 |
| FR-002 | `core-rs/src/tools.rs` 手工转后台登记表；`core-rs/src/ui_event.rs` 的 `bashBackgroundRequested` 分发；`core-rs/src/engine/subagent.rs` 的循环暂停与兜底抑制；`src/webview/remoteBashCard.ts` / `Bash.tsx` | `core-rs/src/tools_remote_bash_tests.rs`（手动转换 / 暂停 / 幂等）、`src/test/remoteBashCard.test.ts`、`e2e/electron/crossWorkspaceRemoteBash.spec.ts` | 自动 |
| FR-003 | `core-rs/src/bash_task.rs`（远程后台任务记录 / 完成 / 失败 / 输出文件）；`core-rs/src/engine/background.rs`；`core-rs/src/compact.rs`（运行中任务章节） | `core-rs/src/tools_remote_bash_tests.rs`、`core-rs/src/bash_task_tests.rs`、`core-rs/src/compact_engine_tests.rs`、`e2e/electron/crossWorkspaceRemoteBash.spec.ts` | 自动 |
| FR-004 | `core-rs/src/engine/background.rs` 的 `tick_background_reminders` / `deliver_background_reminder`；`core-rs/src/engine/command.rs` 的 `background_reminder`；`core-rs/src/bash_task.rs` 的提醒文案构造 | `core-rs/src/engine_cross_workspace_tests.rs`（周期 / 兜底 / 无 pid 无输出预览） | 自动 |
| FR-005 | `core-rs/src/engine/abort.rs` 的 `abort_background_tasks`；`core-rs/src/engine/subagent.rs` 的取消事件；`core-rs/src/ui_event.rs` / `src/host/WebViewUI.ts` 既有取消路由 | `core-rs/src/tools_remote_bash_tests.rs`（中止 / 前台范围 / 竞态 / 目标不可达）、`core-rs/src/engine_cross_workspace_tests.rs` | 自动 |
| FR-006 | `core-rs/src/tools/remote_bash.rs` 的执行器（去掉超时 / 保留取消）；`core-rs/src/ui_request.rs`；`src/shared/AssistantEventBus.ts`（去掉 `timedOut`）；`core-rs/fixtures/eventTypes.json` | `core-rs/src/tools_remote_bash_tests.rs`、`core-rs/src/main_tests.rs`、`src/test/crossWorkspaceRemoteBash.test.ts` | 自动 |
| FR-007 | `core-rs/src/prompt.rs` 的 `REMOTE_BASH_DETAILS`；`src/webview/remoteBashCard.ts`；`src/webview/tools/Bash.tsx`；`src/webview/i18n/zh.ts` / `en.ts` | `core-rs/src/prompt_tests.rs`、`core-rs/src/tools_remote_bash_tests.rs`、`src/test/remoteBashCard.test.ts`、`e2e/electron/crossWorkspaceRemoteBash.spec.ts` | 自动 |

## 待澄清

（无）

## 收敛记录

- 已满足：
  - FR-001 / AC-1～AC-5 → `core-rs/src/engine/subagent.rs` 的 `remote_bash_hook` 前台死线、通知驱动转换（复用 Bash 判据 `should_auto_background`）、detach 不豁免与转换失败取消；`core-rs/src/tools/remote_bash.rs`；`core-rs/src/bash_task.rs` 的 `register_remote_task`；测试 `core-rs/src/engine_cross_workspace_tests.rs` 的 `remote_bash_hook_auto_backgrounds_on_deadline_and_notifies_on_completion` / `remote_bash_hook_notification_driven_backgrounds_sleep_immediately` / `remote_bash_hook_detach_true_still_auto_backgrounds_on_deadline` / `remote_bash_hook_conversion_failure_cancels_target_and_errors`，正常完成由 `remote_bash_hook_roundtrip_and_cancel` 与 `remote_bash_maps_hook_results_to_tool_outcomes` 覆盖。
  - FR-002 / AC-6～AC-8 → `core-rs/src/tools/remote_bash.rs` 复用 `MANUAL_BG` 登记 / 注销，`src/webview/remoteBashCard.ts` 运行中显示「转后台」按钮；测试 `core-rs/src/tools_remote_bash_tests.rs` 的 `remote_bash_background_outcome_pauses_only_when_manual` / `remote_bash_manual_background_registry_roundtrip`、`core-rs/src/engine_cross_workspace_tests.rs` 的 `remote_bash_hook_manual_flag_backgrounds_with_manual_marker`、`src/test/remoteBashCard.test.ts`、e2e `e2e/electron/crossWorkspaceRemoteBash.spec.ts` 的手动转后台用例。
  - FR-003 / AC-9～AC-13 → `core-rs/src/bash_task.rs` 的远程任务记录 / `finish_remote_task` / 完成与失败通知 / 输出文件 / 运行中清单；`core-rs/src/engine/background.rs` 与 `core-rs/src/compact.rs` 复用同一份任务事实；测试 `remote_task_register_finish_notifies_with_target_and_output_file` / `remote_task_failure_notification_names_error_and_target` / `remote_running_tasks_section_lists_target_workspace`、`remote_bash_background_failure_notifies_target_error`、e2e 后台完成通知断言。
  - FR-004 / AC-14～AC-16 → `core-rs/src/bash_task.rs` 的 `build_remote_background_reminder_text`；`core-rs/src/engine/background.rs` 的周期提醒按任务类型分支；`core-rs/src/engine/command.rs` 的查询结束兜底提醒远程任务条目；测试 `remote_reminder_text_omits_pid_kill_and_output_but_names_target`、`remote_bash_background_periodic_reminder_names_target_without_pid_or_output`、`fallback_reminder_for_remote_task_names_target_without_pid_or_kill`；时钟空闲累计与暂停由既有 `engine_context_reminder_tests` 共用路径覆盖。
  - FR-005 / AC-17～AC-21 → `core-rs/src/bash_task.rs` 的 `abort_tasks_for_session` 调用远程任务 `on_kill`；`core-rs/src/engine/subagent.rs` 的取消回调；测试 `remote_task_abort_invokes_kill_callback_and_suppresses_completion`、`remote_bash_background_abort_emits_cancel_and_suppresses_late_notification`、`remote_bash_hook_roundtrip_and_cancel`；前台范围与暂停 / 兜底抑制由既有 `manual_background_pauses_the_loop_until_a_queued_message_arrives` 与 abort 范围测试覆盖。
  - FR-006 / AC-22～AC-23 → `core-rs/src/tools/remote_bash.rs` 的 `execute_foreground_command` 去掉目标超时、`execute_remote_bash_request` 结果去掉 `timedOut`；`src/shared/AssistantEventBus.ts` 与 `src/host/WebViewUI.ts` 同步结果类型；测试 `execute_remote_bash_request_cancel_and_unbounded_run` / `remote_bash_ui_request_and_cancel_event` / `src/test/crossWorkspaceRemoteBash.test.ts`。
  - FR-007 / AC-24～AC-25 → `core-rs/src/prompt.rs` 的 `REMOTE_BASH_DETAILS` 与 `core-rs/fixtures/systemPrompt.json` 同步；`src/webview/remoteBashCard.ts` 与既有完成通知卡片；测试 `core-rs/src/prompt_tests.rs` 的 `remote_bash_details_follow_tool_presence` / `system_prompt_static_text_matches_the_shared_table`、`src/test/remoteBashCard.test.ts`、e2e 四项。
  - 验证：`npm run check-types`、`npm run check-types:e2e`、`npm run lint`、`npm run fmt:rust:check` 全绿；`npm run test:unit`（156 通过 / 0 失败 / 2 环境跳过）；`npm run test:unit -- docs-lint` 通过；`npm run test:core`（1340 passed / 0 failed）；`npm run build:core:host` + `npm run copy-assets` + `npm run build:webview` + `npm run build:electron` 成功；`npm run test:e2e:electron -- crossWorkspaceRemoteBash`（4 passed）。
- 偏差：
  - 无。通知驱动判据直接复用 Bash 的 `should_auto_background`（含 `sleep` 时同会话后台完成 / 子代理 Reply 立即转，其余命令任意后台任务完成后且运行不少于 3 秒转）；as-built FR-003 已按此判据写明。
- 未做：
  - 无阻塞项。真实 SSH 车道未新增后台化 e2e 用例：后端链路与本地完全同路（目标请求 / 取消事件 / 后台任务注册均在发起方 Core），本地 Electron e2e 已覆盖手动转后台与完成通知，真实 SSH 沿用既有 US-82 往返用例与 Core 单测；本机无 `e2e/environments.json` 远端环境，未实跑 `electron-ssh` 车道。
