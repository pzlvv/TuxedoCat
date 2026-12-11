/**
 * 手动压缩收尾后 thinking 必须熄灭的回归（specs/defects/thinking-stays-lit-after-compact-when-idle.md）。
 *
 * 直接驱动真实 handler（handleStreamQueryBegin / handleStreamQueryEnd /
 * handleStreamCompressProgress），mock ctx / props 记录 setter 调用序列。
 * 覆盖两条让 `preCompressHasActiveQuery` 快照到陈旧 `true` 的链路：
 *   RT-1：断线丢 queryEnd 后恢复出的陈旧 hasActiveQuery（运行时快照 queryRunning=false 必须否决）；
 *   RT-2：queryEnd 落在 compactBegin 与 compactEnd 之间（压缩期间收到 queryEnd 即作废快照）。
 * RT-3 / RT-4 是对照：自动压缩保持点亮、真无活跃查询的手动压缩照常熄灭。
 *
 * 运行方式：npm run test:unit -- compactThinkingExtinguish
 */

import type { HandlerContext } from '../webview/hooks/handlers/handlerContext';
import {
  handleStreamCompressProgress,
  handleStreamQueryBegin,
  handleStreamQueryEnd,
} from '../webview/hooks/handlers/streamHandlers';
import type { UseMessageHandlerProps } from '../webview/hooks/useMessageHandler';
import { createSessionState, SessionStatesStore } from '../webview/sessionState';
import type { SessionRuntimeState } from '../webview/types';
import { createChecker, runTests } from './helpers/harness';

const SID = 's1';

/** core 运行时快照的测试替身：只有 queryRunning 参与判定，其余字段给类型完备的缺省值 */
function runtimeState(queryRunning: boolean): SessionRuntimeState {
  return {
    idle: !queryRunning,
    waiting: false,
    queryRunning,
    compacting: false,
    pendingCompact: false,
    backgroundRunning: false,
    backgroundTasks: [],
    subAgentRunning: false,
    subAgentDescription: null,
    subAgentStartedAt: null,
    remoteSubAgents: [],
    parentSessionId: null,
    creator: { kind: 'user' },
  } as SessionRuntimeState;
}

interface Recorded {
  show: boolean[];
  active: boolean[];
  mode: Array<'thinking' | 'compacting'>;
}

function makeCtx(runtime: SessionRuntimeState | undefined) {
  const rec: Recorded = { show: [], active: [], mode: [] };
  const sessionStates = new SessionStatesStore();
  const runtimeStates = new Map<string, SessionRuntimeState>();
  if (runtime) runtimeStates.set(SID, runtime);

  const props = {
    sessionStates,
    currentSessionIdRef: { current: SID },
    sessionRuntimeStatesRef: { current: runtimeStates },
    abortedSessionsRef: { current: new Set<string>() },
    queuedMessageRef: { current: new Map<string, unknown>() },
    workViewStorageRef: { current: 'workspace' },
    settingsDefaults: {},
    modelRef: undefined,
    setHasActiveQuery: (v: boolean) => { rec.active.push(v); },
    setShowThinkingAnimation: (v: boolean) => { rec.show.push(v); },
    setAnimationMode: (v: 'thinking' | 'compacting') => { rec.mode.push(v); },
    setMessages: () => undefined,
    setQueuedMessage: () => undefined,
    setHasCompactArchive: () => undefined,
    setCompactArchiveView: () => undefined,
    setCompactExpandDepth: () => undefined,
    setContextLength: () => undefined,
  } as unknown as UseMessageHandlerProps;

  const ctx = {
    props,
    propsRef: { current: props },
    contextLengthRef: { current: 0 },
    messagesRef: { current: [] },
    queryStartBySessionRef: { current: new Map<string, number>() },
    lastActivityBySessionRef: { current: new Map<string, number>() },
    sessionMessagesCacheRef: { current: new Map<string, unknown[]>() },
    scrollToBottomBeforeRender: () => undefined,
    restoreQueuedMessageToInput: () => undefined,
    sessionId: SID,
    fromCurrentSession: true,
    hostSessionId: SID,
  } as unknown as HandlerContext;

  return { ctx, rec, sessionStates };
}

const startMsg = { type: 'compressProgress', sessionId: SID, status: 'start' } as const;
const completeMsg = { type: 'compressProgress', sessionId: SID, status: 'complete', postCompactTokenCount: 100 } as const;

function last<T>(arr: T[]): T | undefined {
  return arr.length > 0 ? arr[arr.length - 1] : undefined;
}

runTests('compactThinkingExtinguish', () => {
  const { check, finish } = createChecker();

  // ── RT-1：陈旧 hasActiveQuery（断线丢 queryEnd 后恢复）+ 运行时事实 idle → 收尾必须熄灭 ──
  {
    const { ctx, rec, sessionStates } = makeCtx(runtimeState(false));
    // 模拟重开会话后恢复出的陈旧状态：core 已 idle，但 webview 本地事实仍认为查询在跑
    sessionStates.set(SID, createSessionState({ hasActiveQuery: true, showThinkingAnimation: true }));
    handleStreamCompressProgress(startMsg, ctx);
    handleStreamCompressProgress(completeMsg, ctx);
    const state = sessionStates.get(SID)!;
    check(
      'RT-1 运行时快照 queryRunning=false 时压缩收尾熄灭 thinking'
        + `（实际最后一次 setShowThinkingAnimation=${String(last(rec.show))}）`,
      last(rec.show) === false,
    );
    check(
      'RT-1 会话快照同步熄灭'
        + `（实际 showThinkingAnimation=${String(state.showThinkingAnimation)} / hasActiveQuery=${String(state.hasActiveQuery)}）`,
      state.showThinkingAnimation === false && state.hasActiveQuery === false,
    );
    check(
      `RT-1 全局 hasActiveQuery 恢复 false（实际：${String(last(rec.active))}）`,
      last(rec.active) === false,
    );
  }

  // ── RT-2：queryEnd 落在 compactBegin 与 compactEnd 之间（无运行时快照，隔离作废判据） ──
  {
    const { ctx, rec, sessionStates } = makeCtx(undefined);
    handleStreamQueryBegin({ type: 'queryBegin', sessionId: SID }, ctx);
    handleStreamCompressProgress(startMsg, ctx);
    handleStreamQueryEnd({ type: 'queryEnd', sessionId: SID }, ctx);
    handleStreamCompressProgress(completeMsg, ctx);
    const state = sessionStates.get(SID)!;
    check(
      'RT-2 压缩期间收到 queryEnd 后收尾熄灭 thinking'
        + `（实际最后一次 setShowThinkingAnimation=${String(last(rec.show))}）`,
      last(rec.show) === false,
    );
    check(
      'RT-2 会话快照同步熄灭'
        + `（实际 showThinkingAnimation=${String(state.showThinkingAnimation)} / hasActiveQuery=${String(state.hasActiveQuery)}）`,
      state.showThinkingAnimation === false && state.hasActiveQuery === false,
    );
  }

  // ── RT-3（对照）：查询进行中（queryRunning=true）→ 自动压缩收尾保持点亮 ──
  {
    const { ctx, rec } = makeCtx(runtimeState(true));
    handleStreamQueryBegin({ type: 'queryBegin', sessionId: SID }, ctx);
    handleStreamCompressProgress(startMsg, ctx);
    handleStreamCompressProgress(completeMsg, ctx);
    check(
      'RT-3 查询进行中的压缩收尾保持点亮'
        + `（实际最后一次 setShowThinkingAnimation=${String(last(rec.show))}）`,
      last(rec.show) === true,
    );
  }

  // ── RT-4（对照）：压缩前确实无活跃查询 → 收尾熄灭（现行行为不回退） ──
  {
    const { ctx, rec, sessionStates } = makeCtx(runtimeState(false));
    sessionStates.set(SID, createSessionState({ hasActiveQuery: false, showThinkingAnimation: false }));
    handleStreamCompressProgress(startMsg, ctx);
    handleStreamCompressProgress(completeMsg, ctx);
    check(
      'RT-4 无活跃查询的手动压缩收尾熄灭'
        + `（实际最后一次 setShowThinkingAnimation=${String(last(rec.show))}）`,
      last(rec.show) === false,
    );
  }

  finish();
});
