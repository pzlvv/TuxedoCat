import type React from 'react';
import { useCallback, useEffect, useRef } from 'react';
import { profileLog } from '../debug';
import { SCROLL_JITTER_PX, WHEEL_GESTURE_GAP_MS } from '../messages/layout';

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
export function useAutoScroll(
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
