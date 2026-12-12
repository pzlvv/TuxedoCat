/**
 * 单测：⋯ 菜单浮层定位（Electron 原生侧栏 + webview 对话列表共用）。
 *
 * 运行：`npm run test:unit -- floating-menu-position`
 */

import { createChecker, runTests } from './helpers/harness';
import { positionFloatingMenu } from '../shared/floatingMenuPosition';

runTests('floatingMenuPosition', () => {
  const { check, finish } = createChecker();

  const below = positionFloatingMenu(
    { top: 100, right: 600, bottom: 120 },
    { width: 210, height: 80 },
    { width: 1000, height: 800 },
  );
  check('右缘贴住按钮右缘', below.left === 390);
  check('向下只留 2px', below.top === 122);

  const flipped = positionFloatingMenu(
    { top: 700, right: 600, bottom: 720 },
    { width: 210, height: 80 },
    { width: 1000, height: 800 },
  );
  check('底部放不下时翻到按钮上方', flipped.top === 618);

  const clamped = positionFloatingMenu(
    { top: 100, right: 80, bottom: 120 },
    { width: 210, height: 80 },
    { width: 1000, height: 800 },
  );
  check('左侧越界时夹到 4px', clamped.left === 4);

  const narrow = positionFloatingMenu(
    { top: 100, right: 180, bottom: 120 },
    { width: 210, height: 80 },
    { width: 200, height: 800 },
  );
  check('视口窄于菜单时仍从左边距起算', narrow.left === 4);

  finish();
});
