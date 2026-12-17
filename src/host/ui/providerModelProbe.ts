/**
 * src/host/ui/providerModelProbe.ts - 服务商模型目录与上下文窗口拉取
 *
 * 两个入口对应 webview 的两条消息：`requestModels`（主界面模型菜单的数据源，只读
 * settings.json）、`fetchProviderModels`（设置页「自动获取模型」：拉列表并在同一次
 * 响应里顺路取回上下文窗口与限值事实）。协议不做自动探测，未显式配置的模型默认
 * Completion（OpenAI Chat Completions）。
 *
 * 日志前缀沿用 `[WebviewMessageHandler]`：这块逻辑从消息处理器整块搬来，改前缀会让
 * 既有日志检索口径失效。
 */
import type { UIHost } from '../UIHost.js';
import { fetch as undiciFetch } from 'undici';
import { getProbeDispatcher } from '../../shared/llm/httpDispatcher.js';
import { joinV1Path } from '../../shared/llm/urlJoin.js';
import type { ModelTokenLimits } from '../../shared/utils/modelConfig.js';
import { readModelContextFromEntry, resolveModelLimitFacts } from '../../shared/utils/modelConfig.js';
import { providerKeyFromBaseURL } from '../../shared/utils/providerKey.js';
import { getSettingsStore } from '../SettingsStore.js';
import type { WebviewToHostMessage } from '../webviewMessages.js';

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
   * （`fetchProviderModels`），不参与菜单排序。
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

  /**
   * 处理设置页的「自动获取模型」请求：拉取模型列表，并顺路取回上下文窗口。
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
    if (!baseURL || !apiKey) {
      this.host.sendToWebview({
        type: 'providerModelsFetched',
        models: [], modelContexts: {}, modelLimits: {},
      });
      return;
    }
    try {
      this.log(`[WebviewMessageHandler] Fetching provider models from ${baseURL}`);
      const { models, modelContexts } = await this.fetchModelsFromProvider(baseURL, apiKey);
      // 限值事实在宿主侧解析：注册表匹配与已有显式值的合并由快照同源的纯函数完成
      // （specs/061 FR-001 / FR-005），面板只消费结果
      const modelLimits = resolveModelLimitFacts(models, this.storedModelConfigsOf(baseURL), modelContexts);
      this.log(`[WebviewMessageHandler] Fetched ${models.length} models, ${Object.keys(modelContexts).length} with context size`);
      this.host.sendToWebview({ type: 'providerModelsFetched', models, modelContexts, modelLimits });
    } catch (err: any) {
      this.log(`[WebviewMessageHandler] Failed to fetch provider models: ${err.message}`);
      this.host.sendToWebview({
        type: 'providerModelsFetched',
        models: [], modelContexts: {}, modelLimits: {},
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

}
