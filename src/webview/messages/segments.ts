/**
 * 消息分段（一条用户消息 + 其后的非用户消息）与置顶分组的类型与纯函数。
 *
 * 分段是消息列表渲染与缓存的最小单元：`mergeCachedSegments` 把上一轮的分段结果与
 * 新消息合并，避免每次流式追加都重算整棵分组。
 */
import type { Message } from '../types';
import { isAutoMessageOrigin as isAutoOrigin } from '../../shared/utils/messageOrigin';

/** 消息分组的最小单元：一条用户消息 + 其后的所有非用户消息 */
export interface MessageSegment {
  userMsg?: Message;
  nonUserMsgs: Message[];
}

/**
 * 置顶分组：从一条真正的用户消息开始，直到下一条真正的用户消息为止。
 * From/To/压缩摘要等 role=user 但非用户的消息不另起一组——它们所在的 segment 仍按
 * 原样渲染，只是被并入上一组，这样上一条用户消息的 sticky 容器可以跨过它们继续吸附，
 * 不会被顶掉（From 在置顶语义上等同非用户消息）。
 */
export interface PinGroup {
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
export function isPinnableUserMessage(message: Message | undefined): message is Message {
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
export function mergeCachedSegments(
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
