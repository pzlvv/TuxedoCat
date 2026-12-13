import type React from 'react';
import type { Colors } from '../types';
import { uiFontSizePx } from '../fontSize';

/** 设置面板里文本输入框的统一样式（逻辑侧算一次，JSX 直接引用同一份对象） */
export const getInputStyle = (colors: Colors, isDark: boolean): React.CSSProperties => ({
  width: '100%',
  padding: '8px 12px',
  borderRadius: '6px',
  border: `1px solid ${colors.border}`,
  backgroundColor: isDark ? '#2a2a30' : '#ffffff',
  color: colors.textPrimary,
  fontSize: uiFontSizePx(13),
  outline: 'none',
  boxSizing: 'border-box',
});

