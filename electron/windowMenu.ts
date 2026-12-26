/**
 * 无菜单栏窗口登记（docs/hosts/electron-multi-workspace.md 第 14 节）。
 *
 * Windows / Linux 上 `Menu.setApplicationMenu` 会把菜单设置到所有已存在的
 * `BrowserWindow`（不只新建窗口），覆盖窗口级 `setMenu(null)`：主进程每次重建应用菜单
 * （`electron/main.ts` 的 `setupMenu`）都会让无菜单窗口重新长出菜单栏。这里登记这些窗口，
 * 由 `setupMenu` 在 `Menu.setApplicationMenu` 之后统一再抹一次。
 *
 * macOS 不参与：系统菜单栏是应用级菜单（平台约定），窗口级不调用 `setMenu`。
 */

import type { BrowserWindow } from 'electron';

/** 已登记为「不建菜单栏」的窗口（关窗即摘除） */
const menuLessWindows = new Set<BrowserWindow>();

/** 窗口不建菜单栏：立即 `setMenu(null)` 并登记，供应用菜单重建后恢复 */
export function useMenuLessWindow(win: BrowserWindow): void {
  if (process.platform === 'darwin') return;
  menuLessWindows.add(win);
  win.setMenu(null);
  win.once('closed', () => {
    menuLessWindows.delete(win);
  });
}

/** 应用菜单重建后恢复无菜单栏窗口（`Menu.setApplicationMenu` 会把菜单挂回所有窗口） */
export function reapplyMenuLessWindows(): void {
  for (const win of [...menuLessWindows]) {
    if (win.isDestroyed()) {
      menuLessWindows.delete(win);
      continue;
    }
    win.setMenu(null);
  }
}
