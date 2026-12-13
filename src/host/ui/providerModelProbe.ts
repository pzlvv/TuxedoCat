/**
 * src/host/ui/providerModelProbe.ts - 服务商模型目录与协议探测
 *
 * 三个入口对应 webview 的三条消息：`requestModels`（主界面模型菜单的数据源，只读
 * settings.json）、`fetchProviderModels`（设置页「自动获取模型」阶段一：拉列表并顺路
 * 取回上下文窗口与限值事实）、`detectProviderModelApiTypes`（阶段二：用户确认后才真正
 * 发探测请求）。协议探测的规则本体在 `src/shared/llm/apiTypes/`，这里只负责并发发起、
 * 按优先级等待、限流退避重试。
 *
 * 日志前缀沿用 `[WebviewMessageHandler]`：这块逻辑从消息处理器整块搬来，改前缀会让
 * 既有日志检索口径失效。
 */
import type { UIHost } from '../UIHost.js';
import { fetch as undiciFetch } from 'undici';
import { getProbeDispatcher } from '../../shared/llm/httpDispatcher.js';
import { joinV1Path } from '../../shared/llm/urlJoin.js';
import {
  apiTypeRegistry,
  type ApiTypeDefinition,
  type ApiTypeProbeRequest,
  type ProbeVerdict,
} from '../../shared/llm/apiTypes/index.js';
import type { ApiType, ModelLimitFacts, ModelTokenLimits } from '../../shared/utils/modelConfig.js';
import { readModelContextFromEntry, resolveModelLimitFacts } from '../../shared/utils/modelConfig.js';
import { providerKeyFromBaseURL } from '../../shared/utils/providerKey.js';
import { getSettingsStore } from '../SettingsStore.js';
import type { WebviewToHostMessage } from '../webviewMessages.js';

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

export class ProviderModelProbe {
  private host: UIHost;

  constructor(deps: { host: UIHost }) {
    this.host = deps.host;
  }

  private log(...args: unknown[]): void {
    this.host.log(...args);
  }

  /**
   * 主界面模型菜单的数据源：只读 `settings.json`，不访问网关。
   *
   * 菜单顺序即 `settings.json` 中 `llm.providers` 的书写顺序与各 provider `models`
   * 数组的书写顺序；网关的最新模型列表只在设置面板里按需拉取
   * （`fetchProviderModels` / `detectProviderModelApiTypes`），不参与菜单排序。
   */
  requestModels(): void {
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
  async fetchProviderModels(message: Extract<WebviewToHostMessage, { type: 'fetchProviderModels' }>): Promise<void> {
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
  async detectProviderModelApiTypes(message: Extract<WebviewToHostMessage, { type: 'detectProviderModelApiTypes' }>): Promise<void> {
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
}
