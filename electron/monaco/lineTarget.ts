/**
 * 查看器窗口的行定位目标（specs/066 FR-002 / FR-003）：主进程与页面两侧共用。
 *
 * - `start` / `end`：1-based 含端点的行区间（Read 的 offset/limit 或 Edit 的
 *   startLine/endLine）；
 * - `select`：全文视图里是否把整个行区间划成选区——Read 为真，Edit 为假（只滚动定位）。
 *
 * 纯模块：不 import Monaco / DOM，主进程（ElectronUIHost / fileOpen）与查看器页面
 * （monaco/main.ts / markdownMain.ts）导入同一份，单测直接驱动。
 */

export interface LineTarget {
  start: number;
  end: number;
  select: boolean;
}

/** 解析 IPC 下发的行定位目标；缺失或形状非法回 `null`（不猜行号） */
export function parseLineTarget(value: unknown): LineTarget | null {
  if (!value || typeof value !== 'object') return null;
  const v = value as { start?: unknown; end?: unknown; select?: unknown };
  if (typeof v.start !== 'number' || !Number.isFinite(v.start)) return null;
  if (typeof v.end !== 'number' || !Number.isFinite(v.end)) return null;
  return { start: v.start, end: v.end, select: v.select === true };
}

/**
 * 把行目标夹紧到 `1..lineCount`（含端点）：起点小于 1 取 1，终点小于起点取起点，
 * 两者都不超过总行数。行数未知（无模型）按 1 处理，保证定位不抛错也不落空。
 */
export function clampLineTarget(target: LineTarget, lineCount: number): LineTarget {
  const max = Math.max(1, Math.floor(Number.isFinite(lineCount) ? lineCount : 1));
  const start = Math.min(max, Math.max(1, Math.floor(target.start)));
  const end = Math.min(max, Math.max(start, Math.floor(target.end)));
  return { start, end, select: target.select };
}
