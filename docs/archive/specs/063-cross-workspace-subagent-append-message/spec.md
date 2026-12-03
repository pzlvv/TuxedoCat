---
status: 已收敛
---

# 改动规格：跨工作区子代理的追加消息投递

让发起方能够在跨工作区子代理**运行期间**用 `Reply` 向它追加消息。现状是单向通道：子代理
可以回投发起方（`crossWorkspaceAgentReplyRequested`）、发起方可以中止它
（`crossWorkspaceAgentAbortRequested`），但发起方的追加消息无投递通道，`Reply` 指向
跨工作子代理时按工具错误返回（specs/defects/reply-parent-to-subagent-target-missing.md
把错误文案修成可行动作，能力本身缺失）。候选形态登记在
[docs/architecture/open-questions.md](../../docs/architecture/open-questions.md) 的追加消息投递条目（定档后已删除，见影响基线），
本规格把它定档：新增一个发起方 → 宿主的 `CoreEvent`，宿主按既有 link 表路由到目标
Connection，目标 Core 复用既有 `agentReplyReceived` 入队语义投递；提示词两处承诺随之恢复。
本地子代理路径（`deliver_agent_reply` → `enqueue_agent_message` → 每次 LLM 请求前 flush）
不改动，作为对照不变量。

## 影响基线

| 基线文档 | 章节 | 变更 | 说明 |
| --- | --- | --- | --- |
| [docs/features/cross-workspace-agent.md](../../docs/features/cross-workspace-agent.md) | FR-003（跨工作区子代理会话） | 修改 | 删除「方向是单向的：发起方不能把追加消息投递给运行中的跨工作区子代理」，改为双向投递的应有行为 |
| [docs/features/cross-workspace-agent.md](../../docs/features/cross-workspace-agent.md) | 3.2 契约成员 / [docs/architecture/events.md 第 2 节 事件词汇表](../../docs/architecture/events.md#2-事件词汇表) | 修改 | 新增 `CoreEvent.crossWorkspaceAgentAppendMessageRequested`；`UiEvent` 不新增 |
| [docs/features/cross-workspace-agent.md](../../docs/features/cross-workspace-agent.md) | [第 4 节 边界与错误路径](../../docs/features/cross-workspace-agent.md#4-边界与错误路径) | 修改 | 「`Reply` 指向跨工作区子代理」从不可投递错误改为投递行为 + 目标已结束 / 不可达的错误路径 |
| [docs/architecture/open-questions.md](../../docs/architecture/open-questions.md) | 「跨工作区子代理的追加消息投递」条目 | 删除 | 反向投递定档落地后该待定项整体移除 |

## 用户场景与验收标准

- 场景 1：发起方向运行中的跨工作区子代理追加消息
  - **AC-1**（FR-001）：GIVEN 跨工作区子代理正在运行（发起方远程登记在册）WHEN 发起方会话调用 `Reply` 并显式 `targetSessionId` 指向它 THEN 工具成功返回 message 原文，消息出现在目标工作区该子代理对话中。
  - **AC-2**（FR-001）：GIVEN 子代理处于多轮工具调用中 WHEN 追加消息到达 THEN 消息在子代理的**下一次 LLM 请求前**进入上下文（不等整轮结束，与本地子代理同口径）。
  - **AC-3**（FR-001）：GIVEN 子代理空闲 WHEN 追加消息到达 THEN 目标 Core 拉起该会话的消费循环处理消息。
- 场景 2：宿主路由与目标侧受理
  - **AC-4**（FR-002）：GIVEN 目标工作区已打开 WHEN 发起方 Core 发出 `crossWorkspaceAgentAppendMessageRequested` THEN 宿主按 link 表找到目标 Connection，翻译成 `agentReplyReceived`（sessionId = 子代理会话 id，fromSessionId = 发起方会话 id）投给目标 Core。
  - **AC-5**（FR-002）：GIVEN 目标 Core 收到投递 WHEN `fromSessionId` 与该子代理会话 `creator.sessionId` 一致 THEN 经既有 `deliver_agent_reply` 入队。
  - **AC-6**（FR-002）：GIVEN 目标 Core 收到投递 WHEN `fromSessionId` 与 `creator.sessionId` 不一致 THEN 不投递、记日志（写入鉴权：只有登记时的创建者会话可以塞消息）。
  - **AC-7**（FR-002）：GIVEN 追加消息入队成功 WHEN 子代理对话渲染该消息 THEN From 头展示发起方工作区身份（事实来源是子代理会话 `creator.workspaceId`，可跨工作区跳转）。
- 场景 3：错误路径
  - **AC-8**（FR-001）：GIVEN 子代理已结束（发起方远程登记已注销）WHEN `Reply` 指向它 THEN 返回工具错误「目标会话 `<id>` 不存在」，不投递。
  - **AC-9**（FR-002）：GIVEN 宿主 link 表无该子代理（已收敛 / 目标工作区已关闭）WHEN 收到追加消息事件 THEN 投递丢弃、宿主记日志，不影响发起方会话状态。
  - **AC-10**（FR-002）：GIVEN 目标 Connection 不可达 WHEN 收到追加消息事件 THEN 投递丢弃、宿主记日志（连接丢失即子代理按结束收敛，与中止路径同源）。
- 场景 4：收尾与提示词一致性
  - **AC-11**（FR-001）：GIVEN 子代理已调用 `Reply` 进入收尾 WHEN 追加消息到达 THEN 照常排空进入上下文（既有 agent_messages 收尾语义），其输入框保持「对话已结束」。
  - **AC-12**（FR-003）：GIVEN 模型读取系统提示词 WHEN 阅读核心原则与 `Agent` 工具说明 THEN 两处都声明可对运行中的跨工作区子代理用 `Reply` 追加消息，不再写「收不到追加消息、要求须在派发时写全」；`Reply` 工具说明保留「回投创建者 + 投递子代理」的既有描述。

## 功能需求

### FR-001：发起方对跨工作区子代理的追加消息投递

- 发起方 Core 的 `deliver_agent_reply` 在目标取不到本地会话、且目标是**已登记的跨工作区
  子代理**（`remote_workspace_of` 命中）时，发出
  `CoreEvent.crossWorkspaceAgentAppendMessageRequested` 并按投递成功返回；该分支替换
  defects 规格落下的「运行在另一个工作区……本机无法直接投递」错误文案——只要登记在册，
  投递就是本机可表达的动作。
- 事件载荷为 `sessionId`（远程子代理会话 id，即宿主 link 表的键）与 `content`，寻址口径与
  `crossWorkspaceAgentAbortRequested` 一致。
- `Reply` 工具对成功投递返回 message 原文（与本地目标同口径）；不对跨工作区目标附加确认
  语义——投递是发起方 Core 侧的 fire-and-forget，端到端成败不在工具结果里承诺（错误路径
  见下文「边界与错误路径」）。
- 投递语义与本地子代理完全一致（不新增第二套消费路径）：消息作为 agent 消息入队子代理
  会话，消费循环在每次 LLM 请求前 flush；空闲时拉起消费循环；收尾窗口照常排空；目标会话
  处于 spin 模式时沿用既有 spin 投递语义，不新增特判。
- 「子代理 → 发起方」的既有回投路径不变（`remote_creator_target` 分支原样保留）。

### FR-002：宿主路由与目标 Core 受理

- 宿主收到 `crossWorkspaceAgentAppendMessageRequested` 后按 `crossWorkspaceLinks`
  （子代理会话 id → `{ originSessionId, targetRef }`）路由：找到目标 Connection 则翻译成
  `UiEvent.agentReplyReceived`（sessionId = 子代理会话 id，fromSessionId =
  `link.originSessionId`）；找不到 link 或目标不可达则丢弃并记日志。
- 只新增这一个 `CoreEvent`，不新增 `UiEvent`：目标 Core 的入队入口复用既有
  `agentReplyReceived` → `on_agent_reply_received` → `deliver_agent_reply`。
- 写入鉴权分两层：发起方 Core 只要求目标是已登记的远程子代理（不校验调用者与创建者的
  关系，与本地子代理口径一致）；目标 Core 只受理 `fromSessionId` 等于该子代理会话
  `creator.sessionId` 的投递，不一致记日志、不投递。
- 子代理会话里追加消息的 From 头展示发起方工作区身份，事实来源是子代理会话 `creator` 的
  `workspaceId`（派生，不新增登记）；From 头携带 `workspaceId` 供 UI 跨工作区跳转，
  与既有跨工作区回投消息的 From 头同构。

### FR-003：提示词承诺与投递能力一致

- `core-rs/src/prompt.rs` 两处（核心原则 / `Agent` 工具说明）恢复「可对运行中的跨工作区
  子代理用 `Reply` 追加消息」的承诺，删除「收不到追加消息、要求须在派发时写全」的收窄句；
  `core-rs/fixtures/systemPrompt.json` 同步重生成（静态对照表逐字一致）。
- `Reply` 工具说明的既有描述（回投创建者、投递本工作区子代理）扩展为同样覆盖跨工作区
  子代理；提示词不再出现「跨工作区子代理运行期间实际收不到」类表述。
- defects 规格的 RT-1 / RT-2（跨工作区目标报「另一个工作区」不可投递）随之失效：对应
  断言改为投递成功路径；RT-3（本地子代理仍投递）与 RT-4（提示词对照）保持口径继续有效
  （RT-4 断言内容按本 FR 更新）。

## 边界与错误路径

- 目标已结束：发起方远程登记在结束事件到达时已注销，`remote_workspace_of` 不命中 → 走
  既有「目标会话 `<id>` 不存在」工具错误，不投递。不为此新增「已结束」的区分文案（区分
  需要额外事实，登记注销即事实）。
- 宿主 link 表无该子代理（结束已收敛 / 目标工作区已关闭）：投递丢弃、宿主记日志。发起方
  登记与宿主 link 表的删除由同一结束事件驱动，此窗口内两者一致；残余竞态（登记在册但
  link 已删）按丢弃处理，不回滚工具结果。
- 目标 Connection 不可达：投递丢弃、宿主记日志——连接丢失时子代理按结束收敛
  （FR-010 既有语义），消息没有可投递的存活目标。
- 目标 Core 里会话不存在（用户在目标工作区删除了该对话）：沿用 `on_agent_reply_received`
  既有容错——记日志丢弃，不回传错误。
- 追加消息与结束事件并发：消息到达时目标会话状态已释放 → `enqueue_agent_message` 既有
  丢弃分支兜底。
- 目标会话被用户中止（cancel 置位）：沿用既有「迟到消息只落上下文、不拉起新一轮」分支。

## 非目标

- 不做端到端投递确认 / 已读回执：发起方工具结果不对目标侧成败承诺（错误路径各落日志）。
- 不新增除 `crossWorkspaceAgentAppendMessageRequested` 之外的契约成员；`UiEvent` 零新增。
- 不改变「子代理内禁止再调 `Agent`」「子代理调用 Reply 后输入关闭」等既有子代理规则。
- VS Code / TUI 宿主不受影响：`crossWorkspaceAgent` 能力位为 false 时不产生远程子代理，
  新事件不会发出。
- 消息可靠性（目标 Core 断线期间的消息补投）不做，去向：若后续需要，登记进
  [docs/architecture/open-questions.md](../../docs/architecture/open-questions.md)。

## 对需求基线的影响

- 无新增 US：本规格扩 [US-56](../../docs/features/user-stories/desktop.md#us-56-跨工作区代理)（跨工作区代理）
  的既有行为——追加消息投递是该场景的补全，不引入新的用户故事。
- e2e 落点：在既有 `e2e/electron/crossWorkspaceAgent.spec.ts` 补一条用例（发起方 `Reply`
  追加消息 → 目标工作区子代理对话出现该消息、From 头为发起方身份）；单测覆盖见追溯矩阵。

## 追溯矩阵

| 需求 | 实现落点 | 测试落点 | 覆盖 |
| --- | --- | --- | --- |
| FR-001 | `core-rs/src/engine.rs` 的 `deliver_agent_reply`（远程子代理分支改投递）+ 新 CoreEvent | `core-rs/src/engine_tests.rs`（登记在册 → 事件发出、本地路径不回归） | 自动 |
| FR-002 | `src/host/WebViewUI.ts`（link 表路由）、`src/shared/AssistantEventBus.ts`（事件与载荷）、目标 Core 的 creator 校验与 From 头派生 | `core-rs/src/engine_tests.rs`（creator 校验、From 头）、`e2e/electron/crossWorkspaceAgent.spec.ts`（宿主 link 路由端到端：追加消息到达目标对话） | 自动 |
| FR-003 | `core-rs/src/prompt.rs` 两处承诺 + `core-rs/fixtures/systemPrompt.json` | `core-rs/src/prompt_tests.rs` 的 `reply_promise_matches_delivery_capability`（更新口径） | 自动 |
| e2e（US-56 扩界） | — | `e2e/electron/crossWorkspaceAgent.spec.ts` 新增用例 | 自动 |

## 待澄清

（无——事件命名、载荷、鉴权层级、From 头事实来源均已定档。）

## 收敛记录

- 已满足：
  - FR-001 / AC-1～AC-3、AC-11 → `core-rs/src/engine.rs` 的 `deliver_agent_reply`（`remote_workspace_of` 命中即 emit `crossWorkspaceAgentAppendMessageRequested` + `Ok(())`，投递语义复用既有入队 / flush / 收尾路径）；测试 `engine_tests.rs` 的 `reply_to_registered_remote_sub_agent_emits_append_message_event`、`reply_tool_success_for_cross_workspace_target_emits_append_event`、`reply_to_local_sub_agent_still_delivers`（本地路径不回归）。
  - FR-002 / AC-4～AC-10 → `src/shared/AssistantEventBus.ts` 新 `CoreEvent` 成员、`src/host/WebViewUI.ts` 的 `onCrossWorkspaceAgentAppendMessageRequested`（link 表路由 / 缺失与不可达记日志丢弃）、`engine.rs` 的 `on_agent_reply_received` creator 写入鉴权、`from_workspace_identity` 单点派生 From 头；测试 `engine_tests.rs` 的 `append_message_from_origin_session_is_queued_in_target_core`、`append_message_from_non_creator_session_is_rejected`、`from_workspace_identity_derives_creator_workspace_for_append`；e2e `crossWorkspaceAgent.spec.ts` 的「US-56 发起方向运行中的跨工作区子代理追加消息」覆盖宿主路由端到端（实跑通过，12.5s）。
  - FR-003 / AC-12 → `core-rs/src/prompt.rs` 三处改写 + `core-rs/fixtures/systemPrompt.json` 同步；测试 `prompt_tests.rs` 的 `reply_promise_matches_delivery_capability` 与 `system_prompt_static_text_matches_the_shared_table`（parity）。
  - 验证全绿：`npm run check-types`、`npm run lint`、`npm run test:unit -- docs-lint`（49 + 7 通过）、`npm run test:core`（1280 单测 + 9 集成，0 失败）、e2e `crossWorkspaceAgent.spec.ts` 新增用例通过。
- 偏差：
  - 追溯矩阵 FR-002 原写 `src/test/crossWorkspaceRouting.test.ts` 作宿主路由落点，实际该文件只覆盖目标解析纯函数；宿主 link 路由由 e2e 端到端覆盖——矩阵本行已改（`e2e/electron/crossWorkspaceAgent.spec.ts`）。
  - e2e 既有用例「输入禁用 / 返回发起方跳转」在全量并发跑批时 60s 超时，单独复跑 10.3s 通过（同批另两条 core 计时类用例同样只在负载下红、干净机器全绿），判定为环境负载 flake，非产品行为变化，未改用例判据。
  - 本机直接 `cargo test` 需按 `scripts/test-core.mjs` 同款注入 zig 充当 clang（aarch64 Windows 宿主的 ring 构建要求）；用 `npm run test:core` 不受影响，无代码改动。
- 未做：无。
