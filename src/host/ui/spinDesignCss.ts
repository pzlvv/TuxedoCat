/**
 * Spin Design webview 的样式表与主题色板。
 *
 * 色板只在本文件出现（唯一消费方是下面这份 CSS），深浅色各一套；滚动条色值与
 * electron/ui/scrollbar.css 保持同一份口径。
 */

/** 主题色板：CSS 按字段名取值（bg / fg / mute / ndBdr / …），深浅色各一套 */
function spinThemeColors(isDark: boolean) {
  return isDark ? {
    bg: '#1a1a1f',
    fg: '#c1c1c6',
    toolBg: '#1e1e24',
    toolBdr: '#2a2a32',
    btnBdr: '#3a3a42',
    btnHvr: '#2a2a32',
    btnTxt: '#c1c1c6',
    ndBg: '#1e1e24',
    ndBdr: '#3a3a42',
    ndShd: 'rgba(0,0,0,0.3)',
    ndShdH: 'rgba(0,0,0,0.4)',
    ndShdS: 'rgba(99,102,241,0.2)',
    hdrBg: '#25252b',
    mute: '#9f9fa9',
    inpBg: '#16161c',
    dot: '#25252b',
    dotBg: '#1a1a1f',
    ph: '#6a6a75',
    sb: '#3a3a44',
    sbH: '#4a4a55',
  } : {
    bg: '#f5f5f7',
    fg: '#18181b',
    toolBg: '#ffffff',
    toolBdr: '#d4d4d8',
    btnBdr: '#d4d4d8',
    btnHvr: '#e4e4e7',
    btnTxt: '#18181b',
    ndBg: '#ffffff',
    ndBdr: '#d4d4d8',
    ndShd: 'rgba(0,0,0,0.08)',
    ndShdH: 'rgba(0,0,0,0.12)',
    ndShdS: 'rgba(99,102,241,0.15)',
    hdrBg: '#fafafa',
    mute: '#71717a',
    inpBg: '#ffffff',
    dot: '#d4d4d8',
    dotBg: '#f5f5f7',
    ph: '#a1a1aa',
    sb: '#c9c9d1',
    sbH: '#aeaeb9',
  };
}

/** `<style>` 元素的内容（不含标签本身） */
export function spinDesignCss(isDark: boolean): string {
  const c = spinThemeColors(isDark);
  return `  * { margin: 0; padding: 0; box-sizing: border-box; }
  /* 滚动条随 isDark 色板出，色值与 electron/ui/scrollbar.css 保持同一份
     （侧栏 / 标题栏菜单 / 远程目录选择器等工具页共用那套），深浅色各一对 */
  ::-webkit-scrollbar { width: 6px; height: 6px; }
  ::-webkit-scrollbar-track { background: transparent; }
  ::-webkit-scrollbar-thumb { background: ${c.sb}; border-radius: 3px; }
  ::-webkit-scrollbar-thumb:hover { background: ${c.sbH}; }
  body {
    font-family: system-ui, -apple-system, BlinkMacSystemFont, 'Segoe UI', Roboto, sans-serif;
    background: ${c.bg}; color: ${c.fg};
    height: 100vh; display: flex; flex-direction: column; overflow: hidden;
  }
  #toolbar {
    display: flex; align-items: center; gap: 8px;
    padding: 8px 16px; background: ${c.toolBg};
    border-bottom: 1px solid ${c.toolBdr}; flex-shrink: 0;
  }
  #toolbar .title { font-size: 14px; font-weight: 600; color: ${c.fg}; margin-right: auto; }
  #toolbar .btn {
    padding: 5px 12px; border-radius: 5px; border: 1px solid ${c.btnBdr};
    background: transparent; color: ${c.btnTxt}; font-size: 12px;
    cursor: pointer; transition: all 0.15s; white-space: nowrap;
  }
  #toolbar .btn:hover { background: ${c.btnHvr}; border-color: #6366f1; }
  #toolbar .btn.primary { background: #6366f1; border-color: #6366f1; color: #fff; }
  #toolbar .btn.primary:hover { background: #5558e6; }
  #toolbar .btn.danger { color: #ef4444; border-color: #ef4444; }
  #toolbar .btn.danger:hover { background: rgba(239,68,68,0.15); }
  #main { display: flex; flex-direction: column; flex: 1; overflow: hidden; }
  #canvas-area {
    flex: 1; position: relative; overflow: auto;
    background: radial-gradient(circle, ${c.dot} 1px, transparent 1px);
    background-size: 24px 24px; background-color: ${c.dotBg};
  }
  #canvas { position: relative; min-width: 3000px; min-height: 3000px; }
  #connections-svg {
    position: absolute; top: 0; left: 0; width: 100%; height: 100%;
    pointer-events: none;
  }
  .node {
    position: absolute; width: 300px;
    background: ${c.ndBg}; border: 1px solid ${c.ndBdr}; border-radius: 8px;
    overflow: visible; cursor: move; user-select: none;
    box-shadow: 0 2px 8px ${c.ndShd}; transition: box-shadow 0.15s;
  }
  .node:hover { box-shadow: 0 4px 16px ${c.ndShdH}; }
  .node.selected { border-color: #6366f1; box-shadow: 0 0 0 1px #6366f1, 0 4px 16px ${c.ndShdS}; }
  .node-header {
    display: flex; align-items: center; gap: 6px;
    padding: 4px 8px; background: ${c.hdrBg};
    border-bottom: 1px solid ${c.ndBdr};
    font-size: 13px; font-weight: 600; color: ${c.mute};
  }
  .node-header .node-title {
    flex: 1 1 0; min-width: 0;
    font-size: 11px; font-weight: 500; color: ${c.mute};
    overflow: hidden; text-overflow: ellipsis; white-space: nowrap;
    cursor: text;
  }
  .node-header .node-title.empty {
    color: ${c.ph};
    font-style: italic;
  }
  .node-status-badge {
    font-size: 11px; color: #22c55e; font-weight: 600;
    display: flex; align-items: center; gap: 2px;
  }
  .node-header .actions { margin-left: auto; display: flex; gap: 4px; }
  .node-header .actions button {
    width: 22px; height: 22px; border-radius: 4px; border: none;
    background: transparent; color: ${c.mute}; cursor: pointer;
    font-size: 14px; display: flex; align-items: center; justify-content: center;
    transition: all 0.12s;
  }
  .node-header .actions button:hover { background: ${c.btnHvr}; }
  .node-header .actions .del-btn:hover { background: rgba(239,68,68,0.2); color: #ef4444; }
  .node-body { padding: 12px; }
  .node-body label {
    display: block; font-size: 13px; color: ${c.mute};
    margin-bottom: 4px; font-weight: 500;
  }
  .ac-section { margin-top: 8px; }
  .ac-header { display: flex; align-items: center; justify-content: space-between; margin-bottom: 4px; }
  .ac-header label { margin-bottom: 0; }
  .ac-item { display: flex; align-items: flex-start; gap: 4px; margin-bottom: 3px; }
  .ac-item .ac-display {
    flex: 1; min-height: 26px; padding: 4px 6px;
    border-radius: 4px; border: 1px solid ${c.ndBdr};
    background: ${c.inpBg}; color: ${c.fg}; font-size: 13px;
    cursor: text; overflow-y: auto; white-space: pre-wrap; word-break: break-word;
    transition: border-color 0.12s; line-height: 1.4;
  }
  .ac-item .ac-display:hover { border-color: #6366f1; }
  .ac-item .ac-display.empty { color: ${c.ph}; font-style: italic; }
  .ac-item .ac-del-btn {
    width: 20px; height: 24px; border: none; background: transparent;
    color: ${c.mute}; cursor: pointer; font-size: 13px;
    display: flex; align-items: center; justify-content: center;
    border-radius: 3px; transition: all 0.12s; flex-shrink: 0;
  }
  .ac-item .ac-del-btn:hover { background: rgba(239,68,68,0.2); color: #ef4444; }
  .connect-anchor {
    position: absolute; width: 14px; height: 14px; border-radius: 50%;
    background: #6366f1; border: 2px solid #818cf8; cursor: crosshair;
    z-index: 20; opacity: 0; transition: opacity 0.15s, transform 0.15s;
    pointer-events: all; transform: translate(-50%, -50%);
  }
  .node:hover .connect-anchor { opacity: 1; }
  .connect-anchor:hover { transform: translate(-50%, -50%) scale(1.4); background: #818cf8; }
  .connect-anchor.top { top: 0; left: 50%; }
  .connect-anchor.bottom { top: 100%; left: 50%; }
  .connect-anchor.left { top: 50%; left: 0; }
  .connect-anchor.right { top: 50%; left: 100%; }
  .task-display {
    width: 100%; min-height: 48px; max-height: 200px;
    padding: 5px 7px; border-radius: 4px; border: 1px solid ${c.ndBdr};
    background: ${c.inpBg}; color: ${c.fg}; font-size: 14px;
    cursor: text; overflow-y: auto; white-space: pre-wrap; word-break: break-word;
    transition: border-color 0.12s; line-height: 1.5;
  }
  .task-display:hover { border-color: #6366f1; }
  .task-display.empty { color: ${c.ph}; font-style: italic; }
  #task-editor-overlay { position: fixed; z-index: 9999; display: none; }
  #task-editor-overlay.show { display: block; }
  #task-editor-box { background: transparent; display: flex; flex-direction: column; }
  #task-editor-box textarea {
    width: 100%; min-height: 80px; padding: 5px 7px;
    border: 1px solid #6366f1; border-radius: 6px;
    background: ${c.inpBg}; color: ${c.fg}; font-size: 15px; font-family: inherit;
    resize: none; outline: none; line-height: 1.6; box-shadow: 0 4px 16px rgba(0,0,0,0.4);
  }
  #task-editor-box textarea:focus { border-color: #818cf8; }
  #skill-selector-overlay { position: fixed; z-index: 9998; display: none; }
  #skill-selector-overlay.show { display: block; }
  #skill-selector-box {
    background: ${c.toolBg}; border: 1px solid ${c.btnBdr}; border-radius: 8px;
    padding: 10px; max-height: 320px; overflow-y: auto;
    box-shadow: 0 4px 16px rgba(0,0,0,0.35);
  }
  #node-menu-overlay { position: fixed; z-index: 9998; display: none; }
  #node-menu-overlay.show { display: block; }
  #node-menu-box {
    background: ${c.toolBg}; border: 1px solid ${c.btnBdr}; border-radius: 8px;
    padding: 4px; min-width: 160px;
    box-shadow: 0 4px 16px rgba(0,0,0,0.35);
  }
  .node-menu-item {
    display: block; width: 100%; text-align: left;
    padding: 6px 10px; border: none; background: transparent;
    color: ${c.fg}; font-size: 12px; cursor: pointer;
    border-radius: 5px; white-space: nowrap;
  }
  .node-menu-item:hover { background: ${c.btnHvr}; }
  .node-menu-section {
    margin-top: 4px; padding-top: 4px;
    border-top: 1px solid ${c.btnBdr};
  }
  .node-menu-label {
    display: block; padding: 2px 10px 4px;
    font-size: 11px; color: ${c.mute};
  }
  .rollout-stepper {
    display: flex; align-items: center; justify-content: center; gap: 4px;
    padding: 0 10px;
  }
  .rollout-btn {
    width: 24px; height: 22px; flex-shrink: 0;
    border: 1px solid ${c.btnBdr}; border-radius: 4px;
    background: transparent; color: ${c.btnTxt};
    font-size: 14px; line-height: 1; cursor: pointer; text-align: center;
    transition: all 0.12s;
  }
  .rollout-btn:hover { background: ${c.btnHvr}; border-color: #6366f1; }
  .rollout-input {
    width: 64px; height: 22px;
    border: 1px solid ${c.ndBdr}; border-radius: 4px;
    background: ${c.inpBg}; color: ${c.fg};
    font-size: 12px; text-align: center; outline: none;
    -moz-appearance: textfield;
  }
  .rollout-input::-webkit-outer-spin-button,
  .rollout-input::-webkit-inner-spin-button {
    -webkit-appearance: none; margin: 0;
  }
  .rollout-input:focus { border-color: #6366f1; }
  .rollout-hint {
    padding: 4px 10px 6px;
    font-size: 10px; line-height: 1.4; color: ${c.mute};
  }
  .for-each-row { padding: 0 10px; }
  .for-each-input {
    width: 100%; height: 26px;
    padding: 2px 6px;
    border: 1px solid ${c.ndBdr}; border-radius: 4px;
    background: ${c.inpBg}; color: ${c.fg};
    font-size: 12px; outline: none; cursor: pointer;
  }
  .for-each-input:focus { border-color: #6366f1; }
  .skill-selector-item {
    display: flex; align-items: flex-start; gap: 6px;
    padding: 4px 6px; border-radius: 4px; cursor: pointer;
    font-size: 12px; color: ${c.fg};
  }
  .skill-selector-item:hover { background: ${c.btnHvr}; }
  .skill-selector-item input { margin-top: 2px; }
  .skill-selector-item .skill-desc { color: ${c.mute}; font-size: 11px; }
  .skill-tag {
    display: inline-flex; align-items: center; gap: 4px;
    padding: 2px 6px; margin: 2px 4px 2px 0; border-radius: 4px;
    background: rgba(99,102,241,0.15); border: 1px solid rgba(99,102,241,0.35);
    color: ${c.fg}; font-size: 11px;
  }
  .skill-tag .remove {
    cursor: pointer; color: ${c.mute}; font-weight: 600; padding: 0 2px;
  }
  .skill-tag .remove:hover { color: #ef4444; }
  #variables-sidebar {
    flex: 0 0 40%; display: flex; flex-direction: column;
    background: ${c.toolBg}; border-top: 1px solid ${c.toolBdr};
    overflow: hidden;
  }
  #variables-sidebar.hidden { display: none; }
  .variables-header {
    display: flex; align-items: center; gap: 6px;
    padding: 8px 10px; border-bottom: 1px solid ${c.toolBdr};
    font-size: 13px; font-weight: 600; color: ${c.fg};
  }
  .variables-header .close-btn {
    margin-left: auto; width: 22px; height: 22px;
    border: 1px solid ${c.btnBdr}; border-radius: 4px;
    background: transparent; color: ${c.mute}; cursor: pointer;
    font-size: 14px; line-height: 1;
  }
  .variables-header .close-btn:hover { background: ${c.btnHvr}; color: ${c.fg}; }
  #variables-list { flex: 1; min-height: 0; overflow-y: auto; padding: 8px; display: flex; flex-direction: column; gap: 6px; }
  .variables-empty {
    padding: 12px 6px; font-size: 12px; color: ${c.ph}; font-style: italic; text-align: center;
  }
  .variables-row { display: flex; flex-wrap: wrap; gap: 4px; align-items: flex-start; }
  .variables-row input {
    flex: 1; min-width: 0; height: 26px; padding: 3px 6px;
    border-radius: 4px; border: 1px solid ${c.ndBdr};
    background: ${c.inpBg}; color: ${c.fg}; font-size: 12px;
    outline: none; transition: border-color 0.12s;
  }
  .variables-row .variable-key-input { flex: 0 0 300px; }
  /* 变量值输入框跟随内容自适应高度：最多 3 行，超出后滚动，不允许手动拖拽缩放 */
  .variables-row .variable-value-input {
    flex: 1 1 auto; min-width: 200px;
    height: 26px; min-height: 26px;
    padding: 3px 6px;
    border: 1px solid ${c.ndBdr}; border-radius: 4px;
    background: ${c.inpBg}; color: ${c.fg};
    font-size: 12px; line-height: 1.4;
    font-family: inherit; resize: none;
    overflow-y: hidden;
    outline: none; transition: border-color 0.12s;
  }
  .variables-row input:focus,
  .variables-row textarea:focus { border-color: #6366f1; }
  .variables-row .variable-key-input.invalid,
  .variables-row .variable-key-input.invalid:focus { border-color: #ef4444; }
  .variables-row .field-error {
    flex-basis: 100%; display: none; color: #ef4444;
    font-size: 11px; padding: 2px 2px 0; line-height: 1.3;
  }
  .variables-row .field-error.show { display: block; }
  .variables-row .variable-comment {
    flex-basis: 100%;
    margin: 2px 0;
    padding: 4px 6px;
    border-left: 2px solid #6366f1;
    border-radius: 3px;
    background: rgba(99,102,241,0.1);
    color: ${c.fg};
    font-size: 11px;
    line-height: 1.4;
    word-break: break-word;
    white-space: pre-wrap;
  }
  .variables-row .comment-btn {
    height: 26px; flex-shrink: 0;
    padding: 0 6px;
    border: 1px solid ${c.btnBdr}; border-radius: 4px;
    background: transparent; color: ${c.mute};
    cursor: pointer; font-size: 11px;
  }
  .variables-row .comment-btn:hover {
    background: ${c.btnHvr}; color: ${c.fg}; border-color: #6366f1;
  }
  .variables-row .del-btn {
    width: 24px; height: 26px; flex-shrink: 0;
    border: none; background: transparent; color: ${c.mute};
    cursor: pointer; font-size: 14px; border-radius: 4px;
  }
  .variables-row .del-btn:hover { background: rgba(239,68,68,0.2); color: #ef4444; }
  #btnAddVariable {
    display: block; width: 100%; margin-top: 6px; padding: 5px 10px; border-radius: 5px;
    border: 1px dashed ${c.btnBdr}; background: transparent; color: ${c.btnTxt};
    font-size: 12px; cursor: pointer; text-align: center;
  }
  #btnAddVariable:hover { border-color: #6366f1; color: ${c.fg}; }
  #var-autocomplete {
    position: fixed; z-index: 10000; display: none;
    background: ${c.toolBg}; border: 1px solid ${c.btnBdr};
    border-radius: 6px; box-shadow: 0 4px 16px rgba(0,0,0,0.35);
    overflow-y: auto; max-height: 200px; padding: 4px;
  }
  #var-autocomplete.show { display: block; }
  .var-ac-item {
    padding: 5px 8px; border-radius: 4px; font-size: 12px;
    color: ${c.fg}; cursor: pointer; white-space: nowrap;
  }
  .var-ac-item:hover { background: ${c.btnHvr}; }
  .var-ac-item.active { background: #6366f1; color: #fff; }
  #rename-confirm-overlay {
    position: fixed; inset: 0; z-index: 10001; display: none;
    background: rgba(0,0,0,0.35); align-items: center; justify-content: center;
  }
  #rename-confirm-overlay.show { display: flex; }
  #rename-confirm-box {
    min-width: 280px; max-width: 90vw; padding: 16px;
    background: ${c.toolBg}; border: 1px solid ${c.btnBdr}; border-radius: 8px;
    box-shadow: 0 8px 32px rgba(0,0,0,0.4);
  }
  #rename-confirm-text {
    font-size: 13px; color: ${c.fg}; line-height: 1.5; margin-bottom: 14px;
    word-break: break-word;
  }
  #rename-confirm-actions {
    display: flex; justify-content: flex-end; gap: 8px;
  }
  #rename-confirm-box .btn {
    padding: 5px 12px; border-radius: 5px; border: 1px solid ${c.btnBdr};
    background: transparent; color: ${c.btnTxt}; font-size: 12px; cursor: pointer;
    transition: all 0.15s;
  }
  #rename-confirm-box .btn:hover { background: ${c.btnHvr}; border-color: #6366f1; }
  #rename-confirm-box .btn.primary { background: #6366f1; border-color: #6366f1; color: #fff; }
  #rename-confirm-box .btn.primary:hover { background: #5558e6; }
  #comment-editor-overlay {
    position: fixed; inset: 0; z-index: 10002; display: none;
    background: rgba(0,0,0,0.35); align-items: center; justify-content: center;
  }
  #comment-editor-overlay.show { display: flex; }
  #comment-editor-box {
    min-width: 320px; max-width: 90vw; padding: 16px;
    background: ${c.toolBg}; border: 1px solid ${c.btnBdr}; border-radius: 8px;
    box-shadow: 0 8px 32px rgba(0,0,0,0.4);
  }
  #comment-editor-title {
    font-size: 13px; font-weight: 600; color: ${c.fg}; margin-bottom: 10px;
  }
  #comment-editor-textarea {
    width: 100%; min-height: 80px; padding: 6px 8px;
    border-radius: 5px; border: 1px solid ${c.btnBdr};
    background: ${c.inpBg}; color: ${c.fg}; font-size: 12px;
    outline: none; resize: vertical; box-sizing: border-box;
  }
  #comment-editor-textarea:focus { border-color: #6366f1; }
  #comment-editor-actions {
    display: flex; justify-content: flex-end; gap: 8px; margin-top: 12px;
  }
  #comment-editor-actions .btn {
    padding: 5px 12px; border-radius: 5px; border: 1px solid ${c.btnBdr};
    background: transparent; color: ${c.btnTxt}; font-size: 12px; cursor: pointer;
    transition: all 0.15s;
  }
  #comment-editor-actions .btn:hover { background: ${c.btnHvr}; border-color: #6366f1; }
  #comment-editor-actions .btn.primary { background: #6366f1; border-color: #6366f1; color: #fff; }
  #comment-editor-actions .btn.primary:hover { background: #5558e6; }
  #toast {
    position: fixed; bottom: 60px; left: 50%;
    transform: translateX(-50%) translateY(20px);
    padding: 8px 20px; border-radius: 6px; font-size: 12px; font-weight: 500;
    z-index: 1000; opacity: 0; transition: all 0.2s ease; pointer-events: none;
  }
  #toast.show { opacity: 1; transform: translateX(-50%) translateY(0); }
  #toast.success { background: rgba(34,197,94,0.9); color: #fff; }
  #toast.error { background: rgba(239,68,68,0.9); color: #fff; }
  #toast.info { background: rgba(99,102,241,0.9); color: #fff; }`;
}
