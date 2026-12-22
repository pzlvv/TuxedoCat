/**
 * 侧栏渲染层（electron/sidebar/main.ts 与其子模块）共用的类型：主进程经
 * `sidebarAPI` 下发的载荷形态。`Window.sidebarAPI` 的全局扩展也在这里，
 * 与 `SidebarAPI` 本身同处一文件。
 */

import type {
  WorkViewPublishResult,
  WorkViewPublishState,
} from '../../src/shared/workViewPublish.js';
import type { ConversationSearchResult } from '../../src/shared/conversationSearch.js';

export interface ConversationMeta {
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
export interface WorkspaceTab {
  id: string;
  path: string;
  name: string;
  /** 是否远程工作区 */
  remote: boolean;
}

/** 打开集合 + 活动项（id）+ 最近工作区（与标签页同形态：本地与远程都能点开） */
export interface WorkspacesState {
  workspaces: WorkspaceTab[];
  active: string | null;
  recent: WorkspaceTab[];
}

/**
 * 会话运行时状态（core `SessionRuntimeState` 中侧栏消费的字段子集，
 * 见 docs/architecture/events.md 第 2 节）：侧栏只关心忙不忙，不读 abort 按钮用的根事实。
 */
export interface SessionRuntimeState {
  sessionId: string;
  /** 会话是否空闲（false = 有活跃查询 / 压缩 / 后台 Bash / 递归子代理） */
  idle: boolean;
  /** 正在等待用户操作（ask user / 权限确认） */
  waiting: boolean;
}

/** 文件树条目（主进程 listDirectory 的产物；与 SSH 层同一份契约一个名字） */
export type DirectoryEntry = import('../../src/host/standalone/sshClient').DirectoryEntry;

/** 文件列表回执（判别联合）：失败带 error 文案，成功必带 entries——渲染层不用双重判空 */
export type FilesListResult = { ok: true; entries: DirectoryEntry[] } | { ok: false; error: string };

/** 文件操作回执（判别联合）；'cancelled' = 用户在删除确认框点了取消 */
export type FilesOpResult = { ok: true } | { ok: false; error: string };

/** 变更清单渲染行（specs/030 FR-003 / specs/041 FR-002；主进程铺平：目录在前、深度已算好、全部层级展开） */
export interface DocViewRow {
  name: string;
  /** 相对路径（'/' 分隔） */
  rel: string;
  kind: 'directory' | 'file';
  depth: number;
  /** 仅 git 口径且非二进制条目有值（记录口径与二进制条目为 null，渲染层不显示行数） */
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
export type DocListResult =
  | { ok: true; mode: 'git' | 'record'; rows: DocViewRow[] }
  | { ok: false; error: string };

export interface SidebarAPI {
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
  /**
   * 单会话正文内容搜索（specs/070 FR-002 / FR-003）。
   *
   * 侧栏按对话 `updatedAt` 倒序逐个会话调用，搜到一个就追加一个；`project` 是会话所属
   * 工作目录（本地 / 远程的路由与 Core 读盘依据）。
   */
  searchConversationContent: (
    sessionId: string,
    project: string,
    query: string,
  ) => Promise<ConversationSearchResult>;
  /**
   * 同步侧栏内容搜索关键词（specs/070 FR-004 / FR-005）：非空 = 内容搜索激活，宿主把
   * 关键词高亮下发给已打开的对话视图；空串 = 退出内容搜索，清除对话区高亮。
   */
  setContentSearchQuery: (query: string) => void;
  /**
   * 打开对话并定位到指定消息（specs/070 FR-004）：会话尚未装载时等装载完成后滚动定位；
   * `query` 为当前内容搜索关键词，随定位消息一并下发正文高亮；`messageText` 是命中正文
   * 块全文（实时流式 assistant 消息还没有 JSONL uuid 时，webview 用它兜底匹配节点）。
   */
  openConversationAtMessage: (
    sessionId: string,
    project: string | undefined,
    messageUuid: string,
    query: string,
    messageText: string,
  ) => void;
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
