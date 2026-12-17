/**
 * 单测：设置面板模型草稿的协议与合并规则。
 *
 * 覆盖点：
 * - 协议不做自动探测：缺省 / 非法 `apiType` 与新建、自动获取新增的模型都取默认协议
 *   Completion（`OpenAI`，Chat Completions），与快照解析同值；
 * - 自动获取合并保留既有模型的手动协议选择，只给新增模型补默认协议；
 * - 限值探测派生对按 `apply` / `revert` 策略写入草稿。
 *
 * 运行方式：npm run test:unit -- llmConfigDrafts
 */

import { createChecker, runTests } from './helpers/harness';
import {
  DEFAULT_MODEL_API_TYPE,
  buildModelDrafts,
  mergeFetchedModels,
  normalizeModelApiType,
} from '../webview/llmConfigDrafts';
import type { ProviderDraft } from '../webview/llmConfigDrafts';

function run(): void {
  const { check, finish } = createChecker();

  check('默认协议为 Completion（OpenAI Chat Completions）', DEFAULT_MODEL_API_TYPE === 'OpenAI');
  check(
    '缺省 / 非法协议回落 Completion，合法协议保留',
    normalizeModelApiType(undefined) === 'OpenAI'
      && normalizeModelApiType('bogus') === 'OpenAI'
      && normalizeModelApiType('Anthropic') === 'Anthropic',
  );
  check(
    '从载荷还原草稿时缺省协议取 Completion',
    buildModelDrafts(['m1'], { m1: {} })[0]?.apiType === 'OpenAI',
  );

  const prev: ProviderDraft[] = [{
    id: 'p',
    baseURL: 'https://a.example/v1',
    apiKey: 'k',
    defaultModel: 'm1',
    models: [{ name: 'm1', apiType: 'Anthropic', multimodal: true }],
  }];
  const merged = mergeFetchedModels(
    prev,
    'p',
    ['m1', 'm2'],
    { m2: { context: 1000, output: 150, probed: { context: 1000, output: 150 } } },
    'apply',
  );
  const m1 = merged[0].models.find((m) => m.name === 'm1');
  const m2 = merged[0].models.find((m) => m.name === 'm2');
  check('合并保留既有模型的手动协议', m1?.apiType === 'Anthropic');
  check('自动获取新增的模型默认 Completion', m2?.apiType === 'OpenAI');
  check(
    'apply 策略写入探测派生对',
    m2?.contextText === '1000' && m2?.outputText === '150',
  );

  const reverted = mergeFetchedModels(
    prev,
    'p',
    ['m1', 'm2'],
    { m2: { context: 2000, output: 300, probed: { context: 1000, output: 150 } } },
    'revert',
  );
  const m2Reverted = reverted[0].models.find((m) => m.name === 'm2');
  check(
    'revert 策略用解析值覆盖探测值',
    m2Reverted?.contextText === '2000' && m2Reverted?.outputText === '300',
  );

  finish();
}

runTests('llmConfigDrafts', run);
