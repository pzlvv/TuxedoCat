/**
 * `src/webview/thinkingAnimationStyle.ts` 的启动期契约测试
 * （`specs/062-thinking-animation-style/spec.md` FR-006）。
 *
 * 要钉住的是三条都不会报错的行为：
 *   - `window.__uiThinkingAnimation` 缺失 / 非法 → **模块加载即抛错**（接线断了要当场发现，
 *     不静默按猜测值渲染，AGENTS.md 第 4 节铁律 1 / 7）；
 *   - 合法取值 → 首帧就是它（不存在「未到达」窗口）；
 *   - 变更后 `set` 通知订阅者，且同值不通知（同值通知会让订阅方白重渲染一次 thinking 行）。
 *
 * 为什么能在 node 里测：这个模块除了 `useSyncExternalStore` 之外不依赖浏览器 API，
 * 而 `window` 在 node 里本就未定义——「不注入」正是默认环境，另外两种取值用
 * `global.window` + 清模块缓存来复现（每次 require 都要拿到干净的模块实例，
 * 否则第一次加载的结果会被缓存住，测不到抛错路径）。
 *
 * 运行方式：`npm run test:unit -- thinkingAnimationStyle`
 */
import * as path from 'path';
import { createChecker, runTests } from './helpers/harness';

const MODULE_PATH = path.join(__dirname, '..', '..', '..', 'out', 'src', 'webview', 'thinkingAnimationStyle.js');

/** 用给定的 window 值加载模块；返回模块或抛错信息 */
function loadWith(value: unknown | undefined): { mod?: any; error?: string } {
  const win: any = value === undefined ? {} : { __uiThinkingAnimation: value };
  (globalThis as any).window = win;
  delete require.cache[require.resolve(MODULE_PATH)];
  try {
    return { mod: require(MODULE_PATH) };
  } catch (error: any) {
    return { error: String(error?.message ?? error) };
  } finally {
    delete (globalThis as any).window;
    delete require.cache[require.resolve(MODULE_PATH)];
  }
}

runTests('thinkingAnimationStyle', async () => {
  const { check, finish } = createChecker();

  // ── 1. 未注入 / 非法取值：加载即抛错，不猜默认值 ────────────────────────
  const missing = loadWith(undefined);
  check(
    `未注入时抛错（实际：${missing.error?.slice(0, 60) ?? '没抛错'}）`,
    missing.error !== undefined && missing.error.includes('__uiThinkingAnimation'),
  );
  const bogus = loadWith('wobble');
  check(
    `取值非法（'wobble'）时抛错（实际：${bogus.error?.slice(0, 60) ?? '没抛错'}）`,
    bogus.error !== undefined && bogus.error.includes('__uiThinkingAnimation'),
  );

  // ── 2. 合法取值：首帧就是它 ──────────────────────────────────────────
  for (const value of ['frames', 'text'] as const) {
    const loaded = loadWith(value);
    check(`注入 '${value}' 时加载成功`, loaded.error === undefined && loaded.mod !== undefined);
    if (loaded.mod) {
      check(`getUiThinkingAnimation() 返回 '${value}'`, loaded.mod.getUiThinkingAnimation() === value);
    }
  }

  // ── 3. 变更通知：异值通知、同值不通知 ────────────────────────────────
  const mod = loadWith('frames').mod;
  if (mod) {
    let notified = 0;
    const unsubscribe = mod.subscribeUiThinkingAnimation(() => { notified += 1; });
    check('同值 set 返回 false 且不通知', mod.setUiThinkingAnimation('frames') === false && notified === 0);
    check('异值 set 返回 true 并通知一次', mod.setUiThinkingAnimation('text') === true && notified === 1);
    check('变更后 get 读到新值', mod.getUiThinkingAnimation() === 'text');
    unsubscribe();
    mod.setUiThinkingAnimation('frames');
    check('退订后不再收到通知', notified === 1);
  }

  await finish();
});
