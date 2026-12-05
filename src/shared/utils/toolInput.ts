/**
 * 工具入参归一化工具
 *
 * 背景：LLM / Provider 偶尔会把 tool_use 的整个 input 再 JSON.stringify 一次
 * （double-encode），例如 AskUserQuestion 的入参变成字符串：
 *   "{\"question\": \"...\", \"choices\": [...]}"
 * 而不是对象：
 *   { question: "...", choices: [...] }
 *
 * 这类数据一旦落盘，恢复历史对话时会被当作对象使用（对其写入 contextBefore
 * 等字段），在严格模式下会抛
 *   TypeError: Cannot create property 'xxx' on string '...'
 * 因此统一在这里做「解包 + 保证对象」处理，供执行层、LLM 适配层与 UI 层复用。
 */

/**
 * 循环解包可能被多层 JSON 编码的字符串（最多 3 层）。
 *
 * 返回值可能是任意 JSON 类型；只有最终解出对象 / 数组时才认为有意义，
 * 调用方需自行判断（避免把 "123" 这类普通字符串误改语义）。
 */
function unwrapJsonString(input: unknown): unknown {
  let current: unknown = input;
  for (let i = 0; i < 3; i++) {
    if (typeof current !== 'string') break;
    const trimmed = current.trim();
    if (!trimmed) break;
    try {
      const parsed = JSON.parse(trimmed);
      if (parsed === current) break;
      current = parsed;
    } catch {
      break;
    }
  }
  return current;
}

/**
 * 解包 tool_use.input：字符串 → 对象 / 数组。
 * 仅当最终得到对象 / 数组时才替换，否则原样返回，避免误改普通字符串。
 */
function unwrapToolInput(input: unknown): unknown {
  const unwrapped = unwrapJsonString(input);
  return unwrapped && typeof unwrapped === 'object' ? unwrapped : input;
}

/**
 * 将任意 tool_use.input 归一化成「可安全读写属性的对象」：
 * - 对象：原样返回
 * - JSON 字符串（含 double-encode）：解包后返回对象
 * - 其他（数字 / 布尔 / 非法字符串）：返回空对象
 */
export function normalizeToolInput(input: unknown): Record<string, unknown> {
  const unwrapped = unwrapToolInput(input);
  if (unwrapped && typeof unwrapped === 'object' && !Array.isArray(unwrapped)) {
    return unwrapped as Record<string, unknown>;
  }
  return {};
}

