/**
 * 远程终端窗口的页面逻辑（docs/hosts/electron-multi-workspace.md 第 14 节）。
 *
 * 渲染端是**纯投影**：标签表由主进程整表推送（`terminal:tabs`），本页面只渲染
 * 标签条 / xterm / 连接中与断开态覆盖层，回传的动作只有 new-tab / input / resize /
 * close-tab / reconnect / close-window（docs/hosts/electron-multi-workspace.md 第 14.8 节）。终端仿真用
 * @xterm/xterm：输出按字节流写入（UTF-8 由 xterm 增量解码），键入经 API 送通道
 * stdin（FR-004）。
 *
 * 主题由主进程推送（`terminal:theme`），字号在开窗时经 query 注入、运行期不热切
 * （FR-009）。复制（选中即复制 + 快捷键复制）写走主进程 clipboard 模块（FR-005）；
 * 粘贴交给 xterm 的 `paste` 处理——快捷键走原生 paste 事件，鼠标中键见
 * `attachMiddleClickPaste`；`Ctrl+/` 的补映射见 `attachKeyHandlers` 的说明。
 */

import { Terminal } from '@xterm/xterm';
import { FitAddon } from '@xterm/addon-fit';
import '@xterm/xterm/css/xterm.css';
import {
  XTERM_THEMES,
  TERMINAL_MINIMUM_CONTRAST_RATIO,
  type TerminalTheme,
} from './xtermThemes.js';
import { getTerminalLabels, type TerminalLabels } from './labels.js';
import { ctrlSlashByte } from './ctrlSlashByte.js';
import { selectAdjacentId, type TabSwitchDirection } from '../tabSwitching.js';
import type { TerminalAPI, TerminalTab } from './types.js';

declare global {
  interface Window {
    terminalAPI?: TerminalAPI;
  }
}

const injectedApi = window.terminalAPI;
if (!injectedApi) throw new Error('terminalAPI is not injected');
// 提升的函数声明不继承 narrowing：这里收敛成非可选绑定供全部函数使用
const api: TerminalAPI = injectedApi;

/** 关闭按钮图标：主窗口标题栏标签关闭的同款（electron/titlebar/main.ts 的 ICON_TAB_CLOSE） */
const TAB_CLOSE_ICON =
  '<svg width="10" height="10" viewBox="0 0 10 10" aria-hidden="true"><path d="M2 2l6 6M8 2l-6 6" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" /></svg>';

/** loadFile query：locale（文案语言）与 fontSize（终端字号 px，开窗时定值） */
const query = new URLSearchParams(window.location.search);
const labels: TerminalLabels = getTerminalLabels(query.get('locale') ?? 'zh');
const fontSize = Number(query.get('fontSize') ?? '14');

interface PaneView {
  id: number;
  term: Terminal;
  fit: FitAddon;
  host: HTMLElement;
}

const panes = new Map<number, PaneView>();
let tabs: TerminalTab[] = [];
let activeTabId: number | null = null;
let target = '';
/**
 * 「新建标签后切到新页」的意图标记：new-tab 的应答不带 id，渲染端在下一帧
 * 标签表里认出新增项并激活（首标签自动开同样按新页处理）。
 */
let activateNextNewTab = false;
/**
 * 上一帧渲染完成时的活动页：焦点跟随的比较基准（焦点跟随规格见
 * docs/hosts/electron-multi-workspace.md 第 14.4 节）。不用调用方进入 renderTabs 前的值
 * ——activateTab 在进入前已改写 activeTabId，帧内推进（新建自动切页、活动页关闭回退）
 * 也只有这里能统一捕获。
 */
let renderedActiveId: number | null = null;
/** 窗口是否出现过至少一个标签（「最后标签关闭 → 关窗口」的判定前提） */
let hadTabs = false;

const tabsEl = document.getElementById('tabs') as HTMLElement;
const panesEl = document.getElementById('panes') as HTMLElement;

// ---------- 主题 ----------

/** 当前主题的配色；建页时直接取它，避免新建标签先闪一帧深色 */
let currentTheme: TerminalTheme = XTERM_THEMES.dark;

function applyTheme(isDark: boolean): void {
  currentTheme = XTERM_THEMES[isDark ? 'dark' : 'light'];
  document.body.classList.toggle('light', !isDark);
  // 页边露出的底色与 xterm 底色同源（配色表是唯一来源），否则两种底色之间会有一道缝
  document.body.style.setProperty('--term-bg', currentTheme.background);
  for (const pane of panes.values()) {
    pane.term.options.theme = currentTheme;
  }
}

// ---------- xterm 页 ----------

function createPane(tab: TerminalTab): PaneView {
  const host = document.createElement('div');
  host.className = 'pane';
  host.id = `pane-${tab.id}`;
  panesEl.appendChild(host);
  const term = new Terminal({
    fontSize: Number.isFinite(fontSize) && fontSize > 0 ? fontSize : 14,
    fontFamily: 'Consolas, "Cascadia Mono", "Courier New", monospace',
    cursorBlink: true,
    // 回看缓冲下限（docs/hosts/electron-multi-workspace.md 第 14.4 节：不少于 1000 行）
    scrollback: 1000,
    // 彩色前后景组合（`ls` 的 777 目录是蓝字绿底）靠它兜底可读性
    minimumContrastRatio: TERMINAL_MINIMUM_CONTRAST_RATIO,
    theme: currentTheme,
  });
  const fit = new FitAddon();
  term.loadAddon(fit);
  term.open(host);
  term.onData((data) => {
    void api.input({ tabId: tab.id, data });
  });
  attachKeyHandlers(term);
  attachCopyOnSelect(term);
  attachMiddleClickPaste(term, host);
  const view: PaneView = { id: tab.id, term, fit, host };
  panes.set(tab.id, view);
  return view;
}

function disposePane(tabId: number): void {
  const pane = panes.get(tabId);
  if (!pane) return;
  pane.term.dispose();
  pane.host.remove();
  panes.delete(tabId);
}

function fitActivePane(): void {
  if (activeTabId === null) return;
  const pane = panes.get(activeTabId);
  if (!pane) return;
  // display:none 里 fit 出来的是 0：先让布局落定再量（激活 / 尺寸变化都走这里）
  requestAnimationFrame(() => {
    if (activeTabId !== pane.id) return;
    pane.fit.fit();
    void api.resize({ tabId: pane.id, cols: pane.term.cols, rows: pane.term.rows });
  });
}

/**
 * 键盘焦点归活动页 xterm（docs/hosts/electron-multi-workspace.md 第 14.4 节）：
 * 窗口内没有第二可输入面，落不到 xterm 的键入就是丢失。断开 / 连接中的标签不在
 * 可输入态（键入被状态机丢弃），焦点不落到覆盖层底下。
 */
function focusActivePaneTerm(): void {
  if (activeTabId === null) return;
  const pane = panes.get(activeTabId);
  if (!pane || tabs.find((tab) => tab.id === activeTabId)?.status !== 'ready') return;
  pane.term.focus();
}

/**
 * 自定义按键处理（docs/hosts/electron-multi-workspace.md 第 14.4 节）。xterm 的自定义处理器
 * 只有一个槽位，复制与补映射必须装在同一处，后装会覆盖先装。两类各一条：
 *
 * 1. 复制：Windows / Linux `Ctrl+Shift+C`、macOS `Cmd+C`，只在有选区时拦（无选区交给
 *    xterm 默认行为）。粘贴不在这里实现——交给 xterm 自己的 `paste` 监听（`handlePasteEvent`）：
 *    浏览器在 `Ctrl+Shift+V` / `Cmd+V` 上派发原生 `paste`，xterm 读剪贴板、换行归一为 `\r`、
 *    对端开启 bracketed paste 时加括号，再经 `onData` 进 stdin。自实现一份必然与它重复：
 *    自定义处理器的 `return false` 只表示「xterm 别再处理这个键」，**不取消浏览器默认动作**，
 *    原生 `paste` 照样发生（specs/defects/terminal-ctrl-shift-v-pastes-twice.md）。
 *    鼠标中键没有原生 `paste` 事件可搭，另走 `attachMiddleClickPaste`（同一条 `term.paste`）。
 * 2. 补 `Ctrl+/` → `^_`：xterm 的映射表没有斜杠键，键会被静默吞掉、不发任何字节
 *    （specs/defects/terminal-ctrl-slash-dropped.md）。补出来的字节仍经 `term.input` →
 *    本页 `onData` → `api.input` 上行，不新增第二条写 stdin 的通道。
 */
function attachKeyHandlers(term: Terminal): void {
  const isMac = navigator.userAgent.includes('Mac');
  term.attachCustomKeyEventHandler((event: KeyboardEvent): boolean => {
    const slashByte = ctrlSlashByte(event);
    if (slashByte !== null) {
      // 浏览器对 Ctrl+/ 没有默认动作，但补映射是替 xterm 发声：压掉默认行为更稳
      event.preventDefault();
      term.input(slashByte);
      return false;
    }
    if (event.type !== 'keydown' || !(event.ctrlKey || event.metaKey)) return true;
    if (isMac ? !event.metaKey : !(event.ctrlKey && event.shiftKey)) return true;
    if (event.code === 'KeyC' && term.hasSelection()) {
      api.copyText(term.getSelection());
      return false;
    }
    return true;
  });
}

/**
 * 选中即复制（docs/hosts/electron-multi-workspace.md 第 14.4 节）：拖选 / 双击选词
 * 产生的非空选区即时写入剪贴板（PuTTY 惯例，终端用户的复制动作就是选区本身）。
 * 拖选中该事件逐帧触发、取消选中（清空选区）也触发——空选区不写，剪贴板保留
 * 最近一次选区内容；写入选径与快捷键复制同一条 `terminal:copy`。
 */
function attachCopyOnSelect(term: Terminal): void {
  term.onSelectionChange(() => {
    const selection = term.getSelection();
    if (selection.length > 0) api.copyText(selection);
  });
}

/**
 * 鼠标中键粘贴（docs/hosts/electron-multi-workspace.md 第 14.4 节）：中键在终端里的
 * 惯例动作是粘贴。剪贴板文本经主进程 `clipboard` 读回（与复制同一条路径；渲染端的
 * `navigator.clipboard.readText` 受权限策略约束），再交 xterm 自己的 `paste`——换行
 * 归一为 `\r`、对端开启 bracketed paste 时加括号，与快捷键粘贴同一套变换，不另写
 * 一条 stdin 上行路径。
 *
 * 拦默认动作的那两句：`mousedown` 的 `preventDefault` 挡掉 Chromium 的自动滚动
 * （Windows / Linux 中键按下的默认行为）；`mouseup` / `auxclick` 挡掉浏览器在抬起时
 * 把主选区贴进 helper textarea（Linux 中键粘贴的默认行为）——不挡就会与这里的
 * `term.paste` 各写一次 stdin。默认动作被拦掉后浏览器不再替我们做 mousedown 的聚焦，
 * 焦点显式交回 xterm。
 */
function attachMiddleClickPaste(term: Terminal, host: HTMLElement): void {
  host.addEventListener('mousedown', (event: MouseEvent) => {
    if (event.button !== 1) return;
    event.preventDefault();
    term.focus();
    void api.readClipboard().then((text) => {
      if (text.length > 0) term.paste(text);
    });
  });
  const swallowMiddle = (event: MouseEvent): void => {
    if (event.button === 1) event.preventDefault();
  };
  host.addEventListener('mouseup', swallowMiddle);
  host.addEventListener('auxclick', swallowMiddle);
}

// ---------- 标签条渲染 ----------

function renderTabs(next: readonly TerminalTab[]): void {
  tabs = [...next];

  // 「+」/ 首开的新页要在建面板前认出来：先记旧集合再对齐
  const previousIds = new Set(panes.keys());
  // 面板与标签表对齐：新增建、消失卸
  for (const tab of tabs) {
    if (!panes.has(tab.id)) createPane(tab);
  }
  for (const id of [...panes.keys()]) {
    if (!tabs.some((tab) => tab.id === id)) disposePane(id);
  }

  // 活动标签被关掉时落到最后一个标签；新页自动成为活动页
  if (activateNextNewTab) {
    const created = tabs.find((tab) => !previousIds.has(tab.id));
    if (created) {
      activeTabId = created.id;
      activateNextNewTab = false;
    }
  }
  if (activeTabId === null || !tabs.some((tab) => tab.id === activeTabId)) {
    activeTabId = tabs.length > 0 ? tabs[tabs.length - 1].id : null;
  }

  tabsEl.textContent = '';
  for (const tab of tabs) {
    const el = document.createElement('div');
    el.className = 'tab'
      + (tab.id === activeTabId ? ' active' : '')
      + (tab.status === 'disconnected' ? ' dead' : '');
    el.title = tab.status === 'disconnected' ? labels.statusDisconnected : labels.statusRunning;

    const dot = document.createElement('span');
    dot.className = 'dot';
    const label = document.createElement('span');
    label.className = 'label';
    label.textContent = tab.label;
    const close = document.createElement('span');
    close.className = 'x';
    close.innerHTML = TAB_CLOSE_ICON;
    close.title = labels.closeTab;
    close.addEventListener('click', (event) => {
      event.stopPropagation();
      void api.closeTab(tab.id);
    });

    el.append(dot, label, close);
    el.addEventListener('click', () => activateTab(tab.id));
    tabsEl.appendChild(el);
  }

  // 面板可见性与覆盖层
  for (const tab of tabs) {
    const pane = panes.get(tab.id);
    if (!pane) continue;
    const visible = tab.id === activeTabId;
    pane.host.classList.toggle('visible', visible);
    if (visible) fitActivePane();
    // 上一帧还在覆盖层、这一帧 ready = 刚建链成功（首连或重连完成）
    const hadOverlay = pane.host.querySelector('.overlay') !== null;
    renderOverlay(tab, pane);
    if (visible && hadOverlay && tab.status === 'ready') focusActivePaneTerm();
  }

  // 活动页变化（开窗自动建首标签 /「+」新建自动切页 / 点击与快捷键切换 / 活动页关闭
  // 回退）→ 焦点跟随（docs/hosts/electron-multi-workspace.md 第 14.4 节）；后台标签的
  // 状态变化不改变活动页、不动焦点，键入中的焦点不被标签表推送抢走
  if (activeTabId !== renderedActiveId) focusActivePaneTerm();
  renderedActiveId = activeTabId;

  // 最后一个标签关闭 → 关窗口（specs/022 FR-003）：曾经出现过标签才算——
  // 开窗瞬间首标签还没建好的空表不是「用户关完了」
  if (hadTabs && tabs.length === 0) {
    api.closeWindow();
  }
  hadTabs = hadTabs || tabs.length > 0;
}

function activateTab(tabId: number): void {
  if (activeTabId === tabId) {
    // 同页点击仍是「我要输入」的意图：活动页变化检测覆盖不到（id 没变），这里直接回焦
    focusActivePaneTerm();
    return;
  }
  activeTabId = tabId;
  // 焦点由 renderTabs 的活动页变化检测统一交给新活动页
  renderTabs(tabs);
}

/**
 * 快捷键切相邻终端标签（docs/hosts/electron-multi-workspace.md 第 14.4 节）：与工作区
 * 标签页同一组合、同一环绕语义（`selectAdjacentId` 单一实现）；不足 2 个标签 / 活动
 * 标签不在表里时无相邻项可去，静默不动。方向由主进程 before-input-event 拦截转发，
 * 页面只算目标并复用点击激活的同一管线（焦点随激活交给该页 xterm）。
 */
function switchTabByShortcut(direction: TabSwitchDirection): void {
  const target = selectAdjacentId(
    tabs.map((tab) => tab.id),
    activeTabId,
    direction,
  );
  if (target !== null) activateTab(target);
}

// ---------- 覆盖层（连接中 / 断开态，docs/hosts/electron-multi-workspace.md 第 14.6 节） ----------

function renderOverlay(tab: TerminalTab, pane: PaneView): void {
  const host = pane.host;
  let overlay = host.querySelector<HTMLElement>('.overlay');
  if (tab.status === 'ready') {
    overlay?.remove();
    return;
  }
  if (!overlay) {
    overlay = buildOverlay(pane);
    host.appendChild(overlay);
  }
  // 连接中不是错误：红色警示只给断开态，连接中换成对话加载同款的 logo 动画
  overlay.classList.toggle('connecting', tab.status === 'connecting');
  const title = overlay.querySelector<HTMLElement>('.title');
  const reason = overlay.querySelector<HTMLElement>('.reason');
  const button = overlay.querySelector<HTMLButtonElement>('button');
  if (title) title.textContent = tab.status === 'connecting'
    ? labels.connectingHint(target)
    : labels.disconnectedTitle(target);
  if (reason) reason.textContent = tab.failure ?? '';
  if (button) {
    // connecting 态没有可点的动作：按钮整个收起
    button.style.display = tab.status === 'connecting' ? 'none' : '';
    button.textContent = labels.reconnect;
  }
}

function buildOverlay(pane: PaneView): HTMLElement {
  const overlay = document.createElement('div');
  overlay.className = 'overlay';
  const warn = document.createElement('div');
  warn.className = 'warn';
  warn.textContent = '⚠';
  // 连接中的加载动画：对话加载同款（logo + 扩散波纹 + 弹跳圆点，形态对齐
  // src/webview 的 ConversationLoading；logo 走 publicDir 拷进产物根目录）
  const loading = document.createElement('div');
  loading.className = 'loading';
  const ripple = document.createElement('div');
  ripple.className = 'loading-ripple';
  const ring1 = document.createElement('span');
  ring1.className = 'loading-ring';
  const ring2 = document.createElement('span');
  ring2.className = 'loading-ring';
  const logo = document.createElement('img');
  logo.className = 'loading-logo';
  logo.src = './logo.png';
  logo.alt = '';
  logo.draggable = false;
  ripple.append(ring1, ring2, logo);
  const dots = document.createElement('div');
  dots.className = 'loading-dots';
  for (let i = 0; i < 3; i += 1) {
    const dot = document.createElement('span');
    dots.appendChild(dot);
  }
  loading.append(ripple, dots);
  const title = document.createElement('div');
  title.className = 'title';
  const reason = document.createElement('div');
  reason.className = 'reason';
  const button = document.createElement('button');
  button.type = 'button';
  button.addEventListener('click', () => {
    // 以当下窗口尺寸重建 shell（docs/hosts/electron-multi-workspace.md 第 14.6 节）
    void api.reconnect({ tabId: pane.id, cols: pane.term.cols, rows: pane.term.rows });
  });
  overlay.append(warn, loading, title, reason, button);
  return overlay;
}

// ---------- 启动 ----------

void api.init().then((info) => {
  target = info.target;
  document.title = target;
  applyTheme(info.isDark);
  api.onTheme(applyTheme);
  api.onTabs(renderTabs);
  api.onOutput((tabId, data) => {
    panes.get(tabId)?.term.write(data);
  });
  api.onSwitchTab(switchTabByShortcut);
  // 窗口获得焦点（首次显示、terminalWindow.ts 重复触发入口聚焦既有窗口、切回应用）
  // → 回焦活动页：终端窗口的键盘中心是 xterm
  window.addEventListener('focus', focusActivePaneTerm);
  renderTabs(info.tabs);

  // 首个标签随窗口自动开（docs/hosts/electron-multi-workspace.md 第 14.2 节）：PTY 初值先给缺省，页面装好后
  // fitActivePane 会按实际窗口尺寸发 resize（状态机在就绪前记账、就绪后补齐）
  if (tabs.length === 0) {
    activateNextNewTab = true;
    void api.newTab({ cols: 80, rows: 24 });
  }

  const newTabBtn = document.getElementById('newtab');
  if (newTabBtn) {
    // 加号的悬浮提示 / 无障碍名与主窗口加号同一套（labels.newTab）
    newTabBtn.title = labels.newTab;
    newTabBtn.setAttribute('aria-label', labels.newTab);
    newTabBtn.addEventListener('click', () => {
      const pane = activeTabId !== null ? panes.get(activeTabId) : undefined;
      // 新标签以当前活动页的窗口尺寸发起（PTY 初值，docs/hosts/electron-multi-workspace.md 第 14.4 节），并切到新页
      activateNextNewTab = true;
      void api.newTab({ cols: pane?.term.cols ?? 80, rows: pane?.term.rows ?? 24 });
    });
  }

  // 窗口尺寸变化 → fit → 同步远端 PTY（docs/hosts/electron-multi-workspace.md 第 14.4 节）
  new ResizeObserver(() => fitActivePane()).observe(panesEl);
});
