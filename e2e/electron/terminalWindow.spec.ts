import { test, expect } from '@playwright/test';
import fs from 'node:fs';
import net from 'node:net';
import { startMockLlm } from '../helpers/mockLlmServer';
import { launchApp, makeWorkspace, mainEval, closeAppAfterTest } from '../helpers/electronApp';
import type { AppHandle } from '../helpers/electronApp';
import type { MockLlm } from '../helpers/mockLlmServer';
import type { SerializedWorkspaceRef } from '../../src/host/workspaceState';

/**
 * 远程（SSH）终端窗口的窗口属性（`docs/hosts/electron-multi-workspace.md` 第 14 节）：
 * 终端窗口不建菜单栏（`autoHideMenuBar: false` + 非 macOS `setMenu(null)`），并且主进程
 * 后续重建应用菜单（`Menu.setApplicationMenu` 会把菜单重新挂到所有已存在窗口）之后
 * 仍保持无菜单栏。
 *
 * 远程工作区用黑洞端口的 SSH 引用预置：终端窗口的开窗与菜单栏状态不依赖远端可达。
 */

let mockLlm: MockLlm;
let app: AppHandle | null = null;
let workspaceDir: string;

test.beforeEach(async () => {
  workspaceDir = await makeWorkspace({ 'ws.md': 'A' }, 'e2e-terminal-menu-local');
  mockLlm = await startMockLlm({ workspaceDir });
});

test.afterEach(async () => {
  if (app) {
    // 失败先取证再关应用（沙箱 home 随 close 删除，应用日志在里面）
    await closeAppAfterTest(app, test.info());
    app = null;
  }
  mockLlm.close();
  await fs.promises.rm(workspaceDir, { recursive: true, force: true }).catch(() => undefined);
});

/** 桩住 `Menu.buildFromTemplate`：只记录真正弹出过的菜单（`popup()` 被调用），并把弹窗换成空操作 */
async function installMenuStub(): Promise<void> {
  const result = await mainEval<string>(app!, `(function(){try{
    const e = process.mainModule ? process.mainModule.require('electron') : require('electron');
    if (!globalThis.__origBuildFromTemplate) {
      globalThis.__origBuildFromTemplate = e.Menu.buildFromTemplate.bind(e.Menu);
    }
    globalThis.__tabMenus = [];
    e.Menu.buildFromTemplate = function(template){
      const menu = globalThis.__origBuildFromTemplate(template);
      menu.popup = function(){
        globalThis.__tabMenus.push({
          clicks: template.map(function(t){ return typeof t.click === 'function' ? t.click : null; }),
        });
      };
      return menu;
    };
    return 'ok';
  } catch (err) { return 'ERR ' + err.message; }})()`);
  if (result !== 'ok') throw new Error(`菜单桩注入失败：${result}`);
}

/** 右键标签页并等主进程把菜单弹过一次 */
async function rightClickTab(label: string): Promise<void> {
  const titlebar = await app!.titlebarPage();
  const tab = titlebar.locator('.ws-tab', { hasText: label });
  await expect(tab).toBeVisible({ timeout: 20_000 });
  const before = await mainEval<number>(app!, 'globalThis.__tabMenus.length');
  await tab.click({ button: 'right' });
  await expect.poll(
    async () => mainEval<number>(app!, 'globalThis.__tabMenus.length'),
    { timeout: 10_000 },
  ).toBe(before + 1);
}

/** 调用最近一次弹出菜单的第 index 个条目的 click 回调 */
async function clickMenuItem(index: number): Promise<void> {
  const result = await mainEval<string>(app!, `(function(){
    const m = globalThis.__tabMenus[globalThis.__tabMenus.length-1];
    const fn = m && m.clicks[${index}];
    if (typeof fn !== 'function') return 'no-click';
    fn();
    return 'ok';
  })()`);
  if (result !== 'ok') throw new Error(`菜单条目 ${index} 无点击回调（${result}）`);
}

/** 终端窗口的菜单栏状态（主进程直接读 BrowserWindow，不依赖渲染端） */
async function terminalMenuState(): Promise<{ autoHide: boolean; visible: boolean } | null> {
  const raw = await mainEval<string>(app!, `JSON.stringify((() => {
    const e = process.mainModule ? process.mainModule.require('electron') : require('electron');
    const win = e.BrowserWindow.getAllWindows().find(function(w){
      try { return !w.isDestroyed() && w.webContents.getURL().indexOf('/terminal/') >= 0; }
      catch (err) { return false; }
    });
    return win ? { autoHide: win.autoHideMenuBar, visible: win.isMenuBarVisible() } : null;
  })())`);
  return JSON.parse(raw) as { autoHide: boolean; visible: boolean } | null;
}

test('终端窗口无菜单栏：应用菜单重建后仍不出现', async () => {
  const repoRoot = process.cwd().replace(/[\\/]e2e$/, '');
  // 黑洞端口：保证地址合法、不连到任何真实 SSH 服务（终端窗口开窗不依赖建链成功）
  const blackhole = net.createServer((socket) => { socket.on('error', () => undefined); });
  const blackholePort = await new Promise<number>((resolve, reject) => {
    blackhole.listen(0, '127.0.0.1', () => resolve((blackhole.address() as net.AddressInfo).port));
    blackhole.on('error', reject);
  });
  const remoteRef: SerializedWorkspaceRef = {
    scheme: 'ssh',
    path: '/home/e2e/terminal-menu-remote',
    endpoint: {
      host: '127.0.0.1',
      port: blackholePort,
      user: 'e2e',
      auth: { kind: 'sshPassword', password: 'e2e-not-used' },
    },
  };
  app = await launchApp({
    repoRoot, mockLlm, workspaceDir,
    openWorkspaces: [workspaceDir, remoteRef],
    activeWorkspace: workspaceDir,
  });
  try {
    await installMenuStub();
    await expect((await app.titlebarPage()).locator('#workspaceTabs [role="tab"]'))
      .toHaveCount(2, { timeout: 20_000 });

    // 右键远程工作区 →「打开终端」（条目顺序：… 复制工作区路径 / 打开终端）
    await rightClickTab('terminal-menu-remote');
    await clickMenuItem(5);
    await app.waitForPage('/terminal/', 60_000);
    await expect.poll(() => terminalMenuState(), { timeout: 15_000 })
      .toEqual({ autoHide: false, visible: false });

    // 关闭本地工作区：teardownWorkspace → setupMenu 重建应用菜单。主进程的
    // Menu.setApplicationMenu 会把菜单重新挂到所有已存在窗口，终端窗口不得因此出现菜单栏
    await rightClickTab('terminal-menu-local');
    await clickMenuItem(0);
    await expect((await app.titlebarPage()).locator('#workspaceTabs [role="tab"]'))
      .toHaveCount(1, { timeout: 20_000 });
    await expect.poll(() => terminalMenuState(), { timeout: 15_000 })
      .toEqual({ autoHide: false, visible: false });
  } finally {
    blackhole.close();
  }
});
