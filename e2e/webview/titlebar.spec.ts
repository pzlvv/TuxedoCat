import { test, expect } from '@playwright/test';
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
  __activateCalls: string[];
}

/** 假 titlebarAPI：getState 挂起等测试 resolve；推送回调与拖拽 / 切换调用收集起来供测试驱动 */
const FAKE_TITLEBAR_API = `
  (() => {
    const w = window;
    w.__getStateResolve = null;
    w.__workspacesListeners = [];
    w.__reorderCalls = [];
    w.__activateCalls = [];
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
      togglePin: noop, openMenu: noop, closeMenu: noop,
      activateWorkspace: (id) => w.__activateCalls.push(id),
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

/** 三张可用标签页的快照（拖拽排序用例） */
function dragSnapshot() {
  return {
    workspaces: [
      { id: 'ws-1', path: 'C:\\work\\one', name: 'one', remote: false, availability: 'available' },
      { id: 'ws-2', path: 'C:\\work\\two', name: 'two', remote: false, availability: 'available' },
      { id: 'ws-3', path: 'C:\\work\\three', name: 'three', remote: false, availability: 'available' },
    ],
    activeWorkspace: 'ws-1',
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
}

test.describe('标签页拖拽排序：只允许左右拖动', () => {
  let close: (() => void) | null = null;

  test.afterEach(async () => {
    if (close) {
      await close();
      close = null;
    }
  });

  test('水平拖动越过中线实时重排并提交；垂直位移不触发、拖出边界夹在标签条内', async ({ browser }) => {
    const repoRoot = process.cwd().replace(/[\\/]e2e$/, '');
    const opened = await openStaticPage(browser, `${repoRoot}/dist/titlebar`, FAKE_TITLEBAR_API);
    close = opened.close;
    const { page } = opened;

    await page.waitForFunction(() => (window as unknown as TitlebarTestWindow).__getStateResolve !== null);
    await page.evaluate((state) => {
      (window as unknown as TitlebarTestWindow).__getStateResolve?.(state);
    }, dragSnapshot());
    await expect(page.locator('#workspaceTabs .ws-tab')).toHaveCount(3);

    const result = await page.evaluate(() => {
      const w = window as unknown as TitlebarTestWindow;
      const tabs = (): HTMLElement[] => Array.from(document.querySelectorAll<HTMLElement>('#workspaceTabs .ws-tab'));
      const stripRect = document.getElementById('workspaceTabs')!.getBoundingClientRect();
      const first = tabs()[0];
      const firstRect = first.getBoundingClientRect();
      const startX = firstRect.left + 24;
      const startY = firstRect.top + firstRect.height / 2;
      const fire = (type: string, x: number, y: number, target: EventTarget = window): void => {
        target.dispatchEvent(new PointerEvent(type, {
          bubbles: true, cancelable: true, clientX: x, clientY: y,
          pointerId: 21, button: 0, buttons: 1, pointerType: 'mouse',
        }));
      };

      fire('pointerdown', startX, startY, first);
      // 垂直方向大幅移动（X 不变）：不算拖动，不进入拖拽态
      fire('pointermove', startX, startY + 300);
      const startedOnVerticalOnly = first.classList.contains('dragging');

      // 水平拖过第三张标签页中线，并继续拖出标签条右缘：顺序实时重排、位置夹在条内
      const thirdRect = tabs()[2].getBoundingClientRect();
      const farRight = thirdRect.right + 400;
      fire('pointermove', farRight, startY + 300);
      const draggingRect = first.getBoundingClientRect();
      const stateDuringDrag = {
        started: first.classList.contains('dragging'),
        transform: first.style.transform,
        verticalOffset: draggingRect.top - firstRect.top,
        overflowRight: draggingRect.right - stripRect.right,
        order: tabs().map((t) => t.dataset.id),
      };

      fire('pointerup', farRight, startY + 300);
      return {
        startedOnVerticalOnly,
        stateDuringDrag,
        finalOrder: tabs().map((t) => t.dataset.id),
        draggingAfterUp: first.classList.contains('dragging'),
        transformAfterUp: first.style.transform,
        reorderCalls: w.__reorderCalls,
      };
    });

    // 垂直拖动不进入拖拽态
    expect(result.startedOnVerticalOnly).toBe(false);
    // 拖拽只写水平位移（transform 只有 translateX），垂直位置保持不变
    expect(result.stateDuringDrag.started).toBe(true);
    expect(result.stateDuringDrag.transform).toMatch(/^translateX\(/);
    expect(result.stateDuringDrag.transform).not.toContain('translateY');
    expect(result.stateDuringDrag.verticalOffset).toBe(0);
    // 拖出右缘被夹在标签条右边界内
    expect(result.stateDuringDrag.overflowRight).toBeLessThanOrEqual(0.5);
    // 越过第三张中线 → 实时重排为 2,3,1，松手提交同一排列
    expect(result.stateDuringDrag.order).toEqual(['ws-2', 'ws-3', 'ws-1']);
    expect(result.finalOrder).toEqual(['ws-2', 'ws-3', 'ws-1']);
    expect(result.reorderCalls).toEqual([['ws-2', 'ws-3', 'ws-1']]);
    // 松手后清掉拖拽态与位移
    expect(result.draggingAfterUp).toBe(false);
    expect(result.transformAfterUp).toBe('');
  });

  test('小于阈值只算点击：不进入拖拽态、不提交排列，click 正常切换标签页', async ({ browser }) => {
    const repoRoot = process.cwd().replace(/[\\/]e2e$/, '');
    const opened = await openStaticPage(browser, `${repoRoot}/dist/titlebar`, FAKE_TITLEBAR_API);
    close = opened.close;
    const { page } = opened;

    await page.waitForFunction(() => (window as unknown as TitlebarTestWindow).__getStateResolve !== null);
    await page.evaluate((state) => {
      (window as unknown as TitlebarTestWindow).__getStateResolve?.(state);
    }, dragSnapshot());
    await expect(page.locator('#workspaceTabs .ws-tab')).toHaveCount(3);

    const result = await page.evaluate(() => {
      const w = window as unknown as TitlebarTestWindow;
      const tabs = (): HTMLElement[] => Array.from(document.querySelectorAll<HTMLElement>('#workspaceTabs .ws-tab'));
      const second = tabs()[1];
      const rect = second.getBoundingClientRect();
      const x = rect.left + 24;
      const y = rect.top + rect.height / 2;
      const fire = (target: EventTarget, type: string, cx: number): void => {
        target.dispatchEvent(new PointerEvent(type, {
          bubbles: true, cancelable: true, clientX: cx, clientY: y,
          pointerId: 22, button: 0, buttons: 1, pointerType: 'mouse',
        }));
      };
      fire(second, 'pointerdown', x);
      fire(window, 'pointermove', x + 2); // 小于 4px 阈值
      const draggingDuringSmallMove = second.classList.contains('dragging');
      fire(window, 'pointerup', x + 2);
      // 松手后的 click 正常切换标签页（拖拽未发生，不抑制 click）
      second.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true }));
      return {
        draggingDuringSmallMove,
        order: tabs().map((t) => t.dataset.id),
        reorderCalls: w.__reorderCalls,
        activateCalls: w.__activateCalls,
        transform: second.style.transform,
        dragging: second.classList.contains('dragging'),
      };
    });

    expect(result.draggingDuringSmallMove).toBe(false);
    expect(result.order).toEqual(['ws-1', 'ws-2', 'ws-3']);
    expect(result.reorderCalls).toEqual([]);
    expect(result.activateCalls).toEqual(['ws-2']);
    expect(result.dragging).toBe(false);
    expect(result.transform).toBe('');
  });
});
