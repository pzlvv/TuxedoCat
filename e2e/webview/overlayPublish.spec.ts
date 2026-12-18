import { test, expect, type Browser, type Page } from '@playwright/test';
import { openWebviewView } from '../helpers/webviewHarness';
import { fakeHostInit, FAKE_HOST_INIT } from '../helpers/fakeHost';

/**
 * Overlay 分支发布（specs/065 / US-81）的 webview 场景用例。
 *
 * 真实 webview bundle + 假宿主应答：这一层验**用户能看见的那半边**——入口显隐、
 * 对话列表 ⋯ 菜单（唯一发布入口）、ready / blocked、分支名弹框、branch-exists 内联错误、
 * 成功结果，以及 Electron 多视图与 VS Code 单视图的同一套交互。Core 侧的 base / 视图分支判据、
 * bundle / 原子 ref 创建由 `core-rs/src/work_view_publish_tests.rs` 与
 * `work_view_tests.rs` 锁定；真实 overlay + git 的整链路按既有 overlay e2e 豁免口径。
 *
 * 运行：`npm run test:e2e:webview -- overlayPublish`
 */

const REPO_ROOT = process.cwd().replace(/[\\/]e2e$/, '');
const SESSION = 'sess-overlay-publish';

const READY_STATE = {
  kind: 'ready',
  reason: null,
  message: '',
  baseBranch: 'main',
  baseCommit: '1111111111111111111111111111111111111111',
  viewBranch: 'main',
  viewCommit: '2222222222222222222222222222222222222222',
  suggestedBranch: 'overlay/e2e',
  uncommittedChanges: false,
};

const BLOCKED_STATE = {
  kind: 'blocked',
  reason: 'branch-mismatch',
  message: 'base 当前分支是 main，视图当前分支是 feature；两者必须同名',
  baseBranch: 'main',
  baseCommit: '1111111111111111111111111111111111111111',
  viewBranch: 'feature',
  viewCommit: '2222222222222222222222222222222222222222',
  suggestedBranch: 'overlay/e2e',
  uncommittedChanges: false,
};

interface SeedOptions {
  storage: 'workspace' | 'isolated';
  parentSessionId?: string;
  title?: string;
}

function seed(options: SeedOptions): Record<string, unknown> {
  return {
    sessionId: SESSION,
    title: options.title ?? '发布测试',
    createdAt: Date.now() - 60_000,
    updatedAt: Date.now() - 30_000,
    messageCount: 1,
    storage: options.storage,
    ...(options.parentSessionId ? { parentSessionId: options.parentSessionId } : {}),
    messages: [
      {
        type: 'user',
        uuid: 'u-publish-1',
        parentUuid: null,
        timestamp: Date.now() - 60_000,
        message: { role: 'user', content: '准备发布' },
      },
    ],
  };
}

async function loadConversation(
  browser: Browser,
  init: string,
  options: SeedOptions,
): Promise<Awaited<ReturnType<typeof openWebviewView>>> {
  const handle = await openWebviewView(browser, REPO_ROOT, init);
  const title = options.title ?? '发布测试';
  await handle.host.setConversations([seed(options)]);
  await handle.page.locator('button[title="对话历史"]').click();
  await expect(handle.page.locator('.conversation-dropdown')).toBeVisible();
  await handle.page.locator('.conversation-dropdown').getByText(title).first().click();
  await expect(handle.page.locator('h1')).toContainText(title, { timeout: 10_000 });
  return handle;
}

/** 对话列表项的 ⋯ 菜单点「发布Overlay到分支...」（唯一发布入口）。 */
async function openPublishFromMore(page: Page, title = '发布测试'): Promise<void> {
  await page.locator('button[title="对话历史"]').click();
  const dropdown = page.locator('.conversation-dropdown');
  await expect(dropdown).toBeVisible();
  const row = dropdown.locator('.group').filter({ hasText: title }).first();
  await row.hover();
  await row.locator('button[title="更多"]').click();
  const publishItem = page.getByRole('button', { name: '发布Overlay到分支...' });
  await expect(publishItem).toBeEnabled();
  await publishItem.click();
}

let handle: Awaited<ReturnType<typeof openWebviewView>> | null = null;

test.afterEach(async () => {
  await handle?.close();
  handle = null;
});

test('US-81 单视图：⋯ 菜单 → 分支名弹框 → 发布成功', async ({ browser }) => {
  handle = await loadConversation(browser, FAKE_HOST_INIT, { storage: 'isolated' });
  const { page, host } = handle;

  await host.setPublishState(READY_STATE);
  await host.setPublishResult({
    ok: true,
    reason: null,
    message: '',
    branch: 'overlay/release',
    commit: '3333333333333333333333333333333333333333',
  });

  await openPublishFromMore(page);
  await expect(page.locator('[data-overlay-publish-dialog]')).toBeVisible();
  const input = page.locator('[data-overlay-publish-branch]');
  await expect(input).toHaveValue('overlay/e2e');

  await input.fill('overlay/release');
  await page.locator('[data-overlay-publish-confirm]').click();
  await expect(page.locator('[data-overlay-publish-success]')).toContainText('overlay/release');
  expect(await host.publishCalls()).toEqual([
    { sessionId: SESSION, branch: 'overlay/release' },
  ]);
});

test('US-81 对话区域与对话列表右键不弹发布菜单', async ({ browser }) => {
  handle = await loadConversation(browser, FAKE_HOST_INIT, { storage: 'isolated' });
  const { page, host } = handle;
  await host.setPublishState(READY_STATE);

  await page.locator('h1').click({ button: 'right' });
  await expect(page.locator('[data-overlay-publish-menu]')).toHaveCount(0);
  await page.getByText('准备发布').first().click({ button: 'right' });
  await expect(page.locator('[data-overlay-publish-menu]')).toHaveCount(0);
  await page.locator('textarea.input-textarea').click({ button: 'right' });
  await expect(page.locator('[data-overlay-publish-menu]')).toHaveCount(0);

  // 对话列表 portal 到 body：右键列表项同样不打开发布菜单
  await page.locator('button[title="对话历史"]').click();
  const dropdown = page.locator('.conversation-dropdown');
  await expect(dropdown).toBeVisible();
  await dropdown.getByText('发布测试').first().click({ button: 'right' });
  await expect(page.locator('[data-overlay-publish-menu]')).toHaveCount(0);
});

test('US-81 ⋯ 菜单：只收编智能命名并新增发布项', async ({ browser }) => {
  handle = await loadConversation(browser, FAKE_HOST_INIT, { storage: 'isolated' });
  const { page, host } = handle;
  await host.setPublishState(READY_STATE);

  await page.locator('button[title="对话历史"]').click();
  const dropdown = page.locator('.conversation-dropdown');
  const row = dropdown.locator('.group').filter({ hasText: '发布测试' }).first();
  await row.hover();
  await row.locator('button[title="更多"]').click();

  await expect(page.getByRole('button', { name: '智能命名' })).toBeVisible();
  const publishItem = page.getByRole('button', { name: '发布Overlay到分支...' });
  await expect(publishItem).toBeEnabled();
  await publishItem.click();
  await expect(page.locator('[data-overlay-publish-dialog]')).toBeVisible();
  await expect(page.locator('[data-overlay-publish-branch]')).toHaveValue('overlay/e2e');
});

test('US-81 单视图对话列表：isolated 对话显示 Overlay 图标', async ({ browser }) => {
  handle = await loadConversation(browser, FAKE_HOST_INIT, { storage: 'isolated' });
  const { page } = handle;

  await page.locator('button[title="对话历史"]').click();
  const row = page.locator('.conversation-dropdown .group').filter({ hasText: '发布测试' }).first();
  const badge = row.locator('[data-overlay-badge]');
  await expect(badge).toBeVisible();
  await expect(badge).toHaveAttribute('title', /Overlay 对话/);
});

test('US-81 ⋯ 菜单：贴住更多按钮，鼠标移走后保持展开并隐藏消息数', async ({ browser }) => {
  handle = await loadConversation(browser, FAKE_HOST_INIT, { storage: 'isolated' });
  const { page } = handle;

  await page.locator('button[title="对话历史"]').click();
  const row = page.locator('.conversation-dropdown .group').filter({ hasText: '发布测试' }).first();
  await row.hover();
  const toggle = row.locator('[data-conversation-actions-toggle]');
  await toggle.click();

  const menu = page.locator('[data-conversation-actions-menu]');
  await expect(menu).toBeVisible();
  const buttonBox = await toggle.boundingBox();
  const menuBox = await menu.boundingBox();
  if (!buttonBox || !menuBox) throw new Error('菜单或更多按钮没有布局框');
  const gap = menuBox.y - (buttonBox.y + buttonBox.height);
  expect(gap).toBeGreaterThanOrEqual(-1);
  expect(gap).toBeLessThanOrEqual(6);
  expect(Math.abs(menuBox.x + menuBox.width - (buttonBox.x + buttonBox.width))).toBeLessThanOrEqual(2);

  // 鼠标离开对话行后菜单与按钮组仍保持；时间 / 消息数不能重新浮出来压在菜单上。
  await page.mouse.move(2, 2);
  await expect(menu).toBeVisible();
  await expect(row.locator('[data-conversation-actions]')).toBeVisible();
  await expect(row.locator('[data-conversation-meta]')).toBeHidden();
});

test('US-81 blocked 状态：发布项置灰，悬停 hint 显示 branch-mismatch', async ({ browser }) => {
  handle = await loadConversation(browser, FAKE_HOST_INIT, { storage: 'isolated' });
  const { page, host } = handle;

  await host.setPublishState(BLOCKED_STATE);
  await openPublishFromMore(page);
  const menu = page.locator('[data-overlay-publish-menu]');
  await expect(menu).toBeVisible();
  await expect(menu).toContainText('发布到分支…');
  await expect(menu).not.toContainText('不同名');
  await expect(page.locator('[data-overlay-publish-hint]')).toHaveAttribute('title', /不同名/);
  await expect(page.locator('[data-overlay-publish-action="publish"]')).toBeDisabled();
  await expect(page.locator('[data-overlay-publish-dialog]')).toHaveCount(0);
});

test('US-81 branch-exists：弹框保持打开并内联显示错误', async ({ browser }) => {
  handle = await loadConversation(browser, FAKE_HOST_INIT, { storage: 'isolated' });
  const { page, host } = handle;

  await host.setPublishState(READY_STATE);
  await host.setPublishResult({
    ok: false,
    reason: 'branch-exists',
    message: '分支 overlay/e2e 已存在',
    branch: null,
    commit: null,
  });
  await openPublishFromMore(page);
  await expect(page.locator('[data-overlay-publish-dialog]')).toBeVisible();
  await page.locator('[data-overlay-publish-confirm]').click();

  await expect(page.locator('[data-overlay-publish-dialog]')).toBeVisible();
  await expect(page.locator('[data-overlay-publish-error]')).toContainText('分支已存在');
  expect(await host.publishCalls()).toEqual([{ sessionId: SESSION, branch: 'overlay/e2e' }]);
});

test('US-81 入口显隐：workspace 发布项置灰，子代理不弹菜单', async ({ browser }) => {
  handle = await loadConversation(browser, FAKE_HOST_INIT, {
    storage: 'workspace',
    title: '普通对话',
  });
  const { page } = handle;
  // 会话区域右键不再有发布入口
  await page.locator('h1').click({ button: 'right' });
  await expect(page.locator('[data-overlay-publish-menu]')).toHaveCount(0);

  // 对话列表 ⋯ 菜单里的发布项置灰并给出非 Overlay 原因
  await page.locator('button[title="对话历史"]').click();
  const row = page.locator('.conversation-dropdown .group').filter({ hasText: '普通对话' }).first();
  await expect(row.locator('[data-overlay-badge]')).toHaveCount(0);
  await row.hover();
  await row.locator('button[title="更多"]').click();
  const publishItem = page.getByRole('button', { name: '发布Overlay到分支...' });
  await expect(publishItem).toBeDisabled();
  const publishHint = page
    .locator('[data-conversation-actions-menu] span[title]')
    .filter({ hasText: '发布Overlay到分支...' });
  await expect(publishHint).toHaveAttribute('title', /不是 Overlay/);
  await handle.close();

  handle = await loadConversation(browser, FAKE_HOST_INIT, {
    storage: 'isolated',
    parentSessionId: 'parent-session',
    title: '子代理对话',
  });
  await handle.page.locator('h1').click({ button: 'right' });
  await expect(handle.page.locator('[data-overlay-publish-menu]')).toHaveCount(0);
});

test('US-81 新建 Overlay 对话：首条消息受理后对话列表 ⋯ 菜单可发布', async ({ browser }) => {
  // 新建对话的归属随首条消息生效（specs/045 FR-001）；这一轮没有重新加载会话，
  // 归属投影必须跟着受理结果立即生效，不能等下一次 conversationLoaded。
  const init = fakeHostInit(
    { conversationView: 'single', conversationListOwner: 'webview' },
    {
      storageCapabilities: {
        isolatedWorkView: true,
        mountProxy: 'ready',
        deployable: false,
        reason: '',
      },
    },
  );
  handle = await openWebviewView(browser, REPO_ROOT, init);
  const { page, host } = handle;

  await page.waitForSelector('textarea.input-textarea', { timeout: 10_000 });
  await expect(page.locator('input[data-work-view-option]')).toBeVisible();

  await page.locator('input[data-work-view-option]').check();
  await page.fill('textarea.input-textarea', '新建 Overlay 对话');
  await page.press('textarea.input-textarea', 'Enter');

  const message = page.getByText('新建 Overlay 对话').first();
  await expect(message).toBeVisible({ timeout: 10_000 });
  // 受理后上行载荷带 storage=isolated；把这份会话放进对话列表（列表由宿主下发）
  const sent = await host.waitForSent('sendMessage');
  await host.setConversations([{
    sessionId: sent.sessionId,
    title: '新建 Overlay 对话',
    createdAt: Date.now(),
    updatedAt: Date.now(),
    messageCount: 1,
    storage: 'isolated',
  }]);
  await host.setPublishState(READY_STATE);

  await openPublishFromMore(page, '新建 Overlay 对话');
  await expect(page.locator('[data-overlay-publish-dialog]')).toBeVisible();
});

test('US-81 多视图（Electron 浮窗）：同一套 ⋯ 菜单与弹框', async ({ browser }) => {
  // 多视图宿主是「宿主打开某个会话视图」：用注入的 session id 让页面启动即 loadConversation，
  // 不依赖 webview 内的历史下拉（点击会走 openConversation 交给宿主另开视图）。
  const init = fakeHostInit(
    { conversationView: 'multi', conversationListOwner: 'webview' },
    {
      initialSessionId: SESSION,
      initialConversations: [seed({ storage: 'isolated', title: '浮窗发布' })],
    },
  );
  handle = await openWebviewView(browser, REPO_ROOT, init);
  const { page, host } = handle;
  await expect(page.locator('h1')).toContainText('浮窗发布', { timeout: 10_000 });

  await host.setPublishState(READY_STATE);
  await openPublishFromMore(page, '浮窗发布');
  await expect(page.locator('[data-overlay-publish-dialog]')).toBeVisible();
  await expect(page.locator('[data-overlay-publish-branch]')).toHaveValue('overlay/e2e');
});
