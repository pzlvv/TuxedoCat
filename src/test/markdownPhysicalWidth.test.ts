/**
 * Markdown 预览正文固定物理宽度换算（`electron/displayMetrics.ts`）。
 *
 * 覆盖：WMI 物理尺寸输出解析、多显示器按纵横比选显示器、cm → CSS px 换算与
 * 物理尺寸缺失时的 CSS 参考像素密度回退。
 *
 * 运行方式：npm run test:unit -- markdown-physical-width
 */

import {
  MARKDOWN_BODY_MAX_WIDTH_CM,
  markdownBodyMaxWidthPx,
  parseMonitorPhysicalSizes,
  pickMonitorPhysicalWidthCm,
} from '../../electron/displayMetrics';
import { createChecker, runTests } from './helpers/harness';

async function run(): Promise<void> {
  const { check, finish } = createChecker();

  // ── 解析 WMI 输出 ──
  const parsed = parseMonitorPhysicalSizes('34,23\r\n60,34\n');
  check(
    '解析每行「宽cm,高cm」输出',
    parsed.length === 2 && parsed[0]?.widthCm === 34 && parsed[0]?.heightCm === 23
      && parsed[1]?.widthCm === 60 && parsed[1]?.heightCm === 34,
  );
  check(
    '空行与非法 / 非正数行忽略',
    parseMonitorPhysicalSizes('\nbad\n0,23\n34,-1\n').length === 0,
  );

  // ── 多显示器按纵横比选物理宽度 ──
  const monitors = [
    { widthCm: 34, heightCm: 23 },
    { widthCm: 60, heightCm: 34 },
  ];
  check(
    '16:10 显示器选 34cm',
    pickMonitorPhysicalWidthCm(monitors, { width: 1560, height: 1040 }) === 34,
  );
  check(
    '16:9 显示器选 60cm',
    pickMonitorPhysicalWidthCm(monitors, { width: 2560, height: 1440 }) === 60,
  );
  check('无候选返回 null', pickMonitorPhysicalWidthCm([], { width: 1920, height: 1080 }) === null);

  // ── 最大物理宽度 → CSS px ──
  check(
    '34cm 面板上 33cm → 1514 CSS px',
    markdownBodyMaxWidthPx({
      maxWidthCm: MARKDOWN_BODY_MAX_WIDTH_CM,
      displayCssWidthPx: 1560,
      physicalWidthCm: 34,
    }) === 1514,
  );
  check(
    '60cm 面板上 33cm → 1408 CSS px',
    markdownBodyMaxWidthPx({ maxWidthCm: 33, displayCssWidthPx: 2560, physicalWidthCm: 60 }) === 1408,
  );
  check(
    '物理尺寸缺失按 CSS 1in=96px 换算（33cm → 1247 CSS px）',
    markdownBodyMaxWidthPx({ maxWidthCm: 33, displayCssWidthPx: 1560, physicalWidthCm: null }) === 1247,
  );

  let threw = false;
  try {
    markdownBodyMaxWidthPx({ maxWidthCm: 0, displayCssWidthPx: 1560, physicalWidthCm: 34 });
  } catch {
    threw = true;
  }
  check('非法最大宽度直接抛错', threw);

  finish();
}

runTests('markdownPhysicalWidth', run);
