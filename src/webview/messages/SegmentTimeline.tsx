/**
 * 一个消息分段时间线：原生 ol/li 轻量结构，左侧时间轴圆点承载回退（rewind）命中区。
 *
 * memo 比较器是 `areSegmentTimelineEqual`（`./itemParts.ts`）：消息数组引用每次流式
 * 追加都会变，按内容比才能避免整段重渲染。
 */
import React, { memo, useCallback, useMemo, useRef } from 'react';
import { ThinkingAnimation } from '../ThinkingAnimation';
import { ThinkingFrames } from '../ThinkingFrames';
import { thinkingUsesFrames } from '../thinkingFramesParams';
import { useUiThinkingAnimation, type UiThinkingAnimation } from '../thinkingAnimationStyle';
import type { Message, Colors } from '../types';
import { isTimelineDotHit, rewindAvailability } from '../rewindTimeline';
import { isToolCardRunning } from '../toolCardStatus';
import { t } from '../i18n';
import { areSegmentTimelineEqual } from './itemParts';
import { MessageItem } from './MessageItems';

/**
 * Segment timeline component — 原生 ol/li 轻量时间线（不再依赖 antd Timeline）。
 * Uses memo with deep comparison to avoid re-render when messages array
 * reference changes but content is the same.
 */
export const SegmentTimeline = memo(function SegmentTimeline({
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
