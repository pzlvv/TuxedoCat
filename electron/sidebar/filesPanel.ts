/* ═══ 文件浏览器（US-42 / US-43） ═══
 *
 * 展示当前活动工作目录的文件树：分区条默认折叠在侧栏底部，展开占侧栏 50% 高度，
 * 对话列表相应收窄。数据是宿主本地事实（不依赖 core，与工作区状态同一可信度）：
 * 目录懒加载——点开哪层读哪层；rel 全程用 '/' 分隔的相对路径，绝对路径只在主进程
 * 解析（electron/sidebarFiles.ts 负责越界校验）。
 *
 * **每个工作区一套独立的树状态**（US-42 验收 1 / 3）：目录缓存、目录展开、选中与
 * 分区展开/折叠都挂在 `WorkspaceFilesState` 上、按工作区 id 存放——切换标签页只是
 * 换一套状态来渲染，原工作区的树不动、也不作废在途请求（回包仍写回它自己的状态）；
 * 工作区关闭时其状态整体丢弃。折叠状态按工作区落 localStorage（键 → 是否展开）。
 *
 * 交互（与 VS Code 资源管理器一致）：
 * - 点击选中（目录单击即展开 / 折叠）、Ctrl+点击切换（多选）、Shift+点击从上次点击项
 *   连选到当前项（范围按当前可见行序计算）、Ctrl+A 全选可见项；Esc / 点击空白清空。
 * - 右键项弹出菜单：复制完整路径 / 复制相对路径（作用于全部选中项，多行拼接）、
 *   在文件资源管理器中打开（只作用于右键项）、删除（作用于全部选中项，原生确认）。
 * - 右键未选中的项时先把它置为唯一选中项（资源管理器的标准行为）。
 *
 * 与对话列表（main.ts）的边只有三个入口：`bindFilesEvents` / `setFilesWorkspace` /
 * `syncOverlaySession`。活动对话的 Overlay 归属由列表侧算好后推进来（那份事实的
 * owner 是对话列表），本文件只消费。
 */

// 类型扩展名集合、打开分流与「远程二进制不支持」常量的根在 electron/fileTypes.ts
// （US-42 验收 6）：图标说是文本的，双击就进内置文本窗口，一份事实一个写入点
import {
  classifyFileForOpen,
  FILE_CODE_EXTS,
  FILE_CONFIG_EXTS,
  FILE_HTML_EXTS,
  FILE_IMAGE_EXTS,
  FILE_MARKDOWN_EXTS,
  FILE_TEXT_EXTS,
  OVERLAY_BINARY_UNSUPPORTED,
  REMOTE_BINARY_UNSUPPORTED,
} from '../fileTypes.js';
// 三态模式与取数范围的纯逻辑（US-63）：模式、localStorage 迁移、方向键步进与空态文案
// 都在 sidebarFilesMode.ts 一处，本文件只做「读状态 → 调纯函数 → 写回」
import {
  emptyTextForMode,
  NOT_A_GIT_WORKSPACE,
  parseStoredModes,
  scopeForMode,
  stepFilesMode,
  type FilesMode,
  type StoredModes,
} from '../sidebarFilesMode.js';
import type { ChangeScope } from '../sidebarDocView.js';
import { escapeHtml } from './escapeHtml.js';
import type { DirectoryEntry, DocViewRow, WorkspacesState } from './types.js';

// 文件浏览器（US-42 / US-43）
const filesSectionEl = document.getElementById('filesSection')!;
const filesHeaderEl = document.getElementById('filesHeader')!;
const filesBodyEl = document.getElementById('filesBody')!;
const filesRefreshBtn = document.getElementById('filesRefresh') as HTMLButtonElement;
/** 底部分段 switch（US-63）：容器负责 radiogroup 语义，三段各自是 radio */
const filesModeSwitchEl = document.getElementById('filesModeSwitch')!;
const filesModeSegs = Array.from(filesModeSwitchEl.querySelectorAll<HTMLButtonElement>('.files-mode-seg'));
const filesTreeEl = document.getElementById('filesTree')!;
/** 分区标题：Overlay 对话下追加 `(overlay)` 后缀（specs/046 FR-001） */
const filesTitleEl = document.getElementById('filesTitle')!;

/**
 * 活动对话的 Overlay 归属（specs/046 FR-005）：非 null 时目录列举与打开文件走 Core 的
 * 视图通道，null 时走磁盘。由 main.ts 推进来（唯一写入点在那侧），这里留一份当前值，
 * 供 `setFilesWorkspace` 换工作区时重新套用。
 */
let overlaySession: string | null = null;

/**
 * 把活动对话的归属同步到文件浏览器状态（specs/046 FR-005）。
 *
 * 归属变化时清空该工作区的树缓存并 `generation += 1`——两条来源的同一路径内容不同，
 * 复用缓存会把磁盘内容显示成 overlay 内容（反之亦然）。在途回包靠代次作废。
 */
export function syncOverlaySession(next: string | null): void {
  overlaySession = next;
  applyOverlaySession(next);
}

function applyOverlaySession(next: string | null): void {
  if (activeFilesId === null) return;
  const files = filesStateByWorkspace.get(activeFilesId);
  if (!files) return;
  if (files.overlaySessionId === next) return;
  files.overlaySessionId = next;
  files.tree.clear();
  files.expandedDirs.clear();
  files.selected.clear();
  files.anchor = null;
  files.pendingScrollTop = null;
  files.generation += 1;
  // 变更清单同样按来源分开（specs/047 FR-002 / FR-003）：换来源即作废在途回包并重取，
  // 留着上一来源的行集会把磁盘改动显示成 overlay 改动（反之亦然）。
  files.docGeneration += 1;
  files.docRequested = false;
  files.docListing = { state: 'loading', mode: files.docListing.mode, rows: [] };
  if (files.expanded) {
    loadDir(activeFilesId, '');
    if (files.docScope !== null) loadDocList(activeFilesId);
  }
  renderFiles();
}

/** 单个目录的读取状态：loading（在途）/ loaded / error（读盘失败，点错误行重试） */
interface DirListing {
  state: 'loading' | 'loaded' | 'error';
  entries: DirectoryEntry[];
  error?: string;
}

/** 一个工作区的文件树状态（独立于其它工作区，切标签页互不影响） */
interface WorkspaceFilesState {
  /** 分区是否展开（按工作区记忆，US-42 验收 1） */
  expanded: boolean;
  /** 代次：手动刷新 / 状态重建时 +1，作废该工作区在途的目录读取回包 */
  generation: number;
  /** relDir（'' 为根）→ 读取状态 */
  tree: Map<string, DirListing>;
  /** 已展开的相对目录集合（懒加载：展开时才读该层） */
  expandedDirs: Set<string>;
  /** 选中项（相对路径集合） */
  selected: Set<string>;
  /** Shift 连选锚点（上次点击项） */
  anchor: string | null;
  /**
   * 刷新后待回填的滚动位置（px）；null = 无需回填。
   *
   * 刷新先清空树（DOM 高度塌到 0，浏览器会把 scrollTop 夹到 0），内容重读回来后逐层
   * 长回来。这里记住刷新前的位置，每次 renderFiles 尝试回填，直到内容高度能容纳它
   * 为止；用户在期间主动滚动（滚轮 / 按键 / 指针）即放弃回填。
   */
  pendingScrollTop: number | null;
  /** 文件浏览器模式（specs/041 FR-001；三态互斥，按工作区记忆） */
  mode: FilesMode;
  /** 变更清单数据（rows 由主进程铺平；mode 决定空态文案，scope 由 files.mode 决定） */
  docListing: { state: 'loading' | 'loaded' | 'error'; mode: 'git' | 'record'; rows: DocViewRow[]; error?: string };
  /** 变更清单的取数范围（与 files.mode 一一对应；`changeScope === null` 表示目录树，不取数） */
  docScope: ChangeScope | null;
  /** 文档取数代次：作废在途回包（与目录读取的 generation 同一口径） */
  docGeneration: number;
  /** 是否已发起过取数（false = 渲染时才发起首取，避免给从未开过文档视图的工作区预取） */
  docRequested: boolean;
  /**
   * 该工作区当前活动对话若是 Overlay 对话，这里是它的 sessionId；否则 null
   * （specs/046 FR-005）。
   *
   * 取数来源由它决定：非 null 时目录列举与打开文件走 Core 的视图通道，null 时走磁盘。
   * 值变化必须清树缓存（`syncOverlaySession` 负责）——两条来源的同一路径内容不同，
   * 复用缓存会把磁盘内容显示成 overlay 内容。
   */
  overlaySessionId: string | null;
}

/** 折叠状态落 localStorage 的键（值是「工作区 id → 是否展开」的 JSON 表，US-42 验收 1） */
const FILES_EXPANDED_KEY = 'tuxedo.sidebar.filesExpanded';
/** 文件浏览器模式落 localStorage 的键（值是「工作区 id → 模式」的 JSON 表，specs/041 FR-001） */
const FILES_MODE_KEY = 'tuxedo.sidebar.filesMode';
/** 旧版文档视图开关键（值是布尔表，specs/030）：只读不写，兼容升级路径 */
const FILES_DOCVIEW_KEY = 'tuxedo.sidebar.filesDocView';
/** 行缩进：基础留白 + 每层目录一格（与 .file-row 的行高共同决定层级观感） */
const FILE_ROW_BASE_INDENT = 8;
const FILE_ROW_INDENT = 14;

/** 工作区 id（refKey）→ 文件树状态 */
const filesStateByWorkspace = new Map<string, WorkspaceFilesState>();
/**
 * 当前显示的工作区标识（侧栏工作区项的稳定 id，即 refKey）。
 *
 * 刻意不存路径：工作区项的 `path` 是**展示路径**（远程项是 `ssh://user@host/…`），
 * 与真实路径不同，且同一路径可以在多台机器上出现——文件操作一律按 id 回查，
 * 由主进程解析成真实路径（与「最近打开」点击按 id 回查同一约定）。
 * null = 没有可浏览的目录（未打开工作区）。
 */
let activeFilesId: string | null = null;
let filesRemote = false;
/** 当前右键菜单目标（「在文件资源管理器中打开」只作用于它） */
let filesMenuTarget: string | null = null;
/** 右键目标的条目类型：「在此处打开命令行」对文件取其父目录，对目录就是它自己 */
let filesMenuKind: 'file' | 'directory' = 'file';
let filesMenuEl: HTMLDivElement | null = null;

function readStoredExpandedMap(): Record<string, boolean> {
  try {
    const raw = window.localStorage.getItem(FILES_EXPANDED_KEY);
    // 旧格式是全局 '1' / '0'（单工作区时代）：不再使用，按无记录处理
    if (!raw || raw === '0' || raw === '1') return {};
    const parsed: unknown = JSON.parse(raw);
    if (parsed === null || typeof parsed !== 'object' || Array.isArray(parsed)) return {};
    const map: Record<string, boolean> = {};
    for (const [id, value] of Object.entries(parsed as Record<string, unknown>)) {
      if (typeof value === 'boolean') map[id] = value;
    }
    return map;
  } catch {
    // localStorage 不可用（禁用存储等）：退回默认折叠
    return {};
  }
}

function storeExpandedMap(map: Record<string, boolean>): void {
  try {
    window.localStorage.setItem(FILES_EXPANDED_KEY, JSON.stringify(map));
  } catch { /* 存不了就每次启动按各工作区默认折叠 */ }
}

/** 文件浏览器模式的 localStorage 读写（与折叠状态同一份容错口径）。
 *
 * 旧键（`FILES_DOCVIEW_KEY` 的布尔表，specs/030）只读不写：升级后第一次启动把布尔值
 * 迁移成新模式，之后一律写新键；旧键保留着，回退到旧版本时不至于丢状态。 */
function readStoredModes(): StoredModes {
  try {
    return parseStoredModes(
      window.localStorage.getItem(FILES_MODE_KEY),
      window.localStorage.getItem(FILES_DOCVIEW_KEY),
    );
  } catch {
    return {};
  }
}

function storeModes(map: StoredModes): void {
  try {
    window.localStorage.setItem(FILES_MODE_KEY, JSON.stringify(map));
  } catch { /* 存不了就每次启动默认目录树 */ }
}

/** 取（或按需创建）某工作区的文件树状态；新状态从 localStorage 读折叠偏好 */
function filesStateFor(id: string): WorkspaceFilesState {
  let state = filesStateByWorkspace.get(id);
  if (!state) {
    const mode = readStoredModes()[id] ?? 'tree';
    state = {
      expanded: readStoredExpandedMap()[id] === true,
      generation: 0,
      tree: new Map(),
      expandedDirs: new Set(),
      selected: new Set(),
      anchor: null,
      pendingScrollTop: null,
      mode,
      docListing: { state: 'loading', mode: 'git', rows: [] },
      docScope: scopeForMode(mode),
      docGeneration: 0,
      docRequested: false,
      overlaySessionId: null,
    };
    filesStateByWorkspace.set(id, state);
  }
  return state;
}

/** 当前显示的工作区的文件树状态；未打开工作区时为 null */
function activeFilesState(): WorkspaceFilesState | null {
  return activeFilesId !== null ? filesStateByWorkspace.get(activeFilesId) ?? null : null;
}

/** 把各工作区的折叠状态写进 localStorage（只在变化时调用） */
function persistFilesExpanded(): void {
  const map: Record<string, boolean> = {};
  for (const [id, state] of filesStateByWorkspace) map[id] = state.expanded;
  storeExpandedMap(map);
}

/** 把各工作区的文件浏览器模式写进 localStorage（只在变化时调用） */
/** 上报模式 + 取数来源（哨兵开关看两者：Overlay 来源不需要磁盘 git 哨兵）。 */
function reportFilesMode(workspaceId: string, files: WorkspaceFilesState): void {
  window.sidebarAPI?.filesModeWatch(workspaceId, files.mode, files.overlaySessionId);
}

function persistFilesModes(): void {
  const map: StoredModes = {};
  for (const [id, state] of filesStateByWorkspace) map[id] = state.mode;
  storeModes(map);
}

/* ── 图标（lucide，与既有 ICON_* 常量同一来源与描边风格；不用 emoji） ── */

function lucideSvg(paths: string): string {
  return `<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">${paths}</svg>`;
}
const FICON_CHEVRON = lucideSvg('<path d="m9 18 6-6-6-6"/>');
const FICON_FOLDER = lucideSvg('<path d="M20 20a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-7.9a2 2 0 0 1-1.69-.9L9.6 3.9A2 2 0 0 0 7.93 3H4a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2Z"/>');
const FICON_FOLDER_OPEN = lucideSvg('<path d="m6 14 1.5-2.9A2 2 0 0 1 9.24 10H20a2 2 0 0 1 1.94 2.5l-1.54 6a2 2 0 0 1-1.95 1.5H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h3.9a2 2 0 0 1 1.69.9l.81 1.2a2 2 0 0 0 1.67.9H18a2 2 0 0 1 2 2v2"/>');
const FICON_FILE = lucideSvg('<path d="M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7Z"/><path d="M14 2v4a2 2 0 0 0 2 2h4"/>');
const FICON_FILE_TEXT = lucideSvg('<path d="M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7Z"/><path d="M14 2v4a2 2 0 0 0 2 2h4"/><path d="M10 9H8"/><path d="M16 13H8"/><path d="M16 17H8"/>');
const FICON_FILE_CODE = lucideSvg('<path d="M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7Z"/><path d="M14 2v4a2 2 0 0 0 2 2h4"/><path d="m10 12-2 2 2 2"/><path d="m14 16 2-2-2-2"/>');
const FICON_FILE_JSON = lucideSvg('<path d="M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7Z"/><path d="M14 2v4a2 2 0 0 0 2 2h4"/><path d="M10 12a1 1 0 0 0-1 1v1a1 1 0 0 1-1 1 1 1 0 0 1 1 1v1a1 1 0 0 0 1 1"/><path d="M14 18a1 1 0 0 0 1-1v-1a1 1 0 0 1 1-1 1 1 0 0 1-1-1v-1a1 1 0 0 0-1-1"/>');
const FICON_IMAGE = lucideSvg('<rect width="18" height="18" x="3" y="3" rx="2" ry="2"/><circle cx="9" cy="9" r="2"/><path d="m21 15-3.086-3.086a2 2 0 0 0-2.828 0L6 21"/>');
const FICON_ARCHIVE = lucideSvg('<path d="M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7Z"/><path d="M14 2v4a2 2 0 0 0 2 2h4"/><path d="M10 9h2"/><path d="M10 13h2"/><path d="M10 17h2"/><path d="m10 5 1-1-1-1"/>');

/** 压缩包扩展名：只用于图标着色（双击打开归「系统应用」分流，不参与类型判定） */
const FILE_ARCHIVE_EXTS = new Set(['zip', 'gz', 'tar', 'rar', '7z', 'bz2', 'xz', 'zst']);

/** 文件名 → 图标与配色 class（lucide 按类型区分，US-42 验收 5）；未识别类型用通用文件图标 */
function fileIconFor(name: string): { cls: string; svg: string } {
  const lower = name.toLowerCase();
  if (lower === 'dockerfile' || lower === 'makefile') return { cls: 'ficon-code', svg: FICON_FILE_CODE };
  const ext = lower.includes('.') ? lower.slice(lower.lastIndexOf('.') + 1) : '';
  // HTML 图标与代码同类（specs/071 FR-001：着色不因浏览器打开而另设一档）
  if (FILE_CODE_EXTS.has(ext) || FILE_HTML_EXTS.has(ext)) return { cls: 'ficon-code', svg: FICON_FILE_CODE };
  if (FILE_CONFIG_EXTS.has(ext)) return { cls: 'ficon-config', svg: FICON_FILE_JSON };
  // Markdown 着色与文本同类（双击才分流出 Markdown 预览窗口，图标不另设一档）
  if (FILE_MARKDOWN_EXTS.has(ext)) return { cls: 'ficon-text', svg: FICON_FILE_TEXT };
  if (FILE_TEXT_EXTS.has(ext)) return { cls: 'ficon-text', svg: FICON_FILE_TEXT };
  if (FILE_IMAGE_EXTS.has(ext)) return { cls: 'ficon-image', svg: FICON_IMAGE };
  if (FILE_ARCHIVE_EXTS.has(ext)) return { cls: 'ficon-archive', svg: FICON_ARCHIVE };
  return { cls: 'ficon-file', svg: FICON_FILE };
}

/* ── 渲染 ── */

function fileHintRowHtml(text: string, depth: number): string {
  const indent = FILE_ROW_BASE_INDENT + depth * FILE_ROW_INDENT;
  return `<div class="file-row file-hint" style="padding-left:${indent}px">${escapeHtml(text)}</div>`;
}

/** 加载中占位行：转圈动画 + 文案（读盘在途的可视反馈，与文字提示区分开） */
function fileLoadingRowHtml(depth: number): string {
  const indent = FILE_ROW_BASE_INDENT + depth * FILE_ROW_INDENT;
  return `<div class="file-row file-hint" style="padding-left:${indent}px"><span class="spinner file-hint-spinner"></span>加载中…</div>`;
}

/** mtime → Host 系统时区的 `YYYY/MM/DD HH:mm`（24 小时制，specs/030 FR-002）。
 * 渲染层跑在宿主机上，本地 Date 即 Host 系统时区——本地与远程条目是同一绝对时刻
 * 的同一呈现。null / 非法值返回 null（不猜值，悬停只显示相对路径）。 */
function formatMtimeMs(mtimeMs: number | null): string | null {
  if (mtimeMs === null || !Number.isFinite(mtimeMs)) return null;
  const date = new Date(mtimeMs);
  const pad = (value: number): string => String(value).padStart(2, '0');
  return `${date.getFullYear()}/${pad(date.getMonth() + 1)}/${pad(date.getDate())} ${pad(date.getHours())}:${pad(date.getMinutes())}`;
}

function fileRowHtml(files: WorkspaceFilesState, rel: string, name: string, kind: 'file' | 'directory', depth: number, expanded: boolean, mtimeMs: number | null): string {
  const indent = FILE_ROW_BASE_INDENT + depth * FILE_ROW_INDENT;
  // 目录才占折叠箭头位：文件用等宽空位占住，图标与名称在两层间对齐
  const chevron = kind === 'directory'
    ? `<span class="file-chevron${expanded ? ' expanded' : ''}">${FICON_CHEVRON}</span>`
    : '<span class="file-chevron leaf"></span>';
  const icon = kind === 'directory'
    ? { cls: expanded ? 'ficon-folder-open' : 'ficon-folder', svg: expanded ? FICON_FOLDER_OPEN : FICON_FOLDER }
    : fileIconFor(name);
  const mtime = formatMtimeMs(mtimeMs);
  const title = mtime === null ? rel : `${rel}\n修改时间：${mtime}`;
  return `<div class="file-row${files.selected.has(rel) ? ' selected' : ''}" data-path="${escapeHtml(rel)}" data-kind="${kind}" style="padding-left:${indent}px" title="${escapeHtml(title)}">` +
    `${chevron}<span class="file-icon ${icon.cls}">${icon.svg}</span><span class="file-name">${escapeHtml(name)}</span></div>`;
}

/**
 * 变更视图行（specs/030 FR-003 / specs/055 FR-001 / FR-003）：行首是状态字母（A / M / R）
 * 而不是文件类型图标，行尾 +N/-M 徽标（仅 git 口径、且重命名行不显示）；目录行无折叠箭头
 * （全部层级默认展开，点击只选中、不动普通树的展开记忆）。
 *
 * 状态字母占的是 `.file-icon` 那个 14px 槽位——三段切换时文件名称列不左右跳动（AC-8）。
 */
function docRowHtml(files: WorkspaceFilesState, row: DocViewRow): string {
  const indent = FILE_ROW_BASE_INDENT + row.depth * FILE_ROW_INDENT;
  // 行首：目录 → 文件夹图标；git 口径的文件 → 状态字母；记录口径的文件 → 类型图标
  // （非 git 工作区只知「工具改过」，没有 A / M / R 这个事实，specs/055 FR-005）
  const icon = row.kind === 'directory'
    ? `<span class="file-icon ficon-folder">${FICON_FOLDER}</span>`
    : row.status !== null
      ? `<span class="file-icon doc-status doc-status-${row.status.toLowerCase()}">${row.status}</span>`
      : (() => {
        const typed = fileIconFor(row.name);
        return `<span class="file-icon ${typed.cls}">${typed.svg}</span>`;
      })();
  // 重命名行不显示增删行数：这一条的主要事实是路径变了（specs/055 FR-003）；
  // 二进制条目没有行数事实（plus 为 null），同样留空
  const counts = row.kind === 'file' && row.plus !== null && row.status !== 'R'
    ? `<span class="doc-count"><span class="doc-plus">+${row.plus}</span><span class="doc-minus">-${row.minus}</span></span>`
    : '';
  const nameHtml = row.kind === 'file' && row.status === 'R' && row.oldPath !== null
    ? `<span class="doc-rename-old">${escapeHtml(renameOldName(row.rel, row.oldPath))}</span>`
      + '<span class="doc-rename-arrow"> → </span>'
      + `<span class="doc-rename-new">${escapeHtml(row.name)}</span>`
    : escapeHtml(row.name);
  // 悬停提示给完整的前后工作区相对路径（AC-5）：行内只显示够区分的那一侧
  const title = row.status === 'R' && row.oldPath !== null ? `${row.oldPath} → ${row.rel}` : row.rel;
  return `<div class="file-row${files.selected.has(row.rel) ? ' selected' : ''}" data-path="${escapeHtml(row.rel)}" data-kind="${row.kind}" style="padding-left:${indent}px" title="${escapeHtml(title)}">` +
    `<span class="file-chevron leaf"></span>${icon}<span class="file-name">${nameHtml}</span>${counts}</div>`;
}

/**
 * 重命名行行内显示的旧名（specs/055 FR-003）：新旧父目录相同时只显示旧文件名，
 * 跨目录（或目录本身被重命名）时显示旧的工作区相对路径——否则会呈现成 `a.md → a.md`。
 */
function renameOldName(newRel: string, oldRel: string): string {
  const newDir = newRel.includes('/') ? newRel.slice(0, newRel.lastIndexOf('/')) : '';
  const oldDir = oldRel.includes('/') ? oldRel.slice(0, oldRel.lastIndexOf('/')) : '';
  if (newDir === oldDir) return oldRel.slice(oldRel.lastIndexOf('/') + 1);
  return oldRel;
}

function renderFiles(): void {
  const id = activeFilesId;
  const files = activeFilesState();
  // 标题标注（specs/046 FR-001）：Overlay 对话下注明取数来源，普通对话保持原文案。
  // 折叠态也要更新——标题在分区条上，折叠时照样可见。
  filesTitleEl.textContent = files?.overlaySessionId != null ? '文件资源管理器 (overlay)' : '文件资源管理器';
  // 分区折叠时不渲染也不读目录：折叠期渲染会经 renderDirRows 触发根目录的懒加载，
  // 把「启动时刻」的目录内容缓存下来，用户之后展开时命中陈旧缓存（US-42 的懒加载
  // 语义是「点开才读这层」，根目录的第一个读取点必须是首次展开）。
  if (!files || id === null || !files.expanded) {
    filesTreeEl.innerHTML = '';
    return;
  }
  // 分段 switch 的选中态：三段按当前模式写 aria-checked，恰好一段为 true（互斥由
  // 三态判别联合保证）。样式与无障碍语义共用同一个属性，视觉态与朗读态不会漂。
  renderFilesModeSwitch(files.mode);
  // 变更视图（specs/030 FR-003 / specs/041 FR-001）：只渲染命中的行集；切回目录树时
  // 原展开状态原样恢复（变更视图从未动过 expandedDirs / tree 缓存）
  if (files.mode !== 'tree') {
    renderDocFiles(files, id);
    if (files.pendingScrollTop !== null) {
      filesBodyEl.scrollTop = files.pendingScrollTop;
      if (filesBodyEl.scrollTop >= files.pendingScrollTop - 1) files.pendingScrollTop = null;
    }
    return;
  }
  const rows: string[] = [];
  renderDirRows(files, id, '', 0, rows);
  filesTreeEl.innerHTML = rows.join('');
  // 刷新后的滚动位置回填：内容还没长到目标位置时先夹住（保持待回填），能容纳即落位
  if (files.pendingScrollTop !== null) {
    filesBodyEl.scrollTop = files.pendingScrollTop;
    if (filesBodyEl.scrollTop >= files.pendingScrollTop - 1) files.pendingScrollTop = null;
  }
}

/** 变更视图渲染：loading / error（点击重试）/ 空态提示（文案按模式分叉）/ 行集 */
function renderDocFiles(files: WorkspaceFilesState, workspaceId: string): void {
  if (!files.docRequested) loadDocList(workspaceId);
  const listing = files.docListing;
  const rows: string[] = [];
  if (listing.state === 'loading') {
    rows.push(fileLoadingRowHtml(0));
  } else if (listing.state === 'error') {
    // 非 git 工作区的「全部变更」是提示态而不是空列表（specs/041 FR-003 / AC-7）：
    // 空列表会被误读成「没有改动」
    const text = listing.error === NOT_A_GIT_WORKSPACE
      ? '不在 git 仓库内，无法列出变更'
      : '读取失败，点击重试';
    const retry = listing.error === NOT_A_GIT_WORKSPACE ? '' : ' data-retry-doc="1"';
    rows.push(`<div class="file-row file-hint file-error"${retry} style="padding-left:${FILE_ROW_BASE_INDENT}px" title="${escapeHtml(listing.error || '')}">${escapeHtml(text)}</div>`);
  } else if (listing.rows.length === 0) {
    rows.push(fileHintRowHtml(
      listing.mode === 'git' ? emptyTextForMode(files.mode) : '没有记录的修改文档',
      0,
    ));
  } else {
    for (const row of listing.rows) rows.push(docRowHtml(files, row));
  }
  filesTreeEl.innerHTML = rows.join('');
}

/**
 * 放弃刷新后的滚动位置回填：用户在刷新在途期间主动滚动时调用（滚轮 / 按键 / 指针），
 * 以用户的最新位置为准（见 `WorkspaceFilesState.pendingScrollTop`）。
 */
function cancelPendingFilesScroll(): void {
  const files = activeFilesState();
  if (files) files.pendingScrollTop = null;
}

/**
 * 递归铺平可见行：展开且已加载的目录继续下钻，未读过的目录挂「加载中」占位并触发
 * 懒加载（loadDir 同步置 loading，回包后重渲染，不会形成渲染循环）。
 */
function renderDirRows(files: WorkspaceFilesState, workspaceId: string, rel: string, depth: number, rows: string[]): void {
  const listing = files.tree.get(rel);
  if (!listing) {
    loadDir(workspaceId, rel);
    rows.push(fileLoadingRowHtml(depth));
    return;
  }
  if (listing.state === 'loading') {
    rows.push(fileLoadingRowHtml(depth));
    return;
  }
  if (listing.state === 'error') {
    rows.push(`<div class="file-row file-hint file-error" data-retry-dir="${escapeHtml(rel)}" style="padding-left:${FILE_ROW_BASE_INDENT + depth * FILE_ROW_INDENT}px" title="${escapeHtml(listing.error || '')}">读取失败，点击重试</div>`);
    return;
  }
  if (listing.entries.length === 0) {
    rows.push(fileHintRowHtml(rel === '' ? '此目录为空' : '（空）', depth));
    return;
  }
  for (const entry of listing.entries) {
    const childRel = rel ? `${rel}/${entry.name}` : entry.name;
    const expandedDir = entry.kind === 'directory' && files.expandedDirs.has(childRel);
    rows.push(fileRowHtml(files, childRel, entry.name, entry.kind, depth, expandedDir, entry.mtimeMs));
    if (expandedDir) renderDirRows(files, workspaceId, childRel, depth + 1, rows);
  }
}

/**
 * 读取一个工作区的某层目录。回包写回**它自己的状态**：切到别的标签页不会作废在途
 * 请求（回来时树已就绪），只有该工作区被关闭（状态丢弃）或手动刷新（代次 +1）才丢弃。
 * 只有正在显示的工作区才触发重渲染，后台工作区的回包静默入缓存。
 */
function loadDir(workspaceId: string, rel: string): void {
  const files = filesStateByWorkspace.get(workspaceId);
  if (!files) return;
  const existing = files.tree.get(rel);
  // 已加载 / 在途不重读；error 允许重试（点错误行）
  if (existing && existing.state !== 'error') return;
  const generation = files.generation;
  files.tree.set(rel, { state: 'loading', entries: [] });
  // 取数来源分流（specs/046 FR-002）：Overlay 对话走 Core 的视图通道，普通对话走磁盘。
  // 视图挂在 Core 私有的挂载命名空间里，宿主读不到，只能由 Core 列。
  const overlaySessionId = files.overlaySessionId;
  const request = overlaySessionId !== null
    ? window.sidebarAPI?.filesListOverlay(overlaySessionId, rel)
    : window.sidebarAPI?.filesList(workspaceId, rel);
  request
    ?.then((res) => {
      // 回包时该工作区已关闭（状态丢弃）或已刷新（代次变化）：丢弃
      if (filesStateByWorkspace.get(workspaceId) !== files || files.generation !== generation) return;
      if (res.ok) files.tree.set(rel, { state: 'loaded', entries: res.entries });
      else files.tree.set(rel, { state: 'error', entries: [], error: res.error || '读取失败' });
      if (workspaceId === activeFilesId) renderFiles();
    })
    .catch((err) => {
      if (filesStateByWorkspace.get(workspaceId) !== files || files.generation !== generation) return;
      // 失败如实显示（FR-006）：不回退成磁盘内容，那会把两个事实混成一个
      files.tree.set(rel, { state: 'error', entries: [], error: String(err) });
      if (workspaceId === activeFilesId) renderFiles();
    });
}

/**
 * 文件浏览器跟随活动工作区。**只切换显示哪一套状态，不清不重建**：每个工作区的
 * 树缓存 / 目录展开 / 选中 / 折叠状态都独立保存（US-42 验收 1 / 3），切走再切回
 * 原样保留；被关闭的工作区状态整体丢弃，重新打开按新工作区处理。
 * 远程（SSH）工作区同样浏览：读盘 / 删除在主进程走 SFTP（electron/sidebarFilesRemote.ts），
 * 渲染层只感知 filesRemote 的差异（右键菜单少一项「在文件资源管理器中打开」）。
 */
export function setFilesWorkspace(state: WorkspacesState | null): void {
  // 关闭掉的工作区状态丢弃（含树缓存与折叠记忆）；重新打开同一目录按全新工作区处理
  if (state) {
    const openIds = new Set(state.workspaces.map((w) => w.id));
    for (const id of [...filesStateByWorkspace.keys()]) {
      if (!openIds.has(id)) filesStateByWorkspace.delete(id);
    }
  }
  const active = state?.workspaces.find((w) => w.id === state.active) ?? null;
  if (!active) {
    filesSectionEl.classList.add('hidden');
    activeFilesId = null;
    filesRemote = false;
    return;
  }
  filesSectionEl.classList.remove('hidden');
  const changed = activeFilesId !== active.id || filesRemote !== active.remote;
  activeFilesId = active.id;
  filesRemote = active.remote;
  const files = filesStateFor(active.id);
  // 切换工作区不做过渡：每个工作区各自记忆展开态，切过去时直接呈现目标状态
  filesSectionEl.classList.remove('files-anim');
  filesSectionEl.classList.toggle('expanded', files.expanded);
  // 展开且根目录还没读过（新工作区 / 重启后恢复展开）才补一次读取；切回已浏览过的
  // 工作区直接命中缓存，不打断它的树
  if (files.expanded && !files.tree.has('')) loadDir(active.id, '');
  // 变更视图开启的工作区重挂哨兵（重载 / 重开后渲染层状态从 localStorage 恢复，
  // 主进程侧的监听需要重新上报；模式上报幂等，重复上报无害——specs/030 FR-003 / specs/041）
  if (files.mode !== 'tree') reportFilesMode(active.id, files);
  // 切工作区后活动对话也变了：归属可能不同，先同步再决定要不要补读根目录
  // （applyOverlaySession 清缓存后自己会重读，这里不重复发请求）
  applyOverlaySession(overlaySession);
  if (changed) {
    closeFilesMenu();
    renderFiles();
  }
}

/** 分区条过渡 / 内容淡入的时长（与 styles.css 的 0.22s 对齐，留一点余量） */
const FILES_SECTION_ANIM_MS = 300;
let filesAnimTimer: number | null = null;

function setFilesExpanded(expanded: boolean): void {
  const id = activeFilesId;
  if (!id) return;
  const files = filesStateFor(id);
  files.expanded = expanded;
  persistFilesExpanded();
  // 用户点击分区条才播过渡：临时挂 files-anim，动画走完摘掉，切工作区时就不会
  // 因残留的过渡属性把状态变化演成动画
  filesSectionEl.classList.add('files-anim');
  filesSectionEl.classList.toggle('expanded', expanded);
  if (filesAnimTimer !== null) window.clearTimeout(filesAnimTimer);
  filesAnimTimer = window.setTimeout(() => {
    filesAnimTimer = null;
    filesSectionEl.classList.remove('files-anim');
  }, FILES_SECTION_ANIM_MS);
  // 展开 / 折叠都必须重画（US-42 验收 1）：renderFiles 在折叠态会清空树 DOM
  // （折叠时不渲染也不读目录），折叠期间任何一次 renderFiles（切换工作区、在途目录
  // 回包）都会把已缓存的树清掉；此时只切 class 不重画，展开就命中「有缓存、无 DOM」
  // 的状态，用户看到空树、只能手动刷新。展开时 renderDirRows 会顺手触发根目录懒加载
  // （首个读取点仍是这次展开，不会把折叠期内容缓存下来）。
  renderFiles();
}

/**
 * 指定工作区的整树刷新（手动刷新按钮 / 删除后 / 自动刷新推送，specs/030 FR-001）：
 * 丢弃该工作区的全部缓存，重读根与已展开目录，保留展开状态；可见工作区记录滚动
 * 位置（内容重铺后回填），后台工作区静默重读（loadDir 的回包本就写回各自状态）。
 * 文档视图开启时连带重取数据。
 */
function refreshWorkspaceFiles(id: string): void {
  const files = filesStateByWorkspace.get(id);
  if (!files) return;
  // 刷新会清空并重读整棵树，DOM 高度先塌后涨：记下当前位置，等内容重新铺满后回填
  // （内容不足时保持待回填，见 renderFiles）
  if (id === activeFilesId) files.pendingScrollTop = filesBodyEl.scrollTop;
  files.generation += 1;
  files.tree.clear();
  loadDir(id, '');
  for (const dir of files.expandedDirs) loadDir(id, dir);
  if (files.mode !== 'tree') loadDocList(id);
  if (id === activeFilesId) renderFiles();
}

/** 刷新按钮 / 删除后的整树刷新（当前工作区的便捷入口） */
function refreshFiles(): void {
  if (activeFilesId === null) return;
  refreshWorkspaceFiles(activeFilesId);
}

/**
 * 取文档视图数据（specs/030 FR-003）：回包写回该工作区自己的状态，代次作废在途回包
 * （与目录读取同一口径），只有正在显示的工作区才触发重渲染。
 */
function loadDocList(workspaceId: string): void {
  const files = filesStateByWorkspace.get(workspaceId);
  if (!files) return;
  const scope = files.docScope;
  // 目录树不取数（specs/041 FR-001：三态里的 tree 走懒加载目录，不发这次请求）
  if (scope === null) return;
  files.docGeneration += 1;
  const generation = files.docGeneration;
  files.docRequested = true;
  files.docListing = { state: 'loading', mode: files.docListing.mode, rows: [] };
  // 取数来源分流（specs/047 FR-001）：Overlay 对话走 Core 的视图 git，普通对话走磁盘 git。
  // 磁盘上的 git 看不到只落私有上层目录的改动，两条来源的行集不同。
  const overlaySessionId = files.overlaySessionId;
  (overlaySessionId !== null
    ? window.sidebarAPI?.filesDocListOverlay(overlaySessionId, scope)
    : window.sidebarAPI?.filesDocList(workspaceId, scope))
    ?.then((res) => {
      if (filesStateByWorkspace.get(workspaceId) !== files || files.docGeneration !== generation) return;
      // 回包期间模式可能已切换：范围变了就作废这次结果（同一份 generation 口径）
      if (files.docScope !== scope) return;
      if (res.ok) files.docListing = { state: 'loaded', mode: res.mode, rows: res.rows };
      else files.docListing = { state: 'error', mode: files.docListing.mode, rows: [], error: res.error || '读取失败' };
      if (workspaceId === activeFilesId) renderFiles();
    })
    .catch((err) => {
      if (filesStateByWorkspace.get(workspaceId) !== files || files.docGeneration !== generation) return;
      if (files.docScope !== scope) return;
      files.docListing = { state: 'error', mode: files.docListing.mode, rows: [], error: String(err) };
      if (workspaceId === activeFilesId) renderFiles();
    });
}

/** 分段 switch 的选中态：按当前模式写 aria-checked（三段恰好一段为 true）。
 *
 * 单选框语义（US-63）——没有「再点一次退出」，所以选中态直接从 `files.mode` 推导，
 * 不另存一份 UI 状态。每段也是 roving tabindex：Tab 只停在当前段上，左右方向键切换。
 */
function renderFilesModeSwitch(mode: FilesMode): void {
  for (const seg of filesModeSegs) {
    const checked = seg.dataset.mode === mode;
    seg.setAttribute('aria-checked', checked ? 'true' : 'false');
    seg.tabIndex = checked ? 0 : -1;
  }
}

/**
 * 切换文件浏览模式（US-63）：唯一转移点。
 *
 * 模式状态只有 `filesStateByWorkspace` 一份，localStorage 是它的持久化投影。切到任一
 * 变更视图即重取数据（并挂 git 哨兵），回目录树时既有展开状态原样恢复；点已选中的段
 * 不做事（单选框语义，不是 toggle）。
 */
function setFilesMode(target: FilesMode): void {
  const id = activeFilesId;
  if (!id) return;
  const files = filesStateFor(id);
  if (files.mode === target) return;
  files.mode = target;
  files.docScope = scopeForMode(target);
  // 换范围即作废在途回包，并把「已取过」重置：新模式的首取由 renderDocFiles 触发
  files.docGeneration += 1;
  files.docRequested = false;
  persistFilesModes();
  closeFilesMenu();
  reportFilesMode(id, files);
  if (files.docScope !== null) loadDocList(id);
  renderFiles();
}

/* ── 选择 ── */

/** 当前可见行（带 data-path 的）按显示顺序取相对路径：Shift 连选的范围基准 */
function visibleFilePaths(): string[] {
  return Array.from(filesTreeEl.querySelectorAll<HTMLElement>('.file-row[data-path]'))
    .map((el) => el.dataset.path || '');
}

function applyFileSelectionClasses(): void {
  const files = activeFilesState();
  if (!files) return;
  filesTreeEl.querySelectorAll<HTMLElement>('.file-row[data-path]').forEach((el) => {
    el.classList.toggle('selected', files.selected.has(el.dataset.path || ''));
  });
}

function clearFileSelection(): void {
  const files = activeFilesState();
  if (!files || files.selected.size === 0) return;
  files.selected.clear();
  files.anchor = null;
  applyFileSelectionClasses();
}

function toggleDirExpanded(rel: string): void {
  const files = activeFilesState();
  if (!files) return;
  if (files.expandedDirs.has(rel)) files.expandedDirs.delete(rel);
  else files.expandedDirs.add(rel);
  // 展开未读过的目录时 renderDirRows 会顺手触发懒加载
  renderFiles();
}

/* ── 右键菜单与动作 ── */

function ensureFilesMenuEl(): HTMLDivElement {
  if (filesMenuEl) return filesMenuEl;
  filesMenuEl = document.createElement('div');
  filesMenuEl.className = 'files-context-menu';
  filesMenuEl.addEventListener('click', (e) => {
    const item = (e.target as HTMLElement).closest<HTMLElement>('[data-menu]');
    if (!item) return;
    e.stopPropagation();
    const action = item.dataset.menu;
    // closeFilesMenu 会把 filesMenuTarget 清空：「在文件资源管理器中打开」与
    // 「在此处打开命令行」只作用于右键项（不吃选中集合），必须先把目标取下来再关菜单
    const target = filesMenuTarget;
    const targetKind = filesMenuKind;
    closeFilesMenu();
    if (action === 'copy-full') copySelectedFilePaths(false);
    else if (action === 'copy-rel') copySelectedFilePaths(true);
    else if (action === 'reveal' && target !== null) revealFilesTarget(target);
    else if (action === 'terminal' && target !== null) openTerminalHere(targetKind === 'directory' ? target : parentRelPath(target));
    else if (action === 'delete') deleteSelectedFiles();
  });
  document.body.appendChild(filesMenuEl);
  return filesMenuEl;
}

function openFilesMenu(x: number, y: number, targetPath: string, targetKind: 'file' | 'directory'): void {
  filesMenuTarget = targetPath;
  filesMenuKind = targetKind;
  const el = ensureFilesMenuEl();
  // 「在文件资源管理器中打开」「在此处打开命令行」只对本地工作区有意义：远程工作区
  // 不显示这两项（主进程对远程同样拒绝，双保险）。
  el.innerHTML = `
    <button class="files-menu-item" data-menu="copy-full">复制完整路径</button>
    <button class="files-menu-item" data-menu="copy-rel">复制相对路径</button>
    ${filesRemote ? '' : '<button class="files-menu-item" data-menu="reveal">在文件资源管理器中打开</button><button class="files-menu-item" data-menu="terminal">在此处打开命令行</button>'}
    <button class="files-menu-item" data-menu="delete">删除</button>`;
  el.classList.add('open');
  // 夹取进视口：靠近右缘 / 底部时向左 / 向上收（先量尺寸再定位）
  const rect = el.getBoundingClientRect();
  el.style.left = `${Math.max(4, Math.min(x, window.innerWidth - rect.width - 4))}px`;
  el.style.top = `${Math.max(4, Math.min(y, window.innerHeight - rect.height - 4))}px`;
}

function closeFilesMenu(): void {
  filesMenuTarget = null;
  if (filesMenuEl) filesMenuEl.classList.remove('open');
}

function copySelectedFilePaths(relative: boolean): void {
  const id = activeFilesId;
  const files = activeFilesState();
  if (!id || !files || files.selected.size === 0) return;
  window.sidebarAPI?.filesCopyPaths(id, [...files.selected], relative)
    .then((res) => {
      if (!res.ok) console.error('[sidebar] copy file paths failed:', res.error);
    })
    .catch((err) => console.error('[sidebar] copy file paths failed:', err));
}

function revealFilesTarget(targetPath: string): void {
  if (!activeFilesId || filesRemote) return;
  window.sidebarAPI?.filesReveal(activeFilesId, targetPath)
    .then((res) => {
      if (!res.ok) console.error('[sidebar] reveal in file explorer failed:', res.error);
    })
    .catch((err) => console.error('[sidebar] reveal in file explorer failed:', err));
}

/** 相对路径的父目录（'a/b/c' → 'a/b'，顶层 → 根 ''）：rel 一律 '/' 分隔（约定格式） */
function parentRelPath(rel: string): string {
  const index = rel.lastIndexOf('/');
  return index < 0 ? '' : rel.slice(0, index);
}

/** 在目录上打开系统命令行（右键「在此处打开命令行」）：本地工作区专属，主进程拉起终端 */
function openTerminalHere(dirRel: string): void {
  if (!activeFilesId || filesRemote) return;
  window.sidebarAPI?.filesOpenTerminal(activeFilesId, dirRel)
    .then((res) => {
      if (!res.ok) console.error('[sidebar] open terminal failed:', res.error);
    })
    .catch((err) => console.error('[sidebar] open terminal failed:', err));
}

function deleteSelectedFiles(): void {
  const id = activeFilesId;
  const files = activeFilesState();
  if (!id || !files || files.selected.size === 0) return;
  window.sidebarAPI?.filesDelete(id, [...files.selected])
    .then((res) => {
      // 用户取消 → 不动树；其余（成功 / 部分失败）都刷新：被删项消失、失败项仍在。
      // 删除后清空选中：被删的路径已无意义，残留选中只会在树上高亮不存在的行。
      if (!res.ok && res.error === 'cancelled') return;
      files.selected.clear();
      files.anchor = null;
      refreshFiles();
    })
    .catch((err) => console.error('[sidebar] delete files failed:', err));
}

/**
 * 双击文件行：打开方式（内置文本 / 图片窗口 / 系统应用）由主进程按类型分流。
 * 远程工作区的已知二进制在这里直接跳过（US-42 验收 6：远程二进制不支持打开），
 * 不发 IPC——避免为「注定打不开」的文件去做 SFTP 嗅探；未知扩展名仍交给主进程嗅探。
 *
 * Overlay 对话（specs/046 FR-003）走另一条通道：内容由 Core 从视图读出，宿主不读盘。
 * 图片 / 二进制在 Overlay 对话里不支持（系统应用打不开视图里的路径），这里直接跳过，
 * 与远程二进制同一口径。
 */
function openFileRow(rel: string): void {
  const id = activeFilesId;
  if (!id) return;
  const files = filesStateByWorkspace.get(id);
  const overlaySessionId = files?.overlaySessionId ?? null;
  if (overlaySessionId !== null) {
    if (classifyFileForOpen(rel) === 'binary' || classifyFileForOpen(rel) === 'image') return;
  } else if (filesRemote && classifyFileForOpen(rel) === 'binary') {
    return;
  }
  // 打开来源决定初始视图（specs/040 FR-003）：变更视图双击 → 'changes'（非新增文件落
  // 差异视图）；目录树 / 文档视图双击 → 'tree'
  const source: 'tree' | 'changes' = files?.mode === 'changes' ? 'changes' : 'tree';
  const request = overlaySessionId !== null
    ? window.sidebarAPI?.filesOpenOverlay(id, overlaySessionId, rel, source)
    : window.sidebarAPI?.filesOpen(id, rel, source);
  request
    ?.then((res) => {
      if (!res.ok && res.error !== REMOTE_BINARY_UNSUPPORTED && res.error !== OVERLAY_BINARY_UNSUPPORTED) {
        console.error('[sidebar] open file failed:', res.error);
      }
    })
    .catch((err) => console.error('[sidebar] open file failed:', err));
}

/* ── 事件绑定（init 调用一次；树内容重建不受影响，全部委托在固定容器上） ── */

export function bindFilesEvents(): void {
  filesHeaderEl.addEventListener('click', () => {
    const files = activeFilesState();
    if (files) setFilesExpanded(!files.expanded);
  });
  filesRefreshBtn.addEventListener('click', (e) => {
    // 刷新按钮在分区条内：不要顺带触发分区条的展开 / 折叠
    e.stopPropagation();
    refreshFiles();
  });
  // 分段 switch（US-63）：容器在分区内，点击不要顺带展开 / 折叠分区；
  // 点已选中的段是空操作（单选框语义），模式转移只在 setFilesMode 一处。
  filesModeSwitchEl.addEventListener('click', (e) => {
    e.stopPropagation();
    const seg = (e.target as HTMLElement).closest<HTMLElement>('.files-mode-seg');
    const mode = seg?.dataset.mode;
    if (mode === 'tree' || mode === 'changes' || mode === 'doc') setFilesMode(mode);
  });
  // 键盘：左右方向键在 radiogroup 内环绕切换并跟随焦点（WAI-ARIA radio 组口径）
  filesModeSwitchEl.addEventListener('keydown', (e) => {
    if (e.key !== 'ArrowLeft' && e.key !== 'ArrowRight') return;
    e.preventDefault();
    e.stopPropagation();
    const files = activeFilesState();
    if (!files) return;
    const next = stepFilesMode(files.mode, e.key === 'ArrowRight' ? 1 : -1);
    setFilesMode(next);
    filesModeSegs.find((seg) => seg.dataset.mode === next)?.focus();
  });

  filesTreeEl.addEventListener('click', (e) => {
    const row = (e.target as HTMLElement).closest<HTMLElement>('.file-row');
    if (!row) {
      // 点击空白处清空选择（资源管理器行为）
      clearFileSelection();
      return;
    }
    const files = activeFilesState();
    if (!files) return;
    // 读取失败的目录行：点击重试；文档视图的错误行同理（data-retry-doc）
    const retryDir = row.dataset.retryDir;
    if (retryDir !== undefined) {
      files.tree.delete(retryDir);
      if (activeFilesId !== null) loadDir(activeFilesId, retryDir);
      return;
    }
    if (row.dataset.retryDoc !== undefined) {
      if (activeFilesId !== null) loadDocList(activeFilesId);
      return;
    }
    const path = row.dataset.path;
    if (!path) return; // 提示行（加载中 / 空目录）不可选
    // 双击的第二下不再翻转目录（e.detail >= 2）：否则目录双击 = 展开 + 折叠来回抖。
    // 双击的第一下已经翻过一次，净效果仍是「展开」。
    if (e.detail >= 2 && row.dataset.kind === 'directory') return;
    // 折叠箭头只切换目录展开，不改选中（与 VS Code 资源管理器一致）；
    // 变更视图全部层级默认展开，目录行没有折叠语义（specs/030 FR-003 / specs/041）
    if (files.mode === 'tree' && row.dataset.kind === 'directory' && (e.target as HTMLElement).closest('.file-chevron')) {
      toggleDirExpanded(path);
      return;
    }
    const visible = visibleFilePaths();
    if (e.shiftKey && files.anchor !== null) {
      // Shift 连选：以锚点为界取当前可见行序的连续段（锚点不在可见行里时退化为单选）
      const from = visible.indexOf(files.anchor);
      const to = visible.indexOf(path);
      if (from >= 0 && to >= 0) {
        const [lo, hi] = from <= to ? [from, to] : [to, from];
        files.selected.clear();
        for (let i = lo; i <= hi; i++) files.selected.add(visible[i]);
      } else {
        files.selected.clear();
        files.selected.add(path);
        files.anchor = path;
      }
    } else if (e.ctrlKey || e.metaKey) {
      if (files.selected.has(path)) files.selected.delete(path);
      else files.selected.add(path);
      files.anchor = path;
    } else {
      files.selected.clear();
      files.selected.add(path);
      files.anchor = path;
      // 目录单击即展开 / 折叠（US-42：单展开，不要双击）；Ctrl / Shift 多选不触发。
      // 双击的第二下不再翻转（上面已整体 return），目录双击不会来回抖。
      // 文档视图里目录行只选中不折叠（specs/030 FR-003）。
      if (row.dataset.kind === 'directory' && files.mode === 'tree') toggleDirExpanded(path);
    }
    applyFileSelectionClasses();
  });

  // 双击文件行打开（US-42 验收 6）：目录不响应双击（单击已展开 / 折叠），
  // 提示行（无 data-path）与错误行（data-retry-dir）也不响应
  filesTreeEl.addEventListener('dblclick', (e) => {
    const row = (e.target as HTMLElement).closest<HTMLElement>('.file-row[data-kind="file"][data-path]');
    if (!row || row.dataset.retryDir !== undefined) return;
    openFileRow(row.dataset.path || '');
  });

  filesTreeEl.addEventListener('contextmenu', (e) => {
    e.preventDefault();
    const row = (e.target as HTMLElement).closest<HTMLElement>('.file-row[data-path]');
    const files = activeFilesState();
    if (!row || !row.dataset.path || !files) {
      closeFilesMenu();
      return;
    }
    // 右键未选中的项：先把它置为唯一选中项，再弹菜单（资源管理器标准行为）
    const path = row.dataset.path;
    if (!files.selected.has(path)) {
      files.selected.clear();
      files.selected.add(path);
      files.anchor = path;
      applyFileSelectionClasses();
    }
    openFilesMenu(e.clientX, e.clientY, path, row.dataset.kind === 'directory' ? 'directory' : 'file');
  });

  // 键盘：Ctrl/Cmd+A 全选可见项、Delete 删除选中、Esc 清空
  filesTreeEl.addEventListener('keydown', (e) => {
    if (e.key === 'Escape') {
      closeFilesMenu();
      clearFileSelection();
      return;
    }
    const files = activeFilesState();
    if (!files) return;
    if ((e.ctrlKey || e.metaKey) && (e.key === 'a' || e.key === 'A')) {
      e.preventDefault();
      files.selected.clear();
      for (const p of visibleFilePaths()) files.selected.add(p);
      applyFileSelectionClasses();
      return;
    }
    if (e.key === 'Delete' && files.selected.size > 0) {
      e.preventDefault();
      deleteSelectedFiles();
    }
  });
  // 行不是 focusable 的：按下时把焦点移到树容器，Delete / Ctrl+A 才有接收者
  filesTreeEl.addEventListener('mousedown', () => filesTreeEl.focus({ preventScroll: true }));
  // 刷新后的滚动位置回填：用户主动滚动（滚轮 / 按键 / 指针）即放弃回填，以用户位置为准
  filesBodyEl.addEventListener('wheel', cancelPendingFilesScroll, { passive: true });
  filesBodyEl.addEventListener('pointerdown', cancelPendingFilesScroll, true);
  filesTreeEl.addEventListener('keydown', cancelPendingFilesScroll);
  // 菜单的关闭路径：点树外任意处、滚树、窗口失焦 / 缩放；Esc 在树 keydown 与 document 兜底
  document.addEventListener('click', (e) => {
    if (!(e.target as HTMLElement).closest('.files-context-menu')) closeFilesMenu();
  });
  document.addEventListener('keydown', (e) => {
    if (e.key === 'Escape') closeFilesMenu();
  });
  filesBodyEl.addEventListener('scroll', closeFilesMenu, true);
  window.addEventListener('blur', closeFilesMenu);
  window.addEventListener('resize', closeFilesMenu);

  // 主进程失效信号（specs/030 FR-001 / FR-003）：Write 新建 → 树重读（工作区可见或
  // 后台都重读，后台回包静默入缓存）；git 哨兵 → 文档视图重取（仅开启时）
  window.sidebarAPI?.onFilesInvalidated((payload) => {
    const id = typeof payload?.workspaceId === 'string' ? payload.workspaceId : null;
    if (id === null) return;
    const reasons = Array.isArray(payload.reasons) ? payload.reasons : [];
    if (reasons.includes('tree')) refreshWorkspaceFiles(id);
    // 失效推送（specs/030 / specs/041 FR-004）：哨兵本来就在听 .git，两种变更视图
    // 共用同一次推送——`doc` / `changes` 各自只刷新自己那一态
    const files = filesStateByWorkspace.get(id);
    if (files && ((reasons.includes('doc') && files.mode === 'doc')
      || (reasons.includes('changes') && files.mode === 'changes'))) {
      loadDocList(id);
    }
  });
}
