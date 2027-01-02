/**
 * Markdown 预览窗口入口（US-42 验收 6 / US-38 验收 1）
 *
 * 与 Monaco 查看窗口同一 vite 工程的多入口（共享一份 Monaco bundle 与装配，见
 * monacoSetup.ts）。数据流：main 进程渲染并净化 HTML（`src/host/markdownHtml.ts`）
 * 后经 preload 桥接发 markdown-init / markdown-refresh，本页维护三档互斥的视图状态
 * （`DocMode`）：
 * - `rendered`：`article.markdown-body`，innerHTML 注入（内容在生成侧零信任，
 *   页面 CSP 拦内联脚本兜底）；
 * - `full`：页内只读 Monaco（markdown 语法着色）展示原始源文——旧的 `<pre>` 源文
 *   视图废弃；
 * - `changes`：相对 git HEAD 的只读 DiffEditor（specs/040）。
 *
 * 自绘标题栏由本页绘制（非 macOS 去系统边框）：全文 / 变更 / 渲染三个状态按钮与
 * 最小化-最大化-关闭按钮，当前状态高亮；窗口控制经 window message → preload →
 * `markdown-window-control` 回主进程执行（发送方校验在主进程）；macOS 保留系统
 * 红绿灯，只注入状态按钮。初始状态：变更入口（非新增文件）落变更档（带行目标时在
 * diff 中定位）；否则带 lineTarget（聊天链接行目标）落全文档并定位——渲染视图对应不了
 * 源行号；其余落渲染。
 */

import * as monaco from 'monaco-editor';
import 'monaco-editor/min/vs/editor/editor.main.css';
import {
  UNICODE_HIGHLIGHT_OFF,
  currentTheme,
  followSystemEditorTheme,
  revealDiffLineTarget,
  revealLineTarget,
} from './monacoSetup';
import { parseLineTarget, type LineTarget } from './lineTarget';

/**
 * 预览窗口的视图状态（specs/040 FR-002 的三态单选）。
 *
 * 三个状态互斥、标题栏各有一个按钮，当前状态高亮：一个字段而不是「内容模式 ×
 * 源文模式」两个正交字段——「文本」不是独立状态，它就是「全文」（同一个状态
 * 两个名字正是这次要拆掉的）。
 */
type DocMode = 'full' | 'changes' | 'rendered';
type WindowControlAction = 'minimize' | 'toggle-maximize' | 'close';

interface LabelSet {
  /** 三个状态按钮（specs/040 FR-002）：全文 / 变更 / 渲染 */
  full: string;
  changes: string;
  rendered: string;
  minimize: string;
  maximize: string;
  close: string;
  /** 渲染视图代码块 / 行内代码的复制按钮文案 */
  copy: string;
  copied: string;
  copyFailed: string;
}

/** 主进程对 diff 请求的应答（specs/040 FR-001） */
type DiffReply =
  | { type: 'diff'; requestId: string | null; kind: 'diff'; payload: { before: string; after: string } }
  | { type: 'diff'; requestId: string | null; kind: 'empty' }
  | { type: 'diff'; requestId: string | null; kind: 'error'; message: string };

interface MarkdownInitData {
  title?: unknown;
  /** 渲染正文最大宽度（CSS px；主进程按显示器物理尺寸换算目标 cm，见 displayMetrics.ts） */
  bodyMaxWidthPx?: unknown;
  bodyHtml?: unknown;
  text?: unknown;
  /** 行定位目标（specs/066）：`select` 决定全文档是否划选（Read 选中、Edit 只定位） */
  lineTarget?: unknown;
  windowControls?: unknown;
  labels?: Partial<Record<keyof LabelSet, unknown>>;
  /** 初始视图（specs/040 FR-003 / AC-8）：`changes` 且可切换时先落变更档 */
  initialView?: unknown;
  /** 是否可切换变更档（非 git 工作区为 false，AC-9） */
  canDiff?: unknown;
}

// ==================== 状态 ====================

const DEFAULT_LABELS: LabelSet = {
  full: '全文',
  changes: '变更',
  rendered: '渲染',
  minimize: 'Minimize',
  maximize: 'Maximize',
  close: 'Close',
  copy: '复制',
  copied: '已复制',
  copyFailed: '复制失败',
};

const state = {
  /** 当前视图状态（三个状态按钮的单选值） */
  mode: 'rendered' as DocMode,
  /** 是否可切换变更档（非 git 工作区为 false，按钮置灰；AC-9） */
  canDiff: false,
  sourceText: '',
  bodyHtml: '',
  /**
   * 打开后首次呈现对应视图时消费的行目标（specs/066 FR-003）：首次建全文档编辑器或
   * 首次建 DiffEditor 时消费一次；之后切档不重复定位。
   */
  pendingLineTarget: null as LineTarget | null,
  windowControls: false,
  labels: DEFAULT_LABELS,
  /** 最近一次 diff 应答（切回变更档不必重新请求） */
  lastDiff: null as { kind: string; payload?: { before: string; after: string }; message?: string } | null,
  /** 进行中的 diff 请求 id（过期回包丢弃） */
  pendingDiffRequest: null as string | null,
};

const article = document.querySelector('article.markdown-body') as HTMLElement;
const editorContainer = document.getElementById('markdown-source-view') as HTMLElement;
const titlebar = document.getElementById('markdown-titlebar') as HTMLElement;
const docTitle = titlebar.querySelector('.doc-title') as HTMLElement;
const controls = titlebar.querySelector('.controls') as HTMLElement;

/** 三个状态按钮（DOM 顺序：全文 / 变更 / 渲染） */
const modeButtons = new Map<DocMode, HTMLButtonElement>();
let editor: monaco.editor.IStandaloneCodeEditor | null = null;
let diffEditor: monaco.editor.IStandaloneDiffEditor | null = null;

// ==================== 视图切换 ====================

/** 把 `state.mode` 落到 DOM：三个按钮的高亮 + 主区域显示哪一档 */
function applyMode(): void {
  updateModeButtons();
  const rendered = state.mode === 'rendered';
  article.hidden = !rendered;
  editorContainer.hidden = rendered;
  if (rendered) return;
  if (state.mode === 'changes') {
    // 已建好 diff 视图就不重建（切走再切回不丢两侧内容与滚动位置）
    if (diffEditor) return;
    if (state.lastDiff) renderDiffReply(state.lastDiff);
    else requestDiff();
    return;
  }
  // 全文档：从 diff 回来时容器里还是 DiffEditor，先释放再建只读编辑器；空态 / 错误态
  // 往容器里写过提示行（此时没有编辑器），一并清掉，否则会和编辑器 DOM 叠加
  if (diffEditor) disposeSourceEditor();
  else if (!editor) editorContainer.textContent = '';
  ensureEditor();
}

/** 点状态按钮：三个状态互斥，当前状态再点是空操作（与侧栏分段 switch 同一口径） */
function selectMode(mode: DocMode): void {
  if (state.mode === mode) return;
  // 变更档依赖 git 上下文（AC-9）：按钮本身已置灰，这里再挡一次（键盘 / 脚本触发）
  if (mode === 'changes' && !state.canDiff) return;
  state.mode = mode;
  applyMode();
}

/** 三个状态按钮的高亮与可点性（specs/040 FR-002 / AC-9） */
function updateModeButtons(): void {
  for (const [mode, button] of modeButtons) {
    const active = state.mode === mode;
    button.classList.toggle('active', active);
    button.setAttribute('aria-pressed', active ? 'true' : 'false');
    if (mode !== 'changes') continue;
    // 可点性只由 canDiff 决定：不可用时置灰并说明原因，而不是让用户点出一片空白
    button.disabled = !state.canDiff;
    button.title = state.canDiff ? '' : '不在 git 仓库内，无法显示变更';
  }
}

/** 变更档的编辑器容器：与全文共用同一个容器（渲染实现只有一份 DiffEditor） */
function renderDiffReply(reply: { kind: string; payload?: { before: string; after: string }; message?: string }): void {
  disposeSourceEditor();
  editorContainer.hidden = false;
  article.hidden = true;
  if (reply.kind === 'error') {
    editorContainer.textContent = '无法读取变更，请重试';
    return;
  }
  if (reply.kind === 'empty') {
    editorContainer.textContent = '没有改动';
    return;
  }
  const payload = reply.payload ?? { before: '', after: '' };
  diffEditor = monaco.editor.createDiffEditor(editorContainer, {
    theme: currentTheme(),
    fontSize: 13,
    fontFamily: 'Consolas, "Courier New", monospace',
    automaticLayout: true,
    minimap: { enabled: false },
    renderSideBySide: true,
    readOnly: true,
    scrollBeyondLastLine: false,
    wordWrap: 'on',
    unicodeHighlight: UNICODE_HIGHLIGHT_OFF,
  });
  diffEditor.setModel({
    original: monaco.editor.createModel(payload.before, 'markdown'),
    modified: monaco.editor.createModel(payload.after, 'markdown'),
  });
  // 初始落变更档时在这里消费一次行目标（specs/066 FR-003）：Edit 只滚动定位、不选中
  if (state.pendingLineTarget) {
    const target = state.pendingLineTarget;
    state.pendingLineTarget = null;
    const diff = diffEditor;
    requestAnimationFrame(() => {
      if (diffEditor === diff) revealDiffLineTarget(diff, target);
    });
  }
}

/** 释放源文侧编辑器（全文 / diff 两档共用这一处清理）。
 *
 * 同时清空容器的文字内容：空态 / 错误态往容器里写过提示行，不清会在切回全文后
 * 与编辑器 DOM 叠加（表现为「没有改动」和正文同时出现）。 */
function disposeSourceEditor(): void {
  editorContainer.textContent = '';
  if (editor) {
    editor.getModel()?.dispose?.();
    editor.dispose();
    editor = null;
  }
  if (diffEditor) {
    diffEditor.getOriginalEditor?.()?.getModel()?.dispose?.();
    diffEditor.getModifiedEditor?.()?.getModel()?.dispose?.();
    diffEditor.dispose();
    diffEditor = null;
  }
}

/** 索取两侧原文（主进程跑 git show + 读盘）。
 *
 * 已有在途请求时不重复发：`applyMode()` 与按钮 handler 都会走到这里，重复发会让
 * 后一个 requestId 覆盖前一个，先回的那份被当成过期丢弃（表现为「点了没反应」）。 */
function requestDiff(): void {
  if (state.pendingDiffRequest) return;
  const bridge = (window as unknown as { monacoDiffBridge?: { request(requestId: string): void } }).monacoDiffBridge;
  if (!bridge) {
    renderDiffReply({ kind: 'error' });
    return;
  }
  const requestId = `md-diff-${Date.now()}-${Math.random().toString(36).slice(2)}`;
  state.pendingDiffRequest = requestId;
  bridge.request(requestId);
}

// ==================== 全文档视图 ====================

/** 只读 Monaco 懒创建：默认渲染视图，不为源文预付编辑器创建成本 */
function ensureEditor(): void {
  if (editor) {
    // 从隐藏切回可见时 automaticLayout 的 ResizeObserver 可能不立即补一帧
    requestAnimationFrame(() => editor?.layout());
    return;
  }
  editor = monaco.editor.create(editorContainer, {
    model: monaco.editor.createModel(state.sourceText, 'markdown'),
    theme: currentTheme(),
    fontSize: 13,
    fontFamily: 'Consolas, "Courier New", monospace',
    automaticLayout: true,
    minimap: { enabled: true },
    scrollBeyondLastLine: false,
    readOnly: true,
    wordWrap: 'on',
    unicodeHighlight: UNICODE_HIGHLIGHT_OFF,
  });
  // 聊天链接带行目标（specs/066）：初始即全文档时定位一次（Read 选中、Edit 只定位）
  if (state.pendingLineTarget) {
    const target = state.pendingLineTarget;
    state.pendingLineTarget = null;
    const codeEditor = editor;
    requestAnimationFrame(() => {
      if (editor === codeEditor) revealLineTarget(codeEditor, target);
    });
  }
}

// ==================== 渲染视图代码复制 ====================

/** 与 webview 代码块复制按钮同形的 stroke 图形（不依赖图标库） */
const GLYPH_COPY =
  '<svg viewBox="0 0 16 16" aria-hidden="true"><rect x="5.5" y="5.5" width="8" height="8" rx="1.5" /><path d="M10.5 5.5V4A1.5 1.5 0 0 0 9 2.5H4A1.5 1.5 0 0 0 2.5 4v5A1.5 1.5 0 0 0 4 10.5h1.5" /></svg>';
const GLYPH_CHECK =
  '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M3 8.5l3.2 3.2L13 4.9" /></svg>';

type CopyFeedback = 'idle' | 'copied' | 'failed';

/**
 * 给渲染正文里的 fenced 代码块加 hover 复制按钮（与 webview 的代码块复制
 * 同一口径）：容器只包一层定位壳，按钮与代码文本并列而不是插入代码内部——
 * 复制出来的文本与 DOM 里看到的代码完全一致；单个反引号的行内代码不挂按钮。
 */
function enhanceCodeCopy(): void {
  for (const pre of Array.from(article.querySelectorAll('pre'))) {
    const code = pre.querySelector('code');
    if (!code) continue;
    const wrapper = document.createElement('div');
    wrapper.className = 'code-block';
    pre.replaceWith(wrapper);
    wrapper.appendChild(pre);
    wrapper.appendChild(createCopyButton(code));
  }
}

function createCopyButton(code: HTMLElement): HTMLButtonElement {
  const button = document.createElement('button');
  button.type = 'button';
  button.className = 'md-copy-btn';
  const icon = document.createElement('span');
  icon.className = 'md-copy-icon';
  const label = document.createElement('span');
  label.className = 'md-copy-label';
  button.append(icon, label);

  let resetTimer: number | undefined;
  const apply = (feedback: CopyFeedback): void => {
    const text =
      feedback === 'copied' ? state.labels.copied
        : feedback === 'failed' ? state.labels.copyFailed
          : state.labels.copy;
    icon.innerHTML = feedback === 'copied' ? GLYPH_CHECK : GLYPH_COPY;
    label.textContent = text;
    button.title = text;
    button.setAttribute('aria-label', text);
    button.classList.toggle('copied', feedback === 'copied');
    button.classList.toggle('failed', feedback === 'failed');
  };
  apply('idle');

  const finish = (feedback: CopyFeedback): void => {
    apply(feedback);
    // 复制结果只保留 2 秒（与 webview 代码块复制反馈同口径）
    resetTimer = window.setTimeout(() => {
      apply('idle');
      resetTimer = undefined;
    }, 2000);
  };

  button.addEventListener('click', (event) => {
    event.preventDefault();
    event.stopPropagation();
    if (resetTimer !== undefined) {
      window.clearTimeout(resetTimer);
      resetTimer = undefined;
    }
    const text = code.textContent ?? '';
    const clipboard = navigator.clipboard;
    if (!clipboard) {
      finish('failed');
      return;
    }
    void clipboard.writeText(text).then(
      () => finish('copied'),
      () => finish('failed'),
    );
  });

  return button;
}

// ==================== 刷新（specs/018：三档视图都跟随源文件刷新） ====================

function onRefresh(data: { bodyHtml?: unknown; text?: unknown }): void {
  if (typeof data.bodyHtml === 'string') state.bodyHtml = data.bodyHtml;
  if (typeof data.text === 'string') state.sourceText = data.text;
  // 渲染区始终同步（文本档刷新后切回不看过期内容）；滚动位置只在渲染视图恢复
  // （全文档由编辑器自己持有光标与滚动）
  const scrolling = document.scrollingElement;
  const scrollTop = scrolling?.scrollTop ?? window.scrollY;
  article.innerHTML = state.bodyHtml;
  enhanceCodeCopy();
  if (state.mode === 'rendered') {
    if (scrolling) scrolling.scrollTop = scrollTop;
    else window.scrollTo(0, scrollTop);
  }
  if (state.mode === 'changes') {
    // 变更档：两侧原文都要重取（spec 边界第 2 条）。在途请求作废（应答按 requestId
    // 丢弃），否则新内容会被旧回包盖回去
    state.lastDiff = null;
    state.pendingDiffRequest = null;
    requestDiff();
    return;
  }
  if (editor) {
    const viewState = editor.saveViewState();
    editor.getModel()?.setValue(state.sourceText);
    if (viewState) editor.restoreViewState(viewState);
  }
}

// ==================== 自绘标题栏 ====================

/** 与主窗口标题栏同款 10×10 stroke 图形（electron/titlebar/index.html） */
function svgGlyph(paths: string): string {
  return `<svg viewBox="0 0 10 10" aria-hidden="true">${paths}</svg>`;
}

const GLYPH_MINIMIZE = svgGlyph('<path d="M0 5h10" />');
const GLYPH_MAXIMIZE = svgGlyph('<rect x="0.5" y="0.5" width="9" height="9" rx="1" />');
const GLYPH_CLOSE = svgGlyph('<path d="M0.5 0.5l9 9M9.5 0.5l-9 9" />');

function sendWindowControl(action: WindowControlAction): void {
  window.postMessage({ type: 'window-control', action }, '*');
}

function windowControlButton(glyph: string, label: string, action: WindowControlAction): HTMLButtonElement {
  const button = document.createElement('button');
  button.type = 'button';
  button.className = 'wc';
  if (action === 'close') button.className += ' wc-close';
  button.title = label;
  button.setAttribute('aria-label', label);
  button.innerHTML = glyph;
  button.addEventListener('click', () => sendWindowControl(action));
  return button;
}

/** 只在 init 到达时执行一次；状态按钮已建过即跳过 */
function buildTitlebar(): void {
  if (modeButtons.size > 0) return;
  docTitle.textContent = document.title;
  /** 状态按钮（specs/040 FR-002 三态单选）：文案随 init 下发，当前档由 aria-pressed + .active 高亮 */
  const makeModeButton = (mode: DocMode): HTMLButtonElement => {
    const button = document.createElement('button');
    button.type = 'button';
    button.className = 'view-toggle';
    button.dataset.mode = mode;
    button.textContent = state.labels[mode];
    button.setAttribute('aria-pressed', 'false');
    button.addEventListener('click', () => selectMode(mode));
    return button;
  };
  // 顺序：全文 / 变更 / 渲染——渲染档在最小化左侧，紧邻窗口控制
  for (const mode of ['full', 'changes', 'rendered'] as const) {
    const button = makeModeButton(mode);
    modeButtons.set(mode, button);
    controls.appendChild(button);
  }
  if (state.windowControls) {
    controls.appendChild(windowControlButton(GLYPH_MINIMIZE, state.labels.minimize, 'minimize'));
    controls.appendChild(windowControlButton(GLYPH_MAXIMIZE, state.labels.maximize, 'toggle-maximize'));
    controls.appendChild(windowControlButton(GLYPH_CLOSE, state.labels.close, 'close'));
    // Windows 惯例：标题栏空白区双击切换最大化
    titlebar.addEventListener('dblclick', (event) => {
      if ((event.target as HTMLElement).closest('.controls')) return;
      sendWindowControl('toggle-maximize');
    });
  }
}

// ==================== 消息 ====================

function asString(value: unknown, fallback: string): string {
  return typeof value === 'string' && value.length > 0 ? value : fallback;
}

function onInit(data: MarkdownInitData): void {
  state.windowControls = data.windowControls === true;
  state.labels = {
    full: asString(data.labels?.full, state.labels.full),
    changes: asString(data.labels?.changes, state.labels.changes),
    rendered: asString(data.labels?.rendered, state.labels.rendered),
    minimize: asString(data.labels?.minimize, state.labels.minimize),
    maximize: asString(data.labels?.maximize, state.labels.maximize),
    close: asString(data.labels?.close, state.labels.close),
    copy: asString(data.labels?.copy, state.labels.copy),
    copied: asString(data.labels?.copied, state.labels.copied),
    copyFailed: asString(data.labels?.copyFailed, state.labels.copyFailed),
  };
  state.sourceText = typeof data.text === 'string' ? data.text : '';
  state.bodyHtml = typeof data.bodyHtml === 'string' ? data.bodyHtml : '';
  const lineTarget = parseLineTarget(data.lineTarget);
  state.pendingLineTarget = lineTarget;
  state.canDiff = data.canDiff === true;
  // 初始状态（specs/040 FR-003 / specs/066 FR-001）：变更入口且可切换时直接落变更档
  // （Edit 带行号也落变更档，行目标在 diff 渲染后定位）；否则有行目标落全文档
  // （渲染视图对应不了源行号），无行目标落渲染档
  const wantsChanges = data.initialView === 'changes' && state.canDiff;
  state.mode = wantsChanges ? 'changes' : (lineTarget ? 'full' : 'rendered');
  // 窗口标题随打开对象变化：构建期 <title> 只是兜底，文档标题在这里落定
  if (typeof data.title === 'string' && data.title) document.title = data.title;
  // 固定物理最大宽度（主进程换算出的 CSS px）：窗口更宽时居中留白，更窄时随窗口收紧
  if (typeof data.bodyMaxWidthPx === 'number' && data.bodyMaxWidthPx > 0) {
    article.style.maxWidth = `${data.bodyMaxWidthPx}px`;
  }
  buildTitlebar();
  article.innerHTML = state.bodyHtml;
  enhanceCodeCopy();
  applyMode();
}

// 经 monacoPreload 桥接：markdown-init / markdown-refresh / viewer-title → window message
window.addEventListener('message', (event) => {
  const data = event.data as
    | (MarkdownInitData & { type: 'init' })
    | { type: 'refresh'; bodyHtml?: unknown; text?: unknown }
    | { type: 'title'; title?: unknown }
    | DiffReply
    | null;
  if (!data || typeof data !== 'object') return;
  if (data.type === 'title') {
    if (typeof (data as { title?: unknown }).title === 'string') {
      const title = (data as { title: string }).title;
      if (title) {
        document.title = title;
        docTitle.textContent = title;
      }
    }
    return;
  }
  if (data.type === 'refresh') {
    onRefresh(data as { bodyHtml?: unknown; text?: unknown });
    return;
  }
  if (data.type === 'diff') {
    applyDiffReply(data);
    return;
  }
  if (data.type === 'init') {
    onInit(data);
  }
});

/** 应用主进程的 diff 应答（specs/040 AC-2 的空态判定在主进程的 buildDiffResult） */
function applyDiffReply(reply: DiffReply): void {
  if (reply.requestId !== null && reply.requestId !== state.pendingDiffRequest) return;
  state.pendingDiffRequest = null;
  state.lastDiff = reply;
  // 应答回来时用户可能已经切到别的档：只记下结果，切回变更档时直接用
  if (state.mode !== 'changes') return;
  renderDiffReply(reply);
  updateModeButtons();
}

followSystemEditorTheme();
