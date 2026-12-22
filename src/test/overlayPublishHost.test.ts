/**
 * Overlay 发布（specs/065）的宿主侧翻译：
 *
 * - webview 的 `requestWorkViewPublishState` / `publishWorkViewBranch` 必须翻译成
 *   `UiRequest.workViewPublishStateRequested` / `workViewPublishRequested`，并带会话 id；
 * - Core 的应答经 `postToWebview(sessionId, ...)` 推回来源会话；
 * - Core 请求抛错时也要回一条可渲染的 blocked / failed，不静默吞掉。
 *
 * 运行：`npm run test:unit -- overlay-publish-host`
 */

import { createChecker, runTests } from './helpers/harness';
import { createTestHost, makeTestBus } from './helpers/fixtures';
import { UserChoiceManager } from '../host/ui/userChoice';
import { WebviewMessageHandler } from '../host/ui/webviewMessageHandler';
import type { HostToWebviewMessageWithoutSessionId } from '../host/webviewMessages';
import {
  resetGlobalEventBus,
  setGlobalEventBus,
  type UiRequest,
  type UiRequestHandlers,
  type WorkViewPublishState,
} from '../shared/AssistantEventBus';

const READY: WorkViewPublishState = {
  kind: 'ready',
  reason: null,
  message: '',
  baseBranch: 'main',
  baseCommit: '1111111111111111111111111111111111111111',
  viewBranch: 'main',
  viewCommit: '2222222222222222222222222222222222222222',
  suggestedBranch: 'overlay/test',
  uncommittedChanges: false,
};

function otherHandlers(): Omit<
  UiRequestHandlers,
  'workViewPublishStateRequested' | 'workViewPublishRequested'
> {
  return {
    workViewFilesRequested: async () => ({ ok: false as const, error: '测试桩' }),
    workViewChangesRequested: async () => ({
      ok: false as const,
      kind: 'error' as const,
      error: '测试桩',
    }),
    workViewFileDiffRequested: async () => ({ ok: false as const, error: '测试桩' }),
    workViewFileIoRequested: async () => ({ ok: false as const, error: '测试桩' }),
    conversationListRequested: async () => [],
    sessionTodosRequested: async () => [],
    conversationLoadRequested: async () => ({
      messages: [],
      metadata: null,
      pendingToolUseIds: [],
      hasCompactArchive: false,
      agentMode: null,
      workMode: 'normal',
    }),
    smartNamingRequested: async () => ({ title: '测试桩' }),
    balanceRequested: async () => null,
    compactArchiveRequested: async () => null,
    mcpServersRequested: async () => [],
    conversationSpacesRequested: async () => [],
    flushSessionRequested: async () => null,
    skillsRequested: async () => ({ skills: [] }),
    spinDesignRequested: async () => ({ status: 'ok', data: null, skills: [] }),
    spinDesignSaveRequested: async () => ({ status: 'ok' }),
    storageCapabilitiesRequested: async () => ({
      isolatedWorkView: true,
      mountProxy: 'ready',
      deployable: false,
      reason: '',
    }),
    watchWorkspaceFileRequested: async () => ({ ok: true }),
    remoteBashRequested: async () => ({ error: 'not supported' }),
    unwatchWorkspaceFileRequested: async () => null,
    conversationContentSearchRequested: async () => ({ ok: true, totalHits: 0, hits: [] }),
  };
}

async function run(): Promise<void> {
  const { check, finish } = createChecker();
  const { bus } = makeTestBus();
  const requests: UiRequest[] = [];
  const posted: Array<{
    sessionId: string;
    message: HostToWebviewMessageWithoutSessionId;
  }> = [];
  let failNext = false;

  const handlers: UiRequestHandlers = {
    ...otherHandlers(),
    workViewPublishStateRequested: async (request) => {
      requests.push(request);
      if (failNext) throw new Error('state boom');
      return READY;
    },
    workViewPublishRequested: async (request) => {
      requests.push(request);
      if (failNext) throw new Error('publish boom');
      return {
        ok: true,
        reason: null,
        message: '',
        branch: request.branch,
        commit: '3333333333333333333333333333333333333333',
      };
    },
  };
  bus.onUiRequests(handlers);
  setGlobalEventBus(bus);

  const host = createTestHost({});
  const handler = new WebviewMessageHandler({
    host,
    postToWebview: (sessionId, message) => posted.push({ sessionId, message }),
    postConversationLoaded: () => undefined,
    setTitle: () => undefined,
    userChoiceManager: new UserChoiceManager({
      outputChannel: undefined,
      postToWebview: () => undefined,
      closePreview: () => undefined,
      isSessionOpenInternal: () => false,
    }),
  });

  await handler.handleWebviewMessage({
    type: 'requestWorkViewPublishState',
    sessionId: 's-publish',
  });
  check(
    '状态请求翻译成 workViewPublishStateRequested 并带会话 id',
    requests.at(-1)?.type === 'workViewPublishStateRequested'
      && (requests.at(-1) as { sessionId?: string }).sessionId === 's-publish',
  );
  check(
    '状态应答推回来源会话',
    posted.at(-1)?.sessionId === 's-publish'
      && posted.at(-1)?.message.type === 'setWorkViewPublishState'
      && (posted.at(-1)?.message as { state?: WorkViewPublishState }).state?.kind === 'ready',
  );

  await handler.handleWebviewMessage({
    type: 'publishWorkViewBranch',
    sessionId: 's-publish',
    branch: 'overlay/release',
  });
  check(
    '发布请求翻译成 workViewPublishRequested 并带分支名',
    requests.at(-1)?.type === 'workViewPublishRequested'
      && (requests.at(-1) as { sessionId?: string }).sessionId === 's-publish'
      && (requests.at(-1) as { branch?: string }).branch === 'overlay/release',
  );
  check(
    '发布结果推回来源会话',
    posted.at(-1)?.sessionId === 's-publish'
      && posted.at(-1)?.message.type === 'setWorkViewPublishResult'
      && (posted.at(-1)?.message as { result?: { ok?: boolean } }).result?.ok === true,
  );

  failNext = true;
  await handler.handleWebviewMessage({
    type: 'requestWorkViewPublishState',
    sessionId: 's-publish',
  });
  check(
    '状态请求失败时回 blocked error 而不是吞掉',
    posted.at(-1)?.message.type === 'setWorkViewPublishState'
      && (posted.at(-1)?.message as { state?: WorkViewPublishState }).state?.kind === 'blocked'
      && (posted.at(-1)?.message as { state?: WorkViewPublishState }).state?.reason === 'error',
  );
  await handler.handleWebviewMessage({
    type: 'publishWorkViewBranch',
    sessionId: 's-publish',
    branch: 'overlay/release',
  });
  check(
    '发布请求失败时回 failed error 而不是吞掉',
    posted.at(-1)?.message.type === 'setWorkViewPublishResult'
      && (posted.at(-1)?.message as { result?: { ok?: boolean; reason?: string } }).result?.ok === false
      && (posted.at(-1)?.message as { result?: { reason?: string } }).result?.reason === 'error',
  );

  resetGlobalEventBus();
  finish();
}

runTests('overlayPublishHost', run);
