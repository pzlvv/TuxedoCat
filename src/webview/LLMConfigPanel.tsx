import React, { useState, useEffect, useRef } from 'react';
import { postMessage } from './webviewEnv';
import { providerKeyFromBaseURL } from '../shared/utils/providerKey.js';
// 面板不持有任何配置默认值：入参由宿主给齐（`docs/hosts/webview-facts.md` 第 6 节）。
// 唯一自持的取值是「新增服务商」的预置地址，它是跨层共享的服务地址常量。
import { DEEPSEEK_BASE_URL as DEFAULT_BASE_URL } from '../shared/endpoints.js';
import { DEFAULT_API_TYPE as DEFAULT_MODEL_API_TYPE } from '../shared/utils/modelConfig.js';
import type { ModelLimitFacts } from '../shared/utils/modelConfig.js';
import type { Colors, ThinkingMode, AgentMode } from './types';
import { thinkingEffortOptionsForModel, remapThinkingEffortForModel } from '../shared/llm/thinkingEffort';
import { THINKING_EFFORT_LABEL_KEYS } from './thinkingEffortLabels';
import type { McpServerInfo } from '../shared/webviewTypes';
import { t } from './i18n';
import { uiFontSizePx, type UiFontSize } from './fontSize';
import type { UiThinkingAnimation } from './thinkingAnimationStyle';
import { ThinkingAnimation } from './ThinkingAnimation';
import { ThinkingFrames } from './ThinkingFrames';
import { Icon } from './Icon';

/** 一个模型的草稿（模型名 + 该模型使用的 API 协议 + 多模态开关 + 限值显式值） */
interface ModelDraft {
  name: string;
  /** Responses | OpenAI | Anthropic */
  apiType: string;
  /** 「多模态」开关：非多模态模型的 LLM 请求会过滤全部图片（specs/012-multimodal-model-filter）；编辑入口在「设置」弹层 */
  multimodal: boolean;
  /**
   * 该模型的显式 context / output（specs/061 FR-002）。
   *
   * `undefined` = 面板还没显式化过它（保存时宿主按「已有值 > 注册表」补齐）；
   * 一旦有值就是「将要落盘的值」——自动获取回填的探测值 / 解析值与用户手填的值等价，
   * 保存链只有这一条路径。
   */
  contextText?: string;
  /** 同 `contextText`，output 侧 */
  outputText?: string;
}

/** 一个 Provider 草稿（对应设置页里的一个 tab） */
interface ProviderDraft {
  /** React key / 草稿 ID */
  id: string;
  baseURL: string;
  apiKey: string;
  /** 该服务商的模型列表（自动获取或手动维护） */
  models: ModelDraft[];
  /** 该服务商的默认模型 */
  defaultModel: string;
}

/** 对话空间统计条目（来自 extension 的 conversationSpacesData） */
interface ConversationSpaceItem {
  dirName: string;
  projectPath: string;
  sizeBytes: number;
  fileCount: number;
  conversationCount: number;
  /** 项目目录已不存在（统计时 core 侧核实） */
  workspaceMissing: boolean;
}

/**
 * 面板入参：**全部必选**（`docs/hosts/webview-facts.md` 第 6 节）。
 *
 * 面板只在宿主的载荷到达后渲染，因此不存在「部分字段缺失」的中间态；webview 不补默认值。
 */
interface LLMConfigPanelProps {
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

/** 模型协议可选项（顺序即优先级展示顺序） */
const MODEL_API_TYPE_OPTIONS: Array<{ value: string; labelKey: string }> = [
  { value: 'Responses', labelKey: 'llmConfig.apiTypeResponses' },
  { value: 'OpenAI', labelKey: 'llmConfig.apiTypeOpenAI' },
  { value: 'Anthropic', labelKey: 'llmConfig.apiTypeAnthropic' },
];
/**
 * 协议下拉框的自绘箭头。
 * 配合 appearance:none 使用：关闭原生下拉控件外观，改由 CSS 绘制，
 * 避免 Chromium 在重渲染 / 滚动时重绘原生控件造成的明显闪烁。
 */
const SELECT_CHEVRON =
  "url(\"data:image/svg+xml;utf8,<svg xmlns='http://www.w3.org/2000/svg' width='10' height='10' viewBox='0 0 10 10'><path d='M1 3l4 4 4-4' fill='none' stroke='%23a1a1aa' stroke-width='1.4' stroke-linecap='round' stroke-linejoin='round'/></svg>\")";

/**
 * 模型 API 协议下拉框。
 *
 * 单独抽成 memo 组件：模型行在 providers 每次变更时都会重渲染（例如在模型名 /
 * API Key 输入框里打字），若 select 每次都跟着重渲染，Chromium 的原生下拉控件
 * 会出现明显闪烁（重绘原生控件，关闭态还会短暂回退到首个选项）。
 * 这里让 select 只在 value / providerId / index / 主题变化时才更新，
 * 并用 appearance:none + 自绘箭头彻底避免原生控件的重绘闪烁。
 */
const ApiTypeSelect = React.memo(function ApiTypeSelect({
  value,
  providerId,
  index,
  onChange,
  colors,
  isDark,
}: {
  value: string;
  providerId: string;
  index: number;
  onChange: (providerId: string, index: number, value: string) => void;
  colors: Colors;
  isDark: boolean;
}) {
  return (
    <select
      value={value || UNCONFIGURED_MODEL_API_TYPE}
      onChange={(e) => onChange(providerId, index, e.target.value)}
      title={t('llmConfig.modelApiTypeTitle')}
      style={{
        flexShrink: 0,
        width: 116,
        padding: '8px 22px 8px 8px',
        borderRadius: '6px',
        border: `1px solid ${colors.border}`,
        backgroundColor: isDark ? '#2a2a30' : '#ffffff',
        color: colors.textPrimary,
        fontSize: uiFontSizePx(12),
        outline: 'none',
        cursor: 'pointer',
        appearance: 'none',
        WebkitAppearance: 'none',
        backgroundImage: SELECT_CHEVRON,
        backgroundRepeat: 'no-repeat',
        backgroundPosition: 'right 6px center',
        backgroundSize: '10px 10px',
      }}
    >
      {MODEL_API_TYPE_OPTIONS.map((opt) => (
        <option
          key={opt.value}
          value={opt.value}
          style={{
            backgroundColor: isDark ? '#2a2a30' : '#ffffff',
            color: colors.textPrimary,
          }}
        >
          {t(opt.labelKey)}
        </option>
      ))}
    </select>
  );
});
/** 生成一个全新的空 Provider 草稿 */
const createEmptyProviderDraft = (baseURL: string = ''): ProviderDraft => ({
  id: `provider_${Date.now()}_${Math.random().toString(36).substring(2, 8)}`,
  baseURL,
  apiKey: '',
  models: [],
  defaultModel: '',
});

/**
 * 规范化协议值；非法值返回空串。
 *
 * 空串表示「尚未探测/未显式配置」——UI 上按默认协议展示，
 * 保存时不写入 modelConfigs，下次自动获取时会重新探测。
 */
const normalizeModelApiType = (value: unknown): string =>
  value === 'Responses' || value === 'Anthropic' || value === 'OpenAI' ? value : '';

/**
 * 协议下拉框在「该模型尚未配置协议」时的展示值：v1 chat completions（兼容性最广）。
 *
 * 这不是配置字段的默认值——协议本身由宿主解析（`initialProviders[].modelConfigs`），
 * 这里只是「用户正在新增 / 尚未探测」时的预置选项，与 `DEFAULT_BASE_URL` 同类：
 * 用户不改它就按空值保存，由扩展端下次自动探测后写入真实协议。
 */
const UNCONFIGURED_MODEL_API_TYPE = DEFAULT_MODEL_API_TYPE;

/** 规范化扩展端回传的模型列表（去空、去重、trim） */
const normalizeModelList = (raw: unknown): string[] => {
  if (!Array.isArray(raw)) return [];
  return Array.from(new Set(
    (raw as unknown[])
      .filter((m): m is string => typeof m === 'string' && !!m.trim())
      .map((m) => m.trim()),
  ));
};

/** 只保留合法的协议值（非法值返回空串 = 未探测） */
const sanitizeApiTypeMap = (raw: unknown): Record<string, string> => {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return {};
  const out: Record<string, string> = {};
  for (const [model, apiType] of Object.entries(raw as Record<string, unknown>)) {
    const normalized = normalizeModelApiType(apiType);
    if (normalized) out[model] = normalized;
  }
  return out;
};

/**
 * 规范化扩展端回传的上下文候选（specs/060 FR-006）：
 * 只保留正整数、且模型名在本次模型列表里——回包带出的无关名字一律丢弃。
 */
const sanitizeModelContextMap = (raw: unknown, models: string[]): Record<string, number> => {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return {};
  const out: Record<string, number> = {};
  for (const [model, context] of Object.entries(raw as Record<string, unknown>)) {
    if (!models.includes(model)) continue;
    if (typeof context === 'number' && Number.isSafeInteger(context) && context > 0) {
      out[model] = context;
    }
  }
  return out;
};

/**
 * 规范化扩展端回传的限值事实（specs/061 FR-001）：
 * 只保留形态合法的项、且模型名在本次模型列表里——回包带出的无关名字一律丢弃。
 */
const sanitizeModelLimitFacts = (raw: unknown, models: string[]): Record<string, ModelLimitFacts> => {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return {};
  const out: Record<string, ModelLimitFacts> = {};
  const positiveInt = (value: unknown): value is number =>
    typeof value === 'number' && Number.isSafeInteger(value) && value > 0;
  for (const [model, facts] of Object.entries(raw as Record<string, unknown>)) {
    if (!models.includes(model)) continue;
    if (!facts || typeof facts !== 'object' || Array.isArray(facts)) continue;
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
};

/**
 * 限值回填策略（specs/061 FR-001）。
 *
 * 三个阶段对同一份限值事实的处理不同，用一个显式策略而不是隐式规则区分：
 * - `apply`：探测派生对覆盖草稿已有值（阶段一与确认框里勾选 context 时）；
 * - `revert`：用解析值覆盖草稿（确认框里取消勾选 context 时——阶段一已写入的探测值
 *   必须撤掉，此时确认框是模态的、用户不可能编辑，覆盖是安全的）；
 * - `keep`：只填空位，不动已有值（阶段二重放，用户可能在确认后已经改过）。
 */
type LimitFillPolicy = 'apply' | 'revert' | 'keep';

/**
 * 把自动获取到的模型合并进指定 provider 草稿：
 * - 已有模型的协议保持不变（不覆盖用户手动选择的结果）
 * - 新增模型使用探测结果；没有结果时留空（= 未探测，UI 显示默认协议）
 * - 限值按回包的限值事实写进**显式值**（specs/061 FR-001），写入规则由 `policy` 决定
 * - 默认模型若仍在列表中则保留，否则取第一个
 */
const mergeFetchedModels = (
  prev: ProviderDraft[],
  providerId: string,
  models: string[],
  detected: Record<string, string>,
  modelLimits: Record<string, ModelLimitFacts>,
  policy: LimitFillPolicy,
): ProviderDraft[] => prev.map((p) => {
  if (p.id !== providerId) return p;
  const byName = new Map<string, ModelDraft>();
  for (const m of p.models) {
    const name = m.name.trim();
    if (!name) continue;
    byName.set(name, {
      name,
      apiType: m.apiType,
      multimodal: m.multimodal,
      contextText: m.contextText,
      outputText: m.outputText,
    });
  }
  /** 把限值事实写进草稿的显式值 */
  const applyLimits = (draft: ModelDraft, facts: ModelLimitFacts | undefined): void => {
    if (!facts) return;
    if (policy === 'apply' && facts.probed) {
      draft.contextText = String(facts.probed.context);
      draft.outputText = String(facts.probed.output);
      return;
    }
    if (policy === 'keep' && draft.contextText !== undefined && draft.outputText !== undefined) return;
    draft.contextText = String(facts.context);
    draft.outputText = String(facts.output);
  };
  for (const name of models) {
    const detectedType = detected[name] || '';
    const facts = modelLimits[name];
    const existing = byName.get(name);
    if (!existing) {
      // 自动获取的新模型默认勾选「多模态」
      const draft: ModelDraft = { name, apiType: detectedType, multimodal: true };
      applyLimits(draft, facts);
      byName.set(name, draft);
    } else {
      // 既有模型：只补协议（空才补）与限值显式值
      const next: ModelDraft = { ...existing };
      if (!existing.apiType && detectedType) next.apiType = detectedType;
      applyLimits(next, facts);
      byName.set(name, next);
    }
  }
  const merged = Array.from(byName.values());
  const previousDefault = p.defaultModel.trim();
  const nextDefault = previousDefault && byName.has(previousDefault)
    ? previousDefault
    : (merged[0]?.name || '');
  return { ...p, models: merged, defaultModel: nextDefault };
});

/** 由 settings.json 的 models + modelConfigs 还原出模型草稿列表 */
const buildModelDrafts = (
  models: unknown,
  modelConfigs?: Record<string, { context?: number; output?: number; apiType?: string; multimodal?: boolean }> | null,
): ModelDraft[] => {
  if (!Array.isArray(models)) return [];
  const seen = new Set<string>();
  const drafts: ModelDraft[] = [];
  for (const raw of models as unknown[]) {
    if (typeof raw !== 'string') continue;
    const name = raw.trim();
    if (!name || seen.has(name)) continue;
    seen.add(name);
    drafts.push({
      name,
      apiType: normalizeModelApiType(modelConfigs?.[name]?.apiType),
      // 快照里的 multimodal 是已解析值（载荷来自 settingsRead），缺省按开启
      multimodal: modelConfigs?.[name]?.multimodal !== false,
      // 弹层限值文本保持 undefined = 未碰过（specs/013）：只在用户于弹层里应用过
      // 不同的值时才写入；解析值作为弹层预填由 openModelSettings 从载荷现取，
      // 不在这里初始化——否则保存载荷会把全部模型当成 touched 逐个钉值。
    });
  }
  return drafts;
};

/**
 * 根据 baseURL 计算 provider key（如 https://opencode.ai/zen/go -> opencode.ai、
 * http://127.0.0.1:11434/v1 -> 127.0.0.1:11434）。
 *
 * 端口是身份的一部分：同一主机不同端口是两个服务商
 * （`docs/architecture/core-ui-separation.md` 第 4.3 节）。
 */
const providerKeyOf = (baseURL: string): string => {
  const trimmed = baseURL.trim();
  return trimmed ? providerKeyFromBaseURL(trimmed) : '';
};

/** 设置分组容器：将相关项放在同一卡片内 */
const SectionGroup = ({
  title,
  children,
  colors,
}: {
  title: string;
  children: React.ReactNode;
  colors: Colors;
}) => {
  return (
    <div
      className="mb-4 rounded-lg border p-4"
      style={{ borderColor: colors.border, backgroundColor: 'transparent' }}
    >
      <div
        className="ui-fs-11 font-semibold uppercase tracking-wider mb-3"
        style={{ color: colors.textSystem }}
      >
        {title}
      </div>
      {children}
    </div>
  );
};

/** 输入框统一样式（跟随暗色/亮色主题） */
const getInputStyle = (colors: Colors, isDark: boolean): React.CSSProperties => ({
  width: '100%',
  padding: '8px 12px',
  borderRadius: '6px',
  border: `1px solid ${colors.border}`,
  backgroundColor: isDark ? '#2a2a30' : '#ffffff',
  color: colors.textPrimary,
  fontSize: uiFontSizePx(13),
  outline: 'none',
  boxSizing: 'border-box',
});

/** 通用分段选择控件 */
const SegmentControl = <T extends string>({
  segments,
  value,
  onChange,
  colors,
}: {
  segments: { key: T; label: string }[];
  value: T;
  onChange: (value: T) => void;
  colors: Colors;
}) => {
  return (
    <div
      style={{
        display: 'flex',
        borderRadius: '6px',
        border: `1px solid ${colors.border}`,
        overflow: 'hidden',
        width: '100%',
      }}
    >
      {segments.map((seg, idx) => {
        const selected = value === seg.key;
        return (
          <button
            key={seg.key}
            type="button"
            onClick={() => onChange(seg.key)}
            style={{
              flex: 1,
              fontSize: uiFontSizePx(12),
              padding: '6px 8px',
              border: 'none',
              borderLeft: idx > 0 ? `1px solid ${colors.border}` : 'none',
              backgroundColor: selected ? colors.harness : 'transparent',
              color: selected ? '#fff' : colors.textSystem,
              cursor: 'pointer',
              transition: 'all 0.15s',
              fontWeight: selected ? 600 : 400,
              whiteSpace: 'nowrap',
            }}
          >
            {seg.label}
          </button>
        );
      })}
    </div>
  );
};

const LLMConfigPanel: React.FC<LLMConfigPanelProps> = ({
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
}) => {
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

  return (
    <div
      style={{
        position: 'absolute',
        inset: 0,
        zIndex: 100,
        display: 'flex',
        flexDirection: 'column',
        // 内容列居中：窗口比主输入框宽时，设置页两侧留白，不再被拉宽
        alignItems: 'center',
        backgroundColor: colors.bg,
      }}
    >
      {/* 限宽内容列：与主输入框同宽（680px），再宽时居中 */}
      <div
        style={{
          width: '100%',
          maxWidth: '680px',
          flex: '1 1 auto',
          minHeight: 0,
          display: 'flex',
          flexDirection: 'column',
        }}
      >
      {/* Header */}
      <div
        className="px-4 py-3 border-b flex items-center justify-between"
        style={{ borderColor: colors.border, backgroundColor: 'transparent' }}
      >
        <h1 className="ui-fs-13 font-semibold" style={{ color: colors.textPrimary }}>
          {t('llmConfig.title')}
        </h1>
        <button
          onClick={handleRequestClose}
          className="w-6 h-6 rounded flex items-center justify-center transition-colors hover:bg-white/10"
          style={{ color: colors.textSystem }}
          title={t('llmConfig.close')}
        >
          <svg width="14" height="14" viewBox="0 0 16 16" fill="none">
            <path d="M4 4L12 12M12 4L4 12" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" />
          </svg>
        </button>
      </div>

      {/* Content */}
      <div className="flex-1 px-4 py-4 overflow-y-auto" style={{ backgroundColor: 'transparent' }}>
        {/* ── 分组一：API 连接配置 ── */}
        <SectionGroup title={t('llmConfig.sectionConnection')} colors={colors}>
          {/* Provider tabs */}
          <div
            className="mb-3"
            style={{
              borderBottom: `1px solid ${colors.border}`,
              overflowX: 'auto',
              overflowY: 'hidden',
            }}
          >
            <div
              className="flex"
              style={{
                width: 'fit-content',
                border: `1px solid ${colors.border}`,
                borderBottom: 'none',
                borderRadius: '4px 4px 0 0',
              }}
            >
            {providers.map((p, idx) => {
              const key = providerKeyOf(p.baseURL);
              // 同一地址的后续草稿视为重复项：重复项不复用原 provider 的标题和默认标记
              const isDuplicateTab = !!key
                && providers.findIndex((candidate) => providerKeyOf(candidate.baseURL) === key) !== idx;
              const label = key && !isDuplicateTab ? key : t('llmConfig.newProvider');
              const isActiveTab = p.id === activeTabId;
              const isPendingUse = !!key && key === pendingUseProviderKey;
              const hasPendingUse = !!pendingUseProviderKey;
              // 同一 key 只在第一个草稿上显示默认/待使用标记，避免重复项继承标记
              const isDotTarget = !!key && !isDuplicateTab
                && (hasPendingUse ? isPendingUse : key === activeProviderKey);
              return (
                <div
                  key={p.id}
                  className="group flex items-center shrink-0"
                  style={{
                    borderLeft: idx > 0 ? `1px solid ${colors.border}` : 'none',
                    backgroundColor: isActiveTab ? (isDark ? 'rgba(99, 102, 241, 0.15)' : 'rgba(99, 102, 241, 0.08)') : 'transparent',
                  }}
                >
                  <button
                    type="button"
                    onClick={() => { setActiveTabId(p.id); setApiKeyError(null); setBaseURLError(null); resetFetchState(); setModelError(null); }}
                    onDoubleClick={() => handleUseProvider(p)}
                    title={t('llmConfig.useThisProviderHint')}
                    style={{
                      padding: '8px 4px 8px 14px',
                      fontSize: uiFontSizePx(12),
                      border: 'none',
                      background: 'transparent',
                      color: isActiveTab ? colors.textPrimary : colors.textSystem,
                      fontWeight: 400,
                      cursor: 'pointer',
                      outline: 'none',
                      whiteSpace: 'nowrap',
                      display: 'inline-flex',
                      alignItems: 'center',
                      gap: 4,
                      userSelect: 'none',
                      WebkitUserSelect: 'none',
                    }}
                  >
                    {isDotTarget && (
                      <span
                        title={isPendingUse
                          ? t('llmConfig.useThisProviderSelected')
                          : t('llmConfig.providerInUse')}
                        style={{ color: colors.success, fontSize: uiFontSizePx(14), lineHeight: 1 }}
                      >
                        ●
                      </span>
                    )}
                    <span>{label}</span>
                  </button>
                  <button
                    type="button"
                    onClick={() => handleRemoveProvider(p.id)}
                    title={t('llmConfig.removeProvider')}
                    className={isActiveTab
                      ? 'opacity-50 hover:opacity-100 transition-opacity'
                      : 'opacity-0 group-hover:opacity-100 transition-opacity'}
                    style={{
                      padding: '8px 14px 8px 2px',
                      fontSize: uiFontSizePx(12),
                      border: 'none',
                      background: 'transparent',
                      color: colors.textSystem,
                      cursor: 'pointer',
                      outline: 'none',
                      lineHeight: 1,
                    }}
                  >
                    ×
                  </button>
                </div>
              );
            })}
            <button
              type="button"
              onClick={handleAddProvider}
              title={t('llmConfig.addProvider')}
              className="bg-transparent hover:bg-white/10 transition-colors shrink-0"
              style={{
                padding: '8px 12px',
                fontSize: uiFontSizePx(12),
                border: 'none',
                borderLeft: providers.length > 0 ? `1px solid ${colors.border}` : 'none',
                color: colors.harness,
                cursor: 'pointer',
                outline: 'none',
                whiteSpace: 'nowrap',
              }}
            >
              + {t('llmConfig.addProvider')}
            </button>
            </div>
          </div>

          {/* 服务商名称操作说明 */}
          <div className="ui-fs-11 mt-1 mb-3" style={{ color: colors.textSystem }}>
            <strong style={{ color: colors.textPrimary, fontWeight: 700 }}>{t('llmConfig.useThisProviderHintBold')}</strong>
            {t('llmConfig.useThisProviderHintRest')}
          </div>

          {activeProvider ? (
            <>
              {/* Base URL */}
              <div className="mb-4">
                <label
                  className="block ui-fs-12 font-medium mb-1.5"
                  style={{ color: colors.textSystem }}
                >
                  {t('llmConfig.baseUrlLabel')}
                </label>
                <input
                  type="text"
                  value={activeProvider.baseURL}
                  onChange={(e) => handleBaseURLChange(e.target.value)}
                  placeholder={t('llmConfig.baseUrlPlaceholder')}
                  style={{
                    ...inputStyle,
                    borderColor: activeBaseURLError ? '#ef4444' : colors.border,
                  }}
                  onFocus={(e) => { if (!activeBaseURLError) e.target.style.borderColor = colors.harness; }}
                  onBlur={(e) => { if (!activeBaseURLError) e.target.style.borderColor = colors.border; }}
                />
                {activeBaseURLError && (
                  <div className="ui-fs-11 mt-1" style={{ color: '#ef4444' }}>
                    {activeBaseURLError}
                  </div>
                )}
                <div className="ui-fs-11 mt-1" style={{ color: colors.textSystem }}>
                  {t('llmConfig.baseUrlHint')}
                </div>
              </div>

              {/* API Key */}
              <div className="mb-4">
                <label
                  className="block ui-fs-12 font-medium mb-1.5"
                  style={{ color: colors.textSystem }}
                >
                  API Key
                </label>
                <div className="relative">
                  <input
                    // 明文/掩码只是展示开关，value 与保存内容不受影响
                    type={apiKeyVisible ? 'text' : 'password'}
                    value={activeProvider.apiKey}
                    onChange={(e) => handleApiKeyChange(e.target.value)}
                    placeholder="sk-"
                    style={{
                      ...inputStyle,
                      // 给右侧的显示/隐藏按钮留位，避免文字被盖住
                      paddingRight: '34px',
                      borderColor: apiKeyError ? '#ef4444' : colors.border,
                    }}
                    onFocus={(e) => { if (!apiKeyError) e.target.style.borderColor = colors.harness; }}
                    onBlur={(e) => { if (!apiKeyError) e.target.style.borderColor = colors.border; }}
                  />
                  <button
                    type="button"
                    onClick={() => setApiKeyVisible((v) => !v)}
                    title={apiKeyVisible ? t('llmConfig.hideApiKey') : t('llmConfig.showApiKey')}
                    aria-label={apiKeyVisible ? t('llmConfig.hideApiKey') : t('llmConfig.showApiKey')}
                    style={{
                      position: 'absolute',
                      top: 0,
                      right: 0,
                      height: '100%',
                      width: '32px',
                      display: 'flex',
                      alignItems: 'center',
                      justifyContent: 'center',
                      background: 'transparent',
                      border: 'none',
                      padding: 0,
                      cursor: 'pointer',
                      color: colors.textSystem,
                    }}
                  >
                    {apiKeyVisible ? <Icon name="eye-off" size={14} /> : <Icon name="eye" size={14} />}
                  </button>
                </div>
                {apiKeyError && (
                  <div className="ui-fs-11 mt-1" style={{ color: '#ef4444' }}>
                    {apiKeyError}
                  </div>
                )}
                <div className="ui-fs-11 mt-1" style={{ color: colors.textSystem }}>
                  {t('llmConfig.obtainKey')}
                </div>
              </div>

              {/* 模型列表 */}
              <div className="mb-4">
                <div className="flex items-center justify-between mb-1.5">
                  <label
                    className="block ui-fs-12 font-medium"
                    style={{ color: colors.textSystem }}
                  >
                    {t('llmConfig.modelsLabel')}
                  </label>
                  <button
                    type="button"
                    onClick={handleFetchModels}
                    disabled={fetchingProviderId !== null || !activeProvider?.baseURL.trim() || !activeProvider?.apiKey.trim()}
                    style={{
                      padding: '5px 10px',
                      borderRadius: '6px',
                      border: `1px solid ${colors.harness}`,
                      backgroundColor: 'transparent',
                      color: colors.harness,
                      fontSize: uiFontSizePx(11),
                      cursor: (fetchingProviderId !== null || !activeProvider?.baseURL.trim() || !activeProvider?.apiKey.trim()) ? 'not-allowed' : 'pointer',
                      opacity: (fetchingProviderId !== null || !activeProvider?.baseURL.trim() || !activeProvider?.apiKey.trim()) ? 0.6 : 1,
                      whiteSpace: 'nowrap',
                    }}
                  >
                    {fetchingProviderId === activeProvider?.id
                      ? t('llmConfig.fetchModelsLoading')
                      : t('llmConfig.fetchModels')}
                  </button>
                </div>
                <div style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
                  <div
                    style={{
                      display: 'flex',
                      flexDirection: 'column',
                      gap: 6,
                      maxHeight: 220,
                      overflowY: 'auto',
                    }}
                  >
                    {activeProvider.models.map((model, index) => {
                      const modelName = model.name;
                      const isDefault = !!modelName.trim() && activeProvider.defaultModel === modelName.trim();
                      return (
                        <div
                          key={index}
                          style={{ display: 'flex', alignItems: 'center', gap: 6, flexWrap: 'wrap' }}
                        >
                          {/* 模型名：默认模型在输入框内标「(默认)」，右侧按钮负责设为默认 */}
                          <div style={{ position: 'relative', flex: '1 1 150px', minWidth: 0 }}>
                            <input
                              type="text"
                              value={modelName}
                              onChange={(e) => handleModelChange(index, e.target.value)}
                              placeholder="model-id"
                              title={modelName}
                              style={{
                                ...inputStyle,
                                paddingRight: isDefault ? 52 : 12,
                              }}
                              onFocus={(e) => { e.target.style.borderColor = colors.harness; }}
                              onBlur={(e) => { e.target.style.borderColor = colors.border; }}
                            />
                            {isDefault && (
                              <span
                                className="ui-fs-11"
                                style={{
                                  position: 'absolute',
                                  right: 8,
                                  top: '50%',
                                  transform: 'translateY(-50%)',
                                  color: colors.textSystem,
                                  pointerEvents: 'none',
                                  whiteSpace: 'nowrap',
                                }}
                              >
                                {t('llmConfig.defaultModelSuffix')}
                              </span>
                            )}
                          </div>
                          {/* 该模型的 API 协议（紧跟模型名） */}
                          <ApiTypeSelect
                            value={model.apiType}
                            providerId={activeProvider.id}
                            index={index}
                            onChange={handleModelApiTypeChange}
                            colors={colors}
                            isDark={isDark}
                          />
                          {/* 「设为默认」按钮：当前默认模型由输入框内的「(默认)」标注 */}
                          <button
                            type="button"
                            onClick={() => handleSetDefaultModel(modelName)}
                            disabled={!modelName.trim()}
                            title={t('llmConfig.setDefaultModel')}
                            style={{
                              flexShrink: 0,
                              padding: '6px 10px',
                              borderRadius: '6px',
                              border: `1px solid ${colors.border}`,
                              backgroundColor: 'transparent',
                              color: colors.textSystem,
                              fontSize: uiFontSizePx(11),
                              cursor: !modelName.trim() ? 'not-allowed' : 'pointer',
                              opacity: !modelName.trim() ? 0.5 : 1,
                              whiteSpace: 'nowrap',
                            }}
                          >
                            {t('llmConfig.setDefaultModel')}
                          </button>
                          {/* 该模型的设置弹层入口：多模态 / context / output 三项收进弹层（specs/013-model-settings-popup） */}
                          <button
                            type="button"
                            onClick={() => openModelSettings(activeProvider.id, index)}
                            title={t('llmConfig.modelSettings')}
                            aria-label={t('llmConfig.modelSettings')}
                            style={{
                              flexShrink: 0,
                              display: 'flex',
                              alignItems: 'center',
                              justifyContent: 'center',
                              padding: '5px 6px',
                              borderRadius: '6px',
                              border: 'none',
                              backgroundColor: 'transparent',
                              lineHeight: 1,
                              cursor: 'pointer',
                            }}
                          >
                            <Icon name="wrench" size={12} style={{ color: colors.textSystem }} />
                          </button>
                          {/* 删除：红色叉图标，尺寸与行内 11px 字号匹配 */}
                          <button
                            type="button"
                            onClick={() => handleRemoveModel(index)}
                            title={t('llmConfig.removeModel')}
                            aria-label={t('llmConfig.removeModel')}
                            style={{
                              flexShrink: 0,
                              display: 'flex',
                              alignItems: 'center',
                              justifyContent: 'center',
                              padding: '5px 6px',
                              borderRadius: '6px',
                              border: 'none',
                              backgroundColor: 'transparent',
                              lineHeight: 1,
                              cursor: 'pointer',
                            }}
                          >
                            <Icon name="x" size={12} style={{ color: colors.error }} />
                          </button>
                        </div>
                      );
                    })}
                  </div>
                  <button
                    type="button"
                    onClick={handleAddModel}
                    style={{
                      padding: '6px 10px',
                      fontSize: uiFontSizePx(12),
                      borderRadius: '6px',
                      border: `1px dashed ${colors.border}`,
                      backgroundColor: 'transparent',
                      color: colors.harness,
                      cursor: 'pointer',
                    }}
                  >
                    + {t('llmConfig.addModel')}
                  </button>
                </div>
                {fetchModelsError && (
                  <div className="ui-fs-11 mt-1" style={{ color: '#ef4444' }}>
                    {fetchModelsError}
                  </div>
                )}
                {modelError && (
                  <div className="ui-fs-11 mt-1" style={{ color: '#ef4444' }}>
                    {modelError}
                  </div>
                )}
                <div className="ui-fs-11 mt-1" style={{ color: colors.textSystem }}>
                  {!activeProvider?.baseURL.trim() || !activeProvider?.apiKey.trim()
                    ? t('llmConfig.fetchModelsRequireUrlKey')
                    : t('llmConfig.modelsHint')}
                </div>
              </div>

            </>
          ) : null}
        </SectionGroup>

        {/* ── 分组二：默认设置 ── */}
        <SectionGroup title={t('llmConfig.sectionDefaults')} colors={colors}>
          {/* 默认 Thinking Effort */}
          <div className="mb-4">
            <label
              className="block ui-fs-12 font-medium mb-1.5"
              style={{ color: colors.textSystem }}
            >
              {t('llmConfig.defaultThinkingEffortLabel')}
            </label>
            <SegmentControl
              // 选项集由默认模型名派生（qwen → xhigh 取代 max，specs/064 FR-001）
              segments={thinkingEffortOptionsForModel(activeDefaultModel).map((key) => ({
                key,
                label: t(THINKING_EFFORT_LABEL_KEYS[key]),
              }))}
              value={thinkingEffort}
              onChange={setThinkingEffort}
              colors={colors}
            />
            <div className="ui-fs-11 mt-1" style={{ color: colors.textSystem }}>
              {t('llmConfig.defaultThinkingEffortHint')}
            </div>
          </div>

          {/* 默认询问模式 */}
          <div className="mb-4">
            <label
              className="block ui-fs-12 font-medium mb-1.5"
              style={{ color: colors.textSystem }}
            >
              {t('llmConfig.defaultAskModeLabel')}
            </label>
            <SegmentControl
              segments={[
                { key: 'manual' as const, label: t('inputArea.askModeAlways') },
                { key: 'risk' as const, label: t('inputArea.askModeCritical') },
                { key: 'auto' as const, label: t('inputArea.askModeNever') },
              ]}
              value={defaultAgentMode}
              onChange={setDefaultAgentMode}
              colors={colors}
            />
            <div className="mt-1.5 flex flex-col gap-1 ui-fs-11">
              {[
                { key: 'manual' as const, label: t('inputArea.askModeAlways'), desc: t('llmConfig.askModeAlwaysDesc') },
                { key: 'risk' as const, label: t('inputArea.askModeCritical'), desc: t('llmConfig.askModeCriticalDesc') },
                { key: 'auto' as const, label: t('inputArea.askModeNever'), desc: t('llmConfig.askModeNeverDesc') },
              ].map((m) => {
                const active = defaultAgentMode === m.key;
                return (
                  <div
                    key={m.key}
                    className="leading-snug"
                    style={{ color: active ? colors.harness : colors.textSystem }}
                  >
                    <span style={{ fontWeight: active ? 600 : 400 }}>{m.label}</span>
                    <span>{': ' + m.desc}</span>
                  </div>
                );
              })}
            </div>
            <div className="ui-fs-11 mt-1" style={{ color: colors.textSystem }}>
              {t('llmConfig.defaultAskModeHint')}
            </div>
          </div>

          {/* Web Search（WebSearch / WebFetch 工具注入开关，对所有协议生效） */}
          <div>
            <label
              className="flex items-center gap-2"
              style={{
                fontSize: uiFontSizePx(12),
                color: colors.textSystem,
                cursor: 'pointer',
              }}
            >
              <input
                type="checkbox"
                checked={webSearch}
                onChange={(e) => setWebSearch(e.target.checked)}
                style={{ accentColor: colors.harness }}
              />
              {t('llmConfig.webSearchLabel')}
            </label>
            <div className="ui-fs-11 mt-1" style={{ color: colors.textSystem }}>
              {t('llmConfig.webSearchHint')}
            </div>
          </div>

          {/* 默认启用的 MCP（写入全局 settings.json 的 mcp.enabled，作为新对话默认值） */}
          <div className="mt-4">
            <label
              className="block ui-fs-12 font-medium mb-1.5"
              style={{ color: colors.textSystem }}
            >
              {t('llmConfig.mcpLabel')}
            </label>
            {mcpServers.length > 0 ? (
              <div className="flex flex-col gap-1">
                {mcpServers.map((server) => (
                  <label
                    key={server.name}
                    className="flex items-center gap-2"
                    style={{ fontSize: uiFontSizePx(12), color: colors.textSystem, cursor: 'pointer' }}
                  >
                    <input
                      type="checkbox"
                      checked={server.enabled}
                      onChange={(e) => {
                        const checked = e.target.checked;
                        setMcpServers((prev) =>
                          prev.map((s) => (s.name === server.name ? { ...s, enabled: checked } : s)),
                        );
                      }}
                      style={{ accentColor: colors.harness }}
                    />
                    {server.name}
                  </label>
                ))}
              </div>
            ) : (
              <div className="ui-fs-11" style={{ color: colors.textSystem }}>
                {t('llmConfig.mcpEmpty')}
              </div>
            )}
            <div className="ui-fs-11 mt-1" style={{ color: colors.textSystem }}>
              {t('llmConfig.mcpHint')}
            </div>
          </div>
        </SectionGroup>

        {/* ── 分组三：界面设置 ── */}
        <SectionGroup title={t('llmConfig.sectionInterface')} colors={colors}>
          {/* 界面语言 */}
          <div>
            <label
              className="block ui-fs-12 font-medium mb-1.5"
              style={{ color: colors.textSystem }}
            >
              {t('llmConfig.languageLabel')}
            </label>
            <SegmentControl
              segments={[
                { key: 'auto' as const, label: t('llmConfig.languageAuto') },
                { key: 'zh' as const, label: '中文' },
                { key: 'en' as const, label: 'English' },
              ]}
              value={language}
              onChange={setLanguage}
              colors={colors}
            />
            <div className="ui-fs-11 mt-1" style={{ color: colors.textSystem }}>
              {t('llmConfig.languageHint')}
            </div>
          </div>

          {/* 界面字号 */}
          <div className="mt-4">
            <label
              className="block ui-fs-12 font-medium mb-1.5"
              style={{ color: colors.textSystem }}
            >
              {t('llmConfig.fontSizeLabel')}
            </label>
            <SegmentControl
              segments={[
                { key: 'medium' as const, label: t('llmConfig.fontSizeMedium') },
                { key: 'large' as const, label: t('llmConfig.fontSizeLarge') },
                { key: 'xlarge' as const, label: t('llmConfig.fontSizeXLarge') },
              ]}
              value={fontSize}
              onChange={setFontSize}
              colors={colors}
            />
            <div className="ui-fs-11 mt-1" style={{ color: colors.textSystem }}>
              {t('llmConfig.fontSizeHint')}
            </div>
          </div>

          {/* thinking 动画风格（specs/062-thinking-animation-style）*/}
          <div className="mt-4">
            <label
              className="block ui-fs-12 font-medium mb-1.5"
              style={{ color: colors.textSystem }}
            >
              {t('llmConfig.thinkingAnimationLabel')}
            </label>
            <SegmentControl
              segments={[
                { key: 'frames' as const, label: t('llmConfig.thinkingAnimationFrames') },
                { key: 'text' as const, label: t('llmConfig.thinkingAnimationText') },
              ]}
              value={thinkingAnimation}
              onChange={setThinkingAnimation}
              colors={colors}
            />
            {/* 预览两格都用**真组件**渲染（FR-004：同一份画法，不在面板里重画一份）：
                帧动画走 ThinkingFrames 的流内居中形态，文字动画沿用消息区那层
                .thinking-animation-wrapper，字号同为 uiFontSizePx(13)。
                整块 aria-hidden：ThinkingFrames 带 role="img" + aria-label="正在思考"
                ——那是消息区用来报状态的，放进面板会被读屏念成「正在思考」，而面板里
                没有任何思考在进行（AC-9）。祖先上的 aria-hidden 会带走整棵子树，
                所以不需要给组件加「预览专用」标签入参。 */}
            {/* 预览不带说明文字：两格就是两种画法本身，再写「帧动画预览 / 文字动画预览」
                只是把已经画在眼前的东西复述一遍。 */}
            <div className="thinking-preview" aria-hidden="true">
              <div className="thinking-preview-cell">
                <ThinkingFrames placement="centered" hidden={false} isDark={isDark} />
              </div>
              <div className="thinking-preview-cell">
                <div
                  className="thinking-animation-wrapper"
                  style={{ color: colors.textSystem, fontSize: uiFontSizePx(13) }}
                >
                  <ThinkingAnimation isVisible isDark mode="thinking" />
                </div>
              </div>
            </div>
          </div>
        </SectionGroup>

        {/* ── 分组四：对话空间管理 ── */}
        <SectionGroup title={t('llmConfig.sectionConversationSpace')} colors={colors}>
          <div className="flex items-center justify-between gap-2 mb-3">
            <div className="ui-fs-11 leading-snug" style={{ color: colors.textSystem }}>
              {t('llmConfig.conversationSpaceHint')}
            </div>
            <button
              type="button"
              onClick={handleRefreshConversationSpaces}
              disabled={conversationSpacesLoading}
              style={{
                flexShrink: 0,
                padding: '5px 10px',
                borderRadius: '6px',
                border: `1px solid ${colors.harness}`,
                backgroundColor: 'transparent',
                color: colors.harness,
                fontSize: uiFontSizePx(11),
                cursor: conversationSpacesLoading ? 'not-allowed' : 'pointer',
                opacity: conversationSpacesLoading ? 0.6 : 1,
                whiteSpace: 'nowrap',
              }}
            >
              {conversationSpacesLoading ? t('llmConfig.conversationSpaceLoading') : t('llmConfig.conversationSpaceStats')}
            </button>
          </div>

          {conversationSpacesError && (
            <div className="ui-fs-11 mb-2" style={{ color: '#ef4444' }}>
              {conversationSpacesError}
            </div>
          )}

          {conversationSpaces === null ? (
            <div className="ui-fs-12" style={{ color: colors.textSystem }}>
              {t('llmConfig.conversationSpaceNoStats')}
            </div>
          ) : conversationSpaces.length === 0 ? (
            <div className="ui-fs-12" style={{ color: colors.textSystem }}>
              {t('llmConfig.conversationSpaceEmpty')}
            </div>
          ) : (
            <div style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
              {conversationSpaces.map((space) => (
                <div
                  key={space.dirName}
                  style={{
                    border: `1px solid ${colors.border}`,
                    borderRadius: '6px',
                    padding: '8px 10px',
                    display: 'flex',
                    alignItems: 'center',
                    gap: 8,
                  }}
                >
                  <div style={{ minWidth: 0, flex: 1 }}>
                    <div
                      className="ui-fs-12 font-medium truncate"
                      style={{ color: colors.textPrimary }}
                      title={space.projectPath || space.dirName}
                    >
                      {space.projectPath || space.dirName}
                    </div>
                    <div className="ui-fs-11 mt-0.5" style={{ color: colors.textSystem }}>
                      {formatBytes(space.sizeBytes)}
                      {' · '}
                      {t('llmConfig.conversationSpaceFiles', { count: space.fileCount })}
                      {' · '}
                      {space.conversationCount} {t('llmConfig.conversationSpaceConversations')}
                    </div>
                  </div>
                  <button
                    type="button"
                    onClick={() => setConfirmClearSpaceDirName(space.dirName)}
                    disabled={clearingSpaceDirName !== null}
                    style={{
                      flexShrink: 0,
                      padding: '4px 10px',
                      borderRadius: '6px',
                      border: `1px solid ${clearingSpaceDirName === space.dirName && clearingAction === 'clear' ? colors.textSystem : '#f59e0b'}`,
                      backgroundColor: 'transparent',
                      color: clearingSpaceDirName === space.dirName && clearingAction === 'clear' ? colors.textSystem : '#f59e0b',
                      fontSize: uiFontSizePx(11),
                      cursor: clearingSpaceDirName !== null ? 'not-allowed' : 'pointer',
                      opacity: clearingSpaceDirName !== null ? 0.6 : 1,
                      whiteSpace: 'nowrap',
                    }}
                  >
                    {clearingSpaceDirName === space.dirName && clearingAction === 'clear'
                      ? t('llmConfig.conversationSpaceClearing')
                      : t('llmConfig.conversationSpaceClearHistory')}
                  </button>
                  <button
                    type="button"
                    onClick={() => setConfirmRemoveSpaceDirName(space.dirName)}
                    disabled={clearingSpaceDirName !== null}
                    style={{
                      flexShrink: 0,
                      padding: '4px 10px',
                      borderRadius: '6px',
                      border: `1px solid ${clearingSpaceDirName === space.dirName && clearingAction === 'remove' ? colors.textSystem : '#ef4444'}`,
                      backgroundColor: 'transparent',
                      color: clearingSpaceDirName === space.dirName && clearingAction === 'remove' ? colors.textSystem : '#ef4444',
                      fontSize: uiFontSizePx(11),
                      cursor: clearingSpaceDirName !== null ? 'not-allowed' : 'pointer',
                      opacity: clearingSpaceDirName !== null ? 0.6 : 1,
                      whiteSpace: 'nowrap',
                    }}
                  >
                    {clearingSpaceDirName === space.dirName && clearingAction === 'remove'
                      ? t('llmConfig.conversationSpaceClearing')
                      : t('llmConfig.conversationSpaceRemove')}
                  </button>
                </div>
              ))}
            </div>
          )}
        </SectionGroup>
      </div>

      {/* Footer */}
      <div
        className="px-4 py-3 border-t flex items-center justify-end gap-2"
        style={{ borderColor: colors.border, backgroundColor: 'transparent' }}
      >
        <button
          onClick={handleRequestClose}
          className="px-4 py-1.5 rounded ui-fs-13 transition-colors"
          style={{
            backgroundColor: 'transparent',
            color: colors.textSystem,
            border: `1px solid ${colors.border}`,
          }}
        >
          {t('llmConfig.cancel')}
        </button>
        <button
          onClick={handleSave}
          disabled={saving}
          className="px-4 py-1.5 rounded ui-fs-13 text-white transition-colors"
          style={{
            backgroundColor: saving ? colors.textSystem : colors.harness,
            opacity: saving ? 0.6 : 1,
            cursor: saving ? 'not-allowed' : 'pointer',
          }}
        >
          {saving ? t('llmConfig.saving') : t('llmConfig.save')}
        </button>
      </div>
      </div>
      {/* /限宽内容列 */}

      {/* 自动获取后的确认对话框（specs/060 FR-005）：协议探测与 context 尝试两个勾选项 */}
      {pendingDetection && (
        <div
          style={{
            position: 'absolute',
            inset: 0,
            zIndex: 200,
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'center',
            backgroundColor: 'rgba(0, 0, 0, 0.45)',
          }}
          // 点击遮罩等同于「跳过」：两个动作都不做
          onClick={handleSkipDetectApiType}
        >
          <div
            onClick={(e) => e.stopPropagation()}
            style={{
              backgroundColor: colors.bgSecondary,
              border: `1px solid ${colors.border}`,
              borderRadius: '8px',
              padding: '16px',
              maxWidth: '380px',
              width: 'calc(100% - 32px)',
              boxShadow: '0 4px 16px rgba(0, 0, 0, 0.25)',
            }}
          >
            <div className="ui-fs-13 font-semibold mb-2" style={{ color: colors.textPrimary }}>
              {t('llmConfig.fetchModelsDoneTitle')}
            </div>
            <div className="ui-fs-12 mb-3 leading-snug" style={{ color: colors.textSystem }}>
              {t('llmConfig.fetchModelsDoneHint', { count: pendingDetection.models.length })}
            </div>

            {/* 勾选项一：协议探测（只对未设置协议的模型） */}
            <label
              className="ui-fs-12 mb-2 leading-snug"
              style={{
                display: 'flex',
                alignItems: 'flex-start',
                gap: '6px',
                color: pendingDetection.needDetect.length > 0 ? colors.textPrimary : colors.textSystem,
                opacity: pendingDetection.needDetect.length > 0 ? 1 : 0.6,
                cursor: pendingDetection.needDetect.length > 0 ? 'pointer' : 'not-allowed',
              }}
            >
              <input
                type="checkbox"
                checked={pendingDetection.detectApiType}
                onChange={togglePendingDetectApiType}
                disabled={pendingDetection.needDetect.length === 0}
                style={{ marginTop: '2px' }}
              />
              <span>
                {t('llmConfig.detectApiTypeOption')}
                <span style={{ display: 'block', color: colors.textSystem }}>
                  {pendingDetection.needDetect.length > 0
                    ? t('llmConfig.detectApiTypeOptionDetail', { count: pendingDetection.needDetect.length })
                    : t('llmConfig.detectApiTypeOptionNone')}
                </span>
              </span>
            </label>

            {/* 勾选项二：context 大小（对本次列表里的全部模型） */}
            <label
              className="ui-fs-12 mb-3 leading-snug"
              style={{
                display: 'flex',
                alignItems: 'flex-start',
                gap: '6px',
                color: Object.keys(pendingDetection.modelContexts).length > 0 ? colors.textPrimary : colors.textSystem,
                opacity: Object.keys(pendingDetection.modelContexts).length > 0 ? 1 : 0.6,
                cursor: Object.keys(pendingDetection.modelContexts).length > 0 ? 'pointer' : 'not-allowed',
              }}
            >
              <input
                type="checkbox"
                checked={pendingDetection.fetchContext}
                onChange={togglePendingFetchContext}
                disabled={Object.keys(pendingDetection.modelContexts).length === 0}
                style={{ marginTop: '2px' }}
              />
              <span>
                {t('llmConfig.fetchContextOption')}
                <span style={{ display: 'block', color: colors.textSystem }}>
                  {Object.keys(pendingDetection.modelContexts).length > 0
                    ? t('llmConfig.fetchContextOptionDetail', { count: Object.keys(pendingDetection.modelContexts).length })
                    : t('llmConfig.fetchContextOptionNone')}
                </span>
              </span>
            </label>

            <div className="ui-fs-12 mb-4 leading-snug" style={{ color: colors.textSystem }}>
              {t('llmConfig.detectApiTypeWarning')}
            </div>
            <div className="flex justify-end gap-2">
              <button
                type="button"
                onClick={handleSkipDetectApiType}
                className="px-3 py-1.5 rounded ui-fs-12 transition-colors"
                style={{
                  backgroundColor: 'transparent',
                  color: colors.textSystem,
                  border: `1px solid ${colors.border}`,
                }}
              >
                {t('llmConfig.detectApiTypeSkipBtn')}
              </button>
              <button
                type="button"
                onClick={handleConfirmPendingActions}
                className="px-3 py-1.5 rounded ui-fs-12 text-white transition-colors"
                style={{
                  backgroundColor: colors.harness,
                }}
              >
                {t('llmConfig.detectApiTypeConfirmBtn')}
              </button>
            </div>
          </div>
        </div>
      )}

      {/* 放弃修改确认 */}
      {showDiscardConfirm && (
        <div
          style={{
            position: 'absolute',
            inset: 0,
            zIndex: 200,
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'center',
            backgroundColor: 'rgba(0, 0, 0, 0.45)',
          }}
          onClick={() => setShowDiscardConfirm(false)}
        >
          <div
            onClick={(e) => e.stopPropagation()}
            style={{
              backgroundColor: colors.bgSecondary,
              border: `1px solid ${colors.border}`,
              borderRadius: '8px',
              padding: '16px',
              maxWidth: '300px',
              width: 'calc(100% - 32px)',
              boxShadow: '0 4px 16px rgba(0, 0, 0, 0.25)',
            }}
          >
            <div className="ui-fs-13 font-semibold mb-2" style={{ color: colors.textPrimary }}>
              {t('llmConfig.discardConfirmTitle')}
            </div>
            <div className="ui-fs-12 mb-4 leading-snug" style={{ color: colors.textSystem }}>
              {t('llmConfig.discardConfirmMessage')}
            </div>
            <div className="flex justify-end gap-2">
              <button
                onClick={() => setShowDiscardConfirm(false)}
                className="px-3 py-1.5 rounded ui-fs-12 transition-colors"
                style={{
                  backgroundColor: 'transparent',
                  color: colors.textSystem,
                  border: `1px solid ${colors.border}`,
                }}
              >
                {t('llmConfig.discardKeepEditing')}
              </button>
              <button
                onClick={() => {
                  setShowDiscardConfirm(false);
                  onClose();
                }}
                className="px-3 py-1.5 rounded ui-fs-12 text-white transition-colors"
                style={{
                  backgroundColor: colors.harness,
                }}
              >
                {t('llmConfig.discardChanges')}
              </button>
            </div>
          </div>
        </div>
      )}

      {/* 模型「设置」弹层：多模态 / context / output（specs/013-model-settings-popup）。
          点覆盖层或「取消」关闭并丢弃草稿；「应用」写回模型行草稿（保存时统一落盘） */}
      {modelSettings && (
        <div
          style={{
            position: 'absolute',
            inset: 0,
            zIndex: 220,
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'center',
            backgroundColor: 'rgba(0, 0, 0, 0.45)',
          }}
          onClick={() => setModelSettings(null)}
        >
          <div
            onClick={(e) => e.stopPropagation()}
            style={{
              backgroundColor: colors.bgSecondary,
              border: `1px solid ${colors.border}`,
              borderRadius: '8px',
              padding: '16px',
              maxWidth: '320px',
              width: 'calc(100% - 32px)',
              boxShadow: '0 4px 16px rgba(0, 0, 0, 0.25)',
            }}
          >
            <div
              className="ui-fs-13 font-semibold mb-3"
              style={{ color: colors.textPrimary, overflowWrap: 'break-word', wordBreak: 'break-word' }}
            >
              {t('llmConfig.modelSettingsTitle', { name: modelSettings.name || t('llmConfig.newModelName') })}
            </div>
            {/* 多模态开关：关闭后发送 LLM 请求时过滤全部图片 */}
            <label
              className="flex items-center gap-2 mb-3"
              title={t('llmConfig.modelMultimodalTitle')}
              style={{ cursor: 'pointer' }}
            >
              <input
                type="checkbox"
                checked={modelSettings.multimodal}
                onChange={(e) => setModelSettings((prev) => (prev ? { ...prev, multimodal: e.target.checked } : prev))}
                style={{
                  flexShrink: 0,
                  width: 14,
                  height: 14,
                  margin: 0,
                  cursor: 'pointer',
                  accentColor: colors.harness,
                }}
              />
              <span className="ui-fs-12" style={{ color: colors.textPrimary }}>
                {t('llmConfig.modelMultimodal')}
              </span>
            </label>
            {/* context / output：非空正整数 token 数（specs/061 FR-003，输入框不带 placeholder） */}
            <label className="block mb-2">
              <span className="ui-fs-11 block mb-1" style={{ color: colors.textSystem }}>
                {t('llmConfig.contextSize')}
              </span>
              <input
                type="text"
                inputMode="numeric"
                value={modelSettings.contextText}
                onChange={(e) => setModelSettings((prev) => (prev ? { ...prev, contextText: e.target.value } : prev))}
                style={{ ...getInputStyle(colors, isDark), padding: '6px 10px' }}
              />
            </label>
            <label className="block mb-2">
              <span className="ui-fs-11 block mb-1" style={{ color: colors.textSystem }}>
                {t('llmConfig.outputSize')}
              </span>
              <input
                type="text"
                inputMode="numeric"
                value={modelSettings.outputText}
                onChange={(e) => setModelSettings((prev) => (prev ? { ...prev, outputText: e.target.value } : prev))}
                style={{ ...getInputStyle(colors, isDark), padding: '6px 10px' }}
              />
            </label>
            {modelSettings.error && (
              <div className="ui-fs-11 mb-2" style={{ color: colors.error }}>
                {modelSettings.error}
              </div>
            )}
            <div className="flex justify-end gap-2 mt-2">
              <button
                onClick={() => setModelSettings(null)}
                className="px-3 py-1.5 rounded ui-fs-12 transition-colors"
                style={{
                  backgroundColor: 'transparent',
                  color: colors.textSystem,
                  border: `1px solid ${colors.border}`,
                }}
              >
                {t('llmConfig.cancel')}
              </button>
              <button
                onClick={applyModelSettings}
                className="px-3 py-1.5 rounded ui-fs-12 text-white transition-colors"
                style={{
                  backgroundColor: colors.harness,
                }}
              >
                {t('llmConfig.modelSettingsApply')}
              </button>
            </div>
          </div>
        </div>
      )}

      {/* 清空对话空间确认 */}
      {confirmClearSpaceDirName && (
        <div
          style={{
            position: 'absolute',
            inset: 0,
            zIndex: 210,
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'center',
            backgroundColor: 'rgba(0, 0, 0, 0.45)',
          }}
          onClick={() => setConfirmClearSpaceDirName(null)}
        >
          <div
            onClick={(e) => e.stopPropagation()}
            style={{
              backgroundColor: colors.bgSecondary,
              border: `1px solid ${colors.border}`,
              borderRadius: '8px',
              padding: '16px',
              maxWidth: '340px',
              width: 'calc(100% - 32px)',
              boxShadow: '0 4px 16px rgba(0, 0, 0, 0.25)',
            }}
          >
            <div className="ui-fs-13 font-semibold mb-2" style={{ color: colors.textPrimary }}>
              {t('llmConfig.conversationSpaceClearTitle')}
            </div>
            <div
              className="ui-fs-12 mb-4 leading-snug break-all"
              style={{ color: colors.textSystem, whiteSpace: 'pre-line' }}
            >
              {t('llmConfig.conversationSpaceClearMessage', {
                path: conversationSpaces?.find((s) => s.dirName === confirmClearSpaceDirName)?.projectPath || confirmClearSpaceDirName,
              })}
            </div>
            <div className="flex justify-end gap-2">
              <button
                onClick={() => setConfirmClearSpaceDirName(null)}
                className="px-3 py-1.5 rounded ui-fs-12 transition-colors"
                style={{
                  backgroundColor: 'transparent',
                  color: colors.textSystem,
                  border: `1px solid ${colors.border}`,
                }}
              >
                {t('llmConfig.cancel')}
              </button>
              <button
                onClick={handleConfirmClearConversationSpace}
                className="px-3 py-1.5 rounded ui-fs-12 text-white transition-colors"
                style={{ backgroundColor: '#f59e0b' }}
              >
                {t('llmConfig.conversationSpaceDelete')}
              </button>
            </div>
          </div>
        </div>
      )}

      {/* 移除整个空间目录的确认：告知删的是对话历史 + 工作目录相关配置，不动目录本身 */}
      {confirmRemoveSpaceDirName && (
        <div
          className="fixed inset-0 z-[101]"
          style={{
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'center',
            backgroundColor: 'rgba(0, 0, 0, 0.45)',
          }}
          onClick={() => setConfirmRemoveSpaceDirName(null)}
        >
          <div
            onClick={(e) => e.stopPropagation()}
            style={{
              backgroundColor: colors.bgSecondary,
              border: `1px solid ${colors.border}`,
              borderRadius: '8px',
              padding: '16px',
              maxWidth: '380px',
              width: 'calc(100% - 32px)',
              boxShadow: '0 4px 16px rgba(0, 0, 0, 0.25)',
            }}
          >
            <div className="ui-fs-13 font-semibold mb-2" style={{ color: colors.textPrimary }}>
              {t('llmConfig.conversationSpaceRemoveTitle')}
            </div>
            <div
              className="ui-fs-12 mb-4 leading-snug break-all"
              style={{ color: colors.textSystem, whiteSpace: 'pre-line' }}
            >
              {t('llmConfig.conversationSpaceRemoveMessage', {
                path: conversationSpaces?.find((s) => s.dirName === confirmRemoveSpaceDirName)?.projectPath || confirmRemoveSpaceDirName,
              })}
            </div>
            <div className="flex justify-end gap-2">
              <button
                onClick={() => setConfirmRemoveSpaceDirName(null)}
                className="px-3 py-1.5 rounded ui-fs-12 transition-colors"
                style={{
                  backgroundColor: 'transparent',
                  color: colors.textSystem,
                  border: `1px solid ${colors.border}`,
                }}
              >
                {t('llmConfig.cancel')}
              </button>
              <button
                onClick={handleConfirmRemoveConversationSpace}
                className="px-3 py-1.5 rounded ui-fs-12 text-white transition-colors"
                style={{ backgroundColor: '#ef4444' }}
              >
                {t('llmConfig.conversationSpaceRemove')}
              </button>
            </div>
          </div>
        </div>
      )}

      {/* 项目目录已不存在的空间：统计后提示批量清除 */}
      {missingSpacesPrompt && (
        <div
          className="fixed inset-0 z-[101]"
          style={{
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'center',
            backgroundColor: 'rgba(0, 0, 0, 0.45)',
          }}
          onClick={() => setMissingSpacesPrompt(null)}
        >
          <div
            onClick={(e) => e.stopPropagation()}
            style={{
              backgroundColor: colors.bgSecondary,
              border: `1px solid ${colors.border}`,
              borderRadius: '8px',
              padding: '16px',
              // 宽度按最长路径自适应（fit-content），下限保证短列表不局促，
              // 上限 80% webview 宽：更长的路径在列表内换行（break-all）
              width: 'fit-content',
              minWidth: '380px',
              maxWidth: '80%',
              boxShadow: '0 4px 16px rgba(0, 0, 0, 0.25)',
            }}
          >
            <div className="ui-fs-13 font-semibold mb-2" style={{ color: colors.textPrimary }}>
              {t('llmConfig.conversationSpaceMissingTitle')}
            </div>
            {/* 目录多时列表自身滚动；按钮在滚动区外，始终可见可点 */}
            <div
              className="ui-fs-12 mb-4 leading-snug break-all"
              style={{
                color: colors.textSystem,
                whiteSpace: 'pre-line',
                maxHeight: '40vh',
                overflowY: 'auto',
              }}
            >
              {missingSpacesPrompt
                .map((space) => space.projectPath || space.dirName)
                .join('\n')}
            </div>
            <div className="flex justify-end gap-2">
              <button
                onClick={() => setMissingSpacesPrompt(null)}
                className="px-3 py-1.5 rounded ui-fs-12 transition-colors"
                style={{
                  backgroundColor: 'transparent',
                  color: colors.textSystem,
                  border: `1px solid ${colors.border}`,
                }}
              >
                {t('llmConfig.cancel')}
              </button>
              <button
                onClick={handleConfirmClearMissingSpaces}
                className="px-3 py-1.5 rounded ui-fs-12 text-white transition-colors"
                style={{ backgroundColor: '#ef4444' }}
              >
                {t('llmConfig.conversationSpaceDelete')}
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
};

export default LLMConfigPanel;
