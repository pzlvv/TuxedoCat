import fs from 'node:fs';
import path from 'node:path';
import type { Browser, BrowserContext, Page } from '@playwright/test';
import { CONFIG_DIR_NAME, LOG_FILE_NAME } from '../../src/config/project';
import { collectEnvironmentSecrets } from './testEnvironment';

/**
 * 失败现场取证：页面时间线 + 应用日志摘录。
 *
 * 为什么需要单独一层：`electron-ssh` 车道关 trace、不上传 test-results（凭证策略，见
 * [e2e/README.md「凭证不进 artifact」](../README.md#凭证不进-artifact)），应用侧日志又写在
 * 沙箱 home 里、`app.close()` 连目录一起删。于是「页面被关」这类失败在 CI 日志里只剩
 * Playwright 的一行 `Target page ... has been closed`：分不清是宿主销毁了视图、渲染进程
 * 崩溃，还是整个 app 退出（CI #291 的 remoteSshExecution「SSH 断连标红重连」即此形态）。
 *
 * 取证口径：
 * - **页面时间线**：测试进程侧就能观测到的事实（页面创建 / 关闭 / 崩溃 / CDP 断开），
 *   带相对时间与聊天视图绑定的工作区，用来区分「视图被销毁」与「整个 app 没了」；
 * - **应用日志**：沙箱 home 下的 `fileLogger` 文件（`[chat-view] render-process-gone`
 *   这类只落盘的证据）+ 子进程 stdout/stderr 环形缓冲（`[main] workspace unavailable`
 *   这类只打 console 的落定）；
 * - 两者都**只留生命周期行**、有行数 / 字符上限，并按 `environments.json` 的凭证脱敏
 *   （stdout 同样会进公开的 CI 日志）。
 */

/** 时间线条目上限（长用例 + 多视图，防无界增长） */
const MAX_TIMELINE_ENTRIES = 400;
/** 摘录行数上限：job 日志要能翻，不能被取证淹掉 */
const MAX_EXCERPT_LINES = 160;
/** 摘录字符上限 */
const MAX_EXCERPT_CHARS = 32_000;
/** 子进程输出环形缓冲的原始行数（过滤前；过滤在取证时才做） */
export const APP_OUTPUT_BUFFER_LINES = 2_000;

/**
 * 生命周期行白名单：视图 / 连接 / Core / 主进程落定。
 *
 * 消息流与工具输出占 app 日志的绝大多数，放进来只会把真证据挤出上限。新增诊断行时
 * 若前缀不在名单里，取证就看不到它——加前缀比放宽这里便宜。
 */
const LIFECYCLE_LINE = new RegExp([
  '\\[workspace-tab\\]',
  '\\[chat-view\\]',
  '\\[remote-workspace\\]',
  '\\[main\\]',
  '\\[client\\]',
  '\\[ssh\\]',
  'render-process-gone',
  'unresponsive',
  'markUnavailable',
  'workspace unavailable',
  'No Connection',
  'Core 进程',
  'reconnect',
  // 提交链路的落定行（`webviewMessageHandler`）：判「模型请求 0 条」时靠它们区分
  // 「消息没到宿主」「被裁决拒绝 / 丢弃」「已受理进了引擎」，不放宽整个
  // [WebviewMessageHandler] 前缀（每帧收发的 Received from webview 会把证据挤掉）
  'User message received',
  '提交裁决失败',
  '丢弃一条已受理但没有可用视图的消息',
  '收到空提交',
].join('|'));

/** 页面时间线的一条记录（`at` 是相对取证起点的毫秒数） */
export interface PageTimelineEntry {
  at: number;
  kind: 'open' | 'close' | 'crash' | 'disconnected';
  /** 视图种类（见 {@link describePageUrl}） */
  what: string;
  /** 聊天视图绑定的工作区路径；非聊天视图为空串 */
  workspace: string;
}

/** 把页面 URL 归一成可读的视图种类（时间线要短，贴全文只会刷屏） */
export function describePageUrl(url: string): string {
  if (url.includes('dist/webview/index.html')) return 'webview';
  if (url.includes('dist/sidebar/index.html')) return 'sidebar';
  if (url.includes('dist/titlebar/index.html')) return 'titlebar';
  if (url.startsWith('data:text/html')) return 'data(占位页/消息框)';
  if (url === 'about:blank') return 'about:blank';
  return url.length > 80 ? `${url.slice(0, 77)}...` : url;
}

/**
 * 页面创建 / 关闭 / 崩溃 / CDP 断开的时间线。
 *
 * 为什么值得单独记：Electron 宿主里每个视图都是独立 page target，Playwright 的
 * `page closed` 只说明目标没了，**不说明谁关的**。时间线能回答三个关键问题：
 * 关掉的是聊天视图还是占位页 / 侧栏；它活了多久；关掉前后有没有新建（被替换）
 * 或紧接着 CDP 断开（整个 app 没了）。
 */
export class PageTimeline {
  private readonly entries: PageTimelineEntry[] = [];
  private readonly startedAt = Date.now();
  private readonly watched = new Set<Page>();
  private readonly workspaceByPage = new Map<Page, string>();

  constructor(
    private readonly context: BrowserContext,
    private readonly browser: Browser,
  ) {}

  /** 挂监听：已存在的页面 + 之后创建的页面 + CDP 断开 */
  attach(): void {
    for (const page of this.context.pages()) this.watch(page);
    this.context.on('page', (page) => this.watch(page));
    this.browser.on('disconnected', () => {
      this.push({ kind: 'disconnected', what: 'CDP', workspace: '' });
    });
  }

  private watch(page: Page): void {
    if (this.watched.has(page)) return;
    this.watched.add(page);
    this.push({ kind: 'open', what: describePageUrl(page.url()), workspace: '' });
    // 聊天视图绑定的工作区由创建时注入的 --workspace= 决定（同 URL 的多个视图靠它区分）
    if (page.url().includes('dist/webview/index.html')) {
      void page
        .evaluate(() => {
          const api = (window as any).electronAPI;
          return api?.getWorkspacePath ? String(api.getWorkspacePath()) : '';
        })
        .then((workspace) => {
          if (workspace) this.workspaceByPage.set(page, workspace);
        })
        .catch(() => undefined);
    }
    page.on('close', () => {
      this.push({ kind: 'close', what: describePageUrl(page.url()), workspace: this.workspaceByPage.get(page) ?? '' });
      this.watched.delete(page);
      this.workspaceByPage.delete(page);
    });
    page.on('crash', () => {
      this.push({ kind: 'crash', what: describePageUrl(page.url()), workspace: this.workspaceByPage.get(page) ?? '' });
    });
  }

  private push(entry: Omit<PageTimelineEntry, 'at'>): void {
    this.entries.push({ at: Date.now() - this.startedAt, ...entry });
    if (this.entries.length > MAX_TIMELINE_ENTRIES) {
      this.entries.splice(0, this.entries.length - MAX_TIMELINE_ENTRIES);
    }
  }

  /** 渲染成取证行（`+15852ms close webview ws=ssh://...`） */
  format(): string[] {
    return this.entries.map(
      (entry) => `+${entry.at}ms ${entry.kind} ${entry.what}${entry.workspace ? ` ws=${entry.workspace}` : ''}`,
    );
  }
}

/** 沙箱 home 下的应用日志文件（`fileLogger` 的落点，见 `src/shared/Logger.ts`） */
export function appLogFile(homeDir: string): string {
  return path.join(homeDir, CONFIG_DIR_NAME, 'logs', LOG_FILE_NAME);
}

/**
 * 读应用日志里命中 {@link LIFECYCLE_LINE} 的行。
 *
 * 只读当前文件、不读轮转备份：一个用例的日志远小于 5MB 轮转阈值，用例内不会轮转。
 * 读不到（应用没起来 / 已清理）返回空，取证不抛错。
 */
export function readAppLogExcerpt(homeDir: string): { file: string; totalLines: number; lines: string[] } {
  const file = appLogFile(homeDir);
  let text: string;
  try {
    text = fs.readFileSync(file, 'utf8');
  } catch {
    return { file, totalLines: 0, lines: [] };
  }
  const all = text.split(/\r?\n/).filter((line) => line.length > 0);
  return { file, totalLines: all.length, lines: all.filter((line) => LIFECYCLE_LINE.test(line)) };
}

/** 从行集合里挑出生命周期行（子进程输出用；口径与日志文件一致） */
export function selectLifecycleLines(lines: readonly string[]): string[] {
  return lines.filter((line) => LIFECYCLE_LINE.test(line));
}

/** 取尾部 N 行并限字符数：失败现场看的是尾部，头部只是启动噪音 */
export function tailLines(lines: readonly string[], maxLines = MAX_EXCERPT_LINES): string[] {
  const tail = lines.slice(-maxLines);
  let chars = 0;
  const kept: string[] = [];
  for (let i = tail.length - 1; i >= 0; i -= 1) {
    chars += tail[i].length + 1;
    if (chars > MAX_EXCERPT_CHARS) break;
    kept.unshift(tail[i]);
  }
  return kept;
}

let cachedSecrets: string[] | null = null;

/**
 * 按 `environments.json` 的凭证脱敏。
 *
 * 名单缺省取自 {@link collectEnvironmentSecrets}（字段名命中 password / secret / token），
 * 同时替换 URI 编码形态——远端命令与 URL 里口令常以编码形态出现。
 *
 * `secrets` 可显式传入：单测据此锁定脱敏行为，不必依赖本机是否存在环境文件。
 *
 * **调用方一律写成 `(line) => redactSecrets(line)`**：`lines.map(redactSecrets)` 会把
 * 下标当 `secrets` 传进来（`number is not iterable`），CI #292 上就是这么把整份取证
 * 丢掉的。
 */
export function redactSecrets(text: string, secrets?: readonly string[]): string {
  cachedSecrets ??= collectEnvironmentSecrets();
  let out = text;
  for (const secret of secrets ?? cachedSecrets) {
    if (!secret) continue;
    out = out.split(secret).join('***');
    const encoded = encodeURIComponent(secret);
    if (encoded !== secret) out = out.split(encoded).join('***');
  }
  return out;
}

/** 取证报告的原始素材（各段由调用方分别兜底，缺一段不影响其余段） */
export interface DiagnosticsReport {
  /** 标题：用例标题 + 结果（失败 / 超时） */
  label: string;
  /** CDP 是否还连着（false = 整个 app 没了） */
  connected: boolean;
  /** 当前页面种类清单 */
  pages: readonly string[];
  homeDir: string;
  /** {@link PageTimeline.format} 的输出 */
  timeline: readonly string[];
  logFile: string;
  logTotalLines: number;
  /** 应用日志里命中生命周期行的原始行（未截断） */
  logLines: readonly string[];
  outputTotalLines: number;
  /** 子进程输出里命中生命周期行的原始行（未截断） */
  outputLines: readonly string[];
}

/**
 * 组装取证报告（纯函数）。
 *
 * 上限与脱敏只在这里发生：把它们从采集里分出来，才能在没有浏览器 / 没有应用的情况下
 * 单测锁住（`src/test/e2eAppDiagnostics.test.ts`）——取证只在失败时才跑，写错了没人会
 * 发现，而它承担的两件事（脱敏、有上限）都不允许出错。
 */
export function formatDiagnosticsReport(
  report: DiagnosticsReport,
  secrets?: readonly string[],
): string[] {
  const lines = [
    `[e2e-diag] ========== ${report.label} ==========`,
    `[e2e-diag] browser.connected=${report.connected} pages=${report.pages.length} ${JSON.stringify(report.pages)}`,
    `[e2e-diag] home=${report.homeDir}`,
    '[e2e-diag] 页面时间线（相对取证起点）:',
    ...report.timeline.map((line) => `[e2e-diag] ${line}`),
    `[e2e-diag] 应用日志（${report.logFile}，共 ${report.logTotalLines} 行，命中生命周期行 ${report.logLines.length} 行）:`,
    ...tailLines(report.logLines).map((line) => `[e2e-diag] ${line}`),
    `[e2e-diag] 应用输出（缓冲 ${report.outputTotalLines} 行，命中生命周期行 ${report.outputLines.length} 行）:`,
    ...tailLines(report.outputLines).map((line) => `[e2e-diag] ${line}`),
  ];
  return lines.map((line) => redactSecrets(line, secrets));
}
