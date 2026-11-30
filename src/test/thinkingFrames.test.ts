/**
 * thinking 帧动画的静态守卫。
 *
 * 为什么要有这条守卫：这条链上有四处必须互相对齐的东西，任一处单独改了都**不会报错**——
 *   素材（`src/webview/public/loading/` 的 light 与 dark 两张 sprite）
 *   → 参数（`src/webview/thinkingFramesParams.ts` 的 THINKING_FRAMES，唯一来源）
 *   → 样式（`styles/index.css` 的 `.thinking-frames`，只读 `--tf-*`，自己不留数字）
 *   → 打包白名单（`.vscodeignore`：这是白名单打包，漏一张 vsix 里就没那张图）。
 * 失败长什么样：sprite 与参数尺寸对不上 → 换帧停在半帧上；CSS 用了 TS 没投影的变量名 →
 * 整条 `animation` 简写失效，thinking 变成一张静止的第 0 帧；`.vscodeignore` 漏放行 →
 * 对应主题下 thinking 指示直接空白（Electron 反而正常，因为它的 files 是 `dist/**`）。
 *
 * 两套 sprite 的形状是否真的一致（球心常数共用一套的前提）不在这里查——那是逐像素的活，
 * 由 `scripts/gen-thinking-sprite.mjs` 的 alpha 对账与 `e2e/webview/thinkingFrames.spec.ts`
 * 的浏览器内比对负责。
 *
 * 运行方式：`npm run test:unit -- thinkingFrames`
 */
import * as fs from 'fs';
import * as path from 'path';
import {
  THINKING_FRAMES,
  THINKING_FRAMES_SPRITES,
  loopFrameCount,
  shownFrameWidth,
  thinkingFramesVars,
  thinkingUsesFrames,
} from '../webview/thinkingFramesParams';
import { createChecker, runTests } from './helpers/harness';

const REPO_ROOT = path.resolve(__dirname, '..', '..', '..');
const PUBLIC_WEBVIEW = path.join(REPO_ROOT, 'src', 'webview', 'public');
const FRAMES_DIR = path.join(PUBLIC_WEBVIEW, 'loading');
const STYLES = path.join(REPO_ROOT, 'src', 'webview', 'styles', 'index.css');
const VSCODEIGNORE = path.join(REPO_ROOT, '.vscodeignore');

function read(file: string): string {
  if (!fs.existsSync(file)) throw new Error(`缺少文件：${path.relative(REPO_ROOT, file)}`);
  return fs.readFileSync(file, 'utf8');
}

/**
 * 读 PNG 的 IHDR（不解码）：签名 + 宽高 + 位深 + 颜色类型 + 隔行。
 * canvas 合成只搬像素，这几项与参数不一致就是「素材换了但代码没跟上」。
 */
function readPngIhdr(file: string): { width: number; height: number; bitDepth: number; colorType: number; interlace: number } {
  const buf = fs.readFileSync(file);
  if (buf.subarray(0, 8).toString('hex') !== '89504e470d0a1a0a') throw new Error(`${path.basename(file)} 不是 PNG`);
  return {
    width: buf.readUInt32BE(16),
    height: buf.readUInt32BE(20),
    bitDepth: buf[24],
    colorType: buf[25],
    interlace: buf[28],
  };
}

runTests('thinkingFrames', async () => {
  const { check, finish } = createChecker();

  // ── 1. 素材：两张 sprite 都在位、几何与参数一致、散帧不残留 ────────────
  const themes = Object.keys(THINKING_FRAMES_SPRITES) as (keyof typeof THINKING_FRAMES_SPRITES)[];
  check('两套主题都在清单里（light / dark）', themes.length === 2
    && themes.includes('light') && themes.includes('dark'));
  for (const theme of themes) {
    const rel = THINKING_FRAMES_SPRITES[theme];
    const spritePath = path.join(PUBLIC_WEBVIEW, rel);
    check(`sprite 落位（${theme}: ${rel}）`, fs.existsSync(spritePath));
    if (!fs.existsSync(spritePath)) continue;
    const ihdr = readPngIhdr(spritePath);
    check(
      `${theme}: sprite 尺寸 ${ihdr.width}×${ihdr.height} = ${THINKING_FRAMES.total} 帧 × `
      + `${THINKING_FRAMES.srcW}×${THINKING_FRAMES.srcH}（改了帧数/尺寸要重跑 npm run gen:frames）`,
      ihdr.width === THINKING_FRAMES.total * THINKING_FRAMES.srcW && ihdr.height === THINKING_FRAMES.srcH,
    );
    check(
      `${theme}: sprite 是 8 位 RGBA 非隔行（实际 bitDepth=${ihdr.bitDepth} colorType=${ihdr.colorType} interlace=${ihdr.interlace}）`,
      ihdr.bitDepth === 8 && ihdr.colorType === 6 && ihdr.interlace === 0,
    );
  }
  // 散帧留在 public/ 就会被 vite 整份拷进产物，与 sprite 双份发（每套约 250 KB 冗余）
  const looseFrames = fs.existsSync(FRAMES_DIR)
    ? fs.readdirSync(FRAMES_DIR).filter((f) => /^(light|dark)_\d{4}\.png$/.test(f))
    : [];
  check(
    `public/loading 下不残留散帧（发现 ${looseFrames.length} 张：${looseFrames.slice(0, 3).join(', ')}）`,
    looseFrames.length === 0,
  );

  // ── 2. 参数与样式：`--tf-*` 的名字必须一一对应，CSS 侧不重复素材数字 ────
  const css = read(STYLES);
  const provided = new Set(Object.keys(thinkingFramesVars()));
  // CSS 自己只许派生「显示帧宽」这一个（= 素材帧宽 / 显示比例，两个来源变量都在上面）
  const cssDerived = new Set(['--tf-frame-w']);
  const used = new Set([...css.matchAll(/var\(\s*(--tf-[a-z0-9-]+)/g)].map((m) => m[1]));
  const missing = [...used].filter((n) => !provided.has(n) && !cssDerived.has(n));
  check(
    `CSS 用到的 ${used.size} 个 --tf-* 都有来源（TS 投影或 CSS 派生；缺：${missing.join(', ') || '无'}）`,
    used.size > 0 && missing.length === 0,
  );
  const declared = [...css.matchAll(/^\s*(--tf-[a-z0-9-]+)\s*:/gm)].map((m) => m[1]);
  const extra = declared.filter((n) => !cssDerived.has(n));
  check(
    `CSS 不自建 --tf-*（只派生 --tf-frame-w；多出：${extra.join(', ') || '无'}）`,
    extra.length === 0,
  );
  // sprite 的地址只能走内联：写成 var(--tf-url) 会被样式表基准解析到 /assets/ 下去
  check(
    'CSS 不从自定义属性取 sprite 地址（url 基准必须是文档，不是样式表）',
    !/background-image:\s*var\(--tf-url\)/.test(css),
  );
  check(
    '帧动画的两条动画与两个关键帧都在（intro 一遍 + loop 无限）',
    /@keyframes thinking-frames-intro/.test(css)
      && /@keyframes thinking-frames-loop/.test(css)
      && /thinking-frames-intro\s+calc/.test(css)
      && /thinking-frames-loop\s+calc/.test(css),
  );
  check(
    '隐藏态有交代（停绘制不改布局）',
    /\.thinking-frames\[data-hidden\]/.test(css),
  );
  // 帧动画恒播（docs/adr/0023）：Windows 的「动画效果」开关（VM / RDP 默认关）被 Chromium
  // 映射成 prefers-reduced-motion: reduce，跟着走会让这批环境的 thinking 停在静止第 0 帧。
  // 守卫反向钉住：.thinking-frames 不许再出现 reduced-motion 分支（回归即红）。
  check(
    '帧动画不跟随 prefers-reduced-motion（恒播，决策见 docs/adr/0023）',
    !/@media \(prefers-reduced-motion: reduce\)[^@]*\.thinking-frames/.test(css),
  );

  // ── 3. 参数自洽：显示帧宽必须是整数 CSS px，否则 steps() 换帧留半像素残影 ──
  let shownW = Number.NaN;
  let thrown = '';
  try {
    shownW = shownFrameWidth();
  } catch (error) {
    thrown = String((error as Error).message);
  }
  check(
    `shownFrameWidth() 给整数 CSS px（实际 ${thrown ? `抛错：${thrown}` : `${shownW}px`}）`,
    thrown === '' && Number.isInteger(shownW),
  );
  check(
    `循环段帧数 ${loopFrameCount()} = 总帧数 ${THINKING_FRAMES.total} - 循环起点 ${THINKING_FRAMES.loopStart}`,
    loopFrameCount() === THINKING_FRAMES.total - THINKING_FRAMES.loopStart && loopFrameCount() > 0,
  );
  check(
    `循环起点在帧序内（0 < ${THINKING_FRAMES.loopStart} < ${THINKING_FRAMES.total}）`,
    THINKING_FRAMES.loopStart > 0 && THINKING_FRAMES.loopStart < THINKING_FRAMES.total,
  );

  // ── 4. 门控真值表：风格决定画法，compacting 优先于用户选择 ──────────────
  // 主题不在判据里（两套素材形状相同），它只决定取哪一张 sprite——清单见上面的落位检查。
  // `specs/062-thinking-animation-style/spec.md` FR-007：压缩中恒用文案，那一行不随风格变。
  const gate: Array<{ mode: 'thinking' | 'compacting'; style: 'frames' | 'text'; want: boolean }> = [
    { mode: 'thinking', style: 'frames', want: true },
    { mode: 'thinking', style: 'text', want: false },
    { mode: 'compacting', style: 'frames', want: false },
    { mode: 'compacting', style: 'text', want: false },
  ];
  const wrong = gate.filter((g) => thinkingUsesFrames(g.mode, g.style) !== g.want);
  check(
    `thinkingUsesFrames 真值表相符（不符：${wrong.map((g) => `${g.mode}/${g.style}`).join(', ') || '无'}）`,
    wrong.length === 0,
  );

  // ── 5. 打包白名单：漏了不会报错，只会让对应主题的 thinking 空白 ─────────
  const ignore = read(VSCODEIGNORE);
  const whitelistLines = ignore.split('\n').filter((line) => line.startsWith('!'));
  for (const theme of themes) {
    // 放行方式允许两种：整目录 `loading/**`，或点名到这张文件；不允许「靠更宽的规则碰巧盖住」
    const rel = THINKING_FRAMES_SPRITES[theme];
    const expected = `dist/webview/${rel}`;
    const allowed = whitelistLines.some((line) => {
      const rule = line.slice(1).trim();
      return rule === expected
        || (rule.endsWith('/**') && expected.startsWith(rule.slice(0, -3)));
    });
    check(`.vscodeignore 放行了 ${expected}（白名单打包，漏放行 = vsix 里没这张图）`, allowed);
  }

  await finish();
});
