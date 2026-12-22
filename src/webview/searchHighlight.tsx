/**
 * 内容搜索关键词的 webview 高亮实现（specs/070 FR-004）。
 *
 * 匹配口径来自 `src/shared/utils/searchMatch.ts`（大小写不敏感、字面、非重叠）。
 * 两条渲染路径各一份消费：
 * - Markdown：`rehypeSearchHighlight(query)` 作为 rehype 插件把 hast 文本节点包成
 *   `<mark class="search-keyword-hl">`；
 * - 纯文本（真实用户消息）：`highlightPlainText(text, query)` 返回 React 节点。
 *
 * 排除块（thinking / 工具卡片 / 压缩摘要）不消费 `ContentSearchQueryContext`，
 * 因此其中的同一关键词不会被高亮。
 */
import React from 'react';
import { splitSearchHighlightSegments } from '../shared/utils/searchMatch.js';

/** 当前内容搜索关键词（空串 = 未处于内容搜索，无高亮）；App 在消息区外层提供 */
export const ContentSearchQueryContext = React.createContext('');

/** 纯文本关键词高亮：把命中片段包成 `<mark class="search-keyword-hl">` */
export function highlightPlainText(text: string, query: string): React.ReactNode {
  if (!query) return text;
  const segments = splitSearchHighlightSegments(text, query);
  if (segments.length === 0) return text;
  return segments.map((segment, index) =>
    segment.match ? (
      <mark key={index} className="search-keyword-hl">{segment.text}</mark>
    ) : (
      <React.Fragment key={index}>{segment.text}</React.Fragment>
    ),
  );
}

interface HastNode {
  type?: string;
  tagName?: string;
  value?: string;
  properties?: Record<string, unknown>;
  children?: HastNode[];
  [key: string]: unknown;
}

function highlightHastText(parent: HastNode, query: string): void {
  if (!Array.isArray(parent.children)) return;
  const next: HastNode[] = [];
  for (const child of parent.children) {
    if (child.type === 'text' && typeof child.value === 'string') {
      const segments = splitSearchHighlightSegments(child.value, query);
      for (const segment of segments) {
        if (segment.match) {
          next.push({
            type: 'element',
            tagName: 'mark',
            properties: { className: ['search-keyword-hl'] },
            children: [{ type: 'text', value: segment.text }],
          });
        } else {
          next.push({ type: 'text', value: segment.text });
        }
      }
      continue;
    }
    if (child.type === 'element' && child.tagName !== 'script' && child.tagName !== 'style') {
      highlightHastText(child, query);
    }
    next.push(child);
  }
  parent.children = next;
}

/**
 * rehype 插件工厂：返回 unified 可消费的插件（调用后返回遍历 hast 的 transformer）。
 * query 为空时 transformer 为 no-op。
 */
export function rehypeSearchHighlight(query: string): () => (tree: unknown) => void {
  return () => (tree: unknown): void => {
    if (!query || !tree || typeof tree !== 'object') return;
    highlightHastText(tree as HastNode, query);
  };
}
