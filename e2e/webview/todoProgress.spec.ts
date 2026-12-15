import { test, expect } from '@playwright/test';
import { openWebviewView } from '../helpers/webviewHarness';
import type { WebviewHandle } from '../helpers/webviewHarness';

/**
 * US-59 输入区任务进度按钮（`docs/features/todo-list.md` FR-002 / FR-003 / FR-004）
 *
 * 场景级：以真实用户操作（点开历史列表、悬停、移入浮层、切会话）驱动构建后的 webview
 * bundle；Todo 清单由假宿主按 wire 协议应答（`sessionTodos`），与 core 的
 * `sessionTodosRequested` 应答 / `todosChanged` 推送同一形状。
 */

let handle: WebviewHandle;

test.beforeEach(async ({ browser }) => {
  handle = await openWebviewView(browser, process.cwd().replace(/[\\/]e2e$/, ''));
});

test.afterEach(async () => {
  await handle.close();
});

const TODO_FOUR = [
  { content: '改代码', status: 'completed' },
  { content: '跑测试', status: 'in_progress' },
  { content: '写文档', status: 'pending' },
  { content: '收敛', status: 'pending' },
];

const TODO_ONE = [{ content: '只剩一件', status: 'pending' }];

function seedConversations(): Promise<void> {
  return handle.host.setConversations([
    {
      sessionId: 'sess-todo-a',
      title: '带清单的对话',
      createdAt: Date.now() - 60_000,
      updatedAt: Date.now() - 30_000,
      messageCount: 2,
      messages: [
        {
          type: 'user',
          uuid: 'ta-1',
          parentUuid: null,
          timestamp: Date.now() - 60_000,
          message: { role: 'user', content: '帮我做四件事' },
        },
      ],
    },
    {
      sessionId: 'sess-todo-b',
      title: '没有清单的对话',
      createdAt: Date.now() - 50_000,
      updatedAt: Date.now() - 20_000,
      messageCount: 1,
      messages: [
        {
          type: 'user',
          uuid: 'tb-1',
          parentUuid: null,
          timestamp: Date.now() - 50_000,
          message: { role: 'user', content: '随便聊聊' },
        },
      ],
    },
  ]);
}

/** 打开历史列表并切到指定会话（触发 conversationLoaded → requestSessionTodos） */
async function openConversation(title: string): Promise<void> {
  const { page } = handle;
  await page.locator('button[title="对话历史"]').click();
  await expect(page.locator('.conversation-dropdown')).toBeVisible();
  await page.locator('.conversation-dropdown').getByText(title).click();
}

const progressButton = () => handle.page.locator('[data-todo-progress]');
const progressTip = () => handle.page.locator('[data-todo-progress-tip]');

/** 浮层里承担滚动的内层容器（maxHeight + overflowY: auto）的滚动几何 */
function tipScrollMetrics(): Promise<
  { scrollTop: number; listTop: number; listHeight: number; scrollable: boolean } | null
> {
  return progressTip().evaluate((el) => {
    const inner = [...el.querySelectorAll('div')].find((d) => getComputedStyle(d).overflowY === 'auto');
    if (!inner) return null;
    const rect = inner.getBoundingClientRect();
    return {
      scrollTop: inner.scrollTop,
      listTop: rect.top,
      listHeight: rect.height,
      scrollable: inner.scrollHeight > inner.clientHeight + 1,
    };
  });
}

/** 某一行的几何信息（相对视口）；找不到返回 null */
function tipRowRect(content: string): Promise<{ top: number; height: number } | null> {
  return progressTip().evaluate((el, text) => {
    const row = [...el.querySelectorAll('div')].find((d) => d.textContent?.trim() === text);
    if (!row) return null;
    const rect = row.getBoundingClientRect();
    return { top: rect.top, height: rect.height };
  }, content);
}

/**
 * 移出指针后等浮层消失，返回「移出 → 消失」的耗时（ms，含页面轮询粒度）。
 * 用来锁定 0.5s 隐藏宽限：立刻消失或根本消失不了都会红。
 */
async function measureTipHideDelay(): Promise<number> {
  const { page } = handle;
  await page.evaluate(() => { (window as any).__tipLeaveAt = performance.now(); });
  await page.mouse.move(5, 5);
  return page.evaluate(async () => {
    const startedAt = (window as any).__tipLeaveAt as number;
    while (performance.now() - startedAt < 4000) {
      if (!document.querySelector('[data-todo-progress-tip]')) return performance.now() - startedAt;
      await new Promise((resolve) => setTimeout(resolve, 10));
    }
    return -1;
  });
}

test('US-59 打开带清单的对话：按钮显示已完成 / 总数', async () => {
  const { host } = handle;
  await seedConversations();
  await host.setSessionTodos('sess-todo-a', TODO_FOUR);

  await openConversation('带清单的对话');

  await expect(progressButton()).toHaveText('任务进度: 1/4');
});

test('US-59 没有清单的对话不渲染按钮', async () => {
  const { host } = handle;
  await seedConversations();
  await host.setSessionTodos('sess-todo-a', TODO_FOUR);
  await host.setSessionTodos('sess-todo-b', []);

  await openConversation('没有清单的对话');

  await expect(progressButton()).toHaveCount(0);
});

test('US-59 收到 todosChanged 推送即更新，不需要重新加载对话', async () => {
  const { page, host } = handle;
  await seedConversations();
  await host.setSessionTodos('sess-todo-a', TODO_FOUR);
  await openConversation('带清单的对话');
  await expect(progressButton()).toHaveText('任务进度: 1/4');

  // core 推送新清单（`CoreEvent.todosChanged` 的 wire 形态）
  await host.send({
    type: 'sessionTodos',
    sessionId: 'sess-todo-a',
    todos: [
      { content: '改代码', status: 'completed' },
      { content: '跑测试', status: 'completed' },
      { content: '写文档', status: 'pending' },
      { content: '收敛', status: 'pending' },
    ],
  });

  await expect(progressButton()).toHaveText('任务进度: 2/4');
  await page.locator('button[title="对话历史"]').click();
  await expect(progressButton()).toHaveText('任务进度: 2/4');
});

test('US-59 悬停满 100ms 才显示浮层，移出后 0.5s 宽限才隐藏', async () => {
  const { page, host } = handle;
  await seedConversations();
  await host.setSessionTodos('sess-todo-a', TODO_FOUR);
  await openConversation('带清单的对话');
  await expect(progressButton()).toHaveText('任务进度: 1/4');

  // 悬停满 100ms → 浮层出现，条目与清单一致
  await progressButton().hover();
  await expect(progressTip()).toBeVisible();
  await expect(progressTip().getByText('改代码')).toBeVisible();
  await expect(progressTip().getByText('跑测试')).toBeVisible();

  // FR-003：移出后 0.5s 宽限再隐藏（不是立即消失）
  const hideDelay = await measureTipHideDelay();
  expect(hideDelay).toBeGreaterThanOrEqual(400);
  expect(hideDelay).toBeLessThan(3_000);
  await expect(progressTip()).toHaveCount(0);
});

test('US-59 宽限内移回按钮 / 移入浮层：浮层保持不关', async () => {
  const { page, host } = handle;
  await seedConversations();
  await host.setSessionTodos('sess-todo-a', TODO_FOUR);
  await openConversation('带清单的对话');
  await expect(progressButton()).toHaveText('任务进度: 1/4');

  await progressButton().hover();
  await expect(progressTip()).toBeVisible();

  // 移出按钮，宽限内移回：取消隐藏（越过 0.5s 仍可见）
  await page.mouse.move(5, 5);
  await page.waitForTimeout(150);
  await progressButton().hover();
  await page.waitForTimeout(800);
  await expect(progressTip()).toBeVisible();

  // 移入浮层：浮层接收指针事件，指针停在浮层上同样不关闭
  const tipBox = await progressTip().boundingBox();
  await page.mouse.move(tipBox!.x + tipBox!.width / 2, tipBox!.y + tipBox!.height / 2);
  await page.waitForTimeout(800);
  await expect(progressTip()).toBeVisible();

  // 移出按钮与浮层：0.5s 后隐藏
  expect(await measureTipHideDelay()).toBeGreaterThanOrEqual(400);
  await expect(progressTip()).toHaveCount(0);
});

test('US-59 浮层宽度随内容自适应，最宽不超过输入区宽度', async () => {
  const { page, host } = handle;
  const longContent = '这是一个很长的任务条目，用来撑开浮层宽度'.repeat(4);
  await seedConversations();
  await host.setSessionTodos('sess-todo-a', [
    { content: longContent, status: 'pending' },
  ]);
  await openConversation('带清单的对话');
  await expect(progressButton()).toHaveText('任务进度: 0/1');

  const inputBox = await page.locator('[data-input-area]').boundingBox();

  // 长条目：宽度扩到输入区宽度（不再固定在旧的 320px 上限）
  await progressButton().hover();
  await expect(progressTip()).toBeVisible();
  const longTipBox = await progressTip().boundingBox();
  expect(longTipBox!.width).toBeGreaterThan(320);
  expect(longTipBox!.width).toBeLessThanOrEqual(inputBox!.width);

  // 短条目：按内容收缩，不占满输入区
  await host.send({
    type: 'sessionTodos',
    sessionId: 'sess-todo-a',
    todos: [{ content: '短', status: 'pending' }],
  });
  await expect(progressTip().getByText('短')).toBeVisible();
  const shortTipBox = await progressTip().boundingBox();
  expect(shortTipBox!.width).toBeLessThan(longTipBox!.width);
  expect(shortTipBox!.width).toBeLessThan(inputBox!.width);
  await page.mouse.move(5, 5);
});

test('US-59 悬停不足 100ms 就移出：浮层不出现', async () => {
  const { page, host } = handle;
  await seedConversations();
  await host.setSessionTodos('sess-todo-a', TODO_FOUR);
  await openConversation('带清单的对话');
  await expect(progressButton()).toHaveText('任务进度: 1/4');

  const box = await progressButton().boundingBox();
  await page.mouse.move(box!.x + box!.width / 2, box!.y + box!.height / 2);
  await page.mouse.move(5, 5);
  await page.waitForTimeout(300);

  await expect(progressTip()).toHaveCount(0);
});

test('US-59 切换对话后浮层关闭，按钮按新对话清单显示', async () => {
  const { page, host } = handle;
  await seedConversations();
  await host.setSessionTodos('sess-todo-a', TODO_FOUR);
  await host.setSessionTodos('sess-todo-b', TODO_ONE);
  await openConversation('带清单的对话');
  await expect(progressButton()).toHaveText('任务进度: 1/4');

  await progressButton().hover();
  await expect(progressTip()).toBeVisible();

  await openConversation('没有清单的对话');
  await expect(progressButton()).toHaveText('任务进度: 0/1');
  await expect(progressTip()).toHaveCount(0);
  await page.mouse.move(5, 5);
});

test('US-59 压缩（messagesReplaced）后按钮不消失、计数不变', async () => {
  const { page, host } = handle;
  await seedConversations();
  await host.setSessionTodos('sess-todo-a', TODO_FOUR);
  await openConversation('带清单的对话');
  await expect(progressButton()).toHaveText('任务进度: 1/4');

  // 压缩完成：消息被整批替换，但 Todo 事实在 core 的表里，不受影响。
  // 发送点刻意贴着「按钮已亮、消息未铺」的加载窗口：窗口内到达的替换由
  // conversationLoaded 的 rAF 收尾时应用（specs/defects/messages-replaced-clobbered-by-load-raf），
  // 不需要先等首条消息渲染——那会把本用例对压缩链路的覆盖降级成对渲染时序的等待。
  await host.send({
    type: 'messagesReplaced',
    sessionId: 'sess-todo-a',
    messages: [{ role: 'user', content: '压缩后的保留区' }],
  });

  await expect(page.getByText('压缩后的保留区')).toBeVisible({ timeout: 10_000 });
  await expect(progressButton()).toHaveText('任务进度: 1/4');
});

/** 长清单：浮层内部出现滚动条（docs/features/todo-list.md 第 4 节「清单很长」） */
const TODO_LONG = Array.from({ length: 30 }, (_, i) => ({ content: `任务条目 ${i + 1}`, status: 'pending' }));

/** 前 17 条已完成、第 18 条进行中、其余待办：当前任务落在清单中段，居中才看得出来 */
const TODO_MIDDLE_CURRENT = Array.from({ length: 30 }, (_, i) => ({
  content: `任务条目 ${i + 1}`,
  status: i + 1 < 18 ? 'completed' : i + 1 === 18 ? 'in_progress' : 'pending',
}));

/** 浮层里承担滚动的内层容器（maxHeight + overflowY: auto）的当前 scrollTop */
function tipScrollTop(): Promise<number> {
  return progressTip().evaluate((el) => {
    const inner = [...el.querySelectorAll('div')].find((d) => getComputedStyle(d).overflowY === 'auto');
    return inner ? inner.scrollTop : -1;
  });
}

test('US-59 长清单浮层每次显示都把「当前任务」居中（滚动条随之定位）', async () => {
  const { page, host } = handle;
  await seedConversations();
  await host.setSessionTodos('sess-todo-a', TODO_MIDDLE_CURRENT);
  await openConversation('带清单的对话');
  await expect(progressButton()).toHaveText('任务进度: 17/30');

  await progressButton().hover();
  await expect(progressTip()).toBeVisible();

  const metrics = await tipScrollMetrics();
  const row = await tipRowRect('任务条目 18');
  expect(metrics).not.toBeNull();
  expect(row).not.toBeNull();
  // 中段的当前任务：清单确实出了滚动条、滚动位置不在顶部，且该行中心与浮层可视区中心对齐
  expect(metrics!.scrollable).toBe(true);
  expect(metrics!.scrollTop).toBeGreaterThan(0);
  const rowCenter = row!.top + row!.height / 2;
  const listCenter = metrics!.listTop + metrics!.listHeight / 2;
  expect(Math.abs(rowCenter - listCenter)).toBeLessThanOrEqual(2);

  // 「每次显示时」：当前任务变更后再悬停，浮层按新的当前任务重新居中
  // （取清单中段的条目——贴末尾的条目受最大滚动量限制，居不了中）
  await host.send({
    type: 'sessionTodos',
    sessionId: 'sess-todo-a',
    todos: Array.from({ length: 30 }, (_, i) => ({
      content: `任务条目 ${i + 1}`,
      status: i + 1 < 20 ? 'completed' : i + 1 === 20 ? 'in_progress' : 'pending',
    })),
  });
  await expect(progressButton()).toHaveText('任务进度: 19/30');
  await page.mouse.move(5, 5);
  await expect(progressTip()).toHaveCount(0, { timeout: 3_000 });
  await progressButton().hover();
  await expect(progressTip()).toBeVisible();
  const movedRow = await tipRowRect('任务条目 20');
  const movedMetrics = await tipScrollMetrics();
  expect(movedRow).not.toBeNull();
  expect(movedMetrics).not.toBeNull();
  expect(Math.abs((movedRow!.top + movedRow!.height / 2) - (movedMetrics!.listTop + movedMetrics!.listHeight / 2)))
    .toBeLessThanOrEqual(2);
  await page.mouse.move(5, 5);
});

test('US-59 短清单（没有滚动条）浮层停在顶部', async () => {
  const { host } = handle;
  await seedConversations();
  await host.setSessionTodos('sess-todo-a', TODO_FOUR);
  await openConversation('带清单的对话');
  await expect(progressButton()).toHaveText('任务进度: 1/4');

  await progressButton().hover();
  await expect(progressTip()).toBeVisible();
  // 没有滚动条：内层容器不可滚动、scrollTop 停在 0（不因居中而错位）
  const metrics = await tipScrollMetrics();
  expect(metrics).not.toBeNull();
  expect(metrics!.scrollable).toBe(false);
  expect(metrics!.scrollTop).toBe(0);
  await expect(progressTip().getByText('改代码')).toBeVisible();
});

test('US-59 指针移到浮层上保持不关，长清单可用滚轮滚动', async () => {
  const { page, host } = handle;
  await seedConversations();
  await host.setSessionTodos('sess-todo-a', TODO_LONG);
  await openConversation('带清单的对话');
  await expect(progressButton()).toHaveText('任务进度: 0/30');

  await progressButton().hover();
  await expect(progressTip()).toBeVisible();
  // 全 pending 时当前任务是第一条 → 浮层停在顶部
  expect(await tipScrollTop()).toBe(0);

  // 移到浮层上：越过 0.5s 宽限仍不关闭，此时可滚轮滚动清单
  const tipBox = await progressTip().boundingBox();
  await page.mouse.move(tipBox!.x + tipBox!.width / 2, tipBox!.y + tipBox!.height / 2);
  await page.waitForTimeout(700);
  await expect(progressTip()).toBeVisible();
  await page.mouse.wheel(0, 240);

  await expect.poll(tipScrollTop).toBeGreaterThan(0);
  // 滚动浮层不影响按钮文案
  await expect(progressButton()).toHaveText('任务进度: 0/30');
  await page.mouse.move(5, 5);
});

test('US-59 浮层文字可选中复制，点击不产生上行', async () => {
  const { page, host } = handle;
  await seedConversations();
  await host.setSessionTodos('sess-todo-a', TODO_FOUR);
  await openConversation('带清单的对话');
  await expect(progressButton()).toHaveText('任务进度: 1/4');

  await progressButton().hover();
  await expect(progressTip()).toBeVisible();

  // 指针停在浮层上（不关闭）：在第一条条目上横向拖选，选区必须落在浮层文字上
  const tipBox = await progressTip().boundingBox();
  await page.mouse.move(tipBox!.x + tipBox!.width / 2, tipBox!.y + tipBox!.height / 2);
  const row = progressTip().getByText('改代码');
  const rowBox = await row.boundingBox();
  await page.mouse.move(rowBox!.x + 2, rowBox!.y + rowBox!.height / 2);
  await page.mouse.down();
  await page.mouse.move(rowBox!.x + rowBox!.width - 2, rowBox!.y + rowBox!.height / 2, { steps: 8 });
  await page.mouse.up();
  const selected = await page.evaluate(() => window.getSelection()?.toString() ?? '');
  expect(selected).toContain('改代码');

  // 选中内容可复制进剪贴板
  await page.keyboard.press('Control+c');
  const clipboardText = await page.evaluate(() => navigator.clipboard.readText());
  expect(clipboardText).toContain('改代码');

  // 浮层只读：点击不产生上行消息，浮层也不因点击而关闭。
  // 先等 App 挂载后 500ms 的延迟启动刷新（loadConversations + requestSessionRuntimeStates
  // 同批发出，App.tsx 启动 effect）：CI 慢机上这对消息可能落在下面 before/after 快照的
  // 差值窗口里，与浮层点击无关却把差值顶成 +2。
  await host.waitForSentWhere('requestSessionRuntimeStates', () => true);
  const before = (await host.sentAll()).length;
  await page.mouse.click(tipBox!.x + 4, tipBox!.y + 4);
  await page.waitForTimeout(200);
  expect((await host.sentAll()).length).toBe(before);
  await expect(progressTip()).toBeVisible();
  await page.mouse.move(5, 5);
});

test('US-59 dark / light 两种主题下都可读（取主题色，不写死色值）', async () => {
  const { page, host } = handle;
  await seedConversations();
  await host.setSessionTodos('sess-todo-a', TODO_FOUR);
  await openConversation('带清单的对话');
  await expect(progressButton()).toHaveText('任务进度: 1/4');

  const colorOf = () => progressButton().evaluate((el) => getComputedStyle(el).color);
  const darkColor = await colorOf();
  await host.send({ type: 'setTheme', theme: 'light' });
  // 等 React 提交主题变更：按钮文字色应换成 light 主题的 textSystem
  await expect.poll(colorOf).not.toBe(darkColor);
  const lightColor = await colorOf();

  expect(lightColor).not.toBe(darkColor);
  await expect(progressButton()).toHaveText('任务进度: 1/4');
});
