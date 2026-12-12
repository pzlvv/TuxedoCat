/**
 * src/host/ui/webviewMessageHandler.ts - WebView 消息处理
 * 接收和处理来自 webview 的所有消息
 */
import type { UIHost } from '../UIHost.js';
import { cancelTransfersForSession } from '../workspaceTransfer.js';
import { fetch as undiciFetch } from 'undici';
import { logger } from '../../shared/Logger.js';
import { getProbeDispatcher } from '../../shared/llm/httpDispatcher.js';
import { joinV1Path } from '../../shared/llm/urlJoin.js';
import {
  apiTypeRegistry,
  type ApiTypeDefinition,
  type ApiTypeProbeRequest,
  type ProbeVerdict,
} from '../../shared/llm/apiTypes/index.js';
import { buildEditDiffHunks } from '../../shared/utils/editDiff.js';
import { buildReplayMessageData } from '../../shared/utils/replayMessages.js';
import { buildUserContent, extractUserContent } from '../../shared/utils/contentBlocks.js';
import type { ApiType, ModelLimitFacts, ModelTokenLimits } from '../../shared/utils/modelConfig.js';
import { readModelContextFromEntry, resolveModelLimitFacts } from '../../shared/utils/modelConfig.js';
import { providerKeyFromBaseURL } from '../../shared/utils/providerKey.js';
import { getSessionWorkspace, setSessionWorkspace } from '../../shared/history/Config.js';
import { getSettingsStore } from '../SettingsStore.js';
import { modelRefOf, sameModelRef, type ModelRef } from '../../shared/llm/modelRef.js';
import { getConversationModelRef } from '../../shared/history/Conversation.js';
import { userChoiceQueue, type UserChoiceResult } from '../../shared/UserChoiceQueue.js';
import type {
  HostToWebviewMessage,
  HostToWebviewMessageWithoutSessionId,
  SendMessagePayload,
  WebviewMessage,
  WebviewToHostMessage,
} from '../webviewMessages.js';
import type {
  SessionRuntimeState,
  UiEvent,
  WorkViewPublishResult,
  WorkViewPublishState,
} from '../../shared/AssistantEventBus.js';
import { requireEventBus } from '../../shared/AssistantEventBus.js';
import type { UserChoiceManager } from './userChoice.js';
import type { LLMConfigPanelTrigger, QueuedMessageState } from './ports.js';
import type { ConversationLoadedExtra } from '../conversationPayload.js';
import {
  loadConversationForHost,
  loadConversationListForHost,
  readUiLanguage,
  readUiFontSize,
  readUiThinkingAnimation,
  requestBalance,
  requestCompactArchive,
  requestConversationSpaces,
  requestFlushSession,
  requestMcpServers,
  requestSessionTodos,
  requestSkills,
  requestSmartNaming,
  requestStorageCapabilities,
  requestWorkViewPublish,
  requestWorkViewPublishState,
} from '../coreFacts.js';
import { applyLlmConfigSave } from '../llmConfigSave.js';
import { sameMcpEnabledList } from '../../shared/utils/mcpList.js';
import { resolveMachineName, workspaceMentionCandidates } from '../workspaceIdentity.js';
import { hostname as osHostname } from 'os';
import {
  readActiveModelRef,
  readDefaultAgentMode,
  readDefaultThinkingEffort,
  readDefaultWebSearch,
  readLlmConfigPanelPayload,
  resolveModelRef,
} from '../settingsRead.js';
// 挂载代理部署（specs/051 FR-003 / FR-004）：编排与闸门都在 host 侧，webview 只渲染状态
import { MountProxyGate, type BlockedAction } from '../mountProxyGate.js';
import { auditLine, beginDeploy, deployWithCredential, type MountProxyTarget } from '../mountProxyInstall.js';
import { CORE_MOUNT_PROXY_DIR, CORE_MOUNT_PROXY_NAME } from '../../config/project.js';

/**
 * 自动获取模型时，协议探测的并发上限（按「模型」计，每个模型内部再并发 3 个协议）。
 * 实测 37 模型：并发 6 → 5.4s，并发 10 → 3.3s；再往上收益递减且更容易触发网关限流。
 */
const API_TYPE_PROBE_CONCURRENCY = 10;
/** 单次协议探测请求的超时时间（含重试的总时长上限） */
const API_TYPE_PROBE_TIMEOUT_MS = 10_000;
/** 协议探测的最大重试次数（限流 / 瞬时故障时） */
const API_TYPE_PROBE_MAX_RETRIES = 2;
/** 协议探测重试的退避基数（第 n 次重试等待 n × 该值） */
const API_TYPE_PROBE_RETRY_BASE_DELAY_MS = 500;
/** 协议探测重试的最大等待时间（同时约束 Retry-After） */
const API_TYPE_PROBE_MAX_RETRY_DELAY_MS = 5_000;
/** 需要重试的探测状态码：限流 + 瞬时故障 */
const API_TYPE_PROBE_RETRYABLE_STATUS = new Set([429, 502, 503, 504]);

/** 一次提交请求（specs/059 FR-001 的两段式的第一段） */
type SubmitMessage = Extract<WebviewToHostMessage, { type: 'submitMessage' }>;

/**
 * 提交请求 → 消息载荷：只剥掉两段式专用的 `submitId`，其余字段逐字保留。
 *
 * 写成显式字段表而不是解构 + rest：落盘与闸门比对的是同一份形状，多带字段（`type` /
 * `submitId`）会让 `UiEvent.userMessageSubmitted` 的契约面出现不该有的成员。
 */
function toSendMessagePayload(submit: SubmitMessage): SendMessagePayload {
  return {
    sessionId: submit.sessionId,
    content: submit.content,
    images: submit.images,
    filePath: submit.filePath,
    fileHidden: submit.fileHidden,
    selectedLines: submit.selectedLines,
    agentMode: submit.agentMode,
    thinkingMode: submit.thinkingMode,
    webSearch: submit.webSearch,
    model: submit.model,
    provider: submit.provider,
    storage: submit.storage,
  };
}

/** 被拦下的待续动作归属的会话（能力重查按它路由到正确的 Core） */
function blockedSessionId(action: BlockedAction | null): string | undefined {
  if (!action) return undefined;
  return action.kind === 'message' ? action.payload.sessionId : action.sessionId;
}

/**
 * 一次用户消息提交的裁决（specs/059 FR-002）：三态互斥，分派点必须穷尽。
 *
 * - `send`：能力当下可用，或该会话不是 `isolated` 归属——受理。
 * - `needsDeploy`：`isolated` 归属且当下建不了视图、但装代理可能解决——弹确认框。
 * - `reject`：能力不可用且**不可部署**，说明入口本就不该渲染，属接线错误——
 *   带 Core 的 `reason` 拒绝，不静默放行（铁律 1「不过度 fallback」）。
 */
type MountProxyVerdict =
  | { kind: 'send' }
  | { kind: 'needsDeploy' }
  | { kind: 'reject'; reason: string };

/**
 * 分发表登记器：按消息 type 收窄载荷类型。
 *
 * `Extract<WebviewToHostMessage, { type: T }>` 让每个处理器只见到自己那条消息的
 * 精确形状；收窄后的函数不能直接赋给「接受全联合」的表项（参数逆变），
 * 因此在运行时分发只可能以同 type 消息调用的保证下，收敛为这一处受控断言。
 */
function entry<T extends WebviewToHostMessage['type']>(
  type: T,
  handler: (msg: Extract<WebviewToHostMessage, { type: T }>, ctx: WebviewRequestContext) => Promise<void> | void,
): [string, (msg: WebviewToHostMessage, ctx: WebviewRequestContext) => Promise<void> | void] {
  return [type, handler as (msg: WebviewToHostMessage, ctx: WebviewRequestContext) => Promise<void> | void];
}

/**
 * WebviewMessageHandler - 处理 webview 发来的各类消息
 */

/**
 * 返回新会话的默认标题。
 *
 * 约定：extension 侧不关心界面语言，统一返回空字符串作为"未命名"标记，
 * 由 webview 侧在收到空标题时根据 VS Code 界面语言进行本地化翻译。
 */
function defaultTitle(): string {
  return '';
}


/** 按并发上限执行异步任务，结果顺序与输入一致 */
async function mapWithConcurrency<T, R>(
  items: T[],
  limit: number,
  worker: (item: T) => Promise<R>,
): Promise<R[]> {
  const results: R[] = new Array(items.length);
  if (items.length === 0) return results;
  let nextIndex = 0;
  const runners = Array.from({ length: Math.min(Math.max(1, limit), items.length) }, async () => {
    while (true) {
      const index = nextIndex++;
      if (index >= items.length) return;
      results[index] = await worker(items[index]);
    }
  });
  await Promise.all(runners);
  return results;
}
/**
 * 一次 webview 消息的发送上下文。
 *
 * `sender` 标识消息来自哪个对话视图（宿主已把平台对象包成句柄）：
 * - 多视图宿主（Electron）：按来源视图直发回包（预热视图等非活动视图也能收到）；
 * - 单视图宿主（VS Code）：没有 sender 概念，恒为 `null`，按默认路由回包；
 * - 宿主主动触发（非 webview 请求，如视图加载完成时的初始化推送）：也传 `null`。
 */
export interface WebviewRequestContext {
  sender: import('../UIHost.js').WebviewViewHandle | null;
}

/** 缺省上下文：单视图宿主 / 宿主主动推送 */
const DEFAULT_REQUEST_CONTEXT: WebviewRequestContext = { sender: null };

export class WebviewMessageHandler {
  private host: UIHost;
  /**
   * 在途的对话空间统计请求。
   *
   * 统计在 Standalone 下是 core 的一次**全目录树扫描**，而 core 的帧循环是顺序处理：
   * 并发请求会把后续所有帧（含清空 / 移除的完成回执）压在队列后面，UI 表现为
   * 「删除中」卡住数分钟。webview 端可能瞬时产生大量统计请求（回执触发的自动刷新
   * 叠加多视图），这里把在途请求合并成一次——后到者共享首次请求的回复。
   */
  private inFlightSpacesRequest: Promise<void> | null = null;
  /** WebViewUI 端口（阶段 4 正式化；当前由宿主注入） */
  uiPort?: {
    openSpinDesign(): Promise<void>;
    refreshConversations(): Promise<void>;
    noteSessionActivity(sessionId: string): void;
    /** 打开 LLM 配置面板（core 给配置，WebViewUI 组装 wire message） */
    showLLMConfigPanel(trigger: LLMConfigPanelTrigger, sessionId: string | null): Promise<void>;
    /** 最近一次会话运行时状态快照（Standalone 下拉取不能用进程内 sessionRuntime） */
    getSessionRuntimeStatesSnapshot(): readonly SessionRuntimeState[];
    /** 该会话自己的查询是否在跑（`conversationLoaded.hasActiveQuery` 的来源） */
    isQueryActive(sessionId: string): boolean;
    /** 登记 / 清除该会话的排队项（`null` = 清除） */
    onQueuedMessage(sessionId: string, queued: QueuedMessageState | null): void;
  };
  private postToWebview: (sessionId: string, message: HostToWebviewMessageWithoutSessionId) => void;
  private postConversationLoaded: (sessionId: string, conversation: any, extra: ConversationLoadedExtra) => void;
  private setTitle: (sessionID: string, title: string) => void;
  private userChoiceManager: UserChoiceManager;
  /** 用户响应 user choice 后的回调（宿主侧用于刷新侧栏流水灯状态） */
  private onUserChoiceResponded?: (sessionId: string) => void;
  /** loadConversation 的单调递增序号：并发切换会话时丢弃过期加载结果 */
  private loadConversationSeq = 0;
  /**
   * UI 侧维护的「最近一次成功加载/新建」会话 ID（原 core 的 activeSessionId）。
   * 「哪个会话在前台」是 UI 自己的状态，core 不感知（docs/architecture/principles.md 第 7 节）。
   * 空闲巡检（宿主层 ConversationManager）需要时通过注入的 provider 查询。
   */
  private trackedActiveSessionId: string | undefined;
  /**
   * 宿主同步的「已打开会话」集合（多视图宿主注入；未注入 = 单视图宿主）。
   * open 与 active 是两个概念：多视图下可以同时 open 多个会话，只有一个是 active/selected；
   * UserChoiceQueue 用 `isSessionOpen` 判定请求能否投递到该会话自己的视图里。
   */
  private openSessionIds: Set<string> | null = null;

  /** 消息类型 -> 处理器分发表（构造函数中构建一次） */
  private messageHandlers: Map<string, (msg: WebviewToHostMessage, ctx: WebviewRequestContext) => Promise<void> | void>;

  /**
   * Overlay 部署闸门（specs/051 FR-003 / FR-004）。
   *
   * 懒建：只在第一次真的需要部署时构造（闸门要绑当前安装落点与目标主机）。
   * `null` 表示从未触发过部署。
   */
  private mountProxyGate: MountProxyGate | null = null;

  /**
   * 本次部署的目标（拦截消息时解析，见 `blockMessageForMountProxyAsync`）。
   *
   * 缓存而不是每次重解析：确认框显示的主机名与实际安装的机器必须是同一台。
   */
  private mountProxyTarget: MountProxyTarget | null = null;


  constructor(deps: {
    host: UIHost;
    postToWebview: (sessionId: string, message: HostToWebviewMessageWithoutSessionId) => void;
    postConversationLoaded: (sessionId: string, conversation: any, extra: ConversationLoadedExtra) => void;
    setTitle: (sessionID: string, title: string) => void;
    userChoiceManager: UserChoiceManager;
    onUserChoiceResponded?: (sessionId: string) => void;
  }) {
    this.host = deps.host;
    this.postToWebview = deps.postToWebview;
    this.postConversationLoaded = deps.postConversationLoaded;
    this.setTitle = deps.setTitle;
    this.userChoiceManager = deps.userChoiceManager;
    this.onUserChoiceResponded = deps.onUserChoiceResponded;
    this.messageHandlers = this.buildMessageHandlers();
  }

  /**
   * UI → core：把 webview 协议消息翻译成 UiEvent 发到总线。
   * 本 handler 只做「解析 + 翻译」：改 core 状态的请求发 UiEvent，
   * 写 settings.json 经 UIHost（core 只读不写，见 `docs/architecture/host-ui-modules.md` 第 3 节）。
   */
  private emitUiEvent(event: UiEvent): Promise<void> {
    if (event.type === 'abortRequested') {
      // abort 的 UiEvent 必经宿主中转：先取消该会话进行中的跨工作区传输，
      // 传输执行器以「已取消」收尾请求，Core 侧按工具被中止收敛（specs/028 FR-007）
      cancelTransfersForSession(event.sessionId);
    }
    requireEventBus().emitToCore(event);
    return Promise.resolve();
  }

  /** 当前活跃会话 ID（UI 自己维护的状态；宿主 abort 判定 / MCP 面板使用） */
  getActiveSessionId(): string | undefined {
    return this.trackedActiveSessionId;
  }

  /**
   * 宿主切换前台会话时同步「当前活跃会话」。
   *
   * 多视图宿主（Electron）里切到**已经打开**的视图不会再走 `loadConversation` /
   * `startNewConversation`，必须由宿主在活动视图变化时显式同步，否则
   * `trackedActiveSessionId` 会停在旧视图，导致按会话解析的数据（project skills /
   * MCP 启用列表）取到别的标签页的工作目录。
   */
  setActiveSessionId(sessionId: string | undefined): void {
    this.trackedActiveSessionId = sessionId || undefined;
  }

  /**
   * 宿主同步「已打开会话视图」集合（多视图宿主；视图创建 / 销毁 / LRU 淘汰时调用）。
   *
   * 单视图宿主（VS Code）不调用本方法，`isSessionOpen` 退化为 open == active。
   */
  setOpenSessions(sessionIds: string[]): void {
    this.openSessionIds = new Set(sessionIds);
  }

  /**
   * 该会话是否处于 open 状态（UserChoiceQueue 的投递判定）。
   *
   * - 多视图宿主（Electron）：有聊天视图即 open（可以多个，只有一个 active/selected）
   * - 单视图宿主（VS Code）：open == active == 当前 webview 里显示的会话
   */
  isSessionOpen(sessionId: string): boolean {
    if (this.openSessionIds) {
      return this.openSessionIds.has(sessionId);
    }
    return this.trackedActiveSessionId === sessionId;
  }

  /**
   * 会话被关闭 / 删除：清除 UI 侧维护的 tracked active session
   * （该会话已卸内存，不再被视为前台会话）。
   */
  dropTrackedSession(sessionId: string): void {
    if (this.trackedActiveSessionId === sessionId) {
      this.trackedActiveSessionId = undefined;
    }
  }

  /**
   * 构建消息类型 -> 处理器的分发表。
   * 大多数处理器直接接收消息对象；少数不使用消息参数的处理器
   * （requestSkills / openSpinDesign / requestSettingsDefaults /
   * requestConversationSpaces / getConversations）包装为忽略参数的形式；
   * debugLog 是同步日志分支，包一层同步 lambda。
   */
  private buildMessageHandlers(): Map<string, (msg: WebviewToHostMessage, ctx: WebviewRequestContext) => Promise<void> | void> {
    return new Map<string, (msg: WebviewToHostMessage, ctx: WebviewRequestContext) => Promise<void> | void>([
      // ===== 纯宿主操作（留在 handler 内直接调 UIHost，见 ``docs/architecture/events.md` 第 2.3 节保留清单）=====
      entry('openFile', (msg, ctx) => this.handleOpenFile(msg, ctx)),
      entry('requestToolMeta', (msg) => this.handleRequestToolMeta(msg)),
      entry('showVirtualDocument', (msg) => this.handleShowVirtualDocument(msg)),
      entry('openMermaidPreview', (msg) => this.handleOpenMermaidPreview(msg)),
      entry('openSpinDesign', () => this.handleOpenSpinDesign()),
      entry('openUrl', (msg) => this.handleOpenUrl(msg)),
      entry('debugLog', async (msg) => {
        // 来自 webview 的诊断日志
        this.log(`[Webview Debug] ${(msg as { message?: string }).message ?? ''}`);
      }),

      // ===== 无副作用查询（直接调 core 查询函数并回推）=====
      entry('requestModels', () => this.handleRequestModels()),
      entry('fetchProviderModels', (msg) => this.handleFetchProviderModels(msg)),
      entry('detectProviderModelApiTypes', (msg) => this.handleDetectProviderModelApiTypes(msg)),
      entry('requestLLMConfig', (msg) => this.handleRequestLLMConfig(msg)),
      entry('requestSettingsDefaults', () => this.handleRequestSettingsDefaults()),
      entry('requestSkills', (_msg, ctx) => this.handleRequestSkills(ctx)),
      entry('requestWorkspaces', (_msg, ctx) => this.handleRequestWorkspaces(ctx)),
      entry('requestConversationSpaces', () => this.handleRequestConversationSpaces()),
      // 会话 Todo 清单：core 持有事实，视图切换 / 重挂载时拉一次（按来源回包）
      entry('requestSessionTodos', (msg, ctx) => this.handleRequestSessionTodos(msg, ctx)),
      entry('requestMcpServers', (msg) => this.handleRequestMcpServers(msg)),
      entry('requestStorageCapabilities', (_msg, ctx) => this.handleRequestStorageCapabilities(ctx.sender)),
      // Overlay 发布（specs/065）：状态与发布都按会话路由到 Core，宿主不计算 git 事实。
      entry('requestWorkViewPublishState', (msg) => this.handleRequestWorkViewPublishState(msg.sessionId)),
      entry('publishWorkViewBranch', (msg) => this.handlePublishWorkViewBranch(msg.sessionId, msg.branch)),
      entry('getConversations', () => this.handleGetConversations()),
      // 会话运行时状态全量快照：状态流只在「变化」时推，视图创建 / 激活不会补发，
      // 新视图会错过广播；webview 启动 / 切到单视图时主动拉一次（按来源回包）。
      entry('requestSessionRuntimeStates', (_msg, ctx) => this.pushSessionRuntimeStates(ctx.sender)),

      // ===== 环境查询（按来源视图直发回包；此前由两宿主在消息入口各自拦截实现）=====
      entry('requestTheme', (_msg, ctx) => {
        // sender 为 null（单视图宿主 / 宿主主动推送）时广播语义，由 UIHost 实现决定；
        // 指定句柄时只发该视图（Electron 多视图下预热视图也能收到回包）。
        this.host.onThemeChanged(ctx.sender);
      }),
      entry('requestContextLimit', (msg, ctx) => this.pushContextLimit(ctx.sender, modelRefOf(msg.provider, msg.model))),

      // ===== 请求响应 / 显示 =====
      entry('respondUserChoice', (msg) => this.handleRespondUserChoice(msg)),
      entry('expandCompact', (msg) => this.handleExpandCompact(msg)),
      entry('rollbackEdit', (msg) => this.emitUiEvent({ type: 'editRolledBack', sessionId: msg.sessionId, toolUseId: msg.toolUseId, direction: msg.direction, filePath: msg.filePath })),
      // 对话级回退（specs/039）：截断与文件恢复都在 core，宿主只转目标节点 id
      entry('rewindConversation', (msg) => this.emitUiEvent({ type: 'conversationRewound', sessionId: msg.sessionId, targetUuid: msg.targetUuid })),

      // ===== 消息 / 压缩 / 中止（UiEvent 翻译）=====
      entry('requestCompress', (msg) => this.emitUiEvent({ type: 'compactRequested', sessionId: msg.sessionId })),
      entry('sendMessage', (msg) => this.handleUserMessage(msg)),
      // once 通知上的重跑入口（specs/036 FR-003 / US-2）：LLM 失败的「重试」与用户
      // 中断的「继续」共用同一条上行，与 sendMessage 同为用户动作，刷新该会话的空闲
      // 关闭计时；翻译与守卫都在 core 侧（忙碌 / spin 丢弃）
      entry('retryQuery', (msg) => {
        this.uiPort?.noteSessionActivity(msg.sessionId);
        return this.emitUiEvent({ type: 'queryRetryRequested', sessionId: msg.sessionId });
      }),
      entry('abort', (msg) => this.handleAbort(msg)),
      entry('backgroundBashTool', (msg) => this.emitUiEvent({ type: 'bashBackgroundRequested', sessionId: msg.sessionId, toolUseId: msg.toolUseId })),
      entry('discardQueuedMessage', (msg) => this.emitUiEvent({ type: 'queuedMessageDiscarded', sessionId: msg.sessionId, uuid: msg.uuid })),

      // ===== 挂载代理部署（specs/051 FR-003 / FR-004 / FR-008；specs/059 FR-002 / FR-007）=====
      // 提交的裁决在 `handleSubmitMessage`：三态裁决是两段式的第一段，不是部署状态机的一步。
      entry('submitMessage', (msg) => this.handleSubmitMessage(msg)),
      entry('conversationSwitchLockChanged', (msg, ctx) => this.handleConversationSwitchLock(msg, ctx)),
      entry('requestMountProxyDeploy', () => this.handleMountProxyDeployRequest()),
      entry('submitMountProxyCredential', (msg) => this.handleMountProxyCredential(msg)),
      entry('showMountProxyManualCommand', () => this.handleMountProxyManualCommand()),
      entry('cancelMountProxyDeploy', () => this.handleMountProxyCancel()),

      // ===== 会话生命周期（UiEvent 翻译）=====
      entry('loadConversation', (msg) => this.handleLoadConversation(msg)),
      entry('startNewConversation', (msg) => this.handleStartNewConversation(msg)),
      // 勾选框在新建对话之后才渲染，用户勾选必须补发一次归属（specs/045 FR-001）
      entry('setConversationStorage', (msg) => this.emitUiEvent({
        type: 'storageChanged',
        sessionId: msg.sessionId,
        storage: msg.storage,
      })),
      entry('deleteConversation', (msg) => this.emitUiEvent({ type: 'conversationDeleted', sessionId: msg.sessionId })),
      entry('renameConversation', (msg) => this.emitUiEvent({ type: 'conversationRenamed', sessionId: msg.sessionId, title: msg.title })),
      entry('updateConversationContext', (msg) => this.handleUpdateConversationContext(msg)),
      entry('clearConversationSpace', (msg) => this.emitUiEvent({ type: 'conversationSpaceCleared', dirName: msg.dirName, mode: msg.mode })),

      // ===== 会话配置（UiEvent 翻译：core 处理并广播 sessionConfigChanged）=====
      entry('setModel', (msg) => this.handleSetModel(msg)),
      entry('setThinkingMode', (msg) => this.emitUiEvent({ type: 'thinkingEffortChanged', sessionId: msg.sessionId, mode: msg.mode })),
      entry('setAgentMode', (msg) => this.emitUiEvent({ type: 'agentModeChanged', sessionId: msg.sessionId, mode: msg.mode })),
      entry('setWebSearch', (msg) => this.emitUiEvent({ type: 'webSearchChanged', sessionId: msg.sessionId, enabled: !!msg.webSearch })),
      entry('setMcpEnabled', (msg) => this.handleSetMcpEnabled(msg)),
      entry('setMcpEnabledList', (msg) => this.handleSetMcpEnabledList(msg)),

      // ===== 其它（UiEvent 翻译）=====
      entry('saveLLMConfig', (msg) => this.handleSaveLLMConfig(msg)),
      entry('requestSmartNaming', (msg) => this.handleRequestSmartNaming(msg)),
    ]);
  }

  /**
   * 按消息类型分发到具体处理器，由 handleWebviewMessage() 统一兜底异常。
   */
  private async dispatchWebviewMessage(message: WebviewToHostMessage, ctx: WebviewRequestContext): Promise<void> {
    logger.info("handleWebviewMessage", `Received from webview: ${message.type}`);

    const handler = this.messageHandlers.get(message.type);
    if (handler) {
      await handler(message, ctx);
    } else {
      logger.warn('webviewMessageHandler', `Unknown message type: ${message.type}`);
    }
  }

  private log(...args: unknown[]): void {
    this.host.log(...args);
  }

  /**
   * 处理来自 webview 的消息
   *
   * `ctx.sender` 标识消息来源视图（多视图宿主传入，单视图宿主 / 宿主主动推送为 null），
   * 需要「按来源回包」的消息（requestTheme / requestContextLimit）依赖它定向投递。
   */
  async handleWebviewMessage(message: unknown, ctx: WebviewRequestContext = DEFAULT_REQUEST_CONTEXT): Promise<void> {
    // 凭据消息在**任何**分支都不记录内容（specs/051 FR-004 第 3 条）：下面 malformed
    // 分支会把 `String(message)` 整条拼进日志，而 `submitMountProxyCredential` 携带明文
    // `secret`。先按 type 判一次，命中就整体替换成占位符——判 type 本身不看 secret。
    const carriesSecret =
      !!message && typeof message === 'object' &&
      (message as { type?: unknown }).type === 'submitMountProxyCredential';
    // wire 数据在运行时无类型：先验「有字符串 type」再按协议窄化（过窄化交分发表）
    if (!message || typeof message !== 'object' || typeof (message as { type?: unknown }).type !== 'string') {
      this.log(
        `[WebviewMessageHandler] Malformed webview message: ` +
          (carriesSecret ? '[redacted: submitMountProxyCredential]' : String(message)),
      );
      return;
    }
    const messageType = (message as { type: string }).type;
    try {
      await this.dispatchWebviewMessage(message as WebviewToHostMessage, ctx);
    } catch (err) {
      // 单条消息处理失败不应变成未处理的 rejection：
      // VS Code 会打印 "rejected promise not handled within 1 second"，
      // 且整条消息链路静默失败、难以定位。
      const detail = err instanceof Error ? (err.stack || err.message) : String(err);
      this.log(
        `[WebviewMessageHandler] handleWebviewMessage failed for type=${messageType}: ` +
          // 凭据消息的异常文本可能被调用栈带出参数值，这里只报「失败 + 错误类名」
          (carriesSecret ? `[redacted: ${err instanceof Error ? err.name : typeof err}]` : detail),
      );
    }
  }

  /**
   * 当前活跃会话 ID（MCP 启用列表是按会话解析的）。
   * 优先使用调用方显式传入的 sessionId（多 webview 宿主下全局 activeSessionId 可能不准）。
   * 未打开工作区 / 尚未进入任何会话时返回 undefined，此时只用全局默认。
   */
  private async getActiveMcpSessionId(preferred?: string): Promise<string | undefined> {
    if (preferred && preferred !== 'undefined') return preferred;
    const sessionId = this.trackedActiveSessionId;
    return sessionId && sessionId !== 'undefined' ? sessionId : undefined;
  }

  /**
   * 读取 mcp.json + 当前会话的启用状态，并合并运行时状态后推送给 webview。
   */
  /**
   * 转发 Core 的文件存储能力（specs/045 FR-001）。
   *
   * 能力由 Core 判断而不是宿主猜平台：Windows 宿主连 Linux 远端 Core 时宿主不是 Linux，
   * 但 Core 是。不可用时带上原因，界面据此不渲染入口——不出现「勾选后静默无效」。
   *
   * **问哪个 Core**：能力是逐 Core 的事实，请求带来源视图所属工作区（`ctx.sender` →
   * `getWorkspaceRefForView`），由 `Client` 路由到那个 Core。不带的话会落到活动连接，
   * 后台预热视图（属于非活动标签页）因此拿到另一个 Core 的答案，勾选框不出现
   * （`specs/defects/prewarm-view-capability-query-hits-wrong-core.md`）。
   *
   * **答给哪个视图**：`sender` 指定句柄时直发该视图。Electron 多视图下请求方不一定是
   * 活动视图（后台预热视图在挂载时就问，等它被切到前台再答会永远错过），走默认路由会让
   * 勾选框在该视图里恒不出现。`sender` 为 null 时走默认路由（单视图宿主）。
   */
  private async handleRequestStorageCapabilities(
    sender: WebviewRequestContext['sender'],
  ): Promise<void> {
    // 视图所属工作区给不出时（单视图宿主 / 宿主主动推送在 native webview 上无句柄）
    // 传 null：Client 落到活动连接，与既有单视图语义一致。
    const viewWorkspacePath = this.host.getWorkspaceRefForView(sender)?.path ?? null;
    const capabilities = await requestStorageCapabilities({ workspacePath: viewWorkspacePath });
    const message: Extract<HostToWebviewMessage, { type: 'setStorageCapabilities' }> = {
      type: 'setStorageCapabilities',
      isolatedWorkView: capabilities.isolatedWorkView,
      // specs/051 FR-001：`mountProxy` 与 `deployable` 是 Core 的事实，宿主原样透传，
      // 不重算、不缓存（重算会让「界面认为可部署、Core 认为不可」两套判据并存）。
      mountProxy: capabilities.mountProxy,
      deployable: capabilities.deployable,
      reason: capabilities.reason,
    };
    if (sender) {
      this.host.sendToWebviewView(sender, message);
    } else {
      this.host.sendToWebview(message);
    }
  }

  /**
   * Overlay 发布状态（specs/065 FR-002）：每次右键都向 Core 取最新事实，宿主不缓存。
   * 失败也回一条 blocked 状态，界面按 reason 显示可读原因。
   */
  private async handleRequestWorkViewPublishState(sessionId: string): Promise<void> {
    let state: WorkViewPublishState;
    try {
      state = await requestWorkViewPublishState(sessionId);
    } catch (error) {
      state = {
        kind: 'blocked',
        reason: 'error',
        message: error instanceof Error ? error.message : String(error),
        baseBranch: null,
        baseCommit: null,
        viewBranch: null,
        viewCommit: null,
        suggestedBranch: null,
        uncommittedChanges: false,
      };
    }
    this.postToWebview(sessionId, { type: 'setWorkViewPublishState', state });
  }

  /**
   * 发布（specs/065 FR-003 / FR-004）：目标分支名由用户给出，Core 原子创建新 ref；
   * 宿主只转发并回传结果，不在本地判 git 成功 / 失败。
   */
  private async handlePublishWorkViewBranch(sessionId: string, branch: string): Promise<void> {
    let result: WorkViewPublishResult;
    try {
      result = await requestWorkViewPublish(sessionId, branch);
    } catch (error) {
      result = {
        ok: false,
        reason: 'error',
        message: error instanceof Error ? error.message : String(error),
        branch: null,
        commit: null,
      };
    }
    this.postToWebview(sessionId, { type: 'setWorkViewPublishResult', result });
  }

  private async handleRequestMcpServers(message: Extract<WebviewToHostMessage, { type: 'requestMcpServers' }>): Promise<void> {
    const sessionId = await this.getActiveMcpSessionId(message?.sessionId);
    this.log(`MCP servers requested (session=${sessionId ?? '-'})`);
    // 只读展示：引用的建立在 core 的会话生命周期（createEngine / restoreConversationEngine
    // → MCPHost.onSessionOpened），面板只是读状态，不再触发 acquire
    await this.pushMcpServers(sessionId);
  }

  /**
   * 组装并推送 MCP 列表：配置（mcp.json）+ 该会话的启用状态 + 运行时状态。
   * 带上 sessionId，webview 据此区分会话，避免异步回推串到其它会话。
   *
   * 公开给 `WebViewUI`：core 广播 `sessionConfigChanged(mcpEnabled)`（MCP 连接/断开
   * 同步完成）时由 UI 侧调用，重新读取运行时状态回推给 webview。
   */
  async pushMcpServers(sessionId?: string): Promise<void> {
    try {
      // 配置、启用状态与运行时状态都是 core 的事实（`coreFacts.requestMcpServers`）：
      // 经 `UiRequest.mcpServersRequested` 向 Core 索取。
      const servers = await requestMcpServers(sessionId);
      this.host.sendToWebview({
        type: 'setMcpServers',
        sessionId,
        servers,
      });
    } catch (err: any) {
      this.log(`[WebviewMessageHandler] Failed to read MCP servers: ${err.message}`);
    }
  }

  /**
   * 打开外部链接（使用系统默认浏览器）
   * webview 中点击 markdown 链接时调用
   */
  private async handleOpenUrl(message: Extract<WebviewToHostMessage, { type: 'openUrl' }>): Promise<void> {
    const url = typeof message.url === 'string' ? message.url : '';
    if (!url) return;
    this.log(`[WebviewMessageHandler] Open URL externally: ${url}`);
    try {
      await this.host.openExternalUrl(url);
    } catch (err) {
      this.log(`[WebviewMessageHandler] Failed to open URL: ${err}`);
    }
  }

  // ===== Overlay 部署闸门（specs/051 FR-003 / FR-004 / FR-008）=====

  /**
   * 判据（specs/051 FR-003 / specs/059 FR-002），两个入口共用同一份实现。
   *
   * 两道条件缺一不可：
   * 1. 该会话的归属是 `isolated`——**关键的收窄**：消息不携带归属时若只看能力，
   *    就会把每个普通会话的首条消息也拦下，那就成了「不勾 Overlay 也要装代理」；
   * 2. `isolatedWorkView === false && deployable === true`——能力当下不可用，但装代理
   *    可能解决它。
   *
   * 「不可部署」不再抛错：specs/059 之后这条判据有两个消费点（提交裁决要回执、已受理
   * 消息的静默复核要丢弃并记日志），抛错会让后者把一次丢弃变成一条未处理异常。
   * 调用方按 `kind` 各自决定表现形式。
   */
  private async mountProxyVerdict(
    sessionId: string,
    storage: 'workspace' | 'isolated',
  ): Promise<MountProxyVerdict> {
    // 归属取自**消息本身**，不读跨消息状态：`setConversationStorage` 与消息上行
    // 是两条独立上行，先后取决于渲染时序，用顺序推归属会让闸门时灵时不灵。
    //
    // 能力按**会话**问：这是「该会话所属 Core 能不能建 Overlay 视图」的判断。落到活动
    // 连接会把别的标签页的能力当成本会话的（本地 Core 恒不可用 → 远端会话被误拦 /
    // 误判接线错误），见 `specs/defects/prewarm-view-capability-query-hits-wrong-core.md`。
    const capabilities = await requestStorageCapabilities({ sessionId });
    if (storage !== 'isolated') return { kind: 'send' };
    if (capabilities.isolatedWorkView) return { kind: 'send' };
    if (!capabilities.deployable) {
      // 两个入口（发消息 / 打开对话）共用这条判据，措辞保持中性不点名入口
      return {
        kind: 'reject',
        reason:
          `会话 ${sessionId} 是 isolated 归属，但 Core 报「不可用且不可部署」（${capabilities.reason}）：`
          + '这是接线错误——入口不应渲染（specs/051 FR-002）',
      };
    }
    return { kind: 'needsDeploy' };
  }

  /**
   * 本次提交是否该被部署闸门拦下（布尔视图，供「打开对话」入口使用）。
   *
   * 打开对话没有提交回执可发，`reject` 在这里仍然是抛错——那是接线错误，宿主侧必须
   * 冒泡成一条明确日志（铁律 1）。
   */
  private async shouldBlockForMountProxy(
    sessionId: string,
    storage: 'workspace' | 'isolated',
  ): Promise<boolean> {
    const verdict = await this.mountProxyVerdict(sessionId, storage);
    if (verdict.kind === 'reject') throw new Error(verdict.reason);
    return verdict.kind === 'needsDeploy';
  }

  /**
   * 拦下一次提交并进入部署确认（FR-003 / FR-009），载荷快照原样留给 `continueBlockedAction`。
   *
   * 目标必须在**拦截时**就确定：确认框要显示目标主机名（四要素之一），而那时用户还
   * 没点「部署」。解析结果缓存在 `mountProxyTarget` 上，后续确认 / 提交凭据复用同一
   * 个目标——中途重新解析会让「确认框显示 A 机、实际装到 B 机」。
   */
  private async blockMessageForMountProxyAsync(submit: SubmitMessage): Promise<void> {
    const sessionId = submit.sessionId;
    const target = await this.host.resolveMountProxyTarget(sessionId);
    if (!target) {
      // Core 说可部署、宿主却给不出目标：接线不一致，直接报错不静默降级（铁律 1）
      throw new Error(
        `会话 ${sessionId} 需要部署挂载代理，但宿主解析不出部署目标` +
          '（远端连接不可用，或会话工作区既非本地 Linux 也非 SSH）',
      );
    }
    this.mountProxyTarget = target;
    const gate = this.ensureMountProxyGate(target.host);
    // 载荷快照原样入闸（specs/059 FR-005）：部署成功后按它继续，不重新采集
    gate.block({ kind: 'message', submitId: submit.submitId, payload: toSendMessagePayload(submit) });
    this.log(`[WebviewMessageHandler] 消息被部署闸门拦下（session=${sessionId}, host=${target.host ?? 'localhost'}）`);
  }

  /**
   * 取或建闸门。
   *
   * 确认框的目标主机名由调用方给（远端场景点名真实主机，FR-009「确认对话框必须点名
   * 主机名」）；本机为 `null`，界面按「不显示该行」处理。
   */
  private ensureMountProxyGate(targetHost: string | null): MountProxyGate {
    if (this.mountProxyGate) return this.mountProxyGate;
    const gate = new MountProxyGate({
      installPath: CORE_MOUNT_PROXY_DIR + '/' + CORE_MOUNT_PROXY_NAME,
      targetHost,
      emit: (state) => this.host.broadcastToWebviews({ type: 'mountProxyDeployState', ...state }),
    });
    this.mountProxyGate = gate;
    return gate;
  }

  /** 用户确认部署（FR-003 → FR-004 第 1 条：先试免密 `sudo -n`） */
  private async handleMountProxyDeployRequest(): Promise<void> {
    const gate = this.mountProxyGate;
    if (!gate) return;
    gate.confirmDeploy();
    const target = this.mountProxyTarget;
    if (!target) {
      // 拦截时已解析并缓存；走到这里说明状态被清过（取消后又点了部署）——报错不猜
      gate.fail('部署目标已失效，请重新发送消息');
      return;
    }
    try {
      const outcome = await beginDeploy({ target });
      await this.applyDeployOutcome(gate, target, outcome);
    } catch (error) {
      gate.fail(error instanceof Error ? error.message : String(error));
    }
  }

  /** 用户提交一次凭据（FR-004 第 3 条：本方法任何日志都不引用 `msg.secret`） */
  private async handleMountProxyCredential(
    message: Extract<WebviewToHostMessage, { type: 'submitMountProxyCredential' }>,
  ): Promise<void> {
    // 本方法**不记录**消息内容（FR-004 第 3 条）。任何断言失败也不得把 secret 拼进错误。
    const gate = this.mountProxyGate;
    if (!gate) return;
    const target = this.mountProxyTarget;
    if (!target) {
      gate.fail('部署目标已失效，请重新发送消息');
      return;
    }
    gate.beginCredentialAttempt();
    try {
      const outcome = await deployWithCredential({ target }, message.method, message.secret);
      await this.applyDeployOutcome(gate, target, outcome);
    } catch (error) {
      // 异常文本可能含命令回显 → 经过一层剔除再进状态（防御性，与 install 层同口径）
      const detail = error instanceof Error ? error.message : String(error);
      gate.fail(detail.includes(message.secret) ? '认证失败' : detail);
    }
  }

  /** 把安装编排的结果翻成闸门状态（FR-004 / FR-008） */
  private async applyDeployOutcome(
    gate: MountProxyGate,
    target: MountProxyTarget,
    outcome: Awaited<ReturnType<typeof beginDeploy>>,
  ): Promise<void> {
    if (outcome.kind === 'installed') {
      // FR-012 审计行：主机名 / 落点 / sha256 / 安装者 uid。写进宿主日志，
      // 不含密码、不含代理内容的其它元数据。uid 取**目标机上**代理回显的真实安装者
      // （不是宿主进程 uid：远端部署时两者是不同账号，Windows 宿主更取不到）
      // ——`specs/defects/mount-proxy-audit-uid-from-host-process`。
      this.log(auditLine({
        targetHost: target.host,
        installPath: `${CORE_MOUNT_PROXY_DIR}/${CORE_MOUNT_PROXY_NAME}`,
        digest: outcome.digest,
        uid: outcome.installerUid,
      }));
      // FR-008：装完**不自己判 ready**，交给 Core 重查能力。按被拦消息的会话问：
      // 部署目标是该会话所属的 Core，重查的必须是同一台机器的能力。
      await this.finishDeployAndContinue(gate);
      return;
    }
    if (outcome.kind === 'needsCredential') {
      gate.requireCredential(outcome.manualCommand);
      return;
    }
    gate.fail(outcome.failure);
  }

  /**
   * 部署就位后的统一收尾（FR-008）：重查能力 → 成功则按原载荷继续，失败则回落闸门。
   *
   * 两条部署通道（免密 / 凭据、手动命令轮询）共用这一处，判据只有一份。重查本身也会失败
   * （Connection 已关、Core 应答出错）：那时**同时**要收两件事——闸门进失败态给用户看，
   * 以及给被拦的提交回一条拒绝回执，否则 webview 的未决提交永远挂起、输入区一直只读
   * （`specs/defects/submit-verdict-lost-on-gate-error.md`）。回执与闸门失败用同一份原因。
   */
  private async finishDeployAndContinue(gate: MountProxyGate): Promise<void> {
    let capabilities: Awaited<ReturnType<typeof requestStorageCapabilities>>;
    try {
      capabilities = await requestStorageCapabilities({
        sessionId: blockedSessionId(gate.peekBlocked()),
      });
    } catch (error) {
      const reason = error instanceof Error ? error.message : String(error);
      this.log(`[WebviewMessageHandler] 部署后重查能力失败：${reason}`);
      gate.fail(reason);
      this.rejectBlockedSubmit(gate, reason);
      return;
    }
    if (!capabilities.isolatedWorkView) {
      const reason = capabilities.reason.length > 0 ? capabilities.reason : '安装完成，但能力仍不可用';
      gate.fail(reason);
      this.rejectBlockedSubmit(gate, reason);
      return;
    }
    gate.succeed();
    await this.continueBlockedAction(gate.takeBlocked());
  }

  /**
   * 给闸门里被拦的**消息类**提交回一条拒绝回执。
   *
   * 只处理 `kind === 'message'`：打开对话的入口没有提交回执可发（`specs/059` 的边界节），
   * 闸门的失败态已经足够让它停在原位置。回执按 `submitId` 作废那一次提交，载体从未被
   * 消费，因此 webview 侧什么都不用回填。
   */
  private rejectBlockedSubmit(gate: MountProxyGate, reason: string): void {
    const blocked = gate.peekBlocked();
    if (blocked && blocked.kind === 'message') {
      this.replySubmitRejected(blocked.submitId, reason);
    }
  }

  /**
   * 部署成功后继续被拦下的动作（FR-008「用户不需要重发」）。
   *
   * 两个入口（发消息 / 打开对话）共用这一处：成功后要做什么由 `kind` 决定，两条部署通道
   * （免密与凭据、手动命令轮询）都走到这里。分开实现会让两条通道的行为各自漂移。
   *
   * 发消息入口按**原载荷**继续（specs/059 FR-005）：载荷是用户按下发送时的快照，
   * 在这期间改过的输入框不会串进来。此时这次提交已经裁定为「可发送」，走的是
   * 已受理消息的上行（`sendMessage`）而不是再提交一次。
   */
  private async continueBlockedAction(action: BlockedAction | null): Promise<void> {
    if (!action) return;
    if (action.kind === 'message') {
      await this.handleUserMessage({ type: 'sendMessage', ...action.payload });
      return;
    }
    // 打开对话：继续走原加载流程。此时闸门会重查能力，必然已就绪（FR-002）
    await this.handleLoadConversation({ type: 'loadConversation', sessionId: action.sessionId });
  }

  /**
   * 用户选择「显示命令自己执行」（FR-004 第 2 条的零密码通道）。
   *
   * 只把命令推给界面、然后轮询落点是否就位：密码全程不经过宿主进程（AC-12），也天然
   * 兼容 `doas` / `pkexec` / 各种 sudo 时间戳策略。
   */
  private async handleMountProxyManualCommand(): Promise<void> {
    const gate = this.mountProxyGate;
    if (!gate) return;
    const target = this.mountProxyTarget;
    if (!target) {
      gate.fail('部署目标已失效，请重新发送消息');
      return;
    }
    gate.showManualCommand(target.manualCommand());
    // 轮询就位：用户在终端跑完后，宿主自己发现并接着重发被拦消息（FR-008）
    const poll = async (): Promise<void> => {
      if (this.mountProxyGate !== gate) return; // 期间被取消 / 换了一轮部署
      if (await target.isInstalled()) {
        // 与 applyDeployOutcome 同一收尾：重查能力 → 成功则继续、失败则闸门 + 拒绝回执
        await this.finishDeployAndContinue(gate);
        return;
      }
      // 每 2 秒看一眼；用户在别的终端里跑命令，宿主没有完成事件可订阅
      setTimeout(() => void poll(), 2_000);
    };
    void poll();
  }

  /**
   * 打开已有对话是否要先过部署闸门（specs/052 FR-001）。
   *
   * 与 `shouldBlockForMountProxy` 同一组判据（`isolated` + 不可用 + 可部署），只是归属来源
   * 不同：`sendMessage` 自带 `storage`，打开对话读宿主的 Core 投影。判据表达式仍只有
   * `shouldBlockForMountProxy` 一处——这里只补「非 Overlay 不查能力」这一层收窄。
   */
  private async shouldBlockOpenConversation(sessionId: string): Promise<boolean> {
    const storage = this.host.sessionStorageOf(sessionId);
    // 非 Overlay 对话不查能力：既省一次往返，也保证普通对话的打开路径与改动前一致
    if (storage !== 'isolated') return false;
    return this.shouldBlockForMountProxy(sessionId, storage);
  }

  /**
   * 拦下「打开对话」并进入部署确认（specs/052 FR-001 / FR-002）。
   *
   * 目标在拦截时就解析：确认框要显示主机名，中途重新解析会出现「确认框显示 A 机、实际
   * 装到 B 机」（与既有入口同一理由）。
   */
  private async blockOpenConversation(sessionId: string): Promise<void> {
    const target = await this.host.resolveMountProxyTarget(sessionId);
    if (!target) {
      // Core 说可部署、宿主却给不出目标：接线不一致，直接报错不静默降级（铁律 1）
      throw new Error(
        `会话 ${sessionId} 是 Overlay 对话且需要部署挂载代理，但宿主解析不出部署目标`
          + '（远端连接不可用，或会话工作区既非本地 Linux 也非 SSH）',
      );
    }
    this.mountProxyTarget = target;
    const gate = this.ensureMountProxyGate(target.host);
    gate.block({ kind: 'openConversation', sessionId });
    this.log(
      `[WebviewMessageHandler] 打开对话被部署闸门拦下（session=${sessionId}, `
        + `host=${target.host ?? 'localhost'}）`,
    );
  }

  /**
   * 对话切换锁的登记（specs/059 FR-007）。
   *
   * webview 是锁的**发起方**（它知道「确认框开着」与「提交还没拿到裁决」），宿主是落点：
   * Electron 主进程据此拦住标签页与原生侧栏的对话切换，VS Code 空实现（单视图靠遮罩
   * 已经成立）。`sender` 原样交给宿主——锁是视图级事实，主进程按来源过滤才不会误伤
   * 其它标签页里的正常操作。
   */
  private handleConversationSwitchLock(
    message: Extract<WebviewToHostMessage, { type: 'conversationSwitchLockChanged' }>,
    ctx: WebviewRequestContext,
  ): void {
    this.host.setConversationSwitchLock(ctx.sender, message.locked, message.reason);
  }

  /**
   * 用户取消部署（FR-003：本次提交整体作废）。
   *
   * 载体从未被消费（specs/059 FR-001）：输入框内容、勾选态、光标、列表与历史都还在
   * 发送前的样子，因此取消**什么都不需要写回**，只把这次提交按 `submitId` 回执作废。
   *
   * 「打开对话」入口没有提交标识可回执，只清闸门状态：界面停在原位置
   * （specs/052 FR-003「失败的打开动作无副作用」）。
   */
  private async handleMountProxyCancel(): Promise<void> {
    const gate = this.mountProxyGate;
    if (!gate) return;
    const blocked = gate.peekBlocked();
    gate.cancel();
    this.mountProxyGate = null;
    if (blocked && blocked.kind === 'message') {
      this.replySubmitRejected(blocked.submitId, '');
    }
  }

  /**
   * 提交请求的处理入口（specs/059 FR-001 / FR-002）：三态裁决，不消费任何载体。
   *
   * 裁决用判别联合而不是两个布尔：三种结论互斥，分派点必须穷尽（铁律 4.2）。
   *
   * **一次提交必然拿到裁决**：三态之外没有第四种结局。裁决链路上的失败（能力查询抛错、
   * 部署目标解析不出）收敛成 `userMessageRejected` + 日志，不冒泡到统一兜底——那样
   * webview 的未决提交永远收不到收尾，输入区按「一次只有一条」一直只读，用户点了发送
   * 既没有回复也再输不进去（`specs/defects/submit-verdict-lost-on-gate-error.md`）。
   * `specs/059` 的边界节两处都要求「报错、不默认放行、输入区原样」：拒绝回执正是那个
   * 收尾，放行（`userMessageAccepted`）则绝不允许。
   */
  private async handleSubmitMessage(submit: SubmitMessage): Promise<void> {
    const payload = toSendMessagePayload(submit);
    const { sessionId, content } = payload;
    const images = payload.images;
    if (!sessionId || typeof content !== 'string' || (!content.trim() && (!images || images.length === 0))) {
      // 空提交：webview 的前置守卫已经拦过，走到这里是接线错误。直接报错不静默吞掉
      // （铁律 1）——但也不同 ack，避免 webview 的未决提交永远挂着。
      this.log(
        '[WebviewMessageHandler] 收到空提交（内容与图片都为空）：webview 的前置守卫失效，'
          + '不回执、不裁决',
      );
      return;
    }

    // 先登记会话的工作目录：裁决要按**该会话所属的 Core** 查能力，查不到归属就落不到
    // 正确的连接（多工作区宿主下会问到另一个 Core 的能力）。新会话在此之前只存在于
    // webview 的内存里——宿主侧的 `startNewConversation` 上报可能还没到（预热视图不发它，
    // 首条消息也可能抢在它前面）。
    this.ensureSessionWorkspace(sessionId);

    try {
      const verdict = await this.mountProxyVerdict(sessionId, payload.storage);
      if (verdict.kind === 'reject') {
        this.replySubmitRejected(submit.submitId, verdict.reason);
        return;
      }
      if (verdict.kind === 'needsDeploy') {
        await this.blockMessageForMountProxyAsync(submit);
        return;
      }
      // 可发送：先回执受理，由 webview 消费载体后走已受理消息的上行（`sendMessage`）
      this.replySubmitAccepted(submit.submitId, sessionId);
    } catch (error) {
      // 裁决链路失败：回拒绝回执让 webview 收尾（载体从未被消费），原因点名失败点。
      // 日志与回执同源：诊断信息不因改走回执而丢，排障时两边对得上。
      const reason = error instanceof Error ? error.message : String(error);
      this.log(
        `[WebviewMessageHandler] 提交裁决失败（session=${sessionId}）：${reason}`,
      );
      this.replySubmitRejected(submit.submitId, reason);
    }
  }

  /** 受理回执（specs/059 FR-004）：webview 据此消费载体并上行 */
  private replySubmitAccepted(submitId: string, sessionId: string): void {
    this.host.broadcastToWebviews({ type: 'userMessageAccepted', submitId, sessionId });
  }

  /** 拒绝回执（specs/059 FR-003 / FR-002）：webview 据此丢弃未决提交，界面原样 */
  private replySubmitRejected(submitId: string, reason: string): void {
    this.host.broadcastToWebviews({ type: 'userMessageRejected', submitId, reason });
  }

  /**
   * 用户消息的**已受理**上行入口：取 / 建会话引擎，登记会话覆盖，入队到引擎待处理队列。
   *
   * 命令解析、Skill 注入、内置命令执行都发生在引擎的消费循环（轮次边界，见
   * QueryEngine.resolvePendingCommand）。入口不做这些事，因此查询进行中不会被立刻
   * 注入 Skill / 执行内置命令。
   *
   * 走上来的只有**已经被受理过**的消息：webview 在拿到受理回执后上行、宿主在部署成功后
   * 按原载荷继续、宿主在查询收尾后重投排队项。部署检测因此不在这里做确认——它属于
   * `submitMessage` 的裁决（specs/059 FR-001）。这里只做一次**静默**的能力复核：
   * 判据不通过说明这条消息已经无处可去（例如代理这期间被卸载），丢弃并点名原因，
   * 不弹确认框、不改输入区（specs/059 FR-003 的边界节）。
   */
  private async handleUserMessage(message: Extract<WebviewToHostMessage, { type: 'sendMessage' }>): Promise<void> {
    const { sessionId, content } = message;
    const images: Array<{ dataUrl: string; mediaType?: string; width?: number; height?: number }> | undefined = Array.isArray(message.images)
      ? message.images
      : undefined;
    if (!sessionId || typeof content !== 'string' || (!content.trim() && (!images || images.length === 0))) {
      return;
    }

    // 静默复核：`!deployable` 不再抛错（这条消息没有载体可弹框），一律丢弃并点名原因
    const verdict = await this.mountProxyVerdict(sessionId, message.storage);
    if (verdict.kind !== 'send') {
      const why = verdict.kind === 'reject' ? verdict.reason : '需要部署挂载代理';
      this.log(
        `[WebviewMessageHandler] 丢弃一条已受理但没有可用视图的消息（session=${sessionId}）：${why}`,
      );
      return;
    }

    logger.info('WebviewMessageHandler', `User message received for session ${sessionId} (queue path)`);

    // 用户主动发消息：刷新该会话的空闲关闭计时（空闲回收只在 VS Code 生效）
    this.uiPort?.noteSessionActivity(sessionId);

    // wire 字段名是 `selectedLines`（与 `updateConversationContext` 同一口径）；
    // 进 core 的载荷字段名是 `fileSelectedLines`（`UiEvent.userMessageSubmitted` 的契约名，
    // 见 docs/architecture/events.md 第 2.3 节），两者在这一层做翻译。
    const selectedLines = message.selectedLines;
    const filePath = typeof message.filePath === 'string' ? message.filePath : undefined;
    const uuid = `user_${Date.now()}_${Math.random().toString(36).substring(2, 8)}`;

    // 命令消息（`/xxx`）不做乐观回显：内置命令就地执行、不落盘，立刻画气泡会留下
    // 一个刷新后消失的「幽灵」用户消息。交给引擎在消息真正进入上下文时补发
    // （Skill 命令）或干脆不发（内置命令）——Core 负责命令消息的补发，
    // Standalone 走 `engine::emit_user_message_to_ui`，两侧同一契约。
    const isCommandMessage = content.trim().startsWith('/');

    // 引擎是否仍在忙：读 core 推送的会话运行时状态快照（`sessionRuntimeChanged`，
    // ConversationManager 缓存）。Standalone 下进程内没有引擎，这份快照是宿主唯一
    // 能拿到的「忙碌」事实（`idle === false` 覆盖消费循环运行中与压缩中）。
    // 忙碌时该消息要等下一次 LLM 请求才进入上下文：不在发送侧乐观回显，改为在输入框
    // 上方登记排队项（`docs/features/user-message-pipeline.md` FR-003），并置 `deferEcho`
    // 让 core 真正并入上下文时补发用户气泡（`docs/features/user-message-pipeline.md` FR-003，webview 按 uuid 清除排队项）。
    const runtimeState = this.uiPort
      ?.getSessionRuntimeStatesSnapshot()
      .find((state) => state.sessionId === sessionId);
    const isQueued = runtimeState !== undefined && runtimeState.idle === false;
    const deferEcho = isQueued || isCommandMessage;

    if (isQueued) {
      this.uiPort?.onQueuedMessage(sessionId, {
        uuid,
        content,
        images,
        filePath,
        selectedLines,
        fileHidden: message.fileHidden === true,
      });
    }

    if (!deferEcho) {
      // 立即回显用户气泡（乐观渲染）：core 落盘时沿用同一个 uuid，
      // 因此不需要在消息真正进入上下文时再补发一次 addMessage。
      const uiContent = buildUserContent(content, images);
      const { text: uiText, images: uiImages } = extractUserContent(uiContent);
      const uiMeta: Record<string, unknown> = {};
      if (filePath && !message.fileHidden) {
        const fileName = filePath.split(/[/\\]/).pop();
        uiMeta.filePath = filePath;
        uiMeta.param = `${fileName}${selectedLines ? `:${selectedLines.start}${selectedLines.start !== selectedLines.end ? `~${selectedLines.end}` : ''}` : ''}`;
      }
      this.postToWebview(sessionId, {
        type: 'addMessage',
        role: 'user',
        messageUuid: uuid,
        content: uiText,
        images: uiImages.length > 0 ? uiImages : undefined,
        filePath: message.fileHidden ? undefined : filePath,
        fileSelectedLines: message.fileHidden ? undefined : selectedLines,
        meta: Object.keys(uiMeta).length > 0 ? uiMeta : undefined,
      });
    }

    // 进入 core 的唯一路径：组装载荷后发 UiEvent。取 / 建引擎、应用会话覆盖、
    // 入队、命令解析与轮次边界消费都在 core 侧（见 docs/features/user-message-pipeline.md）。
    await this.emitUiEvent({
      type: 'userMessageSubmitted',
      sessionId,
      content,
      uuid,
      // 归属随第一条消息生效（specs/045 FR-001）：勾选只是本地意图，这里才是写入时机
      storage: message.storage,
      images,
      filePath,
      fileSelectedLines: selectedLines,
      fileHidden: message.fileHidden || undefined,
      agentMode: message.agentMode,
      thinkingMode: message.thinkingMode,
      model: this.messageModelRef(message),
      webSearch: typeof message.webSearch === 'boolean' ? message.webSearch : undefined,
      workspacePath: this.host.getWorkspacePath(),
      deferEcho: deferEcho || undefined,
    });
  }

  /**
   * 会话模型切换（webview → core）。
   *
   * webview 侧模型身份是 (provider, model) 整体：provider 缺失或为空串即非法，
   * 记录日志并忽略，不再猜测/回退到其它 provider。
   */
  private async handleSetModel(message: Extract<WebviewToHostMessage, { type: 'setModel' }>): Promise<void> {
    const ref = modelRefOf(message?.provider, message?.model);
    if (!ref) {
      this.log(`[WebviewMessageHandler] setModel: provider 为空（非法），忽略 model="${message?.model ?? ''}"`);
      return;
    }
    await this.emitUiEvent({ type: 'modelChanged', sessionId: message.sessionId, ref });
  }

  /**
   * 从 webview 消息的扁平字段组装「本次发送携带的模型身份」。
   *
   * model 与 provider 必须同时提供：只给 model 不给 provider 属于非法
   * （provider 空串不表示「未知」），记录日志并按「未携带模型」处理，
   * 由 Integration 沿用会话已选模型。
   */
  private messageModelRef(message: Extract<WebviewToHostMessage, { type: 'sendMessage' }>): ModelRef | undefined {
    const hasModel = typeof message?.model === 'string' && message.model.trim().length > 0;
    const ref = modelRefOf(message?.provider, message?.model);
    if (hasModel && !ref) {
      this.log(`[WebviewMessageHandler] message carries model without provider (illegal), ignored: model="${message.model}"`);
    }
    return ref;
  }

  private async handleOpenFile(
    message: Extract<WebviewToHostMessage, { type: 'openFile' }>,
    ctx: WebviewRequestContext,
  ): Promise<void> {
    const { filePath, selectedLines } = message;
    this.log(`[WebviewMessageHandler] openFile: ${filePath} ${JSON.stringify(selectedLines)}`);

    if (!filePath) return;

    try {
      // 来源视图一起交给宿主：远程会话可能引用工作区外文件，宿主按视图所属工作区
      // 解析机器归属（specs/defects/remote-open-file-outside-workspace.md）
      await this.host.openFile(filePath, selectedLines ?? null, ctx.sender);
    } catch (err) {
      this.log(`[WebviewMessageHandler] Error opening file: ${err}`);
    }
  }

  private async handleRequestToolMeta(message: Extract<WebviewToHostMessage, { type: 'requestToolMeta' }>): Promise<void> {
    const { sessionId: targetSessionId, toolUseIds } = message;
    this.log(`[WebviewMessageHandler] requestToolMeta: ${targetSessionId}, ids: ${JSON.stringify(toolUseIds)}`);

    (async () => {
      try {
        // 按会话读盘前先确保会话工作目录已登记（core 不再有活动目录兜底）
        this.ensureSessionWorkspace(targetSessionId);
        const conversation = await loadConversationForHost(targetSessionId);
        const result: Record<string, any> = {};

        // tool_result 里也带着 Edit / Write 的 before/after（旧版本会话或 `_meta`
        // 未落盘时的兜底）。按 tool_use_id 索引，供 `_meta` 缺字段时回退。
        const resultDiff = new Map<string, Record<string, unknown>>();
        for (const msg of conversation.messages) {
          if (msg.type === 'user' && Array.isArray(msg.message?.content)) {
            for (const block of msg.message.content) {
              const r = block as { type?: string; tool_use_id?: string;[key: string]: unknown };
              if (r.type === 'tool_result' && typeof r.tool_use_id === 'string') {
                resultDiff.set(r.tool_use_id, r as Record<string, unknown>);
              }
            }
          }
        }

        for (const msg of conversation.messages) {
          if (msg.type === 'assistant' && Array.isArray(msg.message?.content)) {
            for (const block of msg.message.content) {
              const b = block as { type: string; id?: string; name?: string; input?: any;[key: string]: unknown };
              if (b.type !== 'tool_use' || typeof b.id !== 'string' || !toolUseIds.includes(b.id)) continue;
              const meta = (b._meta as Record<string, unknown> | undefined) || {};
              const fallback = resultDiff.get(b.id);
              const beforeContent = typeof meta.beforeContent === 'string'
                ? meta.beforeContent
                : (typeof fallback?.beforeContent === 'string' ? fallback.beforeContent : undefined);
              const afterContent = typeof meta.afterContent === 'string'
                ? meta.afterContent
                : (typeof fallback?.afterContent === 'string' ? fallback.afterContent : undefined);
              const startLine = (meta.startLine as number | undefined) ?? (fallback?.startLine as number | undefined);
              const endLine = (meta.endLine as number | undefined) ?? (fallback?.endLine as number | undefined);
              const contextBefore = (meta.contextBefore as string[] | undefined) ?? (fallback?.contextBefore as string[] | undefined);
              const contextAfter = (meta.contextAfter as string[] | undefined) ?? (fallback?.contextAfter as string[] | undefined);

              if (b.name === 'Edit' && typeof beforeContent === 'string' && typeof afterContent === 'string') {
                // 按需加载也返回紧凑 diff，避免把完整文件内容发给 webview
                result[b.id] = {
                  diffHunks: buildEditDiffHunks({
                    beforeContent,
                    afterContent,
                    startLine,
                    endLine,
                    replaceAll: Boolean(b.input?.replace_all),
                  }),
                  contextBefore: contextBefore || [],
                  contextAfter: contextAfter || [],
                  startLine,
                  endLine,
                };
              } else if (b.name === 'Edit' || b.name === 'Write') {
                result[b.id] = {
                  ...meta,
                  beforeContent: beforeContent ?? meta.beforeContent ?? null,
                  afterContent: afterContent ?? meta.afterContent ?? '',
                  contextBefore: contextBefore || [],
                  contextAfter: contextAfter || [],
                  startLine,
                  endLine,
                };
              } else if (Object.keys(meta).length > 0) {
                result[b.id] = meta;
              }
            }
          }
        }

        this.host.sendToWebview({
          type: 'toolMetaData',
          toolMeta: result,
          sessionId: targetSessionId,
        });
      } catch (err) {
        this.log(`[WebviewMessageHandler] Error loading tool meta: ${err}`);
      }
    })();
  }

  private async handleShowVirtualDocument(message: Extract<WebviewToHostMessage, { type: 'showVirtualDocument' }>): Promise<void> {
    const { content, title } = message;
    this.log(`[WebviewMessageHandler] showVirtualDocument: ${title}`);
    await this.host.showVirtualDocument(content, title);
  }

  private async handleSetMcpEnabled(message: Extract<WebviewToHostMessage, { type: 'setMcpEnabled' }>): Promise<void> {
    if (!message.sessionId) {
      this.log(`[WebviewMessageHandler] setMcpEnabled without sessionId (name=${message.name}), ignored`);
      return;
    }
    await this.emitUiEvent({ type: 'mcpEnabledChanged', sessionId: message.sessionId, name: message.name, enabled: !!message.enabled });
  }

  /**
   * 整表覆盖当前会话的 MCP 启用列表（设置面板「应用到当前对话」）。
   * 与单开关同一条链路：core 落盘 + 差量同步，完成后广播 `setMcpServers` 刷新界面。
   */
  private async handleSetMcpEnabledList(message: Extract<WebviewToHostMessage, { type: 'setMcpEnabledList' }>): Promise<void> {
    if (!message.sessionId) {
      this.log(`[WebviewMessageHandler] setMcpEnabledList without sessionId (names=${message.names?.length ?? 0}), ignored`);
      return;
    }
    await this.emitUiEvent({
      type: 'mcpEnabledListChanged',
      sessionId: message.sessionId,
      names: Array.isArray(message.names) ? message.names.filter((n): n is string => typeof n === 'string' && !!n) : [],
    });
  }

  private async handleAbort(message: Extract<WebviewToHostMessage, { type: 'abort' }>): Promise<void> {
    if (!message.sessionId) {
      this.log('[WebviewMessageHandler] abort without sessionId, ignored');
      return;
    }
    this.log(`Abort requested from webview, sessionId: ${message.sessionId}`);
    // UI → core：中止请求走总线（core 侧由 Integration.abortCurrentQuery 消费）
    await this.emitUiEvent({ type: 'abortRequested', sessionId: message.sessionId });
  }

  private async handleGetConversations(): Promise<void> {
    this.log(`getConversations requested`);
    // 列表查询走 ConversationManager.refresh()（唯一产出 conversationsData 的地方，
    // 见 `docs/architecture/contracts.md` 第 4 节）；端口未注入时回退直读（过渡形态）
    if (this.uiPort?.refreshConversations) {
      await this.uiPort.refreshConversations();
      return;
    }
    const conversations = await loadConversationListForHost(this.host.getWorkspacePath() ?? undefined);
    this.host.sendToWebview({
      type: 'conversationsData',
      conversations,
    });
  }

  private async handleLoadConversation(message: Extract<WebviewToHostMessage, { type: 'loadConversation' }>): Promise<void> {
    this.log(`[WebviewMessageHandler] loadConversation requested: ${message.sessionId}`);
    // 打开对话：刷新该会话的空闲关闭计时（空闲回收只在 VS Code 生效）
    this.uiPort?.noteSessionActivity(message.sessionId);

    // 第二个部署入口（specs/052 FR-001）：Overlay 对话的内容在挂载命名空间里，代理未部署
    // 时打开它只能得到空视图。闸门必须在**读盘与切会话之前**判：放弃打开时没有任何副作用，
    // 界面停在原位置（FR-003）。判据与「发第一条消息」入口共用同一份实现。
    if (await this.shouldBlockOpenConversation(message.sessionId)) {
      await this.blockOpenConversation(message.sessionId);
      return;
    }

    // 并发切换会话竞态防护：用户快速连点两个对话时，两个 handler 会交错执行
    // （后发的 loadConversation 可能先完成）。这里登记本次加载的序号，
    // 所有 await 之后若发现已有更新的加载请求，丢弃过期结果，保证
    // active session 与 webview 实际显示的对话一致。
    const loadSeq = ++this.loadConversationSeq;
    const isStaleLoad = (): boolean => loadSeq !== this.loadConversationSeq;

    // 「哪个会话在前台」是 UI 自己的状态（``docs/architecture/principles.md` 第 7 节）：不再读写 core 的
    // activeSessionId 全局缓存，由本 handler 维护最近一次成功加载的会话。
    const oldSessionId = this.trackedActiveSessionId;
    if (oldSessionId && oldSessionId !== message.sessionId) {
      // 切走前等旧会话的挂起持久化收尾：引擎归 core，宿主只发请求
      // （由 Core 自己等待落盘完成）。
      this.log(`[WebviewMessageHandler] Flushing pending persists for old session ${oldSessionId}`);
      await requestFlushSession(oldSessionId);
      if (isStaleLoad()) {
        this.log(`[WebviewMessageHandler] loadConversation stale after flush, abort: ${message.sessionId}`);
        return;
      }
    }

    // 先登记该会话的工作目录：core 加载要按它定位 meta.json / jsonl
    this.ensureSessionWorkspace(message.sessionId);
    // 会话内容与派生事实一次取齐（经 UiRequest）
    // 读盘耗时与消息数落一行：长会话「点了没反应」时，先看这一步是慢还是后续渲染慢
    // （渲染侧由 WebViewUI.postConversationLoaded 记 conversationLoaded 耗时）。
    const diskLoadStartedAt = Date.now();
    const loaded = await loadConversationForHost(message.sessionId);
    const conversation = { messages: loaded.messages, metadata: loaded.metadata ?? undefined };
    this.log(
      `[WebviewMessageHandler] conversation loaded from disk: session=${message.sessionId}`
        + ` messages=${loaded.messages?.length ?? 0}`
        + ` pendingTools=${loaded.pendingToolUseIds.length}`
        + ` readMs=${Date.now() - diskLoadStartedAt}`,
    );
    if (isStaleLoad()) {
      this.log(`[WebviewMessageHandler] loadConversation stale after disk load, abort: ${message.sessionId}`);
      return;
    }

    this.trackedActiveSessionId = message.sessionId;
    this.log(`Tracked active session: ${message.sessionId}`);
    // Standalone 下 core 以本事件载入会话；同时登记到 openSessions，Core 重启后重放。
    await this.emitUiEvent({ type: 'conversationOpened', sessionId: message.sessionId });
    // 加载对话时查询余额
    this.fetchBalanceAndSend(message.sessionId);

    // MCP：加载对话即建立该会话的引用——由 core 的 restoreConversationEngine /
    // conversationOpened 处理器驱动（幂等，不释放旧会话），UI 不再触发 acquire。
    // 但菜单里的列表是按会话展示的：webview 在 currentSessionId 变化时会先把列表
    // 清空为该会话的缓存，必须回推一次该会话的配置，否则菜单会一直显示「未配置」。
    // 列表内容是 core 的事实（`requestMcpServers`），两种装配同一条路径。
    void this.pushMcpServers(message.sessionId);

    const hasHistory = conversation.messages && conversation.messages.length > 0;
    this.log(`[WebviewMessageHandler] Conversation has history: ${hasHistory}`);

    if (isStaleLoad()) {
      this.log(`[WebviewMessageHandler] loadConversation stale before postConversationLoaded, abort: ${message.sessionId}`);
      return;
    }

    if (conversation.metadata?.title) {
      this.setTitle(message.sessionId, conversation.metadata.title);
    }

    logger.info(
      'handleWebviewMessage',
      `pendingToolUseIds: ${JSON.stringify(loaded.pendingToolUseIds)}`,
    );

    const savedContext = conversation.metadata?.context;
    this.log(`[WebviewMessageHandler] Conversation context: ${JSON.stringify(savedContext)}`);

    // 如果没有 per-session 的 thinkingMode/webSearch，从 settings.json 读取默认值
    let effectiveSavedContext = savedContext;
    // meta.json 保持扁平字段：这里组装成模型身份（provider 缺失 → undefined）
    let modelRef = getConversationModelRef(conversation.metadata);
    try {
      if (!savedContext?.thinkingMode || typeof savedContext?.webSearch !== 'boolean') {
        const snapshot = getSettingsStore().getSnapshot();
        const defaultThinkingEffort = readDefaultThinkingEffort(snapshot);
        const defaultWebSearch = readDefaultWebSearch(snapshot);
        let nextCtx = effectiveSavedContext;
        if (!nextCtx?.thinkingMode) {
          nextCtx = { ...(nextCtx || {}), thinkingMode: defaultThinkingEffort };
        }
        if (typeof nextCtx?.webSearch !== 'boolean') {
          nextCtx = { ...(nextCtx || {}), webSearch: defaultWebSearch };
        }
        effectiveSavedContext = nextCtx;
      }
    } catch (err: any) {
      this.log(`[WebviewMessageHandler] Failed to read default thinking/webSearch from settings.json: ${err.message}`);
    }

    // 切换对话后校验模型身份（meta.json 是扁平字段，这里解析成 ModelRef）：
    // - 未记录 provider（undefined）→ 取 active provider 的默认模型，但不回写 meta.json；
    // - provider 已被移除 / 模型不在其列表 → 解析出可用身份，回写 meta.json 并同步引擎配置；
    // - 身份合法 → 原样使用。
    try {
      const stored = modelRef;
      const resolved = resolveModelRef(getSettingsStore().getSnapshot(), stored);
      modelRef = resolved;
      if (stored && !sameModelRef(stored, resolved)) {
        this.log(`[WebviewMessageHandler] Session model (provider="${stored.provider}", model="${stored.model}") invalid, resolved to (provider="${resolved?.provider ?? ''}", model="${resolved?.model ?? ''}")`);
        if (resolved) {
          // 模型身份的落盘与引擎同步都归 core（`UiEvent.modelChanged` 的 core 侧
          // 处理器写 meta.json + setSessionModel），宿主不直接调用 core 的状态变更函数。
          await this.emitUiEvent({ type: 'modelChanged', sessionId: message.sessionId, ref: resolved });
        }
      }
    } catch (err: any) {
      this.log(`[WebviewMessageHandler] Failed to resolve model for session: ${err.message}`);
    }

    // 会话询问模式归 core：core 的权威取值未记录时回退 meta.json / settings.json 默认值。
    // 权限决策在 PermissionPolicy 中读取，这里只为 conversationLoaded 带上展示值。
    let effectiveAgentMode: 'manual' | 'risk' | 'auto' | undefined =
      loaded.agentMode ?? undefined;
    if (!effectiveAgentMode) {
      effectiveAgentMode = (conversation.metadata?.context?.agentMode as 'manual' | 'risk' | 'auto' | undefined) ?? undefined;
    }
    if (!effectiveAgentMode) {
      // 会话未记录询问模式：用配置快照的默认值（默认值只有一处来源）。
      // 快照读不到属于接线错误，保持未到达（不猜取值），webview 侧显示等待态。
      try {
        effectiveAgentMode = readDefaultAgentMode(getSettingsStore().getSnapshot());
        this.log(`[WebviewMessageHandler] No agentMode for session ${message.sessionId}, using configured default ${effectiveAgentMode}`);
      } catch (err: any) {
        this.log(`[WebviewMessageHandler] Failed to read default agentMode: ${err.message}`);
      }
    }

    // 该会话**自己的**查询是否在跑（`SessionUiState` 的查询计数）：
    // webview 重新加载会话时据此恢复 thinking 动画。
    // 不能用 `sessionRuntime.idle === false`：那是「会话非空闲」口径，包含后台子代理 /
    // 后台 Bash / 压缩；后台子代理在等用户时父会话会 idle=false，重新加载父会话就会
    // 误恢复出 thinking 动画（docs/hosts/webview-ui.md）。
    const hasActiveQuery = this.uiPort?.isQueryActive(message.sessionId) ?? false;

    // 压缩归档是否存在由 core 判定（随会话加载结果一次返回）
    const hasCompactArchive = loaded.hasCompactArchive;

    this.postConversationLoaded(message.sessionId, conversation, {
      pendingToolUseIds: loaded.pendingToolUseIds,
      savedContext: effectiveSavedContext,
      parentSessionId: conversation.metadata?.parentSessionId,
      creator: conversation.metadata?.creator,
      agentMode: effectiveAgentMode,
      workMode: loaded.workMode,
      hasActiveQuery,
      hasCompactArchive,
      modelRef,
    });

    userChoiceQueue.onSessionLoaded(message.sessionId);

    // 会话引擎归 Core 进程所有：UI 进程不建引擎（core 已由
    // conversationOpened 载入历史），只负责把消息渲染给 webview。
  }

  private async handleUpdateConversationContext(message: Extract<WebviewToHostMessage, { type: 'updateConversationContext' }>): Promise<void> {
    this.log(`[WebviewMessageHandler] updateConversationContext: ${message.sessionId}`);
    // 写 meta.json 的请求翻译成 UiEvent.conversationContextUpdated 走总线
    // （core 侧消费方 initializeCoreEvents → history.updateConversationContext）。
    // webview 消息是扁平字段，总线载荷是 changes 数组，这里做映射；
    // 未携带的字段不进入 changes，保持 meta.json 原值。
    const changes: Extract<UiEvent, { type: 'conversationContextUpdated' }>['changes'] = [];
    if (message.currentFile !== undefined) {
      changes.push({ key: 'currentFile', value: message.currentFile ?? null });
    }
    if (message.selectedLines !== undefined) {
      changes.push({ key: 'selectedLines', value: message.selectedLines ?? null });
    }
    if (message.totalContextTokens !== undefined) {
      changes.push({ key: 'totalContextTokens', value: message.totalContextTokens });
    }
    await this.emitUiEvent({ type: 'conversationContextUpdated', sessionId: message.sessionId, changes });
  }

  /**
   * 登记会话的工作目录（core 按会话解析目录的唯一来源）。
   *
   * 多视图宿主（Electron）在把消息交给本 handler 之前已按来源视图登记，
   * 此时以其为准；单目录宿主（VS Code）没有这一步，用宿主当前工作目录登记。
   * 必须在 core 首次按会话解析目录（loadConversation / createEngine）之前调用。
   */
  private ensureSessionWorkspace(sessionId: string): void {
    // 会话已有归属时以它为准：多工作区宿主里活动目录可能不是该会话自己的目录
    // （Electron 按来源视图登记；Client 的路由也以先登记者为先）。
    const registered = getSessionWorkspace(sessionId);
    const workspacePath = registered ?? this.host.getWorkspacePath();
    if (!workspacePath) return;
    // 宿主自己的会话→工作目录表（供宿主侧的磁盘读取按会话解析目录），幂等写。
    if (!registered) setSessionWorkspace(sessionId, workspacePath);
    // Core 进程内也有一张同构的表：经事件登记（core 按会话解析目录建引擎 / 落盘）。
    requireEventBus().emitToCore({ type: 'sessionWorkspaceAssigned', sessionId, workspacePath });
  }

  private async handleStartNewConversation(message: Extract<WebviewToHostMessage, { type: 'startNewConversation' }>): Promise<void> {
    const newSessionId = message.sessionId;
    // 「哪个会话在前台」由 UI 自己维护（``docs/architecture/principles.md` 第 7 节）
    this.trackedActiveSessionId = newSessionId;
    // 先登记该会话的工作目录：core 收到 conversationStarted 后要按会话解析目录建引擎
    this.ensureSessionWorkspace(newSessionId);
    // UI → core：报告「用户新建了对话」（core 预创建引擎）。
    // 归属在这里一次写定（specs/045 FR-001）：勾选框此时还没渲染，所以这里一律是初始值
    // `workspace`；用户随后的勾选由 `setConversationStorage` 补发。
    await this.emitUiEvent({
      type: 'conversationStarted',
      sessionId: newSessionId,
      storage: message.storage,
    });
    // 登记为「已打开会话」：Standalone 下 Core 重启后据此重放 conversationOpened。
    await this.emitUiEvent({ type: 'conversationOpened', sessionId: newSessionId });
    // 新建对话：开始空闲关闭计时（空闲回收只在 VS Code 生效）
    this.uiPort?.noteSessionActivity(newSessionId);
    this.setTitle(newSessionId, defaultTitle());
    // 新对话开始时查询余额
    this.fetchBalanceAndSend(newSessionId);

    // MCP：新对话打开即建立引用——由 Core 进程内的事件消费驱动，
    // UI 进程不触碰 MCPHost。

    // 从 settings.json 读取新对话的默认 model、thinking_effort、agentMode 和 webSearch 并发送给 webview 立即应用。
    // 注意：不再写入 meta.json（meta.json 只在发第一条消息时由 appendMessage 创建），
    // 默认值在发送第一条消息后仍可通过 handleSetModel/handleSetThinkingMode/handleSetWebSearch 持久化。
    try {
      const snapshot = getSettingsStore().getSnapshot();
      const defaultModelRef = readActiveModelRef(snapshot);
      const defaultThinkingEffort = readDefaultThinkingEffort(snapshot);
      const defaultAgentMode = readDefaultAgentMode(snapshot);
      const defaultWebSearch = readDefaultWebSearch(snapshot);
      this.postToWebview(newSessionId, {
        type: 'setNewConversationDefaults',
        // wire 协议保持扁平：模型身份拆成 model / provider 两个字段
        model: defaultModelRef?.model ?? '',
        provider: defaultModelRef?.provider,
        thinkingMode: defaultThinkingEffort,
        agentMode: defaultAgentMode,
        webSearch: defaultWebSearch,
      });
    } catch (err: any) {
      this.log(`[WebviewMessageHandler] Failed to send defaults: ${err.message}`);
    }

    // 新对话引导配置：未配置 active provider 或 apiKey 为空时弹设置页。
    // core 只提供配置事实，消息组装在 WebViewUI（sessionId 定向到刚创建的会话）。
    await this.uiPort?.showLLMConfigPanel('new-conversation', newSessionId);
  }

  /**
   * 获取 DeepSeek 账户余额并发送到 webview。
   *
   * 余额要按 `settings.json` 里 `api.deepseek.com` 这个 provider 的 apiKey 查
   * （与 active provider 无关），因此 Standalone 下由 Core 查、宿主取结果——
   * 宿主不读 core 的配置文件。
   */
  private fetchBalanceAndSend(sessionID: string): void {
    void (async () => {
      try {
        const balanceInfo = await requestBalance(sessionID);
        if (balanceInfo) {
          this.postToWebview(sessionID, {
            type: 'balanceUpdate',
            totalBalance: balanceInfo.totalBalance,
            currency: balanceInfo.currency,
            isUnlimited: balanceInfo.isUnlimited,
            fetchedAt: balanceInfo.fetchedAt,
          });
        } else {
          // 获取余额失败时清空余额，避免 webview 继续显示旧值
          this.postToWebview(sessionID, {
            type: 'balanceUpdate',
            totalBalance: null,
            currency: null,
            isUnlimited: null,
            fetchedAt: Date.now(),
          });
        }
      } catch (err: unknown) {
        this.log(`Failed to fetch balance: ${err}`);
      }
    })();
  }

  private async handleRespondUserChoice(message: Extract<WebviewToHostMessage, { type: 'respondUserChoice' }>): Promise<void> {
    this.log(`[WebviewMessageHandler] User choice response: ${message.choiceId}, index: ${message.index}, canceled: ${message.canceled === true}`);
    const pending = this.userChoiceManager.pendingUserChoices.get(message.choiceId);
    if (!pending) {
      // 请求已作废（回复超时 / abort）后用户才点：宣告已收敛过，这里按 no-op
      // （specs/050 边界：先作废则本次作答按「请求已不存在」丢弃）。
      this.log(`[WebviewMessageHandler] Warning: No pending choice found for ${message.choiceId}`);
      return;
    }

    this.userChoiceManager.pendingUserChoices.delete(message.choiceId);

    // 用户主动取消（specs/050 FR-004）：按「请求得到否定答复」收敛，不产出部分答案。
    // 权限确认视为拒绝；AskUserQuestion 由 core 按中断收尾
    // （docs/features/ask-user-question.md FR-003）。
    if (message.canceled === true) {
      const reason = new Error('User canceled the choice');
      userChoiceQueue.cancel(pending.choiceRequestId, reason);
      pending.reject(reason);
      this.onUserChoiceResponded?.(pending.sessionId);
      return;
    }

    const result: UserChoiceResult = message.answers
      ? {
          kind: 'question',
          answers: message.answers.map((answer) => ({
            id: answer.id,
            selected: answer.selected,
            custom: answer.custom ?? null,
          })),
        }
      : {
          kind: 'permission',
          index: message.index,
          reply: message.reply ?? null,
        };
    userChoiceQueue.respond(pending.sessionId, result);
    pending.resolve(result);
    this.onUserChoiceResponded?.(pending.sessionId);
  }

  /**
   * 读取当前上下文上限并回包 `contextLimitUpdated`。
   *
   * 两条路径共用这一份实现：webview 的 `requestContextLimit`（带模型身份），以及
   * 宿主在视图加载完成时的初始化推送（`ref` 为 undefined，按 active provider 默认模型算）。
   * 上下文上限取自 `SettingsStore` 的配置快照（已解析的模型限值，
   * 含内置注册表与用户覆盖的合并结果）。投递：
   * - `sender` 指定句柄：直发该视图（Electron 多视图，预热视图也能收到）；
   * - `sender` 为 null：走默认路由（单视图宿主即唯一 webview）。
   */
  pushContextLimit(sender: WebviewRequestContext['sender'], ref?: ModelRef): void {
    try {
      const message: Extract<HostToWebviewMessage, { type: 'contextLimitUpdated' }> = {
        type: 'contextLimitUpdated',
        maxContextTokens: getSettingsStore().readContextLimit(ref),
      };
      if (sender) {
        this.host.sendToWebviewView(sender, message);
      } else {
        this.host.sendToWebview(message);
      }
    } catch (err) {
      const detail = err instanceof Error ? (err.stack || err.message) : String(err);
      this.log(`[WebviewMessageHandler] pushContextLimit failed: ${detail}`);
    }
  }

  /**
   * 推送会话运行时状态（idle / waiting）的全量快照，回包 `sessionRuntimeStates`。
   *
   * 状态流（core `sessionRuntimeChanged` → `dispatchStates`）只在**变化**时推一次，
   * 视图创建 / 激活时不会补发。webview 启动、或切到单视图（浮窗）时主动拉一次，
   * 避免新视图的对话树流水灯 / abort 按钮 / 历史提醒因为错过广播而"失明"到下一次状态变化。
   *
   * 投递：`sender` 指定句柄时直发该视图（Electron 多视图下请求方不一定是活动视图）；
   * `sender` 为 null 时走默认路由（单视图宿主即唯一 webview）。
   */
  private pushSessionRuntimeStates(sender: WebviewRequestContext['sender']): void {
    try {
      // 状态源是 core 推送的 sessionRuntimeChanged 快照（经 ConversationManager 缓存）。
      // 不能用进程内的 getSessionRuntimeStates()：Standalone 下该模块不被写入，恒为空。
      const states = this.uiPort?.getSessionRuntimeStatesSnapshot() ?? [];
      const message: Extract<HostToWebviewMessage, { type: 'sessionRuntimeStates' }> = {
        type: 'sessionRuntimeStates',
        states,
      };
      if (sender) {
        this.host.sendToWebviewView(sender, message);
      } else {
        this.host.sendToWebview(message);
      }
    } catch (err) {
      const detail = err instanceof Error ? (err.stack || err.message) : String(err);
      this.log(`[WebviewMessageHandler] pushSessionRuntimeStates failed: ${detail}`);
    }
  }

  /**
   * 主界面模型菜单的数据源：只读 `settings.json`，不访问网关。
   *
   * 菜单顺序即 `settings.json` 中 `llm.providers` 的书写顺序与各 provider `models`
   * 数组的书写顺序；网关的最新模型列表只在设置面板里按需拉取
   * （`fetchProviderModels` / `detectProviderModelApiTypes`），不参与菜单排序。
   */
  private handleRequestModels(): void {
    this.log(`[WebviewMessageHandler] Requesting model list from all providers`);
    try {
      const settings = getSettingsStore().getRawSettings();
      const providersMap: Record<string, any> =
        settings?.llm?.providers && typeof settings.llm.providers === 'object'
          ? settings.llm.providers
          : {};
      const activeKey = typeof settings?.llm?.activeProvider === 'string'
        && providersMap[settings.llm.activeProvider]?.baseURL
        ? settings.llm.activeProvider
        : '';

      const normalize = (raw: unknown): string[] => Array.isArray(raw)
        ? Array.from(new Set(
            (raw as unknown[])
              .filter((m): m is string => typeof m === 'string' && !!m.trim())
              .map((m) => m.trim()),
          ))
        : [];

      // 按 settings.json 的定义顺序收集全部 provider（baseURL 非空）。
      // 模型名与 provider 分开存放，菜单据此建立三级子菜单，不做字符串拼接。
      const groups = Object.entries(providersMap)
        .filter(([, p]) => !!p?.baseURL)
        .map(([key, p]) => {
          const models = normalize(p?.models);
          const defaultModel = typeof p?.defaultModel === 'string' && p.defaultModel.trim()
            ? p.defaultModel.trim()
            : models[0];
          const unique = Array.from(new Set(models.filter((m) => !!m.trim())));
          // 默认模型被用户从 models 里删掉时补回列表头部，保证当前选中项在菜单里可见
          if (defaultModel && !unique.includes(defaultModel)) unique.unshift(defaultModel);
          return { key, models: unique };
        });

      this.host.sendToWebview({
        type: 'setModels',
        providers: groups,
        activeProvider: activeKey,
      });
    } catch (err: any) {
      this.log(`[WebviewMessageHandler] Failed to read models from settings: ${err.message}`);
      this.host.sendToWebview({ type: 'setModels', providers: [], activeProvider: '' });
    }
  }

  /** 从消息里提取「模型名 -> 协议」映射（只保留合法的协议值） */
  private extractApiTypeMap(raw: unknown): Record<string, string> {
    const out: Record<string, string> = {};
    if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return out;
    for (const [model, apiType] of Object.entries(raw as Record<string, unknown>)) {
      if (typeof apiType === 'string' && (apiType === 'Responses' || apiType === 'OpenAI' || apiType === 'Anthropic')) {
        out[model] = apiType;
      }
    }
    return out;
  }

  /** 从消息里提取「模型名 -> 上下文窗口」映射（只保留正整数，非法值直接丢弃） */
  private extractModelContextMap(raw: unknown): Record<string, number> {
    const out: Record<string, number> = {};
    if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return out;
    for (const [model, context] of Object.entries(raw as Record<string, unknown>)) {
      if (typeof context === 'number' && Number.isSafeInteger(context) && context > 0) {
        out[model] = context;
      }
    }
    return out;
  }

  /**
   * 处理设置页的「自动获取模型」请求 —— 阶段一：拉取模型列表，并顺路取回上下文窗口。
   *
   * 协议探测会向服务商发送探测请求（虽然极小，但可能产生少量 token），
   * 因此这里只把「哪些模型还没有协议」回传给面板，由用户确认后再执行探测
   * （见 handleDetectProviderModelApiTypes）。
   *
   * 上下文窗口跟着同一次响应体回来，不额外发请求（specs/060 FR-001）；取不到的模型
   * 不出现在 `modelContexts` 里，面板据此判断是否置灰「尝试获取 context 大小」。
   *
   * 回包同时带上每个模型的限值事实（specs/061 FR-001）：解析在宿主侧完成，面板把
   * `probed` 与解析值直接写进弹层的两个输入框，不做模型名匹配与限值推导。
   */
  private async handleFetchProviderModels(message: Extract<WebviewToHostMessage, { type: 'fetchProviderModels' }>): Promise<void> {
    const baseURL = typeof message?.baseURL === 'string' ? message.baseURL.trim() : '';
    const apiKey = typeof message?.apiKey === 'string' ? message.apiKey.trim() : '';
    // 面板已知的模型协议：已有值的不需要再探测
    const knownApiTypes = this.extractApiTypeMap(message?.knownApiTypes);
    if (!baseURL || !apiKey) {
      this.host.sendToWebview({
        type: 'providerModelsFetched',
        models: [], modelApiTypes: {}, needDetect: [], modelContexts: {}, modelLimits: {},
      });
      return;
    }
    try {
      this.log(`[WebviewMessageHandler] Fetching provider models from ${baseURL}`);
      const { models, modelContexts } = await this.fetchModelsFromProvider(baseURL, apiKey);

      // 只回传「本次列表里且已有协议」的映射，避免把无关模型带回面板
      const modelApiTypes: Record<string, string> = {};
      for (const model of models) {
        if (knownApiTypes[model]) modelApiTypes[model] = knownApiTypes[model];
      }
      const needDetect = models.filter((m) => !modelApiTypes[m]);
      // 限值事实在宿主侧解析：注册表匹配与已有显式值的合并由快照同源的纯函数完成
      // （specs/061 FR-001 / FR-005），面板只消费结果
      const modelLimits = resolveModelLimitFacts(models, this.storedModelConfigsOf(baseURL), modelContexts);
      this.log(`[WebviewMessageHandler] Fetched ${models.length} models, ${needDetect.length} without API type, ${Object.keys(modelContexts).length} with context size`);
      this.host.sendToWebview({ type: 'providerModelsFetched', models, modelApiTypes, needDetect, modelContexts, modelLimits });
    } catch (err: any) {
      this.log(`[WebviewMessageHandler] Failed to fetch provider models: ${err.message}`);
      this.host.sendToWebview({
        type: 'providerModelsFetched',
        models: [], modelApiTypes: {}, needDetect: [], modelContexts: {}, modelLimits: {},
      });
    }
  }

  /**
   * 读取某个服务商在 `settings.json` 里的 `modelConfigs`（限值解析的「已有显式值」一级）。
   *
   * 与 `applyLlmConfigSave` 读的是同一份磁盘对象：键口径用当前推导规则，取不到时按
   * `baseURL` 找同源条目——磁盘上可能还是旧口径的键
   * （`docs/architecture/core-ui-separation.md` 第 4.3 节 快照字段）。
   * 新服务商第一次获取模型时返回空对象（走注册表）。
   */
  private storedModelConfigsOf(baseURL: string): Record<string, ModelTokenLimits> {
    const providers = getSettingsStore().getRawSettings()?.llm?.providers;
    if (!providers || typeof providers !== 'object') return {};
    const key = providerKeyFromBaseURL(baseURL);
    let entry: any = key ? (providers as Record<string, any>)[key] : undefined;
    if (!entry || typeof entry !== 'object') {
      for (const value of Object.values(providers as Record<string, any>)) {
        if (value && typeof value === 'object' && typeof value.baseURL === 'string'
          && value.baseURL.trim() === baseURL) {
          entry = value;
          break;
        }
      }
    }
    const configs = entry?.modelConfigs;
    return configs && typeof configs === 'object' && !Array.isArray(configs) ? configs : {};
  }

  /**
   * 处理设置页的「确认后自动检测模型协议」请求 —— 阶段二。
   * 面板已就「可能消耗少量 token」征得用户同意，这里才真正发起探测。
   *
   * `modelContexts` 是阶段一取回的上下文候选，原样带回 `providerModelsResult`：
   * 阶段二不重新拉模型列表（那会重复请求），宿主也不在两次消息之间缓存
   * （同一事实只留面板一份，specs/060 FR-006）。
   *
   * `modelLimits` 同理原样带回（specs/061 FR-001）：重算会与阶段一漂移，
   * 而面板已经按阶段一的结果填好了输入框。
   */
  private async handleDetectProviderModelApiTypes(message: Extract<WebviewToHostMessage, { type: 'detectProviderModelApiTypes' }>): Promise<void> {
    const baseURL = typeof message?.baseURL === 'string' ? message.baseURL.trim() : '';
    const apiKey = typeof message?.apiKey === 'string' ? message.apiKey.trim() : '';
    const models = Array.isArray(message?.models)
      ? Array.from(new Set(
          (message.models as unknown[])
            .filter((m): m is string => typeof m === 'string' && !!m.trim())
            .map((m) => m.trim()),
        ))
      : [];
    const knownApiTypes = this.extractApiTypeMap(message?.knownApiTypes);
    const modelContexts = this.extractModelContextMap(message?.modelContexts);
    const modelLimits = this.extractModelLimitFacts(message?.modelLimits);

    const modelApiTypes: Record<string, string> = {};
    for (const model of models) {
      if (knownApiTypes[model]) modelApiTypes[model] = knownApiTypes[model];
    }
    const toDetect = models.filter((m) => !modelApiTypes[m]);

    if (!baseURL || !apiKey || toDetect.length === 0) {
      this.host.sendToWebview({ type: 'providerModelsResult', models, modelApiTypes, modelContexts, modelLimits });
      return;
    }

    try {
      this.log(`[WebviewMessageHandler] Detecting API type for ${toDetect.length} model(s) concurrently (concurrency=${API_TYPE_PROBE_CONCURRENCY})...`);
      const started = Date.now();
      const detected = await mapWithConcurrency(
        toDetect,
        API_TYPE_PROBE_CONCURRENCY,
        async (model) => ({ model, apiType: await this.detectModelApiType(baseURL, apiKey, model) }),
      );
      for (const item of detected) {
        if (item.apiType) modelApiTypes[item.model] = item.apiType;
      }
      this.log(`[WebviewMessageHandler] API type detection finished in ${Date.now() - started}ms (${Object.keys(modelApiTypes).length}/${models.length} resolved)`);
      this.host.sendToWebview({ type: 'providerModelsResult', models, modelApiTypes, modelContexts, modelLimits });
    } catch (err: any) {
      this.log(`[WebviewMessageHandler] Failed to detect provider model api types: ${err.message}`);
      this.host.sendToWebview({ type: 'providerModelsResult', models, modelApiTypes, modelContexts, modelLimits });
    }
  }

  /**
   * 从消息里提取限值事实映射（specs/061 FR-001）：逐项校验形态，非法项直接丢弃。
   *
   * `probed` 允许为 `null`（本次没取到窗口），其余字段必须是正整数。
   */
  private extractModelLimitFacts(raw: unknown): Record<string, ModelLimitFacts> {
    const out: Record<string, ModelLimitFacts> = {};
    if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return out;
    const positiveInt = (value: unknown): value is number =>
      typeof value === 'number' && Number.isSafeInteger(value) && value > 0;
    for (const [model, facts] of Object.entries(raw as Record<string, unknown>)) {
      if (!model || !facts || typeof facts !== 'object' || Array.isArray(facts)) continue;
      const { context, output, probed } = facts as Record<string, unknown>;
      if (!positiveInt(context) || !positiveInt(output)) continue;
      let normalizedProbe: { context: number; output: number } | null = null;
      if (probed && typeof probed === 'object' && !Array.isArray(probed)) {
        const probe = probed as Record<string, unknown>;
        if (positiveInt(probe.context) && positiveInt(probe.output)) {
          normalizedProbe = { context: probe.context, output: probe.output };
        }
      }
      out[model] = { context, output, probed: normalizedProbe };
    }
    return out;
  }

  /**
   * 从服务商拉取模型列表（兼容 /v1/models 与 /models，兼容 data[].id / data[].model / data[].slug / string）。
   *
   * 上下文窗口在**同一次响应体**里顺路取回（specs/060 FR-001）：不新增请求、不另探端点。
   * 取不到的模型不进 `modelContexts`——「映射为空」即面板的置灰判据。
   */
  private async fetchModelsFromProvider(baseURL: string, apiKey: string): Promise<{
    models: string[];
    modelContexts: Record<string, number>;
  }> {
    const trimmed = baseURL.replace(/\/+$/, '');
    const probeSessionId = `probe-${Date.now()}`;
    const headers: Record<string, string> = {
      'Accept': 'application/json',
      'Authorization': `Bearer ${apiKey}`,
      // 同时携带 Anthropic 风格的鉴权头，兼容只认 x-api-key 的网关
      'x-api-key': apiKey,
      'x-opencode-session': probeSessionId,
      'x-session-id': probeSessionId,
    };
    const candidateUrls = [
      joinV1Path(trimmed, 'models'),
      `${trimmed}/models`,
    ];
    for (const url of candidateUrls) {
      try {
        const response = await undiciFetch(url, { headers, dispatcher: getProbeDispatcher() });
        if (!response.ok) continue;
        const data = await response.json() as { data?: unknown[]; models?: unknown[]; model_ids?: unknown[] };
        const rawList: unknown[] = Array.isArray(data.data) ? data.data
          : Array.isArray(data.models) ? data.models
          : Array.isArray(data.model_ids) ? data.model_ids
          : [];
        const modelContexts: Record<string, number> = {};
        const models = rawList
          .map((item: unknown) => {
            if (typeof item === 'string') return item.trim();
            if (item && typeof item === 'object') {
              const record = item as Record<string, unknown>;
              // 智谱 /api/v1（Responses 网关）的条目名在 slug，既无 id 也无 model
              const id = typeof record.id === 'string' ? record.id
                : typeof record.model === 'string' ? record.model
                : typeof record.slug === 'string' ? record.slug
                : '';
              const name = id.trim();
              // 先按条目提候选再 trim：字段在条目上，与模型名是否合法无关
              const context = readModelContextFromEntry(record);
              if (name && context !== null) modelContexts[name] = context;
              return name;
            }
            return '';
          })
          .filter((m): m is string => !!m);
        if (models.length > 0) {
          const deduped = Array.from(new Set(models));
          // 去重后只保留仍在列表里的名字（同一条目的候选以先出现者为准）
          const contexts: Record<string, number> = {};
          for (const model of deduped) {
            const context = modelContexts[model];
            if (context !== undefined) contexts[model] = context;
          }
          return { models: deduped, modelContexts: contexts };
        }
      } catch {
        // 尝试下一个候选地址
      }
    }
    return { models: [], modelContexts: {} };
  }

  /**
   * 近乎零成本地探测单个模型支持的 API 协议。
   *
   * 各协议的探测规则（如何构建探测请求、如何判定响应）由 apiTypes 注册表中的
   * 协议类实现（一个 Type 一个类），这里只负责按优先级并发发起、按顺序等待，
   * 取第一个可用的协议。
   *
   * 原理：网关按「路径定协议 → 查模型是否注册该协议 → 鉴权 → 转发上游」的顺序处理。
   * 探测 body 故意不携带必填字段，请求会在上游入参校验阶段被拒，正常情况下不会
   * 进入推理，因此不产生 completion、不消耗 token（各协议实现里用 1 token 兜底封顶）。
   *
   * 结果不确定（限流 / 地区限制 / 网络异常）时返回 null 而不是猜测，
   * 避免写入错误的协议。
   *
   * @returns 探测到的协议；不确定或所有协议都不支持时返回 null
   */
  private async detectModelApiType(baseURL: string, apiKey: string, model: string): Promise<ApiType | null> {
    const sessionId = `probe-${Date.now()}-${Math.random().toString(36).substring(2, 8)}`;
    // 按探测优先级取已注册的协议（未注册的协议自动跳过）
    const definitions = apiTypeRegistry.listByProbePriority();
    if (definitions.length === 0) return null;

    const candidates = definitions.map((definition) => ({
      definition,
      request: definition.buildProbeRequest({ baseURL, apiKey, model, sessionId }),
    }));

    // 所有协议**同时发起**，但按优先级顺序 await：
    // 高优先级一旦有结论就立即返回并 abort 掉其余探测，
    // 不必等低优先级那些慢请求（最坏情况等价于 Promise.all，最好情况省掉大部分等待）。
    const controllers = candidates.map(() => new AbortController());
    const timers = controllers.map((controller) =>
      setTimeout(() => controller.abort(), API_TYPE_PROBE_TIMEOUT_MS));

    const probes = candidates.map((candidate, index) =>
      this.probeWithRetry(candidate, model, sessionId, controllers[index]));

    const abortLower = (fromIndex: number): void => {
      for (let lower = fromIndex + 1; lower < controllers.length; lower++) {
        controllers[lower].abort();
      }
    };

    try {
      for (let index = 0; index < candidates.length; index++) {
        const verdict = await probes[index];
        if (verdict === 'supported') {
          // 命中即中止所有更低优先级的探测，避免无谓等待
          abortLower(index);
          return candidates[index].definition.type;
        }
        if (verdict === 'unknown') {
          // 高优先级结果不确定（限流重试后仍失败 / 地区限制 / 网络异常）：
          // 不猜测、不降级到低优先级，交给用户手动选择或下次自动获取时重试
          this.log(`[WebviewMessageHandler] probe ${model}: ${candidates[index].definition.type} verdict unknown, skipping detection (will retry next fetch)`);
          abortLower(index);
          return null;
        }
      }
      return null;
    } finally {
      for (const controller of controllers) controller.abort();
      for (const timer of timers) clearTimeout(timer);
    }
  }

  /**
   * 探测一次（含限流重试）。
   *
   * 网关/上游返回 429（限流）、502/503/504（瞬时故障）时按退避重试，
   * 而不是直接判为「不支持」——否则一次限流就会让该模型选到错误的协议。
   * 优先遵循 Retry-After 响应头。
   */
  private async probeWithRetry(
    candidate: { definition: ApiTypeDefinition; request: ApiTypeProbeRequest },
    model: string,
    sessionId: string,
    controller: AbortController,
  ): Promise<ProbeVerdict> {
    const apiType = candidate.definition.type;
    let lastStatus = 0;
    for (let attempt = 0; attempt <= API_TYPE_PROBE_MAX_RETRIES; attempt++) {
      if (controller.signal.aborted) return 'unknown';
      try {
        const response = await undiciFetch(candidate.request.url, {
          method: 'POST',
          headers: {
            'Content-Type': 'application/json',
            'x-opencode-session': sessionId,
            'x-session-id': sessionId,
            ...candidate.request.headers,
          },
          body: JSON.stringify(candidate.request.body),
          signal: controller.signal,
          dispatcher: getProbeDispatcher(),
        });
        const text = await response.text();
        lastStatus = response.status;

        // 限流 / 瞬时故障：退避重试
        if (API_TYPE_PROBE_RETRYABLE_STATUS.has(response.status) && attempt < API_TYPE_PROBE_MAX_RETRIES) {
          const retryAfterMs = this.parseRetryAfterMs(response.headers.get('retry-after'));
          const delay = retryAfterMs ?? API_TYPE_PROBE_RETRY_BASE_DELAY_MS * (attempt + 1);
          this.log(`[WebviewMessageHandler] probe ${model} ${apiType} -> HTTP ${response.status} (retryable), retrying in ${delay}ms (${attempt + 1}/${API_TYPE_PROBE_MAX_RETRIES})`);
          await new Promise((resolve) => setTimeout(resolve, delay));
          continue;
        }

        // 判定规则由协议类实现（默认复用 ProbeClassify 的通用三态规则）
        const verdict = candidate.definition.classifyProbeResponse(response.status, text);
        this.log(`[WebviewMessageHandler] probe ${model} ${apiType} -> HTTP ${response.status} ${verdict}${verdict === 'supported' ? '' : ` ${text.slice(0, 160)}`}`);
        return verdict;
      } catch (err: any) {
        // 被主动 abort 的低优先级探测不记录为错误
        if (controller.signal.aborted) return 'unknown';
        // 网络错误也重试
        if (attempt < API_TYPE_PROBE_MAX_RETRIES) {
          const delay = API_TYPE_PROBE_RETRY_BASE_DELAY_MS * (attempt + 1);
          this.log(`[WebviewMessageHandler] probe ${model} ${apiType} -> error ${err?.message || err}, retrying in ${delay}ms (${attempt + 1}/${API_TYPE_PROBE_MAX_RETRIES})`);
          await new Promise((resolve) => setTimeout(resolve, delay));
          continue;
        }
        this.log(`[WebviewMessageHandler] probe ${model} ${apiType} -> error ${err?.message || err}`);
        return 'unknown';
      }
    }
    this.log(`[WebviewMessageHandler] probe ${model} ${apiType} -> exhausted retries (last HTTP ${lastStatus})`);
    return 'unknown';
  }

  /** 解析 Retry-After 响应头（秒数或 HTTP 日期），非法时返回 undefined */
  private parseRetryAfterMs(header: string | null): number | undefined {
    if (!header) return undefined;
    const seconds = Number(header);
    if (Number.isFinite(seconds) && seconds >= 0) {
      return Math.min(seconds * 1000, API_TYPE_PROBE_MAX_RETRY_DELAY_MS);
    }
    const date = Date.parse(header);
    if (Number.isFinite(date)) {
      return Math.min(Math.max(date - Date.now(), 0), API_TYPE_PROBE_MAX_RETRY_DELAY_MS);
    }
    return undefined;
  }

  /**
   * 会话 Todo 清单（`docs/features/todo-list.md` FR-002）。
   *
   * core 是唯一持有者：这里只做「按来源视图回包」，不缓存、不推导。
   * `sessionId` 由 webview 显式带上——多视图宿主下请求方不一定是活动视图。
   */
  private async handleRequestSessionTodos(
    msg: Extract<WebviewMessage, { type: 'requestSessionTodos' }>,
    ctx: WebviewRequestContext,
  ): Promise<void> {
    const todos = await requestSessionTodos(msg.sessionId);
    const message: WebviewMessage = { type: 'sessionTodos', sessionId: msg.sessionId, todos };
    if (ctx.sender) {
      this.host.sendToWebviewView(ctx.sender, message);
    } else {
      this.host.sendToWebview(message);
    }
  }

  private async handleRequestSkills(ctx: WebviewRequestContext): Promise<void> {
    this.log(`[WebviewMessageHandler] Skills requested`);
    // 命令 / 技能是 core 的事实：经 UiRequest 取回。
    // 项目技能基于会话自己的工作目录扫描（会话归属取 `trackedActiveSessionId`——
    // 多视图宿主下由宿主在活动视图变化时同步，否则会扫到别的标签页的技能）；
    // 没有工作目录时（空态视图也会请求技能）只列内置项。
    const skills = await requestSkills(this.trackedActiveSessionId);
    const message: WebviewMessage = {
      type: 'setSkills',
      skills,
    };
    // 按来源视图回包（多视图宿主下请求方不一定是活动视图）
    if (ctx.sender) {
      this.host.sendToWebviewView(ctx.sender, message);
    } else {
      this.host.sendToWebview(message);
    }
  }

  /**
   * `@` 工作区补全候选（specs/023 FR-007）：已打开工作区里**排除来源视图所属工作区**。
   *
   * 过滤按工作区引用判等（不是身份字符串）：同一身份的另一工作区仍可出现。
   * 来源工作区解析不出时返回空候选——不猜、不用活动标签页顶替。
   */
  private handleRequestWorkspaces(ctx: WebviewRequestContext): void {
    const current = this.host.getWorkspaceRefForView(ctx.sender);
    const machineName = resolveMachineName(process.platform, process.env, osHostname());
    const workspaces = workspaceMentionCandidates(
      this.host.getOpenWorkspaceRefs(),
      current,
      machineName,
    );
    const message: WebviewMessage = { type: 'setWorkspaces', workspaces };
    if (ctx.sender) {
      this.host.sendToWebviewView(ctx.sender, message);
    } else {
      this.host.sendToWebview(message);
    }
  }

  private async handleOpenMermaidPreview(message: Extract<WebviewToHostMessage, { type: 'openMermaidPreview' }>): Promise<void> {
    const code: string = message.code || '';
    if (!code.trim()) return;

    this.log(`[WebviewMessageHandler] openMermaidPreview`);
    try {
      await this.host.openMermaidPreview(code);
    } catch (err) {
      this.log(`[WebviewMessageHandler] Error opening mermaid preview: ${err}`);
    }
  }

  public async handleOpenSpinDesign(): Promise<void> {
    this.log(`openSpinDesign`);
    try {
      // Spin 设计器是独立 surface（`docs/architecture/contracts.md` 第 2 节）：经由 WebViewUI 转发到 SpinDesign.open，
      // 不再放回 UIHost
      if (this.uiPort?.openSpinDesign) {
        await this.uiPort.openSpinDesign();
      }
    } catch (err) {
      this.log(`Error opening spin design: ${err}`);
    }
  }

  /**
   * 智能命名：读会话消息 → 调 LLM → 解析标题。
   *
   * Standalone 下会话消息与 LLM 配置都在 Core 侧，整段生成过程经
   * `UiRequest.smartNamingRequested` 交给 Core；两种装配下本方法的后半段相同。
   */
  private async handleRequestSmartNaming(message: Extract<WebviewToHostMessage, { type: 'requestSmartNaming' }>): Promise<void> {
    const sessionId = message.sessionId;
    // 会话可能只出现在对话树里、尚未加载：先按会话登记工作目录再交给 core 解析
    this.ensureSessionWorkspace(sessionId);
    this.log(`[WebviewMessageHandler] requestSmartNaming: ${sessionId}`);
    try {
      const title = await requestSmartNaming(sessionId);
      this.log(`[WebviewMessageHandler] smartNaming result for ${sessionId}: "${title}"`);
      // 只通知「命名结束」（webview 清掉转圈标记）；标题显示不在这里直推——
      // UI → core：标题写盘走总线（core 落盘后广播 titleChanged / conversationListChanged，
      // 先改真实数据、再由消息驱动 UI）；列表刷新由 conversationListChanged →
      // ConversationManager.refresh() 统一驱动。
      this.host.sendToWebview({ type: 'smartNamingResult', sessionId });
      await this.emitUiEvent({ type: 'conversationRenamed', sessionId, title });
    } catch (error: any) {
      this.log(`[WebviewMessageHandler] smartNaming error: ${error.message}`);
    }
  }

  /**
   * 展开压缩归档：把「各代归档 + 当前未压缩部分」合并成的完整序列交给 webview，
   * 展开到第几层由 webview 决定（它按层级取这条序列的尾部）。
   *
   * Standalone 下归档与主 JSONL 都在 Core 侧，合并与去重口径也在 Core 侧实现
   * （`compact_archive_display`）；宿主只做「持久化消息 → 显示消息」的转换。
   *
   * 转换必须**按代分段**：`buildReplayMessageData` 会丢掉压缩边界、空消息与纯
   * `tool_result` 的 user 消息，整体转换后 Core 给的下标会错位。按段转换再累加长度，
   * 段边界不受段内丢条影响（`docs/features/compaction.md` FR-005）。
   */
  private async handleExpandCompact(message: Extract<WebviewToHostMessage, { type: 'expandCompact' }>): Promise<void> {
    this.log(`[WebviewMessageHandler] expandCompact requested: ${message.sessionId}`);
    try {
      const display = await requestCompactArchive(message.sessionId);
      if (!display || display.messages.length === 0) {
        this.log(`[WebviewMessageHandler] No compact archive found for ${message.sessionId}`);
        // 空载荷 = 取不到归档：webview 据此保持可见集合与展开层级不变，按钮保留
        this.host.sendToWebview({
          type: 'expandCompactDone',
          sessionId: message.sessionId,
          messages: [],
          generationStarts: [],
        });
        return;
      }

      const { messages, generationStarts } = display;
      // 第 1 代起点固定为 0；其余分界原样保留（相邻两代可能落在同一下标：某代只含
      // 已被去重的上代摘要时，该层可见集合不变但层级计数照常推进）
      const bounds = generationStarts.map((start, index) => (index === 0 ? 0 : start));
      const converted = bounds.map((start, index) => {
        const end = index + 1 < bounds.length ? bounds[index + 1] : messages.length;
        return buildReplayMessageData(messages.slice(start, end));
      });
      const convertedStarts: number[] = [];
      let offset = 0;
      for (const segment of converted) {
        convertedStarts.push(offset);
        offset += segment.length;
      }

      this.log(
        `[WebviewMessageHandler] Expanding compact: ${messages.length} messages / ${generationStarts.length} generations`,
      );
      this.host.sendToWebview({
        type: 'expandCompactDone',
        sessionId: message.sessionId,
        messages: converted.flat(),
        generationStarts: convertedStarts,
      });

      this.log(`[WebviewMessageHandler] Compact archive sent for ${message.sessionId}`);
    } catch (err) {
      this.log(`[WebviewMessageHandler] Failed to expand compact for ${message.sessionId}: ${err}`);
    }
  }

  /**
   * 处理来自 webview 的 LLM 配置保存请求
   * 保存 baseURL、apiKey、apiType、models、defaultModel、webSearch 到 ~/<CONFIG_DIR_NAME>/settings.json 的 llm.*；
   * 默认 thinking_effort 保存到 llm.thinking_effort；
   * 默认工作模式保存到顶层（defaultAgentMode，与 llm 平级）
   */
  private async handleSaveLLMConfig(message: Extract<WebviewToHostMessage, { type: 'saveLLMConfig' }>): Promise<void> {
    const {
      webSearch, thinkingEffort,
      defaultAgentMode, language, fontSize, thinkingAnimation,
      providers, activeProvider: requestedActiveProvider, closeAfterSave,
      saveProviders,
      sessionId: requestedSessionId, currentModel: requestedCurrentModel,
      currentProvider: requestedCurrentProvider,
    } = message;

    this.log(`[WebviewMessageHandler] saveLLMConfig: webSearch=${!!webSearch}, thinkingEffort=${thinkingEffort}, defaultAgentMode=${defaultAgentMode}, language=${language}, fontSize=${fontSize}, thinkingAnimation=${thinkingAnimation}, saveProviders=${!!saveProviders}, providers=${Array.isArray(providers) ? providers.length : 0}, activeProvider=${requestedActiveProvider || ''}, closeAfterSave=${!!closeAfterSave}, sessionId=${requestedSessionId || ''}, currentModel=${requestedCurrentModel || ''}`);

    try {
      // 保存前快照：保存后回传 llmConfigSaved 时，webview 要判断「哪些默认值发生了变化」
      // （尤其当前对话所用服务商的默认模型，webview 没有全量 provider 默认模型）。
      const store = getSettingsStore();
      const beforeSnapshot = store.getSnapshot();

      // MCP 全局默认启用列表的变更**不自动改当前对话**：写盘前先把当前对话钉在它当前
      // 生效的启用列表上（整表覆盖；内存覆盖同步生效，早于写盘触发的 syncAllSessions），
      // 是否跟随新默认值由 webview 弹确认框、用户决定
      // （`docs/architecture/core-ui-separation.md` 第 4 节）。
      //
      // 钉住失败**不阻断保存**：面板保存的是全局默认值，与「当前对话的会话覆盖」是
      // 两件事。失败只把事实报给 webview（`mcpPinFailed`），由 UI 给出提示
      // （`docs/hosts/webview-facts.md` 第 6 节）。
      const mcpDefaultsSubmitted = Array.isArray(message.mcpServers);
      const mcpSessionId = mcpDefaultsSubmitted ? await this.getActiveMcpSessionId(requestedSessionId) : undefined;
      let currentSessionMcpEnabled: string[] = [];
      let mcpPinFailed = false;
      if (mcpSessionId) {
        try {
          const servers = await requestMcpServers(mcpSessionId);
          currentSessionMcpEnabled = servers.filter((server) => server.enabled).map((server) => server.name);
          await this.emitUiEvent({
            type: 'mcpEnabledListChanged',
            sessionId: mcpSessionId,
            names: currentSessionMcpEnabled,
          });
        } catch (err: any) {
          mcpPinFailed = true;
          this.log(`[WebviewMessageHandler] Failed to pin session MCP list before save (session=${mcpSessionId}): ${err?.message ?? err}`);
        }
      }

      // 写 settings.json 是宿主能力（`docs/architecture/core-ui-separation.md` 第 4 节）：整段 mutation
      // （provider 表 + modelConfigs 补齐 + 顶层默认值 + MCP 默认启用列表）在宿主侧执行，
      // 两种装配同一条路径。写盘后 `SettingsStore` 重新构造快照并推给已就绪的 Connection，
      // Core 侧不需要任何「配置已保存」的通知。
      await this.host.updateSettingsJson((cfg: Record<string, any>) => {
        applyLlmConfigSave(cfg, message);
      });

      // 保存可能改了 api.deepseek.com 的 apiKey：写盘后 SettingsStore 已把新快照推给
      // Core（`SettingsStore.updateSettings` 的 `notify()`），这里立刻重查一次余额，
      // 让界面上的余额与币种跟上新配置，而不是等下一轮 LLM 调用才刷新。
      const balanceSessionId = (typeof requestedSessionId === 'string' && requestedSessionId)
        || this.trackedActiveSessionId;
      if (balanceSessionId) {
        this.fetchBalanceAndSend(balanceSessionId);
      }

      // 界面语言只有 UI 消费、不进快照：写盘后把收敛结果灌回宿主进程内的 i18n
      // （Electron 菜单、Spin 设计器页面用同一套 `tt()`）。
      if (language === 'zh' || language === 'en' || language === 'auto') {
        try {
          const { setHostUiLanguage } = await import('../i18n.js');
          setHostUiLanguage(language);
        } catch { /* 语言收敛失败不影响保存结果 */ }
      }

      // MCP 默认启用列表（设置面板「默认配置」）已随上面那次写盘落盘，
      // 快照重推后 core 会按新默认值重同步**其它**已注册会话的连接（当前对话已钉住，
      // 不受影响）。这里只负责刷新界面：重新读取该会话的 MCP 配置 + 运行时状态回推，
      // 让 webview 把「连接中」收敛掉。
      if (mcpDefaultsSubmitted) {
        try {
          // 先回推一次：默认值已落盘、连接尚未开始 → webview 显示「连接中」。
          // 这样设置面板保存不会被 MCP 启动阻塞，可以立即返回 llmConfigSaved。
          await this.pushMcpServers(mcpSessionId);
          // 差量同步（连接 / 断开）由 core 在收到新快照后自己触发（M9 起
          // `hostEnvironmentProvided` 的默认列表变化 → core 重同步所有已注册会话），
          // 完成后 core 广播 `sessionConfigChanged(mcpEnabled)`，UI 据此刷新列表。
          // 宿主不再调用 core 的状态变更函数（``docs/architecture/layering.md 第 2 节规则 9）。
        } catch (err: any) {
          this.log(`[WebviewMessageHandler] Failed to refresh MCP after default change: ${err.message}`);
        }
      }

      // 读取保存后的实际默认值，随 llmConfigSaved 回传给 webview，
      // webview 据此更新本地的默认值并决定是否询问应用到当前对话。
      // 全部来自宿主自己的快照：Core 不提供默认值、不读配置文件。
      const snapshot = store.getSnapshot();
      const payload = readLlmConfigPanelPayload(snapshot);
      const savedModel = payload.defaultModel;
      const savedActiveProvider = payload.activeProvider;
      const savedThinkingEffort = payload.thinkingEffort;
      const savedAgentMode = payload.defaultAgentMode;
      const savedWebSearch = payload.webSearch;
      const savedProviderGroups: Array<{ key: string; models: string[] }> =
        payload.providers.map((p: { key: string; models: string[] }) => ({ key: p.key, models: [...p.models] }));
      // 保存后的全局默认 MCP 启用列表 + 它相对保存前是否变化；当前对话生效的列表
      // 在写盘前已读出（并已把该对话钉在上面），三者一起回传，由 webview 决定
      // 要不要弹「应用到当前对话」。
      const mcpDefaultEnabled = [...snapshot.mcp.enabled];
      // 等价判定收敛在 core 的 sameMcpEnabledList（顺序无关；与 webview 同一份）
      const mcpDefaultEnabledChanged = !sameMcpEnabledList(beforeSnapshot.mcp.enabled, mcpDefaultEnabled);

      // 本次保存真正改动的默认项（对比前后快照）。「是否询问应用到当前对话」只看
      // 这些标志：只改语言 / 字号等 UI 项时全为 false，webview 不弹确认框。
      // 默认服务商的默认模型变化不单列：切换服务商的询问自带新默认模型，同服务商
      // 的默认模型变化由 currentProviderDefaultModelChanged 覆盖。
      const defaultsChanged = {
        activeProvider: beforeSnapshot.llm.activeProvider !== snapshot.llm.activeProvider,
        thinkingEffort: beforeSnapshot.llm.thinkingEffort !== snapshot.llm.thinkingEffort,
        agentMode: beforeSnapshot.defaultAgentMode !== snapshot.defaultAgentMode,
        webSearch: beforeSnapshot.llm.webSearch !== snapshot.llm.webSearch,
      };

      // 保存后校验当前会话的模型身份：provider 或模型失效时解析出可用身份，
      // 并把结果作为 `modelChanged` 报给 core（core 负责落 meta.json 与同步引擎配置，
      // 见 `initializeCoreEvents` 的 `modelChanged` 处理器）。返回给 webview 的
      // activeModel / activeModelProvider 用于刷新当前对话的模型选择（含已有消息的对话）。
      let activeModel = '';
      let activeModelProvider = '';
      // 当前对话所用服务商的默认模型（保存后的值），以及它相对保存前是否变化：
      // webview 只有「默认服务商」的默认模型，判断不了当前对话所用服务商（可能是
      // 另一个 provider）的默认模型变化，由宿主对比前后快照后一并回传。
      let currentProviderDefaultModel = '';
      let currentProviderDefaultModelChanged = false;
      try {
        const currentSessionId = (typeof requestedSessionId === 'string' && requestedSessionId) || this.trackedActiveSessionId;
        if (currentSessionId && currentSessionId !== 'undefined') {
          // 优先使用 webview 回传的当前模型身份（最贴近界面显示），
          // 其次读取该会话 meta.json 中保存的值（meta.json 是扁平字段）。
          let storedRef = modelRefOf(requestedCurrentProvider, requestedCurrentModel);
          if (!storedRef) {
            try {
              this.ensureSessionWorkspace(currentSessionId);
              const conversation = await loadConversationForHost(currentSessionId);
              storedRef = getConversationModelRef(conversation.metadata ?? undefined);
            } catch { /* 新对话可能还没有 meta.json */ }
          }
          // 当前对话所用服务商：没有记录时按「新的默认服务商」处理（与 resolveModelRef 同口径）。
          const currentProviderKey = storedRef?.provider || snapshot.llm.activeProvider;
          const beforeProvider = currentProviderKey ? beforeSnapshot.llm.providers[currentProviderKey] : undefined;
          const afterProvider = currentProviderKey ? snapshot.llm.providers[currentProviderKey] : undefined;
          if (afterProvider) {
            currentProviderDefaultModel = afterProvider.defaultModel ?? '';
            currentProviderDefaultModelChanged = (beforeProvider?.defaultModel ?? '') !== currentProviderDefaultModel;
          }
          const resolved = resolveModelRef(snapshot, storedRef);
          if (resolved) {
            activeModel = resolved.model;
            activeModelProvider = resolved.provider;
            if (!storedRef || !sameModelRef(storedRef, resolved)) {
              if (storedRef) {
                this.log(`[WebviewMessageHandler] Current session model (provider="${storedRef.provider}", model="${storedRef.model}") invalid, resolved to (provider="${resolved.provider}", model="${resolved.model}")`);
              }
              // core 侧落盘 + 同步引擎配置
              await this.emitUiEvent({ type: 'modelChanged', sessionId: currentSessionId, ref: resolved });
            }
          }
        }
      } catch (err: any) {
        this.log(`[WebviewMessageHandler] Failed to resolve active model after save: ${err.message}`);
      }

      // 保存后立即刷新主界面的模型下拉列表：回传全部 provider 的分组列表。
      // 当前会话选中的模型/默认模型若不在对应 provider 列表里，则补进去。
      const groups = savedProviderGroups.map((g) => ({ key: g.key, models: [...g.models] }));
      const ensureModel = (providerKey: string, model: string) => {
        if (!providerKey || !model) return;
        const group = groups.find((g) => g.key === providerKey);
        if (group && !group.models.includes(model)) group.models.unshift(model);
      };
      ensureModel(savedActiveProvider, savedModel);
      ensureModel(activeModelProvider, activeModel);
      this.host.sendToWebview({ type: 'setModels', providers: groups, activeProvider: savedActiveProvider });

      // 通知 webview 保存成功
      this.host.sendToWebview({
        type: 'llmConfigSaved',
        defaultModel: savedModel,
        defaultModelProvider: savedActiveProvider,
        activeModel,
        activeModelProvider,
        thinkingEffort: savedThinkingEffort,
        defaultAgentMode: savedAgentMode,
        webSearch: savedWebSearch,
        defaultsChanged,
        currentProviderDefaultModel,
        currentProviderDefaultModelChanged,
        // 当前对话的 MCP 启用列表在写盘前已被钉住：只有确实存在当前对话时才回传，
        // 否则 webview 无从「应用到当前对话」。钉住失败时只回传失败标志：拿不到可靠的
        // 「当前对话的值」，webview 不弹确认框、改为给出提示。
        ...(mcpDefaultsSubmitted && mcpSessionId
          ? mcpPinFailed
            ? { mcpPinFailed: true }
            : { mcpDefaultEnabled, mcpDefaultEnabledChanged, currentSessionMcpEnabled }
          : {}),
        ...(language === 'zh' || language === 'en' || language === 'auto' ? { language } : {}),
        ...(fontSize === 'medium' || fontSize === 'large' || fontSize === 'xlarge' ? { fontSize } : {}),
        // thinking 动画风格：取值不在清单内就不回传（webview 侧收到非法值即协议错误，
        // 不用猜值渲染；落盘侧同口径见 llmConfigSave 的 UI_THINKING_ANIMATIONS 白名单）
        ...(thinkingAnimation === 'frames' || thinkingAnimation === 'text' ? { thinkingAnimation } : {}),
        activeProvider: savedActiveProvider,
        closeAfterSave: !!closeAfterSave,
      });
    } catch (err) {
      this.log(`[WebviewMessageHandler] Failed to save LLM config: ${err}`);
      this.host.sendToWebview({
        type: 'llmConfigSaveError',
        // 只回传原始错误：用户可见文案（含「保存失败」前缀）由 webview 的 i18n 拼
        // （host 侧不产用户可见文案；用户可见文本走 i18n，见 AGENTS.md「代码风格」）
        error: err instanceof Error ? err.message : String(err),
      });
    }
  }

  /**
   * 处理来自 webview 的默认值读取请求（webview 挂载时触发）
   * 返回 settings.json 中的默认 model、thinking_effort 和 agentMode，
   * 使 webview 在新对话创建时能一次性使用正确默认值，避免先显示 manual 再跳变
   */
  private async handleRequestSettingsDefaults(): Promise<void> {
    try {
      // 全部来自宿主自己的快照：Core 不提供默认值，也不参与设置面板的展示。
      // 先重读一次磁盘，避免启动期读到残缺文件后一直停留在旧快照（见 SettingsStore.refreshFromDisk）。
      const snapshot = getSettingsStore().refreshFromDisk();
      const defaultModelRef = readActiveModelRef(snapshot);
      const thinkingMode = readDefaultThinkingEffort(snapshot);
      const agentMode = readDefaultAgentMode(snapshot);
      const webSearch = readDefaultWebSearch(snapshot);
      const payload = readLlmConfigPanelPayload(snapshot);
      const providerConfigured = !!payload.activeProvider && !!payload.apiKey;
      this.host.sendToWebview({
        type: 'settingsDefaults',
        // wire 协议保持扁平：模型身份拆成 model / provider 两个字段
        model: defaultModelRef?.model ?? '',
        provider: defaultModelRef?.provider,
        thinkingMode,
        agentMode,
        webSearch,
        language: this.getUiLanguageFromSettings(),
        fontSize: this.getUiFontSizeFromSettings(),
        thinkingAnimation: this.getUiThinkingAnimationFromSettings(),
        providerConfigured,
      });
      this.log(`[WebviewMessageHandler] Sent settings defaults: model=${defaultModelRef?.model ?? ''}, provider=${defaultModelRef?.provider ?? ''}, thinkingMode=${thinkingMode}, agentMode=${agentMode}, webSearch=${webSearch}, providerConfigured=${providerConfigured}`);
    } catch (err: any) {
      this.log(`[WebviewMessageHandler] Failed to send settings defaults: ${err.message}`);
      // 读取失败也要回一条：否则 webview 的 configReady 永远为 false，发送按钮会一直禁用。
      // 不带任何默认值，providerConfigured=false 会让输入框引导用户去设置页配置。
      this.host.sendToWebview({
        type: 'settingsDefaults',
        model: '',
        thinkingMode: undefined,
        agentMode: undefined,
        webSearch: false,
        language: this.getUiLanguageFromSettings(),
        fontSize: this.getUiFontSizeFromSettings(),
        thinkingAnimation: this.getUiThinkingAnimationFromSettings(),
        providerConfigured: false,
      });
    }
  }

  /** 从 settings.json 读取 UI 语言（同步，供消息回传使用） */
  private getUiLanguageFromSettings(): 'auto' | 'zh' | 'en' {
    try {
      return readUiLanguage();
    } catch {
      return 'auto';
    }
  }

  /** 从 settings.json 读取界面字号（同步，供消息回传使用） */
  private getUiFontSizeFromSettings(): 'medium' | 'large' | 'xlarge' {
    try {
      return readUiFontSize();
    } catch {
      return 'medium';
    }
  }

  /**
   * 从 settings.json 读取 thinking 动画风格（同步，供消息回传使用）。
   *
   * 这里的 try/catch 兜的是「配置文件读不出来」（与 `getUiFontSizeFromSettings` 同口径），
   * 不是给 UI 猜默认值：取值清单与默认值都在 `SettingsStore.readUiThinkingAnimation`。
   */
  private getUiThinkingAnimationFromSettings(): 'frames' | 'text' {
    try {
      return readUiThinkingAnimation();
    } catch {
      return 'frames';
    }
  }

  /**
   * 处理来自 webview 的对话空间统计请求。
   *
   * 在途请求合并（见 inFlightSpacesRequest）：回复经 sendToWebview 广播到发起方视图，
   * 后到者不再触发第二次 core 扫描。
   */
  private async handleRequestConversationSpaces(): Promise<void> {
    this.log(`[WebviewMessageHandler] requestConversationSpaces`);
    if (this.inFlightSpacesRequest) {
      await this.inFlightSpacesRequest;
      return;
    }
    this.inFlightSpacesRequest = (async () => {
      try {
        // 统计对象在 core 的数据目录内：经 UiRequest 索取
        const spaces = await requestConversationSpaces();
        this.host.sendToWebview({ type: 'conversationSpacesData', spaces });
      } catch (err: any) {
        this.log(`[WebviewMessageHandler] Failed to get conversation spaces: ${err.message}`);
        this.host.sendToWebview({
          // 只回传原始错误：前缀文案由 webview 的 i18n 拼（用户可见文本走 i18n）
          type: 'conversationSpacesError',
          error: String(err?.message ?? err),
        });
      } finally {
        this.inFlightSpacesRequest = null;
      }
    })();
    await this.inFlightSpacesRequest;
  }

  /**
   * 处理来自 webview 的对话空间清空请求
   */
  /**
   * 处理来自 webview 的 LLM 配置读取请求（用户点击设置按钮时触发）。
   * core 只提供配置事实，消息组装与投递在 WebViewUI。
   */
  private async handleRequestLLMConfig(message: Extract<WebviewToHostMessage, { type: 'requestLLMConfig' }>): Promise<void> {
    // 定向会话：多视图宿主据此把设置面板只弹到发起端（同一会话的其它视图不同步弹）
    const sessionId: string | undefined = message?.sessionId;
    await this.uiPort?.showLLMConfigPanel('request', sessionId ?? null);
  }

}
