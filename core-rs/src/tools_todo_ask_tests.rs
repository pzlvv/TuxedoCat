//! TodoWrite 与 AskUserQuestion 工具
//!
//! 夹具（`context` / `text` / `decode_hex` 等）在 `tools_tests.rs`，这里只装用例。

use super::tests::*;
use super::*;
use crate::test_support::Sandbox;
use serde_json::json;

#[test]
fn todo_write_renders_the_checklist() {
    let sandbox = Sandbox::new("tools-todo");
    let outcome = execute(
        "TodoWrite",
        &json!({ "todos": [
            { "content": "已完成", "status": "completed" },
            { "content": "进行中", "status": "in_progress" },
            { "content": "待办", "status": "pending" },
            { "content": "未知状态" }
        ] }),
        &context(&sandbox),
    );
    assert!(!outcome.is_error(), "got {}", text(&outcome));
    assert_eq!(
        text(&outcome),
        "Todos have been modified successfully. Ensure that you continue to use the todo list to track your progress. Please proceed with the current tasks if applicable\n\n\
         Current todo list: 4 items (1 completed, 1 in progress, 2 pending)\n\n\
         Tasks:\n\n1. [x] 已完成\n2. [~] 进行中\n3. [ ] 待办\n4. [ ] 未知状态"
    );
}

#[test]
fn todo_write_validates_items() {
    let sandbox = Sandbox::new("tools-todo-validate");
    let ctx = context(&sandbox);
    let empty_content = execute("TodoWrite", &json!({ "todos": [{ "content": "" }] }), &ctx);
    assert!(empty_content.is_error());
    assert!(text(&empty_content).contains("Content cannot be empty"));

    // 缺 status 的条目合法：运行期补 'pending'（与 tool_input 校验的默认值同口径）
    let missing_status = execute("TodoWrite", &json!({ "todos": [{ "content": "a" }] }), &ctx);
    assert!(!missing_status.is_error());
}

#[test]
fn todo_write_clears_on_empty_or_non_array_input() {
    let sandbox = Sandbox::new("tools-todo-clear");
    let ctx = context(&sandbox);
    let empty_header = "Todos have been modified successfully. Ensure that you continue to use the todo list to track your progress. Please proceed with the current tasks if applicable";
    assert_eq!(
        text(&execute("TodoWrite", &json!({ "todos": [] }), &ctx)),
        format!(
            "{empty_header}\n\nCurrent todo list: 0 items (0 completed, 0 in progress, 0 pending)"
        )
    );
    assert_eq!(
        text(&execute("TodoWrite", &json!({}), &ctx)),
        format!(
            "{empty_header}\n\nCurrent todo list: 0 items (0 completed, 0 in progress, 0 pending)"
        )
    );
    let unparseable = execute("TodoWrite", &json!({ "todos": "nope" }), &ctx);
    assert!(unparseable.is_error());
    assert_eq!(
        text(&unparseable),
        "todos is required and must be an array, but received an unparseable string"
    );
}

#[test]
fn todo_write_updates_the_session_table() {
    let sandbox = Sandbox::new("tools-todo-table");
    let ctx = ToolContext {
        session_id: "session-table".to_string(),
        tool_use_id: None,
        pause: None,
        cwd: sandbox.workspace.to_string_lossy().to_string(),
        on_progress: None,
        cancel: None,
        user_choice: None,
        background: None,
        subagent: None,
        transfer: None,
        remote_bash: None,
        work_view: crate::tools::WorkViewState::Workspace,
    };
    let outcome = execute(
        "TodoWrite",
        &json!({ "todos": [
            { "content": "已完成", "status": "completed" },
            { "content": "进行中", "status": "in_progress" }
        ] }),
        &ctx,
    );
    assert!(!outcome.is_error(), "got {}", text(&outcome));
    // 表是唯一持有者：写进去的就是这次调用的清单（顺序 / 状态都保留）
    let stored = crate::tools::session_todos("session-table").expect("表里应有该会话");
    assert_eq!(
        stored,
        json!([
            { "content": "已完成", "status": "completed" },
            { "content": "进行中", "status": "in_progress" }
        ])
    );
    // 同一份清单随工具结果带回给 engine（推送 `todosChanged` 用）
    assert_eq!(outcome.todos(), Some(&stored));
    crate::tools::clear_session_todos("session-table");
}

#[test]
fn todo_write_empty_list_clears_the_table() {
    let sandbox = Sandbox::new("tools-todo-empty");
    let ctx = ToolContext {
        session_id: "session-empty".to_string(),
        tool_use_id: None,
        pause: None,
        cwd: sandbox.workspace.to_string_lossy().to_string(),
        on_progress: None,
        cancel: None,
        user_choice: None,
        background: None,
        subagent: None,
        transfer: None,
        remote_bash: None,
        work_view: crate::tools::WorkViewState::Workspace,
    };
    execute(
        "TodoWrite",
        &json!({ "todos": [{ "content": "a", "status": "pending" }] }),
        &ctx,
    );
    execute("TodoWrite", &json!({ "todos": [] }), &ctx);
    assert_eq!(
        crate::tools::session_todos("session-empty"),
        Some(json!([])),
        "空清单是合法状态（清空），不是「表里没有」"
    );
    crate::tools::clear_session_todos("session-empty");
}

#[test]
fn todo_write_failure_keeps_the_previous_table() {
    let sandbox = Sandbox::new("tools-todo-fail");
    let ctx = ToolContext {
        session_id: "session-fail".to_string(),
        tool_use_id: None,
        pause: None,
        cwd: sandbox.workspace.to_string_lossy().to_string(),
        on_progress: None,
        cancel: None,
        user_choice: None,
        background: None,
        subagent: None,
        transfer: None,
        remote_bash: None,
        work_view: crate::tools::WorkViewState::Workspace,
    };
    execute(
        "TodoWrite",
        &json!({ "todos": [{ "content": "保留", "status": "pending" }] }),
        &ctx,
    );
    let failed = execute("TodoWrite", &json!({ "todos": [{ "content": "" }] }), &ctx);
    assert!(failed.is_error());
    // 失败不写表：清单仍是上一次成功调用的内容，也不推送 todos
    assert_eq!(
        crate::tools::session_todos("session-fail"),
        Some(json!([{ "content": "保留", "status": "pending" }]))
    );
    assert!(failed.todos().is_none());
    crate::tools::clear_session_todos("session-fail");
}

// ==================== TodoWrite 重建（会话文件） ====================

#[test]
fn todo_rebuild_picks_last_successful_write() {
    let sandbox = Sandbox::new("tools-todo-rebuild-last");
    seed_conversation(
        &sandbox,
        "rb-last",
        vec![
            todo_tool_use("t1", json!([{ "content": "旧清单", "status": "pending" }])),
            todo_tool_result("t1", 0),
            todo_tool_use(
                "t2",
                json!([
                    { "content": "新清单 A", "status": "completed" },
                    { "content": "新清单 B", "status": "in_progress" }
                ]),
            ),
            todo_tool_result("t2", 0),
        ],
    );
    let rebuilt = crate::tools::ensure_session_todos("rb-last");
    assert_eq!(
        rebuilt,
        json!([
            { "content": "新清单 A", "status": "completed" },
            { "content": "新清单 B", "status": "in_progress" }
        ])
    );
    crate::tools::clear_session_todos("rb-last");
}

#[test]
fn todo_rebuild_skips_failed_call_and_keeps_earlier_success() {
    let sandbox = Sandbox::new("tools-todo-rebuild-fail");
    seed_conversation(
        &sandbox,
        "rb-fail",
        vec![
            todo_tool_use(
                "t1",
                json!([{ "content": "成功的那次", "status": "pending" }]),
            ),
            todo_tool_result("t1", 0),
            todo_tool_use(
                "t2",
                json!([{ "content": "失败的那次", "status": "pending" }]),
            ),
            todo_tool_result("t2", -1),
        ],
    );
    assert_eq!(
        crate::tools::ensure_session_todos("rb-fail"),
        json!([{ "content": "成功的那次", "status": "pending" }])
    );
    crate::tools::clear_session_todos("rb-fail");
}

#[test]
fn todo_rebuild_parses_double_encoded_todos() {
    let sandbox = Sandbox::new("tools-todo-rebuild-encoded");
    // 字段级 double-encode：todos 是 JSON 字符串（与工具侧容错同口径）
    let encoded = serde_json::to_string(&json!([
        { "content": "编码过的", "status": "completed" }
    ]))
    .unwrap();
    seed_conversation(
        &sandbox,
        "rb-encoded",
        vec![
            todo_tool_use("t1", Value::String(encoded)),
            todo_tool_result("t1", 0),
        ],
    );
    assert_eq!(
        crate::tools::ensure_session_todos("rb-encoded"),
        json!([{ "content": "编码过的", "status": "completed" }])
    );
    crate::tools::clear_session_todos("rb-encoded");
}

#[test]
fn todo_rebuild_returns_empty_when_file_missing() {
    let _sandbox = Sandbox::new("tools-todo-rebuild-missing");
    assert_eq!(crate::tools::ensure_session_todos("rb-missing"), json!([]));
    // 空清单也会写表：后续索取不再重复读盘
    assert_eq!(crate::tools::session_todos("rb-missing"), Some(json!([])));
    crate::tools::clear_session_todos("rb-missing");
}

// ==================== AskUserQuestion ====================

#[test]
fn ask_user_question_requires_a_non_empty_question() {
    assert_eq!(
        validate_input(
            "AskUserQuestion",
            &json!({ "questions": [{ "id": "q", "question": "" }] }),
            ".",
        ),
        Some("Question cannot be empty".to_string())
    );
    assert_eq!(
        validate_input(
            "AskUserQuestion",
            &json!({ "questions": [{ "id": "q", "question": "   " }] }),
            ".",
        ),
        Some("Question cannot be empty".to_string())
    );
    assert_eq!(
        validate_input(
            "AskUserQuestion",
            &json!({ "questions": [{ "id": "q", "question": "ok" }] }),
            ".",
        ),
        None
    );
    assert_eq!(
        validate_input(
            "AskUserQuestion",
            &json!({ "questions": [{ "id": " ", "question": "ok" }] }),
            ".",
        ),
        Some("Question id cannot be empty".to_string())
    );
}

#[test]
fn ask_user_question_reports_an_error_without_a_callback() {
    let sandbox = Sandbox::new("tools-ask-nocb");
    let outcome = execute(
        "AskUserQuestion",
        &json!({ "questions": [{ "id": "q", "question": "hi" }] }),
        &context(&sandbox),
    );
    assert!(outcome.is_error());
    assert_eq!(text(&outcome), "Failed to request user choice");
}

#[test]
fn ask_user_question_cancel_marks_the_session_cancel_and_returns_canceled() {
    let sandbox = Sandbox::new("tools-ask-canceled");
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let cancel_flag = std::sync::Arc::clone(&cancel);
    let ctx = ToolContext {
        session_id: "s-ask-canceled".to_string(),
        tool_use_id: None,
        pause: None,
        cwd: sandbox.workspace.to_string_lossy().to_string(),
        on_progress: None,
        cancel: Some(cancel),
        user_choice: Some(std::sync::Arc::new(move |_options: &Value| {
            Err(crate::engine::UserChoiceFailure::Canceled)
        })),
        background: None,
        subagent: None,
        transfer: None,
        remote_bash: None,
        work_view: crate::tools::WorkViewState::Workspace,
    };
    let outcome = execute(
        "AskUserQuestion",
        &json!({ "questions": [{ "id": "q", "question": "hi" }] }),
        &ctx,
    );
    assert!(
        matches!(outcome, ToolOutcome::Canceled(_)),
        "取消应产出 Canceled 而不是答案：{}",
        text(&outcome)
    );
    assert!(
        cancel_flag.load(std::sync::atomic::Ordering::Relaxed),
        "取消必须置会话取消标记，轮次才能按中断收尾"
    );
    assert_eq!(text(&outcome), "Command was interrupted");
}

#[test]
fn ask_user_question_returns_the_answers_payload() {
    let sandbox = Sandbox::new("tools-ask-choice");
    let ctx = ask_context(
        &sandbox,
        json!({ "answers": [{ "id": "q", "selected": ["否"], "custom": null }] }),
    );
    let outcome = execute(
        "AskUserQuestion",
        &json!({
            "questions": [{
                "id": "q",
                "question": "继续吗？",
                "options": [{ "label": "是" }, { "label": "否" }]
            }]
        }),
        &ctx,
    );
    assert!(!outcome.is_error(), "got {}", text(&outcome));
    assert_eq!(
        text(&outcome),
        "{\"answers\":[{\"id\":\"q\",\"selected\":[\"否\"],\"custom\":null}]}"
    );
}

#[test]
fn ask_user_question_keeps_the_custom_reply() {
    let sandbox = Sandbox::new("tools-ask-free");
    let ctx = ask_context(
        &sandbox,
        json!({ "answers": [{ "id": "q", "selected": [], "custom": "hello" }] }),
    );
    let outcome = execute(
        "AskUserQuestion",
        &json!({ "questions": [{ "id": "q", "question": "q" }] }),
        &ctx,
    );
    assert_eq!(
        text(&outcome),
        "{\"answers\":[{\"id\":\"q\",\"selected\":[],\"custom\":\"hello\"}]}"
    );
}

#[test]
fn ask_user_question_sends_question_payload() {
    let sandbox = Sandbox::new("tools-ask-options");
    let captured: std::sync::Arc<std::sync::Mutex<Option<Value>>> =
        std::sync::Arc::new(std::sync::Mutex::new(None));
    let sink = std::sync::Arc::clone(&captured);
    let ctx = ToolContext {
        session_id: "s-ask-options".to_string(),
        tool_use_id: None,
        pause: None,
        cwd: sandbox.workspace.to_string_lossy().to_string(),
        on_progress: None,
        cancel: None,
        user_choice: Some(std::sync::Arc::new(move |options: &Value| {
            *sink.lock().unwrap() = Some(options.clone());
            Ok(json!({ "answers": [] }))
        })),
        background: None,
        subagent: None,
        transfer: None,
        remote_bash: None,
        work_view: crate::tools::WorkViewState::Workspace,
    };
    execute(
        "AskUserQuestion",
        &json!({
            "questions": [{
                "id": "q",
                "question": "选哪个？",
                "header": "选择",
                "options": [{ "label": "A", "description": "第一" }, { "label": "B" }],
                "multi_select": true
            }]
        }),
        &ctx,
    );
    let options = captured.lock().unwrap().clone().expect("captured options");
    assert_eq!(options["kind"], "question");
    assert_eq!(options["toolName"], "AskUserQuestion");
    assert_eq!(
        options["questions"],
        json!([{
            "id": "q",
            "question": "选哪个？",
            "header": "选择",
            "options": [
                { "label": "A", "description": "第一" },
                { "label": "B", "description": null }
            ],
            "multi_select": true
        }])
    );
}

// ==================== ripgrep 产物解析 ====================
