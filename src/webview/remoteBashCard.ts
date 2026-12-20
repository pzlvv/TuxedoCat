/**
 * Bash / RemoteBash 工具卡片的派生展示事实（specs/068 FR-008）。
 *
 * 卡片壳与输出渲染只有一份（`Bash.tsx`）；这里只算「显示哪个工具名、目标工作区是谁、
 * 是否渲染转后台按钮」这组可从入参与状态推导的纯事实，供单测锁定。
 */

export interface BashCardPresentation {
  isRemoteBash: boolean;
  displayName: 'Bash' | 'RemoteBash';
  /** 目标工作区身份（仅 RemoteBash 有值；Bash 为空串） */
  target: string;
  /** 前台运行中渲染「转后台」按钮（Bash 与 RemoteBash 一致，specs/069 FR-002） */
  showBackgroundButton: boolean;
}

export function bashCardPresentation(
  toolName: string,
  args: Record<string, unknown>,
  status: 'normal' | 'running' | 'success' | 'fail',
): BashCardPresentation {
  const isRemoteBash = toolName === 'RemoteBash';
  const target = isRemoteBash && typeof args.target === 'string' ? args.target : '';
  return {
    isRemoteBash,
    displayName: isRemoteBash ? 'RemoteBash' : 'Bash',
    target,
    showBackgroundButton: status === 'running',
  };
}
