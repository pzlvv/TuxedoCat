import React, { useMemo } from 'react';
import type { ToolCallProps } from './Types';
import { ToolHeader } from './ToolHeader';
import { PreviewMoreHint, usePreviewLimit } from './previewLimit';
import { t } from '../i18n';
import { uiFontSizePx } from '../fontSize';
import { buildComputerUseCardModel, COMPUTER_USE_SERVER_NAME } from '../computerUseCard';

/**
 * 内置 `computer-use` MCP 服务器的工具卡片（`specs/072-computer-use/spec.md` FR-013）。
 *
 * 只渲染动作摘要、状态与结果原文：全部由 `toolName` / `args` / `status` / `output`
 * 派生（`src/webview/computerUseCard.ts` 的纯函数），不读会话内状态——历史会话重开后
 * 卡片的入参、状态与错误与实时一致（`docs/hosts/webview-ui.md` 第 11 节）。
 *
 * 两种结果形态与既有卡片同口径：
 * - 失败态（`fail` 或 MCP `isError: true` 的 `[MCP error] ` 前缀）：错误原文按
 *   Transfer / WebSearch 的样式用错误色 + 原样折行展示，不折叠、不截断；
 * - 成功态：结果原文进与 Bash 同口径的折叠输出框（限高 + 「显示全部」提示条）；
 *   截图结果的原文就是 `[Image]`（`toolResult.output` 不携带 base64）。
 *
 * 摘要与结果都以文本节点渲染（React 自动转义），不经过 Markdown / HTML 解析——
 * `type_text` / `paste` / `select_text` 的文本因此按纯文本展示。
 */

/** 输出框限高（px）：与 `Bash.tsx` 的输出框同高，折叠 / 展开同一口径 */
const OUTPUT_BOX_HEIGHT = 115;

export const ComputerUseTool: React.FC<ToolCallProps> = ({
  toolName,
  args,
  status,
  output,
  colors,
  onExpandToggle,
}) => {
  const model = useMemo(
    () => buildComputerUseCardModel(toolName, args ?? {}, status, output, t),
    [toolName, args, status, output],
  );

  const outputText = model.output ?? '';
  // 行数与折叠提示的「前 N 行 / 共 M 行」按去掉尾部空行后的可见行计（与 Bash 同口径：
  // 末尾换行不产生行盒，算进去会让提示条上的总行数比看到的多一行）
  const rawLines = useMemo(() => {
    const lines = outputText.split('\n');
    while (lines.length > 0 && lines[lines.length - 1] === '') lines.pop();
    return lines;
  }, [outputText]);

  const { contentRef, fittedLines, hasMore, expanded, expand } = usePreviewLimit(rawLines.length, false, {
    revision: outputText,
    contentHeight: OUTPUT_BOX_HEIGHT,
    measurement: 'line-box',
    onExpand: () => onExpandToggle?.(true),
  });

  return (
    <div className="w-full">
      <ToolHeader icon="Wrench" name={COMPUTER_USE_SERVER_NAME} colors={colors}>
        {/* 摘要单行显示（超宽由 ToolHeader 的省略容器收尾），完整文本走 title */}
        <span
          style={{ color: model.isError ? colors.error : colors.textPrimary }}
          title={model.summary}
        >
          {model.summary}
        </span>
      </ToolHeader>

      {model.isError && (
        <div
          style={{
            marginLeft: 20,
            marginTop: 2,
            color: colors.error,
            fontSize: uiFontSizePx(11),
            // 错误原文（MCP 错误码 / 取消说明）原样折行展示：它是用户最需要看到的内容；
            // 没有结果文本时给一句失败文案，与 WebSearch / Transfer 的失败态同口径
            whiteSpace: 'pre-wrap',
            wordBreak: 'break-word',
          }}
        >
          {model.output ?? t('tool.computerUse.failed')}
        </div>
      )}

      {!model.isError && model.output !== null && (
        <>
          <div
            className="px-3 py-2 ui-fs-11 font-mono"
            style={{
              backgroundColor: colors.bgSecondary,
              color: colors.textSystem,
              border: `1px solid ${colors.border}`,
              borderRadius: 8,
              marginTop: 4,
            }}
          >
            <div
              ref={contentRef}
              style={{
                maxHeight: OUTPUT_BOX_HEIGHT,
                overflow: expanded ? 'auto' : 'hidden',
                cursor: hasMore && !expanded ? 'pointer' : 'default',
              }}
              onClick={hasMore && !expanded ? expand : undefined}
            >
              {/* 整段 <pre> 不折行（超宽行由 ellipsis 收尾），行高写在这里：折叠行数由
                  usePreviewLimit 的 line-box 口径按它算出 */}
              <pre
                style={{
                  fontFamily: 'inherit',
                  margin: 0,
                  padding: 0,
                  whiteSpace: 'pre',
                  overflow: 'hidden',
                  textOverflow: 'ellipsis',
                  lineHeight: '1.6',
                }}
              >
                {outputText}
              </pre>
            </div>
          </div>
          {hasMore && (
            <PreviewMoreHint
              shown={fittedLines}
              total={rawLines.length}
              expanded={expanded}
              colors={colors}
              onClick={expand}
            />
          )}
        </>
      )}
    </div>
  );
};
