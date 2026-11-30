import { test, expect } from '@playwright/test';
import { openStaticPage } from '../helpers/webviewHarness';
import { FAKE_HOST_INIT, FakeHostDriver } from '../helpers/fakeHost';
import path from 'node:path';

/**
 * 缺陷 startup-timer-rekeys-view-over-pending-submit：两段式提交在途时启动定时器
 * 生成第二个会话 id（specs/059 受理窗口 × 挂载后 500ms 启动定时器的竞态）。
 *
 * 会话 id 在提交时算好并随 submitMessage 载荷带走，但 currentSessionIdRef 要到受理
 * （userMessageAccepted → commitSubmit）才写入——「提交上行 → 受理回执」窗口内启动
 * 定时器触发时，onStartup 的「已有 session 不重复生成」守卫读到的 ref 是 null，
 * 于是生成第二个会话 id 并上行 startNewConversation，宿主据此把视图改键到无人使用的
 * 会话（isSessionOpen 恒 false，manual 权限确认停在 pending 永不投递）。
 *
 * 时序由假宿主确定性控制，不与测试动作链赛跑：注入期把启动定时器的 500ms 放大为
 * 3000ms（bundle 里字面量 500 的 setTimeout 仅此一处；被测的是「定时器触发时提交
 * 未决」这段逻辑，不是 500 这个常量），发送走页内合成事件（Playwright 的 fill/press
 * 动作链本身要数百毫秒，稳定吃掉真实窗口）。假宿主扣住受理回执，让提交跨越定时器
 * 触发点仍处于未决。前提断言「提交上行落在定时器截止前」，踩不中直接红——不许竞态
 * 未复现时假绿。核心断言：上行时间线中不得出现 startNewConversation 携带与提交会话
 * 不同的第二个会话 id；释放受理后回合正常完成（快路径不受影响）。
 */

/** 启动定时器放大的注入段：挂在假宿主初始化之后、bundle 脚本之前执行 */
const STARTUP_TIMER_SCALED_INIT = `
(() => {
  const originalSetTimeout = window.setTimeout;
  window.setTimeout = function (handler, timeout) {
    if (timeout === 500) timeout = 3000;
    return originalSetTimeout.call(window, handler, timeout);
  };
})();
`;

let page: import('@playwright/test').Page;
let host: FakeHostDriver;
let close: () => Promise<void>;

test.beforeEach(async ({ browser }) => {
  const opened = await openStaticPage(
    browser,
    path.join(process.cwd().replace(/[\\/]e2e$/, ''), 'dist', 'webview'),
    FAKE_HOST_INIT + STARTUP_TIMER_SCALED_INIT,
  );
  page = opened.page;
  close = opened.close;
  host = new FakeHostDriver(page);
});

test.afterEach(async () => {
  await close();
});

/** 页内合成输入 + Enter（React 受控组件走原生 value setter 触发 onChange） */
async function typeAndPressEnter(): Promise<void> {
  await page.evaluate(() => {
    const ta = document.querySelector('textarea.input-textarea') as HTMLTextAreaElement | null;
    if (!ta) throw new Error('输入框不存在');
    const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')?.set;
    if (!setter) throw new Error('拿不到原生 value setter');
    setter.call(ta, '第一条消息');
    ta.dispatchEvent(new Event('input', { bubbles: true }));
    ta.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', code: 'Enter', bubbles: true, cancelable: true }));
  });
}

test('提交在途时启动定时器不得生成第二个会话 id', async () => {
  await host.setSubmitAcceptHold(true);
  await host.setTurn({ text: '受理后的回复。', chunkDelayMs: 5 });

  // 输入框出现即发。轮询重触发直到 submitMessage 真的上行；重复触发是安全的——
  // 未决提交存在时构造路径直接返回 null，不会产生第二条提交
  await page.waitForSelector('textarea.input-textarea', { timeout: 15_000 });
  await expect.poll(async () => {
    const timeline = await host.sentTimeline();
    if (!timeline.some((e) => e.msg.type === 'submitMessage')) {
      await typeAndPressEnter();
    }
    return timeline.some((e) => e.msg.type === 'submitMessage');
  }, { timeout: 5_000, intervals: [30, 50] }).toBe(true);

  // 前提：时序原点（首条上行 ≈ App 挂载 effect）与提交上行都已记录，且提交上行
  // 落在定时器截止（原点 +3000ms，见注入段说明）之前——受理回执被扣住，提交此刻
  // 仍未决。踩不中说明竞态没被复现——直接红，不许静默放过（否则核心断言会假绿）
  const timeline = await host.sentTimeline();
  expect(timeline.length).toBeGreaterThan(0);
  const mountOrigin = timeline[0].at;
  const submit = timeline.find((e) => e.msg.type === 'submitMessage');
  expect(submit).toBeTruthy();
  expect(submit!.at).toBeLessThan(mountOrigin + 3000);
  const submitSessionId = submit!.msg.sessionId as string;

  // 越过定时器触发点（原点 +3000ms）与推迟重入的落定窗口，再释放受理回执
  await page.waitForFunction((deadline) => performance.now() > deadline, mountOrigin + 3200);
  await expect(host.releaseSubmitAcceptance()).resolves.toBe(true);

  // 受理后正常上行 sendMessage 并完成一轮（快路径不受影响）
  const sentMsg = await host.waitForSent('sendMessage');
  expect(sentMsg.sessionId).toBe(submitSessionId);
  await expect(page.getByText('受理后的回复。')).toBeVisible({ timeout: 15_000 });

  // 核心断言：上行时间线中不得出现携带第二个会话 id 的 startNewConversation
  // （修复前：启动定时器在提交未决时生成新 id 并上报，宿主据此把视图改键）
  const finalTimeline = await host.sentTimeline();
  const foreign = finalTimeline.filter(
    (e) => e.msg.type === 'startNewConversation' && e.msg.sessionId !== submitSessionId,
  );
  expect(foreign.map((e) => e.msg.sessionId)).toEqual([]);
});
