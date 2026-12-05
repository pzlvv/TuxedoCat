/**
 * 标题栏最大化状态投影同步（specs/defects/titlebar-maximize-state-desync.md）。
 *
 * 标题栏「最大化 / 还原」按钮的图标是窗口实际最大化状态的单向投影：主进程读
 * `isMaximized()` 推给标题栏页面。本模块只管「哪些信号触发重推」，推送去向
 * （`sendToTitlebar`）由调用方注入。
 *
 * 为什么不能只听 maximize 族四个事实事件（旧接线的形态）：Windows 上该事件族
 * 不可靠（electron #27851 / #35223 / #19934），且 snap 排列、显示器变更、托盘
 * hide/show 往返、最小化还原天然不发事实事件——一条推送丢失，图标就永久错。
 * 因此事实事件之外还挂对账信号（resize / restore / show / hide / focus），任一
 * 信号到来都重读 `isMaximized()` 推当前值：推送幂等，图标自愈到实际状态。
 */

/**
 * 窗口状态同步所需的结构接口：`BrowserWindow` 结构上满足它。本模块刻意不 import
 * `electron`（单测可直接驱动，同 `connectionReadySidebar.ts` 的口径）。
 */
export interface WindowStateSyncSource {
  isMaximized(): boolean;
  isDestroyed(): boolean;
  on(event: string, listener: () => void): unknown;
  removeListener(event: string, listener: () => void): unknown;
}

/** 事实事件：最大化族转变必发这四个（旧接线口径，清单不变） */
export const TITLEBAR_STATE_FACT_EVENTS = [
  'maximize',
  'unmaximize',
  'enter-full-screen',
  'leave-full-screen',
];

/**
 * 对账信号：状态可能已经变了却没发事实事件（snap / 托盘往返 / 显示器变更 /
 * 最小化还原 / Windows 事件族丢失）。任一信号到来都重推当前 `isMaximized()`，
 * 丢一条推送也能自愈。`focus` 是最后兜底：用户回到窗口时图标必与实际一致。
 */
export const TITLEBAR_STATE_RECONCILE_EVENTS = [
  'resize',
  'restore',
  'show',
  'hide',
  'focus',
];

/**
 * 挂上同步：任一事实事件或对账信号触发时重读窗口最大化状态并调 `push`；
 * 窗口已销毁则跳过（与旧接线同款存活判断）。返回取消挂载函数。
 */
export function attachTitlebarWindowStateSync(
  win: WindowStateSyncSource,
  push: (maximized: boolean) => void,
): () => void {
  const handler = (): void => {
    if (win.isDestroyed()) return;
    push(win.isMaximized());
  };
  const events = [...TITLEBAR_STATE_FACT_EVENTS, ...TITLEBAR_STATE_RECONCILE_EVENTS];
  for (const event of events) win.on(event, handler);
  return () => {
    for (const event of events) win.removeListener(event, handler);
  };
}