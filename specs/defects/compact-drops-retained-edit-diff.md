---
status: 已修
---

# 缺陷：压缩后保留区的 Edit / Write 卡片丢失 diff

压缩会整文件重写会话 JSONL，并用内存里的消息快照通过 `messagesReplaced` 重建 UI。
Edit / Write 的 diff 字段（`beforeContent` / `afterContent` / `contextBefore` /
`contextAfter` / `startLine` / `endLine`）由 Core 在权限判定后以追加的
`tool_use_update` 记录写进会话文件（`record_tool_diff_meta`），加载历史时才回放到对应
`tool_use` 的 `_meta` 上；内存里的消息从来没有这些字段。压缩时快照既不回放这些更新，
整文件重写又会把 `tool_use_update` 记录从会话文件里删掉，于是保留区最近几条 Edit /
Write 消息在压缩完成后（`messagesReplaced`）与之后重新打开会话时都没有 diff；归档区
写出的消息同样缺 diff，展开归档也看不到。

## 现状

- 写侧：`core-rs/src/engine/message.rs` 的 `record_tool_diff_meta` 把 diff 字段追加成
  一条 `tool_use_update` 记录（`history::append_tool_use_update`）。落盘的
  `assistant` 消息与这条记录是两行，内存里 `tool_use` block 的 `_meta` 只有
  `toolCallTimestamp`。
- 读侧：`core-rs/src/history.rs` 的 `parse_messages` 在加载历史时用
  `apply_tool_use_updates` 把 `tool_use_update` 的 `meta` 合并进 `tool_use._meta`
  （合并不整体替换）。
- 压缩：`core-rs/src/compact.rs` 的 `compact_and_apply_messages` 取
  `state.messages.clone()` 作快照；`compact_conversation` 从快照切保留区 / 归档区，
  归档由 `append_compact_archive` 写盘，随后 `history::replace_messages` 用
  `build_post_compact_messages` 整文件重写会话 JSONL，最后
  `replay::replay_messages_to_ui` 用同一份快照产出 `messagesReplaced`。快照不经过
  `parse_messages` 的更新回放，而会话文件里既有的 `tool_use_update` 记录又被整文件
  重写带走 —— 保留区与归档区的 Edit / Write 都失去 diff 字段。
- 复现（仓库根）：
  `npm exec -- node scripts/test-core.mjs --manifest-path core-rs/Cargo.toml compact_keeps_edit_diff`。
  当前两条新增用例均红：`messagesReplaced` 里保留区 Edit 卡片的
  `toolArgs.beforeContent` 为 `null`；归档消息经 `build_replay_message_data` 重放出的
  Edit 卡片同样为 `null`。

## 期望

1. **保留区不丢 diff**：压缩完成后 `messagesReplaced` 里的 Edit / Write 卡片仍带
   `toolArgs.beforeContent` / `afterContent`（与压缩前是同一份内容），与
   `build_replay_message_data` 对正常历史的重放同口径。
2. **整文件重写后仍可恢复**：压缩把会话 JSONL 重写为
   `[边界标记, 摘要, ...保留区]`（[compaction.md FR-003](../../docs/features/compaction.md#fr-003压缩流程与落盘)）
   后，保留区 `tool_use` 的 `_meta` 仍带 diff 字段——用 `history::load_messages`
   重新加载会话即可重放出同样的卡片。
3. **归档区同样保留**：归档记录里的 `tool_use` 仍带 diff 字段，展开归档
   （[compaction.md FR-005](../../docs/features/compaction.md#fr-005归档与展开)）重放时
   卡片同样有 diff。
4. **不牵动请求与 wire 形状**：diff 字段仍只服务 UI（请求载荷里由
   `strip_non_llm_block_fields` 剔除），不新增事件或消息字段。

## 不变量

- 压缩流程与事件序不变（[compaction.md FR-003](../../docs/features/compaction.md#fr-003压缩流程与落盘)）：
  compactBegin → 摘要 → compactEnd(complete) → 归档写盘 → 整文件重写 jsonl + meta
  压缩标记 → `messagesReplaced`。
- 归档按代次累积、只增不改的规则不变（[compaction.md FR-005](../../docs/features/compaction.md#fr-005归档与展开)）。
- 保留区按条数截断与 `sanitize_tool_pairing` 的配对修复不变。
- `tool_use_update` 的加载回放顺序与「`meta` 合并不整体替换」语义不变
  （`history::apply_tool_use_updates`）。
- 请求载荷仍不带 `_meta` / `beforeContent` 等 UI 专用字段；
  `estimate_request_tokens` 的压缩后上下文占用口径不变。
- `messagesReplaced` 的 wire 载荷形状不变。
- 会话落盘仍只有 Core 写（[docs/core/standalone-core-boundaries.md 第 2 节](../../docs/core/standalone-core-boundaries.md#2-宿主侧的-core-事实读取)）。

## 回归测试

- **RT-1**（保留区重放 + 落盘）：真实 Edit 轮次后手动压缩（保留区含该 Edit），
  `messagesReplaced` 的 Edit 卡片 `toolArgs.beforeContent` / `afterContent` 等于文件
  原文与改后文；`history::load_messages` 重新加载后保留区 `tool_use._meta` 同样带这
  两个字段（落点：`core-rs/src/compact_engine_tests.rs` 的
  `compact_keeps_edit_diff_of_retained_messages`）。
- **RT-2**（归档区重放）：Edit 轮次后追加 40 条消息把它挤进归档区再压缩，
  `load_compact_archive_records` 的归档消息经 `build_replay_message_data` 重放出的
  Edit 卡片仍带 `beforeContent` / `afterContent`（落点：
  `core-rs/src/compact_engine_tests.rs` 的 `compact_keeps_edit_diff_of_archived_messages`）。

## 验证记录

| 检查 | 命令 | 结果 | 备注 |
| --- | --- | --- | --- |
| 回归用例（修复前） | `npm exec -- node scripts/test-core.mjs --manifest-path core-rs/Cargo.toml compact_keeps_edit_diff` | 红 | 2 条失败：`compact_keeps_edit_diff_of_retained_messages` 的 `messagesReplaced` 断言 `toolArgs.beforeContent` 为 `Null`（期望 `"alpha\nbeta\ngamma\n"`）；`compact_keeps_edit_diff_of_archived_messages` 的归档重放断言同样为 `Null` |
| 回归用例（修复后） | `npm exec -- node scripts/test-core.mjs --manifest-path core-rs/Cargo.toml compact_keeps_edit_diff` | 绿 | 2 通过 / 0 失败 |
| 既有回归 | `npm run test:core` | 绿 | core-rs 1295 通过 / mount-proxy-rs 9 通过，0 失败 |
| 格式检查 | `npm run fmt:rust:check` | 绿 | 四个 crate 均无 diff |
| 静态检查 | `npm run check-types && npm run lint` | 绿 | 三份 tsconfig + eslint 均通过 |
| 文档守卫 | `npm run test:unit -- docs-lint` | 绿 | 49 + 7 通过 / 0 失败（含缺陷规格结构检查） |
