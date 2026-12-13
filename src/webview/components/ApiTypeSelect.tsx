import React from 'react';
import type { Colors } from '../types';
import { t } from '../i18n';
import { uiFontSizePx } from '../fontSize';
import { UNCONFIGURED_MODEL_API_TYPE } from '../llmConfigDrafts';

/** 模型协议可选项（顺序即优先级展示顺序） */
const MODEL_API_TYPE_OPTIONS: Array<{ value: string; labelKey: string }> = [
  { value: 'Responses', labelKey: 'llmConfig.apiTypeResponses' },
  { value: 'OpenAI', labelKey: 'llmConfig.apiTypeOpenAI' },
  { value: 'Anthropic', labelKey: 'llmConfig.apiTypeAnthropic' },
];
/**
 * 协议下拉框的自绘箭头。
 * 配合 appearance:none 使用：关闭原生下拉控件外观，改由 CSS 绘制，
 * 避免 Chromium 在重渲染 / 滚动时重绘原生控件造成的明显闪烁。
 */
const SELECT_CHEVRON =
  "url(\"data:image/svg+xml;utf8,<svg xmlns='http://www.w3.org/2000/svg' width='10' height='10' viewBox='0 0 10 10'><path d='M1 3l4 4 4-4' fill='none' stroke='%23a1a1aa' stroke-width='1.4' stroke-linecap='round' stroke-linejoin='round'/></svg>\")";

/**
 * 模型 API 协议下拉框。
 *
 * 单独抽成 memo 组件：模型行在 providers 每次变更时都会重渲染（例如在模型名 /
 * API Key 输入框里打字），若 select 每次都跟着重渲染，Chromium 的原生下拉控件
 * 会出现明显闪烁（重绘原生控件，关闭态还会短暂回退到首个选项）。
 * 这里让 select 只在 value / providerId / index / 主题变化时才更新，
 * 并用 appearance:none + 自绘箭头彻底避免原生控件的重绘闪烁。
 */
export const ApiTypeSelect = React.memo(function ApiTypeSelect({
  value,
  providerId,
  index,
  onChange,
  colors,
  isDark,
}: {
  value: string;
  providerId: string;
  index: number;
  onChange: (providerId: string, index: number, value: string) => void;
  colors: Colors;
  isDark: boolean;
}) {
  return (
    <select
      value={value || UNCONFIGURED_MODEL_API_TYPE}
      onChange={(e) => onChange(providerId, index, e.target.value)}
      title={t('llmConfig.modelApiTypeTitle')}
      style={{
        flexShrink: 0,
        width: 116,
        padding: '8px 22px 8px 8px',
        borderRadius: '6px',
        border: `1px solid ${colors.border}`,
        backgroundColor: isDark ? '#2a2a30' : '#ffffff',
        color: colors.textPrimary,
        fontSize: uiFontSizePx(12),
        outline: 'none',
        cursor: 'pointer',
        appearance: 'none',
        WebkitAppearance: 'none',
        backgroundImage: SELECT_CHEVRON,
        backgroundRepeat: 'no-repeat',
        backgroundPosition: 'right 6px center',
        backgroundSize: '10px 10px',
      }}
    >
      {MODEL_API_TYPE_OPTIONS.map((opt) => (
        <option
          key={opt.value}
          value={opt.value}
          style={{
            backgroundColor: isDark ? '#2a2a30' : '#ffffff',
            color: colors.textPrimary,
          }}
        >
          {t(opt.labelKey)}
        </option>
      ))}
    </select>
  );
});
/** 生成一个全新的空 Provider 草稿 */
