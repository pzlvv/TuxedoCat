#!/usr/bin/env node
/**
 * 把 thinking 帧动画的散帧合成横向 sprite（light 与 dark 两套）。
 *
 * 为什么合成：散帧做法在 webview 里是「42 次请求 + 42 次解码 + 42 个 DOM 图层」
 * （一个 thinking 指示挂 42 个节点，与 `gen-icons.mjs` 压图标节点数的动机同类）；
 * 合成后是一张图 + 一个元素 + CSS `steps()` 推 `background-position-x`。
 *
 * 为什么用 chromium 而不是图像库：仓库没有 sharp/pngjs 之类依赖，而 `@playwright/test`
 * 已是 devDependency。注意图源必须是 `data:` 或同源——`file://` 与跨源都会让 canvas
 * tainted，`toDataURL` 直接抛 SecurityError。
 *
 * 两套素材的分工：形状完全相同，只有毛线球那根线的颜色不同——light 用黑线，dark 用
 * 白线（黑线在深色底上会整个看不见）。于是本脚本除了逐主题无损校验，还断言
 * **两套 sprite 的 alpha 通道逐字节相等**：形状一旦分叉，
 * `src/webview/thinkingFramesParams.ts` 的球心常数（`ballX` / `ballY`，两套共用）
 * 就对不上其中一套，落点会静默错位——这条断言把它钉住。
 *
 * 输入是 `src/webview/public/loading/` 下的设计导出件（`light_NNNN.png` / `dark_NNNN.png`），
 * 产物 `<theme>_sprite.png` 是**唯一入库的运行时资源**：某主题合成成功后会删掉该主题散帧
 * （sprite 是 as-built 事实，散帧只是中间产物，留着会被 vite 整份拷进产物与 sprite 双份发）。
 * 要重做某一主题：把该主题的 42 张导出件按 `<theme>_NNNN.png` 放回本目录（dark 那份来自
 * 设计侧「时间轴 N_NNNN.png」，放回时要按此重命名，序号必须连续且与帧序一致），再跑本脚本。
 *
 * 用法: node scripts/gen-thinking-sprite.mjs [--theme light|dark|both] [--keep-frames]
 *   --theme       只合成指定主题（默认 both；某主题散帧缺失即失败，用这个跳过它）
 *   --keep-frames 只合成与校验，不删散帧（改参数时用）
 */
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'url';
import { chromium } from '@playwright/test';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const ROOT = path.resolve(__dirname, '..');
const DIR = path.join(ROOT, 'src', 'webview', 'public', 'loading');
const THEMES = ['light', 'dark'];

/**
 * 参数不在这里抄一遍：帧数与素材几何读 `src/webview/thinkingFramesParams.ts` 的
 * `THINKING_FRAMES` 字面量，两套 sprite 的路径读同文件的 `THINKING_FRAMES_SPRITES`
 * （与 `gen-icons.mjs` 扫源码是同一路子）。素材与代码对不上时当场失败。
 */
function readFramesParams() {
  const src = fs.readFileSync(path.join(ROOT, 'src', 'webview', 'thinkingFramesParams.ts'), 'utf8');
  const block = /const THINKING_FRAMES = \{([\s\S]*?)\n\} as const;/.exec(src);
  if (!block) fail('读不到 src/webview/thinkingFramesParams.ts 的 THINKING_FRAMES 块');
  const num = (key) => {
    const m = new RegExp(`^\\s*${key}:\\s*(-?[0-9.]+),`, 'm').exec(block[1]);
    if (!m) fail(`THINKING_FRAMES 里读不到 ${key}`);
    return Number(m[1]);
  };
  const spritesBlock = /const THINKING_FRAMES_SPRITES = \{([\s\S]*?)\n\} as const;/.exec(src);
  if (!spritesBlock) fail('读不到 THINKING_FRAMES_SPRITES 块');
  const spriteRel = {};
  for (const theme of THEMES) {
    const m = new RegExp(`^\\s*${theme}: '([^']+)'`, 'm').exec(spritesBlock[1]);
    if (!m) fail(`THINKING_FRAMES_SPRITES 里读不到 ${theme}`);
    spriteRel[theme] = m[1];
  }
  return {
    total: num('total'),
    loopStart: num('loopStart'),
    srcW: num('srcW'),
    srcH: num('srcH'),
    authorScale: num('authorScale'),
    spriteRel,
  };
}

const P = readFramesParams();
const { total: FRAME_COUNT, loopStart: LOOP_START, srcW: FRAME_W, srcH: FRAME_H, authorScale: AUTHOR_SCALE } = P;

function fail(message) {
  throw new Error(`[gen-thinking-sprite] ${message}`);
}

const themeArg = (() => {
  const i = process.argv.indexOf('--theme');
  if (i < 0) return 'both';
  const v = process.argv[i + 1];
  if (v !== 'light' && v !== 'dark' && v !== 'both') {
    fail(`--theme 只接受 light / dark / both，收到 ${v}`);
  }
  return v;
})();
const keepFrames = process.argv.includes('--keep-frames');
const selected = themeArg === 'both' ? THEMES : [themeArg];

/**
 * 读 PNG IHDR（不做解码）：签名 + 宽 + 高 + 位深 + 颜色类型 + 隔行。
 * 只有 RGBA / 8 位 / 非隔行的图才能被 canvas 原样搬运（否则浏览器会转换像素，
 * 「无损」这条断言就失去意义）。
 */
function readIhdr(file) {
  const buf = fs.readFileSync(file);
  const signature = buf.subarray(0, 8).toString('hex');
  if (signature !== '89504e470d0a1a0a') fail(`${file} 不是 PNG（签名不符）`);
  if (buf.subarray(12, 16).toString('ascii') !== 'IHDR') fail(`${file} 首块不是 IHDR`);
  return {
    width: buf.readUInt32BE(16),
    height: buf.readUInt32BE(20),
    bitDepth: buf[24],
    colorType: buf[25],
    interlace: buf[28],
    bytes: buf.length,
  };
}

/** 散帧文件名 = `<theme>_` + 4 位序号；序号必须连续，缺哪张就点名哪张 */
function frameFile(theme, i) {
  return path.join(DIR, `${theme}_${String(i).padStart(4, '0')}.png`);
}

function collectFrames(theme) {
  const files = [];
  for (let i = 0; i < FRAME_COUNT; i++) {
    const file = frameFile(theme, i);
    if (!fs.existsSync(file)) {
      const others = THEMES.filter((t) => t !== theme);
      const provenance = theme === 'dark'
        ? '（设计侧导出件名为「时间轴 N_NNNN.png」，放回时要按 dark_NNNN.png 重命名）'
        : '';
      fail(`主题 ${theme} 缺帧 ${path.basename(file)}：散帧是本主题的输入，产物 sprite 无法反推。`
        + ` 要重做该主题请把 ${FRAME_COUNT} 张 ${theme}_NNNN.png 放回 ${path.relative(ROOT, DIR)}/`
        + provenance
        + `；只想重做别的主题用 --theme ${others.join(' | --theme ')}`);
    }
    const ihdr = readIhdr(file);
    if (ihdr.width !== FRAME_W || ihdr.height !== FRAME_H) {
      fail(`${theme}: ${path.basename(file)} 是 ${ihdr.width}×${ihdr.height}，与口径 ${FRAME_W}×${FRAME_H} 不符`
        + `（sprite 总宽 = 帧数 × 帧宽，CSS 的 --tf-src-w / --tf-src-h 也取自同一处）`);
    }
    if (ihdr.bitDepth !== 8 || ihdr.colorType !== 6 || ihdr.interlace !== 0) {
      fail(`${theme}: ${path.basename(file)} 不是 8 位 RGBA 非隔行（bitDepth=${ihdr.bitDepth} `
        + `colorType=${ihdr.colorType} interlace=${ihdr.interlace}），canvas 会转换像素`);
    }
    files.push(file);
  }
  return files;
}

// 显示帧宽（= sprite 每列在屏上占多少 CSS px）必须是整数：`steps()` 每帧跳一个帧宽，
// 列边界落在半像素上会在换帧时留亚像素残影。与运行时同一道守卫，见
// `src/webview/thinkingFramesParams.ts` 的 `shownFrameWidth()`。
const shownFrameW = FRAME_W / AUTHOR_SCALE;
if (!Number.isInteger(shownFrameW)) {
  fail(`显示帧宽 ${shownFrameW}px 不是整数 CSS px：srcW ${FRAME_W} 与 authorScale ${AUTHOR_SCALE} 不匹配`);
}

const browser = await chromium.launch();
const page = await browser.newPage();
await page.setContent('<!doctype html><title>gen-thinking-sprite</title>');

const toDataUrl = (file) => 'data:image/png;base64,' + fs.readFileSync(file).toString('base64');

for (const theme of selected) {
  const files = collectFrames(theme);
  const spritePath = path.join(DIR, path.basename(P.spriteRel[theme]));
  if (fs.existsSync(spritePath)) {
    const old = readIhdr(spritePath);
    console.log(`[gen-thinking-sprite] ${theme}: 已有 sprite ${old.width}×${old.height}`
      + `（${(old.bytes / 1024).toFixed(1)} KB），将被重做`);
  }

  const frames = files.map(toDataUrl);
  const result = await page.evaluate(async ({ dataUrls, frameW, frameH }) => {
    const decode = async (url, w, h) => {
      const im = new Image();
      im.src = url;
      await im.decode();
      const c = document.createElement('canvas');
      c.width = w;
      c.height = h;
      const ctx = c.getContext('2d', { willReadFrequently: true });
      ctx.drawImage(im, 0, 0);
      return ctx.getImageData(0, 0, w, h).data;
    };
    const spriteW = frameW * dataUrls.length;
    const canvas = document.createElement('canvas');
    canvas.width = spriteW;
    canvas.height = frameH;
    const ctx = canvas.getContext('2d');
    // 逐帧解码后画到对应列（一张图一次 drawImage，避免异步竞态）
    for (let i = 0; i < dataUrls.length; i++) {
      const im = new Image();
      im.src = dataUrls[i];
      await im.decode();
      ctx.drawImage(im, i * frameW, 0);
    }
    const png = canvas.toDataURL('image/png');

    // 无损校验：把 sprite 再解码，逐帧逐通道与原帧比对。
    // 差异≠0 说明编码链在动像素（例如 palette 化或 premultiply），必须当场失败。
    const back = await decode(png, spriteW, frameH);
    let diffBytes = 0;
    let maxDelta = 0;
    for (let i = 0; i < dataUrls.length; i++) {
      const ref = await decode(dataUrls[i], frameW, frameH);
      for (let y = 0; y < frameH; y++) {
        const spriteRow = (y * spriteW + i * frameW) * 4;
        const refRow = y * frameW * 4;
        for (let x = 0; x < frameW * 4; x++) {
          const d = Math.abs(back[spriteRow + x] - ref[refRow + x]);
          if (d) {
            diffBytes++;
            if (d > maxDelta) maxDelta = d;
          }
        }
      }
    }
    return { pngBase64: png.slice(png.indexOf(',') + 1), width: canvas.width, height: canvas.height, diffBytes, maxDelta };
  }, { dataUrls: frames, frameW: FRAME_W, frameH: FRAME_H });

  if (result.diffBytes !== 0) {
    fail(`${theme}: sprite 往返有 ${result.diffBytes} 个通道字节不同（最大差值 ${result.maxDelta}），不是无损合成，不产出`);
  }

  fs.writeFileSync(spritePath, Buffer.from(result.pngBase64, 'base64'));
  const spriteIhdr = readIhdr(spritePath);
  const expectW = FRAME_W * FRAME_COUNT;
  if (spriteIhdr.width !== expectW || spriteIhdr.height !== FRAME_H) {
    fail(`${theme}: 产物尺寸 ${spriteIhdr.width}×${spriteIhdr.height}，期望 ${expectW}×${FRAME_H}`);
  }

  const framesKb = files.reduce((s, f) => s + fs.statSync(f).size, 0) / 1024;
  console.log(`[gen-thinking-sprite] ${theme}: ${FRAME_COUNT} 帧 → ${path.relative(ROOT, spritePath)} `
    + `${spriteIhdr.width}×${spriteIhdr.height}，${(spriteIhdr.bytes / 1024).toFixed(1)} KB（散帧合计 ${framesKb.toFixed(1)} KB）`);
  console.log(`  无损校验：往返 0 字节差异；显示帧宽 ${shownFrameW}px（整数 ✓），`
    + `循环起点第 ${LOOP_START} 帧的列边界 ${shownFrameW * LOOP_START}px`);

  if (keepFrames) {
    console.log(`  --keep-frames：${theme} 散帧保留`);
  } else {
    for (const f of files) fs.rmSync(f);
    console.log(`  已删除 ${theme} 的 ${FRAME_COUNT} 张散帧（sprite 是运行时唯一需要的资源）`);
  }
}

// ── 跨主题形状一致性：两套 sprite 的 alpha 通道必须逐字节相等 ──────────────
// 只有线的颜色该不同（light 黑线 / dark 白线）。形状一旦分叉，共用的球心常数
// 就对不上其中一套，rail 会偏出球心而不报错——所以钉在这里。
{
  const paths = THEMES.map((t) => path.join(DIR, path.basename(P.spriteRel[t])));
  if (paths.every((p) => fs.existsSync(p))) {
    const buffers = paths.map(toDataUrl);
    const alphaDiff = await page.evaluate(async ({ urls, w, h }) => {
      const alpha = [];
      for (const url of urls) {
        const im = new Image();
        im.src = url;
        await im.decode();
        const c = document.createElement('canvas');
        c.width = w;
        c.height = h;
        const ctx = c.getContext('2d', { willReadFrequently: true });
        ctx.drawImage(im, 0, 0);
        const d = ctx.getImageData(0, 0, w, h).data;
        const a = new Uint8Array(w * h);
        for (let i = 0; i < w * h; i++) a[i] = d[i * 4 + 3];
        alpha.push(a);
      }
      let diff = 0;
      for (let i = 0; i < alpha[0].length; i++) {
        if (alpha[0][i] !== alpha[1][i]) diff++;
      }
      return diff;
    }, { urls: buffers, w: FRAME_W * FRAME_COUNT, h: FRAME_H });
    if (alphaDiff !== 0) {
      fail(`两套 sprite 的 alpha 通道有 ${alphaDiff} 个像素不同：形状分叉了。球心常数 ballX/ballY 是`
        + `两套共用的，分叉后 rail 会偏出其中一套的球心。只允许线的颜色不同（light 黑线 / dark 白线）`);
    }
    console.log(`[gen-thinking-sprite] 跨主题形状一致：${THEMES.join(' / ')} 的 alpha 通道逐字节相等 ✓`);
  } else {
    console.log(`[gen-thinking-sprite] 跨主题形状校验跳过：${THEMES.filter((t, i) => !fs.existsSync(paths[i]))
      .join(' / ')} 的 sprite 不在位（补齐两套后本项才生效）`);
  }
}

await browser.close();
