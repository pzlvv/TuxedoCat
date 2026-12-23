import * as fs from 'fs';
import * as os from 'os';
import * as path from 'path';
import { fileURLToPath, pathToFileURL } from 'url';
import { EXTENSION_NAME } from '../config/project';
import { classifyFileForOpen } from '../../electron/fileTypes';
import { cleanupHtmlTempFiles } from '../../electron/htmlTempFiles';
import {
  lineTargetForLink,
  openLocalWorkspaceFile,
  openOverlayWorkspaceFile,
  openRemoteWorkspaceFile,
  openSourceForLink,
  OVERLAY_BINARY_UNSUPPORTED,
  resolveInitialView,
  REMOTE_BINARY_UNSUPPORTED,
  type FileOpenBridge,
  type RemoteFileReader,
} from '../../electron/fileOpen';
import { getMarkdownPreviewBodyHtml } from '../host/markdownHtml';
import { resolveOverlayOpenTarget, workViewRelForOpen } from '../host/overlayOpenResolve';
import { createChecker, runTests } from './helpers/harness';

/**
 * 侧栏「双击打开」的分流与 Markdown 预览正文生成（US-42 验收 6 / specs/071）。
 *
 * 覆盖点：
 * - `classifyFileForOpen`：markdown / html / 文本 / 图片 / 二进制 / 嗅探分流；
 * - `openLocalWorkspaceFile` / `openRemoteWorkspaceFile`：Markdown 走
 *   `openMarkdownViewer`，文本 / 图片 / 系统应用分流不回归，远程二进制仍拒绝；
 *   HTML 文件视图双击交浏览器（本地真实路径 `file://`、远程落本机临时副本）、
 *   差异视图仍落内置查看器；
 * - `openOverlayWorkspaceFile`：HTML 只在 `filesView` 入口落临时副本交浏览器，
 *   链接（`link`）与差异视图仍进内置查看器；
 * - `getMarkdownPreviewBodyHtml`：GFM 渲染 + 内容净化（原生 HTML 转义、危险协议
 *   链接降级、安全链接带 noopener）。页面样式（标题栏 / 三档状态按钮 / 配色）归
 *   `electron/monaco/markdown.css`，不在本模块。
 *
 * 运行方式：npm run test:all -- fileOpen
 */

/** 记录调用序列的假 bridge（编排逻辑不碰窗口，只验证「路由到哪个出口」） */
function recordingBridge(calls: { method: string; init: unknown }[]): FileOpenBridge {
  return {
    openMarkdownViewer: (init) => void calls.push({ method: 'markdown', init }),
    openImageViewer: (init) => void calls.push({ method: 'image', init }),
    openTextViewer: (init) => void calls.push({ method: 'text', init }),
    openLocalFile: (filePath) => void calls.push({ method: 'local', init: filePath }),
    openWithSystemApp: async (filePath) => void calls.push({ method: 'system', init: filePath }),
    openInBrowser: async (url) => void calls.push({ method: 'browser', init: url }),
  };
}

/** 记录调用序列、且浏览器拉起可控失败的假 bridge（specs/071 FR-004 回滚用例用） */
function failingBrowserBridge(calls: { method: string; init: unknown }[]): FileOpenBridge {
  return {
    ...recordingBridge(calls),
    openInBrowser: async (url) => {
      calls.push({ method: 'browser', init: url });
      throw new Error('browser launch failed');
    },
  };
}

/** 远程读原语假实现：内容预先放在 Map 里（远程编排不真连 SSH） */
function fakeReader(files: Map<string, string | Buffer>): RemoteFileReader {
  const get = (abs: string) => {
    const content = files.get(abs);
    if (content === undefined) throw new Error(`no fixture: ${abs}`);
    return content;
  };
  return {
    readText: async (abs) => String(get(abs)),
    readBytes: async (abs) => Buffer.isBuffer(get(abs)) ? (get(abs) as Buffer) : Buffer.from(String(get(abs))),
    readHead: async (abs, maxBytes) => {
      const bytes = Buffer.isBuffer(get(abs)) ? (get(abs) as Buffer) : Buffer.from(String(get(abs)));
      return bytes.subarray(0, maxBytes);
    },
  };
}

runTests('fileOpen + markdown 预览', async () => {
  const { check, finish } = createChecker();

  // ── classifyFileForOpen ──
  check('md 分流为 markdown', classifyFileForOpen('README.md') === 'markdown');
  check('markdown 分流为 markdown', classifyFileForOpen('notes.markdown') === 'markdown');
  check('大小写不敏感', classifyFileForOpen('README.MD') === 'markdown');
  check('txt 分流为 text', classifyFileForOpen('notes.txt') === 'text');
  // specs/071：HTML 从代码类拆出为独立打开类型（大小写不敏感）
  check('html 分流为 html', classifyFileForOpen('index.html') === 'html');
  check('htm 分流为 html', classifyFileForOpen('page.HTM') === 'html');
  check('代码扩展名分流为 text', classifyFileForOpen('main.ts') === 'text');
  check('png 分流为 image', classifyFileForOpen('logo.png') === 'image');
  check('zip 分流为 binary', classifyFileForOpen('a.zip') === 'binary');
  check('未知扩展名分流为 sniff', classifyFileForOpen('Makefile.orig') === 'sniff');

  // ── 本地分流 ──
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'tuxedo-fileopen-'));
  try {
    fs.writeFileSync(path.join(tmp, 'doc.md'), '# 标题\n\n正文 **加粗**\n');
    fs.writeFileSync(path.join(tmp, 'note.txt'), 'plain');
    fs.writeFileSync(path.join(tmp, 'logo.png'), Buffer.from([0x89, 0x50, 0x4e, 0x47]));
    const localCalls: { method: string; init: unknown }[] = [];
    await openLocalWorkspaceFile(recordingBridge(localCalls), tmp, 'doc.md', 'tree', async () => ({ inGit: false, hasHeadVersion: false }));
    check('本地 md → Markdown 预览出口', localCalls.length === 1 && localCalls[0].method === 'markdown');
    check(
      '本地 md 预览带文件名与内容',
      localCalls.length === 1
        && (localCalls[0].init as { title: string; content: string }).title === 'doc.md'
        && (localCalls[0].init as { title: string; content: string }).content.includes('# 标题'),
    );
    check(
      '本地 md 带本地监听目标',
      localCalls.length === 1
        && JSON.stringify((localCalls[0].init as { watchTarget: unknown }).watchTarget)
          === JSON.stringify({ kind: 'local', filePath: path.join(tmp, 'doc.md') }),
    );

    localCalls.length = 0;
    await openLocalWorkspaceFile(recordingBridge(localCalls), tmp, 'logo.png', 'tree', async () => ({ inGit: false, hasHeadVersion: false }));
    check(
      '本地图片带本地监听目标',
      localCalls.length === 1
        && localCalls[0].method === 'image'
        && JSON.stringify((localCalls[0].init as { watchTarget: unknown }).watchTarget)
          === JSON.stringify({ kind: 'local', filePath: path.join(tmp, 'logo.png') }),
    );

    localCalls.length = 0;
    await openLocalWorkspaceFile(recordingBridge(localCalls), tmp, 'note.txt', 'tree', async () => ({ inGit: false, hasHeadVersion: false }));
    check('本地 txt 走文本查看器出口（带初始视图）', localCalls.length === 1 && localCalls[0].method === 'text'
      && (localCalls[0].init as { initialView: string }).initialView === 'full');

    // specs/071：本地 HTML 文件视图双击 → 真实路径的 file:// 交系统浏览器（不落临时文件）
    fs.writeFileSync(path.join(tmp, 'page.html'), '<!doctype html><link rel="stylesheet" href="./style.css">');
    fs.writeFileSync(path.join(tmp, 'PAGE.HTM'), '<h1>hi</h1>');
    localCalls.length = 0;
    await openLocalWorkspaceFile(
      recordingBridge(localCalls), tmp, 'page.html', 'tree', async () => ({ inGit: false, hasHeadVersion: false }),
    );
    check('本地 html 文件视图 → 浏览器出口', localCalls.length === 1 && localCalls[0].method === 'browser');
    check(
      '本地 html 打开地址是真实路径的 file:// URL',
      localCalls.length === 1 && localCalls[0].init === pathToFileURL(path.join(tmp, 'page.html')).href,
    );
    localCalls.length = 0;
    await openLocalWorkspaceFile(
      recordingBridge(localCalls), tmp, 'PAGE.HTM', 'tree', async () => ({ inGit: false, hasHeadVersion: false }),
    );
    check(
      '本地大写 .HTM 同样走浏览器（真实路径 file://）',
      localCalls.length === 1
        && localCalls[0].method === 'browser'
        && localCalls[0].init === pathToFileURL(path.join(tmp, 'PAGE.HTM')).href,
    );

    // specs/071：差异视图双击 HTML 仍落内置查看器的变更档
    const htmlDiffCalls: { method: string; init: unknown }[] = [];
    await openLocalWorkspaceFile(
      recordingBridge(htmlDiffCalls), tmp, 'page.html', 'changes',
      async () => ({ inGit: true, hasHeadVersion: true }),
    );
    check('本地 html 差异视图仍走文本查看器', htmlDiffCalls.length === 1 && htmlDiffCalls[0].method === 'text');
    check(
      '本地 html 差异视图落变更档并带本地 diffSource',
      (htmlDiffCalls[0]?.init as { initialView?: string }).initialView === 'changes'
        && JSON.stringify((htmlDiffCalls[0]?.init as { diffSource?: unknown }).diffSource)
          === JSON.stringify({ kind: 'local', root: tmp, rel: 'page.html' }),
    );

    // specs/071 FR-004：本地 HTML 缺失时不拉起浏览器、错误原样上抛
    const missingCalls: { method: string; init: unknown }[] = [];
    let missingError = '';
    try {
      await openLocalWorkspaceFile(
        recordingBridge(missingCalls), tmp, 'missing.html', 'tree', async () => ({ inGit: false, hasHeadVersion: false }),
      );
    } catch (err) {
      missingError = err instanceof Error ? err.message : String(err);
    }
    check('本地 html 不存在时不拉起浏览器并上抛 ENOENT', missingError.includes('ENOENT') && missingCalls.length === 0);

    localCalls.length = 0;
    let escaped = false;
    try {
      await openLocalWorkspaceFile(recordingBridge(localCalls), tmp, '../doc.md', 'tree', async () => ({ inGit: false, hasHeadVersion: false }));
    } catch {
      escaped = true;
    }
    check('越界路径仍拒绝', escaped && localCalls.length === 0);

  // 接线：hasHeadVersion 的返回值真的影响初始视图（判定只在主进程做一次）
  const diffCalls: { method: string; init: unknown }[] = [];
  // hasHeadVersion 的返回值是「文件有 HEAD 版本」（true = 非新增）
  await openLocalWorkspaceFile(
    recordingBridge(diffCalls), tmp, 'doc.md', 'changes',
    async () => ({ inGit: true, hasHeadVersion: true }),
  );
  check('changes 来源 + 有 HEAD 版本 → 初始落变更视图',
    diffCalls.length === 1
      && (diffCalls[0].init as { initialView: string }).initialView === 'changes');
  check('磁盘来源带 kind 判别值（与 overlay / remote 来源互斥）',
    JSON.stringify((diffCalls[0]?.init as { diffSource: unknown }).diffSource)
      === JSON.stringify({ kind: 'local', root: tmp, rel: 'doc.md' }));
  diffCalls.length = 0;
  await openLocalWorkspaceFile(
    recordingBridge(diffCalls), tmp, 'doc.md', 'changes',
    async () => ({ inGit: true, hasHeadVersion: false }),
  );
  check('changes 来源 + 新增文件 → 初始落全文',
    diffCalls.length === 1
      && (diffCalls[0].init as { initialView: string }).initialView === 'full');

  diffCalls.length = 0;
  await openLocalWorkspaceFile(
    recordingBridge(diffCalls), tmp, 'doc.md', 'changes',
    async () => ({ inGit: false, hasHeadVersion: false }),
  );
  check('非 git 工作区：不传 diffSource（变更按钮置灰，AC-9）',
    diffCalls.length === 1
      && (diffCalls[0].init as { diffSource: unknown }).diffSource === null
      && (diffCalls[0].init as { initialView: string }).initialView === 'full');

  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }

  // ── Overlay 对话分流（specs/046 FR-003 / specs/047 FR-004）──
  {
    // 内容与 HEAD 版本都由 Core 提供（宿主不读盘、也读不到视图里的 `.git`），
    // 这里用假取数原语记录请求过的相对路径
    const requested: string[] = [];
    const overlayReader = (diff: {
      ok: true; kind: 'git'; before: string | null; after: string;
    } | { ok: true; kind: 'not-a-git-workspace'; after: string }) => ({
      sessionId: 'sess-overlay',
      readDiff: async (rel: string) => {
        requested.push(rel);
        return diff;
      },
    });
    const overlayRoot = path.join(os.tmpdir(), 'tuxedo-overlay-root');

    // 有 HEAD 版本且已改动：「变更」来源 + 变更档初始视图（AC-10）
    const mdCalls: { method: string; init: unknown }[] = [];
    await openOverlayWorkspaceFile(
      recordingBridge(mdCalls),
      overlayReader({ ok: true, kind: 'git', before: 'a\nb\n', after: 'a\nB\n' }),
      overlayRoot, 'doc.md', 'changes', null, 'filesView',
    );
    check('Overlay md → Markdown 预览出口', mdCalls.length === 1 && mdCalls[0].method === 'markdown');
    check('Overlay md 内容来自 Core 而非磁盘',
      (mdCalls[0]?.init as { content: string }).content === 'a\nB\n');
    check('Overlay 视图不给 watchTarget（视图路径宿主看不到）',
      (mdCalls[0]?.init as { watchTarget: unknown }).watchTarget === null);
    check('Overlay 非新增文件给出 overlay 来源（变更视图由 Core 取两侧原文）',
      JSON.stringify((mdCalls[0]?.init as { diffSource: unknown }).diffSource)
        === JSON.stringify({ kind: 'overlay', sessionId: 'sess-overlay', rel: 'doc.md' }));
    check('Overlay 变更来源 + 有 HEAD 版本 → 初始落变更视图',
      (mdCalls[0]?.init as { initialView: string }).initialView === 'changes');

    // 新增文件（before === null）：任何来源都落全文，且不给 diffSource（AC-11）
    const txtCalls: { method: string; init: unknown }[] = [];
    await openOverlayWorkspaceFile(
      recordingBridge(txtCalls),
      overlayReader({ ok: true, kind: 'git', before: null, after: 'brand new\n' }),
      overlayRoot, 'note.txt', 'changes', null, 'filesView',
    );
    check('Overlay 文本 → 文本查看器出口', txtCalls.length === 1 && txtCalls[0].method === 'text');
    check('Overlay 新增文件初始落全文（没有可对比的旧版本）',
      (txtCalls[0]?.init as { initialView: string }).initialView === 'full');
    check('Overlay 新增文件不给 diffSource',
      (txtCalls[0]?.init as { diffSource: unknown }).diffSource === null);
    check('请求的相对路径是约定格式', requested.includes('note.txt'));

    // 非 git 工作区：只有内容，变更视图不适用（AC-9 同口径）
    const nonGitCalls: { method: string; init: unknown }[] = [];
    await openOverlayWorkspaceFile(
      recordingBridge(nonGitCalls),
      overlayReader({ ok: true, kind: 'not-a-git-workspace', after: 'plain\n' }),
      overlayRoot, 'note.txt', 'changes', null, 'filesView',
    );
    check('Overlay 非 git 工作区落全文',
      (nonGitCalls[0]?.init as { initialView: string }).initialView === 'full');
    check('Overlay 非 git 工作区不给 diffSource',
      (nonGitCalls[0]?.init as { diffSource: unknown }).diffSource === null);

    // 行目标透传（specs/066）：Read 的 select=true / Edit 的 select=false 都原样给到窗口层
    const targetCalls: { method: string; init: unknown }[] = [];
    await openOverlayWorkspaceFile(
      recordingBridge(targetCalls),
      overlayReader({ ok: true, kind: 'git', before: 'a\nb\n', after: 'a\nB\n' }),
      overlayRoot, 'note.txt', 'readLink', { start: 2, end: 2, select: true }, 'link',
    );
    check(
      'Overlay 行目标原样透传（select 在目标里）',
      JSON.stringify((targetCalls[0]?.init as { lineTarget: unknown }).lineTarget)
        === JSON.stringify({ start: 2, end: 2, select: true }),
    );

    // 取数失败：错误如实上抛，不打开空窗口
    let failed = '';
    try {
      await openOverlayWorkspaceFile(
        recordingBridge([]),
        { sessionId: 'sess-overlay', readDiff: async () => ({ ok: false as const, error: '视图未建立' }) },
        overlayRoot, 'note.txt', 'tree', null, 'filesView',
      );
    } catch (err) {
      failed = err instanceof Error ? err.message : String(err);
    }
    check('Overlay 取数失败时上抛原错误', failed === '视图未建立');

    const okReader = overlayReader({ ok: true, kind: 'git', before: 'x\n', after: 'x\n' });

    // 图片 / 二进制在 Overlay 对话里不支持打开
    for (const name of ['logo.png', 'a.zip']) {
      let rejected = '';
      try {
        await openOverlayWorkspaceFile(recordingBridge([]), okReader, overlayRoot, name, 'tree', null, 'filesView');
      } catch (err) {
        rejected = err instanceof Error ? err.message : String(err);
      }
      check(`Overlay 拒绝打开 ${name}`, rejected === OVERLAY_BINARY_UNSUPPORTED);
    }

    // 越界路径与本地同一份校验
    let escaped = '';
    try {
      await openOverlayWorkspaceFile(recordingBridge([]), okReader, overlayRoot, '../etc/passwd', 'tree', null, 'filesView');
    } catch (err) {
      escaped = err instanceof Error ? err.message : String(err);
    }
    check('Overlay 拒绝越界路径', escaped.includes('escapes the workspace root'));

    // ── specs/071：Overlay HTML 只认文件视图双击入口 ──
    const htmlViewCalls: { method: string; init: unknown }[] = [];
    await openOverlayWorkspaceFile(
      recordingBridge(htmlViewCalls),
      overlayReader({ ok: true, kind: 'git', before: '<p>disk</p>', after: '<p>view</p>' }),
      overlayRoot, 'index.html', 'tree', null, 'filesView',
    );
    check('Overlay html 文件视图 → 浏览器出口', htmlViewCalls.length === 1 && htmlViewCalls[0].method === 'browser');
    const overlayTemp = htmlViewCalls.length === 1 && htmlViewCalls[0].method === 'browser'
      ? fileURLToPath(String(htmlViewCalls[0].init))
      : '';
    check('Overlay html 临时副本保留 basename', path.basename(overlayTemp) === 'index.html');
    check(
      'Overlay html 临时副本内容来自 Core 视图而非磁盘',
      overlayTemp !== '' && fs.readFileSync(overlayTemp, 'utf8') === '<p>view</p>',
    );

    // 对话内链接（link 入口）仍进内置文本查看器，并保留链接来源的初始视图与行目标
    const overlayLinkCalls: { method: string; init: unknown }[] = [];
    await openOverlayWorkspaceFile(
      recordingBridge(overlayLinkCalls),
      overlayReader({ ok: true, kind: 'git', before: '<p>a</p>', after: '<p>B</p>' }),
      overlayRoot, 'index.html', 'editLink', { start: 1, end: 1, select: false }, 'link',
    );
    check('Overlay html 对话链接仍走内置文本查看器', overlayLinkCalls.length === 1 && overlayLinkCalls[0].method === 'text');
    check(
      'Overlay html 对话链接保留变更档与 Edit 行目标（不选中）',
      (overlayLinkCalls[0]?.init as { initialView?: string }).initialView === 'changes'
        && JSON.stringify((overlayLinkCalls[0]?.init as { lineTarget?: unknown }).lineTarget)
          === JSON.stringify({ start: 1, end: 1, select: false }),
    );

    // 差异视图双击（filesView + changes 来源）仍落内置变更查看器
    const overlayChangesCalls: { method: string; init: unknown }[] = [];
    await openOverlayWorkspaceFile(
      recordingBridge(overlayChangesCalls),
      overlayReader({ ok: true, kind: 'git', before: '<p>a</p>', after: '<p>B</p>' }),
      overlayRoot, 'index.html', 'changes', null, 'filesView',
    );
    check(
      'Overlay html 差异视图仍走内置文本查看器并落变更档',
      overlayChangesCalls.length === 1
        && overlayChangesCalls[0].method === 'text'
        && (overlayChangesCalls[0].init as { initialView?: string }).initialView === 'changes',
    );

    // 视图取数失败（specs/071 FR-004）：不落临时文件、不拉起浏览器，错误原样上抛
    const overlayFailCalls: { method: string; init: unknown }[] = [];
    let overlayFail = '';
    try {
      await openOverlayWorkspaceFile(
        recordingBridge(overlayFailCalls),
        { sessionId: 'sess-overlay', readDiff: async () => ({ ok: false as const, error: '视图不可用' }) },
        overlayRoot, 'index.html', 'tree', null, 'filesView',
      );
    } catch (err) {
      overlayFail = err instanceof Error ? err.message : String(err);
    }
    check('Overlay html 视图取数失败上抛且不打开浏览器', overlayFail === '视图不可用' && overlayFailCalls.length === 0);
  }

  // ── 远程分流 ──
  const remoteFiles = new Map<string, string | Buffer>([
    ['/srv/remote/doc.md', '# 远程\n'],
    ['/srv/remote/note.txt', 'plain'],
    ['/srv/remote/logo.png', Buffer.from([0x89, 0x50, 0x4e, 0x47])],
    ['/srv/remote/pack.zip', Buffer.from([0x50, 0x4b, 0x03, 0x04])],
  ]);
  const endpoint = { host: 'h', port: 22, user: 'u', auth: null };
  const remoteCalls: { method: string; init: unknown }[] = [];
  const bridge = recordingBridge(remoteCalls);
  const reader = fakeReader(remoteFiles);

  await openRemoteWorkspaceFile(bridge, reader, endpoint, '/srv/remote', 'doc.md', 'tree', async () => ({ inGit: false, hasHeadVersion: false }));
  check('远程 md → Markdown 预览出口', remoteCalls.length === 1 && remoteCalls[0].method === 'markdown');
  check(
    '远程 md 预览内容来自 SFTP 读出',
    remoteCalls.length === 1 && (remoteCalls[0].init as { content: string }).content === '# 远程\n',
  );
  check(
    '远程 md 带远端监听目标',
    remoteCalls.length === 1
      && JSON.stringify((remoteCalls[0].init as { watchTarget: unknown }).watchTarget)
        === JSON.stringify({ kind: 'remote', endpoint, workspacePath: '/srv/remote', absPath: '/srv/remote/doc.md' }),
  );

  remoteCalls.length = 0;
  await openRemoteWorkspaceFile(bridge, reader, endpoint, '/srv/remote', 'note.txt', 'tree', async () => ({ inGit: false, hasHeadVersion: false }));
  check('远程 txt 仍走文本查看器出口', remoteCalls.length === 1 && remoteCalls[0].method === 'text');

  // 远程变更档的来源必须带 endpoint：宿主据此选远端 git（SSH exec）与 SFTP 读当前侧，
  // 只给 root + rel 时宿主分不出「远端路径」与「本地路径」
  //（specs/defects/remote-monaco-diff-reads-local-disk.md 的 RT-2）
  remoteCalls.length = 0;
  await openRemoteWorkspaceFile(bridge, reader, endpoint, '/srv/remote', 'note.txt', 'changes', async () => ({ inGit: true, hasHeadVersion: true }));
  check('远程 txt 非新增 + changes 来源 → 初始落变更视图',
    remoteCalls.length === 1
      && remoteCalls[0].method === 'text'
      && (remoteCalls[0].init as { initialView: string }).initialView === 'changes');
  check('远程变更来源是带 endpoint 的判别值（与本地来源互斥）',
    JSON.stringify((remoteCalls[0]?.init as { diffSource: unknown }).diffSource)
      === JSON.stringify({ kind: 'remote', endpoint, root: '/srv/remote', rel: 'note.txt' }));

  remoteCalls.length = 0;
  await openRemoteWorkspaceFile(bridge, reader, endpoint, '/srv/remote', 'logo.png', 'tree', async () => ({ inGit: false, hasHeadVersion: false }));
  check(
    '远程图片带远端监听目标',
    remoteCalls.length === 1
      && remoteCalls[0].method === 'image'
      && JSON.stringify((remoteCalls[0].init as { watchTarget: unknown }).watchTarget)
        === JSON.stringify({ kind: 'remote', endpoint, workspacePath: '/srv/remote', absPath: '/srv/remote/logo.png' }),
  );

  let remoteBinaryRejected = false;
  try {
    await openRemoteWorkspaceFile(bridge, reader, endpoint, '/srv/remote', 'pack.zip', 'tree', async () => ({ inGit: false, hasHeadVersion: false }));
  } catch (err) {
    remoteBinaryRejected = err instanceof Error && err.message === REMOTE_BINARY_UNSUPPORTED;
  }
  check('远程已知二进制仍拒绝', remoteBinaryRejected);

  // ── specs/071：远程 HTML 文件视图双击 → 本机临时副本交浏览器 ──
  remoteFiles.set('/srv/remote/index.html', Buffer.from('<!doctype html><p>remote</p>', 'utf8'));
  remoteCalls.length = 0;
  await openRemoteWorkspaceFile(
    bridge, reader, endpoint, '/srv/remote', 'index.html', 'tree', async () => ({ inGit: false, hasHeadVersion: false }),
  );
  check('远程 html 文件视图 → 浏览器出口', remoteCalls.length === 1 && remoteCalls[0].method === 'browser');
  const remoteTemp = remoteCalls.length === 1 && remoteCalls[0].method === 'browser'
    ? fileURLToPath(String(remoteCalls[0].init))
    : '';
  check(
    '远程 html 落本机应用临时目录并保留原 basename',
    remoteTemp !== '' && path.basename(remoteTemp) === 'index.html'
      && path.basename(path.dirname(path.dirname(remoteTemp))) === `${EXTENSION_NAME}-html-open`,
  );
  check(
    '远程 html 临时副本字节与远端一致',
    remoteTemp !== '' && fs.readFileSync(remoteTemp).equals(Buffer.from('<!doctype html><p>remote</p>', 'utf8')),
  );

  // 同一 HTML 再打开一次：新副本、新路径，不复用前一次的文件（specs/071 FR-003）
  remoteCalls.length = 0;
  await openRemoteWorkspaceFile(
    bridge, reader, endpoint, '/srv/remote', 'index.html', 'tree', async () => ({ inGit: false, hasHeadVersion: false }),
  );
  const remoteTemp2 = remoteCalls.length === 1 && remoteCalls[0].method === 'browser'
    ? fileURLToPath(String(remoteCalls[0].init))
    : '';
  check('远程 html 每次打开生成独立的新临时文件', remoteTemp2 !== '' && remoteTemp2 !== remoteTemp);

  // 差异视图双击远程 HTML 仍落内置变更查看器
  remoteCalls.length = 0;
  await openRemoteWorkspaceFile(
    bridge, reader, endpoint, '/srv/remote', 'index.html', 'changes', async () => ({ inGit: true, hasHeadVersion: true }),
  );
  check(
    '远程 html 差异视图仍走文本查看器并落变更档',
    remoteCalls.length === 1
      && remoteCalls[0].method === 'text'
      && (remoteCalls[0].init as { initialView?: string }).initialView === 'changes'
      && JSON.stringify((remoteCalls[0].init as { diffSource?: unknown }).diffSource)
        === JSON.stringify({ kind: 'remote', endpoint, root: '/srv/remote', rel: 'index.html' }),
  );

  // SFTP 读取失败（specs/071 FR-004）：不落临时文件、不拉起浏览器，错误原样上抛
  const sftpFailCalls: { method: string; init: unknown }[] = [];
  const sftpBrokenReader: RemoteFileReader = {
    ...reader,
    readBytes: async () => { throw new Error('sftp read failed'); },
  };
  let sftpError = '';
  try {
    await openRemoteWorkspaceFile(
      recordingBridge(sftpFailCalls), sftpBrokenReader, endpoint, '/srv/remote', 'index.html', 'tree',
      async () => ({ inGit: false, hasHeadVersion: false }),
    );
  } catch (err) {
    sftpError = err instanceof Error ? err.message : String(err);
  }
  check('远程 html 读失败时不拉起浏览器并上抛原错误', sftpError === 'sftp read failed' && sftpFailCalls.length === 0);

  // 浏览器拉起失败（specs/071 FR-004）：错误上抛，刚写的临时副本即时回滚
  const launchFailCalls: { method: string; init: unknown }[] = [];
  let launchError = '';
  try {
    await openRemoteWorkspaceFile(
      failingBrowserBridge(launchFailCalls), reader, endpoint, '/srv/remote', 'index.html', 'tree',
      async () => ({ inGit: false, hasHeadVersion: false }),
    );
  } catch (err) {
    launchError = err instanceof Error ? err.message : String(err);
  }
  const rolledBack = launchFailCalls.length === 1 && launchFailCalls[0].method === 'browser'
    ? fileURLToPath(String(launchFailCalls[0].init))
    : '';
  check('浏览器拉起失败原样上抛', launchError === 'browser launch failed');
  check('浏览器拉起失败时临时副本即时回滚', rolledBack !== '' && !fs.existsSync(rolledBack));

  // ── 打开时的初始视图（specs/040 FR-003 / specs/066 FR-001 的映射表） ──
  check('tree + 新增 → full', resolveInitialView('tree', true) === 'full');
  check('tree + 非新增 → full（AC-7）', resolveInitialView('tree', false) === 'full');
  check('changes + 新增 → full（AC-5）', resolveInitialView('changes', true) === 'full');
  check('changes + 非新增 → changes（AC-6）', resolveInitialView('changes', false) === 'changes');
  check('toolLink + 新增 → full', resolveInitialView('toolLink', true) === 'full');
  check('toolLink + 非新增 → changes', resolveInitialView('toolLink', false) === 'changes');
  // specs/066：Read 链接恒全文；Edit 链接与其它工具链接同一口径（非新增落变更）
  check('readLink + 新增 → full', resolveInitialView('readLink', true) === 'full');
  check('readLink + 非新增 → full（specs/066 AC-1）', resolveInitialView('readLink', false) === 'full');
  check('editLink + 新增 → full', resolveInitialView('editLink', true) === 'full');
  check('editLink + 非新增 → changes（specs/066 AC-2）', resolveInitialView('editLink', false) === 'changes');

  // 链接来源映射（specs/066 FR-001 / FR-004）：显式映射，不从行号有无反推
  check('read → readLink', openSourceForLink('read') === 'readLink');
  check('edit → editLink', openSourceForLink('edit') === 'editLink');
  check('other → toolLink', openSourceForLink('other') === 'toolLink');
  // 行目标 + 是否选中（specs/066 FR-002 / FR-003）：Edit 不选中，Read / 其它保留选中
  const readTarget = lineTargetForLink('read', { start: 3, end: 5 });
  check(
    'Read 行目标选中',
    readTarget?.start === 3 && readTarget.end === 5 && readTarget.select === true,
  );
  const editTarget = lineTargetForLink('edit', { start: 3, end: 5 });
  check(
    'Edit 行目标不选中（只定位）',
    editTarget?.start === 3 && editTarget.end === 5 && editTarget.select === false,
  );
  check('没有行区间 → 行目标为 null', lineTargetForLink('read', null) === null);

  // ── Markdown 预览正文 ──
  const html = await getMarkdownPreviewBodyHtml(
    '# Title\n\n<script>alert(1)</script>\n\n<b>raw</b> and [bad](javascript:alert(1)) and [good](https://example.com/a)\n\n| a | b |\n|---|---|\n| 1 | 2 |\n',
  );
  check('GFM 表格渲染', html.includes('<table>'));
  check('标题渲染', html.includes('<h1>Title</h1>'));
  check('原生 HTML 块被转义（脚本不可执行）', !html.includes('<script') && html.includes('&lt;script&gt;'));
  check('内联原生 HTML 被转义', html.includes('&lt;b&gt;raw&lt;/b&gt;'));
  check('javascript: 链接降级为纯文本', !html.includes('href="javascript:'));
  check('https 链接带 noopener 新窗口', html.includes('href="https://example.com/a"') && html.includes('rel="noopener noreferrer"'));

  // ── 工具卡片链接 → 视图相对路径（specs/defects/overlay-edit-and-card-links-read-real-disk.md）──
  // 卡片的 `file_path` 是真实工作区绝对路径；Overlay 视图的取数请求只认 '/' 分隔的相对
  // 路径（`UiRequest.workViewFileDiffRequested`），因此打开前要做一次根内解析。
  // 远程工作区根是 POSIX 串，必须按 posix 语义解析（Windows 上 `path.relative` 会把
  // `/home/pz` 当成盘符相对路径）。
  check(
    '远程根内绝对路径 → 视图相对路径',
    workViewRelForOpen('/home/pz/ws', '/home/pz/ws/sub/sum.py', { posix: true }) === 'sub/sum.py',
  );
  // 本地工作区根按**宿主平台**语义解析（`path`）：Windows 上 `D:\…` 是绝对路径，
  // Linux / macOS 上是 POSIX。因此这里用 `path.join` 按当前平台造路径——写死
  // `D:\work\demo` 会让 Linux CI 把反斜杠当普通字符（本地通过、CI 红）。
  const localRoot = path.join(path.sep === '/' ? '/work/demo' : 'D:\\work\\demo');
  const localFile = path.join(localRoot, 'src', 'main.ts');
  check(
    '本地根内绝对路径 → 视图相对路径',
    workViewRelForOpen(localRoot, localFile) === 'src/main.ts',
  );
  check(
    '根自身不算可打开的文件',
    workViewRelForOpen('/home/pz/ws', '/home/pz/ws', { posix: true }) === null,
  );
  check(
    '越界路径不给相对路径',
    workViewRelForOpen('/home/pz/ws', '/home/pz/ws/../etc/passwd', { posix: true }) === null,
  );
  check(
    '另一个根的绝对路径不给相对路径',
    workViewRelForOpen('/home/pz/ws', '/home/pz/other/a.py', { posix: true }) === null,
  );
  check(
    '相对路径不判为视图内文件',
    workViewRelForOpen('/home/pz/ws', 'sum.py', { posix: true }) === null,
  );

  // 归属判定：只有「正式会话 id + isolated + 根内路径」三条同时成立才走视图取数。
  // 任一不成立都必须回 null——那是「维持既有本地 / SFTP 语义」的判据，判错会让普通
  // 会话的链接去问 Core 要视图（必然失败），或让 Overlay 会话的链接继续读磁盘。
  const overlayBase = {
    sessionId: 'session_1',
    storage: 'isolated' as const,
    workspaceRoot: '/home/pz/ws',
    remote: true,
    filePath: '/home/pz/ws/sum.py',
  };
  const overlayHit = resolveOverlayOpenTarget(overlayBase);
  check(
    'Overlay 会话 + 根内路径 → 走视图取数',
    overlayHit !== null && overlayHit.sessionId === 'session_1' && overlayHit.rel === 'sum.py',
  );
  check(
    'Overlay 会话的根也在结果里（视图已 bind 到真实路径）',
    overlayHit?.root === '/home/pz/ws',
  );
  check(
    'workspace 归属不走视图（维持磁盘语义）',
    resolveOverlayOpenTarget({ ...overlayBase, storage: 'workspace' }) === null,
  );
  check(
    '根外路径不走视图（交给既有本地 / SFTP 语义）',
    resolveOverlayOpenTarget({ ...overlayBase, filePath: '/etc/hosts' }) === null,
  );
  check(
    'new- 临时视图 key 不走视图（还没有会话与 meta）',
    resolveOverlayOpenTarget({ ...overlayBase, sessionId: 'new-1730000000' }) === null,
  );
  check(
    '没有来源视图（sessionId 为 null）不走视图',
    resolveOverlayOpenTarget({ ...overlayBase, sessionId: null }) === null,
  );
  check(
    '查不到工作区根时不走视图',
    resolveOverlayOpenTarget({ ...overlayBase, workspaceRoot: null }) === null,
  );

  // specs/071 用例留下的临时副本统一清掉（生产路径由 main.ts 的 will-quit 清理）
  cleanupHtmlTempFiles();
  finish();
});
