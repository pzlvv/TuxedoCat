/**
 * 单测：webview 内容搜索高亮插件与历史消息 uuid 载体（specs/070 FR-004）。
 *
 * 覆盖：rehype 文本节点替换（只包关键词、跳过 script/style、空词 no-op）、
 * `toUiMessage` 透传 messageUuid、`restoreMessagesFromConversation` 给历史消息补
 * `messageUuid`（定位节点的 data-node-id 依赖）。
 *
 * 运行方式：npm run test:unit -- search-highlight
 */

import { createChecker, runTests } from './helpers/harness';
import { rehypeSearchHighlight } from '../webview/searchHighlight';
import { restoreMessagesFromConversation, toUiMessage } from '../webview/hooks/handlers/shared';

interface HastNode {
  type?: string;
  tagName?: string;
  value?: string;
  properties?: Record<string, unknown>;
  children?: HastNode[];
}

function run(): void {
  const { check, finish } = createChecker();

  // ---------- rehype 插件：只把命中文本包成 mark ----------
  {
    const tree: HastNode = {
      type: 'root',
      children: [
        {
          type: 'element',
          tagName: 'p',
          children: [{ type: 'text', value: '先说 缓存，然后 abc 再缓存' }],
        },
        {
          type: 'element',
          tagName: 'code',
          children: [{ type: 'text', value: '缓存' }],
        },
        {
          type: 'element',
          tagName: 'script',
          children: [{ type: 'text', value: '缓存' }],
        },
        {
          type: 'element',
          tagName: 'span',
          children: [{ type: 'text', value: '无关文本' }],
        },
      ],
    };
    rehypeSearchHighlight('缓存')()(tree);
    const paragraph = tree.children?.[0];
    const marks = (paragraph?.children ?? []).filter((node) => node.tagName === 'mark');
    check('段内两处「缓存」各包一个 mark', marks.length === 2);
    check(
      'mark 带 search-keyword-hl 类且保留原文',
      marks.every(
        (node) =>
          Array.isArray(node.properties?.className)
          && (node.properties?.className as string[]).includes('search-keyword-hl')
          && node.children?.[0]?.value === '缓存',
      ),
    );
    check('普通文本节点原样保留', (paragraph?.children ?? []).some((node) => node.type === 'text' && node.value === '先说 '));
    const code = tree.children?.[1];
    const codeMark = (code?.children ?? []).find((node) => node.tagName === 'mark');
    check('code 内关键词同样高亮（正文 text 块）', codeMark?.children?.[0]?.value === '缓存');
    const script = tree.children?.[2];
    check('script 内容不被替换', (script?.children ?? []).every((node) => node.tagName !== 'mark'));
    const unrelated = tree.children?.[3];
    check('无命中的文本不插入 mark', (unrelated?.children ?? []).every((node) => node.tagName !== 'mark'));
  }

  {
    const tree: HastNode = {
      type: 'root',
      children: [{ type: 'element', tagName: 'p', children: [{ type: 'text', value: '缓存' }] }],
    };
    rehypeSearchHighlight('')()(tree);
    check('空关键词不产生 mark', (tree.children?.[0]?.children ?? []).every((node) => node.tagName !== 'mark'));
  }

  // ---------- 消息身份载体：toUiMessage 透传 messageUuid ----------
  {
    const message = toUiMessage({
      role: 'assistant',
      content: '正文 缓存',
      messageUuid: 'uuid-a1',
    });
    check('toUiMessage 保留 messageUuid', message.messageUuid === 'uuid-a1');
  }

  // ---------- 历史恢复：每段展示消息带 JSONL 行 uuid ----------
  {
    const restored = restoreMessagesFromConversation({
      type: 'conversationLoaded',
      sessionId: 's1',
      conversation: {
        messages: [
          {
            type: 'user',
            uuid: 'u1',
            timestamp: 1,
            message: { role: 'user', content: '历史 缓存' },
          },
          {
            type: 'assistant',
            uuid: 'a1',
            timestamp: 2,
            message: {
              role: 'assistant',
              content: [
                { type: 'thinking', thinking: '思考 缓存' },
                { type: 'text', text: '正文 缓存' },
                { type: 'tool_use', id: 't1', name: 'Bash', input: { command: 'ls' } },
              ],
            },
          },
        ],
        metadata: {},
      },
      pendingToolUseIds: [],
    } as never);
    const user = restored.find((message) => message.role === 'user');
    const thinking = restored.find((message) => message.role === 'thinking');
    const assistant = restored.find((message) => message.role === 'assistant');
    const toolcall = restored.find((message) => message.role === 'toolcall');
    check('用户消息带 messageUuid', user?.messageUuid === 'u1');
    check('thinking 段带同一行 messageUuid', thinking?.messageUuid === 'a1');
    check('assistant 正文段带同一行 messageUuid', assistant?.messageUuid === 'a1');
    check('工具卡片带同一行 messageUuid', toolcall?.messageUuid === 'a1' && toolcall?.toolCallId === 't1');
  }

  finish();
}

runTests('search-highlight', run);
