import { test, expect } from '@playwright/test';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { startMockLlm, lastUserText } from '../helpers/mockLlmServer';
import { launchApp, makeWorkspace } from '../helpers/electronApp';
import type { AppHandle } from '../helpers/electronApp';
import type { MockLlm, ScriptDecision } from '../helpers/mockLlmServer';

/**
 * US-82 RemoteBash 跨工作区命令执行（specs/068）
 *
 * Electron 整应用链路：两个本地工作区同时打开，会话（工作区 A）一轮发出 `RemoteBash`
 * 调用（`target` = 工作区 B 身份），断言命令真的在 B 的工作区根执行并返回结果、卡片展示
 * 目标身份、`@` reminder 同时描述 Agent 与 RemoteBash、同工作区目标被守卫拒绝；
 * 运行中的卡片可点「转入后台」并收到后台完成通知（specs/069）。
 */

let mockLlm: MockLlm;
let app: AppHandle | null = null;
let workspaceA: string;
let workspaceB: string;

function machineName(): string {
  const fromEnv = process.platform === 'win32' ? process.env.COMPUTERNAME : process.env.HOSTNAME;
  return (fromEnv && fromEnv.trim()) || os.hostname();
}

function agentId(dir: string): string {
  return `${machineName()}:${path.resolve(dir)}`;
}

test.beforeEach(async () => {
  workspaceA = await makeWorkspace({ 'a-only.txt': 'A-ONLY' }, 'e2e-remote-bash-a');
  workspaceB = await makeWorkspace({ 'marker-b.txt': 'B-MARKER-42' }, 'e2e-remote-bash-b');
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

test('US-82 本地↔本地：RemoteBash 命令在目标工作区执行并返回结果（specs/068 FR-002 / FR-003 / FR-008）', async () => {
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
    const payload = JSON.stringify(req.body.messages);
    if (payload.includes('B-MARKER-42')) {
      return { kind: 'text', text: '远端命令完成。' };
    }
    const text = lastUserText(req.body.messages);
    if (text === '读取 B 的标记') {
      return {
        kind: 'tool',
        name: 'RemoteBash',
        args: {
          command: 'cat marker-b.txt',
          description: 'Read marker in workspace B',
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
  await chatA.fill('textarea.input-textarea', '读取 B 的标记');
  await chatA.press('textarea.input-textarea', 'Enter');
  await expect(chatA.getByText('远端命令完成。')).toBeVisible({ timeout: 30_000 });

  // tool_result 回传模型：内容来自 B 根目录的 marker-b.txt（A 里没有这个文件）
  const toolResult = JSON.stringify(
    [...(mockLlm.requests[1]?.body.messages ?? [])].reverse().find((m) => m.role === 'tool')?.content ?? '',
  );
  expect(toolResult).toContain('B-MARKER-42');

  // 卡片：工具名 RemoteBash、目标身份、输出与 Bash 同形；完成后无转后台按钮
  const card = chatA.locator('.msg-timeline-item').filter({ hasText: 'RemoteBash' }).first();
  await expect(card).toBeVisible({ timeout: 10_000 });
  await expect(card.getByTitle(agentId(workspaceB))).toBeVisible();
  await expect(card.getByText('B-MARKER-42')).toBeVisible();
  await expect(
    card.locator('button[title="转入后台"], button[title="Move to background"]'),
  ).toHaveCount(0);
});

test('US-82 @ reminder 同时描述 Agent 与 RemoteBash（specs/068 FR-007）', async () => {
  const repoRoot = process.cwd().replace(/[\\/]e2e$/, '');
  app = await launchApp({
    repoRoot,
    mockLlm,
    workspaceDir: workspaceA,
    openWorkspaces: [workspaceA, workspaceB],
    activeWorkspace: workspaceA,
    agentMode: 'auto',
  });

  mockLlm.setHandler((): ScriptDecision => ({ kind: 'text', text: '提醒测试完成。' }));

  const titlebar = await app.titlebarPage();
  const tabs = titlebar.locator('#workspaceTabs [role="tab"]');
  await expect(tabs).toHaveCount(2, { timeout: 20_000 });

  const chatA = await app.chatPage();
  await chatA.fill('textarea.input-textarea', `@"${agentId(workspaceB)}" 提醒测试`);
  await chatA.press('textarea.input-textarea', 'Enter');
  await expect(chatA.getByText('提醒测试完成。')).toBeVisible({ timeout: 30_000 });

  expect(mockLlm.requests.length).toBeGreaterThan(0);
  const messages = mockLlm.requests[0]?.body.messages ?? [];
  const contents = messages
    .map((message) => (typeof message.content === 'string' ? message.content : JSON.stringify(message.content)))
    .join('\n');
  expect(contents).toContain('RemoteBash tool');
  expect(contents).toContain('run a shell command in that workspace');
  expect(contents).toContain(`target="${agentId(workspaceB)}"`);
});

test('US-82 守卫：target 指向当前工作区 → 工具错误、不执行（specs/068 FR-002）', async () => {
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
    const payload = JSON.stringify(req.body.messages);
    if (payload.includes('another workspace; use Bash')) {
      return { kind: 'text', text: '被守卫拒绝了。' };
    }
    const text = lastUserText(req.body.messages);
    if (text === '在本工作区用 RemoteBash') {
      return {
        kind: 'tool',
        name: 'RemoteBash',
        args: {
          command: 'echo SHOULD-NOT-RUN-LOCAL',
          description: 'Probe same workspace guard',
          target: agentId(workspaceA),
        },
      };
    }
    return { kind: 'text', text: `收到：${text.slice(0, 40)}` };
  });

  const titlebar = await app.titlebarPage();
  const tabs = titlebar.locator('#workspaceTabs [role="tab"]');
  await expect(tabs).toHaveCount(2, { timeout: 20_000 });

  const chatA = await app.chatPage();
  await chatA.fill('textarea.input-textarea', '在本工作区用 RemoteBash');
  await chatA.press('textarea.input-textarea', 'Enter');
  await expect(chatA.getByText('被守卫拒绝了。')).toBeVisible({ timeout: 30_000 });

  const toolResult = JSON.stringify(
    [...(mockLlm.requests[1]?.body.messages ?? [])].reverse().find((m) => m.role === 'tool')?.content ?? '',
  );
  expect(toolResult).toContain('another workspace; use Bash');
  expect(toolResult).not.toContain('SHOULD-NOT-RUN-LOCAL');
});

test('US-82 手动转后台：卡片按钮转换并在完成时收到通知（specs/069 FR-002 / FR-003）', async () => {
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
    const payload = JSON.stringify(req.body.messages);
    if (payload.includes('Background task completed')) {
      return { kind: 'text', text: '后台完成通知已收到。' };
    }
    const text = lastUserText(req.body.messages);
    if (text === '把远端命令转后台') {
      return {
        kind: 'tool',
        name: 'RemoteBash',
        args: {
          command: 'sleep 4; echo BG-REMOTE-DONE',
          description: 'Remote background job',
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
  await chatA.fill('textarea.input-textarea', '把远端命令转后台');
  await chatA.press('textarea.input-textarea', 'Enter');

  const card = chatA.locator('.msg-timeline-item').filter({ hasText: 'RemoteBash' }).first();
  await expect(card).toBeVisible({ timeout: 10_000 });
  const moveButton = card.locator(
    'button[title="转入后台"], button[title="Move to background"]',
  );
  await expect(moveButton).toBeVisible({ timeout: 10_000 });
  await moveButton.click();

  await expect(chatA.getByText(/Command moved to the background/)).toBeVisible({ timeout: 10_000 });
  await expect(chatA.getByText('后台完成通知已收到。')).toBeVisible({ timeout: 30_000 });

  expect(mockLlm.requests.length).toBeGreaterThanOrEqual(2);
  const messages = mockLlm.requests[1]?.body.messages ?? [];
  const contents = messages
    .map((message) => (typeof message.content === 'string' ? message.content : JSON.stringify(message.content)))
    .join('\n');
  expect(contents).toContain('Background task completed');
  expect(contents).toContain('BG-REMOTE-DONE');
  expect(contents).toContain(`Workspace: ${agentId(workspaceB)}`);
});
