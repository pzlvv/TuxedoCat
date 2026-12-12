/**
 * 单测：Electron 对话列表的 webview 载荷映射。
 *
 * 锁住 `storage` 随 `conversationsData` 下发（specs/045 FR-001）：单视图 / 浮窗的
 * Overlay 图标和发布入口都读这个字段；映射时漏掉它不会有类型错误，只会让界面静默
 * 少一个标记。
 *
 * 运行：`npm run test:unit -- electron-conversation-list`
 */

import { createChecker, runTests } from './helpers/harness';
import { webviewConversations } from '../../electron/ElectronConversationManager';
import type { ConversationMetadata } from '../shared/history/Conversation';

function meta(
  sessionId: string,
  storage?: 'workspace' | 'isolated',
): ConversationMetadata {
  return {
    sessionId,
    project: 'D:/work',
    title: sessionId,
    createdAt: 1,
    updatedAt: 2,
    messageCount: 3,
    creator: { kind: 'user' },
    ...(storage ? { storage } : {}),
  };
}

runTests('electronConversationList', () => {
  const { check, finish } = createChecker();
  const list = webviewConversations([
    meta('overlay', 'isolated'),
    meta('workspace', 'workspace'),
    meta('legacy'),
  ]);

  check(
    'isolated 归属随列表下发',
    list[0]?.storage === 'isolated',
  );
  check(
    'workspace 归属随列表下发',
    list[1]?.storage === 'workspace',
  );
  check(
    '缺失 storage 保持 undefined（存量按 workspace 口径）',
    list[2]?.storage === undefined,
  );
  check(
    '其余列表字段保持原值',
    list[0]?.sessionId === 'overlay'
      && list[0]?.title === 'overlay'
      && list[0]?.messageCount === 3
      && list[0]?.updatedAt === 2,
  );

  finish();
});
