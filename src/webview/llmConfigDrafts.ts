/**
 * 设置面板（LLMConfigPanel）的草稿模型与纯函数。
 *
 * 面板不持有任何配置默认值：入参由宿主给齐（`docs/hosts/webview-facts.md` 第 6 节）；
 * 唯一自持的取值是「新增服务商」的预置地址，它在
 * `src/webview/hooks/useLLMConfigPanel.ts` 里从跨层共享的服务地址常量取。
 * 这里全部是无副作用的解析 / 合并 / 归一函数，状态与副作用同样在那个 hook。
 */
import { providerKeyFromBaseURL } from '../shared/utils/providerKey.js';
import { DEFAULT_API_TYPE as DEFAULT_MODEL_API_TYPE } from '../shared/utils/modelConfig.js';
import type { ModelLimitFacts } from '../shared/utils/modelConfig.js';

/** 一个模型的草稿（模型名 + 该模型使用的 API 协议 + 多模态开关 + 限值显式值） */
export interface ModelDraft {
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
export interface ProviderDraft {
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
export interface ConversationSpaceItem {
  dirName: string;
  projectPath: string;
  sizeBytes: number;
  fileCount: number;
  conversationCount: number;
  /** 项目目录已不存在（统计时 core 侧核实） */
  workspaceMissing: boolean;
}

export const createEmptyProviderDraft = (baseURL: string = ''): ProviderDraft => ({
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
export const normalizeModelApiType = (value: unknown): string =>
  value === 'Responses' || value === 'Anthropic' || value === 'OpenAI' ? value : '';

/**
 * 协议下拉框在「该模型尚未配置协议」时的展示值：v1 chat completions（兼容性最广）。
 *
 * 这不是配置字段的默认值——协议本身由宿主解析（`initialProviders[].modelConfigs`），
 * 这里只是「用户正在新增 / 尚未探测」时的预置选项，与 `DEFAULT_BASE_URL` 同类：
 * 用户不改它就按空值保存，由扩展端下次自动探测后写入真实协议。
 */
export const UNCONFIGURED_MODEL_API_TYPE = DEFAULT_MODEL_API_TYPE;

/** 规范化扩展端回传的模型列表（去空、去重、trim） */
export const normalizeModelList = (raw: unknown): string[] => {
  if (!Array.isArray(raw)) return [];
  return Array.from(new Set(
    (raw as unknown[])
      .filter((m): m is string => typeof m === 'string' && !!m.trim())
      .map((m) => m.trim()),
  ));
};

/** 只保留合法的协议值（非法值返回空串 = 未探测） */
export const sanitizeApiTypeMap = (raw: unknown): Record<string, string> => {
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
export const sanitizeModelContextMap = (raw: unknown, models: string[]): Record<string, number> => {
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
export const sanitizeModelLimitFacts = (raw: unknown, models: string[]): Record<string, ModelLimitFacts> => {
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
export type LimitFillPolicy = 'apply' | 'revert' | 'keep';

/**
 * 把自动获取到的模型合并进指定 provider 草稿：
 * - 已有模型的协议保持不变（不覆盖用户手动选择的结果）
 * - 新增模型使用探测结果；没有结果时留空（= 未探测，UI 显示默认协议）
 * - 限值按回包的限值事实写进**显式值**（specs/061 FR-001），写入规则由 `policy` 决定
 * - 默认模型若仍在列表中则保留，否则取第一个
 */
export const mergeFetchedModels = (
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
export const buildModelDrafts = (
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
export const providerKeyOf = (baseURL: string): string => {
  const trimmed = baseURL.trim();
  return trimmed ? providerKeyFromBaseURL(trimmed) : '';
};

/** 设置分组容器：将相关项放在同一卡片内 */
