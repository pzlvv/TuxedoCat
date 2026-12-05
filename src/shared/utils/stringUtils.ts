/**
 * 字符串工具函数。
 *
 * 本文件是**零 Node 类型**的纯字符串工具：`src/webview/` 会经
 * `src/shared/utils/contentBlocks.ts` 用到同文件的 `surrogateSafeHeadEnd`，
 * 而 webview 的 tsconfig（`tsconfig.webview.json`）不带 node 类型。
 */

// ==================== 代理对（surrogate pair）安全 ====================

/**
 * 背景（真实事故）：
 *   `String.prototype.slice` / `substring` 按 **UTF-16 code unit** 截断，可以在
 *   代理对中间切开，留下一个**孤立代理项**（lone surrogate，如 `\uDE00`）。
 *   `JSON.stringify` 会把它序列化成 `"\ude00"`——语法上是合法 JSON，但语义上是
 *   非法 Unicode。严格解析器（如 Rust 的 serde_json）直接报错，宽松解析器会替换成
 *   U+FFFD；LLM 网关因此返回 `400 Bad Request`。
 *
 *   事故现场：一段以 emoji 结尾的 Bash 输出落盘后，「前 2K + 后 2K」预览的尾部
 *   切在 `😀`（`D83D DE00`）的代理对中间，坏掉的 tool_result 进入对话历史后，
 *   该会话**每一轮**请求都带着这个 `\ude00`，全部 400。
 *
 *   因此：凡是按长度截断字符串的地方，都必须用下面这组工具，不要裸用
 *   `slice` / `substring`。
 */

/** 是否为高位代理项（U+D800–U+DBFF） */
function isHighSurrogate(code: number): boolean {
  return code >= 0xd800 && code <= 0xdbff;
}

/** 是否为低位代理项（U+DC00–U+DFFF） */
function isLowSurrogate(code: number): boolean {
  return code >= 0xdc00 && code <= 0xdfff;
}

/** 是否为任意代理项 code unit */
function isSurrogate(code: number): boolean {
  return code >= 0xd800 && code <= 0xdfff;
}

/**
 * 字符串里是否存在孤立代理项（合法代理对不算）。
 *
 * 用 `charCodeAt` 扫一遍即可：高位代理后面不是低位代理 → 孤立；
 * 低位代理只要没被前面的高位代理「吃掉」→ 孤立。
 */
export function hasLoneSurrogate(text: string): boolean {
  for (let i = 0; i < text.length; i++) {
    const code = text.charCodeAt(i);
    if (!isSurrogate(code)) continue;
    if (isHighSurrogate(code) && isLowSurrogate(text.charCodeAt(i + 1))) {
      i++; // 合法代理对，跳过低位
      continue;
    }
    return true;
  }
  return false;
}

/**
 * 头部截断的结束下标：`text.slice(0, end)` 的结果不超过 `limit` 个 code unit，
 * 且不会切开代理对（必要时少取 1 个 code unit）。
 */
export function surrogateSafeHeadEnd(text: string, limit: number): number {
  if (limit <= 0) return 0;
  if (limit >= text.length) return text.length;
  // `limit` 落在低位代理上 → 说明 `limit - 1` 是配对的另一半，丢掉它
  return isHighSurrogate(text.charCodeAt(limit - 1)) ? limit - 1 : limit;
}

/**
 * 修复 JSON 文本里的孤立代理项转义（`\ude00` → U+FFFD），与 Core 侧
 * `util::sanitize_json_surrogates` 行为一致。
 *
 * 两处细节：
 * - **字面量** `\ude00` 文本不能被误改：它在 JSON 里是 `\\ude00`，此时 `\u` 前面
 *   有奇数个反斜杠（那个反斜杠自身被转义了）；只有前面有偶数个反斜杠才是真转义。
 * - 合法代理对转义（`\ud83d\ude00`）原样保留。`JSON.stringify` 其实从不把合法
 *   代理对写成转义（会直接输出字符），这里兼容只是为了和 Core 侧口径一致。
 */
function repairLoneSurrogatesInJson(json: string): string {
  let escapeStart = json.indexOf('\\u');
  if (escapeStart === -1) return json;

  const HEX4 = /^[0-9a-fA-F]{4}$/;
  const codeAt = (start: number): number | null => {
    const hex = json.slice(start, start + 4);
    return HEX4.test(hex) ? Number.parseInt(hex, 16) : null;
  };

  let out = '';
  let copiedTo = 0;
  while (escapeStart !== -1) {
    // `indexOf` 命中的是「反斜杠串的最后一个反斜杠 + u」。前面连续的反斜杠有
    // 偶数个时，这个反斜杠才是转义起点（奇数个说明它自己被转义了，是字面量）。
    let precedingBackslashes = 0;
    for (let i = escapeStart - 1; i >= 0 && json.charCodeAt(i) === 0x5c; i--) {
      precedingBackslashes++;
    }

    const escapeEnd = escapeStart + 6; // `\uXXXX`
    let searchFrom = escapeStart + 2;
    const code = precedingBackslashes % 2 === 0 ? codeAt(escapeStart + 2) : null;
    if (code !== null) {
      const lowCode = json.startsWith('\\u', escapeEnd) ? codeAt(escapeEnd + 2) : null;
      if (isHighSurrogate(code) && lowCode !== null && isLowSurrogate(lowCode)) {
        searchFrom = escapeEnd + 2; // 合法代理对：整对跳过
      } else if (isSurrogate(code)) {
        out += json.slice(copiedTo, escapeStart) + '\uFFFD';
        copiedTo = escapeEnd;
        searchFrom = escapeEnd;
      }
    }
    escapeStart = json.indexOf('\\u', searchFrom);
  }

  return copiedTo === 0 ? json : out + json.slice(copiedTo);
}

/**
 * 序列化 JSON，并保证输出里没有非法 Unicode 转义。
 *
 * 所有「会发给 LLM 或 Core 的 JSON」都应该走这里：即使某处历史数据已经被
 * 老版本的截断逻辑写坏了，也不会再把整轮请求带崩。
 */
export function stringifyJsonSafe(value: unknown): string {
  const json = JSON.stringify(value);
  if (json === undefined) return 'null';
  return repairLoneSurrogatesInJson(json);
}
