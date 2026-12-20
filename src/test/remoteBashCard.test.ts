/**
 * RemoteBash 卡片展示事实（specs/068 FR-008）：标题、目标工作区行、转后台按钮显隐。
 *
 * 运行方式：npm run test:unit -- remoteBashCard
 */

import { bashCardPresentation } from '../webview/remoteBashCard';
import { createChecker, runTests } from './helpers/harness';

async function run(): Promise<void> {
  const { check, finish } = createChecker();

  const bashRunning = bashCardPresentation('Bash', { command: 'ls' }, 'running');
  check('Bash 卡片标题为 Bash', bashRunning.displayName === 'Bash');
  check('Bash 卡片不展示目标工作区', bashRunning.target === '');
  check('Bash 运行中展示转后台按钮', bashRunning.showBackgroundButton === true);

  const remoteRunning = bashCardPresentation(
    'RemoteBash',
    { command: 'ls', target: '192.168.1.10:/srv/app' },
    'running',
  );
  check('RemoteBash 卡片标题为 RemoteBash', remoteRunning.displayName === 'RemoteBash');
  check(
    'RemoteBash 卡片展示目标工作区身份',
    remoteRunning.target === '192.168.1.10:/srv/app',
  );
  check('RemoteBash 运行中展示转后台按钮（specs/069）', remoteRunning.showBackgroundButton === true);

  const remoteDone = bashCardPresentation(
    'RemoteBash',
    { command: 'ls', target: 'DEV-PC:D:/repo/b' },
    'success',
  );
  check('RemoteBash 完成后目标身份仍来自入参', remoteDone.target === 'DEV-PC:D:/repo/b');
  check('非运行态不展示转后台按钮', remoteDone.showBackgroundButton === false);

  finish();
}

runTests('remoteBashCard', run);
