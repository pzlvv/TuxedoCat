import React, { useState, useCallback, memo, forwardRef, useImperativeHandle, useRef, useMemo, useEffect, useLayoutEffect } from 'react';
import { Icon } from './Icon';
import TextareaAutosize from 'react-textarea-autosize';
import { ConfigProvider, Dropdown } from 'antd';
import type { Colors, QueuedMessagePayload, ThinkingMode, AgentMode, IdleSuspendedMessage } from './types';
import type { McpServerInfo, ProviderModels } from '../shared/webviewTypes';
import type { ModelRef } from '../shared/llm/modelRef';
import { postMessage, getWindowSessionId } from './webviewEnv';
import { abortHoverTipEnabled, type AbortButtonState } from '../host/abortButtonState';
import { currentTodoIndex, type TodoProgress } from '../host/todoProgress';
import { TODO_STATUS_COLOR } from './tools/TodoWrite';
import { resolveInputDisabledReason, resolveInputPlaceholderText } from './inputAreaState';
import { isAgentCreator, type SessionCreator } from '../shared/sessionCreator';
import { dropdownMenuTheme, menuPanelShellStyle } from './components/dropdownMenuTheme';
import { ContextProgressBar } from './components/ContextProgressBar';
import { ToggleMenu } from './components/ToggleMenu';
import { WorkspacePopup } from './components/WorkspacePopup';
import { t } from './i18n';
import { formatElapsedTime, type ElapsedTimeLabels } from './elapsedTime';
import { useUiFontOffset, uiFontSizePx } from './fontSize';
import {
  filterWorkspaces,
  insertMention,
  resolveMentionRange,
  type WorkspaceMentionItem,
} from './mentionState';

interface PastedImage {
  dataUrl: string;
  mediaType?: string;
  /** 图片实际像素宽度（用于图片消息标题） */
  width?: number;
  /** 图片实际像素高度（用于图片消息标题） */
  height?: number;
}

export interface InputAreaRef {
  getValue: () => string;
  setValue: (value: string) => void;
  clear: () => void;
  getPastedImages: () => PastedImage[];
  setPastedImages: (images: PastedImage[]) => void;
}

interface SkillItem {
  name: string;
  description: string;
  isBuiltin?: boolean;
}

/**
 * 技能描述：内置命令的 `description` 是 core 产出的**文案键**（`src/shared/coreText.ts`），
 * 在这里翻译；文件技能的描述是原文，原样展示。
 */
function skillDescription(skill: SkillItem): string {
  return skill.isBuiltin ? t(skill.description) : skill.description;
}

/**
 * 余额货币符号：DeepSeek 余额接口（`api.deepseek.com/user/balance`）按充值渠道返回
 * `CNY` 或 `USD`。未识别的币种不给符号，只显示数字。
 */
function currencySymbol(currency?: string): string {
  if (currency === 'USD') return '$';
  if (currency === 'CNY') return '￥';
  return '';
}

/** abort 悬停明细浮层的显示延迟（specs/019 FR-002）：native title 延迟不可控，必须自计时 */
const ABORT_TIP_DELAY_MS = 1000;

/** 任务进度浮层的悬停显示延迟（docs/features/todo-list.md FR-003） */
const TODO_TIP_DELAY_MS = 100;

/**
 * 悬停浮层的移出宽限（docs/features/todo-list.md FR-003 / docs/features/abort-button.md FR-004）：
 * 指针离开按钮后等这么久才隐藏——期间移回按钮或移入浮层即保持不关，既挡住指针抖动的闪烁，
 * 也给「从按钮挪到浮层上继续看」留出时间（两个悬停浮层同一口径）。
 */
const TIP_HIDE_DELAY_MS = 300;

/**
 * 悬停浮层的显隐状态机：两个悬停浮层（abort 运行明细、任务进度清单）共用这一份实现。
 *
 * - 指针进入触发元素满 `showDelayMs` 才显示，不足即移出则取消；
 * - 指针离开触发元素或浮层后等 `TIP_HIDE_DELAY_MS` 再隐藏，期间移回任一方即取消隐藏；
 * - `enabled` 转假即立刻隐藏并清掉计时（判定口径由调用方给定，不在这里另写 `if`）。
 *
 * 返回的 `hoverHandlers` 同时挂在触发元素与浮层上——浮层接收指针事件，指针停在浮层上时
 * 不会因为它离开了按钮而关闭。
 */
function useHoverTip(enabled: boolean, showDelayMs: number) {
  const [visible, setVisible] = useState(false);
  const visibleRef = useRef(false);
  const enabledRef = useRef(enabled);
  enabledRef.current = enabled;
  const showTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const hideTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  const clearTimers = useCallback(() => {
    if (showTimerRef.current !== null) {
      clearTimeout(showTimerRef.current);
      showTimerRef.current = null;
    }
    if (hideTimerRef.current !== null) {
      clearTimeout(hideTimerRef.current);
      hideTimerRef.current = null;
    }
  }, []);

  const hideNow = useCallback(() => {
    clearTimers();
    visibleRef.current = false;
    setVisible(false);
  }, [clearTimers]);

  const onMouseEnter = useCallback(() => {
    if (!enabledRef.current) return;
    // 移回触发元素 / 移入浮层：取消待执行的隐藏
    if (hideTimerRef.current !== null) {
      clearTimeout(hideTimerRef.current);
      hideTimerRef.current = null;
    }
    // 已显示（从浮层移回按钮）或显示计时已在跑：不重新计时
    if (visibleRef.current || showTimerRef.current !== null) return;
    showTimerRef.current = setTimeout(() => {
      showTimerRef.current = null;
      if (!enabledRef.current) return;
      visibleRef.current = true;
      setVisible(true);
    }, showDelayMs);
  }, [showDelayMs]);

  const onMouseLeave = useCallback(() => {
    // 还没显示就移出：取消显示计时，浮层不出现
    if (showTimerRef.current !== null) {
      clearTimeout(showTimerRef.current);
      showTimerRef.current = null;
    }
    if (!visibleRef.current || hideTimerRef.current !== null) return;
    hideTimerRef.current = setTimeout(() => {
      hideTimerRef.current = null;
      visibleRef.current = false;
      setVisible(false);
    }, TIP_HIDE_DELAY_MS);
  }, []);

  // 不再可用（按钮转灰 / 明细清空 / 没有清单）即立刻隐藏，不等宽限
  useEffect(() => {
    if (!enabled) hideNow();
  }, [enabled, hideNow]);

  useEffect(() => clearTimers, [clearTimers]);

  return { visible, hideNow, hoverHandlers: { onMouseEnter, onMouseLeave } };
}

interface InputAreaProps {
  inputFocused: boolean;
  setInputFocused: (focused: boolean) => void;
  currentFile: string;
  selectedLines: { start: number; end: number } | null;
  fileHidden: boolean;
  onToggleFileHidden: () => void;
  totalContextTokens: number;
  maxContextTokens?: number | null;
  /**
   * 待压缩：手动压缩已排队、尚未开始。为真时用量文本显示「准备压缩」且不可点击
   * （docs/features/compaction.md FR-002）。
   */
  compactPending: boolean;
  /**
   * abort 按钮三态：`query`（红，前台查询运行中）/ `background`（黄，spin 模式或
   * 只剩后台与子代理）/ `none`（灰，空闲不可点）。由 core 的 sessionRuntime 根事实经
   * `resolveAbortButtonState` 推导（docs/features/abort-button.md FR-001）。
   */
  abortButtonState: AbortButtonState;
  /**
   * 当前会话的任务进度（`docs/features/todo-list.md` FR-002）：清单由 core 持有，
   * App 用 `countTodoProgress` 折成 done / total。`null` = 没有 Todo → 不渲染按钮。
   */
  todoProgress: TodoProgress | null;
  /** 当前会话 id（specs/019 FR-003；null = 无当前会话）：切换会话时复位悬停明细浮层 */
  sessionId: string | null;
  /**
   * abort 悬停明细（specs/019 FR-001 / FR-002；specs/054 FR-004 / FR-005）：当前会话
   * 运行中的后台任务与子代理清单（含远程登记），App 从 sessionRuntime 快照推导；
   * 两组皆空时按钮可点也不弹浮层（恢复态 spin、前台在跑但没有后台明细）。每条带开始
   * 时刻，浮层可见期间由本组件用本机时钟推算已执行时间。浮层只读：点击无任何上行，
   * 中止范围仍由 abort 点击整体判定。
   */
  abortHoverDetail: {
    tasks: { taskId: string; description: string; command: string; startedAt: number | null }[];
    subAgents: {
      sessionId: string;
      description: string | null;
      startedAt: number | null;
      /** 远程（跨工作区）子代理的目标工作区身份；本地子代理为 `null`（specs/054 FR-004） */
      workspaceId: string | null;
    }[];
  };
  /**
   * 会话关联的询问模式。
   * `undefined` = 尚未从宿主获取到：菜单只显示等待项，不显示具体选项。
   */
  agentMode?: AgentMode;
  setAgentMode: (mode: AgentMode) => void;
  /** 会话关联的思考强度；未获取到前为 undefined */
  thinkingMode?: ThinkingMode;
  setThinkingMode: (mode: ThinkingMode | undefined) => void;
  /** 会话关联的 Web Search 开关；undefined = 尚未从宿主获取到 */
  webSearch?: boolean;
  setWebSearch: (webSearch: boolean) => void;
  /** 当前选择的模型身份（provider + model）；undefined = 尚未选择 / 未配置 */
  modelRef?: ModelRef;
  setModelRef: (ref: ModelRef | undefined) => void;
  /**
   * 全部 provider 及其模型列表（菜单按 provider 建立三级子菜单）。
   * `undefined` = 尚未收到宿主应答（菜单显示等待项）；空数组 = 宿主答了「没有配置模型」。
   */
  providerModels?: ProviderModels[];
  onSend: () => void;
  /** 空闲发送（US-46）：下拉第二项——提交时机推迟到会话空闲 */
  onSendIdle: () => void;
  onAbort: () => void;
  onCompress: () => void;
  /** 排队项「编辑」：把排队消息撤回到输入框（与 abort 的 queryEnd 回填同一实现） */
  onEditQueuedMessage: () => void;
  /** 排队项「删除」：丢弃排队消息，不回填输入框 */
  onDeleteQueuedMessage: () => void;
  /** 当前会话的空闲挂起项（webview 本地状态，docs/features/user-message-pipeline.md FR-003）；null = 无 */
  idleSuspendedMessage: IdleSuspendedMessage | null;
  /** 空闲挂起项「编辑」：撤回到输入框（与排队项撤回同一实现，纯本地动作） */
  onEditIdleSuspended: () => void;
  /** 空闲挂起项「删除」：直接丢弃（纯本地动作） */
  onDeleteIdleSuspended: () => void;
  mainInputRef: React.RefObject<HTMLTextAreaElement | null>;
  colors: Colors;
  isDark: boolean;
  queuedMessage: QueuedMessagePayload | null;
  skills: SkillItem[];
  /** `@` 工作区候选（宿主下发，已排除本工作区；specs/023 FR-007） */
  workspaces: WorkspaceMentionItem[];
  commandHistory: string[];
  /** 账户余额 */
  balance?: number;
  /** 余额货币类型 */
  balanceCurrency?: string;
  /** 是否无限额度 */
  isUnlimited?: boolean;
  /** 累计缓存读取 token 数 */
  totalCacheReadInputTokens?: number;
  /** 累计缓存创建 token 数 */
  totalCacheCreationInputTokens?: number;
  /** 累计原始 input_tokens（不含缓存部分，用于计算命中率） */
  totalInputTokens?: number;
  /** 打开设置（LLM 配置）页面 */
  onOpenSettings?: () => void;
  /** 服务商配置是否已完成；未完成时禁用输入框并引导点击打开设置 */
  isProviderConfigured: boolean | null;
  /**
   * 会话创建者（specs/025 FR-002）：agent 形态的对话在**已结束**后禁用输入
   * （「对话已结束」，specs/025 FR-004 与 docs/features/user-message-pipeline.md FR-008）；
   * 运行中可输入。跨工作区派发的对话（workspaceId 非空）同时豁免
   * 020 的角色选项锁定。
   */
  creator?: SessionCreator | null;
  /**
   * 当前会话是否已结束（运行时快照 `idle`；快照未到达按已结束处理，等待态宁禁勿放）。
   * 仅对非用户创建的会话参与输入禁用判定（与 `workMode` 同为 core 事实投影）。
   */
  sessionEnded?: boolean;
  /**
   * 是否有一提交已上行、还没拿到裁决（specs/059 FR-004）。
   *
   * 未决期间输入区只读：一次只允许有一条提交在飞（与「一次只有一条」排队守卫同一口径）。
   * 裁决返回（受理或拒绝）即解除——拒绝时用户看到的就是发送前原样的内容。
   */
  submitPending?: boolean;
  /**
   * 当前会话的子代理角色（`conversationLoaded.metadata.role`，specs/020 FR-005）；
   * 普通会话 / 旧数据为 null。非 Master 子代理会话锁定选项菜单的联网搜索 / MCP
   * 两项（判定走 `resolveSessionOptionsLocked`）。
   */
  subAgentRole?: string | null;
  /**
   * 会话工作模式（core 事实投影，specs/016 FR-004）：spin 时禁用输入与发送，
   * placeholder 提示「Spin 模式下不响应用户输入」；单向不退出，停止按钮只用于
   * 中止当前 SpinLoop。
   */
  workMode: 'normal' | 'spin';
  /** MCP 服务器列表（含启用状态），在菜单「模型」上方以 checkbox 形式列出 */
  mcpServers?: McpServerInfo[];
  /** 勾选/取消某个 MCP */
  onMcpToggle?: (name: string, enabled: boolean) => void;
  /** 当前会话是否有 MCP 正在连接中；为 true 时禁用发送按钮 */
  mcpConnecting?: boolean;
  /**
   * 会话配置（模型 / 思考强度等）是否仍在加载中。
   * 为 true 时禁用发送按钮并显示转圈（复用 MCP 连接中的效果），
   * 避免在尚未获取到真实配置时用空/兜底值发起请求。
   */
  configLoading?: boolean;
}

// ─── Slash Command Popup ────────────────────────────────────────────────────

const SlashPopup = memo(({
  filtered,
  selectedIndex,
  onSelect,
  colors,
  isDark,
}: {
  filtered: SkillItem[];
  selectedIndex: number;
  onSelect: (index: number) => void;
  colors: Colors;
  isDark: boolean;
}) => {
  const itemRefs = useRef<(HTMLDivElement | null)[]>([]);

  // Scroll selected item into view
  useEffect(() => {
    if (selectedIndex >= 0 && selectedIndex < itemRefs.current.length) {
      const el = itemRefs.current[selectedIndex];
      if (el) {
        el.scrollIntoView({ block: 'nearest' });
      }
    }
  }, [selectedIndex]);

  // Reset refs array when filtered list changes
  useEffect(() => {
    itemRefs.current = itemRefs.current.slice(0, filtered.length);
  }, [filtered.length]);

  if (filtered.length === 0) return null;

  return (
    <div
      className="absolute bottom-full left-0 right-0 mb-1 rounded-lg border overflow-hidden shadow-lg"
      style={{
        backgroundColor: colors.bgSecondary,
        borderColor: colors.border,
        zIndex: 100,
        maxHeight: '240px',
        overflowY: 'auto',
      }}
    >
      {filtered.map((skill, i) => (
        <div
          key={skill.name}
          ref={(el) => { itemRefs.current[i] = el; }}
          className="flex items-center gap-2 px-3 py-2 cursor-pointer ui-fs-13 transition-colors"
          style={{
            backgroundColor: i === selectedIndex ? (isDark ? 'rgba(99,102,241,0.15)' : 'rgba(99,102,241,0.08)') : 'transparent',
            color: colors.textPrimary,
          }}
          onMouseDown={(e) => { e.preventDefault(); onSelect(i); }}
        >
          <span style={{ fontWeight: 600, flexShrink: 0, color: colors.textPrimary }}>{skill.name}</span>
          {skill.isBuiltin && (
            <span
              style={{
                color: colors.harness,
                fontSize: uiFontSizePx(10),
                flexShrink: 0,
                marginLeft: '2px',
                opacity: 0.7,
              }}
            >
              cmd
            </span>
          )}
          <span
            style={{
              color: colors.textSystem,
              fontSize: uiFontSizePx(12),
              overflow: 'hidden',
              textOverflow: 'ellipsis',
              whiteSpace: 'nowrap',
            }}
          >
            {skillDescription(skill)}
          </span>
        </div>
      ))}
    </div>
  );
});



const InputArea = forwardRef<InputAreaRef, InputAreaProps>(function InputArea({
  inputFocused,
  setInputFocused,
  currentFile,
  selectedLines,
  fileHidden,
  onToggleFileHidden,
  totalContextTokens,
  maxContextTokens,
  compactPending,
  abortButtonState,
  todoProgress,
  sessionId,
  abortHoverDetail,
  agentMode,
  setAgentMode,
  thinkingMode,
  setThinkingMode,
  webSearch,
  setWebSearch,
  modelRef,
  setModelRef,
  providerModels,
  onSend,
  onSendIdle,
  onAbort,
  onCompress,
  onEditQueuedMessage,
  onDeleteQueuedMessage,
  idleSuspendedMessage,
  onEditIdleSuspended,
  onDeleteIdleSuspended,
  mainInputRef,
  colors,
  isDark,
  queuedMessage,
  skills,
  workspaces,
  commandHistory,
  balance,
  balanceCurrency,
  isUnlimited,
  totalCacheReadInputTokens,
  totalCacheCreationInputTokens,
  totalInputTokens,
  onOpenSettings,
  isProviderConfigured,
  workMode,
  creator,
  sessionEnded = true,
  submitPending = false,
  subAgentRole,
  mcpServers,
  onMcpToggle,
  mcpConnecting,
  configLoading,
}, ref) {
  const [input, setInput] = useState('');
  const [pastedImages, setPastedImages] = useState<PastedImage[]>([]);
  // 发送模式菜单的主题 token 用到字号档位（与主配置菜单同一来源，随设置缩放）
  const fontOffset = useUiFontOffset();

  // ==================== abort 悬停明细浮层（specs/019 FR-002；specs/054 FR-004 / FR-005） ====================

  // 红 / 黄两态都可点，只要有明细就起 1s 显示计时；移出后等 0.3s 宽限再隐藏，期间移回
  // 按钮或移入浮层即保持不关（显隐状态机在 useHoverTip 一份实现里）；内容随快照刷新。
  // 浮层接收指针事件（指针停在浮层上不关闭），但它是只读投影：点击不产生任何上行。
  // 启用判定走 `abortHoverTipEnabled` 这一份实现（docs/features/abort-button.md FR-004），
  // 不在组件里另写 `if`。
  const abortTipHasDetail = abortHoverDetail.tasks.length > 0 || abortHoverDetail.subAgents.length > 0;
  const abortTipEnabled = abortHoverTipEnabled(abortButtonState, abortTipHasDetail);
  const { visible: abortTipVisible, hideNow: hideAbortTip, hoverHandlers: abortTipHover } =
    useHoverTip(abortTipEnabled, ABORT_TIP_DELAY_MS);
  useEffect(() => {
    // 切换会话：取消计时并立即隐藏（specs/019 FR-003）；转灰 / 明细清空由 useHoverTip 的
    // `enabled` 分支处理
    hideAbortTip();
  }, [sessionId, hideAbortTip]);

  // 已执行时间的读数来源（specs/054 FR-005）：浮层可见时每秒推进一次「当前时刻」，
  // 隐藏后停止——不在不可见时维护常驻定时器。开始时刻来自快照（事实），时长在这里
  // 现算，不缓存第二份。
  const [abortTipNow, setAbortTipNow] = useState(() => Date.now());
  useEffect(() => {
    if (!abortTipVisible || !abortTipHasDetail) return undefined;
    // 首帧读数即当前时刻（不等下一个整秒），此后每秒递增
    setAbortTipNow(Date.now());
    const interval = setInterval(() => setAbortTipNow(Date.now()), 1000);
    return () => clearInterval(interval);
  }, [abortTipVisible, abortTipHasDetail]);
  // 单位文案随界面语言：格式化函数本身零 import，文案在这里注入
  const elapsedLabels: ElapsedTimeLabels = useMemo(() => ({
    day: t('inputArea.elapsedDay'),
    hour: t('inputArea.elapsedHour'),
    minute: t('inputArea.elapsedMinute'),
    second: t('inputArea.elapsedSecond'),
  }), []);
  // 开始时刻缺失（旧宿主 / 恢复路径）→ 不显示时长，也不显示占位文案
  const elapsedText = useCallback(
    (startedAt: number | null): string | null =>
      (startedAt === null ? null : formatElapsedTime(abortTipNow - startedAt, elapsedLabels)),
    [abortTipNow, elapsedLabels],
  );

  // ==================== 任务进度按钮与浮层（docs/features/todo-list.md FR-003） ====================

  // 悬停 100ms 出浮层；移出后等 0.3s 宽限再隐藏，期间移回按钮或移入浮层即保持不关；
  // 切换会话复位。浮层是只读投影（点击不产生任何上行），但接收指针事件——长清单能在浮层
  // 内滚动、条目文字能选中复制，因此不再需要「点击固定」那一层状态。
  const { visible: todoTipVisible, hideNow: hideTodoTip, hoverHandlers: todoTipHover } =
    useHoverTip(todoProgress !== null, TODO_TIP_DELAY_MS);
  // 切换会话：取消计时并隐藏（新对话的清单是另一份事实）
  useEffect(() => {
    hideTodoTip();
  }, [sessionId, hideTodoTip]);

  // 每次浮层显示时把「当前任务」滚到浮层可视区中央（docs/features/todo-list.md FR-003）：
  // 清单超出浮层高度才有滚动条，此时停在校准后的位置；短清单回到顶部。
  const todoListRef = useRef<HTMLDivElement | null>(null);
  const todoItemRefs = useRef<Array<HTMLDivElement | null>>([]);
  const prevTodoTipVisibleRef = useRef(false);
  useLayoutEffect(() => {
    const wasVisible = prevTodoTipVisibleRef.current;
    prevTodoTipVisibleRef.current = todoTipVisible;
    // 只在「由隐到显」的那一次定位：显示期间清单更新不把用户正在看的条目顶走
    if (!todoTipVisible || wasVisible) return;
    const list = todoListRef.current;
    if (!list) return;
    if (list.scrollHeight <= list.clientHeight) {
      list.scrollTop = 0;
      return;
    }
    const index = currentTodoIndex(todoProgress?.items ?? []);
    const item = index >= 0 ? todoItemRefs.current[index] : null;
    if (!item) {
      list.scrollTop = 0;
      return;
    }
    const listRect = list.getBoundingClientRect();
    const itemRect = item.getBoundingClientRect();
    const itemTop = itemRect.top - listRect.top + list.scrollTop;
    const centered = itemTop - (list.clientHeight - itemRect.height) / 2;
    list.scrollTop = Math.max(0, Math.min(centered, list.scrollHeight - list.clientHeight));
  }, [todoTipVisible, todoProgress]);

  // Command history navigation state
  const [historyIndex, setHistoryIndex] = useState(-1);
  const historyIndexRef = useRef(-1);
  const cursorAtEntryRef = useRef(0); // Cursor position when entering history mode
  // Sync ref with state for use in event handlers
  useEffect(() => {
    historyIndexRef.current = historyIndex;
  }, [historyIndex]);
  const [savedInput, setSavedInput] = useState('');

  // Slash-command state
  const [showSlash, setShowSlash] = useState(false);
  const [slashQuery, setSlashQuery] = useState('');
  const [slashIndex, setSlashIndex] = useState(0);
  // 标记当前是否已处于 "/" 输入状态，避免每次按键都重复刷新 Skill
  const slashActiveRef = useRef(false);

  // @ 工作区补全状态（specs/023 FR-007）
  const [showMention, setShowMention] = useState(false);
  const [mentionQuery, setMentionQuery] = useState('');
  const [mentionIndex, setMentionIndex] = useState(0);
  const [mentionTokenEnd, setMentionTokenEnd] = useState(0);
  const mentionActiveRef = useRef(false);

  useImperativeHandle(ref, () => ({
    getValue: () => input,
    setValue: (value: string) => setInput(value),
    setPastedImages: (images: PastedImage[]) => setPastedImages(images),
    getPastedImages: () => pastedImages,
    clear: () => { setInput(''); setPastedImages([]); setHistoryIndex(-1); setSavedInput(''); slashActiveRef.current = false; },
  }), [input, pastedImages, historyIndex, savedInput]);

  // 禁用来源（specs/016 FR-004；specs/025 FR-004；user-message-pipeline FR-008）：
  // provider 未配置（引导去设置）、spin 模式（会话不受理输入）与
  // 非用户创建且已结束（空闲即「对话已结束」）。非用户创建的会话运行中可输入
  // （忙时走排队语义），Reply 后由 core 拒收并丢弃排队消息。覆盖层只属于 provider
  // 分支；spin 与已结束只禁用 + 换 placeholder。判定在 inputAreaState 纯函数里，
  // 与测试共用一份实现。
  const disableFacts = {
    providerConfigured: isProviderConfigured,
    workMode,
    notUserCreated: isAgentCreator(creator ?? { kind: 'user' }),
    sessionEnded,
    // 提交未决（specs/059 FR-004）：同一时刻只允许一条提交在飞
    submitPending,
  };
  const disabledReason = resolveInputDisabledReason(disableFacts);
  const isInputDisabled = disabledReason !== null;
  // 提交未决是瞬时等待态（等宿主裁决，远程 SSH 下能力查询要走网络往返），投成只读
  // 而不是禁用：聚焦中的 textarea 被置 `disabled` 时 Chromium 会把焦点挪到 body，
  // 裁决返回撤掉 `disabled` 后焦点也不会自己回来（specs/defects/submit-pending-drops-input-focus.md）。
  // 只读同样满足「未决期间输入区只读」的语义（不可编辑、不可再发），且键盘焦点留在输入框。
  const inputReadOnly = disabledReason === 'submitPending';
  /** 真正不可输入的禁用态（不含提交未决的瞬时只读） */
  const inputDisabled = isInputDisabled && !inputReadOnly;
  const inputPlaceholder = resolveInputPlaceholderText(disabledReason, {
    default: t('inputArea.placeholder'),
    spin: t('inputArea.placeholderSpinMode'),
    conversationEnded: t('inputArea.placeholderConversationEnded'),
  });

  // Filter skills based on query after "/"
  // 优先按命令名匹配，其次才按描述匹配，保证命令名匹配项排在前面
  const filteredSkills = useMemo(() => {
    if (!showSlash) return [];
    const q = slashQuery.toLowerCase();
    const nameMatches: SkillItem[] = [];
    const descMatches: SkillItem[] = [];
    for (const s of skills) {
      const description = skillDescription(s).toLowerCase();
      if (s.name.toLowerCase().includes(q)) {
        nameMatches.push(s);
      } else if (description.includes(q)) {
        descMatches.push(s);
      }
    }
    return [...nameMatches, ...descMatches];
  }, [skills, slashQuery, showSlash]);

  // Reset selection index when filtered list changes
  useEffect(() => {
    setSlashIndex(0);
  }, [filteredSkills.length]);

  const filteredWorkspaces = useMemo(() => {
    if (!showMention) return [];
    return filterWorkspaces(workspaces, mentionQuery);
  }, [workspaces, mentionQuery, showMention]);

  useEffect(() => {
    setMentionIndex(0);
  }, [filteredWorkspaces.length]);

  const commitMention = useCallback((item: WorkspaceMentionItem) => {
    const caret = mainInputRef.current?.selectionStart ?? input.length;
    const inserted = insertMention(input, caret, item, mentionTokenEnd);
    setInput(inserted.next);
    setShowMention(false);
    setMentionQuery('');
    mentionActiveRef.current = false;
    setTimeout(() => {
      mainInputRef.current?.focus();
      mainInputRef.current?.setSelectionRange(inserted.caret, inserted.caret);
    }, 0);
  }, [input, mentionTokenEnd, mainInputRef]);

  const commitSlash = useCallback((skillName: string) => {
    const inserted = `/${skillName} `;
    // 只替换用户实际敲出来的 "/<query>" 前缀，保留输入框里原有的其余内容：
    // 例如原本已有「修复登录问题」，在开头补 "/" 后选中 commit，
    // 结果是 "/commit 修复登录问题"，而不是把已有内容整段清掉。
    const prefixLen = 1 + slashQuery.length;
    const next = inserted + input.slice(prefixLen);
    setInput(next);
    setShowSlash(false);
    setSlashQuery('');
    slashActiveRef.current = false;
    // Focus the textarea and move cursor to end
    setTimeout(() => {
      mainInputRef.current?.focus();
      const len = next.length;
      mainInputRef.current?.setSelectionRange(len, len);
    }, 0);
  }, [input, slashQuery, mainInputRef]);

  const handleInputChange = useCallback((e: React.ChangeEvent<HTMLTextAreaElement>) => {
    const value = e.target.value;
    setInput(value);

    // When user types manually, exit history navigation mode
    if (historyIndexRef.current >= 0) {
      historyIndexRef.current = -1;
      setHistoryIndex(-1);
      setSavedInput('');
    }

    // Detect workspace mention mode（specs/023 FR-007）：与 "/" 同口径只看首字符
    if (value.startsWith('@')) {
      if (!mentionActiveRef.current) {
        mentionActiveRef.current = true;
        postMessage({ type: 'requestWorkspaces' });
      }
      const caret = e.target.selectionStart ?? value.length;
      const range = resolveMentionRange(value, caret);
      setShowMention(range.active);
      setMentionQuery(range.query);
      setMentionTokenEnd(range.tokenEnd);
      if (range.active) return;
    } else {
      mentionActiveRef.current = false;
      setShowMention(false);
      setMentionQuery('');
    }

    // Detect slash-command mode
    if (value.startsWith('/')) {
      // 用户刚进入 "/" 输入状态时刷新一次 Skill 列表，确保斜杠菜单是最新的
      if (!slashActiveRef.current) {
        slashActiveRef.current = true;
        postMessage({ type: 'requestSkills' });
      }

      // 技能名区间 = "/" 之后到第一个空白（空格 / 制表 / 换行）为止。
      // 用「光标是否已越过该空白」判断用户是否还在输入技能名：
      // 只看整串里有没有空格是不行的 —— 输入框原本已有内容时（例如在
      // 「修复登录问题」前补一个 "/"），那个空格属于已有正文，会被误判成
      // 「已经进入参数区」从而不弹补全。
      const wsIdx = value.slice(1).search(/\s/);
      const tokenEnd = wsIdx === -1 ? value.length : 1 + wsIdx;
      const caret = e.target.selectionStart ?? value.length;
      if (caret >= 1 && caret <= tokenEnd) {
        setShowSlash(true);
        setSlashQuery(value.slice(1, caret));
      } else {
        setShowSlash(false);
        setSlashQuery('');
      }
      return;
    }

    // Close slash popup if not starting with /
    slashActiveRef.current = false;
    setShowSlash(false);
    setSlashQuery('');
  }, []);

  const handleKeyDown = useCallback((e: React.KeyboardEvent) => {
    // 提交未决的只读窗口：键盘不改输入框内容（历史回填 / 补全提交都会改 state），
    // 也不触发第二次发送。Enter 仍阻止默认，其余按键交给只读 textarea 自行忽略。
    if (inputReadOnly) {
      if (e.key === 'Enter' && !e.shiftKey) e.preventDefault();
      return;
    }
    // @ 工作区补全与 "/" 同口径的键盘操作（specs/023 FR-007）
    if (showMention && filteredWorkspaces.length > 0) {
      if (e.key === 'ArrowDown' || (e.ctrlKey && (e.key === 'n' || e.key === 'N'))) {
        e.preventDefault();
        setMentionIndex(i => (i + 1) % filteredWorkspaces.length);
        return;
      }
      if (e.key === 'ArrowUp' || (e.ctrlKey && (e.key === 'p' || e.key === 'P'))) {
        e.preventDefault();
        setMentionIndex(i => (i - 1 + filteredWorkspaces.length) % filteredWorkspaces.length);
        return;
      }
      if (e.key === 'Enter' || e.key === 'Tab') {
        e.preventDefault();
        commitMention(filteredWorkspaces[mentionIndex]);
        return;
      }
      if (e.key === 'Escape') {
        e.preventDefault();
        setShowMention(false);
        setMentionQuery('');
        mentionActiveRef.current = false;
        return;
      }
    }
    if (showSlash && filteredSkills.length > 0) {
      // Navigate popup
      if (e.key === 'ArrowDown' || (e.ctrlKey && (e.key === 'n' || e.key === 'N'))) {
        e.preventDefault();
        setSlashIndex(i => (i + 1) % filteredSkills.length);
        return;
      }
      if (e.key === 'ArrowUp' || (e.ctrlKey && (e.key === 'p' || e.key === 'P'))) {
        e.preventDefault();
        setSlashIndex(i => (i - 1 + filteredSkills.length) % filteredSkills.length);
        return;
      }
      // Enter or Tab to confirm
      if (e.key === 'Enter' || e.key === 'Tab') {
        e.preventDefault();
        commitSlash(filteredSkills[slashIndex].name);
        return;
      }
      // Escape to close
      if (e.key === 'Escape') {
        e.preventDefault();
        setShowSlash(false);
        setSlashQuery('');
        return;
      }
    }

    // If in history mode, any key other than ArrowUp/ArrowDown exits history mode
    if (historyIndexRef.current >= 0 && e.key !== 'ArrowUp' && e.key !== 'ArrowDown' && e.key !== 'Enter') {
      historyIndexRef.current = -1;
      setHistoryIndex(-1);
      setSavedInput('');
    }

    // Command history navigation: only when input is empty or already in history mode
    if (e.key === 'ArrowUp') {
      if (historyIndexRef.current < 0 && input.trim()) {
        // Input is non-empty and not yet in history mode, do not navigate
        return;
      }
      e.preventDefault();
      if (commandHistory.length > 0) {
        const nextIndex = historyIndexRef.current < 0 ? 0 : Math.min(commandHistory.length - 1, historyIndexRef.current + 1);
        // Save current input when first navigating up
        if (historyIndexRef.current < 0) {
          setSavedInput(input);
        }
        setHistoryIndex(nextIndex);
        setInput(commandHistory[nextIndex]);
        // Update cursor reference to end of new text
        cursorAtEntryRef.current = commandHistory[nextIndex].length;
      }
      return;
    }
    if (e.key === 'ArrowDown') {
      if (historyIndexRef.current < 0) {
        // Not in history mode, ignore ArrowDown
        return;
      }
      e.preventDefault();
      const nextIndex = historyIndexRef.current - 1;
      if (nextIndex < 0) {
        // Exit history mode, restore saved input
        setHistoryIndex(-1);
        setInput(savedInput);
      } else {
        setHistoryIndex(nextIndex);
        setInput(commandHistory[nextIndex]);
        // Update cursor reference to end of this history entry
        cursorAtEntryRef.current = commandHistory[nextIndex].length;
      }
      return;
    }

    // Normal Enter to send（MCP 连接中时禁用发送）。
    // 输入法（IME）合成期间按 Enter 是「确认候选词」，不应触发发送：
    // keydown 的 isComposing 为 true / keyCode 为 229，此时直接忽略。
    if (e.key === 'Enter' && !e.shiftKey) {
      if (e.nativeEvent.isComposing || e.keyCode === 229) return;
      e.preventDefault();
      if (mcpConnecting) return;
      onSend();
    }
    // 依赖必须含 mention 四件套：漏掉 mentionIndex 时闭包停留在旧值，
    // ArrowDown 后 Enter 仍按第 0 项插入（specs/023 FR-007 的键盘导航，
    // 由 e2e/webview/workspaceMention.spec.ts 锁定）
  }, [inputReadOnly, showMention, filteredWorkspaces, mentionIndex, commitMention, showSlash, filteredSkills, slashIndex, commitSlash, onSend, commandHistory, input, savedInput, mcpConnecting]);

  // 记录主输入框当前是否聚焦 + 最后一次获得焦点的时间戳，
  // 用于在 blur 的延迟回调中判断是否存在更晚的 focus 事件
  const isFocusedRef = useRef(false);
  const lastFocusTimeRef = useRef(0);

  const handleFocus = useCallback(() => {
    isFocusedRef.current = true;
    lastFocusTimeRef.current = Date.now();
    setInputFocused(true);
  }, [setInputFocused]);

  const handleMouseUp = useCallback((e: React.MouseEvent<HTMLTextAreaElement>) => {
    if (historyIndexRef.current >= 0) {
      const cursorPos = e.currentTarget.selectionStart;
      if (cursorPos !== cursorAtEntryRef.current) {
        // Cursor moved by mouse, exit history mode
        historyIndexRef.current = -1;
        setHistoryIndex(-1);
        setSavedInput('');
      }
    }
  }, []);

  const handleBlur = useCallback(() => {
    isFocusedRef.current = false;
    const blurTime = Date.now();
    // Delay to allow click on popup items
    setTimeout(() => {
      // 以下任一情况说明该 blur 已过期（焦点重新回到了主输入框），
      // 应丢弃，避免输入框高亮被错误清除：
      // 1. 延迟窗口内已重新聚焦（例如点击"新对话"后自动聚焦）
      if (isFocusedRef.current) return;
      // 2. blur 之后又发生过 focus 事件
      if (lastFocusTimeRef.current >= blurTime) return;
      // 3. DOM 实际焦点仍在主输入框
      if (document.activeElement === mainInputRef.current) return;
      setInputFocused(false);
    }, 150);
  }, [setInputFocused, mainInputRef]);

  const handlePaste = useCallback((e: React.ClipboardEvent<HTMLTextAreaElement>) => {
    // 提交未决的只读窗口：自定义粘贴（图片 + 文本）会绕过 readOnly 直接改 state，
    // 必须在载体快照等待裁决期间拦住（specs/defects/submit-pending-drops-input-focus.md）。
    if (inputReadOnly) return;
    const clipboardItems = Array.from(e.clipboardData?.items ?? []);
    const imageFiles = clipboardItems
      .filter((item) => item.kind === 'file' && item.type.startsWith('image/'))
      .map((item) => item.getAsFile())
      .filter((file): file is File => !!file);

    if (imageFiles.length === 0) return;

    e.preventDefault();

    // PPT / Word / Excel 复制时，剪贴板对同一份选区同时给出文本表示（text/plain）与渲染图
    // （DIB / PNG 位图，Chromium 投影成图片文件项）。有可读文本就只贴文本，不把同一份内容
    // 的渲染图也挂成缩略图；只有空白字符的文本项不算可读文本，按图片粘贴
    // （specs/defects/rich-text-paste-inserts-text-and-image.md）。
    const pastedText = e.clipboardData?.getData('text') ?? '';
    if (pastedText.trim().length > 0) {
      const target = e.currentTarget;
      const start = target.selectionStart ?? input.length;
      const end = target.selectionEnd ?? input.length;
      const nextValue = input.slice(0, start) + pastedText + input.slice(end);
      setInput(nextValue);
      requestAnimationFrame(() => {
        const pos = start + pastedText.length;
        target.setSelectionRange(pos, pos);
      });
      return;
    }

    for (const file of imageFiles) {
      const reader = new FileReader();
      reader.onload = () => {
        if (typeof reader.result !== 'string') return;
        const dataUrl = reader.result;
        const mediaType = file.type || (dataUrl.match(/^data:([^;,]+)/)?.[1]) || 'image/png';
        setPastedImages((prev) => [...prev, { dataUrl, mediaType }]);
      };
      reader.readAsDataURL(file);
    }
  }, [input, inputReadOnly]);

  const handleModeChange = useCallback((mode: AgentMode) => {
    setAgentMode(mode);
  }, [setAgentMode]);

  const handleThinkingModeChange = useCallback((mode: ThinkingMode) => {
    setThinkingMode(mode);
  }, [setThinkingMode]);

  const handleWebSearchChange = useCallback((value: boolean) => {
    setWebSearch(value);
    // 通知 extension：更新引擎 modelConfig.webSearch 并持久化到会话 meta.json。
    // 会话尚未建立时没有落点：不下发（该值仍会随第一条消息的 webSearch 字段一起生效）。
    const sessionId = getWindowSessionId();
    if (!sessionId) return;
    postMessage({ type: 'setWebSearch', webSearch: value, sessionId });
  }, [setWebSearch]);

  // 选择模型：整体更新模型身份（provider + model；同名模型可能属于不同 provider）
  const handleModelChange = useCallback((ref: ModelRef) => {
    setModelRef(ref);
  }, [setModelRef]);

  const hasContent = input.trim().length > 0 || pastedImages.length > 0;
  // MCP 连接中 / 会话配置（模型、思考强度等）尚未获取到：禁止发送，
  // 但用旋转动画代替纯置灰，提示「正在连接 / 加载配置」。
  const mcpBusy = !!mcpConnecting;
  const configBusy = !!configLoading;
  const busy = mcpBusy || configBusy;
  // 已有待处理消息时禁止再次发送：忙碌排队项与空闲挂起项同为「一次只有一条」，
  // 改主意走横幅上的编辑 / 删除（docs/features/user-message-pipeline.md FR-003），不靠继续提交覆盖。
  const sendDisabled = !hasContent || isInputDisabled || busy || !!queuedMessage || !!idleSuspendedMessage;
  return (
    <div
      data-input-area="true"
      className="max-w-[680px] mx-auto rounded-lg border-2 transition-colors"
      style={{
        backgroundColor: 'transparent',
        borderColor: inputFocused ? colors.borderFocus : colors.border,
        position: 'relative',
      }}
    >
      <style>{`
        .input-textarea::placeholder {
          color: ${colors.placeholder} !important;
          opacity: 1;
        }
      `}</style>
      {/* Queued Message Banner */}
      {queuedMessage && (
        <div
          className="px-3 py-1.5 flex items-center gap-2 ui-fs-12 border-b"
          data-queued-message="true"
          style={{
            backgroundColor: isDark ? 'rgba(99, 102, 241, 0.12)' : 'rgba(99, 102, 241, 0.08)',
            borderColor: colors.border,
            color: colors.textSystem,
          }}
        >
          <Icon name="clock" size={14} style={{ flexShrink: 0, color: colors.harness }} />
          <span className="truncate flex-1">
            <span style={{ color: colors.harness, fontWeight: 600 }}>{t('inputArea.waiting')}</span>
            {queuedMessage.content}
            {queuedMessage.images && queuedMessage.images.length > 0 && (
              <span style={{ opacity: 0.7 }}>{t('inputArea.waitingImages', { count: queuedMessage.images.length })}</span>
            )}
          </span>
          {/* 编辑 = 撤回到输入框；删除 = 丢弃。两者都先清排队项，再由宿主撤回引擎队列里的消息 */}
          <button
            type="button"
            onClick={onEditQueuedMessage}
            title={t('inputArea.editQueuedMessage')}
            className="w-5 h-5 rounded flex items-center justify-center flex-shrink-0 transition-all hover:brightness-125"
            style={{ color: colors.harness }}
          >
            <Icon name="pencil" size={12} />
          </button>
          <button
            type="button"
            onClick={onDeleteQueuedMessage}
            title={t('inputArea.deleteQueuedMessage')}
            className="w-5 h-5 rounded flex items-center justify-center flex-shrink-0 transition-all hover:brightness-125"
            style={{ color: colors.placeholder }}
          >
            <Icon name="trash" size={12} />
          </button>
        </div>
      )}
      {/* Idle-Suspended Banner：空闲发送的本地挂起项（docs/features/user-message-pipeline.md FR-003）。与忙碌排队横幅
          同形态，标签区分等待条件——「空闲后发送」= 等会话空闲；「等待中」= 等下一轮。 */}
      {idleSuspendedMessage && (
        <div
          className="px-3 py-1.5 flex items-center gap-2 ui-fs-12 border-b"
          style={{
            backgroundColor: isDark ? 'rgba(99, 102, 241, 0.12)' : 'rgba(99, 102, 241, 0.08)',
            borderColor: colors.border,
            color: colors.textSystem,
          }}
          data-idle-suspended-message="true"
        >
          <Icon name="clock" size={14} style={{ flexShrink: 0, color: colors.harness }} />
          <span className="truncate flex-1">
            <span style={{ color: colors.harness, fontWeight: 600 }}>{t('inputArea.idleWaiting')}</span>
            {idleSuspendedMessage.wire.content}
            {idleSuspendedMessage.wire.images && idleSuspendedMessage.wire.images.length > 0 && (
              <span style={{ opacity: 0.7 }}>{t('inputArea.waitingImages', { count: idleSuspendedMessage.wire.images.length })}</span>
            )}
          </span>
          {/* 编辑 = 撤回到输入框；删除 = 丢弃。挂起项不经宿主，两者都是纯本地动作 */}
          <button
            type="button"
            onClick={onEditIdleSuspended}
            title={t('inputArea.editQueuedMessage')}
            className="w-5 h-5 rounded flex items-center justify-center flex-shrink-0 transition-all hover:brightness-125"
            style={{ color: colors.harness }}
          >
            <Icon name="pencil" size={12} />
          </button>
          <button
            type="button"
            onClick={onDeleteIdleSuspended}
            title={t('inputArea.deleteQueuedMessage')}
            className="w-5 h-5 rounded flex items-center justify-center flex-shrink-0 transition-all hover:brightness-125"
            style={{ color: colors.placeholder }}
          >
            <Icon name="trash" size={12} />
          </button>
        </div>
      )}
      {/* Row 1: Pasted images + Textarea with slash popup */}
      <div className="px-3 pt-2 pb-0.5 relative">
        {pastedImages.length > 0 && (
          <div className="flex flex-wrap gap-2 pb-1.5">
            {pastedImages.map((img, idx) => (
              <div key={idx} className="relative group" data-pasted-image="">
                <img
                  src={img.dataUrl}
                  alt="pasted image"
                  className="rounded-md border max-w-[120px] max-h-[90px] object-contain"
                  style={{ borderColor: colors.border, backgroundColor: colors.bgSecondary }}
                />
                <button
                  type="button"
                  onClick={() => setPastedImages((prev) => prev.filter((_, i) => i !== idx))}
                  className="absolute -top-1.5 -right-1.5 w-4 h-4 rounded-full flex items-center justify-center ui-fs-10 leading-none opacity-0 group-hover:opacity-100 transition-opacity"
                  style={{ backgroundColor: '#ef4444', color: '#fff' }}
                  title={t('inputArea.removeImage')}
                >
                  ×
                </button>
              </div>
            ))}
          </div>
        )}
        {showMention && (
          <WorkspacePopup
            filtered={filteredWorkspaces}
            selectedIndex={mentionIndex}
            onSelect={(i) => commitMention(filteredWorkspaces[i])}
            colors={colors}
            isDark={isDark}
          />
        )}
        {showSlash && (
          <SlashPopup
            filtered={filteredSkills}
            selectedIndex={slashIndex}
            onSelect={(i) => commitSlash(filteredSkills[i].name)}
            colors={colors}
            isDark={isDark}
          />
        )}
        <TextareaAutosize
          ref={mainInputRef as React.Ref<HTMLTextAreaElement>}
          value={input}
          onChange={handleInputChange}
          onPaste={handlePaste}
          onKeyDown={handleKeyDown}
          onFocus={handleFocus}
          onBlur={handleBlur}
          onMouseUp={handleMouseUp}
          placeholder={inputPlaceholder}
          // 高度上限只有一处来源：`maxRows`。不要再挂 `max-h-[...]` ——
          // TextareaAutosize 写入的 inline height 会被 CSS max-height 悄悄截短，
          // 库按 maxRows 算出的高度（12 行 ≈ 234px）一旦超过该像素值，内容还没到
          // 上限就先冒出框内滚动条（粘贴多行时最明显）。
          className="w-full resize-none focus:outline-none ui-fs-13 input-textarea"
          style={{
            backgroundColor: 'transparent',
            color: inputDisabled ? colors.placeholder : colors.textPrimary,
            padding: '0',
          }}
          minRows={1}
          maxRows={12}
          disabled={inputDisabled}
          readOnly={inputReadOnly}
        />
        {isProviderConfigured === false && (
          <div
            role="button"
            className="absolute left-3 right-3 top-2 bottom-0.5 flex items-center cursor-pointer select-none"
            style={{ color: colors.placeholder }}
            onClick={() => onOpenSettings?.()}
            title={t('inputArea.placeholderNeedConfigTitle')}
          >
            <span className="ui-fs-13 pointer-events-none">
              {t('inputArea.placeholderNeedConfigPrefix')}
              <span style={{ color: colors.harness, textDecoration: 'underline' }}>
                {t('inputArea.placeholderNeedConfigClick')}
              </span>
            </span>
          </div>
        )}
      </div>
      {/* Divider */}
      <div className="border-t" style={{ borderColor: colors.border }} />
      {/* Row 2: Context Progress Bar + Balance/Cache + File Info + Abort + Send Button
          relative：任务进度浮层以本行右边缘为锚点，宽度上限即输入区宽度（FR-003） */}
      <div className="relative px-3 py-1.5 flex justify-between items-center gap-2">
        <div className="flex items-center gap-2 min-w-0">
          {/* Context Usage Progress Bar */}
          <ContextProgressBar totalContextTokens={totalContextTokens} maxContextTokens={maxContextTokens} compactPending={compactPending} onClick={onCompress} colors={colors} />

          {/* Balance & Cache Hit (combined) */}
          {(balance !== undefined || isUnlimited || (totalCacheReadInputTokens !== undefined && totalCacheReadInputTokens > 0)) && (
            <>
              {(balance !== undefined || isUnlimited) && (
                <span className="ui-fs-11" style={{ color: colors.border }}>|</span>
              )}
              <span
                className="flex flex-col gap-0 ui-fs-11 leading-[1.3] whitespace-nowrap"
                style={{ color: colors.textSystem }}
              >
                {(balance !== undefined || isUnlimited) && (
                  <span title={isUnlimited
                    ? t('inputArea.unlimitedBalanceTitle')
                    : balanceCurrency
                      ? t('inputArea.balanceTitle', { amount: Number(balance ?? 0), currency: balanceCurrency })
                      : t('inputArea.balanceTitleNoCurrency', { amount: Number(balance ?? 0) })}>
                    {isUnlimited ? t('inputArea.unlimitedBalance') : t('inputArea.balanceAmount', { amount: (balance ?? 0).toFixed(2), symbol: currencySymbol(balanceCurrency) })}
                  </span>
                )}
                {(totalCacheReadInputTokens !== undefined && totalCacheReadInputTokens > 0) && (
                  <span title={t('inputArea.cacheTitle', { read: totalCacheReadInputTokens, create: totalCacheCreationInputTokens || 0, input: totalInputTokens || 0 })}>
                    {t('inputArea.cacheHit', { percent: ((Math.floor((totalCacheReadInputTokens / ((totalCacheReadInputTokens + (totalInputTokens || 0)) || 1)) * 1000) / 10).toFixed(2)) })}
                  </span>
                )}
              </span>
            </>
          )}

          {currentFile && (
            <>
              <span className="ui-fs-11" style={{ color: colors.border }}>|</span>
              <span
                className="flex items-center gap-1 ui-fs-11 truncate cursor-pointer hover:opacity-80 transition-all"
                style={{
                  color: colors.textSystem,
                  fontWeight: 600,
                  opacity: fileHidden ? 0.5 : 1,
                }}
                onClick={onToggleFileHidden}
                title={fileHidden ? t('inputArea.fileHiddenTitle') : t('inputArea.fileShownTitle')}
              >
                {fileHidden ? <Icon name="eye-off" size={12} /> : <Icon name="file" size={12} />}
                {currentFile.split(/[/\\]/).pop()}
                {selectedLines && `:${selectedLines.start}${selectedLines.start !== selectedLines.end ? `~${selectedLines.end}` : ''}`}
              </span>
            </>
          )}
        </div>

        <div className="flex items-center gap-2 flex-shrink-0">
          {/* 任务进度按钮（docs/features/todo-list.md FR-002 / FR-003）：紧挨菜单按钮左侧。
              没有 Todo 时整个节点不渲染（不出现 0/0，也不留占位热区）。 */}
          {todoProgress && (
            <div className="relative flex-shrink-0">
              <button
                data-todo-progress={`${todoProgress.done}/${todoProgress.total}`}
                className="px-1.5 h-7 rounded-lg ui-fs-11 whitespace-nowrap transition-all"
                style={{ color: colors.textSystem, backgroundColor: 'transparent' }}
                {...todoTipHover}
              >
                {t('inputArea.todoProgress', { done: todoProgress.done, total: todoProgress.total })}
              </button>
            </div>
          )}
          <ToggleMenu
            agentMode={agentMode}
            onAgentModeChange={handleModeChange}
            modelRef={modelRef}
            onModelChange={handleModelChange}
            providerModels={providerModels}
            thinkingMode={thinkingMode}
            onThinkingModeChange={handleThinkingModeChange}
            webSearch={webSearch}
            onWebSearchChange={handleWebSearchChange}
            onOpenSettings={onOpenSettings || (() => {})}
            mcpServers={mcpServers}
            onMcpToggle={onMcpToggle}
            subAgentRole={subAgentRole}
            creator={creator}
            colors={colors}
            isDark={isDark}
          />
          {/* abort 按钮（specs/019 FR-002 / FR-003）：悬停明细浮层锚在输入区根节点
              （与任务进度浮层同一层，见下方 data-abort-tip），这里只放按钮本体 */}
          <div className="flex-shrink-0">
            <button
              onClick={onAbort}
              disabled={abortButtonState === 'none'}
              data-abort-state={abortButtonState}
              className={`w-7 h-7 rounded-lg flex items-center justify-center transition-all ${abortButtonState === 'none' ? '' : 'hover:brightness-110'}`}
              style={{
                // 红 = 前台查询运行中；黄 = SpinLoop 占用消费循环（spin）或只剩后台任务 / 子代理（docs/features/abort-button.md FR-001）
                backgroundColor:
                  abortButtonState === 'query'
                    ? '#ef4444'
                    : abortButtonState === 'background'
                      ? '#f59e0b'
                      : colors.border,
                opacity: abortButtonState === 'none' ? 0.5 : 1,
              }}
              // 红 / 黄两态都可点，有明细才起 1s 显示计时；灰态与无明细不出浮层（specs/019 FR-002）
              {...abortTipHover}
              // 浮层与 native title 不并存：有明细时交给悬停浮层，没有明细时保留「终止」文案
              title={abortTipEnabled ? undefined : t('inputArea.abort')}
            >
              <Icon name="square" size={12} className="text-white" />
            </button>
          </div>
          {/* 发送 split button：主按钮恒为立即发送（US-46）；小三角下拉是
              当次动作（立即发送 / 空闲发送），不记住选择、不改变主按钮语义。
              小三角贴按钮底部（不垂直居中）；下拉菜单与主配置菜单共用同一套主题
              token（src/webview/components/dropdownMenuTheme.ts），随 light / dark
              切换——不挂 .agent-mode-menu 类，其 CSS 禁用项重置对这里的纯文本
              禁用项是误伤（见该文件注释）。 */}
          <div className="flex items-center rounded-lg overflow-hidden flex-shrink-0">
            <button
              onClick={onSend}
              disabled={sendDisabled}
              className={`w-7 h-7 flex items-center justify-center transition-all ${!sendDisabled ? 'hover:brightness-110' : ''}`}
              style={{
                // MCP 连接中 / 配置加载中：保持置灰的禁用样式，仅把图标换成 loading 动画
                backgroundColor: !sendDisabled ? colors.harness : colors.border,
                opacity: !sendDisabled ? 1 : 0.5,
              }}
              title={busy ? t('inputArea.mcpConnecting') : undefined}
            >
              {busy ? (
                <span
                  className="animate-spin"
                  style={{
                    width: 12,
                    height: 12,
                    borderRadius: '50%',
                    border: '2px solid transparent',
                    borderTopColor: '#fff',
                    borderRightColor: '#fff',
                    display: 'inline-block',
                  }}
                />
              ) : (
                <Icon name="send" size={14} className="text-white" />
              )}
            </button>
            <ConfigProvider theme={dropdownMenuTheme(colors, isDark, 12 + fontOffset)}>
              <Dropdown
                menu={{
                  items: [
                    { key: 'send-immediate', label: t('inputArea.sendImmediately'), disabled: sendDisabled, onClick: onSend },
                    { key: 'send-idle', label: t('inputArea.sendOnIdle'), disabled: sendDisabled, onClick: onSendIdle },
                  ],
                }}
                trigger={['click']}
                placement="topRight"
                destroyOnHidden
                dropdownRender={(menu) => (
                  <div style={menuPanelShellStyle(colors)}>
                    {menu}
                  </div>
                )}
              >
                <button
                  disabled={sendDisabled}
                  data-send-mode-caret="true"
                  className="h-7 w-4 flex items-end justify-center transition-all"
                  style={{
                    backgroundColor: !sendDisabled ? colors.harness : colors.border,
                    opacity: !sendDisabled ? 1 : 0.5,
                    borderLeft: '1px solid rgba(255, 255, 255, 0.3)',
                    // 小三角贴底：只留一点不顶到按钮边缘的呼吸距离
                    paddingBottom: 4,
                  }}
                  title={t('inputArea.sendModeMenu')}
                  aria-label={t('inputArea.sendModeMenu')}
                >
                  <Icon name="chevron-down" size={11} className="text-white" />
                </button>
              </Dropdown>
            </ConfigProvider>
          </div>
        </div>
        {/* 任务进度浮层（docs/features/todo-list.md FR-003）：锚在底栏右边缘，宽度随内容自适应，
          上限为输入区宽度。浮层接收指针事件（指针停在浮层上不关闭，长清单在浮层内滚动、
          条目文字可选中复制），只读：点击不产生任何上行消息。每次显示都把「当前任务」
          滚到可视区中央（todoListRef 的 useLayoutEffect）。 */}
        {todoTipVisible && todoProgress && (
          <div
            data-todo-progress-tip="true"
            className="absolute bottom-full right-0 mb-2 rounded-lg border shadow-lg px-3 py-2 z-50 select-text"
            style={{
              backgroundColor: colors.bgSecondary,
              borderColor: colors.border,
              maxWidth: '100%',
            }}
            {...todoTipHover}
          >
            <div ref={todoListRef} className="flex flex-col gap-1" style={{ maxHeight: 240, overflowY: 'auto' }}>
              {todoProgress.items.map((todo, index) => (
                <div
                  key={index}
                  ref={(el) => { todoItemRefs.current[index] = el; }}
                  className="flex items-start gap-2 ui-fs-12"
                  style={{ opacity: todo.status === 'completed' ? 0.6 : 1 }}
                >
                  {/* 状态图标取 TODO_STATUS_COLOR（与消息流 TodoWrite 卡片同一份常量），
                    两个渲染面颜色一致（docs/features/todo-list.md FR-004） */}
                  <span
                    className="flex-shrink-0 mt-0.5"
                    style={{
                      color: todo.status === 'in_progress'
                        ? TODO_STATUS_COLOR.in_progress
                        : todo.status === 'completed'
                          ? TODO_STATUS_COLOR.completed
                          : colors.textSystem,
                    }}
                  >
                    <Icon
                      name={todo.status === 'completed'
                        ? 'check-square'
                        : todo.status === 'in_progress'
                          ? 'circle-dot'
                          : 'square'}
                      size={12}
                    />
                  </span>
                  <span
                    style={{
                      color: todo.status === 'completed' ? colors.textSystem : colors.textPrimary,
                      textDecoration: todo.status === 'completed' ? 'line-through' : 'none',
                      fontWeight: todo.status === 'in_progress' ? 700 : undefined,
                      wordBreak: 'break-word',
                    }}
                  >
                    {todo.content}
                  </span>
                </div>
              ))}
            </div>
          </div>
        )}
        {/* abort 悬停明细浮层（specs/019 FR-004）：锚在输入区根节点右下、宽度随内容
          自适应，上限为输入区宽度（与任务进度浮层同一套布局）；行样式参考任务进度
          列表（图标 + 文本，docs/features/todo-list.md FR-003）。浮层接收指针事件
          （指针停在浮层上不关闭），但它是只读投影：点击不产生任何上行（FR-004）。 */}
        {abortTipVisible && abortTipEnabled && (
          <div
            data-abort-tip
            className="absolute bottom-full right-0 mb-2 rounded-lg border shadow-lg px-3 py-2 select-text z-50"
            style={{ backgroundColor: colors.bgSecondary, borderColor: colors.border, maxWidth: '100%' }}
            {...abortTipHover}
          >
            <div className="flex flex-col gap-1" style={{ maxHeight: 240, overflowY: 'auto' }}>
              {abortHoverDetail.tasks.length > 0 && (
                <>
                  <div className="ui-fs-10 font-semibold" style={{ color: colors.textSecondary }}>
                    {t('inputArea.abortHoverTasks')}
                  </div>
                  {abortHoverDetail.tasks.map((task) => {
                    const elapsed = elapsedText(task.startedAt);
                    return (
                      <div key={task.taskId} className="flex items-start gap-2 ui-fs-11">
                        <span className="flex-shrink-0 mt-0.5" style={{ color: colors.harness }}>
                          <Icon name="terminal" size={12} />
                        </span>
                        <span style={{ color: colors.textSystem, wordBreak: 'break-word' }}>
                          {task.description}
                          {/* 已执行时间（specs/054 FR-005）：开始时刻缺失时整段省略 */}
                          {elapsed !== null && (
                            <span data-elapsed className="ml-2 opacity-70" style={{ whiteSpace: 'nowrap' }}>
                              {elapsed}
                            </span>
                          )}
                          {task.command !== task.description && (
                            <span className="block ui-fs-10 opacity-70 break-all font-mono mt-0.5">{task.command}</span>
                          )}
                        </span>
                      </div>
                    );
                  })}
                </>
              )}
              {abortHoverDetail.subAgents.length > 0 && (
                <>
                  <div className="ui-fs-10 font-semibold" style={{ color: colors.textSecondary }}>
                    {t('inputArea.abortHoverSubAgents')}
                  </div>
                  {abortHoverDetail.subAgents.map((agent) => {
                    const elapsed = elapsedText(agent.startedAt);
                    return (
                      <div key={agent.sessionId} className="flex items-start gap-2 ui-fs-11">
                        <span className="flex-shrink-0 mt-0.5" style={{ color: colors.harness }}>
                          <Icon name="bot" size={12} />
                        </span>
                        <span style={{ color: colors.textSystem, wordBreak: 'break-word' }}>
                          {agent.description ?? t('inputArea.abortHoverSubAgentFallback')}
                          {/* 远程子代理标注运行位置（specs/054 FR-004）：本地条目不显示这个标签 */}
                          {agent.workspaceId !== null && (
                            <span
                              data-remote-workspace
                              className="ml-2 opacity-70 ui-fs-10"
                              style={{ whiteSpace: 'nowrap' }}
                              title={agent.workspaceId}
                            >
                              → {agent.workspaceId}
                            </span>
                          )}
                          {elapsed !== null && (
                            <span data-elapsed className="ml-2 opacity-70" style={{ whiteSpace: 'nowrap' }}>
                              {elapsed}
                            </span>
                          )}
                        </span>
                      </div>
                    );
                  })}
                </>
              )}
            </div>
          </div>
        )}
      </div>
    </div>
  );
});

export default memo(InputArea);
