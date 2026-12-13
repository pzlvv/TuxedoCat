/** 侧栏渲染层的 HTML 转义（对话列表与文件浏览器共用同一份口径）。 */

export function escapeHtml(s: string): string {
  // 引号也要转义：标题会写进重命名输入框的 value="..." 属性
  return s
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;');
}
