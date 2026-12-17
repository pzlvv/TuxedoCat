---
status: 已修
---

# 缺陷：提交未决期间主输入框失焦，远程 SSH 下首次发送后无法直接继续输入

用户按下发送后，消息先上行 `submitMessage`，宿主做完三态裁决才回 `userMessageAccepted`
（`docs/features/user-message-pipeline.md` FR-001 的两段式）。这段未决窗口里输入区按规格是
「只读」（`docs/hosts/webview-facts.md` 第 69 行），但 `InputArea` 把只读实现成了
`disabled`——焦点元素被置为 `disabled` 时 Chromium 会把焦点挪到 `body`，裁决返回后
`disabled` 撤掉，焦点也不会回来。表现是：发完消息后再敲键盘什么都打不出来，必须先点一下
输入框；远程 SSH 工作区下几乎必现（能力查询要经 SSH 连接向远端 Core 走一次网络往返，
未决窗口稳稳跨过一帧渲染），本地 Core 下则看往返与 React 提交的竞速，所以「有时候」。

## 现状

- `src/webview/inputAreaState.ts` 的 `resolveInputDisabledReason` 把 `submitPending` 列为
  禁用原因之一并返回 `'submitPending'`（specs/059 FR-004「未决期间输入区只读」）。
- `src/webview/InputArea.tsx` 把所有禁用原因一视同仁：
  `const isInputDisabled = disabledReason !== null;`，textarea 上写 `disabled={isInputDisabled}`。
  `submitPending` 由 `App.tsx` 传入（`pendingSubmitRef.current !== null`），在
  `useAppHandlers.requestSubmit` 置位，在 `commitSubmit` / `rejectSubmit` 清除。
- 宿主 `WebviewMessageHandler.handleSubmitMessage`（`src/host/ui/webviewMessageHandler.ts`）
  先 `await this.mountProxyDeploy.verdict(sessionId, payload.storage)`；该 `verdict`
  （`src/host/ui/mountProxyDeploy.ts`）**无论归属是否 `isolated`** 都先
  `await requestStorageCapabilities({ sessionId })`，经 `Client.requestCore` 路由到该
  会话所属 Core。远程 SSH 工作区的 Core 在远端，这次查询是一次网络往返。
- 浏览器行为（Chromium 实测）：聚焦中的 textarea 被置 `disabled` → `document.activeElement`
  变为 `BODY`；再撤掉 `disabled` 焦点仍停在 `BODY`。webview 侧在 `commitSubmit` /
  `rejectSubmit` 里没有任何回焦逻辑。
- 复现路径（e2e 假宿主扣住受理回执即可确定性复现，不依赖真实网络）：
  打开 webview → 输入框自动聚焦 → 键入内容按 Enter → `submitMessage` 已上行、受理回执
  被扣住 → `document.activeElement` 不是 textarea（是 `body`）。

## 期望

- 提交未决窗口（`submitPending` 为真）里输入区是**只读**而不是**禁用**：
  - textarea 的 `readOnly` 为真、`disabled` 为假；焦点始终留在主输入框，不因未决而丢失；
  - 只读语义不变：键入不改变输入框内容、自定义粘贴（文本 / 图片，`InputArea.handlePaste`）
    也不得改动载体，发送按钮仍禁用，再按 Enter 不产生第二条 `submitMessage`。
- 裁决返回（受理 `userMessageAccepted` 或拒绝 `userMessageRejected`）后输入框恢复可编辑，
  焦点仍在主输入框——用户不点击、直接键入即可输入下一条消息（远程 SSH 慢裁决后亦然）。
- 其余禁用原因（`providerNotConfigured` / `spinMode` / `conversationEnded`）行为不变：
  仍禁用 textarea、仍按既有 placeholder / 引导覆盖层渲染。

## 不变量

- `resolveInputDisabledReason` 的判定与优先级不变（`submitPending` 仍是一种判别原因，
  `src/test/inputAreaState.test.ts` 锁定）；变化只发生在 InputArea 把该原因投影成 DOM
  属性（只读 vs 禁用）的那一处。
- 未决期间「一次只有一条提交」守卫不变：`buildSubmitPayloadFromInput` 的
  `pendingSubmitRef.current !== null` 仍拦下第二次提交；发送按钮仍禁用。
- 两段式的载体契约不变：裁决到达前不消费载体（不清空、不改值、不建会话 id、不写列表与
  命令历史）；拒绝回执仍不改界面。
- 部署确认框打开时仍是应用级模态、焦点圈在框内（specs/059 FR-007），本修复不触碰。
- 不涉及 wire 协议、宿主裁决逻辑与 Core 行为。

## 回归测试

- **RT-1**：受理回执被扣住（未决窗口）时及释放回执后，主输入框始终持有
  `document.activeElement`，且不点击即可继续键入（落点：`e2e/webview/inputFocusPendingSubmit.spec.ts`
  的「提交未决（受理回执未回）期间与受理之后焦点始终在主输入框」）。
- **RT-2**：未决期间输入区保持只读语义——`readOnly` 为真、`disabled` 为假，键入不改变内容，
  再按 Enter 不产生第二条 `submitMessage`；受理后载体被消费、恢复可编辑、焦点仍在
  （落点：同文件「未决期间输入区保持只读语义：键入不改内容、不产生第二条提交」）。

## 验证记录

| 检查 | 命令 | 结果 | 备注 |
| --- | --- | --- | --- |
| 回归用例（修复前） | `npx playwright test -c e2e/playwright.config.ts --project=webview-ui e2e/webview/inputFocusPendingSubmit.spec.ts` | 红 | 2 failed；RT-1 卡在 `expect.poll(inputHasFocus).toBe(true)`（5000ms 超时，`document.activeElement` 已从 textarea 落到 `body`）；RT-2 同一断点先红。前提断言全绿：启动时焦点在输入框、`submitMessage` 正常上行 |
| 回归用例（修复后） | `npx playwright test -c e2e/playwright.config.ts --project=webview-ui e2e/webview/inputFocusPendingSubmit.spec.ts` | 绿 | 2 passed（5.9s）：RT-1 / RT-2 全过；修复为未决窗口投成 `readOnly`（非 `disabled`），并给 `handleKeyDown` / `handlePaste` 补只读守卫 |
| 既有回归（单测） | `npm run test:unit` | 绿 | 153 通过 / 0 失败 / 2 跳过（跳过为既有环境前置 `sidebarFiles` / `sidebarDocViewGit`）；`inputAreaState` / `userMessageSubmitAck` 等全过 |
| docsLint（聚焦复跑） | `npm run test:unit -- docs-lint` | 绿 | docsLint 49 项、docsLintLocalOnlyPaths 7 项全过（本规格回填绿行并改 `status: 已修` 后） |
| 既有回归（webview e2e 全车道） | `npx playwright test -c e2e/playwright.config.ts --project=webview-ui` | 部分验证 | 191 passed / 13 failed：失败集中在 `e2e/webview/sendModes.spec.ts` / `e2e/webview/jumpToBottom.spec.ts` / `e2e/webview/messagePresentation.spec.ts` / `e2e/webview/inputExtras.spec.ts`，均为「挂载后 500ms 启动初始化清掉即时 `fill`」的既有竞态——同一用例（`e2e/webview/sendModes.spec.ts` 的「下拉列出」）在未含本修复的 main 上同样失败；本缺陷的 RT-1 / RT-2 与 `e2e/webview/pendingSubmitStartup.spec.ts` / `e2e/webview/overlayMountProxy.spec.ts` 等通过。失败用例都不涉及本次改动的焦点路径，且不在 smoke 闸门内 |
| 静态检查 | `npm run check-types` / `npm run lint` / `npm run check-types:e2e` | 绿 | 主 / webview / electron / e2e 四份 tsconfig 与 eslint 均无输出 |
