/**
 * 单测：菜单分隔线守护（`src/shared/menuSeparators.ts` 的 findMenuSeparatorIssues /
 * assertMenuSeparators）。
 *
 * 锁住守护口径：
 * - 结构不变量三条：首条不是分隔线、末条不是分隔线、相邻两条不全是分隔线；
 * - 子菜单逐层递归——原生模板 / 菜单定义挂 `submenu`，自绘展示节点挂 `items`，
 *   antd 菜单挂 `children`，三种字段名都要下探（`toTitlebarMenuNodes` 丢掉无 id 条目后
 *   留下的孤线就靠这层兜住）；
 * - `submenu` 给成 `Menu` 实例（非数组）时不下探、不报错；
 * - 分隔线认 `type === 'separator'` 与 webview 自绘分隔线的 `separator: true` 两种形状，
 *   radio / checkbox / header / 缺 type 的普通项都算有内容（它们落在两条分隔线之间即不违例）；
 * - assertMenuSeparators：干净静默、违例抛错且信息带菜单名与逐条位置。
 *
 * 运行方式：npm run test:all -- menu-separators
 */

import { assertMenuSeparators, findMenuSeparatorIssues } from '../../src/shared/menuSeparators';
import type { MenuGuardRow } from '../../src/shared/menuSeparators';
import { createChecker, runTests } from './helpers/harness';

const sep = (): MenuGuardRow => ({ type: 'separator' });
const item = (id: string): MenuGuardRow => ({ id, label: id });

runTests('menuSeparators', () => {
  const { check, finish } = createChecker();

  // ---------- 干净菜单 ----------
  check('空清单不报违例', findMenuSeparatorIssues([]).length === 0);
  const clean: MenuGuardRow[] = [
    item('main.addWorkspace'),
    item('main.addRemoteWorkspace'),
    { id: 'main.recent', label: '打开最近的工作区', submenu: [item('main.recent.0'), item('main.recent.1')] },
    sep(),
    item('main.preference'),
    sep(),
    item('main.about'),
  ];
  check('干净菜单不报违例', findMenuSeparatorIssues(clean).length === 0);

  // ---------- 单条违例与定位信息 ----------
  const leading = findMenuSeparatorIssues([sep(), item('a'), item('b')], '菜单 #main（自绘）');
  check('首条分隔线检出', leading.length === 1 && leading[0].includes('首条是分隔线'));
  check('违例信息带菜单名', leading[0].includes('菜单 #main（自绘）'));

  const trailing = findMenuSeparatorIssues([item('a'), item('b'), sep()], '菜单 #main');
  check('末条分隔线检出', trailing.length === 1 && trailing[0].includes('末条'));

  const dup = findMenuSeparatorIssues([item('a'), sep(), sep(), item('b')], '菜单 #main');
  check('相邻分隔线（重复线）检出', dup.length === 1 && dup[0].includes('相邻分隔线'));
  // 违例定位到序号（第 2、3 条，1 基）
  check('重复线违例带序号', dup[0].includes('第 2、3 条'));

  // 单条分隔线：既顶到菜单头也顶到菜单尾
  check('单条分隔线报两处（头 + 尾）', findMenuSeparatorIssues([sep()]).length === 2);
  // 连续三条（夹在内容项之间）：两个相邻对，无头尾违例
  check('连续三条分隔线报两个相邻对', findMenuSeparatorIssues([item('a'), sep(), sep(), sep(), item('b')]).length === 2);

  // ---------- 哪些条目算「有内容」 ----------
  const betweenCheckables: MenuGuardRow[] = [
    item('a'), sep(),
    { type: 'radio', id: 'r', label: 'r' }, sep(),
    { type: 'checkbox', id: 'c', label: 'c' }, sep(),
    { type: 'header', label: 'H' }, sep(),
    { label: 'no type' }, // 原生模板普通项常缺 type
    item('z'),
  ];
  check('radio/checkbox/header/缺 type 项都算内容', findMenuSeparatorIssues(betweenCheckables).length === 0);

  // ---------- 子菜单递归：两种字段名 ----------
  const badNativeSub: MenuGuardRow[] = [item('a'), { id: 'sub', label: 'S', submenu: [sep(), item('x')] }];
  const nativeSubIssues = findMenuSeparatorIssues(badNativeSub, '标签页右键菜单');
  check('submenu 字段的首条违例检出', nativeSubIssues.length === 1 && nativeSubIssues[0].includes('首条是分隔线'));
  check('违例路径带父条目 id', nativeSubIssues[0].includes('标签页右键菜单 / #sub'));

  const badTitlebarSub: MenuGuardRow[] = [
    item('a'), sep(),
    { type: 'submenu', id: 'recent', label: '最近', items: [item('x'), sep()] },
  ];
  const titlebarSubIssues = findMenuSeparatorIssues(badTitlebarSub);
  check('items 字段（自绘节点）的末条违例检出', titlebarSubIssues.length === 1 && titlebarSubIssues[0].includes('末条'));
  check('自绘子菜单违例路径带父条目 id', titlebarSubIssues[0].includes('/ #recent'));

  // 子菜单里干净、外层也干净 → 不误报；子菜单违例不掩盖外层违例
  const nestedBad: MenuGuardRow[] = [
    sep(),
    { id: 'sub', label: 'S', submenu: [{ id: 'deep', label: 'D', submenu: [sep(), sep()] }] },
  ];
  const nestedIssues = findMenuSeparatorIssues(nestedBad);
  // 外层首条 1 条 + 最内层 [sep, sep]（首 + 末 + 相邻）3 条
  check('逐层递归：外层 + 内层违例都检出', nestedIssues.length === 4);
  check('最深层违例路径逐级拼接', nestedIssues.some((i) => i.includes('/ #sub / #deep')));

  // submenu 不是数组（Menu 实例形态）：跳过、不炸
  const menuInstance: MenuGuardRow = { id: 'sub', label: 'S', submenu: { getItems() { return []; } } };
  check('submenu 为对象实例时不下探', findMenuSeparatorIssues([item('a'), sep(), menuInstance, sep(), item('b')]).length === 0);

  // ---------- webview antd 菜单：separator 标记 + children 字段 ----------
  // antd 菜单项没有原生分隔线类型，分隔线是自绘 label（components/ToggleMenu.tsx 的 makeDivider），
  // 靠 `separator: true` 标记让同一份守护认得出来（src/shared/menuSeparators.ts）。
  const webviewSep = (key: string): MenuGuardRow => ({ key, separator: true, label: {} });
  const webviewRows: MenuGuardRow[] = [
    { key: 'settings', label: {} },
    webviewSep('divider-1'),
    { key: 'modelGroup', type: 'submenu', label: {}, children: [{ key: 'provider', label: {} }] },
    webviewSep('divider-4'),
    webviewSep('divider-5'),
    { key: 'askMode', label: {} },
  ];
  const webviewIssues = findMenuSeparatorIssues(webviewRows, '输入区功能菜单');
  check('separator 标记的自绘分隔线计入重复线', webviewIssues.length === 1 && webviewIssues[0].includes('相邻分隔线'));
  check('自绘分隔线违例带序号', webviewIssues[0].includes('第 4、5 条'));

  const webviewSubIssues = findMenuSeparatorIssues([
    { key: 'mcpGroup', type: 'submenu', label: {}, children: [webviewSep('divider-x'), { key: 'm', label: {} }] },
  ], '输入区功能菜单');
  check('children 字段（antd 子菜单）递归下探', webviewSubIssues.length === 1 && webviewSubIssues[0].includes('首条是分隔线'));
  check('antd 违例路径带父条目 key', webviewSubIssues[0].includes('输入区功能菜单 / #mcpGroup'));

  // ---------- assertMenuSeparators ----------
  let threw = false;
  try {
    assertMenuSeparators([item('a'), item('b')], '托盘菜单');
  } catch {
    threw = true;
  }
  check('干净菜单 assert 静默', !threw);

  let message = '';
  try {
    assertMenuSeparators([item('a'), sep(), sep()], '托盘菜单');
  } catch (err) {
    message = err instanceof Error ? err.message : String(err);
  }
  check('违例 assert 抛错', message.includes('菜单分隔线违规'));
  check('抛错信息带菜单名与逐条违例', message.includes('托盘菜单') && message.includes('相邻分隔线') && message.includes('末条'));

  finish();
});
