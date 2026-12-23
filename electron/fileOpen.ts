/**
 * 侧栏文件浏览器「双击打开」的宿主侧编排（US-42）。
 *
 * 打开方式按文件类型分流（类型判定与侧栏图标共用同一份扩展名集合，
 * 根在 `electron/fileTypes.ts`）：
 * - Markdown（.md / .markdown）→ 内置 Markdown 预览窗口（渲染后的只读 HTML，
 *   本地 / 远程同样支持，US-42 验收 6）；
 * - HTML（.html / .htm）→ 文件视图双击交系统默认浏览器（specs/071）：本地以真实路径的
 *   `file://` 打开，远程 / Overlay 落本机临时副本后以 `file://` 打开；差异视图双击仍落
 *   内置变更视图（保留与 HEAD 的对比）；
 * - 文本（代码 / 配置 / 文本，以及嗅探不出二进制的未知扩展名）→ 内置文本查看器
 *   （Monaco 窗口，与工具卡片点「Edit」预览同一窗口、同一效果）；
 * - 图片 → 内置图片查看器（滚轮缩放，US-38 图片预览窗口的新实现）；
 * - 其它（压缩包 / 可执行文件 / 嗅探出二进制的未知类型）→ 调系统默认应用打开。
 *
 * 本模块刻意不 import electron：`shell.openPath` 与窗口打开由调用方（main.ts）
 * 经 `FileOpenBridge` 注入，纯逻辑部分（分流 / 临时落盘）可在单测中直接使用。
 * 与 `electron/sidebarFiles.ts` 的分工：那边是「列目录 / 删除」的纯 fs 逻辑，
 * 这边是「读单个文件并决定怎么打开」的编排。
 */

import * as fs from 'fs';
import * as path from 'path';
import { pathToFileURL } from 'url';
import { resolveWithinRoot } from './sidebarFiles.js';
import { removeHtmlTempFile, writeHtmlTempFile } from './htmlTempFiles.js';
import {
  classifyFileForOpen,
  imageMimeFor,
  OVERLAY_BINARY_UNSUPPORTED,
  REMOTE_BINARY_UNSUPPORTED,
} from './fileTypes.js';
import type { ViewerWatchTarget } from './viewerWatch.js';
import type { WorkspaceEndpoint } from '../src/host/workspaceRef.js';
import type { WorkViewFileDiffResult } from '../src/shared/AssistantEventBus.js';
import type { OpenFileLinkSource } from '../src/host/webviewMessages.js';
import type { LineTarget } from './monaco/lineTarget.js';

export {
  
  
  OVERLAY_BINARY_UNSUPPORTED,
  REMOTE_BINARY_UNSUPPORTED,
} from './fileTypes.js';
;

/** 嗅探窗口：未知扩展名只读前 8KB 判二进制（isbinaryfile 与 core Read 工具同一实现） */
const SNIFF_BYTES = 8192;

/** 字节流是否二进制（UTF-16 文本含 NUL 字节也会判二进制：交给系统应用更合适）。
 *  文件浏览器计行复用同一判定：二进制条目没有行数事实，行数留空。 */
export async function bytesLookBinary(bytes: Buffer): Promise<boolean> {
  if (bytes.length === 0) return false;
  // isbinaryfile 是 ESM-only，Node16 解析下只能动态 import（与 core Read 工具同一用法）
  const { isBinaryFile } = await import('isbinaryfile');
  return isBinaryFile(bytes, { size: bytes.length });
}

// ── 打开编排 ──

/**
 * 打开来源（specs/040 FR-003 / specs/066 FR-001）：决定查看器先落在全文还是变更视图。
 *
 * - `tree`：目录树 / 文档视图双击（用户在看文件清单，想看内容）；
 * - `changes`：「全部变更」视图双击（用户本就在看变更，想看差异）；
 * - `toolLink`：其它工具卡片链接（Write / 持久化输出 / 消息文件链接，沿用既有口径）；
 * - `readLink`：Read 卡片链接（优先全文，带行区间时定位并选中）；
 * - `editLink`：Edit 卡片链接（沿用非新增落变更，带编辑行时只定位不选中）。
 */
export type OpenSource = 'tree' | 'changes' | 'toolLink' | 'readLink' | 'editLink';

/** 打开后的初始视图（specs/040 FR-003 的映射表） */
export type InitialView = 'full' | 'changes';

/** `openFile` 的链接来源 → 打开来源（specs/066 FR-001）：不猜，按生产者给的来源映射 */
export function openSourceForLink(linkSource: OpenFileLinkSource): OpenSource {
  if (linkSource === 'read') return 'readLink';
  if (linkSource === 'edit') return 'editLink';
  return 'toolLink';
}

/**
 * `openFile` 的行区间 + 链接来源 → 查看器行目标（specs/066 FR-002 / FR-003）。
 *
 * Edit 链接只定位不选中（`select: false`）；Read 与其它来源保留选中语义（Read 选中读到
 * 的行区间，其它来源沿用它既有的选中行为）。没有行区间回 `null`。
 */
export function lineTargetForLink(
  linkSource: OpenFileLinkSource,
  target: { start: number; end: number } | null,
): LineTarget | null {
  if (!target) return null;
  return { start: target.start, end: target.end, select: linkSource !== 'edit' };
}

/**
 * 来源 + 文件是否新增 → 初始视图（specs/040 FR-003 / specs/066 FR-001）。
 *
 * 判定「新增」的判据由调用方按 git 口径给出（未跟踪 / 无 HEAD 版本）：新增文件没有
 * 可对比的旧版本，任何来源都落全文。Read 链接在任何文件上都优先全文。纯函数，单测直接驱动。
 */
export function resolveInitialView(source: OpenSource, isNewFile: boolean): InitialView {
  if (source === 'tree' || source === 'readLink') return 'full';
  return isNewFile ? 'full' : 'changes';
}

/** 宿主能力注入口：窗口打开与系统调用都由 main.ts 提供（本模块不 import electron） */
export interface FileOpenBridge {
  /** 内置 Markdown 预览窗口（渲染后的只读 HTML，`src/host/markdownHtml.js` 生成） */
  openMarkdownViewer(init: {
    title: string;
    content: string;
    watchTarget: ViewerWatchTarget | null;
    /**
     * 行定位目标（聊天链接的来源信息）：`null` = 不定位。1-based 含端点，`select` 决定
     * 全文视图里是否划选（specs/066：Read 选中、Edit 只滚动定位）。
     */
    lineTarget: LineTarget | null;
    /** 初始视图（specs/040 FR-003 / AC-8）：`full` 落渲染，`changes` 落变更视图 */
    initialView: InitialView;
    /** 变更视图的取数来源（`changes` 时用）：工作区根 + 相对路径 */
    diffSource: DiffSource | null;
  }): void | Promise<void>;
  /** 内置图片查看器（滚轮缩放；US-38 图片预览窗口） */
  openImageViewer(init: {
    title: string;
    dataUrl: string;
    watchTarget: ViewerWatchTarget | null;
  }): void | Promise<void>;
  /** 内置文本查看器（Monaco；filePath 只用于语言推断，不读盘） */
  openTextViewer(init: {
    title: string;
    content?: string;
    filePath?: string;
    watchTarget: ViewerWatchTarget | null;
    /** 行定位目标（同 `openMarkdownViewer`）：`null` = 不定位 */
    lineTarget: LineTarget | null;
    /** 初始视图（specs/040 FR-003 / AC-1 / AC-5 ～ AC-7） */
    initialView: InitialView;
    /** 变更视图的取数来源（`changes` 时用） */
    diffSource: DiffSource | null;
  }): void | Promise<void>;
  /** 本地文件走既有 openFile 路径（Monaco 主进程读盘，与「Edit 预览」完全同一入口） */
  openLocalFile(filePath: string): void | Promise<void>;
  /** 调系统默认应用打开本地文件；失败时 reject（错误消息来自 shell.openPath 回串） */
  openWithSystemApp(filePath: string): Promise<void>;
  /** 以 URL 交系统默认浏览器（specs/071：本地真实路径 / 临时副本的 `file://` 地址） */
  openInBrowser(url: string): Promise<void>;
}

/**
 * Overlay 打开入口（specs/071 FR-001）：只有侧栏文件视图双击把 HTML 交浏览器，
 * 对话内链接仍走既有内置查看器。入口来源是独立事实，显式传参而不是从别的字段反推。
 */
export type OverlayOpenEntry = 'filesView' | 'link';

/** 本地 HTML（specs/071 FR-002）：确认存在且是普通文件后以真实路径的 `file://` 交浏览器 */
async function openLocalHtmlInBrowser(bridge: FileOpenBridge, abs: string): Promise<void> {
  const stat = await fs.promises.stat(abs);
  if (!stat.isFile()) throw new Error(`not a regular file: ${abs}`);
  await bridge.openInBrowser(pathToFileURL(abs).href);
}

/**
 * 远程 / Overlay HTML（specs/071 FR-003）：内容落本机临时副本后以 `file://` 交浏览器；
 * 拉起浏览器失败时立刻删掉刚写的副本（FR-004）并原样上抛错误。
 */
async function openHtmlCopyInBrowser(
  bridge: FileOpenBridge,
  fileName: string,
  bytes: Buffer,
): Promise<void> {
  const tempPath = await writeHtmlTempFile(fileName, bytes);
  try {
    await bridge.openInBrowser(pathToFileURL(tempPath).href);
  } catch (err) {
    removeHtmlTempFile(tempPath);
    throw err;
  }
}

/**
 * 变更视图的取数来源（specs/040 FR-001 / specs/047 FR-004）。
 *
 * 三条来源是不同的事实，因此做成判别联合而不是「带 endpoint 的可选字段」
 * （[docs/architecture/principles.md 第 2 节](../../docs/architecture/principles.md#2-不让接口--参数可选)）：
 * - `local`：本地磁盘工作区，主进程 spawn `git -C <root>` + 读本地盘；
 * - `remote`：SSH 工作区，`root` 是**远端**的 POSIX 路径，主进程按 `endpoint` 走
 *   SSH exec 的同一个 `GitCommandRunner` + SFTP 读当前侧（两侧原文都只在远端机器上，
 *   宿主按本地路径取数必然失败，见 `specs/defects/remote-monaco-diff-reads-local-disk.md`）；
 * - `overlay`：Overlay 对话，两侧原文都由 Core 在视图里取（宿主读不到视图里的 `.git`）。
 *
 * `null` = 没有 git 上下文（虚拟文档 / 非 git 工作区）。
 */
export type DiffSource =
  | { kind: 'local'; root: string; rel: string }
  | { kind: 'remote'; endpoint: WorkspaceEndpoint; root: string; rel: string }
  | { kind: 'overlay'; sessionId: string; rel: string };

/** 远端文件读取原语（`electron/sidebarFilesRemote.ts` 提供，SFTP 实现） */
export interface RemoteFileReader {
  readHead(absPath: string, maxBytes: number): Promise<Buffer>;
  readBytes(absPath: string): Promise<Buffer>;
  readText(absPath: string): Promise<string>;
}

/**
 * Overlay 对话的文件取数原语（specs/047 FR-004）。
 *
 * 由调用方（`electron/main.ts`）注入：一次请求同时给「视图内容」与「视图里 HEAD 的版本」，
 * 宿主读不到 Core 私有挂载命名空间里的视图、也读不到视图里的 `.git`。`rel` 是 '/' 分隔的
 * 相对路径。
 */
export interface WorkViewReader {
  sessionId: string;
  readDiff(rel: string): Promise<WorkViewFileDiffResult>;
}

/**
 * 打开前的 git 上下文（specs/040 FR-003 / FR-004）：判定「是否新增」与「能否显示变更」。
 *
 * `inGit` 为假（非 git 工作区）时下游不给 `diffSource`，查看器的变更按钮置灰（AC-9）；
 * `hasHeadVersion` 只在 `inGit` 为真时有意义——非 git 里没有 HEAD 这个概念。
 * 调用方（`main.ts`）按本地 / 远程各用一份 `FileContentRunner` 提供，判定只做一次。
 */
export type GitFileContext = (rel: string) => Promise<{ inGit: boolean; hasHeadVersion: boolean }>;

/** 本地工作区双击打开：rel 是 '/' 分隔相对路径（约定格式，见 sidebarFiles.ts）。
 *
 * `source` 决定初始视图（specs/040 FR-003）：需要 `changes` 时先查 `hasHeadVersion`，
 * 新增文件落全文（没有可对比的旧版本）。 */
export async function openLocalWorkspaceFile(
  bridge: FileOpenBridge,
  root: string,
  rel: string,
  source: OpenSource,
  gitContext: GitFileContext,
): Promise<void> {
  // 越界（.. 上跳 / 绝对路径）拒绝：与列目录 / 删除同一份校验实现
  const abs = resolveWithinRoot(root, rel);
  if (!abs) throw new Error(`path escapes the workspace root: ${rel}`);
  const kind = classifyFileForOpen(path.posix.basename(rel));
  // 文件视图双击 HTML → 系统默认浏览器（specs/071 FR-001 / FR-002）；差异视图仍落内置变更
  if (kind === 'html' && source !== 'changes') {
    await openLocalHtmlInBrowser(bridge, abs);
    return;
  }
  const textual = kind === 'text' || kind === 'markdown' || kind === 'html' || kind === 'sniff';
  const git = textual ? await gitContext(rel) : { inGit: false, hasHeadVersion: false };
  const initialView = resolveInitialView(source, textual ? !git.hasHeadVersion : false);
  // 非 git 工作区没有可对比的 HEAD（AC-9）：不传 diffSource，按钮在页面里置灰
  const diffSource: DiffSource | null = git.inGit ? { kind: 'local', root, rel } : null;
  if (kind === 'image') {
    const bytes = await fs.promises.readFile(abs);
    await bridge.openImageViewer({
      title: path.posix.basename(rel),
      dataUrl: `data:${imageMimeFor(rel)};base64,${bytes.toString('base64')}`,
      watchTarget: { kind: 'local', filePath: abs },
    });
    return;
  }
  if (kind === 'markdown') {
    await bridge.openMarkdownViewer({
      title: path.posix.basename(rel),
      content: await fs.promises.readFile(abs, 'utf-8'),
      watchTarget: { kind: 'local', filePath: abs },
      lineTarget: null,
      initialView,
      diffSource,
    });
    return;
  }
  if (kind === 'text' || kind === 'html') {
    await bridge.openTextViewer({
      filePath: abs,
      title: path.posix.basename(rel),
      watchTarget: { kind: 'local', filePath: abs },
      lineTarget: null,
      initialView,
      diffSource,
    });
    return;
  }
  // 未知扩展名：嗅探前 8KB，判成文本才进内置查看器；二进制（压缩包 / 可执行等）调系统应用
  const head = await readFileHead(abs, SNIFF_BYTES);
  if (await bytesLookBinary(head)) {
    await bridge.openWithSystemApp(abs);
    return;
  }
  await bridge.openTextViewer({
    filePath: abs,
    title: path.posix.basename(rel),
    watchTarget: { kind: 'local', filePath: abs },
    lineTarget: null,
    initialView,
    diffSource,
  });
}

/**
 * 远程（SSH）工作区双击打开：文本 / Markdown / 图片经 SFTP 读出进内置窗口；二进制不支持打开；
 * HTML 在文件视图双击时落本机临时副本交系统浏览器（specs/071 FR-003），差异视图仍落内置变更。
 */
export async function openRemoteWorkspaceFile(
  bridge: FileOpenBridge,
  reader: RemoteFileReader,
  endpoint: WorkspaceEndpoint,
  root: string,
  rel: string,
  source: OpenSource,
  gitContext: GitFileContext,
): Promise<void> {
  const abs = resolveWithinRoot(root, rel, { posix: true });
  if (!abs) throw new Error(`path escapes the workspace root: ${rel}`);
  const name = path.posix.basename(rel);
  const kind = classifyFileForOpen(name);
  const watchTarget: ViewerWatchTarget = {
    kind: 'remote',
    endpoint,
    workspacePath: root,
    absPath: abs,
  };
  if (kind === 'binary') {
    throw new Error(REMOTE_BINARY_UNSUPPORTED);
  }
  // 文件视图双击 HTML → 远端原始字节落本机临时副本交浏览器（specs/071 FR-001 / FR-003）
  if (kind === 'html' && source !== 'changes') {
    await openHtmlCopyInBrowser(bridge, name, await reader.readBytes(abs));
    return;
  }
  // 变更视图同样支持远程（specs/040 FR-004 最后一句）：判别值带 endpoint，查看器窗口
  // 据此走 SSH exec 的同一个 `GitCommandRunner` + SFTP 读当前侧；页面拿到的仍是两侧原文
  const textual = kind === 'text' || kind === 'markdown' || kind === 'html' || kind === 'sniff';
  const git = textual ? await gitContext(rel) : { inGit: false, hasHeadVersion: false };
  const initialView = resolveInitialView(source, textual ? !git.hasHeadVersion : false);
  const diffSource: DiffSource | null = git.inGit ? { kind: 'remote', endpoint, root, rel } : null;
  if (kind === 'image') {
    const bytes = await reader.readBytes(abs);
    await bridge.openImageViewer({
      title: name,
      dataUrl: `data:${imageMimeFor(rel)};base64,${bytes.toString('base64')}`,
      watchTarget,
    });
    return;
  }
  if (kind === 'markdown') {
    await bridge.openMarkdownViewer({
      title: name,
      content: await reader.readText(abs),
      watchTarget,
      lineTarget: null,
      initialView,
      diffSource: diffSource,
    });
    return;
  }
  if (kind === 'text' || kind === 'html') {
    await bridge.openTextViewer({
      title: name,
      content: await reader.readText(abs),
      filePath: name,
      watchTarget,
      lineTarget: null,
      initialView,
      diffSource: diffSource,
    });
    return;
  }
  // 未知扩展名：嗅探前 8KB 判二进制；远程二进制不支持打开（本地才调系统应用）
  const head = await reader.readHead(abs, SNIFF_BYTES);
  if (await bytesLookBinary(head)) {
    throw new Error(REMOTE_BINARY_UNSUPPORTED);
  }
  await bridge.openTextViewer({
    title: name,
    content: await reader.readText(abs),
    filePath: name,
    watchTarget,
    lineTarget: null,
    initialView,
    diffSource: diffSource,
  });
}

/** 读本地文件前 maxBytes 字节（不足读全量） */
async function readFileHead(abs: string, maxBytes: number): Promise<Buffer> {
  const handle = await fs.promises.open(abs, 'r');
  try {
    const { size } = await handle.stat();
    const length = Math.min(maxBytes, size);
    const buffer = Buffer.alloc(length);
    if (length > 0) await handle.read(buffer, 0, length, 0);
    return buffer;
  } finally {
    await handle.close();
  }
}

/**
 * Overlay 对话里的文件打开（specs/046 FR-003 / specs/047 FR-004）。
 *
 * 内容经 Core 从叠加视图读出，宿主不读盘——视图挂在 Core 私有的挂载命名空间里。编辑器
 * 标签仍以**真实工作区路径**标识，与工具输出的口径一致
 * （[docs/core/conversation-work-view.md 第 5 节](../../docs/core/conversation-work-view.md#5-工具语义)）。
 *
 * 只支持文本与 Markdown：图片与二进制需要真实文件路径（系统应用打不开视图里的路径），
 * Overlay 对话里明确不支持，回错误而不是打开磁盘上的旧内容。HTML 在侧栏文件视图双击时
 * 落本机临时副本交系统浏览器（specs/071 FR-003），对话内链接与差异视图仍走内置查看器。
 *
 * 变更视图的基线是**视图里的 HEAD**（不是磁盘 HEAD）：`readDiff` 一次给出两侧原文与
 * 「有没有 HEAD 版本」，因此「是否新增」「能否显示变更」与内容同源，不各判一次。
 */
export async function openOverlayWorkspaceFile(
  bridge: FileOpenBridge,
  reader: WorkViewReader,
  root: string,
  rel: string,
  source: OpenSource,
  /**
   * 行定位目标（聊天链接的来源信息）：`null` = 不定位。侧栏双击打开没有行号语义；
   * 工具卡片链接带行目标时同时决定 Markdown 初始落全文档，而不是渲染视图
   * （渲染视图对不上源行号，US-38 验收 1 的同一口径）。
   */
  lineTarget: LineTarget | null,
  /** 打开入口（specs/071 FR-001）：决定 HTML 走浏览器还是内置查看器，不从行目标反推 */
  entry: OverlayOpenEntry,
): Promise<void> {
  // 越界校验与本地路径同一份实现：真实工作区路径的包含关系对视图同样成立
  const abs = resolveWithinRoot(root, rel);
  if (!abs) throw new Error(`path escapes the workspace root: ${rel}`);
  const name = path.posix.basename(rel);
  const kind = classifyFileForOpen(name);
  if (kind === 'image' || kind === 'binary') {
    throw new Error(OVERLAY_BINARY_UNSUPPORTED);
  }
  const diff = await reader.readDiff(rel);
  if (!diff.ok) throw new Error(diff.error);
  // 文件视图双击 HTML → Core 取到的视图内容落本机临时副本交浏览器（specs/071 FR-001 / FR-003）；
  // 对话链接与差异视图双击仍走下面的内置查看器
  if (kind === 'html' && entry === 'filesView' && source !== 'changes') {
    await openHtmlCopyInBrowser(bridge, name, Buffer.from(diff.after, 'utf8'));
    return;
  }
  // 非 git 工作区：只有内容，「新增」与「变更视图」都不适用（AC-9 同口径）
  const isNewFile = diff.kind === 'git' && diff.before === null;
  const initialView = resolveInitialView(source, diff.kind === 'git' ? isNewFile : true);
  const diffSource: DiffSource | null =
    diff.kind === 'git' && !isNewFile
      ? { kind: 'overlay', sessionId: reader.sessionId, rel }
      : null;
  if (kind === 'markdown') {
    await bridge.openMarkdownViewer({
      title: name,
      content: diff.after,
      watchTarget: null,
      lineTarget,
      initialView,
      diffSource,
    });
    return;
  }
  // text / sniff 与「非浏览器入口的 html（对话链接、差异视图）」都进文本查看器：
  // 嗅探判二进制的活需要真实字节流，视图里不提供（`classifyFileForOpen` 对未知扩展名回
  // sniff，此处按文本处理——Core 侧 `read_to_string` 对非 UTF-8 会报错，错误如实上抛）
  await bridge.openTextViewer({
    title: name,
    content: diff.after,
    filePath: name,
    watchTarget: null,
    lineTarget,
    initialView,
    diffSource,
  });
}
