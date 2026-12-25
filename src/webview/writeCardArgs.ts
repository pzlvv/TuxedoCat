/**
 * Write 卡片的展示参数补齐（`specs/defects/compact-drops-write-card-content.md`）。
 *
 * `contentPreview` / `totalLines` / `isTruncated` 是 core 在权限阶段展开进 `displayArgs`
 * 的展示字段（`core-rs/src/permission.rs` 的 `build_display_args`），只随实时的
 * `toolPermissionRequested` 到达 webview、不落盘。历史恢复的两条路径都只有
 * `tool_use.input` 里的 `content`：
 *
 * - `conversationLoaded` 原样给出 JSONL 的 `tool_use` 结构；
 * - 压缩（`messagesReplaced`）、归档展开（`expandCompactDone`）与对话级回退走 core 的
 *   `build_replay_message_data`，`toolArgs` 是 `tool_use.input` 克隆 + `_meta` 的
 *   before / after，同样没有这三个字段。
 *
 * 所以补齐只在这里实现一份，两条恢复路径共用
 * （`docs/architecture/principles.md` 第 8 节：派生字段从根字段推导、派生逻辑只有一份）。
 *
 * 只补缺失：实时 `addMessage` 带来的 `displayArgs`、`updateToolArgs` 补过的字段原样
 * 保留——`isTruncated: true` 不能被改回 `false`。没变时原引用返回，避免无谓复制。
 */
export function withWriteDisplayArgs(
  toolName: string,
  toolArgs: Record<string, unknown>,
): Record<string, unknown> {
  if (toolName !== 'Write') return toolArgs;
  // 与 core 同口径：没有 `content`（模型漏传 / 校验失败）就没有可预览的写入内容
  if (!toolArgs.content) return toolArgs;
  const content = String(toolArgs.content);
  const needsPreview = !toolArgs.contentPreview;
  const needsTotalLines = !toolArgs.totalLines;
  const needsTruncated = toolArgs.isTruncated === undefined;
  if (!needsPreview && !needsTotalLines && !needsTruncated) return toolArgs;
  return {
    ...toolArgs,
    ...(needsPreview ? { contentPreview: content } : {}),
    ...(needsTotalLines ? { totalLines: content.split('\n').length } : {}),
    ...(needsTruncated ? { isTruncated: false } : {}),
  };
}
