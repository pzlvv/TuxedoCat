/**
 * Spin Design webview 的 UI 字符串字典（zh / en）与查表函数。
 *
 * 同一份字典有两个消费方：宿主侧渲染 body 标记（`createSpinT`），以及页面脚本
 * 里的 `__spinDict`（由 spinDesignScript.ts 内联注入）——两侧必须同源，否则
 * 宿主渲染的文案与脚本动态生成的文案会各说各话。
 * 语言判定口径（settings.json 的 uiLanguage 优先，auto 时再看宿主与系统语言）
 * 在 spinDesignHtml.ts。
 */

// ── Spin Design UI 字符串（zh/en）───────────────────────────────
export const spinZhDict: Record<string, string> = {
  'app.title': 'Spin 设计',
  'toolbar.addNode': '+ 添加节点',
  'toolbar.clearResults': '清除结果',
  'toolbar.refresh': '刷新',
  'toolbar.export': '导出',
  'toolbar.variables': '变量列表',
  'toolbar.save': '保存',
  'toolbar.saveNotDag': '未构成无环有向图（DAG）',
  'toolbar.saveEmptyNode': '存在空节点（缺少任务描述）',
  'editor.placeholder': '输入任务描述...',
  'toast.noResults': '没有结果需要清除',
  'toast.edgeExists': '该连线已存在',
  'toast.cannotSelfConnect': '不能连接到自身',
  'node.done': '已完成',
  'node.deleteTitle': '删除节点',
  'node.delete': '删除',
  'node.taskLabel': '任务描述',
  'node.taskPlaceholder': '点击输入任务描述...',
  'node.titlePlaceholder': '双击添加标题...',
  'node.criteriaLabel': '验收标准',
  'node.addCriteria': '+ 添加验收标准',
  'node.criteriaPlaceholder': '验收标准 {n}...',
  'node.connectTitle': '拖拽创建连线',
  'node.skillsLabel': '所需技能',
  'node.addSkills': '+ 选择技能',
  'node.skillsPlaceholder': '未选择技能',
  'node.skillSelectorTitle': '选择该节点需要加载的 Skill',
  'node.skillSelectorClose': '关闭',
  'node.menuTitle': '节点操作',
  'node.markDone': '标记为已完成',
  'node.clearDone': '清除已完成标记',
  'node.duplicate': '复制',
  'node.rolloutLabel': '执行次数',
  'node.rolloutMinus': '减少执行次数',
  'node.rolloutPlus': '增加执行次数',
  'node.rolloutHint': '每次执行会提供不同的 ${ROLLOUT_ID}（从 0 开始）',
  'node.forEachLabel': 'For Each',
  'node.forEachPlaceholder': '不遍历',
  'node.forEachHint': '按该变量每行执行，${LINE} 为当前行',
  'toolbar.saveForEachVarMissing': '节点 {id}: For Each 变量 "{name}" 不存在',
  'toolbar.saveBuiltinVarConflict': '变量名与内置变量冲突: {names}',
  'toolbar.saveVariableNoValue': '存在未赋值的变量: {names}',
  'toast.saveFailed': '保存失败: ',
  'toast.loadFailed': '读取失败: ',
  'toast.loadRequired': '尚未读取到设计，无法保存',
  'toast.exportSuccess': '已导出到 {path}',
  'toast.exportFailed': '导出失败: ',
  'toast.unknownError': '未知错误',
  'variables.title': '变量定义',
  'variables.add': '+ 添加变量',
  'variables.variablePlaceholder': '变量',
  'variables.valuePlaceholder': '变量值',
  'variables.empty': '暂无变量',
  'variables.delete': '删除变量',
  'variables.editComment': '编辑注释',
  'variables.commentPlaceholder': '输入变量说明...',
  'variables.commentTitle': '编辑变量注释',
  'variables.commentSave': '保存',
  'variables.commentCancel': '取消',
  'variables.duplicate': '变量名重复: ',
  'variables.invalidNameHint': '变量名非法',
  'variables.builtinNameHint': '${ROLLOUT_ID}、${LINE} 是内置变量，不能作为用户变量名',
  'variables.close': '关闭',
  'variables.confirmRename': '共 {count} 次引用，是否替换？',
  'variables.renameYes': '替换',
  'variables.renameNo': '不替换',
};

export const spinEnDict: Record<string, string> = {
  'app.title': 'Spin Design',
  'toolbar.addNode': '+ Add Node',
  'toolbar.clearResults': 'Clear Results',
  'toolbar.refresh': 'Refresh',
  'toolbar.export': 'Export',
  'toolbar.variables': 'Variable List',
  'toolbar.save': 'Save',
  'toolbar.saveNotDag': 'Not a directed acyclic graph (DAG)',
  'toolbar.saveEmptyNode': 'Contains empty nodes (missing task description)',
  'editor.placeholder': 'Enter task description...',
  'toast.noResults': 'No results to clear',
  'toast.edgeExists': 'Connection already exists',
  'toast.cannotSelfConnect': 'Cannot connect to itself',
  'node.done': 'Done',
  'node.deleteTitle': 'Delete node',
  'node.delete': 'Delete',
  'node.taskLabel': 'Task Description',
  'node.taskPlaceholder': 'Click to enter task description...',
  'node.titlePlaceholder': 'Double-click to add title...',
  'node.criteriaLabel': 'Acceptance Criteria',
  'node.addCriteria': '+ Add Acceptance Criteria',
  'node.criteriaPlaceholder': 'Acceptance Criteria {n}...',
  'node.connectTitle': 'Drag to create connection',
  'node.skillsLabel': 'Skills',
  'node.addSkills': '+ Select Skills',
  'node.skillsPlaceholder': 'No skills selected',
  'node.skillSelectorTitle': 'Select skills to load for this node',
  'node.skillSelectorClose': 'Close',
  'node.menuTitle': 'Node Actions',
  'node.markDone': 'Mark as Done',
  'node.clearDone': 'Clear Done Mark',
  'node.duplicate': 'Duplicate',
  'node.rolloutLabel': 'Rollout',
  'node.rolloutMinus': 'Decrease rollout',
  'node.rolloutPlus': 'Increase rollout',
  'node.rolloutHint': 'Each run provides a different ${ROLLOUT_ID} (starting at 0)',
  'node.forEachLabel': 'For Each',
  'node.forEachPlaceholder': 'None',
  'node.forEachHint': 'Executes once per line of this variable; ${LINE} is the current line',
  'toolbar.saveForEachVarMissing': 'Node {id}: For Each variable "{name}" does not exist',
  'toolbar.saveBuiltinVarConflict': 'Variable name conflicts with built-in variable: {names}',
  'toolbar.saveVariableNoValue': 'Variables without a value: {names}',
  'toast.saveFailed': 'Save failed: ',
  'toast.loadFailed': 'Load failed: ',
  'toast.loadRequired': 'Design not loaded yet; cannot save',
  'toast.exportSuccess': 'Exported to {path}',
  'toast.exportFailed': 'Export failed: ',
  'toast.unknownError': 'Unknown error',
  'variables.title': 'Variable Definitions',
  'variables.add': '+ Add Variable',
  'variables.variablePlaceholder': 'Variable',
  'variables.valuePlaceholder': 'Value',
  'variables.empty': 'No variables',
  'variables.delete': 'Delete variable',
  'variables.editComment': 'Edit Comment',
  'variables.commentPlaceholder': 'Enter variable description...',
  'variables.commentTitle': 'Edit Variable Comment',
  'variables.commentSave': 'Save',
  'variables.commentCancel': 'Cancel',
  'variables.duplicate': 'Duplicate variable name: ',
  'variables.invalidNameHint': 'Invalid variable name',
  'variables.builtinNameHint': '${ROLLOUT_ID} and ${LINE} are built-in variables and cannot be used as user variable names',
  'variables.close': 'Close',
  'variables.confirmRename': '{count} reference(s) found. Replace?',
  'variables.renameYes': 'Replace',
  'variables.renameNo': "Don't Replace",
};

/** 按语言取字典；页面脚本的 __spinT 缺 key 时也回落英文，两侧口径一致 */
export function pickSpinDict(isZh: boolean): Record<string, string> {
  return isZh ? spinZhDict : spinEnDict;
}

/** 宿主侧查表：{name} 占位符按 params 逐个替换 */
export function createSpinT(
  isZh: boolean,
): (key: string, params?: Record<string, string | number>) => string {
  const dict = pickSpinDict(isZh);
  return (key, params) => {
    let value = dict[key] ?? spinEnDict[key] ?? key;
    if (params) {
      for (const name of Object.keys(params)) {
        value = value.split('{' + name + '}').join(String(params[name]));
      }
    }
    return value;
  };
}
