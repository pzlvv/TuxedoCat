//! 流式与协议差异：Anthropic 轮次、stream end usage 与粒度、排队消息冲刷
//!
//! 夹具（`prepare` / `submit` / `assistant_reply` 等）在 `engine_tests.rs`，这里只装用例。

use super::tests::*;
use super::*;
use crate::test_support::{
    anthropic_sse, openai_text_sse, openai_tool_sse, EngineHarness, FakeLlm, Sandbox,
};
use serde_json::json;
use std::sync::Arc;

#[test]
fn anthropic_provider_runs_the_same_turn() {
    let sandbox = Sandbox::new("engine-anthropic");
    let llm = FakeLlm::start(|index, _| {
        if index == 0 {
            anthropic_sse(
                "想一想",
                "",
                Some((
                    "toolu_1",
                    "Bash",
                    r#"{"command":"echo anthropic", "description": "test command"}"#,
                )),
            )
        } else {
            anthropic_sse("", "完成", None)
        }
    });
    sandbox.write_settings(json!({
        "defaultAgentMode": "auto",
        "llm": {
            "activeProvider": "fake",
            "providers": {
                "fake": {
                    "baseURL": llm.base_url,
                    "apiKey": "k",
                    "defaultModel": "m",
                    "modelConfigs": { "m": { "apiType": "Anthropic" } }
                }
            }
        }
    }));
    config::set_test_default_workspace(Some(sandbox.workspace.to_string_lossy().to_string()));

    let harness = EngineHarness::allow_all();
    submit(&harness, "s1", "跑一下", "u-1");
    assert!(harness.wait_query_end());

    assert_eq!(
        harness.sink.event_of("toolResult").unwrap()["status"],
        "success"
    );
    let thinking = harness
        .sink
        .events_of("streamMessage")
        .into_iter()
        .find(|event| event["data"]["role"] == "thinking")
        .expect("thinking stream");
    assert_eq!(thinking["data"]["accumulated"], "想一想");

    // 取带 usage 的那条（`block_stop` 那条 usage 缺省）
    let stream_end = harness
        .sink
        .events_of("streamEnd")
        .into_iter()
        .find(|event| event["data"]["role"] == "assistant" && event["data"].get("usage").is_some())
        .expect("assistant streamEnd");
    assert_eq!(stream_end["data"]["accumulated"], "完成");
    // input = message_start 的 input_tokens + 两个 cache 计数（5 + 3 + 2），
    assert_eq!(stream_end["data"]["usage"]["input_tokens"], 10);
    assert_eq!(stream_end["data"]["usage"]["output_tokens"], 7);
}

#[test]
fn anthropic_start_signature_is_persisted_in_thinking_block() {
    // `content_block_start` 里的初始 signature 与后续
    // `signature_delta` 都要进落盘 assistant 的 thinking block（初始值 + 增量），
    // 否则「思考 + 工具调用」的第二轮请求会因历史 thinking 缺 signature 被拒。
    let sandbox = Sandbox::new("engine-anthropic-start-signature");
    let sse = concat!(
        "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":1,\"output_tokens\":0}}}\n\n",
        "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"thinking\",\"thinking\":\"\",\"signature\":\"sig-start\"}}\n\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"想一想\"}}\n\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"signature_delta\",\"signature\":\"-delta\"}}\n\n",
        "data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":2},\"delta\":{\"stop_reason\":\"end_turn\"}}\n\n",
    )
    .to_string();
    let llm = FakeLlm::fixed(sse);
    sandbox.write_settings(json!({
        "defaultAgentMode": "auto",
        "llm": {
            "activeProvider": "fake",
            "providers": {
                "fake": {
                    "baseURL": llm.base_url,
                    "apiKey": "k",
                    "defaultModel": "m",
                    "modelConfigs": { "m": { "apiType": "Anthropic" } }
                }
            }
        }
    }));
    config::set_test_default_workspace(Some(sandbox.workspace.to_string_lossy().to_string()));

    let harness = EngineHarness::allow_all();
    submit(&harness, "s1", "跑一下", "u-1");
    assert!(
        harness.wait_query_end(),
        "轮次未结束: {:?}",
        harness.sink.event_types()
    );

    let workspace = sandbox.workspace.to_string_lossy().to_string();
    let messages = history::load_messages("s1", &workspace);
    let assistant = messages
        .iter()
        .find(|message| message["type"] == "assistant")
        .expect("assistant message");
    let thinking = assistant["message"]["content"]
        .as_array()
        .expect("content array")
        .iter()
        .find(|block| block["type"] == "thinking")
        .expect("thinking block");
    assert_eq!(thinking["thinking"], "想一想");
    assert_eq!(
        thinking["signature"], "sig-start-delta",
        "初始 signature + 增量都要保留"
    );
}

#[test]
fn anthropic_content_block_start_input_is_persisted_without_delta() {
    // `content_block_start` 自带完整 input、且没有
    // `input_json_delta` 时，tool_use 的 input 就是这一帧给出的对象。
    let sandbox = Sandbox::new("engine-anthropic-start-input");
    let llm = FakeLlm::start(|index, _| {
        if index == 0 {
            concat!(
                "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":1,\"output_tokens\":0}}}\n\n",
                "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_1\",\"name\":\"Bash\",\"input\":{\"command\":\"echo start-input\",\"description\":\"test command\"}}}\n\n",
                "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
                "data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":2},\"delta\":{\"stop_reason\":\"tool_use\"}}\n\n",
            )
            .to_string()
        } else {
            anthropic_sse("", "完成", None)
        }
    });
    sandbox.write_settings(json!({
        "defaultAgentMode": "auto",
        "llm": {
            "activeProvider": "fake",
            "providers": {
                "fake": {
                    "baseURL": llm.base_url,
                    "apiKey": "k",
                    "defaultModel": "m",
                    "modelConfigs": { "m": { "apiType": "Anthropic" } }
                }
            }
        }
    }));
    config::set_test_default_workspace(Some(sandbox.workspace.to_string_lossy().to_string()));

    let harness = EngineHarness::allow_all();
    submit(&harness, "s1", "跑一下", "u-1");
    assert!(
        harness.wait_query_end(),
        "轮次未结束: {:?}",
        harness.sink.event_types()
    );
    assert_eq!(
        harness.sink.event_of("toolResult").unwrap()["status"],
        "success"
    );

    let workspace = sandbox.workspace.to_string_lossy().to_string();
    let messages = history::load_messages("s1", &workspace);
    let tool_use = messages
        .iter()
        .filter(|message| message["type"] == "assistant")
        .flat_map(|message| {
            message["message"]["content"]
                .as_array()
                .cloned()
                .unwrap_or_default()
        })
        .find(|block| block["type"] == "tool_use")
        .expect("tool_use block");
    assert_eq!(
        tool_use["input"],
        json!({ "command": "echo start-input", "description": "test command" })
    );
}

#[test]
fn stream_end_usage_carries_cache_keys_even_without_details() {
    // OpenAI 侧 usage 恒带 cache 两键（缺省 0），
    // `streamEnd` 事件的 usage 不能省略它们（WebView 读同一份字段集合）。
    let sandbox = Sandbox::new("engine-usage-cache-keys");
    let llm = FakeLlm::fixed(crate::test_support::openai_thinking_sse("想", "答"));
    prepare(&sandbox, &llm.base_url, "auto");

    let harness = EngineHarness::allow_all();
    submit(&harness, "s1", "跑一下", "u-1");
    assert!(
        harness.wait_query_end(),
        "轮次未结束: {:?}",
        harness.sink.event_types()
    );

    // 块级收尾：`block_stop` 那条 usage 缺省，带 usage 的是 `message_delta` 那条
    let stream_end = harness
        .sink
        .events_of("streamEnd")
        .into_iter()
        .find(|event| event["data"]["role"] == "assistant" && event["data"].get("usage").is_some())
        .expect("assistant streamEnd");
    assert_eq!(stream_end["data"]["accumulated"], "答");
    let usage = &stream_end["data"]["usage"];
    assert_eq!(usage["input_tokens"], 11);
    assert_eq!(usage["output_tokens"], 22);
    assert_eq!(usage["cache_read_input_tokens"], 0);
    assert_eq!(usage["cache_creation_input_tokens"], 0);
    assert!(usage.get("reasoning_tokens").is_none(), "got {usage}");
}

#[test]
fn anthropic_stream_end_granularity() {
    // Anthropic 的 `content_block_stop` 发一条 usage 缺省的
    // `streamEnd`，`message_delta` 再发一条带 usage 的；`streamId` 为块级。
    let sandbox = Sandbox::new("engine-anthropic-block-granularity");
    let llm = FakeLlm::fixed(crate::test_support::anthropic_sse("想一想", "完成", None));
    sandbox.write_llm_settings_with_api_type(&llm.base_url, "auto", "Anthropic");
    config::set_test_default_workspace(Some(sandbox.workspace.to_string_lossy().to_string()));

    let harness = EngineHarness::allow_all();
    submit(&harness, "s1", "跑一下", "u-1");
    assert!(
        harness.wait_query_end(),
        "轮次未结束: {:?}",
        harness.sink.event_types()
    );

    assert_block_granular_stream_ends(&harness, "想一想", "完成");
}

#[test]
fn openai_stream_end_granularity() {
    // Chat Completions 没有显式块边界，适配器按角色切换合成 block_start / block_stop；
    // 引擎侧的 `streamEnd` 粒度与 Anthropic 路径一致。
    let sandbox = Sandbox::new("engine-openai-block-granularity");
    let llm = FakeLlm::fixed(crate::test_support::openai_thinking_sse("想", "答"));
    prepare(&sandbox, &llm.base_url, "auto");

    let harness = EngineHarness::allow_all();
    submit(&harness, "s1", "跑一下", "u-1");
    assert!(
        harness.wait_query_end(),
        "轮次未结束: {:?}",
        harness.sink.event_types()
    );

    assert_block_granular_stream_ends(&harness, "想", "答");
}

#[test]
fn pure_tool_use_turn_emits_one_usage_carrying_stream_end() {
    // 纯 tool_use 轮次：没有 thinking / text，仍要补一条 `accumulated` 为空、
    // 带 usage 的 assistant `streamEnd`（`streamId` 回退到轮次级 `msg_*`）。
    let sandbox = Sandbox::new("engine-pure-tool-use-stream-end");
    // 第一轮纯 tool_use，第二轮给文本收尾（否则假 LLM 会无限重复工具调用）
    let llm = FakeLlm::start(|index, _| {
        if index == 0 {
            crate::test_support::anthropic_sse(
                "",
                "",
                Some((
                    "toolu_1",
                    "Bash",
                    r#"{"command":"echo hi", "description": "test command"}"#,
                )),
            )
        } else {
            crate::test_support::anthropic_sse("", "完成", None)
        }
    });
    sandbox.write_llm_settings_with_api_type(&llm.base_url, "auto", "Anthropic");
    config::set_test_default_workspace(Some(sandbox.workspace.to_string_lossy().to_string()));

    let harness = EngineHarness::allow_all();
    submit(&harness, "s1", "跑一下", "u-1");
    assert!(
        harness.wait_query_end(),
        "轮次未结束: {:?}",
        harness.sink.event_types()
    );

    // 第一轮（纯 tool_use）只有一条 streamEnd；第二轮给文本收尾，另有自己的事件
    let shapes = stream_end_shapes(&harness.sink);
    let (role, accumulated, has_usage, stream_id) = &shapes[0];
    assert_eq!(role, "assistant");
    assert!(
        accumulated.is_empty(),
        "纯 tool_use 轮次的 accumulated 为空"
    );
    assert!(has_usage, "纯 tool_use 轮次的 streamEnd 必须带 usage");
    assert!(stream_id.starts_with("msg_"), "got {stream_id}");
}

#[test]
fn queued_message_is_flushed_before_the_next_llm_round() {
    // 多轮工具调用期间到达的用户消息，必须在**下一次 LLM 请求前**进入上下文
    // 而不是等整轮结束再单独起一轮。这里让假 LLM 在处理第一轮请求时就提交第二条消息。
    let sandbox = Sandbox::new("engine-queue");
    let bodies = Arc::new(Mutex::new(Vec::<Value>::new()));
    let captured = Arc::clone(&bodies);
    let slot: Arc<Mutex<Option<Arc<Core>>>> = Arc::new(Mutex::new(None));
    let submitter = Arc::clone(&slot);
    let llm = FakeLlm::start(move |index, body| {
        captured.lock().unwrap().push(body.clone());
        if index == 0 {
            if let Some(core) = submitter.lock().unwrap().as_ref() {
                core.on_user_message(&json!({
                    "sessionId": "s1",
                    "content": "第二条",
                    "uuid": "u-2",
                    "workspacePath": null,
                }));
            }
            openai_tool_sse(
                "call_1",
                "Bash",
                r#"{"command":"echo hi", "description": "test command"}"#,
            )
        } else {
            openai_text_sse(&["收到"])
        }
    });
    prepare(&sandbox, &llm.base_url, "auto");

    let harness = EngineHarness::allow_all();
    *slot.lock().unwrap() = Some(Arc::clone(&harness.core));
    submit(&harness, "s1", "第一条", "u-1");

    assert!(
        harness.wait_for(
            |sink| sink.events_of("queryEnd").len() >= 1,
            std::time::Duration::from_secs(30),
        ),
        "轮次应当跑完: {:?}",
        harness.sink.event_types()
    );

    let requests = bodies.lock().unwrap();
    assert_eq!(
        requests.len(),
        2,
        "排队消息应并入第一轮的第二次请求，而不是另起一轮"
    );
    let second = requests[1]["messages"].as_array().unwrap();
    let queued_index = second
        .iter()
        .position(|message| message["role"] == "user" && message["content"] == "第二条")
        .unwrap_or_else(|| panic!("第二次请求缺少排队消息: {second:?}"));
    // 排队消息在 tool_result 之后（下一次请求的末尾）
    assert!(
        second
            .iter()
            .take(queued_index)
            .any(|message| message["role"] == "tool"),
        "排队消息应排在 tool_result 之后: {second:?}"
    );
    drop(requests);

    // 落盘顺序：用户 → assistant(tool_use) → tool_result → 排队用户 → assistant
    let workspace = sandbox.workspace.to_string_lossy().to_string();
    let messages = history::load_messages("s1", &workspace);
    assert_eq!(messages[0]["uuid"], "u-1");
    assert_eq!(messages[1]["type"], "assistant");
    assert_eq!(messages[2]["type"], "user");
    assert_eq!(messages[3]["uuid"], "u-2");
    assert_eq!(messages[4]["type"], "assistant");
}

#[test]
fn agent_reply_is_flushed_before_the_next_llm_round() {
    // 子代理 Reply（UI 上的 From 消息）与用户消息同一口径：多轮工具调用期间到达的
    // 自动消息必须在**下一次 LLM 请求前**进入上下文，
    // 而不是等整轮结束再单独起一轮。
    let sandbox = Sandbox::new("engine-agent-queue");
    let bodies = Arc::new(Mutex::new(Vec::<Value>::new()));
    let captured = Arc::clone(&bodies);
    let slot: Arc<Mutex<Option<Arc<Core>>>> = Arc::new(Mutex::new(None));
    let submitter = Arc::clone(&slot);
    let llm = FakeLlm::start(move |index, body| {
        captured.lock().unwrap().push(body.clone());
        if index == 0 {
            if let Some(core) = submitter.lock().unwrap().as_ref() {
                core.enqueue_agent_message("s1", "子代理回复", "agent", "sub-1");
            }
            openai_tool_sse(
                "call_1",
                "Bash",
                r#"{"command":"echo hi", "description": "test command"}"#,
            )
        } else {
            openai_text_sse(&["收到"])
        }
    });
    prepare(&sandbox, &llm.base_url, "auto");

    let harness = EngineHarness::allow_all();
    *slot.lock().unwrap() = Some(Arc::clone(&harness.core));
    submit(&harness, "s1", "第一条", "u-1");

    assert!(
        harness.wait_for(
            |sink| sink.events_of("queryEnd").len() >= 1,
            std::time::Duration::from_secs(30),
        ),
        "轮次应当跑完: {:?}",
        harness.sink.event_types()
    );

    let requests = bodies.lock().unwrap();
    assert_eq!(
        requests.len(),
        2,
        "自动消息应并入第一轮的第二次请求，而不是另起一轮"
    );
    let second = requests[1]["messages"].as_array().unwrap();
    let agent_index = second
        .iter()
        .position(|message| message["role"] == "user" && message["content"] == "子代理回复")
        .unwrap_or_else(|| panic!("第二次请求缺少子代理回复: {second:?}"));
    // 自动消息在 tool_result 之后（下一次请求的末尾）
    assert!(
        second
            .iter()
            .take(agent_index)
            .any(|message| message["role"] == "tool"),
        "子代理回复应排在 tool_result 之后: {second:?}"
    );
    drop(requests);

    // 落盘顺序：用户 → assistant(tool_use) → tool_result → 子代理回复 → assistant
    let workspace = sandbox.workspace.to_string_lossy().to_string();
    let messages = history::load_messages("s1", &workspace);
    assert_eq!(messages[0]["uuid"], "u-1");
    assert_eq!(messages[1]["type"], "assistant");
    assert_eq!(messages[2]["type"], "user");
    assert_eq!(messages[3]["origin"], "agent");
    assert_eq!(messages[4]["type"], "assistant");
}

#[test]
fn queued_user_message_merges_with_agent_replies_in_one_round() {
    // 用户消息与自动消息同时排队时并入同一轮（对齐 `consumeQueuedOnce` 的
    // 「Agent + 用户合并」分支）：自动消息先追加、用户消息放末尾。
    let sandbox = Sandbox::new("engine-queue-merge");
    let bodies = Arc::new(Mutex::new(Vec::<Value>::new()));
    let captured = Arc::clone(&bodies);
    let slot: Arc<Mutex<Option<Arc<Core>>>> = Arc::new(Mutex::new(None));
    let submitter = Arc::clone(&slot);
    let llm = FakeLlm::start(move |index, body| {
        captured.lock().unwrap().push(body.clone());
        if index == 0 {
            if let Some(core) = submitter.lock().unwrap().as_ref() {
                core.enqueue_agent_message("s1", "子代理回复", "agent", "sub-1");
                core.on_user_message(&json!({
                    "sessionId": "s1",
                    "content": "第二条",
                    "uuid": "u-2",
                    "workspacePath": null,
                }));
            }
            openai_tool_sse(
                "call_1",
                "Bash",
                r#"{"command":"echo hi", "description": "test command"}"#,
            )
        } else {
            openai_text_sse(&["收到"])
        }
    });
    prepare(&sandbox, &llm.base_url, "auto");

    let harness = EngineHarness::allow_all();
    *slot.lock().unwrap() = Some(Arc::clone(&harness.core));
    submit(&harness, "s1", "第一条", "u-1");

    assert!(
        harness.wait_for(
            |sink| sink.events_of("queryEnd").len() >= 1,
            std::time::Duration::from_secs(30),
        ),
        "轮次应当跑完: {:?}",
        harness.sink.event_types()
    );

    let requests = bodies.lock().unwrap();
    assert_eq!(
        requests.len(),
        2,
        "两条排队消息应并入同一轮，而不是各自起一轮"
    );
    let second = requests[1]["messages"].as_array().unwrap();
    // 两条都是 user 角色、且相邻，请求组装时被 `merge_consecutive_same_role` 合并成
    // 一条 user 消息：自动消息在前、用户消息在末尾。
    let merged = second
        .iter()
        .filter_map(|message| message["content"].as_str())
        .find(|content| content.contains("子代理回复") && content.contains("第二条"))
        .unwrap_or_else(|| panic!("第二次请求缺少合并后的排队消息: {second:?}"));
    assert!(
        merged.find("子代理回复") < merged.find("第二条"),
        "自动消息应排在排队用户消息之前: {merged}"
    );
    drop(requests);

    // 落盘顺序：用户 → assistant(tool_use) → tool_result → 子代理回复 → 排队用户 → assistant
    let workspace = sandbox.workspace.to_string_lossy().to_string();
    let messages = history::load_messages("s1", &workspace);
    assert_eq!(messages[3]["origin"], "agent");
    assert_eq!(messages[4]["uuid"], "u-2");
}

#[test]
fn message_submitted_after_a_turn_starts_a_new_turn() {
    let sandbox = Sandbox::new("engine-queue-sequential");
    let llm = FakeLlm::fixed(openai_text_sse(&["收到"]));
    prepare(&sandbox, &llm.base_url, "auto");

    let harness = EngineHarness::allow_all();
    submit(&harness, "s1", "第一条", "u-1");
    assert!(harness.wait_query_end());
    submit(&harness, "s1", "第二条", "u-2");
    assert!(
        harness.wait_for(
            |sink| sink.events_of("queryEnd").len() == 2,
            std::time::Duration::from_secs(30)
        ),
        "两条消息都应当各自跑完一轮: {:?}",
        harness.sink.event_types()
    );

    let workspace = sandbox.workspace.to_string_lossy().to_string();
    let messages = history::load_messages("s1", &workspace);
    assert_eq!(messages[0]["uuid"], "u-1");
    assert_eq!(messages[1]["message"]["content"][0]["text"], "收到");
    assert_eq!(messages[2]["uuid"], "u-2");
    assert_eq!(messages[3]["message"]["content"][0]["text"], "收到");
}

#[test]
fn user_message_carries_the_workspace_path() {
    let sandbox = Sandbox::new("engine-workspace-path");
    let llm = FakeLlm::fixed(openai_text_sse(&["好"]));
    sandbox.write_llm_settings(&llm.base_url, "auto");
    let workspace = sandbox.workspace.to_string_lossy().to_string();

    let harness = EngineHarness::allow_all();
    harness.core.on_user_message(&json!({
        "sessionId": "s1",
        "content": "hi",
        "uuid": "u-1",
        "workspacePath": format!("{workspace}/"),
    }));
    assert!(harness.wait_query_end());

    // 尾部分隔符被归一化，且会话状态记住了工作目录
    assert_eq!(
        config::session_workspace("s1").as_deref(),
        Some(workspace.as_str())
    );
    assert_eq!(
        harness
            .core
            .session("s1")
            .lock()
            .unwrap()
            .project
            .as_deref(),
        Some(workspace.as_str())
    );
}

#[test]
fn abort_marks_the_session_for_cancellation() {
    let _sandbox = Sandbox::new("engine-abort");
    let harness = EngineHarness::allow_all();
    let state = harness.core.session("s1");
    assert!(!state.lock().unwrap().cancel.load(Ordering::Relaxed));

    // 完全空闲：按钮为灰，abort 是空操作（只兜住渲染到点击之间的竞态）
    harness.core.on_abort("s1");
    assert!(!state.lock().unwrap().cancel.load(Ordering::Relaxed));

    // 前台在跑：第一阶段置 cancel（对齐 `QueryEngine.interruptForeground`）
    state.lock().unwrap().running = true;
    harness.core.on_abort("s1");
    assert!(state.lock().unwrap().cancel.load(Ordering::Relaxed));

    // 不存在的会话是空操作
    harness.core.on_abort("ghost");
}
