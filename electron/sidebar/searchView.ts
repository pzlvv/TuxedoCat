/**
 * 侧栏搜索的纯渲染函数（specs/070 FR-001 / FR-003）。
 *
 * 把「匹配区间 / 片段截取 / 红色高亮 / 内容结果分组」从 DOM 事件与 IPC 里拆出来，
 * 便于单测锁定：高亮必须转义原文（标题与消息文本都来自用户 / 模型内容），且只把
 * 命中关键词包成 `<mark class="search-hl">`。
 */

import type { ConversationSearchResult } from '../../src/shared/conversationSearch.js';
import {
  searchMatchRanges,
  splitSearchHighlightSegments,
} from '../../src/shared/utils/searchMatch.js';
import { escapeHtml } from './escapeHtml.js';

/** 侧栏会话条目上搜索用得到的最小字段（ConversationMeta 的结构子集） */
export interface SidebarSearchConversation {
  sessionId: string;
  title: string;
  updatedAt: number;
  createdAt: number;
}

/** 转义文本并把关键词包成红色 `<mark>`（query 为空时等同 escapeHtml） */
export function highlightHtml(text: string, query: string): string {
  const segments = splitSearchHighlightSegments(text, query);
  if (segments.length === 0) return '';
  return segments
    .map((segment) =>
      segment.match
        ? `<mark class="search-hl">${escapeHtml(segment.text)}</mark>`
        : escapeHtml(segment.text),
    )
    .join('');
}

/**
 * 截取关键词附近的一段上下文并高亮。
 *
 * 空白折叠为单空格后定位第一处命中，前后各取若干字符；被截断的一侧补 `…`。
 */
export function snippetHtml(
  text: string,
  query: string,
  before = 13,
  after = 30,
): string {
  const flat = text.replace(/\s+/g, ' ').trim();
  const ranges = searchMatchRanges(flat, query);
  if (ranges.length === 0) return escapeHtml(flat);
  const first = ranges[0];
  const start = Math.max(0, first.start - before);
  const end = Math.min(flat.length, first.end + after);
  const prefix = start > 0 ? '…' : '';
  const suffix = end < flat.length ? '…' : '';
  return `${prefix}${highlightHtml(flat.slice(start, end), query)}${suffix}`;
}

function roleLabel(role: 'user' | 'assistant'): string {
  return role === 'user' ? '你' : '助手';
}

/**
 * 构建一个对话的内容结果分组 HTML（specs/070 FR-003）。
 *
 * - 分组头：对话标题（命中词红色高亮）+ 本轮命中的总项数；
 * - 至多列出 Core 返回的前 N 项命中（当前 5 项），每项一个可点击 `.hit`；
 * - 命中总数大于已列项数时，底部显示「仅显示前 N 项 · 共 M 项匹配」。
 */
export function buildContentGroupHtml(
  conv: SidebarSearchConversation,
  result: Extract<ConversationSearchResult, { ok: true }>,
  query: string,
  activeSessionId: string | null,
): string {
  const title = conv.title && conv.title.trim() ? conv.title : '(未命名对话)';
  const hitsHtml = result.hits
    .map((hit) => {
      const occurrences = hit.occurrences > 1
        ? `<span class="hit-occ">${hit.occurrences} 处</span>`
        : '';
      return (
        `<button class="hit" type="button" ` +
          `data-session-id="${escapeHtml(conv.sessionId)}" ` +
          `data-message-id="${escapeHtml(hit.messageId)}" ` +
          `title="跳转到这条消息">` +
          `<span class="hit-role ${hit.role}">${roleLabel(hit.role)}</span>` +
          `<span class="hit-snippet">${snippetHtml(hit.text, query)}</span>` +
          `${occurrences}` +
        `</button>`
      );
    })
    .join('');

  const moreHtml = result.totalHits > result.hits.length
    ? `<div class="group-more">仅显示前 ${result.hits.length} 项 · 共 ${result.totalHits} 项匹配</div>`
    : '';

  const activeClass = conv.sessionId === activeSessionId ? ' active' : '';
  return (
    `<div class="group" data-session-id="${escapeHtml(conv.sessionId)}" data-updated-at="${conv.updatedAt ?? conv.createdAt}">` +
      `<button class="group-head${activeClass}" type="button" ` +
        `data-session-id="${escapeHtml(conv.sessionId)}" title="打开对话">` +
        `<span class="group-title">${highlightHtml(title, query)}</span>` +
        `<span class="group-count">${result.totalHits} 项</span>` +
      `</button>` +
      `<div class="group-hits">${hitsHtml}</div>` +
      `${moreHtml}` +
    `</div>`
  );
}

/** 标题过滤态：无匹配时的空态 HTML（specs/070 FR-001） */
export function titleSearchEmptyHtml(): string {
  return (
    `<div class="empty">` +
      `<div class="empty-title">没有匹配的对话标题</div>` +
      `<div class="empty-sub">按 Enter 搜索消息内容</div>` +
    `</div>`
  );
}

/** 内容搜索 0 命中时的空态 HTML（specs/070 FR-002）；有读取失败时补一行说明不冒充完整 0 命中 */
export function contentSearchEmptyHtml(failedCount = 0): string {
  const failedHtml = failedCount > 0
    ? `<div class="empty-sub">${failedCount} 个对话读取失败，结果可能不完整</div>`
    : '';
  return (
    `<div class="empty">` +
      `<div class="empty-title">没有匹配的消息内容</div>` +
      `<div class="empty-sub">已排除思考过程、工具调用与已压缩内容</div>` +
      `${failedHtml}` +
    `</div>`
  );
}

/** 内容搜索整体失败时的空态 HTML（specs/070 AC-9） */
export function contentSearchFailedHtml(reason: string): string {
  return (
    `<div class="empty">` +
      `<div class="empty-title">搜索消息内容失败</div>` +
      `<div class="empty-sub">${escapeHtml(reason)}</div>` +
    `</div>`
  );
}
