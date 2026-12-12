import { test, expect, type Browser } from '@playwright/test';
import { openWebviewView } from '../helpers/webviewHarness';
import { fakeHostInit, FAKE_HOST_INIT } from '../helpers/fakeHost';

/**
 * Overlay 分支发布（specs/065 / US-81）的 webview 场景用例。
 *
 * 真实 webview bundle + 假宿主应答：这一层验**用户能看见的那半边**——入口显隐、
 * 右键菜单、ready / blocked、分支名弹框、branch-exists 内联错误、成功结果，以及
 * Electron 多视图与 VS Code 单视图的同一套交互。Core 侧的 base / 视图分支判据、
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

let handle: Awaited<ReturnType<typeof openWebviewView>> | null = null;

test.afterEach(async () => {
  await handle?.close();
  handle = null;
});

test('US-81 单视图：右键菜单 → 分支名弹框 → 发布成功', async ({ browser }) => {
  handle = await loadConversation(browser, FAKE_HOST_INIT, { storage: 'isolated' });
  const { page, host } = handle;

  await expect(page.locator('[data-overlay-publish-button]')).toBeVisible();
  await host.setPublishState(READY_STATE);
  await host.setPublishResult({
    ok: true,
    reason: null,
    message: '',
    branch: 'overlay/release',
    commit: '3333333333333333333333333333333333333333',
  });

  await page.locator('[data-overlay-publish-button]').click({ button: 'right' });
  await expect(page.locator('[data-overlay-publish-menu]')).toBeVisible();
  await expect(page.locator('[data-overlay-publish-menu]')).toContainText('发布到分支…');

  await page.locator('[data-overlay-publish-action="publish"]').click();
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

test('US-81 blocked 状态：菜单显示 branch-mismatch，发布项禁用', async ({ browser }) => {
  handle = await loadConversation(browser, FAKE_HOST_INIT, { storage: 'isolated' });
  const { page, host } = handle;

  await host.setPublishState(BLOCKED_STATE);
  await page.locator('[data-overlay-publish-button]').click({ button: 'right' });
  const menu = page.locator('[data-overlay-publish-menu]');
  await expect(menu).toBeVisible();
  await expect(menu).toContainText('不同名');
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
  await page.locator('[data-overlay-publish-button]').click({ button: 'right' });
  await page.locator('[data-overlay-publish-action="publish"]').click();
  await page.locator('[data-overlay-publish-confirm]').click();

  await expect(page.locator('[data-overlay-publish-dialog]')).toBeVisible();
  await expect(page.locator('[data-overlay-publish-error]')).toContainText('分支已存在');
  expect(await host.publishCalls()).toEqual([{ sessionId: SESSION, branch: 'overlay/e2e' }]);
});

test('US-81 入口显隐：workspace 与子代理对话不渲染发布按钮', async ({ browser }) => {
  handle = await loadConversation(browser, FAKE_HOST_INIT, {
    storage: 'workspace',
    title: '普通对话',
  });
  await expect(handle.page.locator('[data-overlay-publish-button]')).toHaveCount(0);
  await handle.close();

  handle = await loadConversation(browser, FAKE_HOST_INIT, {
    storage: 'isolated',
    parentSessionId: 'parent-session',
    title: '子代理对话',
  });
  await expect(handle.page.locator('[data-overlay-publish-button]')).toHaveCount(0);
});

test('US-81 多视图（Electron 浮窗）：同一套右键菜单与弹框', async ({ browser }) => {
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
  await expect(page.locator('[data-overlay-publish-button]')).toBeVisible();

  await host.setPublishState(READY_STATE);
  await page.locator('[data-overlay-publish-button]').click({ button: 'right' });
  await expect(page.locator('[data-overlay-publish-menu]')).toBeVisible();
  await page.locator('[data-overlay-publish-action="publish"]').click();
  await expect(page.locator('[data-overlay-publish-dialog]')).toBeVisible();
  await expect(page.locator('[data-overlay-publish-branch]')).toHaveValue('overlay/e2e');
});
