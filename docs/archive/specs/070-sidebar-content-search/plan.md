# 实施方案：Electron 侧栏标题过滤与异步内容搜索

本方案把 `specs/070-sidebar-content-search/spec.md` 的标题过滤增强、回车内容搜索、异步逐项显示、每对话 5 项上限、清除按钮、点击跳转与关键词高亮落到现有 Electron 侧栏 / Core / webview 三层：

- 会话内容归 Core（含远程工作目录），新增 `UiRequest.conversationContentSearchRequested`：宿主一次只问**一个会话**，Core 读该会话已落盘 JSONL、按口径筛出正文 text 块并匹配关键词，返回前 5 项命中与命中总项数（`{ ok: true, totalHits, hits }` 或 `{ ok: false, error }`）。
- Electron 主进程负责「按对话 `updatedAt` 倒序逐个请求 Core → 把每个会话的结果回推侧栏」，侧栏只消费单个会话结果并立即追加 DOM——扫描顺序、取消（代次令牌）和增量显示都在宿主侧完成；内容读取不落宿主磁盘（远程工作目录同口径）。
- 侧栏（`electron/sidebar/`）负责输入即标题过滤 + 红色高亮 + 清除按钮；回车进入内容搜索态，逐会话调用 IPC 并逐个追加分组（每组最多 5 项，溢出标注），点击命中通过新 IPC 打开对话并请求定位。
- 定位与正文高亮下发到 webview：新增 `HostToWebviewMessage.locateMessage`（`sessionId` / `messageUuid | null` / `messageText | null` / `query` / `requestId`）。主进程在会话装载完成（`ui.onConversationLoaded`）或视图已打开时下发；webview 按持久化消息 `uuid` 定位 DOM（`data-node-id`），滚动并短暂闪烁；实时流式产生的 assistant 消息在落盘前没有 JSONL uuid（`data-node-id` 为空），以命中正文块全文 `messageText` 在无身份时间线节点里精确匹配兜底。同时把当前内容搜索关键词作为上下文，正文文本块内关键词红色高亮（排除块不消费该高亮）。

## 技术方案

### 1. Core：单会话正文内容搜索

- `core-rs/src/history.rs` 新增 `search_conversation_content(session_id, project, query) -> Result<(Vec<Value>, usize), String>`：
  - 读 `<project>/<sid>.jsonl`（`NotFound` 视为空会话返回 `Ok(([], 0))`；其他 IO 错误返回 `Err`，供宿主按单对话失败计数），用 `parse_messages` 按既有展示顺序重建消息。
  - 只遍历 `type == "user" | "assistant"` 且非 `silent` / `isMeta` / `isCompactSummary` 的消息；正文只取 `message.content`：字符串整体视为一个正文块，数组只取 `type == "text"` 的块（`thinking` / `tool_use` / `tool_result` 天然跳过）。
  - 关键词 `trim` 后小写化，对每个正文块做大小写不敏感、非重叠的字面子串计数；`occurrences > 0` 时计 1 项命中；按消息顺序取前 `CONTENT_SEARCH_HIT_LIMIT = 5` 项，`totalHits` 统计全部命中项。
  - 命中项形状：`{ messageId: <消息 uuid>, role: "user" | "assistant", text: <正文块全文>, occurrences: <块内次数> }`。块全文交给 UI 截取上下文片段并高亮（片段算法单源在 TS 侧）。
- `core-rs/src/ui_request.rs` 增加 `conversationContentSearchRequested` 分支：
  - 缺 `sessionId` / `workspacePath` / `query` 或空白 `query` → `Err`（请求非法）；
  - 业务读取失败回 `{ ok: false, error }`；成功回 `{ ok: true, totalHits, hits }`。
- `core-rs/src/frame_loop.rs` 的 `is_slow_ui_request` 纳入该请求（读会话 JSONL 可能很大，走独立线程应答，不阻塞帧循环）。
- `core-rs/fixtures/eventTypes.json` 的 `uiRequests` 补 `conversationContentSearchRequested`（Rust 分支覆盖测试读它）。

### 2. 共享契约与宿主路由

- 新增 `src/shared/conversationSearch.ts`：`ConversationSearchHit` / `ConversationSearchResult`（判别联合：`ok: true` 带 `totalHits` / `hits`，`ok: false` 带 `error`）。
- `src/shared/AssistantEventBus.ts`：
  - `UiRequest` 新增 `{ type: 'conversationContentSearchRequested'; sessionId: string; workspacePath: string; query: string }`；
  - `UiRequestResultMap` 新增对应结果类型 `ConversationSearchResult`。
- `src/host/coreFacts.ts` 新增 `requestConversationContentSearch({ sessionId, workspacePath, query })`（宿主唯一 Core 请求入口）。
- `src/host/Client.ts` 的 `connectionForRequest`：`conversationContentSearchRequested` **按 `workspacePath` 路由**（放在通用 `sessionId` 路由之前）——未打开的会话不在 `sessionToConnection` 表里，按 `sessionId` 会落空；`workspacePath` 对本地走路径判等、对远程走逐字比较，与 `conversationListRequested` 同口径。
- Core 无需新增 CoreEvent：宿主逐会话请求即可做到「搜出一个显示一个」，且天然可取消（丢弃过期会话结果）。

### 3. Electron 侧栏（`electron/sidebar/`）

- `index.html`：搜索框包 `.search-box`，右侧内嵌 `#searchClear` 清除按钮（默认 `hidden`）。
- `styles.css`：清除按钮、`mark.search-hl` 红色高亮、内容结果分组（`.group` / `.group-head` / `.hit` / `.hit-role` / `.hit-snippet` / `.hit-occ` / `.group-more`）、扫描中指示与迷你 spinner；附深 / 浅色主题两套颜色。
- `searchView.ts`（新，纯函数）：`highlightHtml(text, query)`（转义 + 红色 `<mark class="search-hl">`）、`snippetHtml(text, query)`（折叠空白 + 关键词前后截取 + 省略号 + 高亮）、`buildContentGroupHtml(conv, result, query, activeSessionId)`（分组头 + 最多 5 项命中 + 溢出说明「仅显示前 N 项 · 共 M 项匹配」）。
- `main.ts`：
  - 搜索状态：`searchQuery`（trim 后原文）、`searchMode: 'title' | 'content'`、`searchGeneration`（取消令牌）、`contentSearchState: 'idle' | 'running' | 'done' | 'failed'`。
  - 标题模式：输入即时过滤（`toLowerCase().includes`），标题用 `highlightHtml` 高亮；footer 保持 `N / M 个对话`；无匹配时显示「没有匹配的对话标题」+「按 Enter 搜索消息内容」；清空恢复全量。
  - 清除按钮：`input.value.length > 0` 时可见；点击（或输入框 Esc）清空输入、取消扫描、退出内容搜索、通知主进程清高亮、恢复全量列表并回焦。
  - Enter（忽略输入法组字）：非空词启动内容搜索；`searchMode === 'content' && state !== 'failed'` 时重复 Enter 为 no-op，失败后允许原词重试。
  - 内容搜索：按 `(updatedAt ?? createdAt)` 倒序逐会话 `await window.sidebarAPI.searchConversationContent(...)`；每拿到一个有命中的会话立即 `insertAdjacentHTML` 追加分组；无命中不占位；`ok:false` 累计失败数继续扫描；IPC reject（整体通道失败）中止并显示「搜索消息内容失败」空态。扫描中 footer 显示 `搜索中 scanned/total · groups 个对话 · hits 项命中`；结束移除扫描指示，footer 显示 `X 个对话 · Y 项命中`（有失败追加 `· K 个对话读取失败`）；0 命中显示空态「没有匹配的消息内容」+ 排除说明。
  - 进入内容搜索时调 `setContentSearchQuery(query)`；修改输入 / 清除 / Esc / 切换工作目录时递增代次取消并调 `setContentSearchQuery('')`。`render()` 在内容搜索态跳过标题列表重建（DOM 归内容搜索管），工作目录空态 / 等待态照常。
  - 点击事件（`bindListEvents`）：`.hit` 加 active 并 `openConversationAtMessage(sessionId, project, messageId, searchQuery)`；`.group-head` 复用 `openConversation`；`setActive` 同时切换 `.item` / `.group-head` 的 active。
- `types.ts` / `sidebarPreload.ts`：`SidebarAPI` 增加 `searchConversationContent`（invoke）、`setContentSearchQuery`（send）、`openConversationAtMessage`（send）。

### 4. Electron 主进程（`electron/main.ts`）

- 新增 `sidebar:search-conversation-content`（`ipcMain.handle`）：`isSidebarSender` 校验；校验 `sessionId` / `project` / `query`；调 `requestConversationContentSearch`。保留 e2e 专用 `E2E_SLOW_SEARCH_MS` 延迟钩子（与现有 `E2E_SLOW_LIST_MS` 同形态，读环境变量，不进产品路径默认行为）。
- 新增 `sidebar:set-content-search-query`（`ipcMain.on`）：更新主进程 `sidebarContentSearchQuery`，清空时清 pending locate；对 `chatViews.getLoadedSessionIds()` 逐个 `uiHost.sendToWebview({ type: 'locateMessage', sessionId, messageUuid: null, query, requestId })` 下发高亮 / 清除。
- 新增 `sidebar:open-conversation-at-message`（`ipcMain.on`）：调既有 `openConversationFromSidebar` 做锁 / 工作目录 / 视图切换校验；返回失败直接放弃。成功后若会话已在已打开集合（`getLoadedSessionIds()`）立刻下发 `locateMessage`，否则登记 `pendingSidebarLocate`（单槽，后点覆盖先点，保证 AC-15 最后一次点击为准）。
- 扩展现有两处落定出口：
  - `ui.onConversationLoaded(sessionId)`：`revealOpen` 后，若 `pendingSidebarLocate.sessionId === sessionId` 下发定位并清空；否则若当前有内容搜索关键词，补发 `messageUuid: null` 的高亮消息（覆盖在内容搜索期间新打开的对话）。
  - `ui.onConversationOpenRejected(sessionId)`：清掉匹配的 pending locate 再走既有撤销。
- 辅助：`sendSidebarLocateMessage(sessionId, messageUuid, query)` 递增 `requestId` 并经 `uiHost.sendToWebview` 按 `sessionId` 路由到对应视图。

### 5. webview 定位与关键词高亮

- `src/host/webviewMessages.ts`：`HostToWebviewMessage` 增加 `{ type: 'locateMessage'; sessionId: string; messageUuid: string | null; messageText: string | null; query: string; requestId: number }`；`messageText` 是命中正文块全文，供实时流式 assistant 消息（落盘前无 JSONL uuid）兜底匹配。
- `src/webview/hooks/useMessageHandler.ts` + `handlers/conversationHandlers.ts`：新增 `handleConversationLocateMessage`，设置 `contentSearchQuery` 与 `locateRequest`（`messageUuid` 非空才建立定位请求）；App 新增对应 state 并注入 handlerProps。
- 恢复消息身份：`src/webview/hooks/handlers/shared.ts` 的 `restoreMessagesFromConversation` 把持久化消息的 `convMsg.uuid` 复制到恢复出的 UI 消息 `messageUuid`（用户消息、assistant text / thinking / toolcall），`toUiMessage` 透传 `msg.messageUuid`（实时用户消息 / 工具卡片 / 重放路径）——`SegmentTimeline` 的 `data-node-id` 因此对历史与实时消息可用；用户消息气泡容器补 `data-node-id`（`MessagesView.tsx` 的 pin 组内层 div 与 segment 用户消息 div）；实时流式 assistant 正文尚无 uuid，定位 effect 在 uuid 未命中时按 `messageText` 在无身份时间线节点里精确匹配兜底。
- `src/shared/utils/searchMatch.ts`（新，纯函数）：`searchMatchRanges(text, query)`（大小写不敏感、字面、非重叠，用转义后的 `RegExp` 与 `gi`）与 `splitSearchHighlightSegments(text, query)`。
- `src/webview/searchHighlight.tsx`（新）：
  - `ContentSearchQueryContext`（App 在 `MessagesView` 外层提供当前关键词；memo 组件通过 context 收到变更）；
  - `rehypeSearchHighlight(query)`：rehype 插件遍历 hast 文本节点，把匹配片段替换为 `<mark class="search-keyword-hl">`（跳过 script/style）；用于 `MessageItems` 的两处 `ReactMarkdown`（assistant 正文、agent 自动消息正文），`useMemo` 依赖含 query；
  - `highlightPlainText(text, query)`：真实用户消息的纯文本 `<p>` 片段用 React 节点包裹 `<mark>`；
  - 排除块（ThinkingMessage / ToolCallMessage / compact 摘要 / SystemMessage）不消费该 context，天然不高亮。
- `MessagesView.tsx`：
  - 新 props `locateRequest?: { messageUuid: string; requestId: number } | null`、`onLocateSettled?: (found: boolean) => void`；
  - effect：`locateRequest` 变化且非加载中 → 在容器内找 `[data-node-id="<uuid>"]`（若多个同 uuid 如 thinking+text 共用一行，优先包含 `mark.search-keyword-hl` 的节点）；找到则移除旧 `.search-locate-flash`、加 class、`scrollIntoView({ behavior: 'smooth', block: 'center' })`、1.6s 后移除 class 并回调 `found: true`；未找到回调 `found: false`；
  - App：`onLocateSettled(false)` 时 `pushNotice('messagesView.locateTargetMissing', {}, 'info')`；i18n zh/en 补「目标消息已不存在」。
- `src/webview/styles/index.css`：`mark.search-keyword-hl`（深 / 浅主题红色高亮）与 `.search-locate-flash` 关键帧。

## 受影响模块与契约

| 模块 / 文件 | 改动 | 契约影响 |
| --- | --- | --- |
| `core-rs/src/history.rs` | 新增 `search_conversation_content` / `CONTENT_SEARCH_HIT_LIMIT` | 无（内部读取口径，复用 `parse_messages`） |
| `core-rs/src/ui_request.rs` | 新增 `conversationContentSearchRequested` 分支 | `UiRequest.conversationContentSearchRequested` |
| `core-rs/src/frame_loop.rs` | `is_slow_ui_request` 纳入新请求 | 无 |
| `core-rs/fixtures/eventTypes.json` | `uiRequests` 补成员 | 无（fixture 同步） |
| `src/shared/conversationSearch.ts` | 新增命中 / 结果类型 | 新共享类型（无宿主 API） |
| `src/shared/utils/searchMatch.ts` | 新增匹配区间 / 分段纯函数 | 无 |
| `src/shared/AssistantEventBus.ts` | `UiRequest` 与 `UiRequestResultMap` 新增成员 | `UiRequest.conversationContentSearchRequested` |
| `src/host/coreFacts.ts` | 新增 `requestConversationContentSearch` | 无（宿主入口） |
| `src/host/Client.ts` | `connectionForRequest` 按 `workspacePath` 路由新请求 | 无 |
| `src/host/webviewMessages.ts` | `HostToWebviewMessage` 新增 `locateMessage`（含 `messageText` 兜底文本） | `HostToWebviewMessage.locateMessage` |
| `electron/sidebar/index.html` / `styles.css` / `main.ts` / `types.ts` / `sidebarPreload.ts` | 清除按钮、标题高亮、内容搜索异步扫描 / 分组 / 取消、三类 IPC | `SidebarAPI` 新增 3 个成员；Electron 私有 IPC `sidebar:search-conversation-content` / `sidebar:set-content-search-query` / `sidebar:open-conversation-at-message` |
| `electron/sidebar/searchView.ts` | 新增侧栏搜索纯渲染函数 | 无 |
| `electron/main.ts` | 3 个侧栏 IPC 处理器、locate 状态与下发、`onConversationLoaded` / `onConversationOpenRejected` 扩展、e2e 延迟钩子 | Electron 私有 IPC 与 `locateMessage` 下发 |
| `src/webview/hooks/useMessageHandler.ts` / `handlers/conversationHandlers.ts` / `handlers/shared.ts` | `locateMessage` 分支、恢复与实时消息 `messageUuid` 载体（`restoreMessagesFromConversation` + `toUiMessage`） | 消费 `HostToWebviewMessage.locateMessage` |
| `src/webview/App.tsx` / `MessagesView.tsx` / `messages/MessageItems.tsx` / `searchHighlight.tsx` / `styles/index.css` | 定位效果、正文高亮、缺失提示、i18n | 无 |
| `e2e/electron/sidebarSearch.spec.ts` | 新增 Electron 整应用用例 | 无 |
| `src/test/sidebarSearch.test.ts` / `src/test/searchHighlight.test.ts` / `src/test/clientConnection.test.ts` | 新增 / 扩展单测 | 无 |
| `docs/architecture/events.md` / `docs/architecture/core-ui-separation.md` / `docs/core/standalone-core.md` / `docs/hosts/electron-multi-workspace.md` / `docs/hosts/host-matrix.md` / `docs/hosts/webview-ui.md` / `docs/features/user-stories*` | 文档同步 | 事件词汇表 / US 基线 |

## 宪章检查

- [x] 分层与依赖（[AGENTS.md 第 1 节](../../AGENTS.md#1-分层与依赖评审必查)）：Core 只读自身 `history` / `config`，不依赖宿主；共享类型在 `src/shared/`（`conversationSearch.ts`、`utils/searchMatch.ts` 无宿主 API import）；`src/host/` 不 import `vscode` / `electron`，Electron IPC 只在 `electron/`；无 `host.kind` 嗅探。侧栏与 webview 都只经既有 IPC / wire 契约通信。
- [x] 架构铁律（[AGENTS.md 第 4 节](../../AGENTS.md#4-架构铁律docsarchitectureprinciplesmddocsarchitectureprinciplesmd)）：不过度 fallback——单对话读取失败计 `K 个对话读取失败`、整体通道失败显示失败空态而非 0 命中；契约必选字段（`sessionId` / `workspacePath` / `query`、`messageUuid` 用 `null` 表达无目标而非可选）；会话内容读取 owner 仍是 Core（宿主只经 `UiRequest`，不读会话文件）；5 项上限的唯一实现点在 Core（`CONTENT_SEARCH_HIT_LIMIT`），侧栏按返回项渲染并显示溢出说明。
- [x] Core 行为与落盘格式同步义务（[AGENTS.md 第 5 节](../../AGENTS.md#5-工作流)）：Core 改动只在 `core-rs/src/history.rs` / `ui_request.rs` / `frame_loop.rs` 与 `core-rs/fixtures/eventTypes.json`；不改变任何落盘格式（只读 `<sid>.jsonl`）；两侧测试：`history_tests.rs` 锁定检索口径与上限、`main_tests.rs` 锁定请求应答、TS 侧 `clientConnection.test.ts` 锁定路由、`eventTypes.json` 同步。
- [x] 文档同步义务（[AGENTS.md 第 0 节](../../AGENTS.md#0-文档要求)）：按 spec 影响基线同步 `events.md`（UiRequest 数量与事件总数，行数不增）、`core-ui-separation.md` §3.6、`standalone-core.md` §4（UiRequest 名单与 23 个）、`electron-multi-workspace.md` §9/§13/§15、`host-matrix.md` §6、`webview-ui.md` §11、user-stories（US-19 与新增 US-83 + e2e 映射）；落地后 `npm run test:unit -- docs-lint` 绿。

## 被否决的替代方案

- **Core 一次性 HTTP / 请求返回全部会话命中**：一次扫描所有会话再返回，远程大目录会把所有 JSONL 读取压在一个响应里、首屏等待长且无法逐步显示；改为宿主逐会话请求 + 立即回推。
- **新增 CoreEvent 流式事件 + 取消 UiEvent**：需要在 Core 内起后台扫描线程、维护跨帧取消表与两套事件词汇表；首版用同步单会话请求 + 宿主代次取消即可满足「从近到远、搜出一个显示一个、可取消」，事件面最小。若后续单会话 JSONL 读取成本成为瓶颈，再在 Core 侧加扫描会话句柄。
- **Electron 主进程直接读会话 JSONL**：违反会话落盘归 Core 的边界（`docs/architecture/layering.md` / `docs/core/standalone-core.md`），且远程工作目录的会话文件只在远端 Core 机器上；否决。
- **在 webview DOM 上后处理文本节点加 `<mark>`**：外部改 React 管理的文本节点会在重渲染时失配；改为 rehype 插件（Markdown 路径）+ React 节点分段（纯文本路径），走 React 正常渲染。
- **在侧栏渲染全部命中再由 CSS 截断到 5 项**：会让超长对话把全部命中文本搬过 IPC；改为 Core 只返回前 5 项 + `totalHits`，UI 用 `totalHits` 渲染溢出说明。
- **为主进程定位加新的 webview 双向手猜协议（查询 DOM / 回执）**：定位与高亮都是宿主通知 + webview 展示，新增一条 `HostToWebviewMessage.locateMessage` 即可；缺目标消息的提示由 webview 本地 `NoticeToast` 呈现，不回传宿主。
