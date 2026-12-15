/**
 * VSCodeUIHost - VS Code 侧的对话 webview 宿主能力实现（implements UIHost）
 *
 * 由原 VSCodeUI 的宿主部分（buildHost + webview 生命周期 + Mermaid 面板 +
 * 虚拟文档回调）整体迁入。core 与 UI 的事件通信不经过本类：
 * 它只实现 UIHost；总线订阅在 src/host/WebViewUI.ts。
 *
 * 硬约束：本文件不能放进 src/host/ 目录。electron/tsconfig.json 的 include
 * 含 ../src/host/ 下所有 ts，放进去会被 electron 侧编译，而本文件
 * 依赖 vscode API，会直接编译失败。
 */


import * as vscode from 'vscode';
import * as fs from 'node:fs';
import type { UIHost, WebviewViewHandle, WorkspaceChange } from './host/UIHost.js';
import type { CoreEvent } from './shared/AssistantEventBus.js';
import type { WebviewMessage } from './host/webviewMessages.js';
import { sameWorkspaceRef, type WorkspaceRef } from './host/workspaceRef.js';
import { getMermaidErrorHtml, getMermaidPreviewHtml } from './host/mermaidHtml.js';
import { MERMAID_PANEL_ID } from './config/project.js';
import { DocumentManager } from './VSCodeUIHost/documentManager.js';
import type { ShowContentInVirtualDocumentEvent, ShowDiffInVirtualDocumentEvent } from './host/ui/types.js';
import { isImageFile } from './host/imageFiles.js';
import { writeSettingsJson } from './host/settingsFile.js';
import type { MountProxyTarget } from './host/mountProxyInstall.js';
import { bundledProxyPathFor, isLocalMountProxyInstalled, resolveTarget } from './host/mountProxyTarget.js';
import {
  coreDeployDirPath,
  readCoreFingerprint,
  resolveCoreBinary,
} from './host/standalone/coreBinary.js';

export class VSCodeUIHost implements UIHost {
  private webviewView: vscode.WebviewView | undefined;
  private extensionUri: vscode.Uri = vscode.Uri.file('');
  private _windowStateRegistered: boolean = false;
  // VS Code 专有：虚拟文档管理（预览句柄由 DocumentManager 持有）
  private readonly documentManager: DocumentManager;

  constructor(private readonly outputChannel: vscode.OutputChannel) {
    this.documentManager = new DocumentManager(outputChannel);
  }

  // ===================== bootstrap 专用接线（不属于 UIHost）=====================

  setExtensionUri(uri: vscode.Uri): void {
    this.extensionUri = uri;
  }

  setWebviewView(webviewView: vscode.WebviewView): void {
    this.webviewView = webviewView;
  }

  registerWindowStateListener(_context: vscode.ExtensionContext): void {
    if (this._windowStateRegistered) {
      return;
    }
    this._windowStateRegistered = true;
    // 不再注册任何监听器
  }

  /** 设置显示内容虚拟文档的回调 */
  setShowContentInVirtualDocumentCallback(callback: (event: ShowContentInVirtualDocumentEvent) => void | Promise<void>): void {
    this.documentManager.setShowContentCallback(callback);
  }

  /** 设置显示 diff 虚拟文档的回调 */
  setShowDiffInVirtualDocumentCallback(callback: (event: ShowDiffInVirtualDocumentEvent) => void | Promise<void>): void {
    this.documentManager.setShowDiffCallback(callback);
  }

  // ===================== UIHost 实现 =====================

  sendToWebview(message: WebviewMessage): void {
    try {
      this.webviewView?.webview.postMessage(message);
    } catch (err) {
      this.outputChannel?.appendLine(`[VSCodeUIHost] postToWebview error: ${err}`);
    }
  }

  // 单视图宿主：广播与直发都落到唯一的 webview（句柄不参与路由）
  broadcastToWebviews(message: WebviewMessage): void {
    this.sendToWebview(message);
  }

  sendToWebviewView(_view: WebviewViewHandle, message: WebviewMessage): void {
    this.sendToWebview(message);
  }

  // 单视图宿主：无论是否指定视图，都下发到唯一的 webview
  onThemeChanged(_view: WebviewViewHandle | null): void {
    this.sendToWebview({
      type: 'setTheme',
      theme: this.isDarkTheme() ? 'dark' : 'light',
    });
  }

  log(...args: unknown[]): void {
    this.outputChannel?.appendLine(args.map(a => String(a)).join(' '));
  }

  getWorkspacePath(): string | undefined {
    return this.getWorkspaceRef()?.path;
  }

  /**
   * 当前工作区引用：取第一个工作区文件夹的 URI。
   *
   * VS Code 的 workspace URI 是取值的来源（`docs/core/client-connection.md` 第 4 节）：
   * `scheme` 取 URI 的 scheme，`endpoint` 由 authority 解析，`path` 取 URI 的 path。
   * 当前只支持本地（file）连接；非 file scheme 的 endpoint 只登记取值，不实现传输。
   */
  getWorkspaceRef(): WorkspaceRef | undefined {
    const uri = vscode.workspace.workspaceFolders?.[0]?.uri;
    if (!uri) return undefined;
    return {
      scheme: uri.scheme,
      path: uri.fsPath,
      endpoint: uri.scheme === 'file' || !uri.authority
        ? null
        : { host: uri.authority, port: null, user: null, auth: null },
    };
  }

  /** VS Code 是单工作区宿主：打开集合至多一项 */
  getOpenWorkspaceRefs(): readonly WorkspaceRef[] {
    const ref = this.getWorkspaceRef();
    return ref ? [ref] : [];
  }

  /** 单视图宿主：任何视图都属于当前工作区（specs/023 FR-007 的过滤口径） */
  getWorkspaceRefForView(_view: WebviewViewHandle | null): WorkspaceRef | undefined {
    return this.getWorkspaceRef();
  }

  /** 工作区文件夹变化：第一个文件夹的换入 / 换出映射为 opened / closed */
  onWorkspaceChanged(listener: (change: WorkspaceChange) => void): () => void {
    let current = this.getWorkspaceRef();
    const subscription = vscode.workspace.onDidChangeWorkspaceFolders(() => {
      const next = this.getWorkspaceRef();
      if (current && (!next || !sameWorkspaceRef(current, next))) {
        listener({ type: 'closed', ref: current, closeMode: 'close' });
      }
      if (next && (!current || !sameWorkspaceRef(current, next))) {
        listener({ type: 'opened', ref: next });
      } else if (next) {
        listener({ type: 'activated', ref: next });
      }
      current = next;
    });
    return () => subscription.dispose();
  }

  isDarkTheme(): boolean {
    const kind = vscode.window.activeColorTheme.kind;
    return kind === vscode.ColorThemeKind.Dark || kind === vscode.ColorThemeKind.HighContrast;
  }

  getLocale(): string {
    return vscode.env.language;
  }

  async openFile(
    filePath: string,
    target: import('./host/UIHost.js').LineSelection | null,
    // 来源视图只服务远程工作区的机器归属解析；VS Code 宿主工作区引用恒为本地
    // （endpoint 为 null），打开逻辑本就不经工作区解析，接受契约参数但不使用
    _view: import('./host/UIHost.js').WebviewViewHandle | null,
    // 链接来源只服务 Electron 的初始视图 / 选中口径（specs/066）；VS Code 维持
    // 「打开并选中行区间」的既有行为，接受契约参数但不使用
    _linkSource: import('./host/webviewMessages.js').OpenFileLinkSource,
  ): Promise<void> {
    const selectedLines = target;
    const uri = vscode.Uri.file(filePath);

    // 图片文件直接交给默认编辑器（内置图片预览）打开。
    // 图片是二进制内容，openTextDocument 会抛
    // "File seems to be binary and cannot be opened as text"。
    if (isImageFile(filePath)) {
      await vscode.commands.executeCommand('vscode.open', uri);
      return;
    }

    // 其他二进制文件同样无法用 openTextDocument 打开，退回到 vscode.open。
    let doc: vscode.TextDocument;
    try {
      doc = await vscode.workspace.openTextDocument(uri);
    } catch (err) {
      this.outputChannel?.appendLine(
        `[VSCodeUIHost] openTextDocument failed, fallback to vscode.open: ${filePath} (${err})`
      );
      await vscode.commands.executeCommand('vscode.open', uri);
      return;
    }

    const editor = await vscode.window.showTextDocument(doc);
    if (selectedLines) {
      const startLine = selectedLines.start - 1;
      const endLine = selectedLines.end - 1;
      const start = new vscode.Position(startLine, 0);
      const end = new vscode.Position(endLine, editor.document.lineAt(endLine).text.length);
      editor.selection = new vscode.Selection(start, end);
      editor.revealRange(new vscode.Range(start, end), vscode.TextEditorRevealType.InCenter);
    }
  }

  async showVirtualDocument(content: string, title: string): Promise<void> {
    const callback = (this.documentManager as any).onShowContentInVirtualDocumentCallback;
    if (typeof callback === 'function') {
      await callback({ content, title });
    } else {
      this.log('[VSCodeUIHost] Warning: No callback registered for showVirtualDocument');
    }
  }

  async showDiff(options: import('./host/UIHost.js').ShowDiffOptions): Promise<void> {
    await this.documentManager.showDiff(options as any);
  }

  async openMermaidPreview(code: string): Promise<void> {
    this.openMermaidPreviewPanel(code);
  }

  /**
   * VS Code 的编辑器 / 预览标签自身随文件更新，不需要宿主侧刷新通道。
   * 该成员存在是为了让 `WebViewUI` 的 CoreEvent 处理器有统一出口（specs/018）。
   */
  onWorkspaceFileChanged(_event: Extract<CoreEvent, { type: 'workspaceFileChanged' }>): void {
    // 有意 no-op：VS Code 宿主没有独立查看器窗口。
  }

  /**
   * VS Code 宿主没有侧栏文件浏览器，没有「Write 新建 → 刷新文件树」的消费方。
   * 该成员存在是为了让 `WebViewUI` 的 CoreEvent 处理器有统一出口（specs/030）。
   */
  onToolResult(_event: Extract<CoreEvent, { type: 'toolResult' }>): void {
    // 有意 no-op：VS Code 宿主没有侧栏文件浏览器。
  }

  closePreview(): void {
    this.documentManager.closePreview();
  }

  async openExternalUrl(url: string): Promise<void> {
    try {
      await vscode.env.openExternal(vscode.Uri.parse(url));
    } catch (err) {
      this.log(`[VSCodeUIHost] Failed to open external URL: ${err}`);
    }
  }

  async saveTextFile(content: string, options: import('./host/UIHost.js').SaveFileOptions): Promise<import('./host/UIHost.js').SaveFileResult> {
    const path = require('path') as typeof import('path');
    const os = require('os') as typeof import('os');
    const baseDir = vscode.workspace.workspaceFolders?.[0]?.uri.fsPath ?? os.homedir();
    const filters: { [name: string]: string[] } = {};
    for (const filter of options?.filters ?? []) {
      filters[filter.name] = filter.extensions;
    }
    try {
      const uri = await vscode.window.showSaveDialog({
        title: options?.title,
        defaultUri: vscode.Uri.file(path.join(baseDir, options?.defaultFileName ?? 'untitled.txt')),
        filters,
      });
      if (!uri) {
        return { success: false, canceled: true };
      }
      const fs = require('fs') as typeof import('fs');
      await fs.promises.writeFile(uri.fsPath, content, 'utf-8');
      return { success: true, filePath: uri.fsPath };
    } catch (err) {
      this.log(`[VSCodeUIHost] saveTextFile failed: ${err}`);
      return { success: false, canceled: false, error: String(err) };
    }
  }

  /** 当前活跃会话读取器（bootstrap 注入，读 WebViewUI 维护的 UI 状态） */
  getActiveSessionId: () => string | undefined = () => undefined;

  // VS Code 是单视图，只有一个 webview，没有可关闭的会话视图：
  // webview 侧由 canCloseConversation(hostInfo) 判定为 false，不渲染关闭按钮 → 空实现
  async closeConversationView(): Promise<void> {
    /* 空实现 */
  }

  // settings.json 的写入口（core 只读不写；两个宿主共用同一份实现）
  updateSettingsJson(mutator: (cfg: Record<string, any>) => void | Record<string, any>): Promise<void> {
    return writeSettingsJson(mutator);
  }

  // ===================== 挂载代理部署（specs/051）=====================

  /**
   * 解析该会话的部署目标（FR-004 / FR-009）。
   *
   * VS Code 扩展只服务本机工作区，没有远端工作区，因此目标要么是本地、要么不存在。
   * 「不存在」只应发生在非 Linux 宿主上——那种平台 Core 本就不会报 `deployable`
   * （`work_view_unsupported.rs` 的能力恒不可用），走到这里说明接线不一致。
   */
  async resolveMountProxyTarget(sessionId: string): Promise<MountProxyTarget | null> {
    const ref = this.workspaceRefForSession(sessionId);
    if (!ref) return null;
    return resolveTarget({
      workspaceRef: ref,
      extensionPath: this.extensionUri.fsPath,
      // 按目标平台定位产物：VS Code 只服务本机，因此入参就是宿主平台
      resolveBundledProxy: (platform, arch) => {
        if (platform !== process.platform || arch !== process.arch) return null;
        return bundledProxyPathFor(resolveCoreBinary(this.extensionUri.fsPath));
      },
      readBundledBytes: async (bundledPath) => new Uint8Array(await fs.promises.readFile(bundledPath)),
      isInstalledLocally: () => isLocalMountProxyInstalled(),
      // VS Code 侧没有远端工作区：给 null 让远端分支报错而不是猜一台机器
      remoteExec: async () => null,
      detectRemoteTarget: async () => ({ platform: process.platform, arch: process.arch }),
      // 远端槽位：VS Code 侧没有远端目标（`remoteExec` 恒给 null），走不到这里；
      // 仍按契约必选给出，派生逻辑与远端同一份（`coreBinary.ts`），不留猜测。
      remoteCoreDeployDir: (platform, arch) =>
        coreDeployDirPath(readCoreFingerprint(this.extensionUri.fsPath, platform, arch)),
    });
  }

  /**
   * 该会话的文件存储归属（specs/052 FR-001）。
   *
   * VS Code 宿主不提供 Overlay 能力：Core 侧 `work_view_unsupported` 的能力恒不可用，
   * 因此这里的会话恒为 `workspace`，打开对话永不进部署闸门。
   */
  sessionStorageOf(_sessionId: string): 'workspace' | 'isolated' {
    return 'workspace';
  }

  /**
   * 对话切换锁（specs/059 FR-007）：单视图宿主不需要宿主侧拦截。
   *
   * VS Code 只有一个 webview，对话树 / 历史按钮 / 新建入口都在这一个视图里，
   * 部署确认框的遮罩层与惰性已经把切换挡住——没有「视图之外的入口」可拦。
   * 空实现是明示的选择，不是漏接线（对比 Electron 的同名实现）。
   */
  setConversationSwitchLock(_sender: WebviewViewHandle | null, _locked: boolean, _reason: string): void {
    // no-op：单视图宿主的入口全在被遮罩的视图内
  }

  /**
   * 会话所属的工作区引用。
   *
   * VS Code 单工作区窗口：直接取当前工作区。会话与工作区的对应关系在 Core 侧，
   * 宿主只按「这个窗口开的是哪个目录」回答——一个窗口只有一个工作区。
   */
  private workspaceRefForSession(_sessionId: string): WorkspaceRef | undefined {
    return this.getWorkspaceRef();
  }

  /** 随包代理与 Core 产物同目录（FR-005「分发形态」） */
  private bundledMountProxyPath(): string {
    return bundledProxyPathFor(resolveCoreBinary(this.extensionUri.fsPath));
  }

  /** 读随包代理字节：内容经 stdin 进 root 侧（FR-005 第 1 条） */
  private async readBundledMountProxyBytes(): Promise<Uint8Array> {
    return new Uint8Array(await fs.promises.readFile(this.bundledMountProxyPath()));
  }

  // ===================== VS Code 专有：Mermaid 预览面板 =====================

  /** 创建或复用 Mermaid 预览面板 */
  private openMermaidPreviewPanel(code: string): void {
    const panelId = MERMAID_PANEL_ID;
    const existingPanel = vscode.window.tabGroups.all
      .flatMap(tg => tg.tabs)
      .find(tab => (tab.input as any)?.viewType === panelId);

    let panel: vscode.WebviewPanel;
    if (existingPanel) {
      panel = (existingPanel.input as any).webviewPanel as vscode.WebviewPanel;
      panel.reveal();
    } else {
      panel = vscode.window.createWebviewPanel(
        panelId,
        'Mermaid Preview',
        vscode.ViewColumn.Beside,
        {
          enableScripts: true,
          localResourceRoots: [
            vscode.Uri.joinPath(this.extensionUri, 'dist', 'webview', 'assets'),
          ],
        }
      );
    }

    // 获取本地 mermaid.min.js 的 webview URI
    const mermaidUri = panel.webview.asWebviewUri(
      vscode.Uri.joinPath(this.extensionUri, 'dist', 'webview', 'assets', 'mermaid.min.js')
    );

    try {
      panel.webview.html = getMermaidPreviewHtml(code, mermaidUri.toString(), this.isDarkTheme());
    } catch (err) {
      this.log(`[VSCodeUIHost] Mermaid preview error: ${err}`);
      panel.webview.html = getMermaidErrorHtml(code, String(err));
    }
  }
}
