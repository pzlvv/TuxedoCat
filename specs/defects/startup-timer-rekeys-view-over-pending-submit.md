---
status: 已修
---

# 缺陷：启动定时器在两段式提交在途时生成第二个会话 id，把已晋升的视图改键到无人使用的会话

新对话的**第一条消息**抢在挂载后 500ms 的启动定时器之前上行 `submitMessage`（specs/059
两段式的第一段），而受理回执 `userMessageAccepted` 在定时器触发之后才到达时，`onStartup`
（`src/webview/hooks/useAppHandlers.ts`）会生成**第二个**会话 id 并上行
`startNewConversation`；Electron 宿主收到后经 `registerSession` 把 `ChatViewManager`
的视图键从提交会话改键到新 id。受理到达后整个回合跑在提交会话里，而已打开会话集合指向
新 id——`isSessionOpen()` 对提交会话恒为 false，manual 模式的权限确认被
`UserChoiceQueue` 登入 pending 后**永不投递**（不弹框、回合挂死、无报错）。

这是 [first-message-preempts-view-registration](first-message-preempts-view-registration.md)
（已修）的第二形态：第一形态修复让 `submitMessage` 上行时正确晋升视图键（`electron/main.ts`
的 `establishesViewSession`），但晋升之后视图键仍可能被启动定时器的 `startNewConversation`
覆盖；且第一形态修复所依赖的早退守卫「如果已有 session，不重复生成」在两段式下失效——
`currentSessionIdRef` 要到受理（`commitSubmit`）才写入，在「提交上行 → 受理回执」窗口内
它是 null，守卫拦不住定时器。

## 现状

时序（Electron 宿主，新对话视图，无 initialSessionId）：

1. 视图挂载，`App.tsx` 的启动定时器在挂载 +500ms 触发；`ChatViewManager` 里该视图是
   `new-` 临时键。
2. 用户在 500ms 内发出首条消息：`buildSubmitPayloadFromInput` 算好会话 id X 随
   `submitMessage` 上行，`pendingSubmitRef` 登记；**`currentSessionIdRef` 仍为 null**
   （`useAppHandlers.ts`：「会话 id 在提交时算好并随载荷带走……但只在受理时才写进当前
   会话」）。
3. 宿主收到 `submitMessage`：来源视图是 `new-` 临时键 → `registerSession(sender, X)`
   晋升视图键为 X（第一形态修复覆盖的两个上行阶段之一，正常生效）。
4. 启动定时器触发（受理回执尚在途）：`onStartup` 读 `currentSessionIdRef.current`
   为 null → 生成第二个会话 id Y，上行 `startNewConversation` Y。
5. 宿主收到 `startNewConversation` Y：`establishesViewSession` 恒真 →
   `registerSession(sender, Y)`。`ChatViewManager.registerSession` 按 webContents 找到
   视图条目（键为 X），删除 X 条目、改键为 Y；`getLoadedSessionIds()` 从此含 Y 不含 X。
6. 受理回执到达：`commitSubmit` 把 UI 当前会话结算为 X 并上行 `sendMessage` X；宿主的
   晋升条件要求来源视图键仍是 `new-`（此时是 Y）——不再晋升。X 从此进不了
   「已打开会话」集合。
7. 回合在会话 X 上跑，manual 模式下工具权限确认到达：`UserChoiceQueue.enqueue` 查
   `isSessionOpen(X)` 为 false → 登入 pending；没有任何后续事件会对 X 触发
   `onSessionLoaded`——永不投递。

附带损害（不依赖 manual 模式）：宿主对 Y 走完整 `handleStartNewConversation`
（core 侧 `conversationStarted` 预建引擎、回推默认值、设标题），侧栏绿点亮在 Y；
`onStartup` 把 `newChatSessionRef` 写成 Y 后，`commitSubmit` 的清理条件
（当前会话 === newChatSessionRef）不成立，新对话草稿暂存残留。

证据链均为代码路径（评估段只读代码）：`useAppHandlers.ts` 的 `onStartup`
（守卫只读 `currentSessionIdRef`）、`buildSubmitPayloadFromInput` / `requestSubmit` /
`commitSubmit`（ref 只在受理写入）、`electron/main.ts` 的 `establishesViewSession`
（`startNewConversation` 无条件建立视图身份、`sendMessage` 晋升要求 `new-` 键）、
`electron/ChatViewManager.ts` 的 `registerSession`（按 webContents 改键）、
`src/host/ui/webviewMessageHandler.ts` 的 `isSessionOpen`、`src/shared/UserChoiceQueue.ts`
的 enqueue（open=false 挂 pending）。

## 期望

- 启动定时器触发时若**有提交在途**（`pendingSubmitRef` 非空），`onStartup` 不得生成
  新会话 id、不得上行 `startNewConversation`——会话身份已随 `submitMessage` 上行，由
  受理路径（`commitSubmit`）结算，视图身份已由宿主在 `submitMessage` 上行时确立
  （first-message-preempts-view-registration 的期望第一节）。
- 提交在途时启动初始化**推迟而不是丢弃**：提交受理后 `currentSessionIdRef` 已写入，
  推迟后的重入被既有早退守卫拦住（与「受理先于定时器」的快路径同态）；提交被拒绝 /
  取消后 pending 清空、ref 仍为 null——启动初始化照常补做（修复前该路径本来就会完成
  初始化，不得因本修复丢失）。
- 「受理先于定时器」的既有快路径行为不变：`onStartup` 因 ref 已有值早退，不发任何消息。

## 不变量

- 两段式提交语义不变（specs/059）：`onStartup` 的推迟不消费载体、不改变
  `pendingSubmitRef` 的生命周期，受理 / 拒绝回执的处理路径不动。
- first-message-preempts-view-registration 的不变量全部保持：视图身份三个入口、
  晋升先于 `markSessionUsed`、`getLoadedSessionIds()` 定义不变、`handleStartNewConversation`
  的重语义不扩展到 sendMessage 路径、UserChoiceQueue 的投递语义不变。
- 预热视图激活路径（`activatePrewarmedView` → `onStartupRef.current()`）行为不变：
  该路径不存在提交在途，推迟分支不触发。
- 推迟重入必须终止：pending 在受理 / 拒绝 / 取消三条路径都会清空或结算，重入循环
  不得在提交落定后继续空转（受理后由 ref 早退终止；拒绝后做一次完整初始化后终止）。

## 回归测试

- **RT-1**：`e2e/webview/pendingSubmitStartup.spec.ts`——假宿主新增「扣住受理回执」
  开关（`setSubmitAcceptHold` / `releaseSubmitAcceptance`），记录每条上行的时间戳与
  输入框出现时刻（≈ App 挂载时刻）。用例：输入框出现后立即发送首条消息（断言上行落在
  挂载 +500ms 窗口内，即竞态确实被踩中），假宿主扣住受理回执不放；等定时器触发点
  （挂载 +500ms）过去后释放受理，等回合完成。断言：上行时间线中不得出现
  `startNewConversation` 携带与提交会话不同的第二个会话 id；受理后 `sendMessage` 使用
  提交会话 id 且助手回复正常渲染（快路径不受影响）。（落点：
  `npm run test:e2e:webview -- pendingSubmitStartup`）

## 验证记录

| 检查 | 命令 | 结果 | 备注 |
| --- | --- | --- | --- |
| 回归用例（修复前） | `npm run test:e2e:webview -- pendingSubmitStartup` | 红 | 核心断言失败：上行时间线出现 `startNewConversation` 携带与提交会话不同的第二个会话 id（`session_…_ne569x8` ≠ 提交会话）——启动定时器在提交未决时生成了新 id 并上报 |
| 回归用例（修复后） | 同上（先 `npm run build:webview` 重建产物） | 绿 | RT-1 全部断言通过：前提（提交上行落在定时器截止前）、无第二个会话 id 的 `startNewConversation`、受理后 `sendMessage` 用提交会话 id 且回复正常渲染 |
| 既有回归（类型 / lint） | `npm run check-types && npm run lint` | 绿 | — |
| 既有回归（单测全套） | `npm run test:unit` | 绿 | 142 通过 / 2 跳过（sidebarFiles、sidebarDocViewGit 环境前置不满足）；docsLint 两项在本表写入前红（验证记录缺「修复后绿」行），写入后复跑绿 |
| 既有回归（docs-lint） | `npm run test:unit -- docs-lint` | 绿 | 验证记录补齐后复跑 |
| 既有回归（webview e2e 车道） | `npm run test:e2e:webview` | 红 | **与本修复无关的既有环境问题**：本机大面积时序失败（输入被配置握手重渲染清空、轮次不推进）。已做基线 A/B——stash 本修复、重建产物后同跑 conversation.spec，同样 7/13 红且失败集合一致（含本次未触碰的用例），证明非本修复引入；本机负载敏感，权威判定以 CI 的 ui 车道为准 |

