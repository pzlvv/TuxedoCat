//! 消息组装：LLM 消息、工具入参归一与提醒文本的拼装。
//!
//! 由 `src/engine.rs` 声明为子模块；父模块与兄弟模块的条目经 `use super::…` 引入。

use std::sync::{Arc, Mutex};

use serde_json::{json, Map, Value};

use crate::history;
use crate::util;

use super::*;

// ==================== 消息组装 ====================

/// 循环解包可能被多层 JSON 编码的字符串（对齐 `utils/toolInput.ts` 的
/// `unwrapJsonString`：最多 3 层，解析结果与当前值相同则停止）。
pub(crate) fn unwrap_json_string(value: Value) -> Value {
    let mut current = value;
    for _ in 0..3 {
        let Value::String(text) = &current else {
            break;
        };
        let trimmed = crate::util::js_trim(text);
        if trimmed.is_empty() {
            break;
        }
        match serde_json::from_str::<Value>(trimmed) {
            Ok(parsed) => {
                if parsed == current {
                    break;
                }
                current = parsed;
            }
            Err(_) => break,
        }
    }
    current
}

/// 解包 `tool_use.input`：字符串 → 对象 / 数组；只有最终解出对象 / 数组才替换，
/// 否则原样返回（对齐 `unwrapToolInput`，避免把普通字符串误改语义）。
/// 供 Responses API 适配器复用（`syncContentBlocksFromOutput` 的 `unwrapToolInput`）
pub(crate) fn unwrap_tool_input_for_adapter(value: Value) -> Value {
    unwrap_tool_input(value)
}

pub(crate) fn unwrap_tool_input(value: Value) -> Value {
    let unwrapped = unwrap_json_string(value.clone());
    if unwrapped.is_object() || unwrapped.is_array() {
        unwrapped
    } else {
        value
    }
}

/// 序列化 `tool_use.input` 为「字符串型 arguments」协议（OpenAI Chat Completions /
/// Responses）要求的 JSON 文本，保证输出一定是合法 JSON。
///
/// LLM 生成的工具参数解析失败时，非法 JSON 原文会残留在 `tool_use.input`（string）；
/// 原样发给严格校验 arguments 的服务商会 400，且毒化上下文后此后的每一轮请求都
/// 失败。合法 JSON 字符串原样保留（兼容 double-encode），非法字符串降级为
/// `JSON.stringify` 的字符串字面量。
pub(crate) fn serialize_tool_arguments(input: Option<&Value>) -> String {
    match input {
        None | Some(Value::Null) => "{}".to_string(),
        Some(Value::String(text)) => {
            if serde_json::from_str::<Value>(text).is_ok() {
                text.clone()
            } else {
                serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_string())
            }
        }
        Some(other) => crate::util::js_json_stringify(other),
    }
}

/// 归一化 `tool_use.input` 为对象：
/// 字符串（含 double-encode）解出对象时用解出值，其余非对象一律空对象。
pub(crate) fn normalize_tool_input(value: &Value) -> Value {
    let unwrapped = unwrap_tool_input(value.clone());
    if unwrapped.is_object() {
        unwrapped
    } else {
        json!({})
    }
}

/// 归一化发给 Anthropic 协议的消息：`tool_use.input` 非对象（典型：非法 JSON 参数
/// 解析失败后残留的原文 string）时替换为归一化对象。只复制被改写的块，不动原消息。
pub(crate) fn sanitize_anthropic_messages(messages: &[Value]) -> Vec<Value> {
    messages
        .iter()
        .map(|message| {
            if message.get("role").and_then(Value::as_str) != Some("assistant") {
                return message.clone();
            }
            let Some(Value::Array(blocks)) = message.get("content") else {
                return message.clone();
            };
            let mut changed = false;
            let sanitized: Vec<Value> = blocks
                .iter()
                .map(|block| {
                    if block.get("type").and_then(Value::as_str) != Some("tool_use") {
                        return block.clone();
                    }
                    if matches!(block.get("input"), Some(Value::Object(_))) {
                        return block.clone();
                    }
                    changed = true;
                    let mut map = block.as_object().cloned().unwrap_or_default();
                    map.insert(
                        "input".to_string(),
                        normalize_tool_input(block.get("input").unwrap_or(&Value::Null)),
                    );
                    Value::Object(map)
                })
                .collect();
            if changed {
                let mut map = message.as_object().cloned().unwrap_or_default();
                map.insert("content".to_string(), Value::Array(sanitized));
                Value::Object(map)
            } else {
                message.clone()
            }
        })
        .collect()
}

/// JS `\w`（正则）：ASCII 字母 / 数字 / 下划线。
pub(crate) fn is_word_char(character: char) -> bool {
    character.is_ascii_alphanumeric() || character == '_'
}

/// JS 正则 `[a-zA-Z_]`：标识符首字符。
pub(crate) fn is_ident_start(character: char) -> bool {
    character.is_ascii_alphabetic() || character == '_'
}

/// JS 正则 `\b`：位置 `index` 处是否为单词边界（前后「是否单词字符」不同）。
pub(crate) fn is_word_boundary(characters: &[char], index: usize) -> bool {
    let before = index
        .checked_sub(1)
        .and_then(|position| characters.get(position))
        .map(|character| is_word_char(*character))
        .unwrap_or(false);
    let after = characters
        .get(index)
        .map(|character| is_word_char(*character))
        .unwrap_or(false);
    before != after
}

/// 在 `characters[start]` 处尝试匹配 `(['"])?\b?([a-zA-Z_]\w*)\b?(['"])?\s*:`，
/// 命中返回 `(冒号之后的下标, key)`。
///
/// `require_word_boundary` 对应两个 JS 正则的唯一差异：数组分支的 key 补引号带 `\b`
/// （`(['"])?\b([a-zA-Z_]\w*)\b(['"])?\s*:`），对象分支不带
/// （`(['"])?([a-zA-Z_]\w*)(['"])?\s*:`）。
pub(crate) fn match_quoted_key(
    characters: &[char],
    start: usize,
    require_word_boundary: bool,
) -> Option<(usize, String)> {
    let mut index = start;
    if matches!(characters.get(index), Some('\'') | Some('"')) {
        index += 1;
    }
    if require_word_boundary && !is_word_boundary(characters, index) {
        return None;
    }
    if !characters
        .get(index)
        .map(|value| is_ident_start(*value))
        .unwrap_or(false)
    {
        return None;
    }
    let key_start = index;
    while index < characters.len() && is_word_char(characters[index]) {
        index += 1;
    }
    let key: String = characters[key_start..index].iter().collect();
    if require_word_boundary && !is_word_boundary(characters, index) {
        return None;
    }
    if matches!(characters.get(index), Some('\'') | Some('"')) {
        index += 1;
    }
    while index < characters.len() && crate::util::is_js_whitespace(characters[index]) {
        index += 1;
    }
    if characters.get(index) != Some(&':') {
        return None;
    }
    Some((index + 1, key))
}

/// JS `str.replace(/(['"])?\b?([a-zA-Z_]\w*)\b?(['"])?\s*:/g, '"$2":')`：
/// 给对象的裸 key 补双引号（顺带吃掉 key 两侧的引号与冒号前的空白）。
pub(crate) fn quote_object_keys(text: &str, require_word_boundary: bool) -> String {
    let characters: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut index = 0usize;
    while index < characters.len() {
        match match_quoted_key(&characters, index, require_word_boundary) {
            Some((end, key)) => {
                out.push('"');
                out.push_str(&key);
                out.push_str("\":");
                index = end;
            }
            None => {
                out.push(characters[index]);
                index += 1;
            }
        }
    }
    out
}

/// JS `str.trim().replace(/^["']|["']$/g, '')`：去首尾空白，再去掉最外层的一对引号。
pub(crate) fn strip_quotes(text: &str) -> String {
    let characters: Vec<char> = crate::util::js_trim(text).chars().collect();
    let mut start = 0usize;
    let mut end = characters.len();
    if matches!(characters.first(), Some('\'') | Some('"')) {
        start += 1;
    }
    if end > start && matches!(characters.get(end - 1), Some('\'') | Some('"')) {
        end -= 1;
    }
    characters[start..end].iter().collect()
}

/// JS `String.prototype.split(/:(.+)/s)`：在第一个冒号处切开并保留冒号后的整段；
/// 冒号后没有字符时（`(.+)` 至少匹配 1 个）不切分。
pub(crate) fn split_capture_colon(text: &str) -> Vec<String> {
    if let Some(position) = text.find(':') {
        let rest = &text[position + ':'.len_utf8()..];
        if !rest.is_empty() {
            return vec![text[..position].to_string(), rest.to_string()];
        }
    }
    vec![text.to_string()]
}

/// JS `splitByComma`：按逗号切分，忽略引号内与括号内的逗号；
/// 逗号处**无条件**压入（可能是空串），结尾只有非空残余才压入。
pub(crate) fn split_by_comma(text: &str) -> Vec<String> {
    let characters: Vec<char> = text.chars().collect();
    let mut result: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut in_quote = false;
    let mut quote_char = '\0';
    let mut depth: i64 = 0;
    for (index, character) in characters.iter().enumerate() {
        if *character == '"' || *character == '\'' {
            if !in_quote {
                in_quote = true;
                quote_char = *character;
                current.push(*character);
            } else if *character == quote_char && (index == 0 || characters[index - 1] != '\\') {
                in_quote = false;
                current.push(*character);
            } else {
                current.push(*character);
            }
        } else if *character == '{' || *character == '[' {
            depth += 1;
            current.push(*character);
        } else if *character == '}' || *character == ']' {
            depth -= 1;
            current.push(*character);
        } else if *character == ',' && !in_quote && depth == 0 {
            result.push(crate::util::js_trim(&current).to_string());
            current.clear();
        } else {
            current.push(*character);
        }
    }
    let tail = crate::util::js_trim(&current);
    if !tail.is_empty() {
        result.push(tail.to_string());
    }
    result
}

/// JS `/^\s*['"]?\w+['"]?\s*:/`：判断一项是否形如 `key: ...`。
pub(crate) fn is_key_value_item(item: &str) -> bool {
    let characters: Vec<char> = item.chars().collect();
    let mut index = 0usize;
    while index < characters.len() && crate::util::is_js_whitespace(characters[index]) {
        index += 1;
    }
    if matches!(characters.get(index), Some('\'') | Some('"')) {
        index += 1;
    }
    let start = index;
    while index < characters.len() && is_word_char(characters[index]) {
        index += 1;
    }
    if index == start {
        return false;
    }
    if matches!(characters.get(index), Some('\'') | Some('"')) {
        index += 1;
    }
    while index < characters.len() && crate::util::is_js_whitespace(characters[index]) {
        index += 1;
    }
    characters.get(index) == Some(&':')
}

/// 字段级修复（对齐 `RunTools.tryFixStringValue`）：
/// 1. 是合法 JSON 且解出对象 / 数组 → 直接用解出的值；
/// 2. 形似数组 / 对象但 JSON 畸形 → 补引号 / 单引号转双引号 / 按逗号拆分抢救；
/// 3. 其余情况原样返回。
pub(crate) fn try_fix_string_value(value: &Value) -> Value {
    let Value::String(text) = value else {
        return value.clone();
    };

    // 标准情况：字符串被额外序列化了一层
    if let Ok(parsed) = serde_json::from_str::<Value>(text) {
        if parsed.is_array() || parsed.is_object() {
            return parsed;
        }
        // 解析后仍是基本类型（string / number），说明它本身就是普通字符串
        return value.clone();
    }

    let trimmed = crate::util::js_trim(text);
    let characters: Vec<char> = trimmed.chars().collect();

    // 情况 1：看起来像数组但不是合法 JSON（key 缺引号 / 单引号 / 逗号分隔的裸串）
    if characters.first() == Some(&'[') && characters.last() == Some(&']') {
        // 先补 key 引号并转换单引号，尝试修成合法 JSON
        let fixed = quote_object_keys(trimmed, true).replace('\'', "\"");
        if let Ok(parsed) = serde_json::from_str::<Value>(&fixed) {
            if parsed.is_array() {
                return parsed;
            }
        }

        // 取出方括号内容，按逗号拆分
        let inner: String = characters
            .iter()
            .skip(1)
            .take(characters.len().saturating_sub(2))
            .collect();
        let inner = crate::util::js_trim(&inner);
        if !inner.is_empty() {
            let items = split_by_comma(inner);
            if !items.is_empty() {
                // 所有项都是 `key: value` 格式 → 转成对象数组
                if items.iter().all(|item| is_key_value_item(item)) {
                    let mapped: Vec<Value> = items
                        .iter()
                        .map(|item| {
                            let cleaned = strip_quotes(crate::util::js_trim(item));
                            // 对齐 JS：`cleaned.split(/:(.+)/s).map(s => s.trim().replace(/^["']|["']$/g, ''))`
                            let parts: Vec<String> = split_capture_colon(&cleaned)
                                .iter()
                                .map(|part| strip_quotes(part))
                                .collect();
                            if parts.len() >= 2 {
                                let mut object = Map::new();
                                object.insert(parts[0].clone(), Value::String(parts[1].clone()));
                                Value::Object(object)
                            } else {
                                Value::String(cleaned)
                            }
                        })
                        .collect();
                    return Value::Array(mapped);
                }
                // 否则当成字符串数组
                return Value::Array(
                    items
                        .iter()
                        .map(|item| Value::String(strip_quotes(crate::util::js_trim(item))))
                        .collect(),
                );
            }
        }
        return value.clone();
    }

    // 情况 2：看起来像对象但不是合法 JSON（例如 key 没加引号）
    if characters.first() == Some(&'{') && characters.last() == Some(&'}') {
        let fixed = quote_object_keys(trimmed, false);
        if let Ok(parsed) = serde_json::from_str::<Value>(&fixed) {
            return parsed;
        }
        return value.clone();
    }

    value.clone()
}

/// 字段级入参修复（对齐 `RunTools.fixToolInput`）：解包 double-encode 的入参，
/// 并抢救字段值里畸形的 JSON 字符串。返回 `None` 表示无需修复。
pub(crate) fn fix_tool_input(input: &Value) -> Option<Value> {
    match input {
        // 顶层是 JSON 字符串：解包成对象 / 数组（`tryParseJsonString` = `unwrapToolInput`）
        Value::String(_) => {
            let unwrapped = unwrap_tool_input(input.clone());
            if unwrapped.is_object() || unwrapped.is_array() {
                Some(unwrapped)
            } else {
                None
            }
        }
        // `Object.entries` 对数组会展开成下标键：命中修复时返回对象（对齐 JS）
        Value::Array(items) => {
            let mut fixed = Map::new();
            let mut changed = false;
            for (index, value) in items.iter().enumerate() {
                let next = try_fix_string_value(value);
                if &next != value {
                    changed = true;
                }
                fixed.insert(index.to_string(), next);
            }
            if changed {
                Some(Value::Object(fixed))
            } else {
                None
            }
        }
        Value::Object(object) => {
            let mut fixed = Map::new();
            let mut changed = false;
            for (key, value) in object {
                let next = try_fix_string_value(value);
                if &next != value {
                    changed = true;
                }
                fixed.insert(key.clone(), next);
            }
            if changed {
                Some(Value::Object(fixed))
            } else {
                None
            }
        }
        _ => None,
    }
}

pub(crate) fn tool_use_block(
    id: &str,
    name: &str,
    json_text: &str,
    initial_input: &Value,
) -> Value {
    // 有 `input_json_delta` 时解析累积 JSON，
    // 解析失败或没有增量时保留 `content_block_start` 的初始 input。
    let input = if json_text.is_empty() {
        initial_input.clone()
    } else {
        match serde_json::from_str::<Value>(json_text) {
            Ok(parsed) => {
                // Provider 偶尔把整个入参再 JSON.stringify 一次（double-encode），
                // LLM 适配层统一用 `unwrapToolInput` 解包。
                unwrap_tool_input(parsed)
            }
            Err(_) => initial_input.clone(),
        }
    };
    json!({ "type": "tool_use", "id": id, "name": name, "input": input })
}

pub(crate) fn build_user_message(payload: &Value) -> Value {
    let content = payload
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let uuid = payload
        .get("uuid")
        .and_then(Value::as_str)
        .map(|value| value.to_string())
        .unwrap_or_else(|| util::unique_id("user"));
    let mut message = Map::new();
    message.insert("type".to_string(), json!("user"));
    message.insert(
        "message".to_string(),
        json!({ "role": "user", "content": content }),
    );
    message.insert("uuid".to_string(), json!(uuid));
    message.insert("timestamp".to_string(), json!(util::now_millis()));
    message.insert("_userInitiated".to_string(), json!(true));
    // 命令消息由宿主延迟回显（`deferEcho`）：真正进入上下文时由
    // `emit_user_message_to_ui` 补发用户气泡；内置命令就地执行、该消息被丢弃，
    // 因此不会补发。标记只服务这一次补发，落盘前必须摘掉。
    if payload.get("deferEcho").and_then(Value::as_bool) == Some(true) {
        message.insert("_needsUINotification".to_string(), json!(true));
    }

    // filePath / selectedLines 都按 JS 真值判定：
    // 空串 filePath 不落盘（也不进 `_meta`）。
    let file_path_value = payload.get("filePath");
    let file_path = file_path_value
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty());
    let selected_lines = payload
        .get("fileSelectedLines")
        .filter(|value| !value.is_null());
    if history::js_truthy(file_path_value) {
        if let Some(value) = file_path_value {
            message.insert("filePath".to_string(), value.clone());
        }
    }
    if history::js_truthy(selected_lines) {
        if let Some(value) = selected_lines {
            message.insert("fileSelectedLines".to_string(), value.clone());
        }
    }
    // fileHidden 只在 true 时落盘
    if payload.get("fileHidden").and_then(Value::as_bool) == Some(true) {
        message.insert("fileHidden".to_string(), json!(true));
    }

    // 落盘格式：文件信息同时写入顶层字段与 `_meta`（含展示用的 `param`），
    // 保证历史加载 / 压缩能还原文件标签。
    let mut persist_meta = Map::new();
    if let Some(path) = file_path {
        let file_name = path.rsplit(['/', '\\']).next().unwrap_or(path);
        let range = selected_lines
            .and_then(|lines| {
                let start = lines.get("start").and_then(Value::as_u64)?;
                let end = lines.get("end").and_then(Value::as_u64);
                Some(match end {
                    Some(end) if end != start => format!(":{start}~{end}"),
                    _ => format!(":{start}"),
                })
            })
            .unwrap_or_default();
        persist_meta.insert("filePath".to_string(), json!(path));
        persist_meta.insert("param".to_string(), json!(format!("{file_name}{range}")));
    }
    if let Some(lines) = selected_lines {
        persist_meta.insert("fileSelectedLines".to_string(), lines.clone());
    }
    if !persist_meta.is_empty() {
        message.insert("_meta".to_string(), Value::Object(persist_meta));
    }

    if let Some(images) = payload.get("images").and_then(Value::as_array) {
        let blocks: Vec<Value> = images
            .iter()
            .filter_map(|image| {
                // images 按真值过滤（`img && img.dataUrl`）：
                // 空串 dataUrl 是假值，直接丢弃（否则会产出一个空的 image block 被 API 拒绝）。
                let data_url = image
                    .get("dataUrl")
                    .and_then(Value::as_str)
                    .filter(|value| !value.is_empty())?;
                let (url_media_type, data) = split_data_url(data_url);
                // 显式 mediaType 优先于 dataUrl 前缀
                let media_type = image
                    .get("mediaType")
                    .and_then(Value::as_str)
                    .unwrap_or(&url_media_type)
                    .to_string();
                Some(json!({
                    "type": "image",
                    "source": { "type": "base64", "media_type": media_type, "data": data },
                }))
            })
            .collect();
        if !blocks.is_empty() {
            // 文本为空时不插入空 text 块
            let mut content_blocks: Vec<Value> = Vec::new();
            if !content.is_empty() {
                content_blocks.push(json!({ "type": "text", "text": content }));
            }
            content_blocks.extend(blocks);
            message.insert(
                "message".to_string(),
                json!({ "role": "user", "content": content_blocks }),
            );
        }
    }
    Value::Object(message)
}

/// 命令消息真正进入上下文时补发用户气泡。
///
/// 宿主对 `/` 开头的命令消息不做乐观回显（`deferEcho`）：内置命令就地执行、该消息被
/// 丢弃，不会走到这里；Skill 命令进入上下文，由调用方在摘掉 `_needsUINotification`
/// 后调用本函数补发 `message` 事件让气泡出现。普通消息由宿主立即回显、不带该标记，
/// 调用方不会调用本函数。
///
/// 落盘 / 进上下文前调用方必须先摘掉 `_needsUINotification`，避免该 UI 专用标记写进 JSONL。
pub(crate) fn emit_user_message_to_ui(core: &Arc<Core>, session_id: &str, message: &Value) {
    let Some(object) = message.as_object() else {
        return;
    };

    // 文件信息按 `fileHidden` 决定是否展示
    let file_hidden = object.get("fileHidden").and_then(Value::as_bool) == Some(true);
    let file_path = if file_hidden {
        None
    } else {
        object
            .get("filePath")
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    let selected_lines = if file_hidden {
        None
    } else {
        object.get("fileSelectedLines").cloned()
    };

    // 展示用 `param`：`<文件名>:<start>[~<end>]`（对齐 `notifyUserMessageToUI`）
    let param = file_path.as_ref().map(|path| {
        let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
        let Some(lines) = selected_lines.as_ref() else {
            return name.to_string();
        };
        let start = lines.get("start").and_then(Value::as_u64);
        let end = lines.get("end").and_then(Value::as_u64);
        match (start, end) {
            (Some(start), Some(end)) if start != end => format!("{name}:{start}~{end}"),
            (Some(start), _) => format!("{name}:{start}"),
            _ => name.to_string(),
        }
    });

    // content 可能是字符串，也可能是 text / image block 数组
    let content = object.get("message").and_then(|inner| inner.get("content"));
    let (text, images) = crate::replay::extract_user_content(content);

    let mut data = Map::new();
    data.insert("role".to_string(), json!("user"));
    data.insert(
        "messageUuid".to_string(),
        object.get("uuid").cloned().unwrap_or(Value::Null),
    );
    data.insert("content".to_string(), json!(text));
    if !images.is_empty() {
        data.insert("images".to_string(), Value::Array(images));
    }
    if let Some(param) = &param {
        data.insert("param".to_string(), json!(param));
    }
    if let Some(path) = &file_path {
        data.insert("filePath".to_string(), json!(path));
    }
    if let Some(lines) = &selected_lines {
        data.insert("fileSelectedLines".to_string(), lines.clone());
    }
    // `meta` 与宿主乐观回显同形（`{ filePath, param, fileSelectedLines }`）
    let mut meta = Map::new();
    if let Some(path) = &file_path {
        meta.insert("filePath".to_string(), json!(path));
        if let Some(param) = &param {
            meta.insert("param".to_string(), json!(param));
        }
    }
    if let Some(lines) = &selected_lines {
        meta.insert("fileSelectedLines".to_string(), lines.clone());
    }
    if !meta.is_empty() {
        data.insert("meta".to_string(), Value::Object(meta));
    }

    core.emit(json!({
        "type": "message",
        "sessionId": session_id,
        "data": Value::Object(data),
    }));
}

/// 解析 data URL（对齐 `src/core/utils/contentBlocks.ts` 的 `parseDataUrl`）：
/// 只接受 `^data:([^;,]+);base64,(.*)$`（media type 非空且不含 `;`/`,`，
/// 紧跟 `;base64,`）。不匹配时视为纯 base64，media type 兜底 `image/png`。
pub(crate) fn split_data_url(data_url: &str) -> (String, String) {
    if let Some(rest) = data_url.strip_prefix("data:") {
        let mut media_end = 0usize;
        for (index, ch) in rest.char_indices() {
            if ch == ';' || ch == ',' {
                break;
            }
            media_end = index + ch.len_utf8();
        }
        if media_end > 0 && rest[media_end..].starts_with(";base64,") {
            let media_type = rest[..media_end].to_string();
            let data = rest[media_end + ";base64,".len()..].to_string();
            return (media_type, data);
        }
    }
    ("image/png".to_string(), data_url.to_string())
}

pub(crate) fn build_assistant_message(
    text: &str,
    thinking: &str,
    thinking_signature: &str,
    tool_uses: &[Value],
    stop_reason: &str,
    usage: &llm::Usage,
) -> Value {
    let mut blocks: Vec<Value> = Vec::new();
    if !thinking.is_empty() {
        // Anthropic 要求历史 thinking block 原样带回 signature
        if thinking_signature.is_empty() {
            blocks.push(json!({ "type": "thinking", "thinking": thinking }));
        } else {
            blocks.push(json!({
                "type": "thinking",
                "thinking": thinking,
                "signature": thinking_signature,
            }));
        }
    }
    if !text.is_empty() {
        blocks.push(json!({ "type": "text", "text": text }));
    }
    let now = util::now_millis();
    for tool_use in tool_uses {
        let mut block = tool_use.clone();
        // tool_use block 顶层记录 AI 发出调用的时间戳
        if block.get("type").and_then(Value::as_str) == Some("tool_use") {
            let mut meta = block
                .get("_meta")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            meta.insert("toolCallTimestamp".to_string(), json!(now));
            block["_meta"] = Value::Object(meta);
        }
        blocks.push(block);
    }

    let mut message = Map::new();
    message.insert("role".to_string(), json!("assistant"));
    message.insert("content".to_string(), Value::Array(blocks));
    if !stop_reason.is_empty() {
        message.insert("stop_reason".to_string(), json!(stop_reason));
    }
    // usage 恒存在（流结束时有 `{0,0,0,0}` 兜底），因此恒写 usage。
    message.insert("usage".to_string(), usage.message_usage());
    json!({
        "type": "assistant",
        "message": Value::Object(message),
        "uuid": util::unique_id("assistant"),
        "timestamp": now,
    })
}

/// Edit / Write 的 diff 备份落进 tool_use 的 `_meta`（会话 JSONL 的唯一写入点是 Core）。
///
/// 权限判定拿到的 `permResult` 里带 `beforeContent` / `afterContent` 等展示字段
/// （`permission::resolve_tool_permission` 在 ask 与自动放行两条路径上都保留），
/// 这里把它们追加成一条 `tool_use_update` 记录：回滚（`rollback.rs`）与历史恢复
/// 都按同一份记录取值，宿主不再碰会话文件（specs/defects/host-appends-session-jsonl.md）。
///
/// `beforeContent` 为 `null` 表示「文件原本不存在」（Write 新建），必须原样落成
/// JSON `null`——空串是「原有内容为空串」，两者回滚语义不同。
pub(crate) fn record_tool_diff_meta(
    session_id: &str,
    project: &str,
    tool_use_id: &str,
    tool_name: &str,
    perm_result: &Value,
) {
    if tool_name != "Edit" && tool_name != "Write" {
        return;
    }
    let Some(diff) = perm_result.get("beforeContent") else {
        return;
    };
    let mut meta = Map::new();
    meta.insert("beforeContent".to_string(), diff.clone());
    meta.insert(
        "afterContent".to_string(),
        perm_result
            .get("afterContent")
            .filter(|value| !value.is_null())
            .cloned()
            .unwrap_or_else(|| json!("")),
    );
    meta.insert(
        "contextBefore".to_string(),
        perm_result
            .get("contextBefore")
            .cloned()
            .unwrap_or_else(|| json!([])),
    );
    meta.insert(
        "contextAfter".to_string(),
        perm_result
            .get("contextAfter")
            .cloned()
            .unwrap_or_else(|| json!([])),
    );
    for key in ["startLine", "endLine"] {
        if let Some(value) = perm_result.get(key).filter(|value| !value.is_null()) {
            meta.insert(key.to_string(), value.clone());
        }
    }
    // 落盘是同步 I/O：失败只记日志，不影响权限判定与工具执行（铁律 1 的
    // 「设计允许的瞬时状态」——会话文件写不进去时工具本身照样跑）。
    if let Err(err) = history::append_tool_use_update(
        session_id,
        project,
        tool_use_id,
        &json!({ "meta": Value::Object(meta) }),
    ) {
        eprintln!("[engine] record tool diff meta failed: {err}");
    }
}

pub(crate) fn message_text(message: &Value) -> String {
    match message
        .get("message")
        .and_then(|inner| inner.get("content"))
    {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .filter_map(|block| block.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// content block 上「只服务 UI / 内部流程、不参与 LLM 请求」的字段
/// （对齐 `src/core/Query.ts` 的 `NON_LLM_BLOCK_FIELDS`）。
///
/// `_meta` / `_partialJson` 是 UI 历史恢复与流式累积字段；`beforeContent` 等是
/// Edit / Write 的 diff 展示字段，`beforeContent` 可能是**整份文件内容**，
/// 留在请求里会把上下文撑大若干倍。只在请求载荷里剔除，落盘消息保持原样。
pub(crate) const NON_LLM_BLOCK_FIELDS: [&str; 6] = [
    "_meta",
    "_partialJson",
    "beforeContent",
    "afterContent",
    "contextBefore",
    "contextAfter",
];

/// 剔除 block 上的 UI 专用字段；没有可剔除字段时原样返回（对齐 `stripNonLlmBlockFields`）
pub(crate) fn strip_non_llm_block_fields(block: &Value) -> Value {
    let Some(object) = block.as_object() else {
        return block.clone();
    };
    if !NON_LLM_BLOCK_FIELDS
        .iter()
        .any(|key| object.contains_key(*key))
    {
        return block.clone();
    }
    let mut clean = object.clone();
    for key in NON_LLM_BLOCK_FIELDS {
        clean.remove(key);
    }
    Value::Object(clean)
}

/// 内部消息 → API 请求载荷（对齐 `buildRawApiMessages`）。
///
/// - 只保留 `user` / `assistant` 类型；
/// - 字符串 content 且带文件上下文时补 `[Current File: ...]` 前缀；
/// - 数组 content 剔除 block 上的 UI 专用字段。
pub(crate) fn build_raw_api_messages(messages: &[Value]) -> Vec<Value> {
    let mut raw: Vec<Value> = Vec::new();
    for message in messages {
        let kind = message.get("type").and_then(Value::as_str).unwrap_or("");
        if kind != "user" && kind != "assistant" {
            continue;
        }
        let Some(content) = message
            .get("message")
            .and_then(|inner| inner.get("content"))
        else {
            continue;
        };
        let role = if kind == "user" { "user" } else { "assistant" };

        let formatted = match content {
            Value::String(text) => {
                let mut text = text.clone();
                // `filePath` 为**真值**（非空串）才补前缀
                let file_path = message
                    .get("filePath")
                    .and_then(Value::as_str)
                    .filter(|value| !value.is_empty());
                let file_hidden = message.get("fileHidden").and_then(Value::as_bool) == Some(true);
                if kind == "user"
                    && file_path.is_some()
                    && !file_hidden
                    && !text.starts_with("[Current File:")
                {
                    let file_path = file_path.unwrap_or_default();
                    let mut info = format!("[Current File: {file_path}");
                    let selected = message.get("fileSelectedLines");
                    let start = selected
                        .and_then(|value| value.get("start"))
                        .and_then(Value::as_i64)
                        .unwrap_or(0);
                    let end = selected
                        .and_then(|value| value.get("end"))
                        .and_then(Value::as_i64)
                        .unwrap_or(0);
                    if start > 0 && end > 0 {
                        if start == end {
                            info.push_str(&format!(" (line {start})]"));
                        } else {
                            info.push_str(&format!(" (lines {start}-{end})]"));
                        }
                    } else {
                        info.push(']');
                    }
                    text = format!("{info}\n\n{text}");
                }
                Value::String(text)
            }
            Value::Array(blocks) => {
                Value::Array(blocks.iter().map(strip_non_llm_block_fields).collect())
            }
            other => Value::String(util::js_string(other)),
        };

        raw.push(json!({ "role": role, "content": formatted }));
    }
    raw
}

/// 为 content 为数组但缺少 thinking block 的 assistant 消息补空 thinking
/// （对齐 `ensureThinkingBlocks`）。
///
/// 原因：thinking 模式下历史 assistant 消息必须带 `type=thinking` 的 block，
/// 否则「工具执行中途把 thinking 从 off 切成 max」会导致 API 报错
/// `The content[].thinking in the thinking mode must be passed back to the API.`。
/// 因此不管当前是否开启 thinking，统一补一个空 thinking block。
pub(crate) fn ensure_thinking_blocks(messages: &mut [Value]) {
    for message in messages.iter_mut() {
        if message.get("role").and_then(Value::as_str) != Some("assistant") {
            continue;
        }
        let Some(blocks) = message.get_mut("content").and_then(Value::as_array_mut) else {
            continue;
        };
        let has_thinking = blocks
            .iter()
            .any(|block| block.get("type").and_then(Value::as_str) == Some("thinking"));
        if !has_thinking {
            blocks.insert(0, json!({ "type": "thinking", "thinking": "" }));
        }
    }
}

/// 合并连续同角色消息（对齐 `mergeConsecutiveSameRole`）。
///
/// Anthropic 要求严格的 user/assistant 交替：每个 `tool_use` block 必须在紧邻的
/// 下一条消息里有对应的 `tool_result`。不合并时，多条各自带一个 tool_result 的
/// user 消息会违反该要求。
pub(crate) fn merge_consecutive_same_role(raw: Vec<Value>) -> Vec<Value> {
    let mut merged: Vec<Value> = Vec::new();
    for message in raw {
        let role = message.get("role").and_then(Value::as_str).unwrap_or("");
        let same_role = merged
            .last()
            .and_then(|last| last.get("role").and_then(Value::as_str))
            .map(|last_role| last_role == role)
            .unwrap_or(false);
        if !same_role {
            merged.push(message);
            continue;
        }
        let content = message.get("content").cloned().unwrap_or(Value::Null);
        let last = merged.last_mut().expect("merged 非空");
        let previous = last.get("content").cloned().unwrap_or(Value::Null);
        let mut blocks = to_content_blocks(&previous);
        blocks.extend(to_content_blocks(&content));
        last["content"] = Value::Array(blocks);
    }
    merged
}

/// 把字符串 content 包装成 `[{type:"text", text}]`，数组原样返回
/// （对齐 `mergeConsecutiveSameRole` 里对字符串 content 的包装）
pub(crate) fn to_content_blocks(content: &Value) -> Vec<Value> {
    match content {
        Value::Array(blocks) => blocks.clone(),
        Value::String(text) => vec![json!({ "type": "text", "text": text })],
        other => vec![json!({ "type": "text", "text": other.to_string() })],
    }
}

/// 从一行里取出围栏语言（对齐 `collectFenceLanguages` 的正则
/// `(?:^|\n)[ \t]*(?:```|~~~)[ \t]*([A-Za-z0-9_+#-]+)`）：
/// 行首（可带缩进）是 ``` 或 ~~~，其后（可带空格/制表符）是语言标识符。
pub(crate) fn fence_language_of_line(line: &str) -> Option<String> {
    let trimmed = line.trim_start_matches([' ', '\t']);
    let rest = trimmed
        .strip_prefix("```")
        .or_else(|| trimmed.strip_prefix("~~~"))?;
    let rest = rest.trim_start_matches([' ', '\t']);
    let language: String = rest
        .chars()
        .take_while(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '+' | '#' | '-'))
        .collect();
    // 只接受 1..=32 个字符的语言标识符
    if language.is_empty() || language.chars().count() > 32 {
        None
    } else {
        Some(language)
    }
}

/// 扫描一条消息里的围栏代码块语言（去重，保持出现顺序）。
///
/// 对齐 `collectFenceLanguages`：只扫 user / assistant 消息的字符串 content，
/// 数组 content 则看 text / thinking / tool_result 三类 block。
pub(crate) fn collect_fence_languages(message: &Value) -> Vec<String> {
    let kind = message.get("type").and_then(Value::as_str).unwrap_or("");
    if kind != "user" && kind != "assistant" {
        return Vec::new();
    }
    let Some(content) = message
        .get("message")
        .and_then(|inner| inner.get("content"))
    else {
        return Vec::new();
    };

    let mut languages: Vec<String> = Vec::new();
    let mut scan = |text: &str| {
        for line in text.split('\n') {
            if let Some(language) = fence_language_of_line(line) {
                if !languages.contains(&language) {
                    languages.push(language);
                }
            }
        }
    };

    match content {
        Value::String(text) => scan(text),
        Value::Array(blocks) => {
            for block in blocks {
                let block_type = block.get("type").and_then(Value::as_str).unwrap_or("");
                match block_type {
                    "text" => {
                        if let Some(text) = block.get("text").and_then(Value::as_str) {
                            scan(text);
                        }
                    }
                    "thinking" => {
                        if let Some(text) = block.get("thinking").and_then(Value::as_str) {
                            scan(text);
                        }
                    }
                    "tool_result" => {
                        if let Some(text) = block.get("content").and_then(Value::as_str) {
                            scan(text);
                        }
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }
    languages
}

/// 消息落盘后上报「新出现的围栏代码块语言」（对齐 `Conversation.appendMessage`）。
///
/// 只上报 `settings.json` 的 `highlightLanguages` 里尚未记录过的语言，
pub(crate) fn emit_highlight_languages(core: &Arc<Core>, message: &Value) {
    let languages = collect_fence_languages(message);
    if languages.is_empty() {
        return;
    }
    // core 只上报「本条消息用到了哪些语言」，不维护「已记录」集合：`highlightLanguages`
    // 是 UI 专属字段，去重与落盘由宿主的 `highlightLanguagesMutator` 承担，因此同一门
    // 语言可能被重复上报，宿主按幂等处理（`docs/architecture/core-ui-separation.md` 第 4.9 节）。
    core.emit(json!({ "type": "highlightLanguagesUsed", "languages": languages }));
}

/// 本次请求可用的 max output（对齐 `getAvailableOutputTokens` + `Query.ts` 的 min 口径）。
///
///   `available = Math.max(1, Math.min(getMaxOutputTokens(model), contextWindow - current))`
///   `configured = baseModelConfig.maxTokens > 0 ? baseModelConfig.maxTokens : available`
///   `maxTokens  = Math.min(configured, available)`
/// `configured_max_tokens` 是 provider 解析后的 `max_tokens`（已按 `llm.maxTokens` 与
/// 注册表 / 环境变量的输出上限收敛），因此结果等价于
/// `max(1, min(configured_max_tokens, contextWindow - current))`。
pub(crate) fn available_output_tokens(
    context_window: u64,
    configured_max_tokens: u64,
    current_context_tokens: u64,
) -> u32 {
    context_window
        .saturating_sub(current_context_tokens)
        .min(configured_max_tokens)
        .max(1)
        .min(u32::MAX as u64) as u32
}

/// 当前上下文占用的「精确」token 数（对齐 `Query.ts` 的 `exactTokenCount`）。
///
/// 取最近一条带 `usage` 的 assistant 消息的 `input_tokens + output_tokens`
/// （锚点判定见 [`last_usage_anchor`]）；内存里找不到时回退 `meta.json` 的
/// `context.totalContextTokens`（> 0 才算），两者都没有返回 `None`。
pub(crate) fn exact_context_tokens(
    state: &Arc<Mutex<SessionState>>,
    session_id: &str,
    project: &str,
) -> Option<u64> {
    let from_messages = {
        let state = state.lock().unwrap();
        last_usage_anchor(&state.messages).map(|(_, total)| total)
    };
    from_messages.or_else(|| {
        history::load_metadata(session_id, project)
            .and_then(|metadata| {
                metadata
                    .get("context")
                    .and_then(|context| context.get("totalContextTokens"))
                    .and_then(Value::as_u64)
            })
            .filter(|value| *value > 0)
    })
}

/// 最近一条带有效 `usage` 的 assistant 消息：返回（消息下标，`input + output`）。
///
/// 判定口径与 `exact_context_tokens` 一致：`usage.input_tokens > 0` 且
/// `usage.output_tokens` 存在，从后往前找第一条命中的。压缩后保留区消息的 `usage`
/// 被清成 `null`（`compact.rs` 的 `clear_message_usage`），不会误当锚点。
/// 下标同时是「存量 / 增量」分界：该请求已把此前全部消息计入 `input_tokens`。
pub(crate) fn last_usage_anchor(messages: &[Value]) -> Option<(usize, u64)> {
    messages
        .iter()
        .enumerate()
        .rev()
        .find_map(|(index, message)| {
            if message.get("type").and_then(Value::as_str) != Some("assistant") {
                return None;
            }
            let usage = message
                .get("message")
                .and_then(|inner| inner.get("usage"))?;
            let input = usage.get("input_tokens").and_then(Value::as_u64)?;
            if input == 0 {
                return None;
            }
            let output = usage.get("output_tokens").and_then(Value::as_u64)?;
            Some((index, input + output))
        })
}

/// 下一轮请求的上下文占用估算：**存量用模型返回的真实值，只对增量做文本估算**。
///
/// 最近一条带 `usage` 的 assistant 消息（[`last_usage_anchor`]）是上一轮请求的真实
/// token 数：`input_tokens` 已含当轮 system prompt / tools 与此前全部消息（缓存命中
/// 部分在 `llm.rs` 组装 usage 时已合并回 `input_tokens`），`output_tokens` 含本轮
/// 回复——锚点及之前的内容不再重复估算，只对锚点之后新增的消息（tool_result、排队
/// 用户消息等）走 `estimate_request_tokens` 文本估算后累加。长会话里每轮对全部历史
/// 做 JSON 序列化 + 逐字扫描既慢，精度又低于 API 返回值。
///
/// 内存里找不到锚点时（首轮、压缩后 `usage` 被清空、旧格式历史）退回整体估算，
/// 并保持与 `exact_context_tokens`（meta 兜底）取 max 的旧口径。
pub(crate) fn estimate_next_context_tokens(
    state: &Arc<Mutex<SessionState>>,
    session_id: &str,
    project: &str,
    system_prompt: &str,
    tools: Option<&Value>,
) -> u64 {
    let messages = {
        let state = state.lock().unwrap();
        state.messages.clone()
    };
    if let Some((anchor_index, exact)) = last_usage_anchor(&messages) {
        let tail = build_llm_messages_from(&messages[anchor_index + 1..]);
        return exact + util::estimate_request_tokens(Some(&Value::Array(tail)), "", None);
    }
    let estimate = util::estimate_request_tokens(
        Some(&Value::Array(build_llm_messages_from(&messages))),
        system_prompt,
        tools,
    );
    exact_context_tokens(state, session_id, project)
        .unwrap_or(0)
        .max(estimate)
}

/// 内部消息 → LLM 消息（Anthropic 风格：`{role, content}`）
pub(crate) fn build_llm_messages(state: &Arc<Mutex<SessionState>>) -> Vec<Value> {
    let messages = {
        let state = state.lock().unwrap();
        state.messages.clone()
    };
    build_llm_messages_from(&messages)
}

/// 同 [`build_llm_messages`]，但直接吃调用方已持有的消息切片：
/// 估算路径（`estimate_next_context_tokens`）只需转换锚点之后的尾部增量；
/// 压缩完成后的占用重算（`compact.rs`）与估算共用同一套消息转换口径。
pub(crate) fn build_llm_messages_from(messages: &[Value]) -> Vec<Value> {
    let mut raw = build_raw_api_messages(messages);
    ensure_thinking_blocks(&mut raw);
    merge_consecutive_same_role(raw)
}

/// 首条用户消息落盘后生成标题。
///
/// 会话文件（`meta.json`）也在这里按需创建：`meta.json` 只在第一条消息持久化时创建，
/// 未发消息的会话不落盘（`conversationStarted` 不再预先建档）。
/// 文本取不到时兜底 `New Conversation`。
pub(crate) fn update_title_if_needed(core: &Arc<Core>, session_id: &str, project: &str) {
    let metadata = history::load_metadata(session_id, project);
    let meta_missing = metadata.is_none();
    // 对齐 `updateMetadataForNewMessage`：`prevMessageCount` 取自 meta.json 的
    // messageCount（缺省 0）；清空过的会话保留原标题。
    let prev_count = metadata
        .as_ref()
        .and_then(|value| value.get("messageCount"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cleared = metadata
        .as_ref()
        .map(|value| value.get("clearedAt").is_some())
        .unwrap_or(false);
    // 已有显式标题（用户重命名 / 智能命名 / spin 改名先落了标题）时首条消息不覆盖。
    let has_title = metadata
        .as_ref()
        .and_then(|value| value.get("title"))
        .and_then(Value::as_str)
        .map(|value| !value.is_empty())
        .unwrap_or(false);
    // 只有「meta 缺失」或「未清空且此前没有消息且尚无标题」才用首条用户消息生成标题；
    // 否则（已有消息 / 已显式命名的会话）保持现有标题，改名 / 首条标题不被后续消息覆盖。
    if !meta_missing && (cleared || prev_count > 0 || has_title) {
        return;
    }

    let (messages, session_model, session_provider, session_creator) = {
        let state = core.session(session_id);
        let state = state.lock().unwrap();
        (
            state.messages.clone(),
            state.model.clone(),
            state.provider.clone(),
            state.creator.clone(),
        )
    };
    // 取「刚追加的那条 message」；调用点只处理用户消息，等价于首条用户消息。
    let derived = messages
        .iter()
        .find(|message| message.get("type").and_then(Value::as_str) == Some("user"))
        .and_then(|message| history::derive_title(std::slice::from_ref(message)));

    if meta_missing {
        let title = derived.unwrap_or_else(|| "New Conversation".to_string());
        let message_count = history::count_messages(&messages);
        // 对齐 `updateMetadataForNewMessage` 的 ENOENT 分支：模型身份取**会话运行时**
        // （engine.modelRefOverride），只有非空时才写 `model` / `provider`。
        // 会话未选模型时不写该键（也不写 null），让宿主回退到活动 provider 的默认模型。
        let mut created = json!({
            "sessionId": session_id,
            "project": project,
            "title": title,
            "createdAt": util::now_millis(),
            "updatedAt": util::now_millis(),
            "messageCount": message_count,
            // 归属在创建时一次写定（specs/025 FR-002）：用户路径的会话状态默认 User
            "creator": session_creator,
        });
        if let Some(model) = session_model.filter(|value| !value.is_empty()) {
            created["model"] = json!(model);
        }
        if let Some(provider) = session_provider.filter(|value| !value.is_empty()) {
            created["provider"] = json!(provider);
        }
        let fallback = created.clone();
        // 注意：这里**不**广播 `titleChanged`：落盘只发 `conversationListChanged`
        // （宿主据此刷新列表与标题），
        // `titleChanged` 仅在 `conversationRenamed` 与 Spin 改名时发出。
        let _ = history::update_metadata(
            session_id,
            project,
            || fallback.clone(),
            |metadata| {
                metadata["title"] = json!(title);
            },
        );
    } else if let Some(title) = derived {
        // meta 已存在但还没有消息（例如宿主预建 / 新建后先改名）：
        // 首条用户消息能取到标题时覆盖（取不到则保留原标题）。
        let _ = history::update_metadata(
            session_id,
            project,
            || json!({ "sessionId": session_id, "project": project }),
            |metadata| {
                metadata["title"] = json!(title);
            },
        );
    }
}
