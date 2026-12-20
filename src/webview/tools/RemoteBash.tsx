import React from 'react';
import { Bash } from './Bash';
import { ToolCallProps } from './Types';

/**
 * `RemoteBash` 工具卡片（specs/068 FR-008）。
 *
 * 沿用 Bash 卡片同一套输出呈现（折叠 / ANSI / 持久化输出 / 运行中「转后台」按钮）；
 * `Bash` 组件按 `toolName === 'RemoteBash'` 追加目标工作区身份行。
 */
export const RemoteBash: React.FC<ToolCallProps> = (props) => <Bash {...props} />;
