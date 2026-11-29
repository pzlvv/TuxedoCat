import React from 'react';
import { t } from './i18n';
import { thinkingFramesUri, thinkingFramesVars } from './thinkingFramesParams';

/** 帧动画挂在哪个 surface：时间线（顶掉状态点）还是新对话空态（顶掉轮换文案） */
export type ThinkingFramesPlacement = 'timeline' | 'centered';

interface ThinkingFramesProps {
  placement: ThinkingFramesPlacement;
  /** 隐藏：只停绘制、不改布局（与 `.ripple-dot-container[data-hidden]` 同一口径） */
  hidden: boolean;
  /** 决定用哪一张 sprite（light 黑线 / dark 白线，形状同一套） */
  isDark: boolean;
}

/**
 * thinking 进行中的帧动画（小猫拨毛线球）。
 *
 * 两个主题都用它：素材是成套的两张黑白图（`light_sprite.png` / `dark_sprite.png`），
 * 形状完全相同、只有毛线球那根线的颜色不同（黑线画在深色底上会整个看不见），
 * 所以几何参数共用一套。`animationMode === 'compacting'` 维持原样（涟漪圆点 + 轮换文案），
 * 判据是 `thinkingFramesParams.ts` 的 `thinkingUsesFrames` 一处，两处渲染点只调用它；
 * 本组件不做主题嗅探，只按 `isDark` 取对应素材。
 *
 * 一个元素 + 一张横向 sprite：素材几何与节拍只写在 `src/webview/thinkingFramesParams.ts`，
 * 这里把它投影成 `--tf-*` 自定义属性，播放全在 CSS（`styles/index.css` 的
 * `.thinking-frames`）——没有运行期 JS 逐帧驱动，换帧不产生样式与布局工作。
 *
 * 装饰与状态提示：`role="img"` + `aria-label` 说明「正在进行」，轮换文案撤掉后
 * 读屏仍能拿到状态（不靠动效传达信息）。
 */
export const ThinkingFrames: React.FC<ThinkingFramesProps> = React.memo(function ThinkingFrames({
  placement,
  hidden,
  isDark,
}) {
  return (
    <div
      className={`thinking-frames thinking-frames--${placement}`}
      data-hidden={hidden ? '' : undefined}
      role="img"
      aria-label={t('thinkingFrames.ariaLabel')}
      // backgroundImage 挂内联（按文档基准解析地址），数字参数走 --tf-* 给样式表消费
      style={{
        backgroundImage: `url("${thinkingFramesUri(isDark ? 'dark' : 'light')}")`,
        ...thinkingFramesVars(),
      } as React.CSSProperties}
    />
  );
});
