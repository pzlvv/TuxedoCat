import React, { memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { Icon } from './Icon';
import { ThinkingAnimation } from './ThinkingAnimation';
import { ThinkingFrames } from './ThinkingFrames';
import { thinkingUsesFrames } from './thinkingFramesParams';
import { useUiThinkingAnimation } from './thinkingAnimationStyle';
import { ConversationLoading } from './ConversationLoading';
import type { Message, Colors } from './types';
import { getPlaceholderLogoUri } from './placeholderLogo';
import { DecorativeLogo } from './DecorativeLogo';
import { profileLog } from './debug';
import { t } from './i18n';
import { uiFontSizePx } from './fontSize';
import { useAutoScroll } from './hooks/useAutoScroll';
import { MESSAGES_CONTAINER_PADDING_TOP, SCROLL_JITTER_PX } from './messages/layout';
import {
  isPinnableUserMessage,
  mergeCachedSegments,
  type PinGroup,
} from './messages/segments';
import { MessageItem } from './messages/MessageItems';
import { SegmentTimeline } from './messages/SegmentTimeline';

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
  /** 内容搜索命中定位请求（specs/070 FR-004）：messageUuid 为消息 JSONL 行 uuid；messageText 供实时消息兜底匹配 */
  locateRequest?: { messageUuid: string; messageText: string | null; requestId: number } | null;
  /** 定位落定回调（找到 / 未找到；未找到时由 App 提示目标消息已不存在） */
  onLocateSettled?: (found: boolean) => void;
}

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
  locateRequest,
  onLocateSettled,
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

  // ── 内容搜索命中定位（specs/070 FR-004）──────────────────────────────
  // 目标消息按 JSONL uuid 定位（时间线 li 与用户消息容器都挂 data-node-id）。
  // 同一行的 assistant 消息会拆成 thinking / 正文多个节点：优先带高亮关键词的节点。
  const handledLocateRef = useRef<number | null>(null);
  useEffect(() => {
    if (!locateRequest || isLoadingConversation) return;
    if (handledLocateRef.current === locateRequest.requestId) return;
    const container = containerRef.current;
    if (!container) return;
    const raf = requestAnimationFrame(() => {
      handledLocateRef.current = locateRequest.requestId;
      const nodes = Array.from(
        container.querySelectorAll<HTMLElement>(`[data-node-id="${CSS.escape(locateRequest.messageUuid)}"]`),
      );
      let target = nodes.find((node) => node.querySelector('mark.search-keyword-hl')) ?? nodes[0];
      if (!target && locateRequest.messageText) {
        // 实时流式产生的 assistant 消息落盘前没有 JSONL uuid（data-node-id 为空）：
        // 只在「无身份的实时节点」里按命中正文块全文精确匹配时间线节点，优先带高亮
        // 的正文节点。用相等而非包含，避免把回复里引用了用户原话的另一条消息误当目标。
        const normalize = (text: string): string => text.replace(/\s+/g, ' ').trim();
        const normalizeLoose = (text: string): string =>
          text.replace(/[\s*_`#>()[\]~-]+/g, '');
        const needle = normalize(locateRequest.messageText);
        const looseNeedle = normalizeLoose(locateRequest.messageText);
        const candidates = Array.from(
          container.querySelectorAll<HTMLElement>('.msg-timeline-item'),
        )
          .filter((node) => !node.dataset.nodeId)
          .filter((node) => {
            const text = normalize(node.textContent ?? '');
            return text === needle
              || (looseNeedle.length > 0 && normalizeLoose(node.textContent ?? '') === looseNeedle);
          });
        target = candidates.find((node) => node.querySelector('mark.search-keyword-hl')) ?? candidates[0];
      }
      if (!target) {
        onLocateSettled?.(false);
        return;
      }
      container.querySelectorAll('.search-locate-flash').forEach((el) => {
        el.classList.remove('search-locate-flash');
      });
      // 强制重排让同一目标的重复定位也能重新播放闪烁动画
      void target.offsetWidth;
      target.classList.add('search-locate-flash');
      target.scrollIntoView({ behavior: 'smooth', block: 'center' });
      onLocateSettled?.(true);
    });
    return () => cancelAnimationFrame(raf);
  }, [locateRequest, isLoadingConversation, messages, containerRef, onLocateSettled]);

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
                    data-node-id={groupUserMsg.messageUuid ?? ''}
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
                        <div data-node-id={segmentUserMsg.messageUuid ?? ''}>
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
