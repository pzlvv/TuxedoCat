/**
 * 内置 `computer-use` MCP 服务器工具卡片的派生逻辑
 * （`specs/072-computer-use/spec.md` FR-013；卡片在消息区的呈现见
 * `docs/hosts/webview-ui.md` 第 11 节）。
 *
 * 卡片上的一切都从 `toolName` / `args` / `status` / `output` 推导，不读任何会话内
 * 状态：历史会话重开与消息重放拿到的是同一组入参与结果，卡片因此与实时一致。
 * 派生只有这一份纯函数（组件与单测共用），与 `remoteBashCard.ts` / `transferCard.ts`
 * 同模式；本模块零依赖——不 import React / i18n，用户可见文案的键经 `translate`
 * 注入（组件传 `t`，单测传字典查表）。
 */

/** i18n 查表函数（与 `src/webview/i18n/index.ts` 的 `t` 同签名） */
export type ComputerUseTranslate = (key: string, params?: Record<string, string | number>) => string;

/** 卡片状态值域（与 `src/webview/tools/Types.ts` 的 `ToolCallProps['status']` 一致） */
export type ComputerUseCardStatus = 'normal' | 'running' | 'success' | 'fail';

/** 内置电脑操控 MCP 服务器名（`mcp.json` 条目名，也是卡片标题） */
export const COMPUTER_USE_SERVER_NAME = 'computer-use';

/**
 * 暴露给模型的工具名前缀（`core-rs/src/mcp.rs` 的 `build_mcp_tool_name`：
 * `mcp__<server>__<tool>`，服务器名与工具名都过 `sanitize_name_part`；
 * `computer-use` 全在允许字符集（字母数字与 `_` / `-`）里，因此前缀逐字固定）。
 */
export const COMPUTER_USE_TOOL_PREFIX = `mcp__${COMPUTER_USE_SERVER_NAME}__`;

/** 文本预览的截断长度（FR-013：卡片上超过 80 字符截断并标注总字符数） */
export const TEXT_PREVIEW_LIMIT = 80;

/** 截图等图片结果的 `toolResult.output` 占位（`core-rs/src/util.rs` 的 `IMAGE_PLACEHOLDER`） */
export const IMAGE_OUTPUT_PLACEHOLDER = '[Image]';

/**
 * MCP `isError: true` 结果文本的前缀（`core-rs/src/mcp.rs` 的 `execute_tool`）。
 * 这类结果走「成功」通道回填模型与 UI（状态不是 fail），卡片按前缀判错误态。
 */
export const MCP_ERROR_PREFIX = '[MCP error]';

/** 动作名与明细、明细与明细之间的分隔符（标点不随语言变化，只做排版） */
const DETAIL_SEPARATOR = ' · ';

/** 修饰键取值 → 显示名（键名是专有名词，不翻译；未知取值原样保留） */
const MODIFIER_NAMES: Record<string, string> = {
  ctrl: 'Ctrl',
  alt: 'Alt',
  shift: 'Shift',
  win: 'Win',
};

/* ------------------------------------------------------------------ */
/*  工具名识别                                                         */
/* ------------------------------------------------------------------ */

/** `mcp__computer-use__<tool>` → `<tool>`；不属于该服务器（或没带工具名）返回 null */
export function computerUseToolOf(toolName: string): string | null {
  if (!toolName.startsWith(COMPUTER_USE_TOOL_PREFIX)) return null;
  const tool = toolName.slice(COMPUTER_USE_TOOL_PREFIX.length);
  return tool === '' ? null : tool;
}

/**
 * 工具名是否属于内置 `computer-use` 服务器（卡片路由用）。
 *
 * 只有这一个前缀命中 `ComputerUseTool`：用户自定义服务器或改过名的服务器工具
 * （`mcp__<other>__*` 与普通内置工具）继续走既有通用卡片（FR-013）。
 */
export function isComputerUseTool(toolName: string): boolean {
  return computerUseToolOf(toolName) !== null;
}

/* ------------------------------------------------------------------ */
/*  文本预览（纯文本 / 转义 / 截断）                                    */
/* ------------------------------------------------------------------ */

/**
 * 换行 / 回车 / 制表符与反斜杠的转义。
 *
 * 卡片摘要是一行文本，真实换行会把一行拆成多行；反斜杠一并转义，否则原文里的
 * 字面量 `\n`（两个字符）与真实换行显示成同一个样子。
 */
function escapePreviewChars(text: string): string {
  return text
    .replace(/\\/g, '\\\\')
    .replace(/\n/g, '\\n')
    .replace(/\r/g, '\\r')
    .replace(/\t/g, '\\t');
}

/**
 * `type_text` / `paste` / `select_text` 的文本预览（FR-013）。
 *
 * - 纯文本：这里只做字符串处理，调用方把结果当文本节点渲染（React 自动转义，
 *   不经过 Markdown / HTML 解析，`<b>` 之类原样显示）；
 * - 超过 80 字符截断，并以 i18n 文案标注**总**字符数（按码点计，不劈开代理对）；
 * - 换行与制表符以 `\n` / `\t` 转义形式展示。
 */
export function formatTextPreview(text: string, translate: ComputerUseTranslate): string {
  const chars = Array.from(text);
  const truncated = chars.length > TEXT_PREVIEW_LIMIT;
  const shown = truncated ? chars.slice(0, TEXT_PREVIEW_LIMIT).join('') : text;
  const escaped = escapePreviewChars(shown);
  if (!truncated) return escaped;
  return `${escaped}… ${translate('tool.computerUse.charsTotal', { count: chars.length })}`;
}

/* ------------------------------------------------------------------ */
/*  入参取值                                                           */
/* ------------------------------------------------------------------ */

/** 字符串入参；缺失、类型不对或空串一律按「没有」处理（不猜值） */
function stringArg(args: Record<string, unknown>, key: string): string | null {
  const value = args[key];
  return typeof value === 'string' && value !== '' ? value : null;
}

/** 数值入参；缺失或非有限数按「没有」处理 */
function numberArg(args: Record<string, unknown>, key: string): number | null {
  const value = args[key];
  return typeof value === 'number' && Number.isFinite(value) ? value : null;
}

/** 布尔入参；缺失按「没有」处理（`null` 与「没传」区分开：调用方按 `=== true` 判定） */
function booleanArg(args: Record<string, unknown>, key: string): boolean | null {
  const value = args[key];
  return typeof value === 'boolean' ? value : null;
}

/** 对象型入参（`from` / `to` / `move_by`）；不是对象（含数组 / null）时返回 null */
function recordArg(args: Record<string, unknown>, key: string): Record<string, unknown> | null {
  const value = args[key];
  if (typeof value !== 'object' || value === null || Array.isArray(value)) return null;
  return value as Record<string, unknown>;
}

/** 修饰键数组 → `Ctrl+Shift`；空数组 / 缺省返回 null */
function modifiersArg(args: Record<string, unknown>): string | null {
  const raw = args.modifiers;
  if (!Array.isArray(raw)) return null;
  const names: string[] = [];
  for (const item of raw) {
    if (typeof item !== 'string' || item === '') continue;
    names.push(MODIFIER_NAMES[item.toLowerCase()] ?? item);
  }
  return names.length > 0 ? names.join('+') : null;
}

/* ------------------------------------------------------------------ */
/*  动作摘要                                                           */
/* ------------------------------------------------------------------ */

/** 动作名与明细拼成一行摘要：`动作：明细1 · 明细2`（无明细时只有动作名） */
function composeSummary(
  translate: ComputerUseTranslate,
  key: string,
  details: readonly string[],
  params?: Record<string, string | number>,
): string {
  const label = translate(key, params);
  if (details.length === 0) return label;
  return `${label}${translate('tool.computerUse.labelSeparator')}${details.join(DETAIL_SEPARATOR)}`;
}

/** 窗口明细：`窗口 win_1`（与元素 / 坐标并列时加标签，避免不透明 ID 混在一起分不清） */
function windowDetails(args: Record<string, unknown>, translate: ComputerUseTranslate): string[] {
  const id = stringArg(args, 'window');
  return id === null ? [] : [translate('tool.computerUse.window', { id })];
}

/** 元素明细：`元素 el_7` */
function elementDetails(args: Record<string, unknown>, translate: ComputerUseTranslate): string[] {
  const id = stringArg(args, 'element');
  return id === null ? [] : [translate('tool.computerUse.element', { id })];
}

/** 坐标明细：`normalized: true` 的 0–999 千分比用单独文案标注 */
function coordinatesDetails(
  x: number,
  y: number,
  normalized: boolean,
  translate: ComputerUseTranslate,
): string[] {
  return [translate(
    normalized ? 'tool.computerUse.coordsNormalized' : 'tool.computerUse.coords',
    { x, y },
  )];
}

/**
 * 鼠标按键明细。
 *
 * 只在模型真传了 `mouse_button` 时显示：缺省值是 core 的口径（`left`），卡片不猜
 * ——否则 core 改默认值时卡片会跟着说错话。
 */
function buttonDetails(args: Record<string, unknown>, translate: ComputerUseTranslate): string[] {
  const button = stringArg(args, 'mouse_button');
  if (button === null) return [];
  const key = button === 'left'
    ? 'tool.computerUse.mouseLeft'
    : button === 'right'
      ? 'tool.computerUse.mouseRight'
      : button === 'middle'
        ? 'tool.computerUse.mouseMiddle'
        : null;
  return [key === null ? button : translate(key)];
}

/** 修饰键明细：`修饰键 Ctrl+Shift` */
function modifiersDetails(args: Record<string, unknown>, translate: ComputerUseTranslate): string[] {
  const keys = modifiersArg(args);
  return keys === null ? [] : [translate('tool.computerUse.modifiers', { keys })];
}

/** 投递方式明细：`use_system_input` 明传 true / false 时分别标注「系统输入」/「窗口消息」 */
function routeDetails(args: Record<string, unknown>, translate: ComputerUseTranslate): string[] {
  const route = booleanArg(args, 'use_system_input');
  if (route === null) return [];
  return [translate(route ? 'tool.computerUse.systemInput' : 'tool.computerUse.windowMessages')];
}

/**
 * 逐工具的动作摘要（FR-013 的口径）。
 *
 * 只显示入参里**真实存在**的字段：缺省值（鼠标左键、默认 2000 节点等）由 core 决定，
 * 卡片不复制一份默认值。未知工具名兜底显示工具名，不猜语义。
 */
function summaryOf(
  tool: string,
  args: Record<string, unknown>,
  translate: ComputerUseTranslate,
): string {
  switch (tool) {
    /* ── 发现 / 能力 ─────────────────────────────────────────── */
    case 'capabilities':
      return composeSummary(translate, 'tool.computerUse.readCapabilities', []);
    case 'list_apps':
      return composeSummary(translate, 'tool.computerUse.listApps', []);
    case 'find_apps': {
      const query = stringArg(args, 'query');
      // `query` 空串 / null 在 FR-003 里表示「列出全部发现结果」
      return composeSummary(translate, 'tool.computerUse.findApps', [
        query === null ? translate('tool.computerUse.allApps') : query,
      ]);
    }
    case 'get_app': {
      const selector = stringArg(args, 'selector');
      return composeSummary(translate, 'tool.computerUse.selectApp', selector === null ? [] : [selector]);
    }
    case 'get_windows': {
      const app = stringArg(args, 'app');
      return composeSummary(translate, 'tool.computerUse.listWindows', app === null ? [] : [app]);
    }

    /* ── 窗口生命周期 ────────────────────────────────────────── */
    case 'launch_app': {
      const app = stringArg(args, 'app');
      return composeSummary(translate, 'tool.computerUse.launchApp', app === null ? [] : [app]);
    }
    case 'show_window': {
      const window = stringArg(args, 'window');
      return composeSummary(translate, 'tool.computerUse.showWindow', window === null ? [] : [window]);
    }
    case 'activate_app': {
      const app = stringArg(args, 'app');
      return composeSummary(translate, 'tool.computerUse.activateApp', app === null ? [] : [app]);
    }

    /* ── 内容读取 ────────────────────────────────────────────── */
    case 'get_accessibility_tree': {
      // `show_diff` 决定动作名（读取窗口内容 / 读取窗口变化）；其余选项按 FR-013
      // 作为「附带菜单 / 详情 / 上限参数」列在明细里。
      const details = windowDetails(args, translate);
      if (booleanArg(args, 'include_menus') === true) details.push(translate('tool.computerUse.includeMenus'));
      if (booleanArg(args, 'details') === true) details.push(translate('tool.computerUse.withDetails'));
      const maxElements = numberArg(args, 'max_elements');
      if (maxElements !== null) details.push(translate('tool.computerUse.maxElements', { count: maxElements, s: maxElements === 1 ? '' : 's' }));
      const maxDepth = numberArg(args, 'max_depth');
      if (maxDepth !== null) details.push(translate('tool.computerUse.maxDepth', { count: maxDepth }));
      return composeSummary(
        translate,
        booleanArg(args, 'show_diff') === true
          ? 'tool.computerUse.readTreeDiff'
          : 'tool.computerUse.readTree',
        details,
      );
    }
    case 'screenshot': {
      const window = stringArg(args, 'window');
      return composeSummary(translate, 'tool.computerUse.screenshot', window === null ? [] : [window]);
    }
    case 'list_actions':
      return composeSummary(translate, 'tool.computerUse.listActions', elementDetails(args, translate));
    case 'get_action_schema': {
      const action = stringArg(args, 'action');
      return composeSummary(translate, 'tool.computerUse.actionSchema', action === null ? [] : [action]);
    }

    /* ── 元素与指针 ──────────────────────────────────────────── */
    case 'invoke': {
      // 契约里 `invoke` 只带 `element`（调用元素默认动作）；模型多传了 `action` 时
      // 照实显示它，不假装那是默认动作。
      const action = stringArg(args, 'action');
      const details = elementDetails(args, translate);
      return action === null
        ? composeSummary(translate, 'tool.computerUse.invokeDefault', details)
        : composeSummary(translate, 'tool.computerUse.invokeAction', details, { action });
    }
    case 'perform_action': {
      const details: string[] = [];
      const action = stringArg(args, 'action');
      if (action !== null) details.push(action);
      details.push(...elementDetails(args, translate));
      return composeSummary(translate, 'tool.computerUse.performAction', details);
    }
    case 'set_value':
      return composeSummary(translate, 'tool.computerUse.setValue', elementDetails(args, translate));
    case 'select_text': {
      const details: string[] = [];
      const text = stringArg(args, 'text');
      if (text !== null) {
        details.push(translate('tool.computerUse.quoted', { text: formatTextPreview(text, translate) }));
      }
      details.push(...elementDetails(args, translate));
      return composeSummary(translate, 'tool.computerUse.selectText', details);
    }
    case 'click': {
      const details: string[] = [];
      const element = stringArg(args, 'element');
      const x = numberArg(args, 'x');
      const y = numberArg(args, 'y');
      const normalized = booleanArg(args, 'normalized') === true;
      // 元素与坐标互斥（FR-002）；两者都有时按元素显示，不让摘要出现两个目标
      if (element !== null) details.push(...elementDetails(args, translate));
      else if (x !== null && y !== null) details.push(...coordinatesDetails(x, y, normalized, translate));
      details.push(...windowDetails(args, translate));
      details.push(...buttonDetails(args, translate));
      const clickCount = numberArg(args, 'click_count');
      if (clickCount !== null) {
        details.push(translate('tool.computerUse.clickCount', { count: clickCount, s: clickCount === 1 ? '' : 's' }));
      }
      details.push(...modifiersDetails(args, translate));
      const holdMs = numberArg(args, 'hold_ms');
      if (holdMs !== null && holdMs > 0) details.push(translate('tool.computerUse.holdMs', { ms: holdMs }));
      details.push(...routeDetails(args, translate));
      return composeSummary(translate, 'tool.computerUse.click', details);
    }
    case 'mouse_move': {
      const details: string[] = [];
      const element = stringArg(args, 'element');
      const x = numberArg(args, 'x');
      const y = numberArg(args, 'y');
      const normalized = booleanArg(args, 'normalized') === true;
      const move = recordArg(args, 'move_by');
      const dx = move === null ? null : numberArg(move, 'dx');
      const dy = move === null ? null : numberArg(move, 'dy');
      if (element !== null) details.push(...elementDetails(args, translate));
      else if (x !== null && y !== null) details.push(...coordinatesDetails(x, y, normalized, translate));
      else if (dx !== null && dy !== null) details.push(translate('tool.computerUse.moveBy', { dx, dy }));
      details.push(...windowDetails(args, translate));
      details.push(...routeDetails(args, translate));
      return composeSummary(translate, 'tool.computerUse.mouseMove', details);
    }
    case 'toggle_mouse': {
      const direction = stringArg(args, 'direction');
      const key = direction === 'down'
        ? 'tool.computerUse.mouseDown'
        : direction === 'up'
          ? 'tool.computerUse.mouseUp'
          : 'tool.computerUse.toggleMouse';
      const details = [
        ...buttonDetails(args, translate),
        ...windowDetails(args, translate),
        ...routeDetails(args, translate),
      ];
      return composeSummary(translate, key, details);
    }
    case 'drag': {
      const details: string[] = [];
      const from = recordArg(args, 'from');
      const to = recordArg(args, 'to');
      const normalized = booleanArg(args, 'normalized') === true;
      const fromX = from === null ? null : numberArg(from, 'x');
      const fromY = from === null ? null : numberArg(from, 'y');
      const toX = to === null ? null : numberArg(to, 'x');
      const toY = to === null ? null : numberArg(to, 'y');
      if (fromX !== null && fromY !== null && toX !== null && toY !== null) {
        details.push(translate(
          normalized ? 'tool.computerUse.dragPathNormalized' : 'tool.computerUse.dragPath',
          { fromX, fromY, toX, toY },
        ));
      }
      details.push(...windowDetails(args, translate));
      details.push(...buttonDetails(args, translate));
      details.push(...modifiersDetails(args, translate));
      details.push(...routeDetails(args, translate));
      return composeSummary(translate, 'tool.computerUse.drag', details);
    }
    case 'scroll': {
      const details: string[] = [];
      const x = numberArg(args, 'x');
      const y = numberArg(args, 'y');
      const normalized = booleanArg(args, 'normalized') === true;
      if (x !== null && y !== null) details.push(...coordinatesDetails(x, y, normalized, translate));
      const deltaX = numberArg(args, 'delta_lines_x');
      const deltaY = numberArg(args, 'delta_lines_y');
      if (deltaX !== null || deltaY !== null) {
        details.push(translate('tool.computerUse.scrollDelta', { x: deltaX ?? 0, y: deltaY ?? 0 }));
      }
      details.push(...windowDetails(args, translate));
      return composeSummary(translate, 'tool.computerUse.scroll', details);
    }

    /* ── 键盘与等待 ──────────────────────────────────────────── */
    case 'type_text': {
      const details: string[] = [];
      const text = stringArg(args, 'text');
      if (text !== null) details.push(formatTextPreview(text, translate));
      details.push(...windowDetails(args, translate));
      return composeSummary(translate, 'tool.computerUse.typeText', details);
    }
    case 'paste': {
      const details: string[] = [];
      const text = stringArg(args, 'text');
      if (text !== null) details.push(formatTextPreview(text, translate));
      details.push(...windowDetails(args, translate));
      return composeSummary(translate, 'tool.computerUse.paste', details);
    }
    case 'press_key': {
      const details: string[] = [];
      const key = stringArg(args, 'key');
      // 修饰键与键名合起来是「一次按键」：`Ctrl+Shift+a`（修饰键在前，与系统提示词同序）
      const combination = [modifiersArg(args), key].filter((part): part is string => part !== null).join('+');
      if (combination !== '') details.push(combination);
      details.push(...windowDetails(args, translate));
      details.push(...routeDetails(args, translate));
      return composeSummary(translate, 'tool.computerUse.pressKey', details);
    }
    case 'send_key_event': {
      const direction = stringArg(args, 'direction');
      const key = direction === 'down'
        ? 'tool.computerUse.keyDown'
        : direction === 'up'
          ? 'tool.computerUse.keyUp'
          : 'tool.computerUse.keyEvent';
      const details: string[] = [];
      const name = stringArg(args, 'key');
      if (name !== null) details.push(name);
      details.push(...windowDetails(args, translate));
      details.push(...routeDetails(args, translate));
      return composeSummary(translate, key, details);
    }
    case 'wait': {
      const ms = numberArg(args, 'ms');
      return ms === null
        ? translate('tool.computerUse.wait')
        : translate('tool.computerUse.waitMs', { ms });
    }

    /* ── 未知工具 ────────────────────────────────────────────── */
    default:
      return composeSummary(translate, 'tool.computerUse.unknownTool', [tool]);
  }
}

/* ------------------------------------------------------------------ */
/*  卡片模型                                                           */
/* ------------------------------------------------------------------ */

/** 工具卡片的显示模型（组件只渲染，不再派生） */
export interface ComputerUseCardModel {
  /** `mcp__computer-use__` 之后的工具名；不属于该服务器时为 null */
  tool: string | null;
  /** 动作摘要（已本地化的单行文本） */
  summary: string;
  /** 结果原文（`[MCP error] ` 前缀与错误内容原样保留）；没有结果时为 null */
  output: string | null;
  /** 按错误态展示：`status === 'fail'`（取消 / 转发失败）或 MCP `isError: true` 的前缀 */
  isError: boolean;
  /** 结果是图片占位（`[Image]`，不携带 base64；与既有图片工具结果同口径） */
  isImage: boolean;
}

/**
 * 由卡片入参派生整个显示模型。
 *
 * `status` 取 `fail` 代表工具执行失败或被取消（`src/host/ui/toolHandler.ts` 把 core 的
 * `error` 映成 `fail`）；MCP 服务器自己报的 `isError: true` 走的是成功通道，只体现为
 * 文本前缀 `[MCP error] `，因此错误态两个来源都要判。
 */
export function buildComputerUseCardModel(
  toolName: string,
  args: Record<string, unknown>,
  status: ComputerUseCardStatus,
  output: string | undefined,
  translate: ComputerUseTranslate,
): ComputerUseCardModel {
  const tool = computerUseToolOf(toolName);
  const text = typeof output === 'string' && output !== '' ? output : null;
  const isError = status === 'fail' || (text !== null && text.startsWith(MCP_ERROR_PREFIX));
  return {
    tool,
    // 非该服务器的工具名理论上不会走到这里（卡片路由只把前缀命中的名字交过来）；
    // 真走到时按未知工具兜底显示名字，不抛错把整棵消息树打崩。
    summary: summaryOf(tool ?? toolName, args, translate),
    output: text,
    isError,
    isImage: text === IMAGE_OUTPUT_PLACEHOLDER,
  };
}
