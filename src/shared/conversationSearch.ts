/**
 * 单会话正文内容搜索的共享类型（specs/070 FR-002 / FR-003）。
 *
 * Electron 侧栏按对话 `updatedAt` 倒序逐个会话发起搜索；Core 只读该会话已落盘的
 * `<sid>.jsonl`，返回前若干项命中与命中总项数。失败侧是业务失败（单对话读取失败），
 * 由宿主计入失败数量后继续扫描更旧的对话，不中断整个搜索。
 */

export interface ConversationSearchHit {
  /** 命中的消息 JSONL uuid（webview 用它作为消息 DOM 节点的 `data-node-id`） */
  messageId: string;
  role: 'user' | 'assistant';
  /** 命中的正文文本块全文（上下文片段截取与关键词高亮由 UI 完成） */
  text: string;
  /** 关键词在该正文块内出现的次数（≥1） */
  occurrences: number;
}

export type ConversationSearchResult =
  | {
      ok: true;
      /** 命中项总数（可能大于 `hits.length`：Core 只返回前若干项） */
      totalHits: number;
      /** 按消息顺序的前若干项命中（当前上限 5 项） */
      hits: ConversationSearchHit[];
    }
  | { ok: false; error: string };
