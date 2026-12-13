//! 请求组装与运行时事件：meta.json、max_tokens 夹取、提示词与工具表、会话配置、快照顺序、入参修复对照
//!
//! 夹具（`prepare` / `submit` / `assistant_reply` 等）在 `engine_tests.rs`，这里只装用例。

use super::tests::*;
use super::*;
use crate::test_support::{openai_text_sse, EngineHarness, FakeLlm, Sandbox};
use serde_json::json;
use std::sync::Arc;

#[test]
fn first_message_creates_meta_json_with_the_session_model_only_when_chosen() {
    // 新会话的 meta.json
    // 只在会话运行时已有模型身份（engine.modelRefOverride）时才写 `model` / `provider`，
    // 否则不写该键（也不能写 `null`），让宿主回退到活动 provider 的默认模型。
    let sandbox = Sandbox::new("engine-meta-model");
    let llm = FakeLlm::fixed(openai_text_sse(&["好的"]));
    sandbox.write_settings(json!({
        "defaultAgentMode": "auto",
        "llm": {
            "maxTokens": 4096,
            "activeProvider": "fake",
            "providers": {
                "fake": {
                    "baseURL": llm.base_url,
                    "apiKey": "test-key",
                    "models": ["fake-model", "other-model"],
                    "defaultModel": "fake-model",
                    "modelConfigs": {
                        "fake-model": { "apiType": "OpenAI", "output": 4096 },
                        "other-model": { "apiType": "OpenAI", "output": 4096 }
                    }
                }
            }
        }
    }));
    let workspace = sandbox.workspace.to_string_lossy().to_string();
    config::set_test_default_workspace(Some(workspace.clone()));

    // 未选模型：meta.json 不写 model / provider
    let harness = EngineHarness::allow_all();
    submit(&harness, "s1", "你好", "u-1");
    assert!(harness.wait_query_end());
    let metadata = history::load_metadata("s1", &workspace).unwrap();
    assert_eq!(metadata["title"], "你好");
    assert!(
        !metadata.as_object().unwrap().contains_key("model"),
        "未选模型不应写 model 键: {metadata}"
    );
    assert!(
        !metadata.as_object().unwrap().contains_key("provider"),
        "未选模型不应写 provider 键: {metadata}"
    );

    // 首条消息前已选模型：meta.json 记录会话级 model + provider（不是 settings 默认值）
    let harness = EngineHarness::allow_all();
    harness.core.on_session_config_changed(
        "s2",
        &json!({ "key": "model", "value": { "provider": "fake", "model": "other-model" } }),
    );
    submit(&harness, "s2", "你好", "u-2");
    assert!(harness.wait_query_end());
    let metadata = history::load_metadata("s2", &workspace).unwrap();
    assert_eq!(metadata["model"], "other-model");
    assert_eq!(metadata["provider"], "fake");
}

// ==================== 上下文余量钳制（对齐 Query.ts 的 getAvailableOutputTokens） ====================

#[test]
fn request_max_tokens_is_clamped_by_the_context_window() {
    // 上下文窗口压到 1000：system prompt 已远超窗口，剩余空间为负 → 可用输出取下限 1
    let sandbox = Sandbox::new("engine-max-tokens-clamp");
    let body = capture_first_request_body(
        &sandbox,
        settings_with_model_config(json!({ "apiType": "OpenAI", "output": 4096, "context": 1000 })),
    );
    assert_eq!(
        body["max_tokens"], 1,
        "超出上下文窗口时应把 max_tokens 钳到下限 1，实际 {}",
        body["max_tokens"]
    );
}

#[test]
fn request_max_tokens_keeps_configured_value_within_the_window() {
    // 默认 1M 上下文窗口下，4096 的配置值原样发出
    let sandbox = Sandbox::new("engine-max-tokens-keep");
    let body = capture_first_request_body(
        &sandbox,
        settings_with_model_config(
            json!({ "apiType": "OpenAI", "output": 4096, "context": 1024 * 1024 }),
        ),
    );
    assert_eq!(body["max_tokens"], 4096);
}

// ==================== 提示词组装（单一形态） ====================

/// 提示词组装只有一种形态：核心原则 + 工具说明 + 环境，工具清单不被裁剪。
#[test]
fn prompt_and_tool_list_are_never_trimmed_by_a_preset() {
    let sandbox = Sandbox::new("engine-prompt-full");
    let (bodies, _llm) = capture_requests(&sandbox);
    let harness = EngineHarness::allow_all();
    submit(&harness, "s1", "你好", "u-1");
    assert!(
        harness.wait_query_end(),
        "轮次未结束: {:?}",
        harness.sink.event_types()
    );

    let bodies = bodies.lock().unwrap();
    let body = bodies.first().expect("应当发出一次 LLM 请求");
    let system = body["messages"][0]["content"].as_str().unwrap();
    assert!(system.contains("## Core Principles"), "got {system}");
    assert!(system.contains("## Tool Usage"), "got {system}");
    assert!(system.contains("## Environment"), "got {system}");
    assert!(tool_names(body).len() > 2, "工具清单不应被裁剪");
}

/// 旧会话 meta.json 里残留的 `context.promptMode` 不参与任何判定：加载成功、字段原样
/// 保留，提示词与工具清单仍是完整形态（FR-010 的旧数据落位）。
#[test]
fn legacy_prompt_mode_in_metadata_is_inert() {
    let sandbox = Sandbox::new("engine-prompt-legacy");
    let workspace = sandbox.workspace.to_string_lossy().to_string();
    config::set_test_default_workspace(Some(workspace.clone()));
    history::create_conversation(
        "s1",
        &workspace,
        json!({ "sessionId": "s1", "creator": { "kind": "user" },
                "context": { "promptMode": "minimal" } }),
    )
    .unwrap();

    let harness = EngineHarness::allow_all();
    harness.core.ensure_loaded("s1").unwrap();
    let metadata = history::load_metadata("s1", &workspace).unwrap();
    assert_eq!(
        metadata["context"]["promptMode"], "minimal",
        "旧字段原样保留"
    );
}

/// 空的 thinkingMode 是假值：请求体不得带 `reasoning_effort`（对齐
/// `if (effectiveThinkingEffort && effectiveThinkingEffort !== 'off')`）。
#[test]
fn empty_thinking_effort_disables_reasoning_in_the_request() {
    let sandbox = Sandbox::new("engine-thinking-empty");
    let (bodies, _llm) = capture_requests(&sandbox);
    let harness = EngineHarness::allow_all();
    harness.core.on_user_message(&json!({
        "sessionId": "s1",
        "content": "你好",
        "uuid": "u-1",
        "thinkingMode": "",
    }));
    assert!(
        harness.wait_query_end(),
        "轮次未结束: {:?}",
        harness.sink.event_types()
    );

    let bodies = bodies.lock().unwrap();
    let body = bodies.first().expect("应当发出一次 LLM 请求");
    assert!(
        body.get("reasoning_effort").is_none(),
        "空 thinkingMode 不应带 reasoning_effort，实际 {body}"
    );
}

/// 随消息携带的会话覆盖必须**后于** meta.json 恢复应用（对齐 submitUserMessage 顺序）。
/// agentMode / thinkingMode 的负载覆盖语义不变；webSearch 只承担新会话种子职责——
/// 已确立的值（含 meta.json 恢复）不被负载覆盖，配置事件是唯一持续写入口
/// （specs/defects/websearch-recheck-clobbered-by-payload）。
#[test]
fn message_payload_overrides_apply_after_metadata_except_established_web_search() {
    let sandbox = Sandbox::new("engine-payload-override");
    let llm = FakeLlm::start(|_index, _body| openai_text_sse(&["收到"]));
    prepare(&sandbox, &llm.base_url, "auto");
    let workspace = sandbox.workspace.to_string_lossy().to_string();
    history::create_conversation(
        "s1",
        &workspace,
        json!({
            "sessionId": "s1",
            "creator": { "kind": "user" },
            "context": { "agentMode": "manual", "thinkingMode": "off", "webSearch": false }
        }),
    )
    .unwrap();

    let harness = EngineHarness::allow_all();
    harness.core.on_user_message(&json!({
        "sessionId": "s1",
        "content": "hi",
        "uuid": "u-1",
        "agentMode": "auto",
        "thinkingMode": "max",
        "webSearch": true,
    }));
    assert!(
        harness.wait_query_end(),
        "轮次未结束: {:?}",
        harness.sink.event_types()
    );

    let state = harness.core.session("s1");
    let state = state.lock().unwrap();
    assert_eq!(state.agent_mode, "auto");
    assert_eq!(state.thinking_effort.as_deref(), Some("max"));
    // meta.json 恢复的 false 已确立，负载 true 不得覆盖
    assert_eq!(state.web_search, Some(false));
}

/// 会话级配置在 meta.json 建档前（首条消息前）也要落盘并可恢复
/// （specs/defects/session-config-lost-before-first-message）：
/// 新建对话只建内存引擎，磁盘无 meta.json；窗口内切配置曾静默丢失。
#[test]
fn session_config_persists_before_first_message_and_restores() {
    let sandbox = Sandbox::new("engine-config-before-first-message");
    let workspace = sandbox.workspace.to_string_lossy().to_string();
    config::set_test_default_workspace(Some(workspace.clone()));
    let harness = EngineHarness::allow_all();

    // 新建对话：只建内存引擎，不落任何盘
    harness.core.session("s1");
    assert!(
        history::load_metadata("s1", &workspace).is_none(),
        "测试前提：会话尚未建档"
    );

    // 首条消息前切配置（与 webview 五个 set 消息同路径）
    harness
        .core
        .on_session_config_changed("s1", &json!({ "key": "webSearch", "value": false }));
    harness
        .core
        .on_session_config_changed("s1", &json!({ "key": "agentMode", "value": "auto" }));
    harness
        .core
        .on_session_config_changed("s1", &json!({ "key": "thinkingEffort", "value": "high" }));

    // 配置变化即兜底建档：各字段全部落进 context
    let metadata = history::load_metadata("s1", &workspace).expect("配置应建档 meta.json");
    assert_eq!(metadata["context"]["webSearch"], false);
    assert_eq!(metadata["context"]["agentMode"], "auto");
    assert_eq!(metadata["context"]["thinkingMode"], "high");

    // 兜底建档不出现在对话列表：messageCount 0 且无 clearedAt 被过滤
    assert!(
        history::load_conversation_list(Some(&workspace))
            .iter()
            .all(|item| item["sessionId"] != "s1"),
        "零消息的配置建档不应出现在对话列表"
    );

    // 模拟 Core 重启后重开：ensure_loaded 从 meta.json 恢复
    drop(harness);
    let harness = EngineHarness::allow_all();
    harness.core.ensure_loaded("s1").unwrap();
    let state = harness.core.session("s1");
    let state = state.lock().unwrap();
    assert_eq!(state.web_search, Some(false));
    assert_eq!(state.agent_mode, "auto");
    assert_eq!(state.thinking_effort.as_deref(), Some("high"));
}

// ==================== 事件粒度 ====================

/// 内部 diff：状态没变不发事件。
#[test]
fn emit_runtime_is_silent_when_nothing_changed() {
    let sandbox = Sandbox::new("engine-runtime-diff");
    config::set_test_default_workspace(Some(sandbox.workspace.to_string_lossy().to_string()));
    let harness = EngineHarness::allow_all();

    harness.core.session("s1");
    harness.core.emit_runtime();
    assert_eq!(harness.sink.events_of("sessionRuntimeChanged").len(), 1);

    // 连续调用、状态未变：不再发
    harness.core.emit_runtime();
    harness.core.emit_runtime();
    assert_eq!(
        harness.sink.events_of("sessionRuntimeChanged").len(),
        1,
        "无变化不应重发 sessionRuntimeChanged"
    );

    // 状态变化后恢复发送
    harness.core.session("s1").lock().unwrap().waiting = true;
    harness.core.emit_runtime();
    assert_eq!(harness.sink.events_of("sessionRuntimeChanged").len(), 2);
}

/// states 按会话创建顺序输出。
#[test]
fn session_runtime_states_follow_insertion_order() {
    let sandbox = Sandbox::new("engine-runtime-order");
    config::set_test_default_workspace(Some(sandbox.workspace.to_string_lossy().to_string()));
    let harness = EngineHarness::allow_all();

    for id in ["s-b", "s-a", "s-c"] {
        harness.core.session(id);
    }
    harness.core.emit_runtime();
    let runtime = harness
        .sink
        .event_of("sessionRuntimeChanged")
        .expect("runtime");
    let order: Vec<&str> = runtime["states"]
        .as_array()
        .unwrap()
        .iter()
        .map(|state| state["sessionId"].as_str().unwrap())
        .collect();
    assert_eq!(order, vec!["s-b", "s-a", "s-c"]);

    // 关闭中间会话后顺序保持，且被关闭的会话不再出现
    harness.core.on_conversation_closed("s-a");
    let runtime = harness
        .sink
        .events_of("sessionRuntimeChanged")
        .pop()
        .unwrap();
    let order: Vec<&str> = runtime["states"]
        .as_array()
        .unwrap()
        .iter()
        .map(|state| state["sessionId"].as_str().unwrap())
        .collect();
    assert_eq!(order, vec!["s-b", "s-c"]);
}

/// 只在 `conversationRenamed` / Spin 改名时发 `titleChanged`；
/// 新消息推导出的标题只通过 `conversationListChanged` 通知宿主。
#[test]
fn title_changed_is_only_emitted_for_renames() {
    let sandbox = Sandbox::new("engine-title-event");
    let llm = FakeLlm::start(|_index, _| openai_text_sse(&["收到"]));
    prepare(&sandbox, &llm.base_url, "auto");
    let workspace = sandbox.workspace.to_string_lossy().to_string();

    let harness = EngineHarness::allow_all();
    submit(&harness, "s1", "帮我改个名字", "u-1");
    assert!(harness.wait_query_end());
    assert_eq!(
        history::load_metadata("s1", &workspace).unwrap()["title"],
        "帮我改个名字"
    );
    assert!(
        harness.sink.event_of("titleChanged").is_none(),
        "新消息不发 titleChanged"
    );

    harness.core.on_conversation_renamed("s1", "手动标题");
    let title = harness
        .sink
        .event_of("titleChanged")
        .expect("改名应发 titleChanged");
    assert_eq!(title["title"], "手动标题");
}

// ==================== 工具入参修复对等（fixToolInput） ====================

/// 两侧共用 `core-rs/fixtures/toolInputRepair.json`：TS 侧
/// `toolInputRepairParity.test.ts` 断言 `RunTools.fixToolInput` 产出该表，这里断言
/// `fix_tool_input` 产出同结果（`output` 与 `input` 深度相等表示「未修复」）。
///
/// 覆盖：顶层 double-encode 解包、字段值合法 JSON 字符串解包、以及畸形数组 / 对象
/// 的抢救（key 缺引号、单引号、按逗号拆分、嵌套括号、引号内逗号）。
#[test]
fn fix_tool_input_parity_tests() {
    const FIXTURE: &str = include_str!("../fixtures/toolInputRepair.json");
    let fixture: Value = serde_json::from_str(FIXTURE).expect("对照表不是合法 JSON");
    let cases = fixture["cases"].as_array().expect("cases 不是数组");
    assert!(!cases.is_empty(), "cases 为空");
    for case in cases {
        let name = case["name"].as_str().unwrap_or("<unnamed>");
        let input = &case["input"];
        let output = &case["output"];
        let fixed = fix_tool_input(input);
        if output == input {
            assert!(fixed.is_none(), "{name}: 不应修复，实际 {fixed:?}");
        } else {
            assert_eq!(fixed.as_ref(), Some(output), "{name}: 修复结果不一致");
        }
    }
}

// ==================== 工具入参序列化对等（serializeToolArguments） ====================

/// 两侧共用 `core-rs/fixtures/toolArguments.json`：TS 侧
/// `toolArgumentsParity.test.ts` 断言 `serializeToolArguments` /
/// `sanitizeAnthropicMessages` 产出该表，这里断言 Rust 侧同名函数产出同结果。
///
/// 背景：LLM 生成的工具参数解析失败时，非法 JSON 原文残留在 `tool_use.input`（string），
/// 原样发给 Provider 会让严格校验 arguments / input 的服务商 400，且毒化上下文后
/// 此后的每一轮请求都失败。序列化层必须保证输出永远是合法 JSON / 对象。
#[test]
fn tool_arguments_parity_tests() {
    const FIXTURE: &str = include_str!("../fixtures/toolArguments.json");
    let fixture: Value = serde_json::from_str(FIXTURE).expect("对照表不是合法 JSON");
    let cases = fixture["cases"].as_array().expect("cases 不是数组");
    assert!(!cases.is_empty(), "cases 为空");
    for case in cases {
        let name = case["name"].as_str().unwrap_or("<unnamed>");
        let input = &case["input"];
        let expected_arguments = case["arguments"].as_str().expect("arguments 不是字符串");
        assert_eq!(
            crate::engine::serialize_tool_arguments(Some(input)),
            expected_arguments,
            "{name}: arguments 不一致"
        );
        // 包成 assistant tool_use 消息再消毒，对照归一后的 input
        let message = json!({
            "role": "assistant",
            "content": [{ "type": "tool_use", "id": "t-1", "name": "Bash", "input": input }],
        });
        let sanitized = crate::engine::sanitize_anthropic_messages(&[message])
            .into_iter()
            .next()
            .unwrap();
        let block = &sanitized["content"][0];
        assert_eq!(
            block["input"], case["objectInput"],
            "{name}: Anthropic input 不一致"
        );
    }

    // input 缺失（None）的口径：arguments 空对象、Anthropic input 空对象
    assert_eq!(crate::engine::serialize_tool_arguments(None), "{}");
    let message = json!({
        "role": "assistant",
        "content": [{ "type": "tool_use", "id": "t-2", "name": "Bash" }],
    });
    let sanitized = crate::engine::sanitize_anthropic_messages(&[message])
        .into_iter()
        .next()
        .unwrap();
    assert_eq!(sanitized["content"][0]["input"], json!({}));

    // 对象型 tool_use 不被改写（保持原值）
    let object_block = json!({ "type": "tool_use", "id": "t-3", "name": "Bash", "input": { "command": "ls", "description": "test command" } });
    let message = json!({
        "role": "assistant",
        "content": [object_block.clone(), { "type": "text", "text": "ok" }],
    });
    let sanitized = crate::engine::sanitize_anthropic_messages(&[message])
        .into_iter()
        .next()
        .unwrap();
    assert_eq!(
        sanitized["content"][0], object_block,
        "对象型 tool_use 应保持原值"
    );
}

// ==================== 后台 Bash 任务通知 ====================

/// 后台任务完成通知（`LocalShellTask.notifyEngine` → `enqueueAgentMessage(..., 'bash')`）：
/// 会话空闲时唤醒消费循环，通知以一条 `origin='bash'` 的 user 消息进上下文 + 进 UI。
#[test]
fn background_completion_notification_wakes_the_consumer_as_a_bash_message() {
    let sandbox = Sandbox::new("engine-background-notify");
    let bodies = Arc::new(Mutex::new(Vec::<Value>::new()));
    let captured = Arc::clone(&bodies);
    let llm = FakeLlm::start(move |_index, body| {
        captured.lock().unwrap().push(body.clone());
        openai_text_sse(&["收到"])
    });
    prepare(&sandbox, &llm.base_url, "auto");

    let harness = EngineHarness::allow_all();
    submit(&harness, "s1", "hi", "u-1");
    assert!(
        harness.wait_query_end(),
        "首轮应当跑完: {:?}",
        harness.sink.event_types()
    );

    let notification = "Background task completed\n\
                        Task: bg-1-2\n\
                        Description: Background command \"ls\" completed (exit code 0)\n\
                        Duration: 1.2s";
    harness.sink.clear();
    harness.core.enqueue_bash_notification("s1", notification);

    assert!(
        harness.wait_for(
            |_| bodies.lock().unwrap().len() >= 2,
            Duration::from_secs(30),
        ),
        "通知应当唤醒消费循环再跑一轮"
    );

    // 1) 通知作为一条 user 消息进了 LLM 上下文（不是 silent reminder）
    let bodies = bodies.lock().unwrap();
    let second = bodies[1]["messages"].as_array().unwrap();
    let injected = second
        .iter()
        .find(|message| {
            message["role"] == "user"
                && message["content"]
                    .as_str()
                    .map(|text| text.contains("Background task completed"))
                    .unwrap_or(false)
        })
        .unwrap_or_else(|| panic!("第二轮请求缺少后台通知: {second:?}"));
    assert_eq!(injected["content"], notification);

    // 2) UI 收到一条 `origin='bash'` 的 user 消息（UI 走纯文本渲染）
    let message = harness
        .sink
        .events_of("message")
        .into_iter()
        .find(|event| event["data"]["origin"] == "bash")
        .unwrap_or_else(|| {
            panic!(
                "缺少 origin=bash 的 message 事件: {:?}",
                harness.sink.events()
            )
        });
    assert_eq!(message["sessionId"], "s1");
    assert_eq!(message["data"]["role"], "user");
    assert_eq!(message["data"]["content"], notification);

    // 3) 会话重新起了消费循环（新的一对 queryBegin / queryEnd）
    assert!(harness.wait_query_end(), "通知轮次应当跑完");
    assert_eq!(harness.sink.events_of("queryBegin").len(), 1);
    assert_eq!(harness.sink.events_of("queryEnd").len(), 1);
}

/// 有运行中的后台任务时该会话不算空闲（`sessionRuntime.background` → `idle=false`）。
#[test]
fn running_background_tasks_keep_the_session_out_of_idle() {
    let sandbox = Sandbox::new("engine-background-idle");
    let llm = FakeLlm::start(|_index, _body| openai_text_sse(&["ok"]));
    prepare(&sandbox, &llm.base_url, "auto");
    crate::bash_task::reset_for_test();

    let harness = EngineHarness::allow_all();
    submit(&harness, "s1", "hi", "u-1");
    assert!(harness.wait_query_end(), "首轮应当跑完");
    assert!(
        harness
            .sink
            .events_of("sessionRuntimeChanged")
            .last()
            .map(|event| event["states"][0]["idle"] == json!(true))
            .unwrap_or(false),
        "首轮结束后会话应当空闲: {:?}",
        harness.sink.events_of("sessionRuntimeChanged")
    );

    let core = Arc::clone(&harness.core);
    let task_id = crate::bash_task::spawn_background(
        "sleep 30",
        &sandbox.workspace.to_string_lossy(),
        "Sleep",
        "s1",
        Some(core.background_hooks()),
    )
    .expect("spawn background");

    assert!(
        harness.wait_for(
            |sink| sink
                .events_of("sessionRuntimeChanged")
                .last()
                .map(|event| event["states"][0]["idle"] == json!(false))
                .unwrap_or(false),
            Duration::from_secs(10),
        ),
        "有后台任务时不应空闲: {:?}",
        harness.sink.events_of("sessionRuntimeChanged")
    );

    // 中止后回到空闲（对齐 `abortBackgroundTasksForSession` → `syncBackgroundState`）
    core.abort_background_tasks("s1");
    assert!(
        harness.wait_for(
            |sink| sink
                .events_of("sessionRuntimeChanged")
                .last()
                .map(|event| event["states"][0]["idle"] == json!(true))
                .unwrap_or(false),
            Duration::from_secs(10),
        ),
        "中止后应当回到空闲: {:?}",
        harness.sink.events_of("sessionRuntimeChanged")
    );
    assert_eq!(crate::bash_task::running_count_for_session("s1"), 0);
    assert_eq!(
        crate::bash_task::task_status(&task_id),
        None,
        "记录已被移除"
    );

    crate::bash_task::reset_for_test();
}

// ==================== 并行工具批 ====================
