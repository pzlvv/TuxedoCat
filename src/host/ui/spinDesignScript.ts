/**
 * Spin Design webview 的页面脚本（`<script>` 元素的内容，不含标签本身）。
 *
 * 设计数据（`spin.json` 的任务描述）与技能名都进内联 `<script>`：一律走
 * `toInlineScriptJson`，正文里的 `</script>` 不能提前结束脚本元素
 * （specs/defects/preview-html-script-close-injection.md）。
 * 脚本需要的宿主事实全部经 `SpinDesignScriptFacts` 注入。
 */

import { toInlineScriptJson } from '../../shared/utils/inlineScript.js';
import { spinEnDict } from './spinDesignI18n.js';

/** 页面脚本需要的宿主事实（成员全必选；「没有数据」用 null 表达） */
export interface SpinDesignScriptFacts {
  /** 已按语言选定的 UI 字典（宿主侧渲染与脚本动态生成共用同一份） */
  dict: Record<string, string>;
  isDark: boolean;
  /** spin.json 的设计数据；无数据为 null */
  designData: unknown;
  availableSkills: Array<{ name: string; description?: string }>;
  saveEnabled: boolean;
}

export function spinDesignScript(facts: SpinDesignScriptFacts): string {
  const { dict, isDark, designData, availableSkills, saveEnabled } = facts;
  const initialData = designData ? toInlineScriptJson(designData) : 'null';
  const availableSkillsJson = toInlineScriptJson(availableSkills);
  return `var __spinDict = ${toInlineScriptJson(dict)};
var __spinFallbackDict = ${toInlineScriptJson(spinEnDict)};
function __spinT(key, params) {
  var value = __spinDict[key];
  if (value === undefined) value = __spinFallbackDict[key];
  if (value === undefined) return key;
  if (params) {
    for (var name in params) {
      value = value.split('{' + name + '}').join(String(params[name]));
    }
  }
  return value;
}
(function() {
  'use strict';

  let nodes = [];
  let edges = [];
  let meta = {};
  let variables = [];
  let selectedNodeId = null;
  let dragState = null;
  let connectFrom = null;
  let connectLine = null;
  let nextNodeId = 1;

  const vscode = acquireVsCodeApi();
  var _isDark = ${isDark};

  const initialData = ${initialData};
  var __spinAvailableSkills = ${availableSkillsJson};
  // 是否允许保存：没有会话 / 首次读取失败时为 false；收到 spinDesignData 后置 true。
  var __spinCanSave = ${saveEnabled};

  function variablesFromData(data) {
    if (!data || !data.variables) return [];
    var comments = (data.variableComments && typeof data.variableComments === 'object') ? data.variableComments : {};
    if (Array.isArray(data.variables)) {
      return data.variables.map(function(v) {
        var key = String((v && v.key) || '');
        return {
          key: key,
          value: String((v && v.value) || ''),
          comment: (v && typeof v.comment === 'string') ? v.comment : (Object.prototype.hasOwnProperty.call(comments, key) ? String(comments[key]) : '')
        };
      }).filter(function(v) { return v.key.trim() !== ''; });
    }
    if (typeof data.variables === 'object') {
      return Object.keys(data.variables).map(function(k) {
        return { key: k, value: String(data.variables[k] || ''), comment: Object.prototype.hasOwnProperty.call(comments, k) ? String(comments[k]) : '' };
      });
    }
    return [];
  }

  function variablesToObject() {
    var obj = {};
    var seen = {};
    variables.forEach(function(v) {
      var key = (v.key || '').trim();
      if (key && /^[A-Za-z_][A-Za-z0-9_]*$/.test(key) && !seen[key]) {
        seen[key] = true;
        Object.defineProperty(obj, key, {
          value: v.value || '',
          enumerable: true,
          configurable: true,
          writable: true,
        });
      }
    });
    return obj;
  }

  function variablesCommentsToObject() {
    var obj = {};
    variables.forEach(function(v) {
      var key = (v.key || '').trim();
      var comment = (v.comment || '').trim();
      if (key && /^[A-Za-z_][A-Za-z0-9_]*$/.test(key) && comment) {
        Object.defineProperty(obj, key, {
          value: comment,
          enumerable: true,
          configurable: true,
          writable: true,
        });
      }
    });
    return obj;
  }

  function normalizeRolloutValue(value) {
    var n = Number(value);
    if (Number.isInteger(n) && n >= 1) return n;
    return 1;
  }

  function normalizeForEachValue(value) {
    return (typeof value === 'string' && value.trim() !== '') ? value.trim() : undefined;
  }

  // 数据源优先级：磁盘 spin.json（initialData）为权威数据源。
  // SpinLoop 执行时会直接更新磁盘上的 meta（已完成状态），而 webview 缓存
  // （savedState）可能滞后于磁盘；若优先使用缓存的空 meta，会导致已完成的
  // 节点在页面上不显示，且"清除结果"无法持久化到磁盘（保存不生效）。
  // 因此当磁盘有数据时优先从磁盘加载；仅在没有 spin.json 时回退到 webview 缓存。
  var savedState = vscode.getState();
  if (initialData && initialData.nodes) {
    var initialNodeError = getNodeListError(initialData.nodes);
    if (initialNodeError) {
      // 磁盘数据损坏时不要静默 fallback 成空画布，直接提示错误并禁用保存，
      // 避免用户误操作把空数据覆盖回 spin.json。
      showToast('spin.json 数据错误: ' + initialNodeError, 'error');
      updateSaveButton(false);
    } else {
      nodes = initialData.nodes.map(function(n) { return { id: n.id, x: n.x, y: n.y, task: n.task || '', criteria: n.criteria || [], rollout: normalizeRolloutValue(n.rollout), forEach: normalizeForEachValue(n.forEach), role: 'Master', skills: n.skills || [], title: (typeof n.title === 'string' && n.title.trim() !== '') ? n.title : undefined }; });
      edges = initialData.edges || [];
      meta = initialData.meta || {};
      variables = variablesFromData(initialData);
      nextNodeId = nodes.reduce(function(m, n) { return Math.max(m, n.id); }, 0) + 1;
      // 若缓存中的 nextNodeId 更大（曾删除最大 id 的节点等场景），沿用缓存值避免 id 复用
      if (savedState && typeof savedState.nextNodeId === 'number' && savedState.nextNodeId > nextNodeId) {
        nextNodeId = savedState.nextNodeId;
      }
      persistState();
      renderAll();
    }
  } else if (savedState && savedState.nodes) {
    var savedNodeError = getNodeListError(savedState.nodes);
    if (savedNodeError) {
      showToast('本地缓存数据错误: ' + savedNodeError, 'error');
      updateSaveButton(false);
    } else {
      nodes = savedState.nodes.map(function(n) { return { id: n.id, x: n.x, y: n.y, task: n.task || '', criteria: n.criteria || [], rollout: normalizeRolloutValue(n.rollout), forEach: normalizeForEachValue(n.forEach), role: 'Master', skills: n.skills || [], title: (typeof n.title === 'string' && n.title.trim() !== '') ? n.title : undefined }; });
      edges = savedState.edges || [];
      meta = savedState.meta || {};
      variables = variablesFromData(savedState);
      nextNodeId = savedState.nextNodeId || (nodes.reduce(function(m, n) { return Math.max(m, n.id); }, 0) + 1);
      renderAll();
    }
  }

  document.getElementById('btnAddNode').addEventListener('click', function() { addNode(); });
  document.getElementById('btnClearResults').addEventListener('click', function() { clearResults(); });
  document.getElementById('btnRefresh').addEventListener('click', function() { refreshDesign(); });
  document.getElementById('btnExport').addEventListener('click', function() { exportDesign(); });
  document.getElementById('btnToggleVariables').addEventListener('click', function() { toggleVariablesSidebar(); });
  document.getElementById('btnCloseVariables').addEventListener('click', function() { toggleVariablesSidebar(false); });
  document.getElementById('btnRenameConfirmYes').addEventListener('click', function() { closeRenameConfirm(true); });
  document.getElementById('btnRenameConfirmNo').addEventListener('click', function() { closeRenameConfirm(false); });
  document.getElementById('btnCommentSave').addEventListener('click', function() { closeCommentEditor(true); });
  document.getElementById('btnCommentCancel').addEventListener('click', function() { closeCommentEditor(false); });
  window.addEventListener('keydown', function(e) {
    if (renameConfirmOverlay.className === 'show' && e.key === 'Escape') {
      e.preventDefault();
      closeRenameConfirm(false);
    } else if (commentEditorOverlay.className === 'show' && e.key === 'Escape') {
      e.preventDefault();
      closeCommentEditor(false);
    }
  });
  document.getElementById('btnSave').addEventListener('click', function() { saveDesign(); });

  function clearResults() {
    // 即使 webview 内存中的 meta 为空（缓存过期导致磁盘上有已完成状态但页面未显示），
    // 也必须把空的 meta 写回磁盘，否则"清除结果"不生效。
    var diskMeta = (initialData && initialData.meta) || {};
    var hadResults = Object.keys(meta).length > 0 || Object.keys(diskMeta).length > 0;
    meta = {};
    persistState();
    renderAll();
    // 强制保存：清除执行结果不应受结构校验（环/不连通等）影响，
    // 否则 meta 只在内存中被清空而无法持久化到磁盘 spin.json。
    // 保存结果由 spinSaveResult 回调反馈（失败时提示）
    saveDesign();
    if (!hadResults) { showToast(__spinT('toast.noResults'), 'info'); }
  }

  function refreshDesign() {
    // 请求扩展端重新读取 spin.json 与 Skill 列表，并回传最新数据
    vscode.postMessage({ type: 'refreshSpinDesign' });
  }

  function toggleVariablesSidebar(forceOpen) {
    var sidebar = document.getElementById('variables-sidebar');
    var open = typeof forceOpen === 'boolean' ? forceOpen : sidebar.classList.contains('hidden');
    sidebar.classList.toggle('hidden', !open);
    if (open) renderVariables();
  }

  function addVariable() {
    variables.push({ key: '', value: '', comment: '' });
    renderVariables();
    var rows = document.querySelectorAll('#variables-list .variables-row');
    var last = rows[rows.length - 1];
    if (last) {
      var input = last.querySelector('input');
      if (input) input.focus();
    }
  }

  function renderVariables() {
    var list = document.getElementById('variables-list');
    list.innerHTML = '';
    if (variables.length === 0) {
      var empty = document.createElement('div');
      empty.className = 'variables-empty';
      empty.textContent = __spinT('variables.empty');
      list.appendChild(empty);
    } else {
      variables.forEach(function(v, idx) {
        var row = createVariableRow(v, idx);
        list.appendChild(row);
        var valueInput = row.querySelector('.variable-value-input');
        if (valueInput) autoSizeVariableValue(valueInput);
      });
    }
    // 添加按钮放在已有变量下面，而不是固定在侧边栏底部
    var addBtn = document.createElement('button');
    addBtn.className = 'btn';
    addBtn.id = 'btnAddVariable';
    addBtn.textContent = __spinT('variables.add');
    addBtn.addEventListener('click', function() { addVariable(); });
    list.appendChild(addBtn);
  }

  // 变量值输入框最多 3 行：内容不足时收缩，超过 3 行后显示滚动条
  function autoSizeVariableValue(el) {
    var cs = window.getComputedStyle(el);
    var lineHeight = parseFloat(cs.lineHeight);
    if (!lineHeight || lineHeight <= 0) {
      lineHeight = parseFloat(cs.fontSize) * 1.4;
    }
    var padding = parseFloat(cs.paddingTop) + parseFloat(cs.paddingBottom);
    var border = parseFloat(cs.borderTopWidth) + parseFloat(cs.borderBottomWidth);
    var maxHeight = Math.ceil(lineHeight * 3 + padding + border);
    // 先归零高度再读取 scrollHeight，确保内容减少时也能收缩
    el.style.minHeight = '0';
    el.style.height = '0px';
    var contentHeight = el.scrollHeight + border;
    el.style.minHeight = '';
    el.style.height = Math.min(contentHeight, maxHeight) + 'px';
    el.style.overflowY = contentHeight > maxHeight ? 'auto' : 'hidden';
  }

  function createVariableRow(v, idx) {
    var row = document.createElement('div');
    row.className = 'variables-row';

    var commentEl = null;
    var commentText = (v.comment || '').trim();
    if (commentText) {
      commentEl = document.createElement('div');
      commentEl.className = 'variable-comment';
      commentEl.textContent = commentText;
      commentEl.title = commentText;
    }

    var keyInput = document.createElement('input');
    keyInput.className = 'variable-key-input';
    keyInput.value = v.key;
    keyInput.placeholder = __spinT('variables.variablePlaceholder');
    keyInput.spellcheck = false;
    keyInput._oldKey = v.key;
    var errorEl = document.createElement('div');
    errorEl.className = 'field-error';
    keyInput.addEventListener('input', function() {
      v.key = keyInput.value;
      persistState();
      updateVariableKeyValidation(v, idx, keyInput, errorEl);
      revalidateDesign();
    });
    keyInput.addEventListener('blur', function() {
      normalizeVariableKey(v, idx, keyInput, errorEl);
    });
    keyInput.addEventListener('keydown', function(e) {
      if (e.key === 'Enter') {
        e.preventDefault();
        keyInput.blur();
      }
    });

    var valueInput = document.createElement('textarea');
    valueInput.className = 'variable-value-input';
    valueInput.value = v.value;
    valueInput.placeholder = __spinT('variables.valuePlaceholder');
    valueInput.spellcheck = false;
    valueInput.addEventListener('input', function() {
      v.value = valueInput.value;
      autoSizeVariableValue(valueInput);
      persistState();
      // 变量值清空/填写时同步刷新保存按钮的黄色告警状态
      revalidateDesign();
    });
    valueInput.addEventListener('blur', function() {
      saveDesign();
    });

    var commentBtn = document.createElement('button');
    commentBtn.className = 'comment-btn';
    commentBtn.textContent = __spinT('variables.editComment');
    commentBtn.title = __spinT('variables.editComment');
    commentBtn.addEventListener('click', function() {
      openCommentEditor(idx);
    });

    var delBtn = document.createElement('button');
    delBtn.className = 'del-btn';
    delBtn.textContent = '\u00D7';
    delBtn.title = __spinT('variables.delete');
    delBtn.addEventListener('click', function() {
      variables.splice(idx, 1);
      renderVariables();
      persistState();
      saveDesign();
      revalidateDesign();
    });

    if (commentEl) row.appendChild(commentEl);
    row.appendChild(keyInput);
    row.appendChild(valueInput);
    row.appendChild(commentBtn);
    row.appendChild(delBtn);
    row.appendChild(errorEl);
    return row;
  }

  function validateVariableKey(v, idx) {
    var key = (v.key || '').trim();
    if (key && !/^[A-Za-z_][A-Za-z0-9_]*$/.test(key)) {
      return { valid: false, message: __spinT('variables.invalidNameHint') };
    }
    if (key === 'ROLLOUT_ID' || key === 'LINE') {
      return { valid: false, message: __spinT('variables.builtinNameHint') };
    }
    if (key) {
      var dup = variables.some(function(other, i) {
        return i !== idx && (other.key || '').trim() === key;
      });
      if (dup) {
        return { valid: false, message: __spinT('variables.duplicate') + key };
      }
    }
    return { valid: true, message: '' };
  }

  function updateVariableKeyValidation(v, idx, input, errorEl) {
    var result = validateVariableKey(v, idx);
    input.classList.toggle('invalid', !result.valid);
    errorEl.textContent = result.message;
    errorEl.classList.toggle('show', !result.valid);
    return result.valid;
  }

  function normalizeVariableKey(v, idx, input, errorEl) {
    var oldKey = (input._oldKey || '').trim();
    var key = (v.key || '').trim();
    v.key = key;
    input.value = key;
    persistState();
    var valid = updateVariableKeyValidation(v, idx, input, errorEl);
    if (!valid) return false;
    if (oldKey && key && oldKey !== key) {
      input._oldKey = key;
      var refCount = countVariableReferences(oldKey);
      if (refCount > 0) {
        confirmRenameVariable(oldKey, key, refCount);
      } else {
        saveDesign();
        revalidateDesign();
      }
    } else {
      saveDesign();
      revalidateDesign();
    }
    return true;
  }

  var renameConfirmOverlay = document.getElementById('rename-confirm-overlay');
  var renameConfirmText = document.getElementById('rename-confirm-text');
  var renameConfirmCallback = null;

  function confirmRenameVariable(oldKey, newKey, refCount) {
    renameConfirmText.textContent = __spinT('variables.confirmRename', { count: refCount });
    renameConfirmCallback = function(update) {
      if (update) {
        replaceVariableReferences(oldKey, newKey);
        renderAll();
      }
      saveDesign();
    };
    renameConfirmOverlay.className = 'show';
  }

  function closeRenameConfirm(update) {
    renameConfirmOverlay.className = '';
    var cb = renameConfirmCallback;
    renameConfirmCallback = null;
    if (cb) cb(update);
  }

  var commentEditorOverlay = document.getElementById('comment-editor-overlay');
  var commentEditorTextarea = document.getElementById('comment-editor-textarea');
  var commentEditorIdx = null;

  function openCommentEditor(idx) {
    var v = variables[idx];
    if (!v) return;
    commentEditorIdx = idx;
    commentEditorTextarea.value = (v.comment || '');
    commentEditorOverlay.className = 'show';
    commentEditorTextarea.focus();
  }

  function closeCommentEditor(save) {
    if (commentEditorIdx === null) return;
    var v = variables[commentEditorIdx];
    if (save && v) {
      v.comment = commentEditorTextarea.value;
      persistState();
      renderVariables();
      saveDesign();
    }
    commentEditorOverlay.className = '';
    commentEditorIdx = null;
  }

  function countVariableReferencesInText(text, oldKey) {
    var s = text || '';
    var needle = '\${' + oldKey + '}';
    var count = 0;
    var i = 0;
    while (i < s.length) {
      if (s.charAt(i) === '$' && s.charAt(i + 1) === '$') {
        // $$ 是字面量 $ 的转义，不把它后面的内容当作变量引用
        i += 2;
      } else if (s.substr(i, needle.length) === needle) {
        count++;
        i += needle.length;
      } else {
        i++;
      }
    }
    return count;
  }

  function countVariableReferences(oldKey) {
    var count = 0;
    nodes.forEach(function(node) {
      count += countVariableReferencesInText(node.task, oldKey);
      (node.criteria || []).forEach(function(c) {
        count += countVariableReferencesInText(c, oldKey);
      });
      if (normalizeForEachValue(node.forEach) === oldKey) count++;
    });
    return count;
  }

  function replaceVariableReferencesInText(text, oldKey, newKey) {
    var s = text || '';
    var needle = '\${' + oldKey + '}';
    var replacement = newKey ? '\${' + newKey + '}' : '';
    var out = '';
    var i = 0;
    while (i < s.length) {
      if (s.charAt(i) === '$' && s.charAt(i + 1) === '$') {
        // $$ 是字面量 $ 的转义，不把它后面的内容当作变量引用
        out += '$$';
        i += 2;
      } else if (s.substr(i, needle.length) === needle) {
        out += replacement;
        i += needle.length;
      } else {
        out += s.charAt(i);
        i++;
      }
    }
    return out;
  }

  function replaceVariableReferences(oldKey, newKey) {
    var count = 0;
    nodes.forEach(function(node) {
      var newTask = replaceVariableReferencesInText(node.task, oldKey, newKey);
      if (newTask !== node.task) {
        node.task = newTask;
        count++;
      }
      node.criteria = (node.criteria || []).map(function(c) {
        var newC = replaceVariableReferencesInText(c, oldKey, newKey);
        if (newC !== c) count++;
        return newC;
      });
      if (normalizeForEachValue(node.forEach) === oldKey) {
        node.forEach = newKey || undefined;
        count++;
      }
    });
    return count;
  }

  var canvasArea = document.getElementById('canvas-area');

  // Floating editor
  var teOverlay = document.getElementById('task-editor-overlay');
  var teTextarea = document.getElementById('te-textarea');
  var teContext = null;
  var skillSelectorNodeId = null;
  var varAcEl = document.getElementById('var-autocomplete');
  var varAcItems = [];
  var varAcIndex = -1;

  // 根据鼠标点击坐标计算目标元素内的字符偏移量（用于打开悬浮框后定位光标）。
  // 返回 -1 表示无法计算（点击在空白/元素外部），此时退回到文本末尾。
  function getTextOffset(el, clientX, clientY) {
    var range = null;
    if (document.caretRangeFromPoint) {
      range = document.caretRangeFromPoint(clientX, clientY);
    } else if (document.caretPositionFromPoint) {
      var pos = document.caretPositionFromPoint(clientX, clientY);
      if (pos) {
        range = document.createRange();
        range.setStart(pos.offsetNode, pos.offset);
      }
    }
    if (!range) return -1;
    // 点击位置必须落在目标元素内部（或就是目标元素本身）
    if (range.startContainer !== el && !el.contains(range.startContainer)) return -1;
    // 统计从元素文本开头到点击位置的字符数
    var preRange = document.createRange();
    preRange.selectNodeContents(el);
    preRange.setEnd(range.startContainer, range.startOffset);
    return preRange.toString().length;
  }

  function openFloatingEditor(context, displayEl, caretOffset) {
    teContext = context;
    var node = getNode(context.nodeId);
    if (!node) return;
    if (context.type === 'title') {
      teTextarea.value = node.title || '';
      teTextarea.placeholder = __spinT('node.titlePlaceholder');
    } else {
      teTextarea.value = context.type === 'task' ? (node.task || '') : (node.criteria[context.idx] || '');
      teTextarea.placeholder = __spinT('editor.placeholder');
    }
    // caretOffset 基于 trim 后的显示文本计算；映射回原始文本偏移（前导空白）
    if (typeof caretOffset === 'number' && caretOffset >= 0) {
      var leadingWs = teTextarea.value.length - teTextarea.value.trimStart().length;
      caretOffset += leadingWs;
    }
    var r = displayEl.getBoundingClientRect();
    var w = Math.round(r.width * 1.5);
    teOverlay.style.position = 'fixed';
    teOverlay.style.left = (r.left + r.width / 2 - w / 2) + 'px';
    teOverlay.style.width = w + 'px';
    teOverlay.className = 'show';
    // 先设 auto 让 scrollHeight 反映真实内容高度
    teTextarea.style.height = 'auto';
    teTextarea.style.overflowY = 'hidden';
    // 悬浮框至少覆盖原显示框的高度，避免原框过高时底部露在外面
    teTextarea.style.minHeight = Math.max(context.type === 'title' ? 40 : 80, r.height) + 'px';
    teMaxHeight = Math.max(400, r.height);
    var h = teTextarea.scrollHeight;
    if (h > teMaxHeight) {
      teTextarea.style.height = teMaxHeight + 'px';
      teTextarea.style.overflowY = 'auto';
    } else {
      teTextarea.style.height = h + 'px';
    }
    // 与原框顶部对齐；若高度超出视口则向上收拢，但仍覆盖整个原框
    teOverlay.style.top = Math.max(0, Math.min(r.top, window.innerHeight - teTextarea.offsetHeight - 8)) + 'px';
    setTimeout(function() {
      teTextarea.focus();
      var pos = (typeof caretOffset === 'number' && caretOffset >= 0) ? caretOffset : teTextarea.value.length;
      if (pos > teTextarea.value.length) pos = teTextarea.value.length;
      teTextarea.selectionStart = pos;
      teTextarea.selectionEnd = pos;
    }, 50);
  }

  function closeFloatingEditor() {
    if (teContext) {
      var node = getNode(teContext.nodeId);
      if (node) {
        var changed = false;
        if (teContext.type === 'title') {
          var newTitle = teTextarea.value.trim();
          var normalizedTitle = newTitle !== '' ? newTitle : undefined;
          if ((node.title || '') !== (normalizedTitle || '')) {
            node.title = normalizedTitle;
            changed = true;
          }
        } else if (teContext.type === 'task' && node.task !== teTextarea.value) {
          node.task = teTextarea.value;
          changed = true;
        } else if (teContext.type === 'criteria' && node.criteria[teContext.idx] !== teTextarea.value) {
          node.criteria[teContext.idx] = teTextarea.value;
          changed = true;
        }
        renderNode(teContext.nodeId);
        persistState();
        if (changed) saveDesign();
      }
    }
    teOverlay.className = '';
    teContext = null;
    closeVarAutocomplete();
  }

  function getVarPrefixAtCaret() {
    var text = teTextarea.value.substring(0, teTextarea.selectionStart);
    var idx = text.lastIndexOf('\${');
    if (idx === -1) return null;
    // $$ 转义为字面量 $，\${ 不触发自动补全
    if (idx > 0 && text.charAt(idx - 1) === '$') return null;
    var after = text.substring(idx + 2);
    if (after === '') return { prefix: '', start: idx };
    if (!/^[A-Za-z_][A-Za-z0-9_]*$/.test(after)) return null;
    return { prefix: after, start: idx };
  }

  function getVariableKeyList(node) {
    var keys = [];
    var seen = {};
    variables.forEach(function(v) {
      var key = (v.key || '').trim();
      if (key && /^[A-Za-z_][A-Za-z0-9_]*$/.test(key) && !seen[key]) {
        seen[key] = true;
        keys.push(key);
      }
    });
    // 内置变量只在对应功能开启时提示：
    // - \${ROLLOUT_ID}：节点执行次数 rollout > 1
    // - \${LINE}：节点配置了 For Each
    if (node && normalizeRolloutValue(node.rollout) > 1 && !seen['ROLLOUT_ID']) {
      seen['ROLLOUT_ID'] = true;
      keys.push('ROLLOUT_ID');
    }
    if (node && normalizeForEachValue(node.forEach) && !seen['LINE']) {
      seen['LINE'] = true;
      keys.push('LINE');
    }
    return keys;
  }

  function updateVarAutocomplete() {
    if (!teContext || teContext.type === 'title') { closeVarAutocomplete(); return; }
    var info = getVarPrefixAtCaret();
    if (!info) { closeVarAutocomplete(); return; }
    var prefix = info.prefix;
    var node = getNode(teContext.nodeId);
    var matches = getVariableKeyList(node).filter(function(key) {
      return key.indexOf(prefix) === 0;
    }).sort();
    if (matches.length === 0) { closeVarAutocomplete(); return; }
    renderVarAutocomplete(matches);
  }

  function renderVarAutocomplete(matches) {
    varAcItems = matches;
    varAcIndex = 0;
    varAcEl.innerHTML = '';
    matches.forEach(function(key, i) {
      var item = document.createElement('div');
      item.className = 'var-ac-item' + (i === 0 ? ' active' : '');
      item.textContent = '\${' + key + '}';
      item.addEventListener('mousedown', function(e) {
        e.preventDefault();
        e.stopPropagation();
        selectVarAutocomplete(key);
      });
      varAcEl.appendChild(item);
    });
    var r = teTextarea.getBoundingClientRect();
    varAcEl.style.left = r.left + 'px';
    varAcEl.style.top = (r.bottom + 2) + 'px';
    varAcEl.style.minWidth = Math.max(180, r.width) + 'px';
    varAcEl.className = 'show';
  }

  function moveVarAc(delta) {
    if (varAcItems.length === 0) return;
    varAcIndex = (varAcIndex + delta + varAcItems.length) % varAcItems.length;
    Array.prototype.forEach.call(varAcEl.children, function(child, i) {
      child.classList.toggle('active', i === varAcIndex);
    });
  }

  function selectVarAutocomplete(key) {
    var info = getVarPrefixAtCaret();
    if (!info) return;
    var value = teTextarea.value;
    var before = value.substring(0, info.start);
    var after = value.substring(teTextarea.selectionStart);
    var inserted = '\${' + key + '}';
    teTextarea.value = before + inserted + after;
    var pos = before.length + inserted.length;
    teTextarea.selectionStart = pos;
    teTextarea.selectionEnd = pos;
    closeVarAutocomplete();
    teTextarea.focus();
    teTextarea.dispatchEvent(new Event('input'));
    closeVarAutocomplete();
  }

  function closeVarAutocomplete() {
    varAcEl.className = '';
    varAcItems = [];
    varAcIndex = -1;
  }

  var skillSelectorOverlay = document.getElementById('skill-selector-overlay');
  var skillSelectorBox = document.getElementById('skill-selector-box');

  function openSkillSelector(nodeId, anchorEl) {
    var node = getNode(nodeId);
    if (!node) return;
    skillSelectorNodeId = nodeId;
    renderSkillSelector();
    var r = anchorEl.getBoundingClientRect();
    skillSelectorOverlay.style.position = 'fixed';
    skillSelectorOverlay.style.top = Math.min(window.innerHeight - 340, Math.max(8, r.bottom + 4)) + 'px';
    skillSelectorOverlay.style.left = Math.min(window.innerWidth - 320, Math.max(8, r.left)) + 'px';
    skillSelectorOverlay.style.width = '300px';
    skillSelectorOverlay.className = 'show';
  }

  function closeSkillSelector() {
    skillSelectorOverlay.className = '';
    skillSelectorNodeId = null;
  }

  var nodeMenuOverlay = document.getElementById('node-menu-overlay');
  var nodeMenuBox = document.getElementById('node-menu-box');

  function parseRolloutInput(raw) {
    var n = Math.trunc(Number(raw));
    return isNaN(n) ? NaN : n;
  }

  function commitRolloutInput(nodeId, inputEl) {
    var node = getNode(nodeId);
    if (!node) return;
    var parsed = parseRolloutInput(inputEl.value);
    var next = (!isNaN(parsed) && parsed >= 1) ? parsed : 1;
    if (inputEl.value !== String(next)) inputEl.value = String(next);
    if (node.rollout !== next) {
      node.rollout = next;
      persistState();
      saveDesign();
      renderNode(nodeId);
    }
  }

  function stepRollout(nodeId, inputEl, delta) {
    var node = getNode(nodeId);
    if (!node) return;
    var parsed = parseRolloutInput(inputEl.value);
    var current = !isNaN(parsed) ? parsed : normalizeRolloutValue(node.rollout);
    var next = Math.max(1, current + delta);
    inputEl.value = String(next);
    if (node.rollout !== next) {
      node.rollout = next;
      persistState();
      saveDesign();
      renderNode(nodeId);
    }
  }

  function appendRolloutControl(container, nodeId) {
    var node = getNode(nodeId);
    if (!node) return;

    var section = document.createElement('div');
    section.className = 'node-menu-section';

    var label = document.createElement('span');
    label.className = 'node-menu-label';
    label.textContent = __spinT('node.rolloutLabel');
    section.appendChild(label);

    var stepper = document.createElement('div');
    stepper.className = 'rollout-stepper';

    var minusBtn = document.createElement('button');
    minusBtn.type = 'button';
    minusBtn.className = 'rollout-btn';
    minusBtn.textContent = '\u2212';
    minusBtn.title = __spinT('node.rolloutMinus');

    var inputEl = document.createElement('input');
    inputEl.type = 'text';
    inputEl.inputMode = 'numeric';
    inputEl.className = 'rollout-input';
    inputEl.value = String(normalizeRolloutValue(node.rollout));

    var plusBtn = document.createElement('button');
    plusBtn.type = 'button';
    plusBtn.className = 'rollout-btn';
    plusBtn.textContent = '+';
    plusBtn.title = __spinT('node.rolloutPlus');

    minusBtn.addEventListener('click', function(e) {
      e.stopPropagation();
      stepRollout(nodeId, inputEl, -1);
    });
    plusBtn.addEventListener('click', function(e) {
      e.stopPropagation();
      stepRollout(nodeId, inputEl, 1);
    });
    inputEl.addEventListener('change', function() {
      commitRolloutInput(nodeId, inputEl);
    });
    inputEl.addEventListener('keydown', function(e) {
      if (e.key === 'Enter') {
        e.preventDefault();
        commitRolloutInput(nodeId, inputEl);
      }
    });

    stepper.appendChild(minusBtn);
    stepper.appendChild(inputEl);
    stepper.appendChild(plusBtn);
    section.appendChild(stepper);

    var hint = document.createElement('div');
    hint.className = 'rollout-hint';
    hint.textContent = __spinT('node.rolloutHint');
    section.appendChild(hint);

    container.appendChild(section);
  }

  function commitForEachInput(nodeId, inputEl) {
    var node = getNode(nodeId);
    if (!node) return;
    var raw = (typeof inputEl.value === 'string') ? inputEl.value.trim() : '';
    var value = raw || undefined;
    if ((node.forEach || '') !== (value || '')) {
      node.forEach = value;
      inputEl.value = raw;
      persistState();
      saveDesign();
      renderNode(nodeId);
    }
  }

  function appendForEachControl(container, nodeId) {
    var node = getNode(nodeId);
    if (!node) return;

    var section = document.createElement('div');
    section.className = 'node-menu-section';

    var label = document.createElement('span');
    label.className = 'node-menu-label';
    label.textContent = __spinT('node.forEachLabel');
    section.appendChild(label);

    var row = document.createElement('div');
    row.className = 'for-each-row';
    var selectEl = document.createElement('select');
    selectEl.className = 'for-each-input';

    var noneOpt = document.createElement('option');
    noneOpt.value = '';
    noneOpt.textContent = __spinT('node.forEachPlaceholder');
    selectEl.appendChild(noneOpt);

    var current = normalizeForEachValue(node.forEach) || '';
    var hasCurrentOption = false;
    variables.forEach(function(v) {
      var key = (v.key || '').trim();
      if (key && /^[A-Za-z_][A-Za-z0-9_]*$/.test(key) && key !== 'ROLLOUT_ID' && key !== 'LINE') {
        var opt = document.createElement('option');
        opt.value = key;
        opt.textContent = key;
        selectEl.appendChild(opt);
        if (key === current) hasCurrentOption = true;
      }
    });
    // 保留当前值选项，即使该变量已不存在，方便用户看到并改选其他变量
    if (current && !hasCurrentOption) {
      var missingOpt = document.createElement('option');
      missingOpt.value = current;
      missingOpt.textContent = current;
      selectEl.appendChild(missingOpt);
    }
    selectEl.value = current;
    selectEl.addEventListener('change', function() {
      commitForEachInput(nodeId, selectEl);
    });
    row.appendChild(selectEl);
    section.appendChild(row);

    var hint = document.createElement('div');
    hint.className = 'rollout-hint';
    hint.textContent = __spinT('node.forEachHint');
    section.appendChild(hint);

    container.appendChild(section);
  }

  function openNodeMenu(nodeId, anchorEl) {
    var node = getNode(nodeId);
    if (!node) return;
    selectNode(nodeId);
    nodeMenuBox.innerHTML = '';
    var nodeMeta = meta[String(nodeId)];
    var isDone = !!(nodeMeta && nodeMeta.passed);
    var toggleItem = document.createElement('button');
    toggleItem.className = 'node-menu-item';
    toggleItem.textContent = isDone ? __spinT('node.clearDone') : __spinT('node.markDone');
    toggleItem.addEventListener('click', function(e) {
      e.stopPropagation();
      toggleNodeDone(nodeId);
    });
    nodeMenuBox.appendChild(toggleItem);

    var duplicateItem = document.createElement('button');
    duplicateItem.className = 'node-menu-item';
    duplicateItem.textContent = __spinT('node.duplicate');
    duplicateItem.addEventListener('click', function(e) {
      e.stopPropagation();
      duplicateNode(nodeId);
    });
    nodeMenuBox.appendChild(duplicateItem);

    appendRolloutControl(nodeMenuBox, nodeId);
    appendForEachControl(nodeMenuBox, nodeId);

    var r = anchorEl.getBoundingClientRect();
    nodeMenuOverlay.style.position = 'fixed';
    nodeMenuOverlay.style.top = Math.min(window.innerHeight - 90, Math.max(8, r.bottom + 4)) + 'px';
    nodeMenuOverlay.style.left = Math.min(window.innerWidth - 180, Math.max(8, r.left)) + 'px';
    nodeMenuOverlay.className = 'show';
    var menuHeight = nodeMenuBox.offsetHeight || 160;
    nodeMenuOverlay.style.top = Math.min(window.innerHeight - menuHeight - 8, Math.max(8, r.bottom + 4)) + 'px';
  }

  function closeNodeMenu() {
    nodeMenuOverlay.className = '';
  }

  function toggleNodeDone(nodeId) {
    var key = String(nodeId);
    var nodeMeta = meta[key];
    if (nodeMeta && nodeMeta.passed) {
      // 清除已完成标记：重置 rollout 进度，保证下次执行从头开始
      meta[key] = Object.assign({}, nodeMeta, { passed: false, rolloutPassed: 0, note: '' });
    } else {
      // 标记为已完成：保留已有字段（如 note），并设置 passed
      meta[key] = Object.assign({}, nodeMeta || {}, { passed: true });
    }
    renderNode(nodeId);
    persistState();
    // 完成标记属于 meta-only 修改，不应被结构校验（如临时断开连线）阻塞
    saveDesign();
    closeNodeMenu();
  }

  function duplicateNode(nodeId) {
    var node = getNode(nodeId);
    if (!node) return;
    var newId = nextNodeId++;
    var newNode = {
      id: newId,
      x: node.x + 30,
      y: node.y + 30,
      task: node.task || '',
      criteria: (node.criteria || []).slice(),
      rollout: normalizeRolloutValue(node.rollout),
      forEach: normalizeForEachValue(node.forEach),
      role: 'Master',
      skills: (node.skills || []).slice(),
      title: node.title || undefined
    };
    nodes.push(newNode);
    selectedNodeId = newId;
    renderAll();
    persistState();
    // 复制节点默认不带连线，可能暂时不满足连通性校验；
    // 现在保存不再被非 DAG/非连通等设计校验阻止，直接写入即可。
    saveDesign();
    closeNodeMenu();
    setTimeout(function() {
      var el = document.getElementById('node-' + newId);
      if (el) el.scrollIntoView({ behavior: 'smooth', block: 'center', inline: 'center' });
    }, 50);
  }

  function renderSkillSelector() {
    var node = getNode(skillSelectorNodeId);
    if (!node) return;
    skillSelectorBox.innerHTML = '';
    var title = document.createElement('div');
    title.style.cssText = 'font-size:13px;font-weight:600;margin-bottom:6px;color:' + (_isDark ? '#c1c1c6' : '#18181b') + ';';
    title.textContent = __spinT('node.skillSelectorTitle');
    skillSelectorBox.appendChild(title);

    if (__spinAvailableSkills.length === 0) {
      var empty = document.createElement('div');
      empty.style.cssText = 'font-size:12px;color:' + (_isDark ? '#9f9fa9' : '#71717a') + ';padding:4px 0;';
      empty.textContent = __spinT('node.skillsPlaceholder');
      skillSelectorBox.appendChild(empty);
    } else {
      __spinAvailableSkills.forEach(function(skill) {
        var label = document.createElement('label');
        label.className = 'skill-selector-item';
        var cb = document.createElement('input');
        cb.type = 'checkbox';
        cb.checked = node.skills.indexOf(skill.name) !== -1;
        cb.addEventListener('change', function() {
          toggleNodeSkill(node.id, skill.name, cb.checked);
        });
        var textWrap = document.createElement('div');
        textWrap.style.cssText = 'display:flex;flex-direction:column;gap:1px;min-width:0;';
        var nameEl = document.createElement('span');
        nameEl.textContent = skill.name;
        nameEl.style.fontWeight = '500';
        textWrap.appendChild(nameEl);
        if (skill.description) {
          var descEl = document.createElement('span');
          descEl.className = 'skill-desc';
          descEl.textContent = skill.description;
          textWrap.appendChild(descEl);
        }
        label.appendChild(cb);
        label.appendChild(textWrap);
        skillSelectorBox.appendChild(label);
      });
    }

    var closeBtn = document.createElement('button');
    closeBtn.textContent = __spinT('node.skillSelectorClose');
    closeBtn.style.cssText = 'margin-top:8px;padding:4px 10px;border-radius:4px;border:1px solid ' + (_isDark ? '#3a3a42' : '#d4d4d8') + ';background:transparent;color:' + (_isDark ? '#c1c1c6' : '#18181b') + ';cursor:pointer;font-size:12px;';
    closeBtn.addEventListener('click', closeSkillSelector);
    skillSelectorBox.appendChild(closeBtn);
  }

  function toggleNodeSkill(nodeId, skillName, checked) {
    var node = getNode(nodeId);
    if (!node) return;
    if (checked) {
      if (node.skills.indexOf(skillName) === -1) node.skills.push(skillName);
    } else {
      node.skills = node.skills.filter(function(s) { return s !== skillName; });
    }
    renderNode(nodeId);
    renderSkillSelector();
    persistState();
    saveDesign();
  }

  function removeNodeSkill(nodeId, skillName) {
    var node = getNode(nodeId);
    if (!node) return;
    node.skills = node.skills.filter(function(s) { return s !== skillName; });
    renderNode(nodeId);
    persistState();
    saveDesign();
  }

  document.addEventListener('mousedown', function(e) {
    if (teOverlay.className === 'show' && !teOverlay.contains(e.target) && !varAcEl.contains(e.target)) closeFloatingEditor();
    if (skillSelectorOverlay.className === 'show' && !skillSelectorOverlay.contains(e.target)) closeSkillSelector();
    if (nodeMenuOverlay.className === 'show' && !nodeMenuOverlay.contains(e.target)) closeNodeMenu();
    if (varAcEl.className === 'show' && !varAcEl.contains(e.target)) closeVarAutocomplete();
  });

  teTextarea.addEventListener('input', function() {
    teTextarea.style.height = 'auto';
    var h = teTextarea.scrollHeight;
    var m = teMaxHeight;
    if (h > m) { teTextarea.style.height = m + 'px'; teTextarea.style.overflowY = 'auto'; }
    else { teTextarea.style.height = h + 'px'; teTextarea.style.overflowY = 'hidden'; }
    updateVarAutocomplete();
  });
  var teMaxHeight = 0;

  teTextarea.addEventListener('keydown', function(e) {
    if (varAcEl.className === 'show') {
      if (e.key === 'ArrowDown') { e.preventDefault(); moveVarAc(1); return; }
      if (e.key === 'ArrowUp') { e.preventDefault(); moveVarAc(-1); return; }
      if (e.key === 'Enter' || e.key === 'Tab') {
        if (varAcItems.length > 0 && varAcIndex >= 0) {
          e.preventDefault();
          selectVarAutocomplete(varAcItems[varAcIndex]);
          return;
        }
        if (e.key === 'Tab') closeVarAutocomplete();
      }
      if (e.key === 'Escape') { e.preventDefault(); closeVarAutocomplete(); return; }
    }
    if ((e.altKey || e.ctrlKey) && e.key === 'Enter') { e.preventDefault(); closeFloatingEditor(); }
  });

  // Canvas panning
  var isPanning = false;
  var panStart = { x: 0, y: 0 };
  var panScroll = { left: 0, top: 0 };

  canvasArea.addEventListener('mousedown', function(e) {
    if (e.target === canvasArea || e.target.id === 'canvas' || e.target.tagName === 'svg') {
      isPanning = true;
      panStart = { x: e.clientX, y: e.clientY };
      panScroll = { left: canvasArea.scrollLeft, top: canvasArea.scrollTop };
      canvasArea.style.cursor = 'grabbing';
      selectedNodeId = null;
      document.querySelectorAll('.node').forEach(function(el) { el.classList.remove('selected'); });
    }
  });

  window.addEventListener('mousemove', function(e) {
    if (isPanning) {
      canvasArea.scrollLeft = panScroll.left - (e.clientX - panStart.x);
      canvasArea.scrollTop = panScroll.top - (e.clientY - panStart.y);
    }
    if (dragState) {
      if (dragState.ctrlCopy && !dragState.duplicated) {
        if (Math.abs(e.clientX - dragState.startX) < 4 && Math.abs(e.clientY - dragState.startY) < 4) {
          // 尚未真正开始拖动，先不创建副本
        } else {
          var sourceNode = getNode(dragState.sourceNodeId);
          if (sourceNode) {
            var copyId = nextNodeId++;
            var copyNode = {
              id: copyId,
              x: sourceNode.x,
              y: sourceNode.y,
              task: sourceNode.task || '',
              criteria: (sourceNode.criteria || []).slice(),
              rollout: normalizeRolloutValue(sourceNode.rollout),
              forEach: normalizeForEachValue(sourceNode.forEach),
              role: 'Master',
              skills: (sourceNode.skills || []).slice(),
              title: sourceNode.title || undefined
            };
            nodes.push(copyNode);
            dragState.nodeId = copyId;
            dragState.origX = sourceNode.x;
            dragState.origY = sourceNode.y;
            dragState.duplicated = true;
            selectedNodeId = copyId;
            renderAll();
          } else {
            dragState = null;
          }
        }
      }
      if (dragState && dragState.nodeId) {
        var node = getNode(dragState.nodeId);
        if (node) {
          node.x = Math.max(0, dragState.origX + (e.clientX - dragState.startX));
          node.y = Math.max(0, dragState.origY + (e.clientY - dragState.startY));
          updateNodePos(node);
          renderEdges();
        }
      }
    }
    if (connectFrom && connectLine) {
      var cr = document.getElementById('canvas').getBoundingClientRect();
      connectLine.setAttribute('x1', connectFrom.x - cr.left);
      connectLine.setAttribute('y1', connectFrom.y - cr.top);
      connectLine.setAttribute('x2', e.clientX - cr.left);
      connectLine.setAttribute('y2', e.clientY - cr.top);
    }
  });

  window.addEventListener('mouseup', function(e) {
    if (isPanning) { isPanning = false; canvasArea.style.cursor = ''; }
    if (dragState) { persistState(); saveDesign(); dragState = null; }
    if (connectFrom) {
      if (connectLine) { connectLine.remove(); connectLine = null; }
      var target = document.elementFromPoint(e.clientX, e.clientY);
      var nodeEl = target ? target.closest('.node') : null;
      if (nodeEl) {
        var tid = parseInt(nodeEl.id.replace('node-', ''), 10);
        if (tid && tid !== connectFrom.nodeId) {
          // Determine entry side based on mouse position relative to target node
          var tr = nodeEl.getBoundingClientRect();
          var dx = e.clientX - (tr.left + tr.width / 2);
          var dy = e.clientY - (tr.top + tr.height / 2);
          var toSide;
          if (Math.abs(dx) > Math.abs(dy)) {
            toSide = dx > 0 ? 'right' : 'left';
          } else {
            toSide = dy > 0 ? 'bottom' : 'top';
          }
          addEdge(connectFrom.nodeId, tid, connectFrom.side, toSide);
        }
      }
      connectFrom = null;
    }
  });

  // Persist state to survive tab switches
  function persistState() {
    vscode.setState({
      nodes: nodes.map(function(n) {
        return { id: n.id, x: n.x, y: n.y, task: n.task, criteria: n.criteria.filter(function(c) { return c.trim() !== ''; }), rollout: normalizeRolloutValue(n.rollout), forEach: normalizeForEachValue(n.forEach), role: 'Master', skills: n.skills || [], title: n.title || undefined };
      }),
      edges: edges,
      meta: meta,
      variables: variables.slice(),
      nextNodeId: nextNodeId,
    });
  }

  // Node operations
  function addNode() {
    var id = nextNodeId++;
    var area = document.getElementById('canvas-area');
    var x = Math.max(0, area.scrollLeft + area.clientWidth / 2 - 130);
    var y = Math.max(0, area.scrollTop + area.clientHeight / 2 - 100);
    nodes.push({ id: id, x: x, y: y, task: '', criteria: [], rollout: 1, role: 'Master', skills: [], title: undefined });
    selectedNodeId = id;
    renderAll();
    persistState();
    // 新增节点暂时不自动写盘：避免在 spin.json 中留下 task/criteria 均为空的节点。
    // 用户编辑任务内容（或后续其他有意修改）时再触发 saveDesign 持久化。
    setTimeout(function() {
      var el = document.getElementById('node-' + id);
      if (el) el.scrollIntoView({ behavior: 'smooth', block: 'center', inline: 'center' });
    }, 50);
  }

  function deleteNode(nodeId) {
    nodes = nodes.filter(function(n) { return n.id !== nodeId; });
    edges = edges.filter(function(e) { return e.from !== nodeId && e.to !== nodeId; });
    delete meta[String(nodeId)];
    if (selectedNodeId === nodeId) selectedNodeId = null;
    renderAll();
    persistState();
    saveDesign();
  }

  function selectNode(nodeId) {
    selectedNodeId = nodeId;
    document.querySelectorAll('.node').forEach(function(el) {
      el.classList.toggle('selected', el.id === 'node-' + nodeId);
    });
  }

  function addCriteria(nodeId) {
    var node = getNode(nodeId);
    if (node) { node.criteria.push(''); renderNode(nodeId); persistState(); saveDesign(); }
  }

  function deleteCriteria(nodeId, idx) {
    var node = getNode(nodeId);
    if (node) { node.criteria.splice(idx, 1); renderNode(nodeId); persistState(); saveDesign(); }
  }

  function addEdge(fromId, toId, fromSide, toSide) {
    if (edges.some(function(e) { return e.from === fromId && e.to === toId; })) {
      showToast(__spinT('toast.edgeExists'), 'error'); return;
    }
    if (fromId === toId) { showToast(__spinT('toast.cannotSelfConnect'), 'error'); return; }
    edges.push({ from: fromId, to: toId, fromSide: fromSide || 'right', toSide: toSide || 'left' });
    renderEdges();
    revalidateDesign();
    persistState();
    saveDesign();
  }

  function getNode(id) { return nodes.find(function(n) { return n.id === id; }); }

  // 严格校验节点列表，避免把损坏数据静默 fallback 成空列表/空节点。
  // 返回 null 表示通过；返回字符串表示具体的错误信息。
  function getNodeListError(list) {
    if (!Array.isArray(list)) return 'nodes 不是数组';
    for (var i = 0; i < list.length; i++) {
      var n = list[i];
      if (!n || typeof n.id !== 'number' || !isFinite(n.id)) {
        return '第 ' + (i + 1) + ' 个节点缺少有效 id';
      }
    }
    return null;
  }

  // Render
  function renderAll() {
    var canvas = document.getElementById('canvas');
    canvas.querySelectorAll('.node').forEach(function(el) { el.remove(); });
    nodes.forEach(function(node) { canvas.appendChild(createNodeElement(node)); });
    renderEdges();
    revalidateDesign();
  }

  function renderNode(nodeId) {
    var node = getNode(nodeId);
    if (!node) return;
    var el = document.getElementById('node-' + nodeId);
    if (el) el.replaceWith(createNodeElement(node));
    renderEdges();
    revalidateDesign();
  }

  function updateNodePos(node) {
    var el = document.getElementById('node-' + node.id);
    if (el) { el.style.left = node.x + 'px'; el.style.top = node.y + 'px'; }
  }

  function createNodeElement(node) {
    var div = document.createElement('div');
    div.className = 'node' + (selectedNodeId === node.id ? ' selected' : '');
    div.id = 'node-' + node.id;
    div.style.left = node.x + 'px';
    div.style.top = node.y + 'px';

    div.addEventListener('mousedown', function(e) {
      if (e.target.classList.contains('connect-anchor')) return;
      if (!e.target.classList.contains('task-display') && !e.target.classList.contains('ac-display') && !e.target.classList.contains('title-display')) {
        selectNode(node.id);
        if (e.ctrlKey) {
          dragState = { ctrlCopy: true, sourceNodeId: node.id, duplicated: false, nodeId: null, startX: e.clientX, startY: e.clientY, origX: node.x, origY: node.y };
        } else {
          dragState = { nodeId: node.id, startX: e.clientX, startY: e.clientY, origX: node.x, origY: node.y };
        }
        div.style.cursor = 'grabbing';
      } else {
        selectNode(node.id);
      }
    });

    // Header (status badge + title + actions)
    var header = document.createElement('div');
    header.className = 'node-header';
    var statusBadge = document.createElement('div');
    statusBadge.className = 'node-status-badge';
    statusBadge.style.display = 'none';
    statusBadge.textContent = '\u2713 ' + __spinT('node.done');
    header.appendChild(statusBadge);
    // Node title: 过长截断；双击可编辑，空标题时显示占位符也可双击添加。
    var titleSpan = document.createElement('span');
    titleSpan.className = 'node-title title-display' + ((node.title || '').trim() === '' ? ' empty' : '');
    titleSpan.textContent = (node.title || '').trim() || __spinT('node.titlePlaceholder');
    titleSpan.title = node.title || __spinT('node.titlePlaceholder');
    titleSpan.addEventListener('dblclick', function(e) {
      e.stopPropagation();
      var offset = getTextOffset(titleSpan, e.clientX, e.clientY);
      openFloatingEditor({ type: 'title', nodeId: node.id }, titleSpan, offset);
    });
    header.appendChild(titleSpan);
    var actions = document.createElement('div');
    actions.className = 'actions';
    var menuBtn = document.createElement('button');
    menuBtn.className = 'menu-btn';
    menuBtn.textContent = '\u22EF';
    menuBtn.title = __spinT('node.menuTitle');
    menuBtn.addEventListener('mousedown', function(e) { e.stopPropagation(); });
    menuBtn.addEventListener('click', function(e) {
      e.stopPropagation();
      openNodeMenu(node.id, menuBtn);
    });
    actions.appendChild(menuBtn);
    var delBtn = document.createElement('button');
    delBtn.className = 'del-btn';
    delBtn.textContent = '\u00D7';
    delBtn.title = __spinT('node.deleteTitle');
    delBtn.addEventListener('click', function(e) { e.stopPropagation(); deleteNode(node.id); });
    actions.appendChild(delBtn);
    header.appendChild(actions);
    div.appendChild(header);

    // Check meta for passed status
    var nodeMeta = meta[String(node.id)];
    if (nodeMeta && nodeMeta.passed) {
      statusBadge.style.display = '';
    }

    // Body
    var body = document.createElement('div');
    body.className = 'node-body';

    var taskLabel = document.createElement('label');
    taskLabel.textContent = __spinT('node.taskLabel');
    body.appendChild(taskLabel);

    var taskDisplay = document.createElement('div');
    taskDisplay.className = 'task-display' + ((node.task || '').trim() === '' ? ' empty' : '');
    taskDisplay.textContent = (node.task || '').trim() || __spinT('node.taskPlaceholder');
    taskDisplay.addEventListener('click', function(e) {
      e.stopPropagation();
      var offset = getTextOffset(taskDisplay, e.clientX, e.clientY);
      openFloatingEditor({ type: 'task', nodeId: node.id }, taskDisplay, offset);
    });
    body.appendChild(taskDisplay);

    // Acceptance Criteria（rollout > 1 或填写 For Each 时直接不显示）
    if (normalizeRolloutValue(node.rollout) <= 1 && !normalizeForEachValue(node.forEach)) {
      var acSection = document.createElement('div');
      acSection.className = 'ac-section';

      var acHeader = document.createElement('div');
      acHeader.className = 'ac-header';
      var acLabel = document.createElement('label');
      acLabel.textContent = __spinT('node.criteriaLabel');
      acHeader.appendChild(acLabel);
      acSection.appendChild(acHeader);

      var acList = document.createElement('div');
      acList.id = 'ac-list-' + node.id;

      (node.criteria || []).forEach(function(val, i) {
        acList.appendChild(createCriteriaItem(node.id, i, val));
      });

      // Add button at bottom of list (hidden delete button for alignment)
      var addItem = document.createElement('div');
      addItem.className = 'ac-item';
      var addBtn = document.createElement('div');
      addBtn.style.flex = '1';
      addBtn.style.minHeight = '26px';
      addBtn.style.display = 'flex';
      addBtn.style.alignItems = 'center';
      addBtn.style.justifyContent = 'center';
      addBtn.style.borderRadius = '4px';
      addBtn.style.border = '1px dashed ' + (_isDark ? '#3a3a42' : '#d4d4d8');
      addBtn.style.background = (_isDark ? '#16161c' : '#ffffff');
      addBtn.style.color = (_isDark ? '#6a6a75' : '#a1a1aa');
      addBtn.style.fontSize = '13px';
      addBtn.style.fontStyle = 'italic';
      addBtn.style.cursor = 'pointer';
      addBtn.style.transition = 'border-color 0.12s, color 0.12s';
      addBtn.textContent = __spinT('node.addCriteria');
      addBtn.addEventListener('click', function(e) { e.stopPropagation(); addCriteria(node.id); });
      addBtn.addEventListener('mouseenter', function() { addBtn.style.borderColor = '#6366f1'; addBtn.style.color = (_isDark ? '#c1c1c6' : '#18181b'); });
      addBtn.addEventListener('mouseleave', function() { addBtn.style.borderColor = (_isDark ? '#3a3a42' : '#d4d4d8'); addBtn.style.color = (_isDark ? '#6a6a75' : '#a1a1aa'); });
      addItem.appendChild(addBtn);
      // Invisible placeholder for delete button alignment
      var ph = document.createElement('button');
      ph.style.width = '20px'; ph.style.height = '24px';
      ph.style.border = 'none'; ph.style.padding = '0';
      ph.style.background = 'transparent';
      ph.style.visibility = 'hidden';
      addItem.appendChild(ph);
      acList.appendChild(addItem);

      acSection.appendChild(acList);
      body.appendChild(acSection);
    }

    // Skills section
    var skillSection = document.createElement('div');
    skillSection.className = 'ac-section';
    var skillHeader = document.createElement('div');
    skillHeader.className = 'ac-header';
    var skillLabel = document.createElement('label');
    skillLabel.textContent = __spinT('node.skillsLabel');
    skillHeader.appendChild(skillLabel);
    skillSection.appendChild(skillHeader);

    var skillList = document.createElement('div');
    (node.skills || []).forEach(function(skillName) {
      var tag = document.createElement('span');
      tag.className = 'skill-tag';
      var nameSpan = document.createElement('span');
      nameSpan.textContent = skillName;
      var remove = document.createElement('span');
      remove.className = 'remove';
      remove.textContent = '\u00D7';
      remove.addEventListener('click', function(e) {
        e.stopPropagation();
        removeNodeSkill(node.id, skillName);
      });
      tag.appendChild(nameSpan);
      tag.appendChild(remove);
      skillList.appendChild(tag);
    });
    if (!node.skills || node.skills.length === 0) {
      var emptySkills = document.createElement('div');
      emptySkills.style.cssText = 'font-size:12px;color:' + (_isDark ? '#6a6a75' : '#a1a1aa') + ';font-style:italic;padding:2px 0;';
      emptySkills.textContent = __spinT('node.skillsPlaceholder');
      skillList.appendChild(emptySkills);
    }
    skillSection.appendChild(skillList);

    var addSkillBtn = document.createElement('div');
    addSkillBtn.style.cssText = 'margin-top:6px;padding:4px 8px;border-radius:4px;border:1px dashed ' + (_isDark ? '#3a3a42' : '#d4d4d8') + ';background:' + (_isDark ? '#16161c' : '#ffffff') + ';color:' + (_isDark ? '#6a6a75' : '#a1a1aa') + ';font-size:12px;font-style:italic;cursor:pointer;text-align:center;';
    addSkillBtn.textContent = __spinT('node.addSkills');
    addSkillBtn.addEventListener('click', function(e) {
      e.stopPropagation();
      openSkillSelector(node.id, addSkillBtn);
    });
    skillSection.appendChild(addSkillBtn);

    body.appendChild(skillSection);
    div.appendChild(body);

    // Connect anchors
    var sides = [
      { cls: 'top', getPos: function(r) { return { x: r.left + r.width / 2, y: r.top }; } },
      { cls: 'bottom', getPos: function(r) { return { x: r.left + r.width / 2, y: r.bottom }; } },
      { cls: 'left', getPos: function(r) { return { x: r.left, y: r.top + r.height / 2 }; } },
      { cls: 'right', getPos: function(r) { return { x: r.right, y: r.top + r.height / 2 }; } },
    ];
    sides.forEach(function(side) {
      var a = document.createElement('div');
      a.className = 'connect-anchor ' + side.cls;
      a.title = __spinT('node.connectTitle');
      a.addEventListener('mousedown', function(e) {
        e.stopPropagation(); e.preventDefault();
        var r = document.getElementById('node-' + node.id).getBoundingClientRect();
        var p = side.getPos(r);
        connectFrom = { nodeId: node.id, side: side.cls, x: p.x, y: p.y };
        var svg = document.getElementById('connections-svg');
        var ns = 'http://www.w3.org/2000/svg';
        var line = document.createElementNS(ns, 'line');
        line.setAttribute('stroke', '#6366f1');
        line.setAttribute('stroke-width', '2');
        line.setAttribute('stroke-dasharray', '6,3');
        line.style.pointerEvents = 'none';
        svg.appendChild(line);
        connectLine = line;
      });
      div.appendChild(a);
    });

    return div;
  }

  function createCriteriaItem(nodeId, idx, value) {
    var item = document.createElement('div');
    item.className = 'ac-item';
    var disp = document.createElement('div');
    disp.className = 'ac-display' + ((value || '').trim() === '' ? ' empty' : '');
    disp.textContent = (value || '').trim() || __spinT('node.criteriaPlaceholder', { n: idx + 1 });
    disp.addEventListener('click', function(e) {
      e.stopPropagation();
      var offset = getTextOffset(disp, e.clientX, e.clientY);
      openFloatingEditor({ type: 'criteria', nodeId: nodeId, idx: idx }, disp, offset);
    });
    item.appendChild(disp);
    var db = document.createElement('button');
    db.className = 'ac-del-btn';
    db.textContent = '\u00D7';
    db.title = __spinT('node.delete');
    db.addEventListener('click', function(e) { e.stopPropagation(); deleteCriteria(nodeId, idx); });
    item.appendChild(db);
    return item;
  }

  // Edge rendering
  function renderEdges() {
    var svg = document.getElementById('connections-svg');
    svg.querySelectorAll('g').forEach(function(el) { el.remove(); });
    var ns = 'http://www.w3.org/2000/svg';

    edges.forEach(function(edge) {
      var fn = getNode(edge.from), tn = getNode(edge.to);
      if (!fn || !tn) return;
      var fe = document.getElementById('node-' + edge.from);
      var te = document.getElementById('node-' + edge.to);
      if (!fe || !te) return;
      var c = document.getElementById('canvas');
      var fr = fe.getBoundingClientRect(), tr = te.getBoundingClientRect(), cr = c.getBoundingClientRect();

      // Compute source point based on fromSide, offset outward by 1px
      var x1, y1;
      var fs = edge.fromSide;
      if (fs === 'left') { x1 = fr.left - cr.left + 1; y1 = fr.top + fr.height / 2 - cr.top; }
      else if (fs === 'top') { x1 = fr.left + fr.width / 2 - cr.left; y1 = fr.top - cr.top + 1; }
      else if (fs === 'bottom') { x1 = fr.left + fr.width / 2 - cr.left; y1 = fr.bottom - cr.top - 1; }
      else { x1 = fr.right - cr.left - 1; y1 = fr.top + fr.height / 2 - cr.top; }

      // Compute target point based on toSide, offset inward by 1px for arrow marker
      var x2, y2;
      var ts = edge.toSide;
      if (ts === 'right') { x2 = tr.right - cr.left - 1; y2 = tr.top + tr.height / 2 - cr.top; }
      else if (ts === 'top') { x2 = tr.left + tr.width / 2 - cr.left; y2 = tr.top - cr.top + 1; }
      else if (ts === 'bottom') { x2 = tr.left + tr.width / 2 - cr.left; y2 = tr.bottom - cr.top - 1; }
      else { x2 = tr.left - cr.left + 1; y2 = tr.top + tr.height / 2 - cr.top; }

      // Compute bezier control point offsets based on side directions
      var dx = Math.sqrt((x2 - x1) * (x2 - x1) + (y2 - y1) * (y2 - y1)) * 0.4;
      var c1x, c1y, c2x, c2y;
      if (fs === 'left') { c1x = x1 - dx; c1y = y1; }
      else if (fs === 'right') { c1x = x1 + dx; c1y = y1; }
      else if (fs === 'top') { c1x = x1; c1y = y1 - dx; }
      else { c1x = x1; c1y = y1 + dx; }
      if (ts === 'left') { c2x = x2 - dx; c2y = y2; }
      else if (ts === 'right') { c2x = x2 + dx; c2y = y2; }
      else if (ts === 'top') { c2x = x2; c2y = y2 - dx; }
      else { c2x = x2; c2y = y2 + dx; }

      var g = document.createElementNS(ns, 'g');

      // Invisible wide path for hover detection (18px)
      var hitPath = document.createElementNS(ns, 'path');
      hitPath.setAttribute('d', 'M ' + x1 + ' ' + y1 + ' C ' + c1x + ' ' + c1y + ', ' + c2x + ' ' + c2y + ', ' + x2 + ' ' + y2);
      hitPath.setAttribute('fill', 'none');
      hitPath.setAttribute('stroke', 'transparent');
      hitPath.setAttribute('stroke-width', '18');
      hitPath.style.pointerEvents = 'stroke';
      hitPath.style.cursor = 'pointer';
      hitPath.addEventListener('click', function() { removeEdge(edge.from, edge.to); });
      hitPath.addEventListener('mousedown', function(e) { e.stopPropagation(); });
      g.appendChild(hitPath);

      // Visible path (thin line)
      var path = document.createElementNS(ns, 'path');
      path.setAttribute('d', 'M ' + x1 + ' ' + y1 + ' C ' + c1x + ' ' + c1y + ', ' + c2x + ' ' + c2y + ', ' + x2 + ' ' + y2);
      path.setAttribute('fill', 'none');
      path.setAttribute('stroke', '#6366f1');
      path.setAttribute('stroke-width', '2');
      path.setAttribute('marker-end', 'url(#arrowhead)');
      path.style.pointerEvents = 'none';
      g.appendChild(path);

      hitPath.addEventListener('mouseenter', function() {
        if (delGroup._hideTimer) { clearTimeout(delGroup._hideTimer); delGroup._hideTimer = null; }
        delGroup.style.display = '';
      });
      hitPath.addEventListener('mouseleave', function() {
        delGroup._hideTimer = setTimeout(function() { delGroup.style.display = 'none'; }, 100);
      });

      // Delete button (visible only on hover)
      var pathLen = path.getTotalLength();
      var midPt = path.getPointAtLength(pathLen / 2);
      var mx = midPt.x, my = midPt.y;
      var delGroup = document.createElementNS(ns, 'g');
      delGroup.style.display = 'none';
      delGroup.addEventListener('mouseenter', function() {
        if (delGroup._hideTimer) { clearTimeout(delGroup._hideTimer); delGroup._hideTimer = null; }
        delGroup.style.display = '';
      });
      delGroup.addEventListener('mouseleave', function() {
        delGroup.style.display = 'none';
      });
      var circ = document.createElementNS(ns, 'circle');
      circ.setAttribute('cx', mx); circ.setAttribute('cy', my);
      circ.setAttribute('r', '12');
      circ.setAttribute('fill', 'rgba(239,68,68,0.15)');
      circ.style.cursor = 'pointer'; circ.style.pointerEvents = 'all';
      circ.addEventListener('click', function(e) { e.stopPropagation(); removeEdge(edge.from, edge.to); });
      circ.addEventListener('mouseenter', function() { circ.setAttribute('fill', 'rgba(239,68,68,0.4)'); });
      circ.addEventListener('mouseleave', function() { circ.setAttribute('fill', 'rgba(239,68,68,0.15)'); });
      delGroup.appendChild(circ);
      var icon = document.createElementNS(ns, 'path');
      icon.setAttribute('d', 'M -5 -5 L 5 5 M 5 -5 L -5 5');
      icon.setAttribute('stroke', '#ef4444');
      icon.setAttribute('stroke-width', '2.5');
      icon.setAttribute('stroke-linecap', 'round');
      icon.style.pointerEvents = 'none';
      icon.setAttribute('transform', 'translate(' + mx + ',' + my + ')');
      delGroup.appendChild(icon);
      g.appendChild(delGroup);
      svg.appendChild(g);
    });
  }

  function removeEdge(fromId, toId) {
    edges = edges.filter(function(e) { return !(e.from === fromId && e.to === toId); });
    renderEdges();
    revalidateDesign();
    persistState();
    saveDesign();
  }

  // 更新保存按钮状态：
  // - 节点数据损坏时禁用保存；
  // - 图不是 DAG、存在空节点、For Each 变量无效或变量与内置变量冲突时仍允许保存，
  //   但按钮显示为黄色并给出对应提示。
  function updateSaveButton(valid, notDag, hasEmptyNode, forEachErrors) {
    var btn = document.getElementById('btnSave');
    var exportBtn = document.getElementById('btnExport');
    if (!valid) {
      btn.disabled = true;
      btn.style.opacity = '0.4';
      btn.style.cursor = 'default';
      btn.style.background = '';
      btn.style.borderColor = '';
      btn.style.color = '';
      btn.title = '';
      exportBtn.disabled = true;
      exportBtn.style.opacity = '0.4';
      exportBtn.style.cursor = 'default';
      return;
    }
    // 没有会话 / 首次读取失败：只禁用保存，导出仍可用
    if (!__spinCanSave) {
      btn.disabled = true;
      btn.style.opacity = '0.4';
      btn.style.cursor = 'default';
      btn.style.background = '';
      btn.style.borderColor = '';
      btn.style.color = '';
      btn.title = __spinT('toast.loadRequired');
      exportBtn.disabled = false;
      exportBtn.style.opacity = '1';
      exportBtn.style.cursor = 'pointer';
      return;
    }
    btn.disabled = false;
    btn.style.opacity = '1';
    btn.style.cursor = 'pointer';
    exportBtn.disabled = false;
    exportBtn.style.opacity = '1';
    exportBtn.style.cursor = 'pointer';
    if (notDag || hasEmptyNode || (forEachErrors && forEachErrors.length > 0)) {
      btn.style.background = '#eab308';
      btn.style.borderColor = '#eab308';
      btn.style.color = '#1a1a1f';
      var tips = [];
      if (hasEmptyNode) tips.push(__spinT('toolbar.saveEmptyNode'));
      if (notDag) tips.push(__spinT('toolbar.saveNotDag'));
      (forEachErrors || []).forEach(function(tip) { tips.push(tip); });
      btn.title = tips.join('；');
    } else {
      btn.style.background = '';
      btn.style.borderColor = '';
      btn.style.color = '';
      btn.title = '';
    }
  }

  // 根据“是否为 DAG”和“是否存在空节点”刷新保存按钮外观；空节点、非连通等不再阻止保存。
  function revalidateDesign() {
    // 仍然防御节点数据损坏，避免后续 map/find 抛错。
    for (var vi = 0; vi < nodes.length; vi++) {
      if (!nodes[vi] || typeof nodes[vi].id !== 'number' || !isFinite(nodes[vi].id)) {
        updateSaveButton(false);
        return false;
      }
    }

    var hasEmptyNode = nodes.some(function(n) {
      return typeof n.task !== 'string' || n.task.trim() === '';
    });

    // For Each 变量有效性 + 用户变量与内置变量冲突检查
    var forEachErrors = [];
    var variableKeys = {};
    var reservedBuiltins = ['ROLLOUT_ID', 'LINE'];
    variables.forEach(function(v) {
      var key = (v.key || '').trim();
      if (key && /^[A-Za-z_][A-Za-z0-9_]*$/.test(key) && reservedBuiltins.indexOf(key) === -1) {
        variableKeys[key] = true;
      }
    });
    nodes.forEach(function(n) {
      var fe = normalizeForEachValue(n.forEach);
      if (fe && !variableKeys[fe]) {
        forEachErrors.push(__spinT('toolbar.saveForEachVarMissing', { id: n.id, name: fe }));
      }
    });
    var builtinConflicts = [];
    variables.forEach(function(v) {
      var key = (v.key || '').trim();
      if (key && reservedBuiltins.indexOf(key) !== -1) builtinConflicts.push(key);
    });
    if (builtinConflicts.length > 0) {
      forEachErrors.push(__spinT('toolbar.saveBuiltinVarConflict', { names: builtinConflicts.join(', ') }));
    }

    // 变量名合法但未填写变量值：保存按钮变黄提示；/spin 执行时同样会被拦截。
    var noValueVars = [];
    variables.forEach(function(v) {
      var key = (v.key || '').trim();
      if (key && /^[A-Za-z_][A-Za-z0-9_]*$/.test(key) && reservedBuiltins.indexOf(key) === -1) {
        if ((v.value || '').trim() === '') noValueVars.push(key);
      }
    });
    if (noValueVars.length > 0) {
      forEachErrors.push(__spinT('toolbar.saveVariableNoValue', { names: noValueVars.join(', ') }));
    }

    var nodeIds = nodes.map(function(n) { return n.id; });
    if (nodeIds.length === 0) { updateSaveButton(true, false, false, forEachErrors); return true; }

    var idSet = {};
    nodeIds.forEach(function(id) { idSet[id] = true; });

    var adj = {};
    var inDeg = {};
    nodeIds.forEach(function(id) { adj[id] = []; inDeg[id] = 0; });
    edges.forEach(function(e) {
      if (!idSet[e.from] || !idSet[e.to]) return;
      adj[e.from].push(e.to);
      inDeg[e.to] = (inDeg[e.to] || 0) + 1;
    });

    // Kahn：能完成拓扑排序即为 DAG
    var queue = [];
    nodeIds.forEach(function(id) { if (inDeg[id] === 0) queue.push(id); });
    var sorted = [];
    while (queue.length > 0) {
      var id = queue.shift();
      sorted.push(id);
      (adj[id] || []).forEach(function(neighbor) {
        inDeg[neighbor]--;
        if (inDeg[neighbor] === 0) queue.push(neighbor);
      });
    }

    var isDag = sorted.length === nodeIds.length;
    updateSaveButton(true, !isDag, hasEmptyNode, forEachErrors);
    return isDag;
  }

  // 保存不再因空节点、非 DAG、非连通等设计校验而阻止；
  // 仍会拦截“节点数据损坏/连线指向缺失节点”这类会导致文件无法读取的问题。
  // 保存与导出共用同一份数据构建逻辑，避免两份逻辑漂移。
  function buildDesignData(failLabel) {
    var label = failLabel || '保存失败';
    for (var ni = 0; ni < nodes.length; ni++) {
      var n = nodes[ni];
      if (!n || typeof n.id !== 'number' || !isFinite(n.id)) {
        showToast(label + ': 存在无效节点数据', 'error');
        return null;
      }
    }

    var saveNodes = nodes.slice();
    var nodeIds = saveNodes.map(function(n) { return n.id; });
    var idSet = {};
    nodeIds.forEach(function(id) { idSet[id] = true; });

    // 连线引用不存在的节点时同样报错，而不是静默丢弃连线。
    for (var ei = 0; ei < edges.length; ei++) {
      var e = edges[ei];
      if (!idSet[e.from] || !idSet[e.to]) {
        showToast(label + ': 存在指向缺失节点的连线', 'error');
        return null;
      }
    }

    var adj = {};
    var inDeg = {};
    nodeIds.forEach(function(id) { adj[id] = []; inDeg[id] = 0; });
    edges.forEach(function(e) {
      adj[e.from].push(e.to);
      inDeg[e.to] = (inDeg[e.to] || 0) + 1;
    });

    // Kahn
    var queue = [];
    nodeIds.forEach(function(id) { if (inDeg[id] === 0) queue.push(id); });
    var sorted = [];
    while (queue.length > 0) {
      var id = queue.shift();
      sorted.push(id);
      (adj[id] || []).forEach(function(neighbor) {
        inDeg[neighbor]--;
        if (inDeg[neighbor] === 0) queue.push(neighbor);
      });
    }

    // Sort nodes array by topological order
    var sortedNodes = sorted.map(function(id) {
      return saveNodes.find(function(n) { return n.id === id; });
    }).filter(function(n) { return n; });

    // 非 DAG 时无法完整拓扑排序，直接保留当前节点顺序保存。
    if (sortedNodes.length !== saveNodes.length) {
      sortedNodes = saveNodes.slice();
    }

    var result = {
      nodes: sortedNodes.map(function(n) {
        return { id: n.id, x: n.x, y: n.y, task: n.task, criteria: n.criteria.filter(function(c) { return c.trim() !== ''; }), rollout: normalizeRolloutValue(n.rollout), forEach: normalizeForEachValue(n.forEach), role: 'Master', skills: n.skills || [], title: n.title || undefined };
      }),
      edges: edges.map(function(e) { return { from: e.from, to: e.to, fromSide: e.fromSide, toSide: e.toSide }; }),
      meta: meta,
      variables: variablesToObject(),
    };
    var comments = variablesCommentsToObject();
    if (Object.keys(comments).length > 0) {
      result.variableComments = comments;
    }
    return result;
  }

  function saveDesign() {
    if (!__spinCanSave) {
      showToast(__spinT('toast.loadRequired'), 'error');
      return;
    }
    var data = buildDesignData('保存失败');
    if (!data) return;
    vscode.postMessage({ type: 'saveSpinDesign', data: data });
    persistState();
  }

  function exportDesign() {
    var data = buildDesignData('导出失败');
    if (!data) return;
    vscode.postMessage({ type: 'exportSpinDesign', data: data });
  }

  window.addEventListener('message', function(event) {
    var msg = event.data;
    if (msg.type === 'spinSaveResult') {
      if (!msg.success) showToast(__spinT('toast.saveFailed') + (msg.error || __spinT('toast.unknownError')), 'error');
    } else if (msg.type === 'spinExportResult') {
      if (msg.canceled) return;
      if (msg.success) {
        showToast(__spinT('toast.exportSuccess', { path: msg.filePath || '' }), 'success');
      } else {
        showToast(__spinT('toast.exportFailed') + (msg.error || __spinT('toast.unknownError')), 'error');
      }
    } else if (msg.type === 'spinDesignError') {
      showToast(__spinT('toast.loadFailed') + (msg.error || __spinT('toast.unknownError')), 'error');
    } else if (msg.type === 'spinDesignData') {
      if (Array.isArray(msg.skills)) {
        __spinAvailableSkills = msg.skills;
      }
      if (msg.data && Array.isArray(msg.data.nodes)) {
        var refreshNodeError = getNodeListError(msg.data.nodes);
        if (refreshNodeError) {
          // 刷新到损坏数据时不覆盖当前画布，直接报错，避免静默变成空列表。
          showToast('刷新数据错误: ' + refreshNodeError, 'error');
        } else {
          __spinCanSave = true;
          nodes = msg.data.nodes.map(function(n) { return { id: n.id, x: n.x, y: n.y, task: n.task || '', criteria: n.criteria || [], rollout: normalizeRolloutValue(n.rollout), forEach: normalizeForEachValue(n.forEach), role: 'Master', skills: n.skills || [], title: (typeof n.title === 'string' && n.title.trim() !== '') ? n.title : undefined }; });
          edges = msg.data.edges || [];
          meta = msg.data.meta || {};
          variables = variablesFromData(msg.data);
          nextNodeId = nodes.reduce(function(m, n) { return Math.max(m, n.id); }, 0) + 1;
          if (savedState && typeof savedState.nextNodeId === 'number' && savedState.nextNodeId > nextNodeId) {
            nextNodeId = savedState.nextNodeId;
          }
          closeSkillSelector();
          closeNodeMenu();
          persistState();
          renderAll();
          if (!document.getElementById('variables-sidebar').classList.contains('hidden')) {
            renderVariables();
          }
        }
      } else {
        // 目标工作目录没有 spin.json（data 为 null）：必须清空画布，
        // 否则切换到无 spin.json 的目录后，面板里残留的还是上一个目录的设计。
        __spinCanSave = true;
        nodes = [];
        edges = [];
        meta = {};
        variables = [];
        nextNodeId = 1;
        selectedNodeId = null;
        closeSkillSelector();
        closeNodeMenu();
        persistState();
        renderAll();
        if (!document.getElementById('variables-sidebar').classList.contains('hidden')) {
          renderVariables();
        }
      }
    }
  });

  function showToast(message, type) {
    var el = document.getElementById('toast');
    el.textContent = message;
    el.className = type + ' show';
    clearTimeout(el._timeout);
    el._timeout = setTimeout(function() { el.className = ''; }, 3000);
  }
})();`;
}
