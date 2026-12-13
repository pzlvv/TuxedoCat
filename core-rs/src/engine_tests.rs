//! `engine` 的单元测试夹具，以及「不归属任何单一主题」的少量用例。
//!
//! 按主题拆出的用例在兄弟模块里（`engine_message_tests.rs` / `engine_session_tests.rs` /
//! `engine_turn_tests.rs` / `engine_stream_tests.rs` / `engine_tool_result_tests.rs` /
//! `engine_context_reminder_tests.rs` / `engine_request_tests.rs` /
//! `engine_subagent_tests.rs` / `engine_command_tests.rs` /
//! `engine_runtime_mention_tests.rs` / `engine_cross_workspace_tests.rs` /
//! `engine_cancel_choice_tests.rs`），它们统一 `use super::tests::*` 取这里的夹具——
//! 夹具只有一份，不在各文件里各写一套。压缩的引擎级端到端用例另见
//! `compact_engine_tests.rs`。

use super::*;
use crate::test_support::{openai_text_sse, EngineHarness, FakeLlm, Sandbox};
use serde_json::json;
use std::sync::Arc;

/// 让 `resolve_provider` 指向假 LLM，并登记活动工作目录
pub(super) fn prepare(sandbox: &Sandbox, base_url: &str, agent_mode: &str) {
    sandbox.write_llm_settings(base_url, agent_mode);
    config::set_test_default_workspace(Some(sandbox.workspace.to_string_lossy().to_string()));
}

pub(super) fn submit(harness: &EngineHarness, session_id: &str, content: &str, uuid: &str) {
    harness.core.on_user_message(&json!({
        "sessionId": session_id,
        "content": content,
        "uuid": uuid,
        "workspacePath": null,
    }));
}

// ==================== 消息组装 ====================

pub(super) fn write_settings_with_features_max_turns(
    sandbox: &Sandbox,
    base_url: &str,
    agent_mode: &str,
    max_turns: u64,
) {
    sandbox.write_settings(json!({
        "defaultAgentMode": agent_mode,
        "features": { "maxTurns": max_turns },
        "llm": {
            "maxTokens": 4096,
            "activeProvider": "fake",
            "providers": {
                "fake": {
                    "baseURL": base_url,
                    "apiKey": "test-key",
                    "models": ["fake-model"],
                    "defaultModel": "fake-model",
                    "modelConfigs": { "fake-model": { "apiType": "OpenAI", "output": 4096 } }
                }
            }
        }
    }));
}

/// `streamEnd` 的 `(role, accumulated, 是否带 usage, streamId)`
pub(super) type StreamEndShape = (String, String, bool, String);

pub(super) fn stream_end_shapes(capture: &crate::test_support::Capture) -> Vec<StreamEndShape> {
    capture
        .events_of("streamEnd")
        .iter()
        .map(|event| {
            (
                event["data"]["role"].as_str().unwrap_or("").to_string(),
                event["data"]["accumulated"]
                    .as_str()
                    .unwrap_or("")
                    .to_string(),
                event["data"].get("usage").is_some(),
                event["data"]["streamId"].as_str().unwrap_or("").to_string(),
            )
        })
        .collect()
}

/// 断言「每个内容块结束各发一条 usage 缺省的 `streamEnd`，流结束再按角色各发一条
/// 带 usage 的」，且 `streamId` 为块级、同一块内一致、不同块不同。
pub(super) fn assert_block_granular_stream_ends(
    harness: &EngineHarness,
    thinking: &str,
    text: &str,
) {
    let shapes = stream_end_shapes(&harness.sink);
    let summary: Vec<(String, String, bool)> = shapes
        .iter()
        .map(|(role, accumulated, has_usage, _)| (role.clone(), accumulated.clone(), *has_usage))
        .collect();
    assert_eq!(
        summary,
        vec![
            ("thinking".to_string(), thinking.to_string(), false),
            ("assistant".to_string(), text.to_string(), false),
            ("thinking".to_string(), thinking.to_string(), true),
            ("assistant".to_string(), text.to_string(), true),
        ],
        "streamEnd 序列: {shapes:?}"
    );

    let (_, _, _, thinking_id) = &shapes[0];
    let (_, _, _, text_id) = &shapes[1];
    assert!(thinking_id.starts_with("blk_"), "got {thinking_id}");
    assert!(text_id.starts_with("blk_"), "got {text_id}");
    assert_ne!(thinking_id, text_id, "不同块必须用不同 streamId");
    assert_eq!(
        &shapes[2].3, thinking_id,
        "同一块的两条 streamEnd 共用 streamId"
    );
    assert_eq!(&shapes[3].3, text_id);

    // `streamMessage` 与对应块的 `streamEnd` 共用同一个块级 streamId
    let messages = harness.sink.events_of("streamMessage");
    let thinking_msg = messages
        .iter()
        .find(|event| event["data"]["role"] == "thinking")
        .expect("thinking streamMessage");
    let text_msg = messages
        .iter()
        .find(|event| event["data"]["role"] == "assistant")
        .expect("assistant streamMessage");
    assert_eq!(
        thinking_msg["data"]["streamId"].as_str().unwrap(),
        thinking_id
    );
    assert_eq!(text_msg["data"]["streamId"].as_str().unwrap(), text_id);
}

/// 一条 OpenAI SSE 里返回**多个** tool_call（并行工具调用）。
pub(super) fn openai_multi_tool_sse(calls: &[(&str, &str, &str)]) -> String {
    let mut out = String::new();
    for (index, (id, name, arguments)) in calls.iter().enumerate() {
        out.push_str(&format!(
            "data: {}\n\n",
            json!({ "choices": [{ "delta": { "tool_calls": [
                { "index": index, "id": id, "function": { "name": name, "arguments": arguments } }
            ] } }] })
        ));
    }
    out.push_str(&format!(
        "data: {}\n\n",
        json!({ "choices": [{ "delta": {}, "finish_reason": "tool_calls" }] })
    ));
    out.push_str("data: [DONE]\n\n");
    out
}

/// 构造一条带 usage 的 assistant 消息
pub(super) fn assistant_with_usage(input: u64, output: Value) -> Value {
    json!({
        "type": "assistant",
        "message": {
            "role": "assistant",
            "content": [{ "type": "text", "text": "ok" }],
            "usage": { "input_tokens": input, "output_tokens": output },
        },
        "uuid": "a-usage",
        "timestamp": 1,
    })
}

/// 构造一条「本轮刚产出」的 assistant 消息
pub(super) fn assistant_reply(blocks: Value, stop_reason: &str) -> Value {
    json!({
        "type": "assistant",
        "message": { "role": "assistant", "content": blocks, "stop_reason": stop_reason },
        "uuid": "a-1",
        "timestamp": 1,
    })
}

/// 跑一轮并返回第一次 LLM 请求的正文
pub(super) fn capture_first_request_body(sandbox: &Sandbox, settings: Value) -> Value {
    let bodies: Arc<std::sync::Mutex<Vec<Value>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
    let captured = Arc::clone(&bodies);
    let llm = FakeLlm::start(move |_index, body| {
        captured.lock().unwrap().push(body.clone());
        openai_text_sse(&["收到"])
    });
    let mut settings = settings;
    settings["llm"]["providers"]["fake"]["baseURL"] = json!(llm.base_url);
    sandbox.write_settings(settings);
    config::set_test_default_workspace(Some(sandbox.workspace.to_string_lossy().to_string()));

    let harness = EngineHarness::allow_all();
    submit(&harness, "s1", "你好", "u-1");
    assert!(
        harness.wait_query_end(),
        "轮次未结束: {:?}",
        harness.sink.event_types()
    );
    let captured = bodies.lock().unwrap();
    captured.first().cloned().expect("应当发出一次 LLM 请求")
}

pub(super) fn settings_with_model_config(model_config: Value) -> Value {
    json!({
        "defaultAgentMode": "auto",
        "llm": {
            "maxTokens": 4096,
            "activeProvider": "fake",
            "providers": {
                "fake": {
                    "baseURL": "",
                    "apiKey": "test-key",
                    "models": ["fake-model"],
                    "defaultModel": "fake-model",
                    "modelConfigs": { "fake-model": model_config }
                }
            }
        }
    })
}

/// 启动假 LLM 并捕获每次请求体。
pub(super) fn capture_requests(sandbox: &Sandbox) -> (Arc<std::sync::Mutex<Vec<Value>>>, FakeLlm) {
    let bodies: Arc<std::sync::Mutex<Vec<Value>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
    let captured = Arc::clone(&bodies);
    let llm = FakeLlm::start(move |_index, body| {
        captured.lock().unwrap().push(body.clone());
        openai_text_sse(&["收到"])
    });
    let mut settings = settings_with_model_config(
        json!({ "apiType": "OpenAI", "output": 4096, "context": 1024 * 1024 }),
    );
    settings["llm"]["providers"]["fake"]["baseURL"] = json!(llm.base_url);
    sandbox.write_settings(settings);
    config::set_test_default_workspace(Some(sandbox.workspace.to_string_lossy().to_string()));
    (bodies, llm)
}

pub(super) fn tool_names(body: &Value) -> Vec<String> {
    body["tools"]
        .as_array()
        .map(|tools| {
            tools
                .iter()
                .filter_map(|tool| tool["function"]["name"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// 直建 `create_sub_agent` 用例的槽位配对：acquire 的正规入口在 Agent 工具调用内，
/// 绕过工具直建时收尾的 `release_slot` 按「配对破坏即 panic」契约找不到在握槽位，
/// worker 以无名线程 panic 告警——测试里显式配对，语义与工具路径一致。
pub(super) fn acquire_slot_for_test(creator: &str) {
    assert!(
        crate::subagent::acquire_slot(creator, &std::sync::atomic::AtomicBool::new(false)),
        "无取消标记的 acquire 不应失败"
    );
}

/// 子代理请求的判据：首条 system 消息带 `## Communication` 段
pub(super) fn is_sub_agent_request(body: &Value) -> bool {
    body["messages"]
        .as_array()
        .and_then(|messages| messages.first())
        .and_then(|message| message.get("content"))
        .and_then(Value::as_str)
        .map(|text| text.contains("## Communication"))
        .unwrap_or(false)
}

/// 父会话是否已经拿到过 Agent 的工具结果（结果文案里带 "Sub-agent created"）
pub(super) fn parent_saw_agent_tool_use(body: &Value) -> bool {
    body["messages"]
        .as_array()
        .map(|messages| {
            messages.iter().any(|message| {
                message
                    .get("content")
                    .and_then(Value::as_str)
                    .map(|text| text.contains("Sub-agent created with ID: sub_"))
                    .unwrap_or(false)
            })
        })
        .unwrap_or(false)
}

pub(super) fn has_reply_tool_use(message: &Value) -> bool {
    message
        .get("message")
        .and_then(|inner| inner.get("content"))
        .and_then(Value::as_array)
        .map(|blocks| {
            blocks.iter().any(|block| {
                block.get("type").and_then(Value::as_str) == Some("tool_use")
                    && block.get("name").and_then(Value::as_str) == Some("Reply")
            })
        })
        .unwrap_or(false)
}

/// 统计快照序列里 `waiting` 为真的推送条数（只算目标会话）
pub(super) fn waiting_snapshots(harness: &EngineHarness, session_id: &str) -> usize {
    harness
        .sink
        .events_of("sessionRuntimeChanged")
        .iter()
        .filter(|event| {
            event["states"]
                .as_array()
                .map(|states| {
                    states
                        .iter()
                        .any(|state| state["sessionId"] == session_id && state["waiting"] == true)
                })
                .unwrap_or(false)
        })
        .count()
}

/// 取消回报的判据：`origin='agent'` 且正文含 `canceled`（落盘文本为英文常量）。
pub(super) fn is_cancel_notice(message: &Value) -> bool {
    message.get("origin").and_then(Value::as_str) == Some("agent")
        && message
            .get("message")
            .and_then(|inner| inner.get("content"))
            .and_then(Value::as_str)
            .map(|text| text.contains("canceled"))
            .unwrap_or(false)
}

/// 会话状态快照（避免跨断言持锁：断言失败时会话锁不会被毒化，Harness 收尾才跑得完）。
pub(super) struct CancelNoticeSnapshot {
    pub(super) cancel: bool,
    pub(super) running: bool,
    pub(super) queued: usize,
    pub(super) notices: Vec<Value>,
}

pub(super) fn cancel_notice_snapshot(core: &Arc<Core>, session_id: &str) -> CancelNoticeSnapshot {
    let state = core.session(session_id);
    let state = state.lock().unwrap();
    CancelNoticeSnapshot {
        cancel: state.cancel.load(Ordering::Relaxed),
        running: state.running,
        queued: state.agent_messages.len(),
        notices: state
            .messages
            .iter()
            .filter(|message| is_cancel_notice(message))
            .cloned()
            .collect(),
    }
}
