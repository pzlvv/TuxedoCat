---
owner: pzlvv
last_reviewed: 2026-11-21
---

# 规格：WebViewUI 实现与会话 UI 状态

本规格界定唯一的 UI 实现 `WebViewUI`（第 1–4 节）与会话级 UI 状态 `SessionUiState`（第 5–10 节）。`WebViewUI` 不实现任何事件契约，只经 `AssistantEventBus` 订阅与发送；`SessionUiState` 是 host 侧渲染投影，与 core 的 `sessionRuntime` 分工明确。

交叉引用：[docs/architecture/events.md 第 1 节](../architecture/events.md#1-总线契约)（总线契约）与[第 2 节](../architecture/events.md#2-事件词汇表)（事件列表）、`docs/architecture/contracts.md`（宿主契约与端口）、`docs/hosts/webview-facts.md`（webview 的事实与等待态）、`docs/features/abort-button.md`（abort 按钮三态）。

---

位置：`src/host/WebViewUI.ts`。

`WebViewUI` 是唯一的 UI 实现，宿主无关（不 import `vscode` / `electron`）。它**不 implements
任何事件契约**：构造时把 `CoreEventHandlers` / `CoreRequestHandlers` 两张映射表一次性注册到
总线（穷尽性由映射类型保证），需要通知 core 时 `bus.emitToCore(...)`。

渲染与控制 handler 同处一个类，按注释分区（不拆 `WebViewNotifier` / `WebViewController`）；
事件路由由总线承担，两者之间不需要「事件 → 方法」的适配层（不设 `WebViewEventBus`）。
理由见[docs/architecture/events.md 第 1 节](../architecture/events.md#1-总线契约)。

## 目录

| 节 | 标题 |
| --- | --- |
| 1. | [类定义与接线](#1-类定义与接线) |
| 2. | [内部流程约定](#2-内部流程约定) |
| 3. | [总线注册](#3-总线注册) |
| 4. | [对外方法](#4-对外方法) |
| 5. | [三张表](#5-三张表) |
| 6. | [活动阶段：谁在什么时候写](#6-活动阶段谁在什么时候写) |
| 7. | [查询计数：`queryBegin` / `queryEnd` 去重](#7-查询计数querybegin--queryend-去重) |
| 8. | [abort 按钮：读 core 的 `sessionRuntime`，不由这里判定](#8-abort-按钮读-core-的-sessionruntime不由这里判定) |
| 9. | [生命周期：dropSession](#9-生命周期dropsession) |
| 10. | [与 core 的 `SessionRuntimeState` 的边界](#10-与-core-的-sessionruntimestate-的边界) |
| 11. | [消息区视图行为](#11-消息区视图行为) |

---

## 1. 类定义与接线

**单例**：`static create(...)` 创建全局唯一实例，重复调用抛错；`static getInstance()` 未创建时
抛错。两者都把接线错误暴露在启动期，不用 `undefined` 静默降级。

**构造依赖**：

| 参数 | 类型 | 说明 |
| --- | --- | --- |
| `host` | `UIHost` | 宿主能力（[docs/architecture/contracts.md 第 1 节](../architecture/contracts.md#1-uihost对话-webview-的宿主能力)）；`public readonly`，子模块直接引用 |
| `bus` | `AssistantEventBus` | 只用于注册两张映射表；向 core 发消息走 `emitToCore` |
| `spinDesign` | `SpinDesign` | Spin 设计器（[docs/architecture/contracts.md 第 2 节](../architecture/contracts.md#2-spin-设计器契约spindesign)） |
| `conversations` | `ConversationManager` | 对话列表 / 会话状态（空闲回收是 VS Code 实现的事，[docs/architecture/contracts.md 第 4 节](../architecture/contracts.md#4-对话相关数据conversationmanager)） |
| `deps.createUserChoiceManager` | 工厂 | 宿主专属：VS Code 传 `OutputChannel`，Electron 传 `console` 包装的日志出口（不传 `onChoiceShown`；waiting 由 core 的 `sessionRuntimeChanged` 推给侧栏与托盘） |
| `deps.log` | `(...args: unknown[]) => void` | 日志出口（VS Code 写 `OutputChannel`，Electron 写 `console`） |

`createUserChoiceManager` 是唯一用工厂而非实例注入的依赖：`UserChoiceManager` 需要
`WebviewPoster` 与 `WebViewUiPort`（即 `this`），这两者在构造期间才存在。

**bootstrap 调用**（两个宿主各一次，均在共享骨架 `bootstrapCore` 内）：

```ts
// src/host/bootstrapCore.ts（骨架内部，两个宿主共用）
const ui = WebViewUI.create(host, bus, spinDesign, conversations, { log, createUserChoiceManager });
```

`host` / `spinDesign` / `conversations` 三者平行注入（契约按 UI surface 划分，[docs/architecture/layering.md 第 2 节](../architecture/layering.md#2-规则清单)规则 7）；
`createUserChoiceManager` 由骨架构造（日志出口取自宿主的 `log` 参数），宿主不再各自实现。

**类内分区**（同一个类内按注释分区，不拆类）：

| 区 | 内容 |
| --- | --- |
| `WebViewUiPort` 实现 | 子模块回推 webview 的窄端口（`docs/architecture/contracts.md`） |
| 渲染 handler | 消息 / 流式 / 工具 / AI 阶段的投影与推送 |
| 控制面 handler | 查询生命周期 / 工具权限 / 用户选择 / 压缩 / 命令 |
| 事实通知 handler | `onConversationListChanged` / `onSessionRuntimeChanged` / `onSpinDesignDataChanged` |
| 公开方法 | 供宿主接线调用（第 4 节） |

**持有物**：

| 成员 | 用途 |
| --- | --- |
| `sessionUi: SessionUiState`（`public readonly`） | 渲染 handler 记活动阶段；控制面 handler 记查询计数（第 5 节） |
| `toolHandler: ToolHandler` | 工具卡片状态 + 权限弹框（`docs/architecture/contracts.md`） |
| `userChoiceManager: UserChoiceManager` | ask user / 权限确认队列（`docs/architecture/contracts.md`） |
| `webviewMessageHandler: WebviewMessageHandler` | webview 协议消息入口（`docs/architecture/contracts.md`） |
| `post: WebviewPoster` | `(sessionId, 消息体) => void`：补 `sessionId` 后交宿主，全类统一用它投递 |

子模块的接线：`UserChoiceManager` 由宿主工厂创建（收 `WebviewPoster` + `closePreview` +
`WebViewUiPort`）；`ToolHandler` 收 `{ host, postToWebview, userChoiceManager }`；
`WebviewMessageHandler` 收 `{ host, postToWebview, postConversationLoaded, setTitle,
userChoiceManager }`，构造完成后回填 `uiPort = this`。

**会话关闭 / 内存释放**：拆成两个方法（`closeConversation` = `releaseConversation` + 销毁宿主视图）：

```ts src=src/host/WebViewUI.ts
/** 只卸内存，不销毁宿主视图 */
releaseConversation(sessionId: string): void {
  // 临时 `new-` key 尚未对应正式会话（core 侧 releaseSessionResources 对它本就是
  // no-op），不发 conversationClosed：会话从未登记归属，多连接下 Client 按会话
  // 路由查不到归属会直接抛错（`docs/core/client-connection.md` 第 1 节）。
  if (!isTemporarySessionId(sessionId)) {
    requireEventBus().emitToCore({ type: 'conversationClosed', sessionId }); // core 卸内存
  }
  this.dropSession(sessionId);                                            // UI 侧 per-session 状态 fan-out
}

/** 会话的 UI 侧状态已释放：fan-out 给所有持有 per-session 状态的子模块 */
dropSession(sessionId: string): void {
  this.sessionUi.dropSession(sessionId);                    // 阶段 / 工具计数 / 查询计数
  this.userChoiceManager.dropSession(sessionId);            // 挂起的选择回调 + diff 快照
  this.webviewMessageHandler.dropTrackedSession(sessionId); // tracked active session
  this.onQueuedMessage(sessionId, null);                    // 会话释放 → 清排队项
}

/** 卸内存 + 销毁宿主视图；两件事归属不同，这里只做分发 */
closeConversation(sessionId: string): void {
  this.releaseConversation(sessionId);
  void this.host.closeConversationView(sessionId);                         // VS Code 为空实现
}
```

拆开的原因：Electron 的视图销毁序列（`ChatViewManager.closeView` / LRU trim / `disposeAll`）
只需要「卸内存」，若它回调 `closeConversation`，就会再触发 `host.closeConversationView` →
`ChatViewManager.destroyViewEntry` → 视图销毁 → 又回到卸内存，形成环。

| 调用方 | 用哪个 |
| --- | --- |
| Electron 视图销毁序列（`ChatViewManager.closeConversation`） | `releaseConversation` |
| Electron 关闭按钮 / 侧栏「关闭」、删除对话流程、VS Code 空闲回收 | `closeConversation` |

Electron 的侧栏「关闭」/ 聊天视图顶栏关闭经 `electron/main.ts` 的 `closeConversationWithConfirm`
（非 idle 先二次确认）。该会话没有打开的视图（`ChatViewManager.isViewAlive` 为假）时它直接
空操作：没有可卸的运行时资源，而 `conversationClosed` 按会话路由到归属 Connection，本进程
没打开过的会话在 Client 侧没有归属
（[docs/core/client-connection.md 第 6 节](../core/client-connection.md#6-会话路由)）。

## 2. 内部流程约定

**渲染 handler**：

| 方法 | 行为 |
| --- | --- |
| `onMessage` | `postToWebview(addMessage)`；`role === 'user'` 时额外调 `onConversationListChanged()`（消息已进入持久化流程，刷新 `messageCount`）。载荷的 `once` 标记（一次性通知，渲染规则见第 11 节）随 addMessage 透传，时间线的「末位显示、新节点先删」在 webview handler 层执行 |
| `onStreamMessage` | `role === 'assistant'` 且 `accumulated` 全为空白时直接丢弃；否则 `sessionUi.markText` / `markThinking` → 投递 `streamMessage` |
| `onStreamEnd` | 投递 `streamEnd`（含 `usage` / `streamId`） |
| `onToolCall` | `sessionUi.markToolPhase` → `toolHandler.onToolCall` |
| `onToolResult` | `sessionUi.endToolPhase` → 本会话查询仍在进行时 `setThinkingAnimation(true)` → `toolHandler.onToolResult` |
| `onToolArgsUpdated` | 投递 `updateToolArgs` |
| `onToolProgress` | `pushToolProgress`（`queryActivity`；推送内容已由工具层按统一上限 4K（前 2K + 后 2K）裁剪，宿主原样转发，不再二次截断） |
| `onAIBegin` | `markThinking` + `setThinkingAnimation(true)` → 投递 `aiBegin` |
| `onAIEnd` | 查询仍在进行 → `markThinking`（等待下一轮）；查询已收尾 → `markIdle` + `setThinkingAnimation(false)` → 投递 `aiEnd` → `fetchAndSendBalance`（每轮 LLM 调用后刷新余额） |
| `onMessagesReplaced` | 投递 `messagesReplaced`（整批替换 webview 消息区）；触发方是 `compact` 的压缩后重建（core `replay.rs` 的 `replay_messages_to_ui`）与对话级回退截断后重发（core `ui_event.rs`）。展开归档不走这条：它有自己的 `expandCompactDone`（见第 11 节） |

**控制面 handler**：

| 方法 | 行为 |
| --- | --- |
| `requestToolPermission` | `sessionUi.beginToolPhase`（thinking 让位于工具卡片）→ `toolHandler.requestToolPermission`（上架工具卡片；Edit / Write 带 diff 且 `agentMode === 'manual'` 时调 `host.showDiff` 打开宿主侧 diff，见[docs/architecture/host-ui-modules.md 第 2 节](../architecture/host-ui-modules.md#2-toolhandler)） |
| `requestUserChoice` | `userChoiceManager.requestUserChoice` |
| `onQueryBegin` | `sessionUi.beginQuery()` 计数去重（嵌套调用直接忽略）→ `markThinking` → `setThinkingAnimation(true)` → 投递 `queryBegin` |
| `onQueryEnd` | `sessionUi.endQuery()` 去重 → `markIdle` → **显式 `setThinkingAnimation(false)`**（中断路径可能没有 `onAIEnd`，只发 `queryEnd` 会让 thinking 动画残留）→ 投递 `queryEnd` → `onConversationListChanged()` |
| `onTitleChanged` | 投递 `setTitle` |
| `onSessionCreated` | 投递 `initSessionState` |
| `onCompactBegin` / `onCompactEnd` | 投递 `compressProgress`（`start` / `complete` / `error`，含 `postCompactTokenCount`） |
| `onCommandSend` | 只处理 `spin`：`/spin:design` 直接开设计器；`/spin:` 在 `shouldOpenSpinDesign(ws)` 为真时开（core 只读函数，动态 import） |
| `onSessionConfigChanged` | 按 `change.key` 投递对应 wire message（多端同步）；`mcpEnabled` 只投 `setMcpServers` 让面板重读，不改 core |

**事实通知 handler**：

| 方法 | 行为 |
| --- | --- |
| `onConversationListChanged` | `conversations.refresh()`；「立即还是节流、推给哪些界面」由 `ConversationManager` 决定，core 不参与 |
| `onSessionRuntimeChanged` | `conversations.updateSessionStates(states)`；**只读**，不写回 `sessionUi`（[docs/core/session-runtime.md](../core/session-runtime.md)） |
| `onSpinDesignDataChanged` | `spinDesign.refresh()`（设计器不在 `UIHost` 上） |
| `onHighlightLanguagesUsed` | `host.updateSettingsJson(highlightLanguagesMutator(languages))`——core 只报告事实（不去重，同一种语言会重复上报），去重 / 上限 / 字段名在宿主的 `highlightLanguagesMutator`，写盘也在宿主 |

**投递路径**：所有出站消息都经 `postToWebview(sessionId, message)` 补 `sessionId` 后交
`host.sendToWebview`。`postConversationLoaded` 例外——它经 `buildConversationLoadedPayload`
组装，并注入 `activityPhase: this.getActivityPhase(sessionId)`（webview 靠它恢复
thinking / text / tool 动画）。`ConversationLoadedExtra.hasActiveQuery` 由
`WebviewMessageHandler.handleLoadConversation` 用 `WebViewUiPort.isQueryActive(sessionId)`
（`SessionUiState` 的本会话查询计数）填，**不读 `sessionRuntime.idle`**：后者是「会话非空闲」
口径，含后台子代理 / 后台 Bash / 压缩，会把「父会话空闲、后台子代理在等用户」误判成
父会话有活跃查询，重新加载父会话时误恢复 thinking 动画（第 5 节）。

## 3. 总线注册

构造期间一次性注册两张映射表，键与事件 `type` 一一对应：

| 表 | 数量 | 内容 |
| --- | --- | --- |
| `onCoreEvents` | 36 | 10 个渲染（`message` / `streamMessage` / `streamEnd` / `toolCall` / `toolResult` / `toolArgsUpdated` / `toolProgress` / `aiBegin` / `aiEnd` / `messagesReplaced`）+ 26 个控制面与事实通知（`coreReady` / `queryBegin` / `queryEnd` / `titleChanged` / `sessionCreated` / `conversationListChanged` / `conversationSpaceCleared` / `sessionRuntimeChanged` / `todosChanged` / `workspaceFileChanged` / `spinDesignDataChanged` / `workModeChanged` / `highlightLanguagesUsed` / `compactBegin` / `compactEnd` / `commandDispatched` / `sessionConfigChanged` / `log` / `notice` / `crossWorkspaceAgentReplyRequested` / `crossWorkspaceAgentAbortRequested` / `crossWorkspaceAgentEnded` / `crossWorkspaceAgentAppendMessageRequested` / `conversationRewoundDone` / `userChoiceCanceled` / `crossWorkspaceRemoteBashCancelRequested`） |
| `onCoreRequests` | 5 | `toolPermissionRequested` → `requestToolPermission`；`userChoice` → `requestUserChoice`；`crossWorkspaceAgentRequested` → `requestCrossWorkspaceAgent`；`crossWorkspaceTransferRequested` → `requestCrossWorkspaceTransfer`；`crossWorkspaceRemoteBashRequested` → `requestCrossWorkspaceRemoteBash` |

映射表把 `CoreEvent` 的 `e` 拆成位置参数后转调同名 handler，handler 自身保持
「一个方法一组参数」的形式（便于单测与复用），签名细节见 [docs/architecture/events.md 第 2.1 节](../architecture/events.md#21-coreeventcore--ui单向) / [第 2.2 节](../architecture/events.md#22-corerequestcore--ui请求-响应)。

## 4. 对外方法

`WebViewUI` 除了实现 `WebViewUiPort`（`docs/architecture/contracts.md`）外，还向宿主暴露以下入口：

| 方法 | 消费者 |
| --- | --- |
| `handleWebviewMessage(message, ctx?)` | 宿主 webview 的 `onDidReceiveMessage`（`extension.ts` / `electron/main.ts`）。`ctx.sender` 为来源视图句柄：Electron 用 `webviewHandleFor(sender)` 传入；单视图宿主 / 宿主主动推送省略（见[docs/architecture/host-ui-modules.md 第 3 节](../architecture/host-ui-modules.md#3-webviewmessagehandler)） |
| `getActiveSessionId()` | `host.getActiveSessionId` 接线（VS Code 空闲巡检的 `activeSessionProvider`、MCP 面板取当前会话）、`extension.ts` 的 `persistCurrentFileContext` |
| `getActivityPhase(sessionId)` | `postConversationLoaded` 内部；`conversationLoaded` 的 `activityPhase` 字段来源 |
| `isQueryActive(sessionId)` | `WebviewMessageHandler.handleLoadConversation` 内部；`conversationLoaded` 的 `hasActiveQuery` 字段来源（只认本会话自己的查询计数，见第 5 节） |
| `closeConversation(sessionId)` | VS Code 空闲回收的 `idleCloseHandler`；Electron 关闭按钮 / 侧栏「关闭」、删除对话流程 |
| `releaseConversation(sessionId)` | `ChatViewManager.closeConversation`（视图销毁序列） |
| `onTitleChanged(sessionId, title)` | 子模块注入的 `setTitle` 回调 |
| `showLLMConfigPanel(trigger, sessionId)` | `extension.ts` / `electron/main.ts` 的视图加载补弹（`startup`）；`WebviewMessageHandler` 的新对话引导（`new-conversation`）与 `requestLLMConfig` 回包（`request`） |
| `pushContextLimit(sender)` | `extension.ts` / `electron/main.ts` 的视图加载初始化推送（`sender` 为 `null` 走默认路由）；与 webview 的 `requestContextLimit` 共用 `WebviewMessageHandler` 的同一份实现 |
| `setActiveSessionId(sessionId)` | Electron 宿主在活动视图切换时回填（`electron/main.ts` 接线）：`WebviewMessageHandler` 的按会话解析（技能 / MCP 列表等）依赖它指向真实活动视图 |
| `setOpenSessions(sessionIds)` | Electron 宿主在打开集合变化时回填（`electron/main.ts` 接线） |

---

位置：`src/host/SessionUiState.ts`（host 层，宿主无关，两端共用）。
持有者：`WebViewUI` 的 `public readonly sessionUi`（第 1 节）。

`SessionUiState` 是 host 侧「按会话」的 UI 运行时状态容器：只保存三张 `Map` 与纯逻辑，
不触碰任何宿主 API（推送通道与视图生命周期由宿主负责，见类头注释）。它回答一个 UI 问题：

**该会话现在该显示什么动画**（`getActivityPhase`）——webview 重新打开会话时据此恢复
thinking / text / tool 动画（`conversationLoaded.activityPhase`，第 2 节）。

abort 按钮的可用性**不在这里**：它是「会话非空闲」，读 core 的 `sessionRuntime`
（`sessionRuntimeStates`），webview 自己推导。

```ts src=src/host/SessionUiState.ts
export type SessionActivityPhase = 'idle' | 'thinking' | 'text' | 'tool';

export class SessionUiState {
  // ===== 活动阶段 =====
  getActivityPhase(sessionId: string): SessionActivityPhase;
  markThinking(sessionId: string): void;
  markText(sessionId: string): void;
  markIdle(sessionId: string): void;

  /** 工具开始：递增并发计数并进入 tool 阶段 */
  beginToolPhase(sessionId: string): void;
  /** 工具阶段中（不改变并发计数） */
  markToolPhase(sessionId: string): void;
  /** 工具结束：递减并发计数，全部结束后回到 idle */
  endToolPhase(sessionId: string): void;

  // ===== 查询计数 =====
  /** 返回 true 表示这是该会话本轮的第一次 begin */
  beginQuery(sessionId: string): boolean;
  /** 返回 true 表示这是该会话本轮的最后一个 end */
  endQuery(sessionId: string): boolean;
  /** 该会话自己的查询是否在跑（收到 queryBegin、尚未收到 queryEnd；跨轮次恒为 true） */
  isQueryActive(sessionId: string): boolean;

  // ===== 生命周期 =====
  /** 会话关闭 / 删除：移除该会话的全部 per-session 状态（防长期运行累积） */
  dropSession(sessionId: string): void;
}
```

## 5. 三张表

| 表 | 键 → 值 | 写入方 | 读取方 | 作用 |
| --- | --- | --- | --- | --- |
| `activityPhases` | sessionId → `SessionActivityPhase` | `markThinking` / `markText` / `markIdle` / `beginToolPhase` / `markToolPhase` / `endToolPhase` | `getActivityPhase` | 渲染阶段，跨会话切换恢复动画 |
| `activeToolCounts` | sessionId → number | `beginToolPhase` / `endToolPhase` | `endToolPhase`（判定归零） | 工具并发计数 |
| `queryActiveCounts` | sessionId → number | `beginQuery` / `endQuery` | `endQuery`（去重）、`isQueryActive`（`> 0`） | 查询计数（`queryBegin` / `queryEnd` 只发一次）；`isQueryActive` 是 `conversationLoaded.hasActiveQuery` 的唯一来源 |

三张表都不做「会话是否存在」的兜底：未记录即视为 `idle` / 计数 0。写入方是
`WebViewUI` 的渲染 handler 与控制面 handler（第 2 节），`SessionUiState` 自己不订阅事件。

## 6. 活动阶段：谁在什么时候写

| 阶段写入 | 调用点（`WebViewUI`） | 说明 |
| --- | --- | --- |
| `markThinking` | `onQueryBegin` | 查询开始立即显示 thinking，覆盖前置耗时 |
| `markThinking` | `onAIBegin` | 每轮 LLM 调用开始 |
| `markThinking` | `onStreamMessage`（`role !== 'assistant'`） | 流式非 assistant 内容 |
| `markText` | `onStreamMessage`（`role === 'assistant'`） | assistant 文本流式输出 |
| `beginToolPhase` | `requestToolPermission` | 进入工具阶段**并递增**并发计数（含等待用户授权 / 权限检查） |
| `markToolPhase` | `onToolCall` | 工具调用确认后保持 tool 阶段，不改计数 |
| `endToolPhase` | `onToolResult` | 递减计数；归零时还查询仍在进行就回 `thinking`，查询已收尾才回 `idle` |
| `markThinking` | `onAIEnd` | 本轮 LLM 调用结束后查询仍在进行（工具批次之后还有下一轮） |
| `markIdle` | `onAIEnd` / `onQueryEnd` | 本轮 LLM 结束且查询已收尾 / 整轮查询结束 |

`beginToolPhase` 与 `endToolPhase` 严格 1:1（同一会话可并发多个工具），所以用**计数**而不是
布尔：只要还有一个工具没结束，阶段就停在 `tool`。`endToolPhase` 在计数已为 0 时直接返回
（重复结束不破坏状态）。`markToolPhase` 只改阶段不改计数，因此 `onToolCall` 不会让计数失衡。

**「一轮 LLM 调用」不等于「一次查询」**：工具批次跑完之后 Core 会紧接着发起下一轮。这段
窗口里工具卡片的风车已经熄灭，thinking 是唯一的过程指示。窗口内的耗时步骤按 Core 的执行
顺序（`core-rs/src/engine/query_loop.rs` 的轮次循环）是：

| 次序 | 动作 | 远程 / 并行下的放大点 |
| --- | --- | --- |
| 1 | 工具结果进内存并追加到会话 JSONL（`persist_message`） | 远端磁盘写入，一次往返级延迟 |
| 2 | `announce_message_appended`：读回整份 JSONL 数消息（`touch_metadata` → `load_messages`）后重写 `meta.json`，再广播 `conversationListChanged` | 远端完整读一遍会话文件；文件越大越慢，工具批次里每条结果各一次 |
| 3 | 宿主收到 `conversationListChanged` → `ConversationManager.refresh()` → `UiRequest.conversationListRequested` → Core 重读整个目录的 `*.meta.json` | 远端目录列举 + 逐条读 meta，`N` 条对话就是 `N+1` 次读；并行会话把它们压在同一条帧通道上，因此 `refresh()` 同一时刻只许一次重读在途（重叠调用合并，见[docs/architecture/contracts.md 第 4 节](../architecture/contracts.md#4-对话相关数据conversationmanager)） |
| 4 | 下一轮前的前置：排队消息并入（`flush_queued_messages`）、组装系统提示词（`build_system_prompt`）、估算上下文（`estimate_next_context_tokens`） | 首次探测会起子进程（git / which），有进程内缓存；估算按锚点只算尾部 |
| 5 | 自动压缩判定，命中则整段压缩（`compact_and_apply_messages`） | 一次 LLM 摘要调用 + 整份上下文重写，是窗口里最长的单项 |
| 6 | 发 `aiBegin` → 宿主 `onAIBegin` 点亮 thinking | 帧经 daemon / SSH 控制通道回到宿主后才会点亮 |

因此：

- 最后一个工具收尾时，只要本会话查询仍在进行（`isQueryActive`），阶段回 `thinking` 而不是
  `idle`，宿主同一次调用里重新点亮动画；
- 每轮 `aiEnd` 同理——查询仍在进行时保持点亮，只有查询收尾（`onQueryEnd`）或查询之外的工具
  路径（Spin 直连工具、收尾后才到的取消结果）才回 `idle` 并关动画；
- 压缩同样夹在这条链上：自动压缩收尾时查询仍在进行，thinking 不得熄灭；手动压缩压缩前
  没有活跃查询，收尾必须熄灭。判据抽成纯函数 `shouldShowThinkingAfterCompact`
  （`src/webview/thinkingVisibility.ts`），输入是 `preCompressHasActiveQuery` 的恢复值与
  该会话运行时快照的 `queryRunning`。快照是 webview 本地事实，可能因断线丢失 `queryEnd`
  或事件交错而陈旧，运行时事实 `queryRunning=false` 对它有一票否决（快照未到达不否决）；
  压缩期间收到该会话的 `queryEnd` 时快照即作废（置 `false`）——两条都收在
  [specs/defects/thinking-stays-lit-after-compact-when-idle.md](../../specs/defects/thinking-stays-lit-after-compact-when-idle.md)。
- **spin 主对话不显示 thinking 动画**：spin 期间父会话的消费循环被 SpinLoop 占用，
  `queryBegin` / `queryEnd` 照发（消费循环级），但父对话不发起任何 LLM 轮次
  （[US-39](../features/user-stories/desktop.md#us-39-spin-设计器)）——thinking 表达的
  「等待 LLM」在主对话上是误报。抑制只有一处渲染口：`App.tsx` 把
  `showThinkingAnimation` 与 `workMode` 交给纯函数 `shouldShowThinkingForWorkMode`
  （`src/webview/thinkingVisibility.ts`），spin 恒为假。子对话视图不受影响（子代理
  真的在跑 LLM 轮次）。

`isQueryActive` 因此有两个消费点：`conversationLoaded.hasActiveQuery`（第 2 节）与上面这个
「收尾时机」判定。

## 7. 查询计数：`queryBegin` / `queryEnd` 去重

`beginQuery` / `endQuery` 是**引用计数**，返回值表达「是不是第一个 / 最后一个」：

- `beginQuery` 返回 `true` 仅当该会话本轮第一次 begin。`WebViewUI.onQueryBegin` 只在 `true`
  时 `markThinking` + `setThinkingAnimation(true)` + 投递 `queryBegin`；
  嵌套 begin 打日志后忽略——保证一次查询只发一次 `queryBegin`。
- `endQuery` 返回 `true` 仅当最后一个 end。`WebViewUI.onQueryEnd` 只在 `true` 时 `markIdle` +
  显式 `setThinkingAnimation(false)` + 投递 `queryEnd` +
  `onConversationListChanged()`；没有对应 begin 的 end 打日志后忽略。
- 它**不**参与 abort 判定（那是 core `sessionRuntime` 的事实，见第 8 节）。

同一 session 的 begin / end 可能来自多个调用方（前台查询、子代理、后台任务），计数把它们
收敛成「一次查询」。这也是「查询」与「活动阶段」分开两张表的原因：阶段是最后一次写入的
快照，计数才是可嵌套的事实。

## 8. abort 按钮：读 core 的 `sessionRuntime`，不由这里判定

abort 按钮的三态（红 / 黄 / 灰）与中止范围由 core 的 `sessionRuntime` 根事实决定
（[docs/core/session-runtime.md](../core/session-runtime.md)）——所以它不属于 `SessionUiState`。`queryActiveCounts` 只服务两件事：
`queryBegin` / `queryEnd` 去重，以及 `isQueryActive`（`conversationLoaded.hasActiveQuery` 的
来源，见 10.1 / 第 2 节）。完整规格见 `docs/features/abort-button.md`。

链路（没有宿主推送，全是状态）：

| 环节 | 行为 |
| --- | --- |
| core | `sessionRuntime` 按来源记账 `query` / `waiting` / `compacting` / `background` 并递归子代理 → `sessionRuntimeChanged`（每会话的 `idle` / `waiting` / `queryRunning` / `compacting` / `backgroundRunning` / `subAgentRunning`，以及悬停明细 `backgroundTasks` / `subAgentDescription` / `subAgentStartedAt` / `remoteSubAgents`） |
| 宿主 | `ConversationManager.dispatchStates` 把状态快照推给 webview（VS Code 推单视图；Electron 广播给所有聊天视图） |
| webview | `App.tsx` 取当前会话快照 + 工作模式 → 纯函数 `resolveAbortButtonState`（`src/host/abortButtonState.ts`）给出 `query` / `background` / `none` → `InputArea` 按状态取红 / 黄 / 灰与可点性；按钮可点（红 / 黄）且有明细时悬停满 1 秒显示只读明细浮层（启用判定为同文件的 `abortHoverTipEnabled`）——任务清单读快照 `backgroundTasks`，子代理由唯一纯函数 `collectRunningSubAgents`（`src/shared/sessionRuntime.ts`）按 `parentSessionId` 聚合后追加该会话的 `remoteSubAgents`；每条用 `src/webview/elapsedTime.ts` 从开始时刻推算已执行时间，浮层可见期间每秒刷新、隐藏即停；指针离开按钮或浮层后 0.3 秒宽限再隐藏，期间移回按钮或移入浮层即保持不关（与任务进度浮层共用 `useHoverTip` 一份实现，点击不产生上行）（specs/019 FR-002 / FR-003、specs/054 FR-004 / FR-005） |

好处：前台查询结束后、但后台 Bash 或非 idle 子代理还在时，按钮保留为可点的黄色——
那是「会话仍在收尾」的真实含义，点下去中止的是这些残留工作，而不是再次中止已经停下的查询。
spin 模式同样归入黄色档：父会话的消费循环被 SpinLoop 占用，快照里的 `queryRunning`
为真，但跑的**不是** query engine，按钮只用于中止 spin 的子代理；循环结束 / 中止后
全部空闲即回灰（spin 单向，`workMode` 不退出）。spin 的子对话（父会话 `workMode`
为 `spin`）按钮置灰——webview 从对话列表元数据取父会话工作模式注入
`resolveAbortButtonState`（`docs/features/abort-button.md` FR-002 / FR-003）。
点下按钮后 Core 侧 `Core::on_abort`
依据同一份事实决定范围：spin 模式递归中止子代理与后台任务并让 SpinLoop 收尾，以 spin
会话为创建者的子对话收到 abort 按 no-op 处理，常规会话
前台有工作只中止前台（`abort_foreground`），前台空闲则中止后台 Bash 任务并递归子代理
（`abort_background_tasks` + 递归 `abort_session_scope`），两阶段都幂等。

## 9. 生命周期：dropSession

三张表是长期存活的 `Map`，不清理会随会话数无限增长。`dropSession(sessionId)` 一次性删除该
会话的全部 per-session 状态。实际调用路径是 `WebViewUI.releaseConversation`
（会话关闭 / 删除 / 空闲回收都会走到它，第 1 节）：

```ts src=src/host/WebViewUI.ts
releaseConversation(sessionId: string): void {
  // 临时 `new-` key 不发 conversationClosed（第 1 节）
  if (!isTemporarySessionId(sessionId)) {
    requireEventBus().emitToCore({ type: 'conversationClosed', sessionId }); // core 卸内存
  }
  this.dropSession(sessionId); // UI 侧 fan-out
}

/** fan-out 给所有持有 per-session 状态的子模块 */
dropSession(sessionId: string): void {
  this.sessionUi.dropSession(sessionId);                    // 阶段 / 工具计数 / 查询计数
  this.userChoiceManager.dropSession(sessionId);            // 挂起的选择回调 + diff 快照
  this.webviewMessageHandler.dropTrackedSession(sessionId); // tracked active session
  this.onQueuedMessage(sessionId, null);                    // 会话释放 → 清排队项（发 clearQueuedMessage）
}
```

**fan-out 覆盖的 per-session 状态**：

| 持有者 | 清理内容 |
| --- | --- |
| `SessionUiState` | `activityPhases` / `activeToolCounts` / `queryActiveCounts` |
| `UserChoiceManager` | `pendingUserChoices` 中属于该会话的回调；diff 快照（仅当归属于该会话） |
| `WebviewMessageHandler` | `trackedActiveSessionId` |
| webview 排队项 | 经 `onQueuedMessage(sessionId, null)` 向该会话的视图发 `clearQueuedMessage` |

`UserChoiceManager` 的 diff 快照是「当前请求」的全局暂存位（不带会话键），
所以用 `diffSnapshotSessionId` 记录最后写入方，`dropSession` 只在归属该会话时清空，
避免误伤其它会话正在进行的 Edit / Write。

**core 侧配套**：`releaseConversation` 发的 `conversationClosed` 由 Core 处理
（`on_conversation_closed` → `drop_session`）：拒绝该会话挂起的用户选择、丢弃 core 侧
该会话的 `idle` / `waiting` 状态（[docs/core/session-runtime.md](../core/session-runtime.md)），避免侧栏黄灯 / 托盘状态点残留——否则等待方
（工具权限确认 / `AskUserQuestion`）会永久挂起，且队列在会话关闭后仍会尝试弹出该会话的选择框。拒绝以异常形式传播：
权限确认按 **deny** 处理，`AskUserQuestion` 由工具执行层统一捕获转成工具错误；用户正常回复时按
`{ kind: 'question', answers }` 回传（specs/026）。

## 10. 与 core 的 `SessionRuntimeState` 的边界

`SessionUiState` 是**渲染投影**，不是运行时事实的 owner（[docs/core/session-runtime.md](../core/session-runtime.md)）：

| | `SessionUiState`（host） | `SessionRuntimeState`（core） |
| --- | --- | --- |
| 数据源 | wire 消息（`streamMessage` / `queryBegin` / 工具回调） | core 内部状态（引擎池 / 后台任务 / 子代理 / 压缩 / 待用户输入） |
| 用途 | 每会话动画阶段（`getActivityPhase`） | 运行时根事实（`idle` / `waiting` / `queryRunning` / `compacting` / `backgroundRunning` / `subAgentRunning`），进 `CoreEvent`（abort 按钮读它） |
| 谁写 | 只有 UI handler | 只有 core |
| 角色 | 渲染投影 | 唯一事实 owner |

**禁止互相写值**：`WebViewUI.onSessionRuntimeChanged` 只读转发给
`ConversationManager.updateSessionStates`，不写回；也不能从 `SessionUiState` 反推
`SessionRuntimeState`。互为对账可以，互相写值不行（两者数据源不同：一个看 wire 消息，
一个看 core 内部状态）。

---

## 11. 消息区视图行为

下表的纯 webview 渲染层行为（宿主类不参与，无新下行 wire / 事件；发送的入口语义见
[docs/features/user-message-pipeline.md 第 2 节](../features/user-message-pipeline.md#2-功能需求)，
一次性通知行的「重试」按钮是唯一的上行 wire 出口（`retryQuery`，见下方行内说明））：

| 行为 | 规格 |
| --- | --- |
| 新对话空态布局 | 装饰图（360px 正方形，窄面板按容器收缩）与它下面的「Overlay 对话」入口（渲染判据见 [docs/core/conversation-work-view.md 第 1 节](../core/conversation-work-view.md#1-能力)）挂在视口尺寸的 `.empty-state-layer`（`position: fixed`，整层 `pointer-events: none`）上，位置只由窗口尺寸决定：主输入框随内容长高只压缩消息区，装饰图与入口不跟着移动。入口按 `top: 100%` 绝对定位于装饰图下方，不参与居中布局的高度计算，因此入口出现 / 消失时装饰图位置同样不动。样式只有一份，在 `src/webview/styles/index.css` 的 `.empty-state-layer` / `.empty-state-stack` / `.empty-state-entry` |
| 跳到底部 | 显示唯一入口是「一次向下的滚动手势」：消息区内相邻向下滚轮输入间隔 ≤150ms 归同一次手势，手势内累计的实际滚动位移（scroll 监听按 scrollTop 增量累加，以「用户已滚离 + 手势窗口活跃」双守卫排除流式跟随等程序化位移；回底即清零重新累计）超过消息区可视高度 1/3 且当前不在底部时，右下角（距右 / 底缘各 12px）以 150ms opacity 过渡淡入圆形按钮。触发源仅限滚轮——键盘、滚动条拖动、触摸产生的滚动不触发；滚动条拖动按下即隐藏且不自动恢复（按下命中 = 事件派发到容器本身且 offsetX 落在滚动条槽）。回底（distance ≤ 2，含点击回底 / End / 会话切换强制回底）、拖动按下、点击按钮、用户向上滚动（任意幅度，以 1s 内有真实用户滚动输入为前提——布局收缩的 scrollTop 回退不误判；同时清零手势累计）任一即隐藏。按钮常驻挂载：`data-hidden` 标记显隐，隐藏态 `pointer-events: none` 不拦点击、不进 a11y 树、不可聚焦；z 序 30——所有真实用户消息常驻 `user-msg-pin` 的 zIndex 10 且消息容器后于按钮绘制，同 z 序会被落进按钮区域的消息盖住，故高于吸附容器（10）、低于会话加载遮罩（40）。点击清滚离抑制并强制回底、恢复自动跟随。自动滚动抑制（滚离标志）与按钮显隐解耦——滚轮上滚仍抑制自动跟随但不再显示按钮；不带未读计数 |
| 发送回底 | 真实用户消息到达即复位滚离抑制并强制回底、恢复自动跟随，判据是「末位是新的真实用户消息」（`isPinnableUserMessage` 且对象实例与上次判定过的不同），与末位之前那条消息的角色 / 来源无关——末位是后台 Bash 通知（`origin=bash`）、子代理 From（`origin=agent`）、压缩摘要（`isCompactSummary`）这类 `role=user` 的系统自动消息，或上一条真实用户气泡时同样回底（specs/defects/user-message-arrival-skips-scroll-to-bottom.md）。系统自动消息自己到达不复位滚离、不把视口拉回底部。会话加载与 `forceScrollKey` 是另外两条强制回底通道 |
| 选择框回底 | 选择框（AskUserQuestion 逐题选择框、权限确认框）弹出时强制回底（问题必须被看到）；应答提交——逐题答案提交、权限点选与文本应答——是用户动作，与发送消息同权，同样复位滚离抑制并强制回底，后续新内容恢复自动跟随。两条路径都经 `forceScrollKey` 通道；应答经工具结果回传、不产生用户消息，「真正的用户消息到达」复位入口不覆盖这里，须由应答提交显式触发（`useAppHandlers` 的应答回调，含 `handleUserChoiceCancel`）。收框有两条触发源、同一个落点：core 的 `userChoiceCanceled`（回复超时 / 会话中止）与发起工具的结果到达（`toolUseId` 匹配）；两者都只清界面状态与当前会话快照，草稿恢复与焦点复位由关闭分支统一处理（specs/050 FR-002 / FR-003） |
| 重试回底 | once 通知上的「重试」（LLM 失败）与「继续」（用户中断）是用户动作，与发送消息、选择框应答同权：点击即复位滚离抑制并强制回底，重试后的流式回复恢复自动跟随。重试不追加用户消息节点，「真正的用户消息到达」复位入口不覆盖这里，须由点击入口显式触发（`App.tsx` 的 `handleRetryQuery` 递增 `forceScrollKey`）。少了这一步，上一轮留下的滚离状态会把重试后的回复挡在视口外——用户点了重试却看不到新内容 |
| 发送模式 | 发送按钮为 split 形态：主按钮恒为立即发送；小三角下拉含「立即发送 / 空闲发送」，两项为当次动作（不记住选择），禁用口径与主按钮一致（无内容 / 输入禁用 / 连接或配置加载中 / 已有忙碌排队项或空闲挂起项）。空闲挂起的语义（webview 本地挂起、快照触发、中止回填、清除与重载丢失）见 FR-003 |
| 自动消息折叠行 | 系统自动消息——后台 Bash 完成通知（`origin = 'bash'`）与子代理 From / To 消息（`origin = 'agent'`）——固定渲染为一行折叠行：`message-square` 图标 + 标题 + 单行摘要 + 右侧附注 + chevron，正文默认收起，点整行（或聚焦后 Enter / 空格）展开。摘要由正文派生、派生只有一份纯函数 `src/webview/autoMessageCard.ts`：完成通知按 core 文案的 `Description:` 行解析出结论（`completed` / `failed` / `stopped`，认不出即 `unknown` 并原样显示该行）与命令描述（摘要里用括号包住），`Duration:` 行作为右侧附注；From 消息取正文首个非空行（去掉标题 / 列表 / 引用 / 强调标记）。标题只表达结论文案（`messagesView.backgroundCompleted` / `backgroundFailed` / `backgroundStopped` / `backgroundNotice`（`unknown` 时的中性标题，不宣称成功或失败）/ `fromAgent`），**颜色与图标不随状态变化**——失败任务与成功任务视觉完全同构。展开态显示原始通知全文（`Task:` / `Description:` / `Duration:` / `Output (first 500 chars):`，stdout 按 `AnsiText` 还原 ANSI 色）或完整 markdown，From 消息额外保留跳转到子代理对话的入口（`messagesView.openAgentConversation`）。这两类消息不参与截断折叠（不挂 `measureTruncation`，避免出现两层「显示完整内容」），也不参与滚动置顶（`isPinnableUserMessage` 排除）。 |
| 一次性通知 | `once: true` 的消息不进 `<sid>.jsonl`、不进内存消息列表与 LLM 上下文；core 只把它记进 `meta.json` 的 `onceMessage`（一个对话至多一条，后到覆盖先到），写入点是 LLM 失败回显 / `*User Interrupted*` 两处，清空时机是任一消息落盘（`touch_metadata`）或整批替换（`replace_messages`）。webview 侧：任何**追加新节点**的入口先剥除已有 once 节点（`stripOnce`），就地更新（工具状态推进 / 参数 / 流式增量）保留；`conversationLoaded` 把 `metadata.onceMessage` 追加到时间线末位，因此时间线至多一条且总在末位。LLM 失败通知（`noticeKind: 'llmError'`，specs/036）在通知末尾渲染「重试」按钮，用户中断通知（`noticeKind: 'userInterrupted'`）在 `*User Interrupted*` 文本后渲染行内「继续」文本（强调色、非斜体、悬停下划线，点击后沿用既有 thinking 动画，不额外加过渡）：两者点击后都在本视图立即剥除该 once 节点（UI 本地决定表现，不等 core 回声），经 `forceScrollKey` 复位滚离抑制并强制回底（见上方「重试回底」行），再上报 `retryQuery` wire 消息（宿主翻译成 `UiEvent.queryRetryRequested`，core 以既有上下文重跑一轮、不追加用户消息；忙碌 / spin 竞态由 core 幂等丢弃）；从 `onceMessage` 恢复的通知入口照常渲染（标记随通知整份落盘），其他 once 通知与常规系统消息不渲染入口。宿主失联提示（`bootstrapCore.ts` 的 `markConnectionSessionsFailed`）只当次显示、不记 meta——此刻 Core 已不可写 |
| 持久化输出预览 | 超过 4K 的工具结果落盘后，消息体替换成 `<persisted-output>` 信封（表头 `Output too large (NKB). Full output saved to: <path>` + `Preview (first NK + last NK):` + 预览正文），由 `Bash` 卡片与 assistant 长文本共用。`Read` 不在其列：它的窗口上限是 10K、按整行截断并自带 `Use offset=N to continue.` 续读 footer，从不落盘（[docs/core/tool-result-limits.md 第 3 节](../core/tool-result-limits.md#3-read-的窗口10k不落盘)）。解析的唯一实现在 `src/webview/persistedOutputParse.ts`：表头按**整行**匹配（`Preview (first NK + last NK):`），收尾标签取**最后一次**出现——路径与正文都来自工具输出，可能含 `Preview` 这个词或两个标签的字面量，按「第一个命中的子串」定位会把预览从错误位置切开 |
| 被 restricted 闸门拦下的 Bash 卡片 | 被 `restricted` 闸门拦下的 Bash 调用（[background-bash.md 第 2 节 FR-005](../features/background-bash.md#fr-005restricted-闸门sleep)）不渲染卡片正文——命令与输出面板都不出，只留时间线上的失败状态点（红点）：命令没执行，工具结果里只有那段给模型看的失败文案。判据是纯函数 `src/webview/restrictedBashCard.ts` 的 `isRestrictedBlockedBash(toolName, status, output)`，三个条件缺一不可：工具是 `Bash`（`RemoteBash` 没有 `restricted` 入参、固定不受本闸门约束）、状态 `fail`、输出与闸门文案逐字相等（文案是 `core-rs/src/tools.rs` 的 `BASH_RESTRICTED_SLEEP_MESSAGE` 在 TS 侧的同一份字面量，跨语言由 `src/test/restrictedBashCard.test.ts` 对着 Rust 常量锁死）。实时与历史恢复走同一条判据——两边拿到的都是工具结果的状态与文案 |
| 压缩历史逐层展开 | 「展开压缩的对话历史」在每个会话有归档且还没展开完所有代次时显示。首次点击上报 `expandCompact`，宿主回一条 `expandCompactDone`（完整展开序列 + 每代起始下标）；此后每点一次都在 webview 本地加深一层（不重复读盘），第 k 次点击显示第 N-k+1 到第 N 代 + 保留区，`depth === 代次数` 后按钮消失。层级只存在视图内存：换会话、新建对话、又收到一次 `compactEnd`（complete）都归零。取不到归档时 `expandCompactDone` 为空载荷——可见集合与层级不变、按钮保留。判定与切片是纯函数 `compactExpand.ts`（`compactGenerations` / `compactVisibleMessages` / `canExpandCompact`），逐层语义见 [docs/features/compaction.md FR-005](../features/compaction.md#fr-005归档与展开) |
| 部署确认框（模态） | 挂载代理部署的确认框是**应用级模态**（specs/059 FR-007）：任一态（`confirm` / `running` / `needsCredential` / `failed`）都遮住整个聊天视图，输入区、对话列表 / 对话树、新建对话入口、历史按钮都不响应点击，焦点在框内、`Tab` / `Shift+Tab` 只在框内控件之间循环（纯函数 `nextFocusIndex` 在 `src/webview/components/focusTrap.ts`），`Escape` 与点遮罩等价于取消。**只读浏览保留**：滚轮转发给消息区，可查看上文判断该不该装，但点击不穿透、不改任何状态。锁的判据是「存在打开中的确认框」或「提交还没拿到裁决」，视图内的切换入口只看 `App.tsx` 的 `conversationSwitchLocked`，视图之外的入口（Electron 标签页 / 原生侧栏 / 菜单动作）由主进程按 `conversationSwitchLockChanged` 上报的视图锁拦住——新增入口因此自动落在锁内，不给每个入口单独加开关 |
| thinking 进行指示 | 查询进行中（`showThinkingAnimation`）的指示按**模式与用户选择的风格**分两种画法，判据只有一处：`src/webview/thinkingFramesParams.ts` 的 `thinkingUsesFrames(mode, style)`——`compacting` 恒用文案（优先级高于用户选择），其余看风格取值（`frames` 帧动画 / `text` 文字动画，默认 `frames`）。风格是宿主事实：`settings.json` 的 `uiThinkingAnimation`，webview 经 `src/webview/thinkingAnimationStyle.ts` 读同步注入的 `window.__uiThinkingAnimation` 并在保存回执到达时更新（改了立即作用于正在显示的那一行，不重挂这次 thinking）；设置面板「界面」分组提供该项，并在选项下方给出**两格真渲染预览**（复用 `ThinkingFrames` / `ThinkingAnimation`，整块 `aria-hidden`——预览不带状态语义，读屏不该念出「正在思考」）。主题不参与该判定，只决定取哪一张 sprite。帧动画画法（`ThinkingFrames.tsx`）：一个元素 + 一张横向 sprite（`src/webview/public/loading/light_sprite.png` 与 `dark_sprite.png`，各 42 帧 × 300×50，由 `npm run gen:frames` 从设计导出件合成，散帧不入库），播放靠两条 CSS 动画挂在同一条 `background-position-x` 上——正片 `steps(42)` 走一遍后不再参与合成，循环段 `steps(21)` 从第 21 帧起无限循环；素材与节拍参数只写在 `thinkingFramesParams.ts`，组件把它们投影成 `--tf-*` 自定义属性，样式表（`src/webview/styles/index.css` 的 `.thinking-frames`）只读这些属性、自己不留素材数字（改显示比例 / 帧数 / 循环起点都不用重算偏移）。落位是**帧内球心压在原状态点的中心**（li 坐标 5px / 12.5px = rail 中心），于是竖线正好穿过毛线球；球心常数两套 sprite 共用一套，两套素材的球心落在同一处（画面内容各主题独立：线的颜色不同——黑线画在深色底上会整个看不见——摆动轨迹也各自成片，不做两套逐像素对账）。元素绝对定位挂在 dot 位，行高仍由 `.thinking-animation-wrapper` 的占位撑住——隐藏态补到 36px 的算式（`[data-hidden]` 那组规则）分母不变，动画出现/消失不改时间线高度。sprite 的地址走元素内联 `backgroundImage`（取哪一张由 `thinkingFramesUri(theme)` 按主题决定，两张的文件名清单在 `THINKING_FRAMES_SPRITES`，与生成脚本共用）：写成自定义属性会被**样式表**的基准解析——构建后样式表落在 webview 的 assets 目录里，相对地址就指到 assets 目录底下去了。RTL 下整条 `scaleX(-1)` 镜像，logical 偏移算式两种方向共用。帧动画恒播、刻意不跟 `prefers-reduced-motion`（Windows 的「动画效果」开关被 Chromium 映射成 reduce，VM / RDP 默认关这项，跟着走会让指示停在静止的第 0 帧；状态语义由 `aria-label` 传达，动效只是装饰，决策与被否决的替代方案见 [ADR-0023](../adr/0023-thinking-frames-ignore-reduced-motion.md)）。文案画法（`ThinkingAnimation.tsx`，两种主题的 `compacting`）：涟漪圆点 + 轮换文案，压缩要有字说在干什么。空态那一处（新对话、还没发消息）两个主题都用帧动画顶掉轮换文案，在 `.empty-state-stack` 里流内居中。锁这套行为的是 `e2e/webview/thinkingFrames.spec.ts`（两个主题各取对 sprite 且球心对 rail / 正片一遍后接循环起点 / compacting 门控 / 帧内容不被消息容器裁切 / 隐藏不改高 / 风格切换就地生效不改行高）与 `e2e/webview/settings.spec.ts`（风格的保存提交、预览两格同源、脏改动与放弃、非法载荷不打开面板）与 `src/test/thinkingFrames.test.ts`（两套 sprite 尺寸与参数一致、`--tf-*` 名字一一对应、`.vscodeignore` 逐张放行——白名单打包漏放行不会报错，对应主题的 thinking 只是空白） |
| 内容搜索定位与高亮 | 宿主 `locateMessage`（specs/070 FR-004）：按 JSONL 行 uuid 滚动到消息节点（`data-node-id`；同一行拆出的 thinking / 正文多个节点时优先带 `mark.search-keyword-hl` 的正文节点）并加短暂定位动画 `.search-locate-flash`；实时流式 assistant 消息落盘前没有 JSONL uuid（`data-node-id` 为空），按 `messageText`（命中正文块全文）在无身份时间线节点里精确匹配兜底；`query` 非空时正文文本块内关键词红色高亮（`mark.search-keyword-hl`；Markdown 走 rehype 插件、真实用户消息纯文本走 React 分段，匹配口径共用 `src/shared/utils/searchMatch.ts`），thinking / 工具卡片 / 压缩摘要 / 系统消息与 bash / 子代理自动通知不消费 `ContentSearchQueryContext`、不高亮；`query` 空串清除高亮；目标节点不存在时经 `NoticeToast` 提示「目标消息已不存在」。 |
| 时间线节点回退 | 时间线每行（`li.msg-timeline-item`）左侧的状态点可右键弹 webview 内的「从这里继续」菜单（不走宿主原生菜单——菜单归属是 webview 状态）；命中范围由纯函数 `isTimelineDotHit` 按坐标限定为状态点（普通 / 运行中圆点、thinking 涟漪与 thinking 帧动画几种画法共用一个命中盒，行内正文与行内其余位置右键不弹菜单）。禁用条件由 `rewindAvailability` 算出（无 `messageUuid` / 压缩摘要 / 会话未空闲 / 末节点），禁用项 `title` 写原因；「会话未空闲」读运行时快照的派生 `idle`，与 core 的忙守卫（`Core::is_session_idle`）同一口径——只有空闲对话能回退。点启用项先弹居中确认框（`RewindConfirmDialog`，默认焦点在取消，规模由 `rewindPreview` 按 core 的截断口径算出），确认后上报 `rewindConversation` wire；截断与文件回滚全在 core（`rewind.rs`），webview 只收 `messagesReplaced` 整批替换 + `conversationRewoundDone` 结果摘要 |
| 电脑操控 MCP 工具卡片 | 内置服务器 `computer-use` 的 `mcp__computer-use__<tool>` 工具经 `src/webview/messages/itemParts.ts` 的 `resolveToolComponent` 走 `src/webview/tools/ComputerUseTool.tsx`；摘要派生只有一份纯函数 `src/webview/computerUseCard.ts`（按工具名映射动作摘要：应用 / 窗口 / 树读取范围与是否增量 / 元素 ID / 坐标 / 按钮 / 次数 / 修饰键 / 是否系统输入 / 文本预览 / 键名 / 等待毫秒），卡片状态与既有工具卡片同口径；`type_text` / `paste` / `select_text` 文本按纯文本渲染（不解析 markdown / HTML），超过 80 字符截断并标注总字符数，换行 / 制表符以转义形式展示；截图结果的 `toolResult.output` 为 `[Image]`、卡片不携带 base64；`isError: true` 的 MCP 错误展示错误原文与错误态；历史重开后卡片与实时一致；其它 MCP 服务器工具走既有通用兜底卡片；新增文案在 `src/webview/i18n/zh.ts` 与 `src/webview/i18n/en.ts` |
