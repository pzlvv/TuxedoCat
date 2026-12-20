---
owner: pzlvv
last_reviewed: 2026-11-21
---

# 规格：abort 按钮

本规格界定 abort（终止）按钮的状态判定与中止范围：会话运行态如何映射为按钮的
颜色与可用性，以及一次点击中止哪些工作。范围只覆盖「按钮状态」与「中止范围」两件事；
流水灯、托盘状态点读同一份 core 事实但表现不同，不在本规格内。

交叉引用：`sessionRuntime` 深潜见 [docs/core/session-runtime.md](../core/session-runtime.md)；
webview 侧投影见 [docs/hosts/webview-ui.md 第 8 节](../hosts/webview-ui.md#8-abort-按钮读-core-的-sessionruntime不由这里判定)；
「core 描述事实，UI 决定表现」见 [principles.md 第 6 节](../architecture/principles.md#6-core-描述事实ui-决定表现)、
「派生字段从根字段推导」见 [principles.md 第 8 节](../architecture/principles.md#8-契约只写现状派生字段从根字段推导)；
配置归 UI 见 [core-ui-separation.md](../architecture/core-ui-separation.md)。

## 1. 用户场景与验收标准

- 场景 1：运行中终止前台
  - **AC-1**（FR-001）：GIVEN 会话非 spin 且 `queryRunning` 或 `compacting` 为真 WHEN 渲染按钮 THEN 红色且可点
  - **AC-2**（FR-002）：GIVEN 前台有工作 WHEN 点击 abort THEN 只中止前台，该会话的后台任务（Bash / RemoteBash）与子代理保持运行
- 场景 2：收尾中收尾后台
  - **AC-3**（FR-001）：GIVEN 前台无工作且仍有后台任务（Bash / RemoteBash）或非 idle 子代理 WHEN 渲染按钮 THEN 黄色且可点
  - **AC-4**（FR-002）：GIVEN 前台空闲 WHEN 点击 abort THEN 后台任务全部终止（RemoteBash 任务发取消事件终止目标进程树；结果不再通知 LLM）、已登记子代理递归中止
- 场景 3：spin 模式
  - **AC-5**（FR-001）：GIVEN 会话工作模式为 spin 且 SpinLoop 占用消费循环（或仍有后台任务 / 非 idle 子代理）WHEN 渲染按钮 THEN 黄色且可点（`queryRunning` 为真不显示红色）
  - **AC-6**（FR-002）：GIVEN spin 运行中且有运行中的子代理 WHEN 点击 abort THEN 子代理递归中止，SpinLoop 在下一个检查点停下，会话保持 spin；全部停下后按钮回灰
  - **AC-7**（FR-002）：GIVEN 恢复态 spin（没有运行中的 SpinLoop，全部空闲）WHEN 渲染按钮 THEN 灰色不可点；点击入口不存在即「不做任何事」（spin 单向，不退出、输入框保持禁用）
- 场景 4：空闲
  - **AC-8**（FR-001）：GIVEN 全部运行时来源为假 WHEN 渲染按钮 THEN 灰色且不可点，点击无操作（幂等）
- 场景 5：事实与表现分离
  - **AC-9**（FR-003）：GIVEN 同一份根事实快照 WHEN 调 `resolveAbortButtonState` THEN 三态结果唯一，且该纯函数只有一份实现
  - **AC-10**（FR-003）：GIVEN 用户点击 abort WHEN webview 上行消息 THEN 载荷只有 `sessionId`，UI 不携带中止范围字段
- 场景 6：悬停运行明细（specs/019 / specs/054，US-52）
  - **AC-11**（FR-004）：GIVEN 按钮可点（红 / 黄）且有运行中的后台任务 / 子代理 WHEN 悬停按钮满 1 秒 THEN 只读浮层逐项列出任务（描述，与命令不同时附命令）与子代理（创建时描述，递归含下层非空闲者），每条都带已执行时间；两态列出的内容与样式一致
  - **AC-12**（FR-004）：GIVEN 悬停未满 1 秒即移出 WHEN 计时到期 THEN 浮层不出现；GIVEN 浮层已显示 WHEN 指针移出按钮 THEN 浮层保持到 0.3 秒宽限结束才隐藏，宽限内移回按钮或移入浮层则不隐藏；GIVEN 按钮转为灰色、明细清空或切换会话 WHEN 任一发生 THEN 浮层立即隐藏（不等宽限）
  - **AC-13**（FR-004）：GIVEN 灰态或按钮可点但两组明细皆空（前台在跑没有任何后台工作） WHEN 悬停超过 1 秒 THEN 无浮层，按钮保留 native `title`
  - **AC-14**（FR-004）：GIVEN 浮层显示中 WHEN 点击浮层条目 THEN 不产生任何上行消息；GIVEN 指针停在浮层上 WHEN 停留超过 0.3 秒 THEN 浮层保持显示；GIVEN 快照更新到达 THEN 浮层内容跟随刷新、两组皆空即关闭
- 场景 7：被取消的子代理回报创建者
  - **AC-15**（FR-002）：GIVEN 子代理运行中 WHEN 用户 abort 使其停止 THEN 创建者会话收到一条「已被用户取消、不会再 `Reply`」的自动消息（`origin='agent'`、带 From 头），创建者空闲时立刻以它拉起一轮
  - **AC-16**（FR-002）：GIVEN 创建者与其子代理一同被中止 WHEN 取消回报投递 THEN 消息进上下文与消息流，但创建者的 `cancel` 保持置位、`running` 保持假（中止不被自身回报复活）
  - **AC-17**（FR-002）：GIVEN 子代理已调用过 `Reply`、驱动已收尾、或本次是会话关闭 / 删除 / 静默中止 WHEN 收尾 THEN 不发取消回报；同一子代理重复 abort 只回报一次
- 场景 8：悬停明细的时长与远程子代理（specs/054，US-52）
  - **AC-18**（FR-004）：GIVEN 浮层已显示 WHEN 停留 3 秒 THEN 各条目的已执行时间每秒递增一次；GIVEN 浮层隐藏 WHEN 再等待数秒 THEN 不再刷新
  - **AC-19**（FR-004）：GIVEN 发起方只有远程（跨工作区）子代理在跑 WHEN 悬停按钮满 1 秒 THEN 「子代理」组列出它，行内显示描述、目标工作区身份与已执行时间（黄 / 红两态一致）
  - **AC-20**（FR-004）：GIVEN 已执行时长分别为 5 秒 / 65 秒 / 3725 秒 / 93784 秒 WHEN 渲染 THEN 文本分别为 `5秒` / `1分5秒` / `1小时2分5秒` / `1天2小时3分4秒`；全部为零（含时钟偏差钳零）为 `0秒`
  - **AC-21**（FR-004）：GIVEN 条目取不到开始时刻（旧宿主 / 假宿主 / 恢复路径） WHEN 浮层显示 THEN 该条省略时长文本、其余字段照常显示，不出现占位文案

## 2. 功能需求

### FR-001：三态判定

abort 按钮常驻输入区。它的可用性与颜色由**当前会话**的运行时事实决定：

| 状态 | 判据 | 颜色 | 可点 |
| --- | --- | --- | --- |
| 运行中 | 前台有工作：查询在跑或正在压缩（spin 模式除外） | 红色 | 是 |
| 收尾中 | spin 模式且 SpinLoop 占用消费循环（或仍有后台任务 / 非 idle 子代理），或非 spin 且前台无工作但仍有后台任务或非 idle 子代理 | 黄色 | 是 |
| 空闲 | 前台无工作，且无后台任务、无子代理 | 灰色 | 否 |

- 「前台工作」＝ `sessionRuntime` 的 `query` 或 `compacting` 来源为真。压缩会整体替换
  消息数组，与查询同属前台工作，因此同样计入「运行中」。手动压缩的受理也读这一档
  （`Core::foreground_busy`）：前台仍有工作时登记「待压缩」，前台停下即可压，不等
  后台任务与子代理收尾（[compaction.md FR-002](compaction.md#fr-002手动压缩与延后执行)）。
- 「spin 模式」＝ 会话工作模式为 `spin`（`workMode` 事实单独注入
  `resolveAbortButtonState`，runtime 快照不携带），判定**优先于** `queryRunning`。
  spin 期间父会话的消费循环被 SpinLoop 占用，快照里的 `queryRunning` 为真，但跑的
  不是 query engine——`queryRunning` 因此归入黄色档（只用于中止 spin 的子代理），
  不表达「中止查询」。spin 是**单向**模式，但按钮颜色跟随运行时事实：循环结束
  （完成 / 中止 / 失败）与应用重启后从 `meta.json` 恢复出的 spin 会话全部空闲时为
  **灰色**（不可点，等价于「点击不做任何事」）；SpinLoop 在跑或仍有后台任务 /
  非 idle 子代理时保持黄色可点。
- 「后台任务」＝ 该会话有运行中的后台任务（Bash 或 RemoteBash 转后台任务，共用
  `background` 来源与 `backgroundTasks` 清单）。
- 「子代理」＝ 该会话已登记的子代理中存在非 idle 者；判定递归到子代理自身的查询 /
  压缩 / 后台任务 / 下层子代理（与 `idle` 的递归口径一致）。

### FR-002：中止范围

点击 abort 后，宿主向 core 发 `abort` 消息（携带会话 ID），core 翻译为
`UiEvent.abortRequested`。**中止范围由 core 依据该会话的运行时事实决定**，UI 只表达
「用户点了 abort」这一事实，不指定范围：

1. **spin 模式**（父会话没有 query engine）→ 中止运行中的子代理：
   - 已登记子代理递归中止：每个子代理的前台查询、后台任务与下层子代理一并停止；
   - 该会话的后台任务（Bash / RemoteBash）同样终止；RemoteBash 后台任务经取消事件终止目标进程树；
   - 该会话的 `cancel` 一并置位，SpinLoop 在下一个检查点停下；`workMode` 保持
     `spin`（单向模式，不写回 `normal`、不广播退出事件）；
   - 恢复态 spin（没有运行中的 SpinLoop 且完全空闲）不做任何事（幂等）。
   - **spin 子对话不支持 abort**：创建者为 spin 会话的本地子代理，其 abort 按钮
     置灰（子对话视图的判据见 FR-003）；core 收到以它为目标的 `abortRequested`
     按 no-op 处理（幂等）——它的生命周期由 SpinLoop 拥有，单独中止只会触发
     SpinLoop 的无 `Reply` 重试、再起一个新子对话，等效于 abort 失效。要停下它
     只能 abort 整个 spin（上一条的中止范围已递归含它）。
2. **前台有工作**（`query` 或 `compacting`）→ 只中止前台：
   - 置该会话的中止标记，使正在消费的查询与后续新建的 LLM 请求立即失效；
   - 被中止的会话本身若是子代理，同样向创建者回报取消（前台已停、不会再有 `Reply`）；
   - 丢弃尚未消费的排队用户消息、后台任务完成通知与过期 reminder；
   - 中止当前活动的 LLM 请求。
   - 该会话的后台任务（Bash / RemoteBash）与子代理**保持运行**。
3. **前台无工作，但仍有后台任务或子代理** → 中止它们：
   - 该会话的后台任务全部终止（RemoteBash 任务发取消事件终止目标进程树），被中止任务的结果不再通知 LLM；
   - 已登记子代理递归中止：每个子代理的前台查询、后台任务与下层子代理一并停止；
   - 被中止的子代理向创建者回报一条「已被用户取消、不会再 `Reply`」的自动消息
     （`origin='agent'`，落盘 / 进上下文 / 上消息流）；创建者空闲时立刻拉起一轮，
     创建者自身也在本次中止范围内时只落上下文与消息流，不拉起新一轮。
     已调用过 `Reply` 或驱动已收尾的子代理不再回报；会话关闭 / 删除与静默中止
     不是用户取消，不回报。跨工作区子代理由运行它的 Core 经
     [cross-workspace-agent.md](cross-workspace-agent.md) FR-003 的既有回投通道发出。
   - **跨工作区子代理**（[cross-workspace-agent.md](cross-workspace-agent.md) FR-006）不在本进程：
     发 `CoreEvent.crossWorkspaceAgentAbortRequested` 由宿主转发到目标工作区 Core；
     目标不可达时按已结束收敛，不永久停在黄色态。
4. **都为空** → 不做任何事（幂等）。

常规会话的两阶段都幂等：重复点击不会误伤已经结束的工作。前台工作自然结束（LLM 返回或用户
中止）而仍有后台任务或子代理时，`sessionRuntimeChanged` 快照描述为
`idle=false`、`queryRunning=false`、`backgroundRunning=true` 等，按钮随之为黄色。

已排队、尚未启动的 `Agent` 派发（并发槽位等待，specs/005 的
[US-49](user-stories/dialog-core.md#us-49-子代理并发上限)）不属前台查询——超上限的
`Agent` 工具调用立即返回排队结果文案，等待由 Core 在后台进行：前台阶段中止使这些
后台派发放弃启动（随会话取消标记退出，不创建子代理会话），已运行的子代理照常
保持运行——排队者不参与后台阶段「子代理仍在跑」的黄灯判据（它们从未创建会话，
不影响 `sessionRuntime` 的子代理事实）。

### FR-003：事实与表现的边界

- 事实 owner 是 Core 进程的运行时状态表（[docs/core/session-runtime.md](../core/session-runtime.md)）：按来源分列
  `query` / `waiting` / `compacting` / `background` / `subagent`，变化时推**全量**
  `sessionRuntimeChanged` 快照。
- 快照暴露**根事实**：`sessionId` / `idle` / `waiting` / `queryRunning` /
  `compacting` / `backgroundRunning` / `subAgentRunning`（含跨工作区子代理：结束事件到达前
  一律算运行中），以及悬停明细成员
  `backgroundTasks`（运行中后台任务清单，每条带开始时刻 `startedAt`）与
  `subAgentDescription` / `subAgentStartedAt`（子代理创建时描述与登记时刻，specs/019 /
  specs/054）、`remoteSubAgents`（发起方仍在登记的远程子代理清单，specs/054）。
  语义见 [session-runtime.md 第 2 节](../core/session-runtime.md#2-对外快照)。颜色是表现，
  不进契约。
- 按钮状态由纯函数 `resolveAbortButtonState`（`src/host/abortButtonState.ts`）从根事实
  推导，只有一份实现，webview 与测试共用它（[principles.md 第 8 节](../architecture/principles.md#8-契约只写现状派生字段从根字段推导)）。
  spin 子对话的置灰判据也在这一份实现里：`parentWorkMode` 为 `spin` 即灰——
  webview 从对话列表元数据（`conversationsData`，core 的 `meta.json` 读取，含
  `parentSessionId` 与 `workMode`）取当前会话父会话的工作模式注入，不新增契约成员；
  列表尚未刷新到 spin 时按钮可能短暂可点，core 侧的 no-op（FR-002）兜底。
- 悬停明细的子代理清单由唯一纯函数 `collectRunningSubAgents`
  （`src/shared/sessionRuntime.ts`）按 `parentSessionId` 从全量快照纯派生，并合并所在节点的
  `remoteSubAgents`；webview 与测试共用（specs/019 FR-001、specs/054 FR-004）。
- 已执行时长是**派生值**：开始时刻来自快照，webview 用本机时钟推算（`src/webview/elapsedTime.ts`），
  core 不推送随时变化的时长字段（specs/054 FR-005）。

### FR-004：悬停运行明细（specs/019；specs/054）

- 按钮可点（红 / 黄，含 spin）且两组明细不全为空时响应悬停：指针进入按钮持续满 1 秒
  显示只读浮层；未满 1 秒移出取消。显示中指针离开按钮或浮层后等 **0.3 秒**再隐藏，
  这 0.3 秒里移回按钮或移入浮层即取消隐藏（`src/webview/InputArea.tsx` 的 `useHoverTip`
  一份实现，与任务进度浮层同一口径）；按钮转灰、明细清空或切换会话则**立即**隐藏，
  不等宽限。前台在跑（红）时后台任务与子代理通常仍在运行，明细同样展示——中止前先
  看清「点了红色会留下什么」。
- 浮层两组：「后台任务」逐项显示 `backgroundTasks` 的 description（`command` 与
  description 不同时附命令）与已执行时间；「子代理」按 `collectRunningSubAgents` 的聚合
  口径逐项显示 description（`null` 显示回退文案），远程（跨工作区）条目另标目标工作区
  身份 `→ <workspaceId>`，两者都带已执行时间。两组皆空（恢复态 spin、前台在跑但没有
  后台明细）不显示浮层。
- 已执行时间的文本从「天」到「秒」逐级拼接、数值为零的单位连同单位一起省略，全部为零
  显示 `0秒`；单位文案走 i18n（zh 天 / 小时 / 分 / 秒，en d / h / m / s）。开始时刻缺失
  （`null`，旧宿主或恢复路径）时省略时长文本，不显示占位文案。
- 计时随浮层可见性启停：浮层可见时每秒刷新一次读数，隐藏后停止刷新；再次悬停按当时
  的开始时刻重新推算。浮层不可见时不维护常驻定时器。
- 浮层只读，但**接收指针事件**：指针停在浮层上不关闭（走上面那条 0.3 秒宽限之外的
  持续悬停），点击浮层不产生任何上行；显示期间随快照刷新，两组皆空即关闭。浮层取代
  native `title`：有明细时按钮不设 `title`，灰态与无明细（包括前台在跑但没有任何后台
  工作）维持「终止」文案。
- 启用判定由唯一纯函数 `abortHoverTipEnabled`（`src/host/abortButtonState.ts`）从
  按钮三态与「有无明细」推导，webview 与测试共用
  （[principles.md 第 8 节](../architecture/principles.md#8-契约只写现状派生字段从根字段推导)）。
- 明细事实的推送语义：清单 / description / 开始时刻 / 远程登记参与快照 diff，布尔位不变
  也触发推送；开始时刻写定后不变，时间流逝本身不产生推送
  （[session-runtime.md 第 2 节](../core/session-runtime.md#2-对外快照)）。

## 3. 行为规格

### 3.1 数据流

```
Core 运行时状态表 ──sessionRuntimeChanged（全量根事实 + 悬停明细）──▶ 宿主 ConversationManager
        ▲                                                          │
        │ UiEvent.abortRequested                                   │ sessionRuntimeStates
        │                                                          ▼
   Core::on_abort ◀── abort 消息 ── webview InputArea（三态按钮 + 悬停明细浮层）
```

- 上行：`abort` 消息只有 `sessionId`（[events.md 第 2.3 节](../architecture/events.md#23-uieventui--core单向)）。
- 下行：`sessionRuntimeStates` 携带全量 `SessionRuntimeState` 快照
  （[contracts.md 第 4 节](../architecture/contracts.md#4-对话相关数据conversationmanager)），
  含悬停明细成员（FR-004）；浮层是快照的只读投影，不产生额外上行。
- core 的中止范围判定读 Core 运行时状态的同一份事实；两处判据同源，因此按钮显示
  「收尾中」时点击必定命中后台任务 / 子代理阶段；显示 spin 的黄色时点击命中
  子代理 / 后台任务范围，空闲的恢复态 spin 则为空操作。

## 4. 边界与错误路径

- **重复点击**：常规会话的两阶段判定与 spin 的子代理范围都幂等（FR-002），不会误伤已结束的工作。
- **空闲 spin 点击**：spin 单向，循环结束 / 重启恢复后按钮为灰色（FR-001），点击入口不存在即空操作，输入框保持禁用。
- **会话关闭 / 删除不走 abort 范围**：清理路径调 `Core::abort_session_scope`，一次停掉
  整棵工作树（前台查询 + 后台任务 + 递归子代理），因为目标是不留下任何在跑的工作。
- **前台自然结束而后台仍在**：`sessionRuntimeChanged` 快照呈现 `idle=false`、
  `queryRunning=false`、`backgroundRunning=true`，按钮转黄（FR-001 判据的组合结果）。
- **红色态没有后台明细**：前台在跑但 `backgroundTasks` 为空且无运行中子代理（最常见的
  常规轮次）时按钮可点却没有可列的条目，悬停不出浮层、保留「终止」文案；明细中途清空
  （后台任务结束、子代理收尾）时已显示的浮层随之关闭。
- **假宿主注入异常快照**：e2e 以假宿主注入 `sessionRuntimeStates` 驱动按钮颜色与可点性，
  缺字段即按缺省根事实判定（webview 不猜值，[principles.md 第 10 节](../architecture/principles.md#10-webview-不持有事实的默认值)）。
- **开始时刻缺失**：快照没带 `startedAt` / `subAgentStartedAt`（旧宿主、假宿主、恢复路径）
  时，对应条目省略时长文本、其余字段照常显示；`remoteSubAgents` 缺失按空数组处理。
  这是设计允许的瞬时状态，不抛错。
- **时钟偏差**：已执行时长 = 本机当前时刻 − 快照开始时刻，负值钳到 0（显示 `0秒`）。
  跨机器（SSH 远程 Core）时钟偏差会让读数偏大或偏小，属已知限制；core 不推送时长字段，
  以保持快照稳定与 diff 不抖动。
- **远程子代理期间**：登记存在期间恒出现在明细里（与 `subAgentRunning` 口径一致），
  即使目标侧已实际结束而结束事件尚未到达；事件到达或目标工作区不可用时随登记一起移除，
  重复 / 迟到事件幂等。远程条目的时长从发起方派发成功（登记）起算；排队中的派发从未
  创建会话，不出现在明细里。

## 5. 非目标

- 流水灯、托盘状态点读同一份 core 事实但表现不同，不在本规格内。
- 后台任务的提醒调度（兜底 / 周期）见 [background-bash.md](background-bash.md)。
- 悬停浮层内逐项中止单个任务 / 子代理——abort 保持整体范围语义（specs/019 明确不做）；
  任务的 pid / 输出预览不进契约或浮层。
- 跨机器时钟同步 / 由 core 推送随时变化的时长字段不在本规格内（时长由 UI 按开始时刻推算）。

## 6. 对需求基线的影响

关联既有 US-2（中止进行中的回复，[dialog-core.md](user-stories/dialog-core.md#us-2-中止进行中的回复)）/
US-3（消息排队，[dialog-core.md](user-stories/dialog-core.md#us-3-消息排队)）/
US-39（Spin 设计器，[desktop.md](user-stories/desktop.md#us-39-spin-设计器)）；
US-52（悬停预览后台任务与子代理，
[user-stories/dialog-core.md](user-stories/dialog-core.md#us-52-abort-悬停预览后台任务与子代理)）。

## 7. 追溯矩阵

| 需求 | 实现落点 | 测试落点 | 覆盖 |
| --- | --- | --- | --- |
| FR-001 | `src/host/abortButtonState.ts` 的 `resolveAbortButtonState` | `src/test/abortButtonState.test.ts`（三态 + spin 黄色）；e2e `e2e/webview/conversation.spec.ts`（三态） | 自动 |
| FR-002 | `Core::on_abort`（`core-rs/src/engine/abort.rs`，spin 子代理范围 + 两阶段判定）、`Core::notify_creator_of_cancel`（取消回报） | `core-rs/src/engine_tests.rs` 的 `abort_request_stops_foreground_before_background` / `abort_during_running_spin_aborts_sub_agents` / `abort_does_not_exit_restored_spin_mode_of_idle_session` / `aborted_sub_agent_reports_cancel_notice_to_its_creator` / `whole_tree_abort_reports_cancel_without_resurrecting_the_creator`；整应用 e2e `e2e/electron/assistant.spec.ts`（两阶段中止、网关不回响应头时中止） | 自动 |
| FR-003 | `UiEvent.abortRequested` 载荷（`src/shared/AssistantEventBus.ts`） | `src/test/sessionBusyLevel.test.ts`（快照根事实的宿主派生） | 自动 |
| FR-004 | `src/webview/InputArea.tsx` 悬停浮层（显隐状态机 `useHoverTip`）+ `src/host/abortButtonState.ts` 的 `abortHoverTipEnabled`（启用判定）+ `App.tsx` 明细推导 + `src/webview/elapsedTime.ts` + 快照成员 `backgroundTasks` / `subAgentDescription` / `subAgentStartedAt` / `remoteSubAgents`（`src/shared/AssistantEventBus.ts`、`core-rs/src/engine/runtime.rs` 的 `emit_runtime`） | `src/test/abortButtonState.test.ts`（红 / 黄 / 灰 × 有无明细的浮层启用）；`core-rs/src/engine_tests.rs` 的 `runtime_snapshot_*` 用例；`src/test/sessionBusyLevel.test.ts`（`collectRunningSubAgents`）；`src/test/elapsedTime.test.ts`（时长格式）；e2e `e2e/webview/conversation.spec.ts`（US-52 悬停用例：黄色态与红色态明细、灰 / 无明细不出浮层、时长、远程行、秒级刷新与停止、0.3 秒隐藏宽限与移入浮层不关） | 自动 |
