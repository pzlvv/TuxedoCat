//! Bash 工具：编码 / 超时 / 后台化 / sleep / 中止 / 完成态
//!
//! 夹具（`context` / `text` / `decode_hex` 等）在 `tools_tests.rs`，这里只装用例。

use super::tests::*;
use super::*;
use crate::test_support::Sandbox;
use serde_json::json;

#[test]
fn input_helpers_accept_expected_shapes() {
    let input =
        json!({ "text": "value", "number": 7, "numberText": "8", "yes": true, "no": "false" });
    assert_eq!(input_str(&input, "text").as_deref(), Some("value"));
    assert_eq!(input_str(&input, "missing"), None);
    assert_eq!(input_str(&input, "number"), None, "数字不是字符串");

    assert_eq!(input_u64(&input, "number"), Some(7));
    assert_eq!(input_u64(&input, "numberText"), Some(8));
    assert_eq!(input_u64(&input, "text"), None);
    assert_eq!(input_u64(&input, "missing"), None);

    assert_eq!(input_bool(&input, "yes"), Some(true));
    assert_eq!(input_bool(&input, "no"), Some(false));
    assert_eq!(input_bool(&json!({ "flag": "true" }), "flag"), Some(true));
    assert_eq!(input_bool(&json!({ "flag": "" }), "flag"), Some(false));
    assert_eq!(input_bool(&json!({ "flag": 1 }), "flag"), None);
}

// ==================== Bash ====================

#[test]
fn bash_decodes_gbk_output_to_readable_chinese() {
    // Windows 上 cmd.exe / 老工具按控制台代码页输出（简体中文 936 = GBK）。工具结果要
    // 交给模型，必须是正确 Unicode：改动前 `String::from_utf8_lossy` 会把 GBK 字节逐个
    // 变成 U+FFFD（用户看到的就是乱码，specs/... 见 docs/features/background-bash.md 第 4 节）。
    // 这里让 shell 直接吐 GBK 字节（`printf` 的 `\xNN` 与编码无关），断言解出中文原文。
    let sandbox = Sandbox::new("tools-bash-gbk");
    let outcome = execute(
        "Bash",
        &json!({ "command": "printf '\\326\\320\\316\\304\\262\\342\\312\\324\\n'", "description": "test command" }),
        &context(&sandbox),
    );
    assert!(!outcome.is_error(), "got {}", text(&outcome));
    let out = text(&outcome);
    assert_eq!(out, "中文测试", "GBK 输出未解成中文（仍是乱码？）");
    assert!(!out.contains('\u{FFFD}'), "输出里出现替换字符: {out:?}");
}

#[test]
fn bash_decodes_utf8_output_unchanged() {
    // 回归基线：合法 UTF-8 走原路径，逐字不变（Git Bash / Linux / chcp 65001 的主形态）
    let sandbox = Sandbox::new("tools-bash-utf8");
    let outcome = execute(
        "Bash",
        &json!({ "command": "printf '中文测试 %s\\n' ok", "description": "test command" }),
        &context(&sandbox),
    );
    assert!(!outcome.is_error(), "got {}", text(&outcome));
    assert_eq!(text(&outcome), "中文测试 ok");
}

#[test]
fn bash_does_not_split_multibyte_chars_across_pipe_chunks() {
    // `read` 的 8 KiB 边界会把多字节字符劈成两半：逐块 lossy 会让一个汉字变成两个
    // U+FFFD。构造一段长度刚好跨块边界的 UTF-8 输出（8190 个 ASCII + 多字节汉字）。
    let sandbox = Sandbox::new("tools-bash-chunk-boundary");
    let outcome = execute(
        "Bash",
        &json!({ "command": "python3 -c \"import sys; sys.stdout.write('a'*8190 + '中文')\" 2>/dev/null || perl -e \"print 'a' x 8190; print '中文'\"", "description": "test command" }),
        &context(&sandbox),
    );
    let out = text(&outcome);
    assert!(!outcome.is_error(), "got {out}");
    assert!(
        !out.contains('\u{FFFD}'),
        "分块解码劈了字（{} 个替换字符）",
        out.matches('\u{FFFD}').count()
    );
    assert!(
        out.ends_with("中文"),
        "尾部应为完整中文: {:?}",
        &out[out.len().saturating_sub(16)..]
    );
}

#[test]
fn bash_requires_a_command() {
    let sandbox = Sandbox::new("tools-bash-missing");
    let outcome = execute("Bash", &json!({}), &context(&sandbox));
    assert!(outcome.is_error());
    assert_eq!(text(&outcome), "Bash: \"command\" is required");
}

/// `description` 是必填入参（schema / `tool_input` / `run_bash` 三处同口径）：
/// 卡片标题、后台任务清单与完成通知的事实都来自它。
#[test]
fn bash_requires_a_description() {
    let sandbox = Sandbox::new("tools-bash-missing-description");
    let outcome = execute("Bash", &json!({ "command": "echo hi" }), &context(&sandbox));
    assert!(outcome.is_error());
    assert_eq!(text(&outcome), "Bash: \"description\" is required");
    // 空串是同一件事：没有可展示的描述
    let outcome = execute(
        "Bash",
        &json!({ "command": "echo hi", "description": "" }),
        &context(&sandbox),
    );
    assert_eq!(text(&outcome), "Bash: \"description\" is required");
}

#[test]
fn bash_returns_stdout_and_hides_trailing_newline() {
    let sandbox = Sandbox::new("tools-bash-stdout");
    let outcome = execute(
        "Bash",
        &json!({ "command": "echo hello", "description": "test command" }),
        &context(&sandbox),
    );
    assert!(!outcome.is_error());
    assert_eq!(text(&outcome), "hello");
}

#[test]
fn bash_runs_with_the_resolved_path() {
    // 子进程的 PATH 来自 `shell_env`（沙箱把它钉成「<root>/bin + 继承 PATH」），
    // 不是 core 进程继承来的那份（`docs/core/standalone-core.md` 第 3.2.1 节）。
    let sandbox = Sandbox::new("tools-bash-path");
    let marker = sandbox
        .root
        .file_name()
        .expect("sandbox root has a name")
        .to_string_lossy()
        .to_string();
    let outcome = execute(
        "Bash",
        &json!({ "command": "printf %s \"$PATH\"", "description": "test command" }),
        &context(&sandbox),
    );
    assert!(!outcome.is_error(), "got {}", text(&outcome));
    assert!(text(&outcome).contains(&marker), "got {}", text(&outcome));
}

#[test]
fn bash_reports_stderr_and_exit_codes() {
    let sandbox = Sandbox::new("tools-bash-stderr");
    let ctx = context(&sandbox);

    // stderr 直接拼接，不额外加标签
    let stderr = execute(
        "Bash",
        &json!({ "command": "echo problem 1>&2", "description": "test command" }),
        &ctx,
    );
    assert_eq!(text(&stderr), "problem");

    let failing = execute(
        "Bash",
        &json!({ "command": "echo partial; exit 3", "description": "test command" }),
        &ctx,
    );
    assert_eq!(text(&failing), "partial\n\nExit code: 3");
    // 非零退出：UI 状态 error，但 tool_result 不带 is_error
    assert!(!failing.is_error());
    assert!(failing.is_status_error());
    assert_eq!(failing.exit_code(), 3);

    let silent = execute(
        "Bash",
        &json!({ "command": "exit 4", "description": "test command" }),
        &ctx,
    );
    assert_eq!(text(&silent), "Exit code: 4");
}

#[test]
fn bash_timeout_moves_the_command_to_the_background() {
    // 前台命令**不会**因超时被杀，
    // 而是转入后台继续跑（`triggerAutoBackground('timeout')` → `autoBackgroundCommand`）。
    let sandbox = Sandbox::new("tools-bash-timeout");
    crate::bash_task::reset_for_test();

    let outcome = execute(
        "Bash",
        &json!({ "command": "sleep 5", "timeout": 300, "description": "Sleep five" }),
        &context(&sandbox),
    );
    let body = text(&outcome);
    assert!(!outcome.is_error(), "自动转后台不算工具失败: {body}");
    // 自动转后台的结果退出码是 0（UI 状态 success）
    assert!(!outcome.is_status_error(), "got {body}");
    assert_eq!(outcome.exit_code(), 0);
    // 自动转后台的说明只出现一次：taskId / 输出路径 / 完成通知不再重复两遍
    assert!(
        body.contains("Command moved to the background after ")
            && body.contains("ms (task ID: bg-auto-"),
        "got {body}"
    );
    assert!(
        body.contains("Do not poll for the result — you will be notified when it completes."),
        "got {body}"
    );
    assert!(
        body.contains("Continue with other tasks in the meantime; if there is nothing else to do, end this turn."),
        "got {body}"
    );
    // 下次提醒间隔
    assert!(
        body.contains("you will get a progress reminder in 5min."),
        "got {body}"
    );
    // 完成通知只出现一次（taskId 会随输出路径再出现一次，属正常）
    assert_eq!(
        body.matches("you will be notified when it completes.")
            .count(),
        1,
        "完成通知只应出现一次: {body}"
    );

    let task_id = body
        .split("(task ID: ")
        .nth(1)
        .unwrap()
        .split(')')
        .next()
        .unwrap()
        .to_string();
    assert_eq!(crate::bash_task::running_count_for_session("s-tools"), 1);
    crate::bash_task::abort_tasks_for_session("s-tools");
    assert_eq!(
        crate::bash_task::task_status(&task_id),
        None,
        "被中止后记录已移除"
    );

    crate::bash_task::reset_for_test();
}

#[test]
fn bash_timeout_reminder_mentions_find_for_find_commands() {
    // 命令里出现 `find` 时，自动转后台的说明追加一条 reminder
    let sandbox = Sandbox::new("tools-bash-timeout-find");
    crate::bash_task::reset_for_test();

    let outcome = execute(
        "Bash",
        &json!({ "command": "find . -name x; sleep 5", "description": "test command", "timeout": 300 }),
        &context(&sandbox),
    );
    assert!(
        text(&outcome).contains("[reminder] The command contains `find`"),
        "got {}",
        text(&outcome)
    );
    crate::bash_task::abort_tasks_for_session("s-tools");
    crate::bash_task::reset_for_test();
}

#[test]
fn bash_manual_background_converts_and_requests_loop_pause() {
    // 手工转后台（`UiEvent.bashBackgroundRequested`）：前台命令跑起来后由注册表触发，
    // 与自动转后台同一条路径。区别只有两点：转换成功置
    // 循环暂停信号；没有 tool_use_id 的执行不登记（按钮无从触发）。
    let sandbox = Sandbox::new("tools-bash-manual-bg");
    crate::bash_task::reset_for_test();

    let pause = LoopPauseSignal::default();
    let ctx = ToolContext {
        session_id: "s-tools".to_string(),
        tool_use_id: Some("toolu-manual-bg".to_string()),
        cwd: sandbox.workspace.to_string_lossy().to_string(),
        on_progress: None,
        cancel: None,
        pause: Some(pause.clone()),
        user_choice: None,
        background: None,
        subagent: None,
        transfer: None,
        remote_bash: None,
        work_view: crate::tools::WorkViewState::Workspace,
    };
    let handle = std::thread::spawn(move || {
        execute(
            "Bash",
            &json!({ "command": "sleep 30", "timeout": 60_000, "description": "Long sleep" }),
            &ctx,
        )
    });

    // 等注册表登记完成再触发（触发太早找不到条目，返回 false）
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !is_foreground_bash_running("toolu-manual-bg") {
        assert!(
            std::time::Instant::now() < deadline,
            "前台 Bash 未登记到手工转后台注册表"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(request_manual_background("toolu-manual-bg"));
    // 未登记 / 已结束的 tool_use_id：幂等返回 false
    assert!(!request_manual_background("toolu-missing"));

    let outcome = handle.join().unwrap();
    let body = text(&outcome);
    assert!(!outcome.is_status_error(), "手工转后台不算工具失败: {body}");
    assert!(
        body.contains("Command moved to the background after ")
            && body.contains("ms (task ID: bg-auto-"),
        "got {body}"
    );

    // 转换成功：暂停信号置位；注册表条目已注销
    assert!(pause.take(), "转换成功应置循环暂停信号");
    assert!(
        !is_foreground_bash_running("toolu-manual-bg"),
        "收尾后注册表条目应注销"
    );
    // 后台任务真实登记，且属于本会话
    assert_eq!(crate::bash_task::running_count_for_session("s-tools"), 1);
    let running = crate::bash_task::running_tasks_for_session("s-tools");
    assert!(
        running[0].task_id.starts_with("bg-auto-"),
        "got {}",
        running[0].task_id
    );
    // 暂停信号携带触发暂停的任务 id：消费方据此把该任务登记为「已兜底」，
    // 查询收尾的兜底提醒不再为它立刻补 reminder。
    assert_eq!(
        pause.take_source_task().as_deref(),
        Some(running[0].task_id.as_str())
    );

    crate::bash_task::abort_tasks_for_session("s-tools");
    crate::bash_task::reset_for_test();
}

#[test]
fn concurrency_safety_matches_spec() {
    // 对齐各工具的 `isConcurrencySafe`（`Tool.ts` 默认 false）
    assert!(is_concurrency_safe(
        "Read",
        &json!({ "file_path": "a.txt" })
    ));
    assert!(is_concurrency_safe("Grep", &json!({ "pattern": "x" })));
    assert!(is_concurrency_safe("Glob", &json!({ "pattern": "*" })));
    // Bash：等同 `isReadOnly(input)`
    assert!(is_concurrency_safe(
        "Bash",
        &json!({ "command": "ls -la", "description": "test command" })
    ));
    assert!(is_concurrency_safe(
        "Bash",
        &json!({ "command": "git status --short", "description": "test command" })
    ));
    assert!(!is_concurrency_safe(
        "Bash",
        &json!({ "command": "touch x", "description": "test command" })
    ));
    assert!(!is_concurrency_safe(
        "Bash",
        &json!({ "command": "ls && rm -rf build", "description": "test command" })
    ));
    // 缺 command / 非字符串：按假值（JS 的 `undefined` 传给 `isReadOnly` 会走空命令分支）
    assert!(!is_concurrency_safe("Bash", &json!({})));
    assert!(!is_concurrency_safe("Bash", &json!({ "command": 3 })));
    // 恒为假 / 未迁入的工具
    // Agent / Reply 恒为真（`AgentTool` / `ReplyTool` 都声明 true）
    assert!(is_concurrency_safe(
        "Agent",
        &json!({ "prompt": "x", "agentRole": "Master" })
    ));
    assert!(is_concurrency_safe("Reply", &json!({ "message": "x" })));
    for name in ["Edit", "Write", "TodoWrite", "AskUserQuestion"] {
        assert!(
            !is_concurrency_safe(name, &json!({})),
            "{name} 不应并发安全"
        );
    }
}

#[test]
fn find_word_detection_uses_ascii_word_boundaries() {
    // `/\bfind\b/` 词边界判定
    assert!(contains_find_word("find . -name x"));
    assert!(contains_find_word("cd a && find b"));
    assert!(contains_find_word("find"));
    assert!(!contains_find_word("finder ."));
    assert!(!contains_find_word("nosfind"));
    assert!(!contains_find_word("echo 'no match'"));
}

#[test]
fn extract_command_name_matches_sleep_detect() {
    // 去环境变量前缀 → 取首词 → 去包裹引号
    assert_eq!(extract_command_name("sleep 5"), "sleep");
    assert_eq!(extract_command_name("  sleep 5  "), "sleep");
    assert_eq!(extract_command_name("FOO=1 sleep 5"), "sleep");
    assert_eq!(extract_command_name("FOO=\"a b\" sleep 5"), "sleep");
    assert_eq!(extract_command_name("FOO='a b' sleep 5"), "sleep");
    assert_eq!(extract_command_name("A=1 B=2 sleep 5"), "sleep");
    assert_eq!(extract_command_name("'sleep 5'"), "sleep");
    assert_eq!(extract_command_name("\"sleep 5\""), "sleep");
    // 对齐 JS `replace(/^["']|["']$/g, '')`：首尾各最多去掉一个引号
    assert_eq!(extract_command_name("'''sleep 5"), "''sleep");
    assert_eq!(extract_command_name("\"\"sleep 5"), "\"sleep");
    assert_eq!(extract_command_name("/usr/bin/sleep 5"), "/usr/bin/sleep");
    assert_eq!(extract_command_name("nosleep 5"), "nosleep");
    // 不是环境变量前缀（值后没有空白分隔）：整段就是命令
    assert_eq!(extract_command_name("FOO=1"), "FOO=1");
    assert_eq!(extract_command_name(""), "");
}

#[test]
fn contains_sleep_command_splits_on_separators() {
    // `containsSleepCommand(splitBySeparators(command))`
    assert!(contains_sleep_command("sleep 5"));
    assert!(contains_sleep_command("echo a; sleep 5"));
    assert!(contains_sleep_command("echo a && sleep 5"));
    assert!(contains_sleep_command("echo a || sleep 5"));
    assert!(contains_sleep_command("echo a | sleep 5"));
    assert!(contains_sleep_command("FOO=1 sleep 5"));
    // 首词不是 sleep 的段不算
    assert!(!contains_sleep_command("echo 'sleep 5'"));
    assert!(!contains_sleep_command("grep \"a|b\" file.txt"));
    assert!(!contains_sleep_command("nosleep 5"));
    assert!(!contains_sleep_command("echo done"));
}

/// `restricted` 闸门的 sleep 判据（`docs/features/background-bash.md` 第 2 节 FR-005）：
/// 任一段命令名是 `sleep` 且该段解析不出时长、或多个 sleep 段的总时长超出 8 秒预算时
/// 命中；换行与 `;` / `&&` / `||` / `|` 一样是分隔；纯注释段、引号内的字样与 heredoc
/// 正文都不构成命中。
#[test]
fn restricted_gate_blocks_over_budget_or_unparsed_sleep() {
    for command in [
        "sleep 30 && cat a.txt",
        "sleep 10; cat a.txt",
        "sleep 10 || cat a.txt",
        "sleep 9 | cat",
        "sleep 10\ncat a.txt",
        "FOO=1 sleep 9 && x",
        "sleep 30  # wait\ncat a.txt",
        // 首段不是 sleep、只有单条 sleep 也命中
        "cat a.txt; sleep 30",
        "echo anything; sleep 10",
        "npm run build && sleep 9",
        "sleep 30",
        "sleep 9 > out",
        "sleep 10 & cat a.txt",
        // 尾随注释不影响「这一条就是 sleep」
        "sleep 10 # wait",
        // heredoc 正文被屏蔽，但命令行本身仍是 sleep
        "sleep 9 <<EOF\ncat\nEOF",
        // 多个 sleep 段求和超出预算
        "sleep 5; sleep 4",
        "sleep 8 && sleep 1",
        // 时长解析不出来：变量、缺参、非法参数、无上限，以及参数里混着非数值
        // （重定向、行内注释、heredoc 定界符、部分参数未知）
        "sleep $WAIT",
        "sleep",
        "sleep abc",
        "sleep 1m",
        "sleep infinity",
        "sleep 5 $WAIT",
        "sleep 5 > out",
        "sleep 5 # wait",
        "sleep 5 <<EOF\ncat\nEOF",
        "sleep 5 2>/dev/null",
    ] {
        assert!(restricted_sleep_blocked(command), "{command}");
    }
    for command in [
        // 预算内（含恰好 8 秒、多段求和仍在预算内）放行
        "sleep 8",
        "sleep 0",
        "sleep 5",
        "sleep 5s",
        "sleep 7.5",
        "sleep 5 3",
        "sleep 8 && cat a.txt",
        "sleep 5; sleep 3",
        "FOO=1 sleep 5 && x",
        "npm run build && sleep 5",
        // 引号内的 sleep 字样不是子命令
        "echo 'sleep 10 && cat a.txt'",
        // 首词不是 sleep（与 contains_sleep_command 的首词口径一致：已知边界）
        "/usr/bin/sleep 10 && x",
        "timeout 30 sleep 5 && x",
        "nosleep 5 && x",
        // heredoc 正文是字面文本，不是命令
        "cat > a.sh <<'EOF'\nsleep 5\nEOF",
        "echo done",
    ] {
        assert!(!restricted_sleep_blocked(command), "{command}");
    }
}

/// 「`cd` + `sed` 读 / 改文件」的提醒判据（`docs/features/background-bash.md` 第 2 节
/// FR-009）：去掉所有 `cd` 段后只剩 `sed` 才算命中；有别的段是文本加工，不追加提醒。
#[test]
fn sed_read_reminder_needs_cd_and_sed_only() {
    for command in [
        "sed -n '1,40p' f.txt",
        "sed -i 's/a/b/' f.txt",
        "cd src && sed -n 1p a.ts",
        "cd a; sed -n 1p f",
        "cd a && cd b && sed -n 1p f",
        "cd src\nsed -n 1p a.ts",
        "FOO=1 sed -n 1p f",
        "cd src; sed -n 1p a; sed -i 's/x/y/' b",
    ] {
        assert!(is_cd_sed_only_command(command), "{command}");
    }
    for command in [
        // 有别的段：有上下游的文本加工，不是「拿 sed 读文件」
        "sed -n 1p f | head",
        "rg x src | sed 's/a/b/'",
        "git diff | sed -n '1,20p'",
        "sed -n 1p f; echo done",
        "cd src; ls",
        // 只有 cd，没有 sed：剩余段为空
        "cd src",
        "cd src && cd lib",
        // 引号内 / 注释里的 sed 字样不是子命令
        "echo 'sed -n 1p f'",
        "cat f # sed -n 1p",
        // 首词不是 cd / sed（与 sleep 判据同一口径）
        "/usr/bin/sed -n 1p f",
        "cat f | /usr/bin/sed -n 1p",
        "echo done",
    ] {
        assert!(!is_cd_sed_only_command(command), "{command}");
    }
}

/// 命中判据的 `sed` 命令**照常执行**，提醒不混在工具结果里，而是在结果之后补发一条
/// silent 消息（FR-009）；未命中判据、以及命令失败（非零退出）时都不注入。
#[test]
fn sed_read_command_runs_and_carries_the_read_reminder() {
    let sandbox = Sandbox::new("tools-bash-sed-reminder");
    let target = sandbox.workspace.join("note.txt");
    std::fs::write(&target, "alpha\nbeta\n").expect("write fixture");

    let hit = execute(
        "Bash",
        &json!({ "command": "sed -n 2p note.txt", "description": "read with sed" }),
        &context(&sandbox),
    );
    let hit_text = text(&hit);
    assert!(!hit.is_error(), "sed 不再被闸门拒绝：{hit_text}");
    assert!(hit_text.contains("beta"), "命令照常执行：{hit_text}");
    assert!(
        !hit_text.contains("Reminder") && !hit_text.contains("[reminder]"),
        "提醒不该出现在工具结果文本里：{hit_text}"
    );

    let injected = hit.new_messages();
    assert_eq!(injected.len(), 1, "命中判据应补发一条 reminder 消息");
    assert_eq!(injected[0]["type"], json!("user"));
    assert_eq!(injected[0]["silent"], json!(true), "reminder 必须是 silent");
    assert_eq!(
        injected[0]["origin"],
        json!("agent"),
        "reminder 是系统自动消息"
    );
    let content = injected[0]["message"]["content"]
        .as_str()
        .expect("reminder 正文是字符串");
    assert_eq!(content, crate::tools::BASH_SED_READ_REMINDER);
    assert!(
        content.starts_with("<Reminder>") && content.trim_end().ends_with("</Reminder>"),
        "reminder 用 <Reminder> 包装（压缩按它判系统提醒）：{content}"
    );
    assert!(
        content.contains("use the `Read` tool"),
        "提醒要点名 Read：{content}"
    );

    // 有上下游的文本加工：命令照常执行，既不加提醒也不注入消息
    let miss = execute(
        "Bash",
        &json!({ "command": "sed -n 2p note.txt | head -1", "description": "pipeline with sed" }),
        &context(&sandbox),
    );
    let miss_text = text(&miss);
    assert!(
        miss.new_messages().is_empty(),
        "有上下游的文本加工不注入提醒：{miss_text}"
    );
    assert!(
        !miss_text.contains("Reminder"),
        "工具结果里不该出现提醒：{miss_text}"
    );
    assert!(miss_text.contains("beta"), "命令照常执行：{miss_text}");

    // 命令失败（非零退出）：结果状态是 error，不挂 reminder——失败本身已经把「这条写法
    // 没拿到可用内容」告诉模型
    let failed = execute(
        "Bash",
        &json!({ "command": "sed -n 1p missing-note.txt", "description": "read a missing file" }),
        &context(&sandbox),
    );
    assert!(
        failed.exit_code() != 0,
        "缺失文件应非零退出：{}",
        text(&failed)
    );
    assert!(
        failed.new_messages().is_empty(),
        "失败结果不注入提醒：{}",
        text(&failed)
    );
}

#[test]
fn bash_sleep_timeout_is_the_default_deadline_when_below_the_sleep_duration() {
    // 命令含 sleep 子命令时前台死线取 `max(默认超时, sleep 时长总和)`；
    // sleep 时长低于默认超时时死线就是默认超时本身（`BashProgress.timeoutMs`
    // 与之同源）。sleep 自然完成，不被转后台也不被中断。
    let sandbox = Sandbox::new("tools-bash-sleep-timeout");
    let collected: std::sync::Arc<std::sync::Mutex<Vec<BashProgress>>> =
        std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = std::sync::Arc::clone(&collected);
    let ctx = ToolContext {
        session_id: "s-sleep".to_string(),
        tool_use_id: None,
        pause: None,
        cwd: sandbox.workspace.to_string_lossy().to_string(),
        on_progress: Some(std::sync::Arc::new(move |progress: BashProgress| {
            sink.lock().unwrap().push(progress);
        })),
        cancel: None,
        user_choice: None,
        background: None,
        subagent: None,
        transfer: None,
        remote_bash: None,
        work_view: crate::tools::WorkViewState::Workspace,
    };

    let outcome = execute(
        "Bash",
        &json!({ "command": "printf 'go\\n'; sleep 0.2", "description": "test command" }),
        &ctx,
    );
    assert!(!outcome.is_error(), "got {}", text(&outcome));
    assert!(text(&outcome).contains("go"), "got {}", text(&outcome));
    assert!(
        !text(&outcome).contains("Command was interrupted"),
        "sleep 不应被超时打断: {}",
        text(&outcome)
    );
    let progress = collected.lock().unwrap();
    assert!(!progress.is_empty(), "printf 的块应上报一次进度");
    assert!(
        progress
            .iter()
            .all(|item| item.timeout_ms == DEFAULT_BASH_TIMEOUT_MS),
        "sleep 轮次的 timeoutMs 应为默认死线（sleep 时长 0.2s 低于它）: {progress:?}"
    );
}

#[test]
fn parse_sleep_args_covers_gnu_suffixes() {
    // `NUMBER[s|m|h|d]`，后缀只认小写、`s` 缺省；负数 / NaN / 非数不解析
    assert_eq!(parse_sleep_arg_ms("5"), Some(5_000));
    assert_eq!(parse_sleep_arg_ms("0.5"), Some(500));
    assert_eq!(parse_sleep_arg_ms("0.25s"), Some(250));
    assert_eq!(parse_sleep_arg_ms("1m"), Some(60_000));
    assert_eq!(parse_sleep_arg_ms("2h"), Some(7_200_000));
    assert_eq!(parse_sleep_arg_ms("1d"), Some(86_400_000));
    assert_eq!(parse_sleep_arg_ms("1e1"), Some(10_000));
    // `strtod` 口径：`sleep infinity` 合法，饱和为 u64::MAX（等效无超时）
    assert_eq!(parse_sleep_arg_ms("infinity"), Some(u64::MAX));
    assert_eq!(parse_sleep_arg_ms("inf"), Some(u64::MAX));
    assert_eq!(parse_sleep_arg_ms("5S"), None, "大写后缀 GNU 不认");
    assert_eq!(parse_sleep_arg_ms("-3"), None);
    assert_eq!(parse_sleep_arg_ms("nan"), None);
    assert_eq!(parse_sleep_arg_ms("abc"), None);
    assert_eq!(parse_sleep_arg_ms("5x"), None);
    assert_eq!(parse_sleep_arg_ms("s"), None, "裸后缀不是数值");
}

#[test]
fn sleep_duration_sums_gnu_multi_args_and_multiple_sleeps() {
    // 切分 / 首词判定与 `contains_sleep_command` 同口径；GNU 多参数求和，
    // 多个 sleep 段求和
    assert_eq!(sleep_duration_ms("sleep 5"), Some(5_000));
    assert_eq!(sleep_duration_ms("sleep 1m 30s"), Some(90_000));
    assert_eq!(sleep_duration_ms("echo a; sleep 1; sleep 2"), Some(3_000));
    assert_eq!(sleep_duration_ms("FOO=1 sleep 5"), Some(5_000));
    assert_eq!(sleep_duration_ms("echo a && sleep 0.5"), Some(500));
    // 遇到解析不了的参数即停；重定向不贡献
    assert_eq!(sleep_duration_ms("sleep 5 2>/dev/null"), Some(5_000));
    assert_eq!(sleep_duration_ms("sleep $X"), None);
    assert_eq!(sleep_duration_ms("sleep"), None);
    // 首词不是 sleep 的段不算（与 `contains_sleep_command` 一致）
    assert_eq!(sleep_duration_ms("echo 'sleep 5'"), None);
    assert_eq!(sleep_duration_ms("nosleep 5"), None);
    assert_eq!(sleep_duration_ms("/usr/bin/sleep 5"), None);
    assert_eq!(sleep_duration_ms("echo done"), None);
}

#[test]
fn default_bash_timeout_moves_the_deadline_past_long_sleeps_only() {
    // sleep 只把死线后移，不注销：低于默认超时取默认，高于取 sleep 总和，
    // 解析不出回退默认
    assert_eq!(default_bash_timeout_ms("echo hi"), DEFAULT_BASH_TIMEOUT_MS);
    assert_eq!(
        default_bash_timeout_ms("sleep 0.2"),
        DEFAULT_BASH_TIMEOUT_MS
    );
    assert_eq!(default_bash_timeout_ms("sleep 120"), 120_000);
    assert_eq!(default_bash_timeout_ms("sleep 1m 30s"), 90_000);
    assert_eq!(default_bash_timeout_ms("sleep 0.5; sleep 200"), 200_500);
    assert_eq!(default_bash_timeout_ms("sleep $X"), DEFAULT_BASH_TIMEOUT_MS);
    assert_eq!(
        default_bash_timeout_ms("sleep infinity"),
        u64::MAX,
        "infinity 饱和为无超时"
    );
}

#[test]
fn bash_abort_kills_a_sleep_command() {
    // sleep 轮次的死线被后移到 `max(默认超时, sleep 时长)`，但 abort 不等死线：
    // 必须立刻杀掉子进程并收尾
    // 。
    let sandbox = Sandbox::new("tools-bash-abort-sleep");
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let ctx = ToolContext {
        session_id: "s-abort".to_string(),
        tool_use_id: None,
        pause: None,
        cwd: sandbox.workspace.to_string_lossy().to_string(),
        on_progress: None,
        cancel: Some(std::sync::Arc::clone(&cancel)),
        user_choice: None,
        background: None,
        subagent: None,
        transfer: None,
        remote_bash: None,
        work_view: crate::tools::WorkViewState::Workspace,
    };
    let flag = std::sync::Arc::clone(&cancel);
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(200));
        flag.store(true, std::sync::atomic::Ordering::Relaxed);
    });

    let started = std::time::Instant::now();
    let outcome = execute(
        "Bash",
        &json!({ "command": "printf 'go\\n'; sleep 10", "description": "test command" }),
        &ctx,
    );
    let elapsed = started.elapsed();

    assert!(outcome.is_status_error(), "got {}", text(&outcome));
    assert_eq!(outcome.exit_code(), 130);
    assert!(
        text(&outcome).contains("Command was interrupted"),
        "got {}",
        text(&outcome)
    );
    assert!(
        elapsed < std::time::Duration::from_secs(3),
        "abort 未生效，耗时 {elapsed:?}"
    );
}

#[test]
fn bash_returns_when_the_shell_exits_even_if_a_grandchild_holds_the_pipe() {
    // 结束判据与后台任务同一口径（exit-only）：shell 退出即收尾，不等管道 EOF。
    // `sleep 3 &` 让 bash 立刻退出，后台 `sleep` 继承了管道写端（Windows 上部署
    // 的 Core 二进制 `start` 拉起的 detached daemon 是同一形态，而且永不退出）——
    // 读线程不会自然结束，排水宽限（`PIPE_DRAIN_GRACE_MS`）后用快照收尾：
    // 不转后台、不登记任务、不挂死。
    let sandbox = Sandbox::new("tools-bash-exit-grandchild-pipe");
    crate::bash_task::reset_for_test();

    let started = std::time::Instant::now();
    // `&` 会命中 detach 闸门：本测试构造的是管道持有场景，声明豁免
    let outcome = execute(
        "Bash",
        &json!({ "command": "echo started; sleep 3 &", "description": "test command", "detach": true }),
        &context(&sandbox),
    );
    let elapsed = started.elapsed();
    let body = text(&outcome);

    assert!(!outcome.is_error(), "got {body}");
    assert_eq!(outcome.exit_code(), 0);
    assert!(body.contains("started"), "已累积输出要保留: {body}");
    assert!(
        !body.contains("bg-auto-"),
        "shell 已退出，不应再转后台: {body}"
    );
    assert_eq!(
        crate::bash_task::running_count_for_session("s-tools"),
        0,
        "shell 已完成的命令不登记后台任务"
    );
    assert!(
        elapsed < std::time::Duration::from_millis(3_000),
        "shell 退出后不该等孙进程（sleep 3）自然退出，实际 {elapsed:?}"
    );

    crate::bash_task::reset_for_test();
}

#[test]
fn bash_abort_still_lands_while_a_grandchild_holds_the_pipe() {
    // shell 还活着时（`wait` 等孙进程），abort 照旧立刻杀树收尾，不被占着管道
    // 写端的孙进程拖住：停掉读线程、用已累积快照收尾。
    let sandbox = Sandbox::new("tools-bash-abort-grandchild-pipe");
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let ctx = ToolContext {
        session_id: "s-abort-grandchild".to_string(),
        tool_use_id: None,
        pause: None,
        cwd: sandbox.workspace.to_string_lossy().to_string(),
        on_progress: None,
        cancel: Some(std::sync::Arc::clone(&cancel)),
        user_choice: None,
        background: None,
        subagent: None,
        transfer: None,
        remote_bash: None,
        work_view: crate::tools::WorkViewState::Workspace,
    };
    let flag = std::sync::Arc::clone(&cancel);
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(400));
        flag.store(true, std::sync::atomic::Ordering::Relaxed);
    });

    let started = std::time::Instant::now();
    // `detach: true` 豁免闸门：`&` 在此是构造管道场景的手段，不是被测行为；
    // `wait` 让 shell 存活到孙进程退出（否则 shell 毫秒级退出、轮次直接完成）
    let outcome = execute(
        "Bash",
        &json!({ "command": "echo started; sleep 3 & wait", "description": "test command", "detach": true }),
        &ctx,
    );
    let elapsed = started.elapsed();
    let body = text(&outcome);

    assert!(outcome.is_status_error(), "got {body}");
    assert_eq!(outcome.exit_code(), 130);
    assert!(body.contains("Command was interrupted"), "got {body}");
    assert!(body.contains("started"), "已累积输出要保留: {body}");
    assert!(
        elapsed < std::time::Duration::from_millis(2_500),
        "abort 未生效，耗时 {elapsed:?}"
    );
}

#[test]
fn bash_completion_wins_over_a_cancel_that_lands_after_the_shell_exits() {
    // exit-only 的收尾次序：shell 退出在循环顶直接收尾，之后置位的 abort 不再
    // 生效——命令已经完成，「被中断」是错误结论（对照上一条：shell 存活时
    // abort 照常生效）。
    let sandbox = Sandbox::new("tools-bash-exit-beats-cancel");
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let ctx = ToolContext {
        session_id: "s-abort-exit".to_string(),
        tool_use_id: None,
        pause: None,
        cwd: sandbox.workspace.to_string_lossy().to_string(),
        on_progress: None,
        cancel: Some(std::sync::Arc::clone(&cancel)),
        user_choice: None,
        background: None,
        subagent: None,
        transfer: None,
        remote_bash: None,
        work_view: crate::tools::WorkViewState::Workspace,
    };
    let flag = std::sync::Arc::clone(&cancel);
    // shell 毫秒级退出，abort 在它退出之后才置位（宽限 1s 内工具已收尾）
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(1_500));
        flag.store(true, std::sync::atomic::Ordering::Relaxed);
    });

    let outcome = execute(
        "Bash",
        &json!({ "command": "echo done; sleep 3 &", "description": "test command", "detach": true }),
        &ctx,
    );
    let body = text(&outcome);

    assert!(!outcome.is_status_error(), "got {body}");
    assert_eq!(outcome.exit_code(), 0);
    assert!(body.contains("done"), "got {body}");
    assert!(
        !body.contains("Command was interrupted"),
        "shell 已完成，不应按中断收尾: {body}"
    );
}

#[test]
fn bash_passes_cwd_through_without_expansion() {
    // cwd 原样交给子进程，相对路径按 **Core 进程** cwd 解析（不是会话工作目录），
    // `~` 不展开。
    let sandbox = Sandbox::new("tools-bash-cwd");
    sandbox.write_file("sub/marker.txt", "here\n");

    let absolute = sandbox.workspace.join("sub").to_string_lossy().to_string();
    let outcome = execute(
        "Bash",
        &json!({ "command": "cat marker.txt", "description": "test command", "cwd": absolute }),
        &context(&sandbox),
    );
    assert_eq!(text(&outcome), "here");

    // 相对路径不再按会话工作目录展开：会话目录下的 sub/ 不会命中
    let outcome = execute(
        "Bash",
        &json!({ "command": "cat marker.txt", "description": "test command", "cwd": "sub" }),
        &context(&sandbox),
    );
    assert!(
        !text(&outcome).contains("here"),
        "相对 cwd 不应按会话工作目录展开，got {}",
        text(&outcome)
    );

    // 空串是假值：回退会话工作目录
    let outcome = execute(
        "Bash",
        &json!({ "command": "cat sub/marker.txt", "description": "test command", "cwd": "" }),
        &context(&sandbox),
    );
    assert_eq!(text(&outcome), "here");
}

#[test]
fn bash_spawn_failure_is_reported() {
    let sandbox = Sandbox::new("tools-bash-spawn");
    // 不存在的 cwd 会让 spawn 失败
    let outcome = execute(
        "Bash",
        &json!({ "command": "echo x", "description": "test command", "cwd": "no/such/dir" }),
        &context(&sandbox),
    );
    assert!(outcome.is_error());
    assert!(
        text(&outcome).contains("Bash: spawn failed"),
        "got {}",
        text(&outcome)
    );
}

// ==================== 后台 Bash 任务（`run_in_background`） ====================

#[test]
fn bash_background_returns_a_task_id_immediately() {
    let sandbox = Sandbox::new("tools-bash-background");
    crate::bash_task::reset_for_test();

    let captured = std::sync::Arc::new(BackgroundCapture::default());
    let ctx = background_context(&sandbox, std::sync::Arc::clone(&captured));
    let outcome = execute(
        "Bash",
        &json!({ "command": "echo bg", "run_in_background": true, "description": "Say bg" }),
        &ctx,
    );
    let body = text(&outcome);
    assert!(!outcome.is_error(), "got {body}");
    assert_eq!(outcome.exit_code(), 0);
    assert!(
        body.starts_with("Command running in background with ID: bg-"),
        "got {body}"
    );
    assert!(
        body.contains("You will be notified automatically when it completes."),
        "got {body}"
    );
    assert!(
        body.contains("you will get a progress reminder in 5min."),
        "got {body}"
    );
    // 提示里带上输出文件路径（file mode 的子进程 stdout 直接写该文件）
    let task_id = body
        .trim_start_matches("Command running in background with ID: ")
        .split('.')
        .next()
        .unwrap()
        .to_string();
    assert!(
        body.contains(&format!(
            "Output is being written to: {}",
            crate::bash_task::task_output_path("s-bg", &task_id)
                .unwrap()
                .to_string_lossy()
        )),
        "got {body}"
    );

    // 完成后通知里带上子进程的 stdout
    let (session_id, notification) =
        wait_for_background_notification(&captured, 10_000).expect("完成通知");
    assert_eq!(session_id, "s-bg");
    assert!(
        notification.contains("Output (first 500 chars):\nbg"),
        "{notification}"
    );
    crate::bash_task::reset_for_test();
}

#[test]
fn bash_background_coerces_truthy_values_like_zod() {
    let sandbox = Sandbox::new("tools-bash-background-coerce");
    crate::bash_task::reset_for_test();
    let ctx = context(&sandbox);

    // `z.coerce.boolean()` 是 JS `Boolean(value)`：字符串 "false" 也是真值
    let truthy = execute(
        "Bash",
        &json!({ "command": "echo x", "description": "test command", "run_in_background": "false" }),
        &ctx,
    );
    assert!(
        text(&truthy).starts_with("Command running in background with ID: bg-"),
        "got {}",
        text(&truthy)
    );

    // `false` / 0 / "" / null 是假值：走前台
    for falsy in [json!(false), json!(0), json!(""), json!(null)] {
        let outcome = execute(
            "Bash",
            &json!({ "command": "echo foreground", "description": "test command", "run_in_background": falsy }),
            &ctx,
        );
        assert_eq!(text(&outcome), "foreground", "input={falsy}");
    }
    crate::bash_task::reset_for_test();
}

#[test]
fn sleep_moves_to_the_background_when_a_background_task_completes() {
    // sleep 命令的前台死线被后移到 `max(默认超时, sleep 时长)`，但 sleep 期间
    // 若收到**本会话**的后台任务完成通知，立刻把 sleep 转入后台，
    // 避免阻塞模型处理通知（不等最短运行时长）。
    let sandbox = Sandbox::new("tools-bash-sleep-notify");
    crate::bash_task::reset_for_test();

    let captured = std::sync::Arc::new(BackgroundCapture::default());
    let trigger_captured = std::sync::Arc::clone(&captured);
    let cwd = sandbox.workspace.to_string_lossy().to_string();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(300));
        crate::bash_task::spawn_background(
            "echo quick",
            &cwd,
            "Quick",
            "s-bg",
            Some(background_hooks(&trigger_captured)),
        )
        .expect("spawn trigger task");
    });

    let ctx = background_context(&sandbox, std::sync::Arc::clone(&captured));
    let outcome = execute(
        "Bash",
        &json!({ "command": "sleep 5", "description": "test command" }),
        &ctx,
    );
    let body = text(&outcome);
    assert!(
        body.contains("Command moved to the background after ")
            && body.contains("ms (task ID: bg-auto-"),
        "got {body}"
    );

    crate::bash_task::abort_tasks_for_session("s-bg");
    crate::bash_task::reset_for_test();
}

#[test]
fn foreground_command_needs_three_seconds_before_a_completion_notification_backgrounds_it() {
    // `AUTO_BG_MIN_RUNNING_MS`：普通命令（有前台预算）收到后台任务完成
    // 通知时，只有已运行 ≥ 3s 才自动转后台。
    let sandbox = Sandbox::new("tools-bash-auto-bg-min");
    crate::bash_task::reset_for_test();

    let captured = std::sync::Arc::new(BackgroundCapture::default());
    let trigger_captured = std::sync::Arc::clone(&captured);
    let cwd = sandbox.workspace.to_string_lossy().to_string();
    std::thread::spawn(move || {
        // 400ms 就完成：太早，不应触发
        std::thread::sleep(std::time::Duration::from_millis(400));
        crate::bash_task::spawn_background(
            "echo early",
            &cwd,
            "Early",
            "s-bg",
            Some(background_hooks(&trigger_captured)),
        )
        .expect("spawn early task");
        // 再等 3.1s 让第二个任务完成：此时前台命令已跑够 3s，应当触发
        std::thread::sleep(std::time::Duration::from_millis(3100));
        crate::bash_task::spawn_background(
            "echo late",
            &cwd,
            "Late",
            "s-bg",
            Some(background_hooks(&trigger_captured)),
        )
        .expect("spawn late task");
    });

    let ctx = background_context(&sandbox, std::sync::Arc::clone(&captured));
    // 显式前台预算（10s）远大于触发点，保证不是「超时」触发的转后台；
    // 命令不能含 sleep——sleep 轮次收到本会话完成通知会**立刻**转后台，
    // 走不到 3 秒门槛（`tail -f` 是等价的长跑普通命令）
    let outcome = execute(
        "Bash",
        &json!({ "command": "tail -f /dev/null", "description": "test command", "timeout": 10_000 }),
        &ctx,
    );
    let body = text(&outcome);
    assert!(body.contains("(task ID: bg-auto-"), "got {body}");
    let elapsed: u64 = body
        .split("Command moved to the background after ")
        .nth(1)
        .and_then(|rest| rest.split("ms").next())
        .and_then(|value| value.parse().ok())
        .unwrap_or_else(|| panic!("缺少已运行时长: {body}"));
    assert!(
        elapsed >= 3000,
        "过早的完成通知不应触发转后台（elapsed={elapsed}ms）: {body}"
    );

    crate::bash_task::abort_tasks_for_session("s-bg");
    crate::bash_task::reset_for_test();
}

#[test]
fn bash_background_syncs_the_session_background_fact() {
    let sandbox = Sandbox::new("tools-bash-background-sync");
    crate::bash_task::reset_for_test();

    let captured = std::sync::Arc::new(BackgroundCapture::default());
    let ctx = background_context(&sandbox, std::sync::Arc::clone(&captured));
    execute(
        "Bash",
        &json!({ "command": "echo sync", "description": "test command", "run_in_background": true }),
        &ctx,
    );
    // 注册时同步一次（有运行中的任务），完成后再同步一次（已无运行中任务）
    assert_eq!(
        captured.background_syncs.lock().unwrap().as_slice(),
        ["s-bg"]
    );
    wait_for_background_notification(&captured, 10_000).expect("完成通知");
    assert_eq!(
        captured.background_syncs.lock().unwrap().as_slice(),
        ["s-bg", "s-bg"]
    );
    crate::bash_task::reset_for_test();
}

#[test]
fn bash_drains_output_larger_than_the_pipe_buffer() {
    // 输出超过管道缓冲区时，父进程必须并发读取，否则子进程阻塞在 write、双方互等到超时。
    let sandbox = Sandbox::new("tools-bash-large-output");
    let outcome = execute(
        "Bash",
        &json!({ "command": "yes x | head -n 100000", "description": "test command", "timeout": 20_000 }),
        &context(&sandbox),
    );
    assert!(!outcome.is_error(), "got {}", text(&outcome));
    assert!(
        !text(&outcome).contains("[timeout]"),
        "大输出不应超时（死锁回归）: {}",
        text(&outcome)
    );
    // 尾部换行会被去掉，因此是 199_999 而不是 200_000
    assert!(
        text(&outcome).len() >= 100_000,
        "len={}",
        text(&outcome).len()
    );
}

#[test]
fn read_with_huge_limit_does_not_panic() {
    let sandbox = Sandbox::new("tools-read-huge-limit");
    sandbox.write_file("a.txt", "one\ntwo\n");
    let outcome = execute(
        "Read",
        &json!({ "file_path": "a.txt", "limit": u64::MAX }),
        &context(&sandbox),
    );
    // limit 不得超过单次最大行数
    assert!(outcome.is_error());
    assert_eq!(
        text(&outcome),
        format!("limit must be less than or equal to {READ_MAX_LINES}")
    );
}

#[test]
fn edit_with_zero_limit_does_not_panic() {
    let sandbox = Sandbox::new("tools-edit-zero-limit");
    sandbox.write_file("a.txt", "one\ntwo\nthree\n");
    // limit=0 且 offset>1 旧实现会算出反向切片并 panic
    let outcome = execute(
        "Edit",
        &json!({ "file_path": "a.txt", "old_string": "nope", "new_string": "x", "offset": 3, "limit": 0 }),
        &context(&sandbox),
    );
    assert!(outcome.is_error(), "越界搜索区间应返回错误而不是 panic");
}

#[test]
fn bash_reports_streaming_progress() {
    // stdout / stderr 的每个数据块都回调一次进度，
    // `output` 是增量、`fullOutput` 是累计输出的 4K 预览。
    let sandbox = Sandbox::new("tools-bash-progress");
    let collected: std::sync::Arc<std::sync::Mutex<Vec<BashProgress>>> =
        std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = std::sync::Arc::clone(&collected);
    let ctx = ToolContext {
        session_id: "s-progress".to_string(),
        tool_use_id: None,
        pause: None,
        cwd: sandbox.workspace.to_string_lossy().to_string(),
        on_progress: Some(std::sync::Arc::new(move |progress: BashProgress| {
            sink.lock().unwrap().push(progress);
        })),
        cancel: None,
        user_choice: None,
        background: None,
        subagent: None,
        transfer: None,
        remote_bash: None,
        work_view: crate::tools::WorkViewState::Workspace,
    };

    let outcome = execute(
        "Bash",
        &json!({ "command": "printf 'first\\n'; printf 'second\\n' 1>&2", "description": "test command" }),
        &ctx,
    );
    assert!(!outcome.is_error(), "got {}", text(&outcome));

    let progress = collected.lock().unwrap();
    assert!(!progress.is_empty(), "应至少上报一次进度");
    // 增量拼接后应等于完整输出
    let joined: String = progress.iter().map(|item| item.output.clone()).collect();
    assert!(joined.contains("first"), "got {joined:?}");
    assert!(joined.contains("second"), "got {joined:?}");
    // 累计预览的尾部与最终结果一致；规模按完整输出统计
    let last = progress.last().unwrap();
    assert!(last.full_output.contains("first"), "got {last:?}");
    assert!(last.total_bytes >= joined.chars().count());
    assert!(last.total_lines >= 1);
    assert_eq!(last.timeout_ms, 60_000);
    assert!(last.elapsed_time_seconds >= 0.0);
}

#[test]
fn bash_progress_preview_is_capped_at_four_kilobytes() {
    let sandbox = Sandbox::new("tools-bash-progress-cap");
    let collected: std::sync::Arc<std::sync::Mutex<Vec<BashProgress>>> =
        std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = std::sync::Arc::clone(&collected);
    let ctx = ToolContext {
        session_id: "s-progress-cap".to_string(),
        tool_use_id: None,
        pause: None,
        cwd: sandbox.workspace.to_string_lossy().to_string(),
        on_progress: Some(std::sync::Arc::new(move |progress: BashProgress| {
            sink.lock().unwrap().push(progress);
        })),
        cancel: None,
        user_choice: None,
        background: None,
        subagent: None,
        transfer: None,
        remote_bash: None,
        work_view: crate::tools::WorkViewState::Workspace,
    };

    // 输出远大于 4K：`fullOutput` 必须带上省略标记，`totalBytes` 仍是完整长度
    let outcome = execute(
        "Bash",
        &json!({ "command": "for i in $(seq 1 2000); do echo line-$i-xxxxxxxx; done", "description": "test command" }),
        &ctx,
    );
    assert!(!outcome.is_error(), "got {}", text(&outcome));

    let progress = collected.lock().unwrap();
    let last = progress.last().unwrap();
    assert!(
        last.full_output.contains("chars omitted"),
        "got {}",
        last.full_output
    );
    assert!(last.total_bytes > 4096, "got {}", last.total_bytes);
}

// ==================== Read ====================

#[test]
fn read_requires_a_path_and_reports_missing_files() {
    let sandbox = Sandbox::new("tools-read-missing");
    let ctx = context(&sandbox);
    let missing_arg = execute("Read", &json!({}), &ctx);
    assert_eq!(
        text(&missing_arg),
        "file_path is required and must be a string"
    );

    let not_found = execute("Read", &json!({ "file_path": "nope.txt" }), &ctx);
    assert!(not_found.is_error());
    assert!(
        text(&not_found).starts_with("File not found:"),
        "got {}",
        text(&not_found)
    );
}

#[test]
fn read_treats_an_empty_file_path_as_missing_and_falls_back_to_path() {
    // 空串是假值，
    // 既算缺参，也会回退到 `path`。
    let sandbox = Sandbox::new("tools-read-empty-path");
    sandbox.write_file("a.txt", "hello\n");
    let ctx = context(&sandbox);

    let empty = execute("Read", &json!({ "file_path": "" }), &ctx);
    assert!(empty.is_error());
    assert_eq!(text(&empty), "file_path is required and must be a string");

    let fallback = execute("Read", &json!({ "file_path": "", "path": "a.txt" }), &ctx);
    assert!(!fallback.is_error(), "got {}", text(&fallback));
    assert_eq!(text(&fallback), "1|hello\n2|");
}

#[test]
fn read_prefixes_lines_with_one_based_numbers() {
    let sandbox = Sandbox::new("tools-read-lines");
    sandbox.write_file("a.txt", "first\nsecond\nthird\n");
    let outcome = execute("Read", &json!({ "file_path": "a.txt" }), &context(&sandbox));
    // 按 `\n` 切分保留末尾空行，因此末尾多一行 `4|`
    assert_eq!(text(&outcome), "1|first\n2|second\n3|third\n4|");
}

#[test]
fn read_supports_offset_and_limit() {
    let sandbox = Sandbox::new("tools-read-window");
    sandbox.write_file("a.txt", "1\n2\n3\n4\n5\n");
    let ctx = context(&sandbox);

    let window = execute(
        "Read",
        &json!({ "file_path": "a.txt", "offset": 2, "limit": 2 }),
        &ctx,
    );
    assert_eq!(
        text(&window),
        "2|2\n3|3\n(Showing lines 2-3 of 6. Use offset=4 to continue.)"
    );

    // offset 超出文件长度 → 一行空编号
    let beyond = execute("Read", &json!({ "file_path": "a.txt", "offset": 99 }), &ctx);
    assert_eq!(text(&beyond), "99|");

    // offset 下限是 1
    let clamped = execute(
        "Read",
        &json!({ "file_path": "a.txt", "offset": 0, "limit": 1 }),
        &ctx,
    );
    assert_eq!(
        text(&clamped),
        "1|1\n(Showing lines 1-1 of 6. Use offset=2 to continue.)"
    );
}

#[test]
fn read_reports_empty_files_and_directories() {
    let sandbox = Sandbox::new("tools-read-empty");
    sandbox.write_file("empty.txt", "");
    let ctx = context(&sandbox);

    let empty = execute("Read", &json!({ "file_path": "empty.txt" }), &ctx);
    assert_eq!(text(&empty), "1|");

    let directory = execute("Read", &json!({ "file_path": "." }), &ctx);
    assert!(directory.is_error());
    // 非普通文件的报错文案
    assert_eq!(text(&directory), "Path provided was not a file!");
}
