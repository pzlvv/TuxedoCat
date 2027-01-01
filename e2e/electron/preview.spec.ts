import { test, expect } from '@playwright/test';
import fs from 'node:fs';
import path from 'node:path';
import { startMockLlm, lastUserText } from '../helpers/mockLlmServer';
import { launchApp, makeWorkspace, mainEval } from '../helpers/electronApp';
import type { AppHandle } from '../helpers/electronApp';
import type { MockLlm } from '../helpers/mockLlmServer';

/**
 * US-38 文件预览：Read 工具卡片路径可点击，打开预览窗口
 * （代码文件 → Monaco 窗口定位内容；md 文件 → Markdown 预览窗口，渲染 / 文本切换）
 *
 * mock LLM 脚本化一轮 Read 工具调用（真实 standalone core 执行读盘），
 * 点击卡片上的文件路径 → openFile → 主进程按扩展名分流开窗。
 */

let mockLlm: MockLlm;
let app: AppHandle;
let workspaceDir: string;

test.beforeEach(async () => {
  const repoRoot = process.cwd().replace(/[\\/]e2e$/, '');
  workspaceDir = await makeWorkspace({
    'README.md': '# 工作区\n\n这是第二行内容。\n这是第三行内容。\n',
    'notes.py': 'def main():\n    print("hello")\n',
  });
  mockLlm = await startMockLlm({ workspaceDir });
  app = await launchApp({ repoRoot, mockLlm, workspaceDir });
});

test.afterEach(async () => {
  await app.close();
  mockLlm.close();
  await fs.promises.rm(workspaceDir, { recursive: true, force: true }).catch(() => undefined);
});

/** 侧栏展开文件分区并双击根目录文件（specs/018 本地查看器刷新的入口） */
async function openFromSidebar(name: string): Promise<void> {
  const sidebar = await app.sidebarPage();
  await sidebar.locator('#filesHeader').click();
  const row = sidebar.locator(`.file-row[data-path="${name}"]`);
  await expect(row).toBeVisible({ timeout: 15_000 });
  await row.dblclick();
}

/** mock LLM 脚本化一轮 Read 工具调用（args 可带 offset / limit 触发行号定位链接） */
async function readViaLlm(fileName: string, args: Record<string, unknown> = {}): Promise<void> {
  mockLlm.setHandler((req) => {
    const last = req.body.messages[req.body.messages.length - 1];
    if (last?.role === 'tool') return { kind: 'text', text: '文件内容如上。' };
    if (lastUserText(req.body.messages).startsWith('读取文件')) {
      return {
        kind: 'tool', name: 'Read',
        args: { file_path: path.join(workspaceDir, fileName), ...args },
        preamble: '我来读这个文件。',
      };
    }
    return { kind: 'text', text: '好的。' };
  });

  const chatPage = await app.chatPage();
  await chatPage.fill('textarea.input-textarea', `读取文件 ${fileName}`);
  await chatPage.press('textarea.input-textarea', 'Enter');

  // Read 在 core 权限层恒免确认（`core-rs/src/permission.rs` 的只读工具白名单），
  // 这里不再等权限确认框——原先的 8s 探测每次都空等到超时，5 条 Read 用例白烧 40s。

  // Read 卡片上架，路径为可点击链接（US-14 验收 3 / US-38 入口）。
  // 用 title 精确锁定 Read 卡片的路径按钮：聊天页里 .hover\:underline 有多处
  // （上下文进度条、思考块展开行……），按类名取 first 会点错元素
  const pathLink = chatPage.locator(`button[title*="${fileName}"]`);
  await expect(pathLink).toBeVisible({ timeout: 30_000 });
  await pathLink.click();
}

/** mock LLM 脚本化「Read → Edit」两步工具调用并放行 manual 模式的 Edit 权限确认 */
async function editViaLlm(fileName: string, oldString: string, newString: string): Promise<void> {
  mockLlm.setHandler((req) => {
    const last = req.body.messages[req.body.messages.length - 1];
    if (last?.role === 'tool') {
      const toolCount = req.body.messages.filter((m) => m.role === 'tool').length;
      if (toolCount === 1) {
        // 读后守卫要求先 Read 过才能 Edit（specs/038）；第一轮 Read 已满足
        return {
          kind: 'tool', name: 'Edit',
          args: { file_path: path.join(workspaceDir, fileName), old_string: oldString, new_string: newString },
        };
      }
      return { kind: 'text', text: '编辑完成。' };
    }
    return {
      kind: 'tool', name: 'Read',
      args: { file_path: path.join(workspaceDir, fileName) },
      preamble: '先读一下。',
    };
  });

  const chatPage = await app.chatPage();
  await chatPage.fill('textarea.input-textarea', `编辑文件 ${fileName}`);
  await chatPage.press('textarea.input-textarea', 'Enter');

  // manual 模式：Edit 先弹权限确认，放行后才写盘
  const overlay = chatPage.locator('.user-choice-overlay');
  await expect(overlay).toBeVisible({ timeout: 30_000 });
  await overlay.getByRole('button', { name: /允许/ }).first().click();
  await expect(chatPage.getByText('编辑完成。').first()).toBeVisible({ timeout: 30_000 });
}

/** 生成带行号的内容：每行 `line-NNN`，可把某一行替换成带后缀的标记（供定位断言） */
function numberedLines(lineCount: number, editedLine?: number, suffix = ''): string {
  return Array.from({ length: lineCount }, (_, index) => {
    const n = String(index + 1).padStart(3, '0');
    return editedLine === index + 1 ? `line-${n}${suffix}` : `line-${n}`;
  }).join('\n') + '\n';
}

test('US-38 Read 卡片路径点击打开 Monaco 预览窗口', async () => {
  await readViaLlm('notes.py');

  // 代码文件 → Monaco 预览窗口打开（US-38 验收 1）
  const monacoPage = await app.waitForPage('monaco/index.html', 20_000);
  await expect(monacoPage.locator('.monaco-editor')).toBeVisible({ timeout: 20_000 });
  // 不带行区间的 Read 链接不创建选区（specs/066 AC-8）
  await expect(monacoPage.locator('.monaco-editor .selected-text')).toHaveCount(0);

  // specs/018 FR-001：本地文件被外部修改后自动刷新（不重开窗口）。
  // 滚动 / 光标保持由 monaco/main.ts 的 saveViewState / restoreViewState 负责；
  // Monaco 的滚动 DOM 在 Electron viewer 里不稳定，e2e 只断言内容刷新。
  await fs.promises.writeFile(
    path.join(workspaceDir, 'notes.py'),
    'def main():\n    print("更新后")\n',
    'utf-8',
  );
  await expect(monacoPage.locator('.view-lines')).toContainText('更新后', { timeout: 10_000 });
});

test('US-38 md 文件链接打开 Markdown 预览窗口（默认渲染视图）', async () => {
  await readViaLlm('README.md');

  // md 链接与侧栏双击同一预览窗口（US-38 验收 1）：无行号定位默认渲染视图，
  // 标题栏是全文 / 变更 / 渲染三个状态按钮（specs/040 FR-002）
  const previewPage = await app.waitForPage('monaco/markdown.html', 20_000);
  await expect(previewPage.locator('article.markdown-body h1')).toHaveText('工作区', { timeout: 20_000 });
  const modes = previewPage.locator('#markdown-titlebar .view-toggle');
  await expect(modes).toHaveCount(3, { timeout: 10_000 });
  await expect(modes.nth(0)).toHaveText(/全文|Full text/);
  await expect(modes.nth(1)).toHaveText(/变更|Changes/);
  await expect(modes.nth(2)).toHaveText(/渲染|Rendered/);
  // 默认档是渲染：只有它高亮（「文本」不再是独立状态）
  await expect(modes.nth(2)).toHaveAttribute('aria-pressed', 'true');
  await expect(modes.nth(0)).toHaveAttribute('aria-pressed', 'false');
  await expect(modes.nth(1)).toHaveAttribute('aria-pressed', 'false');

  // 渲染正文最大宽度按物理尺寸固定（electron/displayMetrics.ts 把 33cm 按显示器
  // 物理尺寸换算成 CSS px，经 markdown-init 落到 article 的 inline max-width）：
  // 窗口更宽时保持该宽度居中，更窄时随窗口收紧，不出现整页横向滚动。
  const setWidth = async (width: number): Promise<void> => {
    const result = await mainEval<string>(app, `(function(){try{
      const e = process.mainModule ? process.mainModule.require('electron') : require('electron');
      const w = e.BrowserWindow.getAllWindows().find(function(win){
        try { return !win.isDestroyed() && win.webContents.getURL().indexOf('monaco/markdown.html') >= 0; } catch (err) { return false; }
      });
      if (!w) return 'no-window';
      w.setSize(${width}, 720);
      return 'ok';
    } catch (err) { return 'ERR ' + err.message; }})()`);
    expect(result).toBe('ok');
  };
  const geometry = () => previewPage.evaluate(() => {
    const article = document.querySelector('article.markdown-body') as HTMLElement;
    const rect = article.getBoundingClientRect();
    return {
      maxWidth: Number.parseFloat(article.style.maxWidth),
      width: rect.width,
      leftGap: rect.left,
      rightGap: window.innerWidth - rect.right,
      viewport: window.innerWidth,
      scrollWidth: document.scrollingElement?.scrollWidth ?? 0,
    };
  });

  const initial = await geometry();
  expect(initial.maxWidth).toBeGreaterThan(0);
  expect(Math.abs(initial.width - Math.min(initial.maxWidth, initial.viewport))).toBeLessThanOrEqual(1);
  expect(initial.scrollWidth).toBeLessThanOrEqual(initial.viewport + 1);

  // 更窄的窗口：正文随窗口收紧（宽度 = 视口宽度），不出现整页横向滚动
  await setWidth(600);
  await expect.poll(async () => {
    const current = await geometry();
    return current.viewport < current.maxWidth - 50
      && Math.abs(current.width - current.viewport) <= 1
      && current.scrollWidth <= current.viewport + 1;
  }, { timeout: 10_000 }).toBe(true);

  // 文档内容变长也不撑出横向滚动（正文仍受窗口 / 最大宽度约束）
  await fs.promises.writeFile(
    path.join(workspaceDir, 'README.md'),
    `# 工作区\n\n${'长'.repeat(300)}\n`,
    'utf-8',
  );
  await expect(previewPage.locator('article.markdown-body p')).toContainText('长长长', { timeout: 10_000 });
  const narrow = await geometry();
  expect(Math.abs(narrow.width - narrow.viewport)).toBeLessThanOrEqual(1);
  expect(narrow.scrollWidth).toBeLessThanOrEqual(narrow.viewport + 1);

  // 更宽的窗口：正文保持固定最大宽度并水平居中（两侧各留 200px 余量）
  await setWidth(Math.ceil(initial.maxWidth) + 400);
  await expect.poll(async () => {
    const current = await geometry();
    return current.viewport >= current.maxWidth + 200
      && Math.abs(current.width - current.maxWidth) <= 1
      && Math.abs(current.leftGap - current.rightGap) <= 1
      && current.scrollWidth <= current.viewport + 1;
  }, { timeout: 10_000 }).toBe(true);
});

test('US-38 Markdown 渲染视图：代码块 hover 显示复制按钮并写剪贴板', async () => {
  await fs.promises.writeFile(
    path.join(workspaceDir, 'README.md'),
    '# 工作区\n\n`inlineCode()` 示例\n\n```ts\nconst answer = 42;\n```\n',
    'utf-8',
  );
  await openFromSidebar('README.md');
  const page = await app.waitForPage('monaco/markdown.html', 20_000);
  await expect(page.locator('article.markdown-body h1')).toHaveText('工作区', { timeout: 20_000 });

  // 渲染页在 file:// 安全上下文里应可拿到 Clipboard API（缺失时只能走失败反馈）
  await expect.poll(async () => page.evaluate(() => typeof navigator.clipboard)).toBe('object');

  // 复制写走渲染页 navigator.clipboard：注入记录桩，断言复制文本与反馈
  await page.evaluate(() => {
    const writes: string[] = [];
    (globalThis as unknown as { __copyWrites: string[] }).__copyWrites = writes;
    Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      value: { writeText: async (text: string) => { writes.push(text); } },
    });
  });

  const block = page.locator('article.markdown-body .code-block');
  const blockButton = block.locator('.md-copy-btn');
  await expect(blockButton).toHaveCount(1);
  // 单个反引号的行内代码不挂复制按钮（整篇只有代码块那一个）
  await expect(page.locator('article.markdown-body .md-copy-btn')).toHaveCount(1);
  await expect(page.locator('article.markdown-body p code + .md-copy-btn')).toHaveCount(0);
  // 未 hover 时不可见也不吃正文点击
  await expect(blockButton).toHaveCSS('opacity', '0');

  // 代码块 hover：右上角出现复制按钮
  await block.hover();
  await expect(blockButton).toHaveCSS('opacity', '1');
  const blockBox = await block.boundingBox();
  const buttonBox = await blockButton.boundingBox();
  expect(blockBox).not.toBeNull();
  expect(buttonBox).not.toBeNull();
  if (blockBox && buttonBox) {
    expect(buttonBox.y - blockBox.y).toBeLessThanOrEqual(8);
    expect(blockBox.x + blockBox.width - (buttonBox.x + buttonBox.width)).toBeLessThanOrEqual(8);
  }
  await blockButton.click();
  await expect.poll(async () => page.evaluate(() =>
    (globalThis as unknown as { __copyWrites: string[] }).__copyWrites,
  )).toEqual(['const answer = 42;\n']);
  await expect(blockButton).toHaveClass(/copied/);
  await expect(blockButton).toContainText(/已复制|Copied/);

  // 复制后移开鼠标：按钮随 hover 结束隐藏（已复制反馈状态不把它留在屏幕上）
  await page.mouse.move(5, 5);
  await expect(blockButton).toHaveCSS('opacity', '0');
  await expect(blockButton).toHaveClass(/copied/);

  // 反馈约 2 秒后复位
  await expect(blockButton).not.toHaveClass(/copied/, { timeout: 5_000 });

  // 刷新后新内容同样重新挂上复制按钮（markdown-refresh 走同一条装饰路径）
  await fs.promises.writeFile(
    path.join(workspaceDir, 'README.md'),
    '# 刷新后\n\n```js\nconst refreshed = 1;\n```\n',
    'utf-8',
  );
  await expect(page.locator('article.markdown-body h1')).toHaveText('刷新后', { timeout: 10_000 });
  await expect(page.locator('article.markdown-body .code-block .md-copy-btn')).toHaveCount(1);
  await expect(page.locator('article.markdown-body .code-block .md-copy-label'))
    .toHaveText(/复制|Copy/);
});

test('US-38 md 链接带行号定位默认全文档', async () => {
  // 部分读取的 Read 卡片带 selectedLines：渲染视图对应不了源行号，初始落全文档
  await readViaLlm('README.md', { offset: 2, limit: 1 });

  const previewPage = await app.waitForPage('monaco/markdown.html', 20_000);
  await expect(previewPage.locator('article.markdown-body')).toBeHidden({ timeout: 10_000 });
  const sourceView = previewPage.locator('#markdown-source-view');
  await expect(sourceView).toBeVisible();
  await expect(sourceView.locator('.view-lines')).toContainText('# 工作区', { timeout: 20_000 });
});

test('US-38 specs/066 Read 卡片链接：git 非新增文件落全文并选中读取的行区间', async () => {
  // 非新增（已入库且有改动）：旧口径会落变更档；specs/066 FR-001 要求 Read 优先全文
  const file = path.join(workspaceDir, 'long-read.py');
  await fs.promises.writeFile(file, numberedLines(120), 'utf-8');
  await initGitRepoForPreview();
  await fs.promises.writeFile(file, numberedLines(120, 85, '-changed'), 'utf-8');

  // 部分读取 85-86 行（1-based 含端点）
  await readViaLlm('long-read.py', { offset: 85, limit: 2 });

  const page = await app.waitForPage('monaco/index.html', 20_000);
  await expect(page.locator('.monaco-editor')).toBeVisible({ timeout: 20_000 });
  // 初始全文：不出现 diff 编辑器，「全文」按钮高亮
  await expect(page.locator('.monaco-diff-editor')).toHaveCount(0);
  await expect(page.locator('#editor-titlebar .mode-toggle[data-mode="full"]'))
    .toHaveAttribute('aria-pressed', 'true', { timeout: 15_000 });

  // 视口跳到第 85 行附近（虚拟渲染只保留可见行）
  await expect(page.locator('.view-lines')).toContainText('line-085-changed', { timeout: 15_000 });
  await expect(page.locator('.view-lines')).not.toContainText('line-001');

  // 选中读到的 85-86 行（含端点行；单行选区为空的问题已修）。
  // Monaco 的选区是空的 `.selected-text` 覆盖层（没有文本内容），按几何与目标行求交断言。
  await expect.poll(
    () => page.evaluate(() => {
      const lines = [...document.querySelectorAll('.monaco-editor .view-line')]
        .filter((el) => /line-085-changed|line-086/.test(el.textContent ?? ''));
      const overlays = [...document.querySelectorAll('.monaco-editor .selected-text')];
      if (lines.length < 2 || overlays.length === 0) return false;
      return lines.every((line) => {
        const lineRect = line.getBoundingClientRect();
        return overlays.some((overlay) => {
          const rect = overlay.getBoundingClientRect();
          return rect.width > 0 && rect.top < lineRect.bottom && rect.bottom > lineRect.top;
        });
      });
    }),
    { timeout: 15_000 },
  ).toBe(true);
});

test('US-38 specs/066 Edit 卡片链接：git 非新增落变更档并定位编辑行（不选中）', async () => {
  const file = path.join(workspaceDir, 'long-edit.py');
  await fs.promises.writeFile(file, numberedLines(120), 'utf-8');
  await initGitRepoForPreview();

  // Read → Edit 第 95 行：Edit 卡片的 startLine / endLine = 95
  await editViaLlm('long-edit.py', 'line-095', 'line-095-edited');
  const chatPage = await app.chatPage();
  const pathLinks = chatPage.locator('button[title*="long-edit.py"]');
  await expect(pathLinks).toHaveCount(2, { timeout: 15_000 });
  await pathLinks.last().click();

  const page = await app.waitForPage('monaco/index.html', 20_000);
  await expect(page.locator('.monaco-diff-editor')).toBeVisible({ timeout: 20_000 });
  await expect(page.locator('#editor-titlebar .mode-toggle[data-mode="changes"]'))
    .toHaveAttribute('aria-pressed', 'true', { timeout: 15_000 });

  // 变更档视口滚到编辑段（修改侧可见第 95 行标记），顶部第 1 行已不可见
  const modified = page.locator('.monaco-diff-editor .editor.modified .view-lines');
  await expect(modified).toContainText('line-095-edited', { timeout: 15_000 });
  await expect(modified).not.toContainText('line-001');
  // Edit 只定位不选中
  await expect(page.locator('.monaco-diff-editor .selected-text')).toHaveCount(0);

  // 切回全文再切回变更：定位只消费一次，不重复把视口拉回第 95 行（specs/066 AC-12）
  await page.locator('#editor-titlebar .mode-toggle[data-mode="full"]').click();
  await expect(page.locator('.monaco-diff-editor')).toHaveCount(0, { timeout: 15_000 });
  await page.locator('#editor-titlebar .mode-toggle[data-mode="changes"]').click();
  await expect(page.locator('.monaco-diff-editor')).toBeVisible({ timeout: 20_000 });
  await expect(page.locator('.monaco-diff-editor .editor.modified .view-lines'))
    .not.toContainText('line-095-edited', { timeout: 10_000 });
});

test('US-38 specs/066 Edit 卡片链接：git 仓库内新增文件落全文并定位编辑段', async () => {
  // 仓库存在但文件未入库（无 HEAD 版本）：Edit 落全文并定位，不落变更档（specs/066 AC-5）
  await fs.promises.writeFile(path.join(workspaceDir, 'seed.txt'), 'seed\n', 'utf-8');
  await initGitRepoForPreview();
  const file = path.join(workspaceDir, 'long-new.py');
  await fs.promises.writeFile(file, numberedLines(120), 'utf-8');

  await editViaLlm('long-new.py', 'line-095', 'line-095-edited');
  const chatPage = await app.chatPage();
  const pathLinks = chatPage.locator('button[title*="long-new.py"]');
  await expect(pathLinks).toHaveCount(2, { timeout: 15_000 });
  await pathLinks.last().click();

  const page = await app.waitForPage('monaco/index.html', 20_000);
  await expect(page.locator('.monaco-editor')).toBeVisible({ timeout: 20_000 });
  await expect(page.locator('.monaco-diff-editor')).toHaveCount(0);
  await expect(page.locator('#editor-titlebar .mode-toggle[data-mode="full"]'))
    .toHaveAttribute('aria-pressed', 'true', { timeout: 15_000 });
  await expect(page.locator('.view-lines')).toContainText('line-095-edited', { timeout: 15_000 });
  await expect(page.locator('.view-lines')).not.toContainText('line-001');
  await expect(page.locator('.monaco-editor .selected-text')).toHaveCount(0);
});

test('US-38 specs/066 Edit 卡片链接：非 git 工作区落全文并定位编辑段（不选中）', async () => {
  // beforeEach 的工作区不是 git 仓：Edit 按「非 git」口径回落全文 + 定位（specs/066 FR-001 / FR-003）
  const file = path.join(workspaceDir, 'long-nongit.py');
  await fs.promises.writeFile(file, numberedLines(120), 'utf-8');

  await editViaLlm('long-nongit.py', 'line-095', 'line-095-edited');
  const chatPage = await app.chatPage();
  const pathLinks = chatPage.locator('button[title*="long-nongit.py"]');
  await expect(pathLinks).toHaveCount(2, { timeout: 15_000 });
  await pathLinks.last().click();

  const page = await app.waitForPage('monaco/index.html', 20_000);
  await expect(page.locator('.monaco-editor')).toBeVisible({ timeout: 20_000 });
  await expect(page.locator('.monaco-diff-editor')).toHaveCount(0);
  await expect(page.locator('#editor-titlebar .mode-toggle[data-mode="full"]'))
    .toHaveAttribute('aria-pressed', 'true', { timeout: 15_000 });
  await expect(page.locator('#editor-titlebar .mode-toggle[data-mode="changes"]')).toBeDisabled();

  // 全文视图定位到编辑段，且不创建选区
  await expect(page.locator('.view-lines')).toContainText('line-095-edited', { timeout: 15_000 });
  await expect(page.locator('.view-lines')).not.toContainText('line-001');
  await expect(page.locator('.monaco-editor .selected-text')).toHaveCount(0);
});

test('US-38 specs/066 Markdown Edit 链接：git 非新增落变更档并定位编辑行', async () => {
  const file = path.join(workspaceDir, 'long-edit.md');
  await fs.promises.writeFile(file, numberedLines(120), 'utf-8');
  await initGitRepoForPreview();

  await editViaLlm('long-edit.md', 'line-095', 'line-095-edited');
  const chatPage = await app.chatPage();
  const pathLinks = chatPage.locator('button[title*="long-edit.md"]');
  await expect(pathLinks).toHaveCount(2, { timeout: 15_000 });
  await pathLinks.last().click();

  const page = await app.waitForPage('monaco/markdown.html', 20_000);
  // 带编辑行号也必须先落变更档（旧实现 selectedLines 会强制落全文档）
  const diff = page.locator('#markdown-source-view .monaco-diff-editor');
  await expect(diff).toBeVisible({ timeout: 20_000 });
  await expect(page.locator('#markdown-titlebar .view-toggle[data-mode="changes"]'))
    .toHaveAttribute('aria-pressed', 'true', { timeout: 15_000 });
  const modified = diff.locator('.editor.modified .view-lines');
  await expect(modified).toContainText('line-095-edited', { timeout: 15_000 });
  await expect(modified).not.toContainText('line-001');
  await expect(diff.locator('.selected-text')).toHaveCount(0);
});

test('US-38 本地 Markdown 刷新保持滚动并显示删除标记', async () => {
  const lines = Array.from({ length: 80 }, (_, i) => (i === 0 ? '# 工作区' : `第 ${i} 行内容`));
  await fs.promises.writeFile(path.join(workspaceDir, 'README.md'), `${lines.join('\n\n')}\n`, 'utf-8');
  await openFromSidebar('README.md');

  const previewPage = await app.waitForPage('monaco/markdown.html', 20_000);
  await expect(previewPage.locator('article.markdown-body h1')).toHaveText('工作区', { timeout: 20_000 });
  await previewPage.evaluate(() => {
    document.scrollingElement!.scrollTop = 200;
  });
  await expect.poll(async () => previewPage.evaluate(() => document.scrollingElement!.scrollTop))
    .toBeGreaterThan(0);

  const updated = lines.map((line, i) => (i === 0 ? '# 更新后' : line));
  await fs.promises.writeFile(path.join(workspaceDir, 'README.md'), `${updated.join('\n\n')}\n`, 'utf-8');
  await expect(previewPage.locator('article.markdown-body h1')).toHaveText('更新后', { timeout: 10_000 });
  await expect.poll(async () => previewPage.evaluate(() => document.scrollingElement!.scrollTop))
    .toBeGreaterThan(100);

  await fs.promises.rm(path.join(workspaceDir, 'README.md'));
  await expect(previewPage).toHaveTitle(/文件已删除|file deleted/, { timeout: 10_000 });
});

test('Markdown 预览自绘标题栏：三个状态按钮在最小化左侧，点击后高亮跟随', async () => {
  await openFromSidebar('README.md');

  const previewPage = await app.waitForPage('monaco/markdown.html', 20_000);
  await expect(previewPage.locator('article.markdown-body h1')).toHaveText('工作区', { timeout: 20_000 });

  // 初始为渲染档：三个状态按钮里只有「渲染」高亮（specs/040 FR-002 单选）
  const full = previewPage.locator('#markdown-titlebar .view-toggle[data-mode="full"]');
  const changes = previewPage.locator('#markdown-titlebar .view-toggle[data-mode="changes"]');
  const rendered = previewPage.locator('#markdown-titlebar .view-toggle[data-mode="rendered"]');
  await expect(rendered).toBeVisible({ timeout: 10_000 });
  await expect(rendered).toHaveAttribute('aria-pressed', 'true');
  await expect(full).toHaveAttribute('aria-pressed', 'false');

  // 几何断言：状态按钮整体位于最小化按钮左侧（同一控制行内）
  const ordering = await previewPage.evaluate(() => {
    const buttons = [...document.querySelectorAll('#markdown-titlebar .controls button')];
    // 控制行顺序：[全文][变更][渲染][最小化][最大化][关闭]
    const toggleRect = buttons[buttons.length - 4].getBoundingClientRect();
    const minimizeRect = buttons[buttons.length - 3].getBoundingClientRect();
    return {
      sameRow: Math.abs(toggleRect.top - minimizeRect.top) < 1,
      toggleRight: toggleRect.right,
      minimizeLeft: minimizeRect.left,
    };
  });
  expect(ordering.sameRow).toBe(true);
  // 相邻按钮存在亚像素取整（边界差 <0.001px），留 1px 容差
  expect(ordering.toggleRight).toBeLessThanOrEqual(ordering.minimizeLeft + 1);

  // 点「全文」：渲染区隐藏，原始源文在只读编辑器（页内 Monaco）展示，高亮跟到全文
  await full.click();
  await expect(previewPage.locator('article.markdown-body')).toBeHidden();
  const sourceView = previewPage.locator('#markdown-source-view');
  await expect(sourceView).toBeVisible();
  await expect(sourceView.locator('.view-lines')).toContainText('# 工作区', { timeout: 10_000 });
  await expect(full).toHaveAttribute('aria-pressed', 'true');
  await expect(rendered).toHaveAttribute('aria-pressed', 'false');

  // 高亮是可见的（不是只有 aria）：当前档的底色与未选中的不同
  const highlight = await previewPage.evaluate(() => {
    const active = document.querySelector('#markdown-titlebar .view-toggle[data-mode="full"]') as HTMLElement;
    const idle = document.querySelector('#markdown-titlebar .view-toggle[data-mode="rendered"]') as HTMLElement;
    return {
      activeBg: getComputedStyle(active).backgroundColor,
      idleBg: getComputedStyle(idle).backgroundColor,
    };
  });
  expect(highlight.activeBg).not.toBe(highlight.idleBg);

  // 点「渲染」切回渲染视图
  await rendered.click();
  await expect(previewPage.locator('article.markdown-body h1')).toBeVisible();
  await expect(previewPage.locator('#markdown-source-view')).toBeHidden();
  await expect(rendered).toHaveAttribute('aria-pressed', 'true');
  await expect(full).toHaveAttribute('aria-pressed', 'false');
});

test('US-38 本地图片刷新保持缩放', async () => {
  const initialGif = Buffer.from(
    'R0lGODlhAQABAIAAAAAAAP///ywAAAAAAQABAAACAUwAOw==',
    'base64',
  );
  const updatedGif = Buffer.from(
    'R0lGODlhAQABAIAAAP8AAAAAACH5BAAAAAAALAAAAAABAAEAAAICRAEAOw==',
    'base64',
  );
  const imagePath = path.join(workspaceDir, 'pic.gif');
  await fs.promises.writeFile(imagePath, initialGif);
  await openFromSidebar('pic.gif');

  const viewerPage = await app.waitForPage('imageViewer', 20_000);
  const image = viewerPage.locator('#image');
  await expect(image).toBeVisible({ timeout: 20_000 });
  const before = await image.getAttribute('src');

  await viewerPage.mouse.move(450, 350);
  await viewerPage.mouse.wheel(0, -120);
  await expect(viewerPage.locator('#badge')).toHaveText('110%', { timeout: 5_000 });

  await fs.promises.writeFile(imagePath, updatedGif);
  await expect.poll(async () => image.getAttribute('src'), { timeout: 10_000 }).not.toBe(before);
  await expect(viewerPage.locator('#badge')).toHaveText('110%', { timeout: 5_000 });
});

/** 展开侧栏文件分区（只在用例开头点一次，重复点会折叠） */
async function expandFiles(): Promise<import('@playwright/test').Page> {
  const sidebar = await app.sidebarPage();
  await sidebar.locator('#filesHeader').click();
  return sidebar;
}

/** 当前存活的内置查看器窗口数（顶替路径的判据：名额只有一个） */
async function viewerWindowCount(): Promise<number> {
  const raw = await mainEval<string>(app, `(function(){try{
    const e = process.mainModule ? process.mainModule.require('electron') : require('electron');
    return JSON.stringify(e.BrowserWindow.getAllWindows()
      .filter(function(w){ try { return !w.isDestroyed() && w.webContents.getURL().indexOf('imageViewer') >= 0; } catch (err) { return false; } })
      .map(function(w){ try { return { title: w.getTitle(), bounds: w.getNormalBounds() }; } catch (err) { return null; } })
      .filter(function(item){ return item !== null; }));
  } catch (err) { return 'ERR ' + err.message; }})()`);
  return (JSON.parse(raw) as unknown[]).length;
}

/** 取唯一查看器窗口的标题与矩形（没有窗口时返回 null） */
async function viewerWindow(): Promise<{ title: string; bounds: { x: number; y: number; width: number; height: number } } | null> {
  const raw = await mainEval<string>(app, `(function(){try{
    const e = process.mainModule ? process.mainModule.require('electron') : require('electron');
    const w = e.BrowserWindow.getAllWindows().find(function(win){
      try { return !win.isDestroyed() && win.webContents.getURL().indexOf('imageViewer') >= 0; } catch (err) { return false; }
    });
    return JSON.stringify(w ? { title: w.getTitle(), bounds: w.getNormalBounds() } : null);
  } catch (err) { return 'ERR ' + err.message; }})()`);
  return JSON.parse(raw) as { title: string; bounds: { x: number; y: number; width: number; height: number } } | null;
}

/** 读 workspace-state.json 里记忆的查看器矩形（文件可能尚未创建 / 正在写） */
function savedViewerRect(): { x: number; y: number; width: number; height: number } | null {
  try {
    const state = JSON.parse(fs.readFileSync(app.stateFile, 'utf-8')) as Record<string, unknown>;
    const rect = state.viewerWindowRect as Record<string, number> | undefined;
    if (!rect) return null;
    return { x: rect.x, y: rect.y, width: rect.width, height: rect.height };
  } catch {
    return null;
  }
}

const PNG_ONE_PIXEL = Buffer.from(
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==',
  'base64',
);

/**
 * 矩形近似相等：尺寸允许 ±4px、位置允许 ±2px 的 OS/DPI 取整偏差。
 * Windows 高分屏（如 ARM64 150% 缩放）上 setBounds 与实际 bounds 之间
 * 实测出现过 ±2px 的整窗取整（520 → 522），精确相等断言会把取整当回归。
 */
function rectNear(
  actual: { x: number; y: number; width: number; height: number } | null | undefined,
  target: { x: number; y: number; width: number; height: number },
): boolean {
  return actual != null
    && Math.abs(actual.x - target.x) <= 2
    && Math.abs(actual.y - target.y) <= 2
    && Math.abs(actual.width - target.width) <= 4
    && Math.abs(actual.height - target.height) <= 4;
}

function expectRectNear(
  actual: { x: number; y: number; width: number; height: number } | null | undefined,
  target: { x: number; y: number; width: number; height: number },
): void {
  expect(
    rectNear(actual, target),
    `矩形应为 ${JSON.stringify(target)}，实得 ${JSON.stringify(actual)}（允许 DPI 取整偏差 ±2/±4）`,
  ).toBe(true);
}

test('US-38 查看器单实例顶替：再开一张图沿用同一窗口，旧窗口被销毁', async () => {
  await fs.promises.writeFile(path.join(workspaceDir, 'pic-a.png'), PNG_ONE_PIXEL);
  await fs.promises.writeFile(path.join(workspaceDir, 'pic-b.png'), PNG_ONE_PIXEL);
  const sb = await expandFiles();

  await sb.locator('.file-row[data-path="pic-a.png"]').dblclick();
  const firstPage = await app.waitForPage('imageViewer', 20_000);
  await expect(firstPage.locator('#image')).toBeVisible({ timeout: 20_000 });
  await expect(firstPage).toHaveTitle('pic-a.png', { timeout: 10_000 });
  expect(await viewerWindowCount()).toBe(1);

  // 再开第二张：名额被顶替，不叠开第二个查看器窗口
  await sb.locator('.file-row[data-path="pic-b.png"]').dblclick();
  // 轮询「存活窗口的标题」而不是窗口数——顶替发生前后窗口数都是 1，
  // 对「旧窗口尚未销毁」的采样窗口不敏感，直接数窗口会过早放行读到旧图
  await expect.poll(async () => (await viewerWindow())?.title, { timeout: 15_000 }).toBe('pic-b.png');
  // 标题已是新图后再等旧窗口销毁完（数量收敛到 1）：两件事不同步，得分别等
  await expect.poll(viewerWindowCount, { timeout: 15_000 }).toBe(1);
  // 旧页面已被销毁：上下文里只剩一个查看器页面，且是新的那张图
  // （窗口销毁与页面列表更新不同步，数量也用轮询收敛）
  await expect.poll(
    () => app.context.pages().filter((p) => p.url().includes('imageViewer')).length,
    { timeout: 15_000 },
  ).toBe(1);
  const viewerPages = app.context.pages().filter((p) => p.url().includes('imageViewer'));
  await expect(viewerPages[0].locator('#image')).toBeVisible({ timeout: 20_000 });
  await expect(viewerPages[0]).toHaveTitle('pic-b.png', { timeout: 10_000 });
});

test('US-38 查看器窗口位置记忆：移动后关闭，再开沿用上次矩形', async () => {
  await fs.promises.writeFile(path.join(workspaceDir, 'pic.png'), PNG_ONE_PIXEL);
  const sb = await expandFiles();

  await sb.locator('.file-row[data-path="pic.png"]').dblclick();
  const viewerPage = await app.waitForPage('imageViewer', 20_000);
  await expect(viewerPage.locator('#image')).toBeVisible({ timeout: 20_000 });

  // 把窗口摆到主屏工作区内的一块确定矩形（planViewerSlotBounds 只做可见性校验，不改尺寸）
  const target = JSON.parse(await mainEval<string>(app, `(function(){try{
    const e = process.mainModule ? process.mainModule.require('electron') : require('electron');
    const wa = e.screen.getPrimaryDisplay().workArea;
    const w = e.BrowserWindow.getAllWindows().find(function(win){
      return !win.isDestroyed() && win.webContents.getURL().indexOf('imageViewer') >= 0;
    });
    if (!w) return 'no-window';
    const rect = { x: wa.x + 80, y: wa.y + 60, width: 720, height: 520 };
    w.setBounds(rect);
    return JSON.stringify(rect);
  } catch (err) { return 'ERR ' + err.message; }})()`)) as { x: number; y: number; width: number; height: number };
  expectRectNear((await viewerWindow())?.bounds, target);

  // 矩形落盘有 2s 防抖：等状态文件里出现同一矩形（轮询谓词本身，
  // 不能用 toBeDefined——savedViewerRect 无矩形时返回 null，会立即放行）
  await expect.poll(() => rectNear(savedViewerRect(), target), { timeout: 15_000 }).toBe(true);

  // 关闭查看器（close 时补记一次最终矩形），再打开同一张图
  const closed = await mainEval<string>(app, `(function(){try{
    const e = process.mainModule ? process.mainModule.require('electron') : require('electron');
    const w = e.BrowserWindow.getAllWindows().find(function(win){
      return !win.isDestroyed() && win.webContents.getURL().indexOf('imageViewer') >= 0;
    });
    if (!w) return 'no-window';
    w.close();
    return 'ok';
  } catch (err) { return 'ERR ' + err.message; }})()`);
  expect(closed).toBe('ok');
  await expect.poll(viewerWindowCount, { timeout: 15_000 }).toBe(0);

  await sb.locator('.file-row[data-path="pic.png"]').dblclick();
  // 轮询「重开窗口的矩形与记忆一致」这一个谓词：先数窗口再取窗口是两次独立
  // mainEval 采样，之间窗口仍可能在创建/销毁（实测出现过计数=1、取窗口=null
  // 的互相矛盾），拆开采样会让断言采到两个不同的窗口
  await expect.poll(async () => rectNear((await viewerWindow())?.bounds, target), { timeout: 20_000 }).toBe(true);
});

// ==================== 变更视图（specs/040） ====================

/** 把当前 e2e 工作区初始化成 git 仓并提交基线（变更视图的相对 HEAD 对比需要它） */
async function initGitRepoForPreview(): Promise<void> {
  const { execFile } = await import('node:child_process');
  const { promisify } = await import('node:util');
  const exec = promisify(execFile);
  const run = (...args: string[]): Promise<unknown> => exec('git', ['-C', workspaceDir, ...args], { windowsHide: true });
  await run('init', '-q');
  await run('config', 'user.email', 'e2e@t');
  await run('config', 'user.name', 'e2e');
  await run('add', '-A');
  await run('commit', '-q', '-m', 'base');
}

test('US-38 specs/040 AC-1/FR-001 文本文件变更视图：文件树打开落全文，点变更为左右对比', async () => {
  await initGitRepoForPreview();
  // 让 notes.py 相对 HEAD 有改动（基线已入库原内容）
  await fs.promises.writeFile(path.join(workspaceDir, 'notes.py'), 'def main():\n    print("changed")\n');

  await openFromSidebar('notes.py');
  const page = await app.waitForPage('monaco/index.html', 20_000);
  // 文件树来源恒落全文档：两个状态按钮里「全文」高亮（specs/040 FR-002 单选）
  const full = page.locator('#editor-titlebar .mode-toggle[data-mode="full"]');
  const changes = page.locator('#editor-titlebar .mode-toggle[data-mode="changes"]');
  await expect(changes).toBeVisible({ timeout: 15_000 });
  await expect(full).toHaveAttribute('aria-pressed', 'true');
  await expect(changes).toHaveAttribute('aria-pressed', 'false');
  await expect(page.locator('#container')).toBeVisible();

  // 正文区占满标题栏以下的全部高度：空态是 `hidden` 的初始态，它一旦参与布局就会
  // 与 `#container` 均分剩余高度（正文只剩下半屏，上半屏一片空白）
  const layout = await page.evaluate(() => {
    const bar = document.getElementById('editor-titlebar') as HTMLElement;
    const empty = document.getElementById('empty-state') as HTMLElement;
    const container = document.getElementById('container') as HTMLElement;
    const barRect = bar.getBoundingClientRect();
    const containerRect = container.getBoundingClientRect();
    return {
      emptyDisplay: getComputedStyle(empty).display,
      barBottom: barRect.bottom,
      containerTop: containerRect.top,
      containerBottom: containerRect.bottom,
      viewportHeight: window.innerHeight,
    };
  });
  expect(layout.emptyDisplay).toBe('none');
  expect(Math.abs(layout.containerTop - layout.barBottom)).toBeLessThanOrEqual(1);
  expect(Math.abs(layout.containerBottom - layout.viewportHeight)).toBeLessThanOrEqual(1);

  // 点「变更」→ 主进程取两侧原文，页面建 DiffEditor；高亮跟到变更
  await changes.click();
  await expect(page.locator('.monaco-diff-editor')).toBeVisible({ timeout: 20_000 });
  await expect(page.locator('#container')).toBeVisible();
  await expect(changes).toHaveAttribute('aria-pressed', 'true');
  await expect(full).toHaveAttribute('aria-pressed', 'false');
  // 高亮是可见的（不是只有 aria）：当前档的底色与未选中的不同
  const highlight = await page.evaluate(() => {
    const active = document.querySelector('#editor-titlebar .mode-toggle[data-mode="changes"]') as HTMLElement;
    const idle = document.querySelector('#editor-titlebar .mode-toggle[data-mode="full"]') as HTMLElement;
    return {
      activeBg: getComputedStyle(active).backgroundColor,
      idleBg: getComputedStyle(idle).backgroundColor,
    };
  });
  expect(highlight.activeBg).not.toBe(highlight.idleBg);
  // 点「全文」切回
  await full.click();
  await expect(page.locator('.monaco-diff-editor')).toHaveCount(0, { timeout: 15_000 });
  await expect(full).toHaveAttribute('aria-pressed', 'true');
});

test('US-38 specs/040 FR-002 文本窗口：变更档回放缓存应答，再次点「变更」仍回到左右对比', async () => {
  await initGitRepoForPreview();
  await fs.promises.writeFile(path.join(workspaceDir, 'notes.py'), 'def main():\n    print("changed")\n');

  await openFromSidebar('notes.py');
  const page = await app.waitForPage('monaco/index.html', 20_000);
  const full = page.locator('#editor-titlebar .mode-toggle[data-mode="full"]');
  const changes = page.locator('#editor-titlebar .mode-toggle[data-mode="changes"]');
  await expect(changes).toBeVisible({ timeout: 15_000 });

  // 第一轮：全文 → 变更 → 全文（应答这一轮就已经缓存下来）
  await changes.click();
  await expect(page.locator('.monaco-diff-editor')).toBeVisible({ timeout: 20_000 });
  await full.click();
  await expect(page.locator('.monaco-diff-editor')).toHaveCount(0, { timeout: 15_000 });

  // 第二轮：再点「变更」用的是缓存应答（不重新请求），diff 必须照样出现；
  // 缓存回放走请求 id 校验时会被当成过期回包丢掉，表现为「点了没反应」
  await changes.click();
  await expect(page.locator('.monaco-diff-editor')).toBeVisible({ timeout: 20_000 });
  await expect(changes).toHaveAttribute('aria-pressed', 'true');
  await expect(full).toHaveAttribute('aria-pressed', 'false');

  // 第三轮：来回切仍然有效（缓存不会因为回放一次就失效）
  await full.click();
  await expect(page.locator('.monaco-diff-editor')).toHaveCount(0, { timeout: 15_000 });
  await changes.click();
  await expect(page.locator('.monaco-diff-editor')).toBeVisible({ timeout: 20_000 });
});

test('US-38 specs/040 FR-002 文本窗口：缓存的是空态时同样回放（再次点「变更」仍给「没有改动」）', async () => {
  await initGitRepoForPreview();
  // notes.py 与 HEAD 一致：变更档走空态，回放的应答 kind 是 `empty` 而不是 `diff`
  await openFromSidebar('notes.py');
  const page = await app.waitForPage('monaco/index.html', 20_000);
  const full = page.locator('#editor-titlebar .mode-toggle[data-mode="full"]');
  const changes = page.locator('#editor-titlebar .mode-toggle[data-mode="changes"]');
  await expect(changes).toBeVisible({ timeout: 15_000 });

  await changes.click();
  await expect(page.locator('#empty-state')).toHaveText('没有改动', { timeout: 20_000 });
  await full.click();
  await expect(page.locator('#empty-state')).toBeHidden({ timeout: 15_000 });

  // 第二次进变更档：缓存回放同样要落到空态，而不是停在全文档
  await changes.click();
  await expect(page.locator('#empty-state')).toHaveText('没有改动', { timeout: 20_000 });
  await expect(changes).toHaveAttribute('aria-pressed', 'true');
});

test('US-38 specs/040 AC-2/FR-001 没有改动的文件点变更显示空态（不是空白编辑器）', async () => {
  await initGitRepoForPreview();
  // README.md 未改动（基线就是工作区当前内容）
  await openFromSidebar('README.md');
  const page = await app.waitForPage('monaco/markdown.html', 20_000);
  const full = page.locator('#markdown-titlebar .view-toggle[data-mode="full"]');
  const changes = page.locator('#markdown-titlebar .view-toggle[data-mode="changes"]');
  await expect(changes).toBeVisible({ timeout: 15_000 });
  await changes.click();
  // Markdown 的变更档：正文区换 diff，没有改动时给「没有改动」
  await expect(page.locator('#markdown-source-view')).toContainText('没有改动', { timeout: 20_000 });
  // 「全文」是另一个状态：点它离开变更档回到源文全文
  await full.click();
  await expect(page.locator('#markdown-source-view')).not.toContainText('没有改动', { timeout: 20_000 });
  await expect(page.locator('#markdown-source-view .view-lines')).toContainText('# 工作区', { timeout: 20_000 });
});

test('US-38 specs/040 AC-3/AC-4/FR-002 Markdown 三态单选：全文 / 变更 / 渲染互斥，当前档高亮', async () => {
  await initGitRepoForPreview();
  // 制造真实改动：干净文件在变更档会走空态，看不到 DiffEditor
  await fs.promises.writeFile(path.join(workspaceDir, 'README.md'), '# 工作区\n\n改过的内容。\n');
  await openFromSidebar('README.md');
  const page = await app.waitForPage('monaco/markdown.html', 20_000);
  await expect(page.locator('article.markdown-body h1')).toBeVisible({ timeout: 20_000 });

  // 顺序（AC-3）：全文、变更、渲染 三个状态按钮从左到右
  const order = await page.evaluate(() =>
    [...document.querySelectorAll('#markdown-titlebar .controls button')].slice(0, 3).map((b) => b.textContent ?? ''));
  expect(order[0]).toMatch(/全文|Full text/);
  expect(order[1]).toMatch(/变更|Changes/);
  expect(order[2]).toMatch(/渲染|Rendered/);

  const full = page.locator('#markdown-titlebar .view-toggle[data-mode="full"]');
  const changes = page.locator('#markdown-titlebar .view-toggle[data-mode="changes"]');
  const rendered = page.locator('#markdown-titlebar .view-toggle[data-mode="rendered"]');
  // 任何时刻恰好一个按钮高亮（单选）
  const pressed = async (): Promise<string[]> => page.evaluate(() =>
    [...document.querySelectorAll('#markdown-titlebar .view-toggle')]
      .filter((b) => b.getAttribute('aria-pressed') === 'true')
      .map((b) => (b as HTMLElement).dataset.mode ?? ''));
  expect(await pressed()).toEqual(['rendered']);

  // 点「变更」→ 变更档（diff），高亮只有变更
  await changes.click();
  await expect(page.locator('#markdown-source-view .monaco-diff-editor')).toBeVisible({ timeout: 20_000 });
  expect(await pressed()).toEqual(['changes']);

  // 点「渲染」→ 渲染视图，diff 容器藏起来（同一份 diff 事实不再参与显示）
  await rendered.click();
  await expect(page.locator('article.markdown-body h1')).toBeVisible({ timeout: 15_000 });
  await expect(page.locator('#markdown-source-view')).toBeHidden();
  expect(await pressed()).toEqual(['rendered']);

  // 点「全文」→ 全文档；点「变更」仍直接回到 diff（应答已缓存，不重新请求）
  await full.click();
  await expect(page.locator('#markdown-source-view .view-lines')).toContainText('# 工作区', { timeout: 20_000 });
  expect(await pressed()).toEqual(['full']);
  await changes.click();
  await expect(page.locator('#markdown-source-view .monaco-diff-editor')).toBeVisible({ timeout: 20_000 });
  expect(await pressed()).toEqual(['changes']);
});

test('US-38 specs/040 AC-5/AC-7/FR-003 打开来源决定初始视图：文件树落全文，新增文件亦全文', async () => {
  await initGitRepoForPreview();
  // 新增（未跟踪）文件：从文件树打开恒全文，且变更档按钮仍可用（会展示空→全文）
  await fs.promises.writeFile(path.join(workspaceDir, 'brand-new.py'), 'print(1)\n');
  await openFromSidebar('brand-new.py');
  const page = await app.waitForPage('monaco/index.html', 20_000);
  const changes = page.locator('#editor-titlebar .mode-toggle[data-mode="changes"]');
  await expect(changes).toBeVisible({ timeout: 15_000 });
  await expect(changes).toBeEnabled();
  // 全文视图已渲染（没有直接进 diff）
  await expect(page.locator('#editor-titlebar .mode-toggle[data-mode="full"]')).toHaveAttribute('aria-pressed', 'true');
  await expect(page.locator('.monaco-diff-editor')).toHaveCount(0);
  await expect(page.locator('#container')).toBeVisible();
});

test('US-38 specs/040 AC-9/FR-004 非 git 工作区：变更状态按钮置灰并给出原因', async () => {
  // beforeEach 的工作区不是 git 仓
  await openFromSidebar('notes.py');
  const page = await app.waitForPage('monaco/index.html', 20_000);
  const changes = page.locator('#editor-titlebar .mode-toggle[data-mode="changes"]');
  await expect(changes).toBeVisible({ timeout: 15_000 });
  await expect(changes).toBeDisabled();
  await expect(changes).toHaveAttribute('title', /不在 git 仓库内/);
  // 全文档不依赖 git，照常可点
  await expect(page.locator('#editor-titlebar .mode-toggle[data-mode="full"]')).toBeEnabled();
});


