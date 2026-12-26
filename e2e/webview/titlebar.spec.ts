import { test, expect, type Browser } from '@playwright/test';
import { openStaticPage } from '../helpers/webviewHarness';
import { PRODUCT_NAME } from '../../src/config/project';

/**
 * 标题栏标签页快照的时序（US-36）：陈旧的 get-state 回包不得覆盖较新的推送。
 *
 * 实测回归（打包版启动时序）：远程工作区建链失败发生在启动后约 2 秒，恰好落在
 * 「标题栏 init 已发出 get-state、主进程已处理（快照 = connecting）但回包还在途」
 * 的窗口里——主进程标红推送先到并画出红点，随后到达的 get-state 回包带着陈旧的
 * connecting 快照把红点覆盖回黄点；此后状态稳定不再有推送，黄点一直挂到用户
 * 点击标签页触发新的全量刷新为止。
 *
 * 修复：主进程给快照加单调 version（推送每次 +1，get-state 响应带当前值），
 * 渲染层丢弃 version 更小的快照。这里的假 titlebarAPI 手动控制 getState 的
 * resolve 时机与推送顺序，精确重放该竞态。
 */

interface TitlebarTestWindow {
  __getStateResolve: ((state: unknown) => void) | null;
  __workspacesListeners: Array<(state: unknown) => void>;
  __reorderCalls: string[][];
}

/** 假 titlebarAPI：getState 挂起等测试 resolve；推送回调收集起来供测试驱动 */
const FAKE_TITLEBAR_API = `
  (() => {
    const w = window;
    w.__getStateResolve = null;
    w.__workspacesListeners = [];
    w.__reorderCalls = [];
    const noop = () => undefined;
    w.titlebarAPI = {
      getState: () => new Promise((resolve) => { w.__getStateResolve = resolve; }),
      onWorkspacesChanged: (cb) => w.__workspacesListeners.push(cb),
      onWindowState: noop, onMenuState: noop, onModelChanged: noop,
      onModeState: noop, onWorkspaceActivity: noop,
      // init() 会逐个订阅全部事件通道：缺任何一个，init 在 getState 之前就抛
      // TypeError，钩子永远不置位（用例表现为 120s 超时）
      onWorkspaceCompletion: noop,
      minimize: noop, toggleMaximize: noop, close: noop, toggleMode: noop,
      togglePin: noop, openMenu: noop, closeMenu: noop, activateWorkspace: noop,
      closeWorkspace: noop, showWorkspaceMenu: noop,
      reorderWorkspaces: (ids) => w.__reorderCalls.push(ids),
    };
  })();
`;

/** 造一份 get-state / 推送通用的快照；availability 决定标签页挂红点还是黄点 */
function snapshot(availability: 'unavailable' | 'connecting', version?: number) {
  const workspaces = [
    { id: 'ws-remote', path: 'C:\\work\\remote-proj', name: 'remote-proj', remote: true, availability },
    { id: 'ws-local', path: 'C:\\work\\local-proj', name: 'local-proj', remote: false, availability: 'available' },
  ];
  const base = {
    workspaces,
    activeWorkspace: 'ws-local',
    activity: {},
    platform: 'win32',
    productName: PRODUCT_NAME,
    maximized: false,
    sections: [],
    labels: undefined,
    mode: 'normal',
    pinned: false,
    canToggleMode: true,
    workspaceName: null,
  };
  return version === undefined ? base : { ...base, version };
}

test.describe('标题栏标签页快照时序（陈旧 get-state 回包不覆盖新推送）', () => {
  let close: (() => void) | null = null;

  test.afterEach(async () => {
    if (close) {
      await close();
      close = null;
    }
  });

  test('竞态重放：标红推送先到、陈旧 get-state 回包后到——红点不被覆盖回黄点', async ({ browser }) => {
    const repoRoot = process.cwd().replace(/[\\/]e2e$/, '');
    const opened = await openStaticPage(browser, `${repoRoot}/dist/titlebar`, FAKE_TITLEBAR_API);
    close = opened.close;
    const { page } = opened;

    // init 已跑起、getState 挂起（模拟主进程已处理 invoke 但回包未到达的窗口）
    await page.waitForFunction(() => (window as unknown as TitlebarTestWindow).__getStateResolve !== null);

    // 主进程标红并推送（version=2，新状态）
    await page.evaluate((state) => {
      const w = window as unknown as TitlebarTestWindow;
      for (const cb of w.__workspacesListeners) cb(state);
    }, snapshot('unavailable', 2));
    await expect(page.locator('#workspaceTabs [role="tab"]').first().locator('.ws-tab-dot')).toBeVisible();

    // 陈旧的 get-state 回包（version=1，仍是 connecting）后到
    await page.evaluate((state) => {
      const w = window as unknown as TitlebarTestWindow;
      w.__getStateResolve?.(state);
    }, snapshot('connecting', 1));

    // 修复后：陈旧回包被丢弃，红点保留；修复前：回包覆盖推送，红点变回黄点（回归）
    await expect(page.locator('#workspaceTabs [role="tab"]').first().locator('.ws-tab-dot')).toBeVisible();
    await expect(page.locator('#workspaceTabs [role="tab"]').first().locator('.ws-tab-loading')).toHaveCount(0);
  });

  test('正常顺序：get-state 回包先渲染，随后的推送正常更新', async ({ browser }) => {
    const repoRoot = process.cwd().replace(/[\\/]e2e$/, '');
    const opened = await openStaticPage(browser, `${repoRoot}/dist/titlebar`, FAKE_TITLEBAR_API);
    close = opened.close;
    const { page } = opened;

    await page.waitForFunction(() => (window as unknown as TitlebarTestWindow).__getStateResolve !== null);
    // 初始化快照（connecting，version=1）先渲染
    await page.evaluate((state) => {
      (window as unknown as TitlebarTestWindow).__getStateResolve?.(state);
    }, snapshot('connecting', 1));
    await expect(page.locator('#workspaceTabs [role="tab"]').first().locator('.ws-tab-loading')).toBeVisible();

    // 之后标红推送（version=2）到达并生效
    await page.evaluate((state) => {
      const w = window as unknown as TitlebarTestWindow;
      for (const cb of w.__workspacesListeners) cb(state);
    }, snapshot('unavailable', 2));
    await expect(page.locator('#workspaceTabs [role="tab"]').first().locator('.ws-tab-dot')).toBeVisible();
    await expect(page.locator('#workspaceTabs [role="tab"]').first().locator('.ws-tab-loading')).toHaveCount(0);
  });

  test('老版本主进程（快照无 version）行为不变：回包与推送都渲染', async ({ browser }) => {
    const repoRoot = process.cwd().replace(/[\\/]e2e$/, '');
    const opened = await openStaticPage(browser, `${repoRoot}/dist/titlebar`, FAKE_TITLEBAR_API);
    close = opened.close;
    const { page } = opened;

    await page.waitForFunction(() => (window as unknown as TitlebarTestWindow).__getStateResolve !== null);
    await page.evaluate((state) => {
      (window as unknown as TitlebarTestWindow).__getStateResolve?.(state);
    }, snapshot('connecting'));
    await expect(page.locator('#workspaceTabs [role="tab"]').first().locator('.ws-tab-loading')).toBeVisible();

    await page.evaluate((state) => {
      const w = window as unknown as TitlebarTestWindow;
      for (const cb of w.__workspacesListeners) cb(state);
    }, snapshot('unavailable'));
    await expect(page.locator('#workspaceTabs [role="tab"]').first().locator('.ws-tab-dot')).toBeVisible();
  });
});

/** 三张本地标签的快照（宽度足够并排，让位边界按实际渲染宽度计算） */
function threeTabSnapshot() {
  return {
    workspaces: [
      { id: 'ws-a', path: 'C:\\work\\alpha', name: 'alpha', remote: false, availability: 'available' },
      { id: 'ws-b', path: 'C:\\work\\beta', name: 'beta', remote: false, availability: 'available' },
      { id: 'ws-c', path: 'C:\\work\\gamma', name: 'gamma', remote: false, availability: 'available' },
    ],
    activeWorkspace: 'ws-a',
    activity: {},
    platform: 'win32',
    productName: PRODUCT_NAME,
    maximized: false,
    sections: [],
    labels: undefined,
    mode: 'normal',
    pinned: false,
    canToggleMode: true,
    workspaceName: null,
    version: 1,
  };
}

async function openTitlebarWithTabs(browser: Browser) {
  const repoRoot = process.cwd().replace(/[\\/]e2e$/, '');
  const opened = await openStaticPage(browser, `${repoRoot}/dist/titlebar`, FAKE_TITLEBAR_API);
  const { page } = opened;
  await page.waitForFunction(() => (window as unknown as TitlebarTestWindow).__getStateResolve !== null);
  await page.evaluate((state) => {
    (window as unknown as TitlebarTestWindow).__getStateResolve?.(state);
  }, threeTabSnapshot());
  await expect(page.locator('#workspaceTabs [role="tab"]')).toHaveCount(3);
  return opened;
}

test.describe('标题栏标签页拖拽排序（类 Chrome 实时让位 + 过渡动画）', () => {
  test('拖过半格实时挤开目标（带过渡动画），松手提交新顺序', async ({ browser }) => {
    const opened = await openTitlebarWithTabs(browser);
    try {
      const { page } = opened;
      const mid = await page.evaluate(() => {
        const tabs = Array.from(document.querySelectorAll<HTMLElement>('#workspaceTabs .ws-tab'));
        const [first, second] = tabs;
        const rect = first.getBoundingClientRect();
        const startX = rect.left + rect.width / 2;
        // 中心右移 0.75 个标签宽：越过相邻槽位分界（0.5 个标签宽）
        const moveX = startX + rect.width * 0.75;
        const fire = (target: EventTarget, type: string, x: number): void => {
          target.dispatchEvent(new PointerEvent(type, {
            bubbles: true, cancelable: true, clientX: x, pointerId: 7, button: 0, buttons: 1,
          }));
        };
        fire(first, 'pointerdown', startX);
        fire(window, 'pointermove', moveX);
        const secondStyle = getComputedStyle(second);
        return {
          moveX,
          width: rect.width,
          placeholderCount: document.querySelectorAll('#workspaceTabs .ws-tab-placeholder').length,
          dragging: first.classList.contains('dragging'),
          secondTransform: second.style.transform,
          transitionProperty: secondStyle.transitionProperty,
          transitionDuration: secondStyle.transitionDuration,
          // 松手前 DOM 顺序不变：让位只靠 transform，松手才重排
          domIds: tabs.map((el) => el.dataset.id),
        };
      });

      expect(mid.placeholderCount).toBe(1);
      expect(mid.dragging).toBe(true);
      expect(mid.domIds).toEqual(['ws-a', 'ws-b', 'ws-c']);
      const translateX = /translate3d\((-?[\d.]+)px/.exec(mid.secondTransform);
      expect(translateX).not.toBeNull();
      expect(Number(translateX?.[1])).toBeCloseTo(-mid.width, 1);
      expect(mid.transitionProperty).toContain('transform');
      expect(mid.transitionDuration).not.toBe('0s');

      const after = await page.evaluate((x) => {
        window.dispatchEvent(new PointerEvent('pointerup', {
          bubbles: true, cancelable: true, clientX: x, pointerId: 7, button: 0,
        }));
        return {
          domIds: Array.from(document.querySelectorAll<HTMLElement>('#workspaceTabs .ws-tab')).map((el) => el.dataset.id),
          reorderCalls: (window as unknown as TitlebarTestWindow).__reorderCalls,
          placeholderCount: document.querySelectorAll('#workspaceTabs .ws-tab-placeholder').length,
          draggingCount: document.querySelectorAll('#workspaceTabs .ws-tab.dragging').length,
          dragActive: document.getElementById('workspaceTabs')?.classList.contains('tab-drag-active') ?? false,
          bodyDragging: document.body.classList.contains('tab-dragging'),
        };
      }, mid.moveX);

      expect(after.reorderCalls).toEqual([['ws-b', 'ws-a', 'ws-c']]);
      expect(after.domIds).toEqual(['ws-b', 'ws-a', 'ws-c']);
      expect(after.placeholderCount).toBe(0);
      expect(after.draggingCount).toBe(0);
      expect(after.dragActive).toBe(false);
      expect(after.bodyDragging).toBe(false);
    } finally {
      await opened.close();
    }
  });

  test('未过半不换位；中途 Esc 取消回位且不提交', async ({ browser }) => {
    const opened = await openTitlebarWithTabs(browser);
    try {
      const { page } = opened;
      const small = await page.evaluate(() => {
        const tabs = Array.from(document.querySelectorAll<HTMLElement>('#workspaceTabs .ws-tab'));
        const [first, second] = tabs;
        const rect = first.getBoundingClientRect();
        const startX = rect.left + rect.width / 2;
        const moveX = startX + rect.width * 0.25;
        const fire = (target: EventTarget, type: string, x: number): void => {
          target.dispatchEvent(new PointerEvent(type, {
            bubbles: true, cancelable: true, clientX: x, pointerId: 8, button: 0, buttons: 1,
          }));
        };
        fire(first, 'pointerdown', startX);
        fire(window, 'pointermove', moveX);
        const secondTransform = second.style.transform;
        fire(window, 'pointerup', moveX);
        return {
          secondTransform,
          reorderCalls: (window as unknown as TitlebarTestWindow).__reorderCalls,
          domIds: tabs.map((el) => el.dataset.id),
        };
      });
      expect(small.secondTransform).toBe('');
      expect(small.reorderCalls).toEqual([]);
      expect(small.domIds).toEqual(['ws-a', 'ws-b', 'ws-c']);

      const cancelled = await page.evaluate(() => {
        const tabs = Array.from(document.querySelectorAll<HTMLElement>('#workspaceTabs .ws-tab'));
        const [first, second] = tabs;
        const rect = first.getBoundingClientRect();
        const startX = rect.left + rect.width / 2;
        const moveX = startX + rect.width * 0.75;
        const fire = (target: EventTarget, type: string, x: number): void => {
          target.dispatchEvent(new PointerEvent(type, {
            bubbles: true, cancelable: true, clientX: x, pointerId: 9, button: 0, buttons: 1,
          }));
        };
        fire(first, 'pointerdown', startX);
        fire(window, 'pointermove', moveX);
        const displaced = second.style.transform !== '';
        window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
        // 取消后的 pointerup 不应再提交或抛错
        fire(window, 'pointerup', moveX);
        return {
          displaced,
          secondTransform: second.style.transform,
          reorderCalls: (window as unknown as TitlebarTestWindow).__reorderCalls,
          domIds: tabs.map((el) => el.dataset.id),
          placeholderCount: document.querySelectorAll('#workspaceTabs .ws-tab-placeholder').length,
          draggingCount: document.querySelectorAll('#workspaceTabs .ws-tab.dragging').length,
          bodyDragging: document.body.classList.contains('tab-dragging'),
        };
      });
      expect(cancelled.displaced).toBe(true);
      expect(cancelled.secondTransform).toBe('');
      expect(cancelled.reorderCalls).toEqual([]);
      expect(cancelled.domIds).toEqual(['ws-a', 'ws-b', 'ws-c']);
      expect(cancelled.placeholderCount).toBe(0);
      expect(cancelled.draggingCount).toBe(0);
      expect(cancelled.bodyDragging).toBe(false);
    } finally {
      await opened.close();
    }
  });
});
