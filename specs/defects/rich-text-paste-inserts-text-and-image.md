---
status: 已修
---

# 缺陷：从 PPT 等富文本来源复制内容，输入框同时插入文本与同内容的渲染图片

在 PowerPoint 里选中文字（或形状）复制，再到主输入框 Ctrl+V：输入框既插入了纯文本，
又在输入框上方挂出一张同一份内容的渲染缩略图；直接发送时文本与图片一起进 `sendMessage`。
Word / Excel 的复制同理。同一份内容被消费了两遍。

## 现状

- `src/webview/InputArea.tsx` 的 `handlePaste` 以「剪贴板里有 `image/*` 文件项」作为进入
  自定义粘贴分支的判据：命中就先 `e.preventDefault()`，随后**既**把
  `clipboardData.getData('text')` 插到光标 / 选区处，**又**把图片文件逐个用 `FileReader`
  读成 data URL 追加进 `pastedImages`（渲染缩略图，发送时进 `sendMessage.images`）。
- PPT / Word / Excel 复制时，Windows 剪贴板为同一份选区同时提供多种表示：纯文本
  （`text/plain`）与选区渲染图（DIB / PNG 位图）；Word / Excel 同理。Chromium
  把后者投影成 `kind: 'file'`、`type: 'image/png'` 的剪贴板项，于是同一次粘贴同时命中
  上面两条写入路径——文本进输入框、渲染图出缩略图。
- [US-6](../../docs/features/user-stories/dialog-core.md#us-6-粘贴图片发送) 定义的场景是
  「粘贴截图」（剪贴板只有图片、没有文本表示），纯文本粘贴走浏览器默认行为
  （[US-1 第 6 条](../../docs/features/user-stories/dialog-core.md#us-1-发送消息并获得流式回复)）。
  「剪贴板同时带可读文本与图片」的取舍从未写进规格；现状把两种表示都收下，等于把同一份
  内容重复贴了一遍。
- 复现路径：PowerPoint 选中若干行文字 → Ctrl+C → 输入框 Ctrl+V → 文本插进输入框、缩略图
  出现在输入框上方；按 Enter 后 `sendMessage` 同时带 `content` 与 `images`。
  e2e 等价复现（不依赖真实 PowerPoint）：向 `textarea.input-textarea` 派发一个
  `clipboardData` 同时含 `text/plain` 字符串项与 `image/png` 文件项的 `paste` 事件
  （`e2e/webview/inputExtras.spec.ts` 的 `pasteTextWithImage`）。

## 期望

- 剪贴板同时带**可读文本**（去掉首尾空白后非空）与图片项时，按文本粘贴：只在光标 / 选区处
  插入该文本，不追加剪贴板里的渲染图（不出缩略图，`sendMessage.images` 不含它）。
- 剪贴板没有可读文本时保持现状：纯图片（截图、复制的图片）或文本项只有空白字符时，图片
  读成缩略图附在输入区，文本区不被空白改写。
- 剪贴板没有图片项时行为不变：交回浏览器默认粘贴（纯文本）。

## 不变量

- US-6 纯图片粘贴路径不变：缩略图、悬停「移除图片」按钮、仅图片也可发送、发送时
  `images` 带 `dataUrl` + `mediaType`、排队 / 回填保留图片数量。
- 文本插入落点与光标口径不变：替换 `selectionStart` 到 `selectionEnd` 的选区、光标落在
  插入文本末尾；空选区即插在光标处。
- 提交未决窗口（`inputReadOnly`）里粘贴仍不改输入区载体
  （[submit-pending-drops-input-focus.md](submit-pending-drops-input-focus.md)）。
- 剪贴板图片的读取方式（`FileReader.readAsDataURL` → `pastedImages` 的 dataUrl）与发送前
  补齐宽高的口径不变。
- 不涉及 wire 协议、宿主与 Core。

## 回归测试

- **RT-1**：剪贴板同时带 `text/plain` 与 `image/png` 时，粘贴只插入文本——textarea 值等于
  文本、`[data-pasted-image]` 数量为 0、随后发送的 `sendMessage` 不带 `images`
  （落点：`e2e/webview/inputExtras.spec.ts` 的「US-6 富文本复制（文本 + 图片）只贴文本、
  不附渲染图片」）。
- **RT-2**：剪贴板文本项只有空白字符 + 图片文件时按图片粘贴——出 1 张缩略图、textarea
  保持为空（落点：`e2e/webview/inputExtras.spec.ts` 的「US-6 剪贴板文本只有空白时按图片
  粘贴」）。
- **RT-3**：纯图片剪贴板仍出缩略图并可随消息发送 `images`——修复前后都必须绿
  （落点：`e2e/webview/inputExtras.spec.ts` 既有用例「US-6 粘贴图片出缩略图，可移除；
  仅图片也可发送，发送时携带图片」）。

## 验证记录

| 检查 | 命令 | 结果 | 备注 |
| --- | --- | --- | --- |
| RT-1（修复前） | `npx playwright test -c e2e/playwright.config.ts --project=webview-ui e2e/webview/inputExtras.spec.ts -g "富文本复制"` | 红 | `toHaveCount(0)` 收到 1：文本插入的同时缩略图也挂上了 |
| RT-2（修复前） | `npx playwright test -c e2e/playwright.config.ts --project=webview-ui e2e/webview/inputExtras.spec.ts -g "只有空白"` | 红 | `toHaveValue('')` 收到 `" \n "`：只有空白字符的文本项也被插进输入框 |
| RT-1 / RT-2（修复后） | `npx vite build && npx playwright test -c e2e/playwright.config.ts --project=webview-ui e2e/webview/inputExtras.spec.ts -g "富文本复制\|只有空白"` | 绿 | 2 用例全过：文本 + 图片只贴文本；只有空白文本时按图片粘贴 |
| 既有回归（输入区 e2e） | `npx playwright test -c e2e/playwright.config.ts --project=webview-ui e2e/webview/inputExtras.spec.ts e2e/webview/inputFocusPendingSubmit.spec.ts` | 绿 | 9 用例全过（含 RT-3 纯图片粘贴与提交未决只读） |
| 既有回归（webview-ui 车道全量） | `npx playwright test -c e2e/playwright.config.ts --project=webview-ui` | 绿 | 206 用例全过 |
| 类型 / lint / e2e 类型 | `npm run check-types && npm run lint && npm run check-types:e2e` | 绿 | — |
| docs-lint | `npm run test:unit -- docs-lint` | 绿 | — |
