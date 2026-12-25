/**
 * Write 卡片的展示字段补齐（`specs/defects/compact-drops-write-card-content.md`）。
 *
 * `contentPreview` / `totalLines` / `isTruncated` 是 core 在权限阶段展开的 `displayArgs`
 * 字段，只随实时的 `toolPermissionRequested` 到达 webview、不落盘。压缩（`messagesReplaced`）、
 * 归档展开（`expandCompactDone`）与对话级回退走的是 core 重放的显示消息，webview 经
 * `toUiMessage` 铺进消息区——这条路径不补字段时，Write 卡片既没有内容预览也没有行数。
 *
 * 覆盖三条：
 * - RT-1 重放形态（只有 `file_path` / `content`）经 `toUiMessage` 后补齐三个字段；
 * - RT-2 已带字段的实时卡片不被覆盖（`isTruncated: true` 保持 true）；
 * - RT-3 `conversationLoaded` 那条恢复路径的历史补齐不丢。
 *
 * 运行方式：npm run test:unit -- write-card-display-args
 */

import { createChecker, runTests } from './helpers/harness';
import { restoreMessagesFromConversation, toUiMessage } from '../webview/hooks/handlers/shared';

/** 写入内容（故意带换行结尾：与 core 的 `content.split('\n').count()` 同口径） */
const WRITTEN = 'alpha\nbeta\n';

async function run(): Promise<void> {
  const { check, finish } = createChecker();

  // ---------------- RT-1：重放形态的 Write 卡片补齐展示字段 ----------------

  // core 的 `build_replay_message_data` 产出的形状：toolArgs 只有 tool_use.input 的克隆
  // （`file_path` / `content`），没有 displayArgs 的派生字段。
  const replayed = toUiMessage({
    role: 'toolcall',
    content: '',
    toolName: 'Write',
    toolCallId: 't1',
    status: 'success',
    toolArgs: { file_path: '/tmp/a.txt', content: WRITTEN },
  } as never);
  const replayedArgs = (replayed.toolArgs ?? {}) as Record<string, unknown>;
  check(
    'RT-1 toUiMessage 给重放形态的 Write 卡片补齐内容预览与行数（contentPreview）',
    replayedArgs.contentPreview === WRITTEN,
  );
  check(
    'RT-1 补出行数（totalLines = 按 \\n 切分的行数）',
    replayedArgs.totalLines === WRITTEN.split('\n').length,
  );
  check('RT-1 补出 isTruncated: false', replayedArgs.isTruncated === false);

  // ---------------- RT-2：已带展示字段的 Write 卡片不被改写 ----------------

  const live = toUiMessage({
    role: 'toolcall',
    content: '',
    toolName: 'Write',
    toolCallId: 't2',
    status: 'success',
    toolArgs: {
      file_path: '/tmp/a.txt',
      content: WRITTEN,
      contentPreview: 'live-preview',
      totalLines: 7,
      isTruncated: true,
    },
  } as never);
  const liveArgs = (live.toolArgs ?? {}) as Record<string, unknown>;
  check('RT-2 contentPreview 原样保留', liveArgs.contentPreview === 'live-preview');
  check('RT-2 totalLines 原样保留', liveArgs.totalLines === 7);
  check('RT-2 isTruncated: true 不被改成 false', liveArgs.isTruncated === true);

  // ---------------- RT-3：conversationLoaded 路径的历史补齐不丢 ----------------

  const restored = restoreMessagesFromConversation({
    type: 'conversationLoaded',
    sessionId: 's1',
    conversation: {
      messages: [
        {
          type: 'assistant',
          uuid: 'a1',
          timestamp: 1,
          message: {
            role: 'assistant',
            content: [
              {
                type: 'tool_use',
                id: 't3',
                name: 'Write',
                input: { file_path: '/tmp/b.txt', content: WRITTEN },
              },
            ],
          },
        },
        {
          type: 'user',
          uuid: 'u1',
          timestamp: 2,
          message: {
            role: 'user',
            content: [{ type: 'tool_result', tool_use_id: 't3', content: 'ok', exit_code: 0 }],
          },
        },
      ],
      metadata: {},
    },
    pendingToolUseIds: [],
  } as never);
  const restoredCard = restored.find((m) => m.role === 'toolcall' && m.toolCallId === 't3');
  const restoredArgs = (restoredCard?.toolArgs ?? {}) as Record<string, unknown>;
  check('RT-3 conversationLoaded 仍补齐 contentPreview', restoredArgs.contentPreview === WRITTEN);
  check(
    'RT-3 conversationLoaded 仍补齐 totalLines',
    restoredArgs.totalLines === WRITTEN.split('\n').length,
  );
  check('RT-3 conversationLoaded 仍补齐 isTruncated: false', restoredArgs.isTruncated === false);

  finish();
}

runTests('writeCardDisplayArgs', run);
