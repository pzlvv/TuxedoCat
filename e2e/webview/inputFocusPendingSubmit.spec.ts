import { test, expect } from '@playwright/test';
import { openWebviewView } from '../helpers/webviewHarness';
import type { WebviewHandle } from '../helpers/webviewHarness';

/**
 * 缺陷 submit-pending-drops-input-focus：提交未决期间主输入框失焦。
 *
 * 提交是两段式的：用户按下发送先上行 `submitMessage`，宿主做三态裁决（能力要按会话
 * 问 Core，远程 SSH 工作区是一次网络往返）后才回 `userMessageAccepted`。这段未决窗口
 * 里输入区按规格是「只读」（docs/hosts/webview-facts.md 第 69 行），但输入框一旦被
 * 置成 `disabled`，Chromium 会把焦点挪到 `body`；裁决返回后 `disabled` 撤掉，焦点也
 * 不会自己回来——用户接着敲键盘什么都打不出来。
 *
 * 假宿主扣住受理回执（`setSubmitAcceptHold`）复现远程 SSH 慢裁决下的未决窗口，
 * 不依赖真实网络时序。
 */

let handle: WebviewHandle;

test.beforeEach(async ({ browser }) => {
  handle = await openWebviewView(browser, process.cwd().replace(/[\\/]e2e$/, ''));
});

test.afterEach(async () => {
  await handle.close();
});

/** 输入框是否持有 DOM 焦点（`document.activeElement` 命中 textarea） */
function inputHasFocus(): Promise<boolean> {
  return handle.page.evaluate(() => {
    const ta = document.querySelector('textarea.input-textarea');
    return !!ta && document.activeElement === ta;
  });
}

test('提交未决（受理回执未回）期间与受理之后焦点始终在主输入框', async () => {
  const { page, host } = handle;
  // 等启动初始化落地（挂载后 500ms 的定时器才上报 startNewConversation 并聚焦输入框），
  // 否则键入的内容会被那次初始化清掉（既有 webview 用例的同一前置）
  await host.waitForSent('startNewConversation');

  // 前提：启动初始化把焦点交给主输入框，键盘输入直接进输入框
  await expect.poll(inputHasFocus, { timeout: 10_000 }).toBe(true);

  // 扣住受理回执：模拟远程 SSH 工作区能力查询的慢裁决窗口
  await host.setSubmitAcceptHold(true);
  await host.setTurn({ text: '受理后的回复。', chunkDelayMs: 5 });

  // 首次发消息：键盘直接键入（焦点若不在输入框，这条消息根本发不出去）
  await page.keyboard.type('第一条消息');
  await expect(page.locator('textarea.input-textarea')).toHaveValue('第一条消息');
  await page.keyboard.press('Enter');
  const submitted = await host.waitForSent('submitMessage');
  expect(submitted.content).toBe('第一条消息');

  // 核心断言：未决窗口里焦点仍在主输入框——输入框不得被 disabled
  await expect.poll(inputHasFocus, { timeout: 5_000 }).toBe(true);
  await expect(page.locator('textarea.input-textarea')).toBeEnabled();

  // 释放受理回执：消息上行，回复到达，焦点继续留在主输入框
  await expect(host.releaseSubmitAcceptance()).resolves.toBe(true);
  await host.waitForSent('sendMessage');
  await expect(page.getByText('受理后的回复。')).toBeVisible({ timeout: 15_000 });
  await expect.poll(inputHasFocus, { timeout: 5_000 }).toBe(true);

  // 不点击、直接键入：受理后的输入框仍是可编辑的键盘落点
  await page.keyboard.type('下一句');
  await expect(page.locator('textarea.input-textarea')).toHaveValue('下一句');
});

test('未决期间输入区保持只读语义：键入不改内容、不产生第二条提交', async () => {
  const { page, host } = handle;
  await host.waitForSent('startNewConversation');

  await expect.poll(inputHasFocus, { timeout: 10_000 }).toBe(true);
  await host.setSubmitAcceptHold(true);

  await page.keyboard.type('只该发出去一次');
  await page.keyboard.press('Enter');
  await host.waitForSent('submitMessage');

  // 未决期间：只读而非禁用（焦点不丢），键入不改变输入框内容
  const ta = page.locator('textarea.input-textarea');
  await expect.poll(inputHasFocus, { timeout: 5_000 }).toBe(true);
  await expect(ta).toHaveJSProperty('readOnly', true);
  await expect(ta).toHaveJSProperty('disabled', false);
  await page.keyboard.type('多余的字符');
  await expect(ta).toHaveValue('只该发出去一次');

  // 未决期间再按 Enter：不得产生第二条 submitMessage
  await page.keyboard.press('Enter');
  await page.waitForTimeout(200);
  const submits = (await host.sentTimeline()).filter((e) => e.msg.type === 'submitMessage');
  expect(submits).toHaveLength(1);

  // 受理后：载体被消费、恢复可编辑、焦点仍在
  await expect(host.releaseSubmitAcceptance()).resolves.toBe(true);
  await host.waitForSent('sendMessage');
  await expect(ta).toHaveValue('');
  await expect(ta).toHaveJSProperty('readOnly', false);
  await expect.poll(inputHasFocus, { timeout: 5_000 }).toBe(true);
});
