/**
 * 对话项「⋯」菜单的定位（Electron 原生侧栏与 webview 对话列表共用）。
 *
 * 菜单是视口坐标的浮层：右缘贴住触发按钮右缘，向下留 `gap`；底部放不下时翻到
 * 按钮上方。左右超出视口时向内夹取，保证菜单始终可见。两个宿主各写一遍会漂移，
 * 因此只保留这一份纯函数。
 */

export interface FloatingAnchorRect {
  top: number;
  right: number;
  bottom: number;
}

export interface FloatingMenuSize {
  width: number;
  height: number;
}

export interface FloatingViewport {
  width: number;
  height: number;
}

export interface FloatingMenuPosition {
  left: number;
  top: number;
}

/** 默认与触发按钮留 2px；距视口边缘至少 4px。 */
export const FLOATING_MENU_GAP = 2;
export const FLOATING_MENU_MARGIN = 4;

export function positionFloatingMenu(
  anchor: FloatingAnchorRect,
  menu: FloatingMenuSize,
  viewport: FloatingViewport,
  gap = FLOATING_MENU_GAP,
  margin = FLOATING_MENU_MARGIN,
): FloatingMenuPosition {
  let left = anchor.right - menu.width;
  left = Math.max(margin, Math.min(left, viewport.width - menu.width - margin));

  let top = anchor.bottom + gap;
  if (top + menu.height > viewport.height - margin) {
    top = anchor.top - menu.height - gap;
  }

  return { left, top: Math.max(margin, top) };
}
