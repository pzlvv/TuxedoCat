/**
 * 菜单分隔线守护（纯函数，不 import electron：主进程与单测都直接引用）。
 *
 * 分隔线是菜单定义里手工摆放的，而主菜单 / 标签页右键菜单 / 托盘菜单的条目会按条件
 * 增减（最近列表、本地与远程终端分叉等），条目一动，分隔线就容易变成「头线 / 尾线 /
 * 重复线」。渲染还分两条路：原生菜单按定义直接渲染，自绘标题栏菜单另外会丢掉没有 id
 * 的条目（`electron/main.ts` 的 `toTitlebarMenuNodes`）——看着干净的定义也可能在自绘
 * 侧留下孤线。所以每个装配点在渲染前都要过同一份体检。
 *
 * 守护口径（结构不变量，子菜单逐层递归）：
 * - 首条不能是分隔线（前面没有可分隔的内容）；
 * - 末条不能是分隔线（后面没有可分隔的内容）；
 * - 相邻两条不能都是分隔线（重复线）。
 *
 * 「缺线」（两组之间该有一条而没有）属于分组意图，结构上反推不出来，不在守护范围；
 * 守护负责的是「不该存在的线」。违规直接抛错、不静默修线（docs/architecture/principles.md 第 1 节）：
 * 分隔线异常说明菜单定义接线错了，悄悄补删只会掩盖真实原因。
 *
 * 口径由 `src/test/menuSeparators.test.ts` 锁定。
 */

/**
 * 守护需要的结构子集。三种实际入参形状不同但都满足它：
 * - 菜单定义（main.ts 的 `MenuItemDef`）与原生模板（`Electron.MenuItemConstructorOptions`）
 *   的子项挂在 `submenu`；
 * - 自绘展示节点（titlebarMenuHtml.ts 的 `TitlebarMenuNode`）的子项挂在 `items`。
 * 两个子项字段声明成 unknown 是因为原生模板允许 `submenu` 给 `Menu` 实例（守护看不见
 * 其内部），运行时只遍历数组形态。
 */
export interface MenuGuardRow {
  /** 只有 `'separator'` 是分隔线；其余（normal / item / radio / checkbox / submenu / header）按内容项处理 */
  type?: string;
  /** 报错信息里定位用；缺 label 时退化为序号 */
  id?: string;
  label?: string;
  submenu?: unknown;
  items?: unknown;
}

/**
 * 体检一份菜单（含子菜单递归），返回违规清单；空数组＝干净。
 * `menuLabel` 是清单里路径的根（如「托盘菜单」），子菜单逐级追加 ` / 父条目`。
 */
export function findMenuSeparatorIssues(rows: readonly MenuGuardRow[], menuLabel = '菜单'): string[] {
  const issues: string[] = [];
  const visit = (list: readonly MenuGuardRow[], path: string): void => {
    if (list.length === 0) return;
    if (isSeparator(list[0])) {
      issues.push(`${path}：首条是分隔线（前面没有可分隔的内容）`);
    }
    if (isSeparator(list[list.length - 1])) {
      issues.push(`${path}：第 ${list.length} 条是分隔线（末条，后面没有可分隔的内容）`);
    }
    for (let i = 1; i < list.length; i++) {
      if (isSeparator(list[i - 1]) && isSeparator(list[i])) {
        issues.push(`${path}：第 ${i}、${i + 1} 条是相邻分隔线（重复线）`);
      }
    }
    list.forEach((row, index) => {
      const children = childRows(row);
      if (children) visit(children, `${path} / ${describeRow(row, index)}`);
    });
  };
  visit(rows, menuLabel);
  return issues;
}

/** 有违规就抛错（错误信息逐条列出口径与位置）；干净时静默返回 */
export function assertMenuSeparators(rows: readonly MenuGuardRow[], menuLabel: string): void {
  const issues = findMenuSeparatorIssues(rows, menuLabel);
  if (issues.length > 0) {
    throw new Error(`菜单分隔线违规：\n${issues.map((line) => `  - ${line}`).join('\n')}`);
  }
}

function isSeparator(row: MenuGuardRow): boolean {
  return row.type === 'separator';
}

/** 子项：菜单定义 / 原生模板挂在 submenu，自绘节点挂在 items；非数组形态不下探 */
function childRows(row: MenuGuardRow): readonly MenuGuardRow[] | undefined {
  const value = Array.isArray(row.submenu) ? row.submenu : row.items;
  return Array.isArray(value) ? (value as readonly MenuGuardRow[]) : undefined;
}

function describeRow(row: MenuGuardRow, index: number): string {
  if (row.id) return `#${row.id}`;
  if (row.label) return `「${row.label}」`;
  return `第 ${index + 1} 条`;
}
