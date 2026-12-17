//! Grep / Glob 工具与 ripgrep 落点（含代理执行）。
//!
//! 由 `src/tools.rs` 声明为子模块；父模块与兄弟模块的条目经 `use super::…` 引入。

use super::*;

// ==================== ripgrep ====================

/// 解析随 Core 分发的 ripgrep 产物；缺失时回退到 PATH 里的 `rg`。
///
/// 定位逻辑只有一份（`bundled_tools::resolve`）：与工具 shell 的 PATH 前置消费同一份结果，
/// 避免「Grep 找得到 rg、PATH 里却没有」的幽灵状态（specs/044 FR-005）。
pub(crate) fn ripgrep_path() -> String {
    match crate::bundled_tools::resolve(crate::bundled_tools::BUNDLED_TOOLS[0]) {
        Some(path) => path.to_string_lossy().to_string(),
        None => "rg".to_string(),
    }
}

/// ripgrep 单次搜索上限
pub(crate) const RIPGREP_TIMEOUT: Duration = Duration::from_secs(20);

/// 执行 ripgrep。
///
/// **不设置 `current_dir`**，让 rg 继承
/// Core 进程的工作目录（宿主启动 Core 时也不指定 cwd，因此两边看到同一个 cwd）。
/// 这一点会影响 `--glob` 的语义：ripgrep 对含 `/` 的 glob 模式是相对「当前工作
/// 目录」而非搜索根匹配的。此前把 cwd 设成搜索根，`sub/*.txt` 在 Standalone 能
/// 命中（宿主 cwd 下没有 `sub/`），此前设成搜索根时结果不同。
/// 跑一条 `rg` 命令。
///
/// `ctx` 决定谁执行：隔离会话经常驻挂载代理（视图在**它的**命名空间里，Core 自己 spa
/// 出来的 `rg` 看不到叠加层），其余直接 spawn。两条路的输出形状必须一致——调用方按行
/// 解析，不能有一条路多出前缀。
pub(crate) fn run_ripgrep_with(
    args: &[String],
    ctx: Option<&ToolContext>,
) -> Result<String, String> {
    if let Some(context) = ctx {
        if context.proxy().is_some() {
            return run_ripgrep_through_proxy(args, context);
        }
    }
    run_ripgrep(args)
}

/// 经代理跑 `rg`，只回 stdout（stderr 并入错误信息）。
pub(crate) fn run_ripgrep_through_proxy(
    args: &[String],
    ctx: &ToolContext,
) -> Result<String, String> {
    let Some(proxy) = ctx.proxy() else {
        return Err("该会话没有可用的挂载代理".to_string());
    };
    let mut argv = vec![ripgrep_path()];
    argv.extend(args.iter().cloned());
    let env = crate::shell_env::child_env()?;
    let id = proxy.start_spawn(crate::mount_proxy::SpawnSpec {
        argv,
        cwd: std::path::PathBuf::from(&ctx.cwd),
        env,
        stdin: None,
    })?;
    let outcome = proxy.wait_spawn(
        id,
        RIPGREP_TIMEOUT + std::time::Duration::from_secs(5),
        None,
        |_stdout, _stderr| {},
    )?;
    // rg 的退出码 1 = 无匹配，不是错误（与本地分支同一口径）
    if outcome.code != 0 && outcome.code != 1 {
        return Err(format!(
            "ripgrep failed: {}",
            String::from_utf8_lossy(&outcome.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&outcome.stdout).to_string())
}

pub(crate) fn run_ripgrep(args: &[String]) -> Result<String, String> {
    let executable = ripgrep_path();
    let mut cmd = Command::new(&executable);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    util::hide_console(&mut cmd);
    // `rg` 是原生进程（自带产物缺失时还可能来自 PATH）：要 Windows 形式的那份
    crate::shell_env::apply_native(&mut cmd)?;
    let mut child = cmd.spawn().map_err(|err| {
        // 对齐 Node `execFile` 的错误文案（`spawn <path> <UV_ERRNO>`）
        let code = match err.kind() {
            std::io::ErrorKind::NotFound => "ENOENT",
            std::io::ErrorKind::PermissionDenied => "EACCES",
            _ => "UNKNOWN",
        };
        format!("spawn {executable} {code}")
    })?;

    // 并发读取，避免大结果集时子进程阻塞在管道写；同时加超时，病态正则不会挂住消费线程。
    let stdout_handle = child.stdout.take().map(|mut pipe| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = pipe.read_to_end(&mut buf);
            buf
        })
    });
    let stderr_handle = child.stderr.take().map(|mut pipe| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = pipe.read_to_end(&mut buf);
            buf
        })
    });
    let deadline = std::time::Instant::now() + RIPGREP_TIMEOUT;
    let mut timed_out = false;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    timed_out = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(err) => {
                let _ = child.kill();
                return Err(format!("ripgrep wait failed: {err}"));
            }
        }
    }
    let code = child.wait().ok().and_then(|status| status.code());
    let stdout = String::from_utf8_lossy(
        &stdout_handle
            .map(|handle| handle.join().unwrap_or_default())
            .unwrap_or_default(),
    )
    .to_string();
    let stderr = String::from_utf8_lossy(
        &stderr_handle
            .map(|handle| handle.join().unwrap_or_default())
            .unwrap_or_default(),
    )
    .to_string();
    if timed_out {
        return Err(format!(
            "ripgrep timed out after {}s",
            RIPGREP_TIMEOUT.as_secs()
        ));
    }
    // 退出码 1 = 无匹配，不是错误
    if code == Some(1) {
        return Ok(String::new());
    }
    if code != Some(0) {
        // 对齐 Node `execFile` 的失败文案：`Command failed: <cmd> <args...>\n<stderr>`
        // （stderr 原样保留，包含结尾换行）。
        let mut command_line = executable.clone();
        for arg in args {
            command_line.push(' ');
            command_line.push_str(arg);
        }
        return Err(format!("Command failed: {command_line}\n{stderr}"));
    }
    Ok(stdout)
}

/// 把 ripgrep 的 stdout 解析成行：
/// `stdout.trim().split('\n').filter((line) => line.length > 0)`。
///
/// 两个容易忽略的点：
/// - 先对整个 stdout 做 **JS 口径**的 trim（含最后一行的尾随空格与 CRLF）。
///   rg 的 content 输出会原样带出匹配行的尾随空格；Rust 的 `.lines()` 不会去掉，
///   而 JS 口径的 `.trim()` 会。
/// - 按 `\n` 切分（**不是** `str::lines()`）：中间行的 `\r`（CRLF 文件里的匹配行）
///   JS 口径原样保留，`.lines()` 会把 `\r` 吃掉。
pub(crate) fn ripgrep_lines(stdout: &str) -> Vec<String> {
    crate::util::js_trim(stdout)
        .split('\n')
        .filter(|line| !line.is_empty())
        .map(|line| line.to_string())
        .collect()
}

/// 去掉搜索根前缀，得到相对路径（对齐 `path.relative(searchPath, filePath)`）
pub(crate) fn strip_search_root(search_path: &str, line: &str) -> String {
    let base = search_path.trim_end_matches(['\\', '/']);
    if base.is_empty() {
        return line.to_string();
    }
    let head = line.get(..base.len());
    let is_prefix = match head {
        Some(value) if cfg!(windows) => value.eq_ignore_ascii_case(base),
        Some(value) => value == base,
        None => false,
    };
    if !is_prefix {
        return line.to_string();
    }
    let rest = line[base.len()..].trim_start_matches(['\\', '/']);
    if rest.is_empty() {
        line.to_string()
    } else {
        rest.to_string()
    }
}

/// 把 glob 参数拆成多个 `--glob`（空白分隔，非 `{...}` 再按 `,` 拆）
pub(crate) fn split_glob_patterns(glob: &str) -> Vec<String> {
    let mut out = Vec::new();
    // JS 空白口径（U+0085 / U+FEFF 行为与
    // Rust `split_whitespace` 相反）
    for raw in glob
        .split(crate::util::is_js_whitespace)
        .filter(|part| !part.is_empty())
    {
        if raw.contains('{') && raw.contains('}') {
            out.push(raw.to_string());
        } else {
            for part in raw.split(',') {
                if !part.is_empty() {
                    out.push(part.to_string());
                }
            }
        }
    }
    out
}

/// `applyHeadLimit`：head_limit 缺省 250，0 表示不限；返回是否触发分页
pub(crate) fn apply_head_limit(
    items: &[String],
    head_limit: Option<u64>,
    offset: usize,
) -> (Vec<String>, Option<u64>) {
    if head_limit == Some(0) {
        return (items.iter().skip(offset).cloned().collect(), None);
    }
    let effective = head_limit.unwrap_or(250);
    let sliced: Vec<String> = items
        .iter()
        .skip(offset)
        .take(effective as usize)
        .cloned()
        .collect();
    let was_truncated = items.len().saturating_sub(offset) as u64 > effective;
    (sliced, if was_truncated { Some(effective) } else { None })
}

/// 分页说明串
pub(crate) fn pagination_info(applied_limit: Option<u64>, offset: usize) -> String {
    if applied_limit.is_none() && offset == 0 {
        String::new()
    } else {
        let limit = applied_limit
            .map(|value| value.to_string())
            .unwrap_or_else(|| "unlimited".to_string());
        format!("limit: {limit}, offset: {offset}")
    }
}

pub(crate) fn run_grep(input: &Value, ctx: &ToolContext) -> ToolOutcome {
    // `!pattern` 视为缺参（空串是假值）
    let Some(pattern) = input_str(input, "pattern").filter(|value| !value.is_empty()) else {
        return ToolOutcome::Error("pattern is required and must be a string".to_string());
    };
    let search_path = match input_str(input, "path") {
        Some(path) => {
            let real = expand_path(&ctx.cwd, &path);
            // 搜索是只读：工作区外的目录按真实磁盘走（`read_path`）
            match ctx.read_path(&real) {
                Ok(path) => path.to_string_lossy().to_string(),
                Err(reason) => return ToolOutcome::Error(format!("Grep: {reason}")),
            }
        }
        // 缺省在当前工作区搜索：`cwd` 也要经视图解析，否则隔离对话搜的是磁盘
        None => match ctx.read_path(std::path::Path::new(&ctx.cwd)) {
            Ok(path) => path.to_string_lossy().to_string(),
            Err(reason) => return ToolOutcome::Error(format!("Grep: {reason}")),
        },
    };
    // 缺省 files_with_matches
    let mode = input_str(input, "output_mode").unwrap_or_else(|| "files_with_matches".to_string());
    let case_insensitive = input_bool(input, "-i").unwrap_or(false);
    let show_line_numbers = input_bool(input, "-n").unwrap_or(true);
    let multiline = input_bool(input, "multiline").unwrap_or(false);
    let head_limit = input_u64(input, "head_limit");
    let offset = input_u64(input, "offset").unwrap_or(0) as usize;

    // 参数与顺序（`--color` / `--` 都不传：rg 在非 TTY
    // 下本就不上色，且错误文案会带上完整命令行，多一个参数就不一致）。
    let mut args: Vec<String> = vec!["--hidden".into()];
    for dir in [".git", ".svn", ".hg", ".bzr", ".jj", ".sl"] {
        args.push("--glob".into());
        args.push(format!("!{dir}"));
    }
    args.push("--max-columns".into());
    args.push("500".into());
    if multiline {
        args.push("-U".into());
        args.push("--multiline-dotall".into());
    }
    if case_insensitive {
        args.push("-i".into());
    }
    match mode.as_str() {
        "files_with_matches" => args.push("-l".into()),
        "count" => args.push("-c".into()),
        _ => {}
    }
    if show_line_numbers && mode == "content" {
        args.push("-n".into());
    }
    if mode == "content" {
        if let Some(value) = input_u64(input, "context") {
            args.push("-C".into());
            args.push(value.to_string());
        } else if let Some(value) = input_u64(input, "-C") {
            args.push("-C".into());
            args.push(value.to_string());
        } else {
            if let Some(value) = input_u64(input, "-B") {
                args.push("-B".into());
                args.push(value.to_string());
            }
            if let Some(value) = input_u64(input, "-A") {
                args.push("-A".into());
                args.push(value.to_string());
            }
        }
    }
    // 以 `-` 开头的 pattern 会被 rg 当作选项解析（`--pre=<cmd>` 可执行任意程序），
    // 因此加 `-e` 显式声明为模式。
    if pattern.starts_with('-') {
        args.push("-e".into());
        args.push(pattern);
    } else {
        args.push(pattern);
    }
    if let Some(file_type) = input_str(input, "type") {
        args.push("--type".into());
        args.push(file_type);
    }
    if let Some(glob) = input_str(input, "glob") {
        for glob_pattern in split_glob_patterns(&glob) {
            args.push("--glob".into());
            args.push(glob_pattern);
        }
    }
    args.push(search_path.clone());

    match run_ripgrep_with(&args, Some(ctx)) {
        Ok(stdout) => {
            let lines = ripgrep_lines(&stdout);
            let (limited, applied_limit) = apply_head_limit(&lines, head_limit, offset);
            let limit_info = pagination_info(applied_limit, offset);
            match mode.as_str() {
                "content" => {
                    // 相对路径：剥掉搜索根前缀（rg 以绝对搜索根返回绝对路径）。
                    //
                    // 不用 `line.indexOf(':')` 截「文件路径」：
                    // 在 Windows 绝对路径（`D:\...`）上会把盘符后的
                    // `:` 当成字段分隔符，再交给 `path.relative` 解析，产出
                    // `D:\<process.cwd>\D:\...\a.txt:1:...` 这类错乱路径（搜索目录与
                    // 进程工作目录不同盘时尤其明显）。count / files 模式用
                    // `lastIndexOf(':')` / 完整路径，没有这个问题。Rust 统一剥前缀，
                    // 得到正确且稳定的相对路径。
                    let final_lines: Vec<String> = limited
                        .iter()
                        .map(|line| strip_search_root(&search_path, line))
                        .collect();
                    let content = final_lines.join("\n");
                    let mut text = if content.is_empty() {
                        "No matches found".to_string()
                    } else {
                        content
                    };
                    if !limit_info.is_empty() {
                        text.push_str(&format!(
                            "\n\n[Showing results with pagination = {limit_info}]"
                        ));
                    }
                    ToolOutcome::Success(text)
                }
                "count" => {
                    let final_lines: Vec<String> = limited
                        .iter()
                        .map(|line| strip_search_root(&search_path, line))
                        .collect();
                    let mut total_matches = 0usize;
                    let mut file_count = 0usize;
                    for line in &final_lines {
                        if let Some(index) = line.rfind(':') {
                            if let Ok(count) = line[index + 1..].trim().parse::<usize>() {
                                total_matches += count;
                                file_count += 1;
                            }
                        }
                    }
                    let content = final_lines.join("\n");
                    let mut text = if content.is_empty() {
                        "No matches found".to_string()
                    } else {
                        content
                    };
                    let occurrence = if total_matches == 1 {
                        "occurrence"
                    } else {
                        "occurrences"
                    };
                    let file_word = if file_count == 1 { "file" } else { "files" };
                    text.push_str(&format!(
                        "\n\nFound {total_matches} total {occurrence} across {file_count} {file_word}."
                    ));
                    if !limit_info.is_empty() {
                        text.push_str(&format!(" with pagination = {limit_info}"));
                    }
                    ToolOutcome::Success(text)
                }
                _ => {
                    let filenames: Vec<String> = limited
                        .iter()
                        .map(|line| strip_search_root(&search_path, line))
                        .collect();
                    if filenames.is_empty() {
                        return ToolOutcome::Success("No files found".to_string());
                    }
                    let num_files = filenames.len();
                    let file_word = if num_files == 1 { "file" } else { "files" };
                    let mut text = format!("Found {num_files} {file_word}");
                    if !limit_info.is_empty() {
                        text.push_str(&format!(" {limit_info}"));
                    }
                    text.push('\n');
                    text.push_str(&filenames.join("\n"));
                    ToolOutcome::Success(text)
                }
            }
        }
        Err(err) => ToolOutcome::Error(err),
    }
}

/// 绝对 glob 模式：拆出静态基准目录与相对模式（对齐 `extractGlobBaseDirectory`）
pub(crate) fn extract_glob_base_directory(pattern: &str) -> (String, String) {
    let glob_index = pattern.find(['*', '?', '[', '{']);
    match glob_index {
        None => {
            let path = Path::new(pattern);
            let dir = path
                .parent()
                .map(|value| value.to_string_lossy().to_string())
                .unwrap_or_default();
            let file = path
                .file_name()
                .map(|value| value.to_string_lossy().to_string())
                .unwrap_or_default();
            (dir, file)
        }
        Some(index) => {
            let static_prefix = &pattern[..index];
            match static_prefix.rfind(['/', '\\']) {
                None => (String::new(), pattern.to_string()),
                Some(sep) => {
                    let base = &static_prefix[..sep];
                    let rel = &pattern[sep + 1..];
                    let base = if base.is_empty() && sep == 0 {
                        "/"
                    } else {
                        base
                    };
                    (base.to_string(), rel.to_string())
                }
            }
        }
    }
}

pub(crate) fn run_glob(input: &Value, ctx: &ToolContext) -> ToolOutcome {
    // `!pattern` 视为缺参（空串是假值）
    let Some(pattern) = input_str(input, "pattern").filter(|value| !value.is_empty()) else {
        return ToolOutcome::Error("pattern is required and must be a string".to_string());
    };
    // 搜索目录经视图解析：隔离对话的基线来自磁盘、改动在上层，只看磁盘会漏掉
    // 本对话刚写出的文件（`docs/architecture/principles.md` 铁律 4.4）。
    let mut search_dir = match input_str(input, "path") {
        Some(path) => {
            let real = expand_path(&ctx.cwd, &path);
            match ctx.read_path(&real) {
                Ok(path) => path.to_string_lossy().to_string(),
                Err(reason) => return ToolOutcome::Error(format!("Glob: {reason}")),
            }
        }
        None => match ctx.read_path(std::path::Path::new(&ctx.cwd)) {
            Ok(path) => path.to_string_lossy().to_string(),
            Err(reason) => return ToolOutcome::Error(format!("Glob: {reason}")),
        },
    };
    let mut search_pattern = pattern.clone();
    if is_absolute_like_node(&pattern) {
        let (base, relative) = extract_glob_base_directory(&pattern);
        if !base.is_empty() {
            search_dir = base;
            search_pattern = relative;
        }
    }

    // 参数与顺序（不传 `--color` / `--`）
    let args: Vec<String> = vec![
        "--files".into(),
        "--glob".into(),
        search_pattern,
        "--sort=modified".into(),
        "--no-ignore".into(),
        "--hidden".into(),
        search_dir.clone(),
    ];
    match run_ripgrep_with(&args, Some(ctx)) {
        Ok(stdout) => {
            let lines = ripgrep_lines(&stdout);
            let absolute: Vec<String> = lines
                .iter()
                .map(|path| {
                    if is_absolute_like_node(path) {
                        path.clone()
                    } else {
                        Path::new(&search_dir)
                            .join(path)
                            .to_string_lossy()
                            .to_string()
                    }
                })
                .collect();
            let truncated = absolute.len() > 100;
            let filenames: Vec<String> = absolute
                .iter()
                .take(100)
                .map(|path| strip_search_root(&search_dir, path))
                .collect();
            if filenames.is_empty() {
                return ToolOutcome::Success("No files found".to_string());
            }
            let num_files = filenames.len();
            let file_word = if num_files == 1 { "file" } else { "files" };
            let mut text = format!("Found {num_files} {file_word}\n{}", filenames.join("\n"));
            if truncated {
                text.push_str(
                    "\n(Results are truncated. Consider using a more specific path or pattern.)",
                );
            }
            ToolOutcome::Success(text)
        }
        Err(err) => ToolOutcome::Error(err),
    }
}
