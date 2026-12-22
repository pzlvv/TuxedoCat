/**
 * 搜索关键词的匹配区间与高亮分段（specs/070 FR-001 / FR-004）。
 *
 * 口径：调用方传入已 trim 的关键词；大小写不敏感、按字面子串、非重叠出现
 * （与 `new RegExp(escape(query), 'gi')` 的匹配语义一致）。唯一实现：
 * 侧栏标题 / 片段高亮与 webview 正文高亮都走这里，避免两端匹配口径漂移。
 */

export interface SearchMatchRange {
  /** 命中起点（UTF-16 下标） */
  start: number;
  /** 命中终点（不含） */
  end: number;
}

export interface SearchHighlightSegment {
  text: string;
  /** true = 命中关键词的片段 */
  match: boolean;
}

/** 把关键词转成可放进 RegExp 的字面量（元字符全部转义） */
export function escapeSearchRegExp(query: string): string {
  return query.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}

/** 找出 text 中全部非重叠命中区间；query 为空返回空数组 */
export function searchMatchRanges(text: string, query: string): SearchMatchRange[] {
  if (!query) return [];
  const re = new RegExp(escapeSearchRegExp(query), 'gi');
  const ranges: SearchMatchRange[] = [];
  let match = re.exec(text);
  while (match !== null) {
    if (match[0].length === 0) {
      re.lastIndex += 1;
      match = re.exec(text);
      continue;
    }
    ranges.push({ start: match.index, end: match.index + match[0].length });
    match = re.exec(text);
  }
  return ranges;
}

/** 把文本切成「普通片段 / 命中片段」交替数组（供 React 节点与 rehype 插件共用） */
export function splitSearchHighlightSegments(text: string, query: string): SearchHighlightSegment[] {
  const ranges = searchMatchRanges(text, query);
  if (ranges.length === 0) return text ? [{ text, match: false }] : [];
  const segments: SearchHighlightSegment[] = [];
  let cursor = 0;
  for (const range of ranges) {
    if (range.start > cursor) {
      segments.push({ text: text.slice(cursor, range.start), match: false });
    }
    segments.push({ text: text.slice(range.start, range.end), match: true });
    cursor = range.end;
  }
  if (cursor < text.length) {
    segments.push({ text: text.slice(cursor), match: false });
  }
  return segments;
}
