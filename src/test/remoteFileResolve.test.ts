/**
 * openFile 路径 → 远程工作区引用的解析纯函数。
 *
 * 判定口径（`specs/defects/remote-open-file-outside-workspace.md`、
 * `specs/defects/multi-ssh-read-link-resolves-wrong-workspace-host.md`）：
 * 1. 来源视图所属工作区在远程 → 机器归属就是该工作区的 endpoint；同机已打开工作区的
 *    `/` 前缀命中只用来挑工作区根（活动项优先），不改变机器；
 * 2. 来源视图所属工作区在本地 → 本地语义（返回 null），不被别的机器工作区劫持；
 * 3. 无来源视图（`undefined`）→ 打开集合的 `/` 前缀匹配（活动项优先）；
 * 4. 非 POSIX 绝对路径一律返回 null。
 *
 * 运行方式：npm run test:unit -- remote-file-resolve
 */

import { createChecker, runTests } from './helpers/harness';
import { localWorkspaceRef, remoteWorkspaceRef, type WorkspaceRef } from '../host/workspaceRef';
import { posixRelWithinRoot, resolveRemoteFileWorkspace } from '../host/remoteFileResolve';

function endpointOf(ref: WorkspaceRef): string {
  return ref.endpoint ? `${ref.endpoint.user}@${ref.endpoint.host}` : 'local';
}

async function run(): Promise<void> {
  const { check, finish } = createChecker();

  const remoteA = remoteWorkspaceRef(
    { host: 'lab-a', port: 22, user: 'pz', auth: { kind: 'sshPassword', password: 'x' } },
    '/home/pz/proj',
  );
  const remoteB = remoteWorkspaceRef(
    { host: 'lab-b', port: 22, user: 'pz', auth: { kind: 'sshPassword', password: 'x' } },
    '/home/pz/other',
  );
  const localWin = localWorkspaceRef('D:\\work\\demo');
  // refs 已按「活动项优先」排好序（宿主职责），纯函数按序取第一个命中

  // RT-3：工作区外路径 + 远程来源视图 → 该视图的 endpoint
  const outside = resolveRemoteFileWorkspace('/etc/hosts', [remoteA], remoteA);
  check('工作区外路径按来源视图解析为远程', outside !== null && endpointOf(outside.ref) === 'pz@lab-a');
  check('解析结果携带原始绝对路径', outside?.abs === '/etc/hosts');

  // RT-1：多 SSH 工作区——链接路径前缀命中另一台机器的已打开工作区 root 时，
  // 机器归属仍由来源视图所属工作区决定，不落到那台机器
  const crossHost = resolveRemoteFileWorkspace('/home/pz/proj/src/main.ts', [remoteA, remoteB], remoteB);
  check('前缀命中另一台机器的工作区时不改机器归属', crossHost !== null && endpointOf(crossHost.ref) === 'pz@lab-b');
  check(
    '跨机器命中时工作区根取来源视图工作区（路径在其 root 外）',
    crossHost !== null && crossHost.ref.path === '/home/pz/other' && crossHost.abs === '/home/pz/proj/src/main.ts',
  );

  const crossHostReverse = resolveRemoteFileWorkspace('/home/pz/other/x.ts', [remoteA, remoteB], remoteA);
  check(
    '前缀命中另一台机器的工作区时（反向）仍按来源视图机器解析',
    crossHostReverse !== null && endpointOf(crossHostReverse.ref) === 'pz@lab-a',
  );

  // RT-2：同一台机器上多个工作区——前缀命中仍按打开集合活动项优先挑工作区根
  const remoteANested = remoteWorkspaceRef(
    { host: 'lab-a', port: 22, user: 'pz', auth: { kind: 'sshPassword', password: 'x' } },
    '/home/pz/proj/sub',
  );
  const sameHost = resolveRemoteFileWorkspace('/home/pz/proj/sub/x.ts', [remoteANested, remoteA], remoteA);
  check(
    '同机多工作区：前缀命中按活动项优先挑 root',
    sameHost !== null && endpointOf(sameHost.ref) === 'pz@lab-a' && sameHost.ref.path === '/home/pz/proj/sub',
  );

  check(
    'Windows 本地路径不判远程',
    resolveRemoteFileWorkspace('D:\\work\\demo\\src\\main.ts', [remoteA], remoteA) === null
      && resolveRemoteFileWorkspace('C:/Users/pz/x.ts', [remoteA], remoteA) === null,
  );
  check('相对路径不判远程', resolveRemoteFileWorkspace('src/main.ts', [remoteA], remoteA) === null);
  check('非字符串路径不判远程', resolveRemoteFileWorkspace(undefined as unknown as string, [remoteA], remoteA) === null);

  const localView = localWorkspaceRef('/home/pz/proj');
  check('本地来源视图的 root 外路径不判远程', resolveRemoteFileWorkspace('/etc/hosts', [localView], localView) === null);
  check('无来源视图（undefined）的 root 外路径不判远程', resolveRemoteFileWorkspace('/etc/hosts', [remoteA], undefined) === null);

  // RT-4：来源视图是本地工作区——路径落在已打开远程工作区 root 内也走本地语义
  const localViewUnderRemoteRoot = resolveRemoteFileWorkspace('/home/pz/proj/src/main.ts', [remoteA], localView);
  check('本地来源视图不被远程工作区 root 前缀劫持', localViewUnderRemoteRoot === null);

  const underLocalRoot = resolveRemoteFileWorkspace('/home/pz/proj/a.ts', [localWin, localView], remoteB);
  check(
    '路径落在已打开本地 root 内但来源视图是远程时按远程解析',
    underLocalRoot !== null && endpointOf(underLocalRoot.ref) === 'pz@lab-b',
  );

  check('root 恰等路径按前缀命中', (() => {
    const hit = resolveRemoteFileWorkspace('/home/pz/proj', [remoteA], undefined);
    return hit !== null && endpointOf(hit.ref) === 'pz@lab-a';
  })());
  check('同名前缀目录不算命中（root 边界）', resolveRemoteFileWorkspace('/home/pz/proj-x/a.ts', [remoteA], undefined) === null);

  // 绝对路径 → 工作区相对路径（卡片链接的 diff 取数只认 rel，specs/defects/remote-card-link-no-diff.md 的 RT-2）
  check('根内文件给「/」分隔的相对路径', posixRelWithinRoot('/home/pz/proj', '/home/pz/proj/src/main.ts') === 'src/main.ts');
  check('根尾斜杠不影响换算', posixRelWithinRoot('/home/pz/proj/', '/home/pz/proj/a.ts') === 'a.ts');
  check('根自身不给相对路径', posixRelWithinRoot('/home/pz/proj', '/home/pz/proj') === null);
  check('根外路径不给相对路径', posixRelWithinRoot('/home/pz/proj', '/etc/hosts') === null);
  check('同名前缀目录不算根内', posixRelWithinRoot('/home/pz/proj', '/home/pz/proj-x/a.ts') === null);

  finish();
}

runTests('remoteFileResolve', run);
