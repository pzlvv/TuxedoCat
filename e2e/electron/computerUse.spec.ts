import { test, expect } from '@playwright/test';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { startMockLlm } from '../helpers/mockLlmServer';
import { launchApp, makeWorkspace, type AppHandle } from '../helpers/electronApp';
import type { MockLlm } from '../helpers/mockLlmServer';
import { CONFIG_DIR_NAME } from '../../src/config/project';

/**
 * US-83 电脑操控（`docs/features/computer-use.md` / `specs/072-computer-use/spec.md`）。
 *
 * 走 Electron 整应用 + mock LLM + 桩 MCP 服务器（`e2e/helpers/computerUseStubServer.cjs`，
 * 按同一工具集与协议应答，测试配置目录里覆盖 `mcp.json` 的 `command`），不触碰真实
 * UIA / 窗口 / 鼠标键盘。覆盖：
 * - 自动条目 / 用户改写保留与默认未启用；
 * - 菜单启停、`mcp__computer-use__*` 工具清单、`instructions` 进系统提示词；
 * - MCP 注解权限（只读不弹框、destructive 弹确认框且拒绝后不调用服务器）；
 * - elicitation 应用授权 / 系统输入授权；
 * - 图片结果进入模型请求（image_url data URL）与卡片 `[Image]`；
 * - `wait` 取消发 `notifications/cancelled` 并按取消收尾；
 * - 历史重开后卡片与图片结果一致。
 */

const STUB_SERVER = path.resolve(__dirname, '..', 'helpers', 'computerUseStubServer.cjs');
const SIDEBAR_ITEM = '#list .item[data-session-id]';

let mockLlm: MockLlm;
let app: AppHandle | null = null;
let workspaceDir: string;

test.afterEach(async () => {
  await app?.close();
  app = null;
  mockLlm?.close();
  if (workspaceDir) {
    await fs.promises.rm(workspaceDir, { recursive: true, force: true }).catch(() => undefined);
  }
});

/** 预置沙箱 home：`mcp.json` 用用户改写形态指向桩服务器（保留日志路径） */
async function prepareHomeWithStub(logPath: string): Promise<string> {
  const homeDir = await fs.promises.mkdtemp(path.join(os.tmpdir(), 'tuxedo-e2e-cu-home-'));
  const configDir = path.join(homeDir, CONFIG_DIR_NAME);
  await fs.promises.mkdir(configDir, { recursive: true });
  await fs.promises.writeFile(
    path.join(configDir, 'mcp.json'),
    JSON.stringify(
      {
        mcp: {
          'computer-use': {
            type: 'local',
            command: ['node', STUB_SERVER, logPath],
          },
        },
      },
      null,
      2,
    ),
    'utf8',
  );
  return homeDir;
}

/** 通过功能开关菜单勾选启用 `computer-use`，并等它连上（26 个工具） */
async function enableComputerUse(chatPage: Awaited<ReturnType<AppHandle['chatPage']>>): Promise<void> {
  await chatPage.locator('button[title="功能开关"]').click();
  const menu = chatPage.locator('ul.agent-mode-menu');
  await expect(menu).toBeVisible();
  await menu.getByText('MCP', { exact: true }).click({ force: true });
  const popup = chatPage.locator('.ant-dropdown-menu-submenu-popup:visible');
  await expect(popup).toBeVisible();
  await popup.getByText('computer-use', { exact: true }).click();
  await expect(popup.getByText('26 个工具')).toBeVisible({ timeout: 30_000 });
  // 关掉菜单（保留会话里的启用状态）
  await chatPage.keyboard.press('Escape');
}

/** 读取 stub 的调用日志（逐行 `call:<tool>` / `cancelled:<id>`） */
function readStubLog(logPath: string): string[] {
  if (!fs.existsSync(logPath)) return [];
  return fs
    .readFileSync(logPath, 'utf8')
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter((line) => line.length > 0);
}

/** 请求体里是否已经把该 tool 的图片结果转成 image_url data URL */
function hasImageToolResult(requests: MockLlm['requests']): boolean {
  return requests.some((request) =>
    request.body.messages.some((message) => {
      if (message.role !== 'tool' || !Array.isArray(message.content)) return false;
      return (message.content as Array<Record<string, any>>).some(
        (part) =>
          part?.type === 'image_url' &&
          typeof part?.image_url?.url === 'string' &&
          part.image_url.url.startsWith('data:image/png;base64,'),
      );
    }),
  );
}

test('US-83 电脑操控：默认未启用、启停、instructions、elicitation、图片结果、注解权限与历史重放', async () => {
  const repoRoot = process.cwd().replace(/[\\/]e2e$/, '');
  workspaceDir = await makeWorkspace({ 'README.md': '# 工作区\n' });
  mockLlm = await startMockLlm({ workspaceDir });
  const logPath = path.join(workspaceDir, 'stub-calls.log');
  const homeDir = await prepareHomeWithStub(logPath);

  let step = 0;
  mockLlm.setHandler((req) => {
    const toolMessages = req.body.messages.filter((message) => message.role === 'tool');
    if (toolMessages.length === 0) {
      return { kind: 'text', text: '电脑操控尚未启用。' };
    }
    step += 1;
    switch (step) {
      case 1:
        return { kind: 'tool', name: 'mcp__computer-use__capabilities', args: {} };
      case 2:
        return {
          kind: 'tool',
          name: 'mcp__computer-use__get_app',
          args: { selector: 'C:\\Demo\\demo.exe' },
        };
      case 3:
        return {
          kind: 'tool',
          name: 'mcp__computer-use__screenshot',
          args: { window: 'win-1' },
        };
      case 4:
        return {
          kind: 'tool',
          name: 'mcp__computer-use__click',
          args: { window: 'win-1', x: 10, y: 10 },
        };
      default:
        return { kind: 'text', text: '电脑操控流程结束。' };
    }
  });

  app = await launchApp({
    repoRoot,
    mockLlm,
    workspaceDir,
    reuseHomeDir: homeDir,
    keepHomeOnClose: true,
    agentMode: 'manual',
  });
  const chatPage = await app.chatPage({ workspaceIncludes: workspaceDir });

  // 自动条目 / 用户改写保留：宿主启动维护不覆盖用户的 command 改写
  const mcpJsonPath = path.join(homeDir, CONFIG_DIR_NAME, 'mcp.json');
  const mcpJson = JSON.parse(await fs.promises.readFile(mcpJsonPath, 'utf8')) as {
    mcp: Record<string, { command?: string[] }>;
  };
  expect(mcpJson.mcp['computer-use'].command).toEqual(['node', STUB_SERVER, logPath]);

  // 默认未启用：工具清单没有 mcp__computer-use__*，系统提示词没有服务器 instructions
  await chatPage.fill('textarea.input-textarea', '先看默认状态');
  await chatPage.press('textarea.input-textarea', 'Enter');
  await expect(chatPage.getByText('电脑操控尚未启用。').first()).toBeVisible({ timeout: 60_000 });
  const firstRequest = mockLlm.requests[0];
  const firstToolNames = (firstRequest.body.tools ?? []).map((tool) => tool.function?.name ?? '');
  expect(firstToolNames.some((name) => name.startsWith('mcp__computer-use__'))).toBe(false);
  expect(JSON.stringify(firstRequest.body.messages[0])).not.toContain('Computer use stub instructions');

  // 经既有 MCP 菜单启用：工具进入清单，服务器 instructions 进系统提示词
  await enableComputerUse(chatPage);
  step = 0;
  await chatPage.fill('textarea.input-textarea', '观察窗口');
  await chatPage.press('textarea.input-textarea', 'Enter');

  // capabilities（readOnlyHint）：不弹权限确认框，卡片出现
  await expect(chatPage.getByText('读取能力').first()).toBeVisible({ timeout: 60_000 });

  // get_app（readOnlyHint）+ elicitation 应用授权（三选一枚举）
  const consentOverlay = chatPage.locator('.user-choice-overlay');
  await expect(consentOverlay).toBeVisible({ timeout: 60_000 });
  await expect(consentOverlay).toContainText('Demo App');
  await expect(consentOverlay.getByRole('button', { name: /始终允许/ })).toBeVisible();
  await expect(consentOverlay.getByRole('button', { name: /拒绝/ })).toBeVisible();
  await consentOverlay.getByRole('button', { name: /允许（本次连接）/ }).click();

  // screenshot：卡片只显示 [Image]，图片内容块进入后续模型请求
  await expect(chatPage.getByText('截图：win-1').first()).toBeVisible({ timeout: 60_000 });
  await expect(chatPage.getByText('[Image]').first()).toBeVisible({ timeout: 60_000 });

  // click（destructiveHint）：manual 模式弹权限确认框，拒绝后不调用服务器
  const permissionOverlay = chatPage.locator('.user-choice-overlay');
  await expect(permissionOverlay).toBeVisible({ timeout: 60_000 });
  await expect(permissionOverlay).toContainText('computer-use');
  await expect(permissionOverlay).toContainText('click');
  await expect(permissionOverlay).toContainText('win-1');
  await permissionOverlay.getByRole('button', { name: /拒绝/ }).click();
  await expect(chatPage.getByText('电脑操控流程结束。').first()).toBeVisible({ timeout: 60_000 });

  // 拒绝的调用没有发到 MCP 服务器
  expect(readStubLog(logPath)).not.toContain('call:click');
  expect(readStubLog(logPath)).toContain('call:capabilities');
  expect(readStubLog(logPath)).toContain('call:screenshot');

  // 启用后的请求：工具清单含 mcp__computer-use__*，系统提示词含服务器 instructions 段
  const enabledRequest = mockLlm.requests.find((request) =>
    (request.body.tools ?? []).some((tool) =>
      (tool.function?.name ?? '').startsWith('mcp__computer-use__'),
    ),
  );
  expect(enabledRequest, '启用后应暴露 mcp__computer-use__* 工具').toBeTruthy();
  const systemPrompt = JSON.stringify(enabledRequest!.body.messages[0]);
  expect(systemPrompt).toContain('MCP Server Instructions: computer-use');
  expect(systemPrompt).toContain('Computer use stub instructions');
  // 图片结果进入模型请求（image_url data URL）
  expect(hasImageToolResult(mockLlm.requests)).toBe(true);

  // 历史重开：卡片动作摘要与 [Image] 与实时一致
  await app.close();
  app = null;
  app = await launchApp({ repoRoot, mockLlm, workspaceDir, reuseHomeDir: homeDir, agentMode: 'manual' });
  const sidebar = await app.sidebarPage();
  const item = sidebar.locator(SIDEBAR_ITEM).first();
  await expect(item).toHaveCount(1, { timeout: 30_000 });
  await item.click();
  const replayPage = await app.chatPage({ workspaceIncludes: workspaceDir });
  await expect(replayPage.getByText('读取能力').first()).toBeVisible({ timeout: 60_000 });
  await expect(replayPage.getByText('截图：win-1').first()).toBeVisible({ timeout: 60_000 });
  await expect(replayPage.getByText('[Image]').first()).toBeVisible({ timeout: 60_000 });
  await expect(replayPage.getByText('电脑操控流程结束。').first()).toBeVisible({ timeout: 60_000 });
});

test('US-83 电脑操控：系统输入授权、权限确认全文与 wait 取消', async () => {
  const repoRoot = process.cwd().replace(/[\\/]e2e$/, '');
  workspaceDir = await makeWorkspace({ 'README.md': '# 工作区\n' });
  mockLlm = await startMockLlm({ workspaceDir });
  const logPath = path.join(workspaceDir, 'stub-calls.log');
  const homeDir = await prepareHomeWithStub(logPath);

  const longText = '这是一段用于确认框展示的长文本，不截断。'.repeat(4);
  let step = 0;
  mockLlm.setHandler((req) => {
    const toolMessages = req.body.messages.filter((message) => message.role === 'tool');
    if (toolMessages.length === 0) {
      return { kind: 'tool', name: 'mcp__computer-use__type_text', args: { window: 'win-1', text: longText } };
    }
    step += 1;
    if (step === 1) {
      return { kind: 'tool', name: 'mcp__computer-use__wait', args: { ms: 5000 } };
    }
    return { kind: 'text', text: '已停止。' };
  });

  app = await launchApp({
    repoRoot,
    mockLlm,
    workspaceDir,
    reuseHomeDir: homeDir,
    agentMode: 'manual',
  });
  const chatPage = await app.chatPage({ workspaceIncludes: workspaceDir });
  await enableComputerUse(chatPage);

  await chatPage.fill('textarea.input-textarea', '输入长文本然后等待');
  await chatPage.press('textarea.input-textarea', 'Enter');

  // type_text 的权限确认框展示完整入参（纯文本、不截断）
  const permissionOverlay = chatPage.locator('.user-choice-overlay');
  await expect(permissionOverlay).toBeVisible({ timeout: 60_000 });
  await expect(permissionOverlay).toContainText('computer-use');
  await expect(permissionOverlay).toContainText('type_text');
  await expect(permissionOverlay).toContainText(longText);
  await permissionOverlay.getByRole('button', { name: /允许/ }).first().click();

  // 系统输入授权：布尔确认 elicitation
  const systemOverlay = chatPage.locator('.user-choice-overlay');
  await expect(systemOverlay).toBeVisible({ timeout: 60_000 });
  await expect(systemOverlay).toContainText('system keyboard');
  await systemOverlay.getByRole('button', { name: /^允许/ }).first().click();
  await expect(chatPage.getByText('输入：').first()).toBeVisible({ timeout: 60_000 });

  // wait 在途：中止会话 → 客户端向服务器发 notifications/cancelled，结果按取消收尾
  await expect.poll(() => readStubLog(logPath), { timeout: 30_000 }).toContain('call:wait');
  const abortButton = chatPage.locator('button[data-abort-state]');
  await expect(abortButton).toBeVisible({ timeout: 30_000 });
  await abortButton.click();
  await expect
    .poll(() => readStubLog(logPath).some((line) => line.startsWith('cancelled:')), {
      timeout: 30_000,
    })
    .toBe(true);
  await expect(chatPage.getByText('Command was interrupted').first()).toBeVisible({
    timeout: 60_000,
  });
});
