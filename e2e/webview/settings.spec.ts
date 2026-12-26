import { test, expect } from '@playwright/test';
import { openWebviewView } from '../helpers/webviewHarness';
import type { WebviewHandle } from '../helpers/webviewHarness';

/**
 * US-7 未配置引导 / US-23 服务商与模型管理 / US-24 默认设置与语言 / US-26 未保存关闭确认
 */

let handle: WebviewHandle;

test.beforeEach(async ({ browser }) => {
  handle = await openWebviewView(browser, process.cwd().replace(/[\\/]e2e$/, ''));
});

test.afterEach(async () => {
  await handle.close();
});

/** 打开设置面板（菜单 → 设置） */
async function openSettings(page: import('@playwright/test').Page): Promise<import('@playwright/test').Locator> {
  await page.locator('button[title="功能开关"]').click();
  const menu = page.locator('ul.agent-mode-menu');
  await expect(menu).toBeVisible();
  await menu.getByText('设置', { exact: true }).click({ force: true });
  const panel = page.locator('h1', { hasText: '设置' }).locator('..');
  await expect(page.locator('h1', { hasText: '设置' })).toBeVisible();
  return panel;
}

test('US-23 修改服务商地址与模型并保存，宿主收到 saveLLMConfig', async () => {
  const { page, host } = handle;
  await openSettings(page);

  // 修改 API 服务地址
  const baseUrlInput = page.getByPlaceholder('请输入 API 服务地址');
  await expect(baseUrlInput).toBeVisible();
  await baseUrlInput.fill('http://beta.local:6006/v1');

  // 修改模型名
  const modelInput = page.locator('input[placeholder="model-id"]').first();
  await modelInput.fill('mock-model-v2');

  await page.getByRole('button', { name: '保存', exact: true }).click();

  const saved = await host.waitForSent('saveLLMConfig', 15_000);
  expect(saved.providers).toBeTruthy();
  const provider = saved.providers[0];
  // key 随新地址的主机与端口推导（端口是服务商身份的一部分）
  expect(provider.key).toBe('beta.local:6006');
  expect(provider.baseURL).toBe('http://beta.local:6006/v1');
  expect(provider.models).toContain('mock-model-v2');
});

test('US-23 同一主机不同端口是两个服务商，不判重复地址', async () => {
  const { page, host } = handle;
  await openSettings(page);

  // 本地推理服务：同一条回环地址上的两个端口（Ollama + LM Studio 并排）
  await page.getByPlaceholder('请输入 API 服务地址').fill('http://127.0.0.1:11434/v1');
  await page.getByText('+ 新增').click();
  await page.getByPlaceholder('请输入 API 服务地址').fill('http://127.0.0.1:11435/v1');
  await page.locator('input[placeholder="sk-"]').fill('sk-second');
  await page.getByRole('button', { name: '添加模型' }).click();
  await page.locator('input[placeholder="model-id"]').nth(0).fill('second-port-model');

  // 判据是「主机 + 端口」：端口不同就不是重复地址
  await expect(page.getByText('该服务地址已存在，请勿重复添加')).toHaveCount(0);

  await page.getByRole('button', { name: '保存', exact: true }).click();
  const saved = await host.waitForSent('saveLLMConfig', 15_000);
  expect(saved.providers.map((p: any) => p.key)).toEqual(['127.0.0.1:11434', '127.0.0.1:11435']);
});

test('US-23 旧配置键不带端口：面板可正常保存，键按当前规则重建', async () => {
  const { page, host } = handle;
  // 历史 settings.json 的表键按旧规则只取主机名（baseURL 里带着端口）
  await host.send({
    type: 'showLLMConfig',
    providers: [{
      key: 'legacy.local',
      baseURL: 'http://legacy.local:7001/v1',
      apiKey: 'sk-legacy',
      models: ['legacy-model'],
      defaultModel: 'legacy-model',
      modelConfigs: { 'legacy-model': { apiType: 'OpenAI', context: 200000, output: 8000 } },
    }],
    activeProvider: 'legacy.local',
    thinkingEffort: 'high',
    defaultAgentMode: 'risk',
    webSearch: false,
    language: 'zh',
    fontSize: 'medium',
    // 面板载荷字段全部必选（specs/062 新增 thinkingAnimation、specs/067 新增 compactLevel）：
    // 手拼载荷的用例要一起给，缺字段即协议错误、面板不打开——这正是本用例曾经踩到的那条
    thinkingAnimation: 'frames',
    compactLevel: 'medium',
    mcpServers: [],
  });
  await expect(page.locator('h1', { hasText: '设置' })).toBeVisible();

  // 只做一处改动（不碰地址）：saveProviders 为真，载荷按当前规则重建键
  await page.locator('input[placeholder="model-id"]').first().fill('legacy-model-renamed');
  await page.getByRole('button', { name: '保存', exact: true }).click();

  // 旧键与推导键对不上时保存会被「没有可用的服务商」拦下——这里必须发得出消息
  const saved = await host.waitForSent('saveLLMConfig', 15_000);
  expect(saved.providers.map((p: any) => p.key)).toEqual(['legacy.local:7001']);
  expect(saved.activeProvider).toBe('legacy.local:7001');
  await expect(page.getByText('请至少使用一个服务商')).toHaveCount(0);
});

/**
 * 两个服务商、`llm.activeProvider` 为空的历史配置（默认服务商未设置）。
 *
 * 面板载荷字段全部必选（同上一个用例的口径），这里按真实宿主 `readLlmConfigPanelPayload`
 * 的形态给齐，只把默认服务商留成空串。
 */
const twoProvidersWithoutDefault = {
  type: 'showLLMConfig' as const,
  providers: [
    {
      key: 'a.local:1',
      baseURL: 'http://a.local:1/v1',
      apiKey: 'sk-a',
      models: ['model-a'],
      defaultModel: 'model-a',
      modelConfigs: { 'model-a': { apiType: 'OpenAI', context: 200000, output: 8000 } },
    },
    {
      key: 'b.local:2',
      baseURL: 'http://b.local:2/v1',
      apiKey: 'sk-b',
      models: ['model-b'],
      defaultModel: 'model-b',
      modelConfigs: { 'model-b': { apiType: 'OpenAI', context: 200000, output: 8000 } },
    },
  ],
  activeProvider: '',
  thinkingEffort: 'high',
  defaultAgentMode: 'risk',
  webSearch: false,
  language: 'zh',
  fontSize: 'medium',
  thinkingAnimation: 'frames',
  compactLevel: 'medium',
  mcpServers: [],
};

test('US-23 没有默认服务商时保存把当前激活的服务商设为默认，不再要求点「使用此 Provider」', async () => {
  const { page, host } = handle;
  await host.send(twoProvidersWithoutDefault);
  await expect(page.locator('h1', { hasText: '设置' })).toBeVisible();

  // 不改任何配置、也不双击标签页选服务商，直接保存
  await page.getByRole('button', { name: '保存', exact: true }).click();

  const saved = await host.waitForSent('saveLLMConfig', 15_000);
  // 默认服务商 = 面板当前激活标签页的服务商（打开时落在首个服务商）
  expect(saved.activeProvider).toBe('a.local:1');
  // 默认服务商要落盘：`llm.activeProvider` 只在写 providers 那一段生效，故整表一并提交
  expect(saved.saveProviders).toBe(true);
  await expect(page.getByText('请至少使用一个服务商')).toHaveCount(0);
});

test('US-23 没有默认服务商时保存取当前标签页：切到第二个服务商后默认它', async () => {
  const { page, host } = handle;
  await host.send(twoProvidersWithoutDefault);
  await expect(page.locator('h1', { hasText: '设置' })).toBeVisible();

  await page.getByRole('button', { name: 'b.local:2', exact: true }).click();
  await page.getByRole('button', { name: '保存', exact: true }).click();

  const saved = await host.waitForSent('saveLLMConfig', 15_000);
  expect(saved.activeProvider).toBe('b.local:2');
});

test('US-23 默认服务商本次不可用（API Key 被清空）：保存退到载荷里的首个服务商', async () => {
  const { page, host } = handle;
  await host.send({ ...twoProvidersWithoutDefault, activeProvider: 'a.local:1' });
  await expect(page.locator('h1', { hasText: '设置' })).toBeVisible();

  // 清空默认服务商（a.local:1）的 API Key：它不进保存载荷，默认服务商无处可落
  await page.locator('input[placeholder="sk-"]').fill('');
  await page.getByRole('button', { name: '保存', exact: true }).click();

  const saved = await host.waitForSent('saveLLMConfig', 15_000);
  expect(saved.providers.map((p: any) => p.key)).toEqual(['b.local:2']);
  expect(saved.activeProvider).toBe('b.local:2');
  await expect(page.getByText('请至少使用一个服务商')).toHaveCount(0);
});

test('US-23 新增模型行与新增服务商', async () => {
  const { page, host } = handle;
  await openSettings(page);

  await page.getByRole('button', { name: '添加模型' }).click();
  const modelInputs = page.locator('input[placeholder="model-id"]');
  await expect(modelInputs).toHaveCount(2);
  await modelInputs.nth(1).fill('extra-model');
  // 手动新增的模型默认协议为 Completion（OpenAI Chat Completions）
  await expect(page.locator('select[title^="该模型使用的 API 协议"]').nth(1)).toHaveValue('OpenAI');

  // 新增一个服务商标签页（空 tab：需补地址、Key 与至少一个模型，缺 Key 不入保存载荷）
  await page.getByText('+ 新增').click();
  await page.getByPlaceholder('请输入 API 服务地址').fill('http://gamma.local:6007/v1');
  await page.locator('input[placeholder="sk-"]').fill('sk-second');
  await page.getByRole('button', { name: '添加模型' }).click();
  await page.locator('input[placeholder="model-id"]').nth(0).fill('second-provider-model');

  await page.getByRole('button', { name: '保存', exact: true }).click();
  const saved = await host.waitForSent('saveLLMConfig', 15_000);
  expect(saved.providers.length).toBe(2);
  expect(saved.providers.map((p: any) => p.baseURL)).toContain('http://gamma.local:6007/v1');
});

test('US-23 API Key 支持明文 / 掩码切换', async () => {
  const { page } = handle;
  await openSettings(page);

  const apiKey = page.locator('input[placeholder="sk-"]');
  await expect(apiKey).toHaveAttribute('type', 'password');

  // 显示：明文
  await page.getByRole('button', { name: '显示 API Key' }).click();
  await expect(apiKey).toHaveAttribute('type', 'text');

  // 隐藏：恢复掩码
  await page.getByRole('button', { name: '隐藏 API Key' }).click();
  await expect(apiKey).toHaveAttribute('type', 'password');
});

/** 打开第一个模型行的「设置」弹层（specs/013-model-settings-popup） */
async function openModelSettings(page: import('@playwright/test').Page): Promise<void> {
  // 行内不再有「多模态」checkbox，入口是 wrench 图标按钮（aria-label 模型设置）
  await expect(page.getByRole('checkbox', { name: '多模态' })).toHaveCount(0);
  await page.getByRole('button', { name: '模型设置' }).first().click();
  await expect(modelSettingsPopup(page)).toBeVisible();
}

/** 模型设置弹层容器：同时含标题与「应用」按钮的最内层 div（面板底部也有「取消」，须按容器收敛） */
function modelSettingsPopup(page: import('@playwright/test').Page): import('@playwright/test').Locator {
  return page.locator('div')
    .filter({ hasText: '模型设置：' })
    .filter({ has: page.getByRole('button', { name: '应用', exact: true }) })
    .last();
}

/** 弹层里的 context / output 输入框（输入框不带 placeholder，按 DOM 顺序取两个文本框，specs/061 FR-003） */
function limitInputs(page: import('@playwright/test').Page): {
  context: import('@playwright/test').Locator;
  output: import('@playwright/test').Locator;
} {
  const textInputs = modelSettingsPopup(page).locator('input[type="text"]');
  return { context: textInputs.nth(0), output: textInputs.nth(1) };
}

test('US-23 模型设置弹层：预填解析值，改值保存进 modelLimits', async () => {
  const { page, host } = handle;
  await openSettings(page);
  await openModelSettings(page);

  // 预填 = 面板载荷的解析值（fakeHost 与真实 settingsRead 同口径）
  const { context, output } = limitInputs(page);
  await expect(context).toHaveValue('1024000');
  await expect(output).toHaveValue('128000');

  // 改值 + 关闭多模态，应用后弹层关闭
  await context.fill('200000');
  await output.fill('8000');
  await modelSettingsPopup(page).getByRole('checkbox', { name: '多模态' }).uncheck();
  await modelSettingsPopup(page).getByRole('button', { name: '应用', exact: true }).click();
  await expect(modelSettingsPopup(page)).toBeHidden();

  await page.getByRole('button', { name: '保存', exact: true }).click();
  const saved = await host.waitForSent('saveLLMConfig', 15_000);
  const provider = saved.providers[0];
  expect(provider.modelLimits['mock-model']).toEqual({ context: 200000, output: 8000 });
  expect(provider.modelMultimodal['mock-model']).toBe(false);
});

test('US-23 模型设置弹层：输入框不带 placeholder（specs/061 FR-003）', async () => {
  const { page } = handle;
  await openSettings(page);
  await openModelSettings(page);

  const { context, output } = limitInputs(page);
  await expect(context).not.toHaveAttribute('placeholder', /./);
  await expect(output).not.toHaveAttribute('placeholder', /./);
});

test('US-23 模型设置弹层：清空被就地拦下，取消丢弃草稿', async () => {
  const { page, host } = handle;
  await openSettings(page);

  // 清空 context 点应用：弹层不关闭，就地提示（specs/061 FR-003）
  await openModelSettings(page);
  const { context, output } = limitInputs(page);
  await context.fill('');
  await modelSettingsPopup(page).getByRole('button', { name: '应用', exact: true }).click();
  await expect(modelSettingsPopup(page)).toBeVisible();
  await expect(modelSettingsPopup(page).getByText(/必须是正整数，不能为空/)).toBeVisible();

  // 改成非空正整数后应用成功
  await context.fill('777');
  await modelSettingsPopup(page).getByRole('button', { name: '应用', exact: true }).click();
  await expect(modelSettingsPopup(page)).toBeHidden();

  // 取消丢弃：重开弹层改值后取消，再开仍是上次应用的值
  await openModelSettings(page);
  await limitInputs(page).context.fill('999');
  await modelSettingsPopup(page).getByRole('button', { name: '取消', exact: true }).click();
  await expect(modelSettingsPopup(page)).toBeHidden();
  await openModelSettings(page);
  await expect(limitInputs(page).context).toHaveValue('777');
  await modelSettingsPopup(page).getByRole('button', { name: '取消', exact: true }).click();

  await page.getByRole('button', { name: '保存', exact: true }).click();
  const saved = await host.waitForSent('saveLLMConfig', 15_000);
  // 面板上送的是弹层里显示的实际值，不再有「清空上送 null」这条路径
  expect(saved.providers[0].modelLimits['mock-model']).toEqual({ context: 777, output: 128000 });
});

test('US-23 模型设置弹层：非法限值在应用阶段被拦下', async () => {
  const { page, host } = handle;
  await openSettings(page);

  // 三种非法形态（0 / 负数 / 非数字）逐一拦下：弹层不关闭、就地提示，
  // 草稿不被污染，因此保存照常成功且上送的是上一次的合法值
  for (const invalid of ['0', '-5', 'abc']) {
    await openModelSettings(page);
    await limitInputs(page).context.fill(invalid);
    await modelSettingsPopup(page).getByRole('button', { name: '应用', exact: true }).click();
    await expect(modelSettingsPopup(page)).toBeVisible();
    await expect(modelSettingsPopup(page).getByText(/必须是正整数，不能为空/)).toBeVisible();
    await modelSettingsPopup(page).getByRole('button', { name: '取消', exact: true }).click();
  }
  const saves = (await host.sentAll()).filter((m) => m.type === 'saveLLMConfig');
  expect(saves).toHaveLength(0);
});

test('US-24 默认设置与界面语言随保存提交', async () => {
  const { page, host } = handle;
  await openSettings(page);

  // 默认思考强度切到「最高」
  await page.getByText('默认思考强度').locator('..').getByRole('button', { name: '最高' }).click();
  // 界面语言切 English
  await page.getByText('界面语言').locator('..').getByRole('button', { name: 'English' }).click();

  // 联网搜索复选框可交互（US-50：WebSearch / WebFetch 工具对所有协议生效，
  // 不再按默认模型的协议置灰）
  const webSearch = page.getByRole('checkbox', { name: '启用联网搜索' });
  await expect(webSearch).toBeEnabled();
  await expect(page.getByText('只有 Responses 协议支持联网搜索')).toHaveCount(0);

  await page.getByRole('button', { name: '保存', exact: true }).click();
  const saved = await host.waitForSent('saveLLMConfig', 15_000);
  expect(saved.thinkingEffort).toBe('max');
  expect(saved.language).toBe('en');
});

test('US-24 压缩强度只显示低/中/高，默认高，改动才上送且不弹应用确认框', async () => {
  const { page, host } = handle;
  await openSettings(page);

  // AC-1：三项文案只有低 / 中 / 高，界面不呈现比例与条数
  const row = page.getByText('压缩强度', { exact: true }).locator('..');
  const levelButtons = row.getByRole('button');
  await expect(levelButtons).toHaveText(['低', '中', '高']);
  await expect(row).not.toContainText('%');
  // AC-2：默认选中「高」（分段控件无 checked 语义，用 harness 背景色判定并反向确认）
  await expect(levelButtons.nth(2)).toHaveCSS('background-color', 'rgb(99, 102, 241)');
  await expect(levelButtons.nth(0)).not.toHaveCSS('background-color', 'rgb(99, 102, 241)');

  // AC-4：什么都没改就保存 → 载荷不带 compactLevel
  await page.getByRole('button', { name: '保存', exact: true }).click();
  await host.waitForSent('saveLLMConfig', 15_000);
  await expect(page.locator('h1', { hasText: '设置' })).toBeHidden();
  const firstSave = (await host.sentAll()).filter((m) => m.type === 'saveLLMConfig').at(-1);
  expect(firstSave?.compactLevel, '未改动时不该上送该字段').toBeUndefined();

  // AC-3 + AC-17：重开改成「低」再保存 → 载荷带 compactLevel，且不弹「应用到当前对话」
  await openSettings(page);
  const reopenedRow = page.getByText('压缩强度', { exact: true }).locator('..');
  await reopenedRow.getByRole('button', { name: '低', exact: true }).click();
  await page.getByRole('button', { name: '保存', exact: true }).click();
  await expect
    .poll(
      async () => (await host.sentAll()).filter((m) => m.type === 'saveLLMConfig').length,
      '第二次保存要落地',
    )
    .toBe(2);
  const saves = (await host.sentAll()).filter((m) => m.type === 'saveLLMConfig');
  expect(saves[1].compactLevel).toBe('low');
  await expect(page.locator('h1', { hasText: '设置' })).toBeHidden();
  await expect(page.getByText('默认配置已修改')).toHaveCount(0);

  // AC-3：宿主保存后的取值回传并落盘，重开面板仍选中「低」
  await openSettings(page);
  const finalRow = page.getByText('压缩强度', { exact: true }).locator('..');
  await expect(finalRow.getByRole('button', { name: '低', exact: true }))
    .toHaveCSS('background-color', 'rgb(99, 102, 241)');

  // AC-5：改成「中」后放弃 → 重开仍是落盘的低档（只改该项也计入脏改动）
  await finalRow.getByRole('button', { name: '中', exact: true }).click();
  await page.locator('button[title="关闭"]').click();
  await expect(page.getByText('放弃修改？')).toBeVisible();
  await page.getByRole('button', { name: '放弃修改' }).click();
  await expect(page.locator('h1', { hasText: '设置' })).toBeHidden();
  await openSettings(page);
  const reopenedAfterDiscard = page.getByText('压缩强度', { exact: true }).locator('..');
  await expect(reopenedAfterDiscard.getByRole('button', { name: '低', exact: true }))
    .toHaveCSS('background-color', 'rgb(99, 102, 241)');
});

test('US-24 默认配置变化且与当前对话不一致时询问是否应用', async () => {
  const { page, host } = handle;
  await openSettings(page);

  // 默认思考强度从 high 切到 max（当前对话是 high）
  await page.getByText('默认思考强度').locator('..').getByRole('button', { name: '最高' }).click();
  await page.getByRole('button', { name: '保存', exact: true }).click();
  await host.waitForSent('saveLLMConfig', 15_000);

  // 弹出确认对话框，逐条列出「变更前 → 变更后」
  const dialog = page.getByText('默认配置已修改').locator('..');
  await expect(page.getByText('默认配置已修改')).toBeVisible();
  await expect(dialog.getByText('Thinking effort')).toBeVisible();
  await expect(dialog.getByText('高', { exact: true })).toBeVisible();
  await expect(dialog.getByText('最高', { exact: true })).toBeVisible();

  // 应用到当前对话：对话框关闭，输入区菜单里的选中项切到「最高」
  await page.getByRole('button', { name: '应用到当前对话' }).click();
  await expect(page.getByText('默认配置已修改')).toHaveCount(0);
  await page.locator('button[title="功能开关"]').click();
  const menu = page.locator('ul.agent-mode-menu');
  await expect(menu).toBeVisible();
  await expect(menu.getByRole('button', { name: '最高' })).toHaveCSS('font-weight', '600');
});

test('US-24 默认配置变化时可选「暂不应用」，当前对话保持不变', async () => {
  const { page, host } = handle;
  await openSettings(page);

  await page.getByText('默认思考强度').locator('..').getByRole('button', { name: '最高' }).click();
  await page.getByRole('button', { name: '保存', exact: true }).click();
  await host.waitForSent('saveLLMConfig', 15_000);

  await expect(page.getByText('默认配置已修改')).toBeVisible();
  await page.getByRole('button', { name: '暂不应用' }).click();
  await expect(page.getByText('默认配置已修改')).toHaveCount(0);

  // 当前对话仍是 high：输入区菜单里「高」保持选中
  await page.locator('button[title="功能开关"]').click();
  const menu = page.locator('ul.agent-mode-menu');
  await expect(menu).toBeVisible();
  await expect(menu.getByRole('button', { name: '高', exact: true })).toHaveCSS('font-weight', '600');
});

test('US-24 MCP 默认启用列表变化且与当前对话不一致时询问是否应用', async () => {
  const { page, host } = handle;
  // mcp.json 声明两个 server；全局默认只启用 srv-a，当前对话生效列表也是 srv-a
  await host.setMcpState({ servers: ['srv-a', 'srv-b'], defaults: ['srv-a'], sessionEnabled: ['srv-a'] });
  await openSettings(page);

  // 默认配置里勾上 srv-b 并保存
  await page.getByRole('checkbox', { name: 'srv-b' }).check();
  await page.getByRole('button', { name: '保存', exact: true }).click();
  const saved = await host.waitForSent('saveLLMConfig', 15_000);
  expect(saved.mcpServers).toEqual(['srv-a', 'srv-b']);

  // 弹出确认对话框，列出 MCP 启用列表的变更
  await expect(page.getByText('默认配置已修改')).toBeVisible();
  const dialog = page.getByText('默认配置已修改').locator('..');
  await expect(dialog.getByText('MCP 启用列表')).toBeVisible();
  await expect(dialog.getByText('srv-a → srv-a, srv-b')).toBeVisible();

  // 应用到当前对话：整表覆盖该会话的启用列表
  await page.getByRole('button', { name: '应用到当前对话' }).click();
  await expect(page.getByText('默认配置已修改')).toHaveCount(0);
  const applied = await host.waitForSent('setMcpEnabledList', 15_000);
  expect(applied.names).toEqual(['srv-a', 'srv-b']);
});

test('US-24 MCP 默认启用列表变化时可选「暂不应用」，当前对话不写覆盖', async () => {
  const { page, host } = handle;
  await host.setMcpState({ servers: ['srv-a', 'srv-b'], defaults: ['srv-a'], sessionEnabled: ['srv-a'] });
  await openSettings(page);

  await page.getByRole('checkbox', { name: 'srv-b' }).check();
  await page.getByRole('button', { name: '保存', exact: true }).click();
  await host.waitForSent('saveLLMConfig', 15_000);

  await expect(page.getByText('默认配置已修改')).toBeVisible();
  await page.getByRole('button', { name: '暂不应用' }).click();
  await expect(page.getByText('默认配置已修改')).toHaveCount(0);

  // 取消不改当前对话：不发 setMcpEnabledList（当前对话的启用列表仍是 srv-a）
  const sent = await host.sentAll();
  expect(sent.some((m: any) => m.type === 'setMcpEnabledList')).toBe(false);
});

test('US-24 MCP 钉住失败不阻断保存，界面给出提示且不弹确认框', async () => {
  const { page, host } = handle;
  await host.setMcpState({
    servers: ['srv-a', 'srv-b'], defaults: ['srv-a'], sessionEnabled: ['srv-a'], pinFailed: true,
  });
  await openSettings(page);

  await page.getByRole('checkbox', { name: 'srv-b' }).check();
  await page.getByRole('button', { name: '保存', exact: true }).click();
  const saved = await host.waitForSent('saveLLMConfig', 15_000);
  expect(saved.mcpServers).toEqual(['srv-a', 'srv-b']);

  // 保存照常成功：不弹「是否应用到当前对话」，改为一条提示
  await expect(page.getByRole('status').getByText('当前对话的 MCP 启用状态未能固定')).toBeVisible();
  await expect(page.getByText('默认配置已修改')).toHaveCount(0);
});

test('US-24 界面字号档位随保存提交，宿主回传后即时生效', async () => {
  const { page, host } = handle;
  await openSettings(page);

  // 面板里切到「大」
  await page.getByText('界面字号').locator('..').getByRole('button', { name: '大', exact: true }).click();
  await page.getByRole('button', { name: '保存', exact: true }).click();
  const saved = await host.waitForSent('saveLLMConfig', 15_000);
  expect(saved.fontSize).toBe('large');

  // 宿主保存成功回传后，根元素 CSS 变量即时切到「特大」档（+4px），字号由 CSS 变量统一驱动。
  // 只改字号：defaultsChanged 全 false，不弹「应用到当前对话」
  await host.send({
    type: 'llmConfigSaved',
    fontSize: 'xlarge',
    defaultsChanged: { activeProvider: false, thinkingEffort: false, agentMode: false, webSearch: false },
  });
  await expect.poll(() => page.evaluate(
    () => document.documentElement.style.getPropertyValue('--ui-font-offset'),
  )).toBe('4px');
});

test('US-26 有脏改动时关闭需确认，可选择继续编辑或放弃', async () => {
  const { page, host } = handle;
  await openSettings(page);

  // 未改动：直接关闭不弹确认
  await page.locator('button[title="关闭"]').click();
  await expect(page.getByText('放弃修改？')).toHaveCount(0);
  await expect(page.locator('h1', { hasText: '设置' })).toBeHidden();

  // 重新打开并制造脏改动
  await openSettings(page);
  await page.getByPlaceholder('请输入 API 服务地址').fill('http://127.0.0.1:6008/v1');
  await page.locator('button[title="关闭"]').click();

  await expect(page.getByText('放弃修改？')).toBeVisible();
  await page.getByRole('button', { name: '继续编辑' }).click();
  await expect(page.locator('h1', { hasText: '设置' })).toBeVisible();

  // 放弃修改：面板关闭且不落盘
  await page.locator('button[title="关闭"]').click();
  await page.getByRole('button', { name: '放弃修改' }).click();
  await expect(page.locator('h1', { hasText: '设置' })).toBeHidden();
  const saves = (await host.sentAll()).filter((m) => m.type === 'saveLLMConfig');
  expect(saves).toHaveLength(0);
});

test('US-7 未配置服务商时输入区禁用并引导打开设置', async () => {
  const { page, host } = handle;
  // 运行期模拟「未完成配置」（宿主重推 settingsDefaults）
  await host.send({
    type: 'settingsDefaults',
    model: '', provider: '', webSearch: false,
    thinkingMode: 'high', agentMode: 'risk',
    language: 'zh', providerConfigured: false,
  });

  // 输入框被禁用，覆盖引导层出现（点击设置打开配置面板）
  await expect(page.locator('textarea.input-textarea')).toBeDisabled({ timeout: 10_000 });
  const guide = page.locator('[title="请先配置模型服务，点击设置"]');
  await expect(guide).toBeVisible();
  await guide.click();
  await host.waitForSent('requestLLMConfig');
  await expect(page.locator('h1', { hasText: '设置' })).toBeVisible();
});

test('US-25 统计发现已删除目录时提示，可批量清除相关历史', async () => {
  const { page, host } = handle;
  await host.setConversationSpaces([
    { dirName: 'kept', projectPath: 'D:/kept-ws', sizeBytes: 10, fileCount: 1, conversationCount: 1, workspaceMissing: false },
    { dirName: 'gone-a', projectPath: 'D:/gone-a', sizeBytes: 2048, fileCount: 4, conversationCount: 2, workspaceMissing: true },
    { dirName: 'gone-b', projectPath: 'C:/gone-b', sizeBytes: 1, fileCount: 1, conversationCount: 1, workspaceMissing: true },
  ]);
  await openSettings(page);

  const missingTitle = page.getByText('以下目录已不存在，是否清除相关历史。');
  const missingModal = page.locator('div.fixed', { hasText: '以下目录已不存在' });

  // 统计：弹出提示，列出全部缺失路径（存在的目录不在列）
  await page.getByRole('button', { name: '统计', exact: true }).click();
  await expect(missingTitle).toBeVisible();
  await expect(missingModal.getByText('D:/gone-a')).toBeVisible();
  await expect(missingModal.getByText('C:/gone-b')).toBeVisible();

  // 取消：只关提示；再次统计仍会提示（用户主动统计才检查）
  await missingModal.getByRole('button', { name: '取消' }).click();
  await expect(missingTitle).toBeHidden();
  await page.getByRole('button', { name: '统计', exact: true }).click();
  await expect(missingTitle).toBeVisible();

  // 确认：逐个清除，回执后统计刷新——缺失空间消失，且不再重复弹提示
  await missingModal.getByRole('button', { name: '删除' }).click();
  // 直接删除：不再二次弹窗，按 remove 模式整目录移除
  await host.waitForSentWhere('clearConversationSpace', (m) => m.dirName === 'gone-a' && m.mode === 'remove');
  await host.waitForSentWhere('clearConversationSpace', (m) => m.dirName === 'gone-b' && m.mode === 'remove');
  await expect(missingTitle).toBeHidden({ timeout: 15_000 });
  await expect(page.getByText('D:/kept-ws')).toBeVisible();
  await expect(page.getByText('D:/gone-a')).toHaveCount(0);
  await expect(page.getByText('C:/gone-b')).toHaveCount(0);
});

test('US-25 每个空间两个按钮：清除历史 / 移除，各自弹窗确认', async () => {
  const { page, host } = handle;
  await host.setConversationSpaces([
    { dirName: 'ws-a', projectPath: 'D:/ws-a', sizeBytes: 10, fileCount: 1, conversationCount: 1, workspaceMissing: false },
  ]);
  await openSettings(page);
  await page.getByRole('button', { name: '统计', exact: true }).click();
  await expect(page.getByText('以下目录已不存在，是否清除相关历史。')).toHaveCount(0);

  const row = page.locator('div', { hasText: 'D:/ws-a' }).last();

  // 清除历史：确认弹窗 → mode clear（按钮限定在弹窗容器内，避免命中面板 footer）
  const clearModal = () => page.getByText('清空对话空间？').locator('..');
  await page.getByRole('button', { name: '清除历史', exact: true }).click();
  await expect(clearModal()).toBeVisible();
  await clearModal().getByRole('button', { name: '取消' }).click();
  await expect(clearModal()).toBeHidden();
  await page.getByRole('button', { name: '清除历史', exact: true }).click();
  await clearModal().getByRole('button', { name: '删除' }).click();
  const cleared = await host.waitForSentWhere(
    'clearConversationSpace',
    (m) => m.dirName === 'ws-a' && m.mode === 'clear',
  );
  expect(cleared).toBeTruthy();

  // 回执后统计刷新（fake 宿主已把空间移出列表），行消失、可再次统计
  await host.send({ type: 'conversationSpacesData', spaces: [] });
  await expect(page.getByText('D:/ws-a')).toHaveCount(0);

  // 移除：确认弹窗告知不影响工作目录本身 → mode remove
  await host.setConversationSpaces([
    { dirName: 'ws-a', projectPath: 'D:/ws-a', sizeBytes: 10, fileCount: 1, conversationCount: 1, workspaceMissing: false },
  ]);
  await page.getByRole('button', { name: '统计', exact: true }).click();
  await expect(page.getByText('D:/ws-a')).toBeVisible();
  const removeModal = () => page.getByText('移除对话空间？').locator('..');
  await page.getByRole('button', { name: '移除', exact: true }).click();
  await expect(removeModal()).toBeVisible();
  await expect(removeModal().getByText(/不会影响工作目录本身/)).toBeVisible();
  await removeModal().getByRole('button', { name: '移除' }).click();
  const removed = await host.waitForSentWhere(
    'clearConversationSpace',
    (m) => m.dirName === 'ws-a' && m.mode === 'remove',
  );
  expect(removed).toBeTruthy();
});

test('US-23 自动获取：context 项默认勾选，探测值立刻显示在弹层并可编辑', async () => {
  const { page, host } = handle;
  await host.setFetchModelResults({
    models: ['mock-model', 'probe-model'],
    contexts: { 'mock-model': 73728, 'probe-model': 32768 },
  });
  await openSettings(page);

  await page.getByRole('button', { name: '自动获取', exact: true }).click();
  await expect(page.getByText('模型列表已更新')).toBeVisible();

  // 协议不做自动探测：确认框里只剩 context 勾选项且默认勾选（specs/060 FR-005 / AC-5）
  await expect(page.getByText('自动检测 API 协议')).toHaveCount(0);
  const contextBox = page.getByRole('checkbox', { name: /尝试获取 context 大小/ });
  await expect(contextBox).toBeChecked();

  await page.getByRole('button', { name: '确定', exact: true }).click();
  await expect(page.getByText('模型列表已更新')).toBeHidden();

  // 新增模型协议默认 Completion（OpenAI Chat Completions），不靠探测写入
  const apiTypeSelects = page.locator('select[title^="该模型使用的 API 协议"]');
  await expect(apiTypeSelects).toHaveCount(2);
  await expect(apiTypeSelects.nth(0)).toHaveValue('OpenAI');
  await expect(apiTypeSelects.nth(1)).toHaveValue('OpenAI');

  // 探测值立刻可见（specs/061 AC-1）：打开第一个模型（mock-model）的弹层，
  // context 是探测到的 73728，output 是按窗口 0.15 派生的 11059
  await openModelSettings(page);
  await expect(limitInputs(page).context).toHaveValue('73728');
  await expect(limitInputs(page).output).toHaveValue('11059');

  // 可编辑（AC-6）：改成 65536 / 9000 后保存，落盘就是改后的值
  await limitInputs(page).context.fill('65536');
  await limitInputs(page).output.fill('9000');
  await modelSettingsPopup(page).getByRole('button', { name: '应用', exact: true }).click();
  await expect(modelSettingsPopup(page)).toBeHidden();

  await page.getByRole('button', { name: '保存', exact: true }).click();
  const saved = await host.waitForSent('saveLLMConfig', 15_000);
  expect(saved.providers[0].modelLimits['mock-model']).toEqual({ context: 65536, output: 9000 });
  // 保存载荷不再有 modelContexts：探测结果只经显式值落盘（AC-13）
  expect(saved.providers[0].modelContexts).toBeUndefined();
});

test('US-23 自动获取：没有探测候选时弹层显示注册表解析值', async () => {
  const { page, host } = handle;
  // 服务商没返回任何窗口 → 探测派生对为 null，弹层只能显示解析值
  await host.setFetchModelResults({
    models: ['mock-model', 'probe-model'],
    contexts: {},
    limits: {
      'mock-model': { context: 1024000, output: 128000, probed: null },
      'probe-model': { context: 32768, output: 4096, probed: null },
    },
  });
  await openSettings(page);

  await page.getByRole('button', { name: '自动获取', exact: true }).click();
  await expect(page.getByText('模型列表已更新')).toBeVisible();
  await page.getByRole('button', { name: '确定', exact: true }).click();
  await expect(page.getByText('模型列表已更新')).toBeHidden();

  // 弹层显示宿主解析出的值，不是空框（specs/061 AC-2）
  await openModelSettings(page);
  await expect(limitInputs(page).context).toHaveValue('1024000');
  await expect(limitInputs(page).output).toHaveValue('128000');
  await modelSettingsPopup(page).getByRole('button', { name: '取消', exact: true }).click();
});

test('US-23 自动获取：取消勾选 context 时用解析值覆盖探测回填', async () => {
  const { page, host } = handle;
  // 带上一个新增模型：模型列表发生变化才会让保存带上 provider 表
  await host.setFetchModelResults({
    models: ['mock-model', 'probe-model'],
    contexts: { 'mock-model': 73728 },
  });
  await openSettings(page);

  await page.getByRole('button', { name: '自动获取', exact: true }).click();
  await expect(page.getByText('模型列表已更新')).toBeVisible();

  // context 项有候选 → 默认勾选，可取消勾选
  const contextBox = page.getByRole('checkbox', { name: /尝试获取 context 大小/ });
  await expect(contextBox).toBeChecked();
  await contextBox.uncheck();
  await page.getByRole('button', { name: '确定', exact: true }).click();
  await expect(page.getByText('模型列表已更新')).toBeHidden();

  // 取消勾选后草稿里的探测值被撤回，弹层显示解析值（specs/061 AC-14）
  await openModelSettings(page);
  await expect(limitInputs(page).context).toHaveValue('1024000');
  await expect(limitInputs(page).output).toHaveValue('128000');
  await modelSettingsPopup(page).getByRole('button', { name: '取消', exact: true }).click();

  await page.getByRole('button', { name: '保存', exact: true }).click();
  const saved = await host.waitForSentWhere(
    'saveLLMConfig',
    (m) => Array.isArray(m.providers) && m.providers.length > 0,
    15_000,
  );
  // 上送的是解析值，本次窗口没有被写进去
  expect(saved.providers[0].modelLimits['mock-model']).toEqual({ context: 1024000, output: 128000 });
  expect(saved.providers[0].modelContexts).toBeUndefined();
});

test('US-23 自动获取：context 项按候选数置灰', async () => {
  const { page, host } = handle;
  // 服务商未返回上下文窗口 → context 勾选项不可用
  await host.setFetchModelResults({
    models: ['mock-model'],
    contexts: {},
  });
  await openSettings(page);

  await page.getByRole('button', { name: '自动获取', exact: true }).click();
  await expect(page.getByText('模型列表已更新')).toBeVisible();

  await expect(page.getByText('自动检测 API 协议')).toHaveCount(0);
  const contextBox = page.getByRole('checkbox', { name: /尝试获取 context 大小/ });
  await expect(contextBox).toBeDisabled();
  await expect(contextBox).not.toBeChecked();
  await expect(page.getByText('服务商未返回上下文窗口，现有值保持不变')).toBeVisible();
});

test('US-25 缺失目录很多时列表滚动，按钮固定在滚动区外', async () => {
  const { page, host } = handle;
  const count = 30;
  await host.setConversationSpaces(
    Array.from({ length: count }, (_, i) => ({
      dirName: `gone-${i}`,
      projectPath: `D:/very/long/gone-path-${i}`,
      sizeBytes: 1, fileCount: 1, conversationCount: 1, workspaceMissing: true,
    })),
  );
  await openSettings(page);

  await page.getByRole('button', { name: '统计', exact: true }).click();
  const modal = page.locator('div.fixed', { hasText: '以下目录已不存在' });
  await expect(modal.getByText('D:/very/long/gone-path-0')).toBeVisible();

  // 列表限高滚动：内容高于可视区（.fixed 命中遮罩层，列表在它的子对话框里）
  const scrollInfo = await modal.evaluate((overlay) => {
    const dialog = overlay.firstElementChild as HTMLElement | null;
    if (!dialog) return null;
    for (const child of Array.from(dialog.children)) {
      const el = child as HTMLElement;
      if (el.style?.overflowY === 'auto') {
        return { scrollHeight: el.scrollHeight, clientHeight: el.clientHeight };
      }
    }
    return null;
  });
  expect(scrollInfo).not.toBeNull();
  expect(scrollInfo!.scrollHeight).toBeGreaterThan(scrollInfo!.clientHeight);

  // 按钮在滚动区外：列表未滚动时也直接可见可点
  await expect(modal.getByRole('button', { name: '取消' })).toBeVisible();
  await expect(modal.getByRole('button', { name: '删除' })).toBeVisible();

  // 弹窗宽度按内容自适应、不超过 webview 的 80%（.fixed 是遮罩层，量它的子对话框）
  const dialogWidth = await modal.evaluate((overlay) => {
    const dialog = overlay.firstElementChild as HTMLElement | null;
    return dialog ? dialog.getBoundingClientRect().width : null;
  });
  const viewport = page.viewportSize();
  expect(dialogWidth).not.toBeNull();
  expect(dialogWidth!).toBeLessThanOrEqual((viewport!.width * 0.8) + 1);
});

// ── US-80：thinking 动画风格（specs/062-thinking-animation-style）──────────────

test('US-80 thinking 动画风格随保存提交，宿主回传后即时生效', async () => {
  const { page, host } = handle;
  await host.send({ type: 'setTheme', theme: 'light' });
  await openSettings(page);
  // openSettings 返回的是 h1 的父节点（只盖住 header 行），面板内容区在它外面——
  // 本文件其余用例都是按页面级定位的，这里跟同一口径
  // AC-1：默认选中「帧动画」。分段控件没暴露 checked 语义，选中态只有背景色可观察——
  // 用 harness 色判定，并反向确认另一格不是该色（否则这条断言会恒真）。
  const framesBtn = page.getByRole('button', { name: '帧动画', exact: true });
  const textBtn = page.getByRole('button', { name: '文字动画', exact: true });
  await expect(framesBtn).toHaveCSS('background-color', 'rgb(99, 102, 241)');
  await expect(textBtn).not.toHaveCSS('background-color', 'rgb(99, 102, 241)');

  // AC-11：什么都没改就保存 → 载荷不带该字段（否则每次保存都回写一次 settings.json）。
  // 「保存」固定 closeAfterSave=true（`handleSave` 传死），所以保存后面板已关：
  // 第二次要重开面板，不能再点原来那个按钮。
  await page.getByRole('button', { name: '保存', exact: true }).click();
  await host.waitForSent('saveLLMConfig', 15_000);
  await expect(page.locator('h1', { hasText: '设置' })).toBeHidden();
  const firstSave = (await host.sentAll()).filter((m) => m.type === 'saveLLMConfig').at(-1);
  expect(firstSave?.thinkingAnimation, '未改动时不该上送该字段').toBeUndefined();

  // AC-2：重开改成「文字动画」再保存 → 载荷带该值
  await openSettings(page);
  await textBtn.click();
  await page.getByRole('button', { name: '保存', exact: true }).click();
  await expect
    .poll(
      async () => (await host.sentAll()).filter((m) => m.type === 'saveLLMConfig').length,
      '第二次保存要落地',
    )
    .toBe(2);
  const saves = (await host.sentAll()).filter((m) => m.type === 'saveLLMConfig');
  expect(saves[1].thinkingAnimation).toBe('text');

  // AC-3：宿主（fakeHost）保存成功后回传 llmConfigSaved，thinking 随之换画法——
  // 走真实回执而不是手发一条，才测得到「回传即生效」这条链本身
  await expect(page.locator('h1', { hasText: '设置' })).toBeHidden();

  const started = await host.waitForSent('startNewConversation');
  const sessionId = started.sessionId as string;
  await host.send({ type: 'addMessage', sessionId, role: 'user', content: '让时间线不为空的一条消息' });
  await host.send({ type: 'showThinkingAnimation', sessionId, show: true });
  await expect(page.locator('.msg-timeline-item .thinking-frames')).toHaveCount(0);
  await expect(page.locator('.ripple-dot-container')).toHaveCount(1);
  await expect(page.locator('.thinking-cursor-wrapper')).toHaveCount(1);
});

test('US-80 预览两格是真渲染：随主题换素材、都在播、不进读屏顺序', async () => {
  const { page, host } = handle;
  await host.send({ type: 'setTheme', theme: 'light' });
  // openSettings 的返回值只覆盖 header 行，面板内容区在它外面：一律页面级定位
  await openSettings(page);

  const preview = page.locator('.thinking-preview');
  // AC-9：整块 aria-hidden——ThinkingFrames 的 aria-label 是「正在思考」，那是消息区用来
  // 报状态的；面板里没有任何思考在进行，念出来就是谎报。
  await expect(preview).toHaveAttribute('aria-hidden', 'true');
  await expect(preview.locator('.thinking-preview-cell')).toHaveCount(2);

  const frames = preview.locator('.thinking-frames');
  await expect(frames).toHaveCount(1);
  const read = () => frames.evaluate((el) => {
    const cs = getComputedStyle(el);
    return { bg: cs.backgroundImage, anim: cs.animationName, w: Math.round(el.getBoundingClientRect().width) };
  });
  const shot = await read();
  expect(shot.bg, '浅色主题的预览要取浅色素材').toContain('light_sprite.png');
  // AC-6/FR-004：预览与消息区是同一份渲染实现 → 同一个显示帧宽（200px）与同两条动画
  expect(shot.w).toBe(200);
  expect(shot.anim).toContain('thinking-frames');
  // 文字动画那一格也是真组件在跑（JS 逐字符扫描 + 光标块），不是画出来的示意图
  await expect(preview.locator('.thinking-cursor-wrapper')).toHaveCount(1);

  // AC-7：改草稿取值不改变预览的内容与播放状态——选中态只在选项控件上
  await page.getByRole('button', { name: '文字动画', exact: true }).click();
  const afterToggle = await read();
  expect(afterToggle.bg).toBe(shot.bg);
  expect(afterToggle.anim).toBe(shot.anim);

  // AC-8：主题切换 → 预览跟着换素材（与消息区拿同一张图）
  await host.send({ type: 'setTheme', theme: 'dark' });
  await expect.poll(async () => (await read()).bg, '深色主题的预览要取深色素材')
    .toContain('dark_sprite.png');
});

test('US-80 只改 thinking 动画风格：计入脏改动，放弃后重开仍是保存前的值', async () => {
  const { page, host } = handle;
  await openSettings(page);
  await page.getByRole('button', { name: '文字动画', exact: true }).click();

  // 这一项漏进 isDirty 的话，关闭不弹确认、用户的选择被静默丢掉
  await page.locator('button[title="关闭"]').click();
  await expect(page.getByText('放弃修改？')).toBeVisible();
  await page.getByRole('button', { name: '放弃修改' }).click();
  await expect(page.locator('h1', { hasText: '设置' })).toBeHidden();
  const saves = (await host.sentAll()).filter((m) => m.type === 'saveLLMConfig');
  expect(saves, '放弃改动不该发出保存').toHaveLength(0);

  // 重开：草稿回到保存前的取值（帧动画仍是选中态）
  await openSettings(page);
  await expect(page.getByRole('button', { name: '帧动画', exact: true }))
    .toHaveCSS('background-color', 'rgb(99, 102, 241)');
});

test('US-80 面板载荷里风格取值非法：不打开面板，修正后照常打开', async () => {
  const { page, host } = handle;
  const payload = {
    type: 'showLLMConfig' as const,
    baseURL: 'http://alpha.local:9/v1',
    apiKey: 'sk-test',
    webSearch: false,
    thinkingEffort: 'high',
    compactLevel: 'medium' as const,
    defaultAgentMode: 'risk',
    language: 'zh',
    fontSize: 'medium',
    activeProvider: 'alpha.local:9',
    providers: [{
      key: 'alpha.local:9',
      baseURL: 'http://alpha.local:9/v1',
      apiKey: 'sk-test',
      models: ['mock-model'],
      defaultModel: 'mock-model',
      modelConfigs: { 'mock-model': { apiType: 'OpenAI', context: 1024000, output: 128000 } },
    }],
    mcpServers: [],
  };

  // 非法取值：载荷字段必选且要在清单内，否则是协议错误——不打开面板，也不猜值渲染
  // （`docs/hosts/webview-facts.md` 第 6 节）
  await host.send({ ...payload, thinkingAnimation: 'wobble' });
  await expect(page.locator('h1', { hasText: '设置' })).toHaveCount(0);

  // 同一条载荷只把取值改对 → 面板打开。反证上一步不是「环境没准备好」造成的空白。
  await host.send({ ...payload, thinkingAnimation: 'frames' });
  await expect(page.locator('h1', { hasText: '设置' })).toBeVisible();
});
