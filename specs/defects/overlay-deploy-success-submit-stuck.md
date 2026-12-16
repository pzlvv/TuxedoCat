---
status: 已修
---

# 缺陷：Overlay 部署成功后未结算未决提交，输入区永久停在只读

Overlay 对话走部署闸门时，部署成功且重查能力就绪后，宿主按原载荷把消息直接上行给 Core，
却没有给 webview 回受理回执，也没有任何等价结算。webview 的 `pendingSubmitRef` 从此停在
那次提交上：输入区按「提交未决」保持禁用（文字取 placeholder 色，视觉变灰），输入框里
的原文没有被消费；`commitSubmit` 里的会话 id 结算、归属同步、乐观对话列表与命令历史
也都没有发生。界面表现为「消息卡在输入框、变灰发不出去」，重新打开对话（新 webview
没有未决提交）才恢复。

## 现状

`MountProxyDeploy.finishDeployAndContinue`（`src/host/ui/mountProxyDeploy.ts`）在部署成功
且重查能力为就绪后执行：

1. `gate.succeed()` 推送 `mountProxyDeployState { phase: 'done' }`；
2. `continueBlockedAction(gate.takeBlocked())` 对 `kind: 'message'` 调
   `resumeSendMessage(payload)`，其注入实现（`src/host/ui/webviewMessageHandler.ts` 构造
   `MountProxyDeploy` 处）是 `this.handleUserMessage({ type: 'sendMessage', ...payload })`。

整条成功路径一次都没有调用 `replySubmitAccepted(submitId, sessionId)`，也没有调用
`replySubmitRejected`。webview 侧 `useMessageHandler` 对 `mountProxyDeployState` 的 `done`
分支只执行 `setMountProxyDeployState(null)` 收起对话框，不清 `pendingSubmitRef`、不消费
输入区载体。于是：

- `pendingSubmitRef.current` 永远非空，`App.tsx` 传入的 `submitPending` 恒为 `true`；
  `resolveInputDisabledReason` 返回 `'submitPending'`，`InputArea` 的 textarea 被禁用且
  文字颜色取 `colors.placeholder`（`src/webview/InputArea.tsx`）。
- `commitSubmit` 中的清空输入框 / 清空闲挂起项、`setCurrentSessionId`、
  `setConversationStorage`、乐观列表与命令历史刷新都不执行；尤其新建 Overlay 对话的
  `setConversationStorage('isolated')` 不同步，发布入口要等重新打开对话才出现。
- `buildSubmitPayloadFromInput` 的「已有未决提交直接返回 null」守卫让用户后续再按发送
  也无效。只有销毁重建该对话视图（重新打开对话）才能清掉 webview 内存里的未决提交。

触发面是「本次提交经部署闸门并部署成功」——SSH 远端 Linux 工作区里代理未就绪 / 刚部署
的 Overlay 对话。普通（`send` 裁决）与非 Overlay 路径不经过该分支，所以表现为「有时、
只在 Overlay 对话上」。

## 期望

- **部署成功同样是一次受理**：部署成功且重查能力就绪后，宿主对被拦下的那次提交回
  `userMessageAccepted { submitId, sessionId }`；webview 收到后按既有受理收尾消费载体
  （清输入框 / 清空闲挂起项、结算会话 id、同步归属、写对话列表与命令历史），并按提交时
  固定的 `pending.wire` 快照上行一次 `sendMessage`（`wireAsSendMessage`，不重新采集）。
- **宿主不代发消息**：部署成功的继续动作不再调 `handleUserMessage` 直接上行——否则会与
  webview 受理后的 `sendMessage` 重复。Core 对同一次提交只收到一条 `userMessageSubmitted`。
- **部署成功不是第四种裁决**：仍只有 `userMessageAccepted` / `userMessageRejected` 两种
  回执；失败 / 取消继续回 `userMessageRejected` 且载体不变（既有两条部署通道与轮询收尾
  的不变量不动）。
- **打开对话类闸门不受影响**：`BlockedAction` 的 `kind: 'openConversation'` 成功仍走
  `resumeLoadConversation`，不回提交回执。
- 受理回执到达后未决提交清空，输入区清空并恢复可编辑，`conversationSwitchLocked` 解除。

## 不变量

- 线上 wire 契约不变：`submitMessage` / `userMessageAccepted` / `userMessageRejected` /
  `sendMessage` 的字段集合与语义不变；不新增消息类型或可选成员。
- 原载荷逐字段一致：`commitSubmit` 上行的 `sendMessage` 来自 `pending.wire` 经
  `wireAsSendMessage` 的转换，内容、图片、文件引用、会话配置、模型身份、联网搜索与
  `storage` 与提交时快照相同（`docs/archive/specs/059-overlay-send-preflight-gate/spec.md` FR-005）。
- 取消 / 部署失败：`userMessageRejected` 按 `submitId` 作废提交，输入区与对话列表原样
  （不消费载体、不回填）。
- 「一次只有一条」守卫不变：未决提交期间再次发送返回 null；受理成功后解除。
- 对话切换锁的事实 owner 不变：确认框或未决提交任一为真即锁；受理回执后未决提交清空。

## 回归测试

- **RT-1**：部署成功且重查能力就绪后，宿主对 `submitMessage` 的 `submitId` 回一条
  `userMessageAccepted`（带原 `sessionId`）、不回 `userMessageRejected`，且宿主不直接
  发出 `userMessageSubmitted`（上行由 webview 受理后按原载荷完成）。（落点：
  `src/test/userMessageSubmitAck.test.ts` 的 AC-12 用例）
- **RT-2**：webview 端到端（假宿主按修正后的宿主契约在部署成功时回受理回执）：Overlay 对话
  走到部署成功（免密）后，对话框收起、输入框清空且恢复可编辑、对话切换锁解除，并且只
  上行一条 `sendMessage`，其 `content` / `storage` 与提交快照一致。（落点：
  `e2e/webview/overlayMountProxy.spec.ts` 新增用例）
- **RT-3**：部署失败 / 重查仍不可用继续回 `userMessageRejected`、不误发受理（既有
  `userMessageSubmitAck.test.ts` 的 RT-3 / RT-4 用例保持绿）。

## 验证记录

| 检查 | 命令 | 结果 | 备注 |
| --- | --- | --- | --- |
| 回归用例（修复前）· RT-1 | `npm run test:unit -- user-message-submit` | 红 | 50 通过 / 3 失败：AC-12 部署成功后回受理回执、受理回执带原会话 id、宿主不代发三条断言失败 |
| 回归用例（修复前）· RT-2 | `npx playwright test -c e2e/playwright.config.ts --project=webview-ui -g 部署成功后输入区结算` | 红 | 15s 超时：`textarea.input-textarea` 仍是 disabled 且 value 为「部署成功后的消息」 |
| 回归用例（修复后）· RT-1 / RT-3 / RT-4 | `npm run test:unit -- user-message-submit` | 绿 | 53 通过 / 0 失败（含 RT-3 / RT-4 失败路径） |
| 回归用例（修复后）· RT-2 | `npx playwright test -c e2e/playwright.config.ts --project=webview-ui e2e/webview/overlayMountProxy.spec.ts` | 绿 | 19 passed（含新增「部署成功后输入区结算并恢复可编辑，按原载荷只上行一条 sendMessage」） |
| 既有回归（相关单测） | `npm run test:unit -- docs-lint overlay-open-deploy-gate mount-proxy-gate storage-capabilities-routing input-area-state` | 绿 | 6 个测试文件全部通过 |
| 既有回归（全量单测） | `npm run test:unit` | 绿 | 152 通过 / 0 失败 / 2 跳过（`sidebarDocViewGit` / `sidebarFiles` 环境前置不满足） |
| 类型与静态检查 | `npm run check-types && npm run lint` | 绿 | 三份 tsc 与 eslint 无错误 |
| 真实 SSH 远端端到端 | `npm run test:e2e:electron -- overlayMountProxyRemote` | not-run | 本机无自托管 SSH runner 与远端 sudo 凭证；按既有车道约定由 CI `electron-ssh` 覆盖 |
