---
status: 已修
---

# 缺陷：压缩后 Write 卡片丢失写入内容

Write 卡片的写入内容预览（`contentPreview`）与行数（`totalLines`）是 core 在权限阶段
展开的展示字段（`displayArgs`），只随实时的 `toolPermissionRequested` 到达 webview，不落盘。
压缩（`messagesReplaced`）、归档展开（`expandCompactDone`）与对话级回退走的是另一条路：
core 重放 JSONL 产出显示消息，webview 用 `toUiMessage` 铺进消息区——那条路不补这三个
字段，于是压缩后 Write 卡片的写入内容整块消失，只剩路径与「0 行」。

## 现状

- 实时路径：`core-rs/src/permission.rs` 的 `build_display_args` 把 `contentPreview`
  （写入的完整内容）、`totalLines`（按 `\n` 切分的行数）、`isTruncated: false` 放进
  `displayArgs`；宿主 `src/host/ui/toolHandler.ts` 的 `requestToolPermission` 用
  `addMessage` 上架卡片，卡片拿得到完整写入内容。
- 历史加载路径：`conversationLoaded` 的消息是 JSONL 的 `tool_use` 原样结构
  （只有 `input.content`）。webview 的 `restoreMessagesFromConversation`
  （`src/webview/hooks/handlers/shared.ts`）就地从 `toolArgs.content` 补
  `contentPreview` / `totalLines` / `isTruncated`，卡片照常显示。
- 压缩后 / 归档展开 / 对话级回退：core 的 `replay.rs` 的 `build_replay_message_data`
  用 `tool_use.input` 的克隆 + `_meta` 的 `beforeContent` / `afterContent` 组装
  `toolArgs`，同样没有上述三个字段；webview 收到后经
  `handleConversationMessagesReplaced`（`src/webview/hooks/handlers/conversationHandlers.ts`）
  与 `handleConversationExpandCompactDone` 的 `toUiMessage` 铺进消息区，而
  `toUiMessage` 不做 Write 的补齐。
- 表现：`src/webview/tools/WriteFile.tsx` 用 `contentPreview` 决定预览区与展开按钮
  （`{contentPreview && …}`、`{isExpanded && contentPreview && …}`），`totalLines` 缺失时
  取 0。压缩后保留区的 Write 卡片因此只显示路径 + 「0 行」，没有内容预览、也没有展开按钮；
  展开压缩历史后归档区里的 Write 卡片同样为空。
- 复现（手工）：会话里让模型 Write 一个文件 → 触发压缩（保留区含该 Write）→ 压缩完成后
  卡片内容预览消失、行数显示 0；点「展开压缩的对话历史」后归档里的 Write 卡片同样为空。
- 与 `specs/defects/compact-drops-retained-edit-diff.md` 同一刀口的剩余一半：那一处修的是
  Edit / Write 的 `beforeContent` / `afterContent`（来自 `_meta`），这三个
  `displayArgs` 派生字段不在其列。

## 期望

1. **压缩后不丢内容**：`messagesReplaced` 里的 Write 卡片带 `contentPreview`（等于写入的
   完整内容）、`totalLines`（写入内容按 `\n` 切分的行数）、`isTruncated: false`——与实时
   上架、`conversationLoaded` 两条路径同一份派生（[US-14 AC-2](../../docs/features/user-stories/messages.md#us-14-工具调用卡片)）。
2. **归档展开与对话级回退同口径**：`expandCompactDone` 与回退后的 `messagesReplaced`
   里，Write 卡片同样带这三个字段。
3. **已有值不覆盖**：实时 `addMessage`（`displayArgs` 已带这三个字段）与
   `updateToolArgs` 之后到达的卡片，三个字段原样保留（`isTruncated: true` 不能被改成 false）。

## 不变量

- 只在字段缺失时补：`contentPreview` / `totalLines` 缺（`undefined` / 空串）才补，
  `isTruncated` 为 `undefined` 才补。
- 非 `Write` 工具卡片的 `toolArgs` 不被改写；没有 `content` 的 Write 卡片（模型漏传 /
  校验失败）不凭空补字段。
- 派生实现只有 TS 侧一份纯函数，`conversationLoaded` 与 `messagesReplaced` 两条恢复
  路径共用它，不各写一遍（[principles.md 第 8 节](../../docs/architecture/principles.md#8-契约只写现状派生字段从根字段推导)）。
- 不改任何 wire 消息 / 事件载荷 / 会话落盘格式：`build_replay_message_data` 的输出形状、
  `normalizeToolInput` 的 double-encode 解包语义、`toUiMessage` 的其余字段映射均不变。

## 回归测试

- **RT-1**：`toUiMessage` 收到一条 `build_replay_message_data` 形态的 Write 卡片
  （`toolArgs: { file_path, content }`，无 `contentPreview`）→
  `toolArgs.contentPreview === content`、`totalLines === content.split('\n').length`、
  `isTruncated === false`（落点：`src/test/writeCardDisplayArgs.test.ts` 的
  `RT-1 toUiMessage 给重放形态的 Write 卡片补齐内容预览与行数`）
- **RT-2**：`toUiMessage` 收到已带三字段的 Write 卡片（实时 `displayArgs` 形态，含
  `isTruncated: true`）→ 三个字段原样保留，不被覆盖（落点：同一测试文件的
  `RT-2 已带展示字段的 Write 卡片不被改写`）
- **RT-3**：`restoreMessagesFromConversation`（`conversationLoaded`）对 Write 卡片仍补齐
  三字段——历史加载路径的补齐并入同一份派生后不丢（落点：同一测试文件的
  `RT-3 conversationLoaded 仍给 Write 卡片补齐展示字段`）

## 验证记录

| 检查 | 命令 | 结果 | 备注 |
| --- | --- | --- | --- |
| 回归用例（修复前） | `npm run test:unit -- write-card-display-args` | 红 | RT-1 失败：`toUiMessage` 后 `toolArgs.contentPreview` 为 `undefined`（期望 `'alpha\nbeta\n'`），`totalLines` 与 `isTruncated` 同样缺失 |
| 回归用例（修复后） | `npm run test:unit -- write-card-display-args` | 绿 | 9 通过 / 0 失败（RT-1 / RT-2 / RT-3） |
| 既有回归 | `npm run test:unit` | 绿 | 161 文件全绿（2 个与本次无关的 skip：sidebarFiles、sidebarDocViewGit），含 `search-highlight` 的 `toUiMessage` / `restoreMessagesFromConversation` 用例 |
| 静态检查 | `npm run check-types && npm run lint` | 绿 | 三份 tsconfig + eslint 均通过 |
| 文档守卫 | `npm run test:unit -- docs-lint` | 绿 | 通过（含缺陷规格结构检查） |
