import { test, expect } from '@playwright/test';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { startMockLlm, lastUserText } from '../helpers/mockLlmServer';
import { launchApp, makeWorkspace } from '../helpers/electronApp';
import { CONFIG_DIR_NAME } from '../../src/config/project';
import type { AppHandle } from '../helpers/electronApp';
import type { MockLlm, ScriptDecision } from '../helpers/mockLlmServer';

/**
 * US-56 跨工作区代理（specs/023；specs/025 直建普通对话）
 *
 * Electron 整应用链路：两个本地工作区同时打开，父会话（工作区 A）一轮发出带
 * `target` 的 `Agent` 调用，断言跨工作区对话创建在工作区 B 且是**顶层普通对话**
 * （specs/025 FR-001：无占位父对话、可打开、输入禁用），A 的列表不出现该对话。
 *
 * 身份口径与 `src/host/workspaceIdentity.ts` 一致：`机器名:path.resolve(目录)`。
 */

let mockLlm: MockLlm;
let app: AppHandle | null = null;
let workspaceA: string;
let workspaceB: string;

const SIDEBAR_ITEM = '#list .item[data-session-id]';

function machineName(): string {
  const fromEnv = process.platform === 'win32' ? process.env.COMPUTERNAME : process.env.HOSTNAME;
  return (fromEnv && fromEnv.trim()) || os.hostname();
}

function agentId(dir: string): string {
  return `${machineName()}:${path.resolve(dir)}`;
}

test.beforeEach(async () => {
  workspaceA = await makeWorkspace({ 'a.md': 'A' }, 'e2e-cross-a');
  workspaceB = await makeWorkspace({ 'b.md': 'B' }, 'e2e-cross-b');
  mockLlm = await startMockLlm({ workspaceDir: workspaceA });
});

test.afterEach(async () => {
  if (app) {
    await app.close();
    app = null;
  }
  mockLlm.close();
  await fs.promises.rm(workspaceA, { recursive: true, force: true }).catch(() => undefined);
  await fs.promises.rm(workspaceB, { recursive: true, force: true }).catch(() => undefined);
});

test('US-56 跨工作区派发：对话落在目标工作区且为顶层普通对话（specs/025 FR-001）', async () => {
  const repoRoot = process.cwd().replace(/[\\/]e2e$/, '');
  app = await launchApp({
    repoRoot,
    mockLlm,
    workspaceDir: workspaceA,
    openWorkspaces: [workspaceA, workspaceB],
    activeWorkspace: workspaceA,
    agentMode: 'auto',
  });

  mockLlm.setHandler((req): ScriptDecision => {
    const text = lastUserText(req.body.messages);
    if (text === '在 B 里做点事') {
      // 目标工作区的跨工作区对话：首轮 Reply 回投发起方
      if (req.body.messages[req.body.messages.length - 1]?.role === 'tool') {
        return { kind: 'text', text: 'B 里做完了。' };
      }
      return { kind: 'tool', name: 'Reply', args: { message: 'B 里做完了。' } };
    }
    if (JSON.stringify(req.body.messages).includes('派给另一个工作区')) {
      if (JSON.stringify(req.body.messages).includes('Sub-agent created with ID')) {
        return { kind: 'text', text: '已经派给 B。' };
      }
      return {
        kind: 'tool',
        name: 'Agent',
        args: {
          prompt: '在 B 里做点事',
          agentRole: 'Master',
          description: '跨工作区任务',
          target: agentId(workspaceB),
        },
      };
    }
    return { kind: 'text', text: `收到：${text.slice(0, 40)}` };
  });

  const titlebar = await app.titlebarPage();
  const tabs = titlebar.locator('#workspaceTabs [role="tab"]');
  await expect(tabs).toHaveCount(2, { timeout: 20_000 });

  const chatA = await app.chatPage();
  await chatA.fill('textarea.input-textarea', '派给另一个工作区');
  await chatA.press('textarea.input-textarea', 'Enter');

  // 切到工作区 B：顶层出现普通对话行（标题 = description），无容器标记、无子树折叠按钮
  await tabs.nth(1).click();
  const sidebarB = await app.sidebarPage();
  const row = sidebarB.locator(SIDEBAR_ITEM).filter({ hasText: '跨工作区任务' });
  await expect(row).toHaveCount(1, { timeout: 30_000 });
  await expect(row).not.toContainText('跨工作区容器');
  await expect(row.locator('[data-action="toggle-sub"]')).toHaveCount(0);

  // 点击打开：正常对话视图渲染消息，不出现占位页（按行 sid 选页，避开预加载备用视图）
  const rowSid1 = await row.getAttribute('data-session-id');
  await row.click();
  const chatB = await app.chatPage({ sessionIncludes: rowSid1 ?? '' });
  await expect(chatB.getByText('在 B 里做点事')).toBeVisible({ timeout: 20_000 });
  await expect(chatB.getByText('跨工作区子代理容器')).toHaveCount(0);

  // 工作区 A 的列表里没有这个对话（它归属目标工作区）
  await tabs.nth(0).click();
  const sidebarA = await app.sidebarPage();
  await expect(
    sidebarA.locator(SIDEBAR_ITEM).filter({ hasText: '跨工作区任务' }),
  ).toHaveCount(0);
});

test('US-56 发起方向运行中的跨工作区子代理追加消息（specs/063 FR-001 / FR-002）', async () => {
  const repoRoot = process.cwd().replace(/[\\/]e2e$/, '');
  app = await launchApp({
    repoRoot,
    mockLlm,
    workspaceDir: workspaceA,
    openWorkspaces: [workspaceA, workspaceB],
    activeWorkspace: workspaceA,
    agentMode: 'auto',
  });

  const APPENDED = '追加：顺便看看 b.md';
  const FINAL = 'B 里做完了，追加要求也处理了。';
  let appendSent = false;
  let subReplySent = false;
  mockLlm.setHandler((req): ScriptDecision => {
    const payload = JSON.stringify(req.body.messages);
    const text = lastUserText(req.body.messages);
    // B 侧会话按「没有发起方用户消息」区分：追加消息可能先于子代理第一轮请求到达，
    // 也可能在工具调用中途入队，两条时序都覆盖（实跑两种都出现过）。
    if (payload.includes('在 B 里做点事') && !payload.includes('派给另一个工作区并追加要求')) {
      // 子代理第一轮延迟应答：留出「发起方追加消息」到达的窗口（消息先入队，
      // 在下一次 LLM 请求前 flush 进上下文）
      if (!payload.includes(APPENDED)) {
        return {
          kind: 'tool',
          name: 'Read',
          args: { file_path: path.join(workspaceB, 'b.md') },
          delayMs: 3000,
        };
      }
      // 追加消息已在上下文：回投发起方后收尾
      if (!subReplySent) {
        subReplySent = true;
        return { kind: 'tool', name: 'Reply', args: { message: FINAL } };
      }
      return { kind: 'text', text: FINAL };
    }
    if (payload.includes('派给另一个工作区并追加要求')) {
      const created = /Sub-agent created with ID: (sub_[A-Za-z0-9_]+)/.exec(payload);
      if (!created) {
        return {
          kind: 'tool',
          name: 'Agent',
          args: {
            prompt: '在 B 里做点事',
            agentRole: 'Master',
            description: '跨工作区任务',
            target: agentId(workspaceB),
          },
        };
      }
      if (!appendSent) {
        // 子代理运行中：显式 targetSessionId 把追加要求投到另一个工作区
        appendSent = true;
        return { kind: 'tool', name: 'Reply', args: { message: APPENDED, targetSessionId: created[1] } };
      }
      return { kind: 'text', text: '已经派给 B 并追加了要求。' };
    }
    return { kind: 'text', text: `收到：${text.slice(0, 40)}` };
  });

  const titlebar = await app.titlebarPage();
  const tabs = titlebar.locator('#workspaceTabs [role="tab"]');
  await expect(tabs).toHaveCount(2, { timeout: 20_000 });

  const chatA = await app.chatPage();
  await chatA.fill('textarea.input-textarea', '派给另一个工作区并追加要求');
  await chatA.press('textarea.input-textarea', 'Enter');

  // 切到工作区 B：跨工作区对话里出现追加消息（From 头为发起方工作区身份）
  await tabs.nth(1).click();
  const sidebarB = await app.sidebarPage();
  const row = sidebarB.locator(SIDEBAR_ITEM).filter({ hasText: '跨工作区任务' });
  await expect(row).toHaveCount(1, { timeout: 30_000 });
  const rowSid = await row.getAttribute('data-session-id');
  await row.click();
  const chatB = await app.chatPage({ sessionIncludes: rowSid ?? '' });
  // 追加消息可能同时出现在 agent 消息体与 From 头弹层里：按首个可见节点断言
  await expect(chatB.getByText(APPENDED).first()).toBeVisible({ timeout: 30_000 });

  // 回投方向不受影响：子代理的结果仍回到发起方会话
  await tabs.nth(0).click();
  await expect(chatA.getByText(FINAL)).toBeVisible({ timeout: 30_000 });
});

test('US-56 跨工作区对话打开后输入禁用、返回发起方按 creator 跳转（specs/025 FR-004 / FR-005）', async () => {
  const repoRoot = process.cwd().replace(/[\\/]e2e$/, '');
  app = await launchApp({
    repoRoot,
    mockLlm,
    workspaceDir: workspaceA,
    openWorkspaces: [workspaceA, workspaceB],
    activeWorkspace: workspaceA,
    agentMode: 'auto',
  });

  mockLlm.setHandler((req): ScriptDecision => {
    const text = lastUserText(req.body.messages);
    if (text === '在 B 里做点事') {
      if (req.body.messages[req.body.messages.length - 1]?.role === 'tool') {
        return { kind: 'text', text: 'B 里做完了。' };
      }
      return { kind: 'tool', name: 'Reply', args: { message: 'B 里做完了。' } };
    }
    if (JSON.stringify(req.body.messages).includes('派给另一个工作区')) {
      if (JSON.stringify(req.body.messages).includes('Sub-agent created with ID')) {
        return { kind: 'text', text: '已经派给 B。' };
      }
      return {
        kind: 'tool',
        name: 'Agent',
        args: {
          prompt: '在 B 里做点事',
          agentRole: 'Master',
          description: '跨工作区任务',
          target: agentId(workspaceB),
        },
      };
    }
    return { kind: 'text', text: `收到：${text.slice(0, 40)}` };
  });

  const titlebar = await app.titlebarPage();
  const tabs = titlebar.locator('#workspaceTabs [role="tab"]');
  await expect(tabs).toHaveCount(2, { timeout: 20_000 });

  const chatA = await app.chatPage();
  await chatA.fill('textarea.input-textarea', '派给另一个工作区');
  await chatA.press('textarea.input-textarea', 'Enter');

  // 切到工作区 B：打开跨工作区对话
  await tabs.nth(1).click();
  const sidebarB = await app.sidebarPage();
  const row = sidebarB.locator(SIDEBAR_ITEM).filter({ hasText: '跨工作区任务' });
  await expect(row).toHaveCount(1, { timeout: 30_000 });
  const rowSid2 = await row.getAttribute('data-session-id');
  await row.click();
  const chatB = await app.chatPage({ sessionIncludes: rowSid2 ?? '' });

  // 输入框禁用 + placeholder「对话已结束」（user-message-pipeline FR-008：
  // 非用户创建的会话收尾后输入关闭；子代理此时已 Reply 收尾，转入空闲禁用）
  const textareaB = chatB.locator('textarea.input-textarea');
  await expect(textareaB).toBeDisabled({ timeout: 20_000 });
  await expect(textareaB).toHaveAttribute('placeholder', '对话已结束');

  // 「返回发起方」按钮按 creator 跳转（specs/025 FR-005）：切回工作区 A 并打开发起方对话
  const back = chatB.getByTitle(/返回父对话|Back to parent/);
  await expect(back).toBeVisible();
  await back.click();

  // 活动标签切回 A，聊天区显示发起方对话（标题 = 首条用户消息）
  await expect(chatA.getByText('派给另一个工作区').first()).toBeVisible({ timeout: 20_000 });
  // A 的输入框可输入（creator=user 的会话不受禁用影响）
  await expect(chatA.locator('textarea.input-textarea')).toBeEnabled({ timeout: 20_000 });
});

test('US-56 会话设置全量继承与 creator 落盘（specs/025 FR-002 / FR-005）', async () => {
  const repoRoot = process.cwd().replace(/[\\/]e2e$/, '');
  app = await launchApp({
    repoRoot,
    mockLlm,
    workspaceDir: workspaceA,
    openWorkspaces: [workspaceA, workspaceB],
    activeWorkspace: workspaceA,
    agentMode: 'auto',
  });

  mockLlm.setHandler((req): ScriptDecision => {
    const text = lastUserText(req.body.messages);
    if (text === '在 B 里做点事') {
      // 跨工作区对话的第二轮（Reply 的 tool 结果）：收尾文本
      if (req.body.messages[req.body.messages.length - 1]?.role === 'tool') {
        return { kind: 'text', text: 'B 里做完了。' };
      }
      // 第一轮延迟应答：对话停在「工具调用等待」窗口，运行流水灯稳定可见
      return { kind: 'tool', name: 'Reply', args: { message: 'B 里做完了。' }, delayMs: 8000 };
    }
    if (JSON.stringify(req.body.messages).includes('派给另一个工作区')) {
      if (JSON.stringify(req.body.messages).includes('Sub-agent created with ID')) {
        return { kind: 'text', text: '已经派给 B。' };
      }
      return {
        kind: 'tool',
        name: 'Agent',
        args: {
          prompt: '在 B 里做点事',
          agentRole: 'Master',
          description: '跨工作区任务',
          target: agentId(workspaceB),
        },
      };
    }
    return { kind: 'text', text: `收到：${text.slice(0, 40)}` };
  });

  const titlebar = await app.titlebarPage();
  const tabs = titlebar.locator('#workspaceTabs [role="tab"]');
  await expect(tabs).toHaveCount(2, { timeout: 20_000 });

  const chatA = await app.chatPage();
  await chatA.fill('textarea.input-textarea', '派给另一个工作区');
  await chatA.press('textarea.input-textarea', 'Enter');

  // 对方 tab 流水灯不依赖手动切换：归属在派发时刻已登记（Client 路由表），
  // 目标工作区还没被激活（宿主索引未刷新）也必须亮运行灯（delayMs 撑住窗口）
  await expect(tabs.nth(1)).toHaveClass(/activity-running/, { timeout: 15_000 });

  // 切到工作区 B：顶层对话行在跑（delayMs 撑住窗口）→ 运行流水灯
  await tabs.nth(1).click();
  const sidebarB = await app.sidebarPage();
  const row = sidebarB.locator(SIDEBAR_ITEM).filter({ hasText: '跨工作区任务' });
  await expect(row).toHaveCount(1, { timeout: 30_000 });
  await expect(row.locator('.running-bar')).toBeVisible({ timeout: 15_000 });

  // 收尾后行灯熄灭：等发起方收到回投结果，再等流水灯消失
  await tabs.nth(0).click();
  await expect(chatA.getByText('已经派给 B。')).toBeVisible({ timeout: 30_000 });
  await tabs.nth(1).click();
  await expect(row.locator('.running-bar')).toHaveCount(0, { timeout: 20_000 });

  // creator 落盘 + 全量继承（specs/025 FR-002 / FR-005）：读目标工作区对话 meta.json，
  // 断言归属与七项设置等于发起方会话的生效值（不按角色裁剪）
  const rowId = await row.getAttribute('data-session-id');
  const metaPath = path.join(
    app.homeDir,
    CONFIG_DIR_NAME,
    'conversations',
    encodeURIComponent(workspaceB),
    `${rowId}.meta.json`,
  );
  const meta = JSON.parse(fs.readFileSync(metaPath, 'utf8'));
  expect(meta.creator).toEqual({
    kind: 'agent',
    workspaceId: agentId(workspaceA),
    sessionId: expect.any(String),
  });
  expect(typeof meta.creator.sessionId).toBe('string');
  expect(meta.creator.sessionId).not.toBe('');
  expect(meta.parentSessionId).toBeUndefined();
  expect(meta.crossWorkspaceOrigin).toBeUndefined();
  // 发起方 launchApp(agentMode: 'auto') + settings（thinking off / webSearch false /
  // model mock-model / provider mock / 无 mcp.json）→ 继承值全部可预期
  expect(meta.context.agentMode).toBe('auto');
  expect(meta.context.thinkingMode).toBe('off');
  expect(meta.context.webSearch).toBe(false);
  expect(meta.context.mcpEnabled).toEqual([]);
  expect(meta.model).toBe('mock-model');
  expect(meta.provider).toBe('mock');
});

test('US-56 dst 侧跨工作区对话打开后切标签页再切回，选中不丢（specs/defects/cross-workspace-dst-selection-lost-on-tab-switch RT-1）', async () => {
  const repoRoot = process.cwd().replace(/[\/]e2e$/, '');
  app = await launchApp({
    repoRoot,
    mockLlm,
    workspaceDir: workspaceA,
    openWorkspaces: [workspaceA, workspaceB],
    activeWorkspace: workspaceA,
    agentMode: 'auto',
  });

  mockLlm.setHandler((req): ScriptDecision => {
    const text = lastUserText(req.body.messages);
    if (text === '在 B 里做点事') {
      if (req.body.messages[req.body.messages.length - 1]?.role === 'tool') {
        return { kind: 'text', text: 'B 里做完了。' };
      }
      return { kind: 'tool', name: 'Reply', args: { message: 'B 里做完了。' } };
    }
    if (JSON.stringify(req.body.messages).includes('派给另一个工作区')) {
      if (JSON.stringify(req.body.messages).includes('Sub-agent created with ID')) {
        return { kind: 'text', text: '已经派给 B。' };
      }
      return {
        kind: 'tool',
        name: 'Agent',
        args: {
          prompt: '在 B 里做点事',
          agentRole: 'Master',
          description: '跨工作区任务',
          target: agentId(workspaceB),
        },
      };
    }
    return { kind: 'text', text: `收到：${text.slice(0, 40)}` };
  });

  const titlebar = await app.titlebarPage();
  const tabs = titlebar.locator('#workspaceTabs [role="tab"]');
  await expect(tabs).toHaveCount(2, { timeout: 20_000 });

  const chatA = await app.chatPage();
  await chatA.fill('textarea.input-textarea', '派给另一个工作区');
  await chatA.press('textarea.input-textarea', 'Enter');

  // 切到 B，打开 dst 侧跨工作区对话
  await tabs.nth(1).click();
  const sidebarB = await app.sidebarPage();
  const row = sidebarB.locator(SIDEBAR_ITEM).filter({ hasText: '跨工作区任务' });
  await expect(row).toHaveCount(1, { timeout: 30_000 });
  const dstSid = await row.getAttribute('data-session-id');
  expect(dstSid).toBeTruthy();
  await row.click();
  const chatB = await app.chatPage({ sessionIncludes: dstSid ?? '' });
  await expect(chatB.getByText('在 B 里做点事')).toBeVisible({ timeout: 20_000 });
  await expect(row).toHaveClass(/active/);

  // 切到 A 再切回 B：仍停在这条 dst 对话上（消息还在，行仍是选中态）
  await tabs.nth(0).click();
  await expect(tabs.nth(0)).toHaveAttribute('aria-selected', 'true');
  await tabs.nth(1).click();
  await expect(tabs.nth(1)).toHaveAttribute('aria-selected', 'true');

  const backRow = sidebarB.locator(`${SIDEBAR_ITEM}[data-session-id="${dstSid}"]`);
  await expect(backRow).toHaveClass(/active/, { timeout: 15_000 });
  await expect(chatB.getByText('在 B 里做点事')).toBeVisible({ timeout: 15_000 });
  expect(await chatB.evaluate(() => ((window as any).__currentSessionId as string | null) ?? null))
    .toBe(dstSid);
});

test('US-56 从发起方 Agent 卡片跳转到 dst 对话后切标签页再切回，仍停在 dst 对话（specs/defects/cross-workspace-dst-selection-lost-on-tab-switch RT-2）', async () => {
  const repoRoot = process.cwd().replace(/[\/]e2e$/, '');
  app = await launchApp({
    repoRoot,
    mockLlm,
    workspaceDir: workspaceA,
    openWorkspaces: [workspaceA, workspaceB],
    activeWorkspace: workspaceA,
    agentMode: 'auto',
  });

  mockLlm.setHandler((req): ScriptDecision => {
    const text = lastUserText(req.body.messages);
    if (text === '在 B 里做点事') {
      if (req.body.messages[req.body.messages.length - 1]?.role === 'tool') {
        return { kind: 'text', text: 'B 里做完了。' };
      }
      return { kind: 'tool', name: 'Reply', args: { message: 'B 里做完了。' } };
    }
    if (JSON.stringify(req.body.messages).includes('派给另一个工作区')) {
      if (JSON.stringify(req.body.messages).includes('Sub-agent created with ID')) {
        return { kind: 'text', text: '已经派给 B。' };
      }
      return {
        kind: 'tool',
        name: 'Agent',
        args: {
          prompt: '在 B 里做点事',
          agentRole: 'Master',
          description: '跨工作区任务',
          target: agentId(workspaceB),
        },
      };
    }
    return { kind: 'text', text: `收到：${text.slice(0, 40)}` };
  });

  const titlebar = await app.titlebarPage();
  const tabs = titlebar.locator('#workspaceTabs [role="tab"]');
  await expect(tabs).toHaveCount(2, { timeout: 20_000 });

  const chatA = await app.chatPage();
  await chatA.fill('textarea.input-textarea', '派给另一个工作区');
  await chatA.press('textarea.input-textarea', 'Enter');

  // Agent 卡片上的会话链接：点它跳到目标工作区的 dst 对话
  const link = chatA.locator('[title="点击跳转到子代理对话"]');
  await expect(link).toBeVisible({ timeout: 30_000 });
  await link.click();
  await expect(tabs.nth(1)).toHaveAttribute('aria-selected', 'true', { timeout: 20_000 });
  // dst 会话 id 从侧栏行取（B 已是活动标签页）：按 id 选页，避开预加载的空白新对话视图
  const sidebarB2 = await app.sidebarPage();
  const dstRow = sidebarB2.locator(SIDEBAR_ITEM).filter({ hasText: '跨工作区任务' });
  await expect(dstRow).toHaveCount(1, { timeout: 30_000 });
  const dstSid = await dstRow.getAttribute('data-session-id');
  expect(dstSid).toBeTruthy();
  const chatJump = await app.chatPage({ sessionIncludes: dstSid ?? '' });
  await expect(chatJump.getByText('在 B 里做点事')).toBeVisible({ timeout: 20_000 });
  expect(await chatJump.evaluate(() => ((window as any).__currentSessionId as string | null) ?? null)).toBe(dstSid);

  // 切回 A 再切回 B：仍停在 dst 对话，而不是别的对话 / 一个新的空对话。
  // 判据取侧栏的选中行（`onActiveSessionChanged` 的投影，即用户看到的「当前对话」）：
  // 后台预热视图与已打开视图都还活着，页面 URL / __currentSessionId 分不出前台是谁。
  await tabs.nth(0).click();
  await expect(tabs.nth(0)).toHaveAttribute('aria-selected', 'true');
  await tabs.nth(1).click();
  await expect(tabs.nth(1)).toHaveAttribute('aria-selected', 'true');
  const backRow = sidebarB2.locator(`${SIDEBAR_ITEM}[data-session-id="${dstSid}"]`);
  await expect(backRow).toHaveClass(/active/, { timeout: 15_000 });
  await expect(sidebarB2.locator(`${SIDEBAR_ITEM}.active`)).toHaveCount(1);
});

test('US-56 跨工作区子代理 Reply 收尾后，后台任务自动入口不得再拉起它（specs/defects/finished-subagent-revived-by-background-notice RT-4）', async () => {
  const repoRoot = process.cwd().replace(/[\\/]e2e$/, '');
  app = await launchApp({
    repoRoot,
    mockLlm,
    workspaceDir: workspaceA,
    openWorkspaces: [workspaceA, workspaceB],
    activeWorkspace: workspaceA,
    agentMode: 'auto',
  });

  const SUB_TASK = '在 B 里做点事并留个后台任务';
  const PROGRESS = '进度：后台任务已起，先汇报一次。';
  const SUB_DONE_TEXT = '进度已回报。';
  // 旧缺陷形态才会出现的应答：后台完成通知把已收尾的 B 侧对话重新拉起后，模型继续应答
  const RESURRECTED = '后台完成通知把已收尾的子代理又拉起来了。';

  mockLlm.setHandler((req): ScriptDecision => {
    const payload = JSON.stringify(req.body.messages);
    const last = req.body.messages[req.body.messages.length - 1] as
      | { role?: string; content?: unknown }
      | undefined;
    // 后台完成通知是落盘为 user 消息的自动消息（`bash_task::build_completion_notification`）：
    // 文案首行固定为 `Background task completed`，只出现在通知里，工具描述不含该整句
    const backgroundNotice = payload.includes('Background task completed');
    // 目标工作区 B 的跨工作区对话：上下文含任务 prompt，但不含发起方的首条用户消息
    if (payload.includes(SUB_TASK) && !payload.includes('派给另一个工作区')) {
      if (backgroundNotice) {
        return { kind: 'text', text: RESURRECTED };
      }
      // 查询结束兜底提醒（`bash_task::qualifies_fallback_reminder`：含 sleep 的任务兜底一次）：
      // 这是子代理仍在运行时的合法轮次边界提醒，给终轮文本让本轮收口
      if (payload.includes('background bash command(s) running')) {
        return { kind: 'text', text: '先等后台任务完成通知。' };
      }
      // Reply 成功的 tool_result（内容即 message 原文）→ 收尾轮文本
      if (last?.role === 'tool' && String(last.content).includes(PROGRESS)) {
        return { kind: 'text', text: SUB_DONE_TEXT };
      }
      // 后台 Bash 已启动的 tool_result → 调 Reply 做进度回报
      if (payload.includes('Command running in background')) {
        return { kind: 'tool', name: 'Reply', args: { message: PROGRESS } };
      }
      // 首轮：起一个真实后台 Bash 任务（完成通知 + 周期提醒的触发源）
      return {
        kind: 'tool',
        name: 'Bash',
        args: {
          command: 'sleep 4',
          description: '后台等待',
          run_in_background: true,
          restricted: false,
        },
      };
    }
    if (payload.includes('派给另一个工作区')) {
      if (payload.includes('Sub-agent created with ID')) {
        return { kind: 'text', text: '已经派给 B。' };
      }
      return {
        kind: 'tool',
        name: 'Agent',
        args: {
          prompt: SUB_TASK,
          agentRole: 'Master',
          description: '跨工作区后台任务',
          target: agentId(workspaceB),
        },
      };
    }
    return { kind: 'text', text: `收到：${lastUserText(req.body.messages).slice(0, 40)}` };
  });

  /** B 侧（跨工作区子代理）发起的 LLM 请求：含任务 prompt、不含发起方首条用户消息 */
  const subRequests = () => mockLlm.requests.filter((req) => {
    const payload = JSON.stringify(req.body.messages);
    return payload.includes(SUB_TASK) && !payload.includes('派给另一个工作区');
  });
  /** 失败时附带的请求摘要：每轮的最后一条消息与两条自动入口特征 */
  const requestSummary = () => subRequests().map((req) => {
    const payload = JSON.stringify(req.body.messages);
    const last = req.body.messages[req.body.messages.length - 1] as
      | { role?: string; content?: unknown }
      | undefined;
    return {
      role: last?.role,
      tail: String(last?.content ?? '').slice(0, 100),
      bgCompleted: payload.includes('Background task completed'),
      bgRunning: payload.includes('Command running in background'),
    };
  });

  const titlebar = await app.titlebarPage();
  const tabs = titlebar.locator('#workspaceTabs [role="tab"]');
  await expect(tabs).toHaveCount(2, { timeout: 20_000 });

  const chatA = await app.chatPage();
  await chatA.fill('textarea.input-textarea', '派给另一个工作区');
  await chatA.press('textarea.input-textarea', 'Enter');

  // 进度回投到达发起方：B 侧已调用 Reply（其本轮结束后驱动收尾并发出跨工作区结束事件）
  await expect(chatA.getByText(PROGRESS).first()).toBeVisible({ timeout: 30_000 });

  // 切到 B 打开跨工作区对话：收尾轮文本落定，后台任务仍在跑
  await tabs.nth(1).click();
  const sidebarB = await app.sidebarPage();
  const row = sidebarB.locator(SIDEBAR_ITEM).filter({ hasText: '跨工作区后台任务' });
  await expect(row).toHaveCount(1, { timeout: 30_000 });
  const rowSid = await row.getAttribute('data-session-id');
  await row.click();
  const chatB = await app.chatPage({ sessionIncludes: rowSid ?? '' });
  await expect(chatB.getByText(SUB_DONE_TEXT).first()).toBeVisible({ timeout: 20_000 });

  // 后台任务完成、会话回到空闲：abort 按钮落回 none（后台任务在跑时是 background）
  const abortButton = chatB.locator('button[data-abort-state]');
  await expect(abortButton).toHaveAttribute('data-abort-state', 'none', { timeout: 40_000 });

  // 收尾后不再有任何 LLM 请求：后台完成通知不得把已收尾的跨工作区对话重新拉起
  // （运行中合法的兜底提醒轮次不在此列——它发生在收尾之前）
  await new Promise((resolve) => setTimeout(resolve, 2_000));
  const resurrectedRequests = subRequests().filter((req) =>
    JSON.stringify(req.body.messages).includes('Background task completed'));
  expect(
    resurrectedRequests.length,
    `后台完成通知不得进入任何新的 B 侧 LLM 请求；实际：${JSON.stringify(requestSummary())}`,
  ).toBe(0);
  await expect(chatB.getByText(RESURRECTED)).toHaveCount(0);
});
