//! Grep / Glob 与 ripgrep 落点
//!
//! 夹具（`context` / `text` / `decode_hex` 等）在 `tools_tests.rs`，这里只装用例。

use super::tests::*;
use super::*;
use crate::test_support::{ripgrep_available, Sandbox};
use serde_json::json;

#[test]
fn grep_requires_a_pattern() {
    let sandbox = Sandbox::new("tools-grep-missing");
    let outcome = execute("Grep", &json!({}), &context(&sandbox));
    assert_eq!(text(&outcome), "pattern is required and must be a string");

    // 空串与缺参同义
    let empty = execute("Grep", &json!({ "pattern": "" }), &context(&sandbox));
    assert_eq!(text(&empty), "pattern is required and must be a string");
}

#[test]
fn grep_defaults_to_files_with_matches() {
    if !ripgrep_available() {
        return;
    }
    let sandbox = grep_sandbox("tools-grep-default");
    let outcome = execute("Grep", &json!({ "pattern": "alpha" }), &context(&sandbox));
    assert!(!outcome.is_error(), "got {}", text(&outcome));
    let output = text(&outcome);
    // 默认 files_with_matches：只列文件，不列匹配行
    assert!(output.starts_with("Found "), "got {output}");
    assert!(output.contains("a.ts"), "got {output}");
    assert!(output.contains("notes.md"), "got {output}");
    assert!(!output.contains("export const"), "只应列出文件名: {output}");
}

#[test]
fn grep_lists_matching_lines_with_numbers() {
    if !ripgrep_available() {
        return;
    }
    let sandbox = grep_sandbox("tools-grep-content");
    let outcome = execute(
        "Grep",
        &json!({ "pattern": "alpha", "output_mode": "content" }),
        &context(&sandbox),
    );
    assert!(!outcome.is_error(), "got {}", text(&outcome));
    let output = text(&outcome);
    assert!(output.contains("a.ts"), "got {output}");
    assert!(output.contains(":1:export const alpha"), "got {output}");
}

#[test]
fn grep_treats_dash_prefixed_pattern_as_a_pattern_not_an_option() {
    if !ripgrep_available() {
        return;
    }
    // `--pre=<cmd>` 这类 pattern 若被 rg 当成选项，会变成任意命令执行；
    // 这里必须按字面量匹配，并返回匹配行而不是执行。
    let sandbox = Sandbox::new("tools-grep-dash-pattern");
    sandbox.point_extension_at_repo();
    sandbox.write_file("dash.txt", "alpha\n--pre=boom\nbeta\n");
    let outcome = execute(
        "Grep",
        &json!({ "pattern": "--pre=boom", "path": "dash.txt", "output_mode": "content" }),
        &context(&sandbox),
    );
    assert!(!outcome.is_error(), "got {}", text(&outcome));
    assert!(
        text(&outcome).contains("--pre=boom"),
        "got {}",
        text(&outcome)
    );
}

#[test]
fn grep_supports_count_and_file_list_modes() {
    if !ripgrep_available() {
        return;
    }
    let sandbox = grep_sandbox("tools-grep-modes");
    let ctx = context(&sandbox);

    let count = execute(
        "Grep",
        &json!({ "pattern": "alpha", "output_mode": "count" }),
        &ctx,
    );
    assert!(text(&count).contains("a.ts:1"), "got {}", text(&count));
    assert!(
        text(&count).contains("Found 2 total occurrences across 2 files."),
        "got {}",
        text(&count)
    );

    let files = execute(
        "Grep",
        &json!({ "pattern": "alpha", "output_mode": "files_with_matches" }),
        &ctx,
    );
    let listed = text(&files);
    assert!(
        listed.contains("a.ts") && listed.contains("notes.md"),
        "got {listed}"
    );
    assert!(!listed.contains("beta"), "只应列出文件名: {listed}");
}

#[test]
fn grep_honours_case_insensitive_glob_and_limits() {
    if !ripgrep_available() {
        return;
    }
    let sandbox = grep_sandbox("tools-grep-flags");
    let ctx = context(&sandbox);

    let insensitive = execute("Grep", &json!({ "pattern": "ALPHA", "-i": true }), &ctx);
    assert!(!insensitive.is_error());
    assert!(
        text(&insensitive).contains("a.ts"),
        "got {}",
        text(&insensitive)
    );

    let sensitive = execute("Grep", &json!({ "pattern": "ALPHA" }), &ctx);
    assert_eq!(text(&sensitive), "No files found");

    let scoped = execute("Grep", &json!({ "pattern": "alpha", "glob": "*.md" }), &ctx);
    let scoped_text = text(&scoped);
    assert!(scoped_text.contains("notes.md"), "got {scoped_text}");
    assert!(!scoped_text.contains("a.ts"), "glob 未生效: {scoped_text}");

    // 截断时附分页说明（files 模式）
    let limited = execute(
        "Grep",
        &json!({ "pattern": "alpha", "head_limit": 1 }),
        &ctx,
    );
    assert!(
        text(&limited).contains("limit: 1, offset: 0"),
        "got {}",
        text(&limited)
    );
}

#[test]
fn grep_reports_no_matches_and_search_path() {
    if !ripgrep_available() {
        return;
    }
    let sandbox = grep_sandbox("tools-grep-path");
    let ctx = context(&sandbox);

    let none = execute(
        "Grep",
        &json!({ "pattern": "definitely-absent-token" }),
        &ctx,
    );
    assert_eq!(text(&none), "No files found");

    let scoped = execute(
        "Grep",
        &json!({ "pattern": "gamma", "path": "src/b.ts", "output_mode": "content" }),
        &ctx,
    );
    assert!(text(&scoped).contains("gamma"), "got {}", text(&scoped));
}

#[test]
fn glob_requires_a_pattern_and_lists_sorted_files() {
    if !ripgrep_available() {
        return;
    }
    let sandbox = grep_sandbox("tools-glob");
    let ctx = context(&sandbox);

    assert_eq!(
        text(&execute("Glob", &json!({}), &ctx)),
        "pattern is required and must be a string"
    );
    // 空串与缺参同义
    assert_eq!(
        text(&execute("Glob", &json!({ "pattern": "" }), &ctx)),
        "pattern is required and must be a string"
    );

    let outcome = execute("Glob", &json!({ "pattern": "*.ts" }), &ctx);
    let output = text(&outcome);
    assert!(output.starts_with("Found 2 files"), "got {output}");
    assert!(
        output.contains("a.ts") && output.contains("b.ts"),
        "got {output}"
    );
    assert!(!output.contains("notes.md"), "glob 未生效: {output}");

    let none = execute("Glob", &json!({ "pattern": "*.zzz" }), &ctx);
    assert_eq!(text(&none), "No files found");
}

#[test]
fn glob_truncates_long_result_sets() {
    if !ripgrep_available() {
        return;
    }
    let sandbox = Sandbox::new("tools-glob-limit");
    sandbox.point_extension_at_repo();
    for index in 0..305 {
        sandbox.write_file(&format!("many/f{index:03}.txt"), "x");
    }
    let outcome = execute("Glob", &json!({ "pattern": "*.txt" }), &context(&sandbox));
    let output = text(&outcome);
    // 上限 100：只列前 100 个，并附截断提示
    assert!(
        output.starts_with("Found 100 files"),
        "got {}",
        &output[..40.min(output.len())]
    );
    assert!(
        output
            .ends_with("(Results are truncated. Consider using a more specific path or pattern.)"),
        "got {}",
        &output[output.len().saturating_sub(120)..]
    );
}

// ==================== TodoWrite ====================

#[test]
fn ripgrep_path_falls_back_to_path_lookup() {
    let _sandbox = Sandbox::new("tools-rg-fallback");
    // 沙箱的扩展目录里没有 rg 产物 → 回退到 PATH 里的 `rg`
    assert_eq!(ripgrep_path(), "rg");
}

#[test]
fn ripgrep_path_prefers_the_bundled_binary() {
    if !ripgrep_available() {
        return;
    }
    let sandbox = Sandbox::new("tools-rg-bundled");
    sandbox.point_extension_at_repo();
    let resolved = ripgrep_path();
    assert!(
        resolved.ends_with("rg.exe") || resolved.ends_with("rg"),
        "got {resolved}"
    );
    assert_ne!(resolved, "rg");
}

/// ripgrep 的候选解析已收敛到 `bundled_tools`（specs/044 FR-005）：这里只锁
/// 「`Grep` / `Glob` 用的 `rg` 与工具 shell 的 PATH 前置消费同一份结果」。
///
/// 候选顺序本身（槽位自带位 → 产品共享位 → `dist/resources` → `resources`）由
/// `bundled_tools_tests::candidates_prefer_the_core_bundle` 锁定，不在这里重复一份。
#[test]
fn ripgrep_path_shares_the_bundled_tools_resolution() {
    let _sandbox = Sandbox::new("tools-rg-shared-resolution");
    // 沙箱的扩展目录里没有 rg 产物 → 回退到 PATH 里的 `rg`，与 bundled_tools 的「缺失」
    // 判定一致（找不到不是错误，而是回退字符串交给 PATH）
    assert!(crate::bundled_tools::resolve(crate::bundled_tools::BUNDLED_TOOLS[0]).is_none());
    assert_eq!(ripgrep_path(), "rg");
}

#[test]
fn ripgrep_exit_code_one_means_no_matches() {
    if !ripgrep_available() {
        return;
    }
    let sandbox = grep_sandbox("tools-rg-no-match");
    let mut args = vec!["definitely-absent-token".to_string()];
    args.push(sandbox.workspace.to_string_lossy().to_string());
    let outcome = run_ripgrep(&args);
    assert_eq!(outcome.unwrap(), "");
}

#[test]
fn ripgrep_reports_failures() {
    // 不传 cwd：继承进程工作目录，非法参数照样报错
    let outcome = run_ripgrep(&["--definitely-not-a-flag".to_string()]);
    assert!(outcome.is_err(), "非法参数应当报错");
}

#[test]
fn ripgrep_lines_matches_stdout_trim_and_split() {
    // `stdout.trim().split('\n').filter((line) => line.length > 0)`：
    // 1. 整个 stdout 先做 JS 口径 trim（最后一行的尾随空格 / CRLF 会去掉）；
    // 2. 按 `\n` 切分，**中间行**的 `\r`（CRLF 文件里的匹配行）原样保留；
    // 3. 过滤空行。
    // 注：rg content 输出会原样带出匹配行的尾随空格（真实二进制验证过）。
    assert_eq!(
        ripgrep_lines("a.txt:1:alpha   \n"),
        vec!["a.txt:1:alpha".to_string()]
    );
    assert_eq!(
        ripgrep_lines("a.txt:1:alpha\r\nb.txt:2:beta\n"),
        vec!["a.txt:1:alpha\r".to_string(), "b.txt:2:beta".to_string()]
    );
    assert_eq!(ripgrep_lines(""), Vec::<String>::new());
    assert_eq!(ripgrep_lines("\n\n"), Vec::<String>::new());
    // JS 空白口径：U+FEFF 算空白（会被 trim），U+0085 不算
    assert_eq!(
        ripgrep_lines("\u{FEFF}a.txt:1:x\u{FEFF}"),
        vec!["a.txt:1:x".to_string()]
    );
    assert_eq!(
        ripgrep_lines("a.txt:1:x\u{0085}"),
        vec!["a.txt:1:x\u{0085}".to_string()]
    );
}

// ==================== 工具定义对照表 ====================
