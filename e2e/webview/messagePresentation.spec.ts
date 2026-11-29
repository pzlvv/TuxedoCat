import { test, expect } from '@playwright/test';
import { openWebviewView } from '../helpers/webviewHarness';
import type { WebviewHandle } from '../helpers/webviewHarness';

/**
 * US-13 Mermaid 预览 / US-16 长消息折叠与用户消息置顶 / US-17 压缩历史展开 /
 * US-50 联网工具卡片（WebSearch / WebFetch）
 *
 * 场景级：真实 webview bundle + 假宿主应答（`e2e/helpers/fakeHost.ts`）。
 */

let handle: WebviewHandle;

test.beforeEach(async ({ browser }) => {
  handle = await openWebviewView(browser, process.cwd().replace(/[\\/]e2e$/, ''));
});

test.afterEach(async () => {
  await handle.close();
});

test('US-13 mermaid 代码块带「预览图表」按钮，点击上报 openMermaidPreview', async () => {
  const { page, host } = handle;
  await host.setTurn({
    text: '```mermaid\ngraph TD; A-->B; B-->C;\n```\n',
    chunkDelayMs: 10,
  });
  await page.fill('textarea.input-textarea', '画个流程图');
  await page.press('textarea.input-textarea', 'Enter');

  const previewButton = page.locator('button[title="预览图表"]');
  await expect(previewButton).toBeVisible({ timeout: 15_000 });
  await previewButton.click();

  // 宿主收到图表源码（US-13 验收 1）
  const sent = await host.waitForSent('openMermaidPreview');
  expect(String(sent.code)).toContain('graph TD');
  expect(String(sent.code)).toContain('A-->B');
});

test('US-16 超长用户消息默认折叠，可展开/收起', async () => {
  const { page, host } = handle;
  await host.setTurn({ text: '收到。', chunkDelayMs: 10 });
  // 重复正文 + 唯一结尾，确保只有展开后才会渲染完整高度
  const longText = `${'这是一段超长的用户消息，用来触发用户气泡的折叠判定。'.repeat(30)}【末尾独特结尾标记】`;
  await page.fill('textarea.input-textarea', longText);
  await page.press('textarea.input-textarea', 'Enter');
  await host.waitForSent('sendMessage');

  // 默认折叠：出现「显示完整内容」切换（US-16 验收 1）；折叠态没有「收起」
  const expandButton = page.getByText('显示完整内容');
  await expect(expandButton).toBeVisible({ timeout: 15_000 });
  await expect(page.getByText('收起', { exact: true })).toBeHidden();

  // 展开：内容容器放开高度（展开态不再判定为截断），切换变「收起」
  await expandButton.click();
  await expect(page.getByText('收起', { exact: true })).toBeVisible();
  await expect(page.getByText('显示完整内容')).toBeHidden();
  const expanded = await page.evaluate(() => {
    const el = Array.from(document.querySelectorAll('.messages-container p'))
      .find((n) => n.textContent?.includes('末尾独特结尾标记')) as HTMLElement | undefined;
    if (!el) return null;
    const clip = el.closest('div[style*="max-height"], div.overflow-hidden') as HTMLElement | null;
    return clip ? { clipped: clip.scrollHeight > clip.clientHeight + 2 } : { clipped: false };
  });
  expect(expanded?.clipped).toBe(false);

  // 再收起：回到折叠态（截断判定重新生效）
  await page.getByText('收起', { exact: true }).click();
  await expect(page.getByText('显示完整内容')).toBeVisible();
});

test('US-16 窗口宽度变化改变折行数时，折叠入口随之更新', async () => {
  const { page, host } = handle;
  await host.setTurn({ text: '收到。', chunkDelayMs: 10 });
  // 宽视口约 2 行（放得下），收窄后折成 7 行左右（超出折叠高度）
  const text = `${'窗口宽度变化会改变这段用户消息的折行数。'.repeat(8)}【宽度标记】`;
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.fill('textarea.input-textarea', text);
  await page.press('textarea.input-textarea', 'Enter');
  await host.waitForSent('sendMessage');
  await expect(page.getByText('【宽度标记】')).toBeVisible({ timeout: 15_000 });

  // 宽视口：内容完整放得下，不显示折叠入口
  await expect(page.getByText('显示完整内容')).toBeHidden();

  // 收窄视口：折行数增加、超出折叠高度 → 折叠入口出现（US-16 验收 1）
  await page.setViewportSize({ width: 360, height: 800 });
  await expect(page.getByText('显示完整内容')).toBeVisible({ timeout: 5_000 });

  // 再拉宽：重新放得下 → 折叠入口消失
  await page.setViewportSize({ width: 1280, height: 800 });
  await expect(page.getByText('显示完整内容')).toBeHidden({ timeout: 5_000 });
});

test('US-16 用户消息滚出视口顶部时吸附置顶，点击回到原位', async ({ browserName }) => {
  test.skip(browserName !== 'chromium', '吸附测量依赖真实布局');
  const { page, host } = handle;
  // 压低视口 + 拉高每轮回复，保证滚动容器可滚
  await page.setViewportSize({ width: 1280, height: 480 });
  await host.setTurn({ text: `回答正文开头。\n\n${'这是较长的回答段落，用来把内容撑高。'.repeat(12)}\n\n`, chunkDelayMs: 5 });

  // 三轮对话：中间的用户消息是置顶断言对象。
  //
  // 每轮必须等**轮次结束**（`turnsDone` 计数）再做下一轮 / 布局测量：下面的吸附测量读的是
  // 消息的最终高度，而助手回复是流式增长的。只等用户气泡可见时，回复可能还在流中——
  // 单独跑时流得快、赶得上；全量车道（`workers=1` 连跑数百条）负载下流式 rAF 被挤压，
  // 测量就会落在「回复只渲染了一半」的中间态上，得到错的置顶候选（US-16 曾因此偶发红）。
  for (const [index, label] of ['第一条用户消息', '第二条用户消息', '第三条用户消息'].entries()) {
    await page.fill('textarea.input-textarea', label);
    await page.press('textarea.input-textarea', 'Enter');
    await expect(page.getByText(`${label}`).first()).toBeVisible({ timeout: 15_000 });
    await page.waitForFunction(
      (expected: number) => (window as any).__fakeHost.turnsDone >= expected,
      index + 1,
      { timeout: 30_000 },
    );
  }

  // 把「第二条用户消息」滚到容器顶部之上：该消息吸附为置顶条（data-pinned）
  await page.evaluate(() => {
    const container = document.querySelector('.messages-container') as HTMLElement | null;
    if (!container) throw new Error('messages-container 不存在');
    const leaf = Array.from(container.querySelectorAll('*')).find((el) =>
      el.childElementCount === 0 && el.textContent === '第二条用户消息');
    if (!leaf) throw new Error('找不到目标用户消息文本节点');
    // 按置顶包裹层（含 padding/边框）整体滚出容器顶边，触发 sticky 吸附
    const wrapper = (leaf as HTMLElement).closest('.user-msg-pin') ?? leaf;
    const cr = container.getBoundingClientRect();
    const wr = wrapper.getBoundingClientRect();
    container.scrollTop += (wr.top - cr.top) + wr.height + 8;
  });
  const pinned = page.locator('[data-pinned="true"]');
  await expect(pinned).toBeVisible({ timeout: 5_000 });
  await expect(pinned).toContainText('第二条用户消息');

  // 点击置顶条空白处：跳回原位（US-16 验收 2）。跳回后「第二条」不再置顶；上一条用户
  // 消息此刻仍在视口之上，按 sticky 吸附规则会接替成为置顶条——所以断言「第二条不再是
  // 置顶条」，而不是「完全没有置顶条」：后者只在 clearPinned 到下一次重算之间那一帧成立，
  // CI（Linux headless）上必红（specs/defects/pinned-jump-repins-previous-message.md）。
  await pinned.click({ position: { x: 40, y: 8 } });
  await expect
    .poll(
      async () => (await page.locator('[data-pinned="true"]').allTextContents())
        .some((text) => text.includes('第二条用户消息')),
      { timeout: 5_000 },
    )
    .toBe(false);

  // 跳回原位：第二条消息的置顶包裹层回到内容区顶部（吸附偏移 = 容器上内边距 16px）
  const restoredTop = await page.evaluate(() => {
    const container = document.querySelector('.messages-container') as HTMLElement | null;
    if (!container) return null;
    const leaf = Array.from(container.querySelectorAll('*')).find((el) =>
      el.childElementCount === 0 && el.textContent === '第二条用户消息');
    const wrapper = leaf ? (leaf.closest('.user-msg-pin') as HTMLElement | null) : null;
    return wrapper ? wrapper.getBoundingClientRect().top - container.getBoundingClientRect().top : null;
  });
  expect(restoredTop).not.toBeNull();
  expect(restoredTop as number).toBeGreaterThanOrEqual(-1);
  expect(restoredTop as number).toBeLessThan(60);
});
test('US-16 置顶条只铺内容区：不盖滚动条槽、无延伸层', async ({ browserName }) => {
  // US-16 验收 2（L2 改版）基线锁：置顶条是单层渲染——sticky 容器的负边距背景铺到
  // 滚动条槽左缘为止，滚动条槽上没有任何延伸/覆盖元素。历史上曾用容器外延伸层把
  // 背景接到滚动条上，两层拼接在合成器滚动下必然撕裂（specs/defects/
  // pinned-gutter-cover-stale-height*），已随本基线整体移除；此用例防止它悄悄回来。
  test.skip(browserName !== 'chromium', '吸附测量依赖真实布局');
  const { page, host } = handle;
  await page.setViewportSize({ width: 1280, height: 480 });
  await host.setTurn({ text: `回答正文开头。\n\n${'这是较长的回答段落，用来把内容撑高。'.repeat(12)}\n\n`, chunkDelayMs: 5 });

  for (const [index, label] of ['第一条用户消息', '第二条用户消息', '第三条用户消息'].entries()) {
    await page.fill('textarea.input-textarea', label);
    await page.press('textarea.input-textarea', 'Enter');
    await expect(page.getByText(`${label}`).first()).toBeVisible({ timeout: 15_000 });
    // 同上一用例：等轮次结束再继续，否则流式回复会让布局测量读到中间高度
    await page.waitForFunction(
      (expected: number) => (window as any).__fakeHost.turnsDone >= expected,
      index + 1,
      { timeout: 30_000 },
    );
  }

  // 把「第二条用户消息」吸附到容器顶（静态位置略越过顶边即被 sticky 拦下）
  await page.evaluate(() => {
    const container = document.querySelector('.messages-container') as HTMLElement | null;
    if (!container) throw new Error('messages-container 不存在');
    const leaf = Array.from(container.querySelectorAll('*')).find((el) =>
      el.childElementCount === 0 && el.textContent === '第二条用户消息');
    if (!leaf) throw new Error('找不到目标用户消息文本节点');
    const wrapper = (leaf as HTMLElement).closest('.user-msg-pin') ?? leaf;
    const cr = container.getBoundingClientRect();
    const wr = wrapper.getBoundingClientRect();
    container.scrollTop += (wr.top - cr.top) + 4;
  });
  const pinned = page.locator('[data-pinned="true"]');
  await expect(pinned).toBeVisible({ timeout: 5_000 });
  await expect(pinned).toContainText('第二条用户消息');

  // 无延伸层：不存在任何盖在滚动条上的置顶背景元素
  await expect(page.locator('.pin-gutter-cover')).toHaveCount(0);

  // 置顶条右缘 = 滚动条槽左缘（内容区整宽）：左右都留 1.5px 取整容差
  const edges = await page.evaluate(() => {
    const container = document.querySelector('.messages-container') as HTMLElement;
    const p = document.querySelector('[data-pinned="true"]') as HTMLElement;
    const cRect = container.getBoundingClientRect();
    const pRect = p.getBoundingClientRect();
    return { pinnedRight: pRect.right, contentRight: cRect.left + container.clientWidth };
  });
  expect(Math.abs(edges.pinnedRight - edges.contentRight)).toBeLessThanOrEqual(1.5);
});

/**
 * US-17 验收 2（specs/048）：多次压缩后逐层展开——N 次压缩对应 N 次点击，
 * 每点一次在已显示内容之前补入更早一代，全部展开后按钮消失。
 */
test('US-17 压缩历史逐层展开：三次点击展开三代，末次后按钮消失', async () => {
  const { page, host } = handle;
  const started = await host.waitForSent('startNewConversation');
  const sessionId = started.sessionId as string;

  // 会话加载：有归档，消息区是压缩后形态（最新一代摘要 + 保留区）
  await host.setConversations([{
    sessionId,
    title: '压缩过三次的会话',
    createdAt: Date.now(),
    updatedAt: Date.now(),
    messageCount: 3,
    hasCompactArchive: true,
    messages: [
      { type: 'user', uuid: 'sum-c', parentUuid: null, timestamp: Date.now(), isCompactSummary: true, message: { role: 'user', content: '摘要 C' } },
      { type: 'user', uuid: 'r-1', parentUuid: 'sum-c', timestamp: Date.now(), message: { role: 'user', content: '保留区' } },
    ],
  }]);
  await page.locator('button[title="对话历史"]').click();
  const historyDropdown = page.locator('.conversation-dropdown');
  await expect(historyDropdown.getByText('压缩过三次的会话')).toBeVisible();
  await historyDropdown.getByText('压缩过三次的会话').click();
  await expect(page.getByText('摘要 C', { exact: false })).toBeVisible({ timeout: 10_000 });

  const expandButton = page.getByRole('button', { name: '展开压缩的对话历史' });
  await expect(expandButton).toBeVisible();

  // 三代归档的完整序列：各代原文 + 各代摘要，最后接保留区。分界落在上一代摘要上。
  await host.setExpandedMessages([
    { role: 'user', content: '第一代原文' },
    { role: 'user', content: '摘要 A', isCompactSummary: true },
    { role: 'user', content: '第二代原文' },
    { role: 'user', content: '摘要 B', isCompactSummary: true },
    { role: 'user', content: '第三代原文' },
    { role: 'user', content: '摘要 C', isCompactSummary: true },
    { role: 'user', content: '保留区' },
  ], [0, 1, 3]);

  // 第 1 次点击：只展开最新一代——更早的两代都还看不到
  await expandButton.click();
  await expect(page.getByText('第三代原文', { exact: false })).toBeVisible({ timeout: 10_000 });
  await expect(page.getByText('第一代原文', { exact: false })).toHaveCount(0);
  await expect(page.getByText('第二代原文', { exact: false })).toHaveCount(0);
  await expect(expandButton).toBeVisible();

  // 第 2 次点击：再多一代（不重新向宿主索取归档）
  const expandRequests = (await host.sentAll()).filter((m) => m.type === 'expandCompact').length;
  await expandButton.click();
  await expect(page.getByText('第二代原文', { exact: false })).toBeVisible({ timeout: 10_000 });
  await expect(page.getByText('第一代原文', { exact: false })).toHaveCount(0);
  // 断言消息走 expect 的第二参：Playwright 的 toBe 只收一个参数，写成
  // toBe(value, message) 是 TS2554（check-types:e2e 拦下）
  expect(
    (await host.sentAll()).filter((m) => m.type === 'expandCompact').length,
    '后续层用已取到的缓存，不再读盘',
  ).toBe(expandRequests);

  // 第 3 次点击：全部展开，按钮消失
  await expandButton.click();
  await expect(page.getByText('第一代原文', { exact: false })).toBeVisible({ timeout: 10_000 });
  await expect(page.getByRole('button', { name: '展开压缩的对话历史' })).toHaveCount(0);
});

test('US-50 WebSearch / WebFetch 工具卡片渲染查询词与 URL', async () => {
  const { page, host } = handle;
  const started = await host.waitForSent('startNewConversation');
  const sessionId = started.sessionId as string;
  await host.send({ type: 'addMessage', sessionId, role: 'user', content: '查一下' });
  await host.send({
    type: 'addMessage',
    sessionId,
    role: 'toolcall',
    content: '',
    toolName: 'WebSearch',
    toolArgs: { query: 'DeepSeek V4 发布' },
    toolCallId: 'ws-card-1',
    status: 'running',
  });
  await host.send({
    type: 'addMessage',
    sessionId,
    role: 'toolcall',
    content: '',
    toolName: 'WebFetch',
    toolArgs: { url: 'https://example.com/v4-article' },
    toolCallId: 'wf-card-1',
    status: 'running',
  });

  // 搜索卡：标题用真实工具名，显示查询词
  const searchCard = page.locator('div', { hasText: 'WebSearch' }).filter({ hasText: 'DeepSeek V4 发布' }).first();
  await expect(searchCard).toBeVisible({ timeout: 10_000 });

  // 抓取卡：复用同一卡片的 open_page 形态，显示 URL
  const fetchCard = page.locator('div', { hasText: 'WebFetch' }).filter({ hasText: 'https://example.com/v4-article' }).first();
  await expect(fetchCard).toBeVisible({ timeout: 10_000 });
});

test('once 通知：末位显示、就地更新保留、新节点先删、重开从 meta 恢复（specs/014）', async () => {
  const { page, host } = handle;
  const started = await host.waitForSent('startNewConversation');
  const sessionId = started.sessionId as string;

  // 用户消息先行（时间线分组以首条用户消息为段起点），再落一张运行中的工具卡片（「既有节点」）
  await host.send({ type: 'addMessage', sessionId, role: 'user', content: '跑一下' });
  const card = { type: 'addMessage', sessionId, role: 'toolcall', content: '', toolName: 'Bash', toolArgs: { command: 'ls', description: 'List files' }, toolCallId: 'bash-once-1', status: 'running' };
  await host.send(card);

  // once 通知到达：系统消息样式（info 图标 + 斜体文本）节点显示
  await host.send({ type: 'addMessage', sessionId, role: 'system', content: '*User Interrupted*', once: true });
  const onceNode = page.getByText('*User Interrupted*', { exact: true });
  await expect(onceNode).toBeVisible({ timeout: 10_000 });

  // 既有节点就地更新（同 toolCallId 走去重分支，状态推进）：once 保留——
  // 若误走追加分支，once 会在这里被删掉，本断言即红
  await host.send({ ...card, status: 'success' });
  await expect(onceNode).toBeVisible();

  // 新节点（用户消息）追加：once 先删
  await host.send({ type: 'addMessage', sessionId, role: 'user', content: '继续下一轮' });
  await expect(page.getByText('继续下一轮')).toBeVisible({ timeout: 10_000 });
  await expect(onceNode).toHaveCount(0);

  // 整批替换（压缩重放）：时间线不再有末位提示
  await host.send({ type: 'addMessage', sessionId, role: 'system', content: '*User Interrupted*', once: true });
  await expect(onceNode).toBeVisible({ timeout: 10_000 });
  await host.send({ type: 'messagesReplaced', sessionId, messages: [{ role: 'user', content: '历史消息' }] });
  await expect(page.getByText('历史消息')).toBeVisible({ timeout: 10_000 });
  await expect(onceNode).toHaveCount(0);

  // 重开对话：core 记在 meta.json 的 `onceMessage` 恢复到时间线末位
  // （一个对话至多一条，随 conversationLoaded 的 metadata 下发）
  await host.setConversations([{
    sessionId: 'sess-once', title: '带通知的会话',
    createdAt: Date.now(), updatedAt: Date.now(), messageCount: 1,
    onceMessage: { role: 'system', content: '*User Interrupted*' },
    messages: [
      { type: 'user', uuid: 'u-once', parentUuid: null, timestamp: Date.now(), message: { role: 'user', content: '历史消息' } },
    ],
  }]);
  await page.locator('button[title="对话历史"]').click();
  const historyDropdown = page.locator('.conversation-dropdown');
  await expect(historyDropdown.getByText('带通知的会话')).toBeVisible();
  await historyDropdown.getByText('带通知的会话').click();
  await expect(onceNode).toBeVisible({ timeout: 10_000 });
  await expect(page.getByText('历史消息')).toBeVisible();
});

test('US-73 LLM 失败通知带重试按钮：点击剥除并上报 retryQuery，其他 once 无按钮（specs/036）', async () => {
  const { page, host } = handle;
  const started = await host.waitForSent('startNewConversation');
  const sessionId = started.sessionId as string;

  // 用户消息先行 + LLM 失败 once 通知：通知末尾出现「重试」按钮
  await host.send({ type: 'addMessage', sessionId, role: 'user', content: '触发一次失败' });
  await host.send({
    type: 'addMessage', sessionId, role: 'system',
    content: '❌ **LLM API Error**\n\n```\nconnect timeout\n```',
    once: true, noticeKind: 'llmError',
  });
  const failNode = page.getByText('LLM API Error', { exact: false }).first();
  await expect(failNode).toBeVisible({ timeout: 10_000 });
  const retryButton = page.getByRole('button', { name: '重试' });
  await expect(retryButton).toBeVisible();

  // 其他 once 通知（不带 noticeKind）不渲染按钮：新 once 先替换旧失败通知
  await host.send({ type: 'addMessage', sessionId, role: 'system', content: '*User Interrupted*', once: true });
  await expect(page.getByText('*User Interrupted*', { exact: true })).toBeVisible({ timeout: 10_000 });
  await expect(retryButton).toHaveCount(0);

  // 失败通知再次到达（重试再败的替换口径）：按钮恢复
  await host.send({
    type: 'addMessage', sessionId, role: 'system',
    content: '❌ **LLM API Error**\n\n```\nconnect timeout\n```',
    once: true, noticeKind: 'llmError',
  });
  await expect(retryButton).toBeVisible({ timeout: 10_000 });

  // 点击：本视图 once 节点立即剥除（FR-004），宿主收到 retryQuery（FR-003）
  await retryButton.click();
  await expect(failNode).toHaveCount(0);
  const sent = await host.waitForSent('retryQuery');
  expect(sent.sessionId).toBe(sessionId);

  // 重开对话：meta 恢复的失败通知（onceMessage 带 noticeKind）按钮照常渲染
  await host.setConversations([{
    sessionId: 'sess-retry', title: '带失败通知的会话',
    createdAt: Date.now(), updatedAt: Date.now(), messageCount: 1,
    onceMessage: { role: 'system', content: '❌ **LLM API Error**', noticeKind: 'llmError' as const },
    messages: [
      { type: 'user', uuid: 'u-retry', parentUuid: null, timestamp: Date.now(), message: { role: 'user', content: '历史消息' } },
    ],
  }]);
  await page.locator('button[title="对话历史"]').click();
  const historyDropdown = page.locator('.conversation-dropdown');
  await expect(historyDropdown.getByText('带失败通知的会话')).toBeVisible();
  await historyDropdown.getByText('带失败通知的会话').click();
  await expect(page.getByText('LLM API Error', { exact: false }).first()).toBeVisible({ timeout: 10_000 });
  await expect(page.getByRole('button', { name: '重试' })).toBeVisible();
});

test('US-2 中断通知带「继续」：点击剥除并上报 retryQuery，复用重试链路', async () => {
  const { page, host } = handle;
  const started = await host.waitForSent('startNewConversation');
  const sessionId = started.sessionId as string;

  // 用户消息先行 + 带类别标记的中断 once 通知：通知文本后出现「继续」入口
  await host.send({ type: 'addMessage', sessionId, role: 'user', content: '跑一下' });
  await host.send({
    type: 'addMessage', sessionId, role: 'system',
    content: '*User Interrupted*', once: true, noticeKind: 'userInterrupted',
  });
  const onceNode = page.getByText('*User Interrupted*', { exact: true });
  await expect(onceNode).toBeVisible({ timeout: 10_000 });
  const continueEntry = page.getByRole('button', { name: '继续' });
  await expect(continueEntry).toBeVisible();

  // 不带类别标记的同文案 once 通知不出现入口：新 once 先替换旧通知
  await host.send({ type: 'addMessage', sessionId, role: 'system', content: '*User Interrupted*', once: true });
  await expect(onceNode).toBeVisible();
  await expect(continueEntry).toHaveCount(0);

  // 带标记的通知再次到达（再次中断的替换口径）：入口恢复
  await host.send({
    type: 'addMessage', sessionId, role: 'system',
    content: '*User Interrupted*', once: true, noticeKind: 'userInterrupted',
  });
  await expect(continueEntry).toBeVisible({ timeout: 10_000 });

  // 点击：本视图 once 节点立即剥除，宿主收到与「重试」同一条 retryQuery 上行
  await continueEntry.click();
  await expect(onceNode).toHaveCount(0);
  const sent = await host.waitForSent('retryQuery');
  expect(sent.sessionId).toBe(sessionId);

  // 重开对话：meta 恢复的中断通知（onceMessage 带 noticeKind）入口照常渲染
  await host.setConversations([{
    sessionId: 'sess-continue', title: '带中断通知的会话',
    createdAt: Date.now(), updatedAt: Date.now(), messageCount: 1,
    onceMessage: { role: 'system', content: '*User Interrupted*', noticeKind: 'userInterrupted' as const },
    messages: [
      { type: 'user', uuid: 'u-continue', parentUuid: null, timestamp: Date.now(), message: { role: 'user', content: '历史消息' } },
    ],
  }]);
  await page.locator('button[title="对话历史"]').click();
  const historyDropdown = page.locator('.conversation-dropdown');
  await expect(historyDropdown.getByText('带中断通知的会话')).toBeVisible();
  await historyDropdown.getByText('带中断通知的会话').click();
  await expect(page.getByText('*User Interrupted*', { exact: true })).toBeVisible({ timeout: 10_000 });
  await expect(page.getByRole('button', { name: '继续' })).toBeVisible();
});
