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
// 类型扩展名集合、打开分流与「远程二进制不支持」常量的根在 electron/fileTypes.ts
// （US-42 验收 6）：图标说是文本的，双击就进内置文本窗口，一份事实一个写入点
import {
  classifyFileForOpen,
  FILE_CODE_EXTS,
  FILE_CONFIG_EXTS,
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
import { createLoadedSetTracker, type LoadedRefetchTicket } from '../sidebarLoadedSet.js';
import type { ChangeScope } from '../sidebarDocView.js';
import type {
  WorkViewPublishResult,
  WorkViewPublishState,
} from '../../src/shared/workViewPublish.js';
import { positionFloatingMenu } from '../../src/shared/floatingMenuPosition.js';

interface ConversationMeta {
  sessionId: string;
  title: string;
  updatedAt: number;
  createdAt: number;
  messageCount: number;
  parentSessionId?: string;
  role?: string;
  /** 该对话所属的工作目录（绝对路径）：打开对话时回传主进程，按对话解析工作目录 */
  project?: string;
  /**
   * 会话的文件存储归属（specs/045 FR-001）：`isolated` 的对话改动只落在本对话的
   * 叠加工作视图上，标题前显示隔离图标。缺失即真实工作区（存量会话）。
   */
  storage?: 'workspace' | 'isolated';
}

/** 工作区项（主进程取好目录名下发；id 是稳定身份，path 是展示路径） */
interface WorkspaceTab {
  id: string;
  path: string;
  name: string;
  /** 是否远程工作区 */
  remote: boolean;
}

/** 打开集合 + 活动项（id）+ 最近工作区（与标签页同形态：本地与远程都能点开） */
interface WorkspacesState {
  workspaces: WorkspaceTab[];
  active: string | null;
  recent: WorkspaceTab[];
}

/**
 * 会话运行时状态（core `SessionRuntimeState` 中侧栏消费的字段子集，
 * 见 docs/architecture/events.md 第 2 节）：侧栏只关心忙不忙，不读 abort 按钮用的根事实。
 */
interface SessionRuntimeState {
  sessionId: string;
  /** 会话是否空闲（false = 有活跃查询 / 压缩 / 后台 Bash / 递归子代理） */
  idle: boolean;
  /** 正在等待用户操作（ask user / 权限确认） */
  waiting: boolean;
}

/** 文件树条目（主进程 listDirectory 的产物；与 SSH 层同一份契约一个名字） */
type DirectoryEntry = import('../../src/host/standalone/sshClient').DirectoryEntry;

/** 文件列表回执（判别联合）：失败带 error 文案，成功必带 entries——渲染层不用双重判空 */
type FilesListResult = { ok: true; entries: DirectoryEntry[] } | { ok: false; error: string };

/** 文件操作回执（判别联合）；'cancelled' = 用户在删除确认框点了取消 */
type FilesOpResult = { ok: true } | { ok: false; error: string };

/** 变更清单渲染行（specs/030 FR-003 / specs/041 FR-002；主进程铺平：目录在前、深度已算好、全部层级展开） */
interface DocViewRow {
  name: string;
  /** 相对路径（'/' 分隔） */
  rel: string;
  kind: 'directory' | 'file';
  depth: number;
  /** 仅 git 口径有值（记录口径为 null，渲染层不显示行数） */
  plus: number | null;
  minus: number | null;
  /**
   * 状态字母（specs/055 FR-001）：git 口径的文件行有值，目录行与记录口径为 null
   * （记录口径没有这个事实，见 specs/055 FR-005——它继续用文件类型图标）。
   */
  status: 'A' | 'M' | 'R' | null;
  /** 重命名前的旧路径（仅 `status === 'R'`），行内显示 `旧名 → 新名` 用 */
  oldPath: string | null;
}

/** 变更清单取数回执（判别联合）：失败带 error 文案。
 *
 * `mode === 'not-a-git-workspace'` 是「全部变更」视图在非 git 工作区的显式结果
 * （specs/041 FR-003）：不回落到记录口径，渲染层据此给出提示而不是空列表。 */
type DocListResult =
  | { ok: true; mode: 'git' | 'record'; rows: DocViewRow[] }
  | { ok: false; error: string };

interface SidebarAPI {
  getConversations: () => Promise<ConversationMeta[]>;
  getLoadedSessions: () => Promise<string[]>;
  /** 运行时状态全量快照（初始化 / 重载时拉取播种；推送只在状态变化时发生） */
  getSessionStates: () => Promise<SessionRuntimeState[]>;
  getActiveSession: () => Promise<string | null>;
  getWorkspaces: () => Promise<WorkspacesState>;
  addWorkspaces: (paths?: string[]) => void;
  /** 打开（或激活）工作区；`id` 是下发项里的稳定身份（远程项也能定位） */
  openWorkspace: (id: string) => void;
  activateWorkspace: (path: string) => void;
  closeWorkspace: (path: string) => void;
  openConversation: (sessionId: string, project?: string) => void;
  /** 侧栏 ⋯ 菜单查询发布状态；未打开对话时宿主会先在 Core 后台装载会话。 */
  getWorkViewPublishState: (sessionId: string, project?: string) => Promise<WorkViewPublishState>;
  /** 侧栏分支名弹框确认后直接发布；不打开聊天视图。 */
  publishWorkViewBranch: (
    sessionId: string,
    project: string | undefined,
    branch: string,
  ) => Promise<WorkViewPublishResult>;
  newConversation: () => void;
  deleteConversation: (sessionId: string) => Promise<{ ok: boolean; error?: string }>;
  closeConversation: (sessionId: string) => void;
  renameConversation: (sessionId: string, title: string) => Promise<{ ok: boolean; error?: string }>;
  smartNameConversation: (sessionId: string) => Promise<{ ok: boolean; title?: string; error?: string }>;
  onConversationsUpdated: (cb: (list: ConversationMeta[]) => void) => void;
  onSessionStatesUpdated: (cb: (states: SessionRuntimeState[]) => void) => void;
  getSessionCompletion: () => Promise<string[]>;
  /** 未读完成的会话集合（「任务完成」绿色呼吸；对话成为当前对话后由主进程清除） */
  onSessionCompletion: (cb: (sessionIds: string[]) => void) => void;
  onSessionLoadedChanged: (cb: (sessionIds: string[]) => void) => void;
  onActiveSessionChanged: (cb: (sessionId: string | null) => void) => void;
  onWorkspacesChanged: (cb: (state: WorkspacesState) => void) => void;
  // ── 文件浏览器（US-42 / US-43） ──
  // rel 一律是 '/' 分隔的相对路径（约定格式，见 electron/sidebarFiles.ts）；
  // root 是侧栏工作区项的稳定 id（refKey），主进程按 id 回查打开集合里的工作区引用
  filesList: (workspaceId: string, dir: string) => Promise<FilesListResult>;
  /**
   * 列 Overlay 对话的叠加视图目录（specs/046 FR-002）。
   *
   * 与 `filesList` 分两条通道：视图挂在 Core 私有的挂载命名空间里、宿主读不到，
   * 必须由 Core 列。
   */
  filesListOverlay: (sessionId: string, dir: string) => Promise<FilesListResult>;
  /** 在系统文件资源管理器中定位（只作用于单个条目） */
  filesReveal: (workspaceId: string, relPath: string) => Promise<FilesOpResult>;
  /** 在该目录打开系统命令行（只作用于单个目录；本地工作区专属） */
  filesOpenTerminal: (workspaceId: string, dirRel: string) => Promise<FilesOpResult>;
  /** 复制路径：relative 为 true 时复制相对路径；多项以换行拼接 */
  filesCopyPaths: (workspaceId: string, relPaths: string[], relative: boolean) => Promise<FilesOpResult>;
  /** 删除（移入回收站）：主进程先弹自绘确认框 */
  filesDelete: (workspaceId: string, relPaths: string[]) => Promise<FilesOpResult>;
  /** 双击打开（US-42 验收 6）：主进程按类型分流——文本 / 图片进内置窗口，二进制调系统应用。
   * `source` 是打开来源（specs/040 FR-003）：目录树 / 变更视图 / 工具卡片链接决定初始视图 */
  filesOpen: (workspaceId: string, relPath: string, source: 'tree' | 'changes') => Promise<FilesOpResult>;
  /**
   * 打开 Overlay 对话里的文件（specs/046 FR-003）：内容经 Core 读视图路径，
   * 编辑器标签仍以真实工作区路径标识。
   */
  filesOpenOverlay: (
    workspaceId: string,
    sessionId: string,
    relPath: string,
    source: 'tree' | 'changes',
  ) => Promise<FilesOpResult>;
  /** 变更清单取数（specs/030 FR-003 / FR-004 / specs/041 FR-002）：scope 决定 pathspec */
  filesDocList: (workspaceId: string, scope: 'doc' | 'all') => Promise<DocListResult>;
  /**
   * Overlay 对话的变更清单（specs/047 FR-001）：取数由 Core 在叠加视图里跑 git。
   * 与 `filesDocList` 分两条通道——取数来源是两条不同的事实。
   */
  filesDocListOverlay: (sessionId: string, scope: 'doc' | 'all') => Promise<DocListResult>;
  /**
   * 文件浏览器模式上报（specs/041 FR-001 / specs/047 FR-003）：主进程据此挂 / 摘 git 哨兵。
   *
   * `overlaySessionId` 一并上报——Overlay 对话的 HEAD 在视图里，磁盘 `.git` 的哨兵对它
   * 没有意义（挂上也只会在别处 commit 时白白重取一次）。
   */
  filesModeWatch: (
    workspaceId: string,
    mode: 'tree' | 'doc' | 'changes',
    overlaySessionId: string | null,
  ) => void;
  /** 主进程推送的失效信号（specs/030 / specs/041：Write 新建 → 树重读、git 哨兵 → 变更清单重取） */
  onFilesInvalidated: (cb: (payload: { workspaceId: string; reasons: string[] }) => void) => void;
  // ── 侧栏宽度（US-44） ──
  /** 拖拽手柄改宽度；width 为 null 恢复默认。final 为 true 时主进程把值落盘 */
  setSidebarWidth: (width: number | null, final: boolean) => void;
}

declare global {
  interface Window {
    sidebarAPI?: SidebarAPI;
  }
}

const listEl = document.getElementById('list')!;
const footerEl = document.getElementById('footer')!;
const newChatBtn = document.getElementById('newChat') as HTMLButtonElement;
const searchInputEl = document.getElementById('searchInput') as HTMLInputElement;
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
/** 搜索框内容：按标题过滤当前活动工作目录的对话列表 */
let searchQuery = '';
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

function escapeHtml(s: string): string {
  // 引号也要转义：标题会写进重命名输入框的 value="..." 属性
  return s
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;');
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
 *   - 顺序变化用 insertBefore 移动，已删除的项单独移除。
 */
function render(): void {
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

  // 搜索框按标题过滤当前活动工作目录的对话列表
  const filtered = searchQuery
    ? list.filter((c) => (c.title || '').toLowerCase().includes(searchQuery))
    : list;

  if (!filtered.length) {
    resetList();
    listEl.innerHTML = searchQuery
      ? '<div class="empty">没有匹配的对话</div>'
      : '<div class="empty">暂无对话</div>';
    footerEl.textContent = '';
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
    if (el !== anchor) listEl.insertBefore(el, anchor);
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

  // 重命名输入框：元素被重建后恢复焦点（不覆盖用户已输入的内容）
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
    : `<div class="title">${subTagHtml}${isolatedTagHtml}${escapeHtml(title)}${isNaming ? ' <span class="naming-hint">智能命名中…</span>' : ''}</div>`;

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
  listEl.querySelectorAll<HTMLElement>('.item').forEach((el) => {
    el.classList.toggle('active', el.dataset.sessionId === sessionId);
  });
  syncOverlaySession();
}

/**
 * 把活动对话的归属同步到文件浏览器状态（specs/046 FR-005）。
 *
 * 唯一的重算点：`setActive` 与列表回包都调它，别处不再各自推导。归属变化时清空该工作区
 * 的树缓存并 `generation += 1`——两条来源的同一路径内容不同，复用缓存会把磁盘内容
 * 显示成 overlay 内容（反之亦然）。在途回包靠代次作废。
 */
function syncOverlaySession(): void {
  if (activeFilesId === null) return;
  const files = filesStateByWorkspace.get(activeFilesId);
  if (!files) return;
  // 归属来自列表里活动对话那一条的 storage（侧栏已消费该字段）
  const active = conversations?.find((c) => c.sessionId === activeSessionId);
  const next = active?.storage === 'isolated' ? active.sessionId : null;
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
  submodule: '当前仓库包含子模块，无法发布。',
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

function bindListEvents(): void {
  listEl.addEventListener('click', (e) => {
    const target = e.target as HTMLElement;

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
  // blur 不冒泡，用 focusout 代理；元素已被移除时忽略（避免重建触发误提交）
  listEl.addEventListener('focusout', (e) => {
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
    syncOverlaySession();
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
      // 搜索关键字属于上一个目录：清空，避免新目录被旧关键字过滤成空列表
      searchQuery = '';
      searchInputEl.value = '';
    }
    render();
    window.sidebarAPI?.getConversations()
      .then((list) => {
        if (generation !== listGeneration) return; // 目录已再次变化，丢弃过期回包
        conversations = list;
        syncOverlaySession();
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
 */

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
  if (FILE_CODE_EXTS.has(ext)) return { cls: 'ficon-code', svg: FICON_FILE_CODE };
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
  // 重命名行不显示增删行数：这一条的主要事实是路径变了（specs/055 FR-003）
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
function setFilesWorkspace(state: WorkspacesState | null): void {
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
  // （syncOverlaySession 清缓存后自己会重读，这里不重复发请求）
  syncOverlaySession();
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

function bindFilesEvents(): void {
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

  // 搜索框：按标题过滤当前活动工作目录的对话列表（即时过滤）
  searchInputEl.addEventListener('input', () => {
    searchQuery = searchInputEl.value.trim().toLowerCase();
    render();
  });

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
