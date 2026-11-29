/**
 * 模型配置注册表 & max_tokens 管理
 *
 * 所有模型相关的配置集中管理：
 * - contextWindow: 上下文窗口大小
 * - maxOutputTokens: 最大输出 token 数
 * - supportsThinking: 是否支持 reasoning/thinking
 * - thinking_token_budget: 最大 thinking token 预算
 *
 * 当新增模型时，只需在此文件添加配置即可。
 */

// ============================================================
// 第一部分: ModelConfig — 模型配置注册表
// ============================================================

/**
 * 模型参数配置（不含模型名）。
 * 描述一组模型限值，可作为注册表条目的参数，也可作为未命中时的兜底参数。
 */
export interface ModelParams {
  /** 上下文窗口大小（token 数） */
  contextWindow: number;
  /** 最大输出 token 数（如果未设置则使用全局默认值） */
  maxOutputTokens: number;
  /** 最大输出 thinking token 数（如果未设置则使用全局默认值） */
  thinking_token_budget: number;
  /** 是否支持 reasoning/thinking 功能 */
  supportsThinking?: boolean;
}

/**
 * 单个模型配置项 = 模型名 + 模型参数。
 * 注册表中的每个条目地位相同，仅用于按模型名匹配参数。
 */
export interface ModelConfig extends ModelParams {
  /** 模型名称（用于匹配 settings.json 中的 model 字段） */
  name: string;
}

/**
 * LLM API 协议类型（下放到模型级配置）：
 * - 'Responses'  OpenAI Responses API      POST {baseURL}/v1/responses
 * - 'OpenAI'     OpenAI Chat Completions   POST {baseURL}/v1/chat/completions
 * - 'Anthropic'  Anthropic Messages API    POST {baseURL}/v1/messages
 * baseURL 已带版本段（`/v1`、智谱的 `/v4` 等）时不再补 `/v1`，见 `joinV1Path`。
 */
export type ApiType = 'Anthropic' | 'Responses' | 'OpenAI';

/**
 * 模型未显式配置协议时使用的默认协议。
 * 取 OpenAI Chat Completions：它是绝大多数服务商都兼容的接口，
 * 手动添加的模型默认走这里（自动获取的模型会探测后写入真实协议）。
 */
export const DEFAULT_API_TYPE: ApiType = 'OpenAI';

/**
 * 自动探测协议时的优先级由 llm/apiTypes 的协议注册表决定
 * （每个协议类自带 probePriority，数值越小越优先）。
 */

/** 把任意输入规范化为合法的 ApiType，非法值回退到 DEFAULT_API_TYPE */
export function normalizeApiType(value: unknown): ApiType {
  return value === 'Responses' || value === 'Anthropic' || value === 'OpenAI'
    ? value
    : DEFAULT_API_TYPE;
}

/**
 * settings.json 中 provider 级 modelConfigs 的单个模型配置。
 * context / output 可覆盖内置注册表；apiType 指定该模型使用的协议；
 * multimodal 为 false 时 Core 发送 LLM 请求前过滤全部图片内容。
 */
export interface ModelTokenLimits {
  context?: number;
  output?: number;
  /** 该模型使用的 API 协议（模型级，替代原先的 provider 级 apiType） */
  apiType?: ApiType;
  /** 该模型是否多模态（可携带图片）；缺省按开启解析 */
  multimodal?: boolean;
}

/** 模型多模态开关的默认值（唯一来源；快照解析与保存链路共用） */
export const DEFAULT_MODEL_MULTIMODAL = true;

/**
 * 解析某个模型最终生效的 API 协议：
 * modelConfigs[model].apiType → DEFAULT_API_TYPE（未配置时）。
 */
export function resolveApiTypeForModel(
  model: string | undefined,
  modelConfigs?: Record<string, ModelTokenLimits> | null,
): ApiType {
  const explicit = model ? modelConfigs?.[model]?.apiType : undefined;
  return explicit === undefined ? DEFAULT_API_TYPE : normalizeApiType(explicit);
}

/**
 * 模型列表响应里表示「上下文窗口」的字段，按优先级排列（specs/060 FR-002）。
 *
 * 各家口径不同：llama.cpp 系在 `meta.n_ctx`，多数 OpenAI 兼容网关用
 * `context_length` / `max_context_length`，vLLM 系用 `max_model_len`。
 * 顺序即「先信谁」——`meta.n_ctx` 是服务端本次实际加载的窗口，最贴近真实可用值。
 */
const MODEL_CONTEXT_FIELDS: ReadonlyArray<ReadonlyArray<string>> = [
  ['meta', 'n_ctx'],
  ['context_length'],
  ['max_model_len'],
  ['max_context_length'],
];

/**
 * 从模型列表响应的单个条目里读取上下文窗口。
 *
 * 只认真实可用的窗口，不认训练上下文：`meta.n_ctx_train` 是训练时的上限，
 * 服务端本次加载的窗口可能远小于它，用它会把限值高估（specs/060 FR-002）。
 *
 * 合法值 = 大于 0 的安全整数；`0` / 负数 / 小数 / 非数字一律视为「该字段不存在」，
 * 继续看下一个字段（不做四舍五入，也不把它当成 0 值写入）。
 *
 * @param entry 模型列表响应 `data[]` 里的单个原始条目（形态不受控）
 * @returns 上下文窗口 token 数；一个都取不到时返回 `null`
 */
export function readModelContextFromEntry(entry: unknown): number | null {
  if (!entry || typeof entry !== 'object' || Array.isArray(entry)) return null;
  for (const path of MODEL_CONTEXT_FIELDS) {
    let cursor: unknown = entry;
    for (const key of path) {
      if (!cursor || typeof cursor !== 'object' || Array.isArray(cursor)) {
        cursor = undefined;
        break;
      }
      cursor = (cursor as Record<string, unknown>)[key];
    }
    if (typeof cursor === 'number' && Number.isSafeInteger(cursor) && cursor > 0) {
      return cursor;
    }
  }
  return null;
}

/**
 * 探测到的上下文窗口 → 默认输出上限的比例（唯一来源）。
 *
 * 模型列表响应只报窗口大小、不报输出上限；注册表里的输出是给云模型标定的绝对值
 * 常量，本地小窗口模型（如 llama.cpp 的 `meta.n_ctx = 73728`）接进来后，输出会
 * 大于窗口——自动压缩按 `contextWindow - min(50K, 0.3 * maxOutputTokens)` 预留缓冲，
 * 错配会把可用输入压到窗口的一半以下（`docs/features/compaction.md` 第 2 节 FR-001）。
 */
export const PROBE_OUTPUT_RATIO = 0.15;

/**
 * 由探测到的上下文窗口推导默认输出上限：`floor(context * PROBE_OUTPUT_RATIO)`，下限 1。
 *
 * 派生逻辑只有这一份（铁律 5）：合并链（`normalizeModelTokenLimits`）只调用它，
 * 不各自重复算式。
 */
export function outputTokensFromContext(context: number): number {
  return Math.max(1, Math.floor(context * PROBE_OUTPUT_RATIO));
}

/**
 * 未命中 MODEL_CONFIGS 注册表时的兜底参数。
 *
 * 它不对应任何具体模型，也不是「默认模型」——默认模型由用户在
 * settings.json 的 llm.providers[].defaultModel 中配置；
 * 这里只是模型名无法匹配注册表条目时使用的一组保守限值。
 */
export const FALLBACK_MODEL_PARAMS: ModelParams = {
  contextWindow: 1024 * 1024,
  thinking_token_budget: 192 * 1024,
  maxOutputTokens: 128 * 1024,
  supportsThinking: true,
};

/**
 * 模型配置注册表
 * 按照模型名称匹配（精确匹配 + 子串匹配），所有条目地位相同。
 */
export const MODEL_CONFIGS: ModelConfig[] = [
  {
    name: 'deepseek-flash',
    contextWindow: 1024 * 1024,
    thinking_token_budget: 192 * 1024,
    maxOutputTokens: 384 * 1024,
    supportsThinking: true,
  },
  {
    name: 'deepseek-v4-flash',
    contextWindow: 1024 * 1024,
    thinking_token_budget: 192 * 1024,
    maxOutputTokens: 384 * 1024,
    supportsThinking: true,
  },
  {
    name: 'deepseek-v4-pro',
    contextWindow: 1024 * 1024,
    thinking_token_budget: 192 * 1024,
    maxOutputTokens: 384 * 1024,
    supportsThinking: true,
  },
];

/**
 * 根据模型名称查找匹配的配置
 * 匹配逻辑：先精确匹配注册表，其次子串匹配（模型名包含注册表 name）；
 * 未命中时使用 FALLBACK_MODEL_PARAMS 作为兜底参数。
 * 传入 modelConfigs 时，会用 provider 配置中的 context/output 覆盖结果。
 */
export function getModelConfig(
  modelName: string,
  modelConfigs?: Record<string, ModelTokenLimits>,
): ModelConfig {
  // 1. 精确匹配
  // 2. 子串匹配：模型名包含注册表中的 name（注册表 name 较短）
  const matched = modelName
    ? (MODEL_CONFIGS.find((cfg) => cfg.name === modelName)
      ?? MODEL_CONFIGS.find((cfg) => modelName.includes(cfg.name)))
    : undefined;

  const base: ModelParams = matched ?? FALLBACK_MODEL_PARAMS;

  // provider 级 modelConfigs 覆盖（只覆盖 context / output）
  const override = modelName ? modelConfigs?.[modelName] : undefined;
  const params: ModelParams = override
    ? {
        ...base,
        contextWindow: Number.isFinite(override.context) ? override.context! : base.contextWindow,
        maxOutputTokens: Number.isFinite(override.output) ? override.output! : base.maxOutputTokens,
      }
    : base;

  // name 放最后，避免 base（注册表条目）里的 name 覆盖匹配结果
  return { ...params, name: matched?.name ?? modelName ?? '' };
}

/**
 * 设置弹层的单模型限值覆盖（specs/013-model-settings-popup）。
 *
 * 键存在 = 用户在弹层里碰过该字段；数值（正数）= 显式值；`null` = 清空（回落注册表）。
 * 字段缺失 = 未碰过（走既有「已有值 > 注册表」合并）。
 */
export interface ModelLimitOverride {
  context?: number | null;
  output?: number | null;
}

/**
 * 单个模型的限值事实（自动获取回包用，specs/061 FR-001）。
 *
 * - `context` / `output`：**不含本次探测**的解析值，按「已有显式值 > 内置注册表 > 兜底」
 *   解析，与快照解析同源（`getModelConfig`）；
 * - `probed`：本次探测派生出的限值对（窗口 + 按窗口派生的输出上限）；该模型本次没取到
 *   窗口时为 `null`——「没有」用 `null` 表达，不用可选成员（铁律 4.2）。
 */
export interface ModelLimitFacts {
  context: number;
  output: number;
  probed: { context: number; output: number } | null;
}

/**
 * 解析一批模型的限值事实（自动获取回包的组装处调用，specs/061 FR-001）。
 *
 * 解析只此一处：解析值走 `getModelConfig`（注册表匹配 + 已有显式值覆盖），派生值走
 * `outputTokensFromContext`（比例常量 `PROBE_OUTPUT_RATIO`）。面板直接消费结果，不做
 * 模型名匹配与限值推导（`docs/hosts/webview-facts.md` 第 7 节第 4 条）。
 *
 * @param models 本次回包的模型列表（调用方负责去重）
 * @param existing 该 provider 在 `settings.json` 里的 `modelConfigs`（缺省 = 新服务商）
 * @param probeContexts 本次模型列表响应里取到的上下文窗口（缺省 = 本次没取到）
 */
export function resolveModelLimitFacts(
  models: string[],
  existing?: Record<string, ModelTokenLimits> | null,
  probeContexts?: Record<string, number> | null,
): Record<string, ModelLimitFacts> {
  const out: Record<string, ModelLimitFacts> = {};
  for (const rawModel of models) {
    const model = typeof rawModel === 'string' ? rawModel.trim() : '';
    if (!model || out[model]) continue;
    const resolved = getModelConfig(model, existing ?? undefined);
    const probeContext = probeContexts?.[model];
    out[model] = {
      context: resolved.contextWindow,
      output: resolved.maxOutputTokens,
      probed: typeof probeContext === 'number' && Number.isSafeInteger(probeContext) && probeContext > 0
        ? { context: probeContext, output: outputTokensFromContext(probeContext) }
        : null,
    };
  }
  return out;
}

/**
 * 规范化 provider 的模型配置（保存设置时使用）。
 *
 * - 已有且合法的 context/output/apiType/multimodal 保留，不做覆盖；
 * - 缺失的 context/output 从内置 MODEL_CONFIGS 注册表按模型名匹配补齐，
 *   匹配不到时回退到 FALLBACK_MODEL_PARAMS；
 * - apiType 不会被自动填默认值，只来自 apiTypeOverrides（设置面板）或已有值，
 *   保证「未探测过协议」的模型在下次自动获取时仍会被探测；
 * - multimodal 按 multimodalOverrides（设置面板）> 已有值 > 默认开启写入；
 * - context/output 按 limitOverrides（设置弹层显式值，specs/013 / specs/061）> 已有值 >
 *   注册表写入；override 为 `null`（清空）时跳过已有值直接取注册表——与「从未设置」的
 *   模型保存后写入的注册表数字逐字节同态；
 * - 探测到的上下文窗口不在这里参与合并（specs/061 FR-004）：它在自动获取的回包里就被写进
 *   弹层显式值（`resolveModelLimitFacts` 的 `probed`），保存时与用户手填的值同一条路径。
 *   合并链因此只有一条，不存在「探测值压过用户刚改的值」的情形；
 * - existing 中不在本次 models 列表里的历史条目也会保留（避免误删用户自定义限值）。
 */
export function normalizeModelTokenLimits(
  models: string[],
  existing?: Record<string, ModelTokenLimits> | null,
  apiTypeOverrides?: Record<string, ApiType> | null,
  multimodalOverrides?: Record<string, boolean> | null,
  limitOverrides?: Record<string, ModelLimitOverride | null> | null,
): Record<string, ModelTokenLimits> {
  const result: Record<string, ModelTokenLimits> = {};
  // 只有正数才视为「已存在」的限值，0/负数/非数字都按缺失处理
  const isValidLimit = (value: unknown): value is number =>
    typeof value === 'number' && Number.isFinite(value) && value > 0;

  // 1. 保留已有且合法的条目（含不在本次模型列表中的历史条目）
  for (const [model, limits] of Object.entries(existing || {})) {
    if (!limits || typeof limits !== 'object') continue;
    const entry: ModelTokenLimits = {};
    if (isValidLimit(limits.context)) entry.context = limits.context;
    if (isValidLimit(limits.output)) entry.output = limits.output;
    if (limits.apiType !== undefined) entry.apiType = normalizeApiType(limits.apiType);
    if (typeof limits.multimodal === 'boolean') entry.multimodal = limits.multimodal;
    if (
      entry.context !== undefined || entry.output !== undefined
      || entry.apiType !== undefined || entry.multimodal !== undefined
    ) {
      result[model] = entry;
    }
  }

  // 2. 为 models 列表中的每个模型补齐缺失的 context/output
  // apiType 只接受显式来源（面板传值 > 已有值），不会自动填充默认值：
  // 未配置 apiType 的模型需要由「自动获取」探测后写入，否则探测会被跳过。
  // multimodal 多一级兜底：面板未传且已有值缺失时按默认开启写入。
  for (const rawModel of models) {
    const model = typeof rawModel === 'string' ? rawModel.trim() : '';
    if (!model) continue;
    const fallback = getModelConfig(model);
    const current = result[model] || {};
    // context/output 三级合并（specs/013）：弹层显式值 > 已有值 > 注册表；
    // 弹层 `null`（清空）跳过已有值直接取注册表。
    const limitOverride = limitOverrides?.[model];
    const resolveLimit = (
      override: number | null | undefined,
      existingValue: number | undefined,
      registryValue: number,
    ): number => {
      if (override === null) return registryValue;
      if (isValidLimit(override)) return override;
      return isValidLimit(existingValue) ? existingValue : registryValue;
    };
    const entry: ModelTokenLimits = {
      context: resolveLimit(limitOverride?.context, current.context, fallback.contextWindow),
      output: resolveLimit(limitOverride?.output, current.output, fallback.maxOutputTokens),
    };
    const overrideType = apiTypeOverrides?.[model];
    if (overrideType !== undefined) {
      entry.apiType = normalizeApiType(overrideType);
    } else if (current.apiType !== undefined) {
      entry.apiType = current.apiType;
    }
    const overrideMultimodal = multimodalOverrides?.[model];
    if (typeof overrideMultimodal === 'boolean') {
      entry.multimodal = overrideMultimodal;
    } else if (typeof current.multimodal === 'boolean') {
      entry.multimodal = current.multimodal;
    } else {
      entry.multimodal = DEFAULT_MODEL_MULTIMODAL;
    }
    result[model] = entry;
  }

  return result;
}
