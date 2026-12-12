/**
 * 单测：Electron 原生侧栏的发布编排（`electron/sidebarPublish.ts`）。
 *
 * 锁住「不打开聊天视图」的宿主侧边界：发布只依赖会话后台装载 + Core 请求，
 * 参数校验、工作区不可用与 Core 抛错都必须收敛成可渲染的发布结果。
 *
 * 运行：`npm run test:unit -- sidebar-publish`
 */

import { createChecker, runTests } from './helpers/harness';
import { publishFromSidebar, type SidebarPublishDeps } from '../../electron/sidebarPublish';
import type { WorkViewPublishResult } from '../shared/workViewPublish';

function success(branch: string): WorkViewPublishResult {
  return {
    ok: true,
    reason: null,
    message: '',
    branch,
    commit: '3333333333333333333333333333333333333333',
  };
}

async function run(): Promise<void> {
  const { check, finish } = createChecker();

  const loaded: Array<{ sessionId: string; project: unknown }> = [];
  const published: Array<{ sessionId: string; branch: string }> = [];
  let loadable = true;
  let publishError: Error | null = null;
  const deps: SidebarPublishDeps = {
    ensureSessionLoaded: (sessionId, project) => {
      loaded.push({ sessionId, project });
      return loadable;
    },
    publish: async (sessionId, branch) => {
      published.push({ sessionId, branch });
      if (publishError) throw publishError;
      return success(branch);
    },
  };

  let result = await publishFromSidebar('', 'D:/work', 'feature/x', deps);
  check('空会话 id 直接失败', result.ok === false && result.reason === 'error');
  check('空会话 id 不触发装载', loaded.length === 0);

  result = await publishFromSidebar('s1', 'D:/work', '   ', deps);
  check(
    '空分支名直接失败',
    result.ok === false && result.reason === 'invalid-branch-name',
  );
  check('空分支名不触发装载', loaded.length === 0);

  loadable = false;
  result = await publishFromSidebar('s1', 'D:/work', 'feature/x', deps);
  check(
    '工作区不可用返回可读 error 而不是抛错',
    result.ok === false
      && result.reason === 'error'
      && result.message.includes('工作区未打开'),
  );
  check('工作区不可用不调用 Core 发布', published.length === 0);

  loadable = true;
  result = await publishFromSidebar('s1', 'D:/work', '  feature/x  ', deps);
  check(
    '可用时只装载会话并透传 trim 后的分支名',
    result.ok === true
      && loaded.at(-1)?.sessionId === 's1'
      && loaded.at(-1)?.project === 'D:/work'
      && published.at(-1)?.sessionId === 's1'
      && published.at(-1)?.branch === 'feature/x',
  );
  check('成功结果保持新分支与 tip', result.branch === 'feature/x' && result.commit !== null);

  publishError = new Error('core boom');
  result = await publishFromSidebar('s1', 'D:/work', 'feature/y', deps);
  check(
    'Core 抛错收敛成可渲染的 error 结果',
    result.ok === false
      && result.reason === 'error'
      && result.message.includes('core boom'),
  );

  finish();
}

runTests('sidebarPublish', run);
