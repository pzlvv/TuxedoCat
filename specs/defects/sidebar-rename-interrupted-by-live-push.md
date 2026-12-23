---
status: 已修
---

# 缺陷：Electron 侧栏重命名期间实时推送重建条目，focusout 误把半截名称提交

Electron 原生侧栏（`electron/sidebar/main.ts`）在做行内重命名时，只要同一会话有正在进行的
对话，core 推来的 `sessionRuntimeChanged` / `conversationListChanged` 就会让 `render()` 重建
该条目元素（`el.replaceWith(next)`）或按排序移动它（`insertBefore`）。浏览器在被移除 / 移动的
已聚焦输入框上同步派发 `focusout`，而事件的 `input.isConnected` 此时仍为 `true`——现有守卫
因此失效，把程序化 DOM 操作误判为用户提交：`commitRename()` 立刻拿当前半截输入调用
`renameConversation`，输入框消失、标题被提前写盘。

## 现状

- 渲染路径：`render()` 对重命名会话的 `itemHtml()` 含 `<input class="rename-input" value=…>`；
  推送到来的列表 / 状态变化会改变该行 HTML（`running-bar`、`updatedAt`、`messageCount` 等），
  于是阶段 2 用 `el.replaceWith(next)` 重建整行；排序变化时阶段 1 的 `insertBefore` 也会移动
  已聚焦行。
- 提交路径：`listEl` 的 `focusout` 代理判断 `if (!input || !input.isConnected) return;` 后调用
  `commitRename()`。其注释写明意图是「元素已被移除时忽略（避免重建触发误提交）」，但实测
  Chromium（Playwright `chromium` 直接复现 `replaceWith` / `insertBefore` 场景）派发
  `focusout` 时旧输入框的 `isConnected` 仍为 `true`（`replaceWith` 时为 `true`，事件后才变为
  `false`），守卫不成立。
- 复现：启动 Electron 应用 → 发一条会挂起片刻的慢回复（`mockLlm.setHandler` 的
  `{ kind: 'text', delayMs: 1500 }`）→ 会话运行中（`.running-bar` 可见）点「重命名」→ 输入
  「尚未按回车」但不按回车 → 等本轮回复完成的 `sessionRuntimeChanged` / 列表推送落地 →
  重命名输入框消失，条目直接变成标题「尚未按回车」（回归用例已按此先红，见验证记录）。
- 同样的重建在「重命名 A 时另一会话 B 的推送改变排序导致 A 被 `insertBefore` 移动」路径上
  也会触发（移动同样同步派发 `focusout` 且 `isConnected === true`）。

## 期望

1. 重命名进行中，任意推送（列表 / 运行时状态 / 已打开集合 / 完成集合）触发的 `render()`
   不得重建或移动正在重命名的会话行：输入框 DOM 原样保留，焦点、光标 / 选区与输入法组字
   状态不被打断。
2. 由 `render()` 的程序化 DOM 操作引发的 `focusout` 不视为用户提交，不调用
   `renameConversation`、不结束重命名状态。
3. 提交仍然只由 Enter 或真实用户把焦点移出输入框触发；Esc 取消；空白标题不提交。
4. 重命名结束（提交 / 取消）后的下一次渲染，该行恢复按最新事实渲染（标题、消息数、
   时间、运行灯等），列表顺序回归统一排序口径。

## 不变量

- US-21 的行内重命名语义不变：Enter 提交、Esc 取消、空标题不提交、标题 HTML 转义、
  操作按钮组在重命名期间隐藏。
- 其他会话行的增量渲染与重排行为不变（未变化不触碰、变化才替换、顺序用 `insertBefore`）。
- 不新增 / 不改动 IPC 通道、wire 消息与 `meta.json` 落盘格式；提交仍是
  `sidebarAPI.renameConversation(sessionId, title)`。
- 搜索过滤、子会话展开 / 折叠、删除二次确认、智能命名状态与重命名互不影响。

## 回归测试

- **RT-1**：运行中发起重命名并输入半截名称 → 等本轮完成的 `sessionStates` 推送落地（该推送
  会触发一次 `render()`）→ 重命名输入框仍在、保持焦点、值仍是半截输入、名称未被提交 →
  继续输入并按 Enter 才落盘最终标题（落点：`e2e/electron/sessions.spec.ts` 的
  「US-21 重命名输入期间进行中的对话推送不打断输入、不提前提交」）。

## 验证记录

| 检查 | 命令 | 结果 | 备注 |
| --- | --- | --- | --- |
| 回归用例（修复前） | `npx playwright test -c e2e/playwright.config.ts --project=electron-app e2e/electron/sessions.spec.ts -g "重命名输入期间"` | 红 | 完成推送落地后 `.rename-input` 已消失（`toBeVisible` 30s 超时），侧栏条目显示被提前提交的「尚未按回车」 |
| 回归用例（修复后） | 同上 | 绿 | 1 通过 / 0 失败（4.4s）；输入框保留焦点与半截输入，Enter 后才落盘最终名称 |
| 既有回归 | `npx playwright test -c e2e/playwright.config.ts --project=electron-app e2e/electron/sessions.spec.ts` | 绿 | 9 通过 / 0 失败（US-19 / US-20 / US-21 / US-22 与搜索、等待态、loaded 快照用例） |
| 静态检查 | `npm run check-types && npm run lint && npm run check-types:e2e` | 绿 | tsc 三份配置 + eslint + e2e tsconfig 全通过 |
