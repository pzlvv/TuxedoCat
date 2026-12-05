import * as fs from 'fs';
import * as path from 'path';
import { EventEmitter } from 'events';
import { createChecker, runTests } from './helpers/harness';
import {
  attachTitlebarWindowStateSync,
  TITLEBAR_STATE_FACT_EVENTS,
  TITLEBAR_STATE_RECONCILE_EVENTS,
} from '../../electron/titlebarWindowStateSync';

/**
 * 标题栏最大化/还原图标与窗口实际状态脱同步 + 双击双触发
 * （`specs/defects/titlebar-maximize-state-desync.md`）。
 *
 * 两层口径（与 `connectionReadySidebar.test.ts` 同款）：
 * - 投影机制本身是纯逻辑（哪些信号该重推 `isMaximized()`），用假窗口直接驱动。
 *   OS 级的事件丢失（snap / 托盘往返 / Windows 事件族不可靠）无法在测试里确定性
 *   复现，打桩模拟「事实事件丢失、状态已变」正是缺陷的机制形态。
 * - 接线在 `electron/main.ts` 与 `electron/titlebar/main.ts`——前者 import
 *   `electron`，不在 `tsconfig.test.json` 的可编译范围内（同 `ipcChannels` 等静态
 *   断言口径），接线用源码静态断言：删掉接线正是本缺陷的形态。
 *
 * 运行方式：npm run test:unit -- titlebarwindowstate
 */

const REPO_ROOT = path.resolve(__dirname, '../../..');

/** 假窗口：只实现同步模块用到的结构接口，不依赖 electron */
class FakeWindow extends EventEmitter {
  maximized = false;
  destroyed = false;
  isMaximized(): boolean {
    return this.maximized;
  }
  isDestroyed(): boolean {
    return this.destroyed;
  }
}

function readSource(rel: string): string {
  return fs.readFileSync(path.join(REPO_ROOT, rel), 'utf8');
}

runTests('titlebarWindowStateSync', () => {
  const { check, finish } = createChecker();

  // ── RT-1：事实事件按当时源值推送（原有四事件口径） ──
  {
    const win = new FakeWindow();
    const pushes: boolean[] = [];
    attachTitlebarWindowStateSync(win, (maximized) => {
      pushes.push(maximized);
    });
    win.maximized = true;
    win.emit('maximize');
    win.maximized = false;
    win.emit('unmaximize');
    win.maximized = true;
    win.emit('enter-full-screen');
    win.maximized = false;
    win.emit('leave-full-screen');
    check('RT-1 事实事件按当时 isMaximized() 值依次推送', pushes.join(',') === 'true,false,true,false');
  }

  // ── RT-2：事实事件丢失时对账信号自愈（缺陷核心） ──
  {
    const win = new FakeWindow();
    win.maximized = true;
    const pushes: boolean[] = [];
    attachTitlebarWindowStateSync(win, (maximized) => {
      pushes.push(maximized);
    });
    for (const signal of TITLEBAR_STATE_RECONCILE_EVENTS) {
      // 模拟状态已变但事实事件丢失（snap / 托盘往返 / 显示器变更 / Windows 事件族丢失）
      win.maximized = false;
      pushes.length = 0;
      win.emit(signal);
      check(`RT-2 对账信号 ${signal} 重推当前 isMaximized()`, pushes.length === 1 && pushes[0] === false);
    }
    check(
      'RT-2 事实事件清单仍是原有四个',
      TITLEBAR_STATE_FACT_EVENTS.join(',') === 'maximize,unmaximize,enter-full-screen,leave-full-screen',
    );
    check(
      'RT-2 对账信号清单为 resize / restore / show / hide / focus',
      TITLEBAR_STATE_RECONCILE_EVENTS.join(',') === 'resize,restore,show,hide,focus',
    );
  }

  // ── RT-3：窗口已销毁不推送（与旧接线同款存活判断） ──
  {
    const win = new FakeWindow();
    win.destroyed = true;
    const pushes: boolean[] = [];
    attachTitlebarWindowStateSync(win, (maximized) => {
      pushes.push(maximized);
    });
    win.emit('maximize');
    win.emit('resize');
    check('RT-3 窗口已销毁时不推送', pushes.length === 0);
  }

  // ── RT-4：detach 之后不再推送 ──
  {
    const win = new FakeWindow();
    const pushes: boolean[] = [];
    const detach = attachTitlebarWindowStateSync(win, (maximized) => {
      pushes.push(maximized);
    });
    win.maximized = true;
    win.emit('maximize');
    detach();
    win.emit('maximize');
    win.emit('resize');
    check('RT-4 detach 之后不再推送', pushes.length === 1 && pushes[0] === true);
  }

  // ── RT-5：主进程接线（删掉接线 = 缺陷形态，必须有会红的用例） ──
  {
    const mainSrc = readSource('electron/main.ts');
    check('RT-5 main.ts 导入同步模块', mainSrc.includes("from './titlebarWindowStateSync.js'"));
    check('RT-5 main.ts 用 attachTitlebarWindowStateSync 接线主窗口', mainSrc.includes('attachTitlebarWindowStateSync(mainWindow'));
    check(
      'RT-5 同步模块的推送走 titlebar:window-state 通道',
      /attachTitlebarWindowStateSync\(mainWindow,[\s\S]{0,300}?titlebar:window-state/.test(mainSrc),
    );
    check(
      'RT-5 main.ts 不再内联单事件监听接线',
      !mainSrc.includes("mainWindow.on('maximize', pushTitlebarWindowState)"),
    );
  }

  // ── RT-6：标题栏页面不再自绘双击切换（双击交还原生 / 窗口管理器，恰好切换一次） ──
  {
    const titlebarSrc = readSource('electron/titlebar/main.ts');
    check('RT-6 标题栏页面不再注册 dblclick 处理器', !titlebarSrc.includes('dblclick'));
    check(
      'RT-6 最大化按钮的点击切换路径保留',
      titlebarSrc.includes("btnMaximize.addEventListener('click', () => api.toggleMaximize())"),
    );
  }

  finish();
});