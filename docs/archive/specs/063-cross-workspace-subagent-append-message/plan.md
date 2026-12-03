# 实施方案：跨工作区子代理的追加消息投递

技术路线：沿 spec 定档的单事件 + 宿主路由 + 目标 Core 复用入队。发起方 Core 的
`deliver_agent_reply` 对已登记远程子代理发新 `CoreEvent`，宿主按既有 link 表翻译成既有
`UiEvent.agentReplyReceived` 投给目标 Core，目标 Core 经 creator 鉴权后走与本地子代理
完全相同的 `deliver_agent_reply` → `enqueue_agent_message` → 每次 LLM 请求前 flush 链路。
From 头的工作区身份在落盘时按单一派生点从根事实推导。方案指向同目录 `spec.md`。

## 技术方案

**发起方 Core（core-rs/src/engine.rs `deliver_agent_reply`）**
- 现状：目标无本地会话且 `remote_workspace_of(target)` 命中时返回「运行在另一个工作区……
  本机无法直接投递」错误（defects 规格的产物）。
- 改为：命中即 `emit({ type: "crossWorkspaceAgentAppendMessageRequested", sessionId:
  <target>, content })` 并返回 `Ok(())`；整个错误分支被投递替换。「目标会话不存在」分支
  保留（目标未登记 / 已结束收敛后走它）。`remote_creator_target` 回投分支原样不动。

**契约（src/shared/AssistantEventBus.ts）**
- `CoreEvent` 新成员：`{ type: 'crossWorkspaceAgentAppendMessageRequested'; sessionId:
  string; content: string }`，插在 `crossWorkspaceAgentEnded` 之后；文档注释写明寻址口径
  与 abort 一致（sessionId = 远程子代理会话 id，宿主 link 表的键）。

**宿主路由（src/host/WebViewUI.ts）**
- `buildCoreEventHandlers` 加一条映射；新私有方法 `onCrossWorkspaceAgentAppendMessageRequested`：
  按 `crossWorkspaceLinks.get(sessionId)` 找 link → `router.connectionForWorkspace(link.targetRef)`
  → `target.emitToCore({ type: 'agentReplyReceived', sessionId, fromSessionId:
  link.originSessionId, content })`。link 缺失 / 连接不可达：`this.log` 记日志并丢弃
  （spec 边界路径，与 abort 的不可达处理同源但不收敛槽位——槽位收敛仍由 ended 事件独占）。

**目标 Core 受理（core-rs/src/engine.rs `on_agent_reply_received`）**
- 写入鉴权：查落点会话（target）的 `creator`；若为 `SessionCreator::Agent { workspace_id:
  Some(_), session_id }` 且 `from_session_id != creator.session_id` → `self.log` 记日志、
  不投递。判定只落在「落点会话是跨工作区子代理会话」这一形态上——本地回投（creator 为
  User）与本地子代理回父（workspace_id 为 None）都不触发新校验，既有路径零改动。
- 校验通过后原样进入 `deliver_agent_reply`（session 存在 → spin 判定 → 入队），无第二套
  消费路径。

**From 头派生（core-rs/src/engine.rs `build_auto_message`）**
- 签名改为 `build_auto_message(core: &Arc<Core>, session_id: &str, item: &AgentMessage)`
  （两个调用方 `persist_auto_message` / `persist_spin_reply` 都已持有这三者）。
- 新私有纯函数 `from_workspace_identity(core, landing_session_id, from_session_id)`：
  先查 `subagent::remote_workspace_of(from)`（回投方向，发起方 Core 的登记表），不命中再查
  落点会话 creator——`Agent { workspace_id: Some(ws), session_id == from }` 时返回 `ws`
  （追加方向，目标 Core 的唯一事实）。两个方向按构造互斥，先后顺序只影响可读性。
- `_meta` 形态不变（`param` = `<身份>:agent:<from>` + `workspaceId`），只是身份值域多出
  「发起方工作区」一种；落盘格式对照表（history_tests.rs）不锁该值。

**提示词（core-rs/src/prompt.rs + core-rs/fixtures/systemPrompt.json）**
- 核心原则（`CORE_PRINCIPLES` 首段）：「cannot receive additional messages while it runs -
  state every requirement in its dispatch prompt」改为「including sub-agents dispatched to
  another workspace - use the `Reply` tool with `targetSessionId` set to its session id」。
- `Agent` 工具说明 Important 段：同向改写，点明「running sub-agent (local or
  cross-workspace)」都可经 Reply 追加。
- `### Reply` 段 Usage 加一行：可对运行中的子代理（本地或跨工作区）用 `targetSessionId`
  追加指令。
- fixture 是断言基准（无重生成脚本）：手工同步 corePrompt / toolUsage 两段字符串；
  `prompt_tests.rs` 的 RT-4 `reply_promise_matches_delivery_capability` 反向改写——两处
  **必须**含跨工作区可投递的承诺、不得残留「cannot receive / dispatch prompt」收窄句。

**文档**：events.md 2.1 表加一行（触发点列必须点名 `engine.rs`，docsLint 第 11 / 14 组
校验）；`cross-workspace-agent.md` 的 FR-003 双向表述、3.2 契约成员、[第 4 节 边界与错误路径](../../docs/features/cross-workspace-agent.md#4-边界与错误路径)；
收敛归档时删除 [open-questions.md](../../docs/architecture/open-questions.md) 的「跨工作区子代理的追加消息投递」条目（已删）。

**e2e**：`e2e/electron/crossWorkspaceAgent.spec.ts` 补一条用例：派发后父会话再 `Reply`
（`targetSessionId` 从 Agent 工具结果文本里解析出子会话 id），断言工作区 B 对话中出现
追加消息。

## 受影响模块与契约

| 模块 / 文件 | 改动 | 契约影响 |
| --- | --- | --- |
| `core-rs/src/engine.rs` | `deliver_agent_reply` 错误分支改 emit；`on_agent_reply_received` 加鉴权；`build_auto_message` 加派生参数与新纯函数 | 新 emit 位点 1 处（docsLint 触发点列同步） |
| `src/shared/AssistantEventBus.ts` | `CoreEvent` 新成员 | 新增 `crossWorkspaceAgentAppendMessageRequested` |
| `src/host/WebViewUI.ts` | handler 映射 + 路由方法 | 消费上述新成员 |
| `src/test/helpers/fixtures.ts` | 事件 handler 夹具补成员 | 同上 |
| `core-rs/src/prompt.rs` + `core-rs/fixtures/systemPrompt.json` | 三段文案改写 | 无（提示词静态对照表同步） |
| `core-rs/src/engine_tests.rs` / `prompt_tests.rs` | RT-1 / RT-2 改写、新增鉴权 / From 头用例、RT-4 反向改写 | 无 |
| `e2e/electron/crossWorkspaceAgent.spec.ts` | 新用例 | 无 |
| `docs/architecture/events.md`、`docs/features/cross-workspace-agent.md`、`docs/architecture/open-questions.md` | delta 并入 | 词汇表 +1 行 |

## 宪章检查

- [x] 分层与依赖（[AGENTS.md 第 1 节](../../AGENTS.md#1-分层与依赖评审必查)）：core 只 emit 事件、不感知宿主；路由逻辑落在
  `src/host/WebViewUI.ts`（宿主实现层，不经 `src/host/ui/`）；无宿主嗅探——事件只在
  Electron 链路产生，VS Code / TUI 不受影响（能力位已定，FR-009 既有语义）。
- [x] 架构铁律（[AGENTS.md 第 4 节](../../AGENTS.md#4-架构铁律docsarchitectureprinciplesmddocsarchitectureprinciplesmd)）：新契约成员全必选（无 `?`）；From 头事实单一来源
  （发起方向=登记表、追加方向=creator，派生单点纯函数）；link 缺失 / 连接不可达的
  「丢弃 + 日志」是 [spec.md 的边界与错误路径](spec.md#边界与错误路径)定义的错误路径行为，不是静默 fallback（该瞬时态下消息
  没有可投递的存活目标，与 abort 的收敛同源）。
- [x] Core 行为与落盘格式同步义务（[AGENTS.md 第 5 节](../../AGENTS.md#5-工作流)）：Core 行为改动全落 `core-rs/`；
  落盘 JSONL 格式不变（auto 消息 `_meta` 形态沿用，值域扩展不触对照表——history_tests
  不锁该字段值）；`src/shared/history/` 零改动。
- [x] 文档同步义务（[AGENTS.md 第 0 节](../../AGENTS.md#0-文档要求)）：events.md 2.1 加行（载荷列 / 触发点列过
  docsLint 第 11 / 14 组）、cross-workspace-agent.md 三处修订、[open-questions.md](../../docs/architecture/open-questions.md) 的追加消息投递条目（已删）
  收敛时删除；`npm run test:unit -- docs-lint` 作独立任务验证。

## 被否决的替代方案

1. **新增专用 `UiEvent`（如 `remoteAppendMessageReceived`）替代复用 `agentReplyReceived`**
   ——否决：目标 Core 的入队语义与本地 Reply 完全同构，新增成员等于同一事实两份契约；
   spec FR-002 明确 `UiEvent` 零新增。
2. **发起方 Core 直连目标 Core（保存 Connection 引用 / Core 间通道）**——否决：跨 Core
   路由的 owner 是宿主（link 表是既有事实，abort 已走同一路），Core 互不知晓；开新通道
   等于第二个路由面。[open-questions](../../docs/architecture/open-questions.md) 里登记的候选形态即宿主路由（定档后该条已删）。
3. **端到端投递回执（目标 Core 回发 ack 事件）**——否决：spec 非目标；回执与 ended 事件
   的收敛语义重叠，且本地子代理「入队即成功」本就是 fire-and-forget 口径，跨工作区对齐它。
4. **`originWorkspaceId` 进事件载荷**——否决：目标 Core 的 `creator.workspaceId` 已是该
   事实的唯一 owner，载荷再带一份违反铁律 4「一份事实只有一个写入点」；派生收敛在
   `from_workspace_identity` 单点。
5. **鉴权做成通用的「from 必须本地存在」检查**——否决：回投方向 `fromSessionId`（远程
   子代理 id）在发起方 Core 本就不存在，通用检查会把既有回投路径一并拒绝；鉴权只落在
   「落点会话是跨工作区子代理会话」这一形态上，既有路径零改动。
