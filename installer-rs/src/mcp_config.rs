//! `mcp.json` 的 `computer-use` 条目增量维护（specs/072-computer-use/spec.md FR-014）。
//!
//! 安装器在 Windows 安装 / 升级 Core 后调用：把 `computer-use` 条目增量写入
//! `<prefix>/mcp.json`（缺省前缀 `~/<configDir>` 与用户配置目录一致；显式 `--prefix`
//! 时写该前缀下的 `mcp.json`，不触碰默认配置目录）。`command[0]` 指向刚装好的 Core
//! 可执行文件绝对路径，条目默认未启用（不改 `settings.json` 的 `mcp.enabled`，
//! 不写任何会话 `meta.json`）。
//!
//! 规则对照表（TS 宿主 / TUI / PyCharm 插件逐条同一口径，写盘规则见
//! docs/architecture/core-ui-separation.md 第 4.6 节）：
//!
//! | 情形 | 结果 |
//! | --- | --- |
//! | 文件不存在 | 创建 `{"mcp":{"computer-use":{"type":"local","command":[...]}}}` |
//! | 服务器映射定位 | 优先 `mcp` 对象，其次 `mcpServers` 对象，否则根对象即映射 |
//! | 无同名条目 | 追加到映射末尾；既有键、条目与顺序原样保留 |
//! | 同名条目是产品托管形态 | 只刷新 `command[0]` 为当前 Core 可执行文件绝对路径 |
//! | 同名条目已被用户改写 | 原样保留，不覆盖 |
//! | 解析后 JSON 值与磁盘语义相同（含仅空白差异） | 不写盘 |
//! | 读不出 / 解析失败 / 锁超时 / 写入失败 | 拒绝写并保留原文件，只报告、不中断安装 |
//! | 非 Windows | 不写 `mcp.json` |
//!
//! 产品托管形态的判据（缺一不可）：`type == "local"`、无 `url` / `headers`、无自定义
//! `environment`、`command` 为长度 2 的字符串数组且 `command[1] == "mcp-computer-use"`。
//!
//! 写盘安全：跨进程锁（`mcp.json.lock`，`O_CREAT | O_EXCL` 创建 + 陈旧锁接管）+
//! 读不出拒绝写 + 原子落盘（同目录临时文件 + rename，Windows 占用退避重试）+
//! 内容未变不落盘。
//!
//! 安装器零第三方依赖（见 `installer-rs/Cargo.toml`）：本模块自带只覆盖 JSON 值语义的
//! 最小解析 / 输出实现，保留对象键序与数字原文，用于读写 `mcp.json` 并做语义比较。

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// 产品托管的 MCP 服务器名（`mcp.json` 服务器映射的 key）
const COMPUTER_USE_SERVER_NAME: &str = "computer-use";

/// Core 隐藏动作：以 stdio 提供电脑操控 MCP 服务
const COMPUTER_USE_SUBCOMMAND: &str = "mcp-computer-use";

/// 跨进程锁：超过这个时长仍未释放视为持有者已崩溃
const LOCK_STALE_MS: u64 = 15_000;
/// 获取锁的最大尝试次数（与 TS / PyCharm 宿主同量级：200ms 预算）
const LOCK_MAX_ATTEMPTS: u32 = 20;
/// 两次尝试间隔
const LOCK_RETRY_DELAY_MS: u64 = 10;

/// rename 瞬时失败的重试参数（指数退避，封顶 `RENAME_RETRY_MAX_MS`）
const RENAME_MAX_ATTEMPTS: u32 = 10;
const RENAME_RETRY_BASE_MS: u64 = 5;
const RENAME_RETRY_MAX_MS: u64 = 100;

/// JSON 嵌套深度上限（防止恶意 / 损坏文件把递归打爆）
const MAX_JSON_DEPTH: usize = 128;

/// 增量维护结果
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SyncOutcome {
    /// 文件不存在，已创建
    Created,
    /// 已追加条目或刷新托管条目的 `command[0]`
    Updated,
    /// 解析后内容语义未变（不写盘）
    Unchanged,
    /// 非 Windows：不写
    SkippedNonWindows,
}

// ==================== JSON 值（保序、保留数字原文） ====================

#[derive(Debug, Clone)]
struct JsonNumber {
    /// 原始写法（写回时保留）
    raw: String,
    /// 语义数值（比较用：`1` 与 `1.0` 等价）
    value: f64,
}

impl PartialEq for JsonNumber {
    fn eq(&self, other: &Self) -> bool {
        self.value == other.value
    }
}

/// 最小 JSON 值：对象是保序的 `Vec<(键, 值)>`（安装器无 serde_json 依赖）
#[derive(Debug, Clone, PartialEq)]
enum JsonValue {
    Null,
    Bool(bool),
    Number(JsonNumber),
    String(String),
    Array(Vec<JsonValue>),
    Object(Vec<(String, JsonValue)>),
}

impl JsonValue {
    fn as_object(&self) -> Option<&[(String, JsonValue)]> {
        match self {
            JsonValue::Object(entries) => Some(entries),
            _ => None,
        }
    }

    fn as_object_mut(&mut self) -> Option<&mut Vec<(String, JsonValue)>> {
        match self {
            JsonValue::Object(entries) => Some(entries),
            _ => None,
        }
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            JsonValue::String(text) => Some(text),
            _ => None,
        }
    }
}

fn object_get<'a>(entries: &'a [(String, JsonValue)], key: &str) -> Option<&'a JsonValue> {
    entries
        .iter()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value)
}

fn object_get_mut<'a>(
    entries: &'a mut Vec<(String, JsonValue)>,
    key: &str,
) -> Option<&'a mut JsonValue> {
    entries
        .iter_mut()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value)
}

/// 写入键：已存在时覆盖值并保持原位置（键序不变；与 JSON.parse / IndexMap 一致）
fn object_insert(entries: &mut Vec<(String, JsonValue)>, key: &str, value: JsonValue) {
    if let Some((_, slot)) = entries.iter_mut().find(|(name, _)| name == key) {
        *slot = value;
    } else {
        entries.push((key.to_string(), value));
    }
}

// ==================== 最小 JSON 解析 / 输出 ====================

struct Parser {
    chars: Vec<char>,
    pos: usize,
}

fn parse_json(text: &str) -> Result<JsonValue, String> {
    let mut parser = Parser {
        chars: text.chars().collect(),
        pos: 0,
    };
    parser.skip_whitespace();
    let value = parser.parse_value(0)?;
    parser.skip_whitespace();
    if parser.pos != parser.chars.len() {
        return Err(format!("JSON 尾部有额外内容（位置 {}）", parser.pos));
    }
    Ok(value)
}

impl Parser {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn next(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.pos += 1;
        Some(ch)
    }

    fn skip_whitespace(&mut self) {
        while matches!(
            self.peek(),
            Some(' ') | Some('\n') | Some('\r') | Some('\t')
        ) {
            self.pos += 1;
        }
    }

    fn parse_value(&mut self, depth: usize) -> Result<JsonValue, String> {
        if depth > MAX_JSON_DEPTH {
            return Err("JSON 嵌套过深".to_string());
        }
        self.skip_whitespace();
        let Some(ch) = self.peek() else {
            return Err("JSON 意外结束".to_string());
        };
        match ch {
            '{' => self.parse_object(depth),
            '[' => self.parse_array(depth),
            '"' => self.parse_string().map(JsonValue::String),
            't' => self.parse_literal("true", JsonValue::Bool(true)),
            'f' => self.parse_literal("false", JsonValue::Bool(false)),
            'n' => self.parse_literal("null", JsonValue::Null),
            '-' | '0'..='9' => self.parse_number(),
            other => Err(format!("JSON 意外字符 '{other}'（位置 {}）", self.pos)),
        }
    }

    fn parse_literal(&mut self, literal: &str, value: JsonValue) -> Result<JsonValue, String> {
        for expected in literal.chars() {
            if self.next() != Some(expected) {
                return Err(format!("JSON 非法字面量（位置 {}）", self.pos));
            }
        }
        Ok(value)
    }

    fn parse_object(&mut self, depth: usize) -> Result<JsonValue, String> {
        self.next(); // '{'
        let mut entries: Vec<(String, JsonValue)> = Vec::new();
        self.skip_whitespace();
        if self.peek() == Some('}') {
            self.pos += 1;
            return Ok(JsonValue::Object(entries));
        }
        loop {
            self.skip_whitespace();
            if self.peek() != Some('"') {
                return Err(format!("JSON 对象键必须是字符串（位置 {}）", self.pos));
            }
            let key = self.parse_string()?;
            self.skip_whitespace();
            if self.next() != Some(':') {
                return Err(format!("JSON 对象缺少 ':'（位置 {}）", self.pos));
            }
            let value = self.parse_value(depth + 1)?;
            // 重复键：后值覆盖，位置保持首次出现处（与 JSON.parse 一致）
            if let Some((_, slot)) = entries.iter_mut().find(|(name, _)| *name == key) {
                *slot = value;
            } else {
                entries.push((key, value));
            }
            self.skip_whitespace();
            match self.next() {
                Some(',') => continue,
                Some('}') => break,
                _ => return Err(format!("JSON 对象缺少 ',' 或 '}}'（位置 {}）", self.pos)),
            }
        }
        Ok(JsonValue::Object(entries))
    }

    fn parse_array(&mut self, depth: usize) -> Result<JsonValue, String> {
        self.next(); // '['
        let mut items: Vec<JsonValue> = Vec::new();
        self.skip_whitespace();
        if self.peek() == Some(']') {
            self.pos += 1;
            return Ok(JsonValue::Array(items));
        }
        loop {
            let value = self.parse_value(depth + 1)?;
            items.push(value);
            self.skip_whitespace();
            match self.next() {
                Some(',') => continue,
                Some(']') => break,
                _ => return Err(format!("JSON 数组缺少 ',' 或 ']'（位置 {}）", self.pos)),
            }
        }
        Ok(JsonValue::Array(items))
    }

    fn parse_string(&mut self) -> Result<String, String> {
        // 调用方已确认当前字符是 '"'
        self.next();
        let mut out = String::new();
        loop {
            let Some(ch) = self.next() else {
                return Err("JSON 字符串未闭合".to_string());
            };
            match ch {
                '"' => return Ok(out),
                '\\' => {
                    let Some(escaped) = self.next() else {
                        return Err("JSON 转义序列未结束".to_string());
                    };
                    match escaped {
                        '"' => out.push('"'),
                        '\\' => out.push('\\'),
                        '/' => out.push('/'),
                        'b' => out.push('\u{0008}'),
                        'f' => out.push('\u{000C}'),
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        't' => out.push('\t'),
                        'u' => {
                            let code = self.parse_hex4()?;
                            if (0xD800..=0xDBFF).contains(&code) {
                                // 高代理项必须紧跟低代理项
                                if self.next() != Some('\\') || self.next() != Some('u') {
                                    return Err("JSON 代理对不完整".to_string());
                                }
                                let low = self.parse_hex4()?;
                                if !(0xDC00..=0xDFFF).contains(&low) {
                                    return Err("JSON 低代理项非法".to_string());
                                }
                                let combined = 0x10000 + ((code - 0xD800) << 10) + (low - 0xDC00);
                                out.push(char::from_u32(combined).unwrap_or('\u{FFFD}'));
                            } else {
                                out.push(char::from_u32(code).unwrap_or('\u{FFFD}'));
                            }
                        }
                        other => return Err(format!("JSON 非法转义 '\\{other}'")),
                    }
                }
                ctrl if ctrl < '\u{0020}' => {
                    return Err("JSON 字符串含未转义控制字符".to_string());
                }
                other => out.push(other),
            }
        }
    }

    fn parse_hex4(&mut self) -> Result<u32, String> {
        let mut value: u32 = 0;
        for _ in 0..4 {
            let Some(ch) = self.next() else {
                return Err("JSON \\u 转义不完整".to_string());
            };
            let digit = ch
                .to_digit(16)
                .ok_or_else(|| "JSON \\u 转义含非十六进制字符".to_string())?;
            value = value * 16 + digit;
        }
        Ok(value)
    }

    fn parse_number(&mut self) -> Result<JsonValue, String> {
        let start = self.pos;
        if self.peek() == Some('-') {
            self.pos += 1;
        }
        match self.peek() {
            Some('0') => self.pos += 1,
            Some('1'..='9') => {
                self.pos += 1;
                while matches!(self.peek(), Some('0'..='9')) {
                    self.pos += 1;
                }
            }
            _ => return Err(format!("JSON 数字非法（位置 {start}）")),
        }
        if self.peek() == Some('.') {
            self.pos += 1;
            if !matches!(self.peek(), Some('0'..='9')) {
                return Err(format!("JSON 数字小数部分非法（位置 {start}）"));
            }
            while matches!(self.peek(), Some('0'..='9')) {
                self.pos += 1;
            }
        }
        if matches!(self.peek(), Some('e') | Some('E')) {
            self.pos += 1;
            if matches!(self.peek(), Some('+') | Some('-')) {
                self.pos += 1;
            }
            if !matches!(self.peek(), Some('0'..='9')) {
                return Err(format!("JSON 数字指数部分非法（位置 {start}）"));
            }
            while matches!(self.peek(), Some('0'..='9')) {
                self.pos += 1;
            }
        }
        let raw: String = self.chars[start..self.pos].iter().collect();
        let value: f64 = raw
            .parse()
            .map_err(|_| format!("JSON 数字无法解析：{raw}"))?;
        if !value.is_finite() {
            return Err(format!("JSON 数字超出范围：{raw}"));
        }
        Ok(JsonValue::Number(JsonNumber { raw, value }))
    }
}

fn stringify_pretty(value: &JsonValue) -> String {
    let mut out = String::new();
    write_json_value(value, 0, &mut out);
    out
}

fn push_indent(out: &mut String, level: usize) {
    for _ in 0..level {
        out.push_str("  ");
    }
}

fn write_json_value(value: &JsonValue, level: usize, out: &mut String) {
    match value {
        JsonValue::Null => out.push_str("null"),
        JsonValue::Bool(true) => out.push_str("true"),
        JsonValue::Bool(false) => out.push_str("false"),
        JsonValue::Number(number) => out.push_str(&number.raw),
        JsonValue::String(text) => write_json_string(text, out),
        JsonValue::Array(items) => {
            if items.is_empty() {
                out.push_str("[]");
                return;
            }
            out.push_str("[\n");
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push_str(",\n");
                }
                push_indent(out, level + 1);
                write_json_value(item, level + 1, out);
            }
            out.push('\n');
            push_indent(out, level);
            out.push(']');
        }
        JsonValue::Object(entries) => {
            if entries.is_empty() {
                out.push_str("{}");
                return;
            }
            out.push_str("{\n");
            for (index, (key, entry_value)) in entries.iter().enumerate() {
                if index > 0 {
                    out.push_str(",\n");
                }
                push_indent(out, level + 1);
                write_json_string(key, out);
                out.push_str(": ");
                write_json_value(entry_value, level + 1, out);
            }
            out.push('\n');
            push_indent(out, level);
            out.push('}');
        }
    }
}

fn write_json_string(text: &str, out: &mut String) {
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{0008}' => out.push_str("\\b"),
            '\u{000C}' => out.push_str("\\f"),
            ctrl if ctrl < '\u{0020}' => out.push_str(&format!("\\u{:04x}", ctrl as u32)),
            other => out.push(other),
        }
    }
    out.push('"');
}

// ==================== 合并规则（纯函数） ====================

fn new_computer_use_entry(core_binary: &str) -> JsonValue {
    JsonValue::Object(vec![
        ("type".to_string(), JsonValue::String("local".to_string())),
        (
            "command".to_string(),
            JsonValue::Array(vec![
                JsonValue::String(core_binary.to_string()),
                JsonValue::String(COMPUTER_USE_SUBCOMMAND.to_string()),
            ]),
        ),
    ])
}

fn has_non_empty_string(value: Option<&JsonValue>) -> bool {
    match value {
        None | Some(JsonValue::Null) => false,
        Some(JsonValue::String(text)) => !text.trim().is_empty(),
        Some(_) => true,
    }
}

fn has_non_empty_container(value: Option<&JsonValue>) -> bool {
    match value {
        None | Some(JsonValue::Null) => false,
        Some(JsonValue::Object(entries)) => !entries.is_empty(),
        Some(JsonValue::Array(items)) => !items.is_empty(),
        Some(_) => true,
    }
}

/// 同名条目是否为产品托管形态（判据见模块文档；用户改写返回 false）
fn is_managed_entry(entry: &JsonValue) -> bool {
    let Some(entries) = entry.as_object() else {
        return false;
    };
    if object_get(entries, "type").and_then(JsonValue::as_str) != Some("local") {
        return false;
    }
    if has_non_empty_string(object_get(entries, "url"))
        || has_non_empty_string(object_get(entries, "endpoint"))
        || has_non_empty_string(object_get(entries, "serverUrl"))
    {
        return false;
    }
    if has_non_empty_container(object_get(entries, "headers")) {
        return false;
    }
    if has_non_empty_container(object_get(entries, "environment"))
        || has_non_empty_container(object_get(entries, "env"))
    {
        return false;
    }
    let Some(JsonValue::Array(command)) = object_get(entries, "command") else {
        return false;
    };
    if command.len() != 2 {
        return false;
    }
    match (&command[0], &command[1]) {
        (JsonValue::String(_), JsonValue::String(second)) => second == COMPUTER_USE_SUBCOMMAND,
        _ => false,
    }
}

/// 定位服务器映射（与宿主 `parse.ts` 的 `extractServerMap` 同序：优先 `mcp` 对象，
/// 其次 `mcpServers` 对象，否则根对象即映射）
fn server_map_mut(root: &mut JsonValue) -> Option<&mut Vec<(String, JsonValue)>> {
    let location = {
        let entries = root.as_object()?;
        if matches!(object_get(entries, "mcp"), Some(JsonValue::Object(_))) {
            0
        } else if matches!(
            object_get(entries, "mcpServers"),
            Some(JsonValue::Object(_))
        ) {
            1
        } else {
            2
        }
    };
    let entries = root.as_object_mut()?;
    match location {
        0 => object_get_mut(entries, "mcp")?.as_object_mut(),
        1 => object_get_mut(entries, "mcpServers")?.as_object_mut(),
        _ => Some(entries),
    }
}

/// 合并规则（纯函数）：把 `computer-use` 条目并入既有 `mcp.json` 根对象。
///
/// `existing == None`（文件不存在）时新建 `{"mcp":{"computer-use":...}}`；
/// 其余情况保留既有键、服务器条目与顺序：缺席追加、托管形态只刷新 `command[0]`、
/// 用户改写原样保留。
fn merge_computer_use_entry(
    existing: Option<&JsonValue>,
    core_binary: &str,
) -> Result<JsonValue, String> {
    let Some(root) = existing else {
        return Ok(JsonValue::Object(vec![(
            "mcp".to_string(),
            JsonValue::Object(vec![(
                COMPUTER_USE_SERVER_NAME.to_string(),
                new_computer_use_entry(core_binary),
            )]),
        )]));
    };
    if root.as_object().is_none() {
        return Err("mcp.json 顶层不是对象".to_string());
    }
    let mut next = root.clone();
    let server_map =
        server_map_mut(&mut next).ok_or_else(|| "mcp.json 服务器映射不可用".to_string())?;
    let state = match object_get(server_map, COMPUTER_USE_SERVER_NAME) {
        Some(entry) if is_managed_entry(entry) => 1,
        Some(_) => 2, // 用户改写：原样保留
        None => 0,
    };
    match state {
        0 => object_insert(
            server_map,
            COMPUTER_USE_SERVER_NAME,
            new_computer_use_entry(core_binary),
        ),
        1 => {
            let command = object_get_mut(server_map, COMPUTER_USE_SERVER_NAME)
                .and_then(JsonValue::as_object_mut)
                .and_then(|entry| object_get_mut(entry, "command"));
            if let Some(JsonValue::Array(items)) = command {
                if let Some(slot) = items.get_mut(0) {
                    *slot = JsonValue::String(core_binary.to_string());
                }
            }
        }
        _ => {}
    }
    Ok(next)
}

// ==================== 写盘安全（锁 + 原子落盘 + 读不出拒绝写） ====================

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

/// 相对路径按当前工作目录绝对化（`command[0]` 必须是绝对路径）
fn absolute_path(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|dir| dir.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    }
}

/// 同目录兄弟文件：`mcp.json` + `.lock` / `.tmp`（与 TS / Kotlin 宿主同名）
fn sibling_with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path
        .file_name()
        .map(|name| name.to_os_string())
        .unwrap_or_default();
    name.push(suffix);
    path.with_file_name(name)
}

enum JsonFileRead {
    Missing,
    Ok(JsonValue),
    Invalid(String),
}

fn read_json_object_file(path: &Path) -> JsonFileRead {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return JsonFileRead::Missing,
        Err(error) => {
            return JsonFileRead::Invalid(format!("读取 {} 失败：{error}", path.display()));
        }
    };
    match parse_json(&text) {
        Ok(value @ JsonValue::Object(_)) => JsonFileRead::Ok(value),
        Ok(_) => JsonFileRead::Invalid(format!("{} 顶层不是对象", path.display())),
        Err(error) => JsonFileRead::Invalid(format!("{} 解析失败：{error}", path.display())),
    }
}

/// 跨进程互斥锁（`O_CREAT | O_EXCL` 抢锁文件，持锁者 pid 写入其中；残留锁按 pid /
/// mtime 陈旧判定接管，与 `src/shared/utils/fileLock.ts` / `tui-rs` 同一口径）
struct FileLock {
    path: PathBuf,
}

impl FileLock {
    fn acquire(path: &Path) -> Result<Self, String> {
        for attempt in 0..LOCK_MAX_ATTEMPTS {
            match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(path)
            {
                Ok(mut file) => {
                    let _ = write!(file, "{} {}", std::process::id(), now_millis());
                    return Ok(Self {
                        path: path.to_path_buf(),
                    });
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    if is_lock_stale(path) {
                        let _ = fs::remove_file(path);
                        continue;
                    }
                    if attempt + 1 < LOCK_MAX_ATTEMPTS {
                        std::thread::sleep(Duration::from_millis(LOCK_RETRY_DELAY_MS));
                    }
                }
                Err(error) => {
                    return Err(format!("获取锁 {} 失败：{error}", path.display()));
                }
            }
        }
        Err(format!("获取锁 {} 超时", path.display()))
    }
}

impl Drop for FileLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

fn is_lock_stale(lock_path: &Path) -> bool {
    let metadata = match fs::metadata(lock_path) {
        Ok(metadata) => metadata,
        // 锁已不存在：不授权删除（可能刚被并发重建）
        Err(_) => return false,
    };
    if let Ok(modified) = metadata.modified() {
        let expired = SystemTime::now()
            .duration_since(modified)
            .map(|age| age.as_millis() as u64 > LOCK_STALE_MS)
            .unwrap_or(false);
        if expired {
            return true;
        }
    }
    let content = match fs::read_to_string(lock_path) {
        Ok(content) => content,
        Err(_) => return false,
    };
    let Some(pid) = content
        .trim()
        .split_whitespace()
        .next()
        .and_then(|token| token.parse::<u32>().ok())
    else {
        return false;
    };
    !pid_alive(pid)
}

#[cfg(windows)]
fn pid_alive(pid: u32) -> bool {
    // tasklist 精确匹配 PID；失败按「活着」处理，宁可等待也不误删活跃锁
    std::process::Command::new("tasklist")
        .args(["/FI", &format!("PID eq {pid}"), "/NH"])
        .output()
        .map(|output| String::from_utf8_lossy(&output.stdout).contains(&pid.to_string()))
        .unwrap_or(true)
}

#[cfg(not(windows))]
fn pid_alive(pid: u32) -> bool {
    Path::new(&format!("/proc/{pid}")).exists()
}

fn is_transient_rename_error(error: &io::Error) -> bool {
    if error.kind() == io::ErrorKind::PermissionDenied {
        return true;
    }
    #[cfg(windows)]
    {
        matches!(
            error.raw_os_error(),
            Some(5) | Some(32) | Some(33) | Some(145)
        )
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// 原子写入：同目录临时文件 + rename（Windows 占用做有限次指数退避重试）
fn write_file_atomic(path: &Path, text: &str, tmp_path: &Path) -> Result<(), String> {
    {
        let mut file = fs::File::create(tmp_path)
            .map_err(|error| format!("创建 {} 失败：{error}", tmp_path.display()))?;
        file.write_all(text.as_bytes())
            .map_err(|error| format!("写入 {} 失败：{error}", tmp_path.display()))?;
        let _ = file.sync_all();
    }
    let mut attempt: u32 = 1;
    loop {
        match fs::rename(tmp_path, path) {
            Ok(()) => return Ok(()),
            Err(error) if is_transient_rename_error(&error) && attempt < RENAME_MAX_ATTEMPTS => {
                let delay = RENAME_RETRY_BASE_MS
                    .saturating_mul(1u64 << (attempt - 1))
                    .min(RENAME_RETRY_MAX_MS);
                std::thread::sleep(Duration::from_millis(delay));
                attempt += 1;
            }
            Err(error) => {
                let _ = fs::remove_file(tmp_path);
                return Err(format!(
                    "rename {} → {} 失败：{error}",
                    tmp_path.display(),
                    path.display()
                ));
            }
        }
    }
}

/// 对 `mcp.json` 执行一次「锁内读-改-写」的增量维护。
///
/// - `is_windows == false`：直接返回 `SkippedNonWindows`，不碰任何文件；
/// - 读不出 / 解析失败 / 顶层非对象：返回 `Err`，原文件原样保留；
/// - 解析后 JSON 值与合并结果语义相同：返回 `Unchanged`，不写盘；
/// - 其余：原子落盘并返回 `Created` / `Updated`。
pub(crate) fn sync_computer_use_mcp_entry(
    mcp_path: &Path,
    core_binary: &Path,
    is_windows: bool,
) -> Result<SyncOutcome, String> {
    if !is_windows {
        return Ok(SyncOutcome::SkippedNonWindows);
    }
    let core_text = absolute_path(core_binary).to_string_lossy().to_string();
    let mcp_path = absolute_path(mcp_path);
    if let Some(parent) = mcp_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|error| format!("创建配置目录 {} 失败：{error}", parent.display()))?;
        }
    }
    let lock_path = sibling_with_suffix(&mcp_path, ".lock");
    let _lock = FileLock::acquire(&lock_path)?;
    let existing = match read_json_object_file(&mcp_path) {
        JsonFileRead::Missing => None,
        JsonFileRead::Ok(value) => Some(value),
        JsonFileRead::Invalid(error) => {
            return Err(format!(
                "拒绝覆盖 mcp.json：{error}（文件存在但读不出来，原文件保留）"
            ));
        }
    };
    let merged = merge_computer_use_entry(existing.as_ref(), &core_text)?;
    if existing.as_ref() == Some(&merged) {
        // 解析后 JSON 值语义相同（仅空白差异也视为未变）：不写盘
        return Ok(SyncOutcome::Unchanged);
    }
    let text = format!("{}\n", stringify_pretty(&merged));
    let tmp_path = sibling_with_suffix(&mcp_path, ".tmp");
    write_file_atomic(&mcp_path, &text, &tmp_path)?;
    Ok(if existing.is_none() {
        SyncOutcome::Created
    } else {
        SyncOutcome::Updated
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "tc-mcp-increment-{tag}-{}-{}",
            std::process::id(),
            now_millis()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn field<'a>(value: &'a JsonValue, key: &str) -> &'a JsonValue {
        value
            .as_object()
            .and_then(|entries| object_get(entries, key))
            .unwrap_or_else(|| panic!("缺少键 {key}"))
    }

    fn read_text(path: &Path) -> String {
        fs::read_to_string(path).unwrap()
    }

    #[test]
    fn creates_wrapped_entry_when_missing() {
        let dir = temp_dir("create");
        let mcp_path = dir.join("mcp.json");
        let core = dir.join("bin").join("core.exe");
        let outcome = sync_computer_use_mcp_entry(&mcp_path, &core, true).unwrap();
        assert_eq!(outcome, SyncOutcome::Created);
        let text = read_text(&mcp_path);
        assert!(text.ends_with('\n'));
        let parsed = parse_json(&text).unwrap();
        let entry = field(field(&parsed, "mcp"), COMPUTER_USE_SERVER_NAME);
        let keys: Vec<&str> = entry
            .as_object()
            .unwrap()
            .iter()
            .map(|(key, _)| key.as_str())
            .collect();
        assert_eq!(keys, ["type", "command"], "条目只有 type / command");
        assert_eq!(field(entry, "type").as_str(), Some("local"));
        let JsonValue::Array(command) = field(entry, "command") else {
            panic!("command 应为数组");
        };
        assert_eq!(command.len(), 2);
        assert_eq!(command[0].as_str(), Some(core.to_string_lossy().as_ref()));
        assert_eq!(command[1].as_str(), Some(COMPUTER_USE_SUBCOMMAND));
        assert!(!dir.join("settings.json").exists(), "不改 settings.json");
        assert!(!dir.join("meta.json").exists(), "不写会话 meta.json");
        assert!(!sibling_with_suffix(&mcp_path, ".tmp").exists());
        assert!(!sibling_with_suffix(&mcp_path, ".lock").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn preserves_existing_keys_entries_and_order() {
        let dir = temp_dir("preserve");
        let mcp_path = dir.join("mcp.json");
        fs::write(
            &mcp_path,
            "{\n  \"zeta\": \"keep\",\n  \"mcp\": {\n    \"alpha\": {\"type\": \"remote\", \"url\": \"https://x\"},\n    \"beta\": {\"type\": \"local\", \"command\": [\"npx\", \"-y\", \"server\"]}\n  }\n}\n",
        )
        .unwrap();
        let core = dir.join("core.exe");
        let outcome = sync_computer_use_mcp_entry(&mcp_path, &core, true).unwrap();
        assert_eq!(outcome, SyncOutcome::Updated);
        let parsed = parse_json(&read_text(&mcp_path)).unwrap();
        let root_keys: Vec<&str> = parsed
            .as_object()
            .unwrap()
            .iter()
            .map(|(key, _)| key.as_str())
            .collect();
        assert_eq!(root_keys, ["zeta", "mcp"]);
        let server_map = field(&parsed, "mcp");
        let server_keys: Vec<&str> = server_map
            .as_object()
            .unwrap()
            .iter()
            .map(|(key, _)| key.as_str())
            .collect();
        assert_eq!(server_keys, ["alpha", "beta", "computer-use"]);
        assert_eq!(
            field(server_map, "alpha"),
            &parse_json("{\"type\":\"remote\",\"url\":\"https://x\"}").unwrap()
        );
        assert_eq!(
            field(server_map, "beta"),
            &parse_json("{\"type\":\"local\",\"command\":[\"npx\",\"-y\",\"server\"]}").unwrap()
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn locates_mcp_servers_then_root_map() {
        // 其次 mcpServers
        let servers_root = parse_json(
            "{\"mcpServers\":{\"other\":{\"type\":\"local\",\"command\":[\"x\"]}},\"top\":1}",
        )
        .unwrap();
        let merged = merge_computer_use_entry(Some(&servers_root), "C:/core.exe").unwrap();
        let root_keys: Vec<&str> = merged
            .as_object()
            .unwrap()
            .iter()
            .map(|(key, _)| key.as_str())
            .collect();
        assert_eq!(root_keys, ["mcpServers", "top"], "不新建 mcp 键");
        let server_keys: Vec<&str> = field(&merged, "mcpServers")
            .as_object()
            .unwrap()
            .iter()
            .map(|(key, _)| key.as_str())
            .collect();
        assert_eq!(server_keys, ["other", "computer-use"]);
        // 否则根对象即映射
        let root_map = parse_json("{\"other\":{\"type\":\"remote\",\"url\":\"u\"}}").unwrap();
        let merged = merge_computer_use_entry(Some(&root_map), "C:/core.exe").unwrap();
        let keys: Vec<&str> = merged
            .as_object()
            .unwrap()
            .iter()
            .map(|(key, _)| key.as_str())
            .collect();
        assert_eq!(keys, ["other", "computer-use"]);
        // mcp 不是对象时退化到 mcpServers（与宿主解析器同口径）
        let broken_mcp = parse_json(
            "{\"mcp\":\"bad\",\"mcpServers\":{\"other\":{\"type\":\"local\",\"command\":[\"x\"]}}}",
        )
        .unwrap();
        let merged = merge_computer_use_entry(Some(&broken_mcp), "C:/core.exe").unwrap();
        assert!(field(&merged, "mcp").as_str() == Some("bad"));
        assert!(
            field(field(&merged, "mcpServers"), COMPUTER_USE_SERVER_NAME)
                .as_object()
                .is_some()
        );
    }

    #[test]
    fn refreshes_managed_entry_only_command_zero() {
        let dir = temp_dir("refresh");
        let mcp_path = dir.join("mcp.json");
        fs::write(
            &mcp_path,
            "{\n  \"mcp\": {\n    \"computer-use\": {\n      \"type\": \"local\",\n      \"command\": [\"D:/old/core.exe\", \"mcp-computer-use\"]\n    },\n    \"tail\": {\"type\": \"local\", \"command\": [\"keep\"]}\n  }\n}\n",
        )
        .unwrap();
        let core = dir.join("new-core.exe");
        let outcome = sync_computer_use_mcp_entry(&mcp_path, &core, true).unwrap();
        assert_eq!(outcome, SyncOutcome::Updated);
        let parsed = parse_json(&read_text(&mcp_path)).unwrap();
        let server_map = field(&parsed, "mcp");
        let keys: Vec<&str> = server_map
            .as_object()
            .unwrap()
            .iter()
            .map(|(key, _)| key.as_str())
            .collect();
        assert_eq!(keys, ["computer-use", "tail"], "条目位置与顺序不变");
        let entry = field(server_map, COMPUTER_USE_SERVER_NAME);
        let JsonValue::Array(command) = field(entry, "command") else {
            panic!("command 应为数组");
        };
        assert_eq!(command[0].as_str(), Some(core.to_string_lossy().as_ref()));
        assert_eq!(command[1].as_str(), Some(COMPUTER_USE_SUBCOMMAND));
        assert_eq!(
            field(server_map, "tail"),
            &parse_json("{\"type\":\"local\",\"command\":[\"keep\"]}").unwrap()
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn preserves_user_modified_entry() {
        let dir = temp_dir("user");
        let mcp_path = dir.join("mcp.json");
        let user_text = "{\n  \"mcp\": {\n    \"computer-use\": {\n      \"type\": \"local\",\n      \"command\": [\"D:/old/core.exe\", \"mcp-computer-use\"],\n      \"environment\": {\"CUSTOM\": \"1\"}\n    }\n  }\n}\n";
        fs::write(&mcp_path, user_text).unwrap();
        let core = dir.join("core.exe");
        let outcome = sync_computer_use_mcp_entry(&mcp_path, &core, true).unwrap();
        assert_eq!(outcome, SyncOutcome::Unchanged);
        assert_eq!(read_text(&mcp_path), user_text, "用户改写原样保留、不写盘");

        for entry in [
            "{\"type\":\"remote\",\"url\":\"https://x\"}",
            "{\"type\":\"local\",\"command\":[\"old\",\"other-action\"]}",
            "{\"type\":\"local\",\"command\":[\"old\"]}",
            "{\"type\":\"local\",\"command\":[\"old\",\"mcp-computer-use\"],\"headers\":{\"A\":\"B\"}}",
            "{\"type\":\"local\",\"command\":[\"old\",\"mcp-computer-use\"],\"env\":{\"A\":\"B\"}}",
            "{\"command\":[\"old\",\"mcp-computer-use\"]}",
            "\"not-an-object\"",
        ] {
            let existing = parse_json(&format!("{{\"mcp\":{{\"computer-use\":{entry}}}}}")).unwrap();
            let merged = merge_computer_use_entry(Some(&existing), "C:/core.exe").unwrap();
            assert_eq!(merged, existing, "用户改写不得被覆盖：{entry}");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn skips_write_when_semantically_unchanged() {
        let dir = temp_dir("unchanged");
        let mcp_path = dir.join("mcp.json");
        let core = dir.join("core.exe");
        let compact = format!(
            "{{\"mcp\":{{\"computer-use\":{{\"type\":\"local\",\"command\":[\"{}\",\"mcp-computer-use\"]}}}}}}",
            core.to_string_lossy().replace('\\', "\\\\")
        );
        fs::write(&mcp_path, &compact).unwrap();
        let outcome = sync_computer_use_mcp_entry(&mcp_path, &core, true).unwrap();
        assert_eq!(outcome, SyncOutcome::Unchanged);
        // 仅空白差异也视为未变：原文（压缩单行）保持不变，未被重排成 pretty
        assert_eq!(read_text(&mcp_path), compact);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn refuses_write_when_parse_fails_or_top_level_not_object() {
        let dir = temp_dir("invalid");
        let mcp_path = dir.join("mcp.json");
        let core = dir.join("core.exe");
        fs::write(&mcp_path, "{broken").unwrap();
        let error = sync_computer_use_mcp_entry(&mcp_path, &core, true).unwrap_err();
        assert!(error.contains("拒绝覆盖"), "错误应说明拒绝覆盖：{error}");
        assert_eq!(read_text(&mcp_path), "{broken");
        assert!(!sibling_with_suffix(&mcp_path, ".tmp").exists());
        assert!(!sibling_with_suffix(&mcp_path, ".lock").exists());

        fs::write(&mcp_path, "[1, 2, 3]").unwrap();
        let error = sync_computer_use_mcp_entry(&mcp_path, &core, true).unwrap_err();
        assert!(
            error.contains("顶层不是对象"),
            "错误应说明顶层非对象：{error}"
        );
        assert_eq!(read_text(&mcp_path), "[1, 2, 3]");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn skips_on_non_windows() {
        let dir = temp_dir("nonwin");
        let mcp_path = dir.join("mcp.json");
        let core = dir.join("core.exe");
        let outcome = sync_computer_use_mcp_entry(&mcp_path, &core, false).unwrap();
        assert_eq!(outcome, SyncOutcome::SkippedNonWindows);
        assert!(!mcp_path.exists(), "非 Windows 不写 mcp.json");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn json_roundtrip_preserves_order_and_values() {
        let source = "{\"a\":1,\"b\":[\"x\\n\\\"y\\\"\",{\"c\":null}],\"d\":true,\"e\":1.5e2,\"f\":\"\\u4e2d\\u6587\"}";
        let parsed = parse_json(source).unwrap();
        let pretty = stringify_pretty(&parsed);
        let reparsed = parse_json(&pretty).unwrap();
        assert_eq!(parsed, reparsed);
        let keys: Vec<&str> = parsed
            .as_object()
            .unwrap()
            .iter()
            .map(|(key, _)| key.as_str())
            .collect();
        assert_eq!(keys, ["a", "b", "d", "e", "f"]);
        assert!(pretty.contains("\"f\": \"中文\""));
        // 1 与 1.0 语义相等
        assert_eq!(parse_json("1").unwrap(), parse_json("1.0").unwrap());
        assert!(parse_json("{broken").is_err());
        assert!(parse_json("{\"a\":1} trailing").is_err());
    }
}
