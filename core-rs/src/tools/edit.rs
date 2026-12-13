//! Write / Edit 工具：落盘、唯一匹配与 diff 字段。
//!
//! 由 `src/tools.rs` 声明为子模块；父模块与兄弟模块的条目经 `use super::…` 引入。

use super::*;
use serde_json::json;

// ==================== Write ====================

pub(crate) fn run_write(input: &Value, ctx: &ToolContext) -> ToolOutcome {
    // `!file_path` 视为缺参（空串也是假值）
    let Some(file_path) = input_str(input, "file_path").filter(|value| !value.is_empty()) else {
        return ToolOutcome::Error("file_path is required and must be a string".to_string());
    };
    let Some(content) = input.get("content").and_then(Value::as_str) else {
        return ToolOutcome::Error("content is required".to_string());
    };
    // 真实路径（对用户可见、用于输出与 diff）与 IO 路径（隔离视图里是视图内路径）
    let path = expand_path(&ctx.cwd, &file_path);
    // 路径解析只为校验它落在工作区内；真正的 IO 走下面的 `ctx.*` 原语
    if let Err(reason) = ctx.io_path(&path) {
        return ToolOutcome::Error(format!("Write: {reason}"));
    }
    // 「文件是否存在」必须经同一条通道问（隔离会话里那是代理的视图，不是 Core 看到的磁盘）
    let action = match ctx.stat_path(&path) {
        Ok(facts) if facts.exists => "update",
        Ok(_) => "create",
        Err(reason) => return ToolOutcome::Error(format!("Write: {reason}")),
    };
    // 写入前的原始内容（文件不存在时为 null），用于 UI 的 diff 展示与回滚
    let before_content = ctx
        .read_bytes(&path)
        .ok()
        .map(|bytes| String::from_utf8_lossy(&bytes).to_string());
    // 读后失效守卫（specs/038 FR-001）：文件存在时必须「本会话读过且内容未变」。
    // 读原始字节而不是 `before_content`：后者在非法 UTF-8 上是 `None`，会被误判成
    // 「文件不存在」而放行覆盖。`before_content` 本身是给 UI 的 diff 用的。
    let before_bytes = ctx.read_bytes(&path).ok();
    if let Some(message) = crate::read_guard::verify(
        &ctx.session_id,
        &ctx.cwd,
        &path,
        &file_path,
        before_bytes.as_deref(),
    ) {
        return ToolOutcome::Error(message);
    }
    // 父目录由 `write_bytes` 负责：隔离会话里它经代理建（Core 自己建在磁盘上，
    // 视图里看不到那条目录）
    match ctx.write_bytes(&path, content.as_bytes()) {
        Ok(()) => {
            // 非 git 工作区内的 md 修改登记（specs/030 FR-004；内部自行判定不满足即返回）
            config::record_md_modification(&ctx.cwd, &path);
            // 写成功后刷新读取记录（specs/038 FR-002）：读回字节，而不是直接用
            // `content.as_bytes()`——记录必须与真实内容一致，否则下一次 Edit 会被自己误拒。
            if let Ok(written) = ctx.read_bytes(&path) {
                crate::read_guard::record_write(&ctx.session_id, &ctx.cwd, &path, &written);
            }
            let line_count = content.split('\n').count();
            let bytes_written = content.len();
            let verb = if action == "create" {
                "Created"
            } else {
                "Updated"
            };
            let mut extra = Map::new();
            extra.insert(
                "beforeContent".to_string(),
                before_content.map(Value::String).unwrap_or(Value::Null),
            );
            ToolOutcome::SuccessWithMeta {
                text: format!(
                    "{verb} file: {file_path}\nLines: {line_count}\nBytes: {bytes_written}"
                ),
                extra,
            }
        }
        Err(err) => ToolOutcome::Error(format!("Write failed: {err}")),
    }
}

// ==================== Edit ====================

/// 把 CRLF 统一成 LF（无 CRLF 时原样返回）
pub(crate) fn normalize_line_endings(text: &str) -> String {
    if text.contains("\r\n") {
        text.replace("\r\n", "\n")
    } else {
        text.to_string()
    }
}

/// 检测文件主换行符是否为 CRLF（CRLF 多于 LF 时为真）
pub(crate) fn uses_crlf(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut crlf = 0usize;
    let mut lf = 0usize;
    for index in 0..bytes.len() {
        if bytes[index] == b'\n' {
            if index > 0 && bytes[index - 1] == b'\r' {
                crlf += 1;
            } else {
                lf += 1;
            }
        }
    }
    crlf > lf
}

/// 按 `\n` 统计行数（空串算 1 行）
pub(crate) fn count_lines(text: &str) -> usize {
    if text.is_empty() {
        1
    } else {
        text.matches('\n').count() + 1
    }
}

/// `replace_all` 入参解析（字符串感知转换）。
///
/// `pub(crate)`：权限阶段的 `Edit` 匹配校验也要用同一口径（见 `edit_match_error`）。
pub(crate) fn resolve_replace_all(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::String(text)) => {
            if text == "false" {
                false
            } else if text == "true" {
                true
            } else {
                !crate::util::js_trim(text).is_empty()
            }
        }
        Some(Value::Bool(value)) => *value,
        Some(Value::Number(number)) => number.as_f64().map(|value| value != 0.0).unwrap_or(false),
        // JS `Boolean(对象/数组)` 恒为 true（对象字面量也是真值）
        Some(_) => true,
    }
}

/// Edit 的匹配校验（两条
/// 前置错误）：`old_string` 在搜索窗口内找不到、或多处匹配且未 `replace_all` 时，
/// `checkPermissions` 直接 deny（**不弹确认框**，也就不会被 auto / risk 放行）。
///
/// 与 `run_edit` 复用同一套 `normalize_line_endings` / `edit_search_window` 逻辑，
/// 保证「权限阶段拒绝」与「执行阶段报错」的文案、边界完全一致。
pub(crate) fn edit_match_error(
    content: &str,
    old_string_raw: &str,
    replace_all: bool,
    offset: Option<u64>,
    limit: Option<u64>,
) -> Option<String> {
    let normalized = normalize_line_endings(content);
    let old_string = normalize_line_endings(old_string_raw);
    let (window_start, window_end) = edit_search_window(&normalized, offset, limit);
    let window = &normalized[window_start..window_end];

    if !window.contains(&old_string) {
        let range_hint = if offset.is_some() || limit.is_some() {
            " within the specified line range"
        } else {
            " in the file"
        };
        return Some(format!(
            "The specified old_string was not found{range_hint}. Please read the file first and use the exact text.\nNote: Read output uses | as separator between line number and content. Make sure NOT to include the line number and the separator | in old_string."
        ));
    }
    let occurrences = if old_string.is_empty() {
        0
    } else {
        window.matches(&old_string).count()
    };
    if !replace_all && occurrences > 1 {
        return Some(format!(
            "The old_string matches {occurrences} locations within the search range. When replace_all is false, old_string must match exactly once. Please include more surrounding context to make old_string unique, or set replace_all to true."
        ));
    }
    None
}

/// `Edit.checkPermissions` 的预览产物。
///
/// 这些字段随 `CoreRequest.toolPermissionRequested` 的 `permResult` 下发：
/// 宿主据此写 tool_use 的 `_meta`（回滚与卡片 diff 用），webview 据此渲染 diff。
pub(crate) struct EditPermissionPreview {
    /// 规范化（LF）后的原文件内容
    pub before_content: String,
    /// 还原原始换行符后的编辑结果
    pub after_content: String,
    pub context_before: Vec<String>,
    pub context_after: Vec<String>,
    /// `CRLF` / `LF`
    pub line_endings: &'static str,
    pub start_line: usize,
    pub end_line: usize,
}

/// 上下文行是否有实际内容
pub(crate) fn is_meaningful_context_line(line: &str) -> bool {
    let trimmed = crate::util::js_trim(line);
    !trimmed.is_empty() && trimmed != "undefined"
}

/// 从指定位置向前收集最多 `max_lines` 个有内容的行（对齐 `getContextLinesBefore`）。
///
/// 第一段是匹配所在行里匹配位置**之前**的部分（可能是半个逻辑行），随后逐行向前。
pub(crate) fn get_context_lines_before(
    content: &str,
    index: usize,
    max_lines: usize,
) -> Vec<String> {
    let mut result: Vec<String> = Vec::new();
    let mut pos = index;
    while result.len() < max_lines && pos > 0 {
        let line_start = content[..pos].rfind('\n').map_or(0, |idx| idx + 1);
        let line = &content[line_start..pos];
        if is_meaningful_context_line(line) {
            result.push(line.to_string());
        }
        if line_start == 0 {
            break;
        }
        pos = line_start - 1;
    }
    result.reverse();
    result
}

/// 从指定位置向后收集最多 `max_lines` 个有内容的行（对齐 `getContextLinesAfter`）。
pub(crate) fn get_context_lines_after(
    content: &str,
    start_index: usize,
    max_lines: usize,
) -> Vec<String> {
    let mut result: Vec<String> = Vec::new();
    let mut pos = start_index.min(content.len());
    while result.len() < max_lines && pos < content.len() {
        let newline_index = content[pos..].find('\n').map(|rel| pos + rel);
        let line_end = newline_index.unwrap_or(content.len());
        let line = &content[pos..line_end];
        if is_meaningful_context_line(line) {
            result.push(line.to_string());
        }
        match newline_index {
            Some(index) => pos = index + 1,
            None => break,
        }
    }
    result
}

/// Edit 的权限预览：
/// 与 `edit_match_error` / `run_edit` 共用同一套匹配、替换、行号口径，只读不写盘。
pub(crate) fn edit_permission_preview(
    content: &str,
    old_string_raw: &str,
    new_string_raw: &str,
    replace_all: bool,
    offset: Option<u64>,
    limit: Option<u64>,
) -> Result<EditPermissionPreview, String> {
    if let Some(message) = edit_match_error(content, old_string_raw, replace_all, offset, limit) {
        return Err(message);
    }
    let normalized = normalize_line_endings(content);
    let old_string = normalize_line_endings(old_string_raw);
    let new_string = normalize_line_endings(new_string_raw);
    let (window_start, window_end) = edit_search_window(&normalized, offset, limit);
    let window = &normalized[window_start..window_end];
    let first_match_local = if old_string.is_empty() {
        0
    } else {
        window.find(&old_string).unwrap_or(0)
    };
    let replaced_window = if old_string.is_empty() {
        if replace_all {
            // JS `searchContent.split('').join(newString)`：在字符之间插入
            let mut joined = String::new();
            for (index, ch) in window.chars().enumerate() {
                if index > 0 {
                    joined.push_str(&new_string);
                }
                joined.push(ch);
            }
            joined
        } else {
            format!("{new_string}{window}")
        }
    } else if replace_all {
        window.replace(&old_string, &new_string)
    } else {
        let index = first_match_local;
        let mut replaced = String::with_capacity(window.len() + new_string.len());
        replaced.push_str(&window[..index]);
        replaced.push_str(&new_string);
        replaced.push_str(&window[index + old_string.len()..]);
        replaced
    };
    let mut new_content = String::with_capacity(normalized.len() + new_string.len());
    new_content.push_str(&normalized[..window_start]);
    new_content.push_str(&replaced_window);
    new_content.push_str(&normalized[window_end..]);

    let first_match_index = window_start + first_match_local;
    let (start_line, end_line) = if old_string.is_empty() {
        let (line, _) = line_range_from_index(&normalized, first_match_index, 0);
        (line, line)
    } else {
        line_range_from_index(&normalized, first_match_index, old_string.len())
    };

    let line_endings = if uses_crlf(content) { "CRLF" } else { "LF" };
    let after_content = if line_endings == "CRLF" {
        new_content.replace('\n', "\r\n")
    } else {
        new_content
    };
    let context_before = get_context_lines_before(&normalized, first_match_index, 4);
    let context_after =
        get_context_lines_after(&normalized, first_match_index + old_string.len(), 4);

    Ok(EditPermissionPreview {
        before_content: normalized,
        after_content,
        context_before,
        context_after,
        line_endings,
        start_line,
        end_line,
    })
}

/// diff 行 token：每行**含**行尾 `\n`，末行无换行时不含
/// （对齐 jsdiff `lineDiff.tokenize` 的 `value.split(/(\n|\r\n)/)` 合并结果）。
///
/// 调用方传入的内容已规范化为 LF，因此这里只需按 `\n` 切。
pub(crate) fn diff_line_tokens(text: &str) -> Vec<&str> {
    if text.is_empty() {
        Vec::new()
    } else {
        text.split_inclusive('\n').collect()
    }
}

/// 两个 token 序列的最长公共子序列长度；超过 `LCS_CELL_LIMIT` 时返回 `None`
/// （调用方回退到按行数近似，避免病态输入把消费线程拖死）。
pub(crate) fn lcs_len(a: &[&str], b: &[&str]) -> Option<usize> {
    let (n, m) = (a.len(), b.len());
    if n == 0 || m == 0 {
        return Some(0);
    }
    if n.saturating_mul(m) > LCS_CELL_LIMIT {
        return None;
    }
    let mut previous = vec![0usize; m + 1];
    let mut current = vec![0usize; m + 1];
    for i in 1..=n {
        current[0] = 0;
        for j in 1..=m {
            current[j] = if a[i - 1] == b[j - 1] {
                previous[j - 1] + 1
            } else {
                previous[j].max(current[j - 1])
            };
        }
        std::mem::swap(&mut previous, &mut current);
    }
    Some(previous[m])
}

/// LCS DP 的单元数上限（约 4000×4000 行窗口）。
pub(crate) const LCS_CELL_LIMIT: usize = 16_000_000;

/// 按 1-based 行范围截取内容片段。
///
/// 行定义与 diff 库一致：每行包含行尾换行符；文件末尾无换行符时最后一行不含。
pub(crate) fn slice_by_line_range(content: &str, start_line: usize, end_line: usize) -> String {
    let safe_start = start_line.max(1);
    let safe_end = end_line.max(safe_start);
    if content.is_empty() {
        return String::new();
    }
    // 定位 safe_start 行的起始偏移
    let mut line_start = 0usize;
    let mut line = 1usize;
    while line < safe_start {
        match content[line_start..].find('\n') {
            Some(rel) => {
                line_start += rel + 1;
                line += 1;
            }
            None => return String::new(),
        }
    }
    // 定位 safe_end 行的结束偏移（含该行的行尾换行符）
    let mut line_end = line_start;
    let mut current = safe_start;
    while current <= safe_end {
        match content[line_end..].find('\n') {
            Some(rel) => {
                line_end += rel + 1;
                current += 1;
            }
            None => {
                line_end = content.len();
                break;
            }
        }
    }
    content[line_start..line_end].to_string()
}

/// 编辑区域前后各 3 行的上下文窗口（对齐 `diff.ts` 的 `CONTEXT_LINES`）
pub(crate) const DIFF_CONTEXT_LINES: usize = 3;

/// 增删行数（按 diff 的
/// `getPatchFromContents(...) → countLinesChanged(...)`）。
///
/// jsdiff 的 `structuredPatch` 产出**最短编辑脚本**，因此增删行数由最长公共子序列
/// 唯一确定：`additions = newLines - lcs`、`deletions = oldLines - lcs`。
/// 这里复刻同样的窗口切片（编辑区域前后各 3 行）后再做 LCS，
/// 与「按 old_string / new_string 行数 × 替换次数」的近似口径不同。
pub(crate) fn count_lines_changed(
    old_content: &str,
    new_content: &str,
    old_start_line: usize,
    old_end_line: usize,
    new_start_line: usize,
    new_end_line: usize,
    fallback: (usize, usize),
) -> (usize, usize) {
    let old_window = slice_by_line_range(
        old_content,
        old_start_line.saturating_sub(DIFF_CONTEXT_LINES),
        old_end_line + DIFF_CONTEXT_LINES,
    );
    let new_window = slice_by_line_range(
        new_content,
        new_start_line.saturating_sub(DIFF_CONTEXT_LINES),
        new_end_line + DIFF_CONTEXT_LINES,
    );
    if old_window.is_empty() && new_window.is_empty() {
        return (0, 0);
    }
    let old_tokens = diff_line_tokens(&old_window);
    let new_tokens = diff_line_tokens(&new_window);
    match lcs_len(&old_tokens, &new_tokens) {
        Some(lcs) => (new_tokens.len() - lcs, old_tokens.len() - lcs),
        None => fallback,
    }
}

/// Edit 的搜索窗口（字节区间），对齐 `getSearchWindow`
pub(crate) fn edit_search_window(
    content: &str,
    offset: Option<u64>,
    limit: Option<u64>,
) -> (usize, usize) {
    if offset.is_none() && limit.is_none() {
        return (0, content.len());
    }
    let line_count = count_lines(content);
    let start_line = offset
        .map(|value| value.saturating_sub(1) as usize)
        .unwrap_or(0);
    let end_line = limit
        .map(|value| start_line + value as usize)
        .unwrap_or(line_count)
        .min(line_count);
    if start_line >= line_count || end_line <= start_line {
        return (content.len(), content.len());
    }
    let mut start_index = 0usize;
    for _ in 0..start_line {
        match content[start_index..].find('\n') {
            Some(rel) => start_index += rel + 1,
            None => {
                start_index = content.len();
                break;
            }
        }
    }
    let mut end_index = content.len();
    if end_line < line_count {
        end_index = start_index;
        for _ in start_line..end_line {
            match content[end_index..].find('\n') {
                Some(rel) => end_index += rel + 1,
                None => {
                    end_index = content.len();
                    break;
                }
            }
        }
    }
    (start_index, end_index)
}

/// 匹配片段所在的 1-based 行范围，对齐 `getLineRangeFromIndex`
pub(crate) fn line_range_from_index(
    content: &str,
    start_index: usize,
    length: usize,
) -> (usize, usize) {
    let mut start_line = 1usize;
    let mut pos = 0usize;
    while pos < start_index {
        match content[pos..].find('\n') {
            Some(rel) => {
                let newline_index = pos + rel;
                if newline_index >= start_index {
                    break;
                }
                start_line += 1;
                pos = newline_index + 1;
            }
            None => break,
        }
    }
    let end = (start_index + length).min(content.len());
    let mut old_lines = 1usize;
    pos = start_index;
    while pos < end {
        match content[pos..].find('\n') {
            Some(rel) => {
                let newline_index = pos + rel;
                if newline_index >= end {
                    break;
                }
                old_lines += 1;
                pos = newline_index + 1;
            }
            None => break,
        }
    }
    (start_line, start_line + old_lines - 1)
}

pub(crate) fn run_edit(input: &Value, ctx: &ToolContext) -> ToolOutcome {
    // file_path 空串视为缺参（old_string / new_string
    // 允许空串——空 old_string 是「插入」语义）。
    let Some(file_path) = input_str(input, "file_path").filter(|value| !value.is_empty()) else {
        return ToolOutcome::Error("file_path is required and must be a string".to_string());
    };
    let Some(old_string_raw) = input_str(input, "old_string") else {
        return ToolOutcome::Error("old_string is required".to_string());
    };
    let new_string_raw = input_str(input, "new_string").unwrap_or_default();
    // 字符串感知转换，
    // 而不是 Boolean(value)——`Boolean("false") === true` 会让显式传字符串 "false"
    // 的调用变成全量替换。
    let replace_all = resolve_replace_all(input.get("replace_all"));
    let offset = input_u64(input, "offset");
    let limit = input_u64(input, "limit");
    // 真实路径（对用户可见、用于输出与 diff）与 IO 路径（隔离视图里是视图内路径）
    let path = expand_path(&ctx.cwd, &file_path);
    // 路径解析只为校验它落在工作区内；真正的 IO 走下面的 `ctx.*` 原语
    if let Err(reason) = ctx.io_path(&path) {
        return ToolOutcome::Error(format!("Edit: {reason}"));
    }
    // 先判存在再读：代理侧的读错误只有一段字符串，分不出「文件不存在」与别的失败。
    // 用 `stat_path` 得到的事实区分两条文案——它与读走同一条通道（隔离会话经代理）。
    let exists = match ctx.stat_path(&path) {
        Ok(facts) => facts.exists,
        Err(err) => return ToolOutcome::Error(format!("Edit: read failed: {err}")),
    };
    if !exists {
        // Edit 用 `fs.readFile` 读盘，文件不存在时 Node 抛
        // `ENOENT: no such file or directory, open '<path>'`。此前 Rust 返回
        // 平台相关的 `Edit: read failed: 系统找不到指定的文件。`。
        return ToolOutcome::Error(format!(
            "ENOENT: no such file or directory, open '{}'",
            path.display()
        ));
    }
    let content = match ctx
        .read_bytes(&path)
        .map(|bytes| String::from_utf8_lossy(&bytes).to_string())
    {
        Ok(text) => text,
        Err(err) => return ToolOutcome::Error(format!("Edit: read failed: {err}")),
    };
    // 读后失效判定放在 `read_to_string` 成功之后（specs/038 FR-001）：文件不存在时
    // 要先返回既有 `ENOENT` 文案，不叠加本守卫。这里的 `current` 必然是 `Some`。
    if let Some(message) = crate::read_guard::verify(
        &ctx.session_id,
        &ctx.cwd,
        &path,
        &file_path,
        Some(content.as_bytes()),
    ) {
        return ToolOutcome::Error(message);
    }

    // 统一为 LF 后再匹配/替换（CRLF 文件与模型给出的 LF old_string 才能对上），
    // 写盘前还原原始换行风格。
    let crlf = uses_crlf(&content);
    let normalized = normalize_line_endings(&content);
    let old_string = normalize_line_endings(&old_string_raw);
    let new_string = normalize_line_endings(&new_string_raw);

    let (window_start, window_end) = edit_search_window(&normalized, offset, limit);
    let window = &normalized[window_start..window_end];

    if !window.contains(&old_string) {
        let range_hint = if offset.is_some() || limit.is_some() {
            " within the specified line range"
        } else {
            " in the file"
        };
        return ToolOutcome::Error(format!(
            "The specified old_string was not found{range_hint}. Please read the file first and use the exact text.\nNote: Read output uses | as separator between line number and content. Make sure NOT to include the line number and the separator | in old_string."
        ));
    }

    let occurrences = if old_string.is_empty() {
        0
    } else {
        window.matches(&old_string).count()
    };
    if !replace_all && occurrences > 1 {
        return ToolOutcome::Error(format!(
            "The old_string matches {occurrences} locations within the search range. When replace_all is false, old_string must match exactly once. Please include more surrounding context to make old_string unique, or set replace_all to true."
        ));
    }

    let (replaced_window, replacements_made, first_match_local) = if old_string.is_empty() {
        if replace_all {
            // JS `searchContent.split('').join(newString)`：在字符之间插入
            let chars: Vec<char> = window.chars().collect();
            let mut joined = String::new();
            for (index, ch) in chars.iter().enumerate() {
                if index > 0 {
                    joined.push_str(&new_string);
                }
                joined.push(*ch);
            }
            let count = chars.len().saturating_sub(1);
            (joined, count, 0usize)
        } else {
            (format!("{new_string}{window}"), 1usize, 0usize)
        }
    } else if replace_all {
        (
            window.replace(&old_string, &new_string),
            occurrences,
            window.find(&old_string).unwrap_or(0),
        )
    } else {
        let index = window.find(&old_string).unwrap_or(0);
        let mut replaced = String::with_capacity(window.len() + new_string.len());
        replaced.push_str(&window[..index]);
        replaced.push_str(&new_string);
        replaced.push_str(&window[index + old_string.len()..]);
        (replaced, 1usize, index)
    };

    let mut updated = String::with_capacity(normalized.len() + new_string.len());
    updated.push_str(&normalized[..window_start]);
    updated.push_str(&replaced_window);
    updated.push_str(&normalized[window_end..]);

    // 编辑行号（1-based，与 Read 输出一致）
    let first_match_index = window_start + first_match_local;
    let (start_line, end_line) = if old_string.is_empty() {
        let (line, _) = line_range_from_index(&normalized, first_match_index, 0);
        (line, line)
    } else {
        line_range_from_index(&normalized, first_match_index, old_string.len())
    };
    // 换行符还原（先还原再算 diff：CRLF 文件里 oldContent 是 LF、
    // newContent 是 CRLF，diff 因此把整段都算成变化——这里刻意复刻该行为）。
    if crlf {
        updated = updated.replace('\n', "\r\n");
    }
    // 增删行数：diff 口径（见 `count_lines_changed`）。
    // 先按 diff 窗口计算；窗口过大时回退到「按行数 × 替换次数」的近似值。
    let line_delta = count_lines(&new_string) as i64 - count_lines(&old_string) as i64;
    let (old_end_line, new_end_line) = if replacements_made <= 1 {
        (end_line, (end_line as i64 + line_delta).max(0) as usize)
    } else {
        // replaceAll：窗口终点取搜索窗口内**最后一处**匹配所在行
        let last_match_local = if old_string.is_empty() {
            window.len()
        } else {
            window.rfind(&old_string).unwrap_or(0)
        };
        let last_match_index = window_start + last_match_local;
        let last_end_line =
            line_range_from_index(&normalized, last_match_index, old_string.len()).1;
        (
            last_end_line,
            (last_end_line as i64 + line_delta * replacements_made as i64).max(0) as usize,
        )
    };
    let naive_additions = if new_string.is_empty() {
        0
    } else {
        new_string.split('\n').count() * replacements_made
    };
    let naive_deletions = if old_string.is_empty() {
        0
    } else {
        old_string.split('\n').count() * replacements_made
    };
    let (additions, deletions) = count_lines_changed(
        &normalized,
        &updated,
        start_line,
        old_end_line,
        start_line,
        new_end_line,
        (naive_additions, naive_deletions),
    );

    let line_count = count_lines(&updated);

    match ctx.write_bytes(&path, updated.as_bytes()) {
        Ok(()) => {
            // 非 git 工作区内的 md 修改登记（specs/030 FR-004；内部自行判定不满足即返回）
            config::record_md_modification(&ctx.cwd, &path);
            // 写成功后刷新读取记录（specs/038 FR-002）：同一会话里连续的多次 Edit
            // 不需要插一次 Read；记录用读回的磁盘字节，保证与真实落盘一致。
            if let Ok(written) = ctx.read_bytes(&path) {
                crate::read_guard::record_write(&ctx.session_id, &ctx.cwd, &path, &written);
            }
            let replacement = if replacements_made == 1 {
                "replacement"
            } else {
                "replacements"
            };
            let line_note = if start_line == end_line {
                format!("Edited line {start_line}")
            } else {
                format!("Edited lines {start_line}-{end_line}")
            };
            // 额外字段：
            // `startLine` / `endLine` 供 UI 跳转选中，`beforeContent`（规范化后的
            // 原始内容）供历史恢复时重算 diff。只在 beforeContent 为真值时
            // 才写入该键（空文件编辑时省略）。
            let mut extra = Map::new();
            extra.insert("startLine".to_string(), json!(start_line));
            extra.insert("endLine".to_string(), json!(end_line));
            if !normalized.is_empty() {
                extra.insert("beforeContent".to_string(), Value::String(normalized));
            }
            ToolOutcome::SuccessWithMeta {
                text: format!(
                    "Edited file: {file_path}\nMade {replacements_made} {replacement}\n{line_note}\nLines: {line_count} (+{additions}, -{deletions})"
                ),
                extra,
            }
        }
        Err(err) => ToolOutcome::Error(format!("Edit: write failed: {err}")),
    }
}
