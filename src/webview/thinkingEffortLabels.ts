import type { ThinkingMode } from './types';

/**
 * 思考强度取值 → i18n 标签键（specs/064 FR-001）。
 *
 * 值域单源在 `src/shared/settingsSnapshot.ts` 的 `ThinkingEffort`；这里只补
 * 界面标签。会话菜单（InputArea）与 LLM 设置面板共用这份映射，不各自复制。
 */
export const THINKING_EFFORT_LABEL_KEYS: Record<ThinkingMode, string> = {
  off: 'inputArea.thinkingOff',
  low: 'inputArea.thinkingLow',
  high: 'inputArea.thinkingHigh',
  max: 'inputArea.thinkingMax',
  xhigh: 'inputArea.thinkingXhigh',
};