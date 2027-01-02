/**
 * 单条消息的渲染组件：工具卡片、用户消息（含置顶 / 折叠）、思考、系统消息、
 * 助手消息、代码块与 Mermaid 块，以及按 role 分派的 `MessageItem`。
 *
 * 全部是 memo 组件，比较器在 `./itemParts.ts`（`areEqual`）：消息对象在流式期间
 * 会被就地修改，浅比较会把更新吃掉，因此按字段比。
 */
import React, { memo, useCallback, useContext, useLayoutEffect, useMemo, useRef, useState } from 'react';
import ReactMarkdown from 'react-markdown';
import remarkGfm from 'remark-gfm';
import remarkMath from 'remark-math';
import rehypeRaw from 'rehype-raw';
import rehypeKatex from 'rehype-katex';
import { Icon } from '../Icon';
import InlineCode from '../components/InlineCode';
import { measureTruncation, releaseTruncation } from '../hooks/measureTruncation';
import { AnsiText, hasAnsi } from '../ansi';
import { PersistedOutputBox, isPersistedOutput } from '../tools/persistedOutput';
import type { Message, Colors } from '../types';
import { postMessage } from '../webviewEnv';
import { StreamStatsLabel } from '../StreamStatsLabel';
import { uiFontSizePx } from '../fontSize';
import { isAutoMessageOrigin as isAutoOrigin } from '../../shared/utils/messageOrigin';
import { firstLineSummary, parseBackgroundCompletion } from '../autoMessageCard';
import { isRestrictedBlockedBash } from '../restrictedBashCard';
import { t } from '../i18n';
import {
  ContentSearchQueryContext,
  highlightPlainText,
  rehypeSearchHighlight,
} from '../searchHighlight';
import { areEqual, escapeNumericTildeInMarkdown, resolveToolComponent } from './itemParts';
import {
  THINKING_CONTENT_MAX_HEIGHT,
  USER_MESSAGE_COLLAPSED_HEIGHT,
  USER_MESSAGE_FADE_HEIGHT,
} from './layout';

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

  // 被 `restricted` 闸门拦下的 Bash 调用不渲染卡片正文（命令 / 输出面板），只留时间线上
  // 的失败状态点（`docs/hosts/webview-ui.md` 第 11 节「被 restricted 闸门拦下的 Bash
  // 卡片」）：命令没执行，卡片里只有那段给模型看的失败文案。
  if (isRestrictedBlockedBash(toolName, status, message.content)) return null;

  // 卡片路由：内置 computer-use 服务器按 `mcp__computer-use__` 前缀命中专属卡片
  // （工具名是动态集合），其余工具查静态表，未命中走下方的通用兜底卡片
  // （docs/hosts/webview-ui.md 第 11 节 / specs/072 FR-013）。
  const ToolComponent = resolveToolComponent(toolName);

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
  // 内容搜索关键词（specs/070 FR-004）：命中红色高亮；空串不处理
  const searchQuery = useContext(ContentSearchQueryContext);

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
        linkSource: 'other',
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
  // 这里的 Markdown 路径只用于子代理自动消息（origin=agent）：自动通知不属于内容搜索
  // 范围（specs/070 FR-002），正文不做关键词高亮。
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
              {searchQuery ? highlightPlainText(message.content, searchQuery) : message.content}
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
  // 内容搜索关键词（specs/070 FR-004）：Markdown 正文命中片段包 <mark>；空串不处理
  const searchQuery = useContext(ContentSearchQueryContext);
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
      rehypePlugins={searchQuery ? [rehypeRaw, rehypeKatex, rehypeSearchHighlight(searchQuery)] : [rehypeRaw, rehypeKatex]}
      components={markdownComponents}
    >
      {escapeNumericTildeInMarkdown(message.content)}
    </ReactMarkdown>
  ), [message.content, markdownComponents, searchQuery]);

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
export const MessageItem = memo(function MessageItem({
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
