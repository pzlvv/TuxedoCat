/**
 * 自绘标题栏（Electron 原生 UI，独立于 webview）
 *
 * 代替系统默认标题栏 + 菜单栏：
 *   - 最左侧：完整模式 ↔ 悬浮窗模式切换按钮（未打开工作区时禁用）
 *   - 品牌区（logo + 文案）：完整模式显示产品名，浮窗模式显示当前工作目录
 *   - 菜单按钮（File / View / Help），点击后由主进程在同窗口内展示自绘下拉菜单
 *   - 悬浮窗模式专属：总在最前（钉住）按钮
 *   - 右侧窗口控制按钮（最小化 / 最大化-还原 / 关闭），macOS 交给系统红绿灯
 *
 * 与主进程通过 preload 暴露的 titlebarAPI 通信：
 *   getState()          取平台 / 产品名 / 菜单分区 / 窗口状态 / 模式（初始化）
 *   minimize/close      窗口控制
 *   toggleMaximize()    最大化与还原切换
 *   openMenu/closeMenu  打开/关闭某个分区的下拉菜单
 *   toggleMode()        完整模式 ↔ 悬浮窗模式
 *   togglePin()         悬浮窗总在最前开关
 *   onWindowState()     订阅最大化状态变化（切换按钮图标）
 *   onMenuState()       订阅下拉菜单开关（按钮高亮）
 *   onModelChanged()    订阅菜单分区变化（最近工作区列表刷新）
 *   onModeState()       订阅窗口模式 / 置顶状态变化
 */

interface TitlebarSection {
  id: string;
  label: string;
}

type WindowMode = 'normal' | 'floating';

interface TitlebarModeState {
  mode: WindowMode;
  pinned: boolean;
  canToggleMode: boolean;
  /** 当前工作目录名（basename）：浮窗模式品牌位显示它（浮窗没有侧栏，这是唯一的上下文） */
  workspaceName: string | null;
}

/**
 * 按钮文案由主进程按当前 UI 语言下发（标题栏是独立页面，拿不到 core 的 i18n 上下文）。
 * 见 electron/main.ts 的 titlebar:get-state。
 */
interface TitlebarLabels {
  minimize: string;
  maximize: string;
  restore: string;
  close: string;
  alwaysOnTop: string;
  unpin: string;
  toggleToFloating: string;
  toggleToFull: string;
  modeDisabled: string;
  addWorkspace: string;
  closeWorkspace: string;
  /** 不可用标签页（红点）的悬停说明：本地目录不存在 / 远程连不上 */
  unavailableLocal: string;
  unavailableRemote: string;
  /** 建链中标签页（loading）的悬停说明 */
  connecting: string;
}

interface TitlebarState extends TitlebarModeState {
  platform: string;
  productName: string;
  maximized: boolean;
  sections: TitlebarSection[];
  labels: TitlebarLabels;
  workspaces?: TitlebarWorkspace[];
  activeWorkspace?: string | null;
  /** 标签页流水灯状态（初始渲染用；后续变化走 titlebar:workspace-activity） */
  activity?: WorkspaceActivity;
  /** 未读完成的标签页集合（初始补拉用；后续变化走 titlebar:workspace-completion） */
  completion?: string[];
  /** 快照版本号（与 TitlebarWorkspacesState 的 version 同源，见 applyWorkspacesSnapshot） */
  version?: number;
}

interface TitlebarMenuAnchor {
  id: string;
  /** 菜单按钮左边缘（相对窗口内容区，标题栏视图位于 (0,0)，与视口坐标一致） */
  anchorX: number;
}

/** 标签页连接状态：available 可用 / unavailable 不可用（红点）/ connecting 建链中（黄色呼吸点） */
type WorkspaceAvailability = 'available' | 'unavailable' | 'connecting';

/**
 * 工作区标签页：`id` 是稳定身份（主进程的 workspaceRefKey），
 * `path` 是展示路径（远程带 `tcp://host` 前缀），`name` 是标签文案
 * （本地为目录名，远程为 `目录名@主机名`）。
 */
interface TitlebarWorkspace {
  id: string;
  path: string;
  name: string;
  /** 是否远程工作区（标签页上加标记） */
  remote: boolean;
  /** 连接状态（启动期判定 + 点击重连） */
  availability: WorkspaceAvailability;
}

/** 标签页流水灯的聚合状态：waiting（黄，优先）> running（蓝） */
type WorkspaceActivityLevel = 'waiting' | 'running';

/** 工作目录路径 -> 聚合运行时状态（主进程按 core 的会话工作目录表汇总后下发） */
type WorkspaceActivity = Record<string, WorkspaceActivityLevel>;

/** 打开集合 + 活动项（标题栏标签页区渲染）；字段名与 get-state 一致（activeWorkspace） */
interface TitlebarWorkspacesState {
  workspaces: TitlebarWorkspace[];
  activeWorkspace: string | null;
  /** 标签页流水灯状态（可缺省：老版本主进程 / 尚无运行时状态） */
  activity?: WorkspaceActivity;
  /**
   * 快照版本号（主进程单调递增）：get-state 回包只反映主进程处理 invoke 时刻的状态，
   * 回包在途期间状态可能已变化并经推送先一步到达。渲染层据此丢弃陈旧快照（见
   * `applyWorkspacesSnapshot`）；老版本主进程不下发该字段，视为总是最新。
   */
  version?: number;
}

interface TitlebarAPI {
  getState: () => Promise<TitlebarState>;
  minimize: () => void;
  toggleMaximize: () => void;
  close: () => void;
  openMenu: (anchor: TitlebarMenuAnchor) => void;
  closeMenu: () => void;
  toggleMode: () => void;
  togglePin: () => void;
  activateWorkspace: (id: string) => void;
  closeWorkspace: (id: string) => void;
  /** 打开「添加工作区」菜单（打开本地目录 / 打开远程目录） */
  showWorkspaceMenu: () => void;
  /** 拖拽排序：提交完整的打开集合顺序（主进程按 id 校验） */
  reorderWorkspaces: (ids: string[]) => void;
  /** 标签页右键：请求主进程弹出该工作区的上下文菜单（关闭 / 批量关闭 / 打开命令行） */
  showTabContextMenu: (id: string) => void;
  onWindowState: (callback: (state: { maximized: boolean }) => void) => void;
  onMenuState: (callback: (state: { openId: string | null }) => void) => void;
  onModelChanged: (callback: (state: { sections: TitlebarSection[] }) => void) => void;
  onModeState: (callback: (state: TitlebarModeState) => void) => void;
  onWorkspacesChanged: (callback: (state: TitlebarWorkspacesState) => void) => void;
  /** 标签页流水灯状态变化（就地更新，不重建标签页） */
  onWorkspaceActivity: (callback: (activity: WorkspaceActivity) => void) => void;
  /** 未读完成的标签页集合（「任务完成」绿色呼吸；激活标签页后主进程清除并重推） */
  onWorkspaceCompletion: (callback: (workspaceIds: string[]) => void) => void;
}

declare global {
  interface Window {
    titlebarAPI?: TitlebarAPI;
  }
}

const api = window.titlebarAPI;

const titlebarEl = document.getElementById('titlebar')!;
const menubarEl = document.getElementById('menubar')!;
const tabsEl = document.getElementById('workspaceTabs')!;
const brandNameEl = document.getElementById('brandName')!;
const brandLogoEl = document.getElementById('brandLogo') as HTMLImageElement;
const btnMode = document.getElementById('btnMode') as HTMLButtonElement;
const btnPin = document.getElementById('btnPin') as HTMLButtonElement;
const btnMinimize = document.getElementById('btnMinimize') as HTMLButtonElement;
const btnMaximize = document.getElementById('btnMaximize') as HTMLButtonElement;
const btnClose = document.getElementById('btnClose') as HTMLButtonElement;

/** 当前打开的分区 id（由主进程回推，用于按钮高亮） */
let openMenuId: string | null = null;
/** 产品名：完整模式下品牌位显示它，浮窗模式改显示工作目录 */
let productName = '';
/** 是否 macOS（macOS 保留系统红绿灯与系统菜单栏，不渲染自绘菜单） */
let isMac = false;
/**
 * 按钮文案。先给英文默认值，getState 成功后替换为主进程按 UI 语言下发的版本 ——
 * getState 失败时按钮仍要有可读的 title / aria-label。
 */
let labels: TitlebarLabels = {
  minimize: 'Minimize',
  maximize: 'Maximize',
  restore: 'Restore',
  close: 'Close',
  alwaysOnTop: 'Always on top',
  unpin: 'Stop always on top',
  toggleToFloating: 'Switch to floating window',
  toggleToFull: 'Switch to full mode',
  modeDisabled: 'Open a workspace first to switch mode',
  addWorkspace: 'Add workspace folder',
  closeWorkspace: 'Close workspace folder',
  unavailableLocal: 'Local folder not found',
  unavailableRemote: 'Cannot reach remote host',
  connecting: 'Connecting',
};

/** 三点图标（单一顶层菜单入口） */
const ICON_MENU = `<svg width="16" height="16" viewBox="0 0 16 16" aria-hidden="true"><circle cx="3.6" cy="8" r="1.35" fill="currentColor" /><circle cx="8" cy="8" r="1.35" fill="currentColor" /><circle cx="12.4" cy="8" r="1.35" fill="currentColor" /></svg>`;
/** 标签页关闭图标 */
const ICON_TAB_CLOSE = `<svg width="10" height="10" viewBox="0 0 10 10" aria-hidden="true"><path d="M2 2l6 6M8 2l-6 6" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" /></svg>`;
/** 添加工作目录图标 */
const ICON_TAB_ADD = `<svg width="12" height="12" viewBox="0 0 12 12" aria-hidden="true"><path d="M6 1.5v9M1.5 6h9" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" /></svg>`;

/** 渲染菜单栏按钮（分区变化时重建）。
 *  单一分区时渲染成图标按钮（顶层菜单收编为一个图标），多分区时保持文字按钮（macOS 不渲染）。 */
function renderMenubar(sections: TitlebarSection[]): void {
  menubarEl.textContent = '';
  if (isMac) return; // macOS 走系统菜单栏
  const single = sections.length === 1;
  for (const section of sections) {
    const btn = document.createElement('button');
    btn.type = 'button';
    btn.className = single ? 'menu-btn menu-btn-icon' : 'menu-btn';
    if (single) {
      btn.innerHTML = ICON_MENU;
      btn.title = section.label;
      btn.setAttribute('aria-label', section.label);
    } else {
      btn.textContent = section.label;
    }
    btn.dataset.menuId = section.id;
    btn.setAttribute('role', 'menuitem');
    if (section.id === openMenuId) btn.classList.add('open');
    // mousedown 只阻断冒泡：避免落到标题栏空白处的「点一下关菜单」处理上，
    // 同时保留浏览器默认的聚焦行为（否则焦点会留在已隐藏的菜单视图里）
    btn.addEventListener('mousedown', (event) => event.stopPropagation());
    // click（而非 mousedown）以便键盘 Enter/Space 也能打开菜单
    btn.addEventListener('click', (event) => {
      event.stopPropagation();
      if (!api) return;
      // 点同一个按钮＝关闭；点另一个＝直接切到那个菜单
      if (openMenuId === section.id) {
        api.closeMenu();
        return;
      }
      const rect = btn.getBoundingClientRect();
      api.openMenu({
        id: section.id,
        anchorX: Math.round(rect.left),
      });
    });
    menubarEl.appendChild(btn);
  }
}

/** 拖拽刚结束的一小段时间内抑制 click，避免「拖完误触发切换标签页」 */
let suppressTabClickUntil = 0;
/** 标签页拖拽阈值（px）：水平位移小于它视为点击，不进入拖拽态 */
const TAB_DRAG_THRESHOLD = 4;

/**
 * 标签页拖拽排序状态（null = 没有按下中的拖拽）。
 *
 * 不用 HTML5 drag：原生拖拽会带着半透明镜像随指针任意悬浮，与「只能左右拖动」不符。
 * 这里改用指针事件，只按指针 X 位移标签页（垂直位置恒定、夹在标签条可视范围内），
 * 落点按指针越过其它标签页中线判定并实时重排 DOM。
 */
interface TabDragState {
  tab: HTMLElement;
  pointerId: number;
  /** 按下时的指针 X，以及指针抓住标签页时的水平偏移（clientX - 标签左缘） */
  startX: number;
  grabOffsetX: number;
  /** 按下时的打开集合顺序（松手时据此判断是否需要上报） */
  initialOrder: string[];
  /** 当前已施加的水平位移（px）；读回布局位置时要先减掉它 */
  translateX: number;
  /** 越过阈值后为 true：此前只是普通点击 */
  started: boolean;
}
let tabDrag: TabDragState | null = null;
/** 当前标签页流水灯状态（工作目录路径 -> waiting / running） */
let workspaceActivity: WorkspaceActivity = {};

/** 归一化主进程下发的流水灯状态（跨进程边界，做一次防御性校验） */
function normalizeWorkspaceActivity(activity: unknown): WorkspaceActivity {
  const result: WorkspaceActivity = {};
  if (!activity || typeof activity !== 'object') return result;
  for (const [path, level] of Object.entries(activity as Record<string, unknown>)) {
    if (typeof path === 'string' && (level === 'waiting' || level === 'running')) {
      result[path] = level;
    }
  }
  return result;
}

/**
 * 未读完成的标签页集合（「任务完成」绿色呼吸）。
 *
 * 主进程推的是**全量集合快照**（幂等）：会话在用户看不到时完成（窗口失焦 /
 * 标签页未激活 / 非当前对话）就记为未读，武装即推——可见但未聚焦的窗口当场
 * 挂灯，不回窗不补亮——呼吸一次后保持常亮，直到激活该标签页（主进程清除并重推，
 * class 随之摘掉）。集合要在本地持有：标签页区重建（renderWorkspaces）时按它
 * 恢复 class，不依赖推送时序。**武装规则归主进程**：在线完成不武装激活中的
 * 标签页，离场完成（specs/defects/restart-tab-lights-incomplete）激活中的也算
 * 未读——渲染层照集合显示，不再自判「活动项不亮」（那是规则的第二份拷贝，
 * 会把主进程有意武装的激活标签页吞掉）。
 */
const completionAttention = new Set<string>();

/** 把未读完成状态写进标签页 class（照主进程下发的集合显示，不本地再判） */
function applyTabCompletion(tab: HTMLElement, id: string | undefined): void {
  tab.classList.toggle('activity-completed', !!id && completionAttention.has(id));
}

/** 应用一份未读完成集合快照：整体替换并就地刷新已渲染标签页（不重建 DOM） */
function applyWorkspaceCompletion(ids: unknown): void {
  if (!Array.isArray(ids)) return;
  completionAttention.clear();
  for (const id of ids) {
    if (typeof id === 'string' && id) completionAttention.add(id);
  }
  tabsEl.querySelectorAll<HTMLElement>('.ws-tab').forEach((tab) => {
    applyTabCompletion(tab, tab.dataset.id);
  });
}

/** 把流水灯状态写进标签页 class（waiting 优先于 running；无状态 = 不点亮） */
function applyTabActivity(tab: HTMLElement, level: WorkspaceActivityLevel | undefined): void {
  tab.classList.toggle('activity-running', level === 'running');
  tab.classList.toggle('activity-waiting', level === 'waiting');
}

/**
 * 应用新的流水灯状态：更新缓存，并就地刷新已渲染标签页的 class
 * （不重建 DOM——重建会打断流水动画，也会丢 hover / 焦点 / 拖拽状态）。
 */
function applyWorkspaceActivity(activity: unknown): void {
  workspaceActivity = normalizeWorkspaceActivity(activity);
  tabsEl.querySelectorAll<HTMLElement>('.ws-tab').forEach((tab) => {
    const id = tab.dataset.id;
    applyTabActivity(tab, id ? workspaceActivity[id] : undefined);
  });
}

/** 按 DOM 顺序取标签页元素（不含「添加」按钮） */
function tabElements(): HTMLElement[] {
  return Array.from(tabsEl.querySelectorAll<HTMLElement>('.ws-tab'));
}

/** 当前 DOM 顺序对应的标签页 id 列表 */
function currentTabOrder(): string[] {
  return tabElements().map((el) => el.dataset.id ?? '');
}

/** 按 id 列表重排现有标签页 DOM（「添加」按钮保持在末尾；找不到的 id 忽略） */
function applyTabOrder(order: readonly string[]): void {
  const byId = new Map<string, HTMLElement>();
  for (const el of tabElements()) {
    const id = el.dataset.id;
    if (id) byId.set(id, el);
  }
  const addBtn = tabsEl.querySelector('.ws-add');
  for (const id of order) {
    const el = byId.get(id);
    if (el) tabsEl.insertBefore(el, addBtn);
  }
}

/** 结束拖拽并清掉拖拽态（revert = true 时把 DOM 顺序还原成按下时的顺序） */
function endTabDrag(revert: boolean): void {
  const drag = tabDrag;
  if (!drag) return;
  tabDrag = null;
  if (revert && drag.started) applyTabOrder(drag.initialOrder);
  drag.tab.classList.remove('dragging');
  drag.tab.style.transform = '';
  document.body.classList.remove('ws-tab-dragging');
  try {
    drag.tab.releasePointerCapture(drag.pointerId);
  } catch {
    /* 合成事件没有活动 pointer，或 capture 已随 DOM 重排失效 */
  }
}

/** 标签页上按下左键：记录候选拖拽（越过阈值前不改变视觉） */
function onTabsPointerDown(event: PointerEvent): void {
  if (event.button !== 0) return;
  // 关闭按钮上的按下走关闭，不参与排序
  const target = event.target as HTMLElement | null;
  if (!target || target.closest('.ws-tab-close')) return;
  const tab = target.closest<HTMLElement>('.ws-tab');
  const id = tab?.dataset.id;
  if (!tab || !id) return;
  // 上一次拖拽若未正常收尾（例如窗口失焦）先清干净
  endTabDrag(true);
  tabDrag = {
    tab,
    pointerId: event.pointerId,
    startX: event.clientX,
    grabOffsetX: event.clientX - tab.getBoundingClientRect().left,
    initialOrder: currentTabOrder(),
    translateX: 0,
    started: false,
  };
}

/**
 * 拖拽移动：只沿水平方向位移标签页（垂直位置恒定），并实时重排落点。
 * 落点判据与既有交互一致——指针越过其它标签页的中线即排到它之后。
 */
function onDragPointerMove(event: PointerEvent): void {
  const drag = tabDrag;
  if (!drag || event.pointerId !== drag.pointerId) return;
  const dx = event.clientX - drag.startX;
  if (!drag.started) {
    // 垂直位移不触发起拖：只允许左右拖动
    if (Math.abs(dx) < TAB_DRAG_THRESHOLD) return;
    drag.started = true;
    drag.tab.classList.add('dragging');
    document.body.classList.add('ws-tab-dragging');
    try {
      drag.tab.setPointerCapture(drag.pointerId);
    } catch {
      /* 合成事件没有活动 pointer，靠 window 级监听照常工作 */
    }
  }

  let anchor: HTMLElement | null = null;
  for (const el of tabElements()) {
    if (el === drag.tab) continue;
    const rect = el.getBoundingClientRect();
    if (event.clientX <= rect.left + rect.width / 2) {
      anchor = el;
      break;
    }
  }
  if (!anchor) anchor = tabsEl.querySelector<HTMLElement>('.ws-add');
  if (drag.tab.nextElementSibling !== anchor) tabsEl.insertBefore(drag.tab, anchor);

  // 只写 X 位移：夹在标签条可视范围内，垂直方向一律不动
  const strip = tabsEl.getBoundingClientRect();
  const width = drag.tab.getBoundingClientRect().width;
  const maxLeft = Math.max(strip.left, strip.right - width);
  const desiredLeft = Math.min(Math.max(event.clientX - drag.grabOffsetX, strip.left), maxLeft);
  const layoutLeft = drag.tab.getBoundingClientRect().left - drag.translateX;
  drag.translateX = desiredLeft - layoutLeft;
  drag.tab.style.transform = `translateX(${drag.translateX}px)`;
}

/** 松手 / 取消：按当前 DOM 顺序提交排列（顺序未变不提交）；拖过就抑制随后的 click */
function onDragPointerUp(event: PointerEvent): void {
  const drag = tabDrag;
  if (!drag || event.pointerId !== drag.pointerId) return;
  const wasDragging = drag.started;
  const nextOrder = currentTabOrder();
  const changed = wasDragging
    && nextOrder.length === drag.initialOrder.length
    && nextOrder.some((id, index) => id !== drag.initialOrder[index]);
  endTabDrag(false);
  if (!wasDragging) return;
  suppressTabClickUntil = Date.now() + 250;
  if (changed) api?.reorderWorkspaces(nextOrder);
}

/**
 * 已渲染的打开集合快照版本（主进程单调递增；null = 尚未渲染过）。
 * get-state 回包只反映主进程处理 invoke 时刻的状态，回包在途期间状态可能已变化并经
 * 推送先一步到达——按陈旧回包渲染会把新状态覆盖回旧值（实测竞态：探测失败标红的
 * 推送被随后到达的 get-state 回包覆盖回黄点，黄点一直挂到用户下次点击标签页）。
 */
let renderedWorkspacesVersion: number | null = null;

/** 应用一份打开集合快照：version 更小的陈旧快照直接丢弃（老版本主进程无 version，总是渲染） */
function applyWorkspacesSnapshot(state: TitlebarWorkspacesState): void {
  const version = typeof state.version === 'number' ? state.version : null;
  if (version !== null && renderedWorkspacesVersion !== null && version < renderedWorkspacesVersion) return;
  if (version !== null) renderedWorkspacesVersion = version;
  renderWorkspaces(state.workspaces ?? [], state.activeWorkspace ?? null, state.activity);
}

/**
 * 渲染工作目录标签页（打开集合变化时重建）。
 * 标签页占用原菜单栏区域；活动项高亮；每张标签页带关闭按钮（鼠标中键同样关闭）、
 * 可拖拽排序；末尾是「添加」按钮。
 * `activity` 缺省时沿用已缓存的流水灯状态（状态变化走 applyWorkspaceActivity 就地更新）。
 */
function renderWorkspaces(
  workspaces: TitlebarWorkspace[],
  active: string | null,
  activity?: WorkspaceActivity,
): void {
  // 重建前先收掉可能进行中的拖拽（DOM 马上整套换掉，拖拽态不能残留）
  endTabDrag(false);
  if (activity !== undefined) workspaceActivity = normalizeWorkspaceActivity(activity);
  tabsEl.textContent = '';
  // 打开集合为空时不渲染标签页区域（规格 §5）：添加目录入口在侧栏空态与菜单里
  if (workspaces.length === 0) return;

  for (const ws of workspaces) {
    const isActive = ws.id === active;
    // 跨进程边界做一次防御性归一：老版本主进程不下发该字段，按可用处理
    const availability: WorkspaceAvailability = ws.availability ?? 'available';
    const unavailable = availability === 'unavailable';
    const connecting = availability === 'connecting';
    // 键盘可达：tab 可聚焦，Enter / Space 切换；关闭按钮是真实 button，
    // 通过 :focus-within 在聚焦时显现（否则 visibility: hidden 不可聚焦）
    const tab = document.createElement('div');
    tab.className = 'ws-tab'
      + (isActive ? ' active' : '')
      + (ws.remote ? ' remote' : '')
      + (unavailable ? ' unavailable' : '')
      + (connecting ? ' connecting' : '');
    // 流水灯：非 idle 点亮（黄 waiting 优先，蓝 running 次之）
    applyTabActivity(tab, workspaceActivity[ws.id]);
    // 未读完成呼吸：集合在本地持有，重建标签页时恢复 class（不依赖推送时序）
    applyTabCompletion(tab, ws.id);
    tab.dataset.id = ws.id;
    // 不可用 / 建链中的标签页在悬停说明里给出状态（本地看目录，远程看连接）；
    // 点击它们同样切换活动项，聊天区会显示对应的占位页
    tab.title = unavailable
      ? `${ws.remote ? labels.unavailableRemote : labels.unavailableLocal}：${ws.path}`
      : connecting
        ? `${labels.connecting}：${ws.path}`
        : ws.path;
    tab.setAttribute('role', 'tab');
    tab.setAttribute('aria-selected', isActive ? 'true' : 'false');
    if (connecting) tab.setAttribute('aria-busy', 'true');
    tab.tabIndex = 0;

    // 流水灯条（绝对定位在标签页左侧；按状态显示蓝 / 黄）。
    // 外面套一层裁切层：灯条贴住标签页左边缘，必须按标签页的上方圆角裁切，
    // 否则选中标签的实色底会在灯条外露出一条缝；.ws-tab 自身不能加 overflow:
    // hidden（拖拽放置指示线与未选中标签分隔线都画在标签页外侧，会被一起裁掉）。
    const activityClip = document.createElement('span');
    activityClip.className = 'ws-tab-activity-clip';
    activityClip.setAttribute('aria-hidden', 'true');
    const activityBar = document.createElement('span');
    activityBar.className = 'ws-tab-activity';
    activityClip.appendChild(activityBar);
    tab.appendChild(activityClip);

    // 状态标记（文字前）：不可用 = 红点（目录不存在 / 远程连不上），建链中 = 黄色呼吸点
    if (unavailable || connecting) {
      const marker = document.createElement('span');
      marker.className = connecting ? 'ws-tab-loading' : 'ws-tab-dot';
      marker.setAttribute('aria-hidden', 'true');
      tab.appendChild(marker);
    }

    const label = document.createElement('span');
    label.className = 'ws-tab-label';
    label.textContent = ws.name || ws.path;
    tab.appendChild(label);

    const closeBtn = document.createElement('button');
    closeBtn.type = 'button';
    closeBtn.className = 'ws-tab-close';
    closeBtn.title = labels.closeWorkspace;
    closeBtn.setAttribute('aria-label', `${labels.closeWorkspace}: ${ws.name || ws.path}`);
    closeBtn.innerHTML = ICON_TAB_CLOSE;
    closeBtn.addEventListener('mousedown', (event) => {
      event.stopPropagation();
      // 标签页上的任何按下都要收起已打开的下拉菜单（stopPropagation 挡了标题栏
      // 空白处的兜底关闭，这里自己补）
      if (openMenuId) api?.closeMenu();
    });
    closeBtn.addEventListener('click', (event) => {
      event.stopPropagation();
      api?.closeWorkspace(ws.id);
    });
    tab.appendChild(closeBtn);

    tab.addEventListener('mousedown', (event) => {
      event.stopPropagation();
      // 中键关标签页：抑制 Chromium 的「中键自动滚动」（否则页面会进入滚动模式）
      if (event.button === 1) event.preventDefault();
      // stopPropagation 挡了标题栏空白处的兜底关闭：点标签页也要收起下拉菜单
      if (openMenuId) api?.closeMenu();
    });
    // 鼠标中键：关闭这张标签页（与关闭按钮同一入口；是否二次确认由主进程决定）
    tab.addEventListener('auxclick', (event) => {
      if (event.button !== 1) return;
      event.preventDefault();
      event.stopPropagation();
      api?.closeWorkspace(ws.id);
    });
    // 点击 / 键盘切换活动项（建链中 / 不可用的标签页同样可激活，聊天区显示占位页）。
    // 刚拖拽排序完抑制 click，避免顺带切换标签页
    tab.addEventListener('click', (event) => {
      event.stopPropagation();
      if (Date.now() < suppressTabClickUntil) return;
      if (!isActive) api?.activateWorkspace(ws.id);
    });
    tab.addEventListener('keydown', (event) => {
      if (event.key !== 'Enter' && event.key !== ' ') return;
      event.preventDefault();
      if (!isActive) api?.activateWorkspace(ws.id);
    });
    // 右键：弹出该工作区的上下文菜单（由主进程弹原生菜单，页面只上报 id）
    tab.addEventListener('contextmenu', (event) => {
      event.preventDefault();
      event.stopPropagation();
      // 与 mousedown 同理：右键标签页也要收起已打开的下拉菜单
      if (openMenuId) api?.closeMenu();
      api?.showTabContextMenu(ws.id);
    });

    // ── 拖拽排序由 tabsEl 上的委托监听 + window 级指针监听驱动（见 onTabsPointerDown） ──

    tabsEl.appendChild(tab);
  }

  const addBtn = document.createElement('button');
  addBtn.type = 'button';
  addBtn.className = 'ws-add';
  addBtn.title = labels.addWorkspace;
  addBtn.setAttribute('aria-label', labels.addWorkspace);
  addBtn.innerHTML = ICON_TAB_ADD;
  addBtn.addEventListener('mousedown', (event) => {
    event.stopPropagation();
    // stopPropagation 挡了标题栏空白处的兜底关闭：点加号也要收起下拉菜单
    if (openMenuId) api?.closeMenu();
  });
  addBtn.addEventListener('click', (event) => {
    event.stopPropagation();
    // 加号改成菜单：打开本地目录 / 打开远程目录（由主进程弹原生菜单）
    api?.showWorkspaceMenu();
  });
  tabsEl.appendChild(addBtn);
}

/** 同步菜单按钮高亮状态 */
function syncMenuHighlight(): void {
  menubarEl.querySelectorAll<HTMLButtonElement>('.menu-btn').forEach((btn) => {
    btn.classList.toggle('open', btn.dataset.menuId === openMenuId);
  });
}

/** 应用窗口最大化状态（切换最大化/还原图标） */
function applyWindowState(maximized: boolean): void {
  document.body.classList.toggle('maximized', maximized);
  const label = maximized ? labels.restore : labels.maximize;
  btnMaximize.title = label;
  btnMaximize.setAttribute('aria-label', label);
}

/** 应用窗口模式与置顶状态 */
function applyModeState(state: TitlebarModeState): void {
  const floating = state.mode === 'floating';
  document.body.classList.toggle('mode-floating', floating);
  btnMode.disabled = !state.canToggleMode;
  btnMode.title = !state.canToggleMode
    ? labels.modeDisabled
    : floating
      ? labels.toggleToFull
      : labels.toggleToFloating;
  btnMode.setAttribute('aria-label', btnMode.title);
  btnPin.classList.toggle('active', state.pinned);
  btnPin.setAttribute('aria-pressed', String(state.pinned));
  btnPin.title = state.pinned ? labels.unpin : labels.alwaysOnTop;
  // 品牌位：完整模式只保留软件图标（不显示产品名），浮窗模式显示当前工作目录名
  // （浮窗没有侧栏，这是窗口里唯一的上下文）。目录名由主进程取 basename，
  // 超长时 CSS 省略号收住。
  const workspaceName = typeof state.workspaceName === 'string' ? state.workspaceName : '';
  const brandText = floating && workspaceName ? workspaceName : '';
  brandNameEl.textContent = brandText;
  // 完整模式品牌位没有文字：把产品名挂在 title 上，悬停软件图标仍能看到应用名
  brandNameEl.title = brandText || productName;
}

/** 按当前 labels 刷新窗口按钮的 title / aria-label（含 getState 失败时的英文默认值） */
function applyWindowControlLabels(): void {
  btnMinimize.title = labels.minimize;
  btnMinimize.setAttribute('aria-label', labels.minimize);
  btnClose.title = labels.close;
  btnClose.setAttribute('aria-label', labels.close);
  btnMaximize.title = labels.maximize;
  btnMaximize.setAttribute('aria-label', labels.maximize);
}

async function init(): Promise<void> {
  if (!api) {
    console.error('[titlebar] titlebarAPI 未注入');
    return;
  }

  // 先绑定窗口控制与模式按钮：标题栏是无边框窗口唯一的拖动/最小化/关闭入口，
  // 即使 getState 失败（主进程异常、通道未注册）也必须可用。
  applyWindowControlLabels();
  btnMode.addEventListener('click', () => api.toggleMode());
  btnPin.addEventListener('click', () => api.togglePin());
  btnMinimize.addEventListener('click', () => api.minimize());
  btnMaximize.addEventListener('click', () => api.toggleMaximize());
  btnClose.addEventListener('click', () => api.close());

  // 点在标题栏空白处：关掉已打开的下拉菜单（按钮自身已 stopPropagation）
  titlebarEl.addEventListener('mousedown', () => {
    if (openMenuId) api.closeMenu();
  });

  // 标签页拖拽排序：pointerdown 用事件委托（标签页随状态重建），move / up 挂 window——
  // 拖出标签页区域也不丢事件（与侧栏宽度拖拽同一手法）
  tabsEl.addEventListener('pointerdown', onTabsPointerDown);
  window.addEventListener('pointermove', onDragPointerMove);
  window.addEventListener('pointerup', onDragPointerUp);
  window.addEventListener('pointercancel', onDragPointerUp);
  // 窗口失焦（按着鼠标切走窗口）：放弃这次拖拽并还原顺序，避免拖拽态残留
  window.addEventListener('blur', () => endTabDrag(true));

  // Esc 关闭下拉菜单。菜单视图未获得焦点时按键会落到这里（标题栏持有焦点）
  document.addEventListener('keydown', (event) => {
    if (event.key === 'Escape' && openMenuId) {
      event.preventDefault();
      api.closeMenu();
    }
  });

  // 双击标题栏空白处切换最大化/还原交给系统处理：标题栏空白区是 -webkit-app-region:
  // drag，Windows 原生把拖拽区当 caption、双击由原生切换，Linux 交窗口管理器（拖拽区
  // 按 caption 命中测试），macOS 沿用系统行为。页面曾自绘双击处理器，与原生处理双触发，
  // 一次双击切换两次（窗口闪动、双击看似无效）——specs/defects/titlebar-maximize-state-desync.md。

  api.onWindowState((s) => applyWindowState(s?.maximized === true));
  api.onMenuState((s) => {
    openMenuId = s?.openId ?? null;
    syncMenuHighlight();
  });
  api.onModelChanged((s) => renderMenubar(s?.sections ?? []));
  api.onModeState((s) => { if (s) applyModeState(s); });
  api.onWorkspacesChanged((s) => { if (s) applyWorkspacesSnapshot(s); });
  // 流水灯状态变化：就地更新 class，不重建标签页（重建会打断流水动画）
  api.onWorkspaceActivity((activity) => applyWorkspaceActivity(activity));
  // 未读完成集合：全量快照整体替换（幂等；激活标签页后主进程清除并重推）
  api.onWorkspaceCompletion((ids) => applyWorkspaceCompletion(ids));

  let state: TitlebarState;
  try {
    state = await api.getState();
  } catch (err) {
    console.error('[titlebar] getState failed; window controls remain available:', err);
    return;
  }
  if (!state) {
    console.error('[titlebar] getState returned empty state');
    return;
  }

  if (state.labels) labels = state.labels;
  applyWindowControlLabels();
  isMac = state.platform === 'darwin';
  document.body.classList.add(`platform-${state.platform}`);
  productName = state.productName;
  // 品牌位文字由 applyModeState 按模式决定（完整模式为空，只显示软件图标）
  brandNameEl.title = productName;
  // 图标缺失时隐藏占位（避免破图）；已加载失败的情况 error 事件不会再触发，需按 naturalWidth 判断
  if (brandLogoEl.complete && brandLogoEl.naturalWidth === 0) {
    brandLogoEl.style.display = 'none';
  } else {
    brandLogoEl.addEventListener('error', () => { brandLogoEl.style.display = 'none'; });
  }
  renderMenubar(state.sections ?? []);
  // 未读完成集合的初始化补拉：推送早于订阅（页面加载期）的窗口由 get-state 快照
  // 补上，离场完成的标签页灯不因加载时序丢失（幂等整体替换，早到的推送不回退）
  if (Array.isArray(state.completion)) applyWorkspaceCompletion(state.completion);
  // 打开集合走同一份快照入口：get-state 回包与推送可能乱序（回包在途期间标红推送
  // 先到），陈旧回包由 applyWorkspacesSnapshot 按版本号丢弃，不覆盖新状态
  applyWorkspacesSnapshot({
    workspaces: state.workspaces ?? [],
    activeWorkspace: state.activeWorkspace ?? null,
    activity: state.activity,
    version: state.version,
  });
  applyWindowState(state.maximized);
  applyModeState(state);
}

void init();
