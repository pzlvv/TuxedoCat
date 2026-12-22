import { spawn } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { randomUUID } from 'node:crypto';
import { chromium, type Browser, type BrowserContext, type Page, type TestInfo } from '@playwright/test';
import type { SerializedWorkspaceRef } from '../../src/host/workspaceState';
import { workspaceRefKey } from '../../src/host/workspaceRef';
import { CONFIG_DIR_NAME, EXTENSION_NAME } from '../../src/config/project';
import { TRAY_SOUND_DISABLE_ENV } from '../../electron/trayAttentionSound';
import type { MockLlm } from './mockLlmServer';
import { killSpawnedApp as killSpawnedAppProcess } from './processTeardown';
import {
  APP_OUTPUT_BUFFER_LINES,
  PageTimeline,
  describePageUrl,
  formatDiagnosticsReport,
  readAppLogExcerpt,
  selectLifecycleLines,
} from './appDiagnostics';

/**
 * CDP 握手（连上 DevTools 端点并建立协议层）的总预算。
 *
 * 所有车道的单用例上限是 60s（`e2e/playwright.config.ts` 的
 * `ELECTRON_APP_TEST_TIMEOUT_MS` / `SSH_TEST_TIMEOUT_MS`）：握手 + 后续等待都得装进
 * 这个窗口，否则挂住时用例以 `Test timeout` 收场、拿不到这条报错（run 49519682896
 * 的 AC-27 就是这样烧完 60s）。
 */
const CDP_HANDSHAKE_BUDGET_MS = 35_000;

/**
 * Electron 整应用启动器。
 *
 * 驱动方式：`chromium.connectOverCDP` 直连 Electron 的 DevTools 端点。
 * 标题栏 / 侧栏 / 聊天视图都是 WebContentsView，在 CDP 目标列表里以 page target
 * 暴露，因此可以用完整的 Playwright Page API 驱动（无需 `_electron` 的主进程桥）。
 *
 * 两个环境要点（探针实证，见 e2e/README.md 的「已知坑」）：
 * 1. **主窗口渲染器必须拉起**：应用的主 BrowserWindow 从不 loadURL（视图全挂在
 *    contentView 上），其 webContents 没有渲染进程，CDP 命令对其永不响应，会让
 *    Playwright 的页面初始化无限挂起。这里经 Node inspector（`--inspect=0`）在
 *    主进程里执行 `loadURL('about:blank')` 把渲染器拉起来。
 * 2. `--remote-debugging-port=0` / `--inspect=0` / `--remote-allow-origins=*` 必须
 *    放在入口文件**之前**（Chromium/Node 开关解析位置）。
 *
 * 隔离策略：
 * - `USERPROFILE`/`HOME`/`APPDATA` 指向临时目录：`~/<configDir>/`（settings.json、
 *   会话落盘）与 Electron userData（workspace-state.json）全部进沙箱
 * - Core 为 standalone（产品真实形态，前置 `npm run build:core`）；
 *   LLM 指向本地 mock SSE 服务器
 * - `--multi-instance=<id>` + `--workspace=<dir>`：跳过单实例锁、启动即打开工作区
 */

interface ChatPageOptions {
  /** 只匹配绑定工作区路径包含该子串的视图 */
  workspaceIncludes?: string;
  /**
   * 只匹配自身会话 id 包含该子串的视图（`window.__currentSessionId`）：打开某条对话后，
   * 预加载的「新建对话」备用视图与目标视图并存，按「不在侧栏列表里」的兜底规则会误选前者。
   */
  sessionIncludes?: string;
  /** 只匹配空会话视图（消息区空态且会话已生成） */
  emptyState?: boolean;
}

export interface AppHandle {
  /** CDP 连接的 Browser（断开连接用 close，退出应用用 kill） */
  browser: Browser;
  /** 默认上下文：所有 webContents 页面都在其中 */
  context: BrowserContext;
  /**
   * 活动聊天视图。多视图宿主下同屏有多个聊天页（当前会话、预热备用、非活动
   * 工作区预载），按「绑定工作区 + 自身会话 + 侧栏列表」组合解析；切换会话 /
   * 工作区 / 新建对话后应重新获取。
   */
  chatPage(opts?: ChatPageOptions, timeoutMs?: number): Promise<Page>;
  /**
   * 按会话 id 确定性等待聊天视图（`window.__currentSessionId` 匹配且 rAF 活着）。
   *
   * 多视图宿主下 `chatPage()` 在新视图尚未完成启动时会竞态解析回旧视图；侧栏切换
   * 后要拿子会话自己的视图就用本方法。
   *
   * 额外要求 rAF 活着：会话 id 可能先落在尚未挂载的视图上（宿主还没把它 setBounds
   * 进窗口），未挂载视图的 rAF 暂停但仍报 visible，Playwright 点击的 stable 检查
   * 要两帧 rAF、永远等不到（CI 慢机上挂满用例超时的机制）。rAF 活着的才是已挂载、
   * 可交互的那个视图。
   */
  sessionPage(sessionId: string): Promise<Page>;
  /** 标题栏视图 */
  titlebarPage(): Promise<Page>;
  /** 侧栏视图（悬浮窗模式下被移除，可能等待超时） */
  sidebarPage(): Promise<Page>;
  /** 按子串等待页面出现（每次调用重新枚举 context.pages()） */
  waitForPage(urlIncludes: string, timeout?: number): Promise<Page>;
  /** 结束应用并断开连接 */
  close(): Promise<void>;
  /**
   * 失败现场取证：页面时间线 + 应用日志摘录（只留生命周期行、有上限、按
   * `environments.json` 的凭证脱敏）。打 stdout（CI 日志），同时写 `outputFile` 一份。
   *
   * **必须早于 `close()`**：沙箱 home 随 close 删除，应用日志就在里面。`afterEach`
   * 一律走 `closeAppAfterTest`，不要自己调 close。
   */
  dumpDiagnostics(label: string, outputFile?: string): Promise<void>;
  /** 在主进程执行表达式（Node inspector 直连；注入测试钩子用） */
  evaluateInMain(expression: string): Promise<unknown>;
  /** 临时目录（USERPROFILE 沙箱），用例可直接检查会话落盘 */
  homeDir: string;
  workspaceDir: string;
  /** 隔离 userData 里的 workspace-state.json（预置 / 断言宿主落盘状态用） */
  stateFile: string;
}

function writeSettings(homeDir: string, mockLlm: MockLlm, agentMode: 'manual' | 'risk' | 'auto'): void {
  const configDir = path.join(homeDir, CONFIG_DIR_NAME);
  fs.mkdirSync(configDir, { recursive: true });
  fs.writeFileSync(path.join(configDir, 'settings.json'), JSON.stringify({
    llm: {
      activeProvider: 'mock',
      providers: {
        mock: {
          baseURL: mockLlm.baseURL,
          apiKey: 'sk-e2e-test',
          models: ['mock-model'],
          defaultModel: 'mock-model',
          modelConfigs: {
            'mock-model': { apiType: 'OpenAI', context: 128000, output: 4096 },
          },
        },
      },
      thinking_effort: 'off',
      webSearch: false,
      enableUsageStats: false,
    },
    // manual：Write/Edit/Bash 全部弹权限确认，覆盖 US-18 场景；
    // 子代理并发用例（specs/005）传 auto 让 Agent 调用免确认自动执行
    defaultAgentMode: agentMode,
    uiLanguage: 'zh',
  }, null, 2));
}

interface SpawnedApp {
  child: ReturnType<typeof spawn>;
  nodeWs: string;
  devtoolsWs: string;
  homeDir: string;
  /** 隔离 userData 里的 workspace-state.json（预置 / 断言宿主落盘状态用） */
  stateFile: string;
  /** home 是否由 close 清理（`keepHomeOnClose` / `reuseHomeDir` 时归用例所有） */
  ownsHomeDir: boolean;
  /** 子进程 stdout/stderr 的环形缓冲（失败取证用，见 appDiagnostics.ts） */
  outputBuffer: string[];
}

/**
 * 杀掉 spawn 出来的应用进程树并清理沙箱 home。
 *
 * 两处共用：正常收尾（`close`）与**启动失败**（CDP 握手三次都超时）。后者此前没人收尸，
 * 实测会留下完整的 Electron 进程树 + 沙箱 home；而垂死的 Electron 进程与下一个实例争
 * CPU 正是「时序敏感断言偶发超时」的已知成因（见 `close` 的原注释），于是泄漏会自我放大。
 *
 * 实现抽在 `processTeardown.ts`：那里只依赖 `node:child_process`，单测能直接执行
 * （`src/test/e2eProcessTeardown.test.ts`）。POSIX 上必须杀进程组——只 kill 主进程会留下
 * 孤儿（`specs/defects/e2e-linux-teardown-leaves-orphans.md` 的实测）。
 */
async function killSpawnedApp(spawned: SpawnedApp): Promise<void> {
  await killSpawnedAppProcess({
    child: spawned.child,
    ownsHomeDir: spawned.ownsHomeDir,
    homeDir: spawned.homeDir,
  });
}

/** 等待子进程输出里出现某行（stderr + stdout 合并监听） */
function waitForOutput(
  child: { stderr: NodeJS.ReadableStream | null; stdout: NodeJS.ReadableStream | null },
  re: RegExp,
  timeoutMs: number,
): Promise<string> {
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error(`等待输出超时: ${re}`)), timeoutMs);
    let buf = '';
    const onData = (d: Buffer): void => {
      buf += d.toString();
      const m = buf.match(re);
      if (m) {
        clearTimeout(timer);
        resolve(m[1]);
      }
    };
    child.stderr?.on('data', onData);
    child.stdout?.on('data', onData);
  });
}

async function spawnApp(options: {
  repoRoot: string;
  mockLlm: MockLlm;
  workspaceDir: string;
  /** 本地项传路径字符串；远程项传 `SerializedWorkspaceRef`（含 endpoint 与凭证） */
  openWorkspaces?: Array<string | SerializedWorkspaceRef>;
  activeWorkspace?: string | SerializedWorkspaceRef;
  /**
   * 预置 workspace-state.json 的其余字段（如 recentSshConnections）。
   * 只预置字段不开工作区时照常走 `--workspace=` 启动，字段由主进程读盘带上。
   */
  stateOverrides?: Record<string, unknown>;
  /** 权限模式（缺省 manual：工具调用弹确认）；auto 让工具免确认自动执行 */
  agentMode?: 'manual' | 'risk' | 'auto';
  /**
   * 复用既有沙箱 home（缺省每次新建 mkdtemp）：跨重启用例（离场完成 / 状态恢复）
   * 第二次启动必须落在同一个 home 上，否则会话落盘对不上号。
   */
  reuseHomeDir?: string;
  /** close 时不清理沙箱 home：第一段启动要给第二段留会话落盘（跨重启用例用） */
  keepHomeOnClose?: boolean;
}): Promise<SpawnedApp> {
  const createdHomeDir = !options.reuseHomeDir;
  const homeDir = options.reuseHomeDir ?? await fs.promises.mkdtemp(path.join(os.tmpdir(), 'tuxedo-e2e-home-'));
  let child: ReturnType<typeof spawn> | null = null;
  try {
    writeSettings(homeDir, options.mockLlm, options.agentMode ?? 'manual');

    // 实例后缀必须与 main.ts 的过滤规则一致（[^A-Za-z0-9_-] 剔除 + 截断 32），
    // 预置 workspace-state.json 的目录名要和它完全相同
    const instanceId = randomUUID().replace(/-/g, '').slice(0, 12);
    // Electron 的 appData 按平台解析：Windows 读 %APPDATA%，Linux 走 $XDG_CONFIG_HOME
    // （下面显式钉住）或 ~/.config，不认 APPDATA——那是 Windows 专属环境变量。沙箱里
    // 预置 / 断言的 workspace-state.json 必须落应用真正读写的那个 appData 之下
    const roamingDir = process.platform === 'win32'
      ? path.join(homeDir, 'AppData', 'Roaming')
      : path.join(homeDir, '.config');
    await fs.promises.mkdir(roamingDir, { recursive: true });
    const userDataDir = path.join(roamingDir, `${EXTENSION_NAME}-multi-` + instanceId);
    const stateFile = path.join(userDataDir, 'workspace-state.json');

    if ((options.openWorkspaces && options.openWorkspaces.length > 0) || options.stateOverrides) {
      // 预置打开集合 / 额外字段：写隔离 userData 的 workspace-state.json，启动时恢复标签页。
      // 活动项是引用对象时必须写 activeWorkspaceKey（主进程按去重键回查；旧字段
      // activeWorkspace 只认本地路径字符串，对象会被忽略）
      const active = options.activeWorkspace ?? options.openWorkspaces?.[options.openWorkspaces.length - 1];
      const activeIsRef = typeof active === 'object' && active !== null;
      await fs.promises.mkdir(userDataDir, { recursive: true });
      await fs.promises.writeFile(stateFile, JSON.stringify({
        windowMode: 'normal',
        theme: 'dark',
        ...options.stateOverrides,
        openWorkspaces: options.openWorkspaces ?? [],
        activeWorkspaceKey: activeIsRef
          ? workspaceRefKey(active as SerializedWorkspaceRef as Parameters<typeof workspaceRefKey>[0])
          : null,
        activeWorkspace: typeof active === 'string' ? active : null,
      }));
    }

    const env: NodeJS.ProcessEnv = {
      ...process.env,
      USERPROFILE: homeDir,
      HOME: homeDir,
      APPDATA: roamingDir,
      // Electron 在 Linux 上从 XDG_CONFIG_HOME 推 appData：显式钉住，不受开发机
      // 全局变量影响（Windows 不读它，无副作用）
      XDG_CONFIG_HOME: path.join(homeDir, '.config'),
      DISABLE_AUTO_COMPACT: '1',
      // 整应用用例在开发机上跑，会话结束会触发托盘提醒音——关掉它，
      // 免得与开发机上真实运行的应用（或用户正在听的其它声音）撞在一起
      [TRAY_SOUND_DISABLE_ENV]: '1',
    };
    delete env.ELECTRON_RUN_AS_NODE;

    const args: string[] = [
      // Chromium/Node 开关必须在入口文件之前
      '--inspect=0',
      '--remote-debugging-port=0',
      '--remote-allow-origins=*',
      // 不依赖 /dev/shm：自托管 runner 的宿主 /dev/shm 只有 1.9G 且被非 e2e 进程占到
      // 81% 时，Chromium 共享内存分配失败会直接 CHECK 崩（实测主进程 trap invalid opcode、
      // 渲染/线程池进程 trap int3，Playwright 报 Target crashed / Target page closed，见
      // run 49477192061）。放到 /tmp 后不再受 /dev/shm 剩余空间影响（Linux 才需要）。
      ...(process.platform === 'linux' ? ['--disable-dev-shm-usage'] : []),
      path.join(options.repoRoot, 'dist-electron', 'main.cjs'),
      '--no-sandbox',
      `--multi-instance=${instanceId}`,
    ];
    // 预置了打开集合时由状态文件恢复工作区，避免 --workspace 再追加
    if (!options.openWorkspaces || options.openWorkspaces.length === 0) {
      args.push(`--workspace=${options.workspaceDir}`);
    }

    const childProcess = spawn(require('electron') as unknown as string, args, {
      env,
      cwd: options.repoRoot,
      stdio: ['pipe', 'pipe', 'pipe'],
      // POSIX：让 Electron 自成进程组，关闭时才能整组杀掉（否则 GPU / renderer / Core
      // 子进程会变孤儿，与下一条用例争 CPU——见 specs/defects/e2e-linux-teardown-leaves-orphans.md）。
      // Windows 上该选项会新开控制台窗口，必须排除。
      detached: process.platform !== 'win32',
    });
    child = childProcess;
    // 应用输出始终进环形缓冲：失败取证要能看到只打 console 的落定行
    // （`[main] workspace unavailable` 这类），而 E2E_DEBUG 只在本地手动排查时开——
    // CI 上默认什么都不留，失败日志里只剩 Playwright 的一行报错。
    const outputBuffer: string[] = [];
    const record = (chunk: Buffer, prefix: string): void => {
      for (const line of chunk.toString('utf8').split(/\r?\n/)) {
        if (!line.trim()) continue;
        outputBuffer.push(`${prefix}${line}`);
      }
      if (outputBuffer.length > APP_OUTPUT_BUFFER_LINES) {
        outputBuffer.splice(0, outputBuffer.length - APP_OUTPUT_BUFFER_LINES);
      }
    };
    childProcess.stdout.on('data', (d: Buffer) => {
      record(d, '');
      // E2E_DEBUG=1 时把应用主进程日志透传到测试输出（排查 core / 权限链路）
      if (process.env.E2E_DEBUG) process.stderr.write(`[app] ${d}`);
    });
    childProcess.stderr.on('data', (d: Buffer) => {
      record(d, '[stderr] ');
      if (process.env.E2E_DEBUG) process.stderr.write(`[app-err] ${d}`);
    });
    childProcess.stderr.resume();
    childProcess.stdout.resume();

    const nodeWs = await waitForOutput(childProcess, /Debugger listening on (ws:\/\/\S+)/, 30_000);
    const devtoolsWs = await waitForOutput(childProcess, /DevTools listening on (ws:\/\/\S+)/, 30_000);
    return {
      child: childProcess,
      nodeWs,
      devtoolsWs,
      homeDir,
      stateFile,
      outputBuffer,
      ownsHomeDir: !options.reuseHomeDir && !options.keepHomeOnClose,
    };
  } catch (error) {
    // 启动失败必须收尸：writeSettings / 等待握手输出 / spawn 任一步抛出时还没有 AppHandle，
    // 调用方的 catch 无从关闭——留下的是整棵 Electron 进程树与沙箱 home
    // （`--disable-dev-shm-usage` 下子进程占着 /tmp 的共享内存块，逐条累积会把 tmpfs
    // 配额吃满，下一条启动在 writeSettings 就撞 EDQUOT）。
    if (child) {
      await killSpawnedAppProcess({ child, ownsHomeDir: createdHomeDir, homeDir });
    } else if (createdHomeDir) {
      await fs.promises.rm(homeDir, { recursive: true, force: true }).catch(() => undefined);
    }
    throw error;
  }
}

/** 经 Node inspector 在主进程执行表达式（拉起主窗口渲染器） */
function evaluateInMain(nodeWs: string, expression: string, timeoutMs = 15_000): Promise<unknown> {
  return new Promise((resolve, reject) => {
    const ws = new WebSocket(nodeWs);
    const timer = setTimeout(() => {
      ws.close();
      reject(new Error('主进程 evaluate 超时'));
    }, timeoutMs);
    ws.onopen = () => {
      ws.send(JSON.stringify({ id: 1, method: 'Runtime.evaluate', params: { expression } }));
    };
    ws.onerror = () => {
      clearTimeout(timer);
      reject(new Error('Node inspector websocket 连接失败'));
    };
    ws.onmessage = (ev) => {
      clearTimeout(timer);
      try {
        resolve(JSON.parse(String(ev.data)));
      } catch {
        resolve(null);
      }
      ws.close();
    };
  });
}

export async function launchApp(options: {
  repoRoot: string;
  mockLlm: MockLlm;
  workspaceDir: string;
  openWorkspaces?: Array<string | SerializedWorkspaceRef>;
  activeWorkspace?: string | SerializedWorkspaceRef;
  stateOverrides?: Record<string, unknown>;
  /** 权限模式（缺省 manual：工具调用弹确认）；auto 让工具免确认自动执行 */
  agentMode?: 'manual' | 'risk' | 'auto';
  /** 复用既有沙箱 home（跨重启用例第二次启动用，见 `spawnApp` 同名注释） */
  reuseHomeDir?: string;
  /** close 时不清理沙箱 home（跨重启用例第一段启动用，见 `spawnApp` 同名注释） */
  keepHomeOnClose?: boolean;
  /**
   * 启动后等第一个聊天视图的上限（缺省 45s）。
   *
   * 远端工作区要先建链、引导 daemon、起 Core，再恢复会话树，CI 慢机上可能远超 45s：
   * `remoteSshExecution.spec.ts` 这类车道的恢复预算是 180s，但它写在
   * `chatPage(opts, timeoutMs)` 上——`launchApp` 返回前的这次等待必须先给足，
   * 否则调用方的预算根本走不到（`specs/defects/
   * e2e-launchapp-inner-chatpage-wait-ignores-caller-timeout.md`）。
   *
   * 缺省仍是 45s：不碰远端的车道（`electron-app`）视图启动即就绪，保持快速失败。
   */
  startupChatWaitMs?: number;
}): Promise<AppHandle> {
  const spawned = await spawnApp(options);

  let browser: import('@playwright/test').Browser | undefined;
  /**
   * 拿到 AppHandle 之前的任何失败都要收尸：杀 Electron 进程树并删沙箱 home。
   *
   * 此前只有握手与「等聊天视图」两条显式失败路径收尸，`evaluateInMain` 等路径抛出时
   * 整棵进程树（detached，自成进程组）连同 `--disable-dev-shm-usage` 落在 /tmp 的共享
   * 内存块都会留下；下一条用例正常，泄漏却逐条累积，最终把宿主 /tmp 的 tmpfs 配额吃满。
   */
  const failStartup = async (error: unknown): Promise<unknown> => {
    await browser?.close().catch(() => undefined);
    await killSpawnedApp(spawned);
    return error;
  };

  try {
    // 等主窗口创建完成再拉渲染器（窗口是 show:false 创建的，日志 showing window 后必然存在）
    await waitForOutput(spawned.child, /showing window/, 30_000).catch(() => undefined);
    await evaluateInMain(
      spawned.nodeWs,
      "(function(){try{const e=process.mainModule?process.mainModule.require('electron'):require('electron');"
        + "const wins=e.BrowserWindow.getAllWindows();let n=0;"
        + "for(const w of wins){if(!w.webContents.getURL()){w.webContents.loadURL('about:blank');n++;}}"
        + "return 'kicked '+n+'/'+wins.length;}catch(err){return 'ERR '+err.message;}})()",
    );
    // loadURL 异步提交，给渲染器一点拉起时间再连接
    await new Promise((r) => setTimeout(r, 800));
  } catch (error) {
    throw await failStartup(error);
  }

  // CDP 握手在负载下可能远超 30s（ws 已连上但 DevTools 协议层响应慢，实测超时）：
  // 连接建立是纯环境环节，超时后重连重试不掩盖任何产品缺陷，只把「慢」与「挂死」区分开。
  //
  // **重试总预算必须落在单用例上限之内**：所有车道的单用例上限是 60s
  // （`e2e/playwright.config.ts` 的 ELECTRON_APP_TEST_TIMEOUT_MS / SSH_TEST_TIMEOUT_MS），
  // 原先 `3 次 × 60s` 的组合根本跑不完第二轮——挂住时用例以 `Test timeout` 收场，
  // 连这条报错都看不到（run 49519682896 的 AC-27 就是 60s 整到点）。现在整段握手封顶
  // `CDP_HANDSHAKE_BUDGET_MS`，单次尝试取剩余预算内的上限，超时如实抛出。
  //
  // **失败必须杀掉子进程树并清沙箱**：`close` 只在拿到 AppHandle 之后才存在，握手
  // 阶段抛出时没有任何人负责收尸——实测留下过完整的 Electron 进程树（主进程 + GPU +
  // 网络 + 两个渲染进程）与沙箱 home，而 `close` 的注释本身就记着「垂死的 Electron
  // 进程与下一个实例争 CPU 会让时序敏感的断言偶发超时」：泄漏会自我放大，后续用例
  // 的 CDP 握手继续超时。这里用与 `close` 同一套 taskkill / 轮询等待。
  const handshakeStartedAt = Date.now();
  try {
    for (let attempt = 1; ; attempt++) {
      const remaining = CDP_HANDSHAKE_BUDGET_MS - (Date.now() - handshakeStartedAt);
      try {
        browser = await chromium.connectOverCDP(spawned.devtoolsWs, {
          timeout: Math.max(5_000, Math.min(20_000, remaining)),
        });
        break;
      } catch (error) {
        if (attempt >= 3 || CDP_HANDSHAKE_BUDGET_MS - (Date.now() - handshakeStartedAt) < 8_000) throw error;
        await new Promise((r) => setTimeout(r, 2_000));
      }
    }
  } catch (error) {
    // 把应用自己的最后输出贴进报错：自托管宿主上的启动即死（e2e/README.md 已知坑 20）
    // 光看 Playwright 的 `ECONNREFUSED` 分不出是进程自杀、崩在 GPU 还是被 OOM 带走。
    throw await failStartup(new Error(
      `应用启动失败（CDP 握手没连上）：${(error as Error).message}\n`
      + `--- 应用最后输出（缓冲 ${spawned.outputBuffer.length} 行，取末 20 行）---\n`
      + (spawned.outputBuffer.slice(-20).join('\n') || '（无输出）'),
    ));
  }
  if (!browser) {
    throw await failStartup(new Error('应用启动失败（CDP 握手没有返回浏览器连接）'));
  }
  const context = browser.contexts()[0];
  if (!context) {
    throw await failStartup(new Error('应用启动失败（CDP 已连接但没有浏览器上下文）'));
  }
  // 失败取证的页面时间线：`page closed` 只说明目标没了，时间线才说明关的是哪个视图、
  // 活了多久、关掉前后有没有新建（被替换）或紧接着 CDP 断开（整个 app 没了）
  const timeline = new PageTimeline(context, browser);
  timeline.attach();

  const waitForPage = (urlIncludes: string, timeout = 45_000): Promise<Page> =>
    new Promise<Page>((resolve, reject) => {
      const started = Date.now();
      const poll = (): void => {
        const found = context.pages().find((p) => p.url().includes(urlIncludes));
        if (found) {
          resolve(found);
          return;
        }
        if (Date.now() - started > timeout) {
          reject(new Error(`等待页面超时（URL 含 "${urlIncludes}"）。现有页面：${
            context.pages().map((p) => p.url()).join(', ')
          }`));
          return;
        }
        setTimeout(poll, 200);
      };
      poll();
    });

  /**
   * 解析「当前活动」的聊天视图（多视图宿主的固有难点，诊断脚本实证）：
   * 同屏存在多个聊天页（当前会话、预热备用视图、非活动工作区的预载视图），
   * 且 Electron 对未挂载的 WebContentsView 仍报告 `visibilityState=visible`、
   * `document.hasFocus()=true`，两者都不能作为判据。
   *
   * 确定性判据（组合使用）：
   * 1. 视图绑定的 `window.electronAPI.getWorkspacePath()`（创建时经 `--workspace=` 注入）
   * 2. 视图自己的 `window.__currentSessionId`（App.tsx 在会话切换时写入）
   * 3. 侧栏当前列出的会话集合与 `.item.active` 活动会话
   *
   * 解析优先级：工作区过滤 →（可选）空会话态过滤 → 会话不在侧栏列表（新建对话
   * 视图）→ 侧栏活动会话匹配 → 最后一个候选。
   */
  const waitForChatPage = (
    opts: ChatPageOptions = {},
    timeout = 45_000,
  ): Promise<Page> =>
    new Promise<Page>((resolve, reject) => {
      const started = Date.now();
      const poll = async (): Promise<void> => {
        const pages = context.pages().filter((p) => p.url().includes('dist/webview/index.html'));
        const annotated = await Promise.all(pages.map(async (p) => {
          try {
            return {
              page: p,
              ws: await p.evaluate(() => {
                const api = (window as any).electronAPI;
                return api?.getWorkspacePath ? String(api.getWorkspacePath()) : '';
              }),
              sid: await p.evaluate(() => ((window as any).__currentSessionId as string | null) ?? null),
              empty: await p.evaluate(() => document.querySelector('.messages-container-empty') !== null),
            };
          } catch {
            return null; // 页面正在销毁
          }
        }));

        let candidates = annotated.filter((c): c is NonNullable<typeof c> => c !== null);
        if (opts.workspaceIncludes) {
          candidates = candidates.filter((c) => c.ws.includes(opts.workspaceIncludes!));
        }
        if (opts.sessionIncludes) {
          // 按会话 id 选视图：打开某条对话后，预加载的「新建对话」备用视图与目标
          // 视图并存，按「不在列表里」的兜底规则会误选前者
          candidates = candidates.filter((c) => c.sid !== null && c.sid.includes(opts.sessionIncludes!));
        }
        if (opts.emptyState) {
          // 要求 sid 已生成：预热备用视图也是空态，但尚未激活（无会话），
          // 过早往里输入会绕过宿主的会话登记（诊断脚本实证的竞态）
          candidates = candidates.filter((c) => c.empty && !!c.sid);
        }
        if (candidates.length > 0) {
          // 侧栏列表（当前工作区）与活动会话
          const sidebar = context.pages().find((p) => p.url().includes('dist/sidebar/index.html'));
          let listed = new Set<string>();
          let activeId: string | null = null;
          if (sidebar && !sidebar.isClosed()) {
            try {
              const info = await sidebar.evaluate(() => ({
                // 标题过滤列表（.item）与内容搜索结果分组（.group / .group-head.active）都算
                // 当前列出的会话：搜索内容态下没有 .item，仍要能定位活动会话视图。
                ids: Array.from(
                  document.querySelectorAll('#list .item[data-session-id], #list .group[data-session-id]'),
                ).map((el) => el.getAttribute('data-session-id') ?? ''),
                active: document.querySelector(
                  '#list .item.active[data-session-id], #list .group-head.active[data-session-id]',
                )?.getAttribute('data-session-id') ?? null,
              }));
              listed = new Set(info.ids.filter(Boolean));
              activeId = info.active;
            } catch { /* 侧栏正被移除（悬浮窗切换） */ }
          }
          const pick =
            // 已打开的会话视图：侧栏活动项匹配——优先于「不在列表」规则：内容搜索结果
            // 态下活动会话可能没有命中而不在侧栏可见列表里，按未落盘新对话处理会串到别的视图
            candidates.find((c) => activeId && c.sid === activeId)
            // 新建对话视图：会话不在当前列表里（尚未落盘）
            ?? candidates.find((c) => c.sid && !listed.has(c.sid))
            ?? candidates[candidates.length - 1];
          resolve(pick.page);
          return;
        }
        if (Date.now() - started > timeout) {
          reject(new Error(`等待活动聊天视图超时（候选 ${pages.length} 个均不满足 ${JSON.stringify(opts)}）`));
          return;
        }
        setTimeout(() => { void poll(); }, 200);
      };
      void poll();
    });

  // 启动后等第一个聊天视图：预算由调用方给（`startupChatWaitMs`），缺省 45s。
  // 这里**不能**写死超时——远端车道的恢复预算是 180s，写死 45s 会让它在 CI 慢机上
  // 先于调用方的预算失败（`specs/defects/
  // e2e-launchapp-inner-chatpage-wait-ignores-caller-timeout.md`）。
  //
  // opts 保持空对象：启动这一刻还不知道目标工作区/会话，只要求「有个聊天视图能输入」；
  // 具体是哪个视图由调用方随后用 `chatPage({ workspaceIncludes })` 精确解析。
  //
  // 这一段同样要收尸：拿到 CDP 之后仍可能崩（自托管宿主上实测过渲染器 Target crashed），
  // 此时既没有 AppHandle 也没人会调 `close`——不杀就是「垂死实例 + 沙箱 home」留给下一条用例。
  let chatPage: Page;
  try {
    chatPage = await waitForChatPage({}, options.startupChatWaitMs);
    await chatPage.waitForSelector('textarea.input-textarea', { timeout: 30_000 });
  } catch (error) {
    throw await failStartup(new Error(
      `应用启动后等聊天视图失败：${(error as Error).message}\n`
      + `--- 应用最后输出（缓冲 ${spawned.outputBuffer.length} 行，取末 20 行）---\n`
      + (spawned.outputBuffer.slice(-20).join('\n') || '（无输出）'),
    ));
  }

  /** 按会话 id 等视图（`sessionPage`；判据见接口注释） */
  const waitForSessionPage = (sessionId: string, timeoutMs = 30_000): Promise<Page> =>
    new Promise<Page>((resolve, reject) => {
      const started = Date.now();
      const rafAlive = (page: Page): Promise<boolean> =>
        Promise.race([
          page.evaluate(() => new Promise<boolean>((res) => {
            requestAnimationFrame(() => res(true));
          })),
          new Promise<boolean>((res) => setTimeout(() => res(false), 1_000)),
        ]).catch(() => false);
      const poll = async (): Promise<void> => {
        for (const page of context.pages()) {
          if (!page.url().includes('dist/webview/index.html')) continue;
          try {
            const sid = await page.evaluate(() => (window as any).__currentSessionId ?? null);
            if (sid === sessionId && await rafAlive(page)) {
              resolve(page);
              return;
            }
          } catch {
            /* 页面正在销毁 */
          }
        }
        if (Date.now() - started > timeoutMs) {
          reject(new Error(`等待会话视图超时（sessionId=${sessionId}）`));
          return;
        }
        setTimeout(() => { void poll(); }, 200);
      };
      void poll();
    });

  const close = async (): Promise<void> => {
    try {
      await browser.close().catch(() => undefined);
    } finally {
      await killSpawnedApp(spawned);
    }
  };

  /**
   * 失败现场取证（口径见 `appDiagnostics.ts`）。
   *
   * 走 stdout 而不是只落文件：`electron-ssh` 车道不上传 test-results，只有 job 日志
   * 能把证据带出来；`outputFile` 是给本地排查与其它车道留的一份副本。
   */
  const dumpDiagnostics = async (label: string, outputFile?: string): Promise<void> => {
    // 取证本身绝不能抛：最常见的现场恰恰是 app 已经没了（CDP 断开、context 失效），
    // 各段独立兜底，缺一段也把其余段打出来
    let connected = false;
    let pages: string[] = [];
    try {
      connected = browser.isConnected();
      if (connected) pages = context.pages().map((page) => describePageUrl(page.url()));
    } catch {
      pages = ['<读取页面列表失败>'];
    }
    const excerpt = readAppLogExcerpt(spawned.homeDir);
    const consoleLines = selectLifecycleLines(spawned.outputBuffer);
    const lines = formatDiagnosticsReport({
      label,
      connected,
      pages,
      homeDir: spawned.homeDir,
      timeline: timeline.format(),
      logFile: excerpt.file,
      logTotalLines: excerpt.totalLines,
      logLines: excerpt.lines,
      outputTotalLines: spawned.outputBuffer.length,
      outputLines: consoleLines,
    });
    console.log(lines.join('\n'));
    if (outputFile) {
      await fs.promises.mkdir(path.dirname(outputFile), { recursive: true }).catch(() => undefined);
      await fs.promises.writeFile(outputFile, `${lines.join('\n')}\n`, 'utf8').catch(() => undefined);
    }
  };

  return {
    browser,
    context,
    /**
     * 活动聊天视图。可选过滤见 `ChatPageOptions`（工作区路径 / 会话 id / 空会话态）。
     * 切换会话 / 工作区 / 新建对话后应重新获取。
     * `timeoutMs` 缺省 45s（慢机器余量）；远程工作区冷部署（SSH 引导上传产物）时给更长的预算。
     */
    chatPage: (opts?: ChatPageOptions, timeoutMs?: number) => waitForChatPage(opts ?? {}, timeoutMs),
    sessionPage: (sessionId: string) => waitForSessionPage(sessionId),
    titlebarPage: () => waitForPage('dist/titlebar/index.html'),
    sidebarPage: () => waitForPage('dist/sidebar/index.html'),
    waitForPage,
    close,
    dumpDiagnostics,
    evaluateInMain: (expression: string) => evaluateInMain(spawned.nodeWs, expression),
    homeDir: spawned.homeDir,
    workspaceDir: options.workspaceDir,
    stateFile: spawned.stateFile,
  };
}

/**
 * 用例收尾：失败时先取证再关应用。
 *
 * 为什么不能直接 `app.close()`：沙箱 home 随 close 删除，而应用日志就在里面——
 * 关掉之后再想取现场就只剩 Playwright 的一行 `Target page ... has been closed`。
 * 所有 `afterEach` 走这个入口，失败才有证据（`e2e/README.md`「失败现场取证」）。
 */
export async function closeAppAfterTest(app: AppHandle | null, testInfo: TestInfo): Promise<void> {
  if (!app) return;
  // 跳过（环境缺项等）不算失败：没有现场可取，只有真失败 / 超时才取证
  const failed = testInfo.status !== testInfo.expectedStatus && testInfo.status !== 'skipped';
  if (failed) {
    await app
      .dumpDiagnostics(
        `${testInfo.titlePath.join(' › ')}（${testInfo.status}）`,
        testInfo.outputPath('app-diagnostics.log'),
      )
      .catch((error) => console.log(`[e2e-diag] 取证失败：${String(error)}`));
  }
  await app.close();
}

/** 主进程求值并取回返回值（`evaluateInMain` 回的是 CDP 原始消息） */
export async function mainEval<T>(app: AppHandle, expression: string): Promise<T> {
  const raw = await app.evaluateInMain(expression) as {
    result?: { result?: { value?: T }; exceptionDetails?: { text?: string } };
  };
  if (raw?.result?.exceptionDetails) {
    throw new Error(`主进程求值抛错：${expression}（${raw.result.exceptionDetails.text ?? ''}）`);
  }
  return raw?.result?.result?.value as T;
}

/** 自绘消息框窗口的页面标题（与 electron/styledMessageBox.ts 的 MESSAGE_BOX_PAGE_TITLE 同步） */
const MESSAGE_BOX_PAGE_TITLE = 'tc-message-box';

/**
 * 等待自绘消息框窗口出现（关闭确认 / 删除确认等已不再走原生 dialog，Playwright
 * 可以直接驱动它的页面），返回其 Page。按「data URL + 固定页面标题」识别——
 * 应用里只有消息框用 data URL 载入且标题固定。
 */
export async function waitForMessageBox(app: AppHandle, timeout = 30_000): Promise<Page> {
  const startedAt = Date.now();
  for (;;) {
    const candidates = app.context.pages().filter((p) => p.url().startsWith('data:text/html'));
    for (const page of candidates) {
      if ((await page.title()) === MESSAGE_BOX_PAGE_TITLE) return page;
    }
    if (Date.now() - startedAt > timeout) {
      throw new Error('等待自绘消息框超时。现有页面：'
        + app.context.pages().map((p) => p.url()).join(', '));
    }
    await new Promise((r) => setTimeout(r, 150));
  }
}

/** 读当前消息框渲染出的文案（message / detail / 按钮标签，顺序即下标顺序） */
export async function messageBoxText(page: Page): Promise<{ message: string; detail: string; buttons: string[] }> {
  return page.evaluate(() => ({
    message: (document.querySelector('.message') as HTMLElement | null)?.textContent ?? '',
    detail: (document.querySelector('.detail') as HTMLElement | null)?.textContent ?? '',
    buttons: Array.from(document.querySelectorAll<HTMLButtonElement>('.actions button')).map((b) => b.textContent ?? ''),
  }));
}

/** 点击消息框按钮（0 = 第一个按钮；点击后窗口关闭） */
export async function clickMessageBoxButton(page: Page, index: number): Promise<void> {
  const button = page.locator(`.actions button[data-index="${index}"]`);
  try {
    await button.click();
  } catch (error) {
    // 按钮的 click 处理器同步经 page-title-updated 结算并关窗：负载下窗口可能在
    // CDP input 应答回来前就没了，Playwright 对已关目标抛 "Target page has been
    // closed"。点击本身的语义是「把选择交给消息框」，点击期间窗口关闭即视为已
    // 送达（没有其它关闭方：settle 只由按钮 / Enter / Esc 触发，这里不发键盘事件），
    // 实际效果由调用方的行为断言兜底；其余错误原样抛出。
    if (!/Target page[^\n]*has been closed/.test(String(error))) {
      throw error;
    }
  }
}

/** 造一个临时工作区；name 用于固定目录名（工作区标签页显示目录名） */
export async function makeWorkspace(files: Record<string, string> = {}, name?: string): Promise<string> {
  const dir = await fs.promises.mkdtemp(path.join(os.tmpdir(), 'tuxedo-e2e-ws-'));
  for (const [rel, content] of Object.entries(files)) {
    const target = path.join(dir, rel);
    await fs.promises.mkdir(path.dirname(target), { recursive: true });
    await fs.promises.writeFile(target, content, 'utf8');
  }
  if (name) {
    const named = path.join(path.dirname(dir), name);
    await fs.promises.rm(named, { recursive: true, force: true }).catch(() => undefined);
    await fs.promises.rename(dir, named);
    return named;
  }
  return dir;
}
