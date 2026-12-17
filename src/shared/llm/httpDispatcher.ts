/**
 * 「短请求」专用 undici dispatcher：模型列表拉取等。
 *
 * 这类请求**保留正常的 keep-alive 连接复用**：
 * - 自动获取模型一次可能请求多个候选端点（`/v1/models` 与 `/models`），
 *   逐个重新做 TCP/TLS 握手会让耗时翻倍。
 * - 请求本身有短超时，即使复用到失效连接也不会无限等待。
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

