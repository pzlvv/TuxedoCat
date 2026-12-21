import { assetUri } from './webviewEnv';
import type { UiThinkingAnimation } from './thinkingAnimationStyle';

/**
 * thinking 帧动画的素材与节拍参数。
 *
 * 这一组数是**唯一来源**：
 *   - CSS（`src/webview/styles/index.css` 的 `.thinking-frames` 与 `@keyframes thinking-frames-*`）
 *     只读由这里投影出去的 `--tf-*` 自定义属性，自己不再写一遍数字；
 *   - `scripts/gen-thinking-sprite.mjs` 合成 sprite 时读的是本文件的同一组字面量，
 *     素材与代码对不上时当场失败，不静默出坏图。
 *
 * light 与 dark 各一张 sprite，画面各主题独立（线的颜色不同：light 黑线、dark 白线——
 * 黑线画在深色底上会整个看不见，线的摆动轨迹也各随各自的素材）。帧几何与球心位置两套各
 * 用同一套数（两套素材的球心落在同一处），这条前提没有自动断言：换素材时由
 * `src/test/thinkingFrames.test.ts` 的 IHDR 断言守尺寸、e2e 的落位判据守球心对 rail。
 *
 * `animationMode === 'compacting'` 不用帧动画（压缩要有字说在干什么），判据是本文件的
 * `thinkingUsesFrames`，`MessagesView.tsx` 的两处渲染点只调用它，不再各自表述。
 */
export const THINKING_FRAMES = {
  /** sprite 的列数 = 帧数 */
  total: 42,
  /** 正片放完一遍后，从这一帧起无限循环 */
  loopStart: 21,
  /** 帧率 */
  fps: 24,
  /** 单帧素材尺寸（8 位 RGBA，非隔行） */
  srcW: 300,
  srcH: 50,
  /** 素材按 150% 显示比例制作 → 落回 CSS px 要除掉的倍数 */
  authorScale: 1.5,
  /**
   * 帧内球心（light 与 dark 两套共用——两套素材的球心落在同一处）。
   * 三种独立量法的差都在 ±0.6px 内：上弧最小二乘拟圆 64.87 / 23.69、
   * 赤道弦中点 65.0、轮廓极端点 65.5 / 24.0。取**轮廓极端点**这一口径
   * （墨像素 lo..hi 覆盖连续区间 [lo, hi+1)，中心 = (lo + hi + 1) / 2），因为
   * e2e 的像素判据用的是同一套弦端点量法——常数与判据同源，才不会「常数错了判据还绿灯」。
   *
   * 这两个数必须从素材量出来，不能按口头坐标写死：rail 要穿过球心，落点才算对。
   * 换素材后由 `src/test/thinkingFrames.test.ts` 的 IHDR 断言守尺寸、e2e 的落位
   * 像素判据守球心对 rail——两套素材的球心要对齐，否则 `ballX` / `ballY` 只能对上其中一套。
   */
  ballX: 65.5,
  ballY: 24,
  /**
   * 解码余量：这段时间里元素显示 base 状态（第 0 帧），不白屏。两条动画的 delay 都带上它，
   * 交接点才不会错位——一个元素只加载一张 sprite，余量给一帧多一点就够。
   */
  leadMs: 160,
} as const;

/**
 * 这次 thinking 用帧动画还是维持原样（涟漪圆点 + 轮换文案）。
 * 两个渲染点共用这一个判定（`MessagesView.tsx` 的时间线节点与空态），规则只在这里写一遍。
 *
 * - `compacting` 恒用文案，优先级高于用户选择：动画表达不了「在压缩」这件事，那句话得有字
 *   （`specs/062-thinking-animation-style/spec.md` FR-007）。
 * - 其余情况由用户在设置面板里选的 `style` 决定（同一份事实的两处渲染点共用，不会出现
 *   一处帧动画一处文案）。
 * - **主题不参与判定**：light 与 dark 都有成套素材，主题只在 `thinkingFramesUri(theme)`
 *   那里决定取哪一张（FR-003）。
 */
export function thinkingUsesFrames(
  mode: 'thinking' | 'compacting',
  style: UiThinkingAnimation,
): boolean {
  if (mode === 'compacting') return false;
  return style === 'frames';
}

/**
 * 两套 sprite 在 webview 资源目录里的相对位置（`assetUri` 的基准目录 = 宿主注入 logoUri 的目录）。
 * 键名同时是 `scripts/gen-thinking-sprite.mjs` 的散帧前缀（`light_NNNN.png` / `dark_NNNN.png`），
 * 脚本按同一份清单合成，不在两处各写一遍文件名。
 */
export const THINKING_FRAMES_SPRITES = {
  light: 'loading/light_sprite.png',
  dark: 'loading/dark_sprite.png',
} as const;

/** 主题（决定用哪一张 sprite）——取值由上面那份清单派生，不另写一遍字面量 */
export type ThinkingFramesTheme = keyof typeof THINKING_FRAMES_SPRITES;

/** 循环段的帧数（= total - loopStart） */
export function loopFrameCount(): number {
  return THINKING_FRAMES.total - THINKING_FRAMES.loopStart;
}

/**
 * 显示后的单帧宽度，即 sprite 每一列在屏上占多少 CSS px。
 * 必须是整数：`steps()` 每帧跳一个帧宽，非整数的列边界会在换帧时留亚像素残影。
 */
export function shownFrameWidth(): number {
  const w = THINKING_FRAMES.srcW / THINKING_FRAMES.authorScale;
  if (!Number.isInteger(w)) {
    throw new Error(
      `[thinkingFrames] 显示帧宽 ${w}px 不是整数 CSS px：srcW ${THINKING_FRAMES.srcW} 与 authorScale ${THINKING_FRAMES.authorScale} 不匹配，`
      + 'sprite 的列边界会落在半像素上（改素材尺寸或显示比例时同步改这两个数）',
    );
  }
  return w;
}

/**
 * 帧动画用的 sprite URI：与 logo 同目录拼接（口径见 `webviewEnv.ts` 的 `assetUri`）。
 * 主题决定拿哪一张——两套素材的球心落在同一处，所以两套共用同一组几何参数。
 * 读宿主注入的 `window.logoUri`，只在 webview 里调用。
 */
export function thinkingFramesUri(theme: ThinkingFramesTheme): string {
  return assetUri(THINKING_FRAMES_SPRITES[theme]);
}

/**
 * 投影成 CSS 自定义属性：CSS 里出现的每个 `--tf-*` 都在这里生成，
 * CSS 侧不重复任何素材数字。
 *
 * 只投影**数字**：sprite 的 URL 不在这里（由组件写成元素的内联 `backgroundImage`）。
 * url() 走自定义属性会被**样式表**的基准解析——`assets/index.css` 里的相对地址会指到
 * `/assets/loading/...` 去（e2e 实测 404）；内联声明按文档基准解析，与 `DecorativeLogo`
 * 用内联 backgroundImage 是同一口径。
 *
 * 键名与 `styles/index.css` 里 `.thinking-frames` 用到的必须一一对应，
 * 对不上由 `src/test/thinkingFrames.test.ts` 拦住。
 */
export function thinkingFramesVars(): Record<string, string> {
  const f = THINKING_FRAMES;
  return {
    '--tf-total': String(f.total),
    // steps() 的参数必须是替换后就是整数的自定义属性，不能是 calc 表达式
    '--tf-loop-n': String(loopFrameCount()),
    '--tf-loop-start': String(f.loopStart),
    '--tf-step': `${(1000 / f.fps).toFixed(3)}ms`,
    '--tf-lead': `${f.leadMs}ms`,
    '--tf-src-w': `${f.srcW}px`,
    '--tf-src-h': `${f.srcH}px`,
    '--tf-author-scale': String(f.authorScale),
    '--tf-ball-x': `${f.ballX}px`,
    '--tf-ball-y': `${f.ballY}px`,
  };
}
