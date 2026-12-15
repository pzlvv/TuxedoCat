import { test, expect } from '@playwright/test';
import { openWebviewView } from '../helpers/webviewHarness';
import type { WebviewHandle } from '../helpers/webviewHarness';

/**
 * US-47 跳到底部按钮（US-47，规格 docs/hosts/webview-ui.md 第 11 节）
 *
 * 场景级：压低视口 + 长回复撑高消息列表，真实滚轮驱动显隐。显示触发源仅限「一次向下
 * 滚动手势累计位移 > 可视高度 1/3 且不在底部」（键盘 / 滚动条拖动 / 触摸不触发，向上
 * 滚不触发）；按钮右下角常驻挂载、opacity 淡入淡出——显隐断言一律用 data-hidden 属性
 * （opacity:0 在 Playwright 中仍算 visible，不能用 toBeVisible/toBeHidden）。
 */

let handle: WebviewHandle;

test.beforeEach(async ({ browser }) => {
  handle = await openWebviewView(browser, process.cwd().replace(/[\\/]e2e$/, ''));
});

test.afterEach(async () => {
  await handle.close();
});

/** 撑高消息列表并等回复播完（fakeHost 分块固定 ~6 块，文本长度不影响流式时长） */
async function setupTallConversation(page: import('@playwright/test').Page): Promise<void> {
  const { host } = handle;
  await page.setViewportSize({ width: 1280, height: 500 });
  await host.setTurn({ text: '段落内容，用于撑高消息列表。'.repeat(3000), chunkDelayMs: 5 });
  await page.fill('textarea.input-textarea', '撑高列表');
  await page.press('textarea.input-textarea', 'Enter');
  await expect(page.locator('button[title="终止"]')).toBeDisabled({ timeout: 30_000 });
}

/** 断言消息列表当前不在底部（可选最小距离，避开 2px 判定带） */
async function expectAwayFromBottom(page: import('@playwright/test').Page, minDistance = 2): Promise<void> {
  const away = await page.evaluate((min) => {
    const el = document.querySelector('.messages-container');
    if (!el) return false;
    return el.scrollHeight - el.scrollTop - el.clientHeight > min;
  }, minDistance);
  expect(away).toBe(true);
}

/** 读取消息列表距底部的距离；容器不存在时返回 null */
async function distanceFromBottom(page: import('@playwright/test').Page): Promise<number | null> {
  return page.evaluate(() => {
    const el = document.querySelector('.messages-container');
    if (!el) return null;
    return el.scrollHeight - el.scrollTop - el.clientHeight;
  });
}

/**
 * 等 scrollTop 的改动走完浏览器的 scroll 事件派发（scroll 事件在渲染步骤里先于 rAF）。
 * 断言「距底距离」读的是同步生效的 scrollTop，早于 scroll 监听更新滚离标志——不等这一步，
 * 后续注入的新消息会在标志置位之前抢跑预滚，测到的是竞态而不是滚离语义。
 */
async function waitForScrollDispatch(page: import('@playwright/test').Page): Promise<void> {
  await page.evaluate(() => new Promise<void>((resolve) => {
    requestAnimationFrame(() => requestAnimationFrame(() => resolve()));
  }));
}

/**
 * 等滚动动画停稳：滚轮产生的位移在 Linux / Chromium 上走平滑滚动，`wheel()` 返回时
 * 动画可能还在跑——此时程序化写 scrollTop 会被下一帧的动画覆盖回去（CI 上实测：写回
 * 贴底后又被剩余动画推走 800px）。连续若干帧 scrollTop 不动才算停稳。
 */
async function waitForScrollSettled(page: import('@playwright/test').Page): Promise<void> {
  await page.evaluate(async () => {
    const el = document.querySelector('.messages-container');
    if (!el) return;
    let last = el.scrollTop;
    let stableFrames = 0;
    const startedAt = performance.now();
    while (performance.now() - startedAt < 3000) {
      await new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
      if (Math.abs(el.scrollTop - last) < 0.5) {
        stableFrames += 1;
        if (stableFrames >= 6) return;
      } else {
        stableFrames = 0;
        last = el.scrollTop;
      }
    }
  });
}

/** 断言消息列表已贴底（与 isAtBottom 同口径的 2px 判定带） */
async function expectAtBottom(page: import('@playwright/test').Page): Promise<void> {
  await expect.poll(() => distanceFromBottom(page), { timeout: 10_000 }).toBeLessThanOrEqual(2);
}

test('US-47 底部不显示；向上滚不触发；向下达标手势显示；点击回底并隐藏', async () => {
  const { page } = handle;
  await setupTallConversation(page);
  const jump = page.locator('button[data-jump-to-bottom="true"]');

  // 回复播完、自动跟随停在底部：按钮不显示
  await expect(jump).toHaveAttribute('data-hidden', '');

  // 真实滚轮向上滚离底部：不再触发显示（触发源仅限向下的滚轮手势）；
  // 高负载下 wheel→scroll 可能丢帧，滚动到位断言整体重试
  await expect(async () => {
    await page.mouse.move(640, 200);
    await page.mouse.wheel(0, -800);
    await page.mouse.wheel(0, -800);
    await page.mouse.wheel(0, -800);
    await expectAwayFromBottom(page, 500);
  }).toPass({ timeout: 20_000 });
  await page.waitForTimeout(300);
  await expect(jump).toHaveAttribute('data-hidden', '');

  // 向下达标手势：两次 400px 连滚（间隔远小于 150ms 手势阈值）累计远超可视高度 1/3 → 淡入显示；
  // 环内同时断言未触底，防止重试累计下滚意外到底造成假通过
  await expect(async () => {
    await page.mouse.move(640, 200);
    await page.mouse.wheel(0, 400);
    await page.mouse.wheel(0, 400);
    await expectAwayFromBottom(page, 800);
    await expect(jump).not.toHaveAttribute('data-hidden');
  }).toPass({ timeout: 20_000 });

  // 等淡入过渡（150ms）结束后再取样式：shown 一通过就立即读，透明度还在过渡起点附近
  await page.waitForTimeout(250);

  // 显示期间：右下角定位（距右缘 / 底缘 12px，±2px 舍入）+ opacity 过渡声明（≤200ms 上界）
  const box = await page.locator('.messages-container').boundingBox();
  const jumpBox = await jump.boundingBox();
  expect(box).not.toBeNull();
  expect(jumpBox).not.toBeNull();
  expect(Math.abs((jumpBox!.x + jumpBox!.width) - (box!.x + box!.width - 12))).toBeLessThanOrEqual(2);
  expect(Math.abs((jumpBox!.y + jumpBox!.height) - (box!.y + box!.height - 12))).toBeLessThanOrEqual(2);
  const style = await jump.evaluate((el) => {
    const cs = getComputedStyle(el);
    return { property: cs.transitionProperty, duration: cs.transitionDuration, opacity: cs.opacity };
  });
  expect(style.opacity).toBe('1');
  expect(style.property).toContain('opacity');
  const durations = style.duration.split(',').map((d) => parseFloat(d));
  expect(Math.max(...durations)).toBeGreaterThan(0);
  expect(Math.max(...durations)).toBeLessThanOrEqual(0.2);

  // z 序回归锁：按钮必须压过置顶吸附容器——user-msg-pin 常驻 zIndex 10 且消息容器
  // 后于按钮绘制，同 z 序时落进按钮区域的用户消息会盖住按钮（遮挡缺陷）
  const zOrder = await page.evaluate(() => {
    const btn = document.querySelector('button[data-jump-to-bottom="true"]');
    if (!btn) return null;
    const pin = document.querySelector('.user-msg-pin');
    const rect = btn.getBoundingClientRect();
    const hit = document.elementFromPoint(rect.x + rect.width / 2, rect.y + rect.height / 2);
    return {
      btnZ: getComputedStyle(btn).zIndex,
      pinZ: pin ? getComputedStyle(pin).zIndex : '0',
      hitIsButton: hit instanceof Element && hit.closest('button[data-jump-to-bottom="true"]') !== null,
    };
  });
  expect(zOrder).not.toBeNull();
  expect(Number(zOrder!.btnZ)).toBeGreaterThan(Number(zOrder!.pinZ));
  expect(zOrder!.hitIsButton).toBe(true);

  // 点击：回到底部（钉底判定）+ 按钮隐藏（自动跟随恢复）
  await jump.click();
  await expect(jump).toHaveAttribute('data-hidden', '');
  const pinned = await page.evaluate(() => {
    const el = document.querySelector('.messages-container');
    if (!el) return false;
    return el.scrollTop + el.clientHeight >= el.scrollHeight - 2;
  });
  expect(pinned).toBe(true);
});

test('US-47 单次小幅滚动与键盘 PageDown 不触发显示', async () => {
  const { page } = handle;
  await setupTallConversation(page);
  const jump = page.locator('button[data-jump-to-bottom="true"]');

  // 大幅上滚留足余量：保证 PageDown 后仍远离底部，区分「键盘不触发」与「到底隐藏」
  await expect(async () => {
    await page.mouse.move(640, 200);
    await page.mouse.wheel(0, -800);
    await page.mouse.wheel(0, -800);
    await page.mouse.wheel(0, -800);
    await page.mouse.wheel(0, -800);
    await expectAwayFromBottom(page, 1500);
  }).toPass({ timeout: 20_000 });

  // 停顿超过手势阈值（150ms）后单次小幅下滚：累计不足可视高度 1/3，不显示
  await page.waitForTimeout(200);
  await page.mouse.move(640, 200);
  await page.mouse.wheel(0, 80);
  await page.waitForTimeout(150);
  await expect(jump).toHaveAttribute('data-hidden', '');

  // 键盘 PageDown：把焦点放进滚动容器后真实按键（无 wheel 输入 → 不触发）
  await page.evaluate(() => {
    const el = document.querySelector('.messages-container') as HTMLElement | null;
    if (el) {
      el.setAttribute('tabindex', '-1');
      el.focus();
    }
  });
  const before = await page.evaluate(() => (document.querySelector('.messages-container') as HTMLElement)?.scrollTop ?? 0);
  await page.keyboard.press('PageDown');
  await page.waitForTimeout(150);
  // 防假阳性：PageDown 确实向下滚动了且仍未到底
  const after = await page.evaluate(() => {
    const el = document.querySelector('.messages-container') as HTMLElement | null;
    if (!el) return { scrollTop: 0, away: false };
    return {
      scrollTop: el.scrollTop,
      away: el.scrollHeight - el.scrollTop - el.clientHeight > 500,
    };
  });
  expect(after.scrollTop).toBeGreaterThan(before);
  expect(after.away).toBe(true);
  await expect(jump).toHaveAttribute('data-hidden', '');
});

test('US-47 滚动条拖动按下即隐藏且不恢复', async () => {
  const { page } = handle;
  await setupTallConversation(page);
  const jump = page.locator('button[data-jump-to-bottom="true"]');

  // 达标手势先让按钮显示
  await expect(async () => {
    await page.mouse.move(640, 200);
    await page.mouse.wheel(0, -800);
    await page.mouse.wheel(0, -800);
    await page.mouse.wheel(0, -800);
    await page.mouse.wheel(0, 400);
    await page.mouse.wheel(0, 400);
    await expect(jump).not.toHaveAttribute('data-hidden');
  }).toPass({ timeout: 20_000 });

  // 在滚动条槽（容器右缘内 3px）按下：按钮立即隐藏（Chromium 把滚动条事件派发给容器本身）
  const box = await page.locator('.messages-container').boundingBox();
  expect(box).not.toBeNull();
  const sbX = box!.x + box!.width - 3;
  const sbY = box!.y + box!.height / 2;
  await page.mouse.move(sbX, sbY);
  await page.mouse.down();
  await expect(jump).toHaveAttribute('data-hidden', '');

  // 拖动 / 松开过程与结束后均不恢复（拖动产生的滚动没有 wheel 输入）
  await page.mouse.move(sbX, sbY - 60, { steps: 5 });
  await page.mouse.up();
  await page.waitForTimeout(200);
  await expect(jump).toHaveAttribute('data-hidden', '');
  await expectAwayFromBottom(page);
});

test('US-47 向上滚动任意幅度立即隐藏；重新显示需新的达标手势', async () => {
  const { page } = handle;
  await setupTallConversation(page);
  const jump = page.locator('button[data-jump-to-bottom="true"]');

  // 达标手势先让按钮显示
  await expect(async () => {
    await page.mouse.move(640, 200);
    await page.mouse.wheel(0, -800);
    await page.mouse.wheel(0, -800);
    await page.mouse.wheel(0, -800);
    await page.mouse.wheel(0, 400);
    await page.mouse.wheel(0, 400);
    await expectAwayFromBottom(page, 800);
    await expect(jump).not.toHaveAttribute('data-hidden');
  }).toPass({ timeout: 20_000 });

  // 向上滚动一点点（60px）：立即隐藏
  await page.mouse.move(640, 200);
  await page.mouse.wheel(0, -60);
  await expect(jump).toHaveAttribute('data-hidden', '');

  // 小幅下滚不复现（手势累计已被向上滚动清零）
  await page.waitForTimeout(200);
  await page.mouse.wheel(0, 80);
  await page.waitForTimeout(150);
  await expect(jump).toHaveAttribute('data-hidden', '');

  // 新的达标手势重新显示：先上滚腾出空间再下滚（上滚同时会隐藏按钮，属达标前的准备），
  // 重试每轮净余量 +400px，不会像纯下滚那样越试越贴近底部
  await expect(async () => {
    await page.mouse.move(640, 200);
    await page.mouse.wheel(0, -1200);
    await page.mouse.wheel(0, 400);
    await page.mouse.wheel(0, 400);
    await expectAwayFromBottom(page, 800);
    await expect(jump).not.toHaveAttribute('data-hidden');
  }).toPass({ timeout: 20_000 });
});

test('once 通知被更高新消息替换后仍贴底', async () => {
  const { page, host } = handle;
  const started = await host.waitForSent('startNewConversation');
  const sessionId = started.sessionId as string;
  await page.setViewportSize({ width: 1280, height: 500 });

  // 撑高时间线并停在底部：用户消息 + 长助手回复
  await host.send({ type: 'addMessage', sessionId, role: 'user', content: '第一轮' });
  await host.send({
    type: 'addMessage', sessionId, role: 'assistant',
    content: '段落内容，用于撑高消息列表。'.repeat(200),
  });
  await expect(page.getByText('第一轮')).toBeVisible({ timeout: 10_000 });
  await expectAtBottom(page);

  // once 通知到达并停在末位：长度 +1，layoutEffect 强制回底
  await host.send({ type: 'addMessage', sessionId, role: 'system', content: '*User Interrupted*', once: true });
  const onceNode = page.getByText('*User Interrupted*', { exact: true });
  await expect(onceNode).toBeVisible({ timeout: 10_000 });
  await expectAtBottom(page);

  // 新消息覆盖 once：stripOnce 删一条 + 追加一条，messages.length 不变。
  // 新节点比 once 通知高——若自动滚动只按长度判定「没有新内容」，视口会停在中段。
  await host.send({
    type: 'addMessage', sessionId, role: 'assistant',
    content: `新回复开头标记\n\n${'这是新回复正文，用来撑高时间线。'.repeat(30)}`,
  });
  await expect(page.getByText('新回复开头标记')).toBeVisible({ timeout: 10_000 });
  await expect(onceNode).toHaveCount(0);
  await expectAtBottom(page);
});

/**
 * 选择框回底（docs/hosts/webview-ui.md 第 11 节「选择框回底」）：
 * 应答提交是用户动作，与发送消息同权——提交时复位滚离抑制并强制回底，后续新内容
 * 恢复自动跟随。答案 / 应答走工具结果路径、不产生用户消息，不能依赖「真正的用户
 * 消息到达」入口复位，两条 RT 分别覆盖 AskUserQuestion 逐题提交与权限确认点选。
 */
test('滚离后提交 AskUserQuestion 答案恢复自动跟随', async () => {
  const { page, host } = handle;
  const started = await host.waitForSent('startNewConversation');
  const sessionId = started.sessionId as string;
  await page.setViewportSize({ width: 1280, height: 500 });

  // 撑高时间线并停在底部
  await host.send({ type: 'addMessage', sessionId, role: 'user', content: '第一轮' });
  await host.send({
    type: 'addMessage', sessionId, role: 'assistant',
    content: '段落内容，用于撑高消息列表。'.repeat(200),
  });
  await expect(page.getByText('第一轮')).toBeVisible({ timeout: 10_000 });
  await expectAtBottom(page);

  // AskUserQuestion 逐页选择框弹出（打开时已强制回底）
  await host.send({
    type: 'requestUserChoice', sessionId, choiceId: 'choice-ask-1', choiceRequestId: 'req-ask-1', toolUseId: 'tool-ask-1', toolName: 'AskUserQuestion',
    message: '',
    questions: [{
      id: 'q1', question: '选一个方案',
      options: [{ label: '方案甲' }, { label: '方案乙' }],
    }],
  });
  const overlay = page.locator('.user-choice-overlay');
  await expect(overlay).toBeVisible({ timeout: 10_000 });

  // 作答前向上滚离（回看上文是常态交互）：滚离抑制置位
  await expect(async () => {
    await page.mouse.move(640, 120);
    await page.mouse.wheel(0, -800);
    await page.mouse.wheel(0, -800);
    await expectAwayFromBottom(page, 300);
  }).toPass({ timeout: 20_000 });

  // 提交答案：必须复位滚离抑制并强制回底
  await overlay.getByRole('button', { name: '方案甲' }).click();
  await overlay.getByRole('button', { name: '提交', exact: true }).click();
  const resp = await host.waitForSent('respondUserChoice');
  expect(resp.answers).toEqual([{ id: 'q1', selected: ['方案甲'] }]);
  await expect(overlay).toBeHidden();
  await expectAtBottom(page);

  // 后续新内容到达继续自动跟随（不再需要用户手动回底）
  await host.send({
    type: 'addMessage', sessionId, role: 'assistant',
    content: `提交答案后的新回复\n\n${'这是新回复正文，用来撑高时间线。'.repeat(30)}`,
  });
  await expect(page.getByText('提交答案后的新回复')).toBeVisible({ timeout: 10_000 });
  await expectAtBottom(page);
});

test('滚离后点击权限确认选项恢复自动跟随', async () => {
  const { page, host } = handle;
  const started = await host.waitForSent('startNewConversation');
  const sessionId = started.sessionId as string;
  await page.setViewportSize({ width: 1280, height: 500 });

  await host.send({ type: 'addMessage', sessionId, role: 'user', content: '第一轮' });
  await host.send({
    type: 'addMessage', sessionId, role: 'assistant',
    content: '段落内容，用于撑高消息列表。'.repeat(200),
  });
  await expect(page.getByText('第一轮')).toBeVisible({ timeout: 10_000 });
  await expectAtBottom(page);

  await host.send({
    type: 'requestUserChoice', sessionId, choiceId: 'choice-perm-1', choiceRequestId: 'req-perm-1', toolUseId: undefined, toolName: 'Write',
    message: 'Write 工具请求写入文件 notes.md，是否允许？',
    choices: [
      { label: '允许', description: '创建文件' },
      { label: '拒绝', description: '取消操作' },
    ],
  });
  const overlay = page.locator('.user-choice-overlay');
  await expect(overlay).toBeVisible({ timeout: 10_000 });

  // 点「允许」前向上滚离（查看将要写入的上下文是常态交互）
  await expect(async () => {
    await page.mouse.move(640, 120);
    await page.mouse.wheel(0, -800);
    await page.mouse.wheel(0, -800);
    await expectAwayFromBottom(page, 300);
  }).toPass({ timeout: 20_000 });

  await overlay.getByRole('button', { name: /允许/ }).first().click();
  const resp = await host.waitForSent('respondUserChoice');
  expect(resp.index).toBe(0);
  await expect(overlay).toBeHidden();
  await expectAtBottom(page);

  await host.send({
    type: 'addMessage', sessionId, role: 'assistant',
    content: `允许后的新回复\n\n${'这是新回复正文，用来撑高时间线。'.repeat(30)}`,
  });
  await expect(page.getByText('允许后的新回复')).toBeVisible({ timeout: 10_000 });
  await expectAtBottom(page);
});

/**
 * 自动滚动抑制（specs/defects/tiny-up-scroll-yanked-back-to-bottom.md）：
 * 用户从底部向上滚出 1px（仍在 2px 判定带内）也必须停住自动跟随——任何新内容到达
 * 都不得把视口拉回底部。两条 RT 分别覆盖滚轮输入（wheel 先置位、随后的 scroll 事件
 * 被 ≤2px 复位分支清掉）与非滚轮输入（逐像素步进永远达不到旧的单次 >2px 阈值）。
 */
test('US-47 底部上滚 1px 后新消息到达不把视口拉回底部', async () => {
  const { page, host } = handle;
  const started = await host.waitForSent('startNewConversation');
  const sessionId = started.sessionId as string;
  await setupTallConversation(page);
  await expectAtBottom(page);
  // 等渲染收尾：长回复的 markdown / 高亮仍在提交时，1px 微动会被同一帧的自动滚动
  // 覆盖，测到的就不是「上滚后不被拉回」而是「上滚与自动滚动竞态」
  await page.waitForTimeout(300);

  // 真实滚轮向上 1px：仍在 2px 判定带内，但用户确实离开了底部
  await page.mouse.move(640, 200);
  await page.mouse.wheel(0, -1);
  await waitForScrollDispatch(page);
  await expect.poll(() => distanceFromBottom(page), { timeout: 5_000 }).toBeGreaterThan(0);
  const nudged = await distanceFromBottom(page);
  expect(nudged).not.toBeNull();
  expect(nudged!).toBeLessThanOrEqual(2);

  // 新助手消息到达：用户刚上滚的位置不得被自动滚动拉回底部
  await host.send({
    type: 'addMessage', sessionId, role: 'assistant',
    content: `滚轮上滚后到达的回复\n\n${'这是新回复正文，用来撑高时间线。'.repeat(30)}`,
  });
  await expect(page.getByText('滚轮上滚后到达的回复')).toBeVisible({ timeout: 10_000 });
  await page.waitForTimeout(200);
  const after = await distanceFromBottom(page);
  expect(after).not.toBeNull();
  expect(after!).toBeGreaterThan(0);
});

test('US-47 慢速拖动上滚 1px 后新消息到达不把视口拉回底部', async () => {
  const { page, host } = handle;
  const started = await host.waitForSent('startNewConversation');
  const sessionId = started.sessionId as string;
  await setupTallConversation(page);
  await expectAtBottom(page);
  // 同 RT-1：等渲染收尾，避免 1px 微动与同一帧的自动滚动竞态
  await page.waitForTimeout(300);

  // 模拟慢速拖动滚动条：拖动期间浏览器持续派发 pointermove（buttons=1）刷新输入时刻，
  // 位移由 scroll 事件体现且每帧只走 1px——与真实滚动条拖动同构（无滚轮事件），
  // 但步进量可控，能稳定复现「逐像素离开底部」。
  await page.evaluate(() => {
    const el = document.querySelector('.messages-container');
    if (!el) throw new Error('messages-container missing');
    window.dispatchEvent(new PointerEvent('pointermove', { buttons: 1 }));
    el.scrollTop -= 1;
  });
  await waitForScrollDispatch(page);
  await expect.poll(() => distanceFromBottom(page), { timeout: 5_000 }).toBeGreaterThan(0);
  const nudged = await distanceFromBottom(page);
  expect(nudged).not.toBeNull();
  expect(nudged!).toBeLessThanOrEqual(2);

  await host.send({
    type: 'addMessage', sessionId, role: 'assistant',
    content: `拖动上滚后到达的回复\n\n${'这是新回复正文，用来撑高时间线。'.repeat(30)}`,
  });
  await expect(page.getByText('拖动上滚后到达的回复')).toBeVisible({ timeout: 10_000 });
  await page.waitForTimeout(200);
  const after = await distanceFromBottom(page);
  expect(after).not.toBeNull();
  expect(after!).toBeGreaterThan(0);
});

/**
 * 「真实用户消息到达」的复位入口按消息身份判定（specs/defects/user-message-arrival-skips-scroll-to-bottom.md）：
 * 判据必须是「末位是新的真实用户消息」，与它前面那条消息的角色无关。此前按「末位角色发生
 * user 转变」判定，于是末位已经是 `role=user` 的系统自动消息（后台 Bash 完成通知 / 子代理
 * From / 压缩摘要）时，用户上翻后发的消息不复位滚离、也不回底——自己的消息与随后的回复都
 * 落在视口外，用户看不到「发出去了」。
 *
 * 场景：时间线末位是一条后台任务完成通知（`origin=bash`、`role=user`）→ 真实滚轮上翻 →
 * 输入框键入并 Enter → 自己的消息可见且视口贴底，本轮回复继续跟随。
 */
test('US-47 滚离后发送消息回底（末位是 role=user 的后台任务通知）', async () => {
  const { page, host } = handle;
  const started = await host.waitForSent('startNewConversation');
  const sessionId = started.sessionId as string;
  await page.setViewportSize({ width: 1280, height: 500 });

  // 撑高时间线，末位放一条 role=user 但不是用户输入的后台任务通知
  await host.setTurn({ text: '这一轮的回复正文。\n\n' + '回复内容，用于撑高消息列表。'.repeat(20), chunkDelayMs: 10 });
  await host.send({
    type: 'addMessage', sessionId, role: 'assistant',
    content: '段落内容，用于撑高消息列表。'.repeat(200),
  });
  await host.send({ type: 'addMessage', sessionId, role: 'user', content: '后台任务已完成', origin: 'bash' });
  await expectAtBottom(page);

  // 用户向上翻阅历史（真实滚轮；低帧率下 wheel→scroll 可能丢帧，整体重试）
  await expect(async () => {
    await page.mouse.move(640, 200);
    await page.mouse.wheel(0, -800);
    await page.mouse.wheel(0, -800);
    await expectAwayFromBottom(page, 300);
  }).toPass({ timeout: 20_000 });
  await waitForScrollDispatch(page);

  // 真实发送：自己的消息必须可见，视口回到底部（本缺陷的红点）
  await page.fill('textarea.input-textarea', '后台通知之后的用户消息');
  await page.press('textarea.input-textarea', 'Enter');
  await expect(page.getByText('后台通知之后的用户消息', { exact: true }).first()).toBeVisible({ timeout: 10_000 });
  await expectAtBottom(page);

  // 复位后恢复自动跟随：本轮流式回复继续把视口留在底部
  await expect(page.getByText('这一轮的回复正文。').first()).toBeVisible({ timeout: 10_000 });
  await expectAtBottom(page);
});

/**
 * 「重试回底」（docs/hosts/webview-ui.md 第 11 节）：LLM 失败通知上的「重试」（以及用户
 * 中断通知上的「继续」）是用户动作，与发送消息、选择框应答同权——复位滚离抑制并强制
 * 回底，重试后的流式回复继续自动跟随。重试不追加用户消息节点，「真正的用户消息到达」
 * 复位入口不覆盖这里，必须由点击入口显式触发（`handleRetryQuery` 经 `forceScrollKey`）；
 * 少了这一步，上一轮留下的滚离状态会把重试后的回复挡在视口外——用户点了重试却看不到新内容。
 */
test('US-73 点击重试复位滚离抑制并回底，重试后的回复恢复自动跟随', async () => {
  const { page, host } = handle;
  await setupTallConversation(page);
  const sent = await host.waitForSent('sendMessage');
  const sessionId = sent.sessionId as string;
  // 等这一轮真的播完：`终止` 按钮在快照到达前就是灰的（`setupTallConversation` 的判据），
  // 不能当轮次边界；轮次没跑完时内容还在长高，后面量到的滚动几何会随流式推进漂移
  await page.waitForFunction(() => (window as any).__fakeHost.turnsDone >= 1, undefined, { timeout: 20_000 });
  await expectAtBottom(page);

  // 注入 once 失败通知（core 的 `message` 事件 → 宿主 addMessage，specs/036）
  await host.send({
    type: 'addMessage', sessionId, role: 'system',
    content: '❌ **LLM API Error**\n\n请求失败，请稍后再试。', once: true, noticeKind: 'llmError',
  });
  const retry = page.getByRole('button', { name: '重试' });
  await expect(retry).toBeVisible({ timeout: 10_000 });
  await expectAtBottom(page);

  // 用户向上翻阅（真实滚轮）→ 滚离抑制置位；随后把视口停在「重试按钮中心仍在容器可视区内」
  // 的位置：这一步是向下滚，不越过「回底」2px 判定带，所以滚离抑制保持置位——与「用户翻
  // 了一段又滚回来看见按钮但还没贴底」同构。上滚量按实测几何算：不同平台字体下按钮距
  // 容器底缘的距离不同，写死像素会在某一端把按钮顶出容器。
  await expect(async () => {
    await page.mouse.move(640, 200);
    await page.mouse.wheel(0, -800);
    await expectAwayFromBottom(page, 300);
  }).toPass({ timeout: 20_000 });
  await waitForScrollSettled(page);
  const scrollPlan = await page.evaluate(() => {
    const el = document.querySelector('.messages-container');
    const btn = [...document.querySelectorAll('button')].find((b) => b.textContent?.trim() === '重试');
    if (!el || !btn) throw new Error('messages-container 或重试按钮不在 DOM 内');
    // 先贴底，量按钮中心距容器底缘的距离；再上滚 shift 让按钮中心落到距底 8px
    el.scrollTop = el.scrollHeight;
    const elRect = el.getBoundingClientRect();
    const btnRect = btn.getBoundingClientRect();
    const gap = elRect.bottom - (btnRect.top + btnRect.height / 2);
    const shift = Math.max(3, Math.min(20, gap - 8));
    el.scrollTop = el.scrollHeight - el.clientHeight - shift;
    return { gap, shift };
  });
  await waitForScrollDispatch(page);
  await waitForScrollSettled(page);
  expect(scrollPlan.shift).toBeGreaterThan(2);
  const settledDistance = await distanceFromBottom(page);
  // 既在「回底」2px 判定带之外（滚离抑制保持置位），又确实是刚写进去的位置
  // （程序化定位被残留的平滑滚动覆盖时这里会先红，而不是等到按钮几何断言）
  expect(settledDistance).toBeGreaterThan(2);
  expect(settledDistance).toBeLessThan(scrollPlan.shift + 4);

  // 用真实指针点按钮（不靠 Playwright 的元素自动滚入视口——那会顺带把滚离状态复位掉，
  // 测到的就不是重试入口的复位语义了）：按钮中心必须落在滚动容器可视区内
  const containerBox = await page.locator('.messages-container').boundingBox();
  const retryBox = await retry.boundingBox();
  expect(containerBox).not.toBeNull();
  expect(retryBox).not.toBeNull();
  const retryCenterY = retryBox!.y + retryBox!.height / 2;
  expect(retryCenterY).toBeGreaterThan(containerBox!.y);
  expect(retryCenterY).toBeLessThan(containerBox!.y + containerBox!.height - 1);

  // 点击重试：复位滚离抑制并强制回底，重试后的流式回复继续跟随到底
  await host.setTurn({ text: '重试后的回复正文。\n\n' + '回复内容，用于撑高消息列表。'.repeat(400), chunkDelayMs: 5 });
  const turnsBefore = await page.evaluate(() => (window as any).__fakeHost.turnsDone as number);
  await page.mouse.click(retryBox!.x + retryBox!.width / 2, retryBox!.y + retryBox!.height / 2);
  await expect(page.getByText('重试后的回复正文。').first()).toBeVisible({ timeout: 20_000 });
  await page.waitForFunction((n) => (window as any).__fakeHost.turnsDone >= n + 1, turnsBefore, { timeout: 20_000 });
  await expectAtBottom(page);
});
