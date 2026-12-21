/**
 * WebViewUI - 唯一的 UI 实现（宿主无关，不 import vscode / electron）
 *
 * 不 implements 任何事件契约：构造时把 CoreEventHandlers / CoreRequestHandlers
 * 两张映射表一次性注册到总线（穷尽检查由映射类型保证），
 * 需要通知 core 时通过注入的回调 / 总线。
 *
 * 持有 SessionUiState / ToolHandler / UserChoiceManager / WebviewMessageHandler；
 * 构造注入 host + spinDesign + conversations（三个契约，见 `docs/architecture/contracts.md`）。
 *
 * 渲染 handler 与控制面 handler 在一个类里按注释分区
 * （不拆 WebViewNotifier / WebViewController，见 ``docs/architecture/events.md 第 1 节）。
 */

import type { AssistantEventBus, CoreEvent, CoreEventHandlers, CoreRequestHandlers, SpinDesignReadResult } from '../shared/AssistantEventBus.js';
import type { ThinkingEffort } from '../shared/settingsSnapshot.js';
import { requireEventBus } from '../shared/AssistantEventBus.js';
import type { AgentMode, MessageData, StreamMessageData, StreamEndData, TodoEntry } from '../shared/types.js';
import type { ModelRef } from '../shared/llm/modelRef.js';
import type { ToolProgressData, PermissionResult } from '../shared/tools/Tool.js';
import type { UIHost, WebviewViewHandle } from './UIHost.js';
import { sameWorkspaceRef, type WorkspaceRef } from './workspaceRef.js';
import { resolveMachineName, workspaceAgentId } from './workspaceIdentity.js';
import {
  planTransferChannels,
  resolveCrossWorkspaceTarget,
  resolveTransferEnds,
  type CrossWorkspaceRoute,
  type CrossWorkspaceRouter,
} from './crossWorkspaceRouting.js';
import {
  fsEndpoint,
  LOCAL_PATH_STYLE,
  runSessionTransfer,
  transferPathIssue,
  viewEndpoint,
  type TransferEndpoint,
} from './workspaceTransfer.js';
import { requestWorkViewFileIo } from './coreFacts.js';
import { SshClient } from './standalone/sshClient.js';
import { authSourceFor } from './sshTarget.js';
import { SSH_WORKSPACE_SCHEME } from './workspaceRef.js';
import { hostname as osHostname } from 'os';
import type { SpinDesign } from './SpinDesign.js';
import type { ConversationManager } from './ConversationManager.js';
import type { UserChoiceOptions, UserChoiceResult } from '../shared/UserChoiceQueue.js';
import type { SessionRuntimeState } from '../shared/AssistantEventBus.js';
import type { NoticeLevel, NoticeParams } from '../shared/coreText.js';
import { CoreNoticeKeys } from '../shared/coreText.js';
import { SessionUiState } from './SessionUiState.js';
import { UserChoiceManager } from './ui/userChoice.js';
import { ToolHandler } from './ui/toolHandler.js';
import { WebviewMessageHandler, type WebviewRequestContext } from './ui/webviewMessageHandler.js';

import { pushToolProgress } from './queryActivity.js';
import { buildConversationLoadedPayload } from './conversationPayload.js';
import { readUiLanguage, readUiFontSize, readUiThinkingAnimation, requestBalance, requestSpinDesign } from './coreFacts.js';
import { markCoreReady } from './coreReadiness.js';
import { isTemporarySessionId } from '../shared/sessionResources.js';
import {
  readHasActiveProviderSetting,
  readLlmConfigPanelPayload,
  readMcpServersForDefaults,
} from './settingsRead.js';
import { getSettingsStore } from './SettingsStore.js';
import type { HostToWebviewMessage, HostToWebviewMessageWithoutSessionId } from './webviewMessages.js';
import type {
  WebViewUiPort,
  ConversationLoadedExtra,
  WebviewPoster,
  LLMConfigPanelTrigger,
  QueuedMessageState,
} from './ui/ports.js';

export class WebViewUI implements WebViewUiPort {
  private static instance: WebViewUI | undefined;

  /** 按会话的 UI 运行时状态（活动阶段 / 工具计数 / 查询计数） */
  public readonly sessionUi = new SessionUiState();

  /** 共享子模块 */
  private readonly userChoiceManager: UserChoiceManager;
  private readonly toolHandler: ToolHandler;
  private readonly webviewMessageHandler: WebviewMessageHandler;
  /** 投递器（WebviewPoster） */
  private readonly post: WebviewPoster;
  /** 总线（UiEvent 按会话路由回 core） */
  private readonly bus: AssistantEventBus;
  /** 跨工作区路由（specs/023） */
  private readonly router: CrossWorkspaceRouter;
  /** 跨工作区子代理 → 目标工作区引用与发起方会话（中止路由 / 目标消失时收敛） */
  private readonly crossWorkspaceLinks = new Map<
    string,
    { targetRef: WorkspaceRef; originSessionId: string }
  >();

  /** 三个契约（构造注入） */
  private readonly spinDesign: SpinDesign;
  private readonly conversations: ConversationManager;

  /**
   * 打开对话落定的两个宿主出口（多视图宿主 Electron 注入，单视图宿主不注入）。
   *
   * 「哪条对话已打开」在 Electron 是视图层事实（侧栏绿点、`UserChoiceQueue` 的 open
   * 判据），owner 是 `ChatViewManager`；而「内容是否真的装载完成 / 这次打开是否被拒」
   * 只有这里知道，因此由这里通知它，视图层不自己猜
   * （docs/architecture/contracts.md 的「loaded 不进列表流 / 状态流」一节）。
   */
  onConversationLoaded: ((sessionId: string) => void) | null = null;
  /** 本次打开被 Core 拒绝（会话被其它实例持有，specs/032 / US-66）：宿主撤销这次打开 */
  onConversationOpenRejected: ((sessionId: string) => void) | null = null;

  /**
   * 创建全局唯一实例。重复调用抛错（启动接线错误应在启动期暴露）。
   * bus 由 bootstrap 先创建并注册（setGlobalEventBus）。
   */
  static create(
    host: UIHost,
    bus: AssistantEventBus & CrossWorkspaceRouter,
    spinDesign: SpinDesign,
    conversations: ConversationManager,
    deps: {
      /** 宿主专属子模块工厂（VS Code: DocumentManager / buildDiffUris；Electron: 无预览句柄） */
      createUserChoiceManager: (post: WebviewPoster, closePreview: () => void, ui: WebViewUiPort) => UserChoiceManager;
      log: (...args: unknown[]) => void;
    },
  ): WebViewUI {
    if (WebViewUI.instance) {
      throw new Error('WebViewUI already created.');
    }
    const ui = new WebViewUI(host, bus, spinDesign, conversations, deps);
    WebViewUI.instance = ui;
    return ui;
  }

  /** 获取实例；未创建时抛错（替代静默 undefined） */
  static getInstance(): WebViewUI {
    if (!WebViewUI.instance) {
      throw new Error('WebViewUI not initialized. Call WebViewUI.create() first.');
    }
    return WebViewUI.instance;
  }

  private constructor(
    public readonly host: UIHost,
    bus: AssistantEventBus & CrossWorkspaceRouter,
    spinDesign: SpinDesign,
    conversations: ConversationManager,
    deps: {
      createUserChoiceManager: (post: WebviewPoster, closePreview: () => void, ui: WebViewUiPort) => UserChoiceManager;
      log: (...args: unknown[]) => void;
    },
  ) {
    this.spinDesign = spinDesign;
    this.conversations = conversations;
    this.log = deps.log;
    this.bus = bus;
    this.router = bus;

    this.post = (sessionId, message) => {
      this.postToWebview(sessionId, message);
    };

    this.userChoiceManager = deps.createUserChoiceManager(this.post, () => host.closePreview(), this);

    this.toolHandler = new ToolHandler({
      host,
      postToWebview: (sessionId, message) => this.postToWebview(sessionId, message),
      userChoiceManager: this.userChoiceManager,
    });

    this.webviewMessageHandler = new WebviewMessageHandler({
      host,
      postToWebview: (sessionId, message) => this.postToWebview(sessionId, message),
      postConversationLoaded: (sessionId, conversation, extra) =>
        this.postConversationLoaded(sessionId, conversation, extra),
      setTitle: (sessionID, title) => this.onTitleChanged(sessionID, title),
      userChoiceManager: this.userChoiceManager,
    });
    this.webviewMessageHandler.uiPort = this;

    // 初始化 UserChoiceQueue 回调
    this.userChoiceManager.initUserChoiceQueue();

    // ===================== 总线注册 =====================
    bus.onCoreEvents(this.buildCoreEventHandlers());
    bus.onCoreRequests(this.buildCoreRequestHandlers());
  }

  private log: (...args: unknown[]) => void;

  // ===================== WebViewUiPort（子模块端口）=====================

  /**
   * 补 sessionId 后投递到宿主 webview。
   * sessionId 由本函数统一补全；部分广播类消息的 wire 类型不含 sessionId 字段，
   * 多余字段经 postMessage 通道无害，故合并点收敛为一次受控断言。
   */
  postToWebview(sessionId: string, message: HostToWebviewMessageWithoutSessionId): void {
    this.host.sendToWebview({ ...message, sessionId } as HostToWebviewMessage);
  }

  /** 推送 conversationLoaded（含宿主注入的 activityPhase） */
  postConversationLoaded(
    sessionId: string,
    conversation: any,
    extra: ConversationLoadedExtra,
  ): void {
    // 长对话排查的锚点：整条会话要经 trimConversationForWebview 深拷贝 + 裁剪后再
    // 一次性投给 webview，消息数上千时这段耗时与载荷体量直接决定视图能不能打开。
    // 只记消息数与耗时（不重新序列化载荷——那会把这里的开销翻倍），
    // 落在宿主日志出口（Electron 走 fileLogger 的 host 组件）。
    const startedAt = Date.now();
    const payload = buildConversationLoadedPayload(sessionId, conversation, extra, {
      // 统一传（11.1 #2）：webview 依赖该字段恢复 thinking/text/tool 动画
      activityPhase: this.getActivityPhase(sessionId),
    });
    const messageCount = Array.isArray(payload.conversation?.messages)
      ? payload.conversation.messages.length
      : 0;
    this.log(
      `conversationLoaded: session=${sessionId} messages=${messageCount}`
        + ` metaEntries=${Object.keys(payload.toolMetaMap ?? {}).length}`
        + ` buildMs=${Date.now() - startedAt}`,
    );
    this.host.sendToWebview(payload);
    // 内容已装载完成：此刻这条对话才算「已打开」（Electron 侧栏绿点 / open 判据）
    this.onConversationLoaded?.(sessionId);
  }

  /** 会话标题变化通知（转调 onTitleChanged） */
  onTitleChangedPort(sessionId: string, title: string): void {
    this.onTitleChanged(sessionId, title);
  }

  onTitleChanged(sessionId: string, title: string): void {
    this.postToWebview(sessionId, { type: 'setTitle', title });
  }

  /**
   * 该会话的 UI 侧状态已释放（视图关闭 / 会话删除）：
   * fan-out 给所有持有 per-session 状态的子模块，各自清理。
   * 由 `releaseConversation` 统一调用（`docs/hosts/webview-ui.md` 第 1 / 9 节）。
   */
  dropSession(sessionId: string): void {
    this.sessionUi.dropSession(sessionId);                  // 阶段 / 工具计数 / 查询计数
    this.userChoiceManager.dropSession(sessionId);          // 挂起的选择回调 + diff 快照
    this.webviewMessageHandler.dropTrackedSession(sessionId); // tracked active session
    this.onQueuedMessage(sessionId, null);                  // 会话释放 → 清排队项（`docs/features/user-message-pipeline.md` FR-003）
  }

  /**
   * 登记 / 清除该会话的排队项（`queued === null` 表示清除）。
   *
   * 登记时带上 `uuid`：core 把消息并入 LLM 上下文后补发 `addMessage`（含 `messageUuid`），
   * webview 按 uuid 清除排队项（见 `docs/features/user-message-pipeline.md` 第 5 节）。
   */
  onQueuedMessage(sessionId: string, queued: QueuedMessageState | null): void {
    this.postToWebview(sessionId, queued === null
      ? { type: 'clearQueuedMessage' }
      : {
        type: 'queuedMessage',
        uuid: queued.uuid,
        content: queued.content,
        images: queued.images,
        filePath: queued.filePath,
        selectedLines: queued.selectedLines,
        fileHidden: queued.fileHidden,
      });
  }

  /** 当前活跃 session ID（委托 WebviewMessageHandler 维护的 UI 状态） */
  getActiveSessionId(): string | undefined {
    return this.webviewMessageHandler.getActiveSessionId();
  }

  /**
   * 该会话是否处于 open 状态（UserChoiceQueue 的投递判定）。
   *
   * 多视图宿主（Electron）由 `setOpenSessions` 同步「已打开会话」集合；未同步过的
   * 单视图宿主（VS Code）退化为 open == active == 当前显示的会话。
   */
  isSessionOpen(sessionId: string): boolean {
    return this.webviewMessageHandler.isSessionOpen(sessionId);
  }

  /**
   * 宿主同步「已打开会话视图」集合（多视图宿主；视图创建 / 销毁 / LRU 淘汰时调用）。
   * 单视图宿主不调用：其 open 语义等同于 active。
   */
  setOpenSessions(sessionIds: string[]): void {
    this.webviewMessageHandler.setOpenSessions(sessionIds);
  }

  /**
   * 宿主切换前台会话时同步「当前活跃 session」。
   *
   * 多视图宿主（Electron）切到已打开的视图不会再触发 loadConversation /
   * startNewConversation，必须由宿主在活动视图变化时显式调用，否则 handler 的
   * tracked active session 会停在旧视图，按会话解析的数据（project skills / MCP
   * 启用列表）会取到别的标签页的工作目录。
   */
  setActiveSessionId(sessionId: string | undefined): void {
    this.webviewMessageHandler.setActiveSessionId(sessionId);
  }

  /** 打开 Spin 设计器（按当前活跃会话路由；数据经 Core 读取） */
  async openSpinDesign(): Promise<void> {
    await this.openSpinDesignForSession(this.getActiveSessionId() ?? null);
  }

  /**
   * 打开设计器并把首次读取失败转成该会话的 notice。
   *
   * `spin.json` 与技能清单都归 Core（`docs/core/standalone-core-boundaries.md` 第 2 节），
   * 宿主不再按工作目录读本地磁盘；`sessionId` 是路由键，`null` 表示没有会话。
   */
  private async openSpinDesignForSession(sessionId: string | null): Promise<void> {
    try {
      await this.spinDesign.open(sessionId);
    } catch (err) {
      this.log(`Error opening spin design: ${err}`);
      if (sessionId) {
        this.onNotice(sessionId, CoreNoticeKeys.spinCannotRead, {}, 'error');
      }
    }
  }

  /** 重新读取并分发对话列表（转调 ConversationManager.refresh） */
  refreshConversations(): Promise<void> {
    return this.conversations.refresh();
  }

  /** 最近一次会话运行时状态快照（Standalone 下拉取不能用进程内的 sessionRuntime） */
  getSessionRuntimeStatesSnapshot(): readonly SessionRuntimeState[] {
    return this.conversations.getSessionStatesSnapshot();
  }

  /**
   * 该会话自己的查询是否在跑（`conversationLoaded.hasActiveQuery` 的来源）。
   *
   * 只读 `SessionUiState` 的查询计数（本会话自己的消费循环），不读 `sessionRuntime.idle`
   * ——后者含后台子代理 / 后台 Bash / 压缩，会把「父会话空闲、后台子代理在等用户」
   * 误判成父会话有活跃查询（docs/hosts/webview-ui.md）。
   */
  isQueryActive(sessionId: string): boolean {
    return this.sessionUi.isQueryActive(sessionId);
  }

  /** 记录会话活动，重置该会话的空闲关闭计时（空闲回收是 VS Code 专属，见 `docs/architecture/contracts.md` 第 4 节） */
  noteSessionActivity(sessionId: string): void {
    this.conversations.noteSessionActivity(sessionId);
  }

  // ===================== 事件处理器（私有，命名与事件 type 对应）=====================

  private buildCoreEventHandlers(): CoreEventHandlers {
    return {
      // ===== 连接生命周期 =====
      // Core 处理完宿主环境与配置快照（`docs/architecture/core-ui-separation.md` 第 7 节）。
      // 每次重新推送快照后都会再来一次；宿主侧只记录闩锁状态，不触发渲染。
      coreReady: () => markCoreReady(),

      // ===== 渲染 =====
      message: (e) => this.onMessage(e.sessionId, e.data),
      streamMessage: (e) => this.onStreamMessage(e.sessionId, e.data),
      streamEnd: (e) => this.onStreamEnd(e.sessionId, e.data),
      toolCall: (e) => this.onToolCall(e.sessionId, e.toolUseId, e.toolName, e.messageUuid),
      toolResult: (e) => {
        this.onToolResult(e.sessionId, e.toolUseId, e.toolName, e.output, e.status);
        // 宿主旁路观察（specs/030 FR-001）：webview 渲染照常，Electron 侧解析
        // Write 新建文件后刷新侧栏文件树
        this.host.onToolResult(e);
      },
      toolArgsUpdated: (e) => this.onToolArgsUpdated(e.sessionId, e.toolUseId, e.args),
      toolProgress: (e) => this.onToolProgress(e.sessionId, e.toolUseId, e.progress),
      aiBegin: (e) => this.onAIBegin(e.sessionId),
      aiEnd: (e) => this.onAIEnd(e.sessionId),
      messagesReplaced: (e) => this.onMessagesReplaced(e.sessionId, e.messages),
      // 对话级回退完成（specs/039 FR-006）：截断后的消息序列已由 `messagesReplaced`
      // 整批下发，这里只把结果摘要交给 webview（提示删了多少条 / 哪些文件没恢复成）
      conversationRewoundDone: (e) => this.postToWebview(e.sessionId, {
        type: 'conversationRewoundDone',
        targetUuid: e.targetUuid,
        removed: e.removed,
        files: e.files,
        skipped: e.skipped,
        hadBash: e.hadBash,
        error: e.error,
      }),

      // ===== 控制面 =====
      queryBegin: (e) => this.onQueryBegin(e.sessionId),
      queryEnd: (e) => this.onQueryEnd(e.sessionId),
      titleChanged: (e) => this.onTitleChanged(e.sessionId, e.title),
      sessionCreated: (e) => this.onSessionCreated(e.sessionId),
      conversationListChanged: () => this.onConversationListChanged(),
      conversationSpaceCleared: (e) => this.onConversationSpaceCleared(e.dirName, e.result),
      sessionRuntimeChanged: (e) => this.onSessionRuntimeChanged(e.states),
      todosChanged: (e) => this.onTodosChanged(e.sessionId, e.todos),
      spinDesignDataChanged: () => this.onSpinDesignDataChanged(),
      workModeChanged: (e) => this.onWorkModeChanged(e.sessionId, e.workMode),
      highlightLanguagesUsed: (e) => this.onHighlightLanguagesUsed(e.languages),
      compactBegin: (e) => this.onCompactBegin(e.sessionId),
      compactEnd: (e) => this.onCompactEnd(e.sessionId, e.result),
      commandDispatched: (e) => void this.onCommandSend(e.commandName, e.args, e.sessionId),
      sessionConfigChanged: (e) => this.onSessionConfigChanged(e.sessionId, e.change),

      // ===== 宿主事实（不投递 webview）=====
      // 远程工作区文件变化由 Core 上报，只有宿主查看器窗口消费（specs/018 FR-002）。
      workspaceFileChanged: (e) => this.host.onWorkspaceFileChanged(e),

      // ===== 瞬时提示 =====
      notice: (e) => this.onNotice(e.sessionId, e.key, e.params, e.level),

      // ===== 跨工作区子代理（specs/023）=====
      // 目标工作区 Core 的 Reply 到达：按发起方会话路由回投（sessionId 已由宿主登记）。
      crossWorkspaceAgentReplyRequested: (e) =>
        this.onCrossWorkspaceAgentReplyRequested(e.sessionId, e.fromSessionId, e.content),
      // 发起方 Core 中止：按 link 表找到目标 Connection 下发 abort。
      crossWorkspaceAgentAbortRequested: (e) =>
        this.onCrossWorkspaceAgentAbortRequested(e.sessionId),
      // 目标工作区 Core 结束：通知发起方 Core 注销远程登记并释放槽位。
      crossWorkspaceAgentEnded: (e) =>
        this.onCrossWorkspaceAgentEnded(e.sessionId, e.subSessionId),
      // 发起方对运行中跨工作区子代理的追加消息：按 link 表路由到目标 Connection
      // （specs/063 FR-002），目标 Core 按既有 agentReplyReceived 语义入队。
      crossWorkspaceAgentAppendMessageRequested: (e) =>
        this.onCrossWorkspaceAgentAppendMessageRequested(e.sessionId, e.content),
      // 发起方 RemoteBash 中止（specs/068 FR-004）：按目标身份路由取消事件到目标 Core。
      crossWorkspaceRemoteBashCancelRequested: (e) =>
        this.onCrossWorkspaceRemoteBashCancelRequested(
          e.sessionId,
          e.targetWorkspaceId,
          e.executionId,
        ),

      // ===== 用户选择作废（specs/050 FR-001）=====
      // Core 宣告这次 userChoice 已放弃（回复超时 / 会话 abort）：按请求标识拒答队列、
      // 收掉 webview 选择框。`waiting` 归零由 Core 自己置位，这里不补发
      // `userChoicePendingChanged`（避免第二个写入点）。
      userChoiceCanceled: (e) =>
        this.userChoiceManager.cancelUserChoice(e.sessionId, e.choiceRequestId),

      // ===== 日志 =====
      log: (e) => this.log(e.message),
    };
  }

  private buildCoreRequestHandlers(): CoreRequestHandlers {
    return {
      toolPermissionRequested: (r) =>
        this.requestToolPermission(r.sessionId, r.toolUseId, r.toolName, r.permResult, r.displayArgs, r.agentMode),
      userChoice: (r) => this.requestUserChoice(r.sessionId, r.options),
      crossWorkspaceAgentRequested: (r) => Promise.resolve(this.requestCrossWorkspaceAgent(r)),
      crossWorkspaceTransferRequested: (r) => this.requestCrossWorkspaceTransfer(r),
      crossWorkspaceRemoteBashRequested: (r) => this.requestCrossWorkspaceRemoteBash(r),
    };
  }

  /** 目标工作区 Core 的 Reply 到达：按发起方会话路由回投（specs/023 FR-003） */
  private onCrossWorkspaceAgentReplyRequested(
    originSessionId: string,
    fromSessionId: string,
    content: string,
  ): void {
    this.bus.emitToCore({
      type: 'agentReplyReceived',
      sessionId: originSessionId,
      fromSessionId,
      content,
    });
  }

  /** 发起方中止：按 link 表找到目标 Connection 下发 abort（specs/023 FR-006） */
  private onCrossWorkspaceAgentAbortRequested(subSessionId: string): void {
    const link = this.crossWorkspaceLinks.get(subSessionId);
    if (!link) {
      this.log(`[cross-workspace] abort requested for unknown sub-agent ${subSessionId}`);
      return;
    }
    const target = this.router.connectionForWorkspace(link.targetRef);
    if (!target) {
      // 目标不可达：按已结束收敛，不让发起方永久停在黄色态
      this.log(`[cross-workspace] abort target workspace is not open for ${subSessionId}`);
      this.completeCrossWorkspaceAgent(link.originSessionId, subSessionId);
      return;
    }
    target.emitToCore({ type: 'abortRequested', sessionId: subSessionId });
  }

  /** 目标工作区 Core 结束：通知发起方 Core 注销远程登记并释放槽位（specs/023 FR-010） */
  private onCrossWorkspaceAgentEnded(originSessionId: string, subSessionId: string): void {
    this.completeCrossWorkspaceAgent(originSessionId, subSessionId);
  }

  /**
   * 发起方追加消息：按 link 表找到目标 Connection，翻译成 `agentReplyReceived` 投递
   * （specs/063 FR-002）。link 缺失（子代理已结束收敛 / 目标工作区已关闭）与连接不可达
   * 都是该规格「边界与错误路径」定义好的丢弃路径：消息没有可投递的存活目标，记日志
   * 即可——槽位收敛仍由 ended 事件独占，这里不做收敛。
   */
  private onCrossWorkspaceAgentAppendMessageRequested(
    subSessionId: string,
    content: string,
  ): void {
    const link = this.crossWorkspaceLinks.get(subSessionId);
    if (!link) {
      this.log(`[cross-workspace] append message requested for unknown sub-agent ${subSessionId}`);
      return;
    }
    const target = this.router.connectionForWorkspace(link.targetRef);
    if (!target) {
      this.log(`[cross-workspace] append target workspace is not open for ${subSessionId}`);
      return;
    }
    target.emitToCore({
      type: 'agentReplyReceived',
      sessionId: subSessionId,
      fromSessionId: link.originSessionId,
      content,
    });
  }

  private completeCrossWorkspaceAgent(originSessionId: string, subSessionId: string): void {
    this.crossWorkspaceLinks.delete(subSessionId);
    this.bus.emitToCore({
      type: 'crossWorkspaceAgentCompleted',
      sessionId: originSessionId,
      subSessionId,
    });
  }

  /**
   * 跨工作区 RemoteBash 中止（specs/068 FR-004）：按发起会话解析来源工作区，再把
   * `targetWorkspaceId` 解析成目标 Connection 下发 `UiEvent.remoteBashCancelRequested`。
   *
   * 目标未打开 / 歧义 / 已关闭 / 连接不存在都只记日志丢弃——取消是 fire-and-forget，
   * 发起方工具调用已经按中断收尾，不需要回执。
   */
  private onCrossWorkspaceRemoteBashCancelRequested(
    originSessionId: string,
    targetWorkspaceId: string,
    executionId: string,
  ): void {
    let origin: CrossWorkspaceRoute;
    try {
      origin = this.router.connectionForSession(originSessionId);
    } catch (error) {
      this.log(
        `[cross-workspace] cancel origin session ${originSessionId} unresolved: ${String(error)}`,
      );
      return;
    }
    const machineName = resolveMachineName(process.platform, process.env, osHostname());
    const resolved = resolveCrossWorkspaceTarget(
      this.host.getOpenWorkspaceRefs(),
      origin.workspaceRef,
      targetWorkspaceId,
      machineName,
    );
    if (resolved.kind !== 'target') {
      this.log(
        `[cross-workspace] cancel target unavailable (${resolved.kind}): ${targetWorkspaceId}`,
      );
      return;
    }
    const target = this.router.connectionForWorkspace(resolved.ref);
    if (!target) {
      this.log(`[cross-workspace] cancel target workspace is not open: ${targetWorkspaceId}`);
      return;
    }
    target.emitToCore({ type: 'remoteBashCancelRequested', executionId });
  }

  /**
   * 跨工作区命令执行（specs/068 FR-002 / FR-003）：解析目标工作区身份 → 向目标
   * Connection 发 `UiRequest.remoteBashRequested` → 原样回传结果或 `{ error }`。
   *
   * 目标解析与 `Agent.target` 同口径；目标等于发起工作区一律报错（同工作区请用 Bash）。
   */
  private async requestCrossWorkspaceRemoteBash(
    request: Extract<
      import('../shared/AssistantEventBus.js').CoreRequest,
      { type: 'crossWorkspaceRemoteBashRequested' }
    >,
  ): Promise<
    | {
        output: string;
        exitCode: number;
        canceled: boolean;
      }
    | { error: string }
  > {
    let origin: CrossWorkspaceRoute;
    try {
      origin = this.router.connectionForSession(request.sessionId);
    } catch (error) {
      return { error: `cannot resolve origin session ${request.sessionId}: ${String(error)}` };
    }
    const machineName = resolveMachineName(process.platform, process.env, osHostname());
    const resolved = resolveCrossWorkspaceTarget(
      this.host.getOpenWorkspaceRefs(),
      origin.workspaceRef,
      request.targetWorkspaceId,
      machineName,
    );
    if (resolved.kind === 'local') {
      return {
        error: 'target workspace must be another workspace; use Bash for the current workspace',
      };
    }
    if (resolved.kind === 'missing') {
      return { error: `target workspace is not open: ${request.targetWorkspaceId}` };
    }
    if (resolved.kind === 'ambiguous') {
      return { error: `target workspace identity is ambiguous: ${request.targetWorkspaceId}` };
    }
    const target = this.router.connectionForWorkspace(resolved.ref);
    if (!target) {
      return { error: `target workspace is not connected: ${request.targetWorkspaceId}` };
    }
    if (!target.isReady()) {
      return { error: `target workspace is not ready: ${request.targetWorkspaceId}` };
    }
    try {
      return await target.requestCore({
        type: 'remoteBashRequested',
        executionId: request.executionId,
        workspacePath: resolved.ref.path,
        command: request.command,
        cwd: request.cwd,
        detach: request.detach,
      });
    } catch (error) {
      return {
        error: `target workspace is not available (${request.targetWorkspaceId}): ${String(error)}`,
      };
    }
  }

  /**
   * 目标工作区关闭 / 连接丢失：该工作区上的跨工作区子代理按结束收敛（specs/023 FR-010）。
   *
   * 由 bootstrap 在工作区关闭与连接丢失两处调用；只处理 link 表里指向该工作区的项。
   */
  onWorkspaceUnavailable(ref: WorkspaceRef): void {
    for (const [subSessionId, link] of [...this.crossWorkspaceLinks]) {
      if (sameWorkspaceRef(link.targetRef, ref)) {
        this.completeCrossWorkspaceAgent(link.originSessionId, subSessionId);
      }
    }
  }

  /**
   * 跨工作区派发（specs/023 FR-002）：解析目标工作区身份 → 在目标 Connection 建子代理会话。
   *
   * 失败一律返回 `{ error }`（Core 侧转成工具错误）：目标未打开 / 身份歧义 / 目标
   * Core 未就绪都不创建任何会话。target 等于来源工作区时返回 `{ local: true }`，
   * 由 Core 按缺省策略建本机子代理。
   */
  private requestCrossWorkspaceAgent(
    request: Extract<import('../shared/AssistantEventBus.js').CoreRequest, { type: 'crossWorkspaceAgentRequested' }>,
  ): { sessionId: string } | { local: true } | { error: string } {
    let origin: CrossWorkspaceRoute;
    try {
      origin = this.router.connectionForSession(request.sessionId);
    } catch (error) {
      return { error: `cannot resolve origin session ${request.sessionId}: ${String(error)}` };
    }
    const machineName = resolveMachineName(process.platform, process.env, osHostname());
    const resolved = resolveCrossWorkspaceTarget(
      this.host.getOpenWorkspaceRefs(),
      origin.workspaceRef,
      request.targetWorkspaceId,
      machineName,
    );
    if (resolved.kind === 'local') {
      return { local: true };
    }
    if (resolved.kind === 'missing') {
      return { error: `target workspace is not open: ${request.targetWorkspaceId}` };
    }
    if (resolved.kind === 'ambiguous') {
      return { error: `target workspace identity is ambiguous: ${request.targetWorkspaceId}` };
    }
    const target = this.router.connectionForWorkspace(resolved.ref);
    if (!target) {
      return { error: `target workspace is not connected: ${request.targetWorkspaceId}` };
    }
    if (!target.isReady()) {
      return { error: `target workspace is not ready: ${request.targetWorkspaceId}` };
    }
    const subSessionId = `sub_${Date.now()}_${Math.random().toString(36).slice(2, 9)}`;
    // 新会话在目标 Connection 里尚不存在：先登记归属，后续 UiEvent（abort / close）才路由得到
    this.router.assignSession(subSessionId, resolved.ref);
    const originWorkspaceId = workspaceAgentId(origin.workspaceRef, machineName);
    this.crossWorkspaceLinks.set(subSessionId, {
      targetRef: resolved.ref,
      originSessionId: request.sessionId,
    });
    target.emitToCore({
      type: 'remoteSubAgentStarted',
      sessionId: subSessionId,
      workspacePath: resolved.ref.path,
      role: request.role,
      prompt: request.prompt,
      description: request.description,
      // 创建方身份（目标 Core 据此写 creator，specs/025 FR-002）：宿主只填这两个字段，
      // 设置原样透传（specs/024 FR-004 / specs/025 FR-005），宿主不是写入点
      originWorkspaceId,
      originSessionId: request.sessionId,
      agentMode: request.agentMode,
      thinkingEffort: request.thinkingEffort,
      model: request.model,
      provider: request.provider,
      webSearch: request.webSearch,
      mcpServers: request.mcpServers,
    });
    return { sessionId: subSessionId };
  }

  /**
   * 跨工作区文件传输（specs/028 FR-002 / FR-003）：解析两端 → 守卫 → 执行。
   *
   * 守卫逐项报错、两端零写入：两端同工作区（本工具仅服务跨工作区）、两端都不是
   * 发起会话所属工作区、身份未打开 / 歧义 / 远程端未就绪。远程端按
   * `WorkspaceRef.endpoint` 建传输专用的 SSH 连接（口令与接入同源），本地端直连
   * fs；SSH↔SSH 由传输引擎逐文件流式中继，不经第三台机器。
   */
  private async requestCrossWorkspaceTransfer(
    request: Extract<import('../shared/AssistantEventBus.js').CoreRequest, { type: 'crossWorkspaceTransferRequested' }>,
  ): Promise<
    | {
        files: number;
        bytes: number;
        skippedSymlinks: number;
        sourceWorkspaceId: string;
        destWorkspaceId: string;
        paths: string[];
      }
    | { error: string }
  > {
    let origin: CrossWorkspaceRoute;
    try {
      origin = this.router.connectionForSession(request.sessionId);
    } catch (error) {
      return { error: `cannot resolve origin session ${request.sessionId}: ${String(error)}` };
    }
    const machineName = resolveMachineName(process.platform, process.env, osHostname());
    // 两端解析与守卫（specs/028 FR-002）是纯函数，矩阵用例在
    // `src/test/crossWorkspaceTransfer.test.ts`
    const ends = resolveTransferEnds(
      this.host.getOpenWorkspaceRefs(),
      origin.workspaceRef,
      request.sourceTarget,
      request.destTarget,
      machineName,
    );
    if (ends.kind === 'error') return { error: ends.error };
    const { sourceRef, destRef } = ends;
    // 视图端（specs/056 FR-001）：`originInView` 是发起方 Core 给出的事实，「哪一端是
    // 发起工作区」用与守卫同一份比较函数判定——宿主不读 `storage`、不重算归属。
    // 判定与守卫同住一个纯函数，矩阵用例在 `src/test/crossWorkspaceTransfer.test.ts`。
    const channels = planTransferChannels({
      originRef: origin.workspaceRef,
      sourceRef,
      destRef,
      originInView: request.originInView,
      sourceRelative: request.sourceRelative,
      targetRelative: request.targetRelative,
      sourcePath: request.sourcePath,
      targetPath: request.targetPath,
    });
    if (channels.kind === 'error') return { error: channels.error };
    // 远程端建传输专用 SSH 连接；建完再搬运，失败即报错、两端零写入
    const sshClients: SshClient[] = [];
    const endpointFor = async (
      ref: WorkspaceRef,
      label: string,
      endpointInView: boolean,
    ): Promise<TransferEndpoint | { error: string }> => {
      // 视图端：字节经 Core 转交代理，不建 SSH 连接也不碰本地文件系统
      if (endpointInView) {
        // 端点把绝对路径换算成「相对发起工作区根」的相对路径，与 Core 算相对路径时用的是
        // 同一个根（`origin.workspaceRef.path`）；写法口径同样取本机——视图端收到的也是
        // 发起工作区的真实绝对路径（Windows 上是 `D:\...`，不是 `/...`）
        return viewEndpoint({
          root: origin.workspaceRef.path,
          pathStyle: LOCAL_PATH_STYLE,
          request: (payload) => requestWorkViewFileIo(request.sessionId, payload),
        });
      }
      if (ref.endpoint === null) return fsEndpoint();
      if (ref.scheme !== SSH_WORKSPACE_SCHEME) {
        return { error: `unsupported workspace scheme for transfer (${label}): ${ref.scheme}` };
      }
      const { host, port, user, auth } = ref.endpoint;
      // 只看「有没有凭证」：口令与私钥身份都能建传输连接（specs/053 FR-007 / AC-18）
      if (user === null || auth === null) {
        return { error: `workspace credentials are unavailable (${label}): ${workspaceAgentId(ref, machineName)}` };
      }
      // 就绪判定与 specs/023 同口径：传输不依赖目标 Core 的会话，但要求工作区连接活着
      const route = this.router.connectionForWorkspace(ref);
      if (!route || !route.isReady()) {
        return { error: `target workspace is not ready: ${workspaceAgentId(ref, machineName)}` };
      }
      const client = new SshClient(
        { host, port: port ?? 22, user, auth: authSourceFor(auth) },
        (...args: unknown[]) => this.log(args.map((arg) => String(arg)).join(' ')),
      );
      sshClients.push(client);
      try {
        await client.connect();
        return await client.transferEndpoint();
      } catch (error) {
        return { error: `cannot open transfer channel to ${workspaceAgentId(ref, machineName)}: ${String(error)}` };
      }
    };
    try {
      const sourceEnd = await endpointFor(sourceRef, 'source', channels.sourceView);
      if ('error' in sourceEnd) return { error: sourceEnd.error };
      const destEnd = await endpointFor(destRef, 'destination', channels.destView);
      if ('error' in destEnd) return { error: destEnd.error };
      // 路径写法按**该端**的机器判（specs/028 FR-001）：跨平台传输两端可以不同口径，
      // 文案要点名写法；Windows 端的无盘符绝对路径落点取决于宿主进程当前盘，一并拒绝。
      const sourceIssue = transferPathIssue(sourceEnd, request.sourcePath);
      if (sourceIssue) return { error: `source path ${sourceIssue}` };
      const targetIssue = transferPathIssue(destEnd, request.targetPath);
      if (targetIssue) return { error: `target path ${targetIssue}` };
      try {
        const counts = await runSessionTransfer({
          sessionId: request.sessionId,
          source: sourceEnd,
          sourcePath: request.sourcePath,
          dest: destEnd,
          destPath: request.targetPath,
        });
        return {
          files: counts.files,
          bytes: counts.bytes,
          skippedSymlinks: counts.skippedSymlinks,
          paths: counts.paths,
          sourceWorkspaceId: workspaceAgentId(sourceRef, machineName),
          destWorkspaceId: workspaceAgentId(destRef, machineName),
        };
      } catch (error) {
        // abort 中转取消的传输按「已取消」收尾，Core 侧映射为工具被中止（specs/028 FR-007）
        if (error instanceof Error && error.name === 'AbortError') {
          return { error: 'transfer canceled' };
        }
        return { error: error instanceof Error ? error.message : String(error) };
      }
    } finally {
      for (const client of sshClients) client.dispose();
    }
  }

  // --- 渲染 handler ---

  onMessage(sessionId: string, data: MessageData): void {
    this.postToWebview(sessionId, { type: 'addMessage', ...data });
    // 用户消息已进入持久化流程：刷新对话列表，使打开中的历史列表同步 messageCount
    if (data.role === 'user') {
      this.onConversationListChanged();
    }
  }

  onStreamMessage(sessionId: string, data: StreamMessageData): void {
    if (data.role === 'assistant' && data.accumulated && !data.accumulated.trim()) {
      return;
    }
    // 流式阶段决定当前是 thinking 还是 assistant 文本输出
    if (data.role === 'assistant') {
      this.sessionUi.markText(sessionId);
    } else {
      this.sessionUi.markThinking(sessionId);
    }
    this.postToWebview(sessionId, {
      type: 'streamMessage',
      role: data.role,
      delta: data.delta,
      accumulated: data.accumulated,
      streamId: data.streamId,
    });
  }

  onStreamEnd(sessionId: string, data: StreamEndData): void {
    this.postToWebview(sessionId, {
      type: 'streamEnd',
      role: data.role,
      accumulated: data.accumulated,
      usage: data.usage,
      streamId: data.streamId,
    });
  }

  private setThinkingAnimation(sessionId: string, show: boolean): void {
    this.postToWebview(sessionId, { type: 'showThinkingAnimation', show });
  }

  onToolCall(sessionId: string, toolUseId: string, toolName: string, messageUuid: string): void {
    this.sessionUi.markToolPhase(sessionId);
    this.toolHandler.onToolCall(sessionId, toolUseId, toolName, messageUuid);
  }

  /**
   * 工具收尾：递减工具计数，并在本会话仍有活跃查询时重新点亮 thinking 动画。
   *
   * 工具卡片在 webview 里收尾即熄灭风车（`shouldKeepThinkingForToolCard` 让位），而
   * 到下一轮 `aiBegin` 之间 Core 还要落盘工具结果、重算 meta.json 的消息数、刷新对话
   * 列表、组装提示词、估算上下文、必要时自动压缩——这段窗口没有任何别的过程指示，
   * 远程 SSH 多会话并行时被放大成肉眼可见的「卡住」（docs/hosts/webview-ui.md 第 6 节）。
   * 查询已收尾（中止后的取消结果等）时 `isQueryActive` 为假，不点亮。
   */
  onToolResult(sessionId: string, toolUseId: string, toolName: string, output: string, status: 'success' | 'error'): void {
    this.sessionUi.endToolPhase(sessionId);
    if (this.sessionUi.isQueryActive(sessionId)) {
      this.setThinkingAnimation(sessionId, true);
    }
    this.toolHandler.onToolResult(sessionId, toolUseId, toolName, output, status);
  }

  onToolArgsUpdated(sessionId: string, toolUseId: string, args: Record<string, unknown>): void {
    this.postToWebview(sessionId, {
      type: 'updateToolArgs',
      toolCallId: toolUseId,
      toolArgs: args,
    });
  }

  onToolProgress(sessionId: string, toolUseId: string, progress: ToolProgressData): void {
    pushToolProgress(sessionId, toolUseId, progress, (sid, message) =>
      this.postToWebview(sid, message));
  }

  onAIBegin(sessionId: string): void {
    this.sessionUi.markThinking(sessionId);
    this.setThinkingAnimation(sessionId, true);
    this.postToWebview(sessionId, { type: 'aiBegin' });
  }

  /**
   * 本轮 LLM 调用结束。
   *
   * 「一轮」不等于「一次查询」：工具批次之后 Core 会紧接着发起下一轮（中间还夹着落盘、
   * 列表刷新、提示词组装与上下文估算，必要时还有自动压缩）。因此这里只在**查询已经
   * 收尾**时熄灭 thinking；查询仍在进行时保持点亮，下一轮开始只是重复一次「显示」。
   * 查询收尾的唯一收敛点是 `onQueryEnd`（它显式关动画，覆盖中断路径没有 `aiEnd` 的情况）。
   */
  onAIEnd(sessionId: string): void {
    // 查询仍在进行 → 阶段回 thinking（等待下一轮）；查询已收尾 → idle
    if (this.sessionUi.isQueryActive(sessionId)) {
      this.sessionUi.markThinking(sessionId);
    } else {
      this.sessionUi.markIdle(sessionId);
      this.setThinkingAnimation(sessionId, false);
    }
    this.postToWebview(sessionId, { type: 'aiEnd' });
    // 每轮 LLM 调用后刷新余额
    this.fetchAndSendBalance(sessionId);
  }

  /** 整批替换该会话显示的消息（core 的 messagesReplaced：压缩后重建 / 展开归档） */
  onMessagesReplaced(sessionId: string, messages: readonly MessageData[]): void {
    this.postToWebview(sessionId, { type: 'messagesReplaced', messages: [...messages] });
  }

  // --- 控制面 handler ---

  /**
   * 工具调用开始前（CoreRequest.toolPermissionRequested 的处理方）：
   * 显示工具卡片；permResult.behavior === 'ask' 时弹确认框并回传用户选择。
   */
  requestToolPermission(
    sessionId: string,
    toolUseId: string,
    toolName: string,
    permResult: PermissionResult,
    displayArgs: Record<string, unknown>,
    agentMode: AgentMode,
  ): Promise<PermissionResult> {
    // 进入工具阶段（包括等待用户授权/权限检查），thinking 动画应让位于工具卡片
    this.sessionUi.beginToolPhase(sessionId);
    return this.toolHandler.requestToolPermission(sessionId, toolUseId, toolName, permResult, displayArgs, agentMode);
  }

  requestUserChoice(sessionId: string, options: UserChoiceOptions): Promise<UserChoiceResult> {
    return this.userChoiceManager.requestUserChoice(sessionId, options);
  }

  /**
   * 查询开始。
   * 同一 session 可能被多个调用方同时标记 begin，由 SessionUiState 计数去重，
   * 保证一次查询只发一次 queryBegin/queryEnd。
   */
  onQueryBegin(sessionId: string): void {
    if (!this.sessionUi.beginQuery(sessionId)) {
      this.log(`Ignoring nested queryBegin for session: ${sessionId}`);
      return;
    }
    // 查询开始时立即显示 thinking 动画，覆盖前置耗时
    this.sessionUi.markThinking(sessionId);
    this.setThinkingAnimation(sessionId, true);
    this.postToWebview(sessionId, { type: 'queryBegin' });
  }

  onQueryEnd(sessionId: string): void {
    if (!this.sessionUi.endQuery(sessionId)) {
      // 没有对应的 queryBegin（重复 onQueryEnd），忽略，保证一次查询只发一次 queryEnd
      this.log(`Ignoring redundant queryEnd for session: ${sessionId}`);
      return;
    }
    this.sessionUi.markIdle(sessionId);
    // 查询结束必须关闭 thinking 动画：中断（尤其子代理中断）可能没有 onAIEnd，
    // 若只发 queryEnd 会让 webview 的 thinking 动画残留。（统一显式发，11.1 #4）
    this.setThinkingAnimation(sessionId, false);
    this.postToWebview(sessionId, { type: 'queryEnd' });
    // 查询结束代表消息已持久化完成：推送最新对话列表，历史列表打开时条数实时更新
    this.onConversationListChanged();
  }

  onSessionCreated(sessionId: string): void {
    this.postToWebview(sessionId, { type: 'initSessionState' });
  }

  /**
   * 对话列表数据变化（磁盘元数据）→ ConversationManager.onConversationListChanged。
   * 活动目录立即重读、其余目录的快照标记脏（切换标签页命中脏快照时后台补读）。
   * 「立即还是节流、推给哪些界面」由 ConversationManager 决定，core 不参与。
   */
  onConversationListChanged(): void {
    void this.conversations.onConversationListChanged();
  }

  /**
   * 对话空间清空回执 → 设置面板的完成 / 失败通知。
   *
   * 这条下行消息是 LLMConfigPanel 的删除按钮从「删除中」恢复的**唯一**信号
   * （webviewMessages 的 `conversationSpaceCleared` / `conversationSpacesError`）：
   * UiEvent 是 fire-and-forget，core 的回执丢了面板就会永远停在「删除中」，
   * 因此成功与失败都必须转发，不做静默丢弃。
   */
  private onConversationSpaceCleared(
    dirName: string,
    result: Extract<CoreEvent, { type: 'conversationSpaceCleared' }>['result'],
  ): void {
    if (result.status === 'complete') {
      this.host.sendToWebview({
        type: 'conversationSpaceCleared',
        dirName,
        removedFiles: result.removedFiles,
        removedBytes: result.removedBytes,
      });
    } else {
      // 只回传原始错误：前缀文案由 webview 的 i18n 拼（与统计失败同口径）
      this.host.sendToWebview({
        type: 'conversationSpacesError',
        error: result.message,
      });
    }
  }

  /**
   * 会话运行时状态变化（idle / waiting）→ conversations.updateSessionStates(states)。
   * 只读：sessionUi 的活跃计数由 queryBegin/queryEnd 自维护，本 handler 不写回。
   */
  onSessionRuntimeChanged(states: readonly SessionRuntimeState[]): void {
    this.conversations.updateSessionStates(states);
  }

  /**
   * 会话 Todo 清单变更 → 直接转发给 webview（`docs/features/todo-list.md` FR-002）。
   *
   * 宿主不留副本：core 是唯一持有者，webview 收到即更新自己的渲染状态。
   */
  onTodosChanged(sessionId: string, todos: readonly TodoEntry[]): void {
    this.postToWebview(sessionId, { type: 'sessionTodos', todos: [...todos] });
  }

  /** Spin 设计器数据变化 → spinDesign.refresh()（设计器不在 UIHost 上） */
  onSpinDesignDataChanged(): void {
    void this.spinDesign.refresh();
  }

  /**
   * 瞬时状态提示（`docs/architecture/core-ui-separation.md` 第 4.9 节）。
   *
   * core 只给「键 + 参数」，翻译与呈现由 webview 承担：原样转发，不进消息流、
   * 不落盘。键缺失时 webview 显示键本身并记日志。
   */
  onNotice(sessionId: string, key: string, params: NoticeParams, level: NoticeLevel): void {
    // 装载被拒（会话被其它实例持有，specs/032 / US-66）：这次打开到此为止。
    // 提示照常下发（占用原因与持有者 pid 必须让用户看到），但「已打开」这件事不成立：
    // 多视图宿主撤销刚建的视图并回到原对话（specs/defects/open-locked-conversation-stuck-loading）。
    if (key === CoreNoticeKeys.sessionLockedOpen) {
      this.onConversationOpenRejected?.(sessionId);
    }
    this.postToWebview(sessionId, { type: 'notice', key, params, level });
  }

  /**
   * 消息里出现了新的高亮语言 → 并入 settings.json 的 highlightLanguages 字段。
   *
   * 字段名 / 去重 / 上限在宿主的 `highlightLanguagesMutator`（UI 专属字段，
   * Core 不感知）；写盘走 `UIHost.updateSettingsJson`。
   */
  onHighlightLanguagesUsed(languages: readonly string[]): void {
    void import('./highlightLanguages.js').then(({ highlightLanguagesMutator }) =>
      this.host.updateSettingsJson(highlightLanguagesMutator(languages))
    ).catch((err: unknown) => {
      this.log(`Failed to record highlight languages: ${err}`);
    });
  }

  onCompactBegin(sessionId: string): void {
    this.postToWebview(sessionId, {
      type: 'compressProgress',
      status: 'start',
    });
  }

  onCompactEnd(
    sessionId: string,
    result: { status: 'complete'; postCompactTokenCount: number | null } | { status: 'error' },
  ): void {
    this.postToWebview(sessionId, {
      type: 'compressProgress',
      status: result.status === 'complete' ? 'complete' : 'error',
      postCompactTokenCount: result.status === 'complete' ? result.postCompactTokenCount ?? undefined : undefined,
    });
  }

  /**
   * 命令发送回调（CoreEvent.commandDispatched 的处理方）。
   * 唯一调用方（CommandDispatcher）丢弃返回值。
   */
  async onCommandSend(commandName: string, args: string, sessionId: string): Promise<void> {
    // 内置命令就地执行、不进入 LLM 上下文，因此不会补发用户气泡。
    // 这里显式清除该会话的排队项，避免 webview 在 queryEnd 时把它当成
    // 「未被消费」而重复投递（见 docs/architecture/host-ui-modules.md 第 4 节的 onQueuedMessage）。
    this.onQueuedMessage(sessionId, null);
    if (commandName === 'spin') {
      const trimmed = args.trim();
      // spin.json 属于对话自己的工作目录：按会话经 Core 读取（远程工作区在 Core
      // 所在机器），宿主不再用本地 fs 探测。
      if (trimmed === 'design') {
        await this.openSpinDesignForSession(sessionId);
        return;
      }
      // /spin: 无 spin.json 时打开设计器；存在性判断来自 Core。
      let read: SpinDesignReadResult;
      try {
        read = await requestSpinDesign(sessionId);
      } catch (err) {
        this.log(`Error reading spin design: ${err}`);
        this.onNotice(sessionId, CoreNoticeKeys.spinCannotRead, {}, 'error');
        return;
      }
      if (read.status === 'error') {
        this.log(`Error reading spin design: ${read.message}`);
        this.onNotice(sessionId, CoreNoticeKeys.spinCannotRead, {}, 'error');
        return;
      }
      const { shouldOpenSpinDesign } = await import('../shared/history/spinCommand.js');
      if (shouldOpenSpinDesign(read)) {
        await this.openSpinDesignForSession(sessionId);
      }
    }
  }

  /**
   * 会话工作模式变化（core 广播，进入 spin）→ webview 输入框禁用态
   * （specs/016 FR-004）。spin 单向，不会广播回 normal。会话切换时的初始态由
   * `conversationLoaded` 载荷携带。
   */
  onWorkModeChanged(sessionId: string, workMode: 'normal' | 'spin'): void {
    this.postToWebview(sessionId, { type: 'setWorkMode', workMode });
  }

  /**
   * 会话配置变化（core 广播）→ 多端同步：按 change.key 发对应 wire message。
   */
  onSessionConfigChanged(
    sessionId: string,
    change:
      | { key: 'model'; ref: ModelRef }
      | { key: 'thinkingEffort'; value: ThinkingEffort }
      | { key: 'agentMode'; value: 'manual' | 'risk' | 'auto' }
      | { key: 'webSearch'; value: boolean }
      | { key: 'mcpEnabled'; value: string[] },
  ): void {
    switch (change.key) {
      case 'model':
        // wire 协议保持扁平：模型身份拆成 model / provider 两个字段下发，
        // webview 需要 provider 才能把选中标记落到正确的分组。
        this.postToWebview(sessionId, { type: 'setModel', model: change.ref.model, provider: change.ref.provider });
        break;
      case 'thinkingEffort':
        // 落盘字段仍是 thinkingMode（wire 协议命名不受事件约定约束，见 ``docs/architecture/events.md 第 2 节）
        this.postToWebview(sessionId, { type: 'setThinkingMode', mode: change.value });
        break;
      case 'agentMode':
        this.postToWebview(sessionId, { type: 'setAgentMode', mode: change.value });
        break;
      case 'webSearch':
        this.postToWebview(sessionId, { type: 'setWebSearch', webSearch: change.value });
        break;
      case 'mcpEnabled':
        // 重新读取该会话的 MCP 配置 + 运行时状态并回推：
        // core 在连接/断开同步完成后才广播本事件，webview 据此把「连接中」刷新为
        // 连接成功 / 失败；不能只发一个不带 servers 的裸消息（webview 会清空列表）。
        void this.webviewMessageHandler.pushMcpServers(sessionId);
        break;
    }
  }

  // ===================== 公开方法（供宿主接线 / core 调用）=====================

  /**
   * 处理来自 webview 的消息（入口：宿主 webview 的 onDidReceiveMessage）。
   *
   * `ctx.sender` 标识消息来源视图（多视图宿主把平台对象包成 WebviewViewHandle 传入；
   * 单视图宿主 / 宿主主动推送省略）。需要按来源回包的消息（requestTheme /
   * requestContextLimit）依赖它定向投递。
   */
  async handleWebviewMessage(message: unknown, ctx?: WebviewRequestContext): Promise<void> {
    await this.webviewMessageHandler.handleWebviewMessage(message, ctx);
  }

  /**
   * 向对话 webview 下发当前上下文上限（视图加载完成时的初始化推送）。
   *
   * `sender` 为 null 时走默认路由（单视图宿主 / 活动视图）；模型切换的回包走 webview 的
   * `requestContextLimit`（`docs/architecture/host-ui-modules.md` 第 3 节），与这里共用 `WebviewMessageHandler` 的同一份实现。
   */
  pushContextLimit(sender: WebviewViewHandle | null): void {
    this.webviewMessageHandler.pushContextLimit(sender, undefined);
  }

  /** 某会话当前活动阶段，供 conversationLoaded 恢复 thinking 动画 */
  getActivityPhase(sessionId: string): 'idle' | 'thinking' | 'text' | 'tool' {
    return this.sessionUi.getActivityPhase(sessionId);
  }

  /**
   * 打开 LLM 配置面板。
   *
   * 配置事实来自宿主自己的快照与 `settings.json`（`settingsRead.ts` /
   * `readMcpServersForDefaults`）；wire message 的组装与投递在 UI 层完成（``docs/architecture/principles.md` 第 6 节）。
   *
   * `trigger` 决定是否弹：
   * - `'startup'`：仅当「已配置 active provider 但 apiKey 为空」时弹（视图加载后的补弹）
   * - `'new-conversation'`：仅当「未配置 active provider 或 apiKey 为空」时弹（新对话引导）
   * - `'request'`：无条件弹（webview 主动请求）
   *
   * `sessionId` 为定向视图；`null` 表示单视图宿主的唯一 webview。
   */
  async showLLMConfigPanel(trigger: LLMConfigPanelTrigger, sessionId: string | null): Promise<void> {
    let message: Extract<HostToWebviewMessage, { type: 'showLLMConfig' }>;
    try {
      // 打开面板前先重读一次磁盘：手工恢复 / 编辑 settings.json 后不必重载窗口
      // （启动期只 loadSync 一次，不监听文件，见 `docs/architecture/core-ui-separation.md` 第 4.5 节）。
      const store = getSettingsStore();
      store.refreshFromDisk();
      // 面板载荷与「是否已配置 provider」都来自宿主自己的快照
      // （配置归宿主，见 `settingsRead.ts`），不问 Core。
      const snapshot = store.getSnapshot();
      const payload = readLlmConfigPanelPayload(snapshot);
      const hasActiveProvider = readHasActiveProviderSetting(snapshot);
      // 补弹只在「有 provider 缺 key」时触发；新对话引导只在配置不完整时触发
      if (trigger === 'startup' && (!hasActiveProvider || !!payload.apiKey)) return;
      if (trigger === 'new-conversation' && hasActiveProvider && !!payload.apiKey) return;
      // 三条路径共用同一份面板载荷（含 MCP 默认启用列表），不因触发场景裁剪。
      // MCP 默认列表来自宿主自己的快照（定义 + 全局启用列表），不问 Core。
      message = {
        type: 'showLLMConfig',
        ...payload,
        mcpServers: readMcpServersForDefaults(snapshot, getSettingsStore().getMcpServers()),
        language: readUiLanguage(),
        fontSize: readUiFontSize(),
        thinkingAnimation: readUiThinkingAnimation(),
      };
    } catch (err) {
      // 读取失败无法判断「是否真的未配置」，也无法给出面板载荷。载荷字段全部必选
      // （`docs/hosts/webview-facts.md` 第 6 节），不补默认值：不打开面板，只记日志。
      // 用一份空面板顶上去会把用户误导去重配，甚至把空值当默认值写回磁盘。
      this.log(`[WebViewUI] Failed to read LLM config; LLM 配置面板未打开: ${err}`);
      return;
    }
    this.host.sendToWebview(sessionId ? { ...message, sessionId } : message);
  }

  /**
   * 释放会话的运行时内存与 UI 侧状态，不销毁宿主视图。
   *
   * 这是 ChatViewManager 的「卸内存」入口（视图销毁序列在它内部自行完成，
   * 见 electron/ChatViewManager.destroyViewEntry），避免「关闭视图」与
   * 「卸内存」互相回调形成环。
   *
   * 临时 `new-` key 尚未对应正式会话，不发 `conversationClosed`：
   * 会话从未登记过归属，多连接下 Client 按会话路由查不到归属会直接抛错
   * （`docs/core/client-connection.md` 第 6 节）。
   */
  releaseConversation(sessionId: string): void {
    if (!isTemporarySessionId(sessionId)) {
      requireEventBus().emitToCore({ type: 'conversationClosed', sessionId }); // core 卸内存
    }
    this.dropSession(sessionId); // 清 UI 侧 per-session 状态（fan-out，见 dropSession）
  }

  /**
   * 关闭会话：卸下运行时内存 + 销毁宿主视图。两件事归属不同，这里只做分发。
   */
  closeConversation(sessionId: string): void {
    this.releaseConversation(sessionId);
    void this.host.closeConversationView(sessionId); // 宿主销毁视图（VS Code 空）
  }

  /**
   * 获取 DeepSeek 账户余额并发送到 webview（统一走 host.log，11.1 #13）。
   *
   * 余额是 core 的事实（按 provider 的 apiKey 查询），经
   * Standalone 经 `UiRequest.balanceRequested` 让 Core 查，宿主不读 core 的配置。
   */
  private fetchAndSendBalance(sessionId: string): void {
    void (async () => {
      try {
        const balanceInfo = await requestBalance(sessionId);
        if (balanceInfo) {
          this.postToWebview(sessionId, {
            type: 'balanceUpdate',
            totalBalance: balanceInfo.totalBalance,
            currency: balanceInfo.currency,
            isUnlimited: balanceInfo.isUnlimited,
            fetchedAt: balanceInfo.fetchedAt,
          });
        } else {
          // 获取余额失败时清空余额，避免 webview 继续显示旧值
          this.postToWebview(sessionId, {
            type: 'balanceUpdate',
            totalBalance: null,
            currency: null,
            isUnlimited: null,
            fetchedAt: Date.now(),
          });
        }
      } catch (err) {
        this.log(`Failed to fetch balance: ${String(err)}`);
      }
    })();
  }
}
