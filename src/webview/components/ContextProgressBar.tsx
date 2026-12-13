import React from 'react';
import type { Colors } from '../types';
import { t } from '../i18n';

/**
 * 进度条颜色渐变锚点（按百分比）：
 * 0~30% 绿 → 50% 黄 → 70% 橙 → 100% 红
 */
const CONTEXT_GRADIENT_STOPS: Array<{ at: number; rgb: [number, number, number] }> = [
  { at: 0, rgb: [34, 197, 94] },    // #22c55e 绿
  { at: 0.3, rgb: [34, 197, 94] },  // 30% 之前保持绿
  { at: 0.5, rgb: [234, 179, 8] },  // #eab308 黄
  { at: 0.7, rgb: [249, 115, 22] }, // #f97316 橙
  { at: 1, rgb: [239, 68, 68] },    // #ef4444 红
];

/** 按百分比（0~1）在 绿→黄→橙→红 之间线性插值 */
function contextGradientColor(ratio: number): string {
  const r = Number.isFinite(ratio) ? Math.min(Math.max(ratio, 0), 1) : 0;
  for (let i = 0; i < CONTEXT_GRADIENT_STOPS.length - 1; i++) {
    const a = CONTEXT_GRADIENT_STOPS[i];
    const b = CONTEXT_GRADIENT_STOPS[i + 1];
    if (r <= b.at) {
      const t = b.at === a.at ? 0 : (r - a.at) / (b.at - a.at);
      const ch = (idx: number) => Math.round(a.rgb[idx] + (b.rgb[idx] - a.rgb[idx]) * t);
      return `rgb(${ch(0)}, ${ch(1)}, ${ch(2)})`;
    }
  }
  const last = CONTEXT_GRADIENT_STOPS[CONTEXT_GRADIENT_STOPS.length - 1];
  return `rgb(${last.rgb[0]}, ${last.rgb[1]}, ${last.rgb[2]})`;
}

export const ContextProgressBar = React.memo(({ totalContextTokens, maxContextTokens, compactPending, onClick, colors }: { totalContextTokens: number; maxContextTokens?: number | null; compactPending: boolean; onClick?: () => void; colors: Colors }) => {
  if (maxContextTokens == null) {
    return null;
  }
  // 进度条填充与文字分母都以完整 context window 为基准，
  // 颜色按百分比从绿→黄→橙→红渐变（约 95% 的压缩点接近红色）。
  const ratio = maxContextTokens > 0 ? totalContextTokens / maxContextTokens : 0;
  const pct = Math.min(ratio * 100, 100);
  const barColor = contextGradientColor(ratio);
  const contextK = Math.floor(maxContextTokens / 1024);
  const displayText = compactPending
    ? t('inputArea.compactPending')
    : `${Math.floor(totalContextTokens / 1024)}/${contextK}`;

  return (
    <span
      className="flex flex-col gap-0 ui-fs-11 whitespace-nowrap"
      // 宽度取「文本宽度」与「进度条宽度」的较大值（max-content），
      // 这样上方文本过长时不会越过右侧的分割线和命中率信息；
      // 分割线、命中率信息的位置都同时受文本与进度条两者约束。
      style={{ color: colors.textSystem, width: 'max-content', minWidth: '48px', flexShrink: 0 }}
      title={compactPending ? t('inputArea.compactPending') : t('inputArea.clickToCompact')}
    >
      {compactPending ? (
        // 待压缩期间不可点击：不渲染 button，避免重复触发 requestCompress
        <span
          className="text-left"
          style={{ color: colors.textSystem, lineHeight: '1.2', letterSpacing: '-0.3px' }}
        >
          {displayText}
        </span>
      ) : (
        <button
          onClick={onClick}
          className="text-left hover:underline"
          style={{ color: colors.textSystem, lineHeight: '1.2', letterSpacing: '-0.3px' }}
        >
          {displayText} <span style={{ opacity: 0.6 }}>(K)</span>
        </button>
      )}
      <span
        className="rounded-sm"
        style={{
          display: 'inline-block',
          width: '48px',
          height: '4px',
          backgroundColor: colors.harness + '80',
          borderRadius: '2px',
          overflow: 'hidden',
          flexShrink: 0,
          marginTop: '3px',
        }}
      >
        <span
          style={{
            display: 'block',
            width: `${pct}%`,
            height: '100%',
            backgroundColor: barColor,
            borderRadius: '2px',
            transition: 'width 0.3s ease, background-color 0.3s ease',
          }}
        />
      </span>
    </span>
  );
});
