/**
 * 侧栏对话列表（Electron 原生 UI，独立于 webview）
 * 通过 preload 暴露的 sidebarAPI 与主进程通信：
 *   - getConversations()        读取对话列表
 *   - openConversation(id)      点击对话 → 主进程打开对应聊天 webview
 *   - newConversation()         新建对话
 *   - deleteConversation(id)    删除对话（含子对话）
 *   - closeConversation(id)     关闭对话聊天视图（释放资源）
 *   - renameConversation(id)    重命名
 *   - smartNameConversation(id) 智能命名（LLM 生成标题）
 *   - publishWorkViewBranch(id, project, branch) 侧栏内发布 Overlay 分支（不打开聊天视图）
 *   - onConversationsUpdated()  主进程推送列表变化（纯磁盘元数据）
 *   - onSessionStatesUpdated()  主进程推送会话运行时状态（idle / waiting 全量）
 *   - onSessionLoadedChanged()  主进程推送「已打开会话」集合变化（视图层状态）
 *   - getLoadedSessions()       读取当前已打开会话集合（初始化用）
 *
 * 工作目录（多工作目录）：
 *   - getWorkspaces()           读取打开集合 + 活动项 + 最近工作目录
 *   - addWorkspaces(paths?)     添加工作目录（不传 paths 时弹出系统目录选择框）
 *   - activateWorkspace(path)   切换活动工作目录
 *   - closeWorkspace(path)      关闭工作目录
 *   - onWorkspacesChanged()     主进程推送打开集合变化
 * 文件浏览器（US-42 / US-43，侧栏底部可折叠分区）：
 *   - filesList(root, dir)      读取目录内容（rel 为 '/' 分隔相对路径，懒加载）
 *   - filesReveal(id, rel)      在系统文件资源管理器中定位（单项语义）
 *   - filesCopyPaths(...)       复制完整 / 相对路径（多项换行拼接）
 *   - filesDelete(id, rels)     删除（移入回收站，主进程先弹原生确认框）
 *   - filesOpen(id, rel)        双击打开：文本 / 图片进内置窗口，二进制调系统应用（US-42）
 * 侧栏宽度（US-44）：
 *   - setSidebarWidth(w, final) 右缘手柄拖拽改宽度；final 时主进程落盘，null 恢复默认
 * 侧栏头部为「搜索框 + 新对话」：搜索框按标题过滤当前活动工作目录的对话列表；
 * 打开集合为空时空态展示「打开本地工作区」+ 最近工作区（点击即添加）。
 * 对话列表有独立的等待态：列表尚未取到（启动 / 刚切换活动目录）时留白，超过
 * 100ms（LOADING_SHOW_DELAY_MS）仍未取到才显示「加载中」——快速切换的列表毫秒级
 * 回包，转圈闪现像闪烁；「暂无对话」只表示列表已取到且为空，不能把未知猜成空。
 *
 * 三条流各自单一 owner（docs/architecture/contracts.md 第 4 节规则 8）：
 *   列表（磁盘元数据）+ 运行时状态（core sessionRuntime）+ loaded（ChatViewManager 视图层），
 *   在 render() 时合并，列表载荷本身不再携带 loaded / idle / waitingForUser 标记。
 *
 * 交互参考插件 webview 版本（ConversationTreeItem.tsx）：
 * 根对话 hover 时显示 重命名/智能命名/删除/关闭 按钮（2 行 2 列）；重命名为行内输入框；
 * 删除需二次确认；智能命名进行中显示转圈。
 * 子代理（subagent）对话 hover 时只提供「关闭」——关闭其聊天视图、释放资源，
 * 不提供重命名/智能命名/删除（子代理历史由父会话管理，避免误删）；
 * 其余 3 格用不可见占位符撑住，使关闭按钮与根对话落在同一格、位置完全一致。
 *
 * 布局：每条对话左侧预留固定宽度的一列（.item-rail）——
 *   上槽位显示绿点（该对话已打开/已加载），下槽位显示子对话折叠按钮。
 * 两个槽位无论是否有内容都占位，因此所有对话的标题/副标题左边缘始终对齐。
 */

import { PRODUCT_NAME } from '../../src/config/project.js';
// 子代理默认展开上限：与 webview 对话列表共用同一份事实（阈值两处各写一遍必然漂移）
import { shouldAutoExpandSubSessions } from '../../src/host/ui/conversationTreeDefaults.js';
import { createLoadedSetTracker, type LoadedRefetchTicket } from '../sidebarLoadedSet.js';
import type {
  WorkViewPublishResult,
  WorkViewPublishState,
} from '../../src/shared/workViewPublish.js';
import { positionFloatingMenu } from '../../src/shared/floatingMenuPosition.js';
import type { ConversationSearchResult } from '../../src/shared/conversationSearch.js';
import { escapeHtml } from './escapeHtml.js';
import { bindFilesEvents, setFilesWorkspace, syncOverlaySession } from './filesPanel.js';
import {
  buildContentGroupHtml,
  contentSearchEmptyHtml,
  contentSearchFailedHtml,
  highlightHtml,
  titleSearchEmptyHtml,
} from './searchView.js';
import type {
  ConversationMeta,
  SessionRuntimeState,
  WorkspacesState,
} from './types.js';

const listEl = document.getElementById('list')!;
const footerEl = document.getElementById('footer')!;
const newChatBtn = document.getElementById('newChat') as HTMLButtonElement;
const searchInputEl = document.getElementById('searchInput') as HTMLInputElement;
const searchClearBtn = document.getElementById('searchClear') as HTMLButtonElement;
// 侧栏宽度拖拽手柄（US-44，吸附在侧栏右缘）
const resizeHandleEl = document.getElementById('resizeHandle')!;

/**
 * 活动工作目录的对话列表。
 *
 * `null` = 当前目录的列表尚未取到（启动 / 刚切换活动目录）：这是**等待态**，
 * 不是「没有对话」。与 workspacesState 的 null 同一语义（docs/architecture/principles.md
 * 规则 7：事实未到达表示等待态，不猜值）——列表要等 core 连接就绪才能读到，
 * 用 `[]` 占位会把「未知」错渲染成「暂无对话」；取到列表后 `null` 不再出现，
 * 「确实为空」由非 null 的空数组表达。
 */
let conversations: ConversationMeta[] | null = null;
let activeSessionId: string | null = null;
/**
 * 打开集合 + 活动项 + 最近工作目录（来自 `sidebar:workspaces-changed` / getWorkspaces）。
 *
 * `null` = 尚未从宿主取到：这是**等待态**，不是「没有工作区」。工作区状态是宿主
 * 本地事实、不依赖 core；对话列表却要等 core 连接就绪（远程工作区连不上时会一直等）。
 * 用 `null` 把两者分开，避免 core 未就绪时把侧栏错渲染成「尚未打开工作区」。
 */
let workspacesState: WorkspacesState | null = null;
/** 搜索框内容（trim 后原文）：标题过滤按小写比较，展示高亮与内容搜索用原文 */
let searchQuery = '';
/** 搜索态：'title' = 输入即时过滤标题；'content' = 回车后的异步内容搜索（specs/070） */
let searchMode: 'title' | 'content' = 'title';
/** 内容搜索取消令牌：输入 / 清除 / Esc / 切工作目录 / 重新搜索都会自增，旧扫描见不一致即退出 */
let searchGeneration = 0;
/** 内容搜索扫描状态：'failed' 时允许原词再按 Enter 重试 */
let contentSearchState: 'idle' | 'running' | 'done' | 'failed' = 'idle';
/**
 * 内容命中按钮 → 该命中正文块全文：点击时随定位消息带给 webview，供实时流式
 * assistant 消息（尚未带 JSONL uuid）按文本兜底定位（specs/070 FR-004）。
 */
const hitTextByElement = new WeakMap<HTMLElement, string>();
/** 侧栏对话三点悬浮菜单（单例）。 */
let conversationMenuEl: HTMLElement | null = null;
let conversationMenuCleanup: (() => void) | null = null;
/** 当前菜单所属会话：重复点击同一「更多」要收起，而不是重建菜单。 */
let conversationMenuSessionId: string | null = null;
/**
 * 活动工作目录代次：每次收到 workspaces-changed 时 +1。
 * 异步拉取（getConversations / getLoadedSessions / getActiveSession）的回包
 * 只在自己发起时的代次仍是最新时才应用，避免快速切换目录时旧目录的结果覆盖新目录。
 */
let listGeneration = 0;
let subscribed = false;

/** 会话运行时状态（idle / waiting），来自 `sidebar:session-states-updated` 全量推送 */
let sessionStates = new Map<string, SessionRuntimeState>();
/**
 * 已打开（有活动视图）的会话集合投影，owner 是 `ChatViewManager`。
 *
 * 写入仲裁交给 `sidebarLoadedSet.ts`：推送与「切目录时的重取回包」两种来源的先后由它
 * 判定，旧快照不得覆盖发起后到达的推送
 * （`specs/defects/sidebar-loaded-set-overwritten-by-stale-refetch.md`）。
 */
const loadedSet = createLoadedSetTracker();
/** 当前渲染用的「已打开」集合（每次从仲裁器取一份新副本） */
function loadedSessions(): Set<string> {
  return loadedSet.current();
}

/** 「任务完成」呼吸动画的时长（与 styles.css 的 animation 周期一致） */
const COMPLETION_BREATH_MS = 1600;
/**
 * 未读完成的会话（「任务完成」绿色呼吸）：sessionId → 推送到达时刻。
 * 主进程推**全量集合快照**（幂等）：灯条呼吸一次（到达后一个周期内带动画，之后
 * 常亮），直到该对话被打开（成为当前对话）——主进程清除并重推，条目随之熄灭。
 * 已有条目保留首次到达时刻：重复推送不给已亮的灯条重播呼吸。
 */
let completionAttention = new Map<string, number>();

/** 归一化 IPC 传来的运行时状态（跨进程边界，做一次防御性校验） */
function normalizeSessionStates(states: unknown): Map<string, SessionRuntimeState> {
  const map = new Map<string, SessionRuntimeState>();
  if (!Array.isArray(states)) return map;
  for (const s of states as SessionRuntimeState[]) {
    if (s && typeof s.sessionId === 'string') {
      // idle 缺省视为 true（空闲），避免旧格式 / 字段缺失时误亮流水灯
      map.set(s.sessionId, { sessionId: s.sessionId, idle: s.idle !== false, waiting: !!s.waiting });
    }
  }
  return map;
}

/** 应用一份未读完成集合快照：整体替换（已有条目保留原到达时刻，不重播呼吸） */
function applySessionCompletion(sessionIds: unknown): void {
  if (!Array.isArray(sessionIds)) return;
  const next = new Map<string, number>();
  for (const sessionId of sessionIds) {
    if (typeof sessionId !== 'string' || !sessionId) continue;
    next.set(sessionId, completionAttention.get(sessionId) ?? Date.now());
  }
  completionAttention = next;
  render();
}

// 交互状态（render 重建 DOM 后仍需保留）
let renamingSessionId: string | null = null;
let renameValue = '';
/** 等待二次确认删除的会话 */
let confirmDeleteId: string | null = null;
/** 正在智能命名的会话集合 */
const namingSessions = new Set<string>();
/**
 * 子会话展开状态（父会话 sessionId -> 是否展开）。
 * 与 webview 版本一致：未显式设置时，仅当该父会话（或其某个后代）是当前活跃
 * 会话时才默认展开，否则折叠，避免子代理对话把列表撑得很长。
 */
const expandedSubSessions: Record<string, boolean> = {};

/**
 * 增量渲染缓存（避免整列表重建导致闪烁）：
 * - itemEls:      sessionId -> 已渲染的 .item 元素（复用 DOM，保留 hover / 焦点 / 动画）
 * - itemHtmlCache: sessionId -> 上次渲染该项的 HTML（内容没变就不动 DOM）
 * active 高亮不写进 HTML，改由 setActive() 单独 toggle class，
 * 因此切换/打开对话（仅 active、loaded 变化）时不会再重建整列表。
 */
const itemEls = new Map<string, HTMLElement>();
const itemHtmlCache = new Map<string, string>();

function relativeTime(ts: number): string {
  const diff = Date.now() - ts;
  const min = Math.floor(diff / 60000);
  if (min < 1) return '刚刚';
  if (min < 60) return `${min} 分钟前`;
  const hours = Math.floor(min / 60);
  if (hours < 24) return `${hours} 小时前`;
  const days = Math.floor(hours / 24);
  if (days <= 7) return `${days} 天前`;
  const d = new Date(ts);
  return `${d.getFullYear()}/${d.getMonth() + 1}/${d.getDate()}`;
}

/**
 * 无工作区空态：显示「打开本地工作区」按钮，下方列出最近工作区（点击即打开 / 重连）。
 * 聊天区保持纯提示，不提供添加入口。
 */
function renderEmptyState(): void {
  // 调用方 render() 已保证状态已到达；这里再取一次局部变量做类型收窄
  const state = workspacesState;
  if (!state) return;
  resetList();
  const recents = state.recent;
  const recentHtml = recents.length
    ? `<div class="recent-title">最近打开的工作区</div>
       <div class="recent-list">
         ${recents
           .map(
             (item) =>
               `<button class="recent-item" data-id="${escapeHtml(item.id)}" title="${escapeHtml(item.path)}">` +
               `<span class="recent-name">${escapeHtml(item.name)}</span>` +
               `<span class="recent-path">${escapeHtml(item.path)}</span></button>`,
           )
           .join('')}
       </div>`
    : '';
  listEl.innerHTML = `
    <div class="workspace-placeholder">
      <div class="workspace-title">尚未打开工作区</div>
      <div class="workspace-desc">添加一个工作区后即可开始使用 ${PRODUCT_NAME}</div>
      <button class="workspace-btn" id="addWorkspaceBtn">打开本地工作区</button>
      ${recentHtml}
    </div>`;
  footerEl.textContent = '';
  newChatBtn.style.display = 'none';
  searchInputEl.style.display = 'none';
  document.getElementById('addWorkspaceBtn')?.addEventListener('click', () => {
    window.sidebarAPI?.addWorkspaces();
  });
  listEl.querySelectorAll<HTMLElement>('.recent-item').forEach((el) => {
    el.addEventListener('click', () => {
      const id = el.dataset.id;
      if (id) window.sidebarAPI?.openWorkspace(id);
    });
  });
  setActive(null);
}

/* ── SVG 图标（与 webview 版本一致，智能命名使用 Sparkles） ── */
/**
 * Overlay 对话标记（specs/045 FR-001）：三层堆叠 = 「磁盘基线 + 对话上层」的叠加语义。
 *
 * 不复用分支图标：分支表达「另一条历史」，隔离视图表达「同一基线上的临时上层」，
 * 两者语义不同，用同一个图形会让用户以为是同一件事。
 */
const ICON_ISOLATED = `<svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 2 2 7l10 5 10-5-10-5z"/><path d="M2 17l10 5 10-5"/><path d="M2 12l10 5 10-5"/></svg>`;
const ICON_MORE = `<svg width="14" height="14" viewBox="0 0 24 24" fill="currentColor"><circle cx="5" cy="12" r="1.7"/><circle cx="12" cy="12" r="1.7"/><circle cx="19" cy="12" r="1.7"/></svg>`;
const ICON_RENAME = `<svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M11 4H4a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h14a2 2 0 0 0 2-2v-7"/><path d="M18.5 2.5a2.121 2.121 0 0 1 3 3L12 15l-4 1 1-4 9.5-9.5z"/></svg>`;
const ICON_SMART_NAME = `<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 3l1.9 5.8a2 2 0 0 0 1.3 1.3L21 12l-5.8 1.9a2 2 0 0 0-1.3 1.3L12 21l-1.9-5.8a2 2 0 0 0-1.3-1.3L3 12l5.8-1.9a2 2 0 0 0 1.3-1.3L12 3z"/><path d="M5 3v4"/><path d="M19 17v4"/><path d="M3 5h4"/><path d="M17 19h4"/></svg>`;
const ICON_DELETE = `<svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M3 6h18"/><path d="M19 6v14a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V6"/><path d="M8 6V4a2 2 0 0 1 2-2h4a2 2 0 0 1 2 2v2"/><line x1="10" y1="11" x2="10" y2="17"/><line x1="14" y1="11" x2="14" y2="17"/></svg>`;
const ICON_CLOSE = `<svg width="13" height="13" viewBox="0 0 12 12" fill="none" stroke="currentColor" stroke-width="1" stroke-linecap="round"><path d="M9 3L3 9M3 3L9 9"/></svg>`;
const ICON_PUBLISH = `<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 2 2 7l10 5 10-5-10-5z"/><path d="M2 17l10 5 10-5"/><path d="M2 12l10 5 10-5"/><path d="M18 8v8"/><path d="M14.5 12.5 18 16l3.5-3.5"/></svg>`;

/** 清空列表与增量渲染缓存（切到空态 / 工作区引导态时调用） */
function resetList(): void {
  itemEls.clear();
  itemHtmlCache.clear();
  listEl.innerHTML = '';
}

/** 把 itemHtml 生成的字符串解析成 .item 元素 */
function createItemElement(html: string): HTMLElement {
  const tmp = document.createElement('div');
  tmp.innerHTML = html.trim();
  return tmp.firstElementChild as HTMLElement;
}

/**
 * 等待态转圈的显示延时：进入等待态后 100ms 内只留白，超过仍没等到列表才画「加载中」。
 * 正常切换工作区时列表毫秒级回包（core 已就绪，请求即刻回），转圈闪现十几毫秒
 * 看起来像闪烁；真正需要转圈的是首次启动拉起 core、远程建链这类长等待。
 */
const LOADING_SHOW_DELAY_MS = 100;
/** 转圈显示延时的定时器；触发时置回 null 并登记 loadingSpinnerShown */
let loadingShowTimer: ReturnType<typeof setTimeout> | null = null;
/** 转圈是否已画出（定时器已触发过）：区分「延时未到」与「已过延时仍在等待」 */
let loadingSpinnerShown = false;

/** 离开等待态：清掉定时器与转圈标记（转圈从未画出就当没等待过） */
function clearLoadingWait(): void {
  if (loadingShowTimer !== null) {
    clearTimeout(loadingShowTimer);
    loadingShowTimer = null;
  }
  loadingSpinnerShown = false;
}

/**
 * 增量渲染：按 sessionId 复用已有 DOM 元素，只重建内容发生变化的项。
 *
 * 此前每次都整体替换 listEl.innerHTML：打开对话（只有 loaded 标记变化）也会
 * 把整列表销毁重建，造成列表闪烁、hover 丢失、滚动位置回到顶部、流水灯动画重播。
 * 现在：
 *   - 内容未变的项原样保留（完全不触碰 DOM，动画 / hover / 焦点不受影响）；
 *   - 内容变化的项才替换元素；
 *   - 顺序变化用 insertBefore 移动，已删除的项单独移除；
 *   - 正在重命名的行既不替换也不移动（保留输入框 DOM 与焦点，见下方 `pinnedRenameEl`）。
 *
 * `domRebuilding` 串起渲染期间的程序化 DOM 操作：Chromium 在移除 / 移动已聚焦元素时
 * 同步派发 `focusout`（此刻旧节点 `isConnected` 仍为 true），不区分的话会被提交路径
 * 误判为用户提交（specs/defects/sidebar-rename-interrupted-by-live-push.md）。
 */
let domRebuilding = false;

function render(): void {
  domRebuilding = true;
  try {
    renderList();
  } finally {
    domRebuilding = false;
  }
}

/** `render()` 的实际内容；外部一律经 `render()` 进入（保证 `domRebuilding` 覆盖全部 DOM 操作） */
function renderList(): void {
  // 工作区状态尚未从宿主取到：保持等待态（不渲染空态）。
  // 列表 / 状态推送可能先于 getWorkspaces 回包到达，此时按默认空集合渲染会错报
  // 「尚未打开工作区」——这正是启动期（core 未就绪）一直显示空态的根因。
  const state = workspacesState;
  if (!state) return;
  // 打开集合为空：显示打开本地工作区引导 + 最近工作区
  if (state.workspaces.length === 0) {
    clearLoadingWait();
    renderEmptyState();
    return;
  }
  newChatBtn.style.display = '';
  searchInputEl.style.display = '';

  // 列表尚未取到：等待态。延时未到只留白，超过 LOADING_SHOW_DELAY_MS 才画转圈；
  // 始终不渲染「暂无对话」（见 conversations 的注释）。
  if (!conversations) {
    if (loadingShowTimer === null && !loadingSpinnerShown) {
      // 刚进入等待态：起显示延时的定时器，触发后重渲染补画转圈
      loadingShowTimer = setTimeout(() => {
        loadingShowTimer = null;
        loadingSpinnerShown = true;
        // 触发时可能已取到列表：只在仍在等待时才需要转圈
        if (conversations === null) render();
      }, LOADING_SHOW_DELAY_MS);
    }
    footerEl.textContent = '';
    if (loadingShowTimer !== null) {
      // 延时未到：留白（快速切换时列表很快到达，转圈从未画出）
      resetList();
    } else if (!listEl.querySelector('.list-loading')) {
      // 已过延时：显示转圈（幂等，状态推送反复触发 render 时不重播动画）
      resetList();
      listEl.innerHTML =
        '<div class="list-loading"><span class="spinner"></span><span>加载中…</span></div>';
    }
    return;
  }
  clearLoadingWait();
  const list = conversations;

  // 内容搜索态下列表 DOM 归扫描流程管（逐会话追加）；列表推送 / 状态刷新不得覆盖结果
  if (searchMode === 'content' && searchQuery) return;

  // 搜索框按标题过滤当前活动工作目录的对话列表（大小写不敏感）
  const queryLower = searchQuery.toLowerCase();
  const filtered = searchQuery
    ? list.filter((c) => (c.title || '').toLowerCase().includes(queryLower))
    : list;

  if (!filtered.length) {
    resetList();
    if (searchQuery) {
      listEl.innerHTML = titleSearchEmptyHtml();
      footerEl.textContent = `0 / ${list.length} 个对话`;
    } else {
      listEl.innerHTML = '<div class="empty">暂无对话</div>';
      footerEl.textContent = '';
    }
    return;
  }

  // 父会话在前，子会话（parentSessionId 非空）缩进排列
  // 统一按修改时间（最后一条用户消息）倒序排序（与 webview 版本一致）；
  // 只有用户主动发消息才会刷新 updatedAt，后台消息不影响排序。
  const sorted = [...filtered].sort(
    (a, b) => (b.updatedAt ?? b.createdAt) - (a.updatedAt ?? a.createdAt),
  );

  // 按 parentSessionId 构建子会话映射（父会话不存在的视为根，避免孤儿丢失）
  const byId = new Map(sorted.map((c) => [c.sessionId, c]));
  const childrenMap = new Map<string, ConversationMeta[]>();
  const roots: ConversationMeta[] = [];
  for (const c of sorted) {
    const pid = c.parentSessionId;
    if (pid && pid !== c.sessionId && byId.has(pid)) {
      const arr = childrenMap.get(pid) || [];
      arr.push(c);
      childrenMap.set(pid, arr);
    } else {
      roots.push(c);
    }
  }

  const isSubExpanded = (id: string): boolean => {
    const explicit = expandedSubSessions[id];
    if (explicit !== undefined) return explicit;
    // 默认：当前活跃会话所在的分支展开，其余折叠（参考 webview 对话列表）；
    // 活跃会话自身的子会话列表达到上限时不自动展开（与 webview 同一阈值）
    return defaultSubExpanded(id, (parent) => childrenMap.get(parent) || []);
  };

  // 按前序展开成「父在前、展开的子紧随其后」的渲染序列
  const ordered: Array<{ c: ConversationMeta; html: string }> = [];
  // 一次渲染取一份「已打开」快照，逐行查它：每行各取一份会退化成 O(n²)
  const loadedNow = loadedSessions();
  const collect = (c: ConversationMeta, depth: number): void => {
    const kids = childrenMap.get(c.sessionId) || [];
    const expanded = kids.length > 0 && isSubExpanded(c.sessionId);
    const state = sessionStates.get(c.sessionId);
    ordered.push({ c, html: itemHtml(c, depth, kids.length, expanded, state, loadedNow) });
    if (expanded) {
      for (const child of kids) collect(child, depth + 1);
    }
  };
  for (const c of roots) collect(c, 0);

  // 正在重命名的行：元素已是输入框态就不再替换 / 移动，直到重命名结束
  // （specs/defects/sidebar-rename-interrupted-by-live-push.md）。列表 / 状态推送
  // 期间的脏数据不进 itemHtmlCache，重命名结束后的下一次 render 会照常重建该行。
  let pinnedRenameEl: HTMLElement | null = null;
  if (renamingSessionId) {
    const el = itemEls.get(renamingSessionId);
    if (el && el.querySelector('.rename-input')) pinnedRenameEl = el;
  }

  // 阶段 1：确保每个会话都有元素，并按目标顺序排列（复用已有元素，不触碰其内容）
  const seen = new Set<string>();
  const elements: HTMLElement[] = [];
  for (const node of ordered) {
    const sid = node.c.sessionId;
    seen.add(sid);
    let el = itemEls.get(sid);
    if (!el) {
      el = createItemElement(node.html);
      itemEls.set(sid, el);
      itemHtmlCache.set(sid, node.html);
    }
    elements.push(el);
  }
  let anchor: Node | null = listEl.firstChild;
  for (const el of elements) {
    // 固定行留在原地：其余行绕它重排即可，重命名结束后自行归位
    if (el !== anchor && el !== pinnedRenameEl) listEl.insertBefore(el, anchor);
    anchor = el.nextSibling;
  }
  // 移除已不存在的会话元素
  for (const [sid, el] of [...itemEls]) {
    if (!seen.has(sid)) {
      el.remove();
      itemEls.delete(sid);
      itemHtmlCache.delete(sid);
    }
  }
  // 清掉空态占位 / 空白文本节点，只保留对话项
  for (const node of Array.from(listEl.childNodes)) {
    if (!(node instanceof HTMLElement) || !node.classList.contains('item')) {
      node.remove();
    }
  }

  // 阶段 2：内容变化的项才替换元素（未变化的项完全不触碰，避免闪烁）
  for (const node of ordered) {
    const sid = node.c.sessionId;
    if (itemHtmlCache.get(sid) === node.html) continue;
    const el = itemEls.get(sid);
    if (!el) continue;
    if (el === pinnedRenameEl) continue;
    const next = createItemElement(node.html);
    el.replaceWith(next);
    itemEls.set(sid, next);
    itemHtmlCache.set(sid, node.html);
  }

  footerEl.textContent = searchQuery
    ? `${filtered.length} / ${list.length} 个对话`
    : `${filtered.length} 个对话`;

  // 菜单打开期间列表可能因状态推送重建元素：把「保持按钮组 / 隐藏副标题」
  // 的类补回去；目标会话已不在列表里时直接收起菜单。
  if (conversationMenuSessionId) {
    const menuItem = itemEls.get(conversationMenuSessionId);
    if (menuItem) menuItem.classList.add('menu-open');
    else closeConversationMenu();
  }

  // 重建 DOM 后重新应用当前活跃会话高亮
  setActive(activeSessionId);

  // 重命名输入框：输入框是新元素时（首次进入重命名 / 行曾被过滤后重现）恢复焦点
  if (renamingSessionId) {
    const input = listEl.querySelector<HTMLInputElement>('input.rename-input');
    if (input && document.activeElement !== input) {
      input.focus();
      const end = input.value.length;
      try { input.setSelectionRange(end, end); } catch { /* ignore */ }
    }
  }
}

function itemHtml(
  c: ConversationMeta,
  depth: number,
  childCount: number,
  isExpanded: boolean,
  state: SessionRuntimeState | undefined,
  loadedNow: Set<string>,
): string {
  const title = c.title && c.title.trim() ? c.title : '(未命名对话)';
  const roleTag = c.role && c.role !== 'Master' ? ` · ${escapeHtml(c.role)}` : '';
  // 已打开（视图层状态）与运行状态（core 运行时状态）来自各自的流，不挂在列表项上
  const dot = loadedNow.has(c.sessionId) ? '<span class="loaded-dot" title="已打开"></span>' : '';
  // 非 idle 对话显示左边流水灯条（与 webview 对话列表一致；当前活跃会话同样显示）
  // 正在等待用户输入（ask user / 权限确认）时显示黄色；
  // 空闲但未读完成（用户没看到的任务结束）显示绿色：呼吸一次后常亮，直到该对话
  // 被打开——当前对话不亮（正在看的就是「已读」，主进程的清除推送也会随之到达）；
  // 只挂顶层对话行（depth === 0）：子会话（subagent）的完成属于对话整体，由父会话的灯表达
  const completionAt = completionAttention.get(c.sessionId);
  const completionBar = completionAt !== undefined && depth === 0 && state?.idle !== false && c.sessionId !== activeSessionId
    ? `<div class="running-bar running-bar--completed${Date.now() - completionAt < COMPLETION_BREATH_MS ? ' running-bar--completed-breath' : ''}"></div>`
    : '';
  const runningBar = state && !state.idle
    ? `<div class="running-bar${state.waiting ? ' running-bar--waiting' : ''}"></div>`
    : completionBar;
  const isRenaming = renamingSessionId === c.sessionId;
  const isNaming = namingSessions.has(c.sessionId);
  const isConfirming = confirmDeleteId === c.sessionId;

  // 折叠按钮（仅在有关联子对话时显示，参考 webview 对话列表的 chevron），
  // 放在左侧预留列的下槽位。
  const toggleHtml = childCount > 0
    ? `<button class="toggle-btn${isExpanded ? ' expanded' : ''}" data-action="toggle-sub" data-session-id="${c.sessionId}" title="${isExpanded ? '折叠子对话' : '展开子对话'}">
         <svg width="8" height="8" viewBox="0 0 8 8" fill="none">
           <path d="M2 0L6 4L2 8" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" stroke-linejoin="round"/>
         </svg>
       </button>`
    : '';

  // 标题区域：重命名时显示行内输入框。
  // 子代理（subagent）行首带「sub」标记，与 webview 对话列表（ConversationTreeItem）一致
  const subTagHtml = depth > 0 ? '<span class="sub-tag">sub</span>' : '';
  // Overlay 对话标记（specs/045）：改动只留在本对话，与「直接改磁盘」区分开
  const isolatedTagHtml = c.storage === 'isolated'
    ? `<span class="isolated-tag" title="Overlay 对话（改动只留在这个对话，磁盘不变）">${ICON_ISOLATED}</span>`
    : '';
  const titleHtml = isRenaming
    ? `<input class="rename-input" type="text" value="${escapeHtml(renameValue)}" spellcheck="false" />`
    : `<div class="title">${subTagHtml}${isolatedTagHtml}<span class="title-text">${highlightHtml(title, searchQuery)}</span>${isNaming ? ' <span class="naming-hint">智能命名中…</span>' : ''}</div>`;

  // 操作按钮组（hover 显示），保持原 2 行 2 列：
  // 重命名 / ⋯（智能命名 + 发布 Overlay）/ 删除 / 关闭。
  // 子代理只保留「关闭」，其余 3 格用占位符保持位置一致。
  const actionsHtml = isRenaming || isConfirming
    ? ''
    : depth === 0
      ? `<div class="item-actions">
         <button class="action-btn" data-action="rename" data-session-id="${c.sessionId}" title="重命名">${ICON_RENAME}</button>
         <button class="action-btn" data-action="menu" data-session-id="${c.sessionId}" title="更多">${ICON_MORE}</button>
         <button class="action-btn danger" data-action="delete" data-session-id="${c.sessionId}" title="删除此对话">${ICON_DELETE}</button>
         <button class="action-btn" data-action="close" data-session-id="${c.sessionId}" title="关闭对话（释放资源）">${ICON_CLOSE}</button>
       </div>`
      : `<div class="item-actions">
         <span class="action-ghost" aria-hidden="true"></span>
         <span class="action-ghost" aria-hidden="true"></span>
         <span class="action-ghost" aria-hidden="true"></span>
         <button class="action-btn" data-action="close" data-session-id="${c.sessionId}" title="关闭子代理对话（释放资源）">${ICON_CLOSE}</button>
       </div>`;

  // 删除二次确认条
  const confirmHtml = isConfirming
    ? `<div class="confirm-bar">
         <span>删除该对话？</span>
         <button class="confirm-btn danger" data-action="confirm-delete" data-session-id="${c.sessionId}">删除</button>
         <button class="confirm-btn" data-action="cancel-delete" data-session-id="${c.sessionId}">取消</button>
       </div>`
    : '';

  // 按层级缩进（子会话每层 14px）
  const indent = depth > 0 ? ` style="margin-left: ${depth * 14}px"` : '';

  return `
    <div class="item${depth > 0 ? ' child' : ''}"${indent} data-session-id="${c.sessionId}">
      ${runningBar}
      <div class="item-rail">
        <span class="rail-slot">${dot}</span>
        <span class="rail-slot">${toggleHtml}</span>
      </div>
      <div class="item-main">
        ${titleHtml}
        <div class="sub">
          <span>${relativeTime(c.updatedAt ?? c.createdAt)}</span>
          <span>${c.messageCount} 条${roleTag}</span>
        </div>
        ${confirmHtml}
      </div>
      ${actionsHtml}
    </div>`;
}

/**
 * 子会话列表的默认展开状态（与 webview 对话列表同一份阈值，见
 * `src/host/ui/conversationTreeDefaults.ts`）：
 *
 * - 活动会话自身：直接子会话数达到上限时不展开——批量委派的对话不自动撑满列表，
 *   用户仍可点折叠按钮展开；
 * - 其余会话：子树含活动会话即展开，保证选中的子对话可见。
 *
 * `childrenOf` 由调用方注入：渲染路径用已经建好的 `childrenMap`（避免 O(n²)），
 * 点击路径现算。
 */
function defaultSubExpanded(
  id: string,
  childrenOf: (parent: string) => ConversationMeta[],
): boolean {
  const subtreeHasActive = (current: string, depth = 0): boolean => {
    if (depth > 20) return false;
    if (current === activeSessionId) return true;
    return childrenOf(current).some((k) => subtreeHasActive(k.sessionId, depth + 1));
  };
  if (id === activeSessionId) return shouldAutoExpandSubSessions(childrenOf(id).length);
  return subtreeHasActive(id);
}

/** 切换子会话展开/折叠状态并重渲染 */
function toggleSubSession(sessionId: string): void {
  // 与默认展开规则保持一致：首次点击时基于当前默认状态取反
  const childrenOf = (parent: string): ConversationMeta[] =>
    // 列表在等待态时没有可点的条目，这里不可达；`?? []` 只为类型收窄
    (conversations ?? []).filter((k) => k.parentSessionId === parent);
  const current = expandedSubSessions[sessionId] !== undefined
    ? expandedSubSessions[sessionId]
    : defaultSubExpanded(sessionId, childrenOf);
  expandedSubSessions[sessionId] = !current;
  render();
}

/* ── 交互逻辑 ── */

function startRename(sessionId: string): void {
  const c = conversations?.find((x) => x.sessionId === sessionId);
  renamingSessionId = sessionId;
  renameValue = c?.title || '';
  confirmDeleteId = null;
  render();
  // 进入重命名：聚焦并全选，方便直接覆盖输入
  const input = listEl.querySelector<HTMLInputElement>('input.rename-input');
  input?.focus();
  input?.select();
}

function cancelRename(): void {
  renamingSessionId = null;
  render();
}

function commitRename(): void {
  const sessionId = renamingSessionId;
  if (!sessionId) return; // 已提交/取消（如元素重建触发的 focusout），避免重复处理
  renamingSessionId = null;
  const newTitle = renameValue.trim();
  renameValue = '';
  render();
  if (!newTitle) return;
  window.sidebarAPI?.renameConversation(sessionId, newTitle)
    .catch((err) => console.error('[sidebar] rename failed:', err));
  // 列表由主进程推送刷新
}

function armDelete(sessionId: string): void {
  confirmDeleteId = sessionId;
  renamingSessionId = null;
  render();
}

function cancelDelete(): void {
  confirmDeleteId = null;
  render();
}

function doDelete(sessionId: string): void {
  confirmDeleteId = null;
  window.sidebarAPI?.deleteConversation(sessionId)
    .catch((err) => console.error('[sidebar] delete failed:', err));
  // 列表由主进程推送刷新
}

/** 关闭指定会话的聊天视图（释放渲染进程资源），列表由主进程推送刷新 */
function closeConversation(sessionId: string): void {
  window.sidebarAPI?.closeConversation(sessionId);
}

function smartName(sessionId: string): void {
  if (namingSessions.has(sessionId)) return;
  namingSessions.add(sessionId);
  render();
  window.sidebarAPI?.smartNameConversation(sessionId)
    .catch((err) => console.error('[sidebar] smart naming failed:', err))
    .finally(() => {
      namingSessions.delete(sessionId);
      render();
    });
}

/* ── 高亮 / 订阅 ── */

function setActive(sessionId: string | null): void {
  activeSessionId = sessionId;
  listEl.querySelectorAll<HTMLElement>('.item, .group-head').forEach((el) => {
    el.classList.toggle('active', el.dataset.sessionId === sessionId);
  });
  syncOverlaySession(overlaySessionOfActive());
}

/**
 * 活动对话的 Overlay 归属（specs/046 FR-005）：`isolated` 对话的 sessionId，否则 null。
 *
 * 唯一的重算点：`setActive` 与列表回包都调它，算好后推给文件浏览器
 * （`syncOverlaySession`）——归属事实由对话列表拥有，文件树只消费。
 */
function overlaySessionOfActive(): string | null {
  const active = conversations?.find((c) => c.sessionId === activeSessionId);
  return active?.storage === 'isolated' ? active.sessionId : null;
}

/**
 * 列表事件代理（只绑定一次）。
 *
 * 增量渲染会不断增删 / 替换 .item 元素，逐元素绑定会随重建失效且开销大；
 * 统一在 listEl 上委托，元素怎么重建都不受影响。
 */
/** 关闭侧栏对话菜单（幂等）。 */
function closeConversationMenu(): void {
  conversationMenuCleanup?.();
  conversationMenuCleanup = null;
  conversationMenuEl?.remove();
  conversationMenuEl = null;
  if (conversationMenuSessionId) {
    itemEls.get(conversationMenuSessionId)?.classList.remove('menu-open');
  }
  conversationMenuSessionId = null;
}

/** 侧栏发布弹框（单例）。它属于侧栏自己，不依赖聊天视图是否存在。 */
let publishDialogEl: HTMLElement | null = null;
let publishDialogCleanup: (() => void) | null = null;

function closePublishDialog(): void {
  publishDialogCleanup?.();
  publishDialogCleanup = null;
  publishDialogEl?.remove();
  publishDialogEl = null;
}

function shortCommit(commit: string | null): string {
  return commit ? commit.slice(0, 8) : '—';
}

/** 发布失败的稳定原因 → 侧栏文案；未知原因回落到 Core 的 message。 */
const PUBLISH_REASON_TEXT: Record<string, string> = {
  'not-a-git-workspace': '当前工作区不是 git 仓库，无法发布。',
  'unsupported-git-layout': '当前仓库布局不支持发布。',
  'shallow-repository': '当前仓库是 shallow 仓库，无法发布。',
  'detached-head': '真实仓库或 Overlay 视图处于 detached HEAD，无法发布。',
  'branch-mismatch': '真实仓库分支与 Overlay 视图分支不同名，请先切回同名分支。',
  'no-commits': 'Overlay 视图还没有提交，无法发布。',
  'view-unavailable': 'Overlay 视图当前不可用。',
  busy: '对话正在运行，稍后再发布。',
  'invalid-branch-name': '分支名不合法，请检查后重试。',
  'branch-exists': '目标分支已存在，请换一个名称。',
  'ref-conflict': '目标分支与已有 ref 前缀冲突，请换一个名称。',
  'object-transfer-failed': '提交对象传输失败，未创建目标分支。',
  'ref-create-failed': '目标分支创建失败，未创建或移动 ref。',
};

function describePublishReason(reason: string | null, message: string): string {
  const known = reason ? PUBLISH_REASON_TEXT[reason] : undefined;
  return known ?? (message || '发布失败。');
}

/**
 * 侧栏内直接发布：状态查询已在菜单打开时完成，这里只收分支名并调 IPC。
 *
 * 弹框不打开聊天视图，因此未加载的对话也能发布；发布期间视图仍由 Core 在后台
 * 按需建立。成功 / 失败都留在弹框里，失败可改名直接重试。
 */
function openPublishDialog(entry: ConversationMeta, state: WorkViewPublishState): void {
  if (state.kind !== 'ready') return;
  closeConversationMenu();
  closePublishDialog();

  const layer = document.createElement('div');
  layer.className = 'publish-dialog-layer';
  const dialog = document.createElement('div');
  dialog.className = 'publish-dialog';
  dialog.setAttribute('role', 'dialog');
  dialog.setAttribute('aria-modal', 'true');
  dialog.setAttribute('aria-label', '发布 Overlay 到分支');
  dialog.dataset.publishDialog = '';
  layer.appendChild(dialog);

  const title = document.createElement('div');
  title.className = 'publish-dialog-title';
  title.textContent = '发布 Overlay 到分支';
  dialog.appendChild(title);

  const meta = document.createElement('div');
  meta.className = 'publish-dialog-meta';
  const baseLine = document.createElement('div');
  baseLine.textContent = `真实仓库：${state.baseBranch ?? '—'} @ ${shortCommit(state.baseCommit)}`;
  const viewLine = document.createElement('div');
  viewLine.textContent = `Overlay 视图：${state.viewBranch ?? '—'} @ ${shortCommit(state.viewCommit)}`;
  meta.append(baseLine, viewLine);
  dialog.appendChild(meta);

  const note = document.createElement('div');
  note.className = 'publish-dialog-note';
  note.textContent = '只同步已提交的 HEAD，不创建提交，也不切换真实工作区的当前分支。';
  dialog.appendChild(note);

  if (state.uncommittedChanges) {
    const warning = document.createElement('div');
    warning.className = 'publish-dialog-warning';
    warning.textContent = '视图里还有未提交改动；它们不会进入发布分支，仍留在原处。';
    dialog.appendChild(warning);
  }

  const label = document.createElement('label');
  label.className = 'publish-dialog-label';
  label.textContent = '新分支名';
  dialog.appendChild(label);

  const input = document.createElement('input');
  input.className = 'publish-dialog-input';
  input.dataset.publishBranch = '';
  input.value = state.suggestedBranch ?? '';
  input.placeholder = '例如 feature/overlay-change';
  input.autocomplete = 'off';
  input.spellcheck = false;
  dialog.appendChild(input);

  const status = document.createElement('div');
  status.className = 'publish-dialog-status';
  dialog.appendChild(status);

  const error = document.createElement('div');
  error.className = 'publish-dialog-error';
  error.dataset.publishError = '';
  dialog.appendChild(error);

  const success = document.createElement('div');
  success.className = 'publish-dialog-success';
  success.dataset.publishSuccess = '';
  success.hidden = true;
  dialog.appendChild(success);

  const actions = document.createElement('div');
  actions.className = 'publish-dialog-actions';
  const cancel = document.createElement('button');
  cancel.type = 'button';
  cancel.className = 'publish-dialog-btn';
  cancel.textContent = '取消';
  const confirm = document.createElement('button');
  confirm.type = 'button';
  confirm.className = 'publish-dialog-btn primary';
  confirm.dataset.publishConfirm = '';
  confirm.textContent = '发布';
  actions.append(cancel, confirm);
  dialog.appendChild(actions);

  let submitting = false;
  const syncConfirm = (): void => {
    confirm.disabled = submitting || input.value.trim().length === 0;
  };
  syncConfirm();

  input.addEventListener('input', syncConfirm);

  const close = (): void => {
    if (submitting) return;
    closePublishDialog();
  };
  cancel.onclick = close;
  layer.addEventListener('mousedown', (event) => {
    if (event.target === layer) close();
  });

  const submit = (): void => {
    const branch = input.value.trim();
    if (submitting || branch.length === 0) return;
    submitting = true;
    input.disabled = true;
    cancel.disabled = true;
    error.textContent = '';
    success.hidden = true;
    status.textContent = '正在发布…';
    syncConfirm();

    const done = (result: WorkViewPublishResult): void => {
      if (publishDialogEl !== layer) return;
      submitting = false;
      status.textContent = '';
      if (result.ok) {
        input.disabled = true;
        confirm.remove();
        cancel.remove();
        success.hidden = false;
        success.textContent = `已发布到分支 ${result.branch ?? branch}（${shortCommit(result.commit)}）`;
        const copy = document.createElement('button');
        copy.type = 'button';
        copy.className = 'publish-dialog-btn';
        copy.textContent = '复制分支名';
        const closeButton = document.createElement('button');
        closeButton.type = 'button';
        closeButton.className = 'publish-dialog-btn primary';
        closeButton.textContent = '关闭';
        closeButton.onclick = () => closePublishDialog();
        copy.onclick = () => {
          void navigator.clipboard?.writeText(result.branch ?? branch).then(() => {
            copy.textContent = '已复制';
          }).catch(() => {
            copy.textContent = '复制失败';
          });
        };
        actions.append(copy, closeButton);
        return;
      }

      input.disabled = false;
      cancel.disabled = false;
      error.textContent = describePublishReason(result.reason, result.message);
      syncConfirm();
      input.focus();
      input.select();
    };

    const api = window.sidebarAPI;
    if (!api) {
      done({
        ok: false,
        reason: 'error',
        message: '侧栏通信不可用，请重新打开侧栏。',
        branch: null,
        commit: null,
      });
      return;
    }
    api.publishWorkViewBranch(entry.sessionId, entry.project, branch)
      .then(done)
      .catch((reason: unknown) => {
        done({
          ok: false,
          reason: 'error',
          message: reason instanceof Error ? reason.message : String(reason),
          branch: null,
          commit: null,
        });
      });
  };

  confirm.onclick = submit;
  input.addEventListener('keydown', (event) => {
    if (event.key === 'Enter') submit();
  });

  const onKeyDown = (event: KeyboardEvent): void => {
    if (event.key === 'Escape') close();
  };
  document.addEventListener('keydown', onKeyDown);
  publishDialogCleanup = () => document.removeEventListener('keydown', onKeyDown);
  publishDialogEl = layer;
  document.body.appendChild(layer);
  input.focus();
  input.select();
}

/**
 * 对话项右上角 ⋯ 悬浮菜单：位置贴着触发按钮，与 webview 对话列表共用
 * `positionFloatingMenu()`。
 *
 * 只把「智能命名」从按钮组收编进来，并新增「发布Overlay到分支...」；
 * 重命名 / 删除 / 关闭仍留在原来的按钮位置。发布项不可用时置灰，
 * 原因放在外层 `title` 的 hint 里。菜单展开期间按钮组保持显示、副标题隐藏；
 * 再次点击同一个「更多」由调用方收起菜单。
 */
function showConversationMenu(entry: ConversationMeta, anchor: HTMLElement): void {
  closeConversationMenu();
  const menu = document.createElement('div');
  menu.className = 'conversation-menu';
  const anchorRect = anchor.getBoundingClientRect();
  anchor.closest<HTMLElement>('.item')?.classList.add('menu-open');
  conversationMenuSessionId = entry.sessionId;

  const appendItem = (
    icon: string,
    label: string,
    onClick: () => void,
    hint?: string,
    enabled = true,
  ): HTMLButtonElement => {
    const row = document.createElement('span');
    row.className = 'conversation-menu-hint';
    if (hint) row.title = hint;
    const button = document.createElement('button');
    button.type = 'button';
    button.className = 'conversation-menu-item';
    const iconEl = document.createElement('span');
    iconEl.className = 'conversation-menu-icon';
    iconEl.innerHTML = icon;
    const labelEl = document.createElement('span');
    labelEl.className = 'conversation-menu-label';
    labelEl.textContent = label;
    button.append(iconEl, labelEl);
    button.disabled = !enabled;
    button.onclick = () => {
      if (button.disabled) return;
      closeConversationMenu();
      onClick();
    };
    row.appendChild(button);
    menu.appendChild(row);
    return button;
  };

  const naming = namingSessions.has(entry.sessionId);
  appendItem(
    ICON_SMART_NAME,
    naming ? '智能命名中…' : '智能命名',
    () => smartName(entry.sessionId),
    undefined,
    !naming,
  );

  const publishUnsupported = entry.storage !== 'isolated';
  let readyState: WorkViewPublishState | null = null;
  const publishButton = appendItem(
    ICON_PUBLISH,
    '发布Overlay到分支...',
    () => {
      if (readyState) openPublishDialog(entry, readyState);
    },
    publishUnsupported ? '当前对话不是 Overlay 对话，无法发布。' : '正在检查发布状态…',
    false,
  );
  if (!publishUnsupported) {
    window.sidebarAPI?.getWorkViewPublishState(entry.sessionId, entry.project).then((state: WorkViewPublishState) => {
      if (conversationMenuEl !== menu) return;
      const row = publishButton.parentElement;
      if (state.kind === 'ready') {
        readyState = state;
        publishButton.disabled = false;
        if (row) row.title = '';
      } else {
        publishButton.disabled = true;
        if (row) row.title = state.message || '暂不可发布';
      }
    }).catch((error: unknown) => {
      if (conversationMenuEl !== menu) return;
      console.error('[sidebar] publish state failed:', error);
      const row = publishButton.parentElement;
      if (row) row.title = '会话所属工作区未连接，请先打开该工作区。';
    });
  }

  document.body.appendChild(menu);
  conversationMenuEl = menu;
  // 与 webview 对话列表共用同一份定位：右缘贴住触发按钮，向下留 2px；
  // 底部放不下时翻到按钮上方。
  const menuRect = menu.getBoundingClientRect();
  const position = positionFloatingMenu(
    anchorRect,
    menuRect,
    { width: window.innerWidth, height: window.innerHeight },
  );
  menu.style.left = `${position.left}px`;
  menu.style.top = `${position.top}px`;

  const onMouseDown = (event: MouseEvent): void => {
    const target = event.target as Node;
    if (menu.contains(target)) return;
    // 同一个触发按钮交给 click 处理：菜单已开时再次点击要收起，不能先被
    // 外部点击关掉、再在 click 里重建一次。按 sessionId 查当前 DOM，列表重建
    // 替换过按钮元素也能识别。
    const trigger = (target as HTMLElement).closest<HTMLElement>('[data-action="menu"]');
    if (trigger?.dataset.sessionId === conversationMenuSessionId) return;
    closeConversationMenu();
  };
  const onKeyDown = (event: KeyboardEvent): void => {
    if (event.key === 'Escape') closeConversationMenu();
  };
  const onClose = (): void => closeConversationMenu();
  document.addEventListener('mousedown', onMouseDown);
  document.addEventListener('keydown', onKeyDown);
  window.addEventListener('blur', onClose);
  window.addEventListener('resize', onClose);
  conversationMenuCleanup = () => {
    document.removeEventListener('mousedown', onMouseDown);
    document.removeEventListener('keydown', onKeyDown);
    window.removeEventListener('blur', onClose);
    window.removeEventListener('resize', onClose);
  };
}

/* ── 搜索：标题过滤 / 回车内容搜索 / 清除（specs/070） ── */

/** 活动工作目录的路径（会话缺少 project 时的兜底路由与请求依据） */
function activeWorkspacePath(): string | undefined {
  const state = workspacesState;
  if (!state || !state.active) return undefined;
  return state.workspaces.find((w) => w.id === state.active)?.path;
}

/** 搜索框内容是否可清除：原始输入非空才显示清除按钮 */
function updateSearchClearButton(): void {
  searchClearBtn.hidden = searchInputEl.value.length === 0;
}

/** 结束内容搜索态：取消在途扫描、清空宿主侧关键词高亮（若原先处于内容搜索） */
function leaveContentSearch(): void {
  searchGeneration += 1;
  if (searchMode === 'content') {
    searchMode = 'title';
    window.sidebarAPI?.setContentSearchQuery('');
  }
  contentSearchState = 'idle';
  document.body.classList.remove('searching-content');
}

function clearSearch(focusInput: boolean): void {
  leaveContentSearch();
  searchInputEl.value = '';
  searchQuery = '';
  updateSearchClearButton();
  render();
  if (focusInput) searchInputEl.focus();
}

function describeSearchError(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

/**
 * 回车内容搜索（specs/070 FR-002 / FR-003）：按对话 updatedAt 从近到远逐个请求 Core，
 * 搜到一个就立即追加一个分组；输入 / 清除 / 切目录 / 再次开始都会让代次自增从而取消旧扫描。
 */
async function enterContentSearch(): Promise<void> {
  const api = window.sidebarAPI;
  if (!api || !searchQuery || !conversations) return;
  const generation = ++searchGeneration;
  const query = searchQuery;
  searchMode = 'content';
  contentSearchState = 'running';
  document.body.classList.add('searching-content');
  resetList();
  listEl.innerHTML =
    `<div class="search-scanning" id="searchScanning">` +
      `<span class="mini-spinner" aria-hidden="true"></span>` +
      `<span id="searchScanningText">正在搜索最近的消息…</span>` +
    `</div>` +
    `<div class="search-results" id="searchResults"></div>`;
  const scanningEl = document.getElementById('searchScanning')!;
  const scanningText = document.getElementById('searchScanningText')!;
  const resultsEl = document.getElementById('searchResults')!;
  // 先同步关键词：已打开的对话视图立刻高亮 / 清除旧关键词
  api.setContentSearchQuery(query);

  const ordered = [...conversations].sort(
    (a, b) => (b.updatedAt ?? b.createdAt) - (a.updatedAt ?? a.createdAt),
  );
  const total = ordered.length;
  let scanned = 0;
  let groups = 0;
  let hitsTotal = 0;
  let failed = 0;
  const updateProgress = (): void => {
    footerEl.textContent = `搜索中 ${scanned}/${total} · ${groups} 个对话 · ${hitsTotal} 项命中`;
  };
  updateProgress();

  for (const conv of ordered) {
    if (generation !== searchGeneration) return;
    const project = conv.project || activeWorkspacePath();
    if (!project) {
      scanned += 1;
      failed += 1;
      updateProgress();
      continue;
    }
    let result: ConversationSearchResult;
    try {
      result = await api.searchConversationContent(conv.sessionId, project, query);
    } catch (err) {
      if (generation !== searchGeneration) return;
      // 整体搜索通道失败（Core 不可用 / IPC reject）：中止并显示失败空态，不冒充 0 命中
      contentSearchState = 'failed';
      scanningEl.remove();
      listEl.innerHTML = contentSearchFailedHtml(describeSearchError(err));
      footerEl.textContent = '搜索失败';
      return;
    }
    if (generation !== searchGeneration) return;
    scanned += 1;
    if (!result.ok) {
      failed += 1;
    } else if (result.hits.length > 0) {
      if (groups === 0) {
        // 第一项到达后把扫描提示挪到结果列表底部，表示仍在继续搜索更早的对话
        scanningText.textContent = '继续搜索更早的对话…';
        if (scanningEl.isConnected) listEl.appendChild(scanningEl);
      }
      if (resultsEl.isConnected) {
        const tmp = document.createElement('div');
        tmp.innerHTML = buildContentGroupHtml(conv, result, query, activeSessionId).trim();
        const groupEl = tmp.firstElementChild as HTMLElement | null;
        if (groupEl) {
          const hitEls = groupEl.querySelectorAll<HTMLElement>('.hit');
          result.hits.forEach((hit, index) => {
            const hitEl = hitEls[index];
            if (hitEl) hitTextByElement.set(hitEl, hit.text);
          });
          resultsEl.appendChild(groupEl);
        }
      }
      groups += 1;
      hitsTotal += result.totalHits;
    }
    updateProgress();
  }
  if (generation !== searchGeneration) return;
  contentSearchState = 'done';
  scanningEl.remove();
  if (groups === 0) {
    listEl.innerHTML = contentSearchEmptyHtml(failed);
  }
  footerEl.textContent = failed > 0
    ? `${groups} 个对话 · ${hitsTotal} 项命中 · ${failed} 个对话读取失败`
    : `${groups} 个对话 · ${hitsTotal} 项命中`;
}

function bindListEvents(): void {
  listEl.addEventListener('click', (e) => {
    const target = e.target as HTMLElement;

    // 内容搜索结果：点命中打开对话并定位消息；点分组头只打开对话（specs/070 FR-004）
    const hitEl = target.closest<HTMLElement>('.hit');
    if (hitEl) {
      const sessionId = hitEl.dataset.sessionId;
      const messageId = hitEl.dataset.messageId;
      if (!sessionId || !messageId) return;
      listEl.querySelectorAll('.hit.active').forEach((el) => el.classList.remove('active'));
      hitEl.classList.add('active');
      const entry = conversations?.find((c) => c.sessionId === sessionId);
      const project = entry?.project ?? activeWorkspacePath();
      const hitText = hitTextByElement.get(hitEl) ?? '';
      window.sidebarAPI?.openConversationAtMessage(
        sessionId,
        project,
        messageId,
        searchQuery,
        hitText,
      );
      setActive(sessionId);
      return;
    }
    const groupHeadEl = target.closest<HTMLElement>('.group-head');
    if (groupHeadEl) {
      const sessionId = groupHeadEl.dataset.sessionId;
      if (!sessionId) return;
      const entry = conversations?.find((c) => c.sessionId === sessionId);
      window.sidebarAPI?.openConversation(sessionId, entry?.project ?? activeWorkspacePath());
      setActive(sessionId);
      return;
    }

    // 操作按钮优先：按钮在 .item 内部，处理完直接返回，避免同时触发「打开对话」
    const actionEl = target.closest<HTMLElement>('[data-action]');
    if (actionEl) {
      e.stopPropagation();
      const { action, sessionId } = actionEl.dataset;
      if (!action || !sessionId) return;
      if (action === 'menu') {
        const entry = conversations?.find((c) => c.sessionId === sessionId);
        if (!entry) return;
        if (conversationMenuEl && conversationMenuSessionId === sessionId) {
          closeConversationMenu();
        } else {
          showConversationMenu(entry, actionEl);
        }
      } else if (action === 'rename') startRename(sessionId);
      else if (action === 'smart-name') smartName(sessionId);
      else if (action === 'delete') armDelete(sessionId);
      else if (action === 'close') closeConversation(sessionId);
      else if (action === 'confirm-delete') doDelete(sessionId);
      else if (action === 'cancel-delete') cancelDelete();
      else if (action === 'toggle-sub') toggleSubSession(sessionId);
      return;
    }

    // 点击交互控件时不打开对话
    if (target.closest('.item-actions, .rename-input, .confirm-bar')) return;

    const item = target.closest<HTMLElement>('.item');
    const sessionId = item?.dataset.sessionId;
    if (!item || !sessionId) return;
    // 回传该对话自己的工作目录：主进程据此给聊天视图注入正确的 --workspace=
    const entry = conversations?.find((c) => c.sessionId === sessionId);
    const project = entry?.project;
    window.sidebarAPI?.openConversation(sessionId, project);
    setActive(sessionId);
  });

  listEl.addEventListener('scroll', () => closeConversationMenu(), { passive: true });

  // 重命名输入框：回车提交 / Esc 取消
  listEl.addEventListener('keydown', (e) => {
    const input = (e.target as HTMLElement).closest('.rename-input');
    if (!input) return;
    e.stopPropagation();
    if (e.key === 'Enter') { e.preventDefault(); commitRename(); }
    else if (e.key === 'Escape') { cancelRename(); }
  });
  listEl.addEventListener('input', (e) => {
    const input = (e.target as HTMLElement).closest('.rename-input') as HTMLInputElement | null;
    if (input) renameValue = input.value;
  });
  // blur 不冒泡，用 focusout 代理。render() 重建 / 移动行引起的失焦不算提交：
  // 程序化移除 / 移动已聚焦元素时浏览器会同步派发 focusout 且此刻旧节点仍
  // isConnected（specs/defects/sidebar-rename-interrupted-by-live-push.md）
  listEl.addEventListener('focusout', (e) => {
    if (domRebuilding) return;
    const input = (e.target as HTMLElement).closest('.rename-input') as HTMLInputElement | null;
    if (!input || !input.isConnected) return;
    commitRename();
  });
}

function subscribe(): void {
  if (subscribed || !window.sidebarAPI) return;
  subscribed = true;

  window.sidebarAPI.onConversationsUpdated((list) => {
    conversations = list;
    // 被删除/已不存在的会话清理交互状态
    const ids = new Set(list.map((c) => c.sessionId));
    if (renamingSessionId && !ids.has(renamingSessionId)) renamingSessionId = null;
    if (confirmDeleteId && !ids.has(confirmDeleteId)) confirmDeleteId = null;
    for (const sid of [...namingSessions]) {
      if (!ids.has(sid)) namingSessions.delete(sid);
    }
    syncOverlaySession(overlaySessionOfActive());
    render();
  });
  window.sidebarAPI.onSessionStatesUpdated((states) => {
    sessionStates = normalizeSessionStates(states);
    render();
  });
  window.sidebarAPI.onSessionCompletion((sessionIds) => {
    applySessionCompletion(sessionIds);
  });
  window.sidebarAPI.onSessionLoadedChanged((sessionIds) => {
    // owner 推送：唯一推进「已打开」版本的来源，在途的重取回包据此判为旧快照
    loadedSet.applyPush(sessionIds);
    render();
  });
  window.sidebarAPI.onActiveSessionChanged((sessionId) => {
    setActive(sessionId);
  });
  window.sidebarAPI.onWorkspacesChanged((state) => {
    const next = state ?? { workspaces: [], active: null, recent: [] };
    // 活动工作目录是否变化：决定要不要丢掉旧目录的列表 / 搜索关键字
    const activeChanged = workspacesState?.active !== next.active;
    workspacesState = next;
    // 文件浏览器跟随活动工作目录（root 变化时整树重置，见 setFilesWorkspace）
    setFilesWorkspace(next);
    // 代次 +1：此前发出的 getConversations 回包已属于旧目录，回来时必须丢弃
    listGeneration += 1;
    const generation = listGeneration;
    // 列表按目录重新拉取；loaded 也重拉一次（视图集合的 owner 是 ChatViewManager）。
    //
    // 但 loaded 这份投影**不清空**：切工作目录并不改变「哪些会话视图开着」这个事实，
    // 它与运行时状态同为跨目录的全局快照。清空的代价是制造一个「行在、绿点没」的空窗，
    // 而这期间唯一能把它补回来的只有下面那次重取——推送是「变化时才推」、没有周期性
    // 补推，重取一旦迟到或失败（见 .catch 的日志）绿点就永久缺失
    // （specs/defects/sidebar-loaded-set-overwritten-by-stale-refetch.md）。
    // 同理，重取回包只是「补空档」：发起之后若已有 owner 推送，它就是旧快照，必须丢弃。
    if (activeChanged) {
      // 旧目录的列表不能继续展示（否则切换后一瞬间还能看到/点开上一个目录的对话）；
      // 新目录的列表尚未取到，置回等待态（null）：延时内留白，超过 100ms 显示「加载中」
      conversations = null;
      // 搜索关键字与在途内容扫描属于上一个目录：取消并清空，避免新目录被旧结果 / 旧词污染
      leaveContentSearch();
      searchQuery = '';
      searchInputEl.value = '';
      updateSearchClearButton();
    }
    render();
    window.sidebarAPI?.getConversations()
      .then((list) => {
        if (generation !== listGeneration) return; // 目录已再次变化，丢弃过期回包
        conversations = list;
        syncOverlaySession(overlaySessionOfActive());
        render();
      })
      .catch((err) => console.error('[sidebar] reload conversations failed:', err));
    // 凭据在发起前取：回包只有在「发起之后没有新推送」时才可应用
    const loadedTicket: LoadedRefetchTicket = loadedSet.beginRefetch();
    window.sidebarAPI?.getLoadedSessions()
      .then((ids) => {
        if (generation !== listGeneration) return; // 目录已再次变化，丢弃过期回包
        // 发起后已有 owner 推送：回包是旧快照，丢弃（缺陷修复点）
        if (!loadedSet.applyRefetch(loadedTicket, ids)) return;
        render();
      })
      .catch((err) => console.error('[sidebar] reload loaded sessions failed:', err));
    window.sidebarAPI?.getActiveSession()
      .then((sid) => {
        if (generation !== listGeneration) return;
        setActive(sid);
      })
      .catch(() => undefined);
  });
}

/* ── 侧栏宽度拖拽（US-44） ── */

/**
 * 拖拽手柄：按住沿水平方向拖动改侧栏宽度，松手（final: true）时主进程落盘，
 * 双击恢复默认宽度。宽度事实在主进程（layout 用它摆侧栏 + 聊天区），渲染层只上报
 * 「想要的宽度」，夹取（最小 / 最大 / 不挤掉聊天区）也在主进程做。
 *
 * setPointerCapture 让按住后的 pointermove / pointerup 持续送达手柄——拖出侧栏
 * 视图边界（变宽时越过手柄 / 覆盖到聊天区）也不丢事件；合成事件（e2e）没有活动
 * pointer，capture 会抛错，try/catch 兜住后靠 window 级监听照常工作。
 */
function bindResizeHandle(): void {
  let dragging = false;
  let startPointerX = 0;
  let startWidth = 0;

  const applyMove = (clientX: number, final: boolean): void => {
    if (!dragging) return;
    window.sidebarAPI?.setSidebarWidth(startWidth + (clientX - startPointerX), final);
  };

  resizeHandleEl.addEventListener('pointerdown', (e) => {
    if (e.button !== 0) return;
    dragging = true;
    startPointerX = e.clientX;
    startWidth = window.innerWidth;
    resizeHandleEl.classList.add('dragging');
    document.body.classList.add('sidebar-resizing');
    e.preventDefault();
    try { resizeHandleEl.setPointerCapture(e.pointerId); } catch { /* 合成事件没有活动 pointer */ }
  });
  resizeHandleEl.addEventListener('pointermove', (e) => applyMove(e.clientX, false));
  // move / up 同时挂 window：capture 生效时事件本就送达手柄，两处都收到时
  // dragging 状态保证只应用一次
  window.addEventListener('pointermove', (e) => applyMove(e.clientX, false));
  const endDrag = (e: PointerEvent): void => {
    if (!dragging) return;
    applyMove(e.clientX, true);
    dragging = false;
    resizeHandleEl.classList.remove('dragging');
    document.body.classList.remove('sidebar-resizing');
    try { resizeHandleEl.releasePointerCapture(e.pointerId); } catch { /* 未 capture 过 */ }
  };
  window.addEventListener('pointerup', endDrag);
  window.addEventListener('pointercancel', (e) => {
    // pointercancel（拖拽被系统打断）：保留已拖出的宽度并落盘，与松手同一收尾
    endDrag(e);
  });

  // 双击恢复默认宽度（语义见主进程 SIDEBAR_DEFAULT_WIDTH）
  resizeHandleEl.addEventListener('dblclick', () => {
    window.sidebarAPI?.setSidebarWidth(null, true);
  });
}

// 点击空白处取消重命名/删除确认
document.addEventListener('click', (e) => {
  if ((e.target as HTMLElement).closest('.item')) return;
  if (renamingSessionId || confirmDeleteId) {
    renamingSessionId = null;
    renameValue = '';
    confirmDeleteId = null;
    render();
  }
});

async function init(): Promise<void> {
  if (!window.sidebarAPI) {
    listEl.innerHTML = '<div class="empty">Sidebar API 不可用</div>';
    return;
  }
  bindListEvents();
  bindFilesEvents();
  bindResizeHandle();
  subscribe();

  newChatBtn.addEventListener('click', () => {
    window.sidebarAPI?.newConversation();
  });

  // 搜索框：输入即时按标题过滤当前活动工作目录的对话列表；回车按内容搜索（specs/070）
  searchInputEl.addEventListener('input', () => {
    searchQuery = searchInputEl.value.trim();
    // 修改关键词即取消内容搜索并回到标题过滤；再按回车才重新搜索内容
    leaveContentSearch();
    updateSearchClearButton();
    render();
  });
  searchInputEl.addEventListener('keydown', (e) => {
    // 输入法组字中：回车用于上屏，不触发内容搜索
    if (e.isComposing || e.keyCode === 229) return;
    if (e.key === 'Enter') {
      e.preventDefault();
      if (!searchQuery) return;
      // 搜索中或已成功完成时同词重复回车不重复发起；整体失败后允许重试
      if (searchMode === 'content' && contentSearchState !== 'failed') return;
      void enterContentSearch();
    } else if (e.key === 'Escape') {
      if (!searchInputEl.value && searchMode !== 'content') return;
      e.preventDefault();
      clearSearch(true);
    }
  });
  searchClearBtn.addEventListener('click', () => {
    clearSearch(true);
  });
  // 输入框不在焦点时按 Esc 也能退出当前搜索（打开的自绘菜单 / 重命名输入框优先）
  document.addEventListener('keydown', (e) => {
    if (e.defaultPrevented || e.key !== 'Escape') return;
    if (document.querySelector('.publish-dialog, .conversation-menu, .files-context-menu')) return;
    const target = e.target as HTMLElement | null;
    if (target?.closest('.rename-input, .files-rename-input')) return;
    if (!searchQuery && searchMode !== 'content' && !searchInputEl.value) return;
    clearSearch(true);
  });
  updateSearchClearButton();

  const generation = listGeneration;

  // 工作区状态先取：它是宿主本地事实，不依赖 core。对话列表（getConversations）要等
  // core 连接就绪，远程工作区连不上 / core 启动慢时会一直等；若和它一起 await，
  // 打开集合 / 空态就永远画不出来，侧栏会一直停在「尚未打开工作区」。
  try {
    const workspaces = await window.sidebarAPI.getWorkspaces();
    // 初始化期间用户已切换工作目录（workspaces-changed 已把状态更新并重新拉取）：
    // 这批结果属于旧状态，丢弃，避免覆盖新目录的状态
    if (generation !== listGeneration) return;
    workspacesState = workspaces ?? { workspaces: [], active: null, recent: [] };
    // 文件浏览器跟随活动工作目录（首个工作区状态到达后才显示分区）
    setFilesWorkspace(workspacesState);
    render();
  } catch (err) {
    listEl.innerHTML = `<div class="empty">加载失败: ${escapeHtml(String(err))}</div>`;
    return;
  }

  // 其余数据依赖 core，可能较慢或挂起：工作区 UI 已经渲染，这里失败 / 挂起都不再
  // 影响打开集合的展示。
  try {
    const [list, active, loaded, states, completion] = await Promise.all([
      window.sidebarAPI.getConversations(),
      window.sidebarAPI.getActiveSession(),
      window.sidebarAPI.getLoadedSessions(),
      window.sidebarAPI.getSessionStates(),
      window.sidebarAPI.getSessionCompletion(),
    ]);
    // 初始化期间用户已切换工作目录（workspaces-changed 已把状态更新并重新拉取）：
    // 这批结果属于旧状态，丢弃，避免覆盖新目录的列表
    if (generation !== listGeneration) return;
    conversations = list;
    activeSessionId = active;
    // 播种「已打开」投影：与下面的运行时状态同口径——只有本进程还没收到过 owner 推送时
    // 才用这份首拉快照，否则它可能早于订阅期间的推送、把新事实盖回旧值。
    if (loadedSet.current().size === 0) loadedSet.applyPush(loaded);
    // 播种运行时状态：状态流只在变化时推，若推送早于侧栏就绪（或侧栏刚重载），
    // 不主动拉一次就会永远缺这份快照，流水灯 / 等待标记不亮。
    // 仅在本进程尚无推送时播种，避免晚到的旧快照覆盖订阅期间收到的更新状态。
    if (sessionStates.size === 0) sessionStates = normalizeSessionStates(states);
    // 未读完成集合与列表 / 状态不同：它是全局事实（不随活动目录切换），整体替换
    // 幂等——补上「补武装推送早于订阅（页面加载期）」的空档，离场完成的绿灯不因
    // 加载时序丢失；不必理会代次（applySessionCompletion 保留已有条目的到达时刻）
    applySessionCompletion(completion);
    render();
  } catch (err) {
    // 对话列表拉取失败不覆盖已经渲染好的工作区 UI，只记日志
    console.error('[sidebar] load conversations failed:', err);
  }
}

void init();
