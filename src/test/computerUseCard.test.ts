/**
 * `computer-use` MCP 工具卡片的派生逻辑（`specs/072-computer-use/spec.md` FR-013）。
 *
 * 守护四件事：
 * - 逐工具的动作摘要（中英文两套文案都锁定，缺键即抛错，不静默显示裸键名）；
 * - `type_text` / `paste` / `select_text` 的文本按纯文本处理：HTML 原样保留、
 *   换行 / 制表符转义、超过 80 字符截断并标注总字符数；
 * - 截图结果的 `[Image]` 口径与 MCP `isError: true` 的错误态（`[MCP error] ` 前缀）；
 * - 只有内置 `computer-use` 服务器的工具命中这张卡片，其它 MCP 服务器与内置工具
 *   继续走既有卡片（接线在 `itemParts.ts` / `MessageItems.tsx`，用静态断言锁住）。
 *
 * 运行方式：npm run test:unit -- computer-use-card
 */

import * as assert from 'assert';
import * as fs from 'fs';
import * as path from 'path';
import {
  buildComputerUseCardModel,
  computerUseToolOf,
  COMPUTER_USE_SERVER_NAME,
  COMPUTER_USE_TOOL_PREFIX,
  formatTextPreview,
  IMAGE_OUTPUT_PLACEHOLDER,
  isComputerUseTool,
  MCP_ERROR_PREFIX,
  TEXT_PREVIEW_LIMIT,
  type ComputerUseTranslate,
} from '../webview/computerUseCard';
import { enDict } from '../webview/i18n/en';
import { zhDict } from '../webview/i18n/zh';
import { createChecker, runTests } from './helpers/harness';

/** 仓库根：编译产物在 `out/src/test/`，往上三层 */
const REPO_ROOT = path.resolve(__dirname, '..', '..', '..');

/**
 * 按字典查表的 `t`（插值口径与 `src/webview/i18n/index.ts` 相同）。
 * 缺键直接抛错：卡片文案键写错时这里红，而不是界面上显示裸键名。
 */
function translatorOf(dict: Record<string, string>): ComputerUseTranslate {
  return (key, params) => {
    const template = dict[key];
    if (template === undefined) throw new Error(`缺少文案键：${key}`);
    if (!params) return template;
    return template.replace(/\{(\w+)\}/g, (match, name: string) => {
      const value = params[name];
      return value === undefined ? match : String(value);
    });
  };
}

const zh = translatorOf(zhDict);
const en = translatorOf(enDict);

/** 一张摘要用例：工具名（不带 `mcp__computer-use__` 前缀）、入参与两侧期望文案 */
interface SummaryCase {
  tool: string;
  args: Record<string, unknown>;
  zh: string;
  en: string;
}

async function run(): Promise<void> {
  const { check, finish } = createChecker();

  // ── 1. 工具名识别：只有 `mcp__computer-use__<tool>` 命中 ───────────────
  check('前缀 = `mcp__computer-use__`', COMPUTER_USE_TOOL_PREFIX === 'mcp__computer-use__');
  check('卡片标题用服务器名', COMPUTER_USE_SERVER_NAME === 'computer-use');
  check('解析出工具名', computerUseToolOf('mcp__computer-use__click') === 'click');
  check('带下划线的工具名原样解析', computerUseToolOf('mcp__computer-use__get_accessibility_tree') === 'get_accessibility_tree');
  check('前缀后没有工具名不算命中', computerUseToolOf('mcp__computer-use__') === null);
  check(
    '其它 MCP 服务器不命中',
    !isComputerUseTool('mcp__filesystem__read_file')
      && !isComputerUseTool('mcp__computer-use-extra__click')
      && !isComputerUseTool('mcp__computer_use__click'),
  );
  check('内置工具与裸名不命中', !isComputerUseTool('Bash') && !isComputerUseTool('mcp__'));

  // ── 2. 逐工具摘要（FR-013 的动作名与明细；中英文都锁） ────────────────
  const cases: SummaryCase[] = [
    // 发现 / 能力
    { tool: 'capabilities', args: {}, zh: '读取能力', en: 'Read capabilities' },
    { tool: 'list_apps', args: {}, zh: '列出应用', en: 'List apps' },
    { tool: 'find_apps', args: { query: 'chrome' }, zh: '查找应用：chrome', en: 'Find apps: chrome' },
    { tool: 'find_apps', args: { query: null }, zh: '查找应用：全部', en: 'Find apps: all' },
    { tool: 'get_app', args: { selector: 'notepad.exe' }, zh: '选择应用：notepad.exe', en: 'Select app: notepad.exe' },
    { tool: 'get_windows', args: { app: 'app_1' }, zh: '列出窗口：app_1', en: 'List windows: app_1' },
    // 生命周期
    { tool: 'launch_app', args: { app: 'app_1' }, zh: '启动应用：app_1', en: 'Launch app: app_1' },
    { tool: 'show_window', args: { window: 'win_1' }, zh: '显示窗口：win_1', en: 'Show window: win_1' },
    { tool: 'activate_app', args: { app: 'app_1' }, zh: '激活应用：app_1', en: 'Activate app: app_1' },
    // 内容读取
    {
      tool: 'get_accessibility_tree',
      args: { window: 'win_1' },
      zh: '读取窗口内容：窗口 win_1',
      en: 'Read window content: window win_1',
    },
    {
      tool: 'get_accessibility_tree',
      args: { window: 'win_1', include_menus: true, details: true, show_diff: true, max_elements: 500, max_depth: 10 },
      zh: '读取窗口变化：窗口 win_1 · 包含菜单 · 包含详情 · 节点上限 500 · 深度上限 10',
      en: 'Read window changes: window win_1 · including menus · including details · max 500 elements · max depth 10',
    },
    { tool: 'screenshot', args: { window: 'win_1' }, zh: '截图：win_1', en: 'Screenshot: win_1' },
    { tool: 'list_actions', args: { element: 'el_7' }, zh: '列出动作：元素 el_7', en: 'List actions: element el_7' },
    {
      tool: 'get_action_schema',
      args: { action: 'ExpandCollapse' },
      zh: '动作参数：ExpandCollapse',
      en: 'Action schema: ExpandCollapse',
    },
    // 元素与指针
    { tool: 'invoke', args: { element: 'el_7' }, zh: '调用默认动作：元素 el_7', en: 'Invoke default action: element el_7' },
    {
      tool: 'invoke',
      args: { element: 'el_7', action: 'Toggle' },
      zh: '调用「Toggle」：元素 el_7',
      en: 'Invoke "Toggle": element el_7',
    },
    {
      tool: 'perform_action',
      args: { element: 'el_7', action: 'ExpandCollapse' },
      zh: '执行动作：ExpandCollapse · 元素 el_7',
      en: 'Perform action: ExpandCollapse · element el_7',
    },
    { tool: 'set_value', args: { element: 'el_7', value: 'hello' }, zh: '设置值：元素 el_7', en: 'Set value: element el_7' },
    {
      tool: 'select_text',
      args: { element: 'el_7', text: 'hello' },
      zh: '选择文本：「hello」 · 元素 el_7',
      en: 'Select text: "hello" · element el_7',
    },
    {
      tool: 'click',
      args: { window: 'win_1', element: 'el_7', mouse_button: 'right', click_count: 1, modifiers: ['ctrl'], hold_ms: 120, use_system_input: true },
      zh: '点击：元素 el_7 · 窗口 win_1 · 右键 · 1 次点击 · 修饰键 Ctrl · 按住 120 毫秒 · 系统输入',
      en: 'Click: element el_7 · window win_1 · right button · 1 click · modifiers Ctrl · hold 120 ms · system input',
    },
    {
      tool: 'click',
      args: { window: 'win_1', x: 120, y: 240, mouse_button: 'left', click_count: 2, use_system_input: false },
      zh: '点击：x=120, y=240 · 窗口 win_1 · 左键 · 2 次点击 · 窗口消息',
      en: 'Click: x=120, y=240 · window win_1 · left button · 2 clicks · window messages',
    },
    {
      tool: 'click',
      args: { window: 'win_1', x: 500, y: 250, normalized: true },
      zh: '点击：x=500, y=250（千分比） · 窗口 win_1',
      en: 'Click: x=500, y=250 (per-mille) · window win_1',
    },
    {
      tool: 'mouse_move',
      args: { window: 'win_1', element: 'el_7' },
      zh: '移动到：元素 el_7 · 窗口 win_1',
      en: 'Move pointer: element el_7 · window win_1',
    },
    {
      tool: 'mouse_move',
      args: { window: 'win_1', move_by: { dx: 12, dy: -8 } },
      zh: '移动到：位移 dx=12, dy=-8 · 窗口 win_1',
      en: 'Move pointer: delta dx=12, dy=-8 · window win_1',
    },
    {
      tool: 'toggle_mouse',
      args: { window: 'win_1', mouse_button: 'left', direction: 'down', use_system_input: true },
      zh: '按下鼠标：左键 · 窗口 win_1 · 系统输入',
      en: 'Press mouse button: left button · window win_1 · system input',
    },
    {
      tool: 'toggle_mouse',
      args: { window: 'win_1', mouse_button: 'left', direction: 'up' },
      zh: '抬起鼠标：左键 · 窗口 win_1',
      en: 'Release mouse button: left button · window win_1',
    },
    {
      tool: 'drag',
      args: { window: 'win_1', from: { x: 10, y: 20 }, to: { x: 30, y: 40 }, mouse_button: 'left', modifiers: ['alt'] },
      zh: '拖拽：从 (10, 20) 到 (30, 40) · 窗口 win_1 · 左键 · 修饰键 Alt',
      en: 'Drag: from (10, 20) to (30, 40) · window win_1 · left button · modifiers Alt',
    },
    {
      tool: 'scroll',
      args: { window: 'win_1', x: 100, y: 200, delta_lines_x: 0, delta_lines_y: -3 },
      zh: '滚动：x=100, y=200 · 横向 0 行，纵向 -3 行 · 窗口 win_1',
      en: 'Scroll: x=100, y=200 · 0 lines sideways, -3 lines vertically · window win_1',
    },
    // 键盘与等待
    { tool: 'type_text', args: { window: 'win_1', text: 'hello' }, zh: '输入：hello · 窗口 win_1', en: 'Type: hello · window win_1' },
    { tool: 'paste', args: { window: 'win_1', text: 'hello' }, zh: '粘贴：hello · 窗口 win_1', en: 'Paste: hello · window win_1' },
    {
      tool: 'press_key',
      args: { window: 'win_1', key: 'a', modifiers: ['ctrl', 'shift'] },
      zh: '按键：Ctrl+Shift+a · 窗口 win_1',
      en: 'Press key: Ctrl+Shift+a · window win_1',
    },
    {
      tool: 'press_key',
      args: { window: 'win_1', key: 'enter', use_system_input: true },
      zh: '按键：enter · 窗口 win_1 · 系统输入',
      en: 'Press key: enter · window win_1 · system input',
    },
    {
      tool: 'send_key_event',
      args: { window: 'win_1', key: 'a', direction: 'down' },
      zh: '按住：a · 窗口 win_1',
      en: 'Hold: a · window win_1',
    },
    {
      tool: 'send_key_event',
      args: { window: 'win_1', key: 'a', direction: 'up' },
      zh: '松开：a · 窗口 win_1',
      en: 'Release: a · window win_1',
    },
    { tool: 'wait', args: { ms: 500 }, zh: '等待 500 毫秒', en: 'Wait 500 ms' },
  ];

  for (const item of cases) {
    const toolName = `${COMPUTER_USE_TOOL_PREFIX}${item.tool}`;
    const zhSummary = buildComputerUseCardModel(toolName, item.args, 'success', undefined, zh).summary;
    const enSummary = buildComputerUseCardModel(toolName, item.args, 'success', undefined, en).summary;
    check(`${item.tool}（zh）：${item.zh}`, zhSummary === item.zh);
    if (zhSummary !== item.zh) console.log(`     实际：${zhSummary}`);
    check(`${item.tool}（en）：${item.en}`, enSummary === item.en);
    if (enSummary !== item.en) console.log(`     实际：${enSummary}`);
  }

  // 入参缺失（模型传错 / 被裁剪）时摘要仍成形，不抛错也不出现裸占位符
  check(
    '缺入参时只显示动作名',
    buildComputerUseCardModel('mcp__computer-use__click', {}, 'success', undefined, zh).summary === '点击',
  );
  check(
    'wait 缺 ms 时只显示动作名',
    buildComputerUseCardModel('mcp__computer-use__wait', {}, 'success', undefined, zh).summary === '等待',
  );
  check(
    'send_key_event 缺 direction 时兜底为按键事件',
    buildComputerUseCardModel('mcp__computer-use__send_key_event', { window: 'win_1', key: 'a' }, 'success', undefined, zh).summary
      === '按键事件：a · 窗口 win_1',
  );

  // ── 3. 未知工具兜底：显示工具名 ──────────────────────────────────────
  {
    const unknown = buildComputerUseCardModel('mcp__computer-use__brand_new_tool', {}, 'success', undefined, zh);
    check('未知工具兜底显示工具名（zh）', unknown.summary === '电脑操控工具：brand_new_tool');
    check('未知工具兜底显示工具名（en）', buildComputerUseCardModel('mcp__computer-use__brand_new_tool', {}, 'success', undefined, en).summary === 'Computer use tool: brand_new_tool');
    check('未知工具仍识别为该服务器的工具', unknown.tool === 'brand_new_tool');
    // 非该服务器的名字传到本组件时同样只兜底显示名字，不抛错（防整棵消息树崩）
    check(
      '非 computer-use 工具名传进来也不抛错',
      buildComputerUseCardModel('mcp__other__read_file', {}, 'success', undefined, zh).summary === '电脑操控工具：mcp__other__read_file',
    );
  }

  // ── 4. 纯文本渲染：HTML 不解析、换行 / 制表符转义、反斜杠不歧义 ────────
  {
    const html = '<b>hello</b> & <img src=x onerror=alert(1)>';
    check('HTML 原样保留（不解析、不转义实体）', formatTextPreview(html, zh) === html);
    check('换行与制表符以转义形式展示', formatTextPreview('a\nb\tc', zh) === 'a\\nb\\tc');
    check('回车一并转义（CRLF）', formatTextPreview('a\r\nb', zh) === 'a\\r\\nb');
    check(
      '反斜杠转义：字面量 `\\n` 与真实换行可区分',
      formatTextPreview('C:\\new', zh) === 'C:\\\\new' && formatTextPreview('C:\new', zh) === 'C:\\new',
    );
    // 卡片摘要里的文本走同一份格式化（纯文本节点渲染，不经过 Markdown / HTML）
    const model = buildComputerUseCardModel(
      'mcp__computer-use__type_text',
      { window: 'win_1', text: '<b>hi</b>\nline2\tend' },
      'success',
      undefined,
      zh,
    );
    check('摘要里的文本按纯文本 + 转义展示', model.summary === '输入：<b>hi</b>\\nline2\\tend · 窗口 win_1');
  }

  // ── 5. 80 字符截断 + 总字符数 ─────────────────────────────────────────
  {
    const long = 'a'.repeat(120);
    check('超过 80 字符截断并标注总字符数（zh）', formatTextPreview(long, zh) === `${'a'.repeat(TEXT_PREVIEW_LIMIT)}… 共 120 字符`);
    check('超过 80 字符截断并标注总字符数（en）', formatTextPreview(long, en) === `${'a'.repeat(TEXT_PREVIEW_LIMIT)}… 120 chars total`);
    check('恰好 80 字符不截断', formatTextPreview('b'.repeat(TEXT_PREVIEW_LIMIT), zh) === 'b'.repeat(TEXT_PREVIEW_LIMIT));
    check(
      '81 字符即截断（标注 81 字）',
      formatTextPreview('b'.repeat(TEXT_PREVIEW_LIMIT + 1), zh) === `${'b'.repeat(TEXT_PREVIEW_LIMIT)}… 共 81 字符`,
    );
    // 按码点计：代理对不劈成半个字符，总字符数也不是 UTF-16 长度
    const emoji = '😀'.repeat(TEXT_PREVIEW_LIMIT + 1);
    check(
      '按码点截断（emoji 不劈开）',
      formatTextPreview(emoji, zh) === `${'😀'.repeat(TEXT_PREVIEW_LIMIT)}… 共 ${TEXT_PREVIEW_LIMIT + 1} 字符`,
    );
    check('恰好 80 个 emoji 不截断', formatTextPreview('😀'.repeat(TEXT_PREVIEW_LIMIT), zh) === '😀'.repeat(TEXT_PREVIEW_LIMIT));

    // type_text / paste / select_text 三个工具都走这份截断
    const typeText = buildComputerUseCardModel('mcp__computer-use__type_text', { window: 'win_1', text: long }, 'success', undefined, zh);
    check(
      'type_text 摘要截断并标注总字符数',
      typeText.summary === `输入：${'a'.repeat(TEXT_PREVIEW_LIMIT)}… 共 120 字符 · 窗口 win_1`,
    );
    const paste = buildComputerUseCardModel('mcp__computer-use__paste', { window: 'win_1', text: long }, 'success', undefined, zh);
    check('paste 摘要截断并标注总字符数', paste.summary === `粘贴：${'a'.repeat(TEXT_PREVIEW_LIMIT)}… 共 120 字符 · 窗口 win_1`);
    const selectText = buildComputerUseCardModel(
      'mcp__computer-use__select_text',
      { element: 'el_7', text: long },
      'success',
      undefined,
      zh,
    );
    check(
      'select_text 摘要截断并标注总字符数（文本在「」里）',
      selectText.summary === `选择文本：「${'a'.repeat(TEXT_PREVIEW_LIMIT)}… 共 120 字符」 · 元素 el_7`,
    );
  }

  // ── 6. 截图结果沿用 `[Image]` 口径（不携带 base64） ───────────────────
  {
    check('图片占位字面量', IMAGE_OUTPUT_PLACEHOLDER === '[Image]');
    const shot = buildComputerUseCardModel('mcp__computer-use__screenshot', { window: 'win_1' }, 'success', '[Image]', zh);
    check('截图结果的输出就是 [Image]', shot.output === '[Image]' && shot.isImage === true);
    check('输出里没有 base64 载荷', shot.output !== null && !shot.output.includes('base64') && shot.output.length === IMAGE_OUTPUT_PLACEHOLDER.length);
    check('截图结果不是错误态', shot.isError === false);
    check('截图摘要指向窗口', shot.summary === '截图：win_1');
    check('非图片结果不标 [Image]', buildComputerUseCardModel('mcp__computer-use__wait', { ms: 500 }, 'success', 'waited', zh).isImage === false);
  }

  // ── 7. 状态与错误态 ───────────────────────────────────────────────────
  {
    const mcpError = buildComputerUseCardModel(
      'mcp__computer-use__click',
      { window: 'win_1', element: 'el_7' },
      'success',
      `${MCP_ERROR_PREFIX} {"code":"INVALID_ARGUMENT","message":"x"}`,
      zh,
    );
    // MCP `isError: true` 走成功通道（status 仍是 success），只体现为文本前缀
    check('MCP isError 按错误态展示', mcpError.isError === true);
    check('错误原文原样保留（含前缀与错误码）', mcpError.output !== null && mcpError.output.startsWith(`${MCP_ERROR_PREFIX} `) && mcpError.output.includes('INVALID_ARGUMENT'));
    const failed = buildComputerUseCardModel('mcp__computer-use__wait', { ms: 500 }, 'fail', 'canceled by user', zh);
    check('status=fail 是错误态并保留取消文案', failed.isError === true && failed.output === 'canceled by user');
    const failedEmpty = buildComputerUseCardModel('mcp__computer-use__click', { window: 'win_1' }, 'fail', '', zh);
    check('失败但没有结果文本时输出为空（卡片用通用失败文案兜底）', failedEmpty.isError === true && failedEmpty.output === null);
    const ok = buildComputerUseCardModel('mcp__computer-use__wait', { ms: 500 }, 'success', 'waited', zh);
    check('成功结果不是错误态', ok.isError === false);
    const running = buildComputerUseCardModel('mcp__computer-use__click', { window: 'win_1' }, 'running', '', zh);
    check('运行中没有结果文本（不把空串当输出）', running.output === null && running.isError === false);
    const pending = buildComputerUseCardModel('mcp__computer-use__click', { window: 'win_1' }, 'normal', undefined, zh);
    check('等待授权态没有结果文本', pending.output === null);
    // 摘要只由工具名与入参决定，与状态无关（同一工具在等待 / 运行 / 成功 / 失败态同一句摘要）
    const clickArgs = { window: 'win_1', element: 'el_7' };
    const summaries = (['normal', 'running', 'success', 'fail'] as const).map(
      (status) => buildComputerUseCardModel('mcp__computer-use__click', clickArgs, status, undefined, zh).summary,
    );
    check('摘要不随状态变化', new Set(summaries).size === 1 && summaries[0] === '点击：元素 el_7 · 窗口 win_1');
  }

  // ── 8. i18n：本卡片的键两侧齐全，占位符同形 ──────────────────────────
  {
    const zhKeys = Object.keys(zhDict).filter((key) => key.startsWith('tool.computerUse.'));
    const enKeys = Object.keys(enDict).filter((key) => key.startsWith('tool.computerUse.'));
    assert.ok(zhKeys.length >= 40, `本卡片的文案键只有 ${zhKeys.length} 条`);
    const missingInEn = zhKeys.filter((key) => enDict[key] === undefined);
    const missingInZh = enKeys.filter((key) => zhDict[key] === undefined);
    check(`文案键两侧齐全（zh ${zhKeys.length} / en ${enKeys.length}）`, missingInEn.length === 0 && missingInZh.length === 0);
    for (const key of missingInEn) console.log(`     en 缺：${key}`);
    for (const key of missingInZh) console.log(`     zh 缺：${key}`);
    // 占位符两侧同形（英文的 `{s}` 复数后缀是既有词典口径，中文没有形态变化）
    const placeholders = (text: string): string => [...text.matchAll(/\{([a-zA-Z0-9_]+)\}/g)]
      .map((m) => m[1] ?? '')
      .filter((name) => name !== 's')
      .sort()
      .join(',');
    const drift = zhKeys.filter(
      (key) => enDict[key] !== undefined && placeholders(String(zhDict[key])) !== placeholders(String(enDict[key])),
    );
    check(`占位符两侧一致（漂移 ${drift.length} 处）`, drift.length === 0);
    for (const key of drift) console.log(`     ${key}：zh {${placeholders(String(zhDict[key]))}} / en {${placeholders(String(enDict[key]))}}`);
  }

  // ── 9. 接线：只有 computer-use 命中这张卡片，其余走既有卡片 ────────────
  {
    const itemParts = fs.readFileSync(path.join(REPO_ROOT, 'src', 'webview', 'messages', 'itemParts.ts'), 'utf8');
    const messageItems = fs.readFileSync(path.join(REPO_ROOT, 'src', 'webview', 'messages', 'MessageItems.tsx'), 'utf8');
    const toolIndex = fs.readFileSync(path.join(REPO_ROOT, 'src', 'webview', 'tools', 'index.ts'), 'utf8');
    const card = fs.readFileSync(path.join(REPO_ROOT, 'src', 'webview', 'tools', 'ComputerUseTool.tsx'), 'utf8');

    check('工具组件表导出 ComputerUseTool', /export \{ ComputerUseTool \} from '\.\/ComputerUseTool'/.test(toolIndex));
    check(
      'itemParts 按前缀判命中 ComputerUseTool',
      /isComputerUseTool\(toolName\)[\s\S]{0,120}ToolComponents\.ComputerUseTool/.test(itemParts),
    );
    // 静态表里不得出现任何 mcp__ 键：动态工具名只能走前缀分支，否则新增服务器要改表
    check('静态组件表不含 mcp__ 键', !/['"]mcp__/.test(itemParts));
    check('MessageItems 经 resolveToolComponent 路由', messageItems.includes('resolveToolComponent(toolName)'));
    check('MessageItems 不再直接查静态表', !messageItems.includes('TOOL_COMPONENT_MAP[toolName]'));
    check('卡片组件用纯函数派生模型', card.includes('buildComputerUseCardModel('));
    check('卡片组件不含内联中文文案（文案一律走 i18n）', !/[\u4e00-\u9fff]/.test(card.replace(/\/\*[\s\S]*?\*\//g, '').replace(/\/\/[^\n]*/g, '')));
  }

  finish();
}

runTests('computerUseCard', run);
