//! Bash 生命周期：中断标记、进程树中止、detach / heredoc 闸门
//!
//! 夹具（`context` / `text` / `decode_hex` 等）在 `tools_tests.rs`，这里只装用例。

use super::tests::*;
use super::*;
use crate::test_support::Sandbox;
use serde_json::json;

#[test]
fn bash_interrupted_with_no_output_keeps_the_empty_marker() {
    // 先把空输出变成 `(无输出)`，随后再追加 `\nCommand was interrupted`。
    // 真正的「被中断」只有会话中止这一条路（前台超时会转后台，不再杀进程）。
    let sandbox = Sandbox::new("tools-bash-abort-empty");
    let mut ctx = context(&sandbox);
    ctx.cancel = Some(cancel_after(200));
    let outcome = execute(
        "Bash",
        &json!({ "command": "sleep 5", "description": "test command" }),
        &ctx,
    );
    assert_eq!(text(&outcome), "(无输出)\nCommand was interrupted");
    // 会话中止：退出码 130
    assert_eq!(outcome.exit_code(), 130);
}

#[test]
fn bash_interrupted_with_output_appends_the_marker() {
    let sandbox = Sandbox::new("tools-bash-abort-output");
    let mut ctx = context(&sandbox);
    // 1.2s 而不是 200ms：取消死线必须留给 Git Bash 启动 + `echo` 落盘的余量
    // （满载的测试进程里几百毫秒不够，断言会退化成对机器速度的断言）。
    ctx.cancel = Some(cancel_after(1200));
    let outcome = execute(
        "Bash",
        &json!({ "command": "echo partial; sleep 5", "description": "test command" }),
        &ctx,
    );
    assert_eq!(text(&outcome), "partial\nCommand was interrupted");
    assert_eq!(outcome.exit_code(), 130);
}

#[test]
fn auto_background_failure_falls_back_to_exit_code_124() {
    // 打开输出文件失败时杀掉子进程、按「超时失败」收尾：
    // `{stdout}\n{stderr}`，退出码 124。
    let sandbox = Sandbox::new("tools-bash-auto-background-failure");
    // 把主目录指向一个普通文件：输出目录 `<HOME>/<configDir>/<tmpTaskDirName>`
    // 无法创建（`home_dir` 只读环境变量，不校验是不是目录）
    let blocker = sandbox.root.join("not-a-dir");
    std::fs::write(&blocker, b"x").unwrap();
    std::env::set_var("USERPROFILE", &blocker);
    std::env::set_var("HOME", &blocker);

    let outcome = execute(
        "Bash",
        // 超时死线给 shell 启动留余量（同 `bash_timeout_applies_after_the_shell_...`）
        &json!({ "command": "echo partial; sleep 5", "description": "test command", "timeout": 1500 }),
        &context(&sandbox),
    );
    let body = text(&outcome);
    assert_eq!(outcome.exit_code(), 124, "got {body}");
    assert!(body.starts_with("partial\n"), "got {body}");
    assert!(
        body.contains("Command timed out after") && body.contains("failed to open output file"),
        "got {body}"
    );
}

// ==================== Read 二进制判定对照表 ====================

/// 中止必须终止**整棵进程树**
/// （`specs/defects/bash-abort-does-not-kill-process-tree.md`）。
///
/// Windows 上 `bash.exe` 可能是启动器：只 `child.kill()` 杀启动器，真正的 shell
/// 与命令继续跑，`sleep 3 && touch late.marker` 的标记文件在 abort 之后仍会出现。
#[test]
fn bash_abort_kills_the_whole_process_tree() {
    let sandbox = Sandbox::new("tools-bash-abort-kills-tree");
    let mut ctx = context(&sandbox);
    // 1.2s 而不是 200ms：取消死线必须留给 Git Bash 启动的余量
    // （同 bash_interrupted_with_output_appends_the_marker）。
    ctx.cancel = Some(cancel_after(1200));
    let outcome = execute(
        "Bash",
        &json!({ "command": "sleep 3 && touch late.marker", "description": "test command" }),
        &ctx,
    );
    assert!(
        text(&outcome).contains("Command was interrupted"),
        "got {}",
        text(&outcome)
    );
    // 等过命令的自然结束点：中止后命令不得继续执行
    std::thread::sleep(std::time::Duration::from_millis(2500));
    assert!(
        !sandbox.workspace.join("late.marker").exists(),
        "中止后命令仍在继续执行（孙进程未被终止）"
    );
}

/// 中止之后不得再上报该工具的进度
/// （`specs/defects/bash-abort-does-not-kill-process-tree.md`）。
///
/// 工具结果已按「被中断」定稿，迟到的 `toolProgress` 会让 UI 把已结束的卡片
/// 刷成命令的真实输出。
#[test]
fn bash_abort_stops_reporting_progress_after_the_result() {
    let sandbox = Sandbox::new("tools-bash-abort-late-progress");
    let mut ctx = context(&sandbox);
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let sink = std::sync::Arc::clone(&seen);
    ctx.on_progress = Some(std::sync::Arc::new(move |progress: BashProgress| {
        sink.lock().unwrap().push(progress.full_output);
    }));
    ctx.cancel = Some(cancel_after(1200));
    let outcome = execute(
        "Bash",
        &json!({ "command": "sleep 3 && echo done", "description": "test command" }),
        &ctx,
    );
    assert!(
        text(&outcome).contains("Command was interrupted"),
        "got {}",
        text(&outcome)
    );
    let before = seen.lock().unwrap().len();
    std::thread::sleep(std::time::Duration::from_millis(2500));
    // 先克隆再断言：assert_eq! 的临时 guard 存活到整条语句结束，
    // 消息里再 lock 同一把锁会自死锁。
    let after = seen.lock().unwrap().clone();
    assert_eq!(after.len(), before, "工具结果之后仍上报了进度：{after:?}");
}

/// 后台任务中止同样终止整棵进程树
/// （`specs/defects/bash-abort-does-not-kill-process-tree.md`）。
///
/// 与前台中止共用 `bash_task::kill_tree`（顺序为先 `taskkill` 后 `child.kill()`）：
/// 护栏用例，锁住「中止后台任务不留孤儿命令」这一既有行为。
#[test]
fn background_task_abort_kills_the_whole_process_tree() {
    let sandbox = Sandbox::new("tools-bash-bg-abort-kills-tree");
    let ctx = context(&sandbox);
    let outcome = execute(
        "Bash",
        &json!({
            "command": "sleep 3 && touch late.marker",
            "run_in_background": true,
            "description": "bg tree kill",
        }),
        &ctx,
    );
    assert!(
        text(&outcome).contains("background with ID:"),
        "后台任务应立刻返回 taskId，got {}",
        text(&outcome)
    );
    assert_eq!(crate::bash_task::abort_tasks_for_session("s-tools"), 1);
    // 等过命令的自然结束点：中止后命令不得继续执行
    std::thread::sleep(std::time::Duration::from_millis(3500));
    assert!(
        !sandbox.workspace.join("late.marker").exists(),
        "后台任务中止后命令仍在继续执行（孙进程未被终止）"
    );
}

// ==================== 子代理角色注册表（specs/020） ====================

/// 检测纯函数点名命中的构造（FR-001 / FR-004；AC-2 / AC-3 / AC-5 的判定层）。
#[test]
fn find_detach_construct_names_the_matched_construct() {
    // 段首词优先于 `&`：`nohup server &` 点名更具体的 nohup
    assert_eq!(find_detach_construct("nohup server &"), Some("nohup"));
    assert_eq!(find_detach_construct("setsid x"), Some("setsid"));
    assert_eq!(find_detach_construct("disown %1"), Some("disown"));
    // PowerShell cmdlet 大小写不敏感
    assert_eq!(
        find_detach_construct("Start-Process x"),
        Some("Start-Process")
    );
    assert_eq!(
        find_detach_construct("start-process x"),
        Some("Start-Process")
    );
    // `start` 仅当第二 token 恰为 /b 才算 cmd 后台化（大小写不敏感）
    assert_eq!(find_detach_construct("start /b x"), Some("start /b"));
    assert_eq!(find_detach_construct("START /B x"), Some("start /b"));
    assert_eq!(find_detach_construct("start /bin/sh x"), None);
    // 控制操作符 &
    assert_eq!(find_detach_construct("server &"), Some("&"));
    assert_eq!(find_detach_construct("curl http://x?a=1&b=2"), Some("&"));
}

/// `&&` / 引号内 / 重定向操作符里的 `&` 不算后台化（AC-4）；`$()` 内部整体跳过、
/// 换行不是分隔符——specs/034 边界声明的检测盲区。
#[test]
fn find_detach_construct_ignores_non_backgrounding_ampersand() {
    assert_eq!(find_detach_construct("echo a && echo b"), None);
    assert_eq!(find_detach_construct("grep \"a&b\" file"), None);
    assert_eq!(find_detach_construct("cmd 2>&1"), None);
    assert_eq!(find_detach_construct("cmd &> log"), None);
    assert_eq!(find_detach_construct("cmd &>> log"), None);
    assert_eq!(find_detach_construct("bash deploy.sh"), None);
    assert_eq!(find_detach_construct("echo $(nohup x &> /dev/null)"), None);
    assert_eq!(find_detach_construct("echo a\nnohup x"), None);
}

/// heredoc 正文对 shell 是字面文本，不在控制操作符位（FR-001；缺陷
/// `bash-detach-gate-flags-heredoc-constructs`）：体内的 `&` 与段首词都不参与判定，
/// 终止行之后的真构造照常命中。
#[test]
fn find_detach_construct_ignores_heredoc_bodies() {
    for command in [
        "cat > a.c <<'EOF'\nint *p = &x;\nEOF",
        "cat > a.c <<EOF\nint *p = &x;\nEOF",
        "cat > a.c <<-'EOF'\n\tint *p = &x;\n\tEOF\ngcc a.c",
        "cat > a.yaml <<'YAML'\nbase: &base\n  x: 1\nYAML",
        "git commit -F - <<'MSG'\nfeat: a & b\nMSG",
        "cat > a.sh <<'EOF'\necho a; nohup x\nEOF",
        "cat > a.sh <<'EOF'\necho a && setsid x\nEOF",
        // 同一行挂两个 heredoc：正文按出现顺序排列，两段都屏蔽
        "cat <<A <<B\na & b\nA\nc & d\nB",
    ] {
        assert_eq!(find_detach_construct(command), None, "不应命中: {command}");
    }
    // 终止行之后恢复判定（换行不是分隔符是既有口径，故用 `;` 起新段）
    assert_eq!(
        find_detach_construct("cat <<EOF\n&\nEOF\ntrue &"),
        Some("&")
    );
    assert_eq!(
        find_detach_construct("cat <<'EOF'\n&\nEOF\ntrue; nohup x"),
        Some("nohup")
    );
    // 非 heredoc 的 `<<<`（here-string）与引号内 `<<` 不触发 heredoc 语义
    assert_eq!(find_detach_construct("cat <<< 'a & b'"), None);
    assert_eq!(
        find_detach_construct("grep \"<<\" a.c; server &"),
        Some("&")
    );
    // 注释里的 `<<` 不开启正文屏蔽（否则后续命令行被吞，造成漏判）
    assert_eq!(find_detach_construct("echo a # <<EOF\nserver &"), Some("&"));
    // 反斜杠定界符与未闭合 heredoc
    assert_eq!(
        find_detach_construct("cat <<\\EOF\nint *p = &x;\nEOF"),
        None
    );
    assert_eq!(find_detach_construct("cat <<EOF\nint *p = &x;"), None);
}

/// 闸门（缺陷 `bash-detach-gate-flags-heredoc-constructs`）：heredoc 体内的字面 `&`
/// 不拦、命令真的执行；终止行之后的真构造仍被拦并点名。
#[test]
fn bash_gate_allows_ampersand_inside_heredoc() {
    let sandbox = Sandbox::new("tools-bash-detach-heredoc");
    let command = "cat > main.c <<'EOF'\nint main(){int x = 1; int *p = &x; return *p;}\nEOF";
    let outcome = execute(
        "Bash",
        &json!({ "command": command, "description": "test command" }),
        &context(&sandbox),
    );
    assert!(
        !outcome.is_error(),
        "heredoc 正文的 & 不应拦截: {}",
        text(&outcome)
    );
    let written =
        std::fs::read_to_string(sandbox.workspace.join("main.c")).expect("heredoc 应写出文件");
    assert!(written.contains("*p = &x;"), "got {written}");

    let blocked = "cat > blocked.c <<'EOF'\n&\nEOF\ntrue &";
    let outcome = execute(
        "Bash",
        &json!({ "command": blocked, "description": "test command" }),
        &context(&sandbox),
    );
    assert!(outcome.is_error(), "got {}", text(&outcome));
    assert!(
        text(&outcome).contains("Bash: command uses `&`."),
        "got {}",
        text(&outcome)
    );
}

/// Bash schema 暴露 `detach`，说明保持一句防护性口径（FR-004：案例不得写进
/// schema，详细用法只在闸门失败文案里给）。
#[test]
fn bash_schema_exposes_detach_with_minimal_description() {
    let definition = definitions()
        .into_iter()
        .find(|item| item["name"] == "Bash")
        .expect("Bash 定义必须存在");
    let detach = &definition["input_schema"]["properties"]["detach"];
    assert_eq!(detach["type"], "boolean");
    let description = detach["description"].as_str().expect("description");
    assert!(description.contains("脱离工具管理"), "got {description}");
    assert!(
        !description.contains("nohup") && !description.contains('&'),
        "案例不得写进 schema: {description}"
    );
}

/// Bash schema 暴露 `restricted`，说明保持防护性最小披露（specs/049 FR-006 / AC-12）：
/// 只声明默认值与常规取值，判据细节与逃生口只在闸门失败文案里给，`default: true`
/// 与运行期读取口径（`bash_restricted` 缺省 true）同值。
///
/// 模型可见文本一律英文，且不提前点明它管的是哪类写法——用途由失败文案在命中时揭示
/// （`docs/features/background-bash.md` 第 2 节 FR-006）。
#[test]
fn bash_schema_exposes_restricted_with_minimal_description() {
    let definition = definitions()
        .into_iter()
        .find(|item| item["name"] == "Bash")
        .expect("Bash 定义必须存在");
    let restricted = &definition["input_schema"]["properties"]["restricted"];
    assert_eq!(restricted["type"], "boolean");
    assert_eq!(restricted["default"], true);
    let description = restricted["description"].as_str().expect("description");
    assert!(description.contains("true"), "got {description}");
    assert!(
        !description.chars().any(|ch| {
            ('\u{2E80}'..='\u{9FFF}').contains(&ch) || ('\u{FF00}'..='\u{FFEF}').contains(&ch)
        }),
        "schema 说明应为英文: {description}"
    );
    // 最小披露：判据细节、用途归类与逃生口措辞都不写进 schema
    for leaked in [
        "sleep",
        "sed",
        "restricted: false",
        "cd",
        "poll",
        "wait",
        "read",
        "Read",
    ] {
        assert!(
            !description.contains(leaked),
            "schema 不得复述判据细节或提前点用途（命中 {leaked}）: {description}"
        );
    }
}

/// 闸门（FR-001 / AC-1 ～ AC-3 / AC-5）：缺省 `detach` 时命中构造直接失败，文案
/// 点名构造并给出三条出路。闸门在 spawn 之前，不产生任何进程。
#[test]
fn bash_gate_rejects_backgrounding_constructs_with_routing_message() {
    let sandbox = Sandbox::new("tools-bash-detach-gate");

    let outcome = execute(
        "Bash",
        &json!({ "command": "nohup server", "description": "test command" }),
        &context(&sandbox),
    );
    assert!(outcome.is_error(), "got {}", text(&outcome));
    let body = text(&outcome);
    assert!(body.contains("Bash: command uses `nohup`."), "got {body}");
    assert!(
        body.contains(
            "- Need the result in this session: run in the foreground, or use run_in_background: true (notifies on completion)."
        ),
        "got {body}"
    );
    assert!(
        body.contains(
            "- Need it to keep running after this session ends — e.g. installing/starting a system-level service or daemon: re-run the same command with detach: true."
        ),
        "got {body}"
    );

    for (command, construct) in [
        ("setsid server", "setsid"),
        ("start /b server", "start /b"),
        ("Start-Process server", "Start-Process"),
        ("curl http://x?a=1&b=2", "&"),
    ] {
        let outcome = execute(
            "Bash",
            &json!({ "command": command, "description": "test command" }),
            &context(&sandbox),
        );
        assert!(outcome.is_error(), "got {}", text(&outcome));
        assert!(
            text(&outcome).contains(&format!("Bash: command uses `{construct}`.")),
            "got {}",
            text(&outcome)
        );
    }
}

/// 闸门不误拦（AC-4）：`&&`、引号内 `&`、`&>` 照常执行。
#[test]
fn bash_gate_allows_quoted_ampersand_and_logical_and() {
    let sandbox = Sandbox::new("tools-bash-detach-gate-allow");
    for command in ["echo a && echo b", "echo \"a&b\"", "echo x &> /dev/null"] {
        assert!(
            !execute(
                "Bash",
                &json!({ "command": command, "description": "test command" }),
                &context(&sandbox)
            )
            .is_error(),
            "不应拦截: {command}"
        );
    }
}

/// 豁免语义（FR-002 / AC-6）：`detach: true` 绕过闸门；无构造时字段惰性。
#[test]
fn bash_detach_true_bypasses_the_gate_and_is_inert_without_constructs() {
    let sandbox = Sandbox::new("tools-bash-detach-escape");
    // 同一命令：缺省被拦、true 放行
    assert!(execute(
        "Bash",
        &json!({ "command": "nohup true", "description": "test command" }),
        &context(&sandbox)
    )
    .is_error());
    assert!(!execute(
        "Bash",
        &json!({ "command": "nohup true", "description": "test command", "detach": true }),
        &context(&sandbox)
    )
    .is_error());
    // 无构造时字段惰性（AC-6）
    assert!(!execute(
        "Bash",
        &json!({ "command": "echo ok", "description": "test command", "detach": true }),
        &context(&sandbox)
    )
    .is_error());
}

/// 回流（AC-8）：豁免只关闸门，不改前台生命周期——未自我脱离的长命令超时后
/// 仍自动转后台，并按既有后台任务事实处理（登记在册、可被 abort）。
#[test]
fn bash_detach_true_foreground_still_auto_backgrounds_on_timeout() {
    let sandbox = Sandbox::new("tools-bash-detach-rejoin");
    crate::bash_task::reset_for_test();

    let outcome = execute(
        "Bash",
        &json!({ "command": "nohup sleep 5", "description": "test command", "detach": true, "timeout": 300 }),
        &context(&sandbox),
    );
    let body = text(&outcome);
    assert!(!outcome.is_error(), "自动转后台不算工具失败: {body}");
    assert!(body.contains("(task ID: bg-auto-"), "got {body}");
    assert_eq!(crate::bash_task::running_count_for_session("s-tools"), 1);

    crate::bash_task::abort_tasks_for_session("s-tools");
    assert_eq!(crate::bash_task::running_count_for_session("s-tools"), 0);
    crate::bash_task::reset_for_test();
}

/// 闸门在 `run_in_background` 分支之前（FR-001）：后台调用里的逃逸同样被拦；
/// 整段文案与常量逐字一致（构造名插值）。
#[test]
fn bash_gate_applies_before_run_in_background_branch() {
    let sandbox = Sandbox::new("tools-bash-detach-gate-bg");
    let outcome = execute(
        "Bash",
        &json!({ "command": "nohup server", "description": "test command", "run_in_background": true }),
        &context(&sandbox),
    );
    assert!(outcome.is_error(), "got {}", text(&outcome));
    assert_eq!(
        text(&outcome),
        BASH_DETACH_GATE_MESSAGE.replace("{}", "nohup")
    );
}

// ==================== 读后失效守卫（specs/038-read-before-edit-guard） ====================
