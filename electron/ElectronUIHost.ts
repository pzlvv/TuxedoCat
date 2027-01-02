/**
 * ElectronUIHost - Electron 侧的对话 webview 宿主能力实现（implements UIHost）
 *
 * 由原 ElectronUI 的宿主部分（sendToRenderer / 预览窗口 / 对话框）整体迁入。
 *
 * 本文件允许 import electron（宿主实现层是唯一允许 import 宿主 API 的地方）。
 */

import type { BrowserWindow, WebContents, WebContentsView } from 'electron';
import { app, ipcMain, nativeTheme, dialog, screen, BrowserWindow as BrowserWindowCtor } from 'electron';
import * as path from 'path';
import * as fs from 'fs';
import { randomUUID } from 'crypto';
import type { ChatViewManager } from './ChatViewManager.js';
import type { UIHost, WorkspaceChange } from '../src/host/UIHost.js';
import type { CoreEvent } from '../src/shared/AssistantEventBus.js';
import { WebviewViewHandle } from '../src/host/UIHost.js';
import { findWorkspaceRefByKey, workspaceRefKey, type WorkspaceEndpoint, type WorkspaceRef } from '../src/host/workspaceRef.js';
import { posixRelWithinRoot, resolveRemoteFileWorkspace } from '../src/host/remoteFileResolve.js';
import type { MountProxyTarget } from '../src/host/mountProxyInstall.js';
import { ConversationSwitchLock } from '../src/host/conversationSwitchLock.js';
import {
  bundledProxyPathFor,
  isLocalMountProxyInstalled,
  resolveTarget,
} from '../src/host/mountProxyTarget.js';
import {
  coreBinaryCandidates,
  coreDeployDirPath,
  corePlatformDir,
  readCoreFingerprint,
  resolveCoreBinary,
} from '../src/host/standalone/coreBinary.js';
import { getSessionWorkspace } from '../src/shared/history/Config.js';
import { parseToolMutation, resolveToolWorkspace } from './toolResultSideEffects.js';
import type { WebviewMessage } from '../src/host/webviewMessages.js';
import { getMermaidErrorHtml, getMermaidPreviewHtml } from '../src/host/mermaidHtml.js';
import { getMarkdownPreviewBodyHtml } from '../src/host/markdownHtml.js';
import { PRODUCT_NAME, CORE_MOUNT_PROXY_NAME, CORE_RESOURCE_DIR } from '../src/config/project.js';
import { isImageFile } from '../src/host/imageFiles.js';
import { fileLogger } from '../src/shared/Logger.js';
import { writeSettingsJson } from '../src/host/settingsFile.js';
import { requestWorkViewFileDiff, watchWorkspaceFile, unwatchWorkspaceFile } from '../src/host/coreFacts.js';
import { viewerWindowWebPreferences } from './viewerWindowPrefs.js';
import { tt } from '../src/host/i18n.js';
import { imageMimeFor, classifyFileForOpen } from './fileTypes.js';
import { remoteFileReaderFor, sharedClientFor } from './sidebarFilesRemote.js';
import {
  MARKDOWN_BODY_MAX_WIDTH_CM,
  markdownBodyMaxWidthPx,
  pickMonitorPhysicalWidthCm,
  queryMonitorPhysicalSizes,
  type MonitorPhysicalSize,
} from './displayMetrics.js';
import { connectionReadyFileInvalidation } from './connectionReadySidebar.js';
import { localGitRunner } from './sidebarDocView.js';
import { fileContentRunner, localFileContentRunner, readGitFileFacts } from './gitFileContent.js';
import { createRemoteGitRunner } from './remoteGitRunner.js';
import { buildDiffResult } from './monacoDiff.js';
import {
  lineTargetForLink,
  openOverlayWorkspaceFile,
  openSourceForLink,
  resolveInitialView,
  type DiffSource,
  type InitialView,
  type OpenSource,
} from './fileOpen.js';
import type { LineTarget } from './monaco/lineTarget.js';
import {
  resolveOverlayOpenTarget,
  type OverlayOpenTarget,
} from '../src/host/overlayOpenResolve.js';
import { DocSentinelManager } from './sidebarDocWatch.js';
import { createLocalFileWatcher } from './localFileWatch.js';
import {
  ViewerWatchController,
  type ViewerContent,
  type ViewerKind,
  type ViewerMarker,
  type ViewerWatchTarget,
} from './viewerWatch.js';
import { guardViewNavigation } from './viewNavigation.js';
import { readWorkspaceState, writeWorkspaceState } from './workspaceStateStore.js';
import {
  loadSlotRect,
  planViewerSlotBounds,
  saveSlotRect,
  trackWindowRect,
  type RectStateStore,
  type SlotBounds,
} from './viewerWindowRect.js';

/** 项目根目录（dist-electron 的上一级，与 main.ts 的 APP_ROOT 一致） */
const APP_ROOT = path.resolve(__dirname, '..');

/** workspace-state 读写口（viewerWindowRect 纯函数模块的注入点） */
const rectStateStore: RectStateStore = {
  readState: readWorkspaceState,
  writeState: writeWorkspaceState,
};

/** 本地图片 → data URL（图片查看器窗口统一吃 data URL：本地 / 远程同一渲染路径） */
async function readImageAsDataUrl(filePath: string, log: (line: string) => void): Promise<string> {
  try {
    const bytes = await fs.promises.readFile(filePath);
    return `data:${imageMimeFor(filePath)};base64,${bytes.toString('base64')}`;
  } catch (err) {
    log(`Failed to read image for preview: ${filePath} (${err})`);
    // 读不出内容时回一个 1x1 透明像素，窗口仍可打开并显示缩放角标（不静默吞错）
    return 'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==';
  }
}

export class ElectronUIHost implements UIHost {
  private mainWindow: BrowserWindow | undefined;
  private sidebarView: WebContentsView | undefined;
  private chatViews: ChatViewManager | undefined;
  /** 当前工作区引用（由 main 进程设置，用户通过菜单 / 标签页选择） */
  private workspaceRef: WorkspaceRef | undefined;
  /**
   * 工作区事实来源（main 进程注入）。
   *
   * Electron 是多工作区宿主：打开集合 / 活动项由 main 维护，Client 经本契约
   * 取得引用并订阅变化。未注入时退回 `workspaceRef`（单工作区语义）。
   */
  private workspaceSource: {
    getOpenWorkspaceRefs: () => readonly WorkspaceRef[];
    getActiveWorkspaceRef: () => WorkspaceRef | undefined;
    subscribe: (listener: (change: WorkspaceChange) => void) => () => void;
  } | null = null;
  /** 会话 → 工作区根的查询（main 进程注入；main.ts `sessionWorkspaces` 索引的投影） */
  private sessionWorkspaceLookup: ((sessionId: string) => string | null) | null = null;
  /**
   * 会话 → 文件存储归属的查询（main 进程注入；Core 的 `meta.json` 经
   * `ConversationManager` 分发后的投影）。未注入按 `workspace`。
   */
  private sessionStorageLookup: ((sessionId: string) => 'workspace' | 'isolated') | null = null;
  /**
   * 锁着对话切换的视图（specs/059 FR-007）：部署确认框打开、或一次提交还没拿到裁决时，
   * 该视图上报 `conversationSwitchLockChanged{locked:true}`，收尾时清除。
   *
   * 判据在纯模块 `ConversationSwitchLock` 里（可单测）：按视图的 `WebContents` 对象本身
   * 做键，一个视图弹着确认框不该锁住其它标签页里的正常操作。不持久化——锁的生命周期
   * 只有一次提交。
   */
  private readonly conversationSwitchLock = new ConversationSwitchLock();
  /** 复用的 Mermaid 预览窗口（与 VSCodeUIHost 的单面板语义一致） */
  private mermaidWindow: BrowserWindowCtor | undefined;
  /**
   * 查看器窗口名额的当前占用者（Monaco / 图片 / Markdown 共用；specs/016 FR-002）。
   * 新的打开请求先顶替它（销毁重建，继承其矩形），桌面同时至多一个查看器窗口；
   * Mermaid 预览与 Spin 设计器不占该名额。
   */
  private viewerWindow: BrowserWindowCtor | undefined;
  /** 当前查看器窗口的文件监听控制器（specs/018）；与查看器名额同生命周期 */
  private viewerWatch: ViewerWatchController | undefined;
  /** Markdown 预览窗口的 webContents（窗口控制 IPC 的发送方校验基准；closed 时清除） */
  private markdownPreviewSender: WebContents | undefined;
  /** `markdown-window-control` 监听是否已注册（每宿主一次） */
  private markdownControlsRegistered = false;
  /** 显示器物理尺寸查询缓存（WMI 查询约 2s；硬件变化后下次启动重新取） */
  private monitorPhysicalSizes: Promise<MonitorPhysicalSize[]> | undefined;

  /** 内部日志实现（console 前缀 + 落盘：宿主诊断不进日志文件就查不到问题） */
  private writeLog(...args: unknown[]): void {
    const line = args.map(a => String(a)).join(' ');
    console.log(`[ElectronUIHost] ${line}`);
    // fileLogger 只落盘、不回推 UI，避免 logger → emitToUi → 本出口 的自环
    fileLogger.info('host', line);
  }

  // ===================== bootstrap 专用接线（不属于 UIHost）=====================

  setMainWindow(win: BrowserWindow): void {
    this.mainWindow = win;
  }

  setSidebarView(view: WebContentsView): void {
    this.sidebarView = view;
  }

  /** 会话 → 工作区根查询接线（specs/030 FR-001：toolResult 相对路径的展开基准） */
  setSessionWorkspaceLookup(lookup: (sessionId: string) => string | null): void {
    this.sessionWorkspaceLookup = lookup;
  }

  /**
   * 会话 → 文件存储归属查询接线（specs/045 FR-001）。
   *
   * 事实的 owner 是 Core（`meta.json` 的 `storage`，见
   * `docs/core/conversation-work-view.md` 第 2 节）：main 进程只把
   * `ConversationManager` 已分发到的那份列表投影进来，本类不缓存、不重算。
   * 缺省（未注入 / 列表里没有该会话）按 `workspace` 处理——存量会话口径。
   */
  setSessionStorageLookup(lookup: (sessionId: string) => 'workspace' | 'isolated'): void {
    this.sessionStorageLookup = lookup;
  }

  /**
   * 该会话的文件存储归属（specs/052 FR-001）。
   *
   * 与 `setSessionStorageLookup` 是同一条事实的两面：注入方给查询口，本类只转发结果。
   * 缺省按 `workspace`——未注入或列表里还没有该会话时，不把普通对话当 Overlay 拦下。
   */
  sessionStorageOf(sessionId: string): 'workspace' | 'isolated' {
    return this.sessionStorageLookup?.(sessionId) ?? 'workspace';
  }

  /**
   * 对话切换锁（specs/059 FR-007）：落到主进程的动作入口上。
   *
   * Electron 每个对话一个视图，确认框的遮罩只盖住当前视图，标签页与原生侧栏在视图之外。
   * 这里把「锁着的是哪个视图」记进 `ConversationSwitchLock`（按 `sender` 的真实句柄过滤），
   * 主进程的 `openConversation` / `sidebar:*` / 标签页切换入口据此早返回。
   *
   * `sender` 为 `null`（宿主主动推送路径）时**不记锁**：锁只能由某个视图发起，没有来源
   * 就是接线错误，猜一个视图去锁会误伤其它标签页。
   */
  setConversationSwitchLock(sender: WebviewViewHandle | null, locked: boolean, reason: string): void {
    if (!sender) {
      this.log('[ElectronUIHost] 忽略无来源视图的对话切换锁上报（锁必须指明是哪个视图）');
      return;
    }
    this.conversationSwitchLock.set(sender.view as object, locked);
    this.log(`[ElectronUIHost] 对话切换锁 → ${locked ? '上锁' : '解锁'}（${reason}）`);
  }

  /**
   * 该视图是否锁着（主进程的对话切换入口用它早返回）。
   *
   * `sender` 为 `null` 时按「未锁」处理：宿主主动推送路径没有来源视图，不能凭它锁任何人。
   */
  isConversationSwitchLocked(sender: WebviewViewHandle | null): boolean {
    return this.conversationSwitchLock.isLocked((sender?.view as object | undefined) ?? null);
  }

  setChatViewManager(m: ChatViewManager): void {
    this.chatViews = m;
    // 预热视图被切到前台：宿主组装并直发 activatePrewarmedView
    // （视图管理器不直连 webContents.send，投递统一走 UIHost 传输成员）
    m.onActivatePrewarmedView = (view) => {
      this.sendToWebviewView(new WebviewViewHandle(view.webContents), {
        type: 'activatePrewarmedView',
      });
    };
  }

  /**
   * bootstrap 接线：把来源视图对象包成对话视图句柄（不属于 UIHost 契约）。
   * 句柄由 `sendToWebviewView` 解包回 `WebContents` 后直发。
   */
  webviewHandleFor(source: WebContents): WebviewViewHandle {
    return new WebviewViewHandle(source);
  }

  /**
   * 更新当前工作目录（标签页切换 / 关闭活动项后的移交 / 新增目录）。
   *
   * 只更新 `getWorkspacePath()` 的返回值：会话的工作目录由宿主在会话被 core
   * 解析目录之前按来源视图登记（见 main 的 registerCoreSessionWorkspace）。
   */
  setWorkspacePath(ref: WorkspaceRef | undefined): void {
    if (this.workspaceRef === ref) return;
    this.workspaceRef = ref;
  }

  /**
   * 注入工作区事实来源（main 进程的打开集合 / 活动项 / 变化订阅）。
   *
   * 必须在 `bootstrapCore` 之前调用：Client 按打开集合建立 Connection。
   */
  setWorkspaceSource(source: {
    getOpenWorkspaceRefs: () => readonly WorkspaceRef[];
    getActiveWorkspaceRef: () => WorkspaceRef | undefined;
    subscribe: (listener: (change: WorkspaceChange) => void) => () => void;
  }): void {
    this.workspaceSource = source;
  }

  /** 推送消息到渲染进程：优先按 sessionId 路由到对应聊天视图，否则发给当前活动视图 */
  private sendToRenderer(message: Record<string, unknown>): void {
    const sessionId = message.sessionId as string | undefined;
    if (sessionId && this.chatViews?.sendTo(sessionId, message)) {
      return;
    }
    this.chatViews?.sendToActive(message);
  }

  // ===================== UIHost 实现 =====================

  sendToWebview(message: WebviewMessage): void {
    this.sendToRenderer(message as unknown as Record<string, unknown>);
  }

  /** 广播到所有已打开的聊天视图（含隐藏对话视图与后台预热视图） */
  broadcastToWebviews(message: WebviewMessage): void {
    this.chatViews?.broadcast(message);
  }

  /** 直发某个对话视图（句柄包裹该视图的 `WebContents`） */
  sendToWebviewView(view: WebviewViewHandle, message: WebviewMessage): void {
    const source = view.view as WebContents | undefined;
    if (source && !source.isDestroyed()) {
      source.send('webview-message', message);
    }
  }

  /** 下发主题：指定视图则直发，否则广播到所有对话视图 */
  onThemeChanged(view: WebviewViewHandle | null): void {
    const message: WebviewMessage = {
      type: 'setTheme',
      theme: this.isDarkTheme() ? 'dark' : 'light',
    };
    if (view) {
      this.sendToWebviewView(view, message);
      return;
    }
    this.broadcastToWebviews(message);
  }

  log(...args: unknown[]): void {
    this.writeLog(...args);
  }

  /** 当前工作区的 core 侧路径（本地路径 / 远程路径；未打开返回 undefined） */
  getWorkspacePath(): string | undefined {
    return this.getWorkspaceRef()?.path;
  }

  /** 当前工作区引用（本地 / 远程同构） */
  getWorkspaceRef(): WorkspaceRef | undefined {
    return this.workspaceSource?.getActiveWorkspaceRef() ?? this.workspaceRef;
  }

  /** 当前打开的工作区集合（按打开顺序；main 进程维护） */
  getOpenWorkspaceRefs(): readonly WorkspaceRef[] {
    return this.workspaceSource?.getOpenWorkspaceRefs() ?? [];
  }

  /**
   * 视图所属工作区引用（specs/023 FR-007）：按聊天视图登记的归属解析，
   * 解析不出时退回活动工作区。
   *
   * 视图登记的是工作区 **id**（`workspaceRefKey`），不是路径：远程同路径不同主机的
   * 两个工作区是两个身份，按路径比较会命中错的那个（或一个都不命中而退回活动工作区，
   * 让视图的请求落到别的标签页 Core 上——`specs/defects/prewarm-view-capability-query-hits-wrong-core.md`）。
   */
  getWorkspaceRefForView(view: WebviewViewHandle | null): WorkspaceRef | undefined {
    if (!view) return this.getWorkspaceRef();
    const webContents = view.view as WebContents;
    const id = this.chatViews?.getWorkspaceForWebContents(webContents);
    if (!id) return this.getWorkspaceRef();
    return findWorkspaceRefByKey(this.getOpenWorkspaceRefs(), id) ?? this.getWorkspaceRef();
  }

  /** 订阅工作区打开 / 关闭 / 激活（main 进程经 setWorkspaceSource 注入） */
  onWorkspaceChanged(listener: (change: WorkspaceChange) => void): () => void {
    return this.workspaceSource?.subscribe(listener) ?? (() => undefined);
  }

  /**
   * 本地绝对路径 → 变更视图的取数上下文（specs/040 FR-003 / FR-004）。
   *
   * `dir` + `base` 组成调用方已知的路径片段；工作区根取打开集合里能覆盖该路径的那一个
   * （`rel` 在工作区内的相对路径），非 git 工作区 / 不在任何打开工作区里返回 `null`
   * ——调用方据此把变更按钮置灰（AC-9）。
   */
  private async localGitFile(
    dir: string,
    base: string,
  ): Promise<{ root: string; rel: string; hasHead: boolean } | null> {
    const abs = path.join(dir, base);
    const ref = this.getOpenWorkspaceRefs().find((candidate) => {
      if (candidate.endpoint !== null) return false;
      const rel = path.relative(candidate.path, abs);
      return rel !== '' && !rel.startsWith('..') && !path.isAbsolute(rel);
    });
    if (!ref) return null;
    const rel = path.relative(ref.path, abs).split(path.sep).join('/');
    try {
      const facts = await readGitFileFacts(localGitRunner(ref.path), rel);
      return facts.inGit ? { root: ref.path, rel, hasHead: facts.hasHeadVersion } : null;
    } catch (err) {
      this.log(`git file context failed (${abs}):`, err);
      return null;
    }
  }

  /**
   * 远端绝对路径 → 变更视图的取数上下文（specs/040 FR-003 / FR-004）。
   *
   * 与 `localGitFile` 同一套判定，只是 git 走 SSH exec（与变更清单、侧栏双击同一份
   * `createRemoteGitRunner`）。`rel` 由 `posixRelWithinRoot` 换算：卡片链接给的绝对路径
   * 可能落在工作区外（`resolveRemoteFileWorkspace` 的来源视图兜底），那种情况没有 git
   * 上下文，返回 `null` 让调用方置灰。
   *
   * 非 git 工作区 / 工作区外路径返回 `null`；探不动（断链 / 超时）同样返回 `null`——
   * 链接仍要能打开，内容侧另有一次 SFTP 读会如实报错。
   */
  private async remoteGitFile(
    endpoint: WorkspaceEndpoint,
    workspacePath: string,
    abs: string,
  ): Promise<{ root: string; rel: string; hasHead: boolean } | null> {
    const root = workspacePath.replace(/\/+$/, '');
    const rel = posixRelWithinRoot(root, abs);
    if (rel === null) return null;
    try {
      const client = await sharedClientFor(endpoint, (...args) => this.writeLog(...args));
      const facts = await readGitFileFacts(createRemoteGitRunner(client, root, null), rel);
      return facts.inGit ? { root, rel, hasHead: facts.hasHeadVersion } : null;
    } catch (err) {
      this.writeLog(`remote git file context failed (${abs}):`, err);
      return null;
    }
  }

  isDarkTheme(): boolean {
    return nativeTheme.shouldUseDarkColors;
  }

  getLocale(): string {
    // 与 VS Code 的 vscode.env.language 对齐：返回原始 BCP-47 标签（如 zh-CN / en-US），
    // 不做归一化。消费方（getSpinDesignHtml）按 startsWith('zh') 判断是否中文。
    return app.getLocale();
  }

  async openFile(
    filePath: string,
    target: import('../src/host/UIHost.js').LineSelection | null,
    view: import('../src/host/UIHost.js').WebviewViewHandle | null,
    linkSource: import('../src/host/webviewMessages.js').OpenFileLinkSource,
  ): Promise<void> {
    // 链接来源 → 打开来源 + 行目标（specs/066 FR-001 ～ FR-004）：来源映射与是否选中
    // 只在纯函数里判一次，本地 / 远端 / Overlay 三条分支共用。
    const source = openSourceForLink(linkSource);
    const lineTarget = lineTargetForLink(linkSource, target);
    // Overlay 对话的文件链接（Read / Write / Edit 卡片）：内容在 Core 私有的挂载
    // 命名空间里，磁盘上没有（对话内新建）或还是旧版（对话内改过）——按该会话的视图取数。
    // 归属从**来源视图**反查（`meta.json` 的 `storage` 是 Core 的事实），契约签名不变
    // （`specs/defects/overlay-edit-and-card-links-read-real-disk.md`）。
    const overlay = this.overlayOpenTarget(filePath, view);
    if (overlay) {
      await this.openOverlayFile(overlay.sessionId, overlay.root, overlay.rel, source, lineTarget);
      return;
    }
    // 远程工作区的文件链接（Read 工具卡片等）：路径是远端机上的 POSIX 绝对路径，
    // 本地盘读不到（ENOENT → 空编辑器）——机器归属由来源视图所属工作区决定
    // （specs/defects/remote-open-file-outside-workspace.md、
    // specs/defects/multi-ssh-read-link-resolves-wrong-workspace-host.md）：同机的
    // 已打开工作区按前缀匹配挑工作区根（活动项优先），工作区外路径用来源工作区
    // 自身 root，再经 SFTP 读出内容进与本地同一套内置窗口。无来源视图不做活动工作区
    // 兜底：机器归属无法判定，侧栏 openLocalFile 等本地调用点不能被误判成远程
    const viewRef = view ? this.getWorkspaceRefForView(view) : undefined;
    const remote = resolveRemoteFileWorkspace(filePath, this.openRemoteRefsByActivity(), viewRef);
    if (remote) {
      await this.openRemoteFile(remote.ref.endpoint, remote.ref.path, remote.abs, source, lineTarget);
      return;
    }
    // 图片用内置图片查看器打开，避免 Monaco 按 utf-8 读取显示乱码
    if (isImageFile(filePath)) {
      await this.openImagePreviewWindow({
        title: path.basename(filePath),
        dataUrl: await readImageAsDataUrl(filePath, this.log.bind(this)),
        watchTarget: { kind: 'local', filePath },
      });
      return;
    }
    // Markdown 链接与侧栏双击同一预览窗口（US-38 验收 1）：全文 / 变更 / 渲染三态；
    // 带行目标（Read 行区间 / Edit 编辑行）时预览窗口初始落全文档并定位
    if (classifyFileForOpen(path.basename(filePath)) === 'markdown') {
      let content = '';
      let readable = true;
      try {
        content = await fs.promises.readFile(filePath, 'utf-8');
      } catch (err: any) {
        // 读不到也保持「点击有响应」：与 Monaco 的 ENOENT 开空窗口对齐
        readable = false;
        this.log(`Failed to open markdown file ${filePath}: ${err}`);
      }
      // 初始视图按链接来源决定（specs/066 FR-001）：Read 恒全文，Edit / 其它非新增落变更；
      // 读不到时不做行定位（specs/066 边界：兜底窗口不定位）
      const gitFile = await this.localGitFile(path.dirname(filePath), path.basename(filePath));
      await this.openMarkdownPreviewWindow({
        title: path.basename(filePath),
        content,
        watchTarget: { kind: 'local', filePath },
        lineTarget: readable ? lineTarget : null,
        initialView: gitFile ? resolveInitialView(source, !gitFile.hasHead) : 'full',
        diffSource: gitFile ? { kind: 'local', root: gitFile.root, rel: gitFile.rel } : null,
        canDiff: gitFile !== null,
      });
      return;
    }
    // Monaco 编辑器窗口打开文件并定位到行（初始视图同样按来源决定，specs/066 FR-001）
    const gitFile = await this.localGitFile(path.dirname(filePath), path.basename(filePath));
    await this.openMonacoWindow({
      mode: 'view',
      filePath,
      lineTarget,
      title: path.basename(filePath),
      watchTarget: { kind: 'local', filePath },
      initialView: gitFile ? resolveInitialView(source, !gitFile.hasHead) : 'full',
      diffSource: gitFile ? { kind: 'local', root: gitFile.root, rel: gitFile.rel } : null,
      canDiff: gitFile !== null,
    });
  }

  /**
   * 打开集合按「活动项优先」排序（同一文件在多个工作区出现时按用户当前上下文解释）。
   * 路径 → 远程工作区的判定本体在 `src/host/remoteFileResolve.ts`（纯函数，可单测）。
   */
  private openRemoteRefsByActivity(): readonly WorkspaceRef[] {
    const active = this.getWorkspaceRef();
    return [
      ...(active ? [active] : []),
      ...this.getOpenWorkspaceRefs().filter((ref) => ref !== active),
    ];
  }

  /**
   * 文件链接的来源视图是否指向一个 Overlay 对话；是则给出视图取数需要的三元组
   * （`specs/defects/overlay-edit-and-card-links-read-real-disk.md`）。
   *
   * 判据三条缺一不可：
   * 1. 有来源视图（宿主主动调用 / 侧栏 `openLocalFile` 传 `null`——那里没有会话上下文，
   *    不该按某个 Overlay 会话取数）；
   * 2. 该视图当前的会话归属是 `isolated`（Core 的 `meta.json` 投影，宿主不猜）；
   * 3. 路径落在该会话工作区根内（视图取数请求只认相对路径；工作区外文件在 Overlay
   *    会话里同样读不到，保持既有本地 / SFTP 语义即可）。
   *
   * 视图 key 仍是 `new-` 临时 key（新建对话还没收到正式 sessionId）时不算 Overlay：
   * 那时还没有会话、没有 `meta.json`，也就没有视图可读。
   */
  private overlayOpenTarget(
    filePath: string,
    view: import('../src/host/UIHost.js').WebviewViewHandle | null,
  ): OverlayOpenTarget | null {
    if (!view) return null;
    const webContents = view.view as WebContents;
    const sessionId = this.chatViews?.getKeyByWebContents(webContents) ?? null;
    if (!sessionId) return null;
    return resolveOverlayOpenTarget({
      sessionId,
      storage: this.sessionStorageLookup?.(sessionId) ?? 'workspace',
      workspaceRoot:
        this.sessionWorkspaceLookup?.(sessionId) ?? this.getWorkspaceRefForView(view)?.path ?? null,
      remote: (this.getWorkspaceRefForView(view)?.endpoint ?? null) !== null,
      filePath,
    });
  }

  /**
   * 经 Core 从叠加视图读文件并进内置窗口（`specs/046 FR-003` / `specs/047 FR-004`）。
   *
   * 与侧栏 Overlay 双击打开同一条编排（`openOverlayWorkspaceFile`）：宿主读不到 Core
   * 私有命名空间里的视图，内容与「视图里的 HEAD 版本」都由
   * `UiRequest.workViewFileDiffRequested` 一次给出。只支持文本与 Markdown——图片 /
   * 二进制需要真实路径，Overlay 对话里明确不支持。
   *
   * 与 `openRemoteFile` 的差异只在读原语；窗口分流、行号定位、失败兜底同一套。
   */
  private async openOverlayFile(
    sessionId: string,
    root: string,
    rel: string,
    source: OpenSource,
    lineTarget: LineTarget | null,
  ): Promise<void> {
    const name = path.posix.basename(rel);
    try {
      await openOverlayWorkspaceFile(
        {
          openMarkdownViewer: ({ lineTarget: target, ...init }) =>
            this.openMarkdownPreviewWindow({
              ...init,
              lineTarget: target,
              canDiff: init.diffSource !== null,
            }),
          openImageViewer: (init) => this.openImagePreviewWindow(init),
          openTextViewer: ({ lineTarget: target, ...init }) =>
            this.openMonacoWindow({
              mode: 'view',
              ...init,
              lineTarget: target,
              canDiff: init.diffSource !== null,
            }),
          openLocalFile: (filePath) => this.openFile(filePath, null, null, 'other'),
          openWithSystemApp: async () => {
            // Overlay 会话里二进制已在 openOverlayWorkspaceFile 里被拒（视图取数只给文本）
            throw new Error('overlay binary open is not supported');
          },
          // 对话内链接入口（entry = 'link'）不会把 HTML 交浏览器（specs/071 FR-001），
          // 这里仍给真实实现而不是空桩：契约成员全必选，不因当前入口不走就留死分支
          openInBrowser: async (url) => {
            const { shell } = await import('electron');
            await shell.openExternal(url);
          },
        },
        {
          sessionId,
          readDiff: (relPath) => requestWorkViewFileDiff(sessionId, relPath),
        },
        root,
        rel,
        source,
        lineTarget,
        // 对话内链接：HTML 仍走内置查看器（specs/071 FR-001），只有侧栏文件视图双击交浏览器
        'link',
      );
    } catch (err) {
      // 视图取不到（视图建不起来 / 代理缺失 / 二进制）也保持「点击有响应」：
      // 与本地 ENOENT、远程读失败同一口径，开内容窗口显示原因
      this.log(`Failed to open overlay file ${rel} (${sessionId}): ${err}`);
      await this.openMonacoWindow({
        mode: 'content',
        title: name,
        content: `// 无法读取 Overlay 视图文件: ${err instanceof Error ? err.message : String(err)}`,
        watchTarget: null,
        lineTarget: null,
        initialView: 'full',
        diffSource: null,
        canDiff: false,
      });
    }
  }

  /** 经 SFTP 读远端文件并进内置窗口（Markdown / 文本 → 预览窗口 / Monaco，图片 → 查看器） */
  private async openRemoteFile(
    endpoint: NonNullable<WorkspaceRef['endpoint']>,
    workspacePath: string,
    abs: string,
    source: OpenSource,
    lineTarget: LineTarget | null,
  ): Promise<void> {
    const name = path.posix.basename(abs);
    const reader = remoteFileReaderFor(endpoint, (...args) => this.log(...args));
    const watchTarget: ViewerWatchTarget = {
      kind: 'remote',
      endpoint,
      workspacePath,
      absPath: abs,
    };
    // 来源判定与本地同一份（specs/066 FR-001 / FR-005）：Read 恒全文、Edit / 其它非新增
    // 落变更档。git 事实判定走远端 SSH 口径（`remoteGitFile`）；工作区外路径 / 非 git
    // 工作区得到 null → 变更按钮置灰、初始落全文（AC-9）。
    const gitFile = await this.remoteGitFile(endpoint, workspacePath, abs);
    const initialView: InitialView = gitFile
      ? resolveInitialView(source, !gitFile.hasHead)
      : 'full';
    const diffSource: DiffSource | null = gitFile
      ? { kind: 'remote', endpoint, root: gitFile.root, rel: gitFile.rel }
      : null;
    const canDiff = gitFile !== null;
    try {
      if (isImageFile(name)) {
        const bytes = await reader.readBytes(abs);
        await this.openImagePreviewWindow({
          title: name,
          dataUrl: `data:${imageMimeFor(name)};base64,${bytes.toString('base64')}`,
          watchTarget,
        });
        return;
      }
      // 远程 Markdown 链接与本地同一预览窗口（US-38 验收 1）：全文 / 变更 / 渲染三态，
      // 行号定位语义一致
      if (classifyFileForOpen(name) === 'markdown') {
        await this.openMarkdownPreviewWindow({
          title: name,
          content: await reader.readText(abs),
          watchTarget,
          lineTarget,
          initialView,
          diffSource,
          canDiff,
        });
        return;
      }
      // 链接指向 core 读过的文件（图片在上面分支拦下），按 utf8 文本读
      const content = await reader.readText(abs);
      // filePath 只传文件名：Monaco 据此选语法，不读本地盘
      await this.openMonacoWindow({
        mode: 'view',
        content,
        title: name,
        filePath: name,
        watchTarget,
        lineTarget,
        initialView,
        diffSource,
        canDiff,
      });
    } catch (err) {
      // 读不到（断链 / 权限 / 已删除）也保持「点击有响应」：与本地 ENOENT 开空窗口
      // 的行为对齐，开 content 窗口显示原因，不让链接点下去毫无反馈
      this.log(`Failed to open remote file ${abs}: ${err}`);
      await this.openMonacoWindow({
        mode: 'content',
        title: name,
        content: `// 无法读取远程文件: ${err instanceof Error ? err.message : String(err)}`,
        watchTarget: null,
        lineTarget: null,
        initialView: 'full',
        diffSource: null,
        canDiff: false,
      });
    }
  }

  async showVirtualDocument(content: string, title: string): Promise<void> {
    await this.openMonacoWindow({
      mode: 'content',
      content,
      title,
      watchTarget: null,
      lineTarget: null,
      initialView: 'full',
      diffSource: null,
      canDiff: false,
    });
  }

  /**
   * 空实现：Electron 没有「原生 diff」这个界面。
   * Edit / Write 的改动只在 webview 的工具卡片里渲染（`docs/architecture/host-ui-modules.md` 第 2 节），
   * 桌面端不再重复开 Monaco diff 窗口（docs/hosts/host-matrix.md 第 6 节 UIHost 对照表）。
   */
  async showDiff(): Promise<void> {
    /* 空实现：diff 归 webview */
  }

  async openMermaidPreview(code: string): Promise<void> {
    this.openMermaidWindow(code);
  }

  /**
   * Core 上报远程工作区文件变化（specs/018 FR-002）。
   * 查看器监听控制器在 T007 接入；接入前保持可编译的显式出口，不做静默分支。
   */
  onWorkspaceFileChanged(event: Extract<CoreEvent, { type: 'workspaceFileChanged' }>): void {
    // 哨兵优先分流（specs/030 文档视图刷新）：命中的 watchId 不进查看器路由
    if (this.docSentinels?.handleWatchEvent(event.watchId) === true) return;
    this.viewerWatch?.handleCoreEvent(event);
  }

  /**
   * Core 上报工具执行结果（specs/030 FR-001 / US-61）。
   * 只观察 Edit / Write 成功改动了工作区内文件这一个形态：解析输出首行路径（相对路径
   * 按会话工作区根展开），落在某个打开工作区内时向侧栏推 `sidebar:files-invalidate`。
   * Write 新建（create）连文件树一起失效；Write 覆盖 / Edit（modify）树结构没变，
   * 只失效变更视图（doc / changes），文档视图的 git 哨兵照常并行监听。
   * 解析不到归属（集合外 / 索引查不到的相对路径）是设计允许的 no-op。
   */
  onToolResult(event: Extract<CoreEvent, { type: 'toolResult' }>): void {
    const mutation = parseToolMutation(event.toolName, event.status, event.output);
    if (mutation === null) return;
    const refs = this.getOpenWorkspaceRefs();
    const openRoots = refs.map((ref) => ({ root: ref.path, remote: ref.endpoint !== null }));
    const sessionRoot = this.sessionWorkspaceLookup?.(event.sessionId) ?? null;
    const hit = resolveToolWorkspace(mutation.path, sessionRoot, openRoots);
    if (!hit) return;
    const index = openRoots.indexOf(hit);
    if (mutation.kind === 'create') {
      this.pushFilesInvalidate(workspaceRefKey(refs[index]), ['tree', 'doc', 'changes']);
      return;
    }
    this.pushFilesInvalidate(workspaceRefKey(refs[index]), ['doc', 'changes']);
  }

  /**
   * 侧栏失效信号推送（specs/030 / specs/041）：Write 新建（tree）、git 哨兵
   * （doc / changes）与远程 Connection 就绪（tree，见 `connectionReadySidebar.ts`）
   * 共用一个出口。
   */
  private pushFilesInvalidate(workspaceId: string, reasons: string[]): void {
    const webContents = this.sidebarView?.webContents;
    if (webContents && !webContents.isDestroyed()) {
      webContents.send('sidebar:files-invalidate', { workspaceId, reasons });
    }
  }

  // ── 文档视图 git 哨兵（specs/030 FR-003）───────────────────────────────────

  private docSentinels: DocSentinelManager | undefined;

  private getDocSentinels(): DocSentinelManager {
    this.docSentinels ??= new DocSentinelManager({
      resolveGitDir: async (workspacePath, endpoint) => {
        const shQuote = (value: string): string => `'${value.replace(/'/g, `'\\''`)}'`;
        try {
          if (endpoint !== null) {
            const client = await sharedClientFor(endpoint, (...args) => this.writeLog(...args));
            const out = await client.exec(`git -C ${shQuote(workspacePath)} rev-parse --absolute-git-dir`);
            return out.code === 0 ? out.stdout.trim() : null;
          }
          const out = await localGitRunner(workspacePath).run(['rev-parse', '--absolute-git-dir']);
          return out.code === 0 ? out.stdout.trim() : null;
        } catch (err) {
          this.writeLog('doc sentinel: resolve git dir failed:', err);
          return null;
        }
      },
      watchDir: (dir, onChange) =>
        new Promise((resolve) => {
          try {
            const watcher = fs.watch(dir, () => onChange());
            resolve(() => watcher.close());
          } catch (err) {
            this.writeLog(`doc sentinel: watch failed (${dir}):`, err);
            resolve(null);
          }
        }),
      watchRemote: (request) => watchWorkspaceFile(request),
      unwatchRemote: (request) => unwatchWorkspaceFile(request),
      // 哨兵是「git 变了」这一事实的唯一来源，两种变更视图共用它（specs/041 FR-004）：
      // 一次推送同时带两个 reason，渲染层按自己当前的模式各取所需
      onInvalidate: (workspaceId) => this.pushFilesInvalidate(workspaceId, ['doc', 'changes']),
      log: (...args) => this.writeLog(...args),
    });
    return this.docSentinels;
  }

  /** 文档视图开关状态（渲染层经 IPC 上报；workspaceId 是 refKey） */
  async setDocSentinel(workspaceId: string, enabled: boolean): Promise<void> {
    if (!enabled) {
      await this.docSentinels?.disable(workspaceId);
      return;
    }
    const hit = this.getOpenWorkspaceRefs().find((ref) => workspaceRefKey(ref) === workspaceId);
    if (!hit) return; // 工作区不在打开集合：不监听（渲染层状态会在集合变化时丢弃）
    await this.getDocSentinels().enable(workspaceId, hit.path, hit.endpoint);
  }

  /** 工作区关闭：哨兵随之摘除（main 的 emitWorkspaceChange 订阅调用） */
  async stopDocSentinelFor(ref: WorkspaceRef): Promise<void> {
    await this.docSentinels?.disable(workspaceRefKey(ref));
  }

  /**
   * 空实现：`closePreview` 关的是**宿主侧**预览（VS Code 是虚拟文档预览标签）。
   * Electron 的预览是独立的 Monaco / Mermaid 窗口，不属于「宿主预览」这个概念
   * ——它们由用户自行关闭，不随选择框响应等 UI 动作被连带关掉。
   */
  closePreview(): void {
    /* 空实现：Electron 没有宿主侧预览 */
  }

  async openExternalUrl(url: string): Promise<void> {
    try {
      const { shell } = await import('electron');
      await shell.openExternal(url);
    } catch (err) {
      this.log(`Failed to open external URL: ${err}`);
    }
  }

  async saveTextFile(content: string, options: import('../src/host/UIHost.js').SaveFileOptions): Promise<import('../src/host/UIHost.js').SaveFileResult> {
    const baseDir = this.getWorkspacePath() ?? app.getPath('home');
    const dialogOptions = {
      title: options?.title,
      defaultPath: path.join(baseDir, options?.defaultFileName ?? 'untitled.txt'),
      filters: options?.filters,
    };
    const win = BrowserWindowCtor.getFocusedWindow();
    const result = win
      ? await dialog.showSaveDialog(win, dialogOptions)
      : await dialog.showSaveDialog(dialogOptions);
    if (result.canceled || !result.filePath) {
      return { success: false, canceled: true };
    }
    try {
      await fs.promises.writeFile(result.filePath, content, 'utf-8');
      return { success: true, filePath: result.filePath };
    } catch (err) {
      this.log(`saveTextFile failed: ${err}`);
      return { success: false, canceled: false, error: String(err) };
    }
  }

  /** 只销毁视图；abort 与 MCP 释放归 core（conversationClosed / MCPHost.onSessionClosed） */
  async closeConversationView(sessionId: string): Promise<void> {
    this.chatViews?.closeView(sessionId);
  }

  // settings.json 的写入口（core 只读不写；两个宿主共用同一份实现）
  updateSettingsJson(mutator: (cfg: Record<string, any>) => void | Record<string, any>): Promise<void> {
    return writeSettingsJson(mutator);
  }

  // ===================== 挂载代理部署（specs/051）=====================

  /**
   * 解析该会话的部署目标（FR-004 / FR-009）。
   *
   * Electron 可以同时开本地与远端工作区，因此目标**按会话**判定：会话工作区带
   * endpoint 就走远端（经共享 SSH 连接池），否则走本地。按月台判断会漏掉
   * 「Windows 宿主 + 远端 Linux 工作区」这一整类场景。
   */
  async resolveMountProxyTarget(sessionId: string): Promise<MountProxyTarget | null> {
    const ref = this.workspaceRefForSession(sessionId);
    if (!ref) return null;
    return resolveTarget({
      workspaceRef: ref,
      extensionPath: APP_ROOT,
      // 按**目标平台**定位产物：远端是 Linux、宿主是 Windows 时，只有 linux 目录里有代理。
      //
      // 查找顺序必须与 Core 二进制**完全一致**（`coreBinaryCandidates`：`dist` 优先、
      // `resources` 其次）：代理要和 Core 同槽位，若 Core 取自 `dist` 而代理取自
      // `resources`，两者的 `fingerprint` 不同（实测 `592a8d78…` vs `5249b87d…`），
      // 代理就被传到了另一个槽位，远端 Core 旁边永远看不见它。
      resolveBundledProxy: (platform, arch) => {
        const coreBinary = coreBinaryCandidates(APP_ROOT, platform, arch)[0];
        if (!coreBinary) return null;
        const candidate = bundledProxyPathFor(coreBinary);
        return fs.existsSync(candidate) ? candidate : null;
      },
      readBundledBytes: async (bundledPath) => new Uint8Array(await fs.promises.readFile(bundledPath)),
      isInstalledLocally: () => isLocalMountProxyInstalled(),
      remoteExec: async (endpoint) => {
        const client = await sharedClientFor(endpoint, (...args) => this.log(...args));
        return {
          execWithStdin: (command, stdin, timeoutMs) => client.execWithStdin(command, stdin, timeoutMs),
          homeDir: () => client.homeDir(),
        };
      },
      // 远端平台决定用哪份随包产物（与 Core 上传同口径）
      detectRemoteTarget: async (remote) => {
        const result = await remote.execWithStdin('uname -sm', new Uint8Array(), 20_000);
        const text = result.stdout.trim().toLowerCase();
        const arch = text.includes('aarch64') || text.includes('arm64') ? 'arm64' : 'x64';
        const platform = text.includes('linux') ? 'linux' : process.platform;
        return { platform: platform as NodeJS.Platform, arch };
      },
      // 槽位必须是**这份 Core 实际上传到的那个**：按目标平台解析 Core 二进制路径，
      // 再取它旁边的 `fingerprint`。不能按宿主平台读，也不能另算一份——
      // `resources/` 与 `dist/` 各有一份 Core 且指纹不同，读错一份代理就传到别的槽位，
      // 远端 Core 旁边永远看不见它（实测症状：断言「远端槽位应含代理产物」失败）。
      remoteCoreDeployDir: (platform, arch) =>
        coreDeployDirPath(
          readCoreFingerprint(APP_ROOT, platform, arch),
        ),
    });
  }

  /**
   * 会话所属的工作区引用。
   *
   * 先按「会话 → 工作目录路径」查（宿主维护的那张表），再在打开的工作区里按路径找
   * 带 endpoint 的引用；查不到时退回活动工作区（单工作区场景）。
   */
  private workspaceRefForSession(sessionId: string): WorkspaceRef | undefined {
    const sessionPath = getSessionWorkspace(sessionId);
    if (sessionPath) {
      const ref = this.getOpenWorkspaceRefs().find((candidate) => candidate.path === sessionPath);
      if (ref) return ref;
    }
    return this.getWorkspaceRef();
  }

  // ===================== Electron 专有：预览窗口 =====================

  /**
   * 打开内置图片查看器窗口（`dist/imageViewer`）。
   *
   * 主进程把文件字节构造成 data URL 发给页面，页面自建 <img>：打开时适配窗口、
   * 滚轮以光标为锚缩放、放大后可拖动平移（此前是把 file:// URL 直接交给 Chromium，
   * 没有缩放能力）。图片内容在打开与刷新时读盘（specs/018）。
   */
  /**
   * 取得查看器窗口名额并返回新窗口的初始矩形（specs/016 FR-002 / FR-003）。
   *
   * 存活占用者被顶替：先补记其矩形（destroy 不触发 close），销毁后由新窗口继承；
   * 无存活窗口时用状态文件里记忆的矩形（多屏校验失败回退 undefined → 默认尺寸）。
   */
  private takeViewerSlot(): SlotBounds | undefined {
    const alive = this.viewerWindow && !this.viewerWindow.isDestroyed() ? this.viewerWindow : undefined;
    const workAreas = screen.getAllDisplays().map(({ workArea }) => workArea);
    const savedRect = loadSlotRect(rectStateStore, 'viewerWindowRect');
    if (!alive) {
      return planViewerSlotBounds({ savedRect, workAreas });
    }
    // 顶替：被替窗口的矩形先落盘再销毁（destroy 不触发 close，close 补记不会发生）
    const bounds = alive.getNormalBounds();
    saveSlotRect(rectStateStore, 'viewerWindowRect', bounds);
    this.viewerWatch?.close();
    alive.destroy();
    this.viewerWindow = undefined;
    return planViewerSlotBounds({
      liveBounds: { x: bounds.x, y: bounds.y, width: bounds.width, height: bounds.height },
      savedRect,
      workAreas,
    });
  }

  /** 把名额矩形转成 BrowserWindow 构造参数（位置缺失时交给 OS 默认摆放） */
  private static slotBoundsToOptions(bounds: SlotBounds | undefined, defaultWidth: number, defaultHeight: number): {
    width: number;
    height: number;
    x?: number;
    y?: number;
  } {
    if (!bounds) return { width: defaultWidth, height: defaultHeight };
    const base: { width: number; height: number; x?: number; y?: number } = {
      width: bounds.width,
      height: bounds.height,
    };
    if (bounds.x !== undefined && bounds.y !== undefined) {
      base.x = bounds.x;
      base.y = bounds.y;
    }
    return base;
  }

  /** 登记查看器名额占用者：矩形防抖落盘 + 用户关闭补记 + closed 清引用 */
  private trackViewerWindow(win: BrowserWindowCtor): void {
    this.viewerWindow = win;
    trackWindowRect(win, rectStateStore, 'viewerWindowRect');
    win.on('closed', () => {
      // 顶替时旧窗口的 closed 可能晚于新窗口登记：只有当前名额占用者才停监听，
      // 否则会把新查看器的监听一起关掉。
      if (this.viewerWindow !== win) return;
      this.viewerWindow = undefined;
      this.viewerWatch?.close();
    });
  }

  // ── 查看器文件监听（specs/018）────────────────────────────────────────────

  private getViewerWatchController(): ViewerWatchController {
    this.viewerWatch ??= new ViewerWatchController({
      watchRemote: (request) => watchWorkspaceFile(request),
      unwatchRemote: (request) => unwatchWorkspaceFile(request),
      readContent: (target, kind) => this.readViewerContent(target, kind),
      deliver: (target, kind, content) => this.deliverViewerContent(target, kind, content),
      setTitle: (title) => this.setViewerTitle(title),
      markerText: (marker) => ElectronUIHost.markerText(marker),
      createLocalWatcher: (filePath, onEvent) =>
        createLocalFileWatcher(filePath, onEvent, (...args) => this.writeLog(...args)),
      makeWatchId: () => randomUUID(),
      log: (...args) => this.writeLog(...args),
    });
    return this.viewerWatch;
  }

  /** 开窗完成后启动监听；`watchTarget: null`（虚拟文档 / diff）不监听。 */
  private startViewerWatch(
    target: ViewerWatchTarget | null,
    kind: ViewerKind,
    baseTitle: string,
    initialContent: ViewerContent,
  ): void {
    if (!target) {
      this.viewerWatch?.close();
      return;
    }
    this.getViewerWatchController().open(target, kind, baseTitle, initialContent);
  }

  private static markerText(marker: ViewerMarker): string {
    switch (marker) {
      case 'deleted':
        return tt('（文件已删除）', ' (file deleted)');
      case 'read-failed':
        return tt('（读取失败）', ' (read failed)');
      case 'auto-refresh-unavailable':
        return tt('（自动刷新不可用）', ' (auto-refresh unavailable)');
    }
  }

  private setViewerTitle(title: string): void {
    const win = this.viewerWindow;
    if (!win || win.isDestroyed()) return;
    win.setTitle(title);
    win.webContents.send('viewer-title', { title });
  }

  private async readViewerContent(
    target: ViewerWatchTarget,
    kind: ViewerKind,
  ): Promise<ViewerContent> {
    if (target.kind === 'local') {
      if (kind === 'image') {
        const bytes = await fs.promises.readFile(target.filePath);
        return {
          kind: 'image',
          dataUrl: `data:${imageMimeFor(target.filePath)};base64,${bytes.toString('base64')}`,
        };
      }
      return { kind: 'text', text: await fs.promises.readFile(target.filePath, 'utf-8') };
    }
    const reader = remoteFileReaderFor(target.endpoint, (...args) => this.writeLog(...args));
    if (kind === 'image') {
      const bytes = await reader.readBytes(target.absPath);
      return {
        kind: 'image',
        dataUrl: `data:${imageMimeFor(target.absPath)};base64,${bytes.toString('base64')}`,
      };
    }
    return { kind: 'text', text: await reader.readText(target.absPath) };
  }

  private async deliverViewerContent(
    _target: ViewerWatchTarget,
    kind: ViewerKind,
    content: ViewerContent,
  ): Promise<void> {
    const win = this.viewerWindow;
    if (!win || win.isDestroyed()) return;
    if (kind === 'image' && content.kind === 'image') {
      win.webContents.send('imageviewer-refresh', { dataUrl: content.dataUrl });
      return;
    }
    if (kind === 'markdown' && content.kind === 'text') {
      const bodyHtml = await getMarkdownPreviewBodyHtml(content.text);
      if (win.isDestroyed()) return;
      // text 一并下发：预览窗口可切到全文档 / 变更两档（原始源文），刷新三档都要跟着走
      win.webContents.send('markdown-refresh', { bodyHtml, text: content.text });
      return;
    }
    if (kind === 'text' && content.kind === 'text') {
      win.webContents.send('monaco-refresh', { content: content.text });
    }
  }

  /**
   * Connection 就绪（含 Core 重启 / 快照重推）：重注册当前远程查看器监听，并让远程
   * 工作区的侧栏文件树缓存失效
   * （specs/defects/sidebar-file-tree-stale-after-ssh-reconnect.md）。
   *
   * 后者不能省：侧栏的 SSH 连接与 Core 传输层是两条独立连接，首连失败时侧栏那条已被
   * 移出缓存，Connection 就绪不会让它自己重连——错误态会一直挂到用户手动刷新。
   */
  onWorkspaceConnectionReady(ref: WorkspaceRef): void {
    this.viewerWatch?.handleConnectionReady(ref);
    const invalidate = connectionReadyFileInvalidation(ref);
    if (invalidate) this.pushFilesInvalidate(invalidate.workspaceId, invalidate.reasons);
  }

  async openImagePreviewWindow(init: {
    title: string;
    dataUrl: string;
    watchTarget: ViewerWatchTarget | null;
  }): Promise<void> {
    const indexPath = path.join(APP_ROOT, 'dist', 'imageViewer', 'index.html');
    if (!fs.existsSync(indexPath)) {
      this.log(`Image viewer page not found: ${indexPath}. Run npm run build:webview`);
      return;
    }
    const title = init.title || PRODUCT_NAME;
    const win = new BrowserWindowCtor({
      ...ElectronUIHost.slotBoundsToOptions(this.takeViewerSlot(), 900, 700),
      title,
      icon: path.join(APP_ROOT, 'assets', 'logo.png'),
      autoHideMenuBar: true,
      backgroundColor: nativeTheme.shouldUseDarkColors ? '#1e1e1e' : '#ffffff',
      webPreferences: viewerWindowWebPreferences('image'),
    });
    guardViewNavigation(win.webContents, 'image-viewer');
    await win.loadFile(indexPath);
    this.trackViewerWindow(win);
    win.webContents.send('imageviewer-init', { title, dataUrl: init.dataUrl });
    this.startViewerWatch(init.watchTarget, 'image', title, {
      kind: 'image',
      dataUrl: init.dataUrl,
    });
  }

  /** 显示器物理尺寸查询（首次查询后缓存；失败不缓存，下次重试） */
  private monitorPhysicalSizesForBody(): Promise<MonitorPhysicalSize[]> {
    if (!this.monitorPhysicalSizes) {
      this.monitorPhysicalSizes = queryMonitorPhysicalSizes().catch((error: unknown) => {
        this.monitorPhysicalSizes = undefined;
        throw error;
      });
    }
    return this.monitorPhysicalSizes;
  }

  /**
   * 当前窗口所在显示器上的 Markdown 正文最大宽度（CSS px）：最大物理宽度固定为
   * `MARKDOWN_BODY_MAX_WIDTH_CM`，按该显示器物理宽度与 DIP 宽度换算（见 displayMetrics.ts）。
   */
  private async markdownBodyMaxWidthPx(win: BrowserWindowCtor): Promise<number> {
    const display = screen.getDisplayMatching(win.getBounds());
    let physicalWidthCm: number | null = null;
    try {
      physicalWidthCm = pickMonitorPhysicalWidthCm(await this.monitorPhysicalSizesForBody(), display.size);
    } catch (error) {
      this.log('读取显示器物理尺寸失败，按 CSS 参考像素密度换算 Markdown 正文宽度:', error);
    }
    return markdownBodyMaxWidthPx({
      maxWidthCm: MARKDOWN_BODY_MAX_WIDTH_CM,
      displayCssWidthPx: display.size.width,
      physicalWidthCm,
    });
  }

  /**
   * 打开内置 Markdown 预览窗口：侧栏双击与聊天文件链接（US-42 / US-38）都进这里。
   *
   * 页面是 `dist/monaco/markdown.html`（与 Monaco 查看器同一 vite 工程的多入口，
   * 共享一份 Monaco bundle）：渲染视图的 HTML 由主进程纯函数
   * （`src/host/markdownHtml.ts`）渲染并净化后经 `markdown-init` 下发、随
   * `markdown-refresh` 跟随刷新；全文档 / 变更两档是页内只读 Monaco（markdown 语法
   * 着色 / 相对 HEAD 的 DiffEditor），旧的 `<pre>` 源文视图废弃。带 `lineTarget`
   * （聊天链接的行定位目标，specs/066）打开时渲染视图对应不了源行号，初始即全文档并定位；
   * 是否划选由目标的 `select` 决定（Read 选中、Edit 只定位）。
   *
   * 窗口带自绘标题栏（非 macOS 去系统边框）：页面绘制全文 / 变更 / 渲染三个状态按钮
   * （当前状态高亮，specs/040 FR-002）与最小化-最大化-关闭按钮（渲染档在最小化
   * 左侧），窗口控制经 `markdown-window-control` 回主进程执行（发送方校验在主进程）；
   * macOS 保留系统红绿灯，页面只注入状态按钮。按钮文案经 markdown-init 下发，页面
   * 不感知宿主环境。内容在生成侧就净化（原生 HTML 片段转义、危险协议链接降级为
   * 纯文本），渲染器对文件内容零信任；页面 CSP 拦内联脚本兜底（markdown.html meta）。
   */
  async openMarkdownPreviewWindow(init: {
    title: string;
    content: string;
    watchTarget: ViewerWatchTarget | null;
    /** 行定位目标（specs/066）：`null` = 不定位；是否选中看 `select` */
    lineTarget: LineTarget | null;
    /** 初始视图（specs/040 FR-003 / AC-8）：`changes` 且非新增时先落变更档 */
    initialView: InitialView;
    /** 变更视图的取数来源；`null` = 没有 git 上下文（虚拟文档 / 非 git 工作区） */
    diffSource: DiffSource | null;
    /** 是否可切换变更档（非 git 工作区为 false，按钮置灰；AC-9） */
    canDiff: boolean;
  }): Promise<void> {
    // 页面产物缺失时不占名额（不顶替已有查看器窗口），与 Monaco 窗口同一约定
    const indexPath = path.join(APP_ROOT, 'dist', 'monaco', 'markdown.html');
    if (!fs.existsSync(indexPath)) {
      this.log(`Markdown preview page not found: ${indexPath}. Run npm run build:monaco`);
      return;
    }
    const title = init.title || PRODUCT_NAME;
    const isMac = process.platform === 'darwin';
    this.registerMarkdownWindowControls();
    const win = new BrowserWindowCtor({
      ...ElectronUIHost.slotBoundsToOptions(this.takeViewerSlot(), 1080, 720),
      title,
      icon: path.join(APP_ROOT, 'assets', 'logo.png'),
      autoHideMenuBar: true,
      // 与 markdown.css 的暗色底色一致：页面加载完成前不闪另一主题的色块
      backgroundColor: nativeTheme.shouldUseDarkColors ? '#1e1e1e' : '#ffffff',
      // 非 macOS 去系统边框，由页面绘制的标题栏承载窗口控制
      // （与主窗口同款平台分流，macOS 保留系统红绿灯）
      ...(isMac
        ? { titleBarStyle: 'hiddenInset' as const, trafficLightPosition: { x: 12, y: 13 } }
        : { frame: false }),
      // 与 Monaco 查看窗口同一页面工程、同一 preload 桥（monacoPreload）
      webPreferences: viewerWindowWebPreferences('text'),
    });
    // 预览页里的 http(s) / mailto 链接是 target=_blank：不拦的话 Electron 会新开一个
    // 应用内窗口装外部页面（默认 setWindowOpenHandler 行为），这里统一交给系统浏览器
    guardViewNavigation(win.webContents, 'markdown-preview');
    // 正文最大物理宽度的换算与页面加载并行（首次在 Windows 上要跑一次 WMI 查询）
    const bodyMaxWidthPxPromise = this.markdownBodyMaxWidthPx(win);
    await win.loadFile(indexPath);
    this.trackViewerWindow(win);
    // 预先捕获引用：closed 回调里窗口已销毁，再取 webContents 会抛错
    const previewSender = win.webContents;
    this.markdownPreviewSender = previewSender;
    win.on('closed', () => {
      if (this.markdownPreviewSender === previewSender) this.markdownPreviewSender = undefined;
    });
    // 渲染 HTML 在主进程生成并净化；源文一并下发供全文档 / 变更两档（页内 Monaco）展示，
    // 三档视图都由页面维护。loadFile 完成后页面已挂上消息监听，发送不丢
    const bodyMaxWidthPx = await bodyMaxWidthPxPromise;
    win.webContents.send('markdown-init', {
      title,
      bodyMaxWidthPx,
      bodyHtml: await getMarkdownPreviewBodyHtml(init.content),
      text: init.content,
      lineTarget: init.lineTarget,
      // 初始状态（specs/040 FR-002 / AC-8）：`changes` 且可切换时页面直接落变更档；
      // `canDiff` 为假时变更按钮置灰（非 git 工作区，AC-9）
      initialView: init.initialView,
      canDiff: init.canDiff,
      windowControls: !isMac,
      labels: {
        full: tt('全文', 'Full text'),
        changes: tt('变更', 'Changes'),
        rendered: tt('渲染', 'Rendered'),
        minimize: tt('最小化', 'Minimize'),
        maximize: tt('最大化', 'Maximize'),
        close: tt('关闭', 'Close'),
        copy: tt('复制', 'Copy'),
        copied: tt('已复制', 'Copied'),
        copyFailed: tt('复制失败', 'Copy failed'),
      },
    });
    // 变更视图的按需应答（specs/040 FR-001）：与 Monaco 窗口同一份 responder
    if (init.diffSource) this.registerDiffResponder(previewSender, init.diffSource);
    this.startViewerWatch(init.watchTarget, 'markdown', title, {
      kind: 'text',
      text: init.content,
    });
  }

  /** 注册 Markdown 预览窗口的窗口控制 IPC（每宿主一次；发送方必须是预览窗口自身） */
  private registerMarkdownWindowControls(): void {
    if (this.markdownControlsRegistered) return;
    this.markdownControlsRegistered = true;
    ipcMain.on('markdown-window-control', (event, payload: unknown) => {
      if (event.sender !== this.markdownPreviewSender || event.sender.isDestroyed()) return;
      const action = (payload as { action?: unknown } | null)?.action;
      const win = this.viewerWindow;
      if (!win || win.isDestroyed()) return;
      if (action === 'minimize') {
        win.minimize();
      } else if (action === 'toggle-maximize') {
        if (win.isMaximized()) win.unmaximize();
        else win.maximize();
      } else if (action === 'close') {
        win.close();
      }
    });
  }

  /**
   * 打开 Monaco 编辑器窗口并发送初始化数据
   * view 模式：给了 content 直接用（远程文件经 SFTP 读出）；给了 filePath 由主进程读盘；
   * content 模式直接传入内容
   */
  /**
   * 变更视图的按需应答（specs/040 FR-001 / 边界第 1 条）。
   *
   * 页面经 `monaco-request-diff` 索取两侧原文；主进程按来源判别值取 `HEAD` 版本与当前内容。
   * 发送方必须是本查看器窗口（`event.sender === webContents`），失败回 error 而不是
   * 静默空态。窗口关闭时注销监听，避免短命窗口堆积 handler。
   */
  private registerDiffResponder(webContents: WebContents, source: DiffSource): void {
    const handler = async (event: { sender: WebContents }, payload: unknown): Promise<void> => {
      if (event.sender !== webContents) return;
      const requestId = (payload as { requestId?: unknown } | null)?.requestId;
      const result = await (async () => {
        try {
          // 三条来源是不同的事实（specs/047 FR-004）：本地磁盘跑本地 git + 读盘；
          // 远端工作区两侧原文都只在远端机器上（SSH exec + SFTP）；Overlay 对话
          // 两侧原文都由 Core 在视图里取（宿主读不到视图里的 `.git`）。
          if (source.kind === 'overlay') {
            const diff = await requestWorkViewFileDiff(source.sessionId, source.rel);
            if (!diff.ok) return { kind: 'error' as const, message: diff.error };
            // 非 git 工作区不该走到这里（调用方不给 overlay 来源），如实报错而不是给空态
            if (diff.kind !== 'git') {
              return { kind: 'error' as const, message: '该工作区不在 git 仓库内，无法显示变更' };
            }
            return buildDiffResult(diff.before, diff.after);
          }
          if (source.kind === 'remote') {
            // 与变更清单同一份远端执行器（`createRemoteGitRunner`）+ 与双击打开同一份
            // SFTP 读原语（`remoteFileReaderFor`）：远端路径不能交给宿主 `git` / `fs`
            // （specs/defects/remote-monaco-diff-reads-local-disk.md）
            const remoteLog = (...args: unknown[]): void => this.writeLog(...args);
            const client = await sharedClientFor(source.endpoint, remoteLog);
            const runner = fileContentRunner(createRemoteGitRunner(client, source.root, null));
            const [head, current] = await Promise.all([
              runner.showAtHead(source.rel),
              remoteFileReaderFor(source.endpoint, remoteLog).readText(path.posix.join(source.root, source.rel)),
            ]);
            return buildDiffResult(head, current);
          }
          const runner = localFileContentRunner(localGitRunner(source.root));
          const [head, current] = await Promise.all([
            runner.showAtHead(source.rel),
            fs.promises.readFile(path.join(source.root, source.rel), 'utf-8'),
          ]);
          return buildDiffResult(head, current);
        } catch (err) {
          return { kind: 'error' as const, message: err instanceof Error ? err.message : String(err) };
        }
      })();
      if (!webContents.isDestroyed()) {
        webContents.send('monaco-diff', {
          requestId: typeof requestId === 'string' ? requestId : null,
          ...result,
        });
      }
    };
    ipcMain.on('monaco-request-diff', handler);
    webContents.once('destroyed', () => ipcMain.removeListener('monaco-request-diff', handler));
  }

  async openMonacoWindow(init: {
    mode: 'view' | 'content';
    filePath?: string;
    /** 行定位目标（specs/066）：`null` = 不定位；是否选中看 `select` */
    lineTarget: LineTarget | null;
    content?: string;
    title?: string;
    watchTarget: ViewerWatchTarget | null;
    /** 初始视图（specs/040 FR-003）：`changes` 且非新增时打开即落变更视图 */
    initialView: InitialView;
    /** 变更视图的取数来源；`null` = 没有 git 上下文（虚拟文档 / 远程读失败兜底） */
    diffSource: DiffSource | null;
    /** 是否可切换变更视图（非 git 工作区为 false，按钮置灰；AC-9） */
    canDiff: boolean;
  }): Promise<void> {
    // 页面产物缺失时不占名额（不顶替已有查看器窗口），维持「log + 不开窗」的现状
    const indexPath = path.join(APP_ROOT, 'dist', 'monaco', 'index.html');
    if (!fs.existsSync(indexPath)) {
      this.log(`Monaco page not found: ${indexPath}. Run npm run build:monaco`);
      return;
    }
    const title = init.title || PRODUCT_NAME;
    const win = new BrowserWindowCtor({
      ...ElectronUIHost.slotBoundsToOptions(this.takeViewerSlot(), 1080, 720),
      title,
      icon: path.join(APP_ROOT, 'assets', 'logo.png'),
      autoHideMenuBar: true,
      // 兜底底色与 Monaco 的 vs / vs-dark 编辑器底色一致（见 electron/monaco/main.ts），
      // 页面加载完成前不闪另一种主题的色块
      backgroundColor: nativeTheme.shouldUseDarkColors ? '#1e1e1e' : '#ffffff',
      webPreferences: viewerWindowWebPreferences('text'),
    });
    // 页面注入 monacoPreload（读盘 / 写文件）：同其他应用自有页面一样拒绝窗口内导航
    guardViewNavigation(win.webContents, 'monaco');

    await win.loadFile(indexPath);
    this.trackViewerWindow(win);

    // 读取文件内容（view 模式；调用方已给 content 时直接用——远程文件不走本地盘）
    const { watchTarget, diffSource, ...monacoInit } = init;
    const data: Record<string, unknown> = {
      ...monacoInit,
      // 变更视图（specs/040 FR-001）：页面按 initialView 决定先落哪一档；canDiff 为假
      // 时变更按钮置灰（非 git 工作区）；虚拟文档与前后对比不注入状态按钮
      initialView: init.initialView,
      canDiff: init.canDiff,
    };
    // 页面切到「变更」时按需索取两侧原文（不在 open 时预取：多数会话不点变更）
    if (diffSource) this.registerDiffResponder(win.webContents, diffSource);
    if (init.mode === 'view' && init.filePath && init.content === undefined) {
      try {
        data.content = await fs.promises.readFile(init.filePath, 'utf-8');
      } catch (err: any) {
        if (err.code === 'ENOENT') {
          data.content = '';
        } else {
          data.content = `// 无法读取文件: ${err.message}`;
        }
        // 读不到时不做行定位（specs/066 边界：兜底窗口不定位）
        data.lineTarget = null;
      }
    }

    // 注意：Electron 桌面端不维护「当前文件」上下文。
    // VS Code 有 activeTextEditor 的概念，可以自动把「当前文件 + 选中行」带进消息；
    // 桌面端没有等价物（打开 Monaco 只是查看文件内容，不代表用户要把它作为消息上下文），
    // 因此这里刻意不发送 setCurrentFile —— 工具结果里点文件链接、查看 diff 等
    // 任务操作都不应改变发消息时附带的文件信息。
    win.webContents.send('monaco-init', data);
    if (init.mode === 'view' && watchTarget) {
      this.startViewerWatch(watchTarget, 'text', title, {
        kind: 'text',
        text: typeof data.content === 'string' ? data.content : '',
      });
    } else {
      this.viewerWatch?.close();
    }
  }

  /**
   * Mermaid 预览窗口：复用同一个窗口（与 VSCodeUIHost 的单面板语义一致），
   * 避免同一会话多次预览堆出一串窗口。
   */
  private openMermaidWindow(code: string): void {
    let win = this.mermaidWindow;
    if (!win || win.isDestroyed()) {
      win = new BrowserWindowCtor({
        width: 1000,
        height: 700,
        title: 'Mermaid Preview',
        icon: path.join(APP_ROOT, 'assets', 'logo.png'),
        autoHideMenuBar: true,
        // 与 getMermaidPreviewHtml 的 body 底色一致（isDark ? '#1a1a1f' : '#ffffff'）
        backgroundColor: nativeTheme.shouldUseDarkColors ? '#1a1a1f' : '#ffffff',
        webPreferences: { sandbox: true },
      });
      // 图表内容来自模型（mermaid securityLevel 默认 strict，链接不可点）：
      // 仍拒绝窗口内导航，避免拖放 / 脚本把窗口带到外部页面
      guardViewNavigation(win.webContents, 'mermaid-preview');
      this.mermaidWindow = win;
      win.on('closed', () => {
        if (this.mermaidWindow === win) this.mermaidWindow = undefined;
      });
    } else {
      win.focus();
    }

    const isDark = nativeTheme.shouldUseDarkColors;
    // 优先使用 dist/webview/assets/mermaid.min.js（与 VS Code 版本一致）
    const mermaidCandidates = [
      path.join(APP_ROOT, 'dist', 'webview', 'assets', 'mermaid.min.js'),
      path.join(APP_ROOT, 'node_modules', 'mermaid', 'dist', 'mermaid.min.js'),
    ];
    const mermaidSrc = mermaidCandidates.find((p) => fs.existsSync(p));
    try {
      // 直接加载预览页并从 file:// 引用本地 mermaid.min.js
      const mermaidUri = mermaidSrc ? `file:///${mermaidSrc.replace(/\\/g, '/')}` : '';
      win.loadURL(
        'data:text/html;charset=utf-8,' +
        encodeURIComponent(getMermaidPreviewHtml(code, mermaidUri, isDark))
      );
    } catch (err) {
      win.loadURL(
        'data:text/html;charset=utf-8,' +
        encodeURIComponent(getMermaidErrorHtml(code, String(err)))
      );
    }
  }
}
