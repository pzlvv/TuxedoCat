/**
 * Spin Design webview HTML
 *
 * 自包含的流程图编辑器（支持中/英国际化，语言优先取 settings.json 的
 * uiLanguage；auto 时再取 VS Code UI language 与操作系统系统语言，
 * 两者任一为中文即显示中文）
 *
 * 本文件只负责装配与语言判定：`<style>` 的内容在 spinDesignCss.ts、
 * `<script>` 的内容在 spinDesignScript.ts、字典与查表在 spinDesignI18n.ts，
 * body 标记留在下面。
 */

import { spinDesignCss } from './spinDesignCss.js';
import { spinDesignScript } from './spinDesignScript.js';
import { createSpinT, pickSpinDict } from './spinDesignI18n.js';

export function getSpinDesignHtml(
  existingData: any,
  isDark: boolean,
  locale: string,
  systemLocale?: string,
  uiLanguage?: 'auto' | 'zh' | 'en',
  availableSkills?: Array<{ name: string; description?: string }>,
  saveEnabled?: boolean,
): string {
  // 与主 webview 一致：settings.json 的 uiLanguage 优先；auto 时再按
  // VS Code UI 语言与操作系统系统语言任一为中文即使用中文
  const isZh =
    uiLanguage === 'zh'
      ? true
      : uiLanguage === 'en'
        ? false
        : (typeof locale === 'string' && locale.toLowerCase().startsWith('zh')) ||
          (typeof systemLocale === 'string' && systemLocale.toLowerCase().startsWith('zh'));
  const t = createSpinT(isZh);

  return `<!DOCTYPE html>
<html lang="${isZh ? 'zh-CN' : 'en'}">
<head>
<meta charset="UTF-8">
<meta name="viewport" content="width=device-width, initial-scale=1.0">
<style>
${spinDesignCss(isDark)}
</style>
</head>
<body>
  <div id="toolbar">
    <span class="title">${t('app.title')}</span>
    <button class="btn" id="btnAddNode">${t('toolbar.addNode')}</button>
    <button class="btn" id="btnClearResults">${t('toolbar.clearResults')}</button>
    <button class="btn" id="btnRefresh">${t('toolbar.refresh')}</button>
    <button class="btn" id="btnToggleVariables">${t('toolbar.variables')}</button>
    <button class="btn" id="btnExport">${t('toolbar.export')}</button>
    <button class="btn primary" id="btnSave">${t('toolbar.save')}</button>
  </div>
  <div id="main">
    <div id="canvas-area">
      <div id="canvas">
      <svg id="connections-svg">
        <defs>
          <marker id="arrowhead" viewBox="0 0 8 8" refX="7" refY="4"
            markerWidth="8" markerHeight="8" orient="auto">
            <polygon points="0 0, 8 4, 0 8" fill="#6366f1" />
          </marker>
        </defs>
      </svg>
      </div>
    </div>
    <div id="variables-sidebar" class="hidden">
      <div class="variables-header">
        <span>${t('variables.title')}</span>
        <button class="close-btn" id="btnCloseVariables" title="${t('variables.close')}">&times;</button>
      </div>
      <div id="variables-list"></div>
    </div>
  </div>
  <div id="var-autocomplete"></div>
  <div id="rename-confirm-overlay">
    <div id="rename-confirm-box">
      <div id="rename-confirm-text"></div>
      <div id="rename-confirm-actions">
        <button class="btn" id="btnRenameConfirmNo">${t('variables.renameNo')}</button>
        <button class="btn primary" id="btnRenameConfirmYes">${t('variables.renameYes')}</button>
      </div>
    </div>
  </div>
  <div id="comment-editor-overlay">
    <div id="comment-editor-box">
      <div id="comment-editor-title">${t('variables.commentTitle')}</div>
      <textarea id="comment-editor-textarea" placeholder="${t('variables.commentPlaceholder')}"></textarea>
      <div id="comment-editor-actions">
        <button class="btn" id="btnCommentCancel">${t('variables.commentCancel')}</button>
        <button class="btn primary" id="btnCommentSave">${t('variables.commentSave')}</button>
      </div>
    </div>
  </div>
  <div id="toast"></div>
  <div id="task-editor-overlay">
    <div id="task-editor-box">
      <textarea id="te-textarea" placeholder="${t('editor.placeholder')}"></textarea>
    </div>
  </div>
  <div id="skill-selector-overlay">
    <div id="skill-selector-box"></div>
  </div>
  <div id="node-menu-overlay">
    <div id="node-menu-box"></div>
  </div>

<script>
${spinDesignScript({
  dict: pickSpinDict(isZh),
  isDark,
  designData: existingData,
  availableSkills: availableSkills || [],
  saveEnabled: saveEnabled !== false,
})}
</script>
</body>
</html>`;
}
