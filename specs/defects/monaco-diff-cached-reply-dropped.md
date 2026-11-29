---
status: 已修
---

# 缺陷：文本查看窗口第二次点「变更」没有任何反应

内置文本查看窗口（`dist/monaco/index.html`，非 Markdown 文件都走它）的变更档只生效一轮：
全文 → 变更 → 全文之后，再点「变更」既不出现左右对比也不进空态，用户看到的是「点了没
反应」——同一份变更视图在打开期间再也回不去。

## 现状

`electron/monaco/main.ts` 把两侧原文的应答缓存在 `state.lastDiff`（specs/040 的「切走再切回
不重取」就靠它），再进变更档时走 `applyDiffReply(state.lastDiff)` 回放这份缓存。而
`applyDiffReply()` 的第一行是**在途请求的过期校验**：

```ts
if (reply.requestId !== null && reply.requestId !== state.pendingDiffRequest) return;
```

新鲜应答通过校验后 `state.pendingDiffRequest` 被清成 `null`，缓存里的 `requestId` 却还是那
一串旧 id——回放时 `requestId !== null` 与 `requestId !== null` 两条同时成立，函数直接在
第一行返回：`state.lastDiff` 保住了，`state.sourceView` 没变、`applySourceView()` 没跑，
页面停在全文档。第三、第四次点「变更」重复同一条路径，因此这一轮之后永远无效。

Markdown 预览窗口没有这个问题：它的回放走 `renderDiffReply()`，不经过请求 id 校验。

复现路径（e2e 已固化，见 RT-1）：git 工作区里从文件树双击一个相对 HEAD 有改动的 `.py` /
`.txt` → 点「变更」（出现左右对比）→ 点「全文」→ 再点「变更」→ 无反应。

## 期望

1. 变更档的应答切走再切回**不重新请求**，且回放与新鲜应答落到页面上的结果一致：`diff` 出
   `DiffEditor`、`empty` 出「没有改动」、`error` 出「无法读取变更，请重试」。
2. 请求 id 校验只服务于「同一窗口在途请求的过期应答」：它拦的是迟到的旧回包，不该拦缓存
   回放。两条路径因此分开——校验在应答入口 `applyDiffReply()`，渲染是纯落地动作
   `renderDiff()`。
3. 来回切换任意多次都保持同一行为；状态按钮的高亮跟着当前档走（变更档高亮「变更」）。

## 不变量

- 过期在途应答仍然丢弃（连点切换时先回的那份不覆盖后发的请求）。
- 在途期间不重复发同一个 diff 请求（`requestDiff()` 的请求 id 覆盖语义保留）。
- Markdown 预览窗口的回放行为不变（它走 `renderDiffReply()`）。
- 变更视图只读；不新增 IPC 通道、不改 `monaco-diff` 载荷形状与落盘格式。
- 空态 / 错误态仍然不是空白编辑器（specs/040 AC-2）。

## 回归测试

- **RT-1**：文本窗口 全文 → 变更 → 全文 → **变更** → 变更仍出现 `.monaco-diff-editor` 且
  「变更」按钮 `aria-pressed="true"`；再走一轮 全文 → 变更 依旧有效（落点：
  `e2e/electron/preview.spec.ts` 的「US-38 specs/040 FR-002 文本窗口：变更档回放缓存应答，
  再次点「变更」仍回到左右对比」）。
- **RT-2**：缓存的是空态应答时同样回放——未改动文件 变更（「没有改动」）→ 全文 → 变更 仍是
  「没有改动」（落点：`e2e/electron/preview.spec.ts` 的「US-38 specs/040 FR-002 文本窗口：
  缓存的是空态时同样回放（再次点「变更」仍给「没有改动」）」）。
- **RT-3**（既有回归）：`e2e/electron/preview.spec.ts` 全文件——变更档首进、回全文、空态、
  非 git 置灰、Markdown 三态都不得回归。

## 验证记录

| 检查 | 命令 | 结果 | 备注 |
| --- | --- | --- | --- |
| 回归用例 RT-1（修复前） | `npx playwright test -c e2e/playwright.config.ts --project=electron-app e2e/electron/preview.spec.ts -g "回放缓存应答"` | 红 | `expect(locator('.monaco-diff-editor')).toBeVisible()` 超时：第二次点「变更」后 diff 未出现（用例第 477 行） |
| 回归用例 RT-1（修复后） | 同上 | 绿 | 3.1s |
| 回归用例 RT-2（修复后） | `… preview.spec.ts -g "缓存的是空态"` | 绿 | 与 RT-1 同一行代码（`selectSourceView()` → `renderDiff()`），红证据同 RT-1；修复后单独跑绿 |
| 既有回归 RT-3 | `… preview.spec.ts`（全文件 15 条） | 绿 | 1.1m（14 条时）+ 单跑 2 条 6.6s |
| 类型检查 | `npm run check-types:electron`、`npm run check-types:e2e` | 绿 | — |
| docs-lint | `npm run test:unit -- docs-lint` | 绿 | 新增本文件后复跑 |
| 过期在途回包仍被丢弃 | — | skipped | 没有可控的「主进程延迟应答」夹具；按代码复核：校验只留在 `applyDiffReply()` 入口，`renderDiff()` 不校验 |
