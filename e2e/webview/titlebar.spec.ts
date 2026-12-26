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

async function openTitlebarWithDragTabs(browser: Browser) {
  const repoRoot = process.cwd().replace(/[\\/]e2e$/, '');
  const opened = await openStaticPage(browser, `${repoRoot}/dist/titlebar`, FAKE_TITLEBAR_API);
  const { page } = opened;
  await page.waitForFunction(() => (window as unknown as TitlebarTestWindow).__getStateResolve !== null);
  await page.evaluate((state) => {
    (window as unknown as TitlebarTestWindow).__getStateResolve?.(state);
  }, dragSnapshot());
  await expect(page.locator('#workspaceTabs [role="tab"]')).toHaveCount(3);
  return opened;
}

test.describe('标签页拖拽排序：只允许左右拖动（类 Chrome 实时让位 + 过渡动画）', () => {
  let close: (() => void) | null = null;

  test.afterEach(async () => {
    if (close) {
      await close();
      close = null;
    }
  });

  test('拖过半格实时挤开目标（带过渡动画）并提交；垂直位移不触发、拖出边界夹在标签条内', async ({ browser }) => {
    const opened = await openTitlebarWithDragTabs(browser);
    close = opened.close;
    const { page } = opened;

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
      // 垂直方向大幅移动（X 不变）：不算拖动，不进入拖拽态、不留占位块
      fire('pointermove', startX, startY + 300);
      const startedOnVerticalOnly = first.classList.contains('dragging');
      const placeholderOnVerticalOnly = document.querySelectorAll('#workspaceTabs .ws-tab-placeholder').length;

      // 水平拖过第三张标签页，并继续拖出标签条右缘：实时让位、被拖标签夹在条内
      const thirdRect = tabs()[2].getBoundingClientRect();
      const farRight = thirdRect.right + 400;
      fire('pointermove', farRight, startY + 300);
      const draggingRect = first.getBoundingClientRect();
      const second = tabs()[1];
      const secondStyle = getComputedStyle(second);
      const dividerStyle = (el: Element) => {
        const style = getComputedStyle(el, '::before');
        return { content: style.content, opacity: style.opacity };
      };
      const stateDuringDrag = {
        started: first.classList.contains('dragging'),
        transform: first.style.transform,
        verticalOffset: draggingRect.top - firstRect.top,
        overflowRight: draggingRect.right - stripRect.right,
        placeholderCount: document.querySelectorAll('#workspaceTabs .ws-tab-placeholder').length,
        shifted: tabs().slice(1).map((el) => el.style.transform),
        transitionProperty: secondStyle.transitionProperty,
        transitionDuration: secondStyle.transitionDuration,
        // 拖拽期间未选中标签之间 / 末尾标签与加号之间的竖线不消失
        thirdDivider: dividerStyle(tabs()[2]),
        addDivider: dividerStyle(document.querySelector('#workspaceTabs .ws-add')!),
        // 松手前 DOM 顺序不变：让位只靠 transform，松手才重排
        order: tabs().map((el) => el.dataset.id),
      };

      fire('pointerup', farRight, startY + 300);
      return {
        startedOnVerticalOnly,
        placeholderOnVerticalOnly,
        stateDuringDrag,
        finalOrder: tabs().map((el) => el.dataset.id),
        draggingAfterUp: first.classList.contains('dragging'),
        transformAfterUp: first.style.transform,
        placeholderAfterUp: document.querySelectorAll('#workspaceTabs .ws-tab-placeholder').length,
        bodyDraggingAfterUp: document.body.classList.contains('tab-dragging'),
        reorderCalls: w.__reorderCalls,
      };
    });

    // 垂直拖动不进入拖拽态
    expect(result.startedOnVerticalOnly).toBe(false);
    expect(result.placeholderOnVerticalOnly).toBe(0);
    expect(result.stateDuringDrag.started).toBe(true);
    // 拖拽只写水平位移（transform 只有 translateX），垂直位置保持不变
    expect(result.stateDuringDrag.transform).toMatch(/^translateX\(/);
    expect(result.stateDuringDrag.transform).not.toContain('translateY');
    expect(result.stateDuringDrag.verticalOffset).toBe(0);
    // 拖出右缘被夹在标签条右边界内
    expect(result.stateDuringDrag.overflowRight).toBeLessThanOrEqual(0.5);
    // 过半让位：其余两张标签被挤到左侧（各让出一个被拖标签宽度），并有 transform 过渡动画
    expect(result.stateDuringDrag.placeholderCount).toBe(1);
    expect(result.stateDuringDrag.order).toEqual(['ws-1', 'ws-2', 'ws-3']);
    for (const transform of result.stateDuringDrag.shifted) {
      expect(transform).toMatch(/^translateX\(-[\d.]+px\)$/);
    }
    expect(result.stateDuringDrag.transitionProperty).toContain('transform');
    expect(result.stateDuringDrag.transitionDuration).not.toBe('0s');
    // 拖拽期间分隔线保持可见（只压 hover 底色 / 关闭按钮，不压标签边界）
    expect(result.stateDuringDrag.thirdDivider.content).not.toBe('none');
    expect(result.stateDuringDrag.thirdDivider.opacity).toBe('1');
    expect(result.stateDuringDrag.addDivider.content).not.toBe('none');
    expect(result.stateDuringDrag.addDivider.opacity).toBe('1');

    // 松手按目标插入位重排并提交，拖拽态清干净
    expect(result.finalOrder).toEqual(['ws-2', 'ws-3', 'ws-1']);
    expect(result.reorderCalls).toEqual([['ws-2', 'ws-3', 'ws-1']]);
    expect(result.draggingAfterUp).toBe(false);
    expect(result.transformAfterUp).toBe('');
    expect(result.placeholderAfterUp).toBe(0);
    expect(result.bodyDraggingAfterUp).toBe(false);
  });

  test('真实指针：拖拽非活动标签后移开鼠标关闭按钮隐藏；悬停不隐藏分隔线', async ({ browser }) => {
    const opened = await openTitlebarWithDragTabs(browser);
    close = opened.close;
    const { page } = opened;

    // 末尾的非活动标签与加号前的竖线：真实悬停在标签上时也要保持可见
    const third = page.locator('#workspaceTabs .ws-tab').nth(2);
    const thirdBox = await third.boundingBox();
    const addBox = await page.locator('#workspaceTabs .ws-add').boundingBox();
    const spacerBox = await page.locator('#titlebar .titlebar-spacer').boundingBox();
    expect(thirdBox).not.toBeNull();
    expect(addBox).not.toBeNull();
    expect(spacerBox).not.toBeNull();
    const startX = thirdBox!.x + thirdBox!.width / 2;
    const y = thirdBox!.y + thirdBox!.height / 2;

    await page.mouse.move(startX, y);
    await page.mouse.down();
    // 越过起手阈值但不到半格：进入拖拽态且不换位（DOM 顺序不变，焦点不会因重排被动丢失）
    await page.mouse.move(startX + 20, y, { steps: 4 });
    const duringDrag = await page.evaluate(() => {
      const addStyle = getComputedStyle(document.querySelector('#workspaceTabs .ws-add')!, '::before');
      return {
        bodyDragging: document.body.classList.contains('tab-dragging'),
        draggingCount: document.querySelectorAll('#workspaceTabs .ws-tab.dragging').length,
        addDividerContent: addStyle.content,
        addDividerOpacity: addStyle.opacity,
      };
    });
    expect(duringDrag.bodyDragging).toBe(true);
    expect(duringDrag.draggingCount).toBe(1);
    // 指针悬停在被拖标签上（其 DOM 后继正是加号）：拖拽期间不因此隐藏加号前的竖线
    expect(duringDrag.addDividerContent).not.toBe('none');
    expect(duringDrag.addDividerOpacity).toBe('1');

    await page.mouse.up();
    // 鼠标移到标签条之外的标题栏空白区
    await page.mouse.move(spacerBox!.x + spacerBox!.width / 2, y);
    await expect(third.locator('.ws-tab-close')).toBeHidden();
    const after = await page.evaluate(() => {
      const tabs = Array.from(document.querySelectorAll<HTMLElement>('#workspaceTabs .ws-tab'));
      const last = tabs[2];
      return {
        activeClass: document.activeElement?.className ?? '',
        hover: last.matches(':hover'),
        focusWithin: last.matches(':focus-within'),
        closeVisibility: getComputedStyle(last.querySelector('.ws-tab-close')!).visibility,
        order: tabs.map((el) => el.dataset.id),
      };
    });
    expect(after.order).toEqual(['ws-1', 'ws-2', 'ws-3']);
    expect(after.hover).toBe(false);
    // 拖拽结束后焦点不留在标签上，:focus-within 不会让关闭按钮一直显形
    expect(after.activeClass).not.toContain('ws-tab');
    expect(after.focusWithin).toBe(false);
    expect(after.closeVisibility).toBe('hidden');
  });

  test('小于阈值只算点击：不进入拖拽态、不提交排列，click 正常切换标签页', async ({ browser }) => {
    const opened = await openTitlebarWithDragTabs(browser);
    close = opened.close;
    const { page } = opened;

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
      const placeholderDuringSmallMove = document.querySelectorAll('#workspaceTabs .ws-tab-placeholder').length;
      fire(window, 'pointerup', x + 2);
      // 松手后的 click 正常切换标签页（拖拽未发生，不抑制 click）
      second.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true }));
      return {
        draggingDuringSmallMove,
        placeholderDuringSmallMove,
        order: tabs().map((t) => t.dataset.id),
        reorderCalls: w.__reorderCalls,
        activateCalls: w.__activateCalls,
        transform: second.style.transform,
        dragging: second.classList.contains('dragging'),
        bodyDragging: document.body.classList.contains('tab-dragging'),
      };
    });

    expect(result.draggingDuringSmallMove).toBe(false);
    expect(result.placeholderDuringSmallMove).toBe(0);
    expect(result.order).toEqual(['ws-1', 'ws-2', 'ws-3']);
    expect(result.reorderCalls).toEqual([]);
    expect(result.activateCalls).toEqual(['ws-2']);
    expect(result.dragging).toBe(false);
    expect(result.transform).toBe('');
    expect(result.bodyDragging).toBe(false);
  });

  test('越过阈值但未过半不换位；中途 Esc 取消回位且不提交', async ({ browser }) => {
    const opened = await openTitlebarWithDragTabs(browser);
    close = opened.close;
    const { page } = opened;

    const result = await page.evaluate(() => {
      const w = window as unknown as TitlebarTestWindow;
      const tabs = (): HTMLElement[] => Array.from(document.querySelectorAll<HTMLElement>('#workspaceTabs .ws-tab'));
      const first = tabs()[0];
      const second = tabs()[1];
      const rect = first.getBoundingClientRect();
      const startX = rect.left + rect.width / 2;
      const startY = rect.top + rect.height / 2;
      const fire = (type: string, x: number, pointerId: number, target: EventTarget = window): void => {
        target.dispatchEvent(new PointerEvent(type, {
          bubbles: true, cancelable: true, clientX: x, clientY: startY,
          pointerId, button: 0, buttons: 1, pointerType: 'mouse',
        }));
      };

      // 越过 4px 阈值但只移动 1/4 个标签宽：进入拖拽态，但不产生让位、松手不提交
      const belowHalfX = startX + rect.width * 0.25;
      fire('pointerdown', startX, 31, first);
      fire('pointermove', belowHalfX, 31);
      const startedBelowHalf = first.classList.contains('dragging');
      const secondTransformBelowHalf = second.style.transform;
      fire('pointerup', belowHalfX, 31);

      // 过半后按 Esc：回位、清干净拖拽态、不提交
      const moveX = startX + rect.width * 0.75;
      fire('pointerdown', startX, 32, first);
      fire('pointermove', moveX, 32);
      const displaced = second.style.transform !== '';
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
      // 取消后的 pointerup 不应再提交或抛错
      fire('pointerup', moveX, 32);
      return {
        startedBelowHalf,
        secondTransformBelowHalf,
        displaced,
        secondTransformAfterCancel: second.style.transform,
        reorderCalls: w.__reorderCalls,
        order: tabs().map((el) => el.dataset.id),
        placeholderCount: document.querySelectorAll('#workspaceTabs .ws-tab-placeholder').length,
        draggingCount: document.querySelectorAll('#workspaceTabs .ws-tab.dragging').length,
        bodyDragging: document.body.classList.contains('tab-dragging'),
        tabsDragActive: document.getElementById('workspaceTabs')?.classList.contains('tab-drag-active') ?? false,
      };
    });

    expect(result.startedBelowHalf).toBe(true);
    expect(result.secondTransformBelowHalf).toBe('');
    expect(result.displaced).toBe(true);
    expect(result.secondTransformAfterCancel).toBe('');
    expect(result.reorderCalls).toEqual([]);
    expect(result.order).toEqual(['ws-1', 'ws-2', 'ws-3']);
    expect(result.placeholderCount).toBe(0);
    expect(result.draggingCount).toBe(0);
    expect(result.bodyDragging).toBe(false);
    expect(result.tabsDragActive).toBe(false);
  });
});
