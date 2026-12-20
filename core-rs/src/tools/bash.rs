//! Bash 工具：命令解析、sleep / detach 闸门、超时与后台化、代理执行。
//!
//! 由 `src/tools.rs` 声明为子模块；父模块与兄弟模块的条目经 `use super::…` 引入。

use super::*;

// ==================== Bash ====================

/// 去掉 `FOO=1` 形式的环境变量前缀，返回剩余文本。
/// `extract_command_name` / `command_arguments` 共用的前半段。
///
/// 全程用 ECMAScript 空白口径（与 `SleepDetect.extractCommandName` 的
/// `trim()` / `\s` / `split(/\s+/)` 对齐）：Rust 的 `trim` / `is_whitespace`
/// 在 U+0085 与 U+FEFF 上与之相反。
pub(crate) fn strip_env_prefixes(segment: &str) -> &str {
    let mut text = crate::util::js_trim(segment);
    loop {
        // `^[A-Za-z_][A-Za-z0-9_]*=(?:"[^"]*"|'[^']*'|[^\s]*)\s+`
        let mut chars = text.chars();
        let Some(first) = chars.next() else { break };
        if !(first.is_ascii_alphabetic() || first == '_') {
            break;
        }
        let mut cursor = first.len_utf8();
        let mut valid = true;
        let mut seen_equal = false;
        for ch in chars {
            if ch == '=' {
                seen_equal = true;
                cursor += ch.len_utf8();
                break;
            }
            if ch.is_ascii_alphanumeric() || ch == '_' {
                cursor += ch.len_utf8();
                continue;
            }
            valid = false;
            break;
        }
        if !valid || !seen_equal {
            break;
        }
        // 值：双引号 / 单引号 / 非空白串，随后必须紧跟至少一个空白
        let rest = &text[cursor..];
        let after_value = if let Some(inner) = rest.strip_prefix('"') {
            inner.find('"').map(|offset| offset + 2)
        } else if let Some(inner) = rest.strip_prefix('\'') {
            inner.find('\'').map(|offset| offset + 2)
        } else {
            Some(
                rest.find(crate::util::is_js_whitespace)
                    .unwrap_or(rest.len()),
            )
        };
        let Some(after_value) = after_value else {
            break;
        };
        let tail = &rest[after_value..];
        let trimmed_tail = tail.trim_start_matches(crate::util::is_js_whitespace);
        if trimmed_tail.len() == tail.len() {
            // 值后面没有空白分隔：不是环境变量前缀
            break;
        }
        text = trimmed_tail;
    }
    text
}

/// 从单个子命令段提取第一个命令名：
/// 先去掉 `FOO=1` 形式的环境变量前缀，再取第一个空白分隔的词，最后去掉包裹引号。
pub(crate) fn extract_command_name(segment: &str) -> String {
    let text = strip_env_prefixes(segment);
    let word = text
        .split(crate::util::is_js_whitespace)
        .next()
        .unwrap_or("");
    // 对齐 JS 的 `replace(/^["']|["']$/g, '')`：首尾各最多去掉**一个**引号
    let mut result = word;
    if let Some(rest) = result
        .strip_prefix('"')
        .or_else(|| result.strip_prefix('\''))
    {
        result = rest;
    }
    if let Some(rest) = result
        .strip_suffix('"')
        .or_else(|| result.strip_suffix('\''))
    {
        result = rest;
    }
    result.to_string()
}

/// 段内命令名之后的参数串。环境变量前缀跳过口径与 `extract_command_name`
/// 一致；参数从首个空白之后取（首词可能整体是包裹引号形式）。
pub(crate) fn command_arguments(segment: &str) -> &str {
    let text = strip_env_prefixes(segment);
    match text.find(crate::util::is_js_whitespace) {
        Some(index) => &text[index..],
        None => "",
    }
}

/// 命令是否包含 `sleep` 子命令（按 `;` `&&` `||` `|` 拆分后任一段首词为 `sleep`）。
///
/// 前台超时的 sleep 识别（`sleep_duration_ms`）与兜底提醒的门槛判定
/// （`bash_task::qualifies_fallback_reminder`）共用这里的切分与首词判定。
pub(crate) fn contains_sleep_command(command: &str) -> bool {
    crate::permission::split_by_separators(command)
        .iter()
        .any(|segment| extract_command_name(segment) == "sleep")
}

/// `restricted` 闸门的共用切段：闸门判据只看「真正的命令」。
///
/// 口径（`docs/features/background-bash.md` 第 2 节 FR-005）：heredoc 正文先在屏蔽副本上
/// 去掉（正文对 shell 是字面文本），换行与 `;` / `&&` / `||` / `|` 一样是命令分隔，纯注释
/// 段不构成命令。换行只在这里切开——`permission::split_by_separators` 是只读 / 破坏性 /
/// detach 共用的口径，不为闸门改它。
///
/// 首词判定复用 `extract_command_name`（剥环境变量前缀、首尾各至多去一个引号），与
/// `contains_sleep_command` / `sleep_duration_ms` 同一口径。
pub(crate) fn gate_segments(command: &str) -> Vec<String> {
    let masked = mask_heredoc_bodies(command);
    masked
        .split('\n')
        .flat_map(crate::permission::split_by_separators)
        .filter(|segment| !is_comment_segment(segment))
        .collect()
}

/// `restricted` 闸门的 `sleep` 时长预算（毫秒）：命令里所有 `sleep` 段的总时长
/// 不超过这个值时闸门放行，超出或无法确认时长时照常拦截
/// （`docs/features/background-bash.md` 第 2 节 FR-005）。
pub(crate) const BASH_RESTRICTED_SLEEP_BUDGET_MS: u64 = 8_000;

/// `restricted` 闸门是否拦截该命令（`docs/features/background-bash.md` 第 2 节 FR-005）：
/// 命令里任一段命令名是 `sleep`，且它的时长无法确认、或多个 `sleep` 段的总时长超出
/// `BASH_RESTRICTED_SLEEP_BUDGET_MS`（8 秒）。命令里没有 `sleep` 段返回 `false`。
///
/// 切段口径与 `gate_segments` / `extract_command_name` 一致（屏蔽 heredoc 正文、换行与
/// `;` `&&` `||` `|` 都是分隔、注释段不算命令）：与 `contains_sleep_command` 的差别是后者
/// 服务前台超时死线后移与兜底提醒，不认换行、不屏蔽 heredoc 正文。
///
/// 时长按 GNU `sleep` 的参数口径逐 token 解析（`parse_sleep_arg_ms`）：一个 `sleep` 段的
/// 所有参数都要解析得出、且至少有一个参数，才算拿到时长；有任一参数解析不出（变量、
/// 缺参、非法参数、重定向等非数值 token）就按拦截处理——宁严勿松。
pub(crate) fn restricted_sleep_blocked(command: &str) -> bool {
    let mut total_ms = 0u64;
    for segment in gate_segments(command) {
        if extract_command_name(&segment) != "sleep" {
            continue;
        }
        let Some(ms) = strict_sleep_segment_ms(&segment) else {
            return true;
        };
        total_ms = total_ms.saturating_add(ms);
        if total_ms > BASH_RESTRICTED_SLEEP_BUDGET_MS {
            return true;
        }
    }
    false
}

/// 严格解析单个 `sleep` 段的时长总和（毫秒）：段内每个参数都必须是可解析的 GNU
/// `sleep` 时长（`NUMBER[s|m|h|d]`，`s` 缺省），且至少有一个参数；否则返回 `None`
/// （时长无法确认）。
///
/// 与前台超时的 `sleep_duration_ms` 口径不同：那边遇到解析不了的参数即停、取已解析的
/// 部分（超时只负责把死线后移）；闸门要判断「等多久」，任一参数拿不到时长就无从确认
/// 实际等待，只能拦截。
fn strict_sleep_segment_ms(segment: &str) -> Option<u64> {
    let mut sum = 0u64;
    let mut parsed_any = false;
    for token in command_arguments(segment)
        .split(crate::util::is_js_whitespace)
        .filter(|token| !token.is_empty())
    {
        let ms = parse_sleep_arg_ms(token)?;
        parsed_any = true;
        sum = sum.saturating_add(ms);
    }
    parsed_any.then_some(sum)
}

/// 把「`cd` + `sed` 读 / 改文件」的提醒挂到 Bash 工具结果上（FR-009）。
///
/// 命中判据与旧闸门同口径（`is_cd_sed_only_command`），但命令**照常执行**。提醒**不混进
/// tool_result 文本**——它经 `SuccessWithMessages` 在该批工具结果之后补发成一条 silent
/// 消息（与 Skill 正文、`Agent` 的 Transfer reminder 同一注入通道），工具结果保持命令
/// 自己的输出。消息形态由 `engine/command.rs` 的 `build_reminder_message` 构造，reminder 的形态
/// 只有一份。
///
/// 只在成功返回上挂：`CommandFailed` 没有消息通道（不为一条提醒扩它的载荷），而命令失败
/// 时结果本身已经告诉模型这条写法没拿到可用内容。
pub(crate) fn with_sed_read_reminder(command: &str, outcome: ToolOutcome) -> ToolOutcome {
    if !is_cd_sed_only_command(command) {
        return outcome;
    }
    match outcome {
        ToolOutcome::Success(text) => ToolOutcome::SuccessWithMessages {
            text,
            new_messages: vec![crate::engine::build_reminder_message(
                BASH_SED_READ_REMINDER,
            )],
        },
        other => other,
    }
}

/// 命令是否是「去掉所有 `cd` 段后只剩 `sed`」（Reminder 消息的判据，FR-009）。
///
/// 这类写法把 `sed` 当文件读取器用，读文件的入口是 `Read` 工具。读形态（`-n`）与写形态
/// （`-i`）一视同仁；只要还有别的段（管道上下游、其它命令）就不算「只剩 sed」——
/// 那是有上下游的文本加工，不注入提醒。
pub(crate) fn is_cd_sed_only_command(command: &str) -> bool {
    let mut saw_sed = false;
    for segment in gate_segments(command) {
        match extract_command_name(&segment).as_str() {
            "cd" => {}
            "sed" => saw_sed = true,
            _ => return false,
        }
    }
    saw_sed
}

/// 段是否只以注释开头（`# ...`）：注释不是命令，不参与闸门判据。
pub(crate) fn is_comment_segment(segment: &str) -> bool {
    segment
        .trim_start_matches(crate::util::is_js_whitespace)
        .starts_with('#')
}

/// 前台默认超时（毫秒）：命令含 `sleep` 子命令时取
/// `max(DEFAULT_BASH_TIMEOUT_MS, sleep 时长总和)`——sleep 只把死线后移，
/// 不注销死线；解析不出时长（变量、算术、非法参数）回退默认值。
pub(crate) fn default_bash_timeout_ms(command: &str) -> u64 {
    sleep_duration_ms(command)
        .unwrap_or(0)
        .max(DEFAULT_BASH_TIMEOUT_MS)
}

/// 命令中所有 `sleep` 子命令的时长总和（毫秒）；没有一个可解析的 sleep 时长时
/// 返回 `None`（调用方回退默认超时）。
///
/// 切分与首词判定和 `contains_sleep_command` 同一口径；每段从命令名之后连续
/// 解析 GNU `sleep` 的时长参数（`NUMBER[s|m|h|d]`，`s` 缺省），遇到第一个解析
/// 不了的参数即停（重定向、变量、非法参数），一段内一个时长都没解析出来就不
/// 贡献；多段求和是串行执行的运行时长上界。
pub(crate) fn sleep_duration_ms(command: &str) -> Option<u64> {
    let mut total: Option<u64> = None;
    for segment in crate::permission::split_by_separators(command) {
        if extract_command_name(&segment) != "sleep" {
            continue;
        }
        let mut sum = 0u64;
        let mut parsed_any = false;
        for token in command_arguments(&segment)
            .split(crate::util::is_js_whitespace)
            .filter(|token| !token.is_empty())
        {
            match parse_sleep_arg_ms(token) {
                Some(ms) => {
                    parsed_any = true;
                    sum = sum.saturating_add(ms);
                }
                None => break,
            }
        }
        if parsed_any {
            total = Some(total.unwrap_or(0).saturating_add(sum));
        }
    }
    total
}

/// 解析单个 GNU `sleep` 时长参数为毫秒。`NUMBER[s|m|h|d]`（后缀只认小写、
/// `s` 缺省，对齐 GNU `sleep`），数值是十进制浮点；`strtod` 口径还认
/// `inf` / `infinity`，经饱和转换等效无超时。负数 / NaN / 非数 / 裸后缀
/// 返回 `None`。
pub(crate) fn parse_sleep_arg_ms(token: &str) -> Option<u64> {
    let (number, multiplier) = match token.as_bytes().last()? {
        b's' => (&token[..token.len() - 1], 1.0f64),
        b'm' => (&token[..token.len() - 1], 60.0),
        b'h' => (&token[..token.len() - 1], 3600.0),
        b'd' => (&token[..token.len() - 1], 86_400.0),
        _ => (token, 1.0),
    };
    let seconds: f64 = number.parse().ok()?;
    if seconds.is_nan() || seconds < 0.0 {
        return None;
    }
    // f64 → u64 的 `as` 转换饱和（inf → u64::MAX），`sleep infinity` 由此
    // 等效无超时（`Instant::checked_add` 溢出 → 死线 `None`）。
    Some((seconds * multiplier * 1000.0) as u64)
}

/// 后台化构造检测（`docs/features/bash-detach.md` 第 2 节）：仓库内唯一实现，
/// Bash 工具闸门（`run_bash`）与权限分级（`permission`）共用同一判据。
///
/// 返回命中的构造名供两面文案点名。段首词优先于 `&`：`nohup server &` 点名更具体的
/// `nohup`，裸 `&` 才点名 `&`。段首词判定——`nohup` / `setsid` / `disown` 精确匹配；
/// `Start-Process` 按 PowerShell 大小写不敏感口径；`start` 仅当第二 token 恰为
/// `/b`（cmd 后台化开关，大小写不敏感）才命中，bash 下裸 `start` 不误拦。
///
/// 两条判定都跑在 `mask_heredoc_bodies` 的屏蔽副本上：heredoc 正文对 shell 是字面
/// 文本，不在控制操作符位（FR-001），体内的 `&` / 段首词不参与判定。
pub(crate) fn find_detach_construct(command: &str) -> Option<&'static str> {
    let masked = mask_heredoc_bodies(command);
    for segment in crate::permission::split_by_separators(&masked) {
        let first = extract_command_name(&segment);
        let matched = match first.to_lowercase().as_str() {
            "nohup" => Some("nohup"),
            "setsid" => Some("setsid"),
            "disown" => Some("disown"),
            "start-process" => Some("Start-Process"),
            "start" => {
                let second = segment
                    .split(crate::util::is_js_whitespace)
                    .filter(|token| !token.is_empty())
                    .nth(1);
                (second == Some("/b") || second == Some("/B")).then_some("start /b")
            }
            _ => None,
        };
        if matched.is_some() {
            return matched;
        }
    }
    if scan_background_ampersand(&masked) {
        return Some("&");
    }
    None
}

/// 把 heredoc 正文（含终止行）替换成空格、保留换行的屏蔽副本。
///
/// 结构扫描口径与 `scan_background_ampersand` 一致：引号内与 `$()` 内不认操作符
/// （`$()` 内部是既有盲区）；另外跳过 `#` 起头的词尾注释，避免注释里的 `<<` 把后续
/// 命令行误当正文吞掉（造成漏判）。`<<<` here-string 不是 heredoc。
///
/// 同一行可以挂多个 heredoc（`cmd <<A <<B`），正文按出现顺序连续排列——因此待处理
/// 的定界符排队，遇到换行后逐个消费。
pub(crate) fn mask_heredoc_bodies(command: &str) -> String {
    let chars: Vec<char> = command.chars().collect();
    let n = chars.len();
    let mut out = chars.clone();
    // (定界符, 是否 `<<-` 的 tab 剥离口径)
    let mut pending: Vec<(String, bool)> = Vec::new();
    let mut i = 0;

    while i < n {
        let ch = chars[i];
        if ch == '\'' || ch == '"' || ch == '`' {
            i = scan_quoted_span(&chars, i, ch);
            continue;
        }
        if ch == '$' && i + 1 < n && chars[i + 1] == '(' {
            let mut depth = 1usize;
            let mut j = i + 2;
            while j < n && depth > 0 {
                let inner = chars[j];
                if inner == '\'' || inner == '"' || inner == '`' {
                    j = scan_quoted_span(&chars, j, inner);
                    continue;
                }
                if inner == '(' {
                    depth += 1;
                } else if inner == ')' {
                    depth -= 1;
                }
                j += 1;
            }
            i = j;
            continue;
        }
        if ch == '#' && is_comment_start(&chars, i) {
            while i < n && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if ch == '\\' && i + 1 < n {
            i += 2;
            continue;
        }
        if ch == '<' && i + 1 < n && chars[i + 1] == '<' {
            // `<<<` 是 here-string；`<<` 后面不接定界符（如 `a < <b`）不是 heredoc
            if i + 2 < n && chars[i + 2] != '<' {
                if let Some((delimiter, strip_tabs, end)) = parse_heredoc_operator(&chars, i + 2) {
                    pending.push((delimiter, strip_tabs));
                    i = end;
                    continue;
                }
            }
            i += 2;
            continue;
        }
        if ch == '\n' && !pending.is_empty() {
            let mut cursor = i + 1;
            for (delimiter, strip_tabs) in std::mem::take(&mut pending) {
                cursor = skip_heredoc_body(&chars, &mut out, cursor, &delimiter, strip_tabs);
                if cursor >= n {
                    break;
                }
            }
            i = cursor;
            continue;
        }
        i += 1;
    }
    out.into_iter().collect()
}

/// 从 `start`（`#` 位置）判断它是否起头一段注释。仅当位于命令开头或紧跟
/// 未引号包裹的空白时才成立——`a=1#b`、`file#1` 里的 `#` 是普通字符。
pub(crate) fn is_comment_start(chars: &[char], start: usize) -> bool {
    if start == 0 {
        return true;
    }
    crate::util::is_js_whitespace(chars[start - 1])
}

/// 解析 `<<` 之后的定界符：可选 `-`（tab 剥离）、可选空白、引号 / 无引号单词。
/// 返回（定界符原文, 是否 `<<-`, 操作符之后的游标）；定界符为空或不合法返回 `None`。
pub(crate) fn parse_heredoc_operator(
    chars: &[char],
    mut i: usize,
) -> Option<(String, bool, usize)> {
    let n = chars.len();
    let mut strip_tabs = false;
    if i < n && chars[i] == '-' {
        strip_tabs = true;
        i += 1;
    }
    while i < n && (chars[i] == ' ' || chars[i] == '\t') {
        i += 1;
    }
    let mut delimiter = String::new();
    while i < n {
        let ch = chars[i];
        if ch == '\\' && i + 1 < n {
            // 反斜杠转义也去引号语义（`<<\EOF` 的定界符是 EOF）
            delimiter.push(chars[i + 1]);
            i += 2;
            continue;
        }
        if ch == '\'' || ch == '"' {
            let end = scan_quoted_span(chars, i, ch);
            // 去掉包裹引号本身，保留其内容（`<<'EOF'` 与 `<<EOF` 定界符相同）
            let inner_end = if end > i + 1 { end - 1 } else { end };
            delimiter.extend(&chars[i + 1..inner_end.min(n)]);
            i = end;
            continue;
        }
        if crate::util::is_js_whitespace(ch)
            || matches!(ch, ';' | '&' | '|' | '<' | '>' | '(' | ')')
        {
            break;
        }
        delimiter.push(ch);
        i += 1;
    }
    if delimiter.is_empty() {
        return None;
    }
    Some((delimiter, strip_tabs, i))
}

/// 从 `start`（正文首字符）跳过一段 heredoc 正文，直到终止行（含）之后；跳过的内容
/// 在 `out` 里被替换为空格。返回下一行的起点。终止行：`<<-` 允许前导 tab，其余情况
/// 必须逐字等于定界符。
pub(crate) fn skip_heredoc_body(
    chars: &[char],
    out: &mut [char],
    start: usize,
    delimiter: &str,
    strip_tabs: bool,
) -> usize {
    let n = chars.len();
    let mut i = start;
    while i < n {
        let mut line_end = i;
        while line_end < n && chars[line_end] != '\n' {
            line_end += 1;
        }
        let mut content_start = i;
        if strip_tabs {
            while content_start < line_end && chars[content_start] == '\t' {
                content_start += 1;
            }
        }
        let line: String = chars[content_start..line_end].iter().collect();
        for slot in out.iter_mut().take(line_end).skip(i) {
            if *slot != '\n' {
                *slot = ' ';
            }
        }
        let next = if line_end < n { line_end + 1 } else { n };
        if line == delimiter {
            return next;
        }
        if line_end >= n {
            return n;
        }
        i = next;
    }
    n
}

/// 引号感知地扫描控制操作符 `&`（后台化）。扫描口径与
/// `permission::split_by_separators` 的引号 / `$()` / 反斜杠跳过一致：引号内不算；
/// `$()` 内部整体跳过（`echo $(nohup x &)` 检测不到——specs/034 边界声明）。
/// `&&`（逻辑与）、`&>` / `&>>`（bash 双流重定向，前台语义）、`>&`（fd 复制，
/// 如 `2>&1`）都不算后台化；未加引号 URL 里的 `&` 对 shell 就是后台操作符，命中。
pub(crate) fn scan_background_ampersand(command: &str) -> bool {
    let bytes: Vec<char> = command.chars().collect();
    let n = bytes.len();
    let mut i = 0;
    while i < n {
        let ch = bytes[i];
        if ch == '\'' || ch == '"' || ch == '`' {
            i = scan_quoted_span(&bytes, i, ch);
            continue;
        }
        if ch == '$' && i + 1 < n && bytes[i + 1] == '(' {
            let mut depth = 1usize;
            let mut j = i + 2;
            while j < n && depth > 0 {
                let inner = bytes[j];
                if inner == '\'' || inner == '"' || inner == '`' {
                    j = scan_quoted_span(&bytes, j, inner);
                    continue;
                }
                if inner == '(' {
                    depth += 1;
                } else if inner == ')' {
                    depth -= 1;
                }
                j += 1;
            }
            i = j;
            continue;
        }
        if ch == '\\' && i + 1 < n {
            i += 2;
            continue;
        }
        if ch == '&' {
            if i + 1 < n && bytes[i + 1] == '&' {
                i += 2;
                continue;
            }
            if i + 1 < n && bytes[i + 1] == '>' {
                i += 2;
                continue;
            }
            if i > 0 && bytes[i - 1] == '>' {
                i += 1;
                continue;
            }
            return true;
        }
        i += 1;
    }
    false
}

/// 从 `start`（开引号位置）扫描到闭合引号之后；未闭合返回末尾。与
/// `permission::split_by_separators` 内部的 `scan_quoted` 同一口径。
pub(crate) fn scan_quoted_span(bytes: &[char], start: usize, open: char) -> usize {
    let n = bytes.len();
    if open == '\'' || open == '`' {
        return match bytes[start + 1..].iter().position(|ch| *ch == open) {
            Some(offset) => start + 1 + offset + 1,
            None => n,
        };
    }
    let mut j = start + 1;
    while j < n {
        if bytes[j] == '\\' {
            j += 2;
            continue;
        }
        if bytes[j] == '"' {
            return j + 1;
        }
        j += 1;
    }
    n
}

/// 会话是否已请求中止（`abortRequested` 置位）。
pub(crate) fn cancel_requested(
    cancel: &Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
) -> bool {
    cancel
        .as_ref()
        .map(|flag| flag.load(Ordering::Relaxed))
        .unwrap_or(false)
}

/// 前台超时是否已到（`timeout_ms == 0` 表示不设超时，此时 `deadline` 为 `None`）。
pub(crate) fn deadline_passed(deadline: Option<std::time::Instant>) -> bool {
    deadline
        .map(|deadline| std::time::Instant::now() >= deadline)
        .unwrap_or(false)
}

/// shell 退出后的排水宽限（`PIPE_DRAIN_GRACE_MS`）：轮询两个读线程是否自然
/// 结束（已缓冲输出落地 + 管道 EOF），等满宽限仍未结束返回 `false`——那只
/// 发生在孙进程继承管道写端的场景，收尾方据此停读线程、走快照。
pub(crate) fn readers_drain_within(
    stdout: &Option<std::thread::JoinHandle<Vec<u8>>>,
    stderr: &Option<std::thread::JoinHandle<Vec<u8>>>,
) -> bool {
    let deadline = std::time::Instant::now() + Duration::from_millis(PIPE_DRAIN_GRACE_MS);
    loop {
        let done = stdout
            .as_ref()
            .map(|handle| handle.is_finished())
            .unwrap_or(true)
            && stderr
                .as_ref()
                .map(|handle| handle.is_finished())
                .unwrap_or(true);
        if done || std::time::Instant::now() >= deadline {
            return done;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// 通知驱动的自动转后台判定：
/// - 普通命令：有后台任务完成、且本命令已运行 ≥ `AUTO_BG_MIN_RUNNING_MS` → 转后台；
/// - sleep 命令：本会话的后台任务完成 → **立刻**转后台（不等最短运行时长），
///   避免 sleep 阻塞模型处理通知。
pub(crate) fn should_auto_background(
    is_sleep: bool,
    session_completed: &std::sync::atomic::AtomicBool,
    bg_completed: &std::sync::atomic::AtomicBool,
    started: std::time::Instant,
) -> bool {
    if is_sleep {
        session_completed.load(Ordering::Relaxed)
    } else {
        bg_completed.load(Ordering::Relaxed)
            && started.elapsed().as_millis() as u64 >= AUTO_BG_MIN_RUNNING_MS
    }
}

pub(crate) fn run_bash(input: &Value, ctx: &ToolContext) -> ToolOutcome {
    let Some(command) = input_str(input, "command") else {
        return ToolOutcome::Error("Bash: \"command\" is required".to_string());
    };
    // `description` 是必填入参（schema `required` 与 `tool_input` 的 Bash 分支同口径）：
    // Bash 卡片标题、后台任务清单与完成通知都读它，缺了没有可展示的事实。
    let Some(description) = input_str(input, "description").filter(|value| !value.is_empty())
    else {
        return ToolOutcome::Error("Bash: \"description\" is required".to_string());
    };
    // `input.cwd` **原样**交给子进程——相对路径由 OS 按 Core 进程的 cwd 解析
    // （不是会话工作目录），`~` 也不展开；空串是假值，回退会话工作目录。
    let cwd = input_str(input, "cwd")
        .filter(|path| !path.is_empty())
        .unwrap_or_else(|| ctx.cwd.clone());
    // 前台超时策略：默认 `DEFAULT_BASH_TIMEOUT_MS`；命令含 `sleep` 子命令时把
    // 死线后移到 sleep 时长总和（`default_bash_timeout_ms`）——sleep 自然完成
    // 不被转后台，但后续命令仍受死线保护。`timeout` 不在对外 schema 里，仅保留
    // 内部覆盖（测试用），显式给出时优先。
    let timeout_ms =
        input_u64(input, "timeout").unwrap_or_else(|| default_bash_timeout_ms(&command));

    // 后台化构造闸门（specs/034-bash-detach-field FR-001）：`detach` 缺省 / false 时，
    // 命令中出现会让进程脱离追踪的写法直接失败。闸门在 `run_in_background` 分支之前：
    // 后台调用里写 `nohup x &` 的孙进程同样逃出任务追踪。
    if !js_coerce_bool(input.get("detach")) {
        if let Some(construct) = find_detach_construct(&command) {
            return ToolOutcome::Error(BASH_DETACH_GATE_MESSAGE.replace("{}", construct));
        }
    }

    // 后台模式（`run_in_background`）：子进程 detached、stdout/stderr 直接写输出文件，
    // 立刻返回 taskId，完成后经 `ToolContext.background.notify` 注入通知
    // 。
    if js_coerce_bool(input.get("run_in_background")) {
        // 视图状态显式传入：后台命令与前台同一判据（`ViewUnavailable` 在这里是
        // 「该会话不存在代理」，因此只有 `View` 才走代执行）
        let view = match &ctx.work_view {
            WorkViewState::View(handle) => Some(handle),
            _ => None,
        };
        return match crate::bash_task::spawn_background_with_view(
            &command,
            &cwd,
            &description,
            &ctx.session_id,
            ctx.background.clone(),
            view,
        ) {
            Ok((task_id, output_path)) => with_sed_read_reminder(
                &command,
                ToolOutcome::Success(background_result_text(
                    &task_id,
                    "",
                    "",
                    false,
                    None,
                    &output_path.to_string_lossy(),
                )),
            ),
            // spawn / 打开输出文件失败时 stdout 为空、退出码 1，
            // 错误文本走普通拼接路径（`Result.ts` 会再补一行 `Exit code: 1`）。
            Err(error) => ToolOutcome::CommandFailed {
                text: format!("{error}\nExit code: 1"),
                exit_code: 1,
            },
        };
    }

    let shell = crate::shell::shell();
    let mut cmd = Command::new(&shell.path);
    cmd.args(&shell.args)
        .arg(&command)
        .current_dir(&cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // 工具命令看到的是用户终端里的 PATH，而不是 core 进程继承来的那份
    // （`docs/core/standalone-core.md` 第 3.2 节）。解析失败直接报错，不降级。
    if let Err(error) = crate::shell_env::apply(&mut cmd) {
        return ToolOutcome::Error(format!("Bash: {error}"));
    }
    // 隐藏子进程控制台窗口（否则每次执行命令都会闪一个窗口）
    util::hide_console(&mut cmd);

    // 隔离视图对话（specs/051 FR-007）：命令由常驻挂载代理代执行。
    //
    // **不能在 Core 里 spawn**：Core 不在任何命名空间里（ADR-0018），它 spawn 的进程
    // 看到的是真实磁盘；而视图的 bind 是在代理的特权阶段完成的，只有代理的子孙进程站在
    // 那份挂载表上。因此这里把整条命令行交给代理，输出再流式收回来。
    //
    // 判据是三态而不是「有没有代理」：隔离会话的代理缺失时必须**报错**，不能落到下面
    // 本机 spawn 的那条路上——那会把命令写到真实磁盘，而界面仍标着隔离。
    match &ctx.work_view {
        WorkViewState::View(_) => {
            return run_bash_through_proxy(&shell, &command, &cwd, ctx, timeout_ms)
        }
        WorkViewState::ViewUnavailable(reason) => {
            return ToolOutcome::Error(format!(
                "Bash: 该对话的 Overlay 视图不可用：{reason}；命令未执行，改动不落真实磁盘"
            ))
        }
        WorkViewState::Workspace => {}
    }

    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(err) => return ToolOutcome::Error(format!("Bash: spawn failed: {err}")),
    };
    // 进程树终止的根 PID：Windows 上 `bash.exe` 可能是启动器，只杀直接子进程
    // 会让真正的 shell 与命令继续跑（`specs/defects/bash-abort-does-not-kill-process-tree.md`）。
    let pid = child.id();

    // 必须与子进程并发读取 stdout / stderr：否则输出超过管道缓冲区时子进程阻塞在
    // write，父进程又等它退出，双方互等（大输出命令如 `git log` / `ls -R` 会挂到超时）。
    //
    // 同时按块上报 `toolProgress`：
    // 两个流共用一份累计缓冲，`fullOutput` 是它的 4K 预览。
    let started = std::time::Instant::now();
    let full_output = std::sync::Arc::new(std::sync::Mutex::new(PipeSink::default()));
    // 中止 / 超时后置位：读线程据此停止继续上报 `toolProgress`
    // （被杀的子进程可能留下持有管道的孙进程，否则会在本轮结束后继续推事件）。
    let stop_readers = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stdout_handle = child.stdout.take().map(|pipe| {
        let full = std::sync::Arc::clone(&full_output);
        let progress = ctx.on_progress.clone();
        let stop = std::sync::Arc::clone(&stop_readers);
        std::thread::spawn(move || read_pipe(pipe, full, progress, started, timeout_ms, stop))
    });
    let stderr_handle = child.stderr.take().map(|pipe| {
        let full = std::sync::Arc::clone(&full_output);
        let progress = ctx.on_progress.clone();
        let stop = std::sync::Arc::clone(&stop_readers);
        std::thread::spawn(move || read_pipe(pipe, full, progress, started, timeout_ms, stop))
    });

    // 通知驱动的自动转后台：
    // - 普通命令：有后台任务完成、且本命令已运行 ≥ `AUTO_BG_MIN_RUNNING_MS` → 转后台；
    // - sleep 命令：本会话的后台任务完成 → **立刻**转后台（不设最短运行时长），
    //   避免 sleep 阻塞模型处理通知。
    // 子代理 Reply 通道尚未迁入，`watchSleepNotifications` 只接了后台任务完成这一半。
    let bg_completed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let session_completed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let bg_subscription = crate::bash_task::on_task_completed({
        let any = std::sync::Arc::clone(&bg_completed);
        let mine = std::sync::Arc::clone(&session_completed);
        let session_id = ctx.session_id.clone();
        std::sync::Arc::new(move |task: &crate::bash_task::FinishedTask| {
            any.store(true, Ordering::Relaxed);
            if task.session_id == session_id {
                mine.store(true, Ordering::Relaxed);
            }
        })
    });
    // 子代理 Reply 投递到本会话 → 立刻把当前 sleep 转入后台
    // （对齐 `SleepDetect.watchSleepNotifications` 的 `onAgentReplyDelivered` 那一半）
    let reply_subscription = crate::subagent::on_reply_delivered({
        let mine = std::sync::Arc::clone(&session_completed);
        let session_id = ctx.session_id.clone();
        std::sync::Arc::new(move |target: &str, _from: &str, _message: &str| {
            if target == session_id {
                mine.store(true, Ordering::Relaxed);
            }
        })
    });

    // 手工转后台（`UiEvent.bashBackgroundRequested`，Bash 卡片「转后台」按钮）：
    // spawn 成功后按 tool_use_id 登记请求标记，收尾（完成 / 中止 / 已转后台 /
    // 等待出错）时注销。等待循环轮询它，命中即与自动转后台走同一条路径。
    let manual_bg = ctx.tool_use_id.as_deref().map(register_manual_bg);

    // `timeout` 来自工具输入，可能极大；用 checked_add 避免 Instant 溢出 panic。
    // `timeout_ms == 0` 表示不设超时。
    let deadline = if timeout_ms == 0 {
        None
    } else {
        std::time::Instant::now().checked_add(Duration::from_millis(timeout_ms))
    };
    let cancel = ctx.cancel.clone();
    let mut cancelled = false;
    // 结束判据与后台任务同一口径（`bash_task::watch` 的 try_wait 轮询）：
    // **shell 退出即收尾**，不等管道 EOF——孙进程继承管道写端时（Windows 上
    // detached 的常驻进程，本二进制 `start` 拉起的 daemon 即一例）EOF 不会
    // 到来，收尾交给下面的排水宽限（`PIPE_DRAIN_GRACE_MS`）。shell 已退出后
    // abort / 超时 / 转后台不再生效：命令已经完成，中断与死线失去对象。
    loop {
        let child_exited = match child.try_wait() {
            Ok(status) => status.is_some(),
            Err(err) => {
                crate::bash_task::kill_tree(&mut child, pid);
                crate::bash_task::off_task_completed(bg_subscription);
                crate::subagent::off_reply_delivered(reply_subscription);
                unregister_manual_bg(ctx.tool_use_id.as_deref());
                return ToolOutcome::Error(format!("Bash: wait failed: {err}"));
            }
        };
        if child_exited {
            break;
        }
        // 会话被中止（`abortRequested`）：按「被中断」收尾
        // 。
        // 能走到这里 shell 必然还活着（已退出在循环顶就收尾了），连树一起杀掉
        // （Windows 上 `bash.exe` 可能是启动器，只杀直接子进程会让真正的 shell
        // 与命令继续跑）；孙进程仍持有管道时读线程不会结束，停掉读线程、用已
        // 累积输出收尾——abort 不被孙进程拖住。
        if cancel_requested(&cancel) {
            crate::bash_task::kill_tree(&mut child, pid);
            stop_readers.store(true, Ordering::Relaxed);
            cancelled = true;
            break;
        }
        let manual_requested = manual_bg
            .as_ref()
            .map(|flag| flag.load(Ordering::Relaxed))
            .unwrap_or(false);
        if manual_requested
            || deadline_passed(deadline)
            || should_auto_background(
                contains_sleep_command(&command),
                &session_completed,
                &bg_completed,
                started,
            )
        {
            crate::bash_task::off_task_completed(bg_subscription);
            crate::subagent::off_reply_delivered(reply_subscription);
            unregister_manual_bg(ctx.tool_use_id.as_deref());
            return auto_background_command(
                child,
                &command,
                &description,
                ctx,
                &full_output,
                started,
                manual_requested,
            );
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    crate::bash_task::off_task_completed(bg_subscription);
    crate::subagent::off_reply_delivered(reply_subscription);
    unregister_manual_bg(ctx.tool_use_id.as_deref());

    let status = child
        .wait()
        .ok()
        .and_then(|value| value.code())
        .unwrap_or(-1);
    // 排水宽限：正常命令的读线程在 shell 退出后微秒级完成（收割已缓冲输出与
    // EOF），宽限不生效；孙进程仍持有管道写端时读线程不会结束，停掉读线程、
    // 用已累积快照收尾（与 abort 同口径：迟到的字节照常计入快照，见
    // `read_pipe`，但不阻塞收尾）。
    let readers_done = readers_drain_within(&stdout_handle, &stderr_handle);
    if !readers_done {
        stop_readers.store(true, Ordering::Relaxed);
    }
    // 被中止或读线程未结束：**不等**管道读完。被杀的 / 已退出的 shell 可能留下
    // 仍持有管道的孙进程（Windows 上 `bash -c "sleep 30"` 的 `sleep` 就是孙进程），
    // 等待会一直阻塞到孙进程自己退出——abort 与 exit-only 收尾会因此被拖住。
    // 这里用已累积的共享输出快照收尾。
    let (stdout, stderr) = if cancelled || !readers_done {
        (full_output.lock().unwrap().full.clone(), String::new())
    } else {
        let stdout = stdout_handle
            .map(|handle| handle.join().unwrap_or_default())
            .unwrap_or_default();
        let stderr = stderr_handle
            .map(|handle| handle.join().unwrap_or_default())
            .unwrap_or_default();
        (
            crate::text_decode::decode_bytes(&stdout),
            crate::text_decode::decode_bytes(&stderr),
        )
    };

    // 输出口径：先 trim 出内容（空则 `(无输出)`），
    //   再对被中断的结果追加 `\nCommand was interrupted`。
    //   因此「空输出 + 被中断」的结果是 `(无输出)\nCommand was interrupted`，
    //   而不是把 `Command was interrupted` 单独当内容。
    let mut output = stdout;
    if !stderr.is_empty() {
        if !output.is_empty() {
            output.push('\n');
        }
        output.push_str(&stderr);
    }
    if status != 0 && !cancelled {
        output.push_str(&format!("\nExit code: {status}"));
    }
    // `output.trim()`（JS 空白口径）
    let trimmed = crate::util::js_trim(&output);
    let mut content = if trimmed.is_empty() {
        "(无输出)".to_string()
    } else {
        trimmed.to_string()
    };
    if cancelled {
        content.push_str("\nCommand was interrupted");
    }
    // 非零退出 / 中断：UI 状态为 error（但 tool_result 不带 is_error）。
    // 会话中止：退出码 130。
    //
    // 注意：前台命令**不会**因超时被杀——超时会转入后台继续跑（见 `auto_background_command`），
    // 退出码 124 只出现在「转入后台失败」的分支。
    if status != 0 || cancelled {
        ToolOutcome::CommandFailed {
            text: content,
            exit_code: if cancelled { 130 } else { status },
        }
    } else {
        with_sed_read_reminder(&command, ToolOutcome::Success(content))
    }
}

/// 经常驻挂载代理执行前台 Bash（specs/051 FR-007 的代执行边界）。
///
/// 输出与中止语义与本地 spawn 分支一致：`toolProgress` 按块上报，`ctx.cancel` 置位后
/// 把 `kill` 发给代理（Core 不持有 `Child` 句柄，中止必须翻译成请求）。
///
/// 超时在这里**不**杀进程：与本地分支同一口径，超时由调用方（引擎）决定是否转后台。
/// 代理侧的 `kill` 只服务中止与「等待应答超时」两种情形。
pub(crate) fn run_bash_through_proxy(
    shell: &crate::shell::ShellInfo,
    command: &str,
    cwd: &str,
    ctx: &ToolContext,
    timeout_ms: u64,
) -> ToolOutcome {
    let Some(proxy) = ctx.proxy() else {
        return ToolOutcome::Error("Bash: 该会话没有可用的挂载代理".to_string());
    };
    let mut argv = vec![shell.path.clone()];
    argv.extend(shell.args.iter().cloned());
    argv.push(command.to_string());
    let env = match crate::shell_env::child_env() {
        Ok(env) => env,
        Err(error) => return ToolOutcome::Error(format!("Bash: {error}")),
    };
    let spec = crate::mount_proxy::SpawnSpec {
        argv,
        cwd: std::path::PathBuf::from(cwd),
        env,
        stdin: None,
    };
    let id = match proxy.start_spawn(spec) {
        Ok(id) => id,
        Err(error) => return ToolOutcome::Error(format!("Bash: {error}")),
    };
    let started = std::time::Instant::now();
    // 超时设为「死线 + 一段余量」：死线到了由**引擎**决定转后台，这里只防止代理永不
    // 回应导致工具线程挂死。
    let wait = if timeout_ms == 0 {
        std::time::Duration::from_secs(24 * 60 * 60)
    } else {
        std::time::Duration::from_millis(timeout_ms) + std::time::Duration::from_secs(30)
    };
    let mut full: Vec<u8> = Vec::new();
    let mut stderr_all: Vec<u8> = Vec::new();
    let progress = ctx.on_progress.clone();
    let outcome = proxy.wait_spawn(
        id,
        wait,
        ctx.cancel.as_deref(),
        |stdout_chunk, stderr_chunk| {
            full.extend_from_slice(stdout_chunk);
            stderr_all.extend_from_slice(stderr_chunk);
            if let Some(callback) = &progress {
                let text = String::from_utf8_lossy(&full).to_string();
                callback(BashProgress {
                    output: preview_of(&text, 4096),
                    full_output: preview_of(&text, 4096),
                    elapsed_time_seconds: started.elapsed().as_secs_f64(),
                    total_lines: text.lines().count(),
                    total_bytes: full.len(),
                    timeout_ms,
                });
            }
        },
    );
    let cancelled = ctx
        .cancel
        .as_ref()
        .map(|flag| flag.load(Ordering::Relaxed))
        .unwrap_or(false);
    match outcome {
        Ok(outcome) => {
            // 与本地分支同形：stdout 在前，stderr 追加在后，非零退出追加 Exit code
            let mut output = String::from_utf8_lossy(&outcome.stdout).to_string();
            let stderr = String::from_utf8_lossy(&outcome.stderr).to_string();
            if !stderr.is_empty() {
                if !output.is_empty() {
                    output.push('\n');
                }
                output.push_str(&stderr);
            }
            let status = outcome.code;
            if status != 0 && !cancelled {
                output.push_str(&format!("\nExit code: {status}"));
            }
            let trimmed = crate::util::js_trim(&output);
            let mut content = if trimmed.is_empty() {
                "(无输出)".to_string()
            } else {
                trimmed.to_string()
            };
            if cancelled {
                content.push_str(
                    "
Command was interrupted",
                );
            }
            if status != 0 || cancelled {
                ToolOutcome::CommandFailed {
                    text: content,
                    exit_code: if cancelled { 130 } else { status },
                }
            } else {
                with_sed_read_reminder(command, ToolOutcome::Success(content))
            }
        }
        Err(error) => ToolOutcome::Error(format!("Bash: {error}")),
    }
}

/// 取文本的尾部预览（与本地管道的 4K 预览同一口径）
pub(crate) fn preview_of(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_string();
    }
    // 按字符边界截，避免把一个多字节字符切成两半
    let mut start = text.len() - limit;
    while start < text.len() && !text.is_char_boundary(start) {
        start += 1;
    }
    text[start..].to_string()
}

/// 前台管道的共享汇。
///
/// `full` 是两个流共用的累计输出（`fullOutput` 按到达顺序拼接）；
/// `file` 在「自动转后台」时置位——之后每个块除了进 `full`，还会**原样字节**追加到
/// 输出文件。
///
/// 二者共用同一把锁是刻意的：转入后台时必须「把已累积输出写进文件」与「挂上文件句柄」
/// 原子完成，否则读取线程在两步之间读到的块会既不在文件里、也不在最终结果里。
#[derive(Default)]
pub(crate) struct PipeSink {
    full: String,
    /// 已累积输出的**原始字节**（与 `full` 同序）。转入后台时用它写输出文件：
    /// `full` 是解码后的文本，按 UTF-8 写回会把 GBK 等非 UTF-8 的字节永久改形
    /// （`docs/features/background-bash.md` 第 4 节）。
    raw: Vec<u8>,
    file: Option<std::fs::File>,
}

impl PipeSink {
    /// 已累积输出文本的快照（前台执行被中止 / 超时时收尾用）。
    pub(crate) fn snapshot_text(&self) -> String {
        self.full.clone()
    }
}

/// 前台命令转入后台继续执行。
///
/// 触发条件：前台预算超时、（sleep / 普通命令的）后台任务完成通知，或用户在
/// Bash 卡片上点「转后台」（`manual = true`，`UiEvent.bashBackgroundRequested`）。
/// 流程：把已累积输出写进输出文件 → 把文件句柄挂到共享汇（后续输出直接进文件）→
/// 登记为后台任务 → 把子进程交给等待线程 → 立即返回「已转入后台」的结果。
///
/// 返回结果的 `stdout` 是转入后台前已累积的输出，`stderr` 是给模型的说明
/// （由 `background_result_text` 拼进 tool_result）。
///
/// 手工转后台成功时置 `ctx.pause`（下一轮 LLM 请求不发起）；转换失败走早退分支，
/// 不置暂停。查询收尾的兜底提醒不会为该任务立刻补 reminder（任务刚注册，距上次
/// 访问不足最小间隔，见 `docs/features/background-bash.md` 第 4 节）。
pub(crate) fn auto_background_command(
    child: std::process::Child,
    command: &str,
    description: &str,
    ctx: &ToolContext,
    sink: &std::sync::Arc<std::sync::Mutex<PipeSink>>,
    started: std::time::Instant,
    manual: bool,
) -> ToolOutcome {
    use std::io::Write;

    let elapsed = started.elapsed().as_millis() as u64;
    let task_id = crate::bash_task::generate_auto_task_id();

    // 打开输出文件失败（含落点解析失败：宿主环境 / 主目录不可得）：杀掉子进程
    // 按「超时失败」收尾
    let (output_path, mut file) =
        match crate::bash_task::task_output_path(&ctx.session_id, &task_id).and_then(|path| {
            path.parent()
                .map(std::fs::create_dir_all)
                .unwrap_or(Ok(()))
                .map_err(|err| err.to_string())
                .and_then(|_| std::fs::File::create(&path).map_err(|err| err.to_string()))
                .map(|file| (path, file))
        }) {
            Ok(pair) => pair,
            Err(error) => {
                let mut child = child;
                // 与中止同口径：连树一起杀，避免启动器模式下命令继续跑
                let pid = child.id();
                crate::bash_task::kill_tree(&mut child, pid);
                let stdout = sink.lock().unwrap().full.clone();
                let stderr = format!(
                    "Command timed out after {elapsed}ms, and failed to open output file for \
                 auto-background: {error}"
                );
                return ToolOutcome::CommandFailed {
                    text: join_stdout_stderr(&stdout, &stderr),
                    exit_code: 124,
                };
            }
        };

    // 已累积输出先落文件，再原子地挂上文件句柄（写**原始字节**：解码只发生在提交给
    // 模型 / UI 的那一侧，落盘保留进程实际吐出的内容）
    let (stdout, pid) = {
        let mut sink = sink.lock().unwrap();
        let _ = file.write_all(&sink.raw);
        let _ = file.flush();
        sink.file = Some(file);
        (sink.full.clone(), child.id())
    };

    let kill = crate::bash_task::register_running(
        &task_id,
        description,
        command,
        &ctx.session_id,
        pid,
        ctx.background.clone(),
    );
    crate::bash_task::watch_backgrounded(child, task_id.clone(), kill, ctx.background.clone());

    // 手工转后台成功：置循环暂停信号（工具结果照常进上下文，下一轮 LLM 请求
    // 不发起）。`source_task` 随暂停信号带给消费方，由它把该任务登记为「已兜底」：
    // 消费收尾的兜底提醒不再为它立刻补 reminder。
    if manual {
        if let Some(pause) = &ctx.pause {
            pause.request(Some(task_id.clone()));
        }
    }

    // `find` 提示（命令里出现 `find` 时提醒模型重新读需求）。
    // 已累积的输出（含命令自身的 stderr）都在 `stdout` 里，这里只回传提示；
    // 「已转入后台」的说明由 `background_result_text` 拼一次。
    let reminder = if contains_find_word(command) {
        "[reminder] The command contains `find` and took longer than expected. Try re-reading \
         the user's request carefully — there is usually a clue about the exact file path or \
         pattern to use, which can help narrow the search scope."
    } else {
        ""
    };

    with_sed_read_reminder(
        command,
        ToolOutcome::Success(background_result_text(
            &task_id,
            &stdout,
            reminder,
            true,
            Some(elapsed),
            &output_path.to_string_lossy(),
        )),
    )
}

/// JS `stdout || ''` + `if (stderr) output += (output ? '\n' : '') + stderr`
/// （对齐 `tools/bash/Result.ts` 的拼接口径）
pub(crate) fn join_stdout_stderr(stdout: &str, stderr: &str) -> String {
    let mut output = stdout.to_string();
    if !stderr.is_empty() {
        if !output.is_empty() {
            output.push('\n');
        }
        output.push_str(stderr);
    }
    output
}

/// JS `/\bfind\b/.test(command)`（`\b` 是 ASCII 词边界）
pub(crate) fn contains_find_word(command: &str) -> bool {
    let bytes = command.as_bytes();
    let mut index = 0;
    while let Some(found) = command[index..].find("find") {
        let start = index + found;
        let end = start + 4;
        let before_ok = start == 0 || !is_word_byte(bytes[start - 1]);
        let after_ok = end >= bytes.len() || !is_word_byte(bytes[end]);
        if before_ok && after_ok {
            return true;
        }
        index = start + 1;
    }
    false
}

/// JS `\w` 的 ASCII 子集（`[A-Za-z0-9_]`）
pub(crate) fn is_word_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// JS `Boolean(value)`（对齐 zod 的 `z.coerce.boolean()`）：只有 `false` / `0` /
/// `""` / `null` / `undefined` / `NaN` 为假，其余（含字符串 `"false"`）为真。
pub(crate) fn js_coerce_bool(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().map(|value| value != 0.0).unwrap_or(false),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(_)) | Some(Value::Object(_)) => true,
    }
}

/// Bash 的 `restricted` 参数（缺省 `true`）。
///
/// 与 `detach` / `run_in_background`（缺省 `false`）方向相反：**没传就是收紧**，只有显式给出
/// 假值才关闭 `sleep` 这条限制。给定值一律走 `js_coerce_bool`（与既有布尔字段同一套 JS 真值语义，
/// 即字符串 `"false"` 视为真）。默认值只在这一处定义
/// （`docs/architecture/principles.md` 第 9 节）。
pub(crate) fn bash_restricted(input: &Value) -> bool {
    match input.get("restricted") {
        None => true,
        Some(value) => js_coerce_bool(Some(value)),
    }
}

/// 后台命令的 tool_result 文案（对齐 `tools/bash/Result.ts` 的 `backgroundTaskId` 分支）。
///
/// - `stdout` 是「转入后台前已累积的输出」：必须拼在提示**之前**，否则 Bash 卡片会从
///   流式阶段的高度突变为几行文本；
/// - `auto_backgrounded` 为真时用「已自动转入后台」文案（`elapsed_ms` 是转入后台前
///   已在前台运行的时长），并把 `stderr`（命令自身的错误输出 + `find` 提示）附在末尾。
pub(crate) fn background_result_text(
    task_id: &str,
    stdout: &str,
    stderr: &str,
    auto_backgrounded: bool,
    elapsed_ms: Option<u64>,
    output_path: &str,
) -> String {
    let mut info = if auto_backgrounded {
        // 自动转后台的说明只在这里拼一次：`auto_background_command` 只回传命令自身的
        // stderr 与 `find` 提示，避免 taskId / 完成通知在同一个 tool_result 里出现两遍。
        let elapsed_note = elapsed_ms
            .map(|ms| format!(" after {ms}ms"))
            .unwrap_or_default();
        let reminder_label = crate::bash_task::background_reminder_interval_label(0);
        format!(
            "Command moved to the background{elapsed_note} (task ID: {task_id}). Output is \
             being written to: {output_path}. Do not poll for the result — you will be notified \
             when it completes. If it is still running, you will get a progress reminder in \
             {reminder_label}. Continue with other tasks in the meantime; if there is nothing \
             else to do, end this turn."
        )
    } else {
        let reminder_label = crate::bash_task::background_reminder_interval_label(0);
        format!(
            "Command running in background with ID: {task_id}. Output is being written to: \
             {output_path}. You will be notified automatically when it completes. If it is still \
             running, you will get a progress reminder in {reminder_label}. Continue with other \
             tasks in the meantime."
        )
    };
    if auto_backgrounded && !stderr.is_empty() {
        info.push('\n');
        info.push_str(stderr);
    }
    // JS `(stdout || '').trimEnd()` 后判空：全空白等同于空串
    let partial = util::js_trim_end(stdout);
    if partial.is_empty() {
        info
    } else {
        format!("{partial}\n{info}")
    }
}

/// 逐块读一个子进程管道：累积到 `full`（stdout / stderr 共用，保证 `fullOutput`
/// 是「按到达顺序拼接」的完整输出），并按块回调进度。
///
/// 返回值是该管道自己的完整字节（最终结果仍按 stdout / stderr 分开拼接）。
/// `stop` 置位后立即停止读取（中止 / 超时收尾），不再上报进度。
pub(crate) fn read_pipe(
    mut pipe: impl Read,
    full: std::sync::Arc<std::sync::Mutex<PipeSink>>,
    progress: Option<std::sync::Arc<dyn Fn(BashProgress) + Send + Sync>>,
    started: std::time::Instant,
    timeout_ms: u64,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
) -> Vec<u8> {
    use std::io::Write;

    let mut collected: Vec<u8> = Vec::new();
    let mut buffer = [0u8; 8192];
    // 逐块解码，跨块不劈字（`docs/features/background-bash.md` 第 4 节）：`read` 的
    // 8 KiB 边界会把多字节字符切成两半，逐块 `from_utf8_lossy` 会让一个汉字变成
    // 两个 U+FFFD。解码器把不完整的尾巴留到下一块，并在收尾时按整条流判定码页
    // （Windows 上 cmd.exe / 老工具按控制台代码页输出，简体中文是 GBK）。
    let mut decoder = crate::text_decode::OutputDecoder::new();
    loop {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        match pipe.read(&mut buffer) {
            Ok(0) | Err(_) => break,
            Ok(size) => {
                collected.extend_from_slice(&buffer[..size]);
                let chunk = decoder.push(&buffer[..size]);
                // 整个块是一段临界区：追加到 `full` 后立刻按同一份快照发进度，
                // 锁外不再需要这份快照（进度回调是唯一消费者）。
                {
                    let mut full = full.lock().unwrap();
                    full.full.push_str(&chunk);
                    full.raw.extend_from_slice(&buffer[..size]);
                    // 已转入后台：原始字节追加到输出文件（不经过解码，
                    // 等价于直接写 `data` Buffer）
                    if let Some(file) = full.file.as_mut() {
                        let _ = file.write_all(&buffer[..size]);
                        let _ = file.flush();
                    }
                    let snapshot = full.full.clone();
                    // 中止 / 超时置位时，已在途的 `read` 仍会返回数据：字节照常计入快照
                    // （中断结果用 `fullOutput` 收尾），但**不再上报进度**——工具结果已经
                    // 发出，迟到的 `toolProgress` 会让 UI 把已结束的卡片当成还在执行
                    // （`specs/defects/bash-abort-does-not-kill-process-tree.md`）。
                    let stopped = stop.load(Ordering::Relaxed);
                    if !stopped {
                        if let Some(callback) = &progress {
                            // 进度在锁内发射：stdout / stderr 两条管道共用 full，
                            // 锁外发射时后到的回调可能带着更旧的快照，total_bytes
                            // 会回跳（UI 进度倒退；specs/defects/
                            // bash-progress-total-can-regress）。锁内发射使事件顺序
                            // 与快照时序一致，total 单调不减。
                            callback(BashProgress {
                                output: chunk,
                                full_output: util::clamp_output(
                                    &snapshot,
                                    TOOL_RESULT_HEAD,
                                    TOOL_RESULT_TAIL,
                                ),
                                elapsed_time_seconds: started.elapsed().as_secs_f64(),
                                total_lines: snapshot.split('\n').count(),
                                // `totalBytes: fullOutput.length`（UTF-16）
                                total_bytes: util::utf16_len(&snapshot),
                                timeout_ms,
                            });
                        }
                    }
                }
                if stop.load(Ordering::Relaxed) {
                    break;
                }
            }
        }
    }
    // 收尾：按整条流判定码页解完（尾巴上被切开的字符在这里补齐）
    let _ = decoder.finish(&collected);
    collected
}
