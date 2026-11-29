/**
 * thinking 动画风格（`settings.json` 的 `uiThinkingAnimation`）。
 *
 * 与界面字号同口径：取值由宿主在页面首帧前注入 `window.__uiThinkingAnimation`，webview 不持有
 * 默认值；缺失或非法即启动期报错（`docs/hosts/webview-facts.md` 第 3 节、
 * `docs/hosts/host-info.md` 第 1 节）。
 *
 * 为什么走同步注入而不是异步下发：thinking 指示的**首次绘制**就可能落在「事实还没到」的窗口里，
 * 那时只有两种选择——猜一个值，或者让指示缺席，两者都不做（AGENTS.md 第 4 节铁律 7）。
 *
 * 这个事实决定「渲染哪个组件」，不是样式数值，所以不像 `--ui-font-offset` 那样投影成 CSS 变量，
 * 而是走订阅（`useUiThinkingAnimation`）让消费方重渲染。
 */

import { useSyncExternalStore } from 'react';

/** thinking 动画风格（与宿主 `SettingsStore.UiThinkingAnimation` 一致） */
export type UiThinkingAnimation = 'frames' | 'text';

/**
 * 初始风格：读宿主注入的 `window.__uiThinkingAnimation`（来自 `settings.json`）。
 *
 * 缺失或取值非法说明宿主接线不完整，直接抛错，不猜默认值——默认值的唯一来源是宿主的
 * `DEFAULT_UI_THINKING_ANIMATION`。
 */
function readInitialUiThinkingAnimation(): UiThinkingAnimation {
  const v = (window as { __uiThinkingAnimation?: unknown }).__uiThinkingAnimation;
  if (v === 'frames' || v === 'text') return v;
  throw new Error(
    'window.__uiThinkingAnimation 未注入或取值非法（' + String(v) + '）：'
    + "宿主必须在 webview 启动前写入 thinking 动画风格（'frames' | 'text'）。",
  );
}

let uiThinkingAnimation: UiThinkingAnimation = readInitialUiThinkingAnimation();
const listeners = new Set<() => void>();

/** 当前风格 */
export function getUiThinkingAnimation(): UiThinkingAnimation {
  return uiThinkingAnimation;
}

/**
 * 切换风格；返回是否发生变化（消费方据此重渲染）。
 *
 * 生效点在宿主回传之后（`llmConfigSaved` / `settingsDefaults`），面板里的草稿值不参与——
 * 于是不会出现「面板显示新值、消息区已切、回执未到」的第三种状态。
 */
export function setUiThinkingAnimation(style: UiThinkingAnimation): boolean {
  if (style === uiThinkingAnimation) return false;
  uiThinkingAnimation = style;
  for (const listener of listeners) listener();
  return true;
}

/** 订阅风格变化（React `useSyncExternalStore` 用） */
export function subscribeUiThinkingAnimation(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

/** 渲染期读取当前风格的 hook */
export function useUiThinkingAnimation(): UiThinkingAnimation {
  return useSyncExternalStore(subscribeUiThinkingAnimation, getUiThinkingAnimation);
}
