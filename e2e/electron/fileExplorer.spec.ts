import { test, expect, type Page } from '@playwright/test';
import fs from 'node:fs';
import path from 'node:path';
import { execFile as execFileCb } from 'node:child_process';
import { promisify } from 'node:util';
import { pathToFileURL } from 'node:url';
import { startMockLlm } from '../helpers/mockLlmServer';
import { launchApp, makeWorkspace, waitForMessageBox, clickMessageBoxButton, messageBoxText, mainEval } from '../helpers/electronApp';
import type { AppHandle } from '../helpers/electronApp';
import type { MockLlm } from '../helpers/mockLlmServer';

const execFile = promisify(execFileCb);

/**
 * US-42 侧栏文件浏览器（折叠 / 展开 50% / 懒加载树 / 刷新 / 跟随活动工作目录）
 * US-43 文件多选与右键菜单（复制完整 / 相对路径、删除确认）
 * US-44 侧栏宽度拖拽（右缘手柄、持久化、双击恢复默认）
 *
 * 驱动的是 Electron 原生侧栏（dist/sidebar），文件树数据来自主进程真实读盘，
 * 删除确认经自绘消息框窗口驱动（waitForMessageBox / clickMessageBoxButton）、复制经主进程剪贴板桩。
 */
const SECTION = '#filesSection';
const TREE = '#filesTree';
const FILE_ROWS = `${TREE} .file-row[data-path]`;
const SELECTED_ROWS = `${TREE} .file-row.selected`;

/** 固定文件集：assets/src 两个目录在前（目录优先排序），notes.txt < readme.md */
const WORKSPACE_FILES: Record<string, string> = {
  'assets/logo.svg': '<svg/>',
  'readme.md': '# demo',
  'notes.txt': 'hello',
  'src/index.ts': 'export const a = 1;',
  'src/app/main.ts': 'export {};',
};

let mockLlm: MockLlm;
let app: AppHandle;
let workspaceDir: string;

test.beforeEach(async () => {
  const repoRoot = process.cwd().replace(/[\\/]e2e$/, '');
  workspaceDir = await makeWorkspace(WORKSPACE_FILES);
  mockLlm = await startMockLlm({ workspaceDir });
  app = await launchApp({ repoRoot, mockLlm, workspaceDir });
});

test.afterEach(async () => {
  await app.close();
  mockLlm.close();
  await fs.promises.rm(workspaceDir, { recursive: true, force: true }).catch(() => undefined);
});

async function sidebar(): Promise<Page> {
  return app.sidebarPage();
}

/** 展开文件分区并等根目录条目渲染完成 */
async function expandFiles(sb: Page): Promise<void> {
  await expect(sb.locator(SECTION)).toBeVisible();
  await sb.locator('#filesHeader').click();
  await expect(sb.locator(`${FILE_ROWS}[data-path="src"]`)).toBeVisible({ timeout: 15_000 });
}

/** 按路径切换活动工作区（走主进程 openWorkspace，与侧栏点击工作区同一路径） */
async function openWorkspaceByPath(sb: Page, wsPath: string): Promise<void> {
  await sb.evaluate(async (p) => {
    const w = window as unknown as {
      sidebarAPI?: {
        getWorkspaces: () => Promise<{ workspaces: Array<{ id: string; path: string }> }>;
        openWorkspace: (id: string) => void;
      };
    };
    const state = await w.sidebarAPI!.getWorkspaces();
    const target = state.workspaces.find((t) => t.path === (p as string));
    if (target) w.sidebarAPI!.openWorkspace(target.id);
  }, wsPath);
}

/** 替换主进程剪贴板，记录 writeText 调用（原生剪贴板内容无法直接断言） */
async function stubClipboard(): Promise<void> {
  const injected = await mainEval<string>(app, `(function(){try{
    const e = process.mainModule ? process.mainModule.require('electron') : require('electron');
    globalThis.__clipboardWrites = [];
    e.clipboard.writeText = (text) => { globalThis.__clipboardWrites.push(String(text)); return true; };
    return 'ok';
  } catch (err) { return 'ERR ' + err.message; }})()`);
  if (injected !== 'ok') throw new Error(`剪贴板注入失败：${injected}`);
}

async function clipboardWrites(): Promise<string[]> {
  return JSON.parse(
    await mainEval<string>(app, 'JSON.stringify(globalThis.__clipboardWrites)'),
  ) as string[];
}

test('US-42 文件分区默认折叠，展开占侧栏 50% 高度并按目录优先列出内容', async () => {
  const sb = await sidebar();
  await expect(sb.locator(SECTION)).toBeVisible();
  // 默认折叠：只有分区条，树不可见
  await expect(sb.locator(`${SECTION}.expanded`)).toHaveCount(0);
  await expect(sb.locator(TREE)).not.toBeVisible();
  const collapsed = await sb.locator(SECTION).boundingBox();
  expect(collapsed).not.toBeNull();
  expect(collapsed!.height).toBeLessThan(40);

  await sb.locator('#filesHeader').click();
  await expect(sb.locator(`${SECTION}.expanded`)).toHaveCount(1);
  // 展开后占侧栏一半高度（±2% 容差）
  const ratio = expect.poll(async () => {
    const box = await sb.locator(SECTION).boundingBox();
    const body = await sb.evaluate(() => document.body.clientHeight);
    return box && body ? box.height / body : 0;
  }, { timeout: 5_000 });
  await ratio.toBeGreaterThan(0.48);
  await ratio.toBeLessThan(0.52);

  // 目录在前、同类按名称排序（US-42 验收 2）
  const paths = await sb.locator(FILE_ROWS).evaluateAll(
    (els) => els.map((el) => el.getAttribute('data-path')),
  );
  expect(paths).toEqual(['assets', 'src', 'notes.txt', 'readme.md']);
});

test('US-42 目录懒加载逐层展开，刷新按钮能看到外部新建的文件', async () => {
  const sb = await sidebar();
  await expandFiles(sb);

  // 懒加载：未展开的目录不产生子条目
  await expect(sb.locator(`${FILE_ROWS}[data-path="src/index.ts"]`)).toHaveCount(0);

  await sb.locator(`${FILE_ROWS}[data-path="src"] .file-chevron`).click();
  await expect(sb.locator(`${FILE_ROWS}[data-path="src/index.ts"]`)).toBeVisible();
  await expect(sb.locator(`${FILE_ROWS}[data-path="src/app"]`)).toBeVisible();
  await sb.locator(`${FILE_ROWS}[data-path="src/app"] .file-chevron`).click();
  await expect(sb.locator(`${FILE_ROWS}[data-path="src/app/main.ts"]`)).toBeVisible();

  // 外部新建文件 → 刷新 → 树出现新条目
  await fs.promises.writeFile(path.join(workspaceDir, 'fresh-file.txt'), 'new', 'utf8');
  await sb.locator('#filesRefresh').click();
  await expect(sb.locator(`${FILE_ROWS}[data-path="fresh-file.txt"]`)).toBeVisible({ timeout: 15_000 });
});

test('US-42 文件树状态按工作区独立：切换标签页不清空、不失效，切回原样保留', async () => {
  const sb = await sidebar();
  await expandFiles(sb);

  // A：展开 src 目录（单击展开）
  await sb.locator(`${FILE_ROWS}[data-path="src"]`).click();
  await expect(sb.locator(`${FILE_ROWS}[data-path="src/index.ts"]`)).toBeVisible();

  // 添加第二个工作区（自动激活）：折叠状态按工作区记忆，B 是折叠的
  const dir2 = await makeWorkspace({ 'only-in-b.txt': 'B' }, 'e2e-ws-files-b');
  try {
    await sb.evaluate((p) =>
      (window as unknown as { sidebarAPI?: { addWorkspaces: (paths: string[]) => void } })
        .sidebarAPI!.addWorkspaces([p as string]), dir2);
    await expect(sb.locator(`${SECTION}.expanded`)).toHaveCount(0, { timeout: 15_000 });

    // 展开 B：只看到 B 的内容（A 的树缓存不会串进来）
    await sb.locator('#filesHeader').click();
    await expect(sb.locator(`${FILE_ROWS}[data-path="only-in-b.txt"]`)).toBeVisible({ timeout: 15_000 });

    // 切回 A：分区仍是展开的（各自记忆），src 仍展开、条目原样保留（树没被重置 / 失效）
    await sb.evaluate(async (wsPath) => {
      const w = window as unknown as {
        sidebarAPI?: {
          getWorkspaces: () => Promise<{ workspaces: Array<{ id: string; path: string }> }>;
          openWorkspace: (id: string) => void;
        };
      };
      const state = await w.sidebarAPI!.getWorkspaces();
      const target = state.workspaces.find((t) => t.path === (wsPath as string));
      if (target) w.sidebarAPI!.openWorkspace(target.id);
    }, app.workspaceDir);
    await expect(sb.locator(`${FILE_ROWS}[data-path="src/index.ts"]`)).toBeVisible({ timeout: 15_000 });
    await expect(sb.locator(`${FILE_ROWS}[data-path="readme.md"]`)).toBeVisible();
  } finally {
    await fs.promises.rm(dir2, { recursive: true, force: true }).catch(() => undefined);
  }
});

test('US-42 折叠态下树 DOM 被清空后，再次展开仍显示缓存内容（无需手动刷新）', async () => {
  const sb = await sidebar();
  await expandFiles(sb);

  // A 折叠：此后任何一次 renderFiles（折叠态不渲染，会把树 DOM 清空）都会抹掉 A 的树
  await sb.locator('#filesHeader').click();
  await expect(sb.locator(`${SECTION}.expanded`)).toHaveCount(0);

  const dir2 = await makeWorkspace({ 'only-in-b.txt': 'B' }, 'e2e-ws-files-c');
  try {
    // 添加 B（自动激活、默认折叠）→ 折叠态 renderFiles 清空 A 的树 DOM
    await sb.evaluate((p) =>
      (window as unknown as { sidebarAPI?: { addWorkspaces: (paths: string[]) => void } })
        .sidebarAPI!.addWorkspaces([p as string]), dir2);
    // 展开 B 并等它渲染：DOM 变成 B 的条目，用于确认随后「切回 A」确实发生了
    await sb.locator('#filesHeader').click();
    await expect(sb.locator(`${FILE_ROWS}[data-path="only-in-b.txt"]`)).toBeVisible({ timeout: 15_000 });

    // 切回 A（仍折叠）：renderFiles 把 DOM 清空 → 条目归零即「切回已生效」的信号
    await openWorkspaceByPath(sb, app.workspaceDir);
    await expect(sb.locator(FILE_ROWS)).toHaveCount(0, { timeout: 15_000 });
    await expect(sb.locator(`${SECTION}.expanded`)).toHaveCount(0);

    // 展开 A：命中缓存也必须重画，不能停在空树
    await sb.locator('#filesHeader').click();
    await expect(sb.locator(`${FILE_ROWS}[data-path="readme.md"]`)).toBeVisible({ timeout: 15_000 });
    await expect(sb.locator(`${FILE_ROWS}[data-path="src"]`)).toBeVisible();
  } finally {
    await fs.promises.rm(dir2, { recursive: true, force: true }).catch(() => undefined);
  }
});

test('US-43 右键菜单复制完整/相对路径，多选复制拼接多行', async () => {
  const sb = await sidebar();
  await expandFiles(sb);
  await stubClipboard();

  const readmeRow = sb.locator(`${FILE_ROWS}[data-path="readme.md"]`);
  await readmeRow.click({ button: 'right' });
  const menu = sb.locator('.files-context-menu');
  await expect(menu).toBeVisible();
  await expect(menu.locator('[data-menu="reveal"]')).toContainText('在文件资源管理器中打开');

  // 复制完整路径：工作目录内的绝对路径（原生分隔符）
  await menu.locator('[data-menu="copy-full"]').click();
  await expect.poll(() => clipboardWrites(), { timeout: 5_000 }).toHaveLength(1);
  expect((await clipboardWrites())[0]).toBe(path.join(workspaceDir, 'readme.md'));

  // 复制相对路径：相对工作目录根
  await readmeRow.click({ button: 'right' });
  await sb.locator('[data-menu="copy-rel"]').click();
  await expect.poll(() => clipboardWrites(), { timeout: 5_000 }).toHaveLength(2);
  expect((await clipboardWrites())[1]).toBe('readme.md');

  // Ctrl+点击多选后复制：全部选中项按换行拼接
  await sb.locator(`${FILE_ROWS}[data-path="notes.txt"]`).click({ modifiers: ['Control'] });
  await expect(sb.locator(SELECTED_ROWS)).toHaveCount(2);
  await readmeRow.click({ button: 'right' });
  await sb.locator('[data-menu="copy-full"]').click();
  await expect.poll(() => clipboardWrites(), { timeout: 5_000 }).toHaveLength(3);
  expect((await clipboardWrites())[2]).toBe(
    [path.join(workspaceDir, 'readme.md'), path.join(workspaceDir, 'notes.txt')].join('\n'),
  );
});

test('US-42 目录单击即展开 / 折叠，文件单击只选中', async () => {
  const sb = await sidebar();
  await expandFiles(sb);
  const rows = sb.locator(FILE_ROWS);

  // 单击目录：展开 + 选中（US-42 验收 2：单展开，不要双击）
  await rows.nth(1).click();
  await expect(sb.locator(`${FILE_ROWS}[data-path="src/index.ts"]`)).toBeVisible();
  await expect(sb.locator(`${SELECTED_ROWS}[data-path="src"]`)).toHaveCount(1);

  // 再单击：折叠，子条目消失
  await rows.nth(1).click();
  await expect(sb.locator(`${FILE_ROWS}[data-path="src/index.ts"]`)).toHaveCount(0);

  // 单击文件：只选中，不改变树结构
  await rows.nth(3).click();
  await expect(sb.locator(`${SELECTED_ROWS}[data-path="readme.md"]`)).toHaveCount(1);
  await expect(sb.locator(`${FILE_ROWS}`)).toHaveCount(4);
});

test('US-43 点击/Ctrl/Shift 多选与 Esc 清空', async () => {
  const sb = await sidebar();
  await expandFiles(sb);
  const rows = sb.locator(FILE_ROWS);

  // 点击文件选中；Shift+点击另一端取连续段（Ctrl / Shift 多选不触发目录展开）
  await rows.nth(3).click();
  await rows.nth(0).click({ modifiers: ['Shift'] });
  await expect(sb.locator(SELECTED_ROWS)).toHaveCount(4);

  // Ctrl+点击已选中项 = 取消该项
  await rows.nth(3).click({ modifiers: ['Control'] });
  await expect(sb.locator(SELECTED_ROWS)).toHaveCount(3);

  // Ctrl+A 全选可见项；Esc 清空（焦点在树上，点击行时已移入）
  await sb.keyboard.press('Control+a');
  await expect(sb.locator(SELECTED_ROWS)).toHaveCount(4);
  await sb.keyboard.press('Escape');
  await expect(sb.locator(SELECTED_ROWS)).toHaveCount(0);
});

test('US-43 在文件资源管理器中打开只作用于右键项（主进程收到该项的绝对路径）', async () => {
  const sb = await sidebar();
  await expandFiles(sb);
  // 桩掉 shell.showItemInFolder：验证调用链路与参数，不真的弹资源管理器窗口
  const injected = await mainEval<string>(app, `(function(){try{
    const e = process.mainModule ? process.mainModule.require('electron') : require('electron');
    globalThis.__revealCalls = [];
    e.shell.showItemInFolder = (p) => { globalThis.__revealCalls.push(String(p)); return true; };
    return 'ok';
  } catch (err) { return 'ERR ' + err.message; }})()`);
  if (injected !== 'ok') throw new Error(`showItemInFolder 注入失败：${injected}`);

  // 多选两项后右键其中一项：reveal 只作用于右键项，不吃选中集合
  await sb.locator(`${FILE_ROWS}[data-path="notes.txt"]`).click();
  await sb.locator(`${FILE_ROWS}[data-path="readme.md"]`).click({ modifiers: ['Control'] });
  await sb.locator(`${FILE_ROWS}[data-path="notes.txt"]`).click({ button: 'right' });
  await sb.locator('[data-menu="reveal"]').click();
  await expect.poll(async () => {
    const raw = await mainEval<string>(app, 'JSON.stringify(globalThis.__revealCalls)');
    return JSON.parse(raw) as string[];
  }, { timeout: 5_000 }).toEqual([path.join(workspaceDir, 'notes.txt')]);
});

test('US-43 删除需自绘确认：取消不动，确认后移入回收站并刷新（Delete 键入口）', async () => {
  const sb = await sidebar();
  await expandFiles(sb);

  // 选中两项后按 Delete：先弹自绘确认框，默认按钮是「取消」
  await sb.locator(`${FILE_ROWS}[data-path="notes.txt"]`).click();
  await sb.locator(`${FILE_ROWS}[data-path="readme.md"]`).click({ modifiers: ['Control'] });
  await expect(sb.locator(SELECTED_ROWS)).toHaveCount(2);
  await sb.keyboard.press('Delete');
  const box = await waitForMessageBox(app);
  const call = await messageBoxText(box);
  expect(call.buttons).toEqual(['移入回收站', '取消']);
  expect(call.message).toBe('要删除选中的 2 项吗？');

  // 取消：文件仍在，树不变
  await clickMessageBoxButton(box, 1);
  await expect(sb.locator(`${FILE_ROWS}[data-path="notes.txt"]`)).toBeVisible();
  await expect(sb.locator(`${FILE_ROWS}[data-path="readme.md"]`)).toBeVisible();
  expect(fs.existsSync(path.join(workspaceDir, 'notes.txt'))).toBe(true);
  expect(fs.existsSync(path.join(workspaceDir, 'readme.md'))).toBe(true);

  // 确认（按钮 0「移入回收站」）：文件移出工作目录，树自动刷新后条目消失
  await sb.keyboard.press('Delete');
  const box2 = await waitForMessageBox(app);
  await clickMessageBoxButton(box2, 0);
  await expect(sb.locator(`${FILE_ROWS}[data-path="notes.txt"]`)).toHaveCount(0, { timeout: 15_000 });
  await expect(sb.locator(`${FILE_ROWS}[data-path="readme.md"]`)).toHaveCount(0, { timeout: 15_000 });
  await expect.poll(
    () => fs.existsSync(path.join(workspaceDir, 'notes.txt'))
      || fs.existsSync(path.join(workspaceDir, 'readme.md')),
    { timeout: 15_000 },
  ).toBe(false);
});

test('US-42 双击文件行打开：文本进 Monaco（与 Edit 预览同效果）', async () => {
  const sb = await sidebar();
  await expandFiles(sb);

  // 文本（.txt / 代码等）进 Monaco；Markdown 走内置预览窗口（下一条用例）
  await sb.locator(`${FILE_ROWS}[data-path="notes.txt"]`).dblclick();
  // 用 index.html 精确匹配：markdown.html 与查看器同一 dist/monaco 目录，
  // 「monaco」会把两种页面都命中
  const monacoPage = await app.waitForPage('monaco/index.html', 20_000);
  await expect(monacoPage.locator('.monaco-editor')).toBeVisible({ timeout: 20_000 });
});

test('US-42 双击 Markdown 文件行：进内置 Markdown 预览窗口（fileOpen 的 .md 分流）', async () => {
  const sb = await sidebar();
  await expandFiles(sb);

  // .md / .markdown 不进 Monaco：openLocalWorkspaceFile 把它分给渲染后的只读
  // 预览窗口（dist/monaco/markdown.html，与 Monaco 查看器同一 vite 工程）
  await sb.locator(`${FILE_ROWS}[data-path="readme.md"]`).dblclick();
  const previewPage = await app.waitForPage('monaco/markdown.html', 20_000);
  await expect(previewPage.locator('article.markdown-body h1')).toHaveText('demo', { timeout: 20_000 });
});

test('US-42 双击文件行打开：目录净效果仍是展开（双击不翻转）', async () => {
  const sb = await sidebar();
  await expandFiles(sb);

  // 双击目录 = 两次单击但第二下被忽略：src 保持展开、子条目在
  await sb.locator(`${FILE_ROWS}[data-path="src"]`).dblclick();
  await expect(sb.locator(`${FILE_ROWS}[data-path="src/index.ts"]`)).toBeVisible();
});

test('US-42 双击文件行打开：图片进内置查看器，二进制调系统应用', async () => {
  // 1x1 PNG（真实字节，能被 <img> 解码）+ 含 NUL 字节的未知扩展名（嗅探判二进制）
  const png = Buffer.from(
    'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==',
    'base64',
  );
  await fs.promises.writeFile(path.join(workspaceDir, 'pic.png'), png);
  await fs.promises.writeFile(path.join(workspaceDir, 'payload.bin'), Buffer.from([0x00, 0x01, 0x02, 0xff]));
  const sb = await sidebar();
  await expandFiles(sb);

  // 图片 → 内置图片查看器窗口（dist/imageViewer）
  await sb.locator(`${FILE_ROWS}[data-path="pic.png"]`).dblclick();
  const viewerPage = await app.waitForPage('imageViewer', 20_000);
  await expect(viewerPage.locator('#image')).toBeVisible({ timeout: 20_000 });

  // 滚轮缩放：向上滚一档 → 110%（1x1 像素图初始就是 100%，缩放角标同步显示）
  await viewerPage.mouse.move(450, 350);
  await viewerPage.mouse.wheel(0, -120);
  await expect(viewerPage.locator('#badge')).toHaveText('110%', { timeout: 5_000 });

  // 二进制 → shell.openPath（桩掉：验证调用链路与参数，不真的拉起系统应用）
  const injected = await mainEval<string>(app, `(function(){try{
    const e = process.mainModule ? process.mainModule.require('electron') : require('electron');
    globalThis.__openPathCalls = [];
    e.shell.openPath = async (p) => { globalThis.__openPathCalls.push(String(p)); return ''; };
    return 'ok';
  } catch (err) { return 'ERR ' + err.message; }})()`);
  if (injected !== 'ok') throw new Error(`openPath 注入失败：${injected}`);
  await sb.locator(`${FILE_ROWS}[data-path="payload.bin"]`).dblclick();
  await expect.poll(async () => {
    const raw = await mainEval<string>(app, 'JSON.stringify(globalThis.__openPathCalls)');
    return JSON.parse(raw) as string[];
  }, { timeout: 10_000 }).toEqual([path.join(workspaceDir, 'payload.bin')]);
});

/** 把主进程的 shell.openExternal 换成记录器（验证「交系统浏览器」的地址，不真的拉起浏览器） */
async function stubOpenExternal(): Promise<void> {
  const injected = await mainEval<string>(app, `(function(){try{
    const e = process.mainModule ? process.mainModule.require('electron') : require('electron');
    globalThis.__openExternalCalls = [];
    e.shell.openExternal = async (u) => { globalThis.__openExternalCalls.push(String(u)); };
    return 'ok';
  } catch (err) { return 'ERR ' + err.message; }})()`);
  if (injected !== 'ok') throw new Error(`openExternal 注入失败：${injected}`);
}

async function openExternalCalls(): Promise<string[]> {
  return JSON.parse(
    await mainEval<string>(app, 'JSON.stringify(globalThis.__openExternalCalls)'),
  ) as string[];
}

test('US-42 specs/071 文件视图双击 HTML 交系统浏览器（真实路径 file://，不落临时文件）', async () => {
  const htmlPath = path.join(workspaceDir, 'page.html');
  await fs.promises.writeFile(htmlPath, '<!doctype html><link rel="stylesheet" href="./style.css"><h1>hello</h1>', 'utf8');
  const sb = await sidebar();
  await expandFiles(sb);
  await stubOpenExternal();

  await sb.locator(`${FILE_ROWS}[data-path="page.html"]`).dblclick();
  await expect.poll(openExternalCalls, { timeout: 15_000 }).toEqual([pathToFileURL(htmlPath).href]);
  // 不进内置查看器：没有 monaco 窗口被打开
  expect(app.context.pages().some((p) => p.url().includes('monaco/'))).toBe(false);
});

test('US-42 specs/071 差异视图双击 HTML 仍进内置查看器（保留变更对比，不拉起浏览器）', async () => {
  await initGitRepo();
  const htmlPath = path.join(workspaceDir, 'page.html');
  await fs.promises.writeFile(htmlPath, '<h1>v1</h1>\n', 'utf8');
  await gitExec(workspaceDir, 'add', '-A');
  await gitExec(workspaceDir, 'commit', '-q', '-m', 'html base');
  await fs.promises.writeFile(htmlPath, '<h1>v2</h1>\n', 'utf8');

  const sb = await sidebar();
  await expandFiles(sb);
  await stubOpenExternal();
  await sb.locator('#filesModeSwitch .files-mode-seg[data-mode="changes"]').click();
  const row = sb.locator(`${FILE_ROWS}[data-path="page.html"]`);
  await expect(row).toBeVisible({ timeout: 15_000 });
  await row.dblclick();

  const page = await app.waitForPage('monaco/index.html', 20_000);
  await expect(page.locator('.monaco-diff-editor')).toBeVisible({ timeout: 20_000 });
  expect(await openExternalCalls()).toEqual([]);
});

test('US-42 specs/071 文件视图双击 HTML 失败：不拉起浏览器，弹「无法打开」提示框', async () => {
  const htmlPath = path.join(workspaceDir, 'gone.html');
  await fs.promises.writeFile(htmlPath, '<h1>gone</h1>', 'utf8');
  const sb = await sidebar();
  await expandFiles(sb);
  await expect(sb.locator(`${FILE_ROWS}[data-path="gone.html"]`)).toBeVisible();
  await stubOpenExternal();

  // 树已列出、文件在打开前被外部删除 → 主进程统计失败，走侧栏打开失败通道
  await fs.promises.rm(htmlPath);
  await sb.locator(`${FILE_ROWS}[data-path="gone.html"]`).dblclick();
  const box = await waitForMessageBox(app);
  const text = await messageBoxText(box);
  expect(text.message).toContain('gone.html');
  expect(text.detail).toContain('ENOENT');
  await clickMessageBoxButton(box, 0);
  expect(await openExternalCalls()).toEqual([]);
});

test('US-44 拖拽侧栏右缘改宽度并持久化，双击恢复默认', async () => {
  const sb = await sidebar();
  await expect(sb.locator('#resizeHandle')).toBeAttached();
  const width = () => sb.evaluate(() => window.innerWidth);
  // 默认 280（无持久化记录）
  await expect.poll(width, { timeout: 5_000 }).toBe(280);

  // 合成指针序列驱动拖拽（277 → 397：280 + 120 = 400）。pointer capture 对合成
  // pointer 不可用，拖拽逻辑挂在 window 级监听上照常工作；主进程按 IPC 夹取后应用
  await sb.evaluate(() => {
    const fire = (target: EventTarget, type: string, x: number): void => {
      target.dispatchEvent(new PointerEvent(type, {
        bubbles: true, cancelable: true, clientX: x, pointerId: 7, button: 0,
      }));
    };
    fire(document.getElementById('resizeHandle')!, 'pointerdown', 277);
    fire(window, 'pointermove', 397);
    fire(window, 'pointerup', 397);
  });
  await expect.poll(width, { timeout: 5_000 }).toBe(400);

  // 松手（final: true）落盘：workspace-state.json 记下 400（文件可能尚未创建，读不到按未落盘重试）
  const persistedWidth = async (): Promise<number | undefined> => {
    try {
      const raw = await fs.promises.readFile(app.stateFile, 'utf-8');
      return (JSON.parse(raw) as { sidebarWidth?: number }).sidebarWidth;
    } catch {
      return undefined;
    }
  };
  await expect.poll(persistedWidth, { timeout: 5_000 }).toBe(400);

  // 双击手柄恢复默认宽度，同样落盘
  await sb.locator('#resizeHandle').dblclick();
  await expect.poll(width, { timeout: 5_000 }).toBe(280);
  await expect.poll(persistedWidth, { timeout: 5_000 }).toBe(280);
});

/**
 * specs/006 FR-002：右缘手柄与对话列表滚动条分居。
 *
 * 手柄吸附侧栏右缘、占据最右侧一条竖带；对话列表（含其滚动条）在该竖带左侧结束，
 * 于是「拖滚动条」与「拖宽度」落在互不重叠的两条带上（US-44 验收 1 的补充）。
 */
test('US-44 右缘手柄与对话列表滚动条分居（滚动条不再压在手柄下）', async () => {
  const sb = await sidebar();
  await expect(sb.locator('#resizeHandle')).toBeAttached();
  const geom = await sb.evaluate(() => {
    const list = document.getElementById('list')!;
    const handle = document.getElementById('resizeHandle')!;
    const listRect = list.getBoundingClientRect();
    const handleRect = handle.getBoundingClientRect();
    return {
      listRight: listRect.right,
      handleLeft: handleRect.left,
      handleWidth: handleRect.width,
      viewportWidth: window.innerWidth,
      listOverflowY: getComputedStyle(list).overflowY,
    };
  });
  // 手柄吸附右缘（right: 0）
  expect(Math.abs(geom.handleLeft + geom.handleWidth - geom.viewportWidth)).toBeLessThanOrEqual(1);
  // 列表右缘（滚动条所在处）不进入手柄竖带
  expect(geom.listRight).toBeLessThanOrEqual(geom.handleLeft + 0.5);
  expect(geom.listOverflowY).toBe('auto');
});

/**
 * specs/006 FR-004：切换工作区标签页时文件分区不做过渡。
 *
 * 过渡 / 淡入只挂在用户点击路径上的 `.files-anim`；因切换活动工作区导致的状态变化
 * 直接生效（每个工作区各自记忆展开态，切过去时不该再演一遍动画）。
 */
test('US-42 切换工作区标签页时文件分区不做过渡动画', async () => {
  const sb = await sidebar();
  await expect(sb.locator(SECTION)).toBeVisible();

  // 用户点击展开：临时挂 .files-anim，过渡 / 淡入生效
  await sb.locator('#filesHeader').click();
  const onExpand = await sb.evaluate((sel) => {
    const el = document.querySelector(sel) as HTMLElement;
    return {
      hasAnim: el.classList.contains('files-anim'),
      duration: getComputedStyle(el).transitionDuration,
    };
  }, SECTION);
  expect(onExpand.hasAnim).toBe(true);
  expect(onExpand.duration).not.toBe('0s');
  await expect(sb.locator(`${FILE_ROWS}[data-path="src"]`)).toBeVisible({ timeout: 15_000 });
  // 动画播完即摘掉标记，切换工作区时不会带上过渡属性
  await expect(sb.locator(`${SECTION}.files-anim`)).toHaveCount(0, { timeout: 5_000 });

  // 添加第二个工作区（自动激活、默认折叠）：切过去时状态直接生效，不播放过渡
  const dir2 = await makeWorkspace({ 'only-in-b.txt': 'B' }, 'e2e-ws-files-anim');
  try {
    await sb.evaluate((p) =>
      (window as unknown as { sidebarAPI?: { addWorkspaces: (paths: string[]) => void } })
        .sidebarAPI!.addWorkspaces([p as string]), dir2);
    await expect(sb.locator(`${SECTION}.expanded`)).toHaveCount(0, { timeout: 15_000 });
    const onSwitch = await sb.evaluate((sel) => {
      const el = document.querySelector(sel) as HTMLElement;
      const body = el.querySelector('.files-body') as HTMLElement | null;
      return {
        hasAnim: el.classList.contains('files-anim'),
        duration: getComputedStyle(el).transitionDuration,
        animationName: body ? getComputedStyle(body).animationName : 'none',
      };
    }, SECTION);
    expect(onSwitch.hasAnim).toBe(false);
    expect(onSwitch.duration).toBe('0s');
    expect(onSwitch.animationName).toBe('none');
  } finally {
    await fs.promises.rm(dir2, { recursive: true, force: true }).catch(() => undefined);
  }
});

/**
 * specs/006 FR-007：刷新后保留文件树的滚动位置。
 *
 * 刷新会清空并重读整棵树（DOM 高度先塌后涨），滚动位置在内容重新铺满后回填。
 */
test('US-42 刷新后保留文件树的滚动位置', async () => {
  const sb = await sidebar();
  // 造出可滚动的长列表（刷新会重读磁盘，新文件照常出现）
  for (let i = 0; i < 60; i += 1) {
    await fs.promises.writeFile(path.join(workspaceDir, `bulk-${String(i).padStart(2, '0')}.txt`), 'x', 'utf8');
  }
  await expandFiles(sb);
  await expect(sb.locator(`${FILE_ROWS}[data-path="bulk-59.txt"]`)).toBeAttached({ timeout: 15_000 });
  // 等展开过渡走完（.files-anim 摘掉）再量基准高度：过渡中分区高度还在变，
  // 此时量到的 clientHeight 偏小，刷新后会被误判成「位置没还原」
  await expect(sb.locator(`${SECTION}.files-anim`)).toHaveCount(0, { timeout: 5_000 });

  const body = sb.locator('#filesBody');
  const before = await body.evaluate((el) => {
    el.scrollTop = el.scrollHeight;
    return { scrollTop: el.scrollTop, scrollHeight: el.scrollHeight, clientHeight: el.clientHeight };
  });
  expect(before.scrollHeight).toBeGreaterThan(before.clientHeight);
  expect(before.scrollTop).toBeGreaterThan(0);

  await sb.locator('#filesRefresh').click();
  // 刷新后内容重新长回来，滚动位置回到刷新前（内容不足时贴底）
  await expect.poll(async () => body.evaluate((el) => el.scrollTop), { timeout: 15_000 })
    .toBeGreaterThan(0);
  const after = await body.evaluate((el) => ({
    scrollTop: el.scrollTop,
    scrollHeight: el.scrollHeight,
    clientHeight: el.clientHeight,
    rows: document.querySelectorAll('#filesTree .file-row[data-path]').length,
  }));
  expect(
    Math.abs(after.scrollTop - before.scrollTop),
    `before=${JSON.stringify(before)} after=${JSON.stringify(after)}`,
  ).toBeLessThanOrEqual(2);
});

/* ═══ specs/030：Write 新建自动刷新 / 悬停修改时间 / 文档视图 ═══ */

async function gitExec(cwd: string, ...args: string[]): Promise<void> {
  await execFile('git', ['-C', cwd, ...args], { windowsHide: true });
}

/** 把 beforeEach 的工作区初始化成真实 git 仓并提交基线（docs/deep.md 入库供层级断言） */
async function initGitRepo(): Promise<void> {
  await gitExec(workspaceDir, 'init', '-q');
  await gitExec(workspaceDir, 'config', 'user.email', 'e2e@t');
  await gitExec(workspaceDir, 'config', 'user.name', 'e2e');
  await fs.promises.mkdir(path.join(workspaceDir, 'docs'), { recursive: true });
  await fs.promises.writeFile(path.join(workspaceDir, 'docs', 'deep.md'), 'base\n');
  await gitExec(workspaceDir, 'add', '-A');
  await gitExec(workspaceDir, 'commit', '-q', '-m', 'base');
}

/** 经聊天页让真实 Core 执行一次 Write 工具（mock LLM 的「写入文件 <名>」路由） */
async function runWriteTool(fileName: string): Promise<void> {
  const chatPage = await app.chatPage();
  await chatPage.fill('textarea.input-textarea', `写入文件 ${fileName}`);
  await chatPage.press('textarea.input-textarea', 'Enter');
  const overlay = chatPage.locator('.user-choice-overlay');
  await expect(overlay).toBeVisible({ timeout: 30_000 });
  await overlay.getByRole('button', { name: /允许/ }).first().click();
  await expect
    .poll(() => fs.existsSync(path.join(workspaceDir, fileName)), { timeout: 15_000 })
    .toBe(true);
}

test('US-62 specs/030 AC-4/AC-6 悬停提示在相对路径后显示修改时间（文件与目录）', async () => {
  const sb = await sidebar();
  await expandFiles(sb);
  const fileTitle = await sb.locator(`${FILE_ROWS}[data-path="readme.md"]`).getAttribute('title');
  expect(fileTitle).toContain('readme.md');
  expect(fileTitle).toMatch(/修改时间：\d{4}\/\d{2}\/\d{2} \d{2}:\d{2}$/);
  const dirTitle = await sb.locator(`${FILE_ROWS}[data-path="src"]`).getAttribute('title');
  expect(dirTitle).toMatch(/修改时间：\d{4}\/\d{2}\/\d{2} \d{2}:\d{2}$/);
});

test('US-61 specs/030 AC-1 Write 新建文件自动进树（不点刷新按钮）', async () => {
  const sb = await sidebar();
  await expandFiles(sb);
  await expect(sb.locator(`${FILE_ROWS}[data-path="readme.md"]`)).toBeVisible();
  await runWriteTool('born-by-tool.ts');
  await expect(sb.locator(`${FILE_ROWS}[data-path="born-by-tool.ts"]`)).toBeVisible({ timeout: 15_000 });
});

test('US-63 specs/030 AC-7/AC-8 文档视图：git 口径列出变更 md、增删行数、未跟踪计全文、层级默认全展开', async () => {
  await initGitRepo();
  // readme.md：'# demo'（1 行）→ 3 行 = +3/-1；docs/deep.md 追加一行 = +1/-0；fresh.md 未跟踪 3 行
  await fs.promises.writeFile(path.join(workspaceDir, 'readme.md'), 'l1\nl2\nl3\n');
  await fs.promises.writeFile(path.join(workspaceDir, 'docs', 'deep.md'), 'base\nmore\n');
  await fs.promises.writeFile(path.join(workspaceDir, 'fresh.md'), 'x\ny\nz\n');

  const sb = await sidebar();
  await expandFiles(sb);
  await sb.locator('#filesModeSwitch .files-mode-seg[data-mode="doc"]').click();
  await expect(sb.locator(`${FILE_ROWS}[data-path="readme.md"]`)).toBeVisible({ timeout: 15_000 });

  const readmeCounts = await sb.locator(`${FILE_ROWS}[data-path="readme.md"] .doc-count`).innerText();
  expect(readmeCounts).toContain('+3');
  expect(readmeCounts).toContain('-1');
  const deepCounts = await sb.locator(`${FILE_ROWS}[data-path="docs/deep.md"] .doc-count`).innerText();
  expect(deepCounts).toContain('+1');
  const freshCounts = await sb.locator(`${FILE_ROWS}[data-path="fresh.md"] .doc-count`).innerText();
  expect(freshCounts).toContain('+3');
  expect(freshCounts).toContain('-0');
  // 层级默认全展开：docs 目录行与深层文件同时可见，未点过任何目录
  await expect(sb.locator(`${FILE_ROWS}[data-path="docs"][data-kind="directory"]`)).toBeVisible();
  // 未变更条目不出现
  await expect(sb.locator(`${FILE_ROWS}[data-path="notes.txt"]`)).toHaveCount(0);
  await expect(sb.locator(`${FILE_ROWS}[data-path="src/index.ts"]`)).toHaveCount(0);

  // 点「全部」段回普通树：未变更条目回来了（单选框语义——不是再点当前段退出）
  await sb.locator('#filesModeSwitch .files-mode-seg[data-mode="tree"]').click();
  await expect(sb.locator(`${FILE_ROWS}[data-path="notes.txt"]`)).toBeVisible();
});

test('US-63 specs/030 AC-14 外部终端 commit 后文档视图自动刷新（git 哨兵；会话内 commit 同一触发源）', async () => {
  await initGitRepo();
  await fs.promises.writeFile(path.join(workspaceDir, 'readme.md'), 'l1\nl2\nl3\n');
  const sb = await sidebar();
  await expandFiles(sb);
  await sb.locator('#filesModeSwitch .files-mode-seg[data-mode="doc"]').click();
  await expect(sb.locator(`${FILE_ROWS}[data-path="readme.md"]`)).toBeVisible({ timeout: 15_000 });

  // 测试进程直接执行 git（等价用户在产品外的终端 commit）：哨兵捕获 → 视图自动刷新
  await gitExec(workspaceDir, 'add', '-A');
  await gitExec(workspaceDir, 'commit', '-q', '-m', 'second');
  await expect(sb.locator(`${FILE_ROWS}[data-path="readme.md"]`)).toHaveCount(0, { timeout: 15_000 });
  await expect(sb.getByText('没有变更的 Markdown 文档')).toBeVisible({ timeout: 15_000 });
});

test('US-63 specs/030 AC-15/16 非 git 记录口径：工具写入的 md 自动列出（无行数徽标）', async () => {
  const sb = await sidebar();
  await expandFiles(sb);
  await sb.locator('#filesModeSwitch .files-mode-seg[data-mode="doc"]').click();
  await expect(sb.getByText('没有记录的修改文档')).toBeVisible({ timeout: 15_000 });

  await runWriteTool('story.md');
  await expect(sb.locator(`${FILE_ROWS}[data-path="story.md"]`)).toBeVisible({ timeout: 15_000 });
  await expect(sb.locator(`${FILE_ROWS}[data-path="story.md"] .doc-count`)).toHaveCount(0);
});

test('US-63 specs/030 AC-11 文档视图开关按工作区记忆（切走再切回原样恢复）', async () => {
  const secondDir = await makeWorkspace({ 'other.md': '# two' });
  const sb = await sidebar();
  await expandFiles(sb);

  // W1 开文档视图（非 git 仓走记录口径空态）
  await sb.locator('#filesModeSwitch .files-mode-seg[data-mode="doc"]').click();
  await expect(sb.locator('#filesModeSwitch .files-mode-seg[data-mode="doc"]')).toHaveAttribute('aria-checked', 'true');

  // 添加 W2（会切换活动工作区）：显式落在 W2 上并展开分区，断言它是普通树
  await sb.evaluate((p) => {
    (window as unknown as { sidebarAPI?: { addWorkspaces: (paths?: string[]) => void } })
      .sidebarAPI?.addWorkspaces([p as string]);
  }, secondDir);
  await openWorkspaceByPath(sb, secondDir);
  await sb.locator('#filesHeader').click();
  // 展开后按钮 class 才同步目标工作区的开关状态（折叠期按钮整体隐藏）
  await expect(sb.locator('#filesModeSwitch .files-mode-seg[data-mode="doc"]')).toHaveAttribute('aria-checked', 'false');
  await expect(sb.locator(`${FILE_ROWS}[data-path="other.md"]`)).toBeVisible({ timeout: 15_000 });

  // 切回 W1：分区仍展开、仍是文档视图（按工作区记忆）
  await openWorkspaceByPath(sb, workspaceDir);
  await expect(sb.locator('#filesModeSwitch .files-mode-seg[data-mode="doc"]')).toHaveAttribute('aria-checked', 'true');
});

// ==================== 全部变更视图（specs/041） ====================

test('US-63 specs/041 AC-1/FR-002 全部变更：非 Markdown 的 .ts 改动也出现在列表且带行数徽标', async () => {
  await initGitRepo();
  // 改一个 .ts（文档视图看不到的类型）：src/index.ts 从 1 行变 3 行
  await fs.promises.writeFile(path.join(workspaceDir, 'src', 'index.ts'), 'l1\nl2\nl3\n');

  const sb = await sidebar();
  await expandFiles(sb);
  await sb.locator('#filesModeSwitch .files-mode-seg[data-mode="changes"]').click();
  const row = sb.locator(`${FILE_ROWS}[data-path="src/index.ts"]`);
  await expect(row).toBeVisible({ timeout: 15_000 });
  const counts = await row.locator('.doc-count').innerText();
  expect(counts).toContain('+3');
  expect(counts).toContain('-1');
  // 同一改动在文档视图里看不到（它只看 Markdown）
  await sb.locator('#filesModeSwitch .files-mode-seg[data-mode="doc"]').click();
  await expect(sb.locator(`${FILE_ROWS}[data-path="src/index.ts"]`)).toHaveCount(0, { timeout: 15_000 });
});

test('US-63 specs/041 AC-2/FR-001 三段互斥：恰好一段选中，点当前段不退出，切回「全部」回目录树', async () => {
  const sb = await sidebar();
  await expandFiles(sb);
  const seg = (mode: string) => sb.locator(`#filesModeSwitch .files-mode-seg[data-mode="${mode}"]`);
  const checkedModes = async (): Promise<string[]> => {
    const all = await sb.locator('#filesModeSwitch .files-mode-seg').evaluateAll((els) =>
      els.filter((el) => el.getAttribute('aria-checked') === 'true').map((el) => (el as HTMLElement).dataset.mode ?? ''));
    return all;
  };

  // 默认落在目录树（第一段「全部」选中）
  await expect(seg('tree')).toHaveAttribute('aria-checked', 'true');
  await expect(sb.locator(`${FILE_ROWS}[data-path="src"]`)).toBeVisible({ timeout: 15_000 });

  // 目录树 → 文档 → 差异：任何时刻恰好一段选中（单选框语义，不是两布尔组合）
  await seg('doc').click();
  await expect(seg('doc')).toHaveAttribute('aria-checked', 'true');
  await expect(seg('changes')).toHaveAttribute('aria-checked', 'false');
  expect(await checkedModes()).toEqual(['doc']);

  await seg('changes').click();
  await expect(seg('changes')).toHaveAttribute('aria-checked', 'true');
  await expect(seg('doc')).toHaveAttribute('aria-checked', 'false');
  expect(await checkedModes()).toEqual(['changes']);

  // 再点当前段是空操作（没有「再点一次退出」）：仍停在差异
  await seg('changes').click();
  await expect(seg('changes')).toHaveAttribute('aria-checked', 'true');
  expect(await checkedModes()).toEqual(['changes']);

  // 切回「全部」才回目录树：根目录条目重新可见
  await seg('tree').click();
  await expect(seg('tree')).toHaveAttribute('aria-checked', 'true');
  expect(await checkedModes()).toEqual(['tree']);
  await expect(sb.locator(`${FILE_ROWS}[data-path="src"]`)).toBeVisible({ timeout: 15_000 });
});

test('US-63 specs/041 AC-2/FR-001 分段 switch 用方向键切换（radiogroup 焦点跟随）', async () => {
  const sb = await sidebar();
  await expandFiles(sb);
  const seg = (mode: string) => sb.locator(`#filesModeSwitch .files-mode-seg[data-mode="${mode}"]`);

  await seg('tree').focus();
  await sb.keyboard.press('ArrowRight');
  await expect(seg('changes')).toHaveAttribute('aria-checked', 'true');
  await expect(seg('changes')).toBeFocused();
  await sb.keyboard.press('ArrowRight');
  await expect(seg('doc')).toHaveAttribute('aria-checked', 'true');
  await expect(seg('doc')).toBeFocused();
  // 右移越过最后一段回到第一段
  await sb.keyboard.press('ArrowRight');
  await expect(seg('tree')).toHaveAttribute('aria-checked', 'true');
  // 左移从第一段绕到最后一段
  await sb.keyboard.press('ArrowLeft');
  await expect(seg('doc')).toHaveAttribute('aria-checked', 'true');
  await seg('tree').click();
});

test('US-63 specs/041 AC-2/FR-001 分段 switch 常驻分区底栏：列表滚动时不随内容滚走，选中宽度不变', async () => {
  const sb = await sidebar();
  await expandFiles(sb);
  const row = sb.locator('#filesModeRow');
  await expect(row).toBeVisible();
  // 展开有 0.22s 入场动画（.files-anim 下 #filesBody 的 translateY(10px)）：
  // 动画期间量到的是位移中的位置，等它结束再量布局（main.ts 的 300ms 摘类时长）
  await expect(sb.locator('#filesSection.files-anim')).toHaveCount(0, { timeout: 5_000 });

  // 底栏在滚动容器（#filesBody）之外：列表底缘与底栏上缘贴合，不重叠
  const box = await sb.evaluate(() => {
    const body = document.getElementById('filesBody')!.getBoundingClientRect();
    const bar = document.getElementById('filesModeRow')!.getBoundingClientRect();
    const sec = document.getElementById('filesSection')!.getBoundingClientRect();
    return { bodyBottom: body.bottom, barTop: bar.top, barBottom: bar.bottom, secBottom: sec.bottom };
  });
  expect(box.bodyBottom).toBeLessThanOrEqual(box.barTop + 0.5);
  expect(box.barBottom).toBeLessThanOrEqual(box.secBottom + 0.5);

  // 三段定宽：切换选中不改变 switch 与各段宽度（选中只换颜色，不换布局）
  const widths = async (): Promise<{ sw: number; segs: number[] }> => sb.evaluate(() => ({
    sw: document.getElementById('filesModeSwitch')!.getBoundingClientRect().width,
    segs: [...document.querySelectorAll('#filesModeSwitch .files-mode-seg')]
      .map((el) => (el as HTMLElement).getBoundingClientRect().width),
  }));
  const before = await widths();
  expect(before.segs.length).toBe(3);
  expect(new Set(before.segs).size).toBe(1);
  await sb.locator('#filesModeSwitch .files-mode-seg[data-mode="doc"]').click();
  const after = await widths();
  expect(after.sw).toBeCloseTo(before.sw, 1);
  expect(after.segs).toEqual(before.segs);
  await sb.locator('#filesModeSwitch .files-mode-seg[data-mode="tree"]').click();
});

test('US-63 specs/041 AC-3/FR-001 模式按工作区记忆：切走再切回仍是全部变更', async () => {
  const secondDir = await makeWorkspace({ 'other.ts': 'export {};' });
  const sb = await sidebar();
  await expandFiles(sb);

  await sb.locator('#filesModeSwitch .files-mode-seg[data-mode="changes"]').click();
  await expect(sb.locator('#filesModeSwitch .files-mode-seg[data-mode="changes"]')).toHaveAttribute('aria-checked', 'true');

  await sb.evaluate((p) => {
    (window as unknown as { sidebarAPI?: { addWorkspaces: (paths?: string[]) => void } })
      .sidebarAPI?.addWorkspaces([p as string]);
  }, secondDir);
  await openWorkspaceByPath(sb, secondDir);
  await sb.locator('#filesHeader').click();
  // W2 是普通树（按工作区独立记忆）
  await expect(sb.locator('#filesModeSwitch .files-mode-seg[data-mode="changes"]')).toHaveAttribute('aria-checked', 'false');

  await openWorkspaceByPath(sb, workspaceDir);
  await expect(sb.locator('#filesModeSwitch .files-mode-seg[data-mode="changes"]')).toHaveAttribute('aria-checked', 'true');
});

test('US-63 specs/041 AC-7/FR-003 非 git 工作区的全部变更给出提示而不是空列表', async () => {
  const sb = await sidebar();
  await expandFiles(sb);
  await sb.locator('#filesModeSwitch .files-mode-seg[data-mode="changes"]').click();
  // 提示态（不是「没有变更的文件」空态）
  await expect(sb.getByText('不在 git 仓库内，无法列出变更')).toBeVisible({ timeout: 15_000 });
  await expect(sb.getByText('没有变更的文件')).toHaveCount(0);
});

test('US-63 specs/041 AC-9/FR-004 提交后全部变更视图自动刷新（与文档视图共用哨兵）', async () => {
  await initGitRepo();
  await fs.promises.writeFile(path.join(workspaceDir, 'src', 'index.ts'), 'l1\nl2\n');

  const sb = await sidebar();
  await expandFiles(sb);
  await sb.locator('#filesModeSwitch .files-mode-seg[data-mode="changes"]').click();
  await expect(sb.locator(`${FILE_ROWS}[data-path="src/index.ts"]`)).toBeVisible({ timeout: 15_000 });

  // 测试进程直接 commit（等价产品外终端）：哨兵推送 → 全部变更视图自动清空
  await gitExec(workspaceDir, 'add', '-A');
  await gitExec(workspaceDir, 'commit', '-q', '-m', 'commit all');
  await expect(sb.locator(`${FILE_ROWS}[data-path="src/index.ts"]`)).toHaveCount(0, { timeout: 15_000 });
  await expect(sb.getByText('没有变更的文件')).toBeVisible({ timeout: 15_000 });
});

/* ═══ specs/055：变更视图行首状态字母 ═══ */

/** 行首状态字母（`.doc-status`）的文本与配色 class，行不存在时返回 null */
async function statusOf(sb: Page, rel: string): Promise<{ text: string; cls: string } | null> {
  const badge = sb.locator(`${FILE_ROWS}[data-path="${rel}"] .doc-status`);
  if ((await badge.count()) === 0) return null;
  return {
    text: await badge.innerText(),
    cls: (await badge.getAttribute('class')) ?? '',
  };
}

test('US-63 specs/055 AC-1/AC-8 差异段文件行用状态字母替代类型图标（A 绿 / M 黄橙，槽位与目录树一致）', async () => {
  await initGitRepo();
  // 修改已跟踪的 .ts（HEAD 里有版本 → M）
  await fs.promises.writeFile(path.join(workspaceDir, 'src', 'index.ts'), 'l1\nl2\nl3\n');
  // 未跟踪的新 .ts（HEAD 里没有 → A）
  await fs.promises.writeFile(path.join(workspaceDir, 'new.ts'), 'n1\nn2\n');

  const sb = await sidebar();
  await expandFiles(sb);
  await sb.locator('#filesModeSwitch .files-mode-seg[data-mode="changes"]').click();
  await expect(sb.locator(`${FILE_ROWS}[data-path="new.ts"]`)).toBeVisible({ timeout: 15_000 });

  const added = await statusOf(sb, 'new.ts');
  expect(added, '新增文件行首应有状态字母').not.toBeNull();
  expect(added!.text).toBe('A');
  expect(added!.cls).toContain('doc-status-a');
  const modified = await statusOf(sb, 'src/index.ts');
  expect(modified!.text).toBe('M');
  expect(modified!.cls).toContain('doc-status-m');

  // 文件类型图标（.ficon-code）不再出现在这两行（字母是替代，不是叠加）
  await expect(sb.locator(`${FILE_ROWS}[data-path="new.ts"] .ficon-code`)).toHaveCount(0);
  await expect(sb.locator(`${FILE_ROWS}[data-path="src/index.ts"] .ficon-code`)).toHaveCount(0);

  // 配色是渲染出来的真颜色（深色主题下 A 绿 / M 黄橙互不相同）
  const colors = await sb.evaluate(() => {
    const pick = (path: string): string => {
      const el = document.querySelector(`#filesTree .file-row[data-path="${path}"] .doc-status`);
      return el ? getComputedStyle(el).color : '';
    };
    return { a: pick('new.ts'), m: pick('src/index.ts') };
  });
  expect(colors.a).not.toBe('');
  expect(colors.a).not.toBe(colors.m);

  // AC-8：三段切换时行首图标槽宽一致（字母与目录树图标占同一个位置）
  const widthIn = async (mode: string, path: string): Promise<number> => {
    await sb.locator(`#filesModeSwitch .files-mode-seg[data-mode="${mode}"]`).click();
    await expect(sb.locator(`${FILE_ROWS}[data-path="${path}"]`)).toBeVisible({ timeout: 15_000 });
    const box = await sb.locator(`${FILE_ROWS}[data-path="${path}"] .file-icon`).boundingBox();
    return box?.width ?? 0;
  };
  const changesWidth = await widthIn('changes', 'new.ts');
  const treeWidth = await widthIn('tree', 'new.ts');
  expect(changesWidth).toBeGreaterThan(0);
  expect(treeWidth).toBeCloseTo(changesWidth, 1);
  // 目录行始终是文件夹图标，不换字母
  await sb.locator('#filesModeSwitch .files-mode-seg[data-mode="changes"]').click();
  await expect(sb.locator(`${FILE_ROWS}[data-path="src"][data-kind="directory"] .ficon-folder`)).toBeVisible({ timeout: 15_000 });
  await expect(sb.locator(`${FILE_ROWS}[data-path="src"] .doc-status`)).toHaveCount(0);
});

test('US-63 specs/055 AC-2 已暂存的新文件（HEAD 里没有该路径）标 A 而不是 M', async () => {
  await initGitRepo();
  await fs.promises.writeFile(path.join(workspaceDir, 'staged.md'), 's1\ns2\n');
  await gitExec(workspaceDir, 'add', 'staged.md');

  const sb = await sidebar();
  await expandFiles(sb);
  await sb.locator('#filesModeSwitch .files-mode-seg[data-mode="changes"]').click();
  await expect(sb.locator(`${FILE_ROWS}[data-path="staged.md"]`)).toBeVisible({ timeout: 15_000 });
  const staged = await statusOf(sb, 'staged.md');
  expect(staged!.text).toBe('A');
});

test('US-63 差异段：二进制修改 / 未跟踪也列出（M / A）且不显示行数徽标', async () => {
  await initGitRepo();
  const pngBytes = (tag: number): Buffer => Buffer.from([
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, tag,
  ]);
  const logo = path.join(workspaceDir, 'logo.png');
  await fs.promises.writeFile(logo, pngBytes(1));
  await gitExec(workspaceDir, 'add', 'logo.png');
  await gitExec(workspaceDir, 'commit', '-q', '-m', 'add logo');
  await fs.promises.writeFile(logo, pngBytes(2));
  await fs.promises.writeFile(path.join(workspaceDir, 'new.png'), pngBytes(3));

  const sb = await sidebar();
  await expandFiles(sb);
  await sb.locator('#filesModeSwitch .files-mode-seg[data-mode="changes"]').click();
  const modified = sb.locator(`${FILE_ROWS}[data-path="logo.png"]`);
  await expect(modified).toBeVisible({ timeout: 15_000 });
  expect((await statusOf(sb, 'logo.png'))!.text).toBe('M');
  await expect(modified.locator('.doc-count')).toHaveCount(0);
  const added = sb.locator(`${FILE_ROWS}[data-path="new.png"]`);
  await expect(added).toBeVisible({ timeout: 15_000 });
  expect((await statusOf(sb, 'new.png'))!.text).toBe('A');
  await expect(added.locator('.doc-count')).toHaveCount(0);
});

test('US-63 specs/055 AC-3/AC-4/AC-5 重命名行：R 字母、旧名 → 新名、不显示行数，纯重命名也列出', async () => {
  await initGitRepo();
  // 带内容改动的重命名：b.md → c.md（内容改一行）
  await fs.promises.writeFile(path.join(workspaceDir, 'b.md'), 'b1\nb2\n');
  await gitExec(workspaceDir, 'add', 'b.md');
  await gitExec(workspaceDir, 'commit', '-q', '-m', 'add b');
  await gitExec(workspaceDir, 'mv', 'b.md', 'c.md');
  await fs.promises.writeFile(path.join(workspaceDir, 'c.md'), 'b1\nB2\n');
  // 纯重命名（内容零变化）：docs/deep.md → docs/renamed.md
  await gitExec(workspaceDir, 'mv', 'docs/deep.md', 'docs/renamed.md');

  const sb = await sidebar();
  await expandFiles(sb);
  await sb.locator('#filesModeSwitch .files-mode-seg[data-mode="changes"]').click();

  // AC-3：R 行 + `旧名 → 新名` + 无行数徽标
  const renamed = sb.locator(`${FILE_ROWS}[data-path="c.md"]`);
  await expect(renamed).toBeVisible({ timeout: 15_000 });
  expect((await statusOf(sb, 'c.md'))!.text).toBe('R');
  await expect(renamed.locator('.file-name')).toContainText('b.md');
  await expect(renamed.locator('.file-name')).toContainText('c.md');
  await expect(renamed.locator('.doc-rename-arrow')).toHaveCount(1);
  await expect(renamed.locator('.doc-count')).toHaveCount(0);
  // AC-5：悬停提示给完整的前后工作区相对路径
  expect(await renamed.getAttribute('title')).toBe('b.md → c.md');

  // AC-4：纯重命名也出现（此前这类条目不显示）
  await expect(sb.locator(`${FILE_ROWS}[data-path="docs/renamed.md"]`)).toBeVisible({ timeout: 15_000 });
  expect((await statusOf(sb, 'docs/renamed.md'))!.text).toBe('R');
  expect(await sb.locator(`${FILE_ROWS}[data-path="docs/renamed.md"]`).getAttribute('title'))
    .toBe('docs/deep.md → docs/renamed.md');
  await expect(sb.locator(`${FILE_ROWS}[data-path="docs/deep.md"]`)).toHaveCount(0);

  // 跨目录重命名的旧侧取完整相对路径（不是 `a.md → a.md`）
  await gitExec(workspaceDir, 'mv', 'notes.txt', 'docs/notes-moved.txt');
  await sb.locator('#filesHeader #filesRefresh').click();
  const movedRow = sb.locator(`${FILE_ROWS}[data-path="docs/notes-moved.txt"]`);
  await expect(movedRow).toBeVisible({ timeout: 15_000 });
  await expect(movedRow.locator('.file-name')).toContainText('notes.txt');
  expect(await movedRow.getAttribute('title')).toBe('notes.txt → docs/notes-moved.txt');
});

test('US-63 specs/055 AC-6 非 git 记录口径保留文件类型图标、不出现状态字母', async () => {
  // 未 initGitRepo：工作区不在 git 仓内 → 文档视图走记录口径
  await runWriteTool('recorded.md');
  const sb = await sidebar();
  await expandFiles(sb);
  await sb.locator('#filesModeSwitch .files-mode-seg[data-mode="doc"]').click();
  await expect(sb.locator(`${FILE_ROWS}[data-path="recorded.md"]`)).toBeVisible({ timeout: 20_000 });
  await expect(sb.locator(`${FILE_ROWS}[data-path="recorded.md"] .doc-status`)).toHaveCount(0);
  await expect(sb.locator(`${FILE_ROWS}[data-path="recorded.md"] .ficon-text`)).toBeVisible();
  await expect(sb.locator(`${FILE_ROWS}[data-path="recorded.md"] .doc-count`)).toHaveCount(0);
});

/** 关闭全部内置查看器窗口（Monaco / Markdown / 图片），等窗口真的消失 */
async function closeViewerWindows(): Promise<void> {
  const closed = await mainEval<string>(app, `(function(){try{
    const e = process.mainModule ? process.mainModule.require('electron') : require('electron');
    const wins = e.BrowserWindow.getAllWindows().filter(function(w){
      if (w.isDestroyed()) return false;
      const url = w.webContents.getURL();
      return url.indexOf('monaco/') >= 0 || url.indexOf('imageViewer') >= 0;
    });
    wins.forEach(function(w){ w.close(); });
    return String(wins.length);
  } catch (err) { return 'ERR ' + err.message; }})()`);
  expect(closed).not.toContain('ERR');
  await expect
    .poll(async () => mainEval<number>(app, `(function(){try{
      const e = process.mainModule ? process.mainModule.require('electron') : require('electron');
      return e.BrowserWindow.getAllWindows().filter(function(w){
        if (w.isDestroyed()) return false;
        const url = w.webContents.getURL();
        return url.indexOf('monaco/') >= 0 || url.indexOf('imageViewer') >= 0;
      }).length;
    } catch (err) { return -1; }})()`), { timeout: 15_000 })
    .toBe(0);
}

test('US-63 specs/055 AC-9 A 行双击落全文视图，M 行双击落变更视图', async () => {
  await initGitRepo();
  // A 行：未跟踪的新文本文件（HEAD 里没有版本）
  await fs.promises.writeFile(path.join(workspaceDir, 'fresh.txt'), 'f1\nf2\n');
  // M 行：已跟踪文件改动
  await fs.promises.writeFile(path.join(workspaceDir, 'src', 'index.ts'), 'l1\nl2\nl3\n');

  const sb = await sidebar();
  await expandFiles(sb);
  await sb.locator('#filesModeSwitch .files-mode-seg[data-mode="changes"]').click();
  await expect(sb.locator(`${FILE_ROWS}[data-path="fresh.txt"]`)).toBeVisible({ timeout: 15_000 });

  // A 行 → 全文视图（没有可对比的旧版本，DiffEditor 不出现）
  await sb.locator(`${FILE_ROWS}[data-path="fresh.txt"]`).dblclick();
  const addedViewer = await app.waitForPage('monaco/index.html', 20_000);
  await expect(addedViewer.locator('.monaco-editor')).toBeVisible({ timeout: 20_000 });
  await expect(addedViewer.locator('.monaco-diff-editor')).toHaveCount(0);
  await closeViewerWindows();

  // M 行 → 变更视图（DiffEditor 直接可见）
  await sb.locator('#filesModeSwitch .files-mode-seg[data-mode="changes"]').click();
  await expect(sb.locator(`${FILE_ROWS}[data-path="src/index.ts"]`)).toBeVisible({ timeout: 15_000 });
  await sb.locator(`${FILE_ROWS}[data-path="src/index.ts"]`).dblclick();
  const changedViewer = await app.waitForPage('monaco/index.html', 20_000);
  await expect(changedViewer.locator('.monaco-diff-editor')).toBeVisible({ timeout: 20_000 });
  await closeViewerWindows();
});
