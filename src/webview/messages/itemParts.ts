/**
 * 消息渲染的共享零件：工具组件映射表与 memo 比较器。
 *
 * 都必须是模块级稳定引用——每次渲染新建对象 / 函数会让 memo 与 React 的 props 比较
 * 全部失效（工具卡片与时间线会跟着整棵树重渲染）。
 */
import type React from 'react';
import * as ToolComponents from '../tools';
import { isComputerUseTool } from '../computerUseCard';

/**
 * Pre-computed stable tool component map — created once outside the component
 * to avoid re-creating the object on every render.
 */
export const TOOL_COMPONENT_MAP: Record<string, React.ComponentType<any>> = {
  'Bash': ToolComponents.Bash,
  'Read': ToolComponents.ReadFile,
  'ReadFile': ToolComponents.ReadFile,
  'Write': ToolComponents.WriteFile,
  'WriteFile': ToolComponents.WriteFile,
  'Edit': ToolComponents.EditFile,
  'EditFile': ToolComponents.EditFile,
  'Glob': ToolComponents.Glob,
  'Grep': ToolComponents.Grep,
  'WebSearch': ToolComponents.WebSearch,
  'WebFetch': ToolComponents.WebSearch,
  'TodoWrite': ToolComponents.TodoWrite,
  'Agent': ToolComponents.Agent,
  'Reply': ToolComponents.ReplyTool,
  'Transfer': ToolComponents.Transfer,
  'RemoteBash': ToolComponents.RemoteBash,
  'Skill': ToolComponents.Skill,
  'AskUserQuestion': ToolComponents.AskUserQuestion,
  'QueryUserMemory': ToolComponents.QueryUserMemory,
};

/**
 * 工具名 → 卡片组件。
 *
 * 内置 `computer-use` MCP 服务器的工具名是 `mcp__computer-use__<tool>` 的**动态集合**
 * （`core-rs/src/mcp.rs` 的 `build_mcp_tool_name`，specs/072 FR-013），只能按前缀判定，
 * 不能进上面的静态表。其余 MCP 工具（用户自定义服务器 / 改过名的服务器）与未登记
 * 工具返回 undefined，走 `MessageItems.tsx` 的通用兜底卡片（只显示工具名）。
 */
export function resolveToolComponent(toolName: string): React.ComponentType<any> | undefined {
  if (isComputerUseTool(toolName)) return ToolComponents.ComputerUseTool;
  return TOOL_COMPONENT_MAP[toolName];
}

/**
 * Shallow equality for toolArgs/meta 等浅层对象字段。
 * 嵌套大对象（beforeContent/afterContent 等）不做深比较，避免 O(n) 遍历大字符串。
 */
function shallowEqualRecord(a: Record<string, any> | undefined, b: Record<string, any> | undefined): boolean {
  if (a === b) return true;
  if (!a || !b) return false;
  const aKeys = Object.keys(a);
  const bKeys = Object.keys(b);
  if (aKeys.length !== bKeys.length) return false;
  for (const key of aKeys) {
    if (a[key] !== b[key]) return false;
  }
  return true;
}

/**
 * 智能转义数字区间中的波浪号（1~100、0xFFFF~0xFF、50%~80% 等）。
 * 只要波浪号前后任意一侧是数字（含十进制、十六进制、百分数）就转义，
 * 避免被 Markdown/GFM 误解析为删除线。只处理普通文本段，
 * 跳过 fenced code block 和 inline code，避免代码里出现多余的 \。
 */
export function escapeNumericTildeInMarkdown(text: string): string {
  if (!text.includes('~')) return text;
  return text
    .split(/(```[\s\S]*?```|`[^`\n]*`)/g)
    .map((part, index) => {
      // 奇数段是代码（split 捕获组），保持原样
      if (index % 2 === 1) return part;
      return part.replace(
        /((?:0[xX][0-9A-Fa-f]+|\d+(?:\.\d+)?|[0-9A-Fa-f]{2,})%?)~|~((?:0[xX][0-9A-Fa-f]+|\d+(?:\.\d+)?|[0-9A-Fa-f]{2,})%?)/g,
        (match, left, right) => `${left ?? ''}\\~${right ?? ''}`
      );
    })
    .join('');
}

/**
 * Custom comparator for MessageItem — only re-render when visible message
 * content fields actually change. Compares shallow fields plus toolArgs/meta
 * 的浅层内容；toolArgs 变化时工具组件必须能收到新 args（例如 updateToolArgs
 * 补全 WebSearch 参数、EditFile 清空 before/afterContent）。
 * Also compares colors and isDark to detect theme changes.
 */
export function areEqual(prevProps: any, nextProps: any): boolean {
  const prev = prevProps.message;
  const next = nextProps.message;
  // 置顶状态只影响用户消息的边框/背景，必须参与比较，否则 sticky 消息拿不到 pinned 变化
  if (prevProps.pinned !== nextProps.pinned) return false;
  // 会话跳转入口必须参与比较：漏掉会让「先无回调、后有回调」的渲染停在旧闭包上，
  // 表现为点 From/子代理链接没反应（onExpandToggle 则相反，刻意不比较，见 1527 行说明）
  if (prevProps.onNavigate !== nextProps.onNavigate) return false;
  // 重试 / 继续回调同理：失败与中断 once 通知的入口拿旧闭包会发不出 retryQuery（specs/036）
  if (prevProps.onRetryQuery !== nextProps.onRetryQuery) return false;
  if (prev === next && prevProps.colors === nextProps.colors && prevProps.isDark === nextProps.isDark) return true;
  if (prevProps.colors !== nextProps.colors) return false;
  if (prevProps.isDark !== nextProps.isDark) return false;
  if (prev.role !== next.role) return false;
  if (prev.content !== next.content) return false;
  // once 标记与通知类别决定系统消息是否带入口（重试 / 继续）：同文案的 once 节点
  // 被另一类通知替换时内容不变，漏比这两项会停在旧闭包的渲染上（specs/036 / US-2）。
  if (prev.once !== next.once) return false;
  if (prev.noticeKind !== next.noticeKind) return false;
  if (prev.status !== next.status) return false;
  if (prev.toolCallId !== next.toolCallId) return false;
  if (prev.isCompactSummary !== next.isCompactSummary) return false;
  if (prev.hasBorder !== next.hasBorder) return false;
  if (prev.origin !== next.origin) return false;
  if (prev.isStreaming !== next.isStreaming) return false;
  if (prev.streamId !== next.streamId) return false;
  if (prev.outputTokens !== next.outputTokens) return false;
  if (prev.reasoningTokens !== next.reasoningTokens) return false;
  if (prev.param !== next.param) return false;
  if (prev.filePath !== next.filePath) return false;
  if (prev.fileSelectedLines !== next.fileSelectedLines) {
    const prevSel = prev.fileSelectedLines;
    const nextSel = next.fileSelectedLines;
    if ((prevSel?.start ?? null) !== (nextSel?.start ?? null)) return false;
    if ((prevSel?.end ?? null) !== (nextSel?.end ?? null)) return false;
  }
  if (prev.toolName !== next.toolName) return false;
  if (!shallowEqualRecord(prev.toolArgs, next.toolArgs)) return false;
  if (!shallowEqualRecord(prev.meta, next.meta)) return false;
  return true;
}

/**
 * Custom comparator for SegmentTimeline — compare messages array by content
 * key fields instead of reference identity, to prevent unnecessary re-renders
 * when the array reference changes but content is identical.
 */
export function areSegmentTimelineEqual(prevProps: any, nextProps: any): boolean {
  if (prevProps.segmentIndex !== nextProps.segmentIndex) return false;
  if (prevProps.isLastSegment !== nextProps.isLastSegment) return false;
  if (prevProps.showThinkingAnimation !== nextProps.showThinkingAnimation) return false;
  if (prevProps.animationMode !== nextProps.animationMode) return false;
  if (prevProps.colors !== nextProps.colors) return false;
  if (prevProps.isDark !== nextProps.isDark) return false;
  // 会话空闲事实与消息数组无关：菜单开着时会话转忙（或转空闲）也要重算菜单项可用性
  // （spec 039 FR-005）。不比较它，菜单会停在弹出那一刻的判定上。
  if (prevProps.sessionIdle !== nextProps.sessionIdle) return false;
  if (prevProps.lastNodeId !== nextProps.lastNodeId) return false;
  const prevMsgs = prevProps.nonUserMsgs;
  const nextMsgs = nextProps.nonUserMsgs;
  if (prevMsgs === nextMsgs) return true;
  if (prevMsgs.length !== nextMsgs.length) return false;
  for (let i = 0; i < prevMsgs.length; i++) {
    const a = prevMsgs[i];
    const b = nextMsgs[i];
    if (a === b) continue;
    if (a.content !== b.content) return false;
    if (a.status !== b.status) return false;
    if (a.role !== b.role) return false;
    // 同文案的 once 节点可能被另一类通知替换：入口显隐读这两项，必须参与比较
    if (a.once !== b.once) return false;
    if (a.noticeKind !== b.noticeKind) return false;
    if (a.toolCallId !== b.toolCallId) return false;
    // 流式结束标记与完成后才有的 outputTokens / reasoningTokens 必须能传到
    // ThinkingMessage，否则组件会一直停留在流式统计上无法收敛。
    // streamId 变化（如切回已打开对话时重新关联统计）也必须能传下去。
    if (a.isStreaming !== b.isStreaming) return false;
    if (a.streamId !== b.streamId) return false;
    if (a.outputTokens !== b.outputTokens) return false;
    if (a.reasoningTokens !== b.reasoningTokens) return false;
    // toolArgs / toolName / meta 变化（updateToolArgs 补 Edit diffHunks、
    // WebSearch 参数、toolMetaData 更新等）必须触发重渲染，
    // 否则内层 MessageItem 拿不到新 args，工具预览不显示。
    if (a.toolName !== b.toolName) return false;
    if (!shallowEqualRecord(a.toolArgs, b.toolArgs)) return false;
    if (!shallowEqualRecord(a.meta, b.meta)) return false;
  }
  return true;
}
