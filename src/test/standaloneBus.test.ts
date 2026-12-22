/**
 * Standalone Core 帧通道单测（docs/core/standalone-core.md 第 5、6、7 节）：
 * - 帧编解码：分块、空行、非法 JSON、reset
 * - 产物定位：平台矩阵目录名与候选路径
 * - 握手：hello → ready；whenReady / isReady
 * - 就绪前的 uiEvent 排队，握手后按序冲刷
 * - 连接态事件（hostEnvironmentProvided）与 conversationOpened 在重启后重放
 * - CoreEvent 分发；处理器未注册时先缓存
 * - CoreRequest → 处理器 → response 帧（id 回带）；缺处理器时回 ok:false
 * - 同 chunk 内的帧序：`request` 的处理器随帧同步启动，排在后面的 event 帧不越位
 * - 崩溃重启：单次崩溃后恢复接线
 * - 重启次数超限：onFatal，不再重试
 * - 关闭：shutdown 帧 → 进程退出，exit.expected = true
 *
 * 用 Node 脚本冒充 Core（`process.execPath -e <script>`），跑真实管道与真实进程，
 * 不依赖 Rust 产物。运行方式：npm run test:all -- standalone-bus
 */

import * as fs from 'fs';
import * as os from 'os';
import * as path from 'path';
import {
  createCoreChannelBus,
  createStandaloneCoreBus,
  NOOP_CORE_CHANNEL_HOOKS,
  type CoreChannelTransport,
  type StandaloneCoreBus,
  type StandaloneCoreBusOptions,
} from '../host/standalone/StandaloneEventBus';
import {
  CORE_PROTOCOL_VERSION,
  FrameDecoder,
  encodeFrame,
  isCoreToUiFrame,
  isUiToCoreFrame,
  type CoreToUiFrame,
  type UiToCoreFrame,
} from '../host/standalone/protocol';
import {
  coreBinaryCandidates,
  coreBinaryFileName,
  corePlatformDir,
} from '../host/standalone/coreBinary';
import { CONFIG_DIR_NAME, CORE_BINARY_NAME, CORE_RESOURCE_DIR } from '../config/project';
import type { CoreRequestHandlers } from '../shared/AssistantEventBus';
import { createChecker, runTests } from './helpers/harness';
import { createRecordingCoreEventHandlers, type RecordingCoreEventHandlers, emptySettingsSnapshot } from './helpers/fixtures';

// ==================== 假 Core ====================

interface FakeCoreOptions {
  /** 启动即退出：用来验证重启次数超限 */
  crashOnStart?: boolean;
  /** 收到 abortRequested 时退出：用来验证崩溃重启 */
  exitOnAbort?: boolean;
  /** 回 ready 后立刻推一条 log：用来验证「处理器未注册时先缓存」 */
  greetOnReady?: boolean;
  /** 收到 hello 也不回 ready：用来验证握手超时 */
  neverReady?: boolean;
  /** UI → core 请求一律回 ok:false */
  failUiRequest?: boolean;
  /** UI → core 请求一律不回（验证连接断开时挂起的请求被结束） */
  dropUiRequest?: boolean;
  /** 收到 UI → core 请求就退出（验证 Core 重启让挂起请求失败） */
  exitOnUiRequest?: boolean;
}

/**
 * 生成冒充 Core 的 Node 脚本。
 *
 * 行为：hello → ready；uiEvent → 回一条 `ui:<type>` 日志；conversationOpened → 额外发一次
 * userChoice 请求；response → 回一条 `response:<id>:<ok>` 日志；shutdown → 退出。
 */
function fakeCoreScript(options: FakeCoreOptions = {}): string {
  return `
const readline = require('readline');
const send = (obj) => process.stdout.write(JSON.stringify(obj) + '\\n');
const record = (message) => send({ kind: 'event', event: { type: 'log', message } });

${options.crashOnStart ? 'process.exit(3);' : ''}

let nextRequestId = 1;
const rl = readline.createInterface({ input: process.stdin });
rl.on('line', (line) => {
  if (!line.trim()) return;
  let frame;
  try { frame = JSON.parse(line); } catch { return; }

  if (frame.kind === 'hello') {
    ${options.neverReady ? '' : "send({ kind: 'ready' });"}
    ${options.greetOnReady ? "record('greet');" : ''}
    return;
  }
  if (frame.kind === 'uiEvent') {
    record('ui:' + frame.event.type);
    if (typeof frame.event.sessionId === 'string') record('seq:' + frame.event.sessionId);
    if (frame.event.type === 'conversationOpened') {
      send({ kind: 'request', id: nextRequestId++, request: {
        type: 'userChoice',
        sessionId: frame.event.sessionId,
        options: { toolName: 't', message: 'm', choices: [{ label: 'a' }] },
      } });
    }
    ${options.exitOnAbort ? "if (frame.event.type === 'abortRequested') process.exit(9);" : ''}
    return;
  }
  if (frame.kind === 'response') {
    record('response:' + frame.id + ':' + frame.ok);
    return;
  }
  if (frame.kind === 'request') {
    record('uiRequest:' + frame.request.type + ':' + frame.id);
    ${options.exitOnUiRequest ? 'process.exit(11);' : ''}
    ${options.dropUiRequest ? 'return;' : ''}
    if (${options.failUiRequest ? 'true' : 'false'}) {
      send({ kind: 'response', id: frame.id, ok: false, error: 'boom' });
      return;
    }
    const t = frame.request.type;
    if (t === 'conversationListRequested') {
      send({ kind: 'response', id: frame.id, ok: true, result: [{ sessionId: 'a', project: 'p' }] });
      return;
    }
    send({ kind: 'response', id: frame.id, ok: false, error: 'unknown: ' + t });
    return;
  }
  if (frame.kind === 'shutdown') process.exit(0);
});
`;
}

const FAST_RESTART = { maxAttempts: 3, windowMs: 60_000, baseDelayMs: 20, maxDelayMs: 50 };

interface FakeCore {
  bus: StandaloneCoreBus;
  recording: RecordingCoreEventHandlers;
  readyCount(): number;
  exitCount(): number;
  fatal(): Error | null;
}

function createFakeCore(
  options: FakeCoreOptions = {},
  overrides: Partial<StandaloneCoreBusOptions> = {},
  requestHandlers: CoreRequestHandlers | null = {
    toolPermissionRequested: async () => ({ behavior: 'allow' }),
    userChoice: async () => ({ kind: 'permission', index: 1, reply: null }),
    crossWorkspaceAgentRequested: async () => ({ error: 'not supported' }),
    crossWorkspaceTransferRequested: async () => ({ error: 'not supported' }),
    crossWorkspaceRemoteBashRequested: async () => ({ error: 'not supported' }),
  },
): FakeCore {
  const recording = createRecordingCoreEventHandlers();
  let ready = 0;
  let exits = 0;
  let fatal: Error | null = null;

  const bus = createStandaloneCoreBus({
    binaryPath: process.execPath,
    spawnArgs: ['-e', fakeCoreScript(options)],
    log: () => undefined,
    restartPolicy: FAST_RESTART,
    shutdownTimeoutMs: 2_000,
    ...overrides,
  });

  bus.onCoreEvents(recording.handlers);
  if (requestHandlers) bus.onCoreRequests(requestHandlers);
  bus.onReady(() => {
    ready += 1;
  });
  bus.onExit(() => {
    exits += 1;
  });
  bus.onFatal((error) => {
    fatal = error;
  });

  return {
    bus,
    recording,
    readyCount: () => ready,
    exitCount: () => exits,
    fatal: () => fatal,
  };
}

/** 轮询等待条件成立；超时返回最后一次求值结果 */
async function waitFor(predicate: () => boolean, timeoutMs = 4_000): Promise<boolean> {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (predicate()) return true;
    await new Promise((resolve) => setTimeout(resolve, 5));
  }
  return predicate();
}

/**
 * 手动驱动的帧通道：本进程直接把帧喂进 `hooks.onFrame`，不起子进程。
 *
 * 用来精确控制「同一次同步派发内的帧序」——真实管道下 Core 写出的多帧通常落在同一个
 * chunk 里，`FrameDecoder` 会同步逐行派发，正好是这个桩的 `push` 语义。
 */
interface ManualChannel {
  transport: CoreChannelTransport;
  /** 按顺序喂帧，全部在同一个同步调用栈里完成（模拟同一个 chunk） */
  push(frames: CoreToUiFrame[]): void;
  /** 总线写出的 UiEvent / response 帧（按写出顺序） */
  sent(): UiToCoreFrame[];
  /** 触发握手 */
  handshake(): void;
}

function createManualChannel(): ManualChannel {
  const sentFrames: UiToCoreFrame[] = [];
  const transport: CoreChannelTransport = {
    hooks: NOOP_CORE_CHANNEL_HOOKS,
    start: () => undefined,
    send: (frame) => {
      sentFrames.push(frame);
    },
    stop: async () => undefined,
    detach: async () => undefined,
    disconnectOnly: async () => undefined,
    isReady: () => true,
    isStopped: () => false,
  };
  return {
    transport,
    push: (frames) => {
      for (const frame of frames) transport.hooks.onFrame(frame);
    },
    sent: () => sentFrames,
    handshake: () => transport.hooks.onReady(),
  };
}

/** 轮询取值：条件满足时返回该值，超时返回 null（用于等一个具体对象而不是布尔） */
async function waitForValue<T>(produce: () => T | undefined, timeoutMs: number): Promise<T | null> {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    const value = produce();
    if (value !== undefined) return value;
    await new Promise((resolve) => setTimeout(resolve, 5));
  }
  return produce() ?? null;
}

/** 等子进程写出的 pid 文件出现 */
async function waitForPidFile(file: string, timeoutMs: number): Promise<number | null> {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    try {
      const pid = Number(fs.readFileSync(file, 'utf8').trim());
      if (Number.isInteger(pid) && pid > 0) return pid;
    } catch {
      // 文件尚未落盘
    }
    await new Promise((resolve) => setTimeout(resolve, 20));
  }
  return null;
}

/** 进程是否存在（signal 0 只做存活探测） */
function processAlive(pid: number): boolean {
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
}

function logMessages(recording: RecordingCoreEventHandlers): string[] {
  return recording.received('log').map((event) => event.message);
}

/** 仓库根目录（编译产物在 out/src/test/） */
function repoRoot(): string {
  return path.resolve(__dirname, '../../..');
}

function throws(fn: () => void): boolean {
  try {
    fn();
    return false;
  } catch {
    return true;
  }
}

// ==================== 用例 ====================

async function run(): Promise<void> {
  const { check, finish, markSkipped } = createChecker();

  // ---------- 帧编解码 ----------
  {
    const frames: unknown[] = [];
    const errors: string[] = [];
    const decoder = new FrameDecoder({
      onFrame: (value) => frames.push(value),
      onError: (error) => errors.push(error.message),
    });

    decoder.push('{"kind":"rea');
    check('decoder buffers partial lines', frames.length === 0);
    decoder.push('dy"}\n\n{"kind":"uiEvent"');
    decoder.push(',"event":{"type":"abortRequested","sessionId":"s1"}}\n');
    check('decoder splits on newline and skips empty lines', frames.length === 2);
    check('decoder yields ready frame', isCoreToUiFrame(frames[0]) && frames[0].kind === 'ready');
    check(
      'decoder yields uiEvent frame',
      isUiToCoreFrame(frames[1]) &&
        frames[1].kind === 'uiEvent' &&
        frames[1].event.type === 'abortRequested',
    );

    decoder.push('not json\n');
    check('decoder reports malformed line', errors.length === 1);
    decoder.push('{"kind":"shutdown"}\n');
    check('decoder keeps working after malformed line', frames.length === 3);

    decoder.reset();
    decoder.push('{"kind":"rea');
    check('decoder reset drops the remainder', frames.length === 3);
  }

  {
    const encoded = encodeFrame({ kind: 'hello', protocol: CORE_PROTOCOL_VERSION });
    check(
      'encodeFrame appends newline',
      encoded === `{"kind":"hello","protocol":${CORE_PROTOCOL_VERSION}}\n`,
    );
  }

  // ---------- 协议 v2：UI → core 请求方向 ----------
  {
    check('protocol version is 2', CORE_PROTOCOL_VERSION === 2);
    check(
      'uiToCore accepts a request frame',
      isUiToCoreFrame({ kind: 'request', id: 3, request: { type: 'conversationListRequested' } }),
    );
    check(
      'uiToCore rejects a request frame without an id',
      !isUiToCoreFrame({ kind: 'request', request: { type: 'conversationListRequested' } }),
    );
    check(
      'coreToUi accepts a success response frame',
      isCoreToUiFrame({ kind: 'response', id: 3, ok: true, result: [] }),
    );
    check(
      'coreToUi rejects a success response frame without a result key',
      !isCoreToUiFrame({ kind: 'response', id: 3, ok: true }),
    );
    check(
      'coreToUi accepts a failure response frame',
      isCoreToUiFrame({ kind: 'response', id: 3, ok: false, error: 'boom' }),
    );
    check(
      'coreToUi rejects a failure response frame without an error string',
      !isCoreToUiFrame({ kind: 'response', id: 3, ok: false, error: 5 }),
    );
    check(
      'uiToCore accepts a response frame',
      isUiToCoreFrame({ kind: 'response', id: 1, ok: true, result: { index: 0 } }),
    );
  }

  // ---------- 产物定位 ----------
  {
    check('platform dir win32/x64', corePlatformDir('win32', 'x64') === 'x64-win32');
    check('platform dir win32/arm64', corePlatformDir('win32', 'arm64') === 'arm64-win32');
    check('platform dir linux/x64', corePlatformDir('linux', 'x64') === 'x64-linux');
    check('platform dir linux/arm64', corePlatformDir('linux', 'arm64') === 'arm64-linux');
    check('platform dir darwin/arm64', corePlatformDir('darwin', 'arm64') === 'arm64-darwin');
    check('platform dir darwin/x64 unsupported', corePlatformDir('darwin', 'x64') === null);
    check('binary name on win32', coreBinaryFileName('win32') === `${CORE_BINARY_NAME}.exe`);
    check('binary name on linux', coreBinaryFileName('linux') === CORE_BINARY_NAME);
    const candidates = coreBinaryCandidates('D:/app', 'win32', 'x64');
    const coreDir = corePlatformDir('win32', 'x64')!;
    check(
      'candidates prefer dist/resources',
      candidates.length === 2 &&
        candidates[0] ===
          path.join('D:/app', 'dist', 'resources', CORE_RESOURCE_DIR, coreDir, `${CORE_BINARY_NAME}.exe`) &&
        candidates[1] ===
          path.join('D:/app', 'resources', CORE_RESOURCE_DIR, coreDir, `${CORE_BINARY_NAME}.exe`),
    );
  }

  // ---------- 握手 + 就绪前排队 ----------
  {
    const core = createFakeCore();
    core.bus.emitToCore({ type: 'compactRequested', sessionId: 's1' });
    core.bus.emitToCore({ type: 'abortRequested', sessionId: 's1' });
    await core.bus.whenReady();
    check('handshake reaches ready', core.bus.isReady());
    const uiMessages = (): string[] =>
      logMessages(core.recording).filter((message) => message.startsWith('ui:'));
    check(
      'queued uiEvents flushed in order',
      await waitFor(() => uiMessages().length >= 2) &&
        uiMessages()[0] === 'ui:compactRequested' &&
        uiMessages()[1] === 'ui:abortRequested',
    );
    await core.bus.shutdown();
  }

  // ---------- 连接态事件在首次握手时补发 ----------
  {
    const core = createFakeCore();
    core.bus.emitToCore({
      type: 'hostEnvironmentProvided',
      extensionPath: 'D:/app',
      logToConsole: true,
      configDirName: CONFIG_DIR_NAME,
      settings: emptySettingsSnapshot(),
      mcpServers: [],
      crossWorkspaceAgent: false,
      crossWorkspaceTransfer: false,
      crossWorkspaceRemoteBash: false,
    });
    await core.bus.whenReady();
    check(
      'connection-scoped events reach the core',
      await waitFor(() => {
        const messages = logMessages(core.recording);
        return messages.includes('ui:hostEnvironmentProvided');
      }),
    );
    await core.bus.shutdown();
  }

  // ---------- CoreEvent 处理器未注册时先缓存 ----------
  {
    const bus = createStandaloneCoreBus({
      binaryPath: process.execPath,
      spawnArgs: ['-e', fakeCoreScript({ greetOnReady: true })],
      log: () => undefined,
      restartPolicy: FAST_RESTART,
      shutdownTimeoutMs: 2_000,
    });
    await bus.whenReady();
    await new Promise((resolve) => setTimeout(resolve, 50));
    const recording = createRecordingCoreEventHandlers();
    bus.onCoreEvents(recording.handlers);
    check(
      'CoreEvent arriving before handler registration is buffered',
      logMessages(recording).includes('greet'),
    );
    await bus.shutdown();
  }

  // ---------- CoreRequest 往返 ----------
  {
    const core = createFakeCore();
    await core.bus.whenReady();
    core.bus.emitToCore({ type: 'conversationOpened', sessionId: 's1' });
    check(
      'core request is answered with the matching id',
      await waitFor(() => logMessages(core.recording).includes('response:1:true')),
    );
    await core.bus.shutdown();
  }

  // ---------- UI → core 请求往返 ----------
  {
    const core = createFakeCore();
    await core.bus.whenReady();

    const list = await core.bus.requestCore({ type: 'conversationListRequested', workspacePath: '/w' });
    check('requestCore returns the conversation list', list.length === 1 && list[0].sessionId === 'a');
    check(
      'the request reaches the core as a frame',
      // logMessages 返回数组，Array.includes 是全等匹配；消息尾部带请求 id，用前缀匹配
      logMessages(core.recording).some((message) => message.startsWith('uiRequest:conversationListRequested:')),
    );
    // 同一条总线上连发两个请求，从 fake core 记录的帧里取 id：递增才能保证
    // 应答按 id 配对，错乱会把 A 的结果回给 B
    await core.bus.requestCore({ type: 'conversationListRequested', workspacePath: '/w' });
    const ids = logMessages(core.recording)
      .filter((message) => message.startsWith('uiRequest:conversationListRequested:'))
      .map((message) => Number(message.split(':')[2]))
      .filter((id) => Number.isFinite(id));
    check(
      'ui request ids increase per request',
      ids.length === 2 && ids[1] > ids[0],
    );
    await core.bus.shutdown();
  }

  // ---------- UI → core 请求失败 ----------
  {
    const core = createFakeCore({ failUiRequest: true });
    await core.bus.whenReady();
    let message = '';
    try {
      await core.bus.requestCore({ type: 'conversationListRequested' });
    } catch (error) {
      message = (error as Error).message;
    }
    check('requestCore rejects with the core error message', message === 'boom');
    await core.bus.shutdown();
  }

  // ---------- UI → core 请求在 Core 重启时被结束 ----------
  {
    const core = createFakeCore({ exitOnUiRequest: true });
    await core.bus.whenReady();
    let message = '';
    try {
      await core.bus.requestCore({ type: 'conversationListRequested' });
    } catch (error) {
      message = (error as Error).message;
    }
    check('a pending ui request fails when the core dies', message.includes('connection lost'));
    await core.bus.shutdown();
  }

  // ---------- 关闭后发起 UI → core 请求 ----------
  {
    const core = createFakeCore();
    await core.bus.whenReady();
    await core.bus.shutdown();
    let threw = false;
    try {
      await core.bus.requestCore({ type: 'conversationListRequested' });
    } catch {
      threw = true;
    }
    check('requestCore after shutdown rejects', threw);
  }

  // ---------- onUiRequests 只能注册一次 ----------
  {
    const core = createFakeCore();
    await core.bus.whenReady();
    const handlers = {
      conversationListRequested: async () => [],
      storageCapabilitiesRequested: async () => ({ isolatedWorkView: false, mountProxy: "absent" as const, deployable: false, reason: "测试桩" }),
      workViewFilesRequested: async () => ({ ok: false as const, error: "测试桩" }),
      workViewChangesRequested: async () => ({ ok: false as const, kind: 'error' as const, error: "测试桩" }),
    workViewFileDiffRequested: async () => ({ ok: false as const, error: "测试桩" }),
    workViewFileIoRequested: async () => ({ ok: false as const, error: "测试桩" }),
    workViewPublishStateRequested: async () => ({
      kind: 'blocked' as const,
      reason: 'error' as const,
      message: '测试桩',
      baseBranch: null,
      baseCommit: null,
      viewBranch: null,
      viewCommit: null,
      suggestedBranch: null,
      uncommittedChanges: false,
    }),
    workViewPublishRequested: async () => ({
      ok: false as const,
      reason: 'error' as const,
      message: '测试桩',
      branch: null,
      commit: null,
    }),
      smartNamingRequested: async () => ({ title: 't' }),
      balanceRequested: async () => null,
      compactArchiveRequested: async () => null,
      mcpServersRequested: async () => [],
      conversationSpacesRequested: async () => [],
      flushSessionRequested: async () => null,
      conversationLoadRequested: async () => ({
        messages: [],
        metadata: null,
        pendingToolUseIds: [],
        hasCompactArchive: false,
        agentMode: null,
        workMode: 'normal' as const,
      }),
      skillsRequested: async () => ({ skills: [] }),
      spinDesignRequested: async () => ({ status: 'ok' as const, data: null, skills: [] }),
      sessionTodosRequested: async () => [],
      spinDesignSaveRequested: async () => ({ status: 'ok' as const }),
      watchWorkspaceFileRequested: async () => ({ ok: true as const }),
      remoteBashRequested: async () => ({ error: 'not supported' }),
      unwatchWorkspaceFileRequested: async () => null,
      conversationContentSearchRequested: async () => ({ ok: true as const, totalHits: 0, hits: [] }),
    };
    core.bus.onUiRequests(handlers);
    check('onUiRequests rejects a second registration', throws(() => core.bus.onUiRequests(handlers)));
    await core.bus.shutdown();
  }

  // ---------- 缺处理器时回 ok:false ----------
  {
    const core = createFakeCore({}, {}, null);
    await core.bus.whenReady();
    core.bus.emitToCore({ type: 'conversationOpened', sessionId: 's1' });
    check(
      'core request without handlers is answered ok:false',
      await waitFor(() => logMessages(core.recording).includes('response:1:false')),
    );
    await core.bus.shutdown();
  }

  // ---------- 用户消息经帧通道进入 Core ----------
  {
    const core = createFakeCore();
    await core.bus.whenReady();
    core.bus.emitToCore({
      type: 'userMessageSubmitted',
      sessionId: 's1',
      content: '你好',
      uuid: 'user_1',
      storage: 'workspace',
      agentMode: 'manual',
      workspacePath: 'D:/repo',
    });
    check(
      'userMessageSubmitted reaches the core as a uiEvent frame',
      await waitFor(() =>
        logMessages(core.recording).includes('ui:userMessageSubmitted'),
      ),
    );
    // 必须自己等：假 Core 收到一帧会先 `record('ui:...')` 再 `record('seq:...')`，
    // 上一条断言只看得到前者。此处若直接查后者，就是在赌第二行日志已落地——并发跑
    // 时（`src/test/README.md` 的并发说明）这条会偶发红，而它与被测逻辑无关。
    check(
      'userMessageSubmitted carries the session id',
      await waitFor(() => logMessages(core.recording).includes('seq:s1')),
    );
    await core.bus.shutdown();
  }

  // ---------- 同 chunk 内的 request / event 时序（specs/defects/standalone-request-handler-defers-breaks-frame-order.md）----------
  {
    const channel = createManualChannel();
    const bus = createCoreChannelBus(channel.transport, () => undefined);
    const observed: string[] = [];
    const recording = createRecordingCoreEventHandlers();
    bus.onCoreEvents({
      ...recording.handlers,
      toolCall: (event) => {
        observed.push(`toolCall:${event.toolUseId}`);
        recording.handlers.toolCall(event);
      },
      toolResult: (event) => {
        observed.push(`toolResult:${event.toolUseId}`);
        recording.handlers.toolResult(event);
      },
    });
    bus.onCoreRequests({
      toolPermissionRequested: async (request) => {
        // 处理器的同步段就是「上架卡片 / 进入工具阶段」——它必须随帧同步跑
        observed.push(`toolPermissionRequested:${request.toolUseId}`);
        return { behavior: 'allow' };
      },
      userChoice: async () => ({ kind: 'permission', index: 0, reply: null }),
      crossWorkspaceAgentRequested: async () => ({ error: 'not supported' }),
      crossWorkspaceTransferRequested: async () => ({ error: 'not supported' }),
      crossWorkspaceRemoteBashRequested: async () => ({ error: 'not supported' }),
    });
    channel.handshake();

    // 三帧在同一个同步调用栈里派发：等价于 Core 把它们写进同一个 chunk
    channel.push([
      {
        kind: 'request',
        id: 7,
        request: {
          type: 'toolPermissionRequested',
          sessionId: 's1',
          toolUseId: 'call_1',
          toolName: 'Bash',
          permResult: { behavior: 'allow' },
          displayArgs: { command: 'ls' },
          agentMode: 'auto',
        },
      },
      { kind: 'event', event: { type: 'toolCall', sessionId: 's1', toolUseId: 'call_1', toolName: 'Bash', messageUuid: 'uuid_1' } },
      {
        kind: 'event',
        event: { type: 'toolResult', sessionId: 's1', toolUseId: 'call_1', toolName: 'Bash', output: 'ok', status: 'success' },
      },
    ]);

    check(
      'RT-1 同 chunk 内 request 的处理器同步启动，先于后续 event 帧派发'
        + `（实际顺序：${observed.join(' → ')}）`,
      observed.join(',') ===
        'toolPermissionRequested:call_1,toolCall:call_1,toolResult:call_1',
    );

    // 应答仍异步回写、仍带回原 id
    const responseFrame = await waitForValue(
      () => channel.sent().find((frame) => frame.kind === 'response' && frame.id === 7),
      500,
    );
    check(
      'RT-1 request 的应答仍按原 id 异步回写（ok:true）',
      responseFrame !== null &&
        responseFrame.kind === 'response' &&
        responseFrame.ok === true &&
        JSON.stringify(responseFrame.result) === JSON.stringify({ behavior: 'allow' }),
    );

    // event → request → event：request 的同步段夹在两个事件之间，不被挪到最前或最后
    observed.length = 0;
    channel.push([
      { kind: 'event', event: { type: 'toolCall', sessionId: 's2', toolUseId: 'call_2', toolName: 'Bash', messageUuid: 'uuid_2' } },
      {
        kind: 'request',
        id: 8,
        request: {
          type: 'toolPermissionRequested',
          sessionId: 's2',
          toolUseId: 'call_2',
          toolName: 'Bash',
          permResult: { behavior: 'allow' },
          displayArgs: { command: 'pwd' },
          agentMode: 'auto',
        },
      },
      {
        kind: 'event',
        event: { type: 'toolResult', sessionId: 's2', toolUseId: 'call_2', toolName: 'Bash', output: 'ok', status: 'success' },
      },
    ]);
    check(
      'RT-2 event → request → event 的时序不重排'
        + `（实际顺序：${observed.join(' → ')}）`,
      observed.join(',') ===
        'toolCall:call_2,toolPermissionRequested:call_2,toolResult:call_2',
    );

    // 同步启动不能改坏异常路径：处理器同步抛错仍回 ok:false，且不冒泡到帧派发
    // （冒泡会被 `FrameDecoder` 误报成 malformed frame，让对端一直等）。
    const throwing = createManualChannel();
    const throwingBus = createCoreChannelBus(throwing.transport, () => undefined);
    const throwingRecording = createRecordingCoreEventHandlers();
    throwingBus.onCoreEvents(throwingRecording.handlers);
    throwingBus.onCoreRequests({
      toolPermissionRequested: () => {
        throw new Error('boom from handler');
      },
      userChoice: async () => ({ kind: 'permission', index: 0, reply: null }),
      crossWorkspaceAgentRequested: async () => ({ error: 'not supported' }),
      crossWorkspaceTransferRequested: async () => ({ error: 'not supported' }),
      crossWorkspaceRemoteBashRequested: async () => ({ error: 'not supported' }),
    });
    throwing.handshake();
    let dispatchThrew = false;
    try {
      throwing.push([
        {
          kind: 'request',
          id: 9,
          request: {
            type: 'toolPermissionRequested',
            sessionId: 's3',
            toolUseId: 'call_3',
            toolName: 'Bash',
            permResult: { behavior: 'allow' },
            displayArgs: { command: 'ls' },
            agentMode: 'auto',
          },
        },
        { kind: 'event', event: { type: 'toolCall', sessionId: 's3', toolUseId: 'call_3', toolName: 'Bash', messageUuid: 'uuid_3' } },
      ]);
    } catch {
      dispatchThrew = true;
    }
    const failedResponse = await waitForValue(
      () => throwing.sent().find((frame) => frame.kind === 'response' && frame.id === 9),
      500,
    );
    check(
      '处理器同步抛错仍回 ok:false，且异常不冒泡到帧派发',
      !dispatchThrew &&
        failedResponse !== null &&
        failedResponse.kind === 'response' &&
        failedResponse.ok === false &&
        failedResponse.error.includes('boom from handler'),
    );
    // 同一 chunk 里后续的 event 帧照常派发（抛错不掐断通道）
    check(
      '处理器抛错后同 chunk 的后续 event 帧照常派发',
      throwingRecording.count('toolCall') === 1,
    );
    await throwingBus.shutdown();

    await bus.shutdown();
  }

  // ---------- 崩溃重启：连接态事件与会话重放 ----------
  {
    const core = createFakeCore({ exitOnAbort: true });
    core.bus.emitToCore({
      type: 'hostEnvironmentProvided',
      extensionPath: 'D:/app',
      logToConsole: true,
      configDirName: CONFIG_DIR_NAME,
      settings: emptySettingsSnapshot(),
      mcpServers: [],
      crossWorkspaceAgent: false,
      crossWorkspaceTransfer: false,
      crossWorkspaceRemoteBash: false,
    });
    core.bus.emitToCore({ type: 'conversationOpened', sessionId: 's1' });
    await core.bus.whenReady();
    const readyBefore = core.readyCount();

    core.bus.emitToCore({ type: 'abortRequested', sessionId: 's1' });
    check(
      'core crash triggers a restart and a new handshake',
      await waitFor(() => core.readyCount() > readyBefore),
    );
    check('unexpected exit is reported as not expected', core.exitCount() >= 1);
    check(
      'connection-scoped events are replayed after restart',
      await waitFor(() => {
        const messages = logMessages(core.recording);
        return (
          messages.filter((message) => message === 'ui:hostEnvironmentProvided').length >= 2
        );
      }),
    );
    check(
      'open sessions are replayed after restart',
      await waitFor(
        () => logMessages(core.recording).filter((m) => m === 'ui:conversationOpened').length >= 2,
      ),
    );
    await core.bus.shutdown();
  }

  // ---------- 重启次数超限 ----------
  {
    const core = createFakeCore({ crashOnStart: true });
    check(
      'restart limit stops retrying and reports fatal',
      await waitFor(() => core.fatal() !== null, 8_000),
    );
    check('fatal is not ready', !core.bus.isReady());
    await core.bus.shutdown();
  }

  // ---------- spawn 失败（不存在的可执行文件）：必须报 fatal，而不是静默卡死 ----------
  {
    let fatal: Error | null = null;
    const bus = createStandaloneCoreBus({
      binaryPath: path.join(repoRoot(), 'no', 'such', 'core-binary-xyz'),
      spawnArgs: ['stdio'],
      log: () => undefined,
      restartPolicy: FAST_RESTART,
      shutdownTimeoutMs: 1_000,
    });
    bus.onCoreEvents(createRecordingCoreEventHandlers().handlers);
    bus.onFatal((error) => {
      fatal = error;
    });
    check(
      'spawn failure eventually reports fatal',
      await waitFor(() => fatal !== null, 8_000),
    );
    check('spawn failure never becomes ready', !bus.isReady());
    await bus.shutdown();
  }

  // ---------- 握手超时（Core 不回复 ready）：必须报 fatal，而不是永远排队 ----------
  {
    const core = createFakeCore({ neverReady: true }, { handshakeTimeoutMs: 150 });
    check(
      'handshake timeout eventually reports fatal',
      await waitFor(() => core.fatal() !== null, 8_000),
    );
    check('handshake timeout never becomes ready', !core.bus.isReady());
    await core.bus.shutdown();
  }

  // ---------- 真实 Rust 产物冒烟（产物缺失时跳过）----------
  {
    const coreDir = corePlatformDir(process.platform, process.arch);
    const binaryPath = coreDir
      ? path.resolve(repoRoot(), 'resources', CORE_RESOURCE_DIR, coreDir, coreBinaryFileName(process.platform))
      : null;
    if (!binaryPath || !fs.existsSync(binaryPath)) {
      markSkipped('real-core smoke：宿主平台 Core 产物缺失（npm run build:core:host）');
    } else {
      const recording = createRecordingCoreEventHandlers();
      const bus = createStandaloneCoreBus({
        binaryPath,
        spawnArgs: ['stdio'],
        log: () => undefined,
        shutdownTimeoutMs: 2_000,
      });
      bus.onCoreEvents(recording.handlers);
      bus.onCoreRequests({
        toolPermissionRequested: async () => ({ behavior: 'allow' }),
        userChoice: async () => ({ kind: 'permission', index: 0, reply: null }),
        crossWorkspaceAgentRequested: async () => ({ error: 'not supported' }),
    crossWorkspaceTransferRequested: async () => ({ error: 'not supported' }),
    crossWorkspaceRemoteBashRequested: async () => ({ error: 'not supported' }),
      });
      bus.emitToCore({
        type: 'hostEnvironmentProvided',
        extensionPath: repoRoot(),
        logToConsole: false,
        configDirName: CONFIG_DIR_NAME,
        settings: emptySettingsSnapshot(),
        mcpServers: [],
        crossWorkspaceAgent: false,
        crossWorkspaceTransfer: false,
        crossWorkspaceRemoteBash: false,
      });
      await bus.whenReady();
      check('real core handshake reaches ready', bus.isReady());
      check(
        'real core answers hostEnvironmentProvided with a log event',
        await waitFor(() =>
          recording.received('log').some((event) => event.message.startsWith('Standalone Core ready')),
        ),
      );
      await bus.shutdown();
      check('real core exits on shutdown', !bus.isReady());
    }
  }

  // ---------- 背压：突发帧不丢、不乱序 ----------
  {
    const core = createFakeCore();
    await core.bus.whenReady();
    const COUNT = 500;
    for (let i = 0; i < COUNT; i += 1) {
      core.bus.emitToCore({ type: 'compactRequested', sessionId: `s${i}` });
    }
    const expected = Array.from({ length: COUNT }, (_, index) => `seq:s${index}`);
    check(
      'a burst of frames is delivered in order without loss',
      await waitFor(() => {
        const seq = logMessages(core.recording).filter((message) => message.startsWith('seq:'));
        return seq.length === COUNT && seq.every((message, index) => message === expected[index]);
      }, 15_000),
    );
    await core.bus.shutdown();
  }

  // ---------- 隔离：一个实例的 Core 崩溃不影响另一个 ----------
  {
    const first = createFakeCore({ exitOnAbort: true });
    const second = createFakeCore();
    await first.bus.whenReady();
    await second.bus.whenReady();
    first.bus.emitToCore({ type: 'abortRequested', sessionId: 's1' });
    check(
      'the crashed instance restarts on its own',
      await waitFor(() => first.readyCount() > 1),
    );
    check(
      'the other instance stays untouched',
      second.bus.isReady() && second.exitCount() === 0,
    );
    await first.bus.shutdown();
    await second.bus.shutdown();
  }

  // ---------- 关闭 ----------
  {
    const core = createFakeCore();
    await core.bus.whenReady();
    let expected: boolean | null = null;
    core.bus.onExit((info) => {
      expected = info.expected;
    });
    await core.bus.shutdown();
    check('shutdown exits the process with expected=true', expected === true);
    check('shutdown leaves the bus not ready', !core.bus.isReady());
  }

  // ---------- 宿主退出：结束 Core 子进程（缺陷 orphan-core-processes-after-host-exit） ----------
  {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'core-host-exit-'));
    const pidFile = path.join(dir, 'core.pid');
    // 假 Core 故意不读 stdin 并用定时器保活：宿主退出钩子是唯一能结束它的路径。
    const fakeCore = `
      require('fs').writeFileSync(${JSON.stringify(pidFile)}, String(process.pid));
      setInterval(() => {}, 1000);
    `;
    const bus = createStandaloneCoreBus({
      binaryPath: process.execPath,
      spawnArgs: ['-e', fakeCore],
      log: () => undefined,
    });
    const pid = await waitForPidFile(pidFile, 3_000);
    // 模拟宿主进程退出：真实退出时 Node 会触发 'exit'，这里手动 emit 触发同一组钩子。
    (process as unknown as { emit(event: string, code: number): boolean }).emit('exit', 0);
    await new Promise((resolve) => setTimeout(resolve, 500));
    const aliveAfterHostExit = pid !== null && processAlive(pid);
    await bus.shutdown();
    if (pid !== null && processAlive(pid)) process.kill(pid, 'SIGKILL');
    fs.rmSync(dir, { recursive: true, force: true });

    check('宿主进程退出时结束 Core 子进程', pid !== null && !aliveAfterHostExit);
  }

  // ---------- 默认关闭等待上限：不响应 shutdown 的 Core 不能拖住 deactivate ----------
  {
    const started = Date.now();
    const bus = createStandaloneCoreBus({
      binaryPath: process.execPath,
      // 不读 stdin、不退出：模拟卡在退出清理里的 Core
      spawnArgs: ['-e', 'setInterval(() => {}, 1000)'],
      log: () => undefined,
    });
    await bus.shutdown();
    const elapsed = Date.now() - started;
    check('默认关闭等待上限不超过 2 秒', elapsed < 3_000);
  }

  finish();
}

runTests('standalone-bus', run);
