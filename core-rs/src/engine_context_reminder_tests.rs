//! 上下文用量与提醒：token 估算、pending reminder、后台与截断提醒
//!
//! 夹具（`prepare` / `submit` / `assistant_reply` 等）在 `engine_tests.rs`，这里只装用例。

use super::tests::*;
use super::*;
use crate::test_support::{openai_text_sse, EngineHarness, FakeLlm, Sandbox};
use serde_json::json;
use std::sync::Arc;

/// 两侧共用 `core-rs/fixtures/jsValue.json`：TS 侧 `jsValueParity.test.ts`
/// 断言 `parseDataUrl` / `String()` 产出该表，这里断言 `split_data_url` / `js_string`
/// 产出同结果。
#[test]
fn js_value_parity_tests() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/jsValue.json");
    let raw = std::fs::read_to_string(&path)
        .unwrap_or_else(|err| panic!("读取 {} 失败: {err}", path.display()));
    let fixture: Value = serde_json::from_str(&raw).expect("对照表不是合法 JSON");

    let data_urls = fixture["dataUrls"].as_array().expect("dataUrls 不是数组");
    assert!(!data_urls.is_empty(), "dataUrls 为空");
    for case in data_urls {
        let input = case["input"].as_str().unwrap_or("");
        let (media_type, data) = split_data_url(input);
        assert_eq!(
            media_type,
            case["mediaType"].as_str().unwrap_or(""),
            "mediaType 不一致：{input}"
        );
        assert_eq!(
            data,
            case["data"].as_str().unwrap_or(""),
            "data 不一致：{input}"
        );
    }

    let stringify = fixture["stringify"].as_array().expect("stringify 不是数组");
    assert!(!stringify.is_empty(), "stringify 为空");
    for case in stringify {
        let actual = crate::util::js_string(&case["input"]);
        assert_eq!(
            actual,
            case["expected"].as_str().unwrap_or(""),
            "String({}) 不一致",
            case["input"]
        );
    }
}

// ==================== max output 预留（对齐 getAvailableOutputTokens） ====================

#[test]
fn available_output_tokens_matches_the_formula() {
    const WINDOW: u64 = 1_000_000;
    const OUTPUT: u64 = 384 * 1024;

    // 上下文很空：输出预算取配置值
    assert_eq!(available_output_tokens(WINDOW, OUTPUT, 0), OUTPUT as u32);
    // 上下文占用 90%：只剩窗口的 10%
    assert_eq!(available_output_tokens(WINDOW, OUTPUT, WINDOW - 1000), 1000);
    // 输出上限小于剩余空间时取输出上限
    assert_eq!(available_output_tokens(WINDOW, 50, 0), 50);
    // 已超出窗口：至少留 1 个 token（对齐 `Math.max(1, ...)`）
    assert_eq!(available_output_tokens(WINDOW, OUTPUT, WINDOW + 5_000), 1);
    assert_eq!(available_output_tokens(0, OUTPUT, 0), 1);
}

#[test]
fn exact_context_tokens_prefers_the_last_assistant_usage() {
    let sandbox = Sandbox::new("engine-exact-tokens");
    let state = Arc::new(Mutex::new(SessionState::new("auto".to_string(), None)));

    // 没有任何消息、meta.json 也不存在 → None
    assert_eq!(
        exact_context_tokens(&state, "s1", &sandbox.workspace.to_string_lossy()),
        None
    );

    {
        let mut state = state.lock().unwrap();
        state.messages.push(assistant_with_usage(1000, json!(200)));
        // 没有 usage 的 assistant / 非 assistant 消息不参与
        state.messages.push(json!({
            "type": "assistant",
            "message": { "role": "assistant", "content": [] },
            "uuid": "a-2",
        }));
        state
            .messages
            .push(json!({ "type": "user", "message": { "role": "user", "content": "hi" } }));
    }
    assert_eq!(
        exact_context_tokens(&state, "s1", &sandbox.workspace.to_string_lossy()),
        Some(1200)
    );

    // input_tokens 为 0 的消息被跳过（对齐 `usage?.input_tokens > 0`）
    {
        let mut state = state.lock().unwrap();
        state.messages.push(assistant_with_usage(0, json!(7)));
        state.messages.push(assistant_with_usage(3000, json!(500)));
    }
    assert_eq!(
        exact_context_tokens(&state, "s1", &sandbox.workspace.to_string_lossy()),
        Some(3500)
    );
}

#[test]
fn exact_context_tokens_falls_back_to_metadata_total_context_tokens() {
    let sandbox = Sandbox::new("engine-exact-tokens-meta");
    let project = sandbox.workspace.to_string_lossy().to_string();
    let state = Arc::new(Mutex::new(SessionState::new("auto".to_string(), None)));

    // 只有 meta.json 记录了上下文占用时用它兜底
    history::create_conversation(
        "s1",
        &project,
        json!({ "sessionId": "s1", "project": project }),
    )
    .expect("create conversation");
    history::update_context(
        "s1",
        &project,
        &[json!({ "key": "totalContextTokens", "value": 4321 })],
    )
    .expect("write metadata");
    assert_eq!(exact_context_tokens(&state, "s1", &project), Some(4321));

    // meta.json 的 0 视为「不可信」，不参与
    history::update_context(
        "s1",
        &project,
        &[json!({ "key": "totalContextTokens", "value": 0 })],
    )
    .expect("write metadata");
    assert_eq!(exact_context_tokens(&state, "s1", &project), None);

    // 内存里有 usage 时优先于 meta.json
    history::update_context(
        "s1",
        &project,
        &[json!({ "key": "totalContextTokens", "value": 999 })],
    )
    .expect("write metadata");
    state
        .lock()
        .unwrap()
        .messages
        .push(assistant_with_usage(10, json!(5)));
    assert_eq!(exact_context_tokens(&state, "s1", &project), Some(15));
}

// ==================== 下一轮上下文占用估算（存量取 usage，增量才估算） ====================

#[test]
fn estimate_next_context_tokens_counts_stock_from_usage_and_estimates_only_the_tail() {
    let sandbox = Sandbox::new("engine-estimate-next-tokens");
    let project = sandbox.workspace.to_string_lossy().to_string();
    let state = Arc::new(Mutex::new(SessionState::new("auto".to_string(), None)));

    {
        let mut state = state.lock().unwrap();
        // 存量：超长文本 + 锚点 usage（1_000 + 200）。若实现重复估算存量，结果会被
        // 这 30_000 字符的文本估算（约 1 万 token）主导而暴露。
        state.messages.push(json!({
            "type": "user",
            "message": { "role": "user", "content": "x".repeat(30_000) },
        }));
        state.messages.push(assistant_with_usage(1_000, json!(200)));
        // 增量：锚点之后的无 usage assistant、tool_result、压缩边界标记（不进请求）
        // 与新用户消息
        state.messages.push(json!({
            "type": "assistant",
            "message": { "role": "assistant", "content": [] },
            "uuid": "a-no-usage",
        }));
        state.messages.push(json!({
            "type": "user",
            "message": { "role": "user", "content": [
                { "type": "tool_result", "tool_use_id": "t1", "content": "done" },
            ] },
        }));
        state.messages.push(json!({
            "type": "system",
            "subtype": "compact_boundary",
            "content": "[Auto compaction boundary]",
        }));
        state.messages.push(json!({
            "type": "user",
            "message": { "role": "user", "content": "hi" },
        }));
    }

    // 期望值 = 锚点 usage + 锚点之后消息的 LLM 形态估算。system prompt / tools 已含在
    // 存量的 `input_tokens` 里，传非空值验证不被重复计入。
    let expected_tail = {
        let messages = state.lock().unwrap().messages.clone();
        let tail = build_llm_messages_from(&messages[2..]);
        util::estimate_request_tokens(Some(&Value::Array(tail)), "", None)
    };
    assert_eq!(
        estimate_next_context_tokens(
            &state,
            "s1",
            &project,
            "SUPER LONG SYSTEM PROMPT",
            Some(&json!([{ "name": "Bash" }]))
        ),
        1_200 + expected_tail
    );

    // 反向验证：整体估算远大于增量口径——存量确实没有被重复估算
    let full = {
        let messages = state.lock().unwrap().messages.clone();
        util::estimate_request_tokens(
            Some(&Value::Array(build_llm_messages_from(&messages))),
            "",
            None,
        )
    };
    assert!(
        full > 1_200 + expected_tail,
        "整体估算 {full} 应大于增量口径合计",
    );
}

#[test]
fn estimate_next_context_tokens_falls_back_to_full_estimate_without_usage_anchor() {
    let sandbox = Sandbox::new("engine-estimate-next-tokens-fallback");
    let project = sandbox.workspace.to_string_lossy().to_string();
    let state = Arc::new(Mutex::new(SessionState::new("auto".to_string(), None)));

    // 无任何消息：整体估算空请求
    assert_eq!(
        estimate_next_context_tokens(&state, "s1", &project, "abc", None),
        util::estimate_request_tokens(Some(&json!([])), "abc", None)
    );

    // 有消息但都没有 usage：整体估算全部消息
    state.lock().unwrap().messages.push(json!({
        "type": "user",
        "message": { "role": "user", "content": "hello" },
    }));
    // 压缩后 usage 被清成 null（`clear_message_usage`）：不构成锚点，仍走整体估算
    {
        let mut state = state.lock().unwrap();
        let mut assistant = assistant_with_usage(0, json!(0));
        assistant["message"]["usage"] = json!(null);
        state.messages.push(assistant);
    }
    let expected = {
        let messages = state.lock().unwrap().messages.clone();
        util::estimate_request_tokens(
            Some(&Value::Array(build_llm_messages_from(&messages))),
            "abc",
            None,
        )
    };
    assert_eq!(
        estimate_next_context_tokens(&state, "s1", &project, "abc", None),
        expected
    );

    // meta.json 兜底更大时取 max（旧口径保持）
    history::create_conversation(
        "s1",
        &project,
        json!({ "sessionId": "s1", "project": project }),
    )
    .expect("create conversation");
    history::update_context(
        "s1",
        &project,
        &[json!({ "key": "totalContextTokens", "value": 999_999 })],
    )
    .expect("write metadata");
    assert_eq!(
        estimate_next_context_tokens(&state, "s1", &project, "abc", None),
        999_999
    );
}

// ==================== pendingReminder（对齐 QueryEngine 的收尾提醒） ====================

#[test]
fn pending_reminder_covers_stop_reason_colon_and_skips_tool_use() {
    // stop_reason 非 end_turn → 「回复未完成」提醒
    let state = Arc::new(Mutex::new(SessionState::new("auto".to_string(), None)));
    state.lock().unwrap().messages.push(assistant_reply(
        json!([{ "type": "text", "text": "被截断" }]),
        "max_tokens",
    ));
    update_pending_reminder(&state, 0);
    let reminder = state.lock().unwrap().pending_reminder.clone().unwrap();
    // 逐字对齐 `QueryEngine.runQuery` 的 pendingReminder 文案
    assert_eq!(
        reminder,
        "<reminder>Your previous response stopped (stop_reason: max_tokens), and did not \
         complete fully. Please continue from where you left off, including any incomplete tool \
         calls or text.</reminder>"
    );

    // end_turn + 正文以半角冒号结尾 → 「像是要调用工具却没调用」提醒
    let state = Arc::new(Mutex::new(SessionState::new("auto".to_string(), None)));
    state.lock().unwrap().messages.push(assistant_reply(
        json!([{ "type": "text", "text": "让我先读一下：" }]),
        "end_turn",
    ));
    update_pending_reminder(&state, 0);
    let reminder = state.lock().unwrap().pending_reminder.clone().unwrap();
    assert_eq!(
        reminder,
        "<reminder>You ended your response with a colon (\":\" or \"：\"), which suggests you \
         intended to continue with a tool call, but didn't actually invoke any tool. Please think \
         about what tool you need to call next and make the appropriate tool call to complete the \
         user's request.</reminder>"
    );

    // 全角冒号同样命中
    let state = Arc::new(Mutex::new(SessionState::new("auto".to_string(), None)));
    state.lock().unwrap().messages.push(assistant_reply(
        json!([{ "type": "text", "text": "先看看：" }]),
        "end_turn",
    ));
    update_pending_reminder(&state, 0);
    assert!(state.lock().unwrap().pending_reminder.is_some());

    // end_turn + 无冒号 → 不注入
    let state = Arc::new(Mutex::new(SessionState::new("auto".to_string(), None)));
    state.lock().unwrap().messages.push(assistant_reply(
        json!([{ "type": "text", "text": "完成了。" }]),
        "end_turn",
    ));
    update_pending_reminder(&state, 0);
    assert!(state.lock().unwrap().pending_reminder.is_none());

    // 带 tool_use → 不注入（工具轮次由查询循环继续，不靠 reminder）
    let state = Arc::new(Mutex::new(SessionState::new("auto".to_string(), None)));
    state.lock().unwrap().messages.push(assistant_reply(
        json!([
            { "type": "text", "text": "先读文件：" },
            { "type": "tool_use", "id": "call_1", "name": "Read", "input": {} }
        ]),
        "end_turn",
    ));
    update_pending_reminder(&state, 0);
    assert!(state.lock().unwrap().pending_reminder.is_none());

    // 用户中断 → 不注入
    let state = Arc::new(Mutex::new(SessionState::new("auto".to_string(), None)));
    state.lock().unwrap().messages.push(assistant_reply(
        json!([{ "type": "text", "text": "让我读一下：" }]),
        "end_turn",
    ));
    state.lock().unwrap().cancel.store(true, Ordering::Relaxed);
    update_pending_reminder(&state, 0);
    assert!(state.lock().unwrap().pending_reminder.is_none());

    // 只看本轮新增的消息：messages_before_query 之前的历史 assistant 不参与判定
    let state = Arc::new(Mutex::new(SessionState::new("auto".to_string(), None)));
    state.lock().unwrap().messages.push(assistant_reply(
        json!([{ "type": "text", "text": "上一轮：" }]),
        "end_turn",
    ));
    update_pending_reminder(&state, 1);
    assert!(state.lock().unwrap().pending_reminder.is_none());
}

#[test]
fn assistant_reply_ending_with_a_colon_triggers_a_silent_reminder_follow_up() {
    let sandbox = Sandbox::new("engine-reminder-colon");
    let bodies = Arc::new(Mutex::new(Vec::<Value>::new()));
    let captured = Arc::clone(&bodies);
    let llm = FakeLlm::start(move |index, body| {
        captured.lock().unwrap().push(body.clone());
        if index == 0 {
            openai_text_sse(&["让我先读一下这个文件："])
        } else {
            openai_text_sse(&["读完了"])
        }
    });
    prepare(&sandbox, &llm.base_url, "auto");

    let harness = EngineHarness::allow_all();
    submit(&harness, "s1", "看看", "u-1");
    assert!(
        harness.wait_for(
            |_| bodies.lock().unwrap().len() >= 2,
            Duration::from_secs(30),
        ),
        "以冒号结尾的回复应当触发 reminder 的第二轮 LLM 调用"
    );

    let bodies = bodies.lock().unwrap();
    let second = bodies[1]["messages"].as_array().unwrap();
    let reminder = second
        .iter()
        .find(|message| {
            message["role"] == "user"
                && message["content"]
                    .as_str()
                    .map(|text| text.contains("ended your response with a colon"))
                    .unwrap_or(false)
        })
        .unwrap_or_else(|| panic!("第二轮请求缺少 reminder: {second:?}"));
    // reminder 是 silent 系统自动消息，正文以 `<reminder>` 开头
    assert!(
        reminder["content"]
            .as_str()
            .unwrap()
            .starts_with("<reminder>"),
        "got {reminder}"
    );
    // 原始用户消息仍在上下文里（reminder 是另一条 user 消息，不是替换）
    assert!(
        second
            .iter()
            .any(|message| message["role"] == "user" && message["content"] == "看看"),
        "原始用户消息不应被 reminder 顶掉: {second:?}"
    );
    // reminder 落盘：
    // 它是一条 silent / origin=agent 的 user 消息，
    // UI 不展示，但会写进 jsonl 并计入 messageCount。
    assert!(
        harness.wait_for(
            |sink| !sink.events_of("queryEnd").is_empty(),
            Duration::from_secs(30),
        ),
        "reminder 轮次也应当跑完: {:?}",
        harness.sink.event_types()
    );
    // `queryBegin` / `queryEnd` 是消费循环级：reminder 追问与首个用户消息同属一次
    // consumer（同一次消费会继续消费 pendingReminder），
    // 只应有一对，不能按 LLM 轮次各发一对。
    assert_eq!(
        harness.sink.events_of("queryBegin").len(),
        1,
        "reminder 追问不应另起一次 consumer: {:?}",
        harness.sink.event_types()
    );
    assert_eq!(
        harness.sink.events_of("queryEnd").len(),
        1,
        "reminder 追问不应多发 queryEnd: {:?}",
        harness.sink.event_types()
    );
    let dir = sandbox.conversation_dir(&sandbox.workspace.to_string_lossy());
    let text = std::fs::read_to_string(dir.join("s1.jsonl")).unwrap();
    assert!(
        text.contains("ended your response with a colon"),
        "reminder 应当落盘: {text}"
    );
    let messages = history::load_messages("s1", &sandbox.workspace.to_string_lossy());
    let reminder_record = messages
        .iter()
        .find(|message| {
            message
                .get("message")
                .and_then(|inner| inner.get("content"))
                .and_then(Value::as_str)
                .map(|text| text.starts_with("<reminder>"))
                .unwrap_or(false)
        })
        .unwrap_or_else(|| panic!("jsonl 缺少 reminder 消息: {messages:?}"));
    assert_eq!(reminder_record["silent"], json!(true));
    assert_eq!(reminder_record["origin"], json!("agent"));
    // messageCount = 首条用户消息 + assistant + reminder + assistant
    let metadata = history::load_metadata("s1", &sandbox.workspace.to_string_lossy()).unwrap();
    assert_eq!(metadata["messageCount"], json!(4));
}

/// 后台任务提醒投递：同一 tick 多个任务到点时**追加**而不是覆盖。
///
#[test]
fn background_reminder_appends_to_pending_reminder() {
    let harness = EngineHarness::allow_all();
    let state = harness.core.session("s-rem");
    // 假装消费循环在跑：投递只入队，不 spawn 消费者线程（避免真跑 LLM）
    state.lock().unwrap().running = true;

    harness.core.deliver_background_reminder("s-rem", "A");
    harness.core.deliver_background_reminder("s-rem", "B");

    let pending = state.lock().unwrap().pending_reminder.clone();
    assert_eq!(pending.as_deref(), Some("A\n\nB"));
    // 投递即「由 reminder 拉起的一轮」：消费循环收尾不再补兜底提醒。
    assert!(state.lock().unwrap().reminder_driven_run);
}

/// 查询结束兜底提醒的门槛：
/// 非 sleep 的刚注册任务不进列表；含 `sleep` 的刚注册即兜底一次，登记
/// `fallback_reminded` + 刷新 `last_accessed_ms` 后不再命中。
#[test]
fn fallback_reminder_gate() {
    // 用沙箱取进程级串行锁：本用例直接读全局任务注册表，不能被并行的
    // `reset_for_test()` 清掉。
    let sandbox = Sandbox::new("engine-fallback-reminder-gate");
    crate::bash_task::reset_for_test();
    let harness = EngineHarness::allow_all();
    let state = harness.core.session("s-fb");

    crate::bash_task::register_running("bg-plain", "Watcher", "build --watch", "s-fb", 111, None);
    crate::bash_task::register_running("bg-sleep", "Sleep", "sleep 600", "s-fb", 222, None);

    {
        let mut guard = state.lock().unwrap();
        let text = background_reminder("s-fb", &mut guard).expect("sleep 豁免应兜底");
        assert!(text.contains("bg-sleep"), "got {text}");
        assert!(
            !text.contains("bg-plain"),
            "非 sleep 刚注册不该进列表: {text}"
        );
    }
    {
        let mut guard = state.lock().unwrap();
        assert!(
            background_reminder("s-fb", &mut guard).is_none(),
            "登记已兜底 + 上次访问刷新后不该再兜底"
        );
    }

    crate::bash_task::abort_tasks_for_session("s-fb");
    crate::bash_task::reset_for_test();
    // `sandbox` 与 `harness` 在函数末尾按声明逆序析构（harness 先、sandbox 后），
    // 串行锁在全部清理完成后才释放。
    drop(sandbox);
}

#[test]
fn truncated_stop_reason_triggers_a_reminder_follow_up() {
    let sandbox = Sandbox::new("engine-reminder-stop-reason");
    let bodies = Arc::new(Mutex::new(Vec::<Value>::new()));
    let captured = Arc::clone(&bodies);
    let llm = FakeLlm::start(move |index, body| {
        captured.lock().unwrap().push(body.clone());
        if index == 0 {
            // finish_reason=length → 内部 stop_reason=max_tokens
            let mut out = String::new();
            out.push_str(&format!(
                "data: {}\n\n",
                json!({ "choices": [{ "delta": { "content": "被截断" }, "finish_reason": "length" }] })
            ));
            out.push_str("data: [DONE]\n\n");
            out
        } else {
            openai_text_sse(&["补齐了"])
        }
    });
    prepare(&sandbox, &llm.base_url, "auto");

    let harness = EngineHarness::allow_all();
    submit(&harness, "s1", "写一段", "u-1");
    assert!(
        harness.wait_for(
            |_| bodies.lock().unwrap().len() >= 2,
            Duration::from_secs(30),
        ),
        "stop_reason=max_tokens 应当触发 reminder 的第二轮 LLM 调用"
    );
    let bodies = bodies.lock().unwrap();
    let second = bodies[1]["messages"].as_array().unwrap();
    assert!(
        second.iter().any(|message| {
            message["content"]
                .as_str()
                .map(|text| text.contains("stop_reason: max_tokens"))
                .unwrap_or(false)
        }),
        "第二轮请求缺少 stop_reason reminder: {second:?}"
    );
}

#[test]
fn fallback_reminder_for_remote_task_names_target_without_pid_or_kill() {
    let sandbox = Sandbox::new("engine-fallback-remote");
    let harness = EngineHarness::allow_all();
    let state = harness.core.session("s-fb-remote");
    crate::bash_task::register_remote_task(
        "bg-remote-sleep",
        "Remote sleep",
        "sleep 600",
        "s-fb-remote",
        "HOST:/b",
        Arc::new(|| {}),
        None,
    )
    .expect("register remote task");

    let text = {
        let mut guard = state.lock().unwrap();
        background_reminder("s-fb-remote", &mut guard).expect("sleep 豁免应兜底远程任务")
    };
    assert!(
        text.contains("- bg-remote-sleep (workspace HOST:/b): Remote sleep — `sleep 600`"),
        "{text}"
    );
    assert!(!text.contains("(pid"), "{text}");
    assert!(!text.contains("kill:"), "{text}");
    assert!(
        text.contains("stop it by aborting the session or closing the conversation"),
        "{text}"
    );

    crate::bash_task::abort_tasks_for_session("s-fb-remote");
    crate::bash_task::reset_for_test();
    drop(sandbox);
}
