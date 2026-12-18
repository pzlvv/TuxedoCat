/**
 * 显示器物理尺寸换算（Markdown 预览正文固定物理最大宽度）。
 *
 * 正文最大宽度按物理尺寸固定为 33cm：各屏幕按自己的物理宽度把该 cm 换算成 CSS px，
 * 渲染出的正文在任何屏幕上的物理最大宽度一致；窗口更窄时正文随窗口收紧，不出现
 * 横向滚动。拿不到显示器物理尺寸的环境（非 Windows、WMI 无输出 / 查询失败）按
 * CSS 规范参考像素密度 1in = 96px 换算。
 */

import { execFile } from 'child_process';

/** 显示器物理尺寸（厘米，EDID 上报值） */
export interface MonitorPhysicalSize {
  widthCm: number;
  heightCm: number;
}

/** 正文最大物理宽度（cm） */
export const MARKDOWN_BODY_MAX_WIDTH_CM = 33;

/** CSS 规范参考像素密度：1in = 96px（拿不到显示器物理尺寸时的换算口径） */
const CSS_PX_PER_CM = 96 / 2.54;

/** 解析 PowerShell 每行 `宽cm,高cm` 的输出；非法行忽略（无有效行 → 空数组） */
export function parseMonitorPhysicalSizes(stdout: string): MonitorPhysicalSize[] {
  const sizes: MonitorPhysicalSize[] = [];
  for (const rawLine of stdout.split(/\r?\n/)) {
    const line = rawLine.trim();
    if (!line) continue;
    const [widthText, heightText] = line.split(',');
    const widthCm = Number(widthText);
    const heightCm = Number(heightText);
    if (!Number.isFinite(widthCm) || !Number.isFinite(heightCm)) continue;
    if (widthCm <= 0 || heightCm <= 0) continue;
    sizes.push({ widthCm, heightCm });
  }
  return sizes;
}

/**
 * 多显示器时按纵横比挑出与 Electron 显示器最接近的一项（WMI 不提供显示器与
 * Electron Display 的直接映射）；无候选返回 null。
 */
export function pickMonitorPhysicalWidthCm(
  sizes: readonly MonitorPhysicalSize[],
  displaySize: { width: number; height: number },
): number | null {
  if (sizes.length === 0 || !(displaySize.width > 0) || !(displaySize.height > 0)) return null;
  const displayRatio = displaySize.width / displaySize.height;
  let best: MonitorPhysicalSize | null = null;
  let bestDiff = Number.POSITIVE_INFINITY;
  for (const size of sizes) {
    const diff = Math.abs(size.widthCm / size.heightCm - displayRatio);
    if (diff < bestDiff) {
      best = size;
      bestDiff = diff;
    }
  }
  return best === null ? null : best.widthCm;
}

/** 最大物理宽度 → 当前显示器上的 CSS px（displayCssWidthPx 是该显示器 DIP 宽度） */
export function markdownBodyMaxWidthPx(input: {
  maxWidthCm: number;
  displayCssWidthPx: number;
  physicalWidthCm: number | null;
}): number {
  if (!(input.maxWidthCm > 0)) {
    throw new Error(`maxWidthCm 必须为正数，实得 ${String(input.maxWidthCm)}`);
  }
  if (input.physicalWidthCm === null) {
    return Math.round(input.maxWidthCm * CSS_PX_PER_CM);
  }
  if (!(input.physicalWidthCm > 0)) {
    throw new Error(`physicalWidthCm 必须为正数，实得 ${String(input.physicalWidthCm)}`);
  }
  if (!(input.displayCssWidthPx > 0)) {
    throw new Error(`displayCssWidthPx 必须为正数，实得 ${String(input.displayCssWidthPx)}`);
  }
  return Math.round((input.maxWidthCm / input.physicalWidthCm) * input.displayCssWidthPx);
}

/** Windows：从 WMI 读取活动显示器的物理尺寸（厘米）；非 Windows 返回空列表 */
export function queryMonitorPhysicalSizes(): Promise<MonitorPhysicalSize[]> {
  if (process.platform !== 'win32') return Promise.resolve([]);
  const script = [
    "Get-CimInstance -Namespace 'root\\wmi' -ClassName WmiMonitorBasicDisplayParams",
    '| Where-Object { $_.Active -and $_.MaxHorizontalImageSize -gt 0 -and $_.MaxVerticalImageSize -gt 0 }',
    '| ForEach-Object { "$($_.MaxHorizontalImageSize),$($_.MaxVerticalImageSize)" }',
  ].join(' ');
  return new Promise((resolve, reject) => {
    execFile(
      'powershell.exe',
      ['-NoProfile', '-NonInteractive', '-Command', script],
      { encoding: 'utf8', timeout: 10_000, windowsHide: true },
      (error, stdout) => {
        if (error) {
          reject(error);
          return;
        }
        resolve(parseMonitorPhysicalSizes(String(stdout)));
      },
    );
  });
}
