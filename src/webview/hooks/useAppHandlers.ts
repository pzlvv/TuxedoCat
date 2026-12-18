import { useCallback, useEffect, useRef } from 'react';
import type React from 'react';
import { hasHostMessageApi, postMessage } from '../webviewEnv';
import { profileLog } from '../debug';
import type { Message, QueuedMessagePayload, UserChoiceRequest, UserChoiceAnswer, SessionState, SessionRuntimeState, AgentMode, ThinkingMode, SettingsDefaults, IdleSuspendedMessage, SendMessageWire, SubmitMessageWire, SubmitCarrier, PendingSubmit } from '../types';
import { wireAsSendMessage } from '../types';
import type { SessionCreator } from '../../shared/sessionCreator';
import { createSessionState, type SessionStatesStore } from '../sessionState';
import { ensureImageSize } from '../imageSize';
import { restoreQueuedMessageToInput } from './restoreQueuedMessage';
import { buildConversationTitle } from '../../shared/utils/contentBlocks';
import type { ModelRef } from '../../shared/llm/modelRef';
import { t } from '../i18n';
import type { CompactArchiveView } from '../compactExpand';

const profileTag = '[Profile]';

export interface UseAppHandlersProps {
  /**
   * 当前会话的文件存储归属（同步真相，specs/051 FR-003）。
   *
   * 用 ref 而不是 state：`sendMessage` 在用户按下发送的**同一次事件**里构造载荷，
   * 那时 `setWorkViewSelected` 还没提交，读 state 会拿到旧值。
   */
  workViewStorageRef: React.MutableRefObject<'workspace' | 'isolated'>;
  // state values
  currentFile: string;
  selectedLines: { start: number; end: number } | null;
  fileHidden: boolean;
  conversations: Array<any>;
  conversationsLoading: boolean;
  conversationDropdownOpen: boolean;
  conversationTitle: string;
  currentSessionId: string | null;
  parentSessionId: string | null;
  hasActiveQuery: boolean;
  contextLength: number;
  maxContextTokens: number | null;
  /** 会话询问模式；undefined = 尚未从宿主获取到（不代宿主决定） */
  agentMode: AgentMode | undefined;
  thinkingMode: ThinkingMode | undefined;
  /** 当前选择的模型身份（provider + model）；undefined = 尚未选择 / 未配置 */
  modelRef: ModelRef | undefined;
  /** 会话关联的 Web Search 开关；undefined = 尚未从宿主获取到 */
  webSearch: boolean | undefined;
  /** settings.json 中的默认值（新对话一次性使用） */
  settingsDefaults: SettingsDefaults;
  queuedMessage: QueuedMessagePayload | null;
  deleteConfirm: { sessionId: string; title: string } | null;
  userChoiceRequest: UserChoiceRequest | null;
  showThinkingAnimation: boolean;
  animationMode: 'thinking' | 'compacting';
  messages: Message[];
  // setters
  setCurrentFile: (v: string) => void;
  setSelectedLines: (v: { start: number; end: number } | null) => void;
  setFileHidden: React.Dispatch<React.SetStateAction<boolean>>;
  setConversations: React.Dispatch<React.SetStateAction<Array<any>>>;
  setConversationsLoading: (v: boolean) => void;
  setConversationDropdownOpen: (v: boolean) => void;
  setConversationTitle: (v: string) => void;
  setCurrentSessionId: (v: string | null) => void;
  setParentSessionId: (v: string | null) => void;
  /** 会话归属投影（`docs/core/overlay-publish.md` 第 5 节）：受理首条消息时与 wire.storage 同步。 */
  setConversationStorage: (v: 'workspace' | 'isolated') => void;
  /** 会话创建者（specs/025 FR-002）：返回按钮按它跨工作区跳发起方或跳本地父会话 */
  setCreator: (v: SessionCreator | null) => void;
  /** 当前会话的子代理角色（conversationLoaded.metadata.role，specs/020 FR-005）；普通会话为 null */
  setSubAgentRole: (v: string | null) => void;
  setHasActiveQuery: (v: boolean) => void;
  setContextLength: (v: number | ((prev: number) => number)) => void;
  setMaxContextTokens: (v: number | null) => void;
  setForceScrollKey: (v: number | ((prev: number) => number)) => void;
  /** undefined = 尚未从宿主获取到（保持等待态，不写猜测值） */
  setAgentMode: (v: AgentMode | undefined) => void;
  setThinkingMode: (v: ThinkingMode | undefined) => void;
  setWebSearch: (v: boolean | undefined) => void;
  setModelRef: (v: ModelRef | undefined) => void;
  setHasCompactArchive: (v: boolean) => void;
  setCompactArchiveView: (v: CompactArchiveView | null) => void;
  setCompactExpandDepth: (v: number) => void;
  setQueuedMessage: (v: QueuedMessagePayload | null) => void;
  setDeleteConfirm: (v: { sessionId: string; title: string } | null) => void;
  setMessages: React.Dispatch<React.SetStateAction<Message[]>>;
  setUserChoiceRequest: (v: UserChoiceRequest | null) => void;
  setShowThinkingAnimation: (v: boolean) => void;
  setExpandedSubSessions: React.Dispatch<React.SetStateAction<Record<string, boolean>>>;
  setNamingSessions: React.Dispatch<React.SetStateAction<Set<string>>>;
  // refs
  currentSessionIdRef: React.MutableRefObject<string | null>;
  sessionStates: SessionStatesStore;
  commandHistoryRef: React.MutableRefObject<Map<string, string[]>>;
  cursorPositionRef: React.MutableRefObject<number | null>;
  choiceCursorPositionRef: React.MutableRefObject<number | null>;
  userChoiceRequestRef: React.MutableRefObject<UserChoiceRequest | null>;
  userChoiceInputRef: React.MutableRefObject<string>;
  savedMainInputRef: React.MutableRefObject<string>;
  queuedMessageRef: React.MutableRefObject<Map<string, QueuedMessagePayload>>;
  /** 用户主动 abort 的会话集合，queryEnd 时用于把排队消息回填到输入框 */
  abortedSessionsRef: React.MutableRefObject<Set<string>>;
  mainInputRef: React.RefObject<HTMLTextAreaElement | null>;
  choiceInputRef: React.RefObject<HTMLTextAreaElement | null>;
  isDeletingRef: React.MutableRefObject<boolean>;
  listLoadedOnceRef: React.MutableRefObject<boolean>;
  /** 由顶部"+"新建、尚未发送过消息的会话 id（新对话草稿相关） */
  newChatSessionRef: React.MutableRefObject<string | null>;
  /** "新对话"里已输入但未发送的草稿（新对话草稿相关） */
  newChatDraftRef: React.MutableRefObject<{ input: string; pastedImages?: SessionState['pastedImages'] } | null>;
  // special
  setCurrentSessionIdRef: (sid: string | null) => void;
  inputAreaRef: React.RefObject<any>;
  COMMAND_HISTORY_MAX: number;
  _appMountTime: React.MutableRefObject<number | null>;
  // 空闲发送挂起（docs/features/user-message-pipeline.md FR-003）：webview 本地事实，ref 是唯一写入点，version 递增触发重渲染
  idleSuspendedRef: React.MutableRefObject<Map<string, IdleSuspendedMessage>>;
  setIdleSuspendedVersion: (v: number | ((prev: number) => number)) => void;
  /** 会话运行时快照（core 推送的全量 states）：空闲判定与挂起项 GC 的事实源 */
  sessionRuntimeStatesRef: React.MutableRefObject<Map<string, SessionRuntimeState>>;
  /** 快照推送信号：每次 sessionRuntimeStates 到达递增，挂起项的触发与清理挂在其上 */
  sessionIdleVersion: number;
  /**
   * 未决提交（specs/059 FR-004）：已上行、还没拿到裁决的那一次。
   *
   * ref 是唯一写入点（协议往返不参与渲染），`pendingSubmitVersion` 递增触发重渲染
   * ——与 `idleSuspendedRef` / `sessionIdleVersion` 同一手法。
   */
  pendingSubmitRef: React.MutableRefObject<PendingSubmit | null>;
  setPendingSubmitVersion: (v: number | ((prev: number) => number)) => void;
}

export interface UseAppHandlersReturn {
  formatRelativeTime: (timestamp: string | number) => string;
  loadConversations: () => void;
  onStartup: () => void;
  handleSend: () => Promise<void>;
  /** 空闲发送（US-46）：提交时机推迟到会话空闲；空闲时等价立即发送 */
  handleSendIdle: () => Promise<void>;
  handleAbort: () => void;
  handleCompress: () => void;
  handleEditQueuedMessage: () => void;
  handleDeleteQueuedMessage: () => void;
  /** 空闲挂起项「编辑」：撤回到输入框（与排队项撤回同一实现，纯本地动作） */
  handleEditIdleSuspended: () => void;
  /** 空闲挂起项「删除」：直接丢弃（纯本地动作） */
  handleDeleteIdleSuspended: () => void;
  handleUserChoiceResponse: (index: number, reply?: string) => void;
  handleUserChoiceSubmit: (inputValue: string) => void;
  handleAnswersSubmit: (answers: UserChoiceAnswer[]) => void;
  /** 用户主动放弃这次选择（specs/050 FR-004） */
  handleUserChoiceCancel: () => void;
  handleChoiceResponse: (index: number) => void;
  handleToggleFileHidden: () => void;
  toggleSubSession: (sessionId: string) => void;
  /** 提交被受理（specs/059 FR-004）：消费载体、结算会话身份、上行 */
  commitSubmit: (submitId: string) => void;
  /** 提交被拒绝 / 取消（specs/059 FR-003）：丢弃未决提交，界面什么都不改 */
  rejectSubmit: (submitId: string) => void;
}

export function useAppHandlers(props: UseAppHandlersProps): UseAppHandlersReturn {
  // 用 ref 保存最新默认值，避免 onStartup（挂载时闭包）等被 useCallback 固定的回调读到过期值
  const settingsDefaultsRef = useRef(props.settingsDefaults);
  settingsDefaultsRef.current = props.settingsDefaults;

  const formatRelativeTime = useCallback((timestamp: string | number): string => {
    const now = Date.now();
    const time = typeof timestamp === 'string' ? new Date(timestamp).getTime() : timestamp;
    const diff = now - time;

    const minutes = Math.floor(diff / 60000);
    const hours = Math.floor(diff / 3600000);
    const days = Math.floor(diff / 86400000);

    if (minutes < 1) return t('handlers.justNow');
    if (minutes < 60) return t('handlers.minutesAgo', { count: minutes });
    if (hours < 24) return t('handlers.hoursAgo', { count: hours });
    if (days <= 7) return t('handlers.daysAgo', { count: days });

    // 超过7天显示具体日期
    const date = new Date(time);
    return `${date.getFullYear()}/${String(date.getMonth() + 1).padStart(2, '0')}/${String(date.getDate()).padStart(2, '0')}`;
  }, []);

  const loadConversations = useCallback(() => {
    if (!hasHostMessageApi()) return;

    // 非首次加载：跳过 loading 状态，直接用旧数据展示，后台静默刷新
    if (props.listLoadedOnceRef.current) {
      postMessage({ type: 'getConversations' });
      return;
    }

    props.setConversationsLoading(true);
    postMessage({ type: 'getConversations' });
  }, []);

  const onStartup = () => {
    const startupTime = performance.now();
    profileLog(`[Webview] onStartup: currentSessionIdRef=${props.currentSessionIdRef.current?.substring(0, 20) || 'null'}`);
    // 如果已有 session，不重复生成
    if (props.currentSessionIdRef.current) {
      return;
    }
    // 两段式提交在途时（specs/059 FR-001）不得生成会话 id：会话 id 已随 submitMessage
    // 上行、受理（commitSubmit）才写入 currentSessionIdRef——上面的早退守卫在这个窗口
    // 内读到的是 null，此刻生成第二个 id 并上行 startNewConversation，宿主会据此把视图
    // 键改到无人使用的会话上，提交会话从此不 open，manual 权限确认停在 pending 永不
    // 投递（specs/defects/startup-timer-rekeys-view-over-pending-submit.md）。
    // 推迟而不是丢弃：提交受理后 ref 已写入（重入走上面的早退，与「受理先于定时器」
    // 的快路径同态）；被拒绝 / 取消后 pending 清空、ref 仍为 null——启动初始化照常
    // 补做（修复前该路径本来就会完成）。props 里的状态全经 ref 读取，闭包过期无害。
    if (props.pendingSubmitRef.current !== null) {
      setTimeout(() => onStartup(), 100);
      return;
    }
    props.setConversationTitle(t('app.untitled'));
    props.setParentSessionId(null);
    props.setCreator(null);
    // 新建会话无子代理角色（specs/020 FR-005），置灰判定回到普通会话
    props.setSubAgentRole(null);
    const newSessionId = `session_${Date.now()}_${Math.random().toString(36).substring(2, 9)}`;
    // 启动时生成的这个会话同样是"新建但还没发消息"的对话：
    // 不登记的话，用户在这里输入后切走再点"新建"，草稿会被当成普通会话丢掉。
    props.newChatSessionRef.current = newSessionId;
    props.setMessages([]);
    props.inputAreaRef.current?.setValue('');
    props.inputAreaRef.current?.setPastedImages?.([]);
    props.setUserChoiceRequest(null);
    props.userChoiceInputRef.current = '';
    props.savedMainInputRef.current = '';
    props.setContextLength(0);
    props.setCurrentSessionId(newSessionId);
    props.setCurrentSessionIdRef(newSessionId);
    // 新对话使用 settings.json 中的默认值（一次性设置，避免先显示 manual 再跳变）。
    // 默认值未就绪（undefined）时保留当前值，不写入任何兜底默认。
    const sd = settingsDefaultsRef.current;
    const nextAgentMode = sd.agentMode ?? props.agentMode;
    const nextThinkingMode = sd.thinkingMode ?? props.thinkingMode;
    const nextWebSearch = sd.webSearch ?? props.webSearch;
    // 模型身份整体跟随默认值：settingsDefaults 未就绪时保留当前选择
    const nextModelRef = sd.modelRef ?? props.modelRef;
    props.setAgentMode(nextAgentMode);
    props.setThinkingMode(nextThinkingMode);
    props.setWebSearch(nextWebSearch);
    props.setModelRef(nextModelRef);
    // 为新对话创建默认 state
    props.sessionStates.set(newSessionId, createSessionState({
      agentMode: nextAgentMode,
      thinkingMode: nextThinkingMode,
      webSearch: nextWebSearch,
      modelRef: nextModelRef,
    }));
    // 启动自动建的空对话从「未勾选」开始：归属默认真实工作区（specs/045 FR-001）
    postMessage({ type: 'startNewConversation', sessionId: newSessionId, storage: 'workspace' });
    // 聚焦输入框
    setTimeout(() => {
      props.mainInputRef.current?.focus();
      profileLog(`${profileTag} onStartup 输入框聚焦 | 从挂载到输入框可聚焦=${(performance.now() - props._appMountTime.current!).toFixed(2)}ms`);
    }, 0);
    profileLog(`${profileTag} onStartup 完成 | session创建+postMsg=${(performance.now() - startupTime).toFixed(2)}ms`);
  };

  /**
   * 已受理消息的收尾（乐观列表刷新 + 命令历史 + 上送）。
   *
   * 只在**受理之后**调用（specs/059 FR-004）：立即发送走 `commitSubmit`，空闲挂起项的
   * 触发提交与排队项的重投也汇到这里。排队登记不在发送侧做——宿主按引擎忙碌状态回推
   * `queuedMessage`，保证登记与清除都只有宿主一个来源
   * （docs/features/user-message-pipeline.md FR-003、docs/architecture/principles.md 第 7 节）。
   */
  const submitUserMessage = useCallback((wire: SendMessageWire) => {
    const sessionId = wire.sessionId;
    const messageContent = wire.content;
    const pastedImages = wire.images ?? [];

    // 用户主动发消息后立即在本地对话列表中刷新修改时间，使其排到最前，
    // 无需等待后端落盘 + 刷新列表；新会话则插入占位项。
    // 后端返回 conversationsData 后会用权威数据替换/校正。
    props.setConversations(prev => {
      const now = Date.now();
      const existingIdx = prev.findIndex(c => c.sessionId === sessionId);
      if (existingIdx !== -1) {
        // 已存在：只刷新 updatedAt，排序由 useConversationTree 按 updatedAt 完成
        const next = prev.slice();
        next[existingIdx] = { ...prev[existingIdx], updatedAt: now };
        return next;
      }
      return [{
        sessionId,
        project: '',
        title: buildConversationTitle(messageContent, pastedImages),
        createdAt: now,
        updatedAt: now,
        messageCount: 1,
        // 归属随已受理消息带上：新对话的发布入口在对话列表 ⋯ 菜单里，本地占位项
        // 不能等到下一次权威列表才拿到归属（docs/core/overlay-publish.md 第 5 节）。
        storage: wire.storage,
        ...(props.parentSessionId ? { parentSessionId: props.parentSessionId } : {}),
      }, ...prev];
    });

    // Save to per-session command history
    if (sessionId && messageContent.trim()) {
      const history = props.commandHistoryRef.current.get(sessionId) || [];
      // Avoid duplicate consecutive entries
      if (history.length === 0 || history[0] !== messageContent.trim()) {
        history.unshift(messageContent.trim());
        if (history.length > props.COMMAND_HISTORY_MAX) {
          history.length = props.COMMAND_HISTORY_MAX;
        }
        props.commandHistoryRef.current.set(sessionId, history);
      }
    }

    postMessage(wire);
  }, []);

  /**
   * 从输入框构造**载荷快照**：读文本 / 图片、补宽高、判空、双来源排队守卫、解析会话 id。
   *
   * **不消费任何载体**（specs/059 FR-001）：不清输入框、不清新对话草稿、不写当前会话 id、
   * 不写对话列表与命令历史。那些都发生在受理之后（`commitSubmit`），因此「取消部署」
   * 不需要回填——发送前是什么样，取消后还是什么样。
   *
   * 立即发送（handleSend）与空闲发送（handleSendIdle）共用同一段构造。返回 null 表示
   * 无内容或被守卫拦下。
   */
  const buildSubmitPayloadFromInput = async (): Promise<SubmitMessageWire | null> => {
    const inputValue = props.inputAreaRef.current?.getValue() ?? '';
    const rawPastedImages: Array<{ dataUrl: string; mediaType?: string; width?: number; height?: number }> =
      props.inputAreaRef.current?.getPastedImages?.() ?? [];
    // 发送前补齐图片宽高，供 core 层生成 Image[<width>*<height>] 标题
    const pastedImages = await Promise.all(rawPastedImages.map((img) => ensureImageSize(img)));
    if (!inputValue.trim() && pastedImages.length === 0) return null;
    // 已有待处理消息时不允许再发（发送按钮置灰 + Enter 同守卫）：忙碌排队项、空闲挂起项与
    // **未决提交**同为「一次只有一条」，改主意走横幅上的编辑 / 删除
    // （docs/features/user-message-pipeline.md FR-003；specs/059 FR-004），不靠继续提交覆盖。
    if (props.pendingSubmitRef.current !== null) return null;
    {
      const sid = props.currentSessionIdRef.current;
      if (sid && (props.queuedMessageRef.current.has(sid) || props.idleSuspendedRef.current.has(sid))) return null;
    }

    if (!hasHostMessageApi()) {
      throw new Error('VSCode API not available - this webview must be run within VSCode');
    }

    // 会话 id 在提交时**算好并随载荷带走**（宿主按它查该会话所属 Core 的能力），但只在
    // 受理时才写进当前会话——取消之后这个 id 从未被使用（specs/059 FR-003 的 AC-6）。
    const sessionId = props.currentSessionIdRef.current
      ?? `session_${Date.now()}_${Math.random().toString(36).substring(2, 9)}`;

    return {
      type: 'submitMessage',
      submitId: `submit_${Date.now()}_${Math.random().toString(36).substring(2, 9)}`,
      sessionId,
      // 归属随消息一起带上（specs/051 FR-003）：部署闸门判据读它，不依赖
      // `setConversationStorage` 的到达顺序。读 ref 而不是 state——同一次事件里
      // state 还是旧值。
      storage: props.workViewStorageRef.current,
      content: inputValue,
      images: pastedImages.length > 0 ? pastedImages : undefined,
      filePath: props.currentFile,
      fileHidden: props.fileHidden,
      selectedLines: props.selectedLines ?? undefined,
      // 会话配置只带「已从宿主获取到」的字段：未到达的字段留空，
      // 由宿主按自己的配置解析（webview 不代宿主决定，`docs/hosts/webview-facts.md` 第 5 节）。
      agentMode: props.agentMode,
      thinkingMode: props.thinkingMode,
      webSearch: props.webSearch,
      // 模型身份随消息一起下发：避免 setModel 消息尚未处理时用错 provider。
      // wire 协议保持扁平：拆成 model / provider 两个字段。
      model: props.modelRef?.model,
      provider: props.modelRef?.provider,
    };
  };

  /**
   * 发起一次提交（specs/059 FR-001 的两段式的第一段）：登记未决提交并上行请求。
   *
   * 载体此刻**不动**——`carrier` 只记下"这次提交用的是哪份载体"，受理时才按它消费。
   */
  const requestSubmit = useCallback((wire: SubmitMessageWire, carrier: SubmitCarrier): void => {
    if (props.pendingSubmitRef.current !== null) return;
    props.pendingSubmitRef.current = { submitId: wire.submitId, wire, carrier };
    props.setPendingSubmitVersion((v) => v + 1);
    postMessage(wire);
  }, []);

  /**
   * 受理后的收尾（specs/059 FR-004）：消费载体、结算会话身份、写列表与命令历史、上行。
   *
   * 只在收到 `userMessageAccepted` 时由 `commitSubmit` 调用；幂等由调用方保证
   * （未决提交被取走即清空，重复回执找不到记录）。
   */
  const commitSubmit = useCallback((submitId: string): void => {
    const pending = props.pendingSubmitRef.current;
    if (!pending || pending.submitId !== submitId) return;
    props.pendingSubmitRef.current = null;
    props.setPendingSubmitVersion((v) => v + 1);

    const { wire } = pending;
    const sessionId = wire.sessionId;

    // 1. 消费载体：输入区草稿，或横幅上的空闲挂起项（specs/059 FR-004）
    if (pending.carrier === 'input') {
      props.inputAreaRef.current?.clear();
    } else {
      props.idleSuspendedRef.current.delete(sessionId);
      props.setIdleSuspendedVersion((v) => v + 1);
    }

    // 2. 会话身份结算：新对话在这里才拿到 id（发送前只是本地占位，未写入）
    if (props.currentSessionIdRef.current !== sessionId) {
      props.setCurrentSessionIdRef(sessionId);
      props.setCurrentSessionId(sessionId);
    }
    // 归属以**实际受理**的提交为准：新建 Overlay 对话没有第二次 conversationLoaded，
    // 不同步这一格，发布入口要等重新打开对话才会出现（`docs/core/overlay-publish.md` 第 5 节）。
    props.setConversationStorage(wire.storage);
    // 新对话使用 settings.json 中的默认值（一次性设置，避免跳变）；
    // 未就绪时保留当前值，不写入兜底默认。
    if (!props.sessionStates.get(sessionId)) {
      const sd = settingsDefaultsRef.current;
      const nextAgentMode = sd.agentMode ?? props.agentMode;
      const nextThinkingMode = sd.thinkingMode ?? props.thinkingMode;
      const nextWebSearch = sd.webSearch ?? props.webSearch;
      // 模型身份整体跟随默认值：settingsDefaults 未就绪时保留当前选择
      const nextModelRef = sd.modelRef ?? props.modelRef;
      props.setAgentMode(nextAgentMode);
      props.setThinkingMode(nextThinkingMode);
      props.setWebSearch(nextWebSearch);
      props.setModelRef(nextModelRef);
      // 为新对话创建默认 state
      props.sessionStates.set(sessionId, createSessionState({
        agentMode: nextAgentMode,
        thinkingMode: nextThinkingMode,
        webSearch: nextWebSearch,
        modelRef: nextModelRef,
      }));
      // 重置压缩状态（新对话没有压缩）
      props.setHasCompactArchive(false);
      props.setCompactArchiveView(null);
      props.setCompactExpandDepth(0);
    }

    // 3. 新对话里发出的第一条消息：草稿已被消费，清掉暂存，避免下次"新建"又把旧内容带回来
    if (props.currentSessionIdRef.current === props.newChatSessionRef.current) {
      props.newChatSessionRef.current = null;
      props.newChatDraftRef.current = null;
    }

    // 4. 乐观列表刷新 + 命令历史 + 上行：与受理同一次收尾完成
    submitUserMessage(wireAsSendMessage(wire));
  }, []);

  /**
   * 拒绝后的收尾（specs/059 FR-003）：这次提交整体作废，界面**什么都不改**。
   *
   * 载体从未被消费，所以这里没有回填、没有清理、没有通知——这正是两段式要买的东西
   * （对比已删除的 `userMessageDraftRestored`）。
   */
  const rejectSubmit = useCallback((submitId: string): void => {
    const pending = props.pendingSubmitRef.current;
    if (!pending || pending.submitId !== submitId) return;
    props.pendingSubmitRef.current = null;
    props.setPendingSubmitVersion((v) => v + 1);
  }, []);

  const handleSend = async () => {
    const wire = await buildSubmitPayloadFromInput();
    if (wire) requestSubmit(wire, 'input');
  };

  /**
   * 空闲发送（US-46/FR-003）：构造与立即发送同一载荷。提交时刻该会话快照**显式忙碌**
   * （`idle === false`）才挂起为 webview 本地待发项（不上送宿主，宿主契约不变）；
   * 快照缺失（未登记的新会话等）视为本就空闲、等价立即发送——是否排队最终仍由宿主
   * 按引擎忙碌状态裁决，消息不会因判定缺失而滞留。挂起项由空闲触发 effect 提交。
   *
   * **挂起即消费输入区**：载体在这一刻从输入框转移到横幅（specs/059 FR-001 的载体两处），
   * 不消费的话同一份内容会同时显示在两处。之后空闲触发走提交请求，挂起项要留到受理之后
   * 才清（FR-003 的 AC-8）——取消部署时它必须还在横幅上。
   */
  const handleSendIdle = async () => {
    const wire = await buildSubmitPayloadFromInput();
    if (!wire) return;
    if (props.sessionRuntimeStatesRef.current.get(wire.sessionId)?.idle !== false) {
      requestSubmit(wire, 'input');
      return;
    }
    props.idleSuspendedRef.current.set(wire.sessionId, {
      sessionId: wire.sessionId,
      uuid: `idle_${Date.now()}_${Math.random().toString(36).substring(2, 9)}`,
      wire: wireAsSendMessage(wire),
    });
    props.inputAreaRef.current?.clear();
    props.setIdleSuspendedVersion((v) => v + 1);
  };

  const handleAbort = useCallback(() => {
    if (!hasHostMessageApi()) {
      throw new Error('VSCode API not available');
    }

    const sessionId = props.currentSessionIdRef.current;
    // 中止回填优先（docs/features/user-message-pipeline.md FR-003）：挂起中的空闲发送项随中止回填输入框、不再自动
    // 提交。同步清挂起项先于 abort 上行与空闲触发 effect（触发以 ref 为事实源，先清
    // 后到即 no-op），「空闲推送 vs 中止 queryEnd」的竞态在这里收敛。
    const suspended = sessionId ? props.idleSuspendedRef.current.get(sessionId) : undefined;
    if (sessionId && suspended) {
      props.idleSuspendedRef.current.delete(sessionId);
      props.setIdleSuspendedVersion((v) => v + 1);
      restoreQueuedMessageToInput(props, sessionId, suspendedAsQueued(suspended));
    }
    // 标记该会话被用户主动中止：queryEnd 到达时若有排队消息，
    // 不再回发它，而是回填到输入框由用户自行修改。
    if (sessionId) {
      props.abortedSessionsRef.current.add(sessionId);
    }

    postMessage({
      type: 'abort',
      sessionId: sessionId ?? undefined,
    });
  }, []);

  /**
   * 排队项「编辑 / 删除」的共用实现：清除本端排队项，并通知 core 丢弃引擎队列里
   * 尚未消费的同一消息（按 uuid 配对，`docs/features/user-message-pipeline.md` FR-003）。
   * 与 abort 的 queryEnd 回填一样复用 restoreQueuedMessageToInput，但不置
   * abortedSessionsRef——撤回排队项不打断正在运行的查询。
   */
  const discardQueuedMessage = useCallback((restoreToInput: boolean) => {
    if (!hasHostMessageApi()) {
      throw new Error('VSCode API not available');
    }

    const sessionId = props.currentSessionIdRef.current;
    const queued = sessionId ? props.queuedMessageRef.current.get(sessionId) : undefined;
    if (!sessionId || !queued) return;

    // 排队项是 webview 拥有的 UI 状态：用户主动撤回时本地先清除（发送按钮随
    // queuedMessage 恢复可用），引擎侧的同一消息由 discardQueuedMessage 撤销。
    props.queuedMessageRef.current.delete(sessionId);
    props.setQueuedMessage(null);
    if (restoreToInput) {
      restoreQueuedMessageToInput(props, sessionId, queued);
    }
    postMessage({
      type: 'discardQueuedMessage',
      sessionId,
      uuid: queued.uuid,
    });
  }, []);

  /** 排队项「编辑」：把排队消息撤回到输入框（与 abort 的回填同一实现） */
  const handleEditQueuedMessage = useCallback(() => discardQueuedMessage(true), [discardQueuedMessage]);

  /** 排队项「删除」：丢弃排队消息，不回填输入框 */
  const handleDeleteQueuedMessage = useCallback(() => discardQueuedMessage(false), [discardQueuedMessage]);

  /** 挂起项转排队横幅字段视图：复用 restoreQueuedMessageToInput 与横幅展示的实现 */
  const suspendedAsQueued = (suspended: IdleSuspendedMessage): QueuedMessagePayload => ({
    sessionId: suspended.sessionId,
    uuid: suspended.uuid,
    content: suspended.wire.content,
    images: suspended.wire.images,
    filePath: suspended.wire.filePath,
    selectedLines: suspended.wire.selectedLines,
    fileHidden: suspended.wire.fileHidden,
  });

  /**
   * 空闲挂起项的「编辑 / 删除」共用实现（docs/features/user-message-pipeline.md FR-003）：纯本地动作——挂起项不经
   * 宿主，没有 discardQueuedMessage 对应物；编辑回填复用 restoreQueuedMessageToInput，
   * 不置 abortedSessionsRef、不打断正在运行的查询。
   */
  const discardIdleSuspended = useCallback((restoreToInput: boolean) => {
    const sessionId = props.currentSessionIdRef.current;
    const suspended = sessionId ? props.idleSuspendedRef.current.get(sessionId) : undefined;
    if (!sessionId || !suspended) return;
    props.idleSuspendedRef.current.delete(sessionId);
    props.setIdleSuspendedVersion((v) => v + 1);
    if (restoreToInput) {
      restoreQueuedMessageToInput(props, sessionId, suspendedAsQueued(suspended));
    }
  }, []);

  /** 空闲挂起项「编辑」：撤回到输入框（与排队项 / abort 回填同一实现） */
  const handleEditIdleSuspended = useCallback(() => discardIdleSuspended(true), [discardIdleSuspended]);

  /** 空闲挂起项「删除」：直接丢弃，不回填输入框 */
  const handleDeleteIdleSuspended = useCallback(() => discardIdleSuspended(false), [discardIdleSuspended]);

  /**
   * 空闲挂起项转**提交请求**（specs/059 FR-001 / FR-003 的 AC-8）。
   *
   * 挂起项本身**不动**：它既是这次提交的载荷来源，也是取消后要留在原处的那份载体。
   * 受理之后由 `commitSubmit` 按 `carrier: 'idleSuspended'` 清掉；拒绝则原样留着——
   * 用户回到横幅上还能编辑或再发一次。
   */
  const submitIdleSuspended = useCallback((item: IdleSuspendedMessage): void => {
    const wire = item.wire;
    requestSubmit({
      type: 'submitMessage',
      submitId: `submit_${Date.now()}_${Math.random().toString(36).substring(2, 9)}`,
      sessionId: wire.sessionId,
      content: wire.content,
      images: wire.images,
      filePath: wire.filePath,
      fileHidden: wire.fileHidden,
      selectedLines: wire.selectedLines,
      agentMode: wire.agentMode,
      thinkingMode: wire.thinkingMode,
      webSearch: wire.webSearch,
      model: wire.model,
      provider: wire.provider,
      storage: wire.storage,
    }, 'idleSuspended');
  }, []);

  // 空闲挂起的自动触发与清理（docs/features/user-message-pipeline.md FR-003），随运行时快照推送（sessionIdleVersion 递增）执行：
  // - 清理：**非空**快照中不再包含该会话（core 已卸载它 = 已关闭 / 释放）→ 挂起项清除、
  //   不提交；空快照视为信息不足（启动期补拉的种子 / 尚无会话），不回收、不触发。
  // - 触发：该会话快照显式 `idle === true` 才提交（快照缺失不猜——不过度 fallback），
  //   提交走**提交请求**（specs/059 FR-001），挂起项要留到受理之后才清除（AC-8）：
  //   取消部署时它必须还在横幅上。
  useEffect(() => {
    const suspended = props.idleSuspendedRef.current;
    if (suspended.size === 0) return;
    if (props.pendingSubmitRef.current !== null) return; // 一次只有一条
    const states = props.sessionRuntimeStatesRef.current;
    let touched = false;
    if (states.size > 0) {
      for (const sid of [...suspended.keys()]) {
        if (!states.has(sid)) {
          suspended.delete(sid);
          touched = true;
        }
      }
    }
    for (const [sid, item] of [...suspended]) {
      if (states.get(sid)?.idle !== true) continue;
      submitIdleSuspended(item);
      touched = true;
      break; // 一次只提交一条：裁决回来之前不再发起第二条
    }
    if (touched) props.setIdleSuspendedVersion((v) => v + 1);
  }, [props.sessionIdleVersion, submitIdleSuspended]);

  const handleCompress = useCallback(() => {
    if (!hasHostMessageApi()) {
      throw new Error('VSCode API not available');
    }

    const sessionId = props.currentSessionIdRef.current;
    if (!sessionId) {
      return;
    }

    postMessage({
      type: 'requestCompress',
      sessionId,
    });
  }, []);

  /**
   * 应答提交是用户动作，与发送消息同权：复位滚离抑制并强制回底，后续新内容恢复
   * 自动跟随（docs/hosts/webview-ui.md 第 11 节「选择框应答」）。应答走工具结果
   * 路径、不产生用户消息，「真正的用户消息到达」入口不会触发，必须在这里显式复位。
   */
  const resumeFollowOnChoiceRespond = useCallback(() => {
    props.setForceScrollKey((prev) => prev + 1);
  }, []);

  const handleUserChoiceResponse = useCallback((index: number, reply?: string) => {
    // use ref to avoid stale closure over userChoiceRequest
    const currentRequest = props.userChoiceRequestRef.current;
    if (!hasHostMessageApi() || !currentRequest) {
      return;
    }

    postMessage({
      type: 'respondUserChoice',
      choiceId: currentRequest.choiceId,
      index,
      reply,
    });

    // 清空用户选择输入框
    props.userChoiceInputRef.current = '';
    props.setUserChoiceRequest(null);
    resumeFollowOnChoiceRespond();
    // 同步清除 session 状态，避免切换对话后再次弹出
    if (props.currentSessionIdRef.current && props.sessionStates.has(props.currentSessionIdRef.current)) {
      props.sessionStates.get(props.currentSessionIdRef.current)!.userChoiceRequest = null;
    }
    // 恢复主输入框焦点和光标位置
    setTimeout(() => {
      props.mainInputRef.current?.focus();
      const currentInput = props.inputAreaRef.current?.getValue() ?? '';
      const pos = Math.min(props.cursorPositionRef.current ?? currentInput.length, currentInput.length);
      props.mainInputRef.current?.setSelectionRange(pos, pos);
    }, 0);
  }, []);

  const handleUserChoiceSubmit = useCallback((inputValue: string) => {
    const currentRequest = props.userChoiceRequestRef.current;
    if (!currentRequest) return;

    // 没有 choices 时（纯输入框），传 index=-1 表示未选择选项
    const hasChoices = currentRequest.choices && currentRequest.choices.length > 0;
    postMessage({
      type: 'respondUserChoice',
      choiceId: currentRequest.choiceId,
      index: hasChoices ? 1 : -1,
      reply: inputValue || undefined,
    });

    // 清空用户选择输入框
    props.userChoiceInputRef.current = '';
    props.setUserChoiceRequest(null);
    resumeFollowOnChoiceRespond();
    // 同步清除 session 状态，避免切换对话后再次弹出
    if (props.currentSessionIdRef.current && props.sessionStates.has(props.currentSessionIdRef.current)) {
      props.sessionStates.get(props.currentSessionIdRef.current)!.userChoiceRequest = null;
    }
    // 恢复主输入框焦点和光标位置
    setTimeout(() => {
      props.mainInputRef.current?.focus();
      const currentInput = props.inputAreaRef.current?.getValue() ?? '';
      const pos = Math.min(props.cursorPositionRef.current ?? currentInput.length, currentInput.length);
      props.mainInputRef.current?.setSelectionRange(pos, pos);
    }, 0);
  }, []);

  const handleAnswersSubmit = useCallback((answers: UserChoiceAnswer[]) => {
    const currentRequest = props.userChoiceRequestRef.current;
    if (!hasHostMessageApi() || !currentRequest) return;

    postMessage({
      type: 'respondUserChoice',
      choiceId: currentRequest.choiceId,
      index: -1,
      answers,
    });

    props.userChoiceInputRef.current = '';
    props.setUserChoiceRequest(null);
    resumeFollowOnChoiceRespond();
    if (props.currentSessionIdRef.current && props.sessionStates.has(props.currentSessionIdRef.current)) {
      props.sessionStates.get(props.currentSessionIdRef.current)!.userChoiceRequest = null;
    }
    setTimeout(() => {
      props.mainInputRef.current?.focus();
      const currentInput = props.inputAreaRef.current?.getValue() ?? '';
      const pos = Math.min(props.cursorPositionRef.current ?? currentInput.length, currentInput.length);
      props.mainInputRef.current?.setSelectionRange(pos, pos);
    }, 0);
  }, []);

  const handleChoiceResponse = useCallback((index: number) => {
    handleUserChoiceResponse(index);
  }, [handleUserChoiceResponse]);

  /**
   * 用户主动放弃这次选择（specs/050 FR-004）。
   *
   * 与提交走同一条清理路径，区别是给宿主发 `canceled` 而不是答案：宿主以「请求得到
   * 否定答复」收敛（权限确认按拒绝、AskUserQuestion 按中断收尾，且不产出部分答案；
   * `docs/features/ask-user-question.md` FR-003）。
   */
  const handleUserChoiceCancel = useCallback(() => {
    const currentRequest = props.userChoiceRequestRef.current;
    if (!hasHostMessageApi() || !currentRequest) return;

    postMessage({
      type: 'respondUserChoice',
      choiceId: currentRequest.choiceId,
      index: -1,
      canceled: true,
    });

    props.userChoiceInputRef.current = '';
    props.setUserChoiceRequest(null);
    resumeFollowOnChoiceRespond();
    if (props.currentSessionIdRef.current && props.sessionStates.has(props.currentSessionIdRef.current)) {
      props.sessionStates.get(props.currentSessionIdRef.current)!.userChoiceRequest = null;
    }
    setTimeout(() => {
      props.mainInputRef.current?.focus();
      const currentInput = props.inputAreaRef.current?.getValue() ?? '';
      const pos = Math.min(props.cursorPositionRef.current ?? currentInput.length, currentInput.length);
      props.mainInputRef.current?.setSelectionRange(pos, pos);
    }, 0);
  }, []);

  const handleToggleFileHidden = useCallback(() => props.setFileHidden(prev => !prev), [props.setFileHidden]);

  const toggleSubSession = useCallback((sessionId: string) => {
    props.setExpandedSubSessions(prev => ({
      ...prev,
      [sessionId]: !prev[sessionId],
    }));
  }, []);


  return {
    formatRelativeTime,
    loadConversations,
    onStartup,
    handleSend,
    handleSendIdle,
    handleAbort,
    handleCompress,
    handleEditQueuedMessage,
    handleDeleteQueuedMessage,
    handleEditIdleSuspended,
    handleDeleteIdleSuspended,
    handleUserChoiceResponse,
    handleUserChoiceSubmit,
    handleAnswersSubmit,
    handleUserChoiceCancel,
    handleChoiceResponse,
    handleToggleFileHidden,
    toggleSubSession,
    commitSubmit,
    rejectSubmit,
  };
}
