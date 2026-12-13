/**
 * 设置面板的全部状态与处理器（`LLMConfigPanel.tsx` 只负责渲染）。
 *
 * 入参即面板入参（全部必选，宿主给齐）；返回面就是 JSX 需要读写的全部字段。
 * 纯函数与草稿类型在 `src/webview/llmConfigDrafts.ts`。
 */
import React, { useState, useEffect, useRef } from 'react';
import { postMessage } from '../webviewEnv';
// 面板不持有任何配置默认值：入参由宿主给齐（`docs/hosts/webview-facts.md` 第 6 节）。
// 唯一自持的取值是「新增服务商」的预置地址，它是跨层共享的服务地址常量。
import { DEEPSEEK_BASE_URL as DEFAULT_BASE_URL } from '../../shared/endpoints.js';
import type { ModelLimitFacts } from '../../shared/utils/modelConfig.js';
import type { Colors, ThinkingMode, AgentMode } from '../types';
import { remapThinkingEffortForModel } from '../../shared/llm/thinkingEffort';
import type { McpServerInfo } from '../../shared/webviewTypes';
import { t } from '../i18n';
import type { UiFontSize } from '../fontSize';
import type { UiThinkingAnimation } from '../thinkingAnimationStyle';
import { getInputStyle } from '../components/inputStyle';
import {
  buildModelDrafts,
  createEmptyProviderDraft,
  mergeFetchedModels,
  normalizeModelList,
  providerKeyOf,
  sanitizeApiTypeMap,
  sanitizeModelContextMap,
  sanitizeModelLimitFacts,
  UNCONFIGURED_MODEL_API_TYPE,
  type ConversationSpaceItem,
  type ModelDraft,
  type ProviderDraft,
} from '../llmConfigDrafts';

/**
 * 面板入参：**全部必选**（`docs/hosts/webview-facts.md` 第 6 节）。
 *
 * 面板只在宿主的载荷到达后渲染，因此不存在「部分字段缺失」的中间态；webview 不补默认值。
 */
export interface LLMConfigPanelProps {
  colors: Colors;
  /** 当前生效的服务地址；未配置服务商时由宿主给预置地址 */
  initialBaseURL: string;
  initialWebSearch: boolean;
  initialThinkingEffort: ThinkingMode;
  initialDefaultAgentMode: AgentMode;
  /** 已保存的 API Key（从设置中预填，避免每次打开都重新输入） */
  initialApiKey: string;
  /** 已保存的界面语言（auto | zh | en） */
  initialLanguage: 'auto' | 'zh' | 'en';
  /** 已保存的界面字号档位（medium | large | xlarge） */
  initialFontSize: UiFontSize;
  /** 已保存的 thinking 动画风格（frames | text）；specs/062 FR-001 */
  initialThinkingAnimation: UiThinkingAnimation;
  /** 已保存的 Provider 列表（settings.json 的 llm.providers，apiType 在 modelConfigs 里） */
  initialProviders: Array<{
    key: string;
    baseURL: string;
    apiKey: string;
    models?: string[];
    defaultModel?: string;
    modelConfigs?: Record<string, { context?: number; output?: number; apiType?: string; multimodal?: boolean }>;
  }>;
  /** settings.json 的 llm.activeProvider；未配置时为空串 */
  initialActiveProvider: string;
  /** 全局默认启用的 MCP 列表（settings.json 的 mcp.enabled + mcp.json 的服务器定义） */
  initialMcpServers: McpServerInfo[];
  /** 触发设置面板时当前显示的会话 ID（保存时回传，供扩展端校验/回退模型） */
  currentSessionId?: string | null;
  /** 触发设置面板时当前会话使用的模型（保存时回传，供扩展端校验/回退模型） */
  currentModel?: string;
  /** 触发设置面板时当前会话模型所属 provider（保存时回传，供扩展端校验/回退 provider） */
  currentProvider?: string;
  onClose: () => void;
}

export function useLLMConfigPanel({
  colors,
  initialBaseURL,
  initialWebSearch,
  initialThinkingEffort,
  initialDefaultAgentMode,
  initialApiKey,
  initialLanguage,
  initialFontSize,
  initialThinkingAnimation,
  initialProviders,
  initialActiveProvider,
  initialMcpServers,
  currentSessionId,
  currentModel,
  currentProvider,
  onClose,
}: LLMConfigPanelProps) {
  const [providers, setProviders] = useState<ProviderDraft[]>(() => {
    if (initialProviders.length > 0) {
      return initialProviders.map((p) => ({
        id: p.key || createEmptyProviderDraft().id,
        baseURL: p.baseURL || '',
        apiKey: p.apiKey || '',
        models: buildModelDrafts(p.models, p.modelConfigs),
        defaultModel: p.defaultModel || '',
      }));
    }
    // 尚未配置任何服务商：用宿主给的服务地址开一个空草稿
    return [{
      id: createEmptyProviderDraft().id,
      baseURL: initialBaseURL,
      apiKey: initialApiKey,
      models: [],
      defaultModel: '',
    }];
  });
  /**
   * 「当前使用的服务商」在面板内的统一身份：按 baseURL 现算的 provider key。
   *
   * `initialActiveProvider` 是 `settings.json` 的表键，历史版本按「只取主机名」写入
   * （如 `127.0.0.1`，而 baseURL 是 `http://127.0.0.1:11434/v1`）。面板内一律用推导值
   * 表征身份（保存载荷、tab 标记、判重都是），所以初始值也归一到推导口径：否则旧键
   * 与载荷里的新键对不上，保存会被判成「没有可用的服务商」而拦下。
   * 磁盘上的键不改写——下一次保存 provider 表时按当前规则自然重建。
   */
  const initialActiveKey = (() => {
    const stored = initialProviders.find((p) => p.key === initialActiveProvider);
    return stored ? providerKeyOf(stored.baseURL) : initialActiveProvider;
  })();
  const [activeProviderKey, setActiveProviderKey] = useState<string>(initialActiveKey);
  /** 用户点击「使用此 Provider」后暂存的 key，点击保存时才真正写入 settings.json */
  const [pendingUseProviderKey, setPendingUseProviderKey] = useState<string | null>(() => {
    // 首次配置也是“新增”场景：只有一个服务商且尚未有默认服务商时，默认选中它
    if (initialActiveProvider) return null;
    if (providers.length === 1) {
      return providerKeyOf(providers[0].baseURL) || null;
    }
    return null;
  });
  const [activeTabId, setActiveTabId] = useState<string>(() => {
    if (initialActiveProvider) {
      const match = providers.find((p) => p.id === initialActiveProvider);
      if (match) return match.id;
    }
    return providers[0]?.id ?? '';
  });
  const [webSearch, setWebSearch] = useState<boolean>(initialWebSearch);
  const [thinkingEffort, setThinkingEffort] = useState<ThinkingMode>(initialThinkingEffort);
  const [defaultAgentMode, setDefaultAgentMode] = useState<AgentMode>(initialDefaultAgentMode);
  const [language, setLanguage] = useState<'auto' | 'zh' | 'en'>(initialLanguage);
  /** 界面字号档位（保存时写回全局 settings.json 的 uiFontSize） */
  const [fontSize, setFontSize] = useState<UiFontSize>(initialFontSize);
  /** thinking 动画风格草稿（specs/062 FR-001 / FR-005：只有保存才生效，取消即丢弃） */
  const [thinkingAnimation, setThinkingAnimation] = useState<UiThinkingAnimation>(initialThinkingAnimation);
  /** MCP 默认启用草稿（保存时把勾选项写回全局 settings.json 的 mcp.enabled） */
  const [mcpServers, setMcpServers] = useState<McpServerInfo[]>(initialMcpServers);
  const [apiKeyError, setApiKeyError] = useState<string | null>(null);
  /** API Key 是否明文显示（默认掩码；纯展示开关，不改动保存的值） */
  const [apiKeyVisible, setApiKeyVisible] = useState(false);
  const [baseURLError, setBaseURLError] = useState<string | null>(null);
  const [modelError, setModelError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const [showDiscardConfirm, setShowDiscardConfirm] = useState(false);
  /** 正在自动获取模型的服务商草稿 ID */
  const [fetchingProviderId, setFetchingProviderId] = useState<string | null>(null);
  const [fetchModelsError, setFetchModelsError] = useState<string | null>(null);
  const pendingFetchProviderIdRef = useRef<string | null>(null);
  /**
   * 模型列表已拉取、等待用户在确认对话框里选两个动作（specs/060 FR-005）：
   * 协议探测（只对未设置协议的模型）与 context 尝试（对全部模型）。
   */
  const [pendingDetection, setPendingDetection] = useState<{
    models: string[];
    modelApiTypes: Record<string, string>;
    needDetect: string[];
    /** 本次响应里取到的上下文候选（模型名 -> token 数）；空映射 = 一个都没取到 */
    modelContexts: Record<string, number>;
    /** 本次响应里每个模型的限值事实（specs/061 FR-001），与候选一起进回填 */
    modelLimits: Record<string, ModelLimitFacts>;
    /** 两个勾选项：默认都勾选，置灰时以未勾选呈现 */
    detectApiType: boolean;
    fetchContext: boolean;
  } | null>(null);
  /** 对话空间管理 */
  const [conversationSpaces, setConversationSpaces] = useState<ConversationSpaceItem[] | null>(null);
  const [conversationSpacesLoading, setConversationSpacesLoading] = useState(false);
  const [conversationSpacesError, setConversationSpacesError] = useState<string | null>(null);
  const [confirmClearSpaceDirName, setConfirmClearSpaceDirName] = useState<string | null>(null);
  /** 移除整个空间目录的确认弹窗（告知会删掉工作目录相关配置、不影响目录本身） */
  const [confirmRemoveSpaceDirName, setConfirmRemoveSpaceDirName] = useState<string | null>(null);
  const [clearingSpaceDirName, setClearingSpaceDirName] = useState<string | null>(null);
  /** 进行中的清理动作：行内对应按钮显示「删除中」，另一个按钮只禁用 */
  const [clearingAction, setClearingAction] = useState<'clear' | 'remove' | null>(null);
  /** 项目目录已不存在的空间：统计后弹「是否清除相关历史」 */
  const [missingSpacesPrompt, setMissingSpacesPrompt] = useState<ConversationSpaceItem[] | null>(null);
  /**
   * 模型「设置」弹层的本地快照（specs/013-model-settings-popup / specs/061）。
   * 打开时从草稿显式值 + 载荷解析值预填；「应用」校验通过后写回草稿，
   * 「取消」/点覆盖层直接丢弃。
   * 面板级单份 state：同一时刻只开一个弹层。
   */
  const [modelSettings, setModelSettings] = useState<{
    providerId: string;
    index: number;
    name: string;
    multimodal: boolean;
    contextText: string;
    outputText: string;
    /** 校验失败时的就地提示（specs/061 FR-003）；`null` = 无提示 */
    error: string | null;
  } | null>(null);
  /**
   * 只在用户主动点「统计」时提示缺失目录；清除回执触发的自动刷新不再重复弹。
   * 用 ref：下行消息监听只注册一次（useEffect []），闭包拿不到最新 state。
   */
  const promptMissingOnNextStats = useRef(false);
  /** 统计请求在途标记 + trailing 合并（原理同上，防回执风暴放大成 core 全树扫描风暴） */
  const statsInFlightRef = useRef(false);
  const statsRefreshTrailingRef = useRef(false);

  const activeProvider = providers.find((p) => p.id === activeTabId) || providers[0];

  // 默认模型与默认思考强度的汇合互转（specs/064 FR-002）：默认模型变更后，
  // 当前 effort 不在按模型名派生的选项集内时做顶档互转（max ↔ xhigh）。
  const activeDefaultModel = activeProvider?.defaultModel;
  useEffect(() => {
    const remapped = remapThinkingEffortForModel(activeDefaultModel, thinkingEffort);
    if (remapped !== thinkingEffort) setThinkingEffort(remapped);
  }, [activeDefaultModel, thinkingEffort]);

  // 当前 provider 的地址是否与列表内其它 provider 重复（按 provider key 判断，避免仅路径不同）
  const activeDuplicateKey = activeProvider
    ? (() => {
        const key = providerKeyOf(activeProvider.baseURL);
        if (!key) return '';
        const matches = providers.filter((p) => p.id !== activeProvider.id && providerKeyOf(p.baseURL) === key);
        return matches.length > 0 ? key : '';
      })()
    : '';
  // Base URL 校验：与既有 provider 重复时立即标红；空地址在保存时通过 baseURLError 提示
  const activeBaseURLError = (() => {
    if (activeDuplicateKey) return t('llmConfig.duplicateBaseUrl');
    return null;
  })() ?? baseURLError;

  // 未保存修改检测：与打开面板时的初始值比较
  const initialProvidersSnapshot = initialProviders && initialProviders.length > 0
    ? initialProviders.map((p) => ({
        baseURL: p.baseURL || '',
        apiKey: p.apiKey || '',
        models: buildModelDrafts(p.models, p.modelConfigs),
        defaultModel: p.defaultModel || '',
      }))
    : [{
        baseURL: initialBaseURL || DEFAULT_BASE_URL,
        apiKey: initialApiKey || '',
        models: [] as ModelDraft[],
        defaultModel: '',
      }];
  const providersChanged =
    providers.length !== initialProvidersSnapshot.length ||
    providers.some((p, i) => {
      const init = initialProvidersSnapshot[i];
      if (!init) return true;
      const currentModels = p.models.filter((m) => !!m.name.trim());
      const initModels = init.models.filter((m) => !!m.name.trim());
      return p.baseURL !== init.baseURL
        || p.apiKey !== init.apiKey
        || currentModels.length !== initModels.length
        || currentModels.some((m, idx) => m.name !== initModels[idx].name
          || m.apiType !== initModels[idx].apiType
          || m.multimodal !== initModels[idx].multimodal
          || m.contextText !== initModels[idx].contextText
          || m.outputText !== initModels[idx].outputText)
        || p.defaultModel !== init.defaultModel;
    });
  // 默认服务商的比较用归一后的 `initialActiveKey`：拿磁盘旧键比会把「只是键的口径变了」
  // 判成未保存修改，面板一打开就显示脏。
  const isDirty =
    providersChanged ||
    activeProviderKey !== initialActiveKey ||
    (pendingUseProviderKey !== null && pendingUseProviderKey !== initialActiveKey) ||
    webSearch !== initialWebSearch ||
    thinkingEffort !== initialThinkingEffort ||
    defaultAgentMode !== initialDefaultAgentMode ||
    language !== initialLanguage ||
    fontSize !== initialFontSize ||
    thinkingAnimation !== initialThinkingAnimation;

  const updateProvider = (id: string, patch: Partial<ProviderDraft>) => {
    setProviders((prev) => prev.map((p) => (p.id === id ? { ...p, ...patch } : p)));
  };

  const handleBaseURLChange = (value: string) => {
    if (!activeProvider) return;
    const oldKey = providerKeyOf(activeProvider.baseURL);
    updateProvider(activeProvider.id, { baseURL: value });
    setBaseURLError(null);
    const newKey = providerKeyOf(value);
    if (pendingUseProviderKey && pendingUseProviderKey === oldKey) {
      setPendingUseProviderKey(newKey || null);
    }
    if (activeProviderKey && activeProviderKey === oldKey) {
      setActiveProviderKey(newKey || '');
    }
  };

  const handleApiKeyChange = (value: string) => {
    if (activeProvider) {
      updateProvider(activeProvider.id, { apiKey: value });
    }
    if (!value.trim()) {
      setApiKeyError(t('llmConfig.enterApiKey'));
    } else {
      setApiKeyError(null);
    }
  };

  const handleModelChange = (index: number, value: string) => {
    if (!activeProvider) return;
    const models = activeProvider.models.map((m, i) => (i === index ? { ...m, name: value } : m));
    updateProvider(activeProvider.id, { models });
    setModelError(null);
  };

  /**
   * 修改单个模型的 API 协议。
   * 显式接收 providerId：这样 ApiTypeSelect 的 onChange 引用可以保持稳定
   * （配合 memo 避免下拉框在无关重渲染时闪烁），同时避免误改其它服务商。
   */
  const handleModelApiTypeChange = React.useCallback((providerId: string, index: number, apiType: string) => {
    setProviders((prev) => prev.map((p) => {
      if (p.id !== providerId) return p;
      const models = p.models.map((m, i) => (i === index ? { ...m, apiType } : m));
      return { ...p, models };
    }));
  }, []);

  const handleAddModel = () => {
    if (!activeProvider) return;
    updateProvider(activeProvider.id, {
      models: [...activeProvider.models, { name: '', apiType: UNCONFIGURED_MODEL_API_TYPE, multimodal: true }],
    });
    setModelError(null);
  };

  const handleRemoveModel = (index: number) => {
    if (!activeProvider) return;
    updateProvider(activeProvider.id, {
      models: activeProvider.models.filter((_, i) => i !== index),
    });
    setModelError(null);
  };

  /**
   * 打开模型的「设置」弹层（specs/013-model-settings-popup / specs/061 FR-002）。
   *
   * 预填顺序：草稿显式值（自动获取回填的、或用户本次会话应用过的）> 面板载荷解析值 > 空串。
   * 应用时无条件写回草稿——现在「弹层里显示的值」就是要落盘的值，不再有「未碰」语义。
   */
  const openModelSettings = (providerId: string, index: number) => {
    const provider = providers.find((p) => p.id === providerId);
    const model = provider?.models[index];
    if (!provider || !model) return;
    // 按草稿身份（= 载荷里的表键，新建草稿是随机 id 必然落空）回取解析值：
    // 服务商身份现在含端口，用推导键去比磁盘键会把旧口径的配置读不到
    const resolved = initialProviders.find((p) => p.key === provider.id)?.modelConfigs?.[model.name.trim()];
    const resolvedContext = resolved?.context != null ? String(resolved.context) : '';
    const resolvedOutput = resolved?.output != null ? String(resolved.output) : '';
    setModelSettings({
      providerId,
      index,
      name: model.name,
      multimodal: model.multimodal,
      contextText: model.contextText ?? resolvedContext,
      outputText: model.outputText ?? resolvedOutput,
      error: null,
    });
  };

  /**
   * 应用弹层：三项校验通过后写回草稿并关闭。
   *
   * 两项限值必须是非空正整数（specs/061 FR-003）：不合法时不关闭弹层、就地提示，
   * 草稿不被污染。这是「写入草稿」的唯一入口，因此保存链拿到的值一定已过校验。
   */
  const applyModelSettings = () => {
    if (!modelSettings) return;
    const draft = modelSettings;
    const contextOk = /^\d+$/.test(draft.contextText.trim()) && Number(draft.contextText.trim()) > 0;
    const outputOk = /^\d+$/.test(draft.outputText.trim()) && Number(draft.outputText.trim()) > 0;
    if (!contextOk || !outputOk) {
      const field = !contextOk ? t('llmConfig.contextSize') : t('llmConfig.outputSize');
      setModelSettings({ ...draft, error: t('llmConfig.invalidModelLimitInPopup', { name: draft.name, field }) });
      return;
    }
    setProviders((prev) => prev.map((p) => {
      if (p.id !== draft.providerId) return p;
      const models = p.models.map((m, i) => {
        if (i !== draft.index) return m;
        return {
          ...m,
          multimodal: draft.multimodal,
          contextText: draft.contextText.trim(),
          outputText: draft.outputText.trim(),
        };
      });
      return { ...p, models };
    }));
    setModelSettings(null);
  };

  const handleSetDefaultModel = (model: string) => {
    if (!activeProvider || !model.trim()) return;
    updateProvider(activeProvider.id, { defaultModel: model.trim() });
  };

  /**
   * 收集草稿里「已显式配置协议」的模型，供扩展端跳过重复探测。
   * 未探测过的模型（apiType 为空串）不在此列，会在自动获取时被探测。
   */
  const knownApiTypesOf = (provider: ProviderDraft): Record<string, string> => {
    const map: Record<string, string> = {};
    for (const m of provider.models) {
      const name = m.name.trim();
      if (name && m.apiType) map[name] = m.apiType;
    }
    return map;
  };

  const handleFetchModels = () => {
    if (!activeProvider) return;
    const baseURL = activeProvider.baseURL.trim();
    const apiKey = activeProvider.apiKey.trim();
    if (!baseURL || !apiKey) {
      setFetchModelsError(t('llmConfig.fetchModelsRequireUrlKey'));
      return;
    }
    setFetchingProviderId(activeProvider.id);
    pendingFetchProviderIdRef.current = activeProvider.id;
    setFetchModelsError(null);
    setModelError(null);
    postMessage({
      type: 'fetchProviderModels',
      baseURL,
      apiKey,
      // 已配置协议的模型：扩展端据此跳过重复探测
      knownApiTypes: knownApiTypesOf(activeProvider),
    });
  };

  /**
   * 确认对话框的两个勾选项（specs/060 FR-005）。
   * 置灰的项按未勾选处理：勾选状态与可操作性同源，不出现「勾着但不可用」的中间态。
   */
  const togglePendingDetectApiType = () => {
    setPendingDetection((prev) => (prev && prev.needDetect.length > 0
      ? { ...prev, detectApiType: !prev.detectApiType }
      : prev));
  };
  const togglePendingFetchContext = () => {
    setPendingDetection((prev) => (prev && Object.keys(prev.modelContexts).length > 0
      ? { ...prev, fetchContext: !prev.fetchContext }
      : prev));
  };

  /**
   * 对话框确定：按两个勾选项组合执行（specs/060 FR-005 / specs/061 FR-001）。
   *
   * context 项决定限值事实里的探测派生对是否生效：勾选时探测值覆盖草稿显式值；
   * 未勾选时用解析值覆盖（阶段一已按「勾选」写入探测值，此处必须撤回）。
   * 确认框是模态的，覆盖期间用户不可能编辑，因此不会误伤手填值。
   */
  const handleConfirmPendingActions = () => {
    const providerId = pendingFetchProviderIdRef.current;
    const pending = pendingDetection;
    if (!providerId || !pending) return;
    const provider = providers.find((p) => p.id === providerId);
    if (!provider) return;
    setPendingDetection(null);
    const probeContexts = pending.fetchContext ? pending.modelContexts : {};
    setProviders((prev) => mergeFetchedModels(
      prev, providerId, pending.models, pending.modelApiTypes, pending.modelLimits,
      pending.fetchContext ? 'apply' : 'revert',
    ));
    setFetchModelsError(null);
    setModelError(null);

    if (pending.detectApiType && pending.needDetect.length > 0) {
      // 保持 fetching 状态，按钮继续显示「获取中...」，等阶段二回包
      postMessage({
        type: 'detectProviderModelApiTypes',
        baseURL: provider.baseURL.trim(),
        apiKey: provider.apiKey.trim(),
        models: pending.needDetect,
        knownApiTypes: pending.modelApiTypes,
        modelContexts: probeContexts,
        modelLimits: pending.modelLimits,
      });
      return;
    }
    // 不探测协议：合并模型列表即收尾（协议留空，运行时回退到默认协议）
    setFetchingProviderId(null);
    pendingFetchProviderIdRef.current = null;
  };

  /** 跳过 / 点遮罩：等同「两个都不勾」——只合并模型列表，不探测、不应用探测派生对 */
  const handleSkipDetectApiType = () => {
    const providerId = pendingFetchProviderIdRef.current;
    const pending = pendingDetection;
    setPendingDetection(null);
    setFetchingProviderId(null);
    pendingFetchProviderIdRef.current = null;
    if (!providerId || !pending) return;
    setProviders((prev) => mergeFetchedModels(
      prev, providerId, pending.models, pending.modelApiTypes, pending.modelLimits, 'revert',
    ));
    setFetchModelsError(null);
    setModelError(null);
  };

  /**
   * 草稿限值文本的解析（specs/061 FR-002）：
   * `undefined` = 面板没显式化过它（宿主按已有值 / 注册表补齐）；
   * 正整数 = 显式值；其余（空串 / 非数字 / 0）都算非法。
   */
  const parseLimitText = (text: string | undefined): { touched: false } | { touched: true; value: number | 'invalid' } => {
    if (text === undefined) return { touched: false };
    const trimmed = text.trim();
    if (!/^\d+$/.test(trimmed)) return { touched: true, value: 'invalid' };
    const parsed = Number(trimmed);
    if (!Number.isSafeInteger(parsed) || parsed <= 0) return { touched: true, value: 'invalid' };
    return { touched: true, value: parsed };
  };

  /** 从当前 provider 草稿生成要保存的 provider 列表（过滤未填写的 tab） */
  const buildProvidersPayload = () => {
    const payload: Array<{
      key: string;
      baseURL: string;
      apiKey: string;
      models: string[];
      modelApiTypes: Record<string, string>;
      modelMultimodal: Record<string, boolean>;
      modelLimits: Record<string, { context?: number; output?: number }>;
      defaultModel: string;
    }> = [];
    for (const p of providers) {
      const baseURL = p.baseURL.trim();
      const apiKey = p.apiKey.trim();
      if (!baseURL || !apiKey) continue;
      const key = providerKeyOf(baseURL);
      if (!key) continue;
      const models: string[] = [];
      const modelApiTypes: Record<string, string> = {};
      const modelMultimodal: Record<string, boolean> = {};
      const modelLimits: Record<string, { context?: number; output?: number }> = {};
      for (const m of p.models) {
        const name = m.name.trim();
        if (!name || models.includes(name)) continue;
        models.push(name);
        // 只有显式配置/探测出协议的模型才写入；未探测的留空，下次自动获取继续探测
        if (m.apiType) modelApiTypes[name] = m.apiType;
        // 多模态勾选每个模型都显式上送（默认勾选，取消勾选后保存 false）
        modelMultimodal[name] = m.multimodal;
        // 显式化过的限值逐模型上送（specs/061 FR-002）：自动获取回填的值与用户手填的
        // 值走同一条路径，落盘后即为该模型的 modelConfigs.context / output
        const context = parseLimitText(m.contextText);
        const output = parseLimitText(m.outputText);
        if (context.touched || output.touched) {
          const entry: { context?: number; output?: number } = {};
          if (context.touched && context.value !== 'invalid') entry.context = context.value;
          if (output.touched && output.value !== 'invalid') entry.output = output.value;
          if (entry.context !== undefined || entry.output !== undefined) {
            modelLimits[name] = entry;
          }
        }
      }
      payload.push({ key, baseURL, apiKey, models, modelApiTypes, modelMultimodal, modelLimits, defaultModel: p.defaultModel.trim() });
    }
    return payload;
  };

  /**
   * 找出草稿里限值非法（空 / 非正整数）的模型：保存前拦截用（specs/061 FR-003）。
   *
   * 正常交互下「应用」已经拦过一遍，这里兜的是回包异常等非用户输入路径写进草稿的值。
   */
  const findInvalidLimitModel = (payload: ReturnType<typeof buildProvidersPayload>): { key: string; name: string } | null => {
    for (const p of providers) {
      const key = providerKeyOf(p.baseURL.trim());
      const entry = payload.find((item) => item.key === key);
      if (!entry) continue;
      for (const m of p.models) {
        const name = m.name.trim();
        if (!name || !entry.models.includes(name)) continue;
        const context = parseLimitText(m.contextText);
        const output = parseLimitText(m.outputText);
        if ((context.touched && context.value === 'invalid')
          || (output.touched && output.value === 'invalid')) {
          return { key, name };
        }
      }
    }
    return null;
  };

  /** 发送保存消息（saveProviders 控制是否写 providers/activeProvider） */
  const postSaveMessage = (activeKey: string | null, closeAfterSave: boolean, saveProviders: boolean) => {
    const providerPayload = buildProvidersPayload();
    const resolvedActiveKey = activeKey && providerPayload.some((p) => p.key === activeKey)
      ? activeKey
      : (providerPayload[0]?.key || null);
    const targetProvider = resolvedActiveKey
      ? providerPayload.find((p) => p.key === resolvedActiveKey)
      : undefined;
    // 联网搜索设置只记录用户选择；非 Responses provider 仅在界面和实际请求中禁用，不修改该设置
    const configuredWebSearch = !!webSearch;
    // 预设值只在用户实际修改过时才发送；若与打开面板时的初始值相同，则不重复写入 settings.json
    const presetPayload: Record<string, unknown> = {};
    if (configuredWebSearch !== initialWebSearch) {
      presetPayload.webSearch = configuredWebSearch;
    }
    if (thinkingEffort !== initialThinkingEffort) {
      presetPayload.thinkingEffort = thinkingEffort;
    }
    if (defaultAgentMode !== initialDefaultAgentMode) {
      presetPayload.defaultAgentMode = defaultAgentMode;
    }
    if (language !== initialLanguage) {
      presetPayload.language = language;
    }
    if (fontSize !== initialFontSize) {
      presetPayload.fontSize = fontSize;
    }
    // thinking 动画风格：只在改动时上送（与字号同口径，避免每次保存都回写 settings.json）
    if (thinkingAnimation !== initialThinkingAnimation) {
      presetPayload.thinkingAnimation = thinkingAnimation;
    }
    // MCP 默认启用列表：只在用户实际改动过时才发送，避免每次保存都覆盖
    const enabledNamesKey = (list: McpServerInfo[]): string =>
      list.filter((s) => s.enabled).map((s) => s.name).sort().join('\n');
    if (enabledNamesKey(mcpServers) !== enabledNamesKey(initialMcpServers ?? [])) {
      presetPayload.mcpServers = mcpServers.filter((s) => s.enabled).map((s) => s.name);
    }
    postMessage({
      type: 'saveLLMConfig',
      // 只要需要保存 provider（有 provider 变更或显式选择了服务商），就写入完整 providers；
      // 不应要求用户必须点击「使用此服务商」才保存模型列表等修改。
      ...(saveProviders && providerPayload.length > 0
        ? {
            providers: providerPayload,
            activeProvider: resolvedActiveKey || '',
            ...(targetProvider
              ? {
                  baseURL: targetProvider.baseURL.trim() || DEFAULT_BASE_URL,
                  apiKey: targetProvider.apiKey.trim(),
                }
              : {}),
          }
        : {}),
      ...presetPayload,
      saveProviders,
      closeAfterSave,
      // 回传当前会话与 (provider, model)，供扩展端校验模型是否仍被支持
      ...(currentSessionId ? { sessionId: currentSessionId } : {}),
      ...(currentModel ? { currentModel } : {}),
      ...(currentProvider ? { currentProvider } : {}),
    });
  };

  const handleUseProvider = (provider: ProviderDraft) => {
    const baseURL = provider.baseURL.trim();
    const apiKey = provider.apiKey.trim();
    if (!apiKey) {
      setApiKeyError(t('llmConfig.enterApiKey'));
      return;
    }
    if (!baseURL) {
      setApiKeyError(t('llmConfig.enterBaseUrl'));
      return;
    }
    const key = providerKeyOf(baseURL);
    if (!key) {
      setApiKeyError(t('llmConfig.invalidBaseUrl'));
      return;
    }
    // 设为当前使用前必须至少指定 1 个模型
    const hasModel = provider.models.some((m) => !!m.name.trim());
    if (!hasModel) {
      setModelError(t('llmConfig.atLeastOneModel'));
      return;
    }
    setApiKeyError(null);
    setModelError(null);
    setActiveTabId(provider.id);
    // 只暂存选择，不写 settings.json；等用户点击「保存」后一起写入
    setPendingUseProviderKey(key);
  };

  const handleSave = () => {
    const providerPayload = buildProvidersPayload();
    // 有 provider 变更，或用户显式选择了要使用的服务商时，都需要保存 provider 列表。
    const saveProviders = providersChanged || pendingUseProviderKey !== null;
    // 保存前校验地址：不允许为空，也不允许与其它服务商重复
    const duplicateKey = (() => {
      const seen = new Set<string>();
      for (const p of providers) {
        const key = providerKeyOf(p.baseURL);
        if (!key) continue;
        if (seen.has(key)) return key;
        seen.add(key);
      }
      return '';
    })();
    if (activeProvider && !activeProvider.baseURL.trim()) {
      setBaseURLError(t('llmConfig.enterBaseUrl'));
      setApiKeyError(null);
      setModelError(null);
      return;
    }
    if (duplicateKey) {
      setBaseURLError(t('llmConfig.duplicateBaseUrl'));
      setApiKeyError(null);
      setModelError(null);
      return;
    }
    setBaseURLError(null);
    // 保存前必须至少有一个可用的服务商，并且必须明确选择了要使用的服务商
    const activeKey = pendingUseProviderKey || activeProviderKey || null;
    if (providerPayload.length === 0 || !activeKey || !providerPayload.some((p) => p.key === activeKey)) {
      setApiKeyError(t('llmConfig.noProviderUsed'));
      setModelError(null);
      return;
    }
    if (saveProviders && pendingUseProviderKey && !providerPayload.some((p) => p.key === pendingUseProviderKey)) {
      setApiKeyError(t('llmConfig.enterApiKey'));
      return;
    }
    // 保存前必须为「每个」服务商至少添加 1 个模型，否则无法发起请求
    const providerWithoutModel = providerPayload.find((p) => p.models.length === 0);
    if (providerWithoutModel) {
      // 切到缺少模型的服务商 tab，让红色提示显示在它下面
      const targetDraft = providers.find((p) => providerKeyOf(p.baseURL) === providerWithoutModel.key);
      if (targetDraft) setActiveTabId(targetDraft.id);
      setModelError(t('llmConfig.atLeastOneModel'));
      setApiKeyError(null);
      return;
    }
    // 弹层应用的限值必须是正整数（specs/013 FR-004）：非法时空串/数字都不合法文本，
    // 拦下保存不写盘；切到对应 tab 让提示显示在它下面
    const invalidLimit = findInvalidLimitModel(providerPayload);
    if (invalidLimit) {
      const targetDraft = providers.find((p) => providerKeyOf(p.baseURL) === invalidLimit.key);
      if (targetDraft) setActiveTabId(targetDraft.id);
      setModelError(t('llmConfig.invalidModelLimits', { name: invalidLimit.name }));
      setApiKeyError(null);
      return;
    }
    if (saveProviders && activeKey) {
      setActiveProviderKey(activeKey);
    }
    setSaving(true);
    postSaveMessage(activeKey, true, saveProviders);
  };

  /** 点击关闭/取消：有未保存修改时先询问是否放弃 */
  const handleRequestClose = () => {
    if (isDirty && !saving) {
      setShowDiscardConfirm(true);
      return;
    }
    onClose();
  };

  /** 放弃进行中的「自动获取 / 协议检测」状态（切换服务商、增删服务商时调用） */
  const resetFetchState = () => {
    setFetchingProviderId(null);
    pendingFetchProviderIdRef.current = null;
    setPendingDetection(null);
    setFetchModelsError(null);
  };

  const handleAddProvider = () => {
    // 新增服务商时不预填默认地址，避免与已有服务商重复；地址栏留空让用户填写
    const draft = createEmptyProviderDraft();
    const next = [...providers, draft];
    setProviders(next);
    setActiveTabId(draft.id);
    // 如果新增后该服务商是唯一的服务商，则将其设为默认
    if (next.length === 1) {
      setPendingUseProviderKey(providerKeyOf(draft.baseURL));
    }
    setApiKeyError(null);
    setBaseURLError(null);
    resetFetchState();
    setModelError(null);
  };

  const handleRemoveProvider = (id: string) => {
    const current = providers;
    if (current.length <= 1) {
      // 至少保留一个 tab，清空内容即可
      const empty = createEmptyProviderDraft();
      setProviders([empty]);
      setActiveTabId(empty.id);
      setActiveProviderKey('');
      setPendingUseProviderKey(null);
      setApiKeyError(null);
      setBaseURLError(null);
      resetFetchState();
      setModelError(null);
      return;
    }
    const removedIndex = current.findIndex((p) => p.id === id);
    const removed = current[removedIndex];
    const next = current.filter((p) => p.id !== id);
    setProviders(next);
    if (activeTabId === id) {
      const nextActive = next[Math.max(0, removedIndex - 1)] || next[0];
      setActiveTabId(nextActive?.id ?? '');
    }
    if (removed) {
      const removedKey = providerKeyOf(removed.baseURL);
      // 删除后若仍有其它草稿使用相同 key（重复项），保留原默认/待使用标记；
      // 只有该 key 完全不存在时才清除标记，避免删除重复项误删原 provider 的标记。
      const stillHasKey = removedKey && next.some((p) => providerKeyOf(p.baseURL) === removedKey);
      if (activeProviderKey && activeProviderKey === removedKey && !stillHasKey) {
        setActiveProviderKey('');
      }
      if (pendingUseProviderKey && pendingUseProviderKey === removedKey && !stillHasKey) {
        setPendingUseProviderKey(null);
      }
    }
    setApiKeyError(null);
    setBaseURLError(null);
    resetFetchState();
    setModelError(null);
  };

  // 监听 extension 的保存结果
  useEffect(() => {
    const handler = (event: MessageEvent) => {
      const msg = event.data;
      if (msg.type === 'llmConfigSaved') {
        setSaving(false);
        setPendingUseProviderKey(null);
        if (msg.activeProvider) {
          setActiveProviderKey(msg.activeProvider);
        }
        if ((msg as any).closeAfterSave) {
          onClose();
        }
      } else if (msg.type === 'llmConfigSaveError') {
        setSaving(false);
        // host 只回原始错误：i18n 前缀在这里拼（用户可见文本走 i18n）
        setApiKeyError(msg.error ? `${t('llmConfig.saveFailed')}: ${msg.error}` : t('llmConfig.saveFailed'));
      }
    };
    window.addEventListener('message', handler);
    return () => window.removeEventListener('message', handler);
  }, [onClose]);

  // 监听自动获取模型的阶段一 / 阶段二结果
  useEffect(() => {
    const handler = (event: MessageEvent) => {
      const msg = event.data;

      // 阶段一：模型列表已拉到，但存在未设置协议的模型 → 先请用户确认是否自动检测
      if (msg.type === 'providerModelsFetched') {
        const providerId = pendingFetchProviderIdRef.current;
        if (!providerId) return;
        const models = normalizeModelList(msg.models);
        if (models.length === 0) {
          setFetchingProviderId(null);
          pendingFetchProviderIdRef.current = null;
          setPendingDetection(null);
          setFetchModelsError(t('llmConfig.fetchModelsFailed'));
          return;
        }
        const known = sanitizeApiTypeMap(msg.modelApiTypes);
        const needDetect = normalizeModelList(msg.needDetect).filter((m) => models.includes(m));
        // 上下文候选只认本次列表里的模型（specs/060 FR-006）
        const modelContexts = sanitizeModelContextMap(msg.modelContexts, models);
        // 限值事实只认本次列表里的模型（specs/061 FR-001）
        const modelLimits = sanitizeModelLimitFacts(msg.modelLimits, models);
        // 先刷新模型列表并回填限值显式值（让用户立即看到可编辑的数值），再弹确认对话框。
        // 未探测出协议的模型 apiType 保持为空，UI 暂按默认协议展示。
        // 阶段一先按「勾选」写入探测值：确认框默认勾选 context 项，未勾选时由确认/跳过
        // 分支以 `revert` 撤回。
        setProviders((prev) => mergeFetchedModels(prev, providerId, models, known, modelLimits, 'apply'));
        setFetchModelsError(null);
        setModelError(null);
        // 对话框总会弹出（specs/060 FR-005）：协议项与 context 项各自按可用性置灰
        setPendingDetection({
          models,
          modelApiTypes: known,
          needDetect,
          modelContexts,
          modelLimits,
          detectApiType: needDetect.length > 0,
          fetchContext: Object.keys(modelContexts).length > 0,
        });
        return;
      }

      // 阶段二：探测完成（或用户跳过后由扩展端直接返回）
      if (msg.type !== 'providerModelsResult') return;
      const providerId = pendingFetchProviderIdRef.current;
      if (!providerId) return;
      setFetchingProviderId(null);
      pendingFetchProviderIdRef.current = null;
      setPendingDetection(null);
      const models = normalizeModelList(msg.models);
      if (models.length > 0) {
        // 限值在阶段一已按勾选状态写过；阶段二只补协议，限值按 `keep` 重放——
        // 用户在确认之后可能已经改过输入框，不能被回包冲掉。
        const modelLimits = sanitizeModelLimitFacts(msg.modelLimits, models);
        setProviders((prev) => mergeFetchedModels(
          prev, providerId, models, sanitizeApiTypeMap(msg.modelApiTypes), modelLimits, 'keep',
        ));
        setFetchModelsError(null);
        setModelError(null);
      } else {
        setFetchModelsError(t('llmConfig.fetchModelsFailed'));
      }
    };
    window.addEventListener('message', handler);
    return () => window.removeEventListener('message', handler);
  }, []);

  // 监听对话空间统计/清空结果
  useEffect(() => {
    const handler = (event: MessageEvent) => {
      const msg = event.data;
      if (msg.type === 'conversationSpacesData') {
        const spaces = (Array.isArray(msg.spaces) ? msg.spaces : []) as ConversationSpaceItem[];
        setConversationSpaces(spaces);
        setConversationSpacesLoading(false);
        setConversationSpacesError(null);
        // 用户主动点「统计」时才提示缺失目录：清除回执触发的自动刷新不再重复弹
        if (promptMissingOnNextStats.current) {
          promptMissingOnNextStats.current = false;
          const missing = spaces.filter((space) => space.workspaceMissing);
          if (missing.length > 0) setMissingSpacesPrompt(missing);
        }
        // trailing：在途期间的刷新请求合并成数据到达后的一次补取
        if (statsRefreshTrailingRef.current) {
          statsRefreshTrailingRef.current = false;
          postMessage({ type: 'requestConversationSpaces' });
        } else {
          statsInFlightRef.current = false;
        }
      } else if (msg.type === 'conversationSpacesError') {
        setConversationSpacesLoading(false);
        setClearingSpaceDirName(null);
        setClearingAction(null);
        statsInFlightRef.current = false;
        statsRefreshTrailingRef.current = false;
        setConversationSpacesError(
          msg.error ? `${t('llmConfig.conversationSpaceError')}: ${msg.error}` : t('llmConfig.conversationSpaceError'),
        );
      } else if (msg.type === 'conversationSpaceCleared') {
        setClearingSpaceDirName(null);
        setClearingAction(null);
        setConfirmClearSpaceDirName(null);
        setConfirmRemoveSpaceDirName(null);
        // 清空完成：静默重取统计，列表立即反映删除后的占用（不等用户再点「统计」）。
        // 已有在途请求时只标记 trailing——批量清理的 N 条回执若各发一次统计，
        // 每条在 Standalone 下都是一次 core 全树扫描，会把回执队列堵死（「删除中」卡住）。
        if (statsInFlightRef.current) {
          statsRefreshTrailingRef.current = true;
        } else {
          statsInFlightRef.current = true;
          postMessage({ type: 'requestConversationSpaces' });
        }
      }
    };
    window.addEventListener('message', handler);
    return () => window.removeEventListener('message', handler);
  }, []);

  const isDark = colors.bg === '#1a1a1f';

  const inputStyle = getInputStyle(colors, isDark);

  const formatBytes = (bytes: number): string => {
    if (bytes < 1024) return `${bytes} B`;
    if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
    if (bytes < 1024 * 1024 * 1024) return `${(bytes / 1024 / 1024).toFixed(2)} MB`;
    return `${(bytes / 1024 / 1024 / 1024).toFixed(2)} GB`;
  };

  const handleRefreshConversationSpaces = () => {
    setConversationSpacesLoading(true);
    setConversationSpacesError(null);
    promptMissingOnNextStats.current = true;
    statsInFlightRef.current = true;
    postMessage({ type: 'requestConversationSpaces' });
  };

  const handleConfirmClearConversationSpace = () => {
    if (!confirmClearSpaceDirName) return;
    setClearingSpaceDirName(confirmClearSpaceDirName);
    setClearingAction('clear');
    setConfirmClearSpaceDirName(null);
    postMessage({ type: 'clearConversationSpace', dirName: confirmClearSpaceDirName, mode: 'clear' });
  };

  /** 移除整个空间目录（连工作目录相关配置一起；不影响工作目录本身） */
  const handleConfirmRemoveConversationSpace = () => {
    if (!confirmRemoveSpaceDirName) return;
    setClearingSpaceDirName(confirmRemoveSpaceDirName);
    setClearingAction('remove');
    setConfirmRemoveSpaceDirName(null);
    postMessage({ type: 'clearConversationSpace', dirName: confirmRemoveSpaceDirName, mode: 'remove' });
  };

  /**
   * 确认清理已删除目录的空间：这里本身就是确认弹窗，直接逐个整目录移除，
   * 不再二次弹窗；回执各自刷新统计。
   */
  const handleConfirmClearMissingSpaces = () => {
    const prompt = missingSpacesPrompt;
    setMissingSpacesPrompt(null);
    if (!prompt || prompt.length === 0) return;
    for (const space of prompt) {
      postMessage({ type: 'clearConversationSpace', dirName: space.dirName, mode: 'remove' });
    }
  };

  return {
    activeBaseURLError,
    activeDefaultModel,
    activeProvider,
    activeProviderKey,
    activeTabId,
    apiKeyError,
    apiKeyVisible,
    applyModelSettings,
    clearingAction,
    clearingSpaceDirName,
    confirmClearSpaceDirName,
    confirmRemoveSpaceDirName,
    conversationSpaces,
    conversationSpacesError,
    conversationSpacesLoading,
    defaultAgentMode,
    fetchModelsError,
    fetchingProviderId,
    fontSize,
    formatBytes,
    handleAddModel,
    handleAddProvider,
    handleApiKeyChange,
    handleBaseURLChange,
    handleConfirmClearConversationSpace,
    handleConfirmClearMissingSpaces,
    handleConfirmPendingActions,
    handleConfirmRemoveConversationSpace,
    handleFetchModels,
    handleModelApiTypeChange,
    handleModelChange,
    handleRefreshConversationSpaces,
    handleRemoveModel,
    handleRemoveProvider,
    handleRequestClose,
    handleSave,
    handleSetDefaultModel,
    handleSkipDetectApiType,
    handleUseProvider,
    inputStyle,
    isDark,
    language,
    mcpServers,
    missingSpacesPrompt,
    modelError,
    modelSettings,
    openModelSettings,
    pendingDetection,
    pendingUseProviderKey,
    providers,
    resetFetchState,
    saving,
    setActiveTabId,
    setApiKeyError,
    setApiKeyVisible,
    setBaseURLError,
    setConfirmClearSpaceDirName,
    setConfirmRemoveSpaceDirName,
    setDefaultAgentMode,
    setFontSize,
    setLanguage,
    setMcpServers,
    setMissingSpacesPrompt,
    setModelError,
    setModelSettings,
    setShowDiscardConfirm,
    setThinkingAnimation,
    setThinkingEffort,
    setWebSearch,
    showDiscardConfirm,
    thinkingAnimation,
    thinkingEffort,
    togglePendingDetectApiType,
    togglePendingFetchContext,
    webSearch,
  };
}
