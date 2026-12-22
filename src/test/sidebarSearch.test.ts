/**
 * 单测：侧栏搜索的纯渲染函数（specs/070 FR-001 / FR-003）。
 *
 * 覆盖：匹配区间（大小写 / 字面 / 非重叠）、标题与片段的红色高亮与 HTML 转义、
 * 内容结果分组的 5 项上限说明 / 出现次数徽标 / active 态、两类空态文案。
 *
 * 运行方式：npm run test:unit -- sidebar-search
 */

import { createChecker, runTests } from './helpers/harness';
import {
  searchMatchRanges,
  splitSearchHighlightSegments,
} from '../shared/utils/searchMatch';
import {
  buildContentGroupHtml,
  contentSearchEmptyHtml,
  contentSearchFailedHtml,
  highlightHtml,
  snippetHtml,
  titleSearchEmptyHtml,
} from '../../electron/sidebar/searchView';

function run(): void {
  const { check, finish } = createChecker();

  // ---------- 匹配区间：大小写不敏感、字面、非重叠 ----------
  {
    const ranges = searchMatchRanges('缓存abc缓存ABC', 'abc');
    check('命中大小写不敏感的两处「abc」', ranges.length === 2);
    check(
      '区间下标正确',
      ranges[0]?.start === 2 && ranges[0]?.end === 5 && ranges[1]?.start === 7 && ranges[1]?.end === 10,
    );
    check('正则元字符按字面匹配', searchMatchRanges('a.b axb a.b', 'a.b').length === 2);
    check('空关键词不命中', searchMatchRanges('缓存', '').length === 0);
    const segments = splitSearchHighlightSegments('Abc abc', 'ABC');
    check(
      '分段保留原文大小写并标出两处命中',
      segments.length === 3
        && segments[0]?.text === 'Abc' && segments[0]?.match === true
        && segments[1]?.text === ' ' && segments[1]?.match === false
        && segments[2]?.text === 'abc' && segments[2]?.match === true,
    );
  }

  // ---------- 标题 / 片段高亮：转义 + mark ----------
  {
    const html = highlightHtml('<缓存> & 缓存', '缓存');
    check('原文 HTML 被转义', html.includes('&lt;') && html.includes('&amp;') && !html.includes('<缓存>'));
    const marks = html.match(/<mark class="search-hl">缓存<\/mark>/g) ?? [];
    check('两处关键词都包成红色 mark', marks.length === 2);
    check('空查询词等同纯转义', highlightHtml('<b>x</b>', '') === '&lt;b&gt;x&lt;/b&gt;');
  }

  {
    const long = `${'前'.repeat(20)}  缓存\n内容 ${'后'.repeat(40)}`;
    const snippet = snippetHtml(long, '缓存');
    check('片段折叠空白并带前后省略号', snippet.startsWith('…') && snippet.endsWith('…') && !snippet.includes('\n'));
    check('片段内关键词高亮', snippet.includes('<mark class="search-hl">缓存</mark>'));
    const short = snippetHtml('只有 缓存 一句话', '缓存');
    check('短文本不补省略号', !short.startsWith('…') && !short.endsWith('…'));
  }

  // ---------- 内容结果分组：溢出说明 / 出现次数 / active / 转义 ----------
  {
    const hits = [0, 1, 2, 3, 4].map((index) => ({
      messageId: `m${index}`,
      role: (index % 2 === 0 ? 'user' : 'assistant') as 'user' | 'assistant',
      text: index === 0 ? '第一条 缓存 缓存' : `第 ${index} 条 缓存`,
      occurrences: index === 0 ? 2 : 1,
    }));
    const html = buildContentGroupHtml(
      { sessionId: 's1', title: '标题 <缓存>', updatedAt: 10, createdAt: 1 },
      { ok: true, totalHits: 10, hits },
      '缓存',
      's1',
    );
    check('当前对话分组头高亮 active', html.includes('class="group-head active"'));
    check('只渲染 Core 返回的 5 项命中', (html.match(/class="hit"/g) ?? []).length === 5);
    check('重复出现次数徽标', html.includes('2 处'));
    check('溢出说明文案', html.includes('仅显示前 5 项 · 共 10 项匹配'));
    check('分组头标题转义并高亮', html.includes('&lt;<mark class="search-hl">缓存</mark>&gt;'));
    check('分组头显示总项数', html.includes('<span class="group-count">10 项</span>'));

    const exact = buildContentGroupHtml(
      { sessionId: 's2', title: '无关键词标题', updatedAt: 9, createdAt: 1 },
      { ok: true, totalHits: 1, hits: [hits[0]!] },
      '缓存',
      null,
    );
    check('未超上限不显示溢出说明', !exact.includes('group-more'));
    check('非 active 对话分组头不带 active', exact.includes('class="group-head"'));
  }

  // ---------- 空态文案 ----------
  {
    check(
      '标题无匹配空态含提示',
      titleSearchEmptyHtml().includes('没有匹配的对话标题')
        && titleSearchEmptyHtml().includes('按 Enter 搜索消息内容'),
    );
    check(
      '内容 0 命中空态含排除说明',
      contentSearchEmptyHtml().includes('没有匹配的消息内容')
        && contentSearchEmptyHtml().includes('已排除思考过程、工具调用与已压缩内容'),
    );
    check(
      '有读取失败时 0 命中空态补充失败说明',
      contentSearchEmptyHtml(2).includes('2 个对话读取失败，结果可能不完整'),
    );
    check(
      '整体失败空态带原因且转义',
      contentSearchFailedHtml('core <down>').includes('搜索消息内容失败')
        && contentSearchFailedHtml('core <down>').includes('core &lt;down&gt;'),
    );
  }

  finish();
}

runTests('sidebar-search', run);
