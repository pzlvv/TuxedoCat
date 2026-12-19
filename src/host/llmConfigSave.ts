/**
 * LLM 全局配置的保存（**宿主侧**，`docs/architecture/core-ui-separation.md` 第 4.6 节）。
 *
 * 配置归宿主：设置面板的整段 mutation（provider 表 + `modelConfigs` 补齐 +
 * 顶层默认值 + MCP 默认启用列表）在这里执行，`settings.json` 由宿主写，
 * 写盘后 `SettingsStore` 重新构造快照并推给已就绪的 Connection。
 *
 * Core 不参与：它既不读配置文件、也不提供默认值、也不持有内置模型注册表
 * （`modelConfigs` 的补齐用宿主侧的 `MODEL_CONFIGS`）。
 *
 * `applyLlmConfigSave` 是纯函数（改传入的 cfg 对象），因此可以直接交给
 * `SettingsStore.updateSettings` 做串行化的「读-改-写」。
 */

import { mcpDefaultsMutator } from '../shared/mcp/Config.js';
import { normalizeModelTokenLimits, type ModelTokenLimits } from '../shared/utils/modelConfig.js';
import { providerKeyFromBaseURL } from '../shared/utils/providerKey.js';
import { COMPACT_LEVEL_VALUES } from '../shared/compactLevel.js';

/** 设置面板保存消息（webview 发来的 `saveLLMConfig` 原始消息，字段都按可选处理） */
export interface LlmConfigSavePayload {
  /** 默认 Web Search 开关（顶层 `llm.webSearch`） */
  webSearch?: unknown;
  /** 默认思考强度（`llm.thinking_effort`） */
  thinkingEffort?: unknown;
  /** 压缩强度档位（`llm.compactLevel`，specs/067）：`low` / `medium` / `high` */
  compactLevel?: unknown;
  /** 默认工作模式（顶层 `defaultAgentMode`，与 `llm` 平级） */
  defaultAgentMode?: unknown;
  /** 界面语言（顶层 `uiLanguage`）；只有 UI 消费，不进配置快照 */
  language?: unknown;
  /** 界面字号（顶层 `uiFontSize`）；只有 UI 消费，不进配置快照 */
  fontSize?: unknown;
  /** thinking 动画风格（顶层 `uiThinkingAnimation`）；只有 UI 消费，不进配置快照 */
  thinkingAnimation?: unknown;
  /** 是否写入 provider 表（编辑模型列表 / API 配置 / 显式选择 provider 时为 true） */
  saveProviders?: unknown;
  /** provider 表（`saveProviders` 为 true 时使用） */
  providers?: unknown;
  /** 面板选中的 active provider */
  activeProvider?: unknown;
  /** MCP 默认启用列表（设置面板「默认配置」） */
  mcpServers?: unknown;
}

/** provider 条目的面板侧形态（逐字段校验，不信任 webview 的类型） */
interface PanelProvider {
  baseURL?: unknown;
  apiKey?: unknown;
  models?: unknown;
  modelApiTypes?: unknown;
  /** 模型名 -> 是否多模态（设置面板「多模态」checkbox） */
  modelMultimodal?: unknown;
  /** 模型名 -> 该模型的显式限值（specs/061 FR-002） */
  modelLimits?: unknown;
  defaultModel?: unknown;
}

const API_TYPES = new Set(['Responses', 'OpenAI', 'Anthropic']);
const UI_LANGUAGES = new Set(['auto', 'zh', 'en']);
const UI_FONT_SIZES = new Set(['medium', 'large', 'xlarge']);
const UI_THINKING_ANIMATIONS = new Set(['frames', 'text']);
/** 压缩强度白名单（与 `src/shared/compactLevel.ts` 同源，specs/067 FR-003） */
const COMPACT_LEVELS = new Set<string>(COMPACT_LEVEL_VALUES);

/**
 * 取 provider 的既有磁盘条目（用于保留用户手填的 `modelConfigs` 限值）。
 *
 * 先按当前口径的 key 精确取；取不到时按 **baseURL** 找同源条目——磁盘上可能还是
 * 旧口径（只取主机名、不含端口）的键，只按 key 找必然落空，用户手填的
 * context/output 就会被内置注册表的解析值覆盖掉。同一 baseURL 就是同一家服务商，
 * 键的口径变化不该丢配置（`docs/architecture/core-ui-separation.md` 第 4.3 节）。
 */
function findStoredProvider(
  providers: Record<string, any> | undefined,
  key: string,
  baseURL: string,
): Record<string, any> | undefined {
  if (!providers) return undefined;
  const exact = providers[key];
  if (exact && typeof exact === 'object') return exact;
  for (const value of Object.values(providers) as Record<string, any>[]) {
    if (value && typeof value === 'object' && typeof value.baseURL === 'string'
      && value.baseURL.trim() === baseURL) {
      return value;
    }
  }
  return undefined;
}

/**
 * 把设置面板的一次保存并入 `settings.json` 的内存对象。
 *
 * 直接改传入的 `cfg`（与 `SettingsJsonMutator` 的约定一致）。四段处理：
 * 1. provider 表（仅在 `saveProviders` 时）；
 * 2. 全表 `modelConfigs` 补齐（保留用户手填的 context/output）；
 * 3. 顶层默认值（只在发生变化时写，避免每次保存都覆盖一遍预设字段）；
 * 4. MCP 默认启用列表。
 */
export function applyLlmConfigSave(cfg: Record<string, any>, payload: LlmConfigSavePayload): void {
  if (!cfg.llm || typeof cfg.llm !== 'object' || Array.isArray(cfg.llm)) cfg.llm = {};

  // ---- 1. provider 表 ----
  // 有 provider 变更（如编辑模型列表/API 配置）或显式选择「使用此 Provider」时，
  // 保存 llm.providers / llm.activeProvider；普通保存只写默认设置，不修改 provider。
  const providers = payload.providers;
  if (payload.saveProviders === true && Array.isArray(providers) && providers.length > 0) {
    const providersMap: Record<string, any> = {};
    for (const raw of providers as PanelProvider[]) {
      const providerBaseURL = typeof raw?.baseURL === 'string' ? raw.baseURL.trim() : '';
      const providerApiKey = typeof raw?.apiKey === 'string' ? raw.apiKey.trim() : '';
      if (!providerBaseURL || !providerApiKey) continue;
      const key = providerKeyFromBaseURL(providerBaseURL);
      if (!key) continue;
      const providerModels = Array.isArray(raw?.models)
        ? Array.from(new Set(
            (raw.models as unknown[])
              .filter((m): m is string => typeof m === 'string' && !!m.trim())
              .map((m) => m.trim()),
          ))
        : [];
      // 面板传来的「模型 -> 协议」映射（用户手动选择；新建模型预置 Completion）；
      // 未出现在映射中的模型保持原状（不写入 apiType，快照解析取默认协议 Completion）
      const apiTypeOverrides: Record<string, 'Responses' | 'OpenAI' | 'Anthropic'> = {};
      if (raw?.modelApiTypes && typeof raw.modelApiTypes === 'object' && !Array.isArray(raw.modelApiTypes)) {
        for (const [model, apiType] of Object.entries(raw.modelApiTypes as Record<string, unknown>)) {
          if (typeof apiType === 'string' && API_TYPES.has(apiType)) {
            apiTypeOverrides[model] = apiType as 'Responses' | 'OpenAI' | 'Anthropic';
          }
        }
      }
      // 面板传来的「模型 -> 多模态」映射（「多模态」checkbox 的勾选态）；
      // 缺失的模型在 normalizeModelTokenLimits 里按「已有值 > 默认开启」合并
      const multimodalOverrides: Record<string, boolean> = {};
      if (raw?.modelMultimodal && typeof raw.modelMultimodal === 'object' && !Array.isArray(raw.modelMultimodal)) {
        for (const [model, value] of Object.entries(raw.modelMultimodal as Record<string, unknown>)) {
          if (typeof value === 'boolean') {
            multimodalOverrides[model] = value;
          }
        }
      }
      // 面板传来的「模型 -> 显式限值」（specs/061 FR-002）：两个正整数，逐模型上送。
      // 只接受正数，其余丢弃（该字段按「面板没显式化过」处理）；`null` 不再出现——
      // 输入框改为必填后，面板不会发出「清空」这个动作。
      const limitOverrides: Record<string, { context?: number | null; output?: number | null }> = {};
      if (raw?.modelLimits && typeof raw.modelLimits === 'object' && !Array.isArray(raw.modelLimits)) {
        for (const [model, limits] of Object.entries(raw.modelLimits as Record<string, unknown>)) {
          if (!limits || typeof limits !== 'object' || Array.isArray(limits)) continue;
          const entry: { context?: number | null; output?: number | null } = {};
          const { context, output } = limits as Record<string, unknown>;
          if (typeof context === 'number' && Number.isFinite(context) && context > 0) {
            entry.context = context;
          }
          if (typeof output === 'number' && Number.isFinite(output) && output > 0) {
            entry.output = output;
          }
          if (entry.context !== undefined || entry.output !== undefined) {
            limitOverrides[model] = entry;
          }
        }
      }
      // modelConfigs：保留已有 context/output/apiType/multimodal，缺失的 context/output
      // 从内置注册表匹配补齐；apiType 来自面板的手动选择（新增模型预置 Completion），
      // multimodal 来自面板 checkbox，context/output 来自面板的显式值
      const oldProvider = findStoredProvider(cfg.llm.providers, key, providerBaseURL);
      const oldModelConfigs: Record<string, ModelTokenLimits> = oldProvider?.modelConfigs
        && typeof oldProvider.modelConfigs === 'object'
        ? oldProvider.modelConfigs
        : {};
      const modelConfigs = normalizeModelTokenLimits(
        providerModels,
        oldModelConfigs,
        apiTypeOverrides,
        multimodalOverrides,
        limitOverrides,
      );
      providersMap[key] = {
        baseURL: providerBaseURL,
        apiKey: providerApiKey,
        models: providerModels,
        modelConfigs,
        ...(typeof raw?.defaultModel === 'string' && raw.defaultModel.trim()
          ? { defaultModel: raw.defaultModel.trim() }
          : {}),
      };
    }
    const keys = Object.keys(providersMap);
    if (keys.length > 0) {
      cfg.llm.providers = providersMap;

      const requested = typeof payload.activeProvider === 'string' ? payload.activeProvider : '';
      cfg.llm.activeProvider = requested && providersMap[requested] ? requested : keys[0];
    }
  }

  // ---- 2. 全表 modelConfigs 补齐 ----
  // 无论本次保存是否修改了 provider，都探测一遍所有 provider 的模型 context/output 配置：
  // 已有值保留，缺失的字段从内置模型注册表匹配补齐（匹配不到则用兜底配置），
  // 保证运行时不会因为缺少限值而回退到全局默认值。
  if (cfg.llm.providers && typeof cfg.llm.providers === 'object') {
    for (const provider of Object.values(cfg.llm.providers as Record<string, any>)) {
      if (!provider || typeof provider !== 'object') continue;
      const models = Array.isArray(provider.models)
        ? (provider.models as unknown[])
            .filter((m): m is string => typeof m === 'string' && !!m.trim())
            .map((m) => m.trim())
        : [];
      provider.modelConfigs = normalizeModelTokenLimits(models, provider.modelConfigs);
    }
  }

  // ---- 3. 顶层默认值 ----
  // 预设值只在发生变化（或尚不存在）时写入；如果 settings 中已经有相同值，
  // 新建/编辑 Provider 时不再重复写入，避免每次保存都覆盖一遍预设字段。
  if (typeof payload.webSearch === 'boolean' && cfg.llm.webSearch !== payload.webSearch) {
    cfg.llm.webSearch = payload.webSearch;
  }
  if (typeof payload.thinkingEffort === 'string' && payload.thinkingEffort
    && cfg.llm.thinking_effort !== payload.thinkingEffort) {
    cfg.llm.thinking_effort = payload.thinkingEffort;
  }
  // 压缩强度档位（specs/067）：白名单外不写（与 thinking 动画风格同口径）。
  // 不等于默认值也照写——值域只有一个默认档 medium，缺字段读侧即回落它。
  if (typeof payload.compactLevel === 'string' && COMPACT_LEVELS.has(payload.compactLevel)
    && cfg.llm.compactLevel !== payload.compactLevel) {
    cfg.llm.compactLevel = payload.compactLevel;
  }
  if (typeof payload.defaultAgentMode === 'string' && payload.defaultAgentMode
    && cfg.defaultAgentMode !== payload.defaultAgentMode) {
    cfg.defaultAgentMode = payload.defaultAgentMode;
  }
  if (typeof payload.language === 'string' && UI_LANGUAGES.has(payload.language)
    && cfg.uiLanguage !== payload.language) {
    if (payload.language === 'auto') {
      // auto 是默认值：显式配置过才需要删掉
      delete cfg.uiLanguage;
    } else {
      cfg.uiLanguage = payload.language;
    }
  }
  if (typeof payload.fontSize === 'string' && UI_FONT_SIZES.has(payload.fontSize)
    && cfg.uiFontSize !== payload.fontSize) {
    if (payload.fontSize === 'medium') {
      // medium 是默认值：显式配置过才需要删掉
      delete cfg.uiFontSize;
    } else {
      cfg.uiFontSize = payload.fontSize;
    }
  }
  // thinking 动画风格：清单外的取值不写（与字号同口径），等于默认值时删键——
  // 默认值的唯一来源是 SettingsStore 的 DEFAULT_UI_THINKING_ANIMATION，不在磁盘上重复一份。
  if (typeof payload.thinkingAnimation === 'string' && UI_THINKING_ANIMATIONS.has(payload.thinkingAnimation)
    && cfg.uiThinkingAnimation !== payload.thinkingAnimation) {
    if (payload.thinkingAnimation === 'frames') {
      delete cfg.uiThinkingAnimation;
    } else {
      cfg.uiThinkingAnimation = payload.thinkingAnimation;
    }
  }

  // ---- 4. MCP 默认启用列表 ----
  // 只改全局默认；各会话在菜单里的勾选存在各自 meta.json，不受影响。
  if (Array.isArray(payload.mcpServers)) {
    mcpDefaultsMutator(
      (payload.mcpServers as unknown[]).filter((n): n is string => typeof n === 'string'),
    )(cfg);
  }
}
