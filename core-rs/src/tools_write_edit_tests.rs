//! Write / Edit 工具与「先读后改」守卫
//!
//! 夹具（`context` / `text` / `decode_hex` 等）在 `tools_tests.rs`，这里只装用例。

use super::tests::*;
use super::*;
use crate::test_support::Sandbox;
use serde_json::json;

/// 隔离会话但视图不可用时，Write 必须 fail-closed：报错且**不落真实磁盘**。
///
/// 这是 `specs/051` FR-010 的工具侧判据。端到端测不到这一层——远端车道里宿主会在
/// 消息到达 Core 之前按 `capabilities.isolatedWorkView` 把它拦进部署确认框
/// （`src/host/ui/mountProxyDeploy.ts` 的 `shouldBlock`），
/// 因此「Core 收到工具调用、但视图建不起来」只在单测这层能稳定构造。
///
/// 判据两条缺一不可：只查磁盘会漏掉「报了错但已经写了」，只查错误文案会漏掉
/// 「报错的同时把内容落到了真实磁盘」——后者正是
/// `specs/defects/mount-proxy-isolation-fail-open.md` 记录的形态。
#[test]
fn write_fails_closed_when_view_unavailable() {
    let sandbox = Sandbox::new("tools-write-view-unavailable");
    let target = sandbox.workspace.join("must-not-land.txt");
    let mut ctx = context(&sandbox);
    ctx.work_view = crate::tools::WorkViewState::ViewUnavailable("代理不可用".to_string());

    let outcome = execute(
        "Write",
        &json!({ "file_path": target.to_string_lossy(), "content": "leak\n" }),
        &ctx,
    );
    let message = text(&outcome);
    assert!(
        message.contains("Overlay") || message.contains("不可用"),
        "视图不可用时 Write 必须报错并点名原因，实际：{message}"
    );
    assert!(
        !target.exists(),
        "视图不可用时 Write 不得落真实磁盘：{}",
        target.display()
    );
}

/// 同上，Bash 也必须 fail-closed。
///
/// 与 Write 分开是因为它们是两条独立分支：前台 Bash 在 `run_bash` 里按三态判断，
/// 曾经按「有没有代理」判断过一次（代理缺失时落到本机 spawn，命令直接写真实磁盘，
/// 见 `specs/defects/mount-proxy-isolation-fail-open.md`）。
#[test]
fn bash_fails_closed_when_view_unavailable() {
    let sandbox = Sandbox::new("tools-bash-view-unavailable");
    let target = sandbox.workspace.join("must-not-land-bash.txt");
    let mut ctx = context(&sandbox);
    ctx.work_view = crate::tools::WorkViewState::ViewUnavailable("代理不可用".to_string());

    let outcome = execute(
        "Bash",
        &json!({ "command": format!("echo leak > {}", target.display()), "description": "probe" }),
        &ctx,
    );
    let message = text(&outcome);
    assert!(
        message.contains("Overlay") || message.contains("不可用"),
        "视图不可用时 Bash 必须报错并点名原因，实际：{message}"
    );
    assert!(
        !target.exists(),
        "视图不可用时 Bash 不得落真实磁盘：{}",
        target.display()
    );
}

#[test]
fn write_requires_a_path() {
    let sandbox = Sandbox::new("tools-write-missing");
    let outcome = execute("Write", &json!({ "content": "x" }), &context(&sandbox));
    assert_eq!(text(&outcome), "file_path is required and must be a string");
    // 空串与缺参同义
    let empty = execute(
        "Write",
        &json!({ "file_path": "", "content": "x" }),
        &context(&sandbox),
    );
    assert_eq!(text(&empty), "file_path is required and must be a string");
}

#[test]
fn write_creates_parent_directories_and_reports_size() {
    let sandbox = Sandbox::new("tools-write");
    let outcome = execute(
        "Write",
        &json!({ "file_path": "nested/deep/a.txt", "content": "hello" }),
        &context(&sandbox),
    );
    assert!(!outcome.is_error());
    assert_eq!(
        std::fs::read_to_string(sandbox.workspace.join("nested/deep/a.txt")).unwrap(),
        "hello"
    );
    assert_eq!(
        text(&outcome),
        "Created file: nested/deep/a.txt\nLines: 1\nBytes: 5"
    );
}

#[test]
fn write_requires_content_and_overwrites() {
    let sandbox = Sandbox::new("tools-write-empty");
    sandbox.write_file("a.txt", "old");
    sandbox.seed_read("s-tools", "a.txt");
    let ctx = context(&sandbox);

    let missing = execute("Write", &json!({ "file_path": "a.txt" }), &ctx);
    assert_eq!(text(&missing), "content is required");

    let outcome = execute(
        "Write",
        &json!({ "file_path": "a.txt", "content": "" }),
        &ctx,
    );
    assert!(!outcome.is_error());
    assert_eq!(
        std::fs::read_to_string(sandbox.workspace.join("a.txt")).unwrap(),
        ""
    );
    assert_eq!(text(&outcome), "Updated file: a.txt\nLines: 1\nBytes: 0");
}

// ==================== Edit ====================

#[test]
fn edit_validates_its_arguments() {
    let sandbox = Sandbox::new("tools-edit-args");
    let ctx = context(&sandbox);
    assert_eq!(
        text(&execute("Edit", &json!({}), &ctx)),
        "file_path is required and must be a string"
    );
    // 空串与缺参同义
    assert_eq!(
        text(&execute(
            "Edit",
            &json!({ "file_path": "", "old_string": "a", "new_string": "b" }),
            &ctx
        )),
        "file_path is required and must be a string"
    );
    assert_eq!(
        text(&execute("Edit", &json!({ "file_path": "a.txt" }), &ctx)),
        "old_string is required"
    );

    // 文件不存在：ENOENT 文案
    let unreadable = execute(
        "Edit",
        &json!({ "file_path": "nope.txt", "old_string": "a" }),
        &ctx,
    );
    let expected_path = sandbox.workspace.join("nope.txt");
    assert_eq!(
        text(&unreadable),
        format!(
            "ENOENT: no such file or directory, open '{}'",
            expected_path.display()
        )
    );
}

#[test]
fn edit_replaces_a_unique_occurrence() {
    let sandbox = Sandbox::new("tools-edit-once");
    sandbox.write_file("a.txt", "alpha beta gamma\n");
    sandbox.seed_read("s-tools", "a.txt");
    let outcome = execute(
        "Edit",
        &json!({ "file_path": "a.txt", "old_string": "beta", "new_string": "BETA" }),
        &context(&sandbox),
    );
    assert!(!outcome.is_error());
    assert_eq!(
        text(&outcome),
        "Edited file: a.txt\nMade 1 replacement\nEdited line 1\nLines: 2 (+1, -1)"
    );
    assert_eq!(
        std::fs::read_to_string(sandbox.workspace.join("a.txt")).unwrap(),
        "alpha BETA gamma\n"
    );
}

#[test]
fn edit_reports_missing_and_ambiguous_needles() {
    let sandbox = Sandbox::new("tools-edit-ambiguous");
    sandbox.write_file("a.txt", "x\nx\nx\n");
    sandbox.seed_read("s-tools", "a.txt");
    let ctx = context(&sandbox);

    let missing = execute(
        "Edit",
        &json!({ "file_path": "a.txt", "old_string": "zzz", "new_string": "y" }),
        &ctx,
    );
    assert!(
        text(&missing).starts_with("The specified old_string was not found in the file."),
        "got {}",
        text(&missing)
    );

    let ambiguous = execute(
        "Edit",
        &json!({ "file_path": "a.txt", "old_string": "x", "new_string": "y" }),
        &ctx,
    );
    assert!(
        text(&ambiguous).contains("The old_string matches 3 locations within the search range."),
        "got {}",
        text(&ambiguous)
    );
    // 文件未被改动
    assert_eq!(
        std::fs::read_to_string(sandbox.workspace.join("a.txt")).unwrap(),
        "x\nx\nx\n"
    );
}

#[test]
fn edit_replace_all_rewrites_every_occurrence() {
    let sandbox = Sandbox::new("tools-edit-all");
    sandbox.write_file("a.txt", "x\nx\nx\n");
    sandbox.seed_read("s-tools", "a.txt");
    let outcome = execute(
        "Edit",
        &json!({ "file_path": "a.txt", "old_string": "x", "new_string": "y", "replace_all": true }),
        &context(&sandbox),
    );
    assert_eq!(
        text(&outcome),
        "Edited file: a.txt\nMade 3 replacements\nEdited line 1\nLines: 4 (+3, -3)"
    );
    assert_eq!(
        std::fs::read_to_string(sandbox.workspace.join("a.txt")).unwrap(),
        "y\ny\ny\n"
    );
}

#[test]
fn edit_scope_limits_the_search_range() {
    let sandbox = Sandbox::new("tools-edit-scope");
    sandbox.write_file("a.txt", "keep\ntarget\nkeep\n");
    sandbox.seed_read("s-tools", "a.txt");
    let ctx = context(&sandbox);
    // 只搜第 2 行：唯一命中
    let scoped = execute(
        "Edit",
        &json!({ "file_path": "a.txt", "old_string": "target", "new_string": "hit",
                 "offset": 2, "limit": 1 }),
        &ctx,
    );
    assert_eq!(
        text(&scoped),
        "Edited file: a.txt\nMade 1 replacement\nEdited line 2\nLines: 4 (+1, -1)"
    );
    assert_eq!(
        std::fs::read_to_string(sandbox.workspace.join("a.txt")).unwrap(),
        "keep\nhit\nkeep\n"
    );

    // 范围外的内容不应被匹配到
    let outside = execute(
        "Edit",
        &json!({ "file_path": "a.txt", "old_string": "keep", "new_string": "gone",
                 "offset": 2, "limit": 1 }),
        &ctx,
    );
    assert!(
        text(&outside)
            .starts_with("The specified old_string was not found within the specified line range."),
        "got {}",
        text(&outside)
    );
}

#[test]
fn edit_carries_diff_fields_for_the_tool_result_block() {
    // `mapToolResultToToolResultBlockParam` 会把 startLine / endLine /
    // beforeContent 原样拷进 tool_result block（UI diff 展示 + 历史恢复重算 diff）
    let sandbox = Sandbox::new("tools-edit-diff-fields");
    sandbox.write_file("a.txt", "one\r\ntwo\r\nthree\r\n");
    sandbox.seed_read("s-tools", "a.txt");
    let outcome = execute(
        "Edit",
        &json!({ "file_path": "a.txt", "old_string": "two", "new_string": "TWO" }),
        &context(&sandbox),
    );
    assert!(!outcome.is_error());
    let extra = outcome.extra().expect("Edit 应携带额外字段");
    assert_eq!(extra["startLine"], 2);
    assert_eq!(extra["endLine"], 2);
    // beforeContent 是规范化（LF）后的原始内容
    assert_eq!(extra["beforeContent"], "one\ntwo\nthree\n");
    // 写回时仍保留 CRLF
    assert_eq!(
        std::fs::read_to_string(sandbox.workspace.join("a.txt")).unwrap(),
        "one\r\nTWO\r\nthree\r\n"
    );
}

#[test]
fn write_carries_before_content_for_rollback() {
    let sandbox = Sandbox::new("tools-write-before-content");
    let ctx = context(&sandbox);

    // 新建文件：beforeContent 为 null
    let created = execute(
        "Write",
        &json!({ "file_path": "new.txt", "content": "hello\n" }),
        &ctx,
    );
    let extra = created.extra().expect("Write 应携带额外字段");
    assert_eq!(extra["beforeContent"], Value::Null);

    // 覆盖文件：beforeContent 是旧内容。这里不插 Read——上一行的 Write 成功即已刷新
    // 读取记录（specs/038 FR-002：自己的写入不阻塞自己）
    let updated = execute(
        "Write",
        &json!({ "file_path": "new.txt", "content": "world\n" }),
        &ctx,
    );
    let extra = updated.extra().expect("Write 应携带额外字段");
    assert_eq!(extra["beforeContent"], "hello\n");
}

// ==================== Grep / Glob ====================

/// AC-1：Read → 外部改写 → Edit 被拒，磁盘不变（spec FR-001）。
#[test]
fn guard_rejects_edit_after_external_change() {
    let (sandbox, ctx) = guard_setup("guard-edit-stale");
    sandbox.write_file("a.ts", "hello\n");
    assert!(!execute("Read", &json!({ "file_path": "a.ts" }), &ctx).is_error());

    // 外部进程改写（不是本会话的写入）
    sandbox.write_file("a.ts", "hello world\n");
    let outcome = execute(
        "Edit",
        &json!({ "file_path": "a.ts", "old_string": "hello", "new_string": "bye" }),
        &ctx,
    );
    assert!(outcome.is_error());
    let message = text(&outcome);
    assert!(
        message.starts_with("File has been modified since it was last read: a.ts"),
        "got {message}"
    );
    assert!(
        message.contains("Read the file again before editing it."),
        "got {message}"
    );
    // 磁盘保持不变
    assert_eq!(
        std::fs::read_to_string(sandbox.workspace.join("a.ts")).unwrap(),
        "hello world\n"
    );
}

/// AC-2：同一情形下 Write 覆盖同样被拒，磁盘不变（spec FR-001）。
#[test]
fn guard_rejects_write_after_external_change() {
    let (sandbox, ctx) = guard_setup("guard-write-stale");
    sandbox.write_file("a.ts", "hello\n");
    assert!(!execute("Read", &json!({ "file_path": "a.ts" }), &ctx).is_error());

    sandbox.write_file("a.ts", "external\n");
    let outcome = execute(
        "Write",
        &json!({ "file_path": "a.ts", "content": "mine\n" }),
        &ctx,
    );
    assert!(outcome.is_error());
    assert!(
        text(&outcome).starts_with("File has been modified since it was last read: a.ts"),
        "got {}",
        text(&outcome)
    );
    assert_eq!(
        std::fs::read_to_string(sandbox.workspace.join("a.ts")).unwrap(),
        "external\n"
    );
}

/// AC-3：重新 Read 之后 Edit / Write 恢复正常（spec FR-002）。
#[test]
fn guard_allows_edit_after_reread() {
    let (sandbox, ctx) = guard_setup("guard-reread");
    sandbox.write_file("a.ts", "hello\n");
    assert!(!execute("Read", &json!({ "file_path": "a.ts" }), &ctx).is_error());
    sandbox.write_file("a.ts", "hello world\n");
    assert!(execute(
        "Edit",
        &json!({ "file_path": "a.ts", "old_string": "hello", "new_string": "bye" }),
        &ctx
    )
    .is_error());

    // 重新读一次：记录刷新成磁盘当前内容
    assert!(!execute("Read", &json!({ "file_path": "a.ts" }), &ctx).is_error());
    let outcome = execute(
        "Edit",
        &json!({ "file_path": "a.ts", "old_string": "hello", "new_string": "bye" }),
        &ctx,
    );
    assert!(!outcome.is_error(), "got {}", text(&outcome));
    assert_eq!(
        std::fs::read_to_string(sandbox.workspace.join("a.ts")).unwrap(),
        "bye world\n"
    );
}

/// AC-4：本会话自己的写入刷新记录，连续两次 Edit 不需要插 Read（spec FR-002）。
#[test]
fn guard_allows_consecutive_edits_without_rereading() {
    let (sandbox, ctx) = guard_setup("guard-consecutive");
    sandbox.write_file("a.ts", "one\ntwo\n");
    assert!(!execute("Read", &json!({ "file_path": "a.ts" }), &ctx).is_error());

    let first = execute(
        "Edit",
        &json!({ "file_path": "a.ts", "old_string": "one", "new_string": "1" }),
        &ctx,
    );
    assert!(!first.is_error(), "got {}", text(&first));
    // 没有 Read，直接第二次 Edit：自己的写入已刷新记录
    let second = execute(
        "Edit",
        &json!({ "file_path": "a.ts", "old_string": "two", "new_string": "2" }),
        &ctx,
    );
    assert!(!second.is_error(), "got {}", text(&second));
    assert_eq!(
        std::fs::read_to_string(sandbox.workspace.join("a.ts")).unwrap(),
        "1\n2\n"
    );
}

/// AC-5：从未 Read 过的已存在文件，Edit 被拒并要求先 Read（spec FR-003）。
#[test]
fn guard_rejects_edit_of_never_read_file() {
    let (sandbox, ctx) = guard_setup("guard-never-read");
    sandbox.write_file("a.ts", "hello\n");
    let outcome = execute(
        "Edit",
        &json!({ "file_path": "a.ts", "old_string": "hello", "new_string": "bye" }),
        &ctx,
    );
    assert!(outcome.is_error());
    assert!(
        text(&outcome).starts_with("Please read the file before editing it: a.ts"),
        "got {}",
        text(&outcome)
    );
    assert_eq!(
        std::fs::read_to_string(sandbox.workspace.join("a.ts")).unwrap(),
        "hello\n"
    );
}

/// AC-6：从未 Read 过的文件，Write **新建**照常成功（spec FR-003）。
#[test]
fn guard_allows_write_of_never_read_new_file() {
    let (sandbox, ctx) = guard_setup("guard-create");
    let outcome = execute(
        "Write",
        &json!({ "file_path": "nested/new.ts", "content": "x\n" }),
        &ctx,
    );
    assert!(!outcome.is_error(), "got {}", text(&outcome));
    assert_eq!(
        std::fs::read_to_string(sandbox.workspace.join("nested/new.ts")).unwrap(),
        "x\n"
    );
}

/// AC-7：片段 Read 也建立**整份**文件指纹；文件未变时窗口内编辑成功，外部改动后
/// 即使改动落在窗口外也同样被拒（spec FR-001 / FR-003）。
#[test]
fn guard_partial_read_covers_the_whole_file() {
    let (sandbox, ctx) = guard_setup("guard-partial");
    let original = (1..=30).map(|n| format!("line {n}\n")).collect::<String>();
    sandbox.write_file("a.ts", &original);

    // 只读 10–20 行
    assert!(!execute(
        "Read",
        &json!({ "file_path": "a.ts", "offset": 10, "limit": 11 }),
        &ctx
    )
    .is_error());

    // 文件未变：命中窗口内的文本可以编辑
    let inside = execute(
        "Edit",
        &json!({ "file_path": "a.ts", "old_string": "line 15", "new_string": "LINE 15" }),
        &ctx,
    );
    assert!(!inside.is_error(), "got {}", text(&inside));

    // 重新读一次（上面那次 Edit 已刷新记录，这里显式读以对照外部改动）
    assert!(!execute("Read", &json!({ "file_path": "a.ts" }), &ctx).is_error());
    // 外部改动落在读取窗口之外（第 1 行）：整份指纹仍然发现内容变了
    let mut changed = std::fs::read_to_string(sandbox.workspace.join("a.ts")).unwrap();
    changed = changed.replace("line 1\n", "line ONE\n");
    sandbox.write_file("a.ts", &changed);
    let outside = execute(
        "Edit",
        &json!({ "file_path": "a.ts", "old_string": "line 2", "new_string": "LINE 2" }),
        &ctx,
    );
    assert!(outside.is_error(), "got {}", text(&outside));
    assert!(
        text(&outside).starts_with("File has been modified since it was last read: a.ts"),
        "got {}",
        text(&outside)
    );
}

/// 会话隔离：会话 A 读过，不代表会话 B 读过（spec FR-003 第 1 条）。
#[test]
fn guard_is_scoped_per_session() {
    let (sandbox, ctx_a) = guard_setup("guard-session-scope");
    sandbox.write_file("a.ts", "hello\n");
    let mut ctx_b = context(&sandbox);
    ctx_b.session_id = "s-other".to_string();
    assert!(!execute("Read", &json!({ "file_path": "a.ts" }), &ctx_a).is_error());

    assert_eq!(
        text(&execute(
            "Edit",
            &json!({ "file_path": "a.ts", "old_string": "hello", "new_string": "bye" }),
            &ctx_b
        )),
        crate::read_guard::missing_message(
            "a.ts",
            &sandbox.workspace.join("a.ts").to_string_lossy()
        )
    );
    // 会话 A 自己的记录仍然有效
    assert!(!execute(
        "Edit",
        &json!({ "file_path": "a.ts", "old_string": "hello", "new_string": "bye" }),
        &ctx_a
    )
    .is_error());
}
