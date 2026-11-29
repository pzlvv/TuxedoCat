import React, { useRef, useEffect, useLayoutEffect, useMemo, memo, useCallback, useState } from 'react';
import ReactMarkdown from 'react-markdown';
import remarkGfm from 'remark-gfm';
import remarkMath from 'remark-math';
import rehypeRaw from 'rehype-raw';
import rehypeKatex from 'rehype-katex';
import { Icon } from './Icon';
import { ThinkingAnimation } from './ThinkingAnimation';
import { ThinkingFrames } from './ThinkingFrames';
import { thinkingUsesFrames } from './thinkingFramesParams';
import { useUiThinkingAnimation, type UiThinkingAnimation } from './thinkingAnimationStyle';
import { ConversationLoading } from './ConversationLoading';
import InlineCode from './components/InlineCode';
import { measureTruncation, releaseTruncation } from './hooks/measureTruncation';
import { AnsiText, hasAnsi } from './ansi';
import { PersistedOutputBox, isPersistedOutput } from './tools/persistedOutput';
import * as ToolComponents from './tools';
import type { Message, Colors } from './types';
import { postMessage } from './webviewEnv';
import { getPlaceholderLogoUri } from './placeholderLogo';
import { DecorativeLogo } from './DecorativeLogo';
import { profileLog } from './debug';
import { t } from './i18n';
import { isTimelineDotHit, rewindAvailability } from './rewindTimeline';
import { StreamStatsLabel } from './StreamStatsLabel';
import { uiFontSizePx } from './fontSize';
import { isAutoMessageOrigin as isAutoOrigin } from '../shared/utils/messageOrigin';
import { firstLineSummary, parseBackgroundCompletion } from './autoMessageCard';
import { isToolCardRunning } from './toolCardStatus';

/**
 * Pre-computed stable tool component map — created once outside the component
 * to avoid re-creating the object on every render.
 */
const TOOL_COMPONENT_MAP: Record<string, React.ComponentType<any>> = {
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
  'Skill': ToolComponents.Skill,
  'AskUserQuestion': ToolComponents.AskUserQuestion,
  'QueryUserMemory': ToolComponents.QueryUserMemory,
};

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
function escapeNumericTildeInMarkdown(text: string): string {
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
function areEqual(prevProps: any, nextProps: any): boolean {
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
function areSegmentTimelineEqual(prevProps: any, nextProps: any): boolean {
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

/* ------------------------------------------------------------------ */
/*  ToolCall message sub-component                                     */
/* ------------------------------------------------------------------ */
const ToolCallMessage = memo(function ToolCallMessage({
  message,
  colors,
  isDark,
  onNavigate,
  onExpandToggle,
  onBeforePreviewRender,
}: {
  message: Message;
  colors: Colors;
  isDark: boolean;
  onNavigate?: (sessionId: string, workspaceId?: string | null) => void;
  onExpandToggle?: (isOpen: boolean) => void;
  onBeforePreviewRender?: () => void;
}) {
  const toolName = message.toolName || 'Unknown';
  const status = message.status || 'running';
  const toolArgs = message.toolArgs || {};

  const ToolComponent = TOOL_COMPONENT_MAP[toolName];

  if (ToolComponent) {
    return (
      <ToolComponent
        toolName={toolName}
        args={toolArgs}
        status={status}
        output={message.content}
        isDark={isDark}
        colors={colors}
        toolCallId={message.toolCallId}
        isStreaming={message.isStreaming}
        onNavigate={onNavigate}
        onExpandToggle={onExpandToggle}
        onBeforePreviewRender={onBeforePreviewRender}
      />
    );
  }

  return (
    <div
      className="inline-flex items-center"
      style={{
        color: colors.textSystem,
        fontSize: uiFontSizePx(12.5),
        minHeight: '32px',
        marginTop: '-3.5px',
      }}
    >
      {/* 未知工具兜底：仍显示默认图标，保证所有工具卡片都有图标 */}
      <Icon name="wrench" size={12} style={{ color: colors.textSystem, flexShrink: 0 }} />
      <span
        style={{
          fontWeight: 700,
          fontSize: uiFontSizePx(12.5),
          color: colors.toolName,
          whiteSpace: 'nowrap',
          flexShrink: 0,
          marginLeft: '8px',
        }}
      >
        {toolName}
      </span>
    </div>
  );
}, areEqual);

/* ------------------------------------------------------------------ */
/*  User message sub-component                                         */
/* ------------------------------------------------------------------ */

/** 折叠行摘要的最大字符数（只截长度，实际省略仍由 CSS 按宽度做） */
const AUTO_MESSAGE_SUMMARY_CHARS = 200;

/**
 * 系统自动消息的折叠行（`docs/hosts/webview-ui.md` 第 11 节「自动消息折叠行」）：
 * 后台 Bash 完成通知与子代理 From / To 消息共用同一行形态——图标 + 标题 + 单行摘要 +
 * 右侧附注 + 展开按钮，正文默认收起。
 *
 * 一行只放得下「谁 + 一句话」，因此摘要必须由正文派生（`autoMessageCard.ts` 的纯函数），
 * 组件不另拼文案；状态（成功 / 失败 / 中止）只体现在标题文字上，不改变颜色与图标——
 * 失败的任务与成功任务视觉上完全同构。
 */
const AutoMessageHead = memo(function AutoMessageHead({
  colors,
  label,
  summary,
  metaText,
  expanded,
  onToggle,
}: {
  colors: Colors;
  /** 行首标题（状态文案 / 来源标签），已本地化 */
  label: React.ReactNode;
  /** 单行摘要（description / 正文首行） */
  summary: string;
  /** 右侧附注（后台任务时长）；null 时省略 */
  metaText: string | null;
  expanded: boolean;
  onToggle: () => void;
}) {
  return (
    <div
      role="button"
      tabIndex={0}
      aria-expanded={expanded}
      // 整行是交互元素：置顶容器不给它「点击空白跳回原位」
      data-no-jump=""
      onClick={onToggle}
      onKeyDown={(e) => {
        if (e.key === 'Enter' || e.key === ' ') {
          e.preventDefault();
          onToggle();
        }
      }}
      className="auto-msg-head flex w-full items-center gap-1 rounded cursor-pointer ui-fs-12-5"
      style={{ minHeight: '24px', padding: '2px 6px' }}
    >
      {/* 图标与颜色统一：成功 / 失败 / 中止、后台任务 / 子代理全部一致 */}
      <Icon name="message-square" size={12} style={{ color: colors.harness, flexShrink: 0 }} />
      <span style={{ color: colors.textSystem, flexShrink: 0 }}>{label}</span>
      <span
        style={{
          color: colors.textPrimary,
          minWidth: 0,
          flex: 1,
          overflow: 'hidden',
          textOverflow: 'ellipsis',
          whiteSpace: 'nowrap',
        }}
      >
        {summary}
      </span>
      {metaText !== null && (
        <span
          style={{
            color: colors.textSystem,
            opacity: 0.7,
            flexShrink: 0,
            paddingLeft: 8,
            fontVariantNumeric: 'tabular-nums',
          }}
        >
          {metaText}
        </span>
      )}
      <Icon
        name="chevron-right"
        size={11}
        className="transition-transform"
        style={{
          color: colors.textSystem,
          opacity: 0.6,
          flexShrink: 0,
          transform: expanded ? 'rotate(90deg)' : 'none',
        }}
      />
    </div>
  );
});

/** 展开后的正文框（与折叠行视觉分层：缩进 + 细边框 + 次级底色） */
const AutoMessageBody = memo(function AutoMessageBody({
  colors,
  children,
}: {
  colors: Colors;
  children: React.ReactNode;
}) {
  return (
    <div
      className="ui-fs-12 leading-relaxed"
      style={{
        margin: '2px 0 4px 18px',
        padding: '7px 10px',
        border: `1px solid ${colors.border}`,
        borderRadius: 8,
        backgroundColor: colors.bgSecondary,
        overflowWrap: 'break-word',
        wordBreak: 'break-word',
      }}
    >
      {children}
    </div>
  );
});

const UserMessage = memo(function UserMessage({
  message,
  colors,
  isDark,
  pinned,
  onNavigate,
  onExpandToggle,
}: {
  message: Message;
  colors: Colors;
  isDark: boolean;
  /** 滚动置顶（sticky 吸附）时，背景/边框由外层置顶容器绘制 */
  pinned?: boolean;
  /** 统一的会话跳转入口（App 的 navigateToSession）；子代理 From 消息点击时使用 */
  onNavigate?: (sessionId: string, workspaceId?: string | null) => void;
  onExpandToggle?: (isOpen: boolean) => void;
}) {
  const [expanded, setExpanded] = useState(false);
  const contentRef = useRef<HTMLDivElement>(null);
  const [isTruncated, setIsTruncated] = useState(false);

  // 从 meta 读取元信息；部分来源（如历史/回放消息）只带顶层 filePath/fileSelectedLines，这里做兼容
  const meta = message.meta;
  // meta 由 toUiMessage 从磁盘 JSONL 原样透传，字段类型没有任何运行期校验：
  // 逐字段确认是字符串才取值，非字符串（数字 / 对象）按「没有这个字段」处理。
  // meta.param 的合法产出方横跨 core 的子代理 From/To 与工具卡片，读取侧不能假定它是字符串
  // （`as string` 只是断言，这里若漏判，下面的 .startsWith 会抛 TypeError 把整页打崩）。
  const metaParam = typeof meta?.param === 'string' ? meta.param : undefined;
  const metaFilePath = (meta?.filePath as string | undefined) || message.filePath || undefined;
  const metaFileSelectedLines = (meta?.fileSelectedLines as { start: number; end: number } | undefined) || message.fileSelectedLines || undefined;

  // 判断消息类型
  const isAgentMessage = message.origin === 'agent' && !!metaParam;
  const isFileMessage = !!metaFilePath;
  // agent 消息细分：通过 meta.type 区分
  const metaType = meta?.type as string | undefined;
  /** 跨工作区子代理的来源工作区身份（specs/023）：From 头点击跳到目标工作区 */
  const metaWorkspaceId = typeof meta?.workspaceId === 'string' ? meta.workspaceId : null;
  const isFromMessage = isAgentMessage && metaType === 'from';

  // 子代理回复（From 类型）可点击跳转到对应会话。
  // 显式带上 `&& metaParam` 而不是靠 `isFromMessage` 蕴含它：`isFromMessage` 是普通
  // 布尔值，TypeScript 不会据此收窄 `metaParam`，此前正是靠 `!` 断言跳过收窄的。
  const agentSessionId = isFromMessage && metaParam
    ? (metaParam.startsWith('#') ? metaParam.substring(1) : metaParam.split(':').pop()!.trim())
    : null;
  const agentUserMatch = isFromMessage && metaParam && !metaParam.startsWith('#')
    ? metaParam.match(/\(([^)]+)\)/)
    : null;
  const agentUserName = agentUserMatch ? agentUserMatch[1] : null;
  const handleAgentClick = useCallback(() => {
    if (agentSessionId) {
      // 统一走 navigateToSession（由 App 注入）：VS Code 在当前视图原地加载并进入 loading，
      // Electron 新起 webview。不再直连 navigateToConversation，避免绕过 loading 的第二条入口。
      onNavigate?.(agentSessionId, metaWorkspaceId);
    }
  }, [agentSessionId, metaWorkspaceId, onNavigate]);

  // 文件消息处理
  const handleFileClick = useCallback(() => {
    if (metaFilePath) {
      postMessage({
        type: 'openFile',
        filePath: metaFilePath,
        selectedLines: metaFileSelectedLines,
      });
    }
  }, [metaFilePath, metaFileSelectedLines]);

  // 生成文件显示文本
  const fileDisplayText = useMemo(() => {
    if (!metaFilePath) return null;
    const fileName = metaFilePath.split(/[/\\]/).pop();
    if (metaFileSelectedLines) {
      const { start, end } = metaFileSelectedLines;
      return start !== end ? `${fileName}:${start}~${end}` : `${fileName}:${start}`;
    }
    return fileName || null;
  }, [metaFilePath, metaFileSelectedLines]);

  /**
   * 折叠行里展示的子代理来源：跨工作区显示「工作区 · 会话短号」，本地显示 `#短号`，
   * 远程格式（`host:workspace (username):agentId`）显示 `host:workspace (username)`。
   */
  const agentDisplayName = useMemo(() => {
    if (!isFromMessage || !metaParam) return metaParam;
    if (metaWorkspaceId) return `${metaWorkspaceId} · ${agentSessionId?.slice(-8) ?? ''}`;
    if (metaParam.startsWith('#')) return `#${agentSessionId?.slice(-8) ?? ''}`;
    const withoutAgentId = metaParam.split(':').slice(0, 2).join(':');
    return agentUserName ? `${withoutAgentId} (${agentUserName})` : metaParam;
  }, [isFromMessage, metaParam, metaWorkspaceId, agentSessionId, agentUserName]);

  // User message markdown components
  const userMarkdownComponents = useMemo(() => ({
    p: ({ children }: any) => <p className="mb-1 last:mb-0" style={{ color: colors.textPrimary }}>{children}</p>,
    code: ({ children, className }: any) => {
      const isInline = !className;
      return isInline ? (
        <InlineCode colors={colors}>{children}</InlineCode>
      ) : (
        <div className="my-2 rounded-md overflow-hidden" style={{ border: `1px solid ${colors.border}`, backgroundColor: colors.bgSecondary }}>
          <pre className="p-3 overflow-x-auto ui-fs-12-5 leading-relaxed" style={{ margin: 0, backgroundColor: 'transparent' }}>
            <code>{typeof children === 'string' && hasAnsi(children) ? <AnsiText text={children} /> : children}</code>
          </pre>
        </div>
      );
    },
  }), [colors]);

  // 系统自动消息走自己的「一行摘要 + 展开」折叠（`docs/hosts/webview-ui.md` 第 11 节
  // 「自动消息折叠行」）：不再参与 72px 溢出折叠，两套折叠叠在一起会出现两层
  // 「显示完整内容」入口。
  const isAutoMessage = isAutoOrigin(message.origin);

  // Check if content exceeds max lines after render.
  // 原实现在这里直接读 contentRef.scrollHeight 并 setIsTruncated：React 提交后布局是脏的，
  // 读一次就强制整棵树重排；紧接着的状态更新又改脏 DOM，下一条消息再读又重排一次。
  // 539 条消息的会话实测 251 次读累计 137ms、该 effect self-time 201ms（最大 JS 热点之一）。
  // 改为登记到批量测量队列：一次只读 + 一次只写（详见 hooks/measureTruncation.ts），
  // 仍在绘制前完成，折叠语义不变。
  useLayoutEffect(() => {
    const el = contentRef.current;
    if (!el) return;
    // 自动消息的正文只在展开时渲染，没有截断判定
    if (isAutoMessage) {
      releaseTruncation(el);
      return;
    }
    // 展开态不重测：折叠高度已放开，按溢出判定会误判为「未截断」，
    // 导致「收起」按钮消失；同时停止尺寸观察，避免窗口缩放触发同样的误判。
    if (expanded) {
      releaseTruncation(el);
      return;
    }
    // 真正的用户消息已按折叠高度 clamp → 按溢出判定。
    // 测量入口同时把元素交给共享 ResizeObserver：窗口 / 侧边栏宽度变化会改变折行数，
    // 折叠高度下的溢出判定随之变化，必须重测才能让「显示完整内容」入口与真实溢出状态一致。
    measureTruncation(el, setIsTruncated);
  }, [message.content, message.origin, expanded, isAutoMessage]);

  // 卸载时解除尺寸观察（ResizeObserver 强引用元素，不解除会阻止回收）
  useLayoutEffect(() => {
    const el = contentRef.current;
    return () => {
      if (el) releaseTruncation(el);
    };
  }, []);

  // memo 化 ReactMarkdown：content 未变化时跳过重复解析（例如流式结束帧、
  // isStreaming/status 等字段变化触发的重渲染），只有内容或主题色变化时才重新解析。
  const userMarkdownElement = useMemo(() => {
    if (message.origin !== 'agent') return null;
    return (
      <ReactMarkdown
        remarkPlugins={[remarkGfm, remarkMath]}
        rehypePlugins={[rehypeKatex]}
        components={userMarkdownComponents}
      >
        {escapeNumericTildeInMarkdown(message.content)}
      </ReactMarkdown>
    );
  }, [message.content, message.origin, userMarkdownComponents]);

  const handleToggleExpand = useCallback(() => {
    const next = !expanded;
    onExpandToggle?.(next);
    setExpanded(next);
  }, [expanded, onExpandToggle]);

  // 系统自动消息（后台 Bash 完成通知 / 子代理 From·To）：固定一行 + 展开看正文。
  // 摘要从正文派生（`autoMessageCard.ts`），状态只影响标题文字——失败不标红、图标不变。
  if (isAutoMessage) {
    const background = message.origin === 'bash' ? parseBackgroundCompletion(message.content) : null;
    // 结论文案逐档映射；`unknown`（core 文案改版 / 老通知）不宣称成功或失败，
    // 用中性标题，把原文留在摘要里（不猜状态）
    const label = background
      ? t(
        background.state === 'failed'
          ? 'messagesView.backgroundFailed'
          : background.state === 'stopped'
            ? 'messagesView.backgroundStopped'
            : background.state === 'completed'
              ? 'messagesView.backgroundCompleted'
              : 'messagesView.backgroundNotice',
      )
      : isFromMessage
        ? t('messagesView.fromAgent', { id: agentDisplayName ?? '' })
        // `To` 消息（`meta.type = 'to'`）的 metaParam 自带 "To: " 前缀，原样显示
        : metaParam ?? '';
    // 完成通知的描述带括号（「Background task completed. (描述)」），与通知文案本身的
    // 引号形态区分开：括号是折叠行的排版，不是正文内容
    const summary = background
      ? `(${background.description})`
      : firstLineSummary(message.content, AUTO_MESSAGE_SUMMARY_CHARS);
    const metaText = background ? background.duration : null;
    return (
      // 自动消息不用用户气泡底色：保持透明，让它在时间线里读起来像系统事件
      <div className="w-full text-left" style={{ color: colors.textPrimary, overflowWrap: 'break-word', wordBreak: 'break-word' }}>
        <AutoMessageHead
          colors={colors}
          label={label}
          summary={summary}
          metaText={metaText}
          expanded={expanded}
          onToggle={handleToggleExpand}
        />
        {expanded && (
          <AutoMessageBody colors={colors}>
            {message.origin === 'agent' ? (
              <div className="markdown-body ui-fs-12 leading-snug">{userMarkdownElement}</div>
            ) : (
              <div style={{ whiteSpace: 'pre-wrap', fontFamily: 'inherit' }}>
                <AnsiText text={message.content} />
              </div>
            )}
            {isFromMessage && agentSessionId && (
              <div className="mt-1">
                <button
                  onClick={handleAgentClick}
                  data-no-jump=""
                  className="ui-fs-11 hover:underline"
                  style={{
                    color: colors.harness,
                    textDecoration: 'underline',
                    textDecorationStyle: 'dotted',
                    background: 'none',
                    border: 'none',
                    padding: 0,
                    cursor: 'pointer',
                  }}
                  title={t('messagesView.openConversation', { id: agentSessionId })}
                >
                  {t('messagesView.openAgentConversation')}
                </button>
              </div>
            )}
          </AutoMessageBody>
        )}
      </div>
    );
  }

  if (message.isCompactSummary) {
    const compactContent = message.content || '';
    return (
      <div
        className="w-full px-3 py-2 text-left rounded-lg"
        style={{
          backgroundColor: colors.bgSecondary,
          border: `1px dashed ${colors.border}`,
        }}
      >
        <div
          className="flex items-center gap-1 ui-fs-12 mb-1.5 pb-1 border-b"
          style={{ borderColor: colors.border, color: colors.textSystem, fontWeight: 600, fontStyle: 'italic' }}
        >
          <svg width="12" height="12" viewBox="0 0 16 16" fill="currentColor">
            <path d="M2 2.5A1.5 1.5 0 0 1 3.5 1h4.586a1.5 1.5 0 0 1 1.06.44l3.414 3.414A1.5 1.5 0 0 1 13 5.914V13.5a1.5 1.5 0 0 1-1.5 1.5h-8A1.5 1.5 0 0 1 2 13.5V2.5Z" />
          </svg>
          <span>{t('messagesView.compactSummary')}</span>
        </div>
        <p
          className="whitespace-pre-wrap ui-fs-13 leading-relaxed"
          style={{ color: colors.textSecondary, overflowWrap: 'break-word', wordBreak: 'break-word' }}
        >
          {compactContent}
        </p>
      </div>
    );
  }

  // 真正的用户消息用统一的浅靛蓝底色（与侧栏选中项同色）：亮色 #eff0fe / 暗色 #242442。
  const userBg = isDark ? '#242442' : '#eff0fe';
  // 折叠遮罩渐隐到消息自身背景色
  const collapsedFadeColor = userBg;
  // 折叠高度 = 原 180px 的 40%（展开后完整显示）；消息始终按折叠高度 clamp，
  // 测量据此按实际溢出判定是否截断。
  const fadeHeight = USER_MESSAGE_FADE_HEIGHT;
  const contentMaxHeight: number | 'none' = expanded ? 'none' : USER_MESSAGE_COLLAPSED_HEIGHT;
  // 置顶时边框由外层 sticky 容器接管（去掉左/右/上边框，只留整宽底边）：
  // 内层保持同样的 1px 透明边框与内边距，保证消息内容与位置不发生任何变化。
  return (
    <div
      className="w-full px-2 py-1.5 text-left rounded-lg"
      style={{
        backgroundColor: userBg,
        color: colors.textPrimary,
        border: `1px solid ${pinned ? 'transparent' : colors.border}`,
        overflowWrap: 'break-word',
        wordBreak: 'break-word',
      }}
    >
      {/* 走到这里的只剩真正的用户消息（两类系统自动消息在函数开头上方提前返回），
          因此头部只可能是文件引用标签 */}
      {isFileMessage && (
        <div
          className="flex items-center gap-1 ui-fs-12 mb-0.5 pb-0.5 border-b cursor-pointer hover:underline"
          style={{ borderColor: colors.border, color: colors.textSystem, fontWeight: 500 }}
          onClick={handleFileClick}
          // 点击文件标签是「打开文件」，置顶时不应同时触发跳转
          data-no-jump=""
        >
          <Icon name="file" size={10} />
          <span>{fileDisplayText}</span>
        </div>
      )}
      <div
        ref={contentRef}
        style={{
          overflow: 'hidden',
          maxHeight: contentMaxHeight,
        }}
      >
        <>
          {message.images && message.images.length > 0 && (
            <div className="flex flex-wrap gap-2 mb-1.5">
              {message.images.map((img, idx) => (
                <img
                  key={idx}
                  src={img.dataUrl}
                  alt="pasted image"
                  className="rounded-md border max-w-[260px] max-h-[200px] object-contain"
                  style={{ borderColor: colors.border, backgroundColor: colors.bgSecondary }}
                />
              ))}
            </div>
          )}
          {message.content && (
            <p className="whitespace-pre-wrap ui-fs-13 leading-relaxed" style={{ overflowWrap: 'break-word', wordBreak: 'break-word' }}>
              {message.content}
            </p>
          )}
        </>
      </div>
      {/* 折叠遮罩 — 仅当未展开且被截断时显示 */}
      {isTruncated && !expanded && (
        <div
          style={{
            position: 'relative',
            marginTop: -fadeHeight,
            height: fadeHeight,
            pointerEvents: 'none',
            background: `linear-gradient(to bottom, transparent, ${collapsedFadeColor})`,
            marginBottom: 4,
          }}
        />
      )}
      {isTruncated && !expanded && (
        <div
          className="flex items-center gap-1 mt-1 ui-fs-11 cursor-pointer hover:underline"
          onClick={handleToggleExpand}
          data-no-jump=""
          // 置顶时点「展开」：先跳回消息原位再展开（见 handlePinnedMessageClickCapture）
          data-expand-toggle=""
          style={{ color: colors.textSystem, opacity: 0.7 }}
        >
          <svg width="10" height="10" viewBox="0 0 16 16" fill="currentColor">
            <path d="M8 3a.5.5 0 0 1 .5.5v4h4a.5.5 0 0 1 0 1h-4v4a.5.5 0 0 1-1 0v-4h-4a.5.5 0 0 1 0-1h4v-4A.5.5 0 0 1 8 3z" />
          </svg>
          <span>{t('messagesView.showFullContent')}</span>
        </div>
      )}
      {isTruncated && expanded && (
        <div
          className="flex items-center gap-1 mt-1 ui-fs-11 cursor-pointer hover:underline"
          onClick={handleToggleExpand}
          data-no-jump=""
          style={{ color: colors.textSystem, opacity: 0.7 }}
        >
          <svg width="10" height="10" viewBox="0 0 16 16" fill="currentColor">
            <path d="M2 8a.5.5 0 0 1 .5-.5h11a.5.5 0 0 1 0 1h-11A.5.5 0 0 1 2 8z" />
          </svg>
          <span>{t('messagesView.collapse')}</span>
        </div>
      )}
    </div>
  );
}, areEqual);

/* ------------------------------------------------------------------ */
/*  Thinking message sub-component                                     */
/* ------------------------------------------------------------------ */
const ThinkingMessage = memo(function ThinkingMessage({
  message,
  colors,
  onThinkingToggle,
}: {
  message: Message;
  colors: Colors;
  /** 用户手动展开/折叠 thinking 时调用，用于通知外层停止/恢复自动滚动 */
  onThinkingToggle?: (isOpen: boolean) => void;
}) {
  // 流式过程中默认收起；用户手动展开后保持展开。
  // 始终用 userExpanded 控制 open，避免流式结束时 React 移除 open 属性导致自动折叠。
  const [userExpanded, setUserExpanded] = useState(false);

  const isOpen = userExpanded;

  // 展开后的视点：从内容开头看起（思考过程要从头读才有意义），不跟随末尾；
  // 用户在本框内调过滚动位置时保留那一次的位置——「用户调整过位置」优先于默认落点
  // （与消息列表的自动滚动同一口径：用户滚动优先级最高，docs/features/user-stories/dialog-core.md 的 US-4）。
  // 位置只记在组件实例上（ref），不落盘、不跨会话：切走再回来重新从开头看起。
  const contentRef = useRef<HTMLDivElement>(null);
  /** 用户最后一次在本框内滚到的位置；null = 用户没调过 */
  const userScrollTopRef = useRef<number | null>(null);
  /** 最近一次程序化写入的位置，用于把随之而来的 scroll 事件与用户滚动区分开 */
  const programmaticTopRef = useRef<number | null>(null);
  useLayoutEffect(() => {
    const el = contentRef.current;
    // 折叠态内容不参与布局，只有展开态需要落视点；内容增长不重跑（不跟随末尾）。
    if (!el || !isOpen) return;
    const target = userScrollTopRef.current ?? 0;
    programmaticTopRef.current = target;
    el.scrollTop = target;
  }, [isOpen]);

  return (
    <details
      className="ui-fs-13 group"
      style={{ color: colors.textSystem }}
      open={isOpen}
      onToggle={(e) => {
        // 用户手动展开时记录
        if ((e.target as HTMLDetailsElement).open) {
          setUserExpanded(true);
          // 重新展开保留用户上次调过的位置（`userScrollTopRef`）；没调过则回到开头，
          // 由上方 useLayoutEffect 落视点。收起不清位置——「保留上次用户滚动的位置」
          // 只在组件存活期间生效，不持久化。
        } else {
          setUserExpanded(false);
        }
      }}
    >
      <summary
        className="cursor-pointer list-none flex items-center"
        style={{ minHeight: '32px', marginTop: '-3.5px' }}
        onClick={(e) => {
          // 在默认 toggle 行为前告诉外层：展开时暂停自动滚动，收起时由外层根据底部状态恢复
          const details = e.currentTarget.closest('details');
          const nextOpen = details ? !details.open : !message.isStreaming;
          onThinkingToggle?.(nextOpen);
        }}
      >
        <span>thinking</span>
        <Icon name="chevron-right" size={13} className="ml-1 transition-transform group-open:rotate-90" style={{ color: colors.textSystem, flexShrink: 0 }} />
        {/* 统计独立订阅 store：只有这一小块随每秒刷新重渲染 */}
        <StreamStatsLabel streamId={message.streamId} colors={colors} />
      </summary>
      <div
        ref={contentRef}
        className="pl-5 whitespace-pre-wrap mt-1 thinking-content inner-scrollbar"
        onScroll={(e) => {
          const el = e.currentTarget;
          // 程序化落点引发的 scroll 事件不算「用户调过位置」——首次展开写 scrollTop
          // 就会触发一次，误记会把「从开头看」变成「停在 0 但像是用户选的」，
          // 之后内容变化时的语义就分不清了。
          if (programmaticTopRef.current !== null && Math.abs(el.scrollTop - programmaticTopRef.current) <= 1) {
            programmaticTopRef.current = null;
            return;
          }
          programmaticTopRef.current = null;
          userScrollTopRef.current = el.scrollTop;
        }}
        style={{
          overflowWrap: 'break-word',
          wordBreak: 'break-word',
          // 展开后的思考内容限高（约 3 个 Bash 输出框的量级，两边各自独立取值），
          // 超出部分在框内滚动：思考过程长度不可控，不设上限时单条 thinking 就能把
          // 整段对话推出视口（docs/features/user-stories/dialog-core.md 的 US-4）。
          maxHeight: THINKING_CONTENT_MAX_HEIGHT,
          overflowY: 'auto',
          // 框内滚到底后不再带动外层消息列表（两者滚动互不干扰）
          overscrollBehavior: 'contain',
        }}
      >
        {message.content}
      </div>
    </details>
  );
}, areEqual);

/* ------------------------------------------------------------------ */
/*  System message sub-component                                       */
/* ------------------------------------------------------------------ */
const SystemMessage = memo(function SystemMessage({
  message,
  colors,
  onRetryQuery,
}: {
  message: Message;
  colors: Colors;
  /**
   * once 通知的重跑回调（specs/036 FR-002 / FR-004）：点击剥除本节点并上报
   * retryQuery。LLM 失败通知渲染「重试」，用户中断通知渲染「继续」，两者共用同一条
   * 上行——core 以既有上下文重跑一轮，不追加用户消息。
   */
  onRetryQuery?: () => void;
}) {
  // 只有 LLM 失败通知与用户中断通知带入口（specs/036 FR-002）；压缩排队 / 失联等
  // 其他 once 通知与常规系统消息保持纯文本
  const showRetry = message.once === true && message.noticeKind === 'llmError' && !!onRetryQuery;
  const showContinue = message.once === true && message.noticeKind === 'userInterrupted' && !!onRetryQuery;
  return (
    <div
      className="max-w-full text-left flex items-center"
      style={{ minHeight: '32px', overflowWrap: 'break-word', wordBreak: 'break-word' }}
    >
      <Icon name="info" size={12} style={{ color: colors.textSystem, flexShrink: 0 }} />
      <p className="ui-fs-13 italic font-semibold ml-2" style={{ color: colors.textSystem, overflowWrap: 'break-word', wordBreak: 'break-word' }}>
        {message.content}
      </p>
      {showRetry && (
        <button
          onClick={onRetryQuery}
          className="flex items-center gap-1 px-2 py-1 rounded ui-fs-11 ml-2 flex-shrink-0 not-italic"
          style={{
            backgroundColor: colors.bgSecondary,
            border: `1px solid ${colors.border}`,
            color: colors.textSystem,
          }}
        >
          {t('messagesView.retry')}
        </button>
      )}
      {showContinue && (
        // 行内文本形态：与斜体通知同行，非斜体 + 强调色把「可点」和「提示」分开；
        // 点击后的反馈完全交给既有轮次信号（thinking 动画 / 流式节点），这里不加动画。
        <button
          onClick={onRetryQuery}
          className="ui-fs-13 font-semibold not-italic ml-2.5 px-1 py-0.5 rounded flex-shrink-0 hover:underline hover:bg-[rgba(99,102,241,0.12)]"
          style={{ color: colors.harness }}
          title={t('messagesView.continueHint')}
        >
          {t('messagesView.continue')}
        </button>
      )}
    </div>
  );
}, areEqual);

/* ------------------------------------------------------------------ */
/*  CodeBlock — fenced code block with a copy button                  */
/* ------------------------------------------------------------------ */
const CodeBlock = memo(function CodeBlock({
  children,
  className,
  colors,
}: {
  children: React.ReactNode;
  className?: string;
  colors: Colors;
}) {
  const [copied, setCopied] = useState(false);
  const isMermaid = className === 'language-mermaid';

  const codeText = useMemo(() => {
    if (typeof children === 'string') return children;
    if (React.isValidElement(children)) {
      const nested = children.props?.children;
      return typeof nested === 'string' ? nested : '';
    }
    return '';
  }, [children]);

  const handleCopy = useCallback(async () => {
    try {
      await navigator.clipboard.writeText(codeText);
      setCopied(true);
      setTimeout(() => setCopied(false), 2000);
    } catch {
      setCopied(false);
    }
  }, [codeText]);

  const handlePreview = useCallback(() => {
    postMessage({
      type: 'openMermaidPreview' as any,
      code: codeText,
    });
  }, [codeText]);

  return (
    <div className="relative group my-2 rounded-lg overflow-hidden" style={{ backgroundColor: colors.bgSecondary }}>
      <div className="absolute top-2 right-2 z-10 flex items-center gap-1.5 opacity-0 group-hover:opacity-100 transition-opacity">
        {isMermaid && (
          <button
            onClick={handlePreview}
            className="flex items-center gap-1 px-2 py-1 rounded ui-fs-11"
            style={{
              backgroundColor: colors.bgSecondary,
              border: `1px solid ${colors.border}`,
              color: colors.textSystem,
            }}
            title={t('messagesView.previewChart')}
          >
            <svg width="12" height="12" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round">
              <path d="M8 3C4.5 3 1.5 8 1.5 8C1.5 8 4.5 13 8 13C11.5 13 14.5 8 14.5 8C14.5 8 11.5 3 8 3Z" />
              <circle cx="8" cy="8" r="2.5" />
            </svg>
            <span>{t('messagesView.preview')}</span>
          </button>
        )}
        <button
          onClick={handleCopy}
          className="flex items-center gap-1 px-2 py-1 rounded ui-fs-11"
          style={{
            backgroundColor: colors.bgSecondary,
            border: `1px solid ${colors.border}`,
            color: copied ? colors.harness : colors.textSystem,
          }}
          title={t('messagesView.copyCode')}
        >
          {copied ? <Icon name="check" size={12} /> : <Icon name="copy" size={12} />}
          <span>{copied ? t('messagesView.copied') : t('messagesView.copy')}</span>
        </button>
      </div>
      <pre className="p-3 overflow-x-auto ui-fs-12 leading-tight" style={{ margin: 0, backgroundColor: 'transparent' }}>
        <code className={className} style={{ backgroundColor: 'transparent' }}>
          {hasAnsi(codeText) ? <AnsiText text={codeText} /> : children}
        </code>
      </pre>
    </div>
  );
});

/* ------------------------------------------------------------------ */
/*  MermaidBlock — 降级为代码块显示（带预览按钮）                      */
/* ------------------------------------------------------------------ */
const MermaidBlock = memo(function MermaidBlock({
  children,
  colors,
}: {
  children: React.ReactNode;
  colors: Colors;
}) {
  return <CodeBlock className="language-mermaid" colors={colors}>{children}</CodeBlock>;
});

/* ------------------------------------------------------------------ */
/*  Assistant / default message sub-component                          */
/* ------------------------------------------------------------------ */
const AssistantMessage = memo(function AssistantMessage({
  message,
  colors,
}: {
  message: Message;
  colors: Colors;
}) {
  const markdownComponents = useMemo(() => ({
    p: ({ children }: any) => <p className="mb-1 last:mb-0" style={{ color: colors.textPrimary }}>{children}</p>,
    code: ({ children, className }: any) => {
      const isInline = !className;
      if (!isInline && className === 'language-mermaid') {
        return <MermaidBlock colors={colors}>{children}</MermaidBlock>;
      }
      return isInline ? (
        <InlineCode colors={colors}>{children}</InlineCode>
      ) : (
        <CodeBlock className={className} colors={colors}>{children}</CodeBlock>
      );
    },
    pre: ({ children }: any) => children,
    ul: ({ children }: any) => <ul className="list-disc pl-4 mb-1 space-y-0.5" style={{ color: colors.textPrimary }}>{children}</ul>,
    ol: ({ children }: any) => <ol className="list-decimal pl-4 mb-1 space-y-0.5" style={{ color: colors.textPrimary }}>{children}</ol>,
    li: ({ children }: any) => <li style={{ color: colors.textPrimary }}>{children}</li>,
    h1: ({ children }: any) => <h1 className="text-base font-bold mb-1" style={{ color: colors.textPrimary }}>{children}</h1>,
    h2: ({ children }: any) => <h2 className="text-sm font-bold mb-1" style={{ color: colors.textPrimary }}>{children}</h2>,
    h3: ({ children }: any) => <h3 className="text-xs font-bold mb-1" style={{ color: colors.textPrimary }}>{children}</h3>,
    blockquote: ({ children }: any) => <blockquote className="border-l-2 pl-3 italic mb-1" style={{ borderColor: colors.border, color: colors.textPrimary }}>{children}</blockquote>,
    table: ({ children }: any) => <table className="w-full border-collapse mb-1" style={{ backgroundColor: 'transparent', borderColor: colors.border }}>{children}</table>,
    thead: ({ children }: any) => <thead style={{ backgroundColor: 'transparent' }}>{children}</thead>,
    tbody: ({ children }: any) => <tbody>{children}</tbody>,
    tr: ({ children }: any) => <tr style={{ backgroundColor: 'transparent' }}>{children}</tr>,
    th: ({ children }: any) => <th className="text-left p-1 font-medium text-xs" style={{ backgroundColor: 'transparent', borderColor: colors.border, color: colors.textPrimary, overflowWrap: 'break-word', wordBreak: 'break-word' }}>{children}</th>,
    td: ({ children }: any) => <td className="p-1 text-xs" style={{ backgroundColor: 'transparent', borderColor: colors.border, color: colors.textPrimary, overflowWrap: 'break-word', wordBreak: 'break-word' }}>{children}</td>,
    a: ({ children, href }: any) => <a href={href} className="underline" style={{ color: colors.textSystem }}>{children}</a>,
    strong: ({ children }: any) => <strong className="font-bold" style={{ color: colors.textPrimary }}>{children}</strong>,
    em: ({ children }: any) => <em className="italic" style={{ color: colors.textPrimary }}>{children}</em>,
  }), [colors]);

  const borderStyle = message.hasBorder
    ? {
      border: '2px solid #a78bfa',
      borderRadius: '8px',
      padding: '8px',
    }
    : {};

  // memo 化 ReactMarkdown：content 未变化时跳过重复解析（如流式结束帧、
  // isStreaming 等字段变化触发的重渲染），仅内容或主题色变化时重新解析。
  const markdownElement = useMemo(() => (
    <ReactMarkdown
      remarkPlugins={[remarkGfm, remarkMath]}
      rehypePlugins={[rehypeRaw, rehypeKatex]}
      components={markdownComponents}
    >
      {escapeNumericTildeInMarkdown(message.content)}
    </ReactMarkdown>
  ), [message.content, markdownComponents]);

  // 超大输出被持久化到磁盘时（如 Web Search 后模型输出超长、Bash 输出超限），
  // 直接渲染文件路径 + 预览，不再走 markdown，避免显示原始 <persisted-output> 标签。
  if (message.content && isPersistedOutput(message.content)) {
    return (
      <div
        className="max-w-full text-left"
        style={{
          color: colors.textPrimary,
          paddingTop: '3px',
          ...borderStyle,
        }}
      >
        <PersistedOutputBox content={message.content} colors={colors} />
      </div>
    );
  }

  return (
    <div
      className="max-w-full text-left"
      style={{
        color: colors.textPrimary,
        paddingTop: '3px',
        overflowWrap: 'break-word',
        wordBreak: 'break-word',
        ...borderStyle,
      }}
    >
      <div className="markdown-body ui-fs-13 leading-snug">
        {markdownElement}
      </div>
    </div>
  );
}, areEqual);

/* ------------------------------------------------------------------ */
/*  MessageItem — dispatches to the correct sub-component              */
/* ------------------------------------------------------------------ */
const MessageItem = memo(function MessageItem({
  message,
  colors,
  isDark,
  pinned,
  onNavigate,
  onRetryQuery,
  onThinkingToggle,
  onExpandToggle,
  onBeforePreviewRender,
}: {
  message: Message;
  colors: Colors;
  isDark: boolean;
  /** 用户消息是否正处于滚动置顶（sticky 吸附）状态 */
  pinned?: boolean;
  onNavigate?: (sessionId: string, workspaceId?: string | null) => void;
  /** once 通知的重跑回调（LLM 失败「重试」/ 用户中断「继续」共用，specs/036 FR-003），透传给 SystemMessage */
  onRetryQuery?: () => void;
  onThinkingToggle?: (isOpen: boolean) => void;
  onExpandToggle?: (isOpen: boolean) => void;
  onBeforePreviewRender?: () => void;
}) {
  if (message.role === 'toolcall') {
    return <ToolCallMessage message={message} colors={colors} isDark={isDark} onNavigate={onNavigate} onExpandToggle={onExpandToggle} onBeforePreviewRender={onBeforePreviewRender} />;
  }
  if (message.role === 'user') {
    return <UserMessage message={message} colors={colors} isDark={isDark} pinned={pinned} onNavigate={onNavigate} onExpandToggle={onExpandToggle} />;
  }
  if (message.role === 'thinking') {
    return <ThinkingMessage message={message} colors={colors} onThinkingToggle={onThinkingToggle} />;
  }
  if (message.role === 'system') {
    return <SystemMessage message={message} colors={colors} onRetryQuery={onRetryQuery} />;
  }
  // assistant or other
  return <AssistantMessage message={message} colors={colors} />;
}, areEqual);

/**
 * Combined auto-scroll strategy:
 *
 * 1. CSS overflow-anchor: auto on the container keeps the scroller pinned
 *    at the bottom by default — the browser handles anchoring natively.
 *
 * 2. Wheel 事件一旦出现（向上滚动，或当前已不在底部）就立刻标记
 *    userScrolledAway，不等 scroll 事件；JS scroll listener 作为辅助，覆盖其他
 *    输入（触摸/键盘/滚动条拖动）造成的 scroll-away：只要「真实用户输入附近 +
 *    确实在向上滚」，哪怕只离开底部 2px 也算用户主动滚离——微小上滚不再被
 *    自动滚动拉回。2px 判定带（与 isAtBottom 同口径）帮助避免布局抖动或
 *    momentum 滚动舍入造成的误判。
 *
 * 3. ResizeObserver on container children provides a **fallback** for cases
 *    where CSS overflow-anchor alone is insufficient (e.g. multi-frame
 *    layout shifts, todo lists, thinking + tool use rendering together).
 *
 * 4. useMessageHandler 会在 Bash/Write/Edit 等 preview 渲染前先把容器预滚到底部
 *    （scrollToBottomBeforeRender），保证“先滚动、后渲染”的视觉顺序。
 *
 * 5. 不变式：用户滚离（userScrolledAway）优先级最高，一旦置位，所有自动滚动
 *    路径（ResizeObserver / 流式轮询 / settle 轮询 / layoutEffect / 渲染前预滚）
 *    一律让位。只有三种入口可以复位：用户自己滚回底部、真正的用户消息到达
 *    （isPinnableUserMessage，不含后台通知/子代理消息/压缩摘要）、会话加载等
 *    forceScrollKey 显式触发。系统自动消息永远不能打断用户向上翻阅。
 */

/**
 * 消息滚动容器（.messages-container）的上内边距：py-4 = 16px。
 * 浏览器把 position:sticky 约束在容器的内容盒顶部，因此 sticky top 需要减去这个值，
 * 置顶消息才会贴在容器顶边（并覆盖顶部内边距），而不是低 16px 留出一条缝。
 */
const MESSAGES_CONTAINER_PADDING_TOP = 16;

/** 滚动手势分隔阈值（docs/hosts/webview-ui.md 第 11 节）：相邻向下滚轮输入间隔不超过
 * 该值归入同一次手势（典型滚轮连滚 / 触摸板惯性事件间隔 20–80ms），停顿超过即视为
 * 新手势——「一次滚动超过可视高度 1/3 才显示跳到底部按钮」以单次手势为判定单元。 */
const WHEEL_GESTURE_GAP_MS = 150;

/**
 * 滚动位移抖动带（px）：小于该值的 scrollTop 变化按布局 / 亚像素取整抖动处理，不算用户
 * 滚动。用来把「用户真的向上滚了」与「内容收缩后浏览器把 scrollTop 夹回底部」分开——
 * 后者落点距离为 0，前者至少留下 1px 量级的可见位移
 * （specs/defects/tiny-up-scroll-yanked-back-to-bottom.md）。
 */
const SCROLL_JITTER_PX = 0.5;

/** 用户消息折叠后的最大高度：原 180px 的 40% */
const USER_MESSAGE_COLLAPSED_HEIGHT = 72;
/** 折叠渐隐遮罩高度：随折叠高度同比缩小（原 50px 的 40%） */
const USER_MESSAGE_FADE_HEIGHT = 20;

/**
 * thinking 展开后内容区的最大高度（px）：约等于 3 个 Bash 输出框的高度量级。
 *
 * 只是量级参考，与 `Bash.tsx` 的 `OUTPUT_BOX_HEIGHT` 不联动——两者是各自独立的高度
 * 事实，改一边不需要动另一边。取值理由：思考过程长度不可控，不限高时单条 thinking
 * 就能把整段对话推出视口；限在这个量级既能看到成段的思路，又不至于喧宾夺主
 * （`docs/features/user-stories/dialog-core.md` 的 US-4）。
 */
const THINKING_CONTENT_MAX_HEIGHT = 345;

/** 消息分组的最小单元：一条用户消息 + 其后的所有非用户消息 */
interface MessageSegment {
  userMsg?: Message;
  nonUserMsgs: Message[];
}

/**
 * 置顶分组：从一条真正的用户消息开始，直到下一条真正的用户消息为止。
 * From/To/压缩摘要等 role=user 但非用户的消息不另起一组——它们所在的 segment 仍按
 * 原样渲染，只是被并入上一组，这样上一条用户消息的 sticky 容器可以跨过它们继续吸附，
 * 不会被顶掉（From 在置顶语义上等同非用户消息）。
 */
interface PinGroup {
  userMsg?: Message;
  /** 组内 segment 的全局下标（升序）；只存下标，避免每次分段变化都产生大量小对象 */
  segmentIndices: number[];
  /** 组首 segment 的全局下标（其 userMsg 渲染在组容器上）；无用户消息的引导组为 -1 */
  headIndex: number;
}

/**
 * 只有「真正的用户消息」参与滚动置顶：
 * - 子代理 From / To 消息（origin=agent）虽然同样以 role=user 渲染，但必须保持原样；
 * - 后台 Bash 任务完成通知（origin=bash）也是系统自动消息，等同 From 处理；
 * - 压缩摘要是系统生成的 user 消息，同样不参与。
 */
function isPinnableUserMessage(message: Message | undefined): message is Message {
  return !!message
    && message.role === 'user'
    && !isAutoOrigin(message.origin)
    && !message.isCompactSummary;
}

/**
 * 把新分组的 segments 与上一轮缓存合并：userMsg 与整段 nonUserMsgs 都未变时直接
 * 复用缓存对象（保持引用稳定，下游 memo 才能跳过重渲染）；部分变化时按位置保留
 * 仍然相同的消息对象引用。纯函数，segmentsCacheRef 的写入时机由调用方控制。
 */
function mergeCachedSegments(
  newSegments: MessageSegment[],
  cache: MessageSegment[],
): MessageSegment[] {
  const merged: MessageSegment[] = [];
  for (let i = 0; i < newSegments.length; i++) {
    const newSeg = newSegments[i];
    const cachedSeg = cache[i];
    if (cachedSeg && cachedSeg.userMsg === newSeg.userMsg) {
      const cachedMsgs = cachedSeg.nonUserMsgs;
      const newMsgs = newSeg.nonUserMsgs;
      if (cachedMsgs.length === newMsgs.length && cachedMsgs.every((m, idx) => m === newMsgs[idx])) {
        merged.push(cachedSeg);
      } else {
        const preserved: Message[] = [];
        for (let j = 0; j < newMsgs.length; j++) {
          if (j < cachedMsgs.length && cachedMsgs[j] === newMsgs[j]) {
            preserved.push(cachedMsgs[j]);
          } else {
            preserved.push(newMsgs[j]);
          }
        }
        merged.push({ userMsg: newSeg.userMsg, nonUserMsgs: preserved });
      }
    } else {
      merged.push(newSeg);
    }
  }
  return merged;
}

function useAutoScroll(
  containerRef: React.RefObject<HTMLDivElement>,
  isStreaming: boolean,
  hasRunningTools: boolean,
  forceScrollKey?: number,
  externalUserScrolledAwayRef?: React.MutableRefObject<boolean>,
  /** 底部状态回调（docs/hosts/webview-ui.md 第 11 节）：每次 scroll 事件都上报 atBottom；
      消费方据此在回底时隐藏跳到底部按钮 */
  onAtBottomChange?: (atBottom: boolean) => void,
  /** 滚动手势达标回调（docs/hosts/webview-ui.md 第 11 节）：消息区内一次向下滚动手势的
      累计滚动位移超过可视高度 1/3 且用户已滚离时触发；跳到底部按钮的唯一显示入口 */
  onWheelGestureThreshold?: () => void,
  /** 向上滚动回调（docs/hosts/webview-ui.md 第 11 节）：检测到实际向上滚动位移（任意幅度）
      且 1s 内有真实用户滚动输入时触发；跳到底部按钮的隐藏入口之一，手势累计同步清零 */
  onUserScrollUp?: () => void,
) {
  const isAtBottomRef = useRef(true);
  /**
   * Tracks whether the user has intentionally scrolled away from the bottom.
   * Once set to true, auto-scroll is suppressed during streaming
   * until the user scrolls back near the bottom (< threshold) or sends a new message.
   */
  const internalUserScrolledAwayRef = useRef(false);
  const userScrolledAwayRef = externalUserScrolledAwayRef ?? internalUserScrolledAwayRef;
  /** 最近一次向下滚轮输入的时刻：与 WHEEL_GESTURE_GAP_MS 一起划分手势边界 */
  const lastWheelDownTimeRef = useRef(0);
  /** 当前滚动手势内累计的实际向下滚动位移（scroll 监听按手势窗口累加 scrollTop 增量） */
  const wheelGestureAccumRef = useRef(0);

  /** Force-scroll to bottom. Called by ResizeObserver and useLayoutEffect. */
  /** Ref to prevent duplicate rAF scroll-sync when called multiple times per frame */
  const scrollSyncRafRef = useRef<number | null>(null);
  /**
   * 标记当前是否有一个由 scrollToBottom 发起的 rAF 二次同步尚未执行。
   * 在这段极短窗口内，浏览器可能因为 overflow-anchor / 布局调整而产生滚动事件，
   * 这些事件不能被误判为用户主动滚走，否则首次自动滚底会被自身抑制。
   */
  const programmaticScrollPendingRef = useRef(false);
  /**
   * 最近一次用户滚动输入（wheel/touch/keyboard/pointer）的时间。
   * 用于在 force-scroll 轮询期间区分“用户真的滚走了”和“浏览器布局/overflow-anchor
   * 造成的伪滚动离开”，避免首次打开对话时自动滚底被误判抑制。
   */
  const lastUserScrollInputRef = useRef(0);

  const scrollToBottom = useCallback((force = false) => {
    const container = containerRef.current;
    if (!container) {
      profileLog(`[AutoScroll] scrollToBottom force=${force} SKIP container=null`);
      return;
    }
    // 统一闸门：用户滚离时非强制滚动一律不执行（用户滚动优先级最高）。
    // 强制滚动只保留给已经在外层重置滚离状态的入口（真正的用户消息 /
    // 会话加载 / forceScrollKey），避免任何调用路径漏检把用户拉回底部。
    if (!force && userScrolledAwayRef.current) {
      profileLog('[AutoScroll] scrollToBottom SKIP userScrolledAway=true');
      return;
    }
    const beforeTop = container.scrollTop;
    const beforeHeight = container.scrollHeight;
    const beforeClient = container.clientHeight;
    profileLog(`[AutoScroll] scrollToBottom force=${force} userScrolledAway=${userScrolledAwayRef.current} before=${beforeTop}/${beforeHeight}/${beforeClient}`);
    container.scrollTop = container.scrollHeight;
    profileLog(`[AutoScroll] scrollToBottom force=${force} after=${container.scrollTop}/${container.scrollHeight}/${container.clientHeight} distance=${(container.scrollHeight - container.scrollTop - container.clientHeight).toFixed(1)}`);
    // 只有强制滚动（加载历史/新用户消息/forceScrollKey）才需要屏蔽 rAF 等待期间
    // 由 overflow-anchor/布局调整产生的“伪滚动离开”。普通流式跟随滚动如果也屏蔽，
    // 会让用户在高频渲染时难以主动向上滚动。
    if (force) {
      programmaticScrollPendingRef.current = true;
    }
    // 使用 requestAnimationFrame 再同步一次 scrollTop，抵御 overflow-anchor
    // 对 scrollTop 的干扰。overflow-anchor 在布局阶段可能会覆盖 JS 设置的
    // scrollTop（概率性出现），导致 diff 展开后滚动不到底。
    if (scrollSyncRafRef.current === null) {
      scrollSyncRafRef.current = requestAnimationFrame(() => {
        scrollSyncRafRef.current = null;
        programmaticScrollPendingRef.current = false;
        const c = containerRef.current;
        // 二次同步前必须再次确认用户没有主动滚走，避免 rAF 回调把用户
        // 已经向上滚动的位置强行拉回底部。
        // 原条件 c.scrollTop !== c.scrollHeight 恒为 true（scrollTop 最大只能到
        // scrollHeight - clientHeight），按本意修正为「尚未滚到底」的距离判断。
        const willSync = !!c && !userScrolledAwayRef.current
          && c.scrollTop + c.clientHeight < c.scrollHeight;
        profileLog(`[AutoScroll] scrollToBottom rAF-sync willSync=${willSync} userScrolledAway=${userScrolledAwayRef.current} before=${c ? `${c.scrollTop}/${c.scrollHeight}/${c.clientHeight}` : 'null'}`);
        if (willSync) {
          c!.scrollTop = c!.scrollHeight;
          profileLog(`[AutoScroll] scrollToBottom rAF-sync after=${c!.scrollTop}/${c!.scrollHeight}/${c!.clientHeight} distance=${(c!.scrollHeight - c!.scrollTop - c!.clientHeight).toFixed(1)}`);
        }
      });
    }
  }, [containerRef, userScrolledAwayRef]);

  // 组件卸载时取消尚未执行的 rAF 二次同步，避免在 StrictMode 或会话切换时
  // 残留的 programmaticScrollPending 状态影响下一次挂载。
  useEffect(() => {
    return () => {
      if (scrollSyncRafRef.current !== null) {
        cancelAnimationFrame(scrollSyncRafRef.current);
        scrollSyncRafRef.current = null;
      }
      programmaticScrollPendingRef.current = false;
    };
  }, []);

  // 记录用户滚动输入时间，供 force-scroll 轮询判断是否真的需要停止跟随。
  // 滚轮事件除了记录时间外，还会立刻标记 userScrolledAway，不等 scroll 事件
  // 越过阈值，避免新节点/流式更新与用户刚开始上滚时互相拉扯。
  useEffect(() => {
    const markUserScrollInput = () => {
      lastUserScrollInputRef.current = performance.now();
    };
    const handleWheel = (event: WheelEvent) => {
      markUserScrollInput();
      const container = containerRef.current;
      if (!container) return;
      const distanceFromBottom = container.scrollHeight - container.scrollTop - container.clientHeight;
      // 用户向上滚动（且容器确实可以向上滚动），或当前已经不在底部时，
      // 滚轮输入一律立即停止自动滚动。仍在底部且继续向下滚动时不打断自动跟随。
      const canScrollUp = container.scrollTop > 0;
      if ((event.deltaY < 0 && canScrollUp) || distanceFromBottom > 2) {
        userScrolledAwayRef.current = true;
        profileLog(`[AutoScroll] wheel STOP userScrolledAway=true deltaY=${event.deltaY} distance=${distanceFromBottom.toFixed(1)}`);
      }
      // 滚动手势跟踪（docs/hosts/webview-ui.md 第 11 节）：只有消息区内的连续向下滚轮
      // 输入构成一次手势——其他面板的滚轮不参与；向上 / 横向滚轮清零累计；向下输入
      // 间隔超过 WHEEL_GESTURE_GAP_MS 视为新一次手势，清零后重新累计。
      const targetInContainer = event.target instanceof Node && container.contains(event.target);
      if (!targetInContainer) return;
      if (event.deltaY <= 0) {
        wheelGestureAccumRef.current = 0;
        return;
      }
      const now = performance.now();
      if (now - lastWheelDownTimeRef.current > WHEEL_GESTURE_GAP_MS) {
        wheelGestureAccumRef.current = 0;
      }
      lastWheelDownTimeRef.current = now;
    };
    // 拖拽中（滚动条拖动、触摸滑动、选择文本等）持续刷新输入时间。
    // pointerdown/touchstart 只在起始瞬间记录一次，拖动超过 1s 后 scroll 监听的
    // userRecentlyScrolled 门槛就会过期：用户仍在拖滚动条向上滚，却被 scroll 监听
    // 当作“无输入的伪滚动”拒绝置位 userScrolledAway，随后被自动滚动拉回底部。
    // 只刷新时间、不置位状态，方向判定仍由 wheel/scroll 监听负责。
    const handlePointerMove = (event: PointerEvent) => {
      if (event.buttons !== 0) markUserScrollInput();
    };
    const handleKeyDown = (event: KeyboardEvent) => {
      if (
        event.key.startsWith('Arrow') ||
        event.key === 'PageUp' ||
        event.key === 'PageDown' ||
        event.key === 'Home' ||
        event.key === 'End' ||
        event.key === ' '
      ) {
        markUserScrollInput();
      }
    };
    window.addEventListener('wheel', handleWheel, { passive: true });
    window.addEventListener('touchstart', markUserScrollInput, { passive: true });
    window.addEventListener('touchmove', markUserScrollInput, { passive: true });
    window.addEventListener('keydown', handleKeyDown, { passive: true });
    window.addEventListener('pointerdown', markUserScrollInput, { passive: true });
    window.addEventListener('pointermove', handlePointerMove, { passive: true });
    return () => {
      window.removeEventListener('wheel', handleWheel);
      window.removeEventListener('touchstart', markUserScrollInput);
      window.removeEventListener('touchmove', markUserScrollInput);
      window.removeEventListener('keydown', handleKeyDown);
      window.removeEventListener('pointerdown', markUserScrollInput);
      window.removeEventListener('pointermove', handlePointerMove);
    };
  }, [containerRef, userScrolledAwayRef]);

  // ── Scroll listener: distance-threshold based ──────────────────────
  useEffect(() => {
    const container = containerRef.current;
    if (!container) return;

    let lastScrollTop = container.scrollTop;

    const handleScroll = () => {
      const { scrollTop, scrollHeight, clientHeight } = container;
      const distanceFromBottom = scrollHeight - scrollTop - clientHeight;

      const atBottom = distanceFromBottom <= 2;
      isAtBottomRef.current = atBottom;

      /** 本次 scroll 是否由用户向上滚动产生（抖动带以下的位移不算） */
      const movedUp = scrollTop < lastScrollTop - SCROLL_JITTER_PX;
      const userRecentlyScrolled = performance.now() - lastUserScrollInputRef.current < 1000;

      if (!programmaticScrollPendingRef.current && movedUp && distanceFromBottom > SCROLL_JITTER_PX && userRecentlyScrolled) {
        // 离开底部即置位，不设「单次位移 > 2px」与「离开超过 2px」门槛：慢速拖动
        // 滚动条 / 触摸每帧只走 1px 时永远达不到逐事件阈值，从底部上滚 1px 也落在
        // 2px 判定带内——两种情形都会让标志置不住，随后的新内容把视口拉回底部
        // （specs/defects/tiny-up-scroll-yanked-back-to-bottom.md）。
        // 四个守卫把伪滚动排除在外：programmaticScrollPending（强制滚动的等待窗
        // 口）、movedUp（确实在向上，overflow-anchor 在内容下方增长时 scrollTop
        // 只增不减）、distanceFromBottom > SCROLL_JITTER_PX（内容收缩把 scrollTop
        // 夹回底部时落点距离为 0）、1s 内有真实输入（wheel/touch/keyboard/pointer
        // 都会刷新）——布局调整产生的 scrollTop 回退没有对应输入，不会误置位。
        userScrolledAwayRef.current = true;
        profileLog(`[AutoScroll] scroll MARK userScrolledAway=true distance=${distanceFromBottom.toFixed(1)} scrollTop=${scrollTop} lastInputAge=${(performance.now() - lastUserScrollInputRef.current).toFixed(0)}ms`);
      } else if (distanceFromBottom <= 2 && !movedUp) {
        // 回底才恢复自动跟随，且该位置必须不是向上滚出来的：用户刚上滚出的 1–2px
        // 同样满足 distance ≤ 2，无条件复位会把微小上滚立刻拉回底部
        // （specs/defects/tiny-up-scroll-yanked-back-to-bottom.md）。
        userScrolledAwayRef.current = false;
        // 回底即结束当前手势：下一次从底部出发的向下滚动重新累计（docs/hosts/webview-ui.md 第 11 节）
        wheelGestureAccumRef.current = 0;
      }
      // 向上滚动即隐藏（docs/hosts/webview-ui.md 第 11 节）：任意幅度的向上位移都结束当前
      // 显示——手势累计清零并通知消费方；以 1s 内有真实用户滚动输入为前提（与滚离置位
      // 同口径，wheel/touch/keyboard/pointer 都会刷新输入时刻），布局收缩造成的 scrollTop
      // 回退没有用户输入，不隐藏。
      if (scrollTop < lastScrollTop && performance.now() - lastUserScrollInputRef.current < 1000) {
        wheelGestureAccumRef.current = 0;
        onUserScrollUp?.();
      }
      // 滚动手势累计（docs/hosts/webview-ui.md 第 11 节）：手势窗口活跃且用户已滚离时，
      // 向下的实际滚动位移计入累计。用户已滚离时自动滚动全被抑制，此时的向下位移必为
      // 用户滚轮输入所致——流式跟随 / overflow-anchor 的程序化位移不会污染累计；
      // 键盘 / 拖动 / 触摸产生的滚动没有 wheel 输入、手势窗口不活跃，同样被排除。
      // 达标即通知（消费方 React 同值 setState 去重）。
      if (
        scrollTop > lastScrollTop
        && userScrolledAwayRef.current
        && performance.now() - lastWheelDownTimeRef.current <= WHEEL_GESTURE_GAP_MS
      ) {
        wheelGestureAccumRef.current += scrollTop - lastScrollTop;
        if (wheelGestureAccumRef.current > clientHeight / 3) {
          onWheelGestureThreshold?.();
        }
      }
      lastScrollTop = scrollTop;
      // 无真实输入的微小离开（布局/锚点调整）保持原状态：置位分支的方向与输入
      // 时间双重过滤已把伪滚动排除，这里不再需要额外迟滞带
      profileLog(`[AutoScroll] scroll event scrollTop=${scrollTop}/${scrollHeight} ch=${clientHeight} distance=${distanceFromBottom.toFixed(1)} atBottom=${isAtBottomRef.current} pending=${programmaticScrollPendingRef.current} userScrolledAway=${userScrolledAwayRef.current}`);
      // 跳到底部按钮的回底信号（docs/hosts/webview-ui.md 第 11 节）：放在 userScrolledAway 更新之后，
      // 消费方据 atBottom=true 隐藏按钮，强制回底（会话切换 / 点击按钮）落入同一分支
      onAtBottomChange?.(atBottom);
    };

    container.addEventListener('scroll', handleScroll, { passive: true });
    handleScroll(); // initialize

    return () => {
      container.removeEventListener('scroll', handleScroll);
    };
  }, [containerRef, onAtBottomChange, onWheelGestureThreshold, onUserScrollUp]);

  // ── ResizeObserver: fallback for multi-frame content rendering ─────
  // Observes the container itself — when any child content expands/contracts,
  // the container's content box resizes, reliably triggering this observer.
  //
  // Previously only direct children (segment divs) were observed, which could
  // miss resize events when deeply nested content expands asynchronously
  // (e.g. EditFile's diff block appearing via meta loading after toolMetaData
  //  response), because the resize propagation might not reach segment divs
  //  in time when the Timeline wrapper layer handles layout independently.
  //
  // Uses requestAnimationFrame debouncing: rapid resize events (e.g. multi-frame
  // streaming updates, async content loading) are consolidated into a single
  // scroll per animation frame.
  useEffect(() => {
    const container = containerRef.current;
    if (!container) return;

    let rafId: number | null = null;
    let initialSettled = false;
    const initialTimer = setTimeout(() => { initialSettled = true; }, 100);

    const ro = new ResizeObserver(() => {
      profileLog(`[AutoScroll] ResizeObserver fired initialSettled=${initialSettled} userScrolledAway=${userScrolledAwayRef.current} rafPending=${rafId !== null}`);
      if (!initialSettled) return;
      const distanceFromBottom = container.scrollHeight - container.scrollTop - container.clientHeight;
      // 内容收缩后浏览器会把 scrollTop 夹回底部，此时恢复自动滚动。这里只认「真的贴底」
      // （抖动带以内）——观察器拿不到滚动方向，用 2px 判定带会把用户刚上滚出的 1–2px
      // 一起复位，内容一增长就把视口拉回底部
      // （specs/defects/tiny-up-scroll-yanked-back-to-bottom.md）。
      if (userScrolledAwayRef.current) {
        if (distanceFromBottom <= SCROLL_JITTER_PX) {
          userScrolledAwayRef.current = false;
        } else {
          return;
        }
      }
      // Debounce: only schedule one rAF callback per frame
      if (rafId !== null) return;
      rafId = requestAnimationFrame(() => {
        rafId = null;
        if (!userScrolledAwayRef.current) {
          scrollToBottom();
        }
      });
    });

    // Observe the container itself (not just direct children) to reliably
    // capture all descendant size changes (e.g. EditFile diff block appearing)
    ro.observe(container);

    return () => {
      clearTimeout(initialTimer);
      if (rafId !== null) cancelAnimationFrame(rafId);
      ro.disconnect();
    };
  }, [containerRef, scrollToBottom]);

  // ── scrollHeight polling: active during streaming OR running tools, handles
  // cases where content grows without changing the container or child box size
  // (e.g. Bash tool output appending results after the initial command block).
  // During idle periods, ResizeObserver is sufficient.
  useEffect(() => {
    if (!isStreaming && !hasRunningTools) return;
    const container = containerRef.current;
    if (!container) return;

    let prevScrollHeight = container.scrollHeight;
    let rafId: number | null = null;
    let stopped = false;

    profileLog(`[AutoScroll] streaming/running poll START isStreaming=${isStreaming} hasRunningTools=${hasRunningTools} scrollHeight=${prevScrollHeight}`);

    const check = () => {
      if (stopped || !container) return;
      const sh = container.scrollHeight;
      // 展开 thinking 时可能还没有产生可滚动区域，此时用户仍处于“底部”，
      // 不能因为 thinking 展开就把 userScrolledAway 一直锁死。轮询只认「真的贴底」
      // （抖动带以内）——轮询同样拿不到滚动方向，用 2px 判定带会把用户刚上滚出的
      // 1–2px 复位，随后这一帧的内容增长就把视口拉回底部
      // （specs/defects/tiny-up-scroll-yanked-back-to-bottom.md）。
      const distanceFromBottom = sh - container.scrollTop - container.clientHeight;
      if (distanceFromBottom <= SCROLL_JITTER_PX) {
        userScrolledAwayRef.current = false;
      }
      if (sh !== prevScrollHeight && !userScrolledAwayRef.current) {
        profileLog(`[AutoScroll] poll scrollHeight ${prevScrollHeight}->${sh}`);
        prevScrollHeight = sh;
        // 使用 scrollToBottom 统一滚动路径：除了设置 scrollTop，还会在
        // 下一帧二次同步，抵御 overflow-anchor 对 scrollTop 的覆盖。
        scrollToBottom();
      }
      rafId = requestAnimationFrame(check);
    };

    rafId = requestAnimationFrame(check);

    return () => {
      stopped = true;
      if (rafId !== null) cancelAnimationFrame(rafId);
    };
  }, [isStreaming, hasRunningTools, containerRef, scrollToBottom]);

  // ── settle polling: 在 force-scroll（如加载历史对话）后短暂轮询 scrollHeight ──
  // 加载历史对话时大量内容是异步渲染的（EditFile 的 diff 块需等待 toolMetaData
  // 响应、Shiki 代码高亮、图片等），它们会在初始 scrollToBottom 之后才使
  // scrollHeight 增长。滚动容器是固定高度（flex-1 overflow-y-auto），子内容增长
  // 不会改变容器自身 content box，因此 ResizeObserver 观察容器不会触发（实测）。
  // 这里在 forceScrollKey 变化后主动轮询，直到高度稳定或超时，确保最终滚到底部。
  useEffect(() => {
    if (forceScrollKey === undefined) return;
    const container = containerRef.current;
    if (!container) return;

    let prevScrollHeight = container.scrollHeight;
    let rafId: number | null = null;
    let lastChangeTime = performance.now();
    const startTime = lastChangeTime;
    const MAX_DURATION = 2000; // ms，最长轮询窗口
    const SETTLE_MS = 250; // ms，连续无变化即视为稳定

    profileLog(`[AutoScroll] settle poll START forceScrollKey=${forceScrollKey} scrollHeight=${prevScrollHeight}`);

    const check = () => {
      rafId = null;
      if (!container) return;
      const sh = container.scrollHeight;
      const now = performance.now();
      if (sh !== prevScrollHeight) {
        profileLog(`[AutoScroll] settle poll scrollHeight ${prevScrollHeight}->${sh} userScrolledAway=${userScrolledAwayRef.current} inputAge=${(now - lastUserScrollInputRef.current).toFixed(0)}ms`);
        prevScrollHeight = sh;
        lastChangeTime = now;
        // 用户滚离状态一律尊重（用户滚动优先级最高）。能置位 userScrolledAway 的
        // 每条路径（滚轮监听、scroll 监听的 userRecentlyScrolled 门槛、展开回调）
        // 都以真实用户输入为前提，伪滚动已被 programmaticScrollPending 与输入时间
        // 双重过滤，不存在需要在这里按“最近无输入”强行覆盖的真滚离。
        if (!userScrolledAwayRef.current) {
          scrollToBottom(true);
        }
      }
      if (now - lastChangeTime > SETTLE_MS || now - startTime > MAX_DURATION) {
        profileLog(`[AutoScroll] settle poll END forceScrollKey=${forceScrollKey} stableMs=${(now - lastChangeTime).toFixed(0)}ms elapsed=${(now - startTime).toFixed(0)}ms`);
        return;
      }
      rafId = requestAnimationFrame(check);
    };

    rafId = requestAnimationFrame(check);

    return () => {
      if (rafId !== null) cancelAnimationFrame(rafId);
    };
  }, [forceScrollKey, containerRef, userScrolledAwayRef, scrollToBottom]);

  return { isAtBottomRef, userScrolledAwayRef, scrollToBottom };
}

interface MessagesViewProps {
  messages: Array<Message>;
  /** 外部滚动容器 ref（用于在消息渲染前预滚动等场景） */
  containerRef?: React.RefObject<HTMLDivElement>;
  /** 外部共享的用户滚离状态；由 App 传给 useMessageHandler，使渲染前预滚动也遵守该状态 */
  userScrolledAwayRef?: React.MutableRefObject<boolean>;
  /** App 模式（Electron）下正在加载对话：空状态显示 loading 动画替代静态 Logo */
  isLoadingConversation?: boolean;
  /**
   * 新对话空状态是否渲染「Overlay 对话」勾选框（specs/051 FR-002）。
   *
   * 由 App 按 Core 的能力应答决定：判据是 `isolatedWorkView || deployable`——当下可用、
   * 或可经部署变得可用，都渲染；两者都不成立时整块入口不出现。
   */
  showWorkViewOption?: boolean;
  /** 勾选框当前状态与回调（只在 `showWorkViewOption` 为 true 时有意义） */
  workViewSelected?: boolean;
  onWorkViewChange?: (selected: boolean) => void;
  showThinkingAnimation: boolean;
  animationMode: 'thinking' | 'compacting';
  isDark: boolean;
  colors: Colors;
  forceScrollKey?: number;
  /** 流式渲染版本号：每次 streaming content 变化时递增，用于重建 segments 但维持 key 稳定 */
  streamingVersion?: number;
  /**
   * 「展开压缩的对话历史」按钮是否可见（还需要有没展开的代次，
   * 判定在 `compactExpand.ts` 的 `canExpandCompact`）。
   */
  canExpandCompact?: boolean;
  /** 展开压缩回调：每次点击加深一层 */
  onExpandCompact?: () => void;
  onNavigate?: (sessionId: string, workspaceId?: string | null) => void;
  /**
   * once 通知的重跑入口（specs/036 FR-003 / FR-004）：App 侧实现——本地剥除
   * once 节点 + 上报 `retryQuery` wire。LLM 失败通知渲染「重试」，用户中断通知
   * 渲染「继续」。
   */
  onRetryQuery?: () => void;
  /**
   * 时间线节点的右键「从这里继续」（specs/039 FR-001）：App 侧打开确认框。
   * 只在命中状态点且节点可回退时被调用——命中与禁用判定在 `rewindTimeline.ts` 里做。
   */
  onRewindRequest?: (targetUuid: string) => void;
  /**
   * 会话是否空闲（运行时快照的 `idle`，`SessionRuntimeState.idle`）。
   * 非空闲时菜单项置灰（spec FR-005）：回退与 core 的忙守卫同口径。
   */
  sessionIdle?: boolean;
}

/**
 * Segment timeline component — 原生 ol/li 轻量时间线（不再依赖 antd Timeline）。
 * Uses memo with deep comparison to avoid re-render when messages array
 * reference changes but content is the same.
 */
const SegmentTimeline = memo(function SegmentTimeline({
  segmentIndex,
  isLastSegment,
  nonUserMsgs,
  showThinkingAnimation,
  animationMode,
  colors,
  isDark,
  onNavigate,
  onRetryQuery,
  onThinkingToggle,
  onExpandToggle,
  onBeforePreviewRender,
  onRewindRequest,
  sessionIdle,
  lastNodeId,
}: {
  segmentIndex: number;
  isLastSegment: boolean;
  nonUserMsgs: Message[];
  /** 整条时间线最后一个节点的 id（spec 039 AC-6：末节点不可回退，跨 segment 判定） */
  lastNodeId?: string;
  /** 节点右键「从这里继续」（specs/039）：只有命中状态点且可回退的节点才回调 */
  onRewindRequest?: (targetUuid: string) => void;
  /** 会话是否空闲（运行时快照的 `idle`）：非空闲时菜单项置灰 */
  sessionIdle?: boolean;
  showThinkingAnimation: boolean;
  animationMode: 'thinking' | 'compacting';
  colors: Colors;
  isDark: boolean;
  onNavigate?: (sessionId: string, workspaceId?: string | null) => void;
  /** 失败 once 通知的重试回调（specs/036），透传给 MessageItem → SystemMessage */
  onRetryQuery?: () => void;
  onThinkingToggle?: (isOpen: boolean) => void;
  onExpandToggle?: (isOpen: boolean) => void;
  onBeforePreviewRender?: () => void;
}) {
  // thinking 动画风格是全局 UI 事实（宿主注入 + 保存回执），不是本组件的状态：
  // 订阅它，改了才就地换画法。规格 specs/062-thinking-animation-style/spec.md FR-001 / FR-002。
  const thinkingAnimation = useUiThinkingAnimation();
  // ── 使用稳定的 ref 缓存 thinkingItem 的 Timeline item 对象 ─────────
  // 核心思路：即使 SegmentTimeline 因为 nonUserMsgs 变化而重新渲染，
  // thinkingItem 的 JSX 元素引用也保持不变，避免 ThinkingAnimation 被卸载/重建。
  // 仅当 showThinkingAnimation / animationMode / isDark / thinkingAnimation / isLastSegment
  // 中任一真正变化时才用 useEffect 重建缓存——少了 thinkingAnimation 这一项，
  // 改了风格不会重绘，就是「设置生效了但画面不动」那类缺陷。
  const thinkingItemCacheRef = useRef<{
    isLastSegment: boolean;
    showThinkingAnimation: boolean;
    animationMode: 'thinking' | 'compacting';
    isDark: boolean;
    thinkingAnimation: UiThinkingAnimation;
    item: any;
  } | null>(null);

  const buildThinkingItem = useCallback(() => {
    if (!isLastSegment) return null;
    // thinking 用帧动画（顶掉涟漪圆点与轮换文案）还是文字动画，由判据一处决定：
    // `thinkingFramesParams.ts` 的 `thinkingUsesFrames(mode, style)`——compacting 恒用文案，
    // 其余看用户选的风格。主题不参与判定，但决定用哪一张 sprite（light 黑线 / dark 白线），
    // 所以 isDark 仍是这里的重建触发条件。
    const frames = thinkingUsesFrames(animationMode, thinkingAnimation);
    return {
      key: 'thinking-animation',
      color: 'transparent' as const,
      dot: frames ? (
        <ThinkingFrames placement="timeline" hidden={!showThinkingAnimation} isDark={isDark} />
      ) : (
        <div className="ripple-dot-container msg-timeline-custom-dot" data-hidden={!showThinkingAnimation ? '' : undefined}>
          <div className="ripple-center" style={{
            backgroundColor: isDark ? 'rgba(167, 139, 250, 0.9)' : 'rgba(99, 102, 241, 0.8)',
          }} />
          <div className="ripple-ring" style={{
            borderColor: isDark ? 'rgba(167, 139, 250, 0.7)' : 'rgba(99, 102, 241, 0.6)',
          }} />
          <div className="ripple-ring" style={{
            borderColor: isDark ? 'rgba(167, 139, 250, 0.7)' : 'rgba(99, 102, 241, 0.6)',
          }} />
          <div className="ripple-ring" style={{
            borderColor: isDark ? 'rgba(167, 139, 250, 0.7)' : 'rgba(99, 102, 241, 0.6)',
          }} />
        </div>
      ),
      children: (
        // 帧动画挂在 dot 位（绝对定位），行高仍由这个占位撑住：它的 min-height / 负 margin
        // 是上面那套「隐藏态补到 36px」算式的分母，换成帧动画后不能一起删掉。
        <div className="thinking-animation-wrapper" data-hidden={!showThinkingAnimation ? '' : undefined}>
          {frames ? null : <ThinkingAnimation isVisible={showThinkingAnimation} isDark={isDark} mode={animationMode} />}
        </div>
      ),
    };
  }, [isLastSegment, showThinkingAnimation, animationMode, isDark, thinkingAnimation]);

  // 校验缓存是否过期，过期则重建
  const cached = thinkingItemCacheRef.current;
  const cacheValid = cached !== null
    && cached.isLastSegment === isLastSegment
    && cached.showThinkingAnimation === showThinkingAnimation
    && cached.animationMode === animationMode
    && cached.isDark === isDark
    && cached.thinkingAnimation === thinkingAnimation;

  if (!cacheValid) {
    thinkingItemCacheRef.current = {
      isLastSegment,
      showThinkingAnimation,
      animationMode,
      isDark,
      thinkingAnimation,
      item: buildThinkingItem(),
    };
  }

  const currentThinkingItem = thinkingItemCacheRef.current!.item;

  // Cache timeline items in stable references, only update when corresponding message changes
  const timelineItems = useMemo(() => {
    return nonUserMsgs.map((message, msgIndex) => {
      const statusColor = message.status === 'success'
        ? colors.timelineStatusSuccess
        : message.status === 'running'
          ? colors.timelineStatusRunning
          : message.status === 'fail'
            ? colors.timelineStatusFail
            : colors.timelineStatusNormal;

      return {
        // 节点身份（specs/039 FR-001）：优先用 JSONL 的 uuid（core 认得的回退目标），
        // 其次工具调用 id，最后才是渲染期下标（仅作 React key，不可回退）
        key: message.messageUuid || message.toolCallId || `msg-${segmentIndex}-${msgIndex}`,
        // 工具卡片一律用 toolCallId 作节点身份：实时流式期还没有 JSONL uuid（core 先发
        // toolCall 后落盘），而 `toolUseId` 与 JSONL 里的 `tool_use.id` 是同一个值，
        // core 的 `truncate_index` 两种目标都认
        nodeId: message.role === 'toolcall' ? message.toolCallId : message.messageUuid,
        // 压缩摘要节点不可回退（spec 039 FR-005）：它是整体替换的产物，之前没有可恢复记录
        isCompactSummary: message.isCompactSummary === true,
        color: statusColor,
        // 状态点类型：普通圆点与运行中风扇由 CSS 伪元素绘制（不占 DOM 节点），
        // 只有 thinking 涟漪动画需要真实 DOM（见 buildThinkingItem）。
        // 判据与卡片内容的渲染口径一致（`isToolCardRunning`）：`'normal'`（等待用户
        // 授权）与 `'running'`（执行中）都算「还没结束」，状态尚未到达（`undefined`）
        // 也算——卡片内容此时按 `status || 'running'` 显示执行中，时间线若还是普通圆点，
        // thinking 让位后界面上就没有任何进行中的指示了。
        dotKind: message.role === 'toolcall' && isToolCardRunning(message.status)
          ? 'running'
          : 'plain',
        children: <MessageItem message={message} colors={colors} isDark={isDark} onNavigate={onNavigate} onRetryQuery={onRetryQuery} onThinkingToggle={onThinkingToggle} onExpandToggle={onExpandToggle} onBeforePreviewRender={onBeforePreviewRender} />,
      };
    });
  }, [nonUserMsgs, colors, isDark, segmentIndex]);

  // ── 缓存 allItems 的数组引用，仅当 timelineItems 或 thinkingItem 引用变化时才重建 ──
  // 避免每帧创建新数组引用导致全部时间线节点重渲染
  const allItemsRef = useRef<any[] | null>(null);
  const prevTimelineItemsRef = useRef<readonly any[] | null>(null);
  const prevThinkingItemRef = useRef<any>(null);

  if (timelineItems !== prevTimelineItemsRef.current || currentThinkingItem !== prevThinkingItemRef.current) {
    prevTimelineItemsRef.current = timelineItems;
    prevThinkingItemRef.current = currentThinkingItem;
    allItemsRef.current = currentThinkingItem
      ? [...timelineItems, currentThinkingItem]
      : (timelineItems as any[]);
  }
  const allItems = allItemsRef.current;

  // ── 时间线节点右键菜单（specs/039 FR-001）──
  // 菜单的归属是 webview 自己的状态（UI 决定表现）；这里只记「点在哪个节点上」，
  // 位置用 fixed 坐标跟随鼠标，关闭靠任意点击 / Esc。
  const [rewindMenu, setRewindMenu] = React.useState<{
    x: number; y: number; nodeId: string; isLast: boolean; isCompactSummary: boolean;
  } | null>(null);
  const closeRewindMenu = React.useCallback(() => setRewindMenu(null), []);
  React.useEffect(() => {
    if (!rewindMenu) return undefined;
    const onDown = (): void => setRewindMenu(null);
    const onKey = (event: KeyboardEvent): void => { if (event.key === 'Escape') setRewindMenu(null); };
    window.addEventListener('mousedown', onDown);
    window.addEventListener('keydown', onKey);
    return () => {
      window.removeEventListener('mousedown', onDown);
      window.removeEventListener('keydown', onKey);
    };
  }, [rewindMenu]);

  /**
   * 右键某个节点的状态点：算出可回退性，弹出菜单（禁用项也要弹，理由在 title 里）。
   *
   * 只有状态点响应（spec 039 FR-001）：整行其余位置右键照常走浏览器默认行为，
   * 不弹回退菜单——菜单是「这个节点」的动作，不是整行的。
   */
  const onNodeContextMenu = React.useCallback((
    event: React.MouseEvent<HTMLLIElement>,
    item: { nodeId?: string; isCompactSummary?: boolean },
  ): void => {
    if (!onRewindRequest) return;
    // 命中盒按 li 的行内起点边 / 顶边算：RTL 下行内起点是右缘，offsetX 换算成同口径
    const rect = event.currentTarget.getBoundingClientRect();
    const inlineOffset = getComputedStyle(event.currentTarget).direction === 'rtl'
      ? rect.right - event.clientX
      : event.clientX - rect.left;
    if (!isTimelineDotHit(inlineOffset, event.clientY - rect.top)) return;
    const nodeId = item.nodeId;
    const isLast = nodeId !== undefined && nodeId === lastNodeId;
    // 不可回退的节点也弹菜单：禁用项列出原因（spec 039 AC-6 / AC-7 要求「置灰并说明」）
    event.preventDefault();
    setRewindMenu({
      x: event.clientX,
      y: event.clientY,
      nodeId: nodeId ?? '',
      isLast,
      isCompactSummary: item.isCompactSummary === true,
    });
  }, [onRewindRequest, lastNodeId]);

  const hasThinkingItem = isLastSegment;

  const wrapperClassName = [
    !isLastSegment ? 'segment-timeline-continues' : '',
    hasThinkingItem && !showThinkingAnimation ? 'thinking-hidden' : '',
  ].filter(Boolean).join(' ') || undefined;

  // ── 轻量时间线（原生 ol/li）──
  // 此前使用 antd Timeline（底层是 Steps）：每条消息产生 7 个包装节点
  // （li/wrapper/icon/dot/section/header/rail）并实例化 StepsItem + Wave 组件
  // （Wave 还会给每个节点挂一个 click 监听）。这里改为原生 ol/li + 伪元素
  // 绘制状态点与竖线，每条消息只保留 li + content 两个节点。
  // 实测 539 条消息的会话：DOM 节点 -2714、JS 堆 -9.8MB、事件监听 -140，
  // 高亮与内容渲染结果完全一致。
  return (
    <div
      className={wrapperClassName}
      style={{ '--timeline-rail-color': colors.timelineLine } as React.CSSProperties}
    >
      <ol className="msg-timeline">
        {(allItems ?? []).map((item: any) => (
          <li
            key={item.key}
            data-node-id={item.nodeId ?? ''}
            onContextMenu={onRewindRequest ? (event) => onNodeContextMenu(event, item) : undefined}
            className={item.dotKind ? `msg-timeline-item msg-timeline-dot-${item.dotKind}` : 'msg-timeline-item'}
            style={{
              '--msg-timeline-dot-color': item.color,
              '--timeline-running-color': colors.timelineStatusRunning,
              '--timeline-running-shade': isDark ? '#a16207' : '#fde68a',
            } as React.CSSProperties}
          >
            {/* 自定义状态点（thinking 涟漪动画）使用真实 DOM；普通/运行中状态点由 ::before 绘制 */}
            {item.dot ?? null}
            {/* 内容直接挂在 li 下：原 <div className="msg-timeline-content"> 是零样式、
                零 JS 引用的纯包裹层（全仓库仅此一处引用），删除后渲染结果字节级一致，
                每个消息节点省 1 个 DOM 节点（8 会话实测 -4634）。li 的 display:flow-root
                已建立 BFC，子元素负 margin 不会逃逸，与包裹层时行为相同。 */}
            {item.children}
          </li>
        ))}
      </ol>
      {rewindMenu ? (
        <div
          className="rewind-node-menu"
          style={{
            position: 'fixed',
            left: rewindMenu.x,
            top: rewindMenu.y,
            zIndex: 10000,
            minWidth: 160,
            padding: '4px 0',
            borderRadius: 6,
            fontSize: 12,
            backgroundColor: colors.bgSecondary,
            color: colors.textPrimary,
            border: `1px solid ${colors.border}`,
            boxShadow: '0 4px 16px rgba(0, 0, 0, 0.3)',
          }}
          onMouseDown={(event) => event.stopPropagation()}
        >
          {(() => {
            const availability = rewindAvailability(
              rewindMenu.nodeId, rewindMenu.isLast, sessionIdle !== false, rewindMenu.isCompactSummary,
            );
            return (
              <button
                type="button"
                disabled={!availability.enabled}
                title={availability.reason ? t(`rewindDisabled.${availability.reason}`) : undefined}
                onClick={() => {
                  closeRewindMenu();
                  if (availability.enabled && rewindMenu.nodeId) onRewindRequest?.(rewindMenu.nodeId);
                }}
                style={{
                  display: 'block',
                  width: '100%',
                  padding: '6px 12px',
                  textAlign: 'left',
                  background: 'transparent',
                  border: 'none',
                  color: 'inherit',
                  cursor: availability.enabled ? 'pointer' : 'default',
                  opacity: availability.enabled ? 1 : 0.5,
                }}
              >
                {t('rewindMenu.continueFromHere')}
              </button>
            );
          })()}
        </div>
      ) : null}
    </div>
  );
}, areSegmentTimelineEqual);

const MessagesView = memo(({
  messages,
  containerRef: containerRefProp,
  userScrolledAwayRef: userScrolledAwayRefProp,
  isLoadingConversation,
  showWorkViewOption,
  workViewSelected,
  onWorkViewChange,
  showThinkingAnimation,
  animationMode,
  isDark,
  colors,
  forceScrollKey,
  streamingVersion,
  canExpandCompact,
  onExpandCompact,
  onNavigate,
  onRetryQuery,
  onRewindRequest,
  sessionIdle,
}: MessagesViewProps) => {
  // 空态那一处的 thinking 画法与时间线共用同一份事实（specs/062 FR-001）：
  // 两处都订阅它，才不会出现「时间线换了、空态没换」的分裂。
  const thinkingAnimation = useUiThinkingAnimation();
/** 整条时间线最后一个可回退节点的 id（spec 039 AC-6：其后没有可删内容时置灰） */
  const lastTimelineNodeId = React.useMemo(() => {
    for (let i = messages.length - 1; i >= 0; i -= 1) {
      const message = messages[i];
      const id = message.role === 'toolcall' ? message.toolCallId : message.messageUuid;
      if (id) return id;
    }
    return undefined;
  }, [messages]);
  const fallbackContainerRef = useRef<HTMLDivElement>(null);
  const containerRef = containerRefProp ?? fallbackContainerRef;

  // ── 用户消息滚动置顶（sticky）──────────────────────────────────────
  // 真正的用户消息（不含 From/To 子代理消息与压缩摘要）外层包一个 sticky 容器：
  // 消息滚到滚动容器顶部时被吸附，同时背景扩展为内容区整宽（负边距铺到滚动条槽左缘
  // 为止；槽上不做延伸层——延伸层在滚动容器外、与容器内的消息层分两层渲染，合成器
  // 滚动与主线程更新的时序差无法用 JS 消除，必然撕裂，见 specs/defects/ 两份
  // pinned-gutter-cover-stale-height 缺陷与 US-16 基线）、去掉左/右/上边框。
  // 吸附判断：sticky 元素被吸住时 rect.top 恰好等于容器顶部，被下一段顶出时更小；
  // 按文档顺序排列后 rect.top 单调不减，因此可用二分查找找出「最后一个越过容器顶部的
  // sticky 消息」，即当前置顶的那条。
  const [pinnedMessage, setPinnedMessage] = useState<Message | null>(null);
  /**
   * 高于可视区的用户消息不参与吸附：sticky 元素比视口还高时无法滚动浏览，
   * 会把后续回复整屏挡住（典型场景是点开「显示完整内容」展开超长消息）。
   * 这类消息保持普通文档流布局，等折叠/窗口变高后再恢复吸附。
   */
  const [oversizedPinnedMessages, setOversizedPinnedMessages] = useState<ReadonlySet<Message>>(() => new Set<Message>());
  /**
   * oversizedPinnedMessages 的最新值镜像。measurePinnedMessage 必须保持引用稳定：
   * UserMessage 的 memo 比较器不比较 onExpandToggle，一旦回调因依赖该 state 而换新，
   * 旧闭包会被 memo 保留下来，展开/收起时读到过期的超高集合。
   */
  const oversizedPinnedRef = useRef(oversizedPinnedMessages);
  oversizedPinnedRef.current = oversizedPinnedMessages;
  /** 按 segment 下标保存置顶候选容器 DOM（仅在 commit 阶段由 ref 回调写入） */
  const pinElsRef = useRef<Array<HTMLDivElement | null>>([]);
  /** 文档顺序的置顶候选（消息 + 容器），供二分查找与点击跳转使用 */
  const pinEntriesRef = useRef<Array<{ msg: Message; el: HTMLDivElement }>>([]);
  /** 消息 → 容器，用于复查「超高」消息是否已恢复可吸附 */
  const pinElByMsgRef = useRef<Map<Message, HTMLDivElement>>(new Map());
  /** 从 sticky 切回普通流时需要补偿滚动的容器（保持视觉位置不变） */
  const pendingUnstickRef = useRef<HTMLDivElement | null>(null);

  /**
   * 取消置顶。引用保持稳定，供置顶重算与「点击置顶消息跳回原位」共用同一份语义。
   */
  const clearPinned = useCallback(() => {
    setPinnedMessage(prev => (prev === null ? prev : null));
  }, []);

  const measurePinnedMessage = useCallback(() => {
    const container = containerRef.current;
    if (!container) return;
    const containerTop = container.getBoundingClientRect().top;
    const containerHeight = container.clientHeight;
    const oversized = oversizedPinnedRef.current;

    // 复查已标记「超高」的消息：折叠或窗口变高后应恢复吸附
    if (oversized.size > 0) {
      let changed = false;
      const next = new Set(oversized);
      for (const msg of oversized) {
        const el = pinElByMsgRef.current.get(msg);
        const h = el ? el.getBoundingClientRect().height : -1;
        if (!el || h <= containerHeight) {
          next.delete(msg);
          changed = true;
        }
      }
      if (changed) {
        setOversizedPinnedMessages(next);
        return;
      }
    }

    const entries = pinEntriesRef.current;
    if (entries.length === 0) {
      clearPinned();
      return;
    }
    let lo = 0;
    let hi = entries.length - 1;
    let found = -1;
    while (lo <= hi) {
      const mid = (lo + hi) >> 1;
      if (entries[mid].el.getBoundingClientRect().top <= containerTop + 0.5) {
        found = mid;
        lo = mid + 1;
      } else {
        hi = mid - 1;
      }
    }
    if (found < 0) {
      clearPinned();
      return;
    }
    const candidate = entries[found];
    const candidateRect = candidate.el.getBoundingClientRect();
    const candidateH = candidateRect.height;
    if (oversized.has(candidate.msg)) {
      clearPinned();
      return;
    }
    // 比视口还高 → 取消吸附，并登记滚动补偿（等 DOM 切回普通流后执行）
    if (candidateH > containerHeight) {
      pendingUnstickRef.current = candidate.el;
      setOversizedPinnedMessages(prev => {
        if (prev.has(candidate.msg)) return prev;
        const next = new Set(prev);
        next.add(candidate.msg);
        return next;
      });
      clearPinned();
      return;
    }
    setPinnedMessage(prev => (prev === candidate.msg ? prev : candidate.msg));
  }, [containerRef, clearPinned]);

  /** 置顶重算的按帧调度（滚动、容器尺寸变化、消息展开/收起共用） */
  const pinnedMeasureRafRef = useRef<number | null>(null);
  const schedulePinnedMeasure = useCallback(() => {
    if (pinnedMeasureRafRef.current !== null) return;
    pinnedMeasureRafRef.current = requestAnimationFrame(() => {
      pinnedMeasureRafRef.current = null;
      measurePinnedMessage();
    });
  }, [measurePinnedMessage]);

  // 滚动 / 容器尺寸变化时按帧重算置顶消息（无变化时 setState 会被 React 短路，不触发重渲染）。
  // 置顶条是单层渲染（sticky 容器自带背景，滚动条槽上无延伸层），滚动路径无需逐帧写任何样式。
  useEffect(() => {
    const container = containerRef.current;
    if (!container) return;
    container.addEventListener('scroll', schedulePinnedMeasure, { passive: true });
    const ro = new ResizeObserver(schedulePinnedMeasure);
    ro.observe(container);
    return () => {
      container.removeEventListener('scroll', schedulePinnedMeasure);
      ro.disconnect();
    };
  }, [containerRef, schedulePinnedMeasure]);

  // 组件卸载时取消未执行的置顶重算
  useEffect(() => () => {
    if (pinnedMeasureRafRef.current !== null) {
      cancelAnimationFrame(pinnedMeasureRafRef.current);
      pinnedMeasureRafRef.current = null;
    }
  }, []);

  /** 把吸附中的置顶消息滚回它在对话流中的原始位置 */
  const jumpToMessageStaticPosition = useCallback((el: HTMLDivElement) => {
    const container = containerRef.current;
    if (!container) return;
    // 临时取消 sticky，同步读取消息在内容流中的真实位置（同一任务内恢复，不会绘制中间态）
    const prevPosition = el.style.position;
    el.style.position = 'static';
    const staticTop = el.getBoundingClientRect().top - container.getBoundingClientRect().top + container.scrollTop;
    el.style.position = prevPosition;
    // 让消息回到内容区顶部，此时它恰好脱离吸附状态
    container.scrollTop = Math.max(0, staticTop - MESSAGES_CONTAINER_PADDING_TOP);
    // 跳转后消息已不再吸附，立即清掉置顶态（含覆盖层高度），避免后续展开时残留整宽样式闪一帧
    clearPinned();
  }, [containerRef, clearPinned]);

  // 点击置顶消息：跳回它在对话流中的原始位置
  const handlePinnedMessageClick = useCallback((e: React.MouseEvent<HTMLDivElement>) => {
    const target = e.target as HTMLElement | null;
    // 消息内的链接/按钮等交互元素保持原有行为，不触发跳转
    if (target && target.closest('a, button, [role="button"], [data-no-jump]')) return;
    // 正在选择文本时不跳转，避免打断复制
    const selection = window.getSelection();
    if (selection && !selection.isCollapsed && selection.toString().trim().length > 0) return;
    jumpToMessageStaticPosition(e.currentTarget);
  }, [jumpToMessageStaticPosition]);

  // 置顶消息内点「展开」：capture 阶段先跳回原位，再让按钮自身的展开逻辑（冒泡阶段）执行
  const handlePinnedMessageClickCapture = useCallback((e: React.MouseEvent<HTMLDivElement>) => {
    const target = e.target as HTMLElement | null;
    if (!target || !target.closest('[data-expand-toggle]')) return;
    jumpToMessageStaticPosition(e.currentTarget);
  }, [jumpToMessageStaticPosition]);

  // 对话加载遮罩的本地淡出状态。
  // conversationLoaded 会一次性把 messages 设为新内容并关闭 isLoadingConversation，
  // 如果直接卸载 Loading 组件，长对话首次渲染/自动滚动造成的布局抖动会暴露出来。
  // 这里在 loading 结束后继续保留遮罩，轮询 scrollHeight 直到异步内容
  // （EditFile diff meta、Shiki 高亮、图片等）基本稳定后再淡出。
  const [loadingVisible, setLoadingVisible] = useState(!!isLoadingConversation);
  const [loadingFading, setLoadingFading] = useState(false);
  const loadingSettleRafRef = useRef<number | null>(null);
  const loadingFadeTimerRef = useRef<number | null>(null);

  // 会话加载后可能仍有实时流/运行中工具（例如切换到一个正在 AI 回复的对话）。
  // 这类对话内容本来就会持续增长，不能一直等 scrollHeight 完全稳定，
  // 否则遮罩会挡住新内容太久；实时场景使用更短的等待上限。
  const hasLiveActivity = showThinkingAnimation
    || messages.some(m => m.isStreaming)
    || messages.some(m => m.role === 'toolcall' && m.status === 'running');

  useEffect(() => {
    const cancelLoadingTimers = () => {
      if (loadingSettleRafRef.current !== null) {
        cancelAnimationFrame(loadingSettleRafRef.current);
        loadingSettleRafRef.current = null;
      }
      if (loadingFadeTimerRef.current !== null) {
        window.clearTimeout(loadingFadeTimerRef.current);
        loadingFadeTimerRef.current = null;
      }
    };

    if (isLoadingConversation) {
      setLoadingVisible(true);
      setLoadingFading(false);
      cancelLoadingTimers();
      return;
    }

    if (!loadingVisible) return;

    const startFade = () => {
      cancelLoadingTimers();
      setLoadingFading(true);
      loadingFadeTimerRef.current = window.setTimeout(() => {
        loadingFadeTimerRef.current = null;
        setLoadingVisible(false);
        setLoadingFading(false);
      }, 220);
    };

    const container = containerRef.current;
    // 空会话没有异步内容会撑高，短暂保持后直接淡出。
    // 非空会话即使当前还没有滚动溢出，也可能因为 EditFile diff meta、图片等
    // 异步渲染而变高，因此统一进入 scrollHeight 稳定轮询。
    if (!container || messages.length === 0) {
      loadingFadeTimerRef.current = window.setTimeout(startFade, 80);
      return cancelLoadingTimers;
    }

    // 内容可滚动：轮询 scrollHeight，等待异步渲染（EditFile diff meta、
    // Shiki 高亮、图片等）把高度稳定下来再淡出，避免“滚动条先撑满再慢慢加载”的跳动。
    // 实时会话（流式/运行中工具）不能等太久，给一个较短上限。
    // MIN_HOLD_MS 只作为「遮罩最短可见时间」的下限：数据已就绪时不应让用户干等，
    // 真正的防跳动靠下面的 SETTLE_MS 稳定轮询，故这里取 100ms。
    const MIN_HOLD_MS = 100;
    const SETTLE_MS = hasLiveActivity ? 150 : 200;
    const MAX_WAIT_MS = hasLiveActivity ? 1500 : 4000;
    const startedAt = performance.now();
    let prevScrollHeight = container.scrollHeight;
    let lastChange = startedAt;
    let stopped = false;

    const check = () => {
      loadingSettleRafRef.current = null;
      if (stopped) return;
      const c = containerRef.current;
      if (!c) {
        startFade();
        return;
      }
      const now = performance.now();
      const sh = c.scrollHeight;
      if (sh !== prevScrollHeight) {
        profileLog(`[LoadingOverlay] settle scrollHeight ${prevScrollHeight}->${sh}`);
        prevScrollHeight = sh;
        lastChange = now;
      }
      const stableMs = now - lastChange;
      const elapsedMs = now - startedAt;
      if ((elapsedMs >= MIN_HOLD_MS && stableMs >= SETTLE_MS) || elapsedMs >= MAX_WAIT_MS) {
        startFade();
        return;
      }
      loadingSettleRafRef.current = requestAnimationFrame(check);
    };
    loadingSettleRafRef.current = requestAnimationFrame(check);

    return () => {
      stopped = true;
      cancelLoadingTimers();
    };
  }, [isLoadingConversation, loadingVisible, containerRef, hasLiveActivity, messages.length]);

  const showLoadingOverlay = isLoadingConversation || loadingVisible;

  // Derive streaming state: true if any message is currently streaming.
  const isStreaming = useMemo(
    () => messages.some(m => m.isStreaming),
    [messages],
  );

  // Derive running tools state: true if any tool call is still running (e.g. Bash).
  // Used alongside isStreaming to keep rAF polling active during tool execution,
  // so tool output updates (like Bash results) trigger auto-scroll immediately.
  const hasRunningTools = useMemo(
    () => messages.some(m => m.role === 'toolcall' && m.status === 'running'),
    [messages],
  );

  // 跳到底部按钮的显隐（docs/hosts/webview-ui.md 第 11 节）：唯一显示入口是 useAutoScroll 的
  // 手势达标回调——消息区内一次向下滚动手势累计位移超过可视高度 1/3 且用户已滚离
  // （键盘 / 滚动条拖动 / 触摸产生的滚动没有滚轮输入，不触发）；回底（distance ≤ 2）、
  // 滚动条拖动按下、点击按钮任一即隐藏。流式内容增长没有滚轮输入，天然不显示；
  // 达标回调随每次 scroll 触发，React 同值 setState 自动去重；会话切换的强制回底落入回底分支。
  const [jumpVisible, setJumpVisible] = useState(false);
  const handleAtBottomChange = useCallback((atBottom: boolean) => {
    if (atBottom) setJumpVisible(false);
  }, []);
  const handleWheelGestureThreshold = useCallback(() => {
    setJumpVisible(true);
  }, []);
  const handleUserScrollUp = useCallback(() => {
    setJumpVisible(false);
  }, []);
  const { userScrolledAwayRef, scrollToBottom } = useAutoScroll(containerRef, isStreaming, hasRunningTools, forceScrollKey, userScrolledAwayRefProp, handleAtBottomChange, handleWheelGestureThreshold, handleUserScrollUp);

  // 滚动条拖动按下即隐藏（docs/hosts/webview-ui.md 第 11 节）：Chromium 把原生滚动条上的
  // 指针事件派发给滚动容器本身且 offsetX 落在滚动条槽（offsetX >= clientWidth），子元素上的
  // 按下（文本选择等）与消息区背景点击不命中，不会误伤；pointerdown/mousedown 双监听兜
  // Chromium 版本差异。拖动产生的 scroll 没有 wheel 输入，不会重新触发显示，拖动结束也不恢复。
  useEffect(() => {
    const container = containerRef.current;
    if (!container) return;
    const hideOnScrollbarPress = (event: Event) => {
      if (event.target !== container) return;
      if ((event as MouseEvent).offsetX < container.clientWidth) return;
      setJumpVisible(false);
    };
    container.addEventListener('pointerdown', hideOnScrollbarPress);
    container.addEventListener('mousedown', hideOnScrollbarPress);
    return () => {
      container.removeEventListener('pointerdown', hideOnScrollbarPress);
      container.removeEventListener('mousedown', hideOnScrollbarPress);
    };
  }, [containerRef]);

  // 用户展开 thinking / Edit diff / Write 预览 / 用户长消息时，
  // 先暂停自动滚动，避免 ResizeObserver 在展开后立刻把视口拉回底部，
  // 导致被展开内容的顶部“向上顶出”视口。
  // 如果展开后仍处于底部（内容很小、还没有可滚动区域），再恢复自动滚动。
  // 收起这些内容时等待布局稳定后再恢复自动滚动：如果收起后已经回到底部则恢复，
  // 否则继续保持“用户已滚走”状态，避免收起瞬间强制跳回底部。
  // 工具组件内部即将渲染大块 preview（Edit diff 等）前调用：
  // 如果用户本来就在底部附近，先预滚到底部，再让内部 setState 触发渲染。
  const handleBeforePreviewRender = useCallback(() => {
    const container = containerRef.current;
    if (!container) return;
    // 用户已滚离底部时，工具 preview 渲染前也不能预滚，避免与用户上滚冲突。
    if (userScrolledAwayRef.current) return;
    const distanceFromBottom = container.scrollHeight - container.scrollTop - container.clientHeight;
    if (distanceFromBottom <= 50) {
      container.scrollTop = container.scrollHeight;
    }
  }, [containerRef, userScrolledAwayRef]);

  const handleContentToggle = useCallback((isOpen: boolean) => {
    const container = containerRef.current;
    const distanceFromBottom = container
      ? container.scrollHeight - container.scrollTop - container.clientHeight
      : Infinity;

    // 展开时：先无条件暂停自动滚动，避免 ResizeObserver 在布局变化后
    // 立刻把视口拉回底部，导致 thinking / diff / 长消息的顶部被向上顶出视口。
    if (isOpen) {
      userScrolledAwayRef.current = true;
      // 如果展开后仍然在底部（例如内容很小、还没有产生可滚动区域），
      // 则恢复自动滚动，避免后续消息无法继续跟随。只认「真的贴底」——用户上滚 1px
      // 后展开内容时 2px 判定带同样成立，复位会让展开后的内容把视口拉回底部
      // （specs/defects/tiny-up-scroll-yanked-back-to-bottom.md）。
      requestAnimationFrame(() => {
        const c = containerRef.current;
        if (!c) return;
        const d = c.scrollHeight - c.scrollTop - c.clientHeight;
        if (d <= SCROLL_JITTER_PX) {
          userScrolledAwayRef.current = false;
        }
      });
      return;
    }

    // 收起时：若当前不在底部则保持暂停；若本身就在底部则继续自动滚动。
    if (distanceFromBottom > SCROLL_JITTER_PX) {
      userScrolledAwayRef.current = true;
    } else {
      userScrolledAwayRef.current = false;
    }
    // 收起后布局可能让底部重新进入视口（内容变矮），此时应恢复自动滚动；
    requestAnimationFrame(() => {
      const c = containerRef.current;
      if (!c) return;
      const d = c.scrollHeight - c.scrollTop - c.clientHeight;
      if (d <= SCROLL_JITTER_PX) {
        userScrolledAwayRef.current = false;
      }
    });
  }, [containerRef, userScrolledAwayRef]);

  // 用户消息展开/收起：沿用「展开先暂停自动滚动」，并重新评估置顶状态
  // （展开后的超长消息会超过视口，需要取消吸附，避免整屏挡住后续回复）
  const handleUserMessageExpandToggle = useCallback((isOpen: boolean) => {
    handleContentToggle(isOpen);
    schedulePinnedMeasure();
  }, [handleContentToggle, schedulePinnedMeasure]);

  /**
   * 上一次提交判定过的末位「真实用户消息」（对象实例）。
   *
   * 「新的真实用户消息到达」以消息身份为键，不看末位角色是否发生 user 转变：末位可能
   * 本来就是 `role=user` 的系统自动消息（后台 Bash 完成通知 / 子代理 From / 压缩摘要）
   * 或上一条真实用户气泡，此时角色判据恒为「没有变化」，用户上翻后发的消息就永远不复位
   * 滚离、也不回底（specs/defects/user-message-arrival-skips-scroll-to-bottom.md）。
   */
  const lastPinnableUserMsgRef = useRef<Message | undefined>(undefined);
  const prevMsgCountRef = useRef(0);
  const prevForceScrollKeyRef = useRef<number | undefined>(undefined);
  /**
   * 上一次 layoutEffect 执行时容器的 scrollHeight。
   * fallback 分支只在容器确实变高时才跟随滚动：像 thinking 动画显隐这类
   * 纯 prop 变化不会改变内容高度，不应该触发多余的 scrollToBottom
   * （否则会把已经停在底部的内容再"拉"一次，表现为页面又滚了一下）。
   */
  const lastScrollHeightRef = useRef(0);
  /**
   * 末位消息对象本身也是滚动依赖：once 通知被新节点覆盖时，`stripOnce` 删一条、
   * 追加一条，`messages.length` 不变——只看长度会漏掉这次结构变化，新节点比
   * 被删的 once 通知更高时视口停在中间（`docs/hosts/webview-ui.md` 第 11 节）。
   */
  const lastMessage = messages[messages.length - 1];

  /**
   * useLayoutEffect: handles the "structural" scroll triggers that ResizeObserver
   * doesn't cover — new messages appearing, force-scroll events, initial load.
   * Content-size changes (streaming updates) are handled by ResizeObserver.
   */
  useLayoutEffect(() => {
    const container = containerRef.current;
    if (!container) {
      profileLog(`[AutoScroll] layoutEffect SKIP container=null len=${messages.length}`);
      return;
    }

    const prevCount = prevMsgCountRef.current;
    const lastMsg = lastMessage;
    profileLog(`[AutoScroll] layoutEffect len=${messages.length} prevCount=${prevCount} lastRole=${lastMsg?.role} showThinking=${showThinkingAnimation} animationMode=${animationMode} streamingVer=${streamingVersion} forceKey=${forceScrollKey} prevForceKey=${prevForceScrollKeyRef.current} hasRunningTools=${hasRunningTools} userScrolledAway=${userScrolledAwayRef.current}`);
    if (prevCount === 0 && messages.length > 0) {
      profileLog(`[AutoScroll] FIRST_MESSAGE role=${lastMsg?.role} container=${container.scrollHeight}/${container.clientHeight} scrollTop=${container.scrollTop}`);
    }

    // 空会话（新对话/清空消息）时重置滚动跟踪状态：
    // - prevMsgCountRef 重置为 0，确保第一条消息被判定为新消息；
    // - userScrolledAwayRef 重置为 false，避免上一次会话"用户滚走"的状态
    //   残留，导致新会话首批消息完全无法自动滚动。
    if (messages.length === 0) {
      prevMsgCountRef.current = 0;
      lastPinnableUserMsgRef.current = undefined;
      userScrolledAwayRef.current = false;
      if (!showThinkingAnimation) {
        profileLog('[AutoScroll] layoutEffect empty return (no thinking animation)');
        return;
      }
    }

    // Detect new message appended (length increased)
    const hasNewMessage = messages.length > prevMsgCountRef.current;
    prevMsgCountRef.current = messages.length;

    // Detect new user message by identity, not by role transition.
    // 只有「真正的用户消息」才允许重置滚离状态并强制滚底（用户滚动优先级最高）：
    // 后台 Bash 通知（origin=bash）、子代理 From 消息（origin=agent）、压缩摘要
    // 虽然都是 role=user，但属于系统自动消息——用户正在上方翻阅历史时它们到达，
    // 不能把视口拉回底部。判定与滚动置顶共用 isPinnableUserMessage。
    //
    // 判据用「末位是新的真实用户消息」（对象实例与上次判定过的不同）：只看末位角色
    // 是否发生 user 转变会漏掉「末位本来就是 role=user」的四种时间线——末位是上述
    // 系统自动消息，或末位是上一条真实用户气泡（快速连发）；此时角色恒为 user，
    // 用户上翻后发的消息不会复位滚离、也不回底
    // （specs/defects/user-message-arrival-skips-scroll-to-bottom.md）。
    const isNewUserMessage = isPinnableUserMessage(lastMsg) && lastMsg !== lastPinnableUserMsgRef.current;
    if (isPinnableUserMessage(lastMsg)) {
      lastPinnableUserMsgRef.current = lastMsg;
    }

    // forceScrollKey changed → always scroll (external trigger, e.g. "expand compact")
    const forceScrollChanged = forceScrollKey !== undefined && forceScrollKey !== prevForceScrollKeyRef.current;
    prevForceScrollKeyRef.current = forceScrollKey;

    // New user message or external force-scroll → reset scroll-away and scroll
    if (isNewUserMessage || forceScrollChanged) {
      profileLog(`[AutoScroll] layoutEffect branch=user/force hasNew=${hasNewMessage} isNewUser=${isNewUserMessage} forceChanged=${forceScrollChanged}`);
      userScrolledAwayRef.current = false;
      lastScrollHeightRef.current = container.scrollHeight;
      scrollToBottom(true);
      return;
    }

    // User has scrolled away → don't auto-scroll
    if (userScrolledAwayRef.current) {
      profileLog('[AutoScroll] layoutEffect SKIP userScrolledAway=true');
      return;
    }

    // New non-user message appended (tool call, assistant block) → scroll
    if (hasNewMessage) {
      profileLog(`[AutoScroll] layoutEffect branch=new-message lastRole=${lastMsg?.role}`);
      lastScrollHeightRef.current = container.scrollHeight;
      scrollToBottom(true);
      return;
    }

    // Streaming content update, user at bottom → ResizeObserver handles multi-frame
    // updates, but do one synchronous scroll for the first frame.
    //
    // 只在容器确实变高时才滚动：本 effect 也会因为 hasRunningTools 等
    // "非内容" 依赖变化而重跑，此时 scrollHeight 不变，多余的 scrollToBottom
    // 会把已经停在底部的内容再拉一次（在尚未贴底时就会表现为页面又滚了一下）。
    const scrollHeight = container.scrollHeight;
    if (scrollHeight === lastScrollHeightRef.current) {
      profileLog(`[AutoScroll] layoutEffect branch=fallback-scroll SKIP scrollHeight unchanged (${scrollHeight}) lastRole=${lastMsg?.role}`);
      return;
    }
    lastScrollHeightRef.current = scrollHeight;
    profileLog(`[AutoScroll] layoutEffect branch=fallback-scroll hasNew=${hasNewMessage} lastRole=${lastMsg?.role} scrollHeight=${scrollHeight}`);
    scrollToBottom();
  }, [messages.length, lastMessage, forceScrollKey, streamingVersion, hasRunningTools, scrollToBottom, userScrolledAwayRef]);

  // Persistent segments cache
  const segmentsCacheRef = useRef<Array<{ userMsg?: Message; nonUserMsgs: Message[] }>>([]);

  // Cache message grouping results
  const messageGroups = useMemo(() => {
    const _t0 = performance.now();
    if (messages.length === 0) {
      segmentsCacheRef.current = [];
      return { beforeFirstUser: [], segments: [] };
    }

    const firstUserIndex = messages.findIndex((m) => m.role === 'user');
    const beforeFirstUser = messages.slice(0, firstUserIndex >= 0 ? firstUserIndex : 0);
    const fromFirstUser = firstUserIndex >= 0 ? messages.slice(firstUserIndex) : [];

    const newSegments: Array<{ userMsg?: Message; nonUserMsgs: Message[] }> = [];
    for (let i = 0; i < fromFirstUser.length; i++) {
      const message = fromFirstUser[i];
      if (message.role === 'user') {
        newSegments.push({ userMsg: message, nonUserMsgs: [] });
      } else if (newSegments.length > 0) {
        newSegments[newSegments.length - 1].nonUserMsgs.push(message);
      }
    }

    // 过滤 1：如果 segment 中没有 assistant 消息（只有 thinking + toolcall），
    // 则过滤掉 content 为空白的 thinking 消息，避免纯 tool_use 场景出现空白 thinking 节点。
    // 注意：只有 thinking 内容为空时才过滤 —— 有内容的 thinking 即使没有 assistant
    // 文本消息（thinking 后直接接 tool use）也必须正常显示。
    for (const seg of newSegments) {
      const hasAssistant = seg.nonUserMsgs.some(m => m.role === 'assistant');
      const hasToolcall = seg.nonUserMsgs.some(m => m.role === 'toolcall');
      if (!hasAssistant && hasToolcall) {
        seg.nonUserMsgs = seg.nonUserMsgs.filter(m =>
          !(m.role === 'thinking' && (!m.content || !m.content.trim()))
        );
      }
    }
    // 过滤 2：如果 segment 中有 toolcall，过滤掉 content 为空白的 assistant 消息
    for (const seg of newSegments) {
      const hasToolcall = seg.nonUserMsgs.some(m => m.role === 'toolcall');
      if (hasToolcall) {
        seg.nonUserMsgs = seg.nonUserMsgs.filter(m => !(m.role === 'assistant' && (!m.content || !m.content.trim())));
      }
    }

    // Reuse cached segments（缓存合并逻辑抽到模块级 mergeCachedSegments，保持调用时机不变）
    const merged = mergeCachedSegments(newSegments, segmentsCacheRef.current);

    segmentsCacheRef.current = merged;
    const _t1 = performance.now();
    if (_t1 - _t0 > 5) {
      profileLog(`[Profile] messageGroups分组 | 耗时=${(_t1 - _t0).toFixed(2)}ms | 消息数=${messages.length} | segments=${merged.length}`);
    }
    return { beforeFirstUser, segments: merged };
  }, [messages, streamingVersion]);

  const { beforeFirstUser, segments } = messageGroups;
  const hasBeforeFirstUser = beforeFirstUser.length > 0;
  const isEmpty = messages.length === 0;

  // 把 segments 归并成置顶分组：From/To/压缩摘要等非用户消息不另起一组，
  // 保证上一条真正用户消息的 sticky 容器能跨过它们继续吸附。
  const pinGroups = useMemo(() => {
    const groups: PinGroup[] = [];
    for (let i = 0; i < segments.length; i++) {
      const isHead = isPinnableUserMessage(segments[i].userMsg);
      if (isHead || groups.length === 0) {
        groups.push({
          userMsg: isHead ? segments[i].userMsg : undefined,
          segmentIndices: [],
          headIndex: isHead ? i : -1,
        });
      }
      groups[groups.length - 1].segmentIndices.push(i);
    }
    return groups;
  }, [segments]);

  // 分段变化（新消息/流式更新/切换会话）后重建置顶候选列表并重算置顶状态。
  // ref 回调在 commit 阶段已写入最新 DOM，layout effect 在绘制前执行，不会闪错状态。
  useLayoutEffect(() => {
    const entries: Array<{ msg: Message; el: HTMLDivElement }> = [];
    const elByMsg = new Map<Message, HTMLDivElement>();
    for (let i = 0; i < pinGroups.length; i++) {
      const userMsg = pinGroups[i].userMsg;
      if (!isPinnableUserMessage(userMsg)) continue;
      const el = pinElsRef.current[i];
      if (!el) continue;
      entries.push({ msg: userMsg, el });
      elByMsg.set(userMsg, el);
    }
    pinEntriesRef.current = entries;
    pinElByMsgRef.current = elByMsg;
    // 组数收缩时清掉尾部残留引用，避免继续持有已卸载的 DOM
    pinElsRef.current.length = pinGroups.length;

    // 「超高」消息由 sticky 切回普通流后，补偿滚动让它保持原来的视觉位置。
    // 若样式尚未切换（还在 sticky），保留 pending 等下一次 commit 再补偿。
    const unstick = pendingUnstickRef.current;
    if (unstick && unstick.style.position !== 'sticky') {
      pendingUnstickRef.current = null;
      const container = containerRef.current;
      if (container && unstick.isConnected) {
        const offset = unstick.getBoundingClientRect().top - container.getBoundingClientRect().top;
        if (offset < 0) container.scrollTop += offset;
      }
    }

    measurePinnedMessage();
    // oversizedPinnedMessages 只作为「超高集合变化后重跑本 effect」的触发源
  }, [pinGroups, measurePinnedMessage, containerRef, oversizedPinnedMessages]);

  // 已禁用 content-visibility 离屏布局优化：它在滚动/渲染过程中会导致布局跳动，
  // 对长对话的稳定性影响大于性能收益。

  // 单次 commit 耗时监测：大消息量时输出超过阈值的渲染耗时（仅调试模式）。
  // 组件 body 末尾打点 → passive effect 里差值 ≈ render + commit 耗时，
  // 用于定位新增工具消息 / 流式更新时的长任务。
  const commitStartRef = useRef(performance.now());
  commitStartRef.current = performance.now();
  useEffect(() => {
    if (messages.length <= 50) return;
    const commitMs = performance.now() - commitStartRef.current;
    if (commitMs > 50) {
      profileLog(`[Profile] MessagesView commit | 耗时=${commitMs.toFixed(1)}ms | 消息数=${messages.length} | segments=${segments.length}`);
    }
  });

  // 渲染完成后帧率监测：定位大量 DOM 节点导致的浏览器布局阻塞问题
  useEffect(() => {
    if (messages.length <= 50) return;
    let frameCount = 0;
    let lastLog = performance.now();
    let rafId: number;
    const measure = () => {
      frameCount++;
      const now = performance.now();
      const elapsed = now - lastLog;
      if (elapsed >= 3000) {
        const fps = ((frameCount / elapsed) * 1000).toFixed(1);
        profileLog(`[Profile] 渲染后帧率监测 | ${frameCount}帧/${(elapsed / 1000).toFixed(1)}s = ${fps}fps | 已渲染=${messages.length}条`);
        frameCount = 0;
        lastLog = now;
        if (parseFloat(fps) > 30) return; // 恢复正常，停止监测
      }
      rafId = requestAnimationFrame(measure);
    };
    rafId = requestAnimationFrame(measure);
    return () => cancelAnimationFrame(rafId);
  }, [messages.length]);

  return (
    <div className="relative flex-1 min-h-0 flex flex-col overflow-hidden">
      {/* 跳到底部（docs/hosts/webview-ui.md 第 11 节）：一次向下滚动手势累计位移超过可视高度
          1/3 且不在底部时从右下角淡入，向上滚动（任意幅度）立即淡出，点击回底并恢复自动跟随；
          滚动条拖动按下即隐藏。常驻挂载 + opacity/pointer-events 过渡实现淡入淡出（条件渲染
          做不了淡出），隐藏态不进 a11y 树、不可聚焦、不拦截下层点击；data-hidden 供 e2e 做确定性
          显隐断言（opacity:0 在 Playwright 中仍算 visible）。z 序 30：所有真实用户消息常驻
          user-msg-pin 的 zIndex 10 且消息容器后于本按钮绘制，同 z 序会被落进按钮区域的消息
          盖住（高于吸附容器 10、低于加载遮罩 40）。纯定位操作，无未读信息。 */}
      {!isEmpty && (
        <button
          type="button"
          data-jump-to-bottom="true"
          data-hidden={!jumpVisible ? '' : undefined}
          onClick={() => {
            // 恢复自动跟随（清滚离抑制）+ 强制回底；显隐由本回调直接收起
            userScrolledAwayRef.current = false;
            scrollToBottom(true);
            setJumpVisible(false);
          }}
          className="absolute bottom-3 right-3 z-30 w-7 h-7 rounded-full flex items-center justify-center hover:brightness-110"
          style={{
            backgroundColor: colors.bgSecondary,
            border: `1px solid ${colors.border}`,
            color: colors.textSystem,
            boxShadow: '0 2px 8px rgba(0, 0, 0, 0.25)',
            opacity: jumpVisible ? 1 : 0,
            pointerEvents: jumpVisible ? 'auto' : 'none',
            transition: 'opacity 150ms ease, filter 150ms ease',
          }}
          aria-hidden={!jumpVisible}
          tabIndex={jumpVisible ? 0 : -1}
          title={t('messages.jumpToBottom')}
          aria-label={t('messages.jumpToBottom')}
        >
          <Icon name="chevron-down" size={14} />
        </button>
      )}
      {/* 滚动容器始终使用 overflow-y-scroll，不随 loading 遮罩切换 overflow。
          这样 scrollbar-gutter: stable 在整个加载过程中始终按同一滚动盒计算，
          遮罩淡出时不会因为 overflow: hidden -> scroll 的切换产生宽度/高度重排。 */}
      <div
        ref={containerRef}
        className={`flex-1 min-h-0 px-4 py-4 overflow-y-scroll ${isEmpty ? 'messages-container-empty' : 'messages-container'}${showLoadingOverlay ? ' loading-scrollbar-hidden' : ''}`}
        style={isEmpty ? undefined : { display: 'flex', flexDirection: 'column' }}
      >
      {isEmpty ? (
        /* 装饰图与入口挂在**视口**尺寸的固定层上（docs/hosts/webview-ui.md 第 11 节
           「新对话空态布局」）：主输入框长高只会压缩消息区，把这一层留在消息区里的话
           居中的装饰图会跟着被顶上去。入口仍按 `.empty-state-entry` 绝对定位在装饰图
           下方，不占用居中布局的高度——入口出现 / 消失时装饰图位置同样不动。 */
        <div className="empty-state-layer">
          <div className="empty-state-stack">
            {showThinkingAnimation ? (
              // thinking 用帧动画顶掉这行轮换文案（判定见 thinkingFramesParams.ts 的
              // thinkingUsesFrames）；compacting 维持文案。主题只决定用哪一张 sprite。
              // 横条在流内居中，`.empty-state-entry` 照它的下沿定位——与撤掉文案前同一套关系。
              thinkingUsesFrames(animationMode, thinkingAnimation) ? (
                <ThinkingFrames placement="centered" hidden={false} isDark={isDark} />
              ) : (
                <div
                  className="thinking-animation-wrapper"
                  style={{ color: colors.textSystem, fontSize: uiFontSizePx(13) }}
                >
                  <ThinkingAnimation isVisible={showThinkingAnimation} isDark={isDark} mode={animationMode} />
                </div>
              )
            ) : (
              <DecorativeLogo src={getPlaceholderLogoUri()} variant="empty" opacity={0.8} />
            )}
            {/* Overlay 对话入口（specs/051 FR-002）：只在**新对话、还没发过消息**时出现，
                位置固定在 logo 正下方。渲染判据是 `isolatedWorkView || deployable`——当下
                可用、或可经部署变得可用；两者都不成立时整块不渲染（不给「勾了却静默无效」
                的形态）。入口本身不带任何前置提示：需要部署时由宿主在发第一条消息时弹确认
                （FR-003），知情同意在那一刻给出。 */}
            {showWorkViewOption ? (
              /* 外层只管定位与居中（不接鼠标），命中区仍是 label 自身 */
              <div className="empty-state-entry">
                <label
                  className="flex items-center gap-2 cursor-pointer select-none"
                  style={{ color: colors.textSystem, fontSize: uiFontSizePx(12) }}
                >
                  <input
                    type="checkbox"
                    data-work-view-option
                    checked={workViewSelected === true}
                    onChange={(event) => onWorkViewChange?.(event.target.checked)}
                  />
                  {t('app.workViewOption')}
                </label>
              </div>
            ) : null}
          </div>
        </div>
      ) : (
        <>
          {/* beforeFirstUser always at top */}
          {hasBeforeFirstUser && (
            <div key="before-first-user">
              {beforeFirstUser.map((message, index) => (
                <div key={`before-${index}`} className="mb-4">
                  <MessageItem message={message} colors={colors} isDark={isDark} onThinkingToggle={handleContentToggle} onExpandToggle={handleContentToggle} onBeforePreviewRender={handleBeforePreviewRender} />
                </div>
              ))}
            </div>
          )}

          {/* Expand compact button */}
          {canExpandCompact && onExpandCompact && (
            <div key="expand-compact" className="mb-4 flex justify-center">
              <button
                onClick={() => {
                  handleContentToggle(true);
                  onExpandCompact?.();
                }}
                className="flex items-center gap-2 px-5 py-2 rounded-lg ui-fs-13 font-medium transition-all duration-200 hover:scale-105 active:scale-95"
                style={{
                  backgroundColor: colors.harness + '18',
                  border: `1px dashed ${colors.harness}`,
                  color: colors.harness,
                  cursor: 'pointer',
                }}
              >
                <svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round">
                  <path d="M7 1L1 8L7 15" />
                  <path d="M15 1L9 8L15 15" />
                </svg>
                <span>{t('messagesView.expandCompactHistory')}</span>
              </button>
            </div>
          )}

          {/* 置顶分组：每条真正的用户消息一组，组内可包含 From/To 等非用户消息段。
              这样上一条用户消息的 sticky 容器能跨过 From 继续吸附，不会被顶掉。 */}
          {pinGroups.map((group, groupIndex) => {
            const groupUserMsg = group.userMsg;
            // 仅真正的用户消息参与滚动置顶；From/To/压缩摘要等保持原有渲染。
            // 高于视口的消息（展开超长内容）不吸附，保持普通流。
            const pinnable = isPinnableUserMessage(groupUserMsg);
            const stickyEnabled = pinnable && !oversizedPinnedMessages.has(groupUserMsg!);
            const isPinned = stickyEnabled && pinnedMessage === groupUserMsg;

            return (
              // 组间距放在组自身的 margin 上：组内最后一个 segment 不留 margin，
              // 这样 sticky 容器的底边就是内容底边，上一条置顶消息能被干净地顶出视口，
              // 不会在容器顶部内边距里留下一条残影。
              <div key={`pin-group-${groupIndex}`} className="mb-4">
                {groupUserMsg && (
                  <div
                    className={pinnable ? 'user-msg-pin' : undefined}
                    ref={pinnable ? (el: HTMLDivElement | null) => { pinElsRef.current[groupIndex] = el; } : undefined}
                    style={stickyEnabled || isPinned ? {
                      ...(stickyEnabled ? {
                        // sticky 只负责吸附，不改变消息在文档流中的位置与尺寸。
                        // top 用负的容器上内边距抵消（见 MESSAGES_CONTAINER_PADDING_TOP）。
                        position: 'sticky',
                        top: -MESSAGES_CONTAINER_PADDING_TOP,
                        zIndex: 10,
                      } : null),
                      ...(isPinned ? {
                        // 置顶：背景扩展到滚动容器整宽，去掉左/右/上边框
                        backgroundColor: isDark ? '#242442' : '#eff0fe',
                        marginLeft: -16,
                        marginRight: -16,
                        paddingLeft: 16,
                        paddingRight: 16,
                        borderBottom: `1px solid ${colors.border}`,
                        // 补掉 border 的 1px，避免下方内容发生位移
                        marginBottom: -1,
                        cursor: 'pointer',
                      } : null),
                    } : undefined}
                    onClick={isPinned ? handlePinnedMessageClick : undefined}
                    onClickCapture={isPinned ? handlePinnedMessageClickCapture : undefined}
                    title={isPinned ? t('messagesView.clickToJumpToMessage') : undefined}
                    data-pinned={isPinned ? 'true' : undefined}
                  >
                    <MessageItem
                      message={groupUserMsg}
                      colors={colors}
                      isDark={isDark}
                      pinned={isPinned}
                      // 仅真正的用户消息需要展开后重算吸附；From/To 等保持原有行为
                      onExpandToggle={pinnable ? handleUserMessageExpandToggle : undefined}
                      // From/To 等 agent 消息虽然不参与置顶，但仍要能点链接跳转
                      onNavigate={onNavigate}
                    />
                  </div>
                )}

                {group.segmentIndices.map((globalIndex, segmentInGroupIndex) => {
                  const segment = segments[globalIndex];
                  const isLastSegment = globalIndex === segments.length - 1;
                  const isLastInGroup = segmentInGroupIndex === group.segmentIndices.length - 1;
                  // 组首的用户消息已渲染在组容器上，这里只渲染它后面的时间线
                  const segmentUserMsg = globalIndex === group.headIndex ? undefined : segment.userMsg;
                  return (
                    <div key={`segment-${globalIndex}`} className={isLastInGroup ? undefined : 'mb-4'}>
                      {segmentUserMsg && (
                        <div>
                          {/* From/To 等 agent 消息不参与置顶分组，走这里渲染：
                              必须带上 onNavigate，否则点击子代理链接会变成空操作 */}
                          <MessageItem message={segmentUserMsg} colors={colors} isDark={isDark} onNavigate={onNavigate} />
                        </div>
                      )}
                      {(segment.nonUserMsgs.length > 0 || isLastSegment) && (
                        <SegmentTimeline
                          segmentIndex={globalIndex}
                          isLastSegment={isLastSegment}
                          nonUserMsgs={segment.nonUserMsgs}
                          showThinkingAnimation={showThinkingAnimation}
                          animationMode={animationMode}
                          colors={colors}
                          isDark={isDark}
                          onNavigate={onNavigate}
                          onRetryQuery={onRetryQuery}
                          onThinkingToggle={handleContentToggle}
                          onExpandToggle={handleContentToggle}
                          onBeforePreviewRender={handleBeforePreviewRender}
                          onRewindRequest={onRewindRequest}
                          sessionIdle={sessionIdle}
                          lastNodeId={lastTimelineNodeId}
                        />
                      )}
                    </div>
                  );
                })}
              </div>
            );
          })}
        </>
      )}
      </div>
      {showLoadingOverlay && (
        <div
          className={`conversation-loading-overlay${loadingFading ? ' conversation-loading-overlay-fading' : ''}`}
          aria-hidden={loadingFading || undefined}
        >
          <ConversationLoading colors={colors} isDark={isDark} />
        </div>
      )}
    </div>
  );
});

MessagesView.displayName = 'MessagesView';

export default MessagesView;
