/**
 * 「短请求」专用 undici dispatcher：模型列表拉取、API 协议探测等。
 *
 * 探测类请求**保留正常的 keep-alive 连接复用**：
 * - 协议探测是短平快的 POST，一次「自动获取」可能打出上百个请求
 *   （37 模型 × 3 协议 = 111 个），逐个重新做 TCP/TLS 握手会让耗时翻倍
 *   （实测 15.3s → 7.2s）。
 * - 探测请求本身带 AbortController 超时，即使复用到失效连接也不会无限等待。
 */

import { Agent, type Dispatcher } from 'undici';

let probeDispatcher: Dispatcher | undefined;
export function getProbeDispatcher(): Dispatcher {
  if (!probeDispatcher) {
    probeDispatcher = new Agent({
      keepAliveTimeout: 60_000,
      keepAliveMaxTimeout: 120_000,
      // 并发探测（默认 10 模型 × 3 协议）时留足连接数
      connections: 32,
    });
  }
  return probeDispatcher;
}

