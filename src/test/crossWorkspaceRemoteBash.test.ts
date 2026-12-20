/**
 * 跨工作区 RemoteBash 的宿主路由（specs/068 FR-002 / FR-004）：
 * 目标身份解析（同工作区 / 未打开 / 歧义 / 未连接 / 未就绪）、目标 Core 请求转发与结果回传、
 * 取消事件路由到目标 Connection，以及目标连接异常的错误收敛。
 *
 * 运行方式：npm run test:unit -- crossWorkspaceRemoteBash
 */

import { hostname as osHostname } from 'os';
import type {
  AssistantEventBus,
  CoreEvent,
  CoreRequestResultMap,
  UiEvent,
  UiRequest,
  UiRequestResultMap,
} from '../shared/AssistantEventBus';
import { resetGlobalEventBus, setGlobalEventBus } from '../shared/AssistantEventBus';
import type { ConversationMetadata } from '../shared/history/Conversation';
import type { SessionRuntimeState } from '../shared/AssistantEventBus';
import { ConversationManager } from '../host/ConversationManager';
import type { CrossWorkspaceRoute, CrossWorkspaceRouter } from '../host/crossWorkspaceRouting';
import type { SpinDesign } from '../host/SpinDesign';
import { WebViewUI } from '../host/WebViewUI';
import { UserChoiceManager } from '../host/ui/userChoice';
import { resolveMachineName, workspaceAgentId } from '../host/workspaceIdentity';
import {
  localWorkspaceRef,
  remoteWorkspaceRef,
  workspaceRefKey,
  type WorkspaceRef,
} from '../host/workspaceRef';
import { createTestHost } from './helpers/fixtures';
import { createChecker, runTests } from './helpers/harness';
import { createTestBus } from './helpers/testBus';

class StubConversationManager extends ConversationManager {
  protected async dispatchList(
    _list: readonly ConversationMetadata[],
    _workspace: string | undefined,
  ): Promise<void> {
    /* 桩：不分发 */
  }

  protected dispatchStates(_states: readonly SessionRuntimeState[]): void {
    /* 桩：不分发 */
  }
}

const stubSpinDesign: SpinDesign = {
  open: async () => undefined,
  refresh: async () => undefined,
};

async function run(): Promise<void> {
  const { check, finish } = createChecker();

  const machineName = resolveMachineName(process.platform, process.env, osHostname());
  const origin = localWorkspaceRef('D:/repo/a');
  const sibling = localWorkspaceRef('D:/repo/b');
  const unconnected = localWorkspaceRef('D:/repo/c');
  const remote = remoteWorkspaceRef(
    {
      host: '192.168.1.10',
      port: 22,
      user: 'root',
      auth: { kind: 'sshPassword', password: 'pw' },
    },
    '/srv/app',
  );
  const ambiguousRemote = remoteWorkspaceRef(
    {
      host: '192.168.1.10',
      port: 22,
      user: 'other',
      auth: { kind: 'sshPassword', password: 'pw' },
    },
    '/srv/app',
  );
  const originId = workspaceAgentId(origin, machineName);
  const siblingId = workspaceAgentId(sibling, machineName);
  const remoteId = workspaceAgentId(remote, machineName);
  const missingId = '192.168.99.99:/srv/missing';
  const unconnectedId = workspaceAgentId(unconnected, machineName);

  const openRefs: WorkspaceRef[] = [origin, sibling, unconnected, remote];

  const routeEvents: Array<{ refKey: string; event: UiEvent }> = [];
  const routeRequests: Array<{ refKey: string; request: UiRequest }> = [];
  const readyState = new Map<string, boolean>();
  let nextResult: UiRequestResultMap['remoteBashRequested'] = {
    output: 'ok-from-target',
    exitCode: 0,
    canceled: false,
  };
  let rejectNext: string | null = null;

  const routeFor = (ref: WorkspaceRef): CrossWorkspaceRoute => ({
    workspaceRef: ref,
    isReady: () => readyState.get(workspaceRefKey(ref)) ?? true,
    emitToCore: (event) => routeEvents.push({ refKey: workspaceRefKey(ref), event }),
    requestCore: async <T extends UiRequest['type']>(
      request: Extract<UiRequest, { type: T }>,
    ): Promise<UiRequestResultMap[T]> => {
      routeRequests.push({ refKey: workspaceRefKey(ref), request });
      if (rejectNext !== null) {
        const message = rejectNext;
        rejectNext = null;
        throw new Error(message);
      }
      return nextResult as UiRequestResultMap[T];
    },
  });
  const originRoute = routeFor(origin);
  const routes = new Map<string, CrossWorkspaceRoute>([
    [workspaceRefKey(origin), originRoute],
    [workspaceRefKey(sibling), routeFor(sibling)],
    [workspaceRefKey(remote), routeFor(remote)],
  ]);
  const router: CrossWorkspaceRouter = {
    connectionForSession: (sessionId) => {
      if (sessionId !== 'origin-session') {
        throw new Error(`unknown session ${sessionId}`);
      }
      return originRoute;
    },
    connectionForWorkspace: (ref) => routes.get(workspaceRefKey(ref)),
    assignSession: () => originRoute,
  };

  const rawBus = createTestBus();
  const bus = Object.assign(rawBus, router) as AssistantEventBus & CrossWorkspaceRouter;
  setGlobalEventBus(bus);
  const host = createTestHost({
    getOpenWorkspaceRefs: () => openRefs,
  });
  WebViewUI.create(host, bus as never, stubSpinDesign, new StubConversationManager(host), {
    createUserChoiceManager: (post, closePreview, uiPort) =>
      new UserChoiceManager({
        outputChannel: undefined,
        postToWebview: post,
        closePreview,
        isSessionOpenInternal: (sessionId) => uiPort.isSessionOpen(sessionId),
      }),
    log: () => undefined,
  });

  const requestBash = (
    targetWorkspaceId: string,
    executionId = 'exec-1',
  ): Promise<CoreRequestResultMap['crossWorkspaceRemoteBashRequested']> =>
    bus.request({
      type: 'crossWorkspaceRemoteBashRequested',
      sessionId: 'origin-session',
      executionId,
      targetWorkspaceId,
      command: 'echo hi',
      cwd: 'sub',
      detach: true,
    });

  // ── 本地目标：解析 → 发 UiRequest.remoteBashRequested → 原样回传 ──
  {
    nextResult = {
      output: 'ok-from-target',
      exitCode: 0,
      canceled: false,
    };
    const result = await requestBash(siblingId, 'exec-local');
    check(
      '本地目标：结果原样回传',
      'output' in result && result.output === 'ok-from-target' && result.exitCode === 0,
    );
    const sent = routeRequests.at(-1);
    check(
      '本地目标：请求落到目标 Connection 且载荷完整',
      sent !== undefined
        && sent.refKey === workspaceRefKey(sibling)
        && sent.request.type === 'remoteBashRequested'
        && sent.request.executionId === 'exec-local'
        && sent.request.workspacePath === sibling.path
        && sent.request.command === 'echo hi'
        && sent.request.cwd === 'sub'
        && sent.request.detach === true,
    );
  }

  // ── SSH 远程目标：同一路径（仅 Connection 不同）──
  {
    const before = routeRequests.length;
    const result = await requestBash(remoteId, 'exec-remote');
    check(
      'SSH 目标：结果原样回传',
      'output' in result && result.output === 'ok-from-target',
    );
    const sent = routeRequests.at(-1);
    check(
      'SSH 目标：请求落到远程工作区 Connection',
      routeRequests.length === before + 1
        && sent?.refKey === workspaceRefKey(remote)
        && sent?.request.type === 'remoteBashRequested'
        && sent?.request.workspacePath === '/srv/app',
    );
  }

  // ── 同工作区：拒绝并提示用 Bash ──
  {
    const before = routeRequests.length;
    const result = await requestBash(originId);
    check(
      '同工作区目标：报错并提示用 Bash',
      'error' in result
        && result.error ===
          'target workspace must be another workspace; use Bash for the current workspace',
    );
    check('同工作区目标：不发目标请求', routeRequests.length === before);
  }

  // ── 目标未打开 ──
  {
    const result = await requestBash(missingId);
    check(
      '未打开目标：not open 错误',
      'error' in result && result.error === `target workspace is not open: ${missingId}`,
    );
  }

  // ── 身份歧义：同一 host+path 的两个打开项 ──
  {
    openRefs.push(ambiguousRemote);
    const result = await requestBash(remoteId);
    check(
      '歧义目标：ambiguous 错误',
      'error' in result
        && result.error === `target workspace identity is ambiguous: ${remoteId}`,
    );
    openRefs.pop();
  }

  // ── 目标没有 Connection ──
  {
    const result = await requestBash(unconnectedId);
    check(
      '未连接目标：not connected 错误',
      'error' in result && result.error === `target workspace is not connected: ${unconnectedId}`,
    );
  }

  // ── 目标 Connection 未就绪 ──
  {
    readyState.set(workspaceRefKey(sibling), false);
    const result = await requestBash(siblingId);
    check(
      '未就绪目标：not ready 错误',
      'error' in result && result.error === `target workspace is not ready: ${siblingId}`,
    );
    readyState.delete(workspaceRefKey(sibling));
  }

  // ── 目标执行返回业务错误 / 请求被拒绝 ──
  {
    nextResult = { error: 'working directory is not available: /srv/app/missing' };
    const businessError = await requestBash(siblingId);
    check(
      '目标业务错误：透传 error',
      'error' in businessError &&
        businessError.error === 'working directory is not available: /srv/app/missing',
    );

    rejectNext = 'connection closed';
    const rejected = await requestBash(siblingId);
    check(
      '目标请求抛错：收敛为不可用错误',
      'error' in rejected && rejected.error.includes('target workspace is not available'),
    );
    nextResult = {
      output: 'ok-from-target',
      exitCode: 0,
      canceled: false,
    };
  }

  // ── 取消事件：翻译成 UiEvent.remoteBashCancelRequested 投给目标 Connection ──
  {
    const before = routeEvents.length;
    bus.emitToUi({
      type: 'crossWorkspaceRemoteBashCancelRequested',
      sessionId: 'origin-session',
      targetWorkspaceId: remoteId,
      executionId: 'exec-cancel',
    } satisfies CoreEvent);
    const sent = routeEvents.at(-1);
    check(
      '取消事件：路由到目标 Connection 且带 executionId',
      routeEvents.length === before + 1
        && sent?.refKey === workspaceRefKey(remote)
        && sent?.event.type === 'remoteBashCancelRequested'
        && sent?.event.executionId === 'exec-cancel',
    );

    // 目标不可达：只记日志丢弃，不抛错、不投递
    const afterCancel = routeEvents.length;
    bus.emitToUi({
      type: 'crossWorkspaceRemoteBashCancelRequested',
      sessionId: 'origin-session',
      targetWorkspaceId: missingId,
      executionId: 'exec-unknown',
    } satisfies CoreEvent);
    check('取消事件：目标未打开时丢弃', routeEvents.length === afterCancel);
  }

  resetGlobalEventBus();
  finish();
}

runTests('crossWorkspaceRemoteBash', run);
