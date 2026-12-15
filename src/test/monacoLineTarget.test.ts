/**
 * 查看器行目标（specs/066 FR-002 / FR-003）：解析与夹紧。
 *
 * 锁两件事：
 * - `parseLineTarget` 对非法 / 缺失 IPC 载荷回 `null`，不猜行号；
 * - `clampLineTarget` 把 1-based 区间夹到 1..lineCount（起点 < 1 → 1、终点 < 起点 → 起点、
 *   超过总行数 → 末行），并保留 `select`（Read 选中 / Edit 只定位）。
 *
 * 运行方式：npm run test:unit -- monaco-line-target
 */

import { clampLineTarget, parseLineTarget } from '../../electron/monaco/lineTarget';
import { createChecker, runTests } from './helpers/harness';

async function run(): Promise<void> {
  const { check, finish } = createChecker();

  // ── parseLineTarget ──
  check('缺失载荷 → null', parseLineTarget(undefined) === null);
  check('null 载荷 → null', parseLineTarget(null) === null);
  check('非对象载荷 → null', parseLineTarget('3-5') === null);
  check('缺 start → null', parseLineTarget({ end: 5, select: true }) === null);
  check('缺 end → null', parseLineTarget({ start: 3, select: true }) === null);
  check('NaN 行号 → null', parseLineTarget({ start: Number.NaN, end: 5 }) === null);
  const parsed = parseLineTarget({ start: 3, end: 5, select: true });
  check(
    '合法载荷原样解析',
    parsed?.start === 3 && parsed.end === 5 && parsed.select === true,
  );
  check(
    'select 非 true（缺失 / 假值）按 false 解析（Edit 只定位）',
    parseLineTarget({ start: 3, end: 5 })?.select === false,
  );

  // ── clampLineTarget ──
  const normal = clampLineTarget({ start: 3, end: 5, select: true }, 10);
  check('正常区间不变', normal.start === 3 && normal.end === 5 && normal.select === true);
  const negative = clampLineTarget({ start: -2, end: 0, select: false }, 10);
  check('起点 < 1 夹到 1，终点 < 起点夹到起点', negative.start === 1 && negative.end === 1);
  check('select 在夹紧后保留', negative.select === false);
  const reversed = clampLineTarget({ start: 7, end: 2, select: true }, 10);
  check('终点 < 起点夹到起点', reversed.start === 7 && reversed.end === 7);
  const overflow = clampLineTarget({ start: 8, end: 99, select: true }, 10);
  check('超过总行数夹到末行', overflow.start === 8 && overflow.end === 10);
  const pastEnd = clampLineTarget({ start: 42, end: 50, select: false }, 10);
  check('起点也超过总行数时夹到末行', pastEnd.start === 10 && pastEnd.end === 10);
  const noModel = clampLineTarget({ start: 5, end: 6, select: true }, 0);
  check('行数未知按 1 处理（不抛错）', noModel.start === 1 && noModel.end === 1);

  finish();
}

runTests('monacoLineTarget', run);
