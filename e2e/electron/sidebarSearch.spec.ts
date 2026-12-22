import { test, expect, type Page, type Locator } from '@playwright/test';
import fs from 'node:fs';
import path from 'node:path';
import { startMockLlm } from '../helpers/mockLlmServer';
import { launchApp, makeWorkspace } from '../helpers/electronApp';
import type { AppHandle } from '../helpers/electronApp';
import type { MockLlm } from '../helpers/mockLlmServer';
import { CONFIG_DIR_NAME, ENV_PREFIX } from '../../src/config/project';

/**
 * US-19 / US-83 Electron 侧栏搜索（specs/070）：
 * - 输入按标题过滤 + 红色高亮 + 右侧清除按钮 + 空态；
 * - 回车按消息内容搜索：只搜用户 / 助手正文文本块（排除 thinking / tool_use / 压缩），
 *   按对话 updatedAt 从近到远异步逐个显示，每个对话最多 5 项；
 * - 点击命中打开对话并定位消息、正文关键词红色高亮（排除块不亮）；
 * - 扫描中修改输入 / 清除 / 切工作目录取消旧扫描不残留；搜索全程只读。
 */

const SLOW_SEARCH_ENV = `${ENV_PREFIX}_E2E_SLOW_SEARCH_MS`;

let mockLlm: MockLlm;
let app: AppHandle;
let workspaceDir: string;

test.beforeEach(async () => {
  const repoRoot = process.cwd().replace(/[\\/]e2e$/, '');
  workspaceDir = await makeWorkspace({});
  mockLlm = await startMockLlm({ workspaceDir });
  app = await launchApp({ repoRoot, mockLlm, workspaceDir, agentMode: 'auto' });
});

test.afterEach(async () => {
  await app.evaluateInMain(`delete process.env.${SLOW_SEARCH_ENV}`).catch(() => undefined);
  await app.close();
  mockLlm.close();
  await fs.promises.rm(workspaceDir, { recursive: true, force: true }).catch(() => undefined);
});

async function sidebar(): Promise<Page> {
  return app.sidebarPage();
}

function items(sb: Page): Locator {
  return sb.locator('#list .item');
}

function groups(sb: Page): Locator {
  return sb.locator('#list .group');
}

/** 在当前活动对话里发一条消息并等模拟 LLM 的最终回复落定（查询回到空闲） */
async function sendChat(
  text: string,
  expectedReply = `收到：${text.slice(0, 40)}`,
): Promise<void> {
  const chat = await app.chatPage();
  await chat.fill('textarea.input-textarea', text);
  await chat.press('textarea.input-textarea', 'Enter');
  await expect(chat.getByText(expectedReply).last()).toBeVisible({ timeout: 30_000 });
  await expect(chat.locator('button[title="终止"]')).toBeDisabled({ timeout: 20_000 });
}

async function newConversation(sb: Page): Promise<void> {
  await sb.locator('#newChat').click();
  const chat = await app.chatPage({ emptyState: true });
  await expect(chat.locator('textarea.input-textarea')).toBeEnabled({ timeout: 20_000 });
  // 给宿主一点处理会话登记的时间（真实用户的输入节奏）
  await new Promise((resolve) => setTimeout(resolve, 300));
}

async function startContentSearch(sb: Page, query: string): Promise<void> {
  await sb.locator('#searchInput').fill(query);
  await sb.locator('#searchInput').press('Enter');
}

async function expectRedMark(mark: Locator): Promise<void> {
  const color = await mark.first().evaluate((el) => getComputedStyle(el).color);
  const match = /rgb\((\d+),\s*(\d+),\s*(\d+)\)/.exec(color);
  expect(match, `关键词高亮应为红色系，实际 ${color}`).not.toBeNull();
  const [r, g, b] = match!.slice(1).map(Number);
  expect(r).toBeGreaterThan(150);
  expect(r).toBeGreaterThan(g * 2);
  expect(r).toBeGreaterThan(b * 2);
}

/** 递归读取沙箱里全部会话 JSONL（只读不变量断言用） */
function snapshotJsonl(): Record<string, string> {
  const root = path.join(app.homeDir, CONFIG_DIR_NAME, 'conversations');
  const out: Record<string, string> = {};
  const walk = (dir: string): void => {
    if (!fs.existsSync(dir)) return;
    for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
      const full = path.join(dir, entry.name);
      if (entry.isDirectory()) walk(full);
      else if (entry.name.endsWith('.jsonl')) out[full] = fs.readFileSync(full, 'utf8');
    }
  };
  walk(root);
  return out;
}

test('US-19 侧栏标题过滤红高亮、清除按钮与空态', async () => {
  const sb = await sidebar();
  await sendChat('独特标题会话');
  await expect(items(sb)).toHaveCount(1, { timeout: 30_000 });
  await newConversation(sb);
  await sendChat('另一个普通会话');
  await expect(items(sb)).toHaveCount(2, { timeout: 30_000 });

  const input = sb.locator('#searchInput');
  const clear = sb.locator('#searchClear');
  await expect(clear).toBeHidden();

  // 输入即时过滤标题：匹配词红色高亮 + footer 计数
  await input.fill('独特');
  await expect(items(sb)).toHaveCount(1);
  const mark = items(sb).first().locator('.title mark.search-hl');
  await expect(mark).toHaveText('独特');
  await expectRedMark(mark);
  await expect(sb.locator('#footer')).toHaveText('1 / 2 个对话');
  await expect(clear).toBeVisible();

  // 输入法组字中的回车只用于上屏，不触发内容搜索
  await input.evaluate((el) => {
    el.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', isComposing: true, bubbles: true }));
  });
  await expect(sb.locator('#list .group')).toHaveCount(0);
  await expect(items(sb)).toHaveCount(1);

  // 清除按钮：清空、恢复全量、回焦、按钮隐藏
  await clear.click();
  await expect(input).toHaveValue('');
  await expect(items(sb)).toHaveCount(2);
  await expect(sb.locator('#footer')).toHaveText('2 个对话');
  await expect(clear).toBeHidden();
  expect(await sb.evaluate(() => document.activeElement?.id)).toBe('searchInput');

  // 标题无匹配：空态文案；Esc 清空
  await input.fill('完全不存在的标题');
  await expect(sb.locator('#list .empty-title')).toHaveText('没有匹配的对话标题');
  await expect(sb.locator('#list')).toContainText('按 Enter 搜索消息内容');
  await expect(sb.locator('#footer')).toHaveText('0 / 2 个对话');
  await input.press('Escape');
  await expect(input).toHaveValue('');
  await expect(items(sb)).toHaveCount(2);

  // 空关键词按 Enter 不触发内容搜索、列表不变
  await input.press('Enter');
  await expect(sb.locator('#list .group')).toHaveCount(0);
  await expect(items(sb)).toHaveCount(2);
});

test('US-83 回车内容搜索：从近到远异步逐项、每对话 5 项上限与排除项', async () => {
  const sb = await sidebar();
  // 较旧对话 A：3 轮含关键词（用户 + 助手回显）→ 6 项命中
  await sendChat('缓存检索词 第1条');
  await expect(items(sb)).toHaveCount(1, { timeout: 30_000 });
  await sendChat('缓存检索词 第2条');
  await sendChat('缓存检索词 第3条');
  // 较新对话 B：1 轮关键词 + 1 轮大小写
  await newConversation(sb);
  await sendChat('缓存检索词 新对话');
  await sendChat('大小写 AlphaBeta 测试');
  // 最新对话 C：thinking 与 tool_use 诱饵
  await newConversation(sb);
  await sendChat('触发思考');
  await sendChat('写入文件 工具秘密.txt', '工具已执行完毕，这是最终答复。');
  await expect(items(sb)).toHaveCount(3, { timeout: 30_000 });

  await app.evaluateInMain(`process.env.${SLOW_SEARCH_ENV} = '500'`);
  await startContentSearch(sb, '缓存检索词');
  await expect(sb.locator('#footer')).toContainText('搜索中');
  await expect(sb.locator('#searchScanning')).toBeVisible();
  // 第一个命中分组出现时扫描仍在进行（搜出一个显示一个）
  await sb.waitForFunction(() => {
    const groupCount = document.querySelectorAll('#list .group').length;
    const scanning = (document.getElementById('footer')?.textContent ?? '').includes('搜索中');
    return groupCount >= 1 && scanning;
  }, undefined, { timeout: 10_000, polling: 50 });
  // 扫描尚未结束即可点击已出现的命中（不等待全部扫完）
  await groups(sb).first().locator('.hit').first().click();
  await expect(sb.locator('#footer')).toHaveText('2 个对话 · 8 项命中', { timeout: 15_000 });
  await app.evaluateInMain(`delete process.env.${SLOW_SEARCH_ENV}`);

  await expect(groups(sb)).toHaveCount(2);
  // 扫描顺序 = updatedAt 倒序：B 在 A 前（C 无命中不占组）
  await expect(groups(sb).nth(0).locator('.group-title')).toContainText('缓存检索词 新对话');
  await expect(groups(sb).nth(1).locator('.group-title')).toContainText('缓存检索词 第1条');
  await expect(groups(sb).nth(0).locator('.hit')).toHaveCount(2);
  await expect(groups(sb).nth(1).locator('.hit')).toHaveCount(5);
  await expect(groups(sb).nth(1).locator('.group-more')).toHaveText('仅显示前 5 项 · 共 6 项匹配');
  const snippetMark = groups(sb).nth(0).locator('.hit-snippet mark.search-hl').first();
  await expect(snippetMark).toBeVisible();
  await expectRedMark(snippetMark);

  // 大小写不敏感：标题不含 alphabeta，回车按正文命中 B 的用户 + 助手两条
  await startContentSearch(sb, 'alphabeta');
  await expect(sb.locator('#footer')).toHaveText('1 个对话 · 2 项命中', { timeout: 15_000 });

  // thinking 排除：C 的思考块有「先想一想。」，正文没有
  await startContentSearch(sb, '先想一想');
  await expect(sb.locator('#footer')).toHaveText('0 个对话 · 0 项命中', { timeout: 15_000 });
  await expect(groups(sb)).toHaveCount(0);
  await expect(sb.locator('#list .empty')).toContainText('没有匹配的消息内容');
  await expect(sb.locator('#list .empty')).toContainText('已排除思考过程、工具调用与已压缩内容');

  // tool_use 排除：该词只出现在 Write 工具入参内容里
  await startContentSearch(sb, '由 e2e 场景写入');
  await expect(sb.locator('#footer')).toHaveText('0 个对话 · 0 项命中', { timeout: 15_000 });
  await expect(groups(sb)).toHaveCount(0);

  // 修改输入立即回到标题过滤（结果分组清空）
  await sb.locator('#searchInput').fill('缓存');
  await expect(groups(sb)).toHaveCount(0);
  await expect(items(sb)).toHaveCount(2);
  await expect(sb.locator('#footer')).toHaveText('2 / 3 个对话');
});

test('US-83 点击命中跳转定位、正文红高亮与只读不变量', async () => {
  const sb = await sidebar();
  await sendChat('缓存跳转 第一条');
  await expect(items(sb)).toHaveCount(1, { timeout: 30_000 });
  await sendChat('缓存跳转 第二条');
  await newConversation(sb);
  await sendChat('缓存跳转 新对话');
  await expect(items(sb)).toHaveCount(2, { timeout: 30_000 });
  await newConversation(sb);
  await sendChat('先思考 定位检查');
  await expect(items(sb)).toHaveCount(3, { timeout: 30_000 });

  const beforeJsonl = snapshotJsonl();

  // 搜「先」：C 的正文与 thinking 都含「先」，结果只命中正文两块
  await startContentSearch(sb, '先');
  await expect(sb.locator('#footer')).toHaveText('1 个对话 · 2 项命中', { timeout: 15_000 });
  const groupC = groups(sb).first();
  const cSessionId = await groupC.getAttribute('data-session-id');
  expect(cSessionId).toBeTruthy();
  await expect(groupC.locator('.hit')).toHaveCount(2);
  // 点第二条命中（assistant 正文；同一 JSONL 行拆出的 thinking 节点不参与定位）
  await groupC.locator('.hit').nth(1).click();
  const chatC = await app.sessionPage(cSessionId!);
  await expect(chatC.getByText('收到：先思考 定位检查').last()).toBeVisible({ timeout: 15_000 });
  await expect(chatC.locator('mark.search-keyword-hl').first()).toBeVisible();
  await expect(chatC.locator('.thinking-content')).toContainText('先想一想。');
  await expect(chatC.locator('.thinking-content mark.search-keyword-hl')).toHaveCount(0);
  await expect(chatC.locator('.search-locate-flash')).toHaveCount(1);
  await expect(chatC.locator('.search-locate-flash')).toContainText('收到：先思考 定位检查');

  // 退出内容搜索：对话区正文高亮消失
  await sb.locator('#searchClear').click();
  await expect(items(sb)).toHaveCount(3);
  await expect(chatC.locator('mark.search-keyword-hl')).toHaveCount(0);

  // 搜「缓存跳转」：B（新）在 A（旧）前
  await startContentSearch(sb, '缓存跳转');
  await expect(sb.locator('#footer')).toHaveText('2 个对话 · 6 项命中', { timeout: 15_000 });
  await expect(groups(sb)).toHaveCount(2);
  await expect(groups(sb).nth(0).locator('.group-title')).toContainText('缓存跳转 新对话');
  const bFirstHit = groups(sb).nth(0).locator('.hit').first();
  const bMessageId = await bFirstHit.getAttribute('data-message-id');
  expect(bMessageId).toBeTruthy();

  // 点击 B 命中：打开 B 并定位，正文红色高亮
  const bSessionId = await groups(sb).nth(0).getAttribute('data-session-id');
  expect(bSessionId).toBeTruthy();
  await bFirstHit.click();
  const chatB = await app.sessionPage(bSessionId!);
  await expect(chatB.getByText('缓存跳转 新对话').first()).toBeVisible({ timeout: 15_000 });
  await expect(chatB.locator('mark.search-keyword-hl').first()).toBeVisible();
  await expectRedMark(chatB.locator('mark.search-keyword-hl').first());
  await expect(chatB.locator('.search-locate-flash')).toHaveCount(1);

  // 连续点击 A → B：最后一次点击为准，最终活动视图停在 B 的命中消息
  await groups(sb).nth(1).locator('.hit').first().click();
  await groups(sb).nth(0).locator('.hit').first().click();
  const chatFinal = await app.sessionPage(bSessionId!);
  const activeAfterRapid = await app.chatPage();
  expect(
    await activeAfterRapid.evaluate(() => (window as unknown as { __currentSessionId?: string }).__currentSessionId),
  ).toBe(bSessionId);
  await expect(chatFinal.getByText('缓存跳转 新对话').first()).toBeVisible({ timeout: 15_000 });
  await expect(chatFinal.locator('.search-locate-flash')).toHaveCount(1);
  await expect(chatFinal.locator('.search-locate-flash')).toContainText('缓存跳转 新对话');

  // 只读：搜索与跳转前后全部会话 JSONL 字节不变
  expect(snapshotJsonl()).toEqual(beforeJsonl);

  // 目标消息不存在（模拟会话变化后节点消失）：打开对话并提示，不假装定位成功
  await chatFinal.evaluate((messageId) => {
    document.querySelectorAll(`[data-node-id="${messageId}"]`).forEach((el) => el.remove());
  }, bMessageId!);
  await groups(sb).nth(0).locator('.hit').first().click();
  await expect(chatFinal.getByText('目标消息已不存在')).toBeVisible({ timeout: 10_000 });
});

test('US-83 扫描中修改输入 / 清除 / 切换工作目录取消且无迟到结果', async () => {
  const sb = await sidebar();
  await sendChat('取消检索 第一条');
  await expect(items(sb)).toHaveCount(1, { timeout: 30_000 });
  await newConversation(sb);
  await sendChat('取消检索 第二条');
  await expect(items(sb)).toHaveCount(2, { timeout: 30_000 });

  await app.evaluateInMain(`process.env.${SLOW_SEARCH_ENV} = '350'`);

  // 1) 修改输入：取消扫描并回到标题过滤
  await startContentSearch(sb, '取消检索');
  await expect(sb.locator('#footer')).toContainText('搜索中');
  await sb.locator('#searchInput').fill('完全不存在');
  await expect(sb.locator('#list .empty-title')).toHaveText('没有匹配的对话标题');
  await sb.waitForTimeout(1400);
  await expect(groups(sb)).toHaveCount(0);
  await expect(sb.locator('#footer')).toHaveText('0 / 2 个对话');

  // 2) 清除按钮：中途取消，恢复全量列表
  await sb.locator('#searchInput').fill('取消检索');
  await sb.locator('#searchInput').press('Enter');
  await expect(sb.locator('#footer')).toContainText('搜索中');
  await sb.locator('#searchClear').click();
  await expect(items(sb)).toHaveCount(2);
  await sb.waitForTimeout(1200);
  await expect(groups(sb)).toHaveCount(0);
  await expect(sb.locator('#footer')).toHaveText('2 个对话');

  // 3) 切换活动工作目录：取消旧目录扫描、清空搜索框、不留迟到结果
  const secondDir = await makeWorkspace({}, `e2e-search-ws-${Date.now()}`);
  try {
    await sb.evaluate((dir) => {
      (window as unknown as { sidebarAPI?: { addWorkspaces: (p: string[]) => void } })
        .sidebarAPI!.addWorkspaces([dir as string]);
    }, secondDir);
    await expect(sb.locator('#list')).toContainText('暂无对话', { timeout: 30_000 });

    // 切回原工作区并恢复列表
    await sb.evaluate((wsPath) => {
      const w = window as unknown as {
        sidebarAPI?: {
          getWorkspaces: () => Promise<{ workspaces: Array<{ id: string; path: string }> }>;
          openWorkspace: (id: string) => void;
        };
      };
      void w.sidebarAPI!.getWorkspaces().then((state) => {
        const target = state.workspaces.find((item) => item.path === (wsPath as string));
        if (target) w.sidebarAPI!.openWorkspace(target.id);
      });
    }, app.workspaceDir);
    await expect(items(sb)).toHaveCount(2, { timeout: 30_000 });

    await startContentSearch(sb, '取消检索');
    await expect(sb.locator('#footer')).toContainText('搜索中');
    await sb.evaluate((dir) => {
      const w = window as unknown as {
        sidebarAPI?: {
          getWorkspaces: () => Promise<{ workspaces: Array<{ id: string; path: string }> }>;
          openWorkspace: (id: string) => void;
        };
      };
      void w.sidebarAPI!.getWorkspaces().then((state) => {
        const target = state.workspaces.find((item) => item.path === (dir as string));
        if (target) w.sidebarAPI!.openWorkspace(target.id);
      });
    }, secondDir);
    await expect(sb.locator('#searchInput')).toHaveValue('');
    await expect(sb.locator('#list')).toContainText('暂无对话', { timeout: 30_000 });
    await sb.waitForTimeout(1200);
    await expect(groups(sb)).toHaveCount(0);
    await expect(sb.locator('#footer')).not.toContainText('项命中');
  } finally {
    await app.evaluateInMain(`delete process.env.${SLOW_SEARCH_ENV}`).catch(() => undefined);
    await fs.promises.rm(secondDir, { recursive: true, force: true }).catch(() => undefined);
  }
});
