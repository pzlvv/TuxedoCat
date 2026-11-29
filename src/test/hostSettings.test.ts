/**
 * 单测：宿主侧配置读取与保存（`docs/architecture/core-ui-separation.md` 第 4 节）。
 *
 * 覆盖四块：
 * - `settingsRead`：面板载荷、默认值、模型身份校验与回落；
 * - `applyLlmConfigSave`：设置面板整段 mutation（provider 表 / `modelConfigs` 补齐 /
 *   顶层默认值 / MCP 默认启用列表）；
 * - `SettingsStore.subscribe`：写盘后重新解析快照并通知（宿主据此重推快照）；
 * - `SettingsStore` 的写保护：读不出来就拒绝覆盖、内容未变不落盘、写入原子；
 * - 就绪门禁：Core 收到 `hostEnvironmentProvided` 之前拒绝其它 `UiEvent`，
 *   收到后发 `coreReady`。
 *
 * 运行方式：npm run test:all -- hostSettings
 */

import * as fs from 'fs';
import * as path from 'path';
import { createChecker, runTests } from './helpers/harness';
import { makeTempDir } from './helpers/fixtures';
import { resolveSettingsSnapshot } from '../shared/settingsSnapshot';
import { SettingsStore } from '../host/SettingsStore';
import { applyLlmConfigSave } from '../host/llmConfigSave';
import { getModelConfig } from '../shared/utils/modelConfig';
import {
  readActiveModelRef,
  readDefaultAgentMode,
  readDefaultThinkingEffort,
  readDefaultWebSearch,
  readHasActiveProviderSetting,
  readLlmConfigPanelPayload,
  resolveModelRef,
} from '../host/settingsRead';

/** 一份可用的 provider 配置（宿主侧写进 settings.json 的形态） */
function rawSettings(): Record<string, unknown> {
  return {
    llm: {
      activeProvider: 'api.deepseek.com',
      webSearch: true,
      thinking_effort: 'high',
      providers: {
        'api.deepseek.com': {
          baseURL: 'https://api.deepseek.com',
          apiKey: 'sk-deepseek',
          models: ['deepseek-chat'],
        },
        'openrouter.ai': {
          baseURL: 'https://openrouter.ai/api/v1',
          apiKey: 'sk-or',
          models: ['a/one', 'b/two'],
          defaultModel: 'b/two',
        },
      },
    },
    defaultAgentMode: 'risk',
    mcp: { enabled: [] },
  };
}

runTests('hostSettings', async () => {
  const { check, finish } = createChecker();

  // ==================== 宿主侧配置读取 ====================

  const snapshot = resolveSettingsSnapshot(rawSettings());
  check('默认思考强度来自快照', readDefaultThinkingEffort(snapshot) === 'high');
  check('默认工作模式来自快照', readDefaultAgentMode(snapshot) === 'risk');
  check('默认联网搜索来自快照', readDefaultWebSearch(snapshot) === true);
  check('已配置 activeProvider', readHasActiveProviderSetting(snapshot));

  const activeRef = readActiveModelRef(snapshot);
  check(
    'active 模型身份 = activeProvider + 其默认模型',
    activeRef?.provider === 'api.deepseek.com' && activeRef.model === 'deepseek-chat',
  );

  const panel = readLlmConfigPanelPayload(snapshot);
  check('面板载荷带上 activeProvider', panel.activeProvider === 'api.deepseek.com');
  check('面板载荷列出全部可用 provider', panel.providers.length === 2);
  check(
    '面板载荷的默认模型取 active provider',
    panel.defaultModel === 'deepseek-chat' && panel.apiKey === 'sk-deepseek',
  );

  // 各模型的限值与协议随载荷下发：面板只显示，不自己推断
  // （`docs/hosts/webview-facts.md` 第 6 节）。
  const deepseekInfo = panel.providers.find((p) => p.key === 'api.deepseek.com');
  check('面板载荷带 provider 的 modelConfigs', !!deepseekInfo?.modelConfigs);
  check(
    'modelConfigs 覆盖该 provider 的全部模型',
    Object.keys(deepseekInfo?.modelConfigs ?? {}).includes('deepseek-chat'),
  );
  check(
    'modelConfigs 的 apiType 是已解析的合法协议',
    ['Responses', 'OpenAI', 'Anthropic'].includes(deepseekInfo?.modelConfigs['deepseek-chat']?.apiType ?? ''),
  );
  check(
    'modelConfigs 带已解析的 context / output',
    (deepseekInfo?.modelConfigs['deepseek-chat']?.context ?? 0) > 0
      && (deepseekInfo?.modelConfigs['deepseek-chat']?.output ?? 0) > 0,
  );
  check(
    'modelConfigs 带已解析的多模态开关',
    typeof deepseekInfo?.modelConfigs['deepseek-chat']?.multimodal === 'boolean',
  );

  // 未配置 activeProvider 时按「未配置」处理
  const unconfigured = resolveSettingsSnapshot({});
  check('未配置时没有 active 模型身份', readActiveModelRef(unconfigured) === undefined);
  check('未配置时 readHasActiveProviderSetting 为 false', !readHasActiveProviderSetting(unconfigured));
  check('未配置时面板回落 DeepSeek 地址', readLlmConfigPanelPayload(unconfigured).baseURL.includes('api.deepseek.com'));

  // ==================== 模型身份校验与回落 ====================

  check(
    '身份合法：原样返回',
    (() => {
      const r = resolveModelRef(snapshot, { provider: 'openrouter.ai', model: 'a/one' });
      return r?.provider === 'openrouter.ai' && r.model === 'a/one';
    })(),
  );
  check(
    '模型不在 provider 列表：回落该 provider 的默认模型',
    (() => {
      const r = resolveModelRef(snapshot, { provider: 'openrouter.ai', model: 'gone' });
      return r?.provider === 'openrouter.ai' && r.model === 'b/two';
    })(),
  );
  check(
    'provider 已移除：回落 active provider 的默认模型',
    (() => {
      const r = resolveModelRef(snapshot, { provider: 'removed.example', model: 'x' });
      return r?.provider === 'api.deepseek.com' && r.model === 'deepseek-chat';
    })(),
  );
  check(
    '未记录身份：取 active provider 的默认模型',
    (() => {
      const r = resolveModelRef(snapshot, undefined);
      return r?.provider === 'api.deepseek.com' && r.model === 'deepseek-chat';
    })(),
  );
  check('没有任何可用 provider：返回 undefined', resolveModelRef(unconfigured, undefined) === undefined);
  check(
    '没有任何可用 provider：即使记录了身份也返回 undefined',
    resolveModelRef(unconfigured, { provider: 'x', model: 'y' }) === undefined,
  );
  check(
    'provider 存在但模型列表为空：保留 provider 与原模型',
    (() => {
      const s = resolveSettingsSnapshot({
        llm: {
          activeProvider: 'p',
          providers: { p: { baseURL: 'https://p', apiKey: 'k', models: [] } },
        },
      });
      const r = resolveModelRef(s, { provider: 'p', model: '' });
      return r?.provider === 'p' && r.model === '';
    })(),
  );

  // ==================== 保存 mutation ====================

  // 普通保存：只写顶层默认值，不碰 provider 表
  {
    const cfg: Record<string, any> = rawSettings();
    applyLlmConfigSave(cfg, {
      webSearch: false,
      thinkingEffort: 'low',
      defaultAgentMode: 'auto',
    });
    check('普通保存写入 webSearch', cfg.llm.webSearch === false);
    check('普通保存写入 thinking_effort', cfg.llm.thinking_effort === 'low');
    check('普通保存写入 defaultAgentMode', cfg.defaultAgentMode === 'auto');
    check('普通保存不动 provider 表', Object.keys(cfg.llm.providers).length === 2);
    check('普通保存不动 activeProvider', cfg.llm.activeProvider === 'api.deepseek.com');
  }

  // 同值不重写：避免每次保存都覆盖一遍预设字段
  {
    const cfg: Record<string, any> = rawSettings();
    applyLlmConfigSave(cfg, { thinkingEffort: 'high', webSearch: true, defaultAgentMode: 'risk' });
    check('同值不重写 thinking_effort', cfg.llm.thinking_effort === 'high');
    check('同值不重写 webSearch', cfg.llm.webSearch === true);
  }

  // provider 保存：按 baseURL 的主机与端口建键、trim、去重、补 modelConfigs
  {
    const cfg: Record<string, any> = {
      llm: {
        providers: {
          'api.deepseek.com': {
            baseURL: 'https://api.deepseek.com',
            apiKey: 'sk-old',
            models: ['deepseek-chat'],
            // 用户手填的限值必须保留
            modelConfigs: { 'deepseek-chat': { context: 12345, output: 678 } },
          },
        },
      },
    };
    applyLlmConfigSave(cfg, {
      saveProviders: true,
      activeProvider: 'openrouter.ai',
      providers: [
        { baseURL: '  https://api.deepseek.com  ', apiKey: '  sk-new  ', models: [' deepseek-chat ', 'deepseek-chat'] },
        { baseURL: 'https://openrouter.ai/api/v1', apiKey: 'sk-or', models: ['a/one'], defaultModel: ' a/one ' },
        // 缺 apiKey 的条目整条跳过
        { baseURL: 'https://skipped.example', models: ['m'] },
      ],
    });
    check('provider 键取 baseURL 的主机', !!cfg.llm.providers['api.deepseek.com']);
    check('provider 条目去掉路径建键', !!cfg.llm.providers['openrouter.ai']);
    check('缺 apiKey 的 provider 被跳过', !cfg.llm.providers['skipped.example']);
    check('baseURL / apiKey 被 trim', cfg.llm.providers['api.deepseek.com'].apiKey === 'sk-new');
    check(
      '模型列表 trim 并去重',
      JSON.stringify(cfg.llm.providers['api.deepseek.com'].models) === JSON.stringify(['deepseek-chat']),
    );
    check(
      '用户手填的 context/output 限值被保留',
      cfg.llm.providers['api.deepseek.com'].modelConfigs['deepseek-chat'].context === 12345
        && cfg.llm.providers['api.deepseek.com'].modelConfigs['deepseek-chat'].output === 678,
    );
    check(
      '新 provider 的模型限值从注册表补齐',
      cfg.llm.providers['openrouter.ai'].modelConfigs['a/one'].context > 0,
    );
    check('defaultModel 被 trim 后写入', cfg.llm.providers['openrouter.ai'].defaultModel === 'a/one');
    check('activeProvider 取面板选择', cfg.llm.activeProvider === 'openrouter.ai');
  }

  // 同主机不同端口 = 两个服务商：键不冲突、条目不互相覆盖
  {
    const cfg: Record<string, any> = { llm: { providers: {} } };
    applyLlmConfigSave(cfg, {
      saveProviders: true,
      activeProvider: '127.0.0.1:11435',
      providers: [
        { baseURL: 'http://127.0.0.1:11434/v1', apiKey: 'sk-a', models: ['qwen2:7b'] },
        { baseURL: 'http://127.0.0.1:11435/v1', apiKey: 'sk-b', models: ['llama3:8b'] },
      ],
    });
    check(
      '同主机不同端口各建一键',
      !!cfg.llm.providers['127.0.0.1:11434'] && !!cfg.llm.providers['127.0.0.1:11435'],
    );
    check(
      '两条 provider 的模型列表都保住（不按主机合并覆盖）',
      cfg.llm.providers['127.0.0.1:11434'].models[0] === 'qwen2:7b'
        && cfg.llm.providers['127.0.0.1:11435'].models[0] === 'llama3:8b',
    );
    check('activeProvider 落在选中的那个端口', cfg.llm.activeProvider === '127.0.0.1:11435');
  }

  // 磁盘上还是旧口径的键（只取主机名）：换键时用户手填的限值必须跟着走
  {
    const cfg: Record<string, any> = {
      llm: {
        providers: {
          '127.0.0.1': {
            baseURL: 'http://127.0.0.1:11434/v1',
            apiKey: 'sk-a',
            models: ['qwen2:7b'],
            modelConfigs: { 'qwen2:7b': { context: 32768, output: 4096 } },
          },
        },
      },
    };
    applyLlmConfigSave(cfg, {
      saveProviders: true,
      activeProvider: '127.0.0.1:11434',
      providers: [{ baseURL: 'http://127.0.0.1:11434/v1', apiKey: 'sk-a', models: ['qwen2:7b'] }],
    });
    check('旧口径键按当前规则重建', !!cfg.llm.providers['127.0.0.1:11434']);
    check(
      '换键不丢用户手填的 context/output',
      cfg.llm.providers['127.0.0.1:11434'].modelConfigs['qwen2:7b'].context === 32768
        && cfg.llm.providers['127.0.0.1:11434'].modelConfigs['qwen2:7b'].output === 4096,
    );
  }

  // activeProvider 指向不存在的 provider：回落第一个
  {
    const cfg: Record<string, any> = { llm: {} };
    applyLlmConfigSave(cfg, {
      saveProviders: true,
      activeProvider: 'nope.example',
      providers: [{ baseURL: 'https://a.example', apiKey: 'k', models: [] }],
    });
    check('activeProvider 非法时回落第一个 provider', cfg.llm.activeProvider === 'a.example');
  }

  // 面板传了模型 -> 协议映射：写进 modelConfigs.apiType
  {
    const cfg: Record<string, any> = { llm: {} };
    applyLlmConfigSave(cfg, {
      saveProviders: true,
      providers: [{
        baseURL: 'https://a.example',
        apiKey: 'k',
        models: ['m'],
        modelApiTypes: { m: 'Responses', other: 'bogus' },
      }],
    });
    check('面板的协议映射写进 modelConfigs', cfg.llm.providers['a.example'].modelConfigs.m.apiType === 'Responses');
    check('非法的协议值被忽略', cfg.llm.providers['a.example'].modelConfigs.other === undefined);
  }

  // 面板传了模型 -> 多模态映射：写进 modelConfigs.multimodal；缺项按已有值/默认合并
  {
    const cfg: Record<string, any> = {
      llm: {
        providers: {
          'a.example': {
            baseURL: 'https://a.example',
            apiKey: 'k',
            models: ['kept'],
            modelConfigs: {
              kept: { multimodal: false, context: 111 },
              legacy: { multimodal: false },
            },
          },
        },
      },
    };
    applyLlmConfigSave(cfg, {
      saveProviders: true,
      providers: [{
        baseURL: 'https://a.example',
        apiKey: 'k',
        models: ['on', 'off', 'kept', 'defaulted'],
        modelMultimodal: { on: true, off: false, bogus: 'yes' },
      }],
    });
    const configs = cfg.llm.providers['a.example'].modelConfigs;
    check(
      '面板的多模态勾选写进 modelConfigs',
      configs.on.multimodal === true && configs.off.multimodal === false,
    );
    check('非布尔的多模态值被忽略', configs.bogus === undefined);
    check('未在映射中的模型保留已有 multimodal', configs.kept.multimodal === false);
    check('已有 context 不被多模态合并破坏', configs.kept.context === 111);
    check('不在本次模型列表的历史条目保留', configs.legacy.multimodal === false);
    check('映射缺项且无已有值时按默认开启', configs.defaulted.multimodal === true);
  }

  // 面板弹层的限值覆盖（specs/013）：显式值 > 已有值 > 注册表；null = 清空回落注册表
  {
    const cfg: Record<string, any> = {
      llm: {
        providers: {
          'a.example': {
            baseURL: 'https://a.example',
            apiKey: 'k',
            models: ['m', 'untouched'],
            modelConfigs: {
              m: { context: 111, output: 222 },
              untouched: { context: 333, output: 444 },
            },
          },
        },
      },
    };
    applyLlmConfigSave(cfg, {
      saveProviders: true,
      providers: [{
        baseURL: 'https://a.example',
        apiKey: 'k',
        models: ['m', 'deepseek-flash', 'untouched', 'bogus'],
        modelLimits: {
          m: { context: 200000, output: 8000 },
          'deepseek-flash': { context: null, output: null },
          untouched: {},
          bogus: { context: -5, output: 'abc' },
        },
      }],
    });
    const configs = cfg.llm.providers['a.example'].modelConfigs;
    check('弹层显式限值胜过已有值', configs.m.context === 200000 && configs.m.output === 8000);
    check(
      '清空回落注册表（与从未设置同态）',
      configs['deepseek-flash'].context === getModelConfig('deepseek-flash').contextWindow
        && configs['deepseek-flash'].output === getModelConfig('deepseek-flash').maxOutputTokens,
    );
    check('未碰字段保留已有值', configs.untouched.context === 333 && configs.untouched.output === 444);
    check(
      '非法限值字段被丢弃（按注册表处理）',
      configs.bogus.context === getModelConfig('bogus').contextWindow
        && configs.bogus.output === getModelConfig('bogus').maxOutputTokens,
    );
  }

  // 自动获取的探测值（specs/060）：取到就覆盖、取不到则既有值不动
  {
    const cfg: Record<string, any> = {
      llm: {
        providers: {
          'a.example': {
            baseURL: 'https://a.example',
            apiKey: 'k',
            models: ['existing', 'probed-over-popup', 'probed-over-clear', 'probe-absent'],
            modelConfigs: {
              existing: { context: 1024000, output: 8192 },
              'probed-over-popup': { context: 500, output: 8192 },
              'probed-over-clear': { context: 500, output: 8192 },
              // 探测映射里没有它 → 既有值不动
              'probe-absent': { context: 200000, output: 8192 },
            },
          },
        },
      },
    };
    applyLlmConfigSave(cfg, {
      saveProviders: true,
      providers: [{
        baseURL: 'https://a.example',
        apiKey: 'k',
        models: ['existing', 'probed-over-popup', 'probed-over-clear', 'probe-absent', 'no-existing-no-probe'],
        modelApiTypes: { existing: 'OpenAI' },
        modelLimits: {
          // 弹层显式值被探测值覆盖（AC-11 / AC-20）
          'probed-over-popup': { context: 200000, output: 9000 },
          // 弹层清空也被探测值覆盖（AC-12 / AC-20）
          'probed-over-clear': { context: null, output: null },
        },
        modelContexts: {
          existing: 73728,
          'probed-over-popup': 73728,
          'probed-over-clear': 73728,
          // 非法探测值按「没取到」处理
          'probe-absent': -1,
        },
      }],
    });
    const configs = cfg.llm.providers['a.example'].modelConfigs;
    check('AC-10 探测值覆盖 settings.json 已有 context', configs.existing.context === 73728);
    check('AC-11 探测值覆盖弹层显式值', configs['probed-over-popup'].context === 73728);
    check('AC-12 探测值覆盖弹层清空', configs['probed-over-clear'].context === 73728);
    check('AC-15 无候选时既有值不动', configs['probe-absent'].context === 200000);
    check(
      'AC-16 无候选且无既有值时回落注册表',
      configs['no-existing-no-probe'].context === getModelConfig('no-existing-no-probe').contextWindow,
    );
    // output 与 context 同级跟随探测值：floor(73728 * 0.15) = 11059。
    // 三个探测命中的模型都压过既有 output（8192），弹层显式值与清空同样被覆盖。
    check(
      'AC-14 探测值只动 context / output，不动 apiType',
      configs.existing.apiType === 'OpenAI' && configs.existing.output === 11059,
    );
    check(
      'AC-20 弹层显式值与清空都被派生的 output 覆盖',
      configs['probed-over-popup'].output === 11059 && configs['probed-over-clear'].output === 11059,
    );
    check(
      'AC-21 无候选时 output 不动（既有值 8192）',
      configs['probe-absent'].output === 8192,
    );
    check(
      'AC-22 无候选且无既有值时 output 回落注册表',
      configs['no-existing-no-probe'].output === getModelConfig('no-existing-no-probe').maxOutputTokens,
    );
    // 落盘 → 快照：Core 侧的 `modelLimits` 拿到的就是这对数（压缩阈值与请求钳制都读它）
    const snapshotLimits = resolveSettingsSnapshot(cfg).llm.providers['a.example'].modelLimits;
    check(
      'AC-25 派生的 output 随快照下发（context 73728 / output 11059）',
      snapshotLimits.existing.context === 73728 && snapshotLimits.existing.output === 11059,
    );
  }

  // output 跟随探测值的取整与下限（`outputTokensFromContext`）
  {
    const cfg: Record<string, any> = {
      llm: {
        providers: {
          'a.example': {
            baseURL: 'https://a.example',
            apiKey: 'k',
            models: ['odd', 'tiny'],
            modelConfigs: { odd: { context: 1, output: 1 }, tiny: { context: 1, output: 1 } },
          },
        },
      },
    };
    applyLlmConfigSave(cfg, {
      saveProviders: true,
      providers: [{
        baseURL: 'https://a.example',
        apiKey: 'k',
        models: ['odd', 'tiny'],
        modelContexts: { odd: 8192, tiny: 3 },
      }],
    });
    const configs = cfg.llm.providers['a.example'].modelConfigs;
    // 8192 * 0.15 = 1228.8 → 向下取整，不做四舍五入
    check('AC-23 output 向下取整', configs.odd.context === 8192 && configs.odd.output === 1228);
    // 3 * 0.15 = 0.45 → 下限 1（Core 侧 max_tokens 必须为正）
    check('AC-24 output 下限为 1', configs.tiny.context === 3 && configs.tiny.output === 1);
  }

  // 未勾选 context（不传 modelContexts）：既有值原样保留（AC-17）
  {
    const cfg: Record<string, any> = {
      llm: {
        providers: {
          'a.example': {
            baseURL: 'https://a.example',
            apiKey: 'k',
            models: ['m'],
            modelConfigs: { m: { context: 200000, output: 8192 } },
          },
        },
      },
    };
    applyLlmConfigSave(cfg, {
      saveProviders: true,
      providers: [{ baseURL: 'https://a.example', apiKey: 'k', models: ['m'] }],
    });
    check('AC-17 未勾选时不传探测值，既有 context 不动', cfg.llm.providers['a.example'].modelConfigs.m.context === 200000);
  }

  // 逐字节一致（AC-19）：候选全空时，落盘与「从未探测」的路径完全相同
  {
    const withEmptyProbe: Record<string, any> = {
      llm: {
        providers: {
          'a.example': {
            baseURL: 'https://a.example',
            apiKey: 'k',
            models: ['m', 'deepseek-flash'],
            modelConfigs: { m: { context: 200000, output: 8192 } },
          },
        },
      },
    };
    const withoutProbe: Record<string, any> = JSON.parse(JSON.stringify(withEmptyProbe));
    applyLlmConfigSave(withEmptyProbe, {
      saveProviders: true,
      providers: [{
        baseURL: 'https://a.example',
        apiKey: 'k',
        models: ['m', 'deepseek-flash'],
        modelContexts: {},
      }],
    });
    applyLlmConfigSave(withoutProbe, {
      saveProviders: true,
      providers: [{ baseURL: 'https://a.example', apiKey: 'k', models: ['m', 'deepseek-flash'] }],
    });
    check(
      'AC-19 空候选落盘与不传探测值逐字节一致',
      JSON.stringify(withEmptyProbe.llm.providers['a.example'].modelConfigs)
        === JSON.stringify(withoutProbe.llm.providers['a.example'].modelConfigs),
    );
  }

  // uiLanguage：只有 UI 消费，不进快照
  {
    const cfg: Record<string, any> = {};
    applyLlmConfigSave(cfg, { language: 'zh' });
    check('显式语言写入 uiLanguage', cfg.uiLanguage === 'zh');
    applyLlmConfigSave(cfg, { language: 'auto' });
    check('auto 删除 uiLanguage（回落默认）', cfg.uiLanguage === undefined);
    applyLlmConfigSave(cfg, { language: 'fr' });
    check('非法语言不写入', cfg.uiLanguage === undefined);
  }

  // uiFontSize：只有 UI 消费，不进快照
  {
    const cfg: Record<string, any> = {};
    applyLlmConfigSave(cfg, { fontSize: 'large' });
    check('显式字号写入 uiFontSize', cfg.uiFontSize === 'large');
    applyLlmConfigSave(cfg, { fontSize: 'xlarge' });
    check('特大字号写入 uiFontSize', cfg.uiFontSize === 'xlarge');
    applyLlmConfigSave(cfg, { fontSize: 'medium' });
    check('medium 删除 uiFontSize（回落默认）', cfg.uiFontSize === undefined);
    applyLlmConfigSave(cfg, { fontSize: 'huge' });
    check('非法字号不写入', cfg.uiFontSize === undefined);
  }

  // SettingsStore 读字号：缺省与非法取值都回落到 medium
  {
    const dir = makeTempDir('host-settings-font-size');
    const settingsPath = path.join(dir, 'settings.json');
    fs.writeFileSync(settingsPath, JSON.stringify({ uiFontSize: 'xlarge' }, null, 2), 'utf8');
    const store = new SettingsStore({ configDir: dir });
    store.loadSync();
    check('读盘读到显式字号', store.readUiFontSize() === 'xlarge');

    fs.writeFileSync(settingsPath, JSON.stringify({ uiFontSize: 'huge' }, null, 2), 'utf8');
    const store2 = new SettingsStore({ configDir: dir });
    store2.loadSync();
    check('非法字号回落到 medium', store2.readUiFontSize() === 'medium');

    fs.writeFileSync(settingsPath, JSON.stringify({}, null, 2), 'utf8');
    const store3 = new SettingsStore({ configDir: dir });
    store3.loadSync();
    check('缺省字号为 medium', store3.readUiFontSize() === 'medium');
  }

  // MCP 默认启用列表
  {
    const cfg: Record<string, any> = { mcp: { enabled: ['old'], other: 1 }, x: 2 };
    applyLlmConfigSave(cfg, { mcpServers: ['a', 'a', 'b', 3] });
    check('MCP 默认列表整体替换并去重', JSON.stringify(cfg.mcp.enabled) === JSON.stringify(['a', 'b']));
    check('MCP 段的其它字段保留', cfg.mcp.other === 1);
    check('顶层其它字段保留', cfg.x === 2);
  }

  // 面板没带 mcpServers：不动 mcp.enabled
  {
    const cfg: Record<string, any> = { mcp: { enabled: ['keep'] } };
    applyLlmConfigSave(cfg, { webSearch: false });
    check('未传 mcpServers 时不动默认列表', JSON.stringify(cfg.mcp.enabled) === JSON.stringify(['keep']));
  }

  // ==================== SettingsStore 订阅（宿主重推快照的触发点） ====================

  {
    const dir = makeTempDir('host-settings-subscribe');
    const store = new SettingsStore({ configDir: dir });
    store.loadSync();

    const seen: number[] = [];
    store.subscribe((next) => {
      seen.push(Object.keys(next.llm.providers).length);
    });

    const before = store.getSnapshot();
    check('订阅前快照没有 provider', Object.keys(before.llm.providers).length === 0);

    await store.updateSettings((cfg) => {
      applyLlmConfigSave(cfg, {
        saveProviders: true,
        providers: [{ baseURL: 'https://a.example', apiKey: 'k', models: ['m'] }],
      });
    });

    check('写盘后通知订阅者一次', seen.length === 1);
    check('通知的是重新解析后的快照', seen[0] === 1);
    check('getSnapshot 立刻拿到新值', Object.keys(store.getSnapshot().llm.providers).length === 1);

    // 写盘确实落到了磁盘（不是只改内存）
    const onDisk = JSON.parse(fs.readFileSync(path.join(dir, 'settings.json'), 'utf8'));
    check('配置确实写盘', !!onDisk.llm.providers['a.example']);

    // UI 专属字段的写入同样触发通知（快照内容不变，Core 侧是幂等重同步）
    await store.updateSettings((cfg) => {
      cfg.highlightLanguages = ['ts'];
    });
    check('UI 专属字段写入也触发通知', seen.length === 2);
    check('快照内容不受 UI 专属字段影响', Object.keys(store.getSnapshot().llm.providers).length === 1);
  }

  // ==================== refreshFromDisk（手工改文件后重读，无需重载窗口） ====================

  {
    const dir = makeTempDir('host-settings-refresh');
    const store = new SettingsStore({ configDir: dir });
    store.loadSync();
    check('初始快照为未配置', store.getSnapshot().llm.activeProvider === '');

    const seen: string[] = [];
    store.subscribe((next) => {
      seen.push(next.llm.activeProvider);
    });

    store.refreshFromDisk();
    check('文件未变时不通知订阅者', seen.length === 0);

    // 模拟用户在外部手工写入 / 恢复 settings.json
    fs.writeFileSync(
      path.join(dir, 'settings.json'),
      JSON.stringify({
        llm: {
          activeProvider: 'api.deepseek.com',
          providers: {
            'api.deepseek.com': { baseURL: 'https://api.deepseek.com', apiKey: 'sk-x' },
          },
        },
      }),
      'utf8',
    );

    const refreshed = store.refreshFromDisk();
    check('refreshFromDisk 读到外部修改', refreshed.llm.activeProvider === 'api.deepseek.com');
    check('内容变化时通知订阅者一次', seen.length === 1 && seen[0] === 'api.deepseek.com');

    store.refreshFromDisk();
    check('再次 refresh 不重复通知', seen.length === 1);
  }

  // ==================== 写保护：读不出来就绝不覆盖 ====================
  // 多个宿主进程共写同一份 settings.json，写者可能读到「别人正在写」的半截文件。
  // 把解析失败当成空配置继续写，会用 {} + 本次改动覆盖掉用户的全部配置。

  {
    const dir = makeTempDir('host-settings-corrupt');
    const settingsPath = path.join(dir, 'settings.json');
    const broken = '{ "llm": { "activeProvider": "x" },,, BROKEN';
    fs.writeFileSync(settingsPath, broken, 'utf8');

    const store = new SettingsStore({ configDir: dir });
    const snapshot = store.loadSync();
    check('解析失败时 loadSync 不抛错', !!snapshot);
    check('解析失败时快照按未配置处理', snapshot.llm.activeProvider === '');

    let rejected = false;
    try {
      await store.updateSettings((cfg) => {
        cfg.highlightLanguages = ['ts'];
      });
    } catch {
      rejected = true;
    }
    check('解析失败时拒绝写入', rejected);
    check('磁盘内容原样保留（未被清空）', fs.readFileSync(settingsPath, 'utf8') === broken);

    // 文件被修好后可以正常写入
    fs.writeFileSync(settingsPath, JSON.stringify({ llm: { activeProvider: 'p' } }), 'utf8');
    await store.updateSettings((cfg) => {
      cfg.highlightLanguages = ['ts'];
    });
    const repaired = JSON.parse(fs.readFileSync(settingsPath, 'utf8'));
    check('文件修好后可写入且保留已有字段', repaired.llm.activeProvider === 'p');
  }

  // ==================== 内容未变化时不落盘 ====================

  {
    const dir = makeTempDir('host-settings-noop');
    const settingsPath = path.join(dir, 'settings.json');
    // 先落一份已有配置：只有「文件已存在且内容没变」才该跳过写入
    fs.writeFileSync(settingsPath, JSON.stringify({ llm: { activeProvider: 'p' } }, null, 2), 'utf8');

    const store = new SettingsStore({ configDir: dir });
    store.loadSync();

    const seen: number[] = [];
    store.subscribe(() => seen.push(1));

    await store.updateSettings((cfg) => {
      // 不改任何字段
      void cfg;
    });
    check('空改动不通知订阅者', seen.length === 0);

    await store.updateSettings((cfg) => {
      cfg.highlightLanguages = ['ts'];
    });
    check('真实改动通知一次', seen.length === 1);

    const before = fs.readFileSync(settingsPath, 'utf8');
    await store.updateSettings((cfg) => {
      // 重复写入同一份内容
      cfg.highlightLanguages = ['ts'];
    });
    check('重复写入同一内容不再通知', seen.length === 1);
    check('重复写入同一内容不改变文件', fs.readFileSync(settingsPath, 'utf8') === before);
  }

  // ==================== 写入原子性：不留临时文件 / 锁文件 ====================

  {
    const dir = makeTempDir('host-settings-atomic');
    const store = new SettingsStore({ configDir: dir });
    store.loadSync();
    await store.updateSettings((cfg) => {
      cfg.uiLanguage = 'zh';
    });
    check('写入后没有残留 .tmp', !fs.existsSync(path.join(dir, 'settings.json.tmp')));
    check('写入后没有残留 .lock', !fs.existsSync(path.join(dir, 'settings.json.lock')));
    check('写入内容是完整 JSON', (() => {
      try {
        JSON.parse(fs.readFileSync(path.join(dir, 'settings.json'), 'utf8'));
        return true;
      } catch {
        return false;
      }
    })());
  }

  finish();
});
