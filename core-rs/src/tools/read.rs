//! Read 工具：文本窗口与截断、二进制判定（`isbinaryfile` 逐分支移植）、xlsx / xlsm。
//!
//! 由 `src/tools.rs` 声明为子模块；父模块与兄弟模块的条目经 `use super::…` 引入。

use super::*;
use serde_json::json;

// ==================== Read ====================

pub(crate) fn is_image_extension(path: &Path) -> Option<&'static str> {
    match path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())
        .as_deref()
    {
        Some("png") => Some("image/png"),
        Some("jpg") | Some("jpeg") => Some("image/jpeg"),
        Some("gif") => Some("image/gif"),
        Some("webp") => Some("image/webp"),
        Some("bmp") => Some("image/bmp"),
        _ => None,
    }
}

/// 图片合法性校验。
///
/// Read 按扩展名给图片定 `media_type`，但扩展名不是事实——发给 LLM 的 image
/// content block 一旦不是真图片，provider 会整轮报错。这里补一层「魔数 + 结构
/// 完整性」校验：文件头必须匹配声明的格式，且声明长度 / 结束标记必须自洽。
///
/// 返回 `None` 表示通过，否则是失败原因标识（两侧共享，见
/// 行为对照表 `core-rs/fixtures/imageValidation.json`）。
pub(crate) fn image_validation_failure(bytes: &[u8], media_type: &str) -> Option<&'static str> {
    match media_type {
        "image/png" => validate_png(bytes),
        "image/jpeg" => validate_jpeg(bytes),
        "image/gif" => validate_gif(bytes),
        "image/webp" => validate_webp(bytes),
        "image/bmp" => validate_bmp(bytes),
        _ => Some("unsupported"),
    }
}

/// 失败原因标识 -> 工具错误消息里的英文说明（逐字锁定）
pub(crate) fn image_validation_reason_text(reason: &str) -> &'static str {
    match reason {
        "signature" => "file signature does not match the format",
        "truncated" => "declared length exceeds the actual file size",
        "missing-end-marker" => "missing the end-of-image marker",
        "trailing-data" => "extra bytes after the end-of-image marker",
        "malformed" => "malformed image structure",
        _ => "unsupported image type",
    }
}

/// PNG 文件签名（8 字节）
pub(crate) const PNG_SIGNATURE: [u8; 8] = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];

/// PNG 里承载文本注释的块类型（作者 / 生成软件 / 提示词等，与像素无关）
pub(crate) const PNG_TEXT_CHUNK_TYPES: [[u8; 4]; 3] = [*b"tEXt", *b"zTXt", *b"iTXt"];

/// 逐块遍历 PNG（前置：签名已匹配），返回 `(块起点, 块尾后一位, 块类型)` 列表。
///
/// 块格式为「长度(4, BE) + 类型(4) + 数据(length) + CRC(4)」。校验与文本块剥离共用
/// 这一份遍历——「块边界」判断的行为对照表是 `core-rs/fixtures/pngTextChunkStrip.json`。
pub(crate) fn png_chunk_bounds(bytes: &[u8]) -> Result<Vec<(usize, usize, [u8; 4])>, &'static str> {
    let mut chunks = Vec::new();
    let mut offset = PNG_SIGNATURE.len();
    loop {
        // 连块头（长度 + 类型）都不完整：后面不可能再有 IEND
        if offset + 8 > bytes.len() {
            return Err("missing-end-marker");
        }
        let length = u32::from_be_bytes([
            bytes[offset],
            bytes[offset + 1],
            bytes[offset + 2],
            bytes[offset + 3],
        ]) as u64;
        let end = offset as u64 + 12 + length;
        if end > bytes.len() as u64 {
            return Err("truncated");
        }
        let end = end as usize;
        let chunk_type = [
            bytes[offset + 4],
            bytes[offset + 5],
            bytes[offset + 6],
            bytes[offset + 7],
        ];
        if &chunk_type == b"IEND" {
            if length != 0 {
                return Err("malformed");
            }
            if end != bytes.len() {
                return Err("trailing-data");
            }
            chunks.push((offset, end, chunk_type));
            return Ok(chunks);
        }
        chunks.push((offset, end, chunk_type));
        offset = end;
    }
}

/// PNG：签名 + 逐块走到 IEND（块长度自洽、IEND 是最后一块且长度为 0）
pub(crate) fn validate_png(bytes: &[u8]) -> Option<&'static str> {
    if !bytes.starts_with(&PNG_SIGNATURE) {
        return Some("signature");
    }
    png_chunk_bounds(bytes).err()
}

/// 剥离 PNG 的文本元数据块（`tEXt` / `zTXt` / `iTXt`），返回发给 LLM 的载荷。
///
/// 这三类块只承载文本注释，对模型看图没有价值，却可能让 base64 载荷膨胀到数百 KB。
/// 整块移除不触碰保留块的字节，因此保留块的 CRC 仍然有效、图片渲染结果不变；块类型
/// 按 ASCII 精确匹配（大小写敏感），与块出现的位置、数量无关；没有可剥离的块时原样
/// 返回输入字节。行为对照表在
/// `core-rs/fixtures/pngTextChunkStrip.json`。
///
/// 前置条件：`bytes` 已通过 [`image_validation_failure`]（结构自洽）。
pub(crate) fn strip_png_text_chunks(bytes: &[u8]) -> Result<Vec<u8>, &'static str> {
    let chunks = png_chunk_bounds(bytes)?;
    if !chunks
        .iter()
        .any(|(_, _, chunk_type)| PNG_TEXT_CHUNK_TYPES.contains(chunk_type))
    {
        return Ok(bytes.to_vec());
    }

    // 签名不属于任何块，单独保留在最前
    let mut payload = Vec::with_capacity(bytes.len());
    payload.extend_from_slice(&bytes[..PNG_SIGNATURE.len()]);
    for (start, end, chunk_type) in chunks {
        if PNG_TEXT_CHUNK_TYPES.contains(&chunk_type) {
            continue;
        }
        payload.extend_from_slice(&bytes[start..end]);
    }
    Ok(payload)
}

/// JPEG：SOI（FF D8）+ 紧随的标记前缀 FF，且以 EOI（FF D9）收尾
pub(crate) fn validate_jpeg(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() < 4 || bytes[0] != 0xff || bytes[1] != 0xd8 || bytes[2] != 0xff {
        return Some("signature");
    }
    let end = bytes.len();
    if bytes[end - 2] != 0xff || bytes[end - 1] != 0xd9 {
        return Some("missing-end-marker");
    }
    None
}

/// GIF：GIF87a / GIF89a 头 + 逻辑屏幕描述符 + trailer 0x3B
pub(crate) fn validate_gif(bytes: &[u8]) -> Option<&'static str> {
    if !(bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) {
        return Some("signature");
    }
    // 头之后还有 7 字节逻辑屏幕描述符；不足即结构不完整
    if bytes.len() < 13 {
        return Some("truncated");
    }
    if bytes[bytes.len() - 1] != 0x3b {
        return Some("missing-end-marker");
    }
    None
}

/// WebP：RIFF 容器 + `WEBP` 四字符码，且 RIFF 声明长度与实际文件长度一致
pub(crate) fn validate_webp(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WEBP" {
        return Some("signature");
    }
    // RIFF 的长度字段不含前 8 字节（'RIFF' + 长度本身）
    let declared = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as u64 + 8;
    if declared > bytes.len() as u64 {
        return Some("truncated");
    }
    if declared < bytes.len() as u64 {
        return Some("trailing-data");
    }
    None
}

/// BMP：`BM` 头 + 文件头里声明的文件长度与实际长度一致
pub(crate) fn validate_bmp(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() < 14 || &bytes[0..2] != b"BM" {
        return Some("signature");
    }
    let declared = u32::from_le_bytes([bytes[2], bytes[3], bytes[4], bytes[5]]) as u64;
    // 文件头本身就有 14 字节，声明比它还短说明结构不合法
    if declared < 14 {
        return Some("malformed");
    }
    if declared > bytes.len() as u64 {
        return Some("truncated");
    }
    if declared < bytes.len() as u64 {
        return Some("trailing-data");
    }
    None
}

/// 文件大小展示（对齐 `limits.ts` 的 `formatFileSize`）
///
/// `toFixed(1)` 走 [`util::js_to_fixed_1`]：`262400 B = 256.25 KB` 必须格式化成
/// `256.3 KB`（Rust 的 `{:.1}` 会给 `256.2`）。
pub(crate) fn format_file_size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{} KB", util::js_to_fixed_1(bytes as f64 / 1024.0))
    } else {
        format!(
            "{} MB",
            util::js_to_fixed_1(bytes as f64 / (1024.0 * 1024.0))
        )
    }
}

// ==================== 二进制判定（逐分支移植 `isbinaryfile`） ====================

/// `isbinaryfile` 的扫描窗口
pub(crate) const BINARY_MAX_BYTES: usize = 512;
/// 为 UTF-8 多字节序列预留的额外字节
pub(crate) const BINARY_UTF8_BOUNDARY_RESERVE: usize = 3;

/// 无 BOM 的 UTF-16 探测（对齐 `isbinaryfile` 的 `detectUtf16NoBom`）
pub(crate) fn detect_utf16_no_bom(buffer: &[u8], bytes_read: usize) -> Option<&'static str> {
    if bytes_read < 4 {
        return None;
    }
    let scan = bytes_read.min(BINARY_MAX_BYTES);
    let mut nulls_at_even = 0usize;
    let mut nulls_at_odd = 0usize;
    for (index, byte) in buffer.iter().take(scan).enumerate() {
        if *byte == 0 {
            if index % 2 == 0 {
                nulls_at_even += 1;
            } else {
                nulls_at_odd += 1;
            }
        }
    }
    let total = nulls_at_even + nulls_at_odd;
    if (total as f64) > scan as f64 * 0.3 && (total as f64) < scan as f64 * 0.7 {
        if nulls_at_odd > nulls_at_even * 3 {
            return Some("utf-16le");
        }
        if nulls_at_even > nulls_at_odd * 3 {
            return Some("utf-16be");
        }
    }
    None
}

/// 指定编码下是否为文本（对齐 `isbinaryfile` 的 `isTextWithEncodingHint`；
/// Read 只会在探测到无 BOM 的 UTF-16 时走这里）。
pub(crate) fn is_text_with_encoding_hint(buffer: &[u8], bytes_read: usize, encoding: &str) -> bool {
    let scan = bytes_read.min(BINARY_MAX_BYTES);
    if encoding == "utf-16" || encoding == "utf-16le" || encoding == "utf-16be" {
        let mut index = 0usize;
        while index < scan {
            let byte1 = buffer[index];
            let byte2 = if index + 1 < scan {
                buffer[index + 1]
            } else {
                0
            };
            if encoding == "utf-16le" || encoding == "utf-16" {
                if byte2 == 0
                    && byte1 < 0x20
                    && byte1 != 0x09
                    && byte1 != 0x0A
                    && byte1 != 0x0D
                    && byte1 != 0x00
                {
                    return false;
                }
            }
            if encoding == "utf-16be" || encoding == "utf-16" {
                if byte1 == 0
                    && byte2 < 0x20
                    && byte2 != 0x09
                    && byte2 != 0x0A
                    && byte2 != 0x0D
                    && byte2 != 0x00
                {
                    return false;
                }
            }
            index += 2;
        }
        return true;
    }
    false
}

/// `isbinaryfile` 的 Reader（只保留判定需要的游标语义）
pub(crate) struct BinaryProbeReader<'a> {
    buffer: &'a [u8],
    size: usize,
    offset: usize,
    error: bool,
}

impl<'a> BinaryProbeReader<'a> {
    fn next_byte(&mut self) -> u8 {
        if self.offset == self.size || self.error {
            self.error = true;
            return 0xff;
        }
        let byte = self.buffer[self.offset];
        self.offset += 1;
        byte
    }

    fn skip(&mut self, len: usize) {
        if len > self.size.saturating_sub(self.offset) {
            self.error = true;
            return;
        }
        self.offset += len;
    }

    fn read_var_int(&mut self) -> u32 {
        let mut index = 0u32;
        let mut var_int = 0u32;
        while !self.error {
            let byte = self.next_byte();
            // JS 的 `<<` 取模 32，这里用 wrapping_shl 复刻
            var_int |= ((byte & 0x7f) as u32).wrapping_shl(7 * index);
            if byte & 0x80 == 0 {
                break;
            }
            if index >= 10 {
                self.error = true;
                break;
            }
            index += 1;
        }
        var_int
    }

    fn read_message(&mut self) -> bool {
        let var_int = self.read_var_int();
        match var_int & 0x7 {
            0 => {
                self.read_var_int();
                true
            }
            1 => {
                self.skip(8);
                true
            }
            2 => {
                let len = self.read_var_int() as usize;
                self.skip(len);
                true
            }
            5 => {
                self.skip(4);
                true
            }
            _ => false,
        }
    }
}

/// 看起来像 Google Protobuf 文件（对齐 `isbinaryfile` 的 `isBinaryProto`）
pub(crate) fn is_binary_proto(buffer: &[u8], total_bytes: usize) -> bool {
    let mut reader = BinaryProbeReader {
        buffer,
        size: total_bytes,
        offset: 0,
        error: false,
    };
    let mut messages = 0usize;
    loop {
        if !reader.read_message() && !reader.error {
            return false;
        }
        if reader.error {
            break;
        }
        messages += 1;
    }
    messages > 0
}

/// 二进制判定（逐分支移植 `isbinaryfile` 的 `isBinaryCheck`，只读前 512 字节）。
///
/// 判定项：BOM / `%PDF-` / 无 BOM 的
/// UTF-16 / 可疑字节比例 / protobuf 嗅探。图片分支也在这个判定之内——
/// 扩展名像图片但内容是文本时按文本读。
pub(crate) fn is_binary_content(bytes: &[u8]) -> bool {
    if bytes.is_empty() {
        return false;
    }
    let bytes_read = bytes
        .len()
        .min(BINARY_MAX_BYTES + BINARY_UTF8_BOUNDARY_RESERVE);
    let buffer = &bytes[..bytes_read];
    let total_bytes = bytes_read;
    let scan_bytes = total_bytes.min(BINARY_MAX_BYTES);

    // UTF-8 BOM
    if bytes_read >= 3 && buffer[0] == 0xef && buffer[1] == 0xbb && buffer[2] == 0xbf {
        return false;
    }
    // UTF-32 BOM
    if bytes_read >= 4
        && buffer[0] == 0x00
        && buffer[1] == 0x00
        && buffer[2] == 0xfe
        && buffer[3] == 0xff
    {
        return false;
    }
    // UTF-32 LE BOM
    if bytes_read >= 4
        && buffer[0] == 0xff
        && buffer[1] == 0xfe
        && buffer[2] == 0x00
        && buffer[3] == 0x00
    {
        return false;
    }
    // GB BOM
    if bytes_read >= 4
        && buffer[0] == 0x84
        && buffer[1] == 0x31
        && buffer[2] == 0x95
        && buffer[3] == 0x33
    {
        return false;
    }
    // PDF
    if total_bytes >= 5 && &buffer[..5] == b"%PDF-" {
        return true;
    }
    // UTF-16 BE BOM
    if bytes_read >= 2 && buffer[0] == 0xfe && buffer[1] == 0xff {
        return false;
    }
    // UTF-16 LE BOM
    if bytes_read >= 2 && buffer[0] == 0xff && buffer[1] == 0xfe {
        return false;
    }
    // 无 BOM 的 UTF-16：按探测到的编码校验
    if let Some(encoding) = detect_utf16_no_bom(buffer, bytes_read) {
        return !is_text_with_encoding_hint(buffer, bytes_read, encoding);
    }

    let mut suspicious_bytes = 0usize;
    let mut index = 0usize;
    while index < scan_bytes {
        let byte = buffer[index];
        if byte == 0 {
            return true;
        }
        if (byte < 7 || byte > 14) && (byte < 32 || byte > 127) {
            let continuation = |value: u8| value >= 0x80 && value <= 0xbf;
            if (0xc0..=0xdf).contains(&byte) && index + 1 < total_bytes {
                index += 1;
                if continuation(buffer[index]) {
                    index += 1;
                    continue;
                }
            } else if (0xe0..=0xef).contains(&byte) && index + 2 < total_bytes {
                index += 1;
                if continuation(buffer[index]) && continuation(buffer[index + 1]) {
                    index += 2;
                    continue;
                }
            } else if (0xf0..=0xf7).contains(&byte) && index + 3 < total_bytes {
                index += 1;
                if continuation(buffer[index])
                    && continuation(buffer[index + 1])
                    && continuation(buffer[index + 2])
                {
                    index += 3;
                    continue;
                }
            }
            suspicious_bytes += 1;
            if index >= 32 && suspicious_bytes * 100 / scan_bytes > 10 {
                return true;
            }
        }
        index += 1;
    }
    if suspicious_bytes * 100 / scan_bytes > 10 {
        return true;
    }
    if suspicious_bytes > 1 && is_binary_proto(buffer, scan_bytes) {
        return true;
    }
    false
}

// ==================== Read 窗口与输出格式 ====================

/// Read 的窗口渲染：按单行长度与结果总字符上限选出窗口，渲染成 `N|text` 行号 + 续读 footer。
///
/// 预算按 **UTF-16 code unit** 计（对齐 JS `.length`），行号前缀与 footer 都算在内：
/// 上限约束的是模型实际拿到的文本，只算正文会把结果越过 `READ_MAX_RESULT_CHARS`。
/// 截断落在整行边界上，续读靠 footer 的 `Use offset=N to continue.`——Read 的续读
/// 入口就在结果里，不需要落盘副本，因此 `cap_tool_result` 对 Read 原样放行。
/// 文本路径与 xlsx 路径共用。
pub(crate) fn render_read_window(lines: &[&str], start_line: usize, total_lines: usize) -> String {
    let mut kept: Vec<String> = Vec::new();
    let mut used = 0usize;
    // 只有结果预算（`READ_MAX_RESULT_CHARS`）截断才标注 `Output capped.`：
    // 调用方给的 `limit` 是「按窗口取」，多一行少一行不影响可读性。
    let mut capped_by_budget = false;
    for (index, raw_line) in lines.iter().enumerate() {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        // 按 JS `.length`（UTF-16 code unit）判定与截断。
        let text = if util::utf16_len(line) > READ_MAX_LINE_CHARS {
            format!(
                "{}... (line truncated to {READ_MAX_LINE_CHARS} chars)",
                util::truncate_chars(line, READ_MAX_LINE_CHARS)
            )
        } else {
            line.to_string()
        };
        let numbered = format!("{}|{text}", start_line + index + 1);
        let separator = if kept.is_empty() { 0 } else { 1 };
        // 这一行之后还有内容（窗口外的后续行也算）时，后面必然跟 footer，先留出位置。
        let more_after = index + 1 < lines.len() || start_line + index + 1 < total_lines;
        let reserve = if more_after {
            READ_FOOTER_RESERVE_CHARS
        } else {
            0
        };
        let chars = separator + util::utf16_len(&numbered);
        if used + chars + reserve > READ_MAX_RESULT_CHARS {
            capped_by_budget = true;
            break;
        }
        used += chars;
        kept.push(numbered);
    }
    let line_count = kept.len();
    let last_shown_line = start_line + line_count;
    let mut rendered = if kept.is_empty() {
        // 窗口为空（offset 越过文件尾、xlsx 无数据行）时仍给出起点行号，
        // 与行号前缀口径一致（`99|` 表示第 99 行就是空内容）。
        format!("{}|", start_line + 1)
    } else {
        kept.join("\n")
    };
    if line_count > 0 && last_shown_line < total_lines {
        let cap_note = if capped_by_budget {
            "Output capped. "
        } else {
            ""
        };
        rendered.push_str(&format!(
            "\n({cap_note}Showing lines {}-{last_shown_line} of {total_lines}. Use offset={} to continue.)",
            start_line + 1,
            last_shown_line + 1,
        ));
    }
    rendered
}

// ==================== xlsx / xlsm ====================

/// xlsx 文件一次最多读取的行数
pub(crate) const XLSX_MAX_LINES: usize = 50;
/// 单列最大宽度（避免极端情况撑爆输出）
pub(crate) const XLSX_MAX_COL_WIDTH: usize = 120;

/// ECMAScript `Number.prototype.toString()` 口径（ryu-js）。
pub(crate) fn js_number_string(value: f64) -> String {
    let mut buffer = ryu_js::Buffer::new();
    buffer.format(value).to_string()
}

/// f64 → JSON 数字；NaN / ±Infinity 无法表示时退化为 JS `String()` 文本。
pub(crate) fn js_number_value(value: f64) -> Value {
    match serde_json::Number::from_f64(value) {
        Some(number) => Value::Number(number),
        None => Value::String(js_number_string(value)),
    }
}

/// 单元格 → `sheet_to_json({ header: 1, defval: '' })` 的等价 JS 值。
pub(crate) fn xlsx_cell_value(cell: &calamine::Data) -> Value {
    use calamine::Data;
    match cell {
        Data::Empty => Value::String(String::new()),
        Data::String(text) => Value::String(text.clone()),
        Data::Float(value) => js_number_value(*value),
        Data::Int(value) => js_number_value(*value as f64),
        Data::Bool(value) => Value::Bool(*value),
        // 不带 cellDates 读取时 npm 返回日期序列号（数字），`String()` 即序列号文本
        Data::DateTime(value) => js_number_value(value.as_f64()),
        Data::DateTimeIso(text) | Data::DurationIso(text) => Value::String(text.clone()),
        // 观察：npm `sheet_to_json` 对错误单元格返回 ''（等价 defval）
        Data::Error(_) => Value::String(String::new()),
    }
}

/// JS `String(cell ?? '')`
pub(crate) fn js_cell_string(cell: &Value) -> String {
    match cell {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        Value::Number(number) => match number.as_f64() {
            Some(value) => js_number_string(value),
            None => number.to_string(),
        },
        Value::Bool(value) => value.to_string(),
        other => util::js_string(other),
    }
}

/// JS `row.every(cell => cell === '' || cell === undefined || cell === null)`
pub(crate) fn is_row_empty(row: &[Value]) -> bool {
    row.iter()
        .all(|cell| cell.is_null() || matches!(cell, Value::String(text) if text.is_empty()))
}

/// JS `getLastNonEmptyColIndex`
pub(crate) fn last_non_empty_col_index(data: &[&Vec<Value>]) -> usize {
    let mut max_col = 0usize;
    for row in data {
        for index in (0..row.len()).rev() {
            if !is_row_empty(std::slice::from_ref(&row[index])) {
                if index > max_col {
                    max_col = index;
                }
                break;
            }
        }
    }
    max_col
}

/// `readXlsxContent` 的格式化部分：过滤空行、去尾部空列、对齐列宽、`Row N:` 文本。
///
/// 窗口按 `render_read_window` 的同一套单行长度 / 结果上限渲染。
pub(crate) fn format_xlsx_data(
    data: &[Vec<Value>],
    offset: Option<u64>,
    limit: Option<u64>,
) -> String {
    let non_empty: Vec<&Vec<Value>> = data.iter().filter(|row| !is_row_empty(row)).collect();
    let total_lines = non_empty.len();
    let last_col = last_non_empty_col_index(&non_empty);
    let trimmed: Vec<Vec<Value>> = non_empty
        .iter()
        .map(|row| {
            let end = (last_col + 1).min(row.len());
            row[..end].to_vec()
        })
        .collect();

    // offset 为 1-based 行号（0/1 都映射到第一行）；limit 受 XLSX_MAX_LINES 约束
    let first_line = offset
        .map(|value| value.saturating_sub(1) as usize)
        .unwrap_or(0);
    let effective_limit = limit
        .map(|value| (value as usize).min(XLSX_MAX_LINES))
        .unwrap_or(XLSX_MAX_LINES);
    let end_line = (first_line + effective_limit).min(total_lines);
    let selected: &[Vec<Value>] = if first_line < total_lines {
        &trimmed[first_line..end_line.max(first_line)]
    } else {
        &[]
    };

    let max_cols = selected.iter().map(Vec::len).max().unwrap_or(0);
    let mut col_widths = vec![0usize; max_cols];
    for col in 0..max_cols {
        let mut max_width = 0usize;
        for row in selected {
            let value = js_cell_string(row.get(col).unwrap_or(&Value::String(String::new())));
            max_width = max_width.max(util::utf16_len(&value));
        }
        col_widths[col] = max_width.min(XLSX_MAX_COL_WIDTH);
    }

    let mut lines: Vec<String> = Vec::with_capacity(selected.len());
    for (index, row) in selected.iter().enumerate() {
        let line_num = first_line + index + 1;
        let cells: Vec<String> = row
            .iter()
            .enumerate()
            .map(|(col, cell)| {
                let value = js_cell_string(cell);
                let width = col_widths.get(col).copied().unwrap_or(0);
                let pad = width.saturating_sub(util::utf16_len(&value));
                format!("{value}{}", " ".repeat(pad))
            })
            .collect();
        lines.push(format!("Row {line_num}: {}", cells.join(" | ")));
    }

    let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
    render_read_window(&refs, first_line, total_lines)
}

/// 读取 xlsx/xlsm。
/// 从**字节**解析工作簿。
///
/// 收字节而不是路径：隔离会话的文件在代理的挂载命名空间里，Core 自己 `open()` 看到的是
/// 磁盘（视图对它是空的）。字节由 `ToolContext::read_bytes` 取来——隔离会话经代理、其余
/// 直接 `std::fs`，解析这一层不需要知道来源。
pub(crate) fn read_xlsx_content(
    bytes: &[u8],
    path: &Path,
    offset: Option<u64>,
    limit: Option<u64>,
    sheet_name: Option<&str>,
) -> Result<String, String> {
    use calamine::{open_workbook_auto_from_rs, Reader};
    let _ = path;

    let mut workbook = open_workbook_auto_from_rs(std::io::Cursor::new(bytes.to_vec()))
        .map_err(|err| err.to_string())?;
    let mut all_sheet_names: Vec<String> = workbook.sheet_names();
    all_sheet_names.retain(|name| name != "WpsReserved_CellImgList");

    if all_sheet_names.is_empty() {
        return Ok(render_read_window(
            &["(Empty workbook - no sheets found)"],
            0,
            1,
        ));
    }

    let target_sheet = match sheet_name {
        Some(name) if !all_sheet_names.iter().any(|candidate| candidate == name) => {
            let message = format!(
                "Sheet \"{name}\" not found. Available sheets: {}",
                all_sheet_names.join(", ")
            );
            return Ok(render_read_window(&[message.as_str()], 0, 1));
        }
        Some(name) => name.to_string(),
        None => all_sheet_names[0].clone(),
    };

    let range = workbook
        .worksheet_range(&target_sheet)
        .map_err(|err| err.to_string())?;
    let data: Vec<Vec<Value>> = range
        .rows()
        .map(|row| row.iter().map(xlsx_cell_value).collect())
        .collect();
    Ok(format_xlsx_data(&data, offset, limit))
}

pub(crate) fn run_read(input: &Value, ctx: &ToolContext) -> ToolOutcome {
    // 支持 file_path 与 path 两种参数名（空串是假值，会回退到 path）。
    let file_path = input_str(input, "file_path")
        .filter(|value| !value.is_empty())
        .or_else(|| input_str(input, "path").filter(|value| !value.is_empty()));
    let Some(file_path) = file_path else {
        return ToolOutcome::Error("file_path is required and must be a string".to_string());
    };
    // 真实路径（对用户可见、用于输出与 diff）与 IO 路径（隔离视图里是视图内路径）
    let path = expand_path(&ctx.cwd, &file_path);
    // 读侧解析只挡「视图不可用」：工作区外的路径回退到真实磁盘内容，不作范围校验
    // （`docs/core/conversation-work-view.md` 第 5 节）；真正的 IO 走下面的 `ctx.*` 原语
    if let Err(reason) = ctx.read_path(&path) {
        return ToolOutcome::Error(format!("Read: {reason}"));
    }

    let limit = input_u64(input, "limit");
    if let Some(limit) = limit {
        if limit > READ_MAX_LINES as u64 {
            return ToolOutcome::Error(format!(
                "limit must be less than or equal to {READ_MAX_LINES}"
            ));
        }
    }
    let offset = input_u64(input, "offset");
    let media_type = is_image_extension(&path);
    let ext = path
        .extension()
        .and_then(|value| value.to_str())
        .map(|value| format!(".{}", value.to_lowercase()))
        .unwrap_or_default();
    let is_xlsx = ext == ".xlsx" || ext == ".xlsm";

    // 整文件读取（未传 limit）时先做 256KB 上限检查；xlsx / 图片文件豁免。
    if limit.is_none() && !is_xlsx && media_type.is_none() {
        if let Ok(facts) = ctx.stat_path(&path) {
            if facts.is_file && facts.size > READ_MAX_SIZE_BYTES {
                return ToolOutcome::Error(format!(
                    "File ({}) exceeds maximum allowed size ({}). Use offset and limit parameters to read specific portions of the file.",
                    format_file_size(facts.size),
                    format_file_size(READ_MAX_SIZE_BYTES),
                ));
            }
        }
    }

    // 存在性与类型判断一律经 `stat_path`（隔离会话里它走代理）：视图的基线与改动都在
    // 那个命名空间里，答案只能由视图给出。这里曾用真实路径判断，导致视图里刚写出的
    // 文件被判成不存在（`docs/architecture/principles.md` 铁律 4.4：一份事实只有一个
    // 读取点，工具看到的文件系统就是视图）。
    let facts = match ctx.stat_path(&path) {
        Ok(facts) => facts,
        Err(err) => return ToolOutcome::Error(format!("Read failed: {err}")),
    };
    if !facts.exists {
        return ToolOutcome::Error(format!("File not found: {}", path.display()));
    }

    // `isbinaryfile` 对非普通文件（目录 / 设备等）抛
    // `Path provided was not a file!`。此前直接 `fs::read` 会返回平台相关的
    // 权限 / EISDIR 文案（Windows 是「拒绝访问。(os error 5)」）。
    if !facts.is_file {
        return ToolOutcome::Error("Path provided was not a file!".to_string());
    }

    // xlsx / xlsm：绕过二进制检查与常规文本读取
    if is_xlsx {
        let sheet = input_str(input, "sheet").filter(|value| !value.is_empty());
        // 代理代执行时不能给它一条「看起来是本机路径」的实参去打开——xlsx 解析需要
        // 字节，因此先把文件读过来再在本地解析。
        let bytes = match ctx.read_bytes(&path) {
            Ok(bytes) => bytes,
            Err(err) => return ToolOutcome::Error(format!("Read failed: {err}")),
        };
        return match read_xlsx_content(&bytes, &path, offset, limit, sheet.as_deref()) {
            Ok(result) => ToolOutcome::Success(result),
            Err(err) => ToolOutcome::Error(err),
        };
    }

    let bytes = match ctx.read_bytes(&path) {
        Ok(bytes) => bytes,
        Err(err) => return ToolOutcome::Error(format!("Read failed: {err}")),
    };

    if is_binary_content(&bytes) {
        // 只有**内容确实是二进制**的图片才走 image content block；
        // 扩展名像图片但内容是文本时按文本读（图片分支在二进制判定之内）。
        if let Some(media_type) = media_type {
            if bytes.len() as u64 > READ_MAX_IMAGE_BYTES {
                return ToolOutcome::Error(format!(
                    "Image file too large to read: {file_path} ({} bytes, max 15MB)",
                    bytes.len()
                ));
            }
            // 扩展名不是事实：内容与扩展名声明的格式不符时不发 image block，
            // 否则 provider 会因非法图片整轮报错（对照表 `core-rs/fixtures/imageValidation.json`）
            if let Some(reason) = image_validation_failure(&bytes, media_type) {
                return ToolOutcome::Error(format!(
                    "Invalid image file: {file_path}. The content is not a valid {media_type} image ({}).",
                    image_validation_reason_text(reason)
                ));
            }
            // 以 image content block 返回（模型直接看到图片），而不是把 base64 拼成文本。
            // PNG 的文本注释块与像素无关，发送前整块剥离（磁盘文件不动）。
            let payload = if media_type == "image/png" {
                match strip_png_text_chunks(&bytes) {
                    Ok(payload) => payload,
                    // 上方校验已通过，走到这里说明遍历与校验漂移
                    Err(reason) => {
                        return ToolOutcome::Error(format!(
                            "Invalid image file: {file_path}. The content is not a valid {media_type} image ({}).",
                            image_validation_reason_text(reason)
                        ))
                    }
                }
            } else {
                bytes
            };
            return ToolOutcome::SuccessBlocks(json!([{
                "type": "image",
                "source": {
                    "type": "base64",
                    "media_type": media_type,
                    "data": base64_encode(&payload),
                },
            }]));
        }
        return ToolOutcome::Error(format!(
            "Cannot read binary file: {file_path}. This tool only supports text and common image files."
        ));
    }

    // 整体读取后按 `\n` 切分（保留末尾空行），再取 offset/limit 窗口。
    let file_content = String::from_utf8_lossy(&bytes).to_string();
    let lines: Vec<&str> = file_content.split('\n').collect();
    let total_lines = lines.len();
    let first_line = offset
        .map(|value| value.saturating_sub(1) as usize)
        .unwrap_or(0);
    let end_line = limit
        .map(|value| (first_line + value as usize).min(total_lines))
        .unwrap_or(total_lines);
    let selected: &[&str] = if first_line < total_lines {
        let end = end_line.max(first_line).min(total_lines);
        &lines[first_line..end]
    } else {
        &[]
    };

    // 文本分支成功即登记「模型读过这份内容」（specs/038 FR-001）：指纹按**整份**
    // 文件原始字节算，与 offset / limit 无关——片段 Read 也是拿整份内容做判定，
    // 否则窗口内的编辑无法与窗口外的外部改动区分。图片 / xlsx / 二进制 / 超限
    // 分支在上面已返回，不建立记录（它们不能被 Edit / Write 按文本编辑）。
    crate::read_guard::record_read(&ctx.session_id, &ctx.cwd, &path, &bytes);

    ToolOutcome::Success(render_read_window(selected, first_line, total_lines))
}

/// 标准 base64 编码（RFC 4648，带 `=` 补齐）
pub(crate) fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}
