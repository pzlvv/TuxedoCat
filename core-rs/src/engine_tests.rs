//! `engine` 的单元测试：消息组装、会话状态、事件时序、以及走假 LLM 的完整轮次。

use super::*;
use crate::test_support::{
    anthropic_sse, minimal_png_bytes, openai_text_sse, openai_tool_sse, Capture, EngineHarness,
    FakeLlm, Sandbox,
};
use serde_json::json;
use std::sync::Arc;

/// 让 `resolve_provider` 指向假 LLM，并登记活动工作目录
fn prepare(sandbox: &Sandbox, base_url: &str, agent_mode: &str) {
    sandbox.write_llm_settings(base_url, agent_mode);
    config::set_active_workspace(Some(sandbox.workspace.to_string_lossy().to_string()));
}

fn submit(harness: &EngineHarness, session_id: &str, content: &str, uuid: &str) {
    harness.core.on_user_message(&json!({
        "sessionId": session_id,
        "content": content,
        "uuid": uuid,
        "workspacePath": null,
    }));
}

// ==================== 消息组装 ====================

#[test]
fn tool_use_block_parses_json_arguments() {
    let block = tool_use_block(
        "call_1",
        "Bash",
        r#"{"command":"ls", "description": "test command"}"#,
        &json!({}),
    );
    assert_eq!(block["type"], "tool_use");
    assert_eq!(block["id"], "call_1");
    assert_eq!(block["name"], "Bash");
    assert_eq!(block["input"]["command"], "ls");
}

#[test]
fn tool_use_block_falls_back_to_empty_input_on_broken_json() {
    // 流式参数被截断时不能丢工具调用，只是入参退化为初始 input（缺省空对象）
    let block = tool_use_block("call_1", "Bash", "{\"command\":", &json!({}));
    assert_eq!(block["input"], json!({}));
}

#[test]
fn tool_use_block_keeps_content_block_start_input_without_delta() {
    // 没有 input_json_delta 时用 content_block_start 的初始 input；
    // 解析失败时同样回退到初始 input。
    let initial = json!({ "command": "echo hi", "description": "test command" });
    let block = tool_use_block("call_1", "Bash", "", &initial);
    assert_eq!(block["input"], initial);
    let block = tool_use_block("call_1", "Bash", "{broken", &initial);
    assert_eq!(block["input"], initial);
}

#[test]
fn build_user_message_carries_uuid_timestamp_and_editor_context() {
    let message = build_user_message(&json!({
        "content": "看看这个文件",
        "uuid": "u-1",
        "filePath": "src/a.ts",
        "fileSelectedLines": { "start": 1, "end": 3 },
        "fileHidden": false,
        "unrelated": "ignored",
    }));
    assert_eq!(message["type"], "user");
    assert_eq!(message["uuid"], "u-1");
    assert_eq!(message["message"]["role"], "user");
    assert_eq!(message["message"]["content"], "看看这个文件");
    assert_eq!(message["_userInitiated"], true);
    assert_eq!(message["filePath"], "src/a.ts");
    assert_eq!(message["fileSelectedLines"]["start"], 1);
    // fileHidden 只在 true 时落盘
    assert!(message.get("fileHidden").is_none());
    // 文件信息同时写入 _meta（含展示用 param），保证历史加载能还原文件标签
    assert_eq!(message["_meta"]["filePath"], "src/a.ts");
    assert_eq!(message["_meta"]["param"], "a.ts:1~3");
    assert_eq!(message["_meta"]["fileSelectedLines"]["end"], 3);
    assert!(message.get("unrelated").is_none());
    assert!(message["timestamp"].as_u64().unwrap() > 1_600_000_000_000);
}

#[test]
fn build_user_message_generates_uuid_and_skips_null_fields() {
    let message = build_user_message(&json!({
        "content": "hi",
        "filePath": Value::Null,
        "fileSelectedLines": Value::Null,
        "fileHidden": Value::Null,
    }));
    let uuid = message["uuid"].as_str().unwrap();
    assert!(uuid.starts_with("user_"), "got {uuid}");
    assert!(message.get("filePath").is_none());
    assert!(message.get("fileSelectedLines").is_none());
    assert!(message.get("fileHidden").is_none());
    // 缺 content 时退化为空串而不是报错
    assert_eq!(build_user_message(&json!({}))["message"]["content"], "");
}

#[test]
fn build_user_message_attaches_images_as_content_blocks() {
    let message = build_user_message(&json!({
        "content": "看图",
        "uuid": "u-2",
        "images": [
            { "dataUrl": "data:image/png;base64,AAAA" },
            { "dataUrl": "data:image/jpeg;base64,BBBB" },
            { "noDataUrl": true }
        ]
    }));
    let blocks = message["message"]["content"].as_array().unwrap();
    assert_eq!(blocks.len(), 3);
    assert_eq!(blocks[0], json!({ "type": "text", "text": "看图" }));
    assert_eq!(blocks[1]["type"], "image");
    assert_eq!(blocks[1]["source"]["media_type"], "image/png");
    assert_eq!(blocks[1]["source"]["data"], "AAAA");
    assert_eq!(blocks[2]["source"]["media_type"], "image/jpeg");

    // 全部图片都不可解析时保留纯文本形态
    let plain = build_user_message(&json!({ "content": "hi", "images": [{ "broken": 1 }] }));
    assert_eq!(plain["message"]["content"], "hi");

    let empty = build_user_message(&json!({ "content": "hi", "images": [] }));
    assert_eq!(empty["message"]["content"], "hi");
}

#[test]
fn build_user_message_skips_falsy_file_path_and_data_url() {
    // 空串 filePath / 空串 dataUrl 都是假值，不落盘、也不产出 image block。
    let message = build_user_message(&json!({
        "content": "hi",
        "filePath": "",
        "fileSelectedLines": { "start": 1, "end": 1 },
        "images": [
            { "dataUrl": "" },
            { "dataUrl": "data:image/png;base64,AAAA" }
        ]
    }));
    assert!(message.get("filePath").is_none());
    // fileSelectedLines 仍然落盘（与 filePath 独立判定）
    assert_eq!(message["fileSelectedLines"]["start"], 1);
    // `_meta` 里不应出现空 filePath / param（fileSelectedLines 仍按真值判定落盘）
    assert!(message["_meta"].get("filePath").is_none());
    assert!(message["_meta"].get("param").is_none());
    assert_eq!(message["_meta"]["fileSelectedLines"]["end"], 1);
    let blocks = message["message"]["content"].as_array().unwrap();
    assert_eq!(blocks.len(), 2);
    assert_eq!(blocks[0], json!({ "type": "text", "text": "hi" }));
    assert_eq!(blocks[1]["source"]["data"], "AAAA");

    // 只有空 dataUrl 的图片 → 保留纯文本形态
    let plain = build_user_message(&json!({ "content": "hi", "images": [{ "dataUrl": "" }] }));
    assert_eq!(plain["message"]["content"], "hi");
}

#[test]
fn split_data_url_handles_missing_prefix_and_base64_marker() {
    assert_eq!(
        split_data_url("data:image/png;base64,AAAA"),
        ("image/png".to_string(), "AAAA".to_string())
    );
    // 没有 `data:` 前缀：不匹配正则，整串当纯 base64、类型兜底 png（对齐 parseDataUrl）
    assert_eq!(
        split_data_url("image/webp;base64,BBBB"),
        (
            "image/png".to_string(),
            "image/webp;base64,BBBB".to_string()
        )
    );
    // 没有 ;base64, 分隔符：整串当数据，类型按 png
    assert_eq!(
        split_data_url("CCCC"),
        ("image/png".to_string(), "CCCC".to_string())
    );
}

#[test]
fn build_assistant_message_orders_thinking_text_and_tool_uses() {
    let tools = vec![tool_use_block(
        "call_1",
        "Bash",
        r#"{"command":"ls", "description": "test command"}"#,
        &json!({}),
    )];
    let message = build_assistant_message(
        "正文",
        "思考",
        "sig-1",
        &tools,
        "end_turn",
        &llm::Usage {
            input_tokens: 10,
            output_tokens: 5,
            ..Default::default()
        },
    );
    assert_eq!(message["type"], "assistant");
    assert_eq!(message["message"]["role"], "assistant");
    assert_eq!(message["message"]["stop_reason"], "end_turn");
    assert_eq!(message["message"]["usage"]["input_tokens"], 10);
    assert_eq!(message["message"]["usage"]["output_tokens"], 5);
    let blocks = message["message"]["content"].as_array().unwrap();
    assert_eq!(blocks.len(), 3);
    assert_eq!(blocks[0]["type"], "thinking");
    assert_eq!(blocks[0]["thinking"], "思考");
    // 思考签名必须随历史 thinking block 原样保留
    assert_eq!(blocks[0]["signature"], "sig-1");
    assert_eq!(blocks[1]["type"], "text");
    assert_eq!(blocks[2]["type"], "tool_use");
    // tool_use block 顶层记录调用时间戳
    assert!(blocks[2]["_meta"]["toolCallTimestamp"].as_u64().is_some());
    assert!(message["uuid"].as_str().unwrap().starts_with("assistant_"));
}

#[test]
fn build_assistant_message_skips_empty_sections() {
    let message = build_assistant_message("", "", "", &[], "", &llm::Usage::default());
    assert_eq!(message["message"]["content"], json!([]));
    assert!(message["message"].get("stop_reason").is_none());
    // usage 恒存在且恒带四个键（`{0,0,0,0}` 兜底）
    assert_eq!(
        message["message"]["usage"],
        json!({
            "input_tokens": 0,
            "output_tokens": 0,
            "cache_read_input_tokens": 0,
            "cache_creation_input_tokens": 0,
        })
    );
}

#[test]
fn message_text_flattens_string_and_block_contents() {
    assert_eq!(
        message_text(&json!({ "message": { "content": "纯文本" } })),
        "纯文本"
    );
    assert_eq!(
        message_text(&json!({ "message": { "content": [
            { "type": "text", "text": "第一行" },
            { "type": "image", "source": {} },
            { "type": "text", "text": "第二行" }
        ] } })),
        "第一行\n第二行"
    );
    assert_eq!(message_text(&json!({})), "");
    assert_eq!(message_text(&json!({ "message": { "content": 42 } })), "");
}

#[test]
fn build_llm_messages_keeps_only_conversation_turns() {
    let state = Arc::new(Mutex::new(SessionState::new("risk".to_string(), None)));
    {
        let mut state = state.lock().unwrap();
        state.messages = vec![
            json!({ "type": "user", "message": { "role": "user", "content": "问题" } }),
            json!({ "type": "stream_event", "message": { "role": "user", "content": "丢弃" } }),
            json!({ "type": "assistant", "message": { "role": "assistant", "content": [
                { "type": "tool_use", "id": "call_1", "name": "Bash", "input": {} }
            ] } }),
            json!({ "type": "user", "message": { "role": "user", "content": [
                { "type": "tool_result", "tool_use_id": "call_1", "content": "输出" }
            ] } }),
            json!({ "type": "user" }),
            json!({ "message": { "role": "user", "content": "没有 type" } }),
        ];
    }
    let messages = build_llm_messages(&state);
    assert_eq!(messages.len(), 3, "got {messages:?}");
    assert_eq!(messages[0]["role"], "user");
    assert_eq!(messages[1]["role"], "assistant");
    // 缺少 thinking block 的 assistant 消息会补一个空 thinking（对齐 ensureThinkingBlocks）
    assert_eq!(messages[1]["content"][0]["type"], "thinking");
    assert_eq!(messages[1]["content"][0]["thinking"], "");
    assert_eq!(messages[1]["content"][1]["type"], "tool_use");
    assert_eq!(messages[2]["content"][0]["tool_use_id"], "call_1");
}

#[test]
fn build_llm_messages_strips_ui_only_block_fields() {
    // `_meta` / `beforeContent` 等只服务 UI，不能进请求载荷
    // （`beforeContent` 可能是整份文件内容，会把上下文撑大若干倍）
    let state = Arc::new(Mutex::new(SessionState::new("risk".to_string(), None)));
    {
        let mut state = state.lock().unwrap();
        state.messages = vec![
            json!({ "type": "assistant", "message": { "role": "assistant", "content": [
                { "type": "tool_use", "id": "call_1", "name": "Edit",
                  "_meta": { "toolCallTimestamp": 1, "confirmTimestamp": 2 },
                  "input": {} }
            ] } }),
            json!({ "type": "user", "message": { "role": "user", "content": [
                { "type": "tool_result", "tool_use_id": "call_1", "content": "ok",
                  "beforeContent": "整份文件内容", "afterContent": "改后", "_partialJson": "{}" }
            ] } }),
        ];
    }
    let messages = build_llm_messages(&state);
    let tool_use = &messages[0]["content"][1];
    assert_eq!(tool_use["type"], "tool_use");
    assert!(tool_use.get("_meta").is_none(), "got {tool_use:?}");
    let tool_result = &messages[1]["content"][0];
    assert!(
        tool_result.get("beforeContent").is_none(),
        "got {tool_result:?}"
    );
    assert!(
        tool_result.get("afterContent").is_none(),
        "got {tool_result:?}"
    );
    assert!(
        tool_result.get("_partialJson").is_none(),
        "got {tool_result:?}"
    );
    assert_eq!(tool_result["content"], "ok");
}

#[test]
fn build_raw_api_messages_prefixes_current_file_context() {
    let messages = build_raw_api_messages(&[
        json!({ "type": "user", "filePath": "src/a.ts",
                "fileSelectedLines": { "start": 3, "end": 3 },
                "message": { "role": "user", "content": "看看这里" } }),
        json!({ "type": "user", "filePath": "src/b.ts",
                "fileSelectedLines": { "start": 1, "end": 4 },
                "message": { "role": "user", "content": "选中多行" } }),
        json!({ "type": "user", "filePath": "src/c.ts",
                "message": { "role": "user", "content": "整份文件" } }),
        json!({ "type": "user", "filePath": "src/d.ts", "fileHidden": true,
                "message": { "role": "user", "content": "隐藏文件" } }),
        json!({ "type": "user", "filePath": "src/e.ts",
                "message": { "role": "user", "content": "[Current File: src/e.ts]\n\n已有前缀" } }),
        // 文件信息挂在 assistant 上时（历史脏数据）不加前缀
        json!({ "type": "assistant", "filePath": "src/f.ts",
                "message": { "role": "assistant", "content": "回答" } }),
        // filePath 为空串（JS 假值）时不加前缀
        json!({ "type": "user", "filePath": "",
                "message": { "role": "user", "content": "空路径" } }),
    ]);
    assert_eq!(
        messages[0]["content"],
        "[Current File: src/a.ts (line 3)]\n\n看看这里"
    );
    assert_eq!(
        messages[1]["content"],
        "[Current File: src/b.ts (lines 1-4)]\n\n选中多行"
    );
    assert_eq!(
        messages[2]["content"],
        "[Current File: src/c.ts]\n\n整份文件"
    );
    // fileHidden 为 true 时不加前缀
    assert_eq!(messages[3]["content"], "隐藏文件");
    // 已有前缀时不重复添加
    assert_eq!(
        messages[4]["content"],
        "[Current File: src/e.ts]\n\n已有前缀"
    );
    assert_eq!(messages[5]["content"], "回答");
    // filePath 为空串时不加前缀
    assert_eq!(messages[6]["content"], "空路径");
}

#[test]
fn build_raw_api_messages_skips_once_notices() {
    // 一次性通知只记 meta.json（`docs/hosts/webview-ui.md` 第 11 节），不进消息列表；
    // 即使误入列表也不得进 LLM 上下文——组装只收 user / assistant。
    let messages = build_raw_api_messages(&[
        json!({ "type": "user", "message": { "role": "user", "content": "问题" } }),
        json!({ "type": "system", "content": "*User Interrupted*", "once": true }),
        json!({ "type": "assistant", "message": { "role": "assistant", "content": "回答" } }),
    ]);
    assert_eq!(messages.len(), 2, "system 通知不得进上下文：{messages:?}");
    assert_eq!(messages[0]["role"], "user");
    assert_eq!(messages[1]["role"], "assistant");
}

#[test]
fn build_llm_messages_merges_consecutive_same_role_messages() {
    // Anthropic 要求严格 user/assistant 交替：连续同角色的多条 tool_result 必须合并
    let state = Arc::new(Mutex::new(SessionState::new("risk".to_string(), None)));
    {
        let mut state = state.lock().unwrap();
        state.messages = vec![
            json!({ "type": "user", "message": { "role": "user", "content": "问题" } }),
            json!({ "type": "user", "message": { "role": "user", "content": "追加问题" } }),
            json!({ "type": "assistant", "message": { "role": "assistant", "content": [
                { "type": "text", "text": "回答" }
            ] } }),
            json!({ "type": "assistant", "message": { "role": "assistant", "content": [
                { "type": "tool_use", "id": "call_1", "name": "Bash", "input": {} }
            ] } }),
        ];
    }
    let messages = build_llm_messages(&state);
    assert_eq!(messages.len(), 2, "got {messages:?}");
    // 两条 user 的字符串 content 各自包成 text block 后合并
    assert_eq!(
        messages[0]["content"],
        json!([
            { "type": "text", "text": "问题" },
            { "type": "text", "text": "追加问题" },
        ])
    );
    assert_eq!(messages[1]["role"], "assistant");
    // 补空 thinking 在合并之前，因此合并结果里每条原消息各带一个 thinking
    assert_eq!(messages[1]["content"][0]["type"], "thinking");
    assert_eq!(messages[1]["content"][1]["text"], "回答");
    assert_eq!(messages[1]["content"][2]["type"], "thinking");
    assert_eq!(messages[1]["content"][3]["type"], "tool_use");
}

#[test]
fn collect_fence_languages_scans_string_and_block_contents() {
    // 字符串 content：去重、忽略非围栏行、忽略超长语言标识符
    let languages = collect_fence_languages(&json!({
        "type": "assistant",
        "message": { "role": "assistant", "content":
            "说明\n```ts\nconst a = 1;\n```\n再一段\n  ~~~python\nprint(1)\n~~~\n```\n```rust\n```\n行内 ```js 不算\n" },
    }));
    assert_eq!(languages, vec!["ts", "python", "rust"]);

    // 数组 content：text / thinking / tool_result 都扫，其他 block 忽略
    let languages = collect_fence_languages(&json!({
        "type": "assistant",
        "message": { "role": "assistant", "content": [
            { "type": "thinking", "thinking": "```go\n" },
            { "type": "text", "text": "```js\n" },
            { "type": "tool_use", "id": "c1", "name": "Bash", "input": { "command": "```bash", "description": "test command" } },
            { "type": "tool_result", "tool_use_id": "c1", "content": "```sh\n" },
            { "type": "text", "text": "```averyveryverylonglanguagename0123456789\n" },
        ] },
    }));
    assert_eq!(languages, vec!["go", "js", "sh"]);

    // Read 输出的行号前缀（`N|```ts`）不算围栏开头
    assert!(collect_fence_languages(&json!({
        "type": "user",
        "message": { "role": "user", "content": [
            { "type": "tool_result", "tool_use_id": "c1", "content": "12|```ts\n" }
        ] },
    }))
    .is_empty());

    // 非 user / assistant 消息不扫
    assert!(collect_fence_languages(&json!({
        "type": "system",
        "message": { "role": "user", "content": "```ts\n" },
    }))
    .is_empty());
}

#[test]
fn highlight_languages_reports_every_message_without_deduping_or_writing() {
    // Core 只上报「本条消息用到了哪些语言」：不维护「已记录」集合、也不写 settings.json。
    // `highlightLanguages` 是 UI 专属字段，去重与落盘由宿主的 `highlightLanguagesMutator`
    // 承担（`docs/architecture/core-ui-separation.md` 第 4.9 节）。
    let sandbox = Sandbox::new("engine-highlight-languages");
    let llm = FakeLlm::fixed(openai_text_sse(&["好的"]));
    prepare(&sandbox, &llm.base_url, "auto");

    let harness = EngineHarness::allow_all();
    submit(
        &harness,
        "s1",
        "看这段
```ts
const a = 1;
```",
        "u-1",
    );
    assert!(harness.wait_query_end());

    let events = harness.sink.events_of("highlightLanguagesUsed");
    assert_eq!(events.len(), 1, "got {:?}", harness.sink.event_types());
    assert_eq!(events[0]["languages"], json!(["ts"]));
    // 事件不带 sessionId（对齐 AssistantEventBus 的声明）
    assert!(events[0].get("sessionId").is_none(), "got {}", events[0]);
    // Core 不落盘
    assert!(
        sandbox.read_settings().get("highlightLanguages").is_none(),
        "Core 不应写 highlightLanguages：{:?}",
        sandbox.read_settings()
    );

    // 同一门语言再次出现仍会上报（去重是宿主的事，宿主按幂等处理）
    let harness = EngineHarness::allow_all();
    submit(
        &harness,
        "s2",
        "再看
```ts
const b = 2;
```",
        "u-2",
    );
    assert!(harness.wait_query_end());
    let events = harness.sink.events_of("highlightLanguagesUsed");
    assert_eq!(events.len(), 1, "got {:?}", harness.sink.event_types());
    assert_eq!(events[0]["languages"], json!(["ts"]));
}

// ==================== 会话状态 ====================

#[test]
fn session_state_reports_idle_only_without_work() {
    let mut state = SessionState::new("risk".to_string(), None);
    assert!(state.is_idle());

    state.running = true;
    assert!(!state.is_idle());
    state.running = false;
    state.waiting = true;
    assert!(!state.is_idle());
    state.waiting = false;
    state.pending_user_message = Some(QueuedUserMessage::plain(json!({})));
    assert!(!state.is_idle());
}

#[test]
fn sessions_are_created_on_demand_and_can_be_dropped() {
    let sandbox = Sandbox::new("engine-sessions");
    sandbox.write_settings(json!({ "defaultAgentMode": "manual" }));
    let harness = EngineHarness::allow_all();

    assert!(harness.core.session_if_exists("s1").is_none());
    let state = harness.core.session("s1");
    assert_eq!(
        state.lock().unwrap().agent_mode,
        "manual",
        "默认模式来自 settings.json"
    );
    assert!(harness.core.session_if_exists("s1").is_some());
    // 同一个会话拿到同一个实例
    assert!(Arc::ptr_eq(&state, &harness.core.session("s1")));

    harness.core.drop_session("s1");
    assert!(harness.core.session_if_exists("s1").is_none());
    // 删除不存在的会话是空操作
    harness.core.drop_session("s1");
}

#[test]
fn drop_session_clears_the_read_guard_records_of_that_session() {
    // specs/038 FR-003：会话释放时清掉读取记录，其余会话不受影响。
    let sandbox = Sandbox::new("engine-read-guard-drop");
    sandbox.write_settings(json!({ "defaultAgentMode": "manual" }));
    let harness = EngineHarness::allow_all();
    crate::read_guard::reset_for_test();

    let path = sandbox.write_file("a.ts", "hello\n");
    let cwd = sandbox.workspace.to_string_lossy().to_string();
    crate::read_guard::record_read("s1", &cwd, &path, b"hello\n");
    crate::read_guard::record_read("s2", &cwd, &path, b"hello\n");
    assert_eq!(
        crate::read_guard::verify("s1", &cwd, &path, "a.ts", Some(b"hello\n")),
        None
    );

    harness.core.drop_session("s1");

    // s1 的记录已清空：再次 Edit 会被要求先 Read；s2 的记录还在。
    assert!(crate::read_guard::verify("s1", &cwd, &path, "a.ts", Some(b"hello\n")).is_some());
    assert_eq!(
        crate::read_guard::verify("s2", &cwd, &path, "a.ts", Some(b"hello\n")),
        None
    );
    crate::read_guard::reset_for_test();
}

#[test]
fn project_of_prefers_session_then_metadata_then_active_workspace() {
    let sandbox = Sandbox::new("engine-project");
    let workspace = sandbox.workspace.to_string_lossy().to_string();
    let harness = EngineHarness::allow_all();

    // 都没有 → 报错
    assert!(harness.core.project_of("s1").is_err());

    // 活动工作目录兜底
    config::set_active_workspace(Some(workspace.clone()));
    assert_eq!(harness.core.project_of("s1").unwrap(), workspace);

    // meta.json 里的 project 优先于活动工作目录
    history::create_conversation(
        "s1",
        "D:/from-meta",
        json!({ "sessionId": "s1", "project": "D:/from-meta" }),
    )
    .unwrap();
    assert_eq!(harness.core.project_of("s1").unwrap(), "D:/from-meta");

    // 会话运行时状态最优先
    harness.core.session("s1").lock().unwrap().project = Some("D:/from-state".to_string());
    assert_eq!(harness.core.project_of("s1").unwrap(), "D:/from-state");
}

#[test]
fn workspace_and_host_environment_updates_are_recorded() {
    let sandbox = Sandbox::new("engine-env");
    let harness = EngineHarness::allow_all();

    harness
        .core
        .on_workspace_changed(Some(sandbox.workspace.to_string_lossy().to_string()));
    assert_eq!(
        config::project_root("s1").unwrap(),
        sandbox.workspace.to_string_lossy()
    );

    harness.core.on_host_environment(config::HostEnvironment {
        extension_path: "D:/ext".to_string(),
        log_to_console: true,
        config_dir_name: sandbox.config_dir_name.clone(),
        cross_workspace_agent: true,
        cross_workspace_transfer: true,
    });
    assert_eq!(config::host_environment().unwrap().extension_path, "D:/ext");
    // 会创建 conversations 目录并记一条日志
    assert!(config::conversations_root().unwrap().is_dir());
    let log = harness.sink.event_of("log").expect("log event");
    assert!(
        log["message"]
            .as_str()
            .unwrap()
            .contains("Standalone Core ready"),
        "got {log}"
    );

    harness.core.on_workspace_changed(None);
    assert!(config::project_root("s1").is_err());
}

#[test]
fn emit_runtime_reports_idle_and_waiting_flags() {
    let sandbox = Sandbox::new("engine-runtime");
    let workspace = sandbox.workspace.to_string_lossy().to_string();
    config::set_active_workspace(Some(workspace));
    let harness = EngineHarness::allow_all();

    let state = harness.core.session("s1");
    harness.core.emit_runtime();
    let runtime = harness
        .sink
        .event_of("sessionRuntimeChanged")
        .expect("runtime");
    assert_eq!(runtime["states"][0]["sessionId"], "s1");
    assert_eq!(runtime["states"][0]["idle"], true);
    assert_eq!(runtime["states"][0]["waiting"], false);
    // 根事实与派生 idle 一起进快照
    assert_eq!(runtime["states"][0]["queryRunning"], false);
    assert_eq!(runtime["states"][0]["compacting"], false);
    assert_eq!(runtime["states"][0]["pendingCompact"], false);
    assert_eq!(runtime["states"][0]["backgroundRunning"], false);
    assert_eq!(runtime["states"][0]["subAgentRunning"], false);

    state.lock().unwrap().waiting = true;
    harness.sink.clear();
    harness.core.emit_runtime();
    let runtime = harness
        .sink
        .event_of("sessionRuntimeChanged")
        .expect("runtime");
    assert_eq!(runtime["states"][0]["idle"], false);
    assert_eq!(runtime["states"][0]["waiting"], true);
}

/// 快照按根事实分列：查询 / 压缩各自驱动 `idle`，子代理非 idle 时父会话的
/// `subAgentRunning` 为真（`docs/features/abort-button.md` FR-001）。
#[test]
fn emit_runtime_reports_root_facts_and_busy_subagents() {
    let sandbox = Sandbox::new("engine-runtime-facts");
    let workspace = sandbox.workspace.to_string_lossy().to_string();
    config::set_active_workspace(Some(workspace));
    crate::subagent::reset_for_test();
    let harness = EngineHarness::allow_all();

    let parent = harness.core.session("p1");
    parent.lock().unwrap().running = true;
    harness.core.emit_runtime();
    let runtime = harness
        .sink
        .event_of("sessionRuntimeChanged")
        .expect("runtime");
    let entry = &runtime["states"][0];
    assert_eq!(entry["queryRunning"], true);
    assert_eq!(entry["compacting"], false);
    assert_eq!(entry["pendingCompact"], false);
    assert_eq!(entry["backgroundRunning"], false);
    assert_eq!(entry["subAgentRunning"], false);
    assert_eq!(entry["idle"], false);

    // 父自身停下，只留一个非 idle 子代理：queryRunning=false、subAgentRunning=true
    parent.lock().unwrap().running = false;
    let child = harness.core.session("c1");
    child.lock().unwrap().running = true;
    child.lock().unwrap().parent_session_id = Some("p1".to_string());
    child.lock().unwrap().creator = crate::engine::SessionCreator::Agent {
        workspace_id: None,
        session_id: "p1".to_string(),
    };
    crate::subagent::register("c1", "p1");
    harness.sink.clear();
    harness.core.emit_runtime();
    let runtime = harness
        .sink
        .event_of("sessionRuntimeChanged")
        .expect("runtime");
    let states = runtime["states"].as_array().unwrap();
    let parent_entry = states
        .iter()
        .find(|state| state["sessionId"] == "p1")
        .expect("parent entry");
    assert_eq!(parent_entry["queryRunning"], false);
    assert_eq!(parent_entry["subAgentRunning"], true);
    assert_eq!(parent_entry["idle"], false);
    // parentSessionId 根事实：普通会话为 null、本地子代理会话带父 id（树事实）；
    // creator 归属根事实：普通会话 user、本地子代理 agent 形态（specs/025 FR-002）
    assert_eq!(parent_entry["parentSessionId"], Value::Null);
    assert_eq!(parent_entry["creator"], json!({ "kind": "user" }));
    let child_entry = states
        .iter()
        .find(|state| state["sessionId"] == "c1")
        .expect("child entry");
    assert_eq!(child_entry["parentSessionId"], "p1");
    assert_eq!(
        child_entry["creator"],
        json!({ "kind": "agent", "workspaceId": null, "sessionId": "p1" })
    );

    // 子代理空闲后父会话回到空闲（登记仍在，不算「有子代理在跑」）
    child.lock().unwrap().running = false;
    harness.sink.clear();
    harness.core.emit_runtime();
    let runtime = harness
        .sink
        .event_of("sessionRuntimeChanged")
        .expect("runtime");
    let states = runtime["states"].as_array().unwrap();
    let parent_entry = states
        .iter()
        .find(|state| state["sessionId"] == "p1")
        .expect("parent entry");
    assert_eq!(parent_entry["subAgentRunning"], false);
    assert_eq!(parent_entry["idle"], true);

    crate::subagent::reset_for_test();
}

/// RT-1（`specs/defects/subagent-start-missing-runtime-emit`）：子代理创建即 running，
/// 首次出现在 `sessionRuntimeChanged` 里就必须是 `queryRunning: true`——对话树流水灯 /
/// 托盘 / abort 按钮只读这份快照，不允许先推一份 idle 再补 running（否则要等第一轮结束，
/// spin 下就是整个节点结束，灯才亮）。
///
/// 用 gated 假 LLM 把子代理第一轮卡住；之后让它用 `Reply` 收尾，避免后台线程跨用例残留。
#[test]
fn sub_agent_start_emits_running_runtime_snapshot() {
    let sandbox = Sandbox::new("engine-subagent-runtime-entry");
    // 第一段先写一个文本增量，卡住 3s 再写 `Reply`：测试在这段窗口里查快照。
    let llm = FakeLlm::start_gated(
        |_, _| {
            let first = format!(
                "data: {}\n\n",
                json!({ "choices": [{ "delta": { "content": "工作中" } }] })
            );
            let second = openai_tool_sse("call_reply", "Reply", r#"{"message":"完成"}"#);
            (first, second)
        },
        || std::thread::sleep(std::time::Duration::from_millis(3000)),
    );
    prepare(&sandbox, &llm.base_url, "auto");
    let project = sandbox.workspace.to_string_lossy().to_string();
    let harness = EngineHarness::allow_all();
    let creator = "s-subagent-runtime-entry";
    history::create_conversation(creator, &project, json!({ "sessionId": creator })).unwrap();
    // 父会话按 spin 主会话处理：Reply 只进上下文并落盘，不触发父会话消费循环，
    // 用例结束时不留下第二轮 LLM 请求。
    harness.core.session(creator).lock().unwrap().work_mode = WorkMode::Spin;

    // 与 `CoreSpinHost::run_sub_agent` 同一条路径：submit_tool_use("Agent")
    harness
        .core
        .submit_tool_use(
            creator,
            "Agent",
            &json!({ "prompt": "任务", "agentRole": "Master", "description": "节点 1" }),
        )
        .expect("Agent 工具应当起子代理");
    let child = crate::subagent::list_for_creator(creator)
        .last()
        .cloned()
        .expect("子代理应当登记");

    // 取「第一条包含该子会话的运行时快照」——它必须是 running，不允许 idle 中间态。
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(1500);
    let mut first_snapshot = None;
    while std::time::Instant::now() < deadline {
        first_snapshot = harness
            .sink
            .events_of("sessionRuntimeChanged")
            .into_iter()
            .find(|event| {
                event["states"]
                    .as_array()
                    .map(|states| {
                        states
                            .iter()
                            .any(|state| state["sessionId"] == child.as_str())
                    })
                    .unwrap_or(false)
            });
        if first_snapshot.is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let snapshot = first_snapshot.unwrap_or_else(|| {
        panic!(
            "子代理创建后 1.5s 内应出现在 sessionRuntimeChanged 快照里；实际事件: {:?}",
            harness.sink.event_types()
        )
    });
    let states = snapshot["states"].as_array().unwrap();
    let child_entry = states
        .iter()
        .find(|state| state["sessionId"] == child.as_str())
        .expect("子会话条目");
    assert_eq!(
        child_entry["queryRunning"], true,
        "子代理首次进入快照就应是 running（创建即 running，不允许 idle 中间态）"
    );
    let parent_entry = states
        .iter()
        .find(|state| state["sessionId"] == creator)
        .expect("父会话条目");
    assert_eq!(
        parent_entry["subAgentRunning"], true,
        "父会话应看到子代理在跑"
    );
    assert_eq!(parent_entry["idle"], false, "父会话不应显示空闲");

    // 等子代理收尾（`Reply` → queryEnd），避免后台线程跨用例残留。
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while std::time::Instant::now() < deadline
        && !harness
            .sink
            .events_of("queryEnd")
            .iter()
            .any(|event| event["sessionId"] == child.as_str())
    {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// RT-1（`specs/defects/local-subagent-creator-user-in-runtime-snapshot`）：本地子代理在
/// `sessionRuntimeChanged` 里的 `creator` 是 agent 形态，与 `meta.json` 同源
/// （specs/025 FR-002 / AC-7）。默认 `SessionState.creator` 是 `user`，创建时漏写会让
/// 托盘提醒与未读绿灯按「用户会话」处理子代理的完成。
#[test]
fn local_sub_agent_runtime_creator_is_agent_form() {
    let sandbox = Sandbox::new("engine-subagent-creator-form");
    // 与 RT-1 同一条路径：`submit_tool_use("Agent")`（SpinLoop 的真实入口），父会话按 spin
    // 主会话处理，Reply 只进上下文不触发父会话再跑一轮。
    let llm = FakeLlm::start(|_index, body| {
        if is_sub_agent_request(body) {
            return openai_multi_tool_sse(&[(
                "call_reply",
                "Reply",
                r#"{"message":"子代理已完成任务"}"#,
            )]);
        }
        openai_text_sse(&["好"])
    });
    prepare(&sandbox, &llm.base_url, "auto");
    let project = sandbox.workspace.to_string_lossy().to_string();
    let harness = EngineHarness::allow_all();
    let creator = "s-subagent-creator-form";
    history::create_conversation(creator, &project, json!({ "sessionId": creator })).unwrap();
    harness.core.session(creator).lock().unwrap().work_mode = WorkMode::Spin;

    harness
        .core
        .submit_tool_use(
            creator,
            "Agent",
            &json!({ "prompt": "任务", "agentRole": "Master", "description": "节点 1" }),
        )
        .expect("Agent 工具应当起子代理");
    let child = crate::subagent::list_for_creator(creator)
        .last()
        .cloned()
        .expect("子代理应当登记");

    // 取第一条包含该子会话的运行时快照：归属事实在创建时就该写定，不等打开对话
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let mut first_snapshot = None;
    while std::time::Instant::now() < deadline && first_snapshot.is_none() {
        first_snapshot = harness
            .sink
            .events_of("sessionRuntimeChanged")
            .into_iter()
            .find(|event| {
                event["states"]
                    .as_array()
                    .map(|states| {
                        states
                            .iter()
                            .any(|state| state["sessionId"] == child.as_str())
                    })
                    .unwrap_or(false)
            });
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let snapshot = first_snapshot.unwrap_or_else(|| {
        panic!(
            "子代理创建后应出现在 sessionRuntimeChanged 里；实际事件: {:?}",
            harness.sink.event_types()
        )
    });
    let child_entry = snapshot["states"]
        .as_array()
        .unwrap()
        .iter()
        .find(|state| state["sessionId"] == child.as_str())
        .expect("子会话条目");
    let expected = json!({ "kind": "agent", "workspaceId": null, "sessionId": creator });
    assert_eq!(
        child_entry["creator"], expected,
        "本地子代理的运行时 creator 应为 agent 形态（specs/025 FR-002）：漏写会退回默认 user，\
         托盘提醒与未读绿灯据此把它当成用户会话"
    );
    // 与 meta.json 同源（AC-7）：磁盘侧本就是这个形态，两侧不得各执一份
    let metadata = history::load_metadata(&child, &project).expect("子会话 meta.json");
    assert_eq!(
        metadata["creator"],
        json!({ "kind": "agent", "workspaceId": null, "sessionId": creator }),
        "meta.json 的 creator 应为 agent 形态"
    );
    // 树事实不被归属修复改写
    assert_eq!(
        child_entry["parentSessionId"], creator,
        "parentSessionId 仍是父会话 id"
    );

    // 等子代理收尾，避免后台线程跨用例残留
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while std::time::Instant::now() < deadline
        && !harness
            .sink
            .events_of("queryEnd")
            .iter()
            .any(|event| event["sessionId"] == child.as_str())
    {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// spin 语义：同一子代理的 Reply 只响应一次；重复 / 迟到 Reply 不落盘、不入队，
/// 也不会拉起父对话的 LLM 循环（docs/features/user-message-pipeline.md 第 3.3 节）。
#[test]
fn spin_reply_is_consumed_once_and_late_replies_are_ignored() {
    let sandbox = Sandbox::new("engine-spin-reply-once");
    let project = sandbox.workspace.to_string_lossy().to_string();
    config::set_active_workspace(Some(project.clone()));
    let harness = EngineHarness::allow_all();
    history::create_conversation("s1", &project, json!({ "sessionId": "s1" })).unwrap();
    harness.core.session("s1").lock().unwrap().work_mode = WorkMode::Spin;
    harness.core.register_spin_sub_agent("s1", "sub_a");

    harness
        .core
        .deliver_agent_reply("s1", "第一次反馈", "sub_a")
        .unwrap();
    {
        let state = harness.core.session("s1");
        let state = state.lock().unwrap();
        assert_eq!(
            state
                .messages
                .iter()
                .filter(|m| m["silent"] == json!(true))
                .count(),
            1,
            "首条 Reply 落 silent 上下文"
        );
        assert!(state.agent_messages.is_empty());
        assert!(!state.running);
    }

    // 同一子代理的重复 Reply：忽略（不落盘、不入队）
    harness
        .core
        .deliver_agent_reply("s1", "第二次反馈", "sub_a")
        .unwrap();
    // SpinLoop 结束后迟到的 Reply：仍按 spin 语义忽略。work_mode 单向保持 spin；
    // 这里显式写回 normal 锁定「已登记 spin 子代理」的兜底分支。
    harness.core.set_work_mode("s1", WorkMode::Normal);
    harness
        .core
        .deliver_agent_reply("s1", "迟到反馈", "sub_a")
        .unwrap();

    let state = harness.core.session("s1");
    let state = state.lock().unwrap();
    assert_eq!(
        state
            .messages
            .iter()
            .filter(|m| m["silent"] == json!(true))
            .count(),
        1,
        "同一子代理只响应一次"
    );
    assert!(state.agent_messages.is_empty(), "Reply 不得进入消费队列");
    assert!(!state.running, "不得拉起父对话消费循环");
}

/// 登记过的 spin 子代理，其首条 Reply 即使落在 `work_mode = normal` 的理论路径上，
/// 也只落 silent 上下文，不得被当成普通自动消息拉起父对话的 LLM 循环。
#[test]
fn late_first_reply_from_spin_sub_agent_stays_silent() {
    let sandbox = Sandbox::new("engine-spin-late-reply");
    let project = sandbox.workspace.to_string_lossy().to_string();
    config::set_active_workspace(Some(project.clone()));
    let harness = EngineHarness::allow_all();
    history::create_conversation("s1", &project, json!({ "sessionId": "s1" })).unwrap();
    harness.core.session("s1").lock().unwrap().work_mode = WorkMode::Normal;
    harness.core.register_spin_sub_agent("s1", "sub_late");

    harness
        .core
        .deliver_agent_reply("s1", "迟到的反馈", "sub_late")
        .unwrap();

    let state = harness.core.session("s1");
    let state = state.lock().unwrap();
    assert_eq!(
        state
            .messages
            .iter()
            .filter(|m| m["silent"] == json!(true))
            .count(),
        1
    );
    assert!(state.agent_messages.is_empty());
    assert!(!state.running);
}

/// spin 期间父对话禁止用户输入：Core 侧兜底丢弃，不入队、不拉起消费循环。
#[test]
fn user_message_is_dropped_while_spin_mode() {
    let sandbox = Sandbox::new("engine-spin-input");
    let project = sandbox.workspace.to_string_lossy().to_string();
    config::set_active_workspace(Some(project.clone()));
    let harness = EngineHarness::allow_all();
    history::create_conversation("s1", &project, json!({ "sessionId": "s1" })).unwrap();
    harness.core.session("s1").lock().unwrap().work_mode = WorkMode::Spin;

    submit(&harness, "s1", "spin 期间输入", "u-spin");
    // 自动消息（后台 Bash 通知）同样不得入队：Spin 结束后不能被消费循环喂给 LLM
    harness.core.enqueue_bash_notification("s1", "后台任务完成");

    let state = harness.core.session("s1");
    let state = state.lock().unwrap();
    assert!(state.pending_user_message.is_none(), "用户消息不得入队");
    assert!(state.agent_messages.is_empty(), "自动消息不得入队");
    assert!(state.messages.is_empty(), "用户消息不得进上下文");
    assert!(!state.running, "不得拉起消费循环");
}

/// 非用户创建的会话（子代理 / 跨工作区对话）在 Reply 已调用后对用户输入关闭：
/// 排队中的用户消息在唯一出队收口（`take_queued_batch`）就地丢弃，新消息被
/// `on_user_message` 守卫拒收、也不得拉起裸消费循环（US-51 / US-56，
/// docs/features/user-message-pipeline.md 第 3.3 节）。
#[test]
fn reply_called_sub_agent_discards_user_messages() {
    let sandbox = Sandbox::new("engine-sub-reply-gate");
    let project = sandbox.workspace.to_string_lossy().to_string();
    config::set_active_workspace(Some(project.clone()));
    let harness = EngineHarness::allow_all();
    history::create_conversation("sub1", &project, json!({ "sessionId": "sub1" })).unwrap();
    // 本地子代理的内存判据：创建时写 parent_session_id（creator 要等 ensure_loaded 恢复）
    harness
        .core
        .session("sub1")
        .lock()
        .unwrap()
        .parent_session_id = Some("p1".to_string());

    // Reply 前入队的消息：落在队列里等待驱动循环出队（子代理会话不另起裸消费循环）
    submit(&harness, "sub1", "排队消息", "u-q");
    assert!(
        harness
            .core
            .session("sub1")
            .lock()
            .unwrap()
            .pending_user_message
            .is_some(),
        "Reply 前的排队消息应入队"
    );
    assert!(!harness.core.session("sub1").lock().unwrap().running);

    // Reply 投递（去向缺失不影响置位）：对话进入收尾
    let _ = harness
        .core
        .deliver_agent_reply("missing-target", "结果", "sub1");

    // Reply 后的新消息：守卫拒收，队列里仍是 Reply 前那条
    submit(&harness, "sub1", "Reply 后新消息", "u-post");
    {
        let state = harness.core.session("sub1");
        let state = state.lock().unwrap();
        let pending = state
            .pending_user_message
            .as_ref()
            .expect("Reply 前的排队消息应仍在队列");
        assert_eq!(pending.message["message"]["content"], "排队消息");
        assert!(!state.running, "不得由用户消息拉起裸消费循环");
    }

    // 唯一出队收口：排队中的用户消息就地丢弃，不进上下文
    let batch = take_queued_batch(&harness.core.session("sub1"));
    assert!(batch.is_none(), "Reply 后用户队列应被丢弃");
    let state = harness.core.session("sub1");
    let state = state.lock().unwrap();
    assert!(state.pending_user_message.is_none(), "队列应已清空");
    assert!(state.messages.is_empty(), "丢弃的消息不得进上下文");
}

/// 驱动收尾后（催办耗尽 / 中止 / Core 重启恢复）子代理会话拒收用户消息：
/// 不入队、不拉起消费循环。重启后加载的子代理会话按「子代理且非运行态」推导
/// `sub_agent_driver_done`，收尾守卫对恢复出的会话同样成立。
#[test]
fn finished_sub_agent_rejects_user_message() {
    let sandbox = Sandbox::new("engine-sub-finished-guard");
    let project = sandbox.workspace.to_string_lossy().to_string();
    config::set_active_workspace(Some(project.clone()));
    let harness = EngineHarness::allow_all();

    // 进程内存路径：驱动已收尾（run_sub_agent 退出时落标记）
    history::create_conversation("sub1", &project, json!({ "sessionId": "sub1" })).unwrap();
    harness
        .core
        .session("sub1")
        .lock()
        .unwrap()
        .parent_session_id = Some("p1".to_string());
    harness
        .core
        .session("sub1")
        .lock()
        .unwrap()
        .sub_agent_driver_done = true;

    // 重启恢复路径：meta 带本地子代理归属（creator 为 agent 形态），加载即推导收尾
    history::create_sub_agent_metadata(
        "sub2",
        &project,
        "子任务",
        "p1",
        "Master",
        None,
        None,
        WorkViewStorage::Workspace,
    )
    .unwrap();
    harness.core.ensure_loaded("sub2").unwrap();
    assert!(
        harness
            .core
            .session("sub2")
            .lock()
            .unwrap()
            .sub_agent_driver_done,
        "恢复出的子代理会话应推导为已收尾"
    );

    for session_id in ["sub1", "sub2"] {
        submit(&harness, session_id, "结束后的输入", "u-done");
        let state = harness.core.session(session_id);
        let state = state.lock().unwrap();
        assert!(
            state.pending_user_message.is_none(),
            "{session_id}: 收尾后不得入队"
        );
        assert!(!state.running, "{session_id}: 收尾后不得拉起消费循环");
        assert!(
            state.messages.is_empty(),
            "{session_id}: 收尾后不得进上下文"
        );
    }
}

/// abort 两阶段：
/// 前台有工作时只置 `cancel`，后台 Bash 任务保留；前台停下后再次 abort 才中止后台。
#[test]
fn abort_request_stops_foreground_before_background() {
    let sandbox = Sandbox::new("engine-abort-phases");
    let llm = FakeLlm::start(|_index, _body| openai_text_sse(&["ok"]));
    prepare(&sandbox, &llm.base_url, "auto");
    crate::bash_task::reset_for_test();

    let harness = EngineHarness::allow_all();
    let core = Arc::clone(&harness.core);
    // 先建会话，`sync_background` 钩子才找得到它（对齐真实链路：会话先被打开）
    core.session("s1");
    let _task_id = crate::bash_task::spawn_background(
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
                .map(|event| event["states"][0]["backgroundRunning"] == json!(true))
                .unwrap_or(false),
            Duration::from_secs(10),
        ),
        "后台任务应进入快照: {:?}",
        harness.sink.events_of("sessionRuntimeChanged")
    );

    // 前台有工作：第一次 abort 只中止前台，后台任务保留
    core.session("s1").lock().unwrap().running = true;
    core.on_abort("s1");
    assert!(
        core.session("s1")
            .lock()
            .unwrap()
            .cancel
            .load(Ordering::Relaxed),
        "第一阶段应置 cancel"
    );
    assert_eq!(
        crate::bash_task::running_count_for_session("s1"),
        1,
        "第一阶段不应中止后台任务"
    );

    // 前台停下：第二次 abort 命中后台阶段
    {
        let state = core.session("s1");
        let mut state = state.lock().unwrap();
        state.running = false;
        state.cancel.store(false, Ordering::Relaxed);
    }
    core.on_abort("s1");
    assert_eq!(
        crate::bash_task::running_count_for_session("s1"),
        0,
        "第二阶段应中止后台任务"
    );

    crate::bash_task::reset_for_test();
}

#[test]
fn conversation_lifecycle_updates_state_and_metadata() {
    let sandbox = Sandbox::new("engine-lifecycle");
    let workspace = sandbox.workspace.to_string_lossy().to_string();
    config::set_active_workspace(Some(workspace.clone()));
    let harness = EngineHarness::allow_all();

    history::create_conversation("s1", &workspace, json!({ "sessionId": "s1" })).unwrap();
    history::append_message(
        "s1",
        &workspace,
        &json!({ "type": "user", "uuid": "u1", "message": { "role": "user", "content": "hi" } }),
        None,
    )
    .unwrap();

    // 打开：从磁盘载入消息
    harness.core.on_conversation_opened("s1");
    let state = harness.core.session("s1");
    assert_eq!(state.lock().unwrap().messages.len(), 1);
    assert_eq!(state.lock().unwrap().last_uuid.as_deref(), Some("u1"));

    // 重命名：先 titleChanged（宿主据此更新标题栏），再 conversationListChanged
    harness.core.on_conversation_renamed("s1", "新名字");
    assert_eq!(
        history::load_metadata("s1", &workspace).unwrap()["title"],
        "新名字"
    );
    let title = harness.sink.event_of("titleChanged").expect("titleChanged");
    assert_eq!(title["sessionId"], "s1");
    assert_eq!(title["title"], "新名字");
    assert!(harness.sink.event_of("conversationListChanged").is_some());

    // 上下文更新
    harness
        .core
        .on_context_updated("s1", &[json!({ "key": "currentFile", "value": "a.ts" })]);
    assert_eq!(
        history::load_metadata("s1", &workspace).unwrap()["context"]["currentFile"],
        "a.ts"
    );

    // 关闭：置取消位并丢掉运行时状态
    harness.core.on_conversation_closed("s1");
    assert!(harness.core.session_if_exists("s1").is_none());

    // 删除：连文件一起清掉
    harness.core.on_conversation_deleted("s1");
    assert!(history::load_metadata("s1", &workspace).is_none());
}

#[test]
fn deleting_a_conversation_aborts_the_query_and_clears_its_tool_results() {
    let sandbox = Sandbox::new("engine-delete-cleanup");
    let workspace = sandbox.workspace.to_string_lossy().to_string();
    config::set_active_workspace(Some(workspace.clone()));
    let harness = EngineHarness::allow_all();

    history::create_conversation("s1", &workspace, json!({ "sessionId": "s1" })).unwrap();
    history::append_message(
        "s1",
        &workspace,
        &json!({ "type": "user", "uuid": "u1", "message": { "role": "user", "content": "hi" } }),
        None,
    )
    .unwrap();

    // 造两个大工具结果文件：一个属于 s1（要删），一个属于别的会话（要留）
    let dir = config::ensure_project_conversation_dir(&workspace)
        .unwrap()
        .join("tool-results");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("s1__tool-Bash-1.txt"), "big").unwrap();
    std::fs::write(dir.join("s2__tool-Bash-1.txt"), "big").unwrap();

    // 会话正在跑（cancel 未置）时删除：必须先中止，否则运行中的轮次会把文件写回来
    let state = harness.core.session("s1");
    state.lock().unwrap().running = true;

    harness.core.on_conversation_deleted("s1");

    assert!(
        state.lock().unwrap().cancel.load(Ordering::Relaxed),
        "删除会话必须先中止在跑的查询（对齐 releaseSessionResources → abortSessionTree）"
    );
    assert!(harness.core.session_if_exists("s1").is_none());
    assert!(history::load_metadata("s1", &workspace).is_none());
    assert!(!history::messages_path("s1", &workspace).unwrap().exists());
    assert!(
        !dir.join("s1__tool-Bash-1.txt").exists(),
        "会话的大工具结果应一并清理"
    );
    assert!(
        dir.join("s2__tool-Bash-1.txt").exists(),
        "别的会话的文件不能动"
    );
}

#[test]
fn deleting_a_conversation_releases_its_sub_conversations_too() {
    // `conversationDeleted` 先对**闭包里每个会话**跑
    // `releaseSessionResources`（中止 + 卸引擎 + 丢运行时状态），再删盘。
    let sandbox = Sandbox::new("engine-delete-closure");
    let workspace = sandbox.workspace.to_string_lossy().to_string();
    config::set_active_workspace(Some(workspace.clone()));
    let harness = EngineHarness::allow_all();

    for (id, parent) in [("root", None), ("child", Some("root")), ("unrelated", None)] {
        let mut metadata = json!({ "sessionId": id });
        if let Some(parent) = parent {
            metadata["parentSessionId"] = json!(parent);
        }
        history::create_conversation(id, &workspace, metadata).unwrap();
    }
    // 三个会话都在内存里注册过（模拟子代理运行过 / 会话打开过）
    let child = harness.core.session("child");
    child.lock().unwrap().running = true;
    harness.core.session("unrelated");

    harness.core.on_conversation_deleted("root");

    assert!(
        child.lock().unwrap().cancel.load(Ordering::Relaxed),
        "子对话的查询也必须先中止"
    );
    assert!(harness.core.session_if_exists("root").is_none());
    assert!(
        harness.core.session_if_exists("child").is_none(),
        "子对话要一并卸掉"
    );
    assert!(
        harness.core.session_if_exists("unrelated").is_some(),
        "无关会话不能动"
    );
    assert!(history::load_metadata("root", &workspace).is_none());
    assert!(history::load_metadata("child", &workspace).is_none());
    assert!(history::load_metadata("unrelated", &workspace).is_some());
}

#[test]
fn run_consumer_does_not_resurrect_a_dropped_session() {
    let sandbox = Sandbox::new("engine-consumer-no-resurrect");
    let workspace = sandbox.workspace.to_string_lossy().to_string();
    config::set_active_workspace(Some(workspace.clone()));
    let harness = EngineHarness::allow_all();

    let state = harness.core.session("s1");
    state.lock().unwrap().pending_user_message = Some(QueuedUserMessage::plain(json!({
        "type": "user",
        "uuid": "u1",
        "message": { "role": "user", "content": "hi" },
    })));
    state.lock().unwrap().running = true;
    // 会话被关闭 / 删除：运行时状态已丢弃
    harness.core.drop_session("s1");

    run_consumer(Arc::clone(&harness.core), "s1".to_string());

    assert!(
        harness.core.session_if_exists("s1").is_none(),
        "消费循环不得把已丢弃的会话重新建出来"
    );
    assert!(
        harness.sink.events_of("queryBegin").is_empty(),
        "不该再跑任何轮次"
    );
    assert!(
        harness.sink.events_of("queryEnd").is_empty(),
        "没有 queryBegin 就不应有 queryEnd"
    );
}

#[test]
fn rename_and_context_updates_are_noops_without_a_project() {
    let _sandbox = Sandbox::new("engine-no-project");
    let harness = EngineHarness::allow_all();
    harness.core.on_conversation_renamed("ghost", "标题");
    harness
        .core
        .on_context_updated("ghost", &[json!({ "key": "model", "value": "m" })]);
    harness.core.on_conversation_deleted("ghost");
    assert!(harness.sink.event_of("conversationListChanged").is_some());
}

#[test]
fn session_config_changes_update_state_and_persist_model_identity() {
    let sandbox = Sandbox::new("engine-session-config");
    let workspace = sandbox.workspace.to_string_lossy().to_string();
    config::set_active_workspace(Some(workspace.clone()));
    history::create_conversation("s1", &workspace, json!({ "sessionId": "s1" })).unwrap();
    let harness = EngineHarness::allow_all();

    harness.core.on_session_config_changed(
        "s1",
        &json!({ "key": "model", "value": { "provider": "p1", "model": "m1" } }),
    );
    let state = harness.core.session("s1");
    assert_eq!(state.lock().unwrap().model.as_deref(), Some("m1"));
    assert_eq!(state.lock().unwrap().provider.as_deref(), Some("p1"));
    let metadata = history::load_metadata("s1", &workspace).unwrap();
    assert_eq!(metadata["model"], "m1");
    assert_eq!(metadata["context"]["provider"], "p1");

    harness
        .core
        .on_session_config_changed("s1", &json!({ "key": "agentMode", "value": "auto" }));
    assert_eq!(state.lock().unwrap().agent_mode, "auto");

    // 未知 key 只上报不落盘
    harness
        .core
        .on_session_config_changed("s1", &json!({ "key": "thinkingEffort", "value": "off" }));
    assert!(harness.sink.events_of("sessionConfigChanged").len() == 3);

    // 没有 key 的变更直接丢弃
    harness.sink.clear();
    harness
        .core
        .on_session_config_changed("s1", &json!({ "value": "x" }));
    assert!(harness.sink.events().is_empty());

    // model 变更里缺 provider / model 字段时按 None 处理
    harness
        .core
        .on_session_config_changed("s1", &json!({ "key": "model", "value": {} }));
    assert!(state.lock().unwrap().model.is_none());

    // agentMode 非字符串时退化为 manual
    harness
        .core
        .on_session_config_changed("s1", &json!({ "key": "agentMode", "value": 3 }));
    assert_eq!(state.lock().unwrap().agent_mode, "manual");
}

#[test]
fn ensure_loaded_reads_messages_and_session_metadata() {
    let sandbox = Sandbox::new("engine-ensure-loaded");
    let workspace = sandbox.workspace.to_string_lossy().to_string();
    config::set_active_workspace(Some(workspace.clone()));
    history::create_conversation(
        "s1",
        &workspace,
        json!({ "sessionId": "s1", "agentMode": "auto", "model": "m9", "provider": "p9", "creator": { "kind": "user" } }),
    )
    .unwrap();
    history::append_message(
        "s1",
        &workspace,
        &json!({ "type": "user", "uuid": "u1", "message": { "role": "user", "content": "hi" } }),
        None,
    )
    .unwrap();

    let harness = EngineHarness::allow_all();
    harness.core.ensure_loaded("s1").unwrap();
    let state = harness.core.session("s1");
    let state = state.lock().unwrap();
    assert_eq!(state.messages.len(), 1);
    assert_eq!(state.last_uuid.as_deref(), Some("u1"));
    assert_eq!(
        state.agent_mode, "auto",
        "meta.json 的 agentMode 覆盖默认值"
    );
    assert_eq!(state.model.as_deref(), Some("m9"));
    assert_eq!(state.provider.as_deref(), Some("p9"));
    assert_eq!(state.project.as_deref(), Some(workspace.as_str()));
    assert_eq!(
        state.creator,
        crate::engine::SessionCreator::User,
        "creator 从 meta.json 恢复"
    );
}

/// creator 缺失 / 形态不对是数据异常：ensure_loaded 报错不回退（specs/025 FR-002）。
#[test]
fn ensure_loaded_rejects_missing_or_invalid_creator() {
    let sandbox = Sandbox::new("engine-ensure-loaded-creator");
    let workspace = sandbox.workspace.to_string_lossy().to_string();
    config::set_active_workspace(Some(workspace.clone()));
    history::create_conversation(
        "s-no-creator",
        &workspace,
        json!({ "sessionId": "s-no-creator" }),
    )
    .unwrap();
    history::create_conversation(
        "s-bad-creator",
        &workspace,
        json!({ "sessionId": "s-bad-creator", "creator": { "kind": "robot" } }),
    )
    .unwrap();

    let harness = EngineHarness::allow_all();
    assert!(
        harness.core.ensure_loaded("s-no-creator").is_err(),
        "缺 creator 的 meta 加载失败"
    );
    assert!(
        harness.core.ensure_loaded("s-bad-creator").is_err(),
        "creator 形态不对的 meta 加载失败"
    );
}

#[test]
fn ensure_loaded_without_any_workspace_fails() {
    let _sandbox = Sandbox::new("engine-ensure-loaded-error");
    let harness = EngineHarness::allow_all();
    assert!(harness.core.ensure_loaded("s1").is_err());
}

// ==================== 工作模式（workMode，specs/016 FR-004 / FR-005） ====================

#[test]
fn ensure_loaded_restores_work_mode_from_metadata() {
    let sandbox = Sandbox::new("engine-ensure-loaded-work-mode");
    let workspace = sandbox.workspace.to_string_lossy().to_string();
    config::set_active_workspace(Some(workspace.clone()));
    history::create_conversation(
        "spin-s1",
        &workspace,
        json!({ "sessionId": "spin-s1", "workMode": "spin", "creator": { "kind": "user" } }),
    )
    .unwrap();
    history::create_conversation(
        "plain-s1",
        &workspace,
        json!({ "sessionId": "plain-s1", "creator": { "kind": "user" } }),
    )
    .unwrap();

    let harness = EngineHarness::allow_all();
    harness.core.ensure_loaded("spin-s1").unwrap();
    harness.core.ensure_loaded("plain-s1").unwrap();
    assert_eq!(
        harness.core.session("spin-s1").lock().unwrap().work_mode,
        WorkMode::Spin,
        "meta.json 的 workMode=spin 在加载时恢复"
    );
    assert_eq!(
        harness.core.session("plain-s1").lock().unwrap().work_mode,
        WorkMode::Normal,
        "无 workMode 字段的存量会话按 normal"
    );
}

#[test]
fn set_work_mode_persists_metadata_and_broadcasts() {
    let sandbox = Sandbox::new("engine-set-work-mode");
    let workspace = sandbox.workspace.to_string_lossy().to_string();
    config::set_active_workspace(Some(workspace.clone()));
    history::create_conversation("s1", &workspace, json!({ "sessionId": "s1" })).unwrap();

    let harness = EngineHarness::allow_all();
    // 先登记会话（set_work_mode 只对已登记会话生效，不复活 / 不隐式建档）
    let _ = harness.core.session("s1");
    harness.core.set_work_mode("s1", WorkMode::Spin);
    {
        let state = harness.core.session("s1");
        assert_eq!(state.lock().unwrap().work_mode, WorkMode::Spin);
    }
    let metadata = history::load_metadata("s1", &workspace).expect("meta.json");
    assert_eq!(
        metadata["workMode"],
        json!("spin"),
        "进入 spin 落盘 meta.json"
    );
    let events = harness.sink.events_of("workModeChanged");
    assert_eq!(
        events.len(),
        1,
        "进入 spin 广播一次 workModeChanged: {:?}",
        events
    );
    assert_eq!(events[0]["sessionId"], json!("s1"));
    assert_eq!(events[0]["workMode"], json!("spin"));

    harness.core.set_work_mode("s1", WorkMode::Normal);
    let metadata = history::load_metadata("s1", &workspace).expect("meta.json");
    assert_eq!(
        metadata["workMode"],
        json!("normal"),
        "写入点对两种值都落盘（生产路径只写 spin）"
    );
    assert_eq!(harness.sink.events_of("workModeChanged").len(), 2);
}

#[test]
fn set_work_mode_skips_deleted_sessions() {
    let _sandbox = Sandbox::new("engine-set-work-mode-deleted");
    let harness = EngineHarness::allow_all();
    // 会话未登记（等价于已删除）：不建档、不广播
    harness.core.set_work_mode("ghost", WorkMode::Spin);
    assert!(
        harness.sink.event_of("workModeChanged").is_none(),
        "不复活已删除的会话"
    );
}

#[test]
fn abort_does_not_exit_restored_spin_mode_of_idle_session() {
    let sandbox = Sandbox::new("engine-abort-restored-spin");
    let workspace = sandbox.workspace.to_string_lossy().to_string();
    config::set_active_workspace(Some(workspace.clone()));
    history::create_conversation(
        "s1",
        &workspace,
        json!({ "sessionId": "s1", "workMode": "spin", "creator": { "kind": "user" } }),
    )
    .unwrap();

    let harness = EngineHarness::allow_all();
    // 重启后加载：恢复出 spin 态、会话空闲（无运行中的 SpinLoop）
    harness.core.ensure_loaded("s1").unwrap();
    harness.core.on_abort("s1");

    assert_eq!(
        harness.core.session("s1").lock().unwrap().work_mode,
        WorkMode::Spin,
        "spin 单向：空闲的恢复态也不退出"
    );
    let metadata = history::load_metadata("s1", &workspace).expect("meta.json");
    assert_eq!(metadata["workMode"], json!("spin"), "meta.json 保持 spin");
    assert!(
        harness.sink.event_of("workModeChanged").is_none(),
        "不广播退出事件"
    );
}

/// 运行中的 spin 没有 query engine：abort 的中止范围是运行中的子代理（递归），
/// 而不是「只置父 cancel、把子代理留在后台继续跑」。
#[test]
fn abort_during_running_spin_aborts_sub_agents() {
    let sandbox = Sandbox::new("engine-abort-running-spin");
    let workspace = sandbox.workspace.to_string_lossy().to_string();
    config::set_active_workspace(Some(workspace.clone()));
    history::create_conversation("s1", &workspace, json!({ "sessionId": "s1" })).unwrap();

    let harness = EngineHarness::allow_all();
    let parent = harness.core.session("s1");
    {
        let mut state = parent.lock().unwrap();
        state.work_mode = WorkMode::Spin;
        // SpinLoop 占着消费循环：父会话非空闲，快照里的 queryRunning 为真
        state.running = true;
    }
    crate::subagent::register("sub_a", "s1");
    let child = harness.core.session("sub_a");
    child.lock().unwrap().running = true;

    harness.core.on_abort("s1");

    assert!(
        parent.lock().unwrap().cancel.load(Ordering::Relaxed),
        "父会话置 cancel，SpinLoop 在下一个检查点停下"
    );
    assert!(
        child.lock().unwrap().cancel.load(Ordering::Relaxed),
        "子代理被递归中止"
    );
    assert_eq!(
        parent.lock().unwrap().work_mode,
        WorkMode::Spin,
        "spin 单向：运行中的中止也不退出"
    );

    // 收尾：Harness 的 Drop 会等所有会话深度空闲，别让手工置的 running 拖满超时
    parent.lock().unwrap().running = false;
    child.lock().unwrap().running = false;
    crate::subagent::reset_for_test();
}

/// spin 子对话不支持 abort（`docs/features/abort-button.md` FR-002）：以 spin 会话为
/// 创建者的子代理收到 `abortRequested` 按 no-op 处理——它的生命周期由 SpinLoop 拥有，
/// 单独中止只会触发无 `Reply` 重试、再起一个新子对话，等效 abort 失效。
#[test]
fn abort_request_for_spin_sub_agent_is_no_op() {
    let sandbox = Sandbox::new("engine-abort-spin-sub-agent");
    let workspace = sandbox.workspace.to_string_lossy().to_string();
    config::set_active_workspace(Some(workspace.clone()));
    history::create_conversation("s1", &workspace, json!({ "sessionId": "s1" })).unwrap();

    let harness = EngineHarness::allow_all();
    let parent = harness.core.session("s1");
    parent.lock().unwrap().work_mode = WorkMode::Spin;
    crate::subagent::register("sub_a", "s1");
    let child = harness.core.session("sub_a");
    child.lock().unwrap().running = true;

    harness.core.on_abort("sub_a");

    assert!(
        !child.lock().unwrap().cancel.load(Ordering::Relaxed),
        "spin 子对话的 abort 请求被丢弃：子代理不被中止"
    );
    assert!(
        !parent.lock().unwrap().cancel.load(Ordering::Relaxed),
        "父会话（spin）也不受波及"
    );
    assert_eq!(
        parent.lock().unwrap().work_mode,
        WorkMode::Spin,
        "spin 单向：workMode 不变"
    );

    // 收尾：Harness 的 Drop 会等所有会话深度空闲，别让手工置的 running 拖满超时
    child.lock().unwrap().running = false;
    crate::subagent::reset_for_test();
}

// ==================== 消费循环 ====================

#[test]
fn user_message_without_session_id_is_dropped() {
    let _sandbox = Sandbox::new("engine-no-session");
    let harness = EngineHarness::allow_all();
    harness.core.on_user_message(&json!({ "content": "hi" }));
    let log = harness.sink.event_of("log").expect("log event");
    assert!(
        log["message"]
            .as_str()
            .unwrap()
            .contains("without sessionId"),
        "got {log}"
    );
}

#[test]
fn run_consumer_stops_when_cancelled() {
    let _sandbox = Sandbox::new("engine-consumer-cancel");
    let harness = EngineHarness::allow_all();
    let state = harness.core.session("s1");
    {
        let mut state = state.lock().unwrap();
        state.pending_user_message = Some(QueuedUserMessage::plain(json!({ "type": "user" })));
        state.running = true;
        state.cancel.store(true, Ordering::Relaxed);
    }

    run_consumer(Arc::clone(&harness.core), "s1".to_string());

    let state = state.lock().unwrap();
    assert!(state.pending_user_message.is_none(), "取消时清空待处理队列");
    assert!(!state.running);
    // 消费循环一旦启动就发一对 queryBegin / queryEnd，中止也照发。
    assert_eq!(harness.sink.events_of("queryBegin").len(), 1);
    assert_eq!(harness.sink.events_of("queryEnd").len(), 1);
}

// ==================== 排队消息撤回（`queuedMessageDiscarded`）====================

/// 撤回排队中的 `@` 消息：随消息一起算出的 reminder 必须同生共死。
///
/// 与 `mention_message_flushed_mid_turn_keeps_its_reminder` 同族：reminder 是「这条消息的
/// 处置结果」而不是会话级残留。消息被撤回 / 被新消息替换后，旧 reminder 不得挂到下一批
/// 用户消息上。
#[test]
fn discarded_mention_message_also_drops_its_reminder() {
    let _sandbox = Sandbox::new("engine-discard-mention-reminder");
    let harness = EngineHarness::allow_all();
    let state = harness.core.session("s1");
    {
        let mut state = state.lock().unwrap();
        // 入队即带处置：reminder 挂在消息自己身上，不落会话状态
        state.pending_user_message = Some(QueuedUserMessage {
            message: json!({
                "type": "user",
                "message": { "role": "user", "content": "@HOST:/b 把这件事做了" },
                "uuid": "u-mention",
                "timestamp": 1,
            }),
            builtin: None,
            injection: classify_injection("@HOST:/b 把这件事做了", ""),
        });
        state.running = true;
    }
    assert!(
        state
            .lock()
            .unwrap()
            .pending_user_message
            .as_ref()
            .and_then(|queued| queued.injection.mention_reminder.clone())
            .is_some(),
        "前置：@ 消息应自带 reminder"
    );

    harness.core.on_queued_message_discarded("s1", "u-mention");

    // 先取快照再断言：断言失败时不能持有会话锁，否则 EngineHarness 收尾与工作线程
    // 抢锁会中断进程（既有用例同样在作用域内取快照）。
    let pending_message = state.lock().unwrap().pending_user_message.is_some();
    assert!(!pending_message, "撤回后消息与它的 reminder 一并离开队列");
}

/// 撤回排队中的用户消息（webview 排队项的
/// 「编辑 / 删除」，`docs/features/user-message-pipeline.md` FR-003）。
#[test]
fn queued_message_is_discarded_by_uuid() {
    let _sandbox = Sandbox::new("engine-discard-queued");
    let harness = EngineHarness::allow_all();
    let state = harness.core.session("s1");
    {
        let mut state = state.lock().unwrap();
        // 处置随消息走：Skill 待注入不再是会话侧槽位
        state.pending_user_message = Some(QueuedUserMessage {
            message: json!({
                "type": "user",
                "message": { "role": "user", "content": "/spin design" },
                "uuid": "u1",
                "timestamp": 1,
            }),
            builtin: None,
            injection: UserMessageInjection {
                mention_reminder: None,
                skill: Some(SkillInjection {
                    skill_name: "spin".to_string(),
                    skill_args: String::new(),
                }),
            },
        });
        state.running = true;
    }

    harness.core.on_queued_message_discarded("s1", "u1");

    let state = state.lock().unwrap();
    assert!(
        state.pending_user_message.is_none(),
        "uuid 配对时丢弃排队消息"
    );
    // 消息带着自己的处置一起被丢弃：不存在残留到下一批的注入
    assert!(state.pending_user_message.is_none(), "消息与注入一并清除");
    // 不置 cancel：撤回排队项不打断正在运行的查询（区别于 abort 第一阶段）
    assert!(!state.cancel.load(Ordering::Relaxed), "撤回不置 cancel");
}

#[test]
fn queued_message_discard_is_a_noop_on_uuid_mismatch() {
    let _sandbox = Sandbox::new("engine-discard-queued-mismatch");
    let harness = EngineHarness::allow_all();
    let state = harness.core.session("s1");
    {
        let mut state = state.lock().unwrap();
        state.pending_user_message = Some(QueuedUserMessage::plain(json!({
            "type": "user",
            "message": { "role": "user", "content": "排队消息" },
            "uuid": "u1",
            "timestamp": 1,
        })));
    }

    // uuid 不匹配（已被消费 / 被更新的排队消息替换）与未知会话：都不动
    harness.core.on_queued_message_discarded("s1", "u-other");
    harness.core.on_queued_message_discarded("s-missing", "u1");

    let state = state.lock().unwrap();
    assert!(state.pending_user_message.is_some(), "uuid 不匹配时不动");
}

#[test]
fn run_consumer_reports_turn_failures_as_system_messages() {
    let _sandbox = Sandbox::new("engine-consumer-error");
    let harness = EngineHarness::allow_all();
    let state = harness.core.session("s1");
    {
        let mut state = state.lock().unwrap();
        state.project = Some("D:/repo".to_string());
        state.pending_user_message = Some(QueuedUserMessage::plain(json!({
            "type": "user",
            "uuid": "u1",
            "message": { "role": "user", "content": "hi" },
        })));
        state.running = true;
    }

    run_consumer(Arc::clone(&harness.core), "s1".to_string());

    let message = harness.sink.event_of("message").expect("system message");
    assert_eq!(message["data"]["role"], "system");
    // LLM 错误模板逐字锁定
    let content = message["data"]["content"].as_str().unwrap();
    assert!(content.contains("❌ **LLM API Error**"), "got {message}");
    assert!(content.contains("```"), "got {message}");
    assert!(content.contains("settings.json"), "got {message}");
    // 一次性通知（`docs/hosts/webview-ui.md` 第 11 节）：记进 meta.json 的
    // `onceMessage`，`<sid>.jsonl` 无记录；类别标记 `llmError` 供 UI 渲染重试
    // 按钮（specs/036 FR-001），meta 与事件载荷同源
    assert_eq!(message["data"]["once"], true);
    assert_eq!(message["data"]["noticeKind"], "llmError");
    let metadata = history::load_metadata("s1", "D:/repo").expect("meta");
    assert_eq!(metadata["onceMessage"]["role"], "system");
    assert_eq!(metadata["onceMessage"]["content"], content);
    assert_eq!(metadata["onceMessage"]["noticeKind"], "llmError");
    assert!(
        !history::load_messages("s1", "D:/repo")
            .iter()
            .any(|message| message["type"] == "system"),
        "LLM 错误提示不得写进 jsonl"
    );
    assert!(!state.lock().unwrap().running);
}

#[test]
fn query_retry_requested_reruns_query_without_persisting_new_messages() {
    // specs/036 FR-003：空闲重试以既有上下文重跑一轮——不追加、不落盘任何新消息
    let sandbox = Sandbox::new("engine-query-retry-success");
    let workspace = sandbox.workspace.to_string_lossy().to_string();

    // 失败轮次的遗留现场：用户消息已落盘、之后没有 assistant 回复
    history::create_conversation("s1", &workspace, json!({ "sessionId": "s1" })).unwrap();
    history::append_message(
        "s1",
        &workspace,
        &json!({
            "type": "user",
            "uuid": "u1",
            "message": { "role": "user", "content": "会失败的提问" }
        }),
        None,
    )
    .unwrap();

    let requests: Arc<std::sync::Mutex<Vec<serde_json::Value>>> =
        Arc::new(std::sync::Mutex::new(Vec::new()));
    let requests_writer = Arc::clone(&requests);
    let llm = FakeLlm::start(move |_, payload| {
        requests_writer.lock().unwrap().push(payload.clone());
        openai_text_sse(&["重试成功"])
    });
    prepare(&sandbox, &llm.base_url, "auto");

    let harness = EngineHarness::allow_all();
    harness.core.on_conversation_opened("s1");

    harness.core.on_query_retry_requested("s1");
    assert!(harness.wait_query_end());

    // LLM 恰好收到重试请求（一次查询，无用户消息重复进入）
    assert_eq!(requests.lock().unwrap().len(), 1, "重试应恰好发起一次查询");
    // 不新增用户消息节点（AC-4）：落盘里仍是失败轮次那一条；本轮的 assistant
    // 回复照常落盘（AC-7 与常规轮次一致）
    let messages = history::load_messages("s1", &workspace);
    let user_messages: Vec<_> = messages
        .iter()
        .filter(|message| message["type"] == "user")
        .collect();
    assert_eq!(user_messages.len(), 1, "重试不得重复落盘用户消息");
    assert_eq!(user_messages[0]["uuid"], "u1");
    assert!(messages
        .iter()
        .any(|message| message["type"] == "assistant"));
    assert!(!harness.core.session("s1").lock().unwrap().running);
}

#[test]
fn query_retry_requested_is_dropped_while_busy() {
    // specs/036 FR-003：忙碌（查询运行中）时丢弃——幂等忽略，不登记槽位、不拉起循环
    let sandbox = Sandbox::new("engine-query-retry-busy");
    let llm = FakeLlm::fixed(openai_text_sse(&["不应到达"]));
    prepare(&sandbox, &llm.base_url, "auto");

    let harness = EngineHarness::allow_all();
    let state = harness.core.session("s1");
    {
        let mut state = state.lock().unwrap();
        state.project = Some(sandbox.workspace.to_string_lossy().to_string());
        state.running = true;
    }

    harness.core.on_query_retry_requested("s1");

    assert!(
        !state.lock().unwrap().pending_retry,
        "忙碌时不得登记重试槽位"
    );
    assert!(state.lock().unwrap().running);
    // 没有消费循环被拉起：留一个观察窗口，确认 queryBegin 不出现
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert!(
        harness.sink.event_of("queryBegin").is_none(),
        "忙碌丢弃不得拉起消费循环"
    );
}

#[test]
fn query_retry_failure_replaces_the_previous_once_notice() {
    // specs/036 FR-003 + specs/014 AC-7：重试再败 → 新 once 替换旧通知（meta 覆盖）
    let sandbox = Sandbox::new("engine-query-retry-failure");
    let workspace = sandbox.workspace.to_string_lossy().to_string();
    // 不可达端口：LLM 请求按既有 3 次重试语义失败
    prepare(&sandbox, "http://127.0.0.1:9", "auto");

    // 上一轮失败遗留的旧通知
    history::save_once_message(
        "s1",
        &workspace,
        &json!({ "role": "system", "content": "旧通知" }),
    )
    .unwrap();

    let harness = EngineHarness::allow_all();
    {
        let state = harness.core.session("s1");
        state.lock().unwrap().project = Some(workspace.clone());
    }

    harness.core.on_query_retry_requested("s1");
    assert!(
        harness.wait_for(
            |sink| sink.event_types().iter().any(|kind| kind == "queryEnd"),
            Duration::from_secs(30),
        ),
        "重试轮次应发 queryEnd"
    );

    let message = harness.sink.event_of("message").expect("重试失败回显");
    assert_eq!(message["data"]["once"], true);
    assert_eq!(message["data"]["noticeKind"], "llmError");
    let metadata = history::load_metadata("s1", &workspace).expect("meta");
    assert_eq!(metadata["onceMessage"]["role"], "system");
    assert!(
        metadata["onceMessage"]["content"]
            .as_str()
            .unwrap()
            .contains("❌ **LLM API Error**"),
        "新通知应替换旧通知: {}",
        metadata["onceMessage"]
    );
    assert_eq!(metadata["onceMessage"]["noticeKind"], "llmError");
}

#[test]
fn compact_requested_while_busy_marks_pending_in_runtime_snapshot() {
    // 会话非空闲时请求压缩：登记「待压缩」并经运行时快照的 `pendingCompact`
    // 告知 UI（`docs/features/compaction.md` FR-002）；不再发 once 消息
    let sandbox = Sandbox::new("engine-compact-queued");
    let workspace = sandbox.workspace.to_string_lossy().to_string();
    config::set_active_workspace(Some(workspace));
    let harness = EngineHarness::allow_all();

    {
        let session = harness.core.session("s1");
        let mut state = session.lock().unwrap();
        // 可压缩：边界之后的消息数必须超过保留阈值（30）
        state.messages.push(json!({
            "type": "user",
            "message": { "role": "user", "content": "你好" },
            "uuid": "u-1",
        }));
        for index in 0..31 {
            state.messages.push(json!({
                "type": "assistant",
                "message": {
                    "role": "assistant",
                    "content": [{ "type": "text", "text": format!("m{index}") }],
                },
                "uuid": format!("a-{index}"),
            }));
        }
        state.persisted_count = state.messages.len();
        // 非空闲：命中「登记待压缩」分支
        state.running = true;
    }
    harness.core.request_compact("s1");

    assert!(
        harness.sink.events_of("message").is_empty(),
        "排队提示不再走 message 事件: {:?}",
        harness.sink.events_of("message")
    );
    assert!(compact::is_pending_compact("s1"));
    let runtime = harness
        .sink
        .events_of("sessionRuntimeChanged")
        .into_iter()
        .last()
        .expect("runtime snapshot");
    let entry = runtime["states"]
        .as_array()
        .expect("states")
        .iter()
        .find(|state| state["sessionId"] == "s1")
        .expect("s1 in runtime snapshot");
    assert_eq!(entry["pendingCompact"], true, "待压缩进运行时快照");
    assert_eq!(entry["idle"], false, "会话仍非空闲");

    // 重复请求不重复登记、不重复推送
    let snapshots = harness.sink.events_of("sessionRuntimeChanged").len();
    harness.core.request_compact("s1");
    assert_eq!(
        harness.sink.events_of("sessionRuntimeChanged").len(),
        snapshots,
        "重复请求不应再次推送快照"
    );

    // 待压缩标记是进程级静态状态：清理掉，不泄漏给同二进制的其它用例
    compact::unmark_pending_compact("s1");
}

// ==================== 完整轮次（假 LLM）====================

#[test]
fn full_turn_with_a_tool_call_emits_events_and_persists_messages() {
    let sandbox = Sandbox::new("engine-turn-tool");
    let llm = FakeLlm::start(|index, _| {
        if index == 0 {
            openai_tool_sse(
                "call_1",
                "Bash",
                r#"{"command":"echo tool-ok", "description": "test command"}"#,
            )
        } else {
            openai_text_sse(&["完成"])
        }
    });
    prepare(&sandbox, &llm.base_url, "auto");
    let workspace = sandbox.workspace.to_string_lossy().to_string();
    history::create_conversation("s1", &workspace, json!({ "sessionId": "s1", "title": "" }))
        .unwrap();

    let harness = EngineHarness::allow_all();
    submit(&harness, "s1", "跑一下", "u-1");
    assert!(
        harness.wait_query_end(),
        "轮次未结束: {:?}",
        harness.sink.event_types()
    );

    let types = harness.sink.event_types();
    for expected in [
        "queryBegin",
        "aiBegin",
        "toolCall",
        "toolArgsUpdated",
        "toolResult",
        "aiEnd",
        "queryEnd",
    ] {
        assert!(
            types.iter().any(|kind| kind == expected),
            "缺少 {expected}: {types:?}"
        );
    }

    let call = harness.sink.event_of("toolCall").unwrap();
    assert_eq!(call["toolName"], "Bash");
    assert_eq!(call["toolUseId"], "call_1");
    let args = harness.sink.event_of("toolArgsUpdated").unwrap();
    assert_eq!(args["args"]["command"], "echo tool-ok");

    let result = harness.sink.event_of("toolResult").unwrap();
    assert_eq!(result["status"], "success");
    assert!(
        result["output"].as_str().unwrap().contains("tool-ok"),
        "got {result}"
    );

    // 落盘：用户消息 + assistant(tool_use) + tool_result + assistant(文本)
    let messages = history::load_messages("s1", &workspace);
    assert_eq!(messages.len(), 4, "got {messages:?}");
    assert_eq!(messages[0]["uuid"], "u-1");
    assert_eq!(messages[1]["message"]["content"][0]["type"], "tool_use");
    assert_eq!(messages[2]["message"]["content"][0]["type"], "tool_result");
    assert_eq!(messages[3]["message"]["content"][0]["text"], "完成");

    // 标题由首条用户消息推导
    assert_eq!(
        history::load_metadata("s1", &workspace).unwrap()["title"],
        "跑一下"
    );
    // 只在改名（conversationRenamed）时发 titleChanged，新消息推导标题不发
    assert!(harness.sink.event_of("titleChanged").is_none());
    assert_eq!(
        history::load_metadata("s1", &workspace).unwrap()["messageCount"],
        4
    );
    // `conversationListChanged` 每条消息落盘后各发一次（用户 + assistant + tool_result
    // + assistant = 4 次）
    assert_eq!(
        harness.sink.events_of("conversationListChanged").len(),
        4,
        "每条消息落盘各发一次"
    );
}

/// 命中「`cd` + `sed` 读 / 改文件」判据的 Bash 轮次：提醒不进 tool_result，而是紧跟
/// 该批工具结果落一条 silent 消息（`docs/features/background-bash.md` FR-009）——
/// 模型读得到，UI 消息流与回放看不到。
#[test]
fn sed_read_command_injects_a_silent_reminder_after_the_tool_result() {
    let sandbox = Sandbox::new("engine-sed-read-reminder");
    std::fs::write(sandbox.workspace.join("note.txt"), "alpha\nbeta\n").expect("write fixture");
    let llm = FakeLlm::start(|index, _| {
        if index == 0 {
            openai_tool_sse(
                "call_1",
                "Bash",
                r#"{"command":"sed -n 1p note.txt", "description": "read with sed"}"#,
            )
        } else {
            openai_text_sse(&["完成"])
        }
    });
    prepare(&sandbox, &llm.base_url, "auto");
    let workspace = sandbox.workspace.to_string_lossy().to_string();
    history::create_conversation("s1", &workspace, json!({ "sessionId": "s1", "title": "" }))
        .unwrap();

    let harness = EngineHarness::allow_all();
    submit(&harness, "s1", "看一眼", "u-1");
    assert!(
        harness.wait_query_end(),
        "轮次未结束: {:?}",
        harness.sink.event_types()
    );

    // 工具结果只有命令输出，不带提醒
    let result = harness.sink.event_of("toolResult").expect("toolResult");
    let output = result["output"].as_str().unwrap_or_default();
    assert!(output.contains("alpha"), "命令照常执行：{output}");
    assert!(
        !output.contains("Reminder") && !output.contains("[reminder]"),
        "提醒不该混在工具结果里：{output}"
    );

    // 落盘顺序：用户消息 → assistant(tool_use) → tool_result → silent reminder →
    // assistant(文本)
    let messages = history::load_messages("s1", &workspace);
    assert_eq!(messages.len(), 5, "got {messages:?}");
    let reminder = &messages[3];
    assert_eq!(reminder["type"], json!("user"));
    assert_eq!(reminder["silent"], json!(true), "reminder 必须是 silent");
    assert_eq!(
        reminder["origin"],
        json!("agent"),
        "reminder 是系统自动消息"
    );
    assert_eq!(
        reminder["message"]["content"],
        json!(crate::tools::BASH_SED_READ_REMINDER)
    );

    // silent 消息不向 UI 回显（只刷 `conversationListChanged`）
    for message_event in harness.sink.events_of("message") {
        assert!(
            !message_event.to_string().contains("Reminder"),
            "silent reminder 不该发 message 事件：{message_event}"
        );
    }
    assert_eq!(
        history::load_metadata("s1", &workspace).unwrap()["messageCount"],
        5,
        "reminder 计入 messageCount"
    );
}

/// 未预建会话文件时，第一条用户消息负责创建 `meta.json` + `.jsonl`，
/// 并用首条用户消息生成标题（`conversationStarted` 不再预先建档）。
#[test]
fn first_user_message_creates_the_conversation_files() {
    let sandbox = Sandbox::new("engine-first-message-creates-files");
    let llm = FakeLlm::start(|_index, _| openai_text_sse(&["收到"]));
    prepare(&sandbox, &llm.base_url, "auto");
    let workspace = sandbox.workspace.to_string_lossy().to_string();
    assert!(
        history::load_metadata("s1", &workspace).is_none(),
        "测试前提：会话尚未建档"
    );

    let harness = EngineHarness::allow_all();
    submit(&harness, "s1", "帮我看看这个文件", "u-1");
    assert!(
        harness.wait_query_end(),
        "轮次未结束: {:?}",
        harness.sink.event_types()
    );

    let metadata = history::load_metadata("s1", &workspace).expect("meta.json 应被创建");
    assert_eq!(metadata["title"], "帮我看看这个文件");
    assert_eq!(metadata["sessionId"], "s1");
    assert_eq!(metadata["project"], workspace);
    // 用户 prompt 发起的会话建档即写 creator=user（specs/025 FR-002）
    assert_eq!(metadata["creator"], json!({ "kind": "user" }));
    assert!(history::messages_path("s1", &workspace).unwrap().is_file());
    // 用户消息 + assistant 回复
    assert_eq!(history::load_messages("s1", &workspace).len(), 2);
    // 不再产生 sessionCreated（那是 conversationStarted 旧行为）
    assert!(harness.sink.event_of("sessionCreated").is_none());
    // 也不产生 titleChanged：落盘只发 `conversationListChanged`，`titleChanged` 仅在改名时发。
    assert!(harness.sink.event_of("titleChanged").is_none());
}

/// 首条消息取不到文本时，标题兜底 `New Conversation`。
#[test]
fn first_user_message_without_text_falls_back_to_new_conversation() {
    let sandbox = Sandbox::new("engine-first-message-empty-title");
    let llm = FakeLlm::start(|_index, _| openai_text_sse(&["好的"]));
    prepare(&sandbox, &llm.base_url, "auto");
    let workspace = sandbox.workspace.to_string_lossy().to_string();

    let harness = EngineHarness::allow_all();
    submit(&harness, "s1", "", "u-1");
    assert!(
        harness.wait_query_end(),
        "轮次未结束: {:?}",
        harness.sink.event_types()
    );

    assert_eq!(
        history::load_metadata("s1", &workspace).unwrap()["title"],
        "New Conversation"
    );
}

/// 已建档但还没有消息（messageCount === 0）时，首条用户消息**不**覆盖已有标题
/// （对齐 `updateMetadataForNewMessage`：meta.json 已有标题——用户重命名 /
/// 智能命名 / spin 改名先落盘——则保留，首条消息只在尚无标题时生成推导标题）。
#[test]
fn first_user_message_preserves_preexisting_title() {
    let sandbox = Sandbox::new("engine-first-message-preserves-title");
    let llm = FakeLlm::start(|_index, _| openai_text_sse(&["好的"]));
    prepare(&sandbox, &llm.base_url, "auto");
    let workspace = sandbox.workspace.to_string_lossy().to_string();
    history::create_conversation(
        "s1",
        &workspace,
        json!({ "sessionId": "s1", "title": "旧标题", "messageCount": 0 }),
    )
    .unwrap();

    let harness = EngineHarness::allow_all();
    submit(&harness, "s1", "帮我看看这个文件", "u-1");
    assert!(
        harness.wait_query_end(),
        "轮次未结束: {:?}",
        harness.sink.event_types()
    );

    assert_eq!(
        history::load_metadata("s1", &workspace).unwrap()["title"],
        "旧标题"
    );
}

/// 已经有消息的会话（messageCount > 0）改名后，后续消息不得覆盖标题
/// （对齐 `updateMetadataForNewMessage`：已有消息或有显式标题时都不更新）。
#[test]
fn rename_after_messages_is_preserved_on_later_turns() {
    let sandbox = Sandbox::new("engine-rename-preserved");
    let llm = FakeLlm::start(|_index, _| openai_text_sse(&["好的"]));
    prepare(&sandbox, &llm.base_url, "auto");
    let workspace = sandbox.workspace.to_string_lossy().to_string();
    history::create_conversation(
        "s1",
        &workspace,
        json!({ "sessionId": "s1", "title": "新名字", "messageCount": 2 }),
    )
    .unwrap();

    let harness = EngineHarness::allow_all();
    submit(&harness, "s1", "再来一轮", "u-1");
    assert!(
        harness.wait_query_end(),
        "轮次未结束: {:?}",
        harness.sink.event_types()
    );

    assert_eq!(
        history::load_metadata("s1", &workspace).unwrap()["title"],
        "新名字"
    );
}

/// Read 图片：tool_result 的 `content` 是 image content block 数组（不是 base64 文本），
/// 模型才能直接看到图片。
#[test]
fn image_read_is_returned_as_an_image_content_block() {
    let sandbox = Sandbox::new("engine-image-read");
    let llm = FakeLlm::start(|index, _| {
        if index == 0 {
            openai_tool_sse("call_img", "Read", r#"{"file_path":"pic.png"}"#)
        } else {
            openai_text_sse(&["看到了"])
        }
    });
    prepare(&sandbox, &llm.base_url, "auto");
    let workspace = sandbox.workspace.to_string_lossy().to_string();
    let bytes = minimal_png_bytes();
    std::fs::write(sandbox.workspace.join("pic.png"), &bytes).unwrap();
    history::create_conversation("s1", &workspace, json!({ "sessionId": "s1", "title": "" }))
        .unwrap();

    let harness = EngineHarness::allow_all();
    submit(&harness, "s1", "看图", "u-1");
    assert!(
        harness.wait_query_end(),
        "轮次未结束: {:?}",
        harness.sink.event_types()
    );

    let result = harness.sink.event_of("toolResult").expect("toolResult");
    assert_eq!(result["status"], "success");
    // UI 事件的 `output` 是 string：数组 content 上报 `'[Image]'`
    // （图片本体只进 tool_result block）。
    assert_eq!(
        result["output"], "[Image]",
        "图片的 UI 输出应为 [Image]: {result}"
    );

    // 落盘的 tool_result block 同样是数组（LLM 上下文里就是 image block）
    let messages = history::load_messages("s1", &workspace);
    assert_eq!(messages[2]["message"]["content"][0]["type"], "tool_result");
    assert_eq!(
        messages[2]["message"]["content"][0]["content"][0]["type"],
        "image"
    );
}

#[test]
fn orphan_tool_use_is_backfilled_with_a_cancelled_tool_result_on_load() {
    // 崩溃恢复：磁盘上只有 assistant 的 tool_use、没有 tool_result 时，
    // `ensure_loaded` 必须补一条「会话中断」的取消结果，否则下一轮 Anthropic 请求会因 tool_use 未配对而 400。
    let sandbox = Sandbox::new("engine-orphan-tool-use");
    let bodies = Arc::new(Mutex::new(Vec::<Value>::new()));
    let captured = Arc::clone(&bodies);
    let llm = FakeLlm::start(move |_index, body| {
        captured.lock().unwrap().push(body.clone());
        openai_text_sse(&["好的"])
    });
    prepare(&sandbox, &llm.base_url, "auto");
    let workspace = sandbox.workspace.to_string_lossy().to_string();
    history::create_conversation("s1", &workspace, json!({ "sessionId": "s1", "title": "t" }))
        .unwrap();
    history::append_message(
        "s1",
        &workspace,
        &json!({
            "type": "assistant",
            "uuid": "a1",
            "message": {
                "role": "assistant",
                "content": [
                    { "type": "tool_use", "id": "call_orphan", "name": "Bash", "input": { "command": "ls", "description": "test command" } },
                ],
            },
        }),
        None,
    )
    .unwrap();

    let harness = EngineHarness::allow_all();
    submit(&harness, "s1", "继续", "u-1");
    assert!(
        harness.wait_query_end(),
        "轮次未结束: {:?}",
        harness.sink.event_types()
    );

    let bodies = bodies.lock().unwrap();
    assert_eq!(bodies.len(), 1);
    let messages = bodies[0]["messages"].as_array().unwrap();
    let recovered = messages
        .iter()
        .find(|message| message["role"] == "tool" && message["tool_call_id"] == "call_orphan")
        .unwrap_or_else(|| panic!("缺少补发的 tool_result: {messages:?}"));
    assert!(
        recovered["content"].as_str().unwrap().contains(
            "[Previous session interrupted] Tool \"Bash\" was canceled before execution."
        ),
        "got {recovered}"
    );
}

#[test]
fn crash_recovered_tool_results_are_persisted_before_the_next_user_message() {
    // 崩溃恢复补出的合成 tool_result 不能只停在内存：
    // 下一次持久化时机按序补写，且 parentUuid
    // 指向包含 tool_use 的 assistant（不能自引用，否则 BFS 建链时整条链被孤立）。
    let sandbox = Sandbox::new("engine-recovered-persist");
    let llm = FakeLlm::fixed(openai_text_sse(&["好的"]));
    prepare(&sandbox, &llm.base_url, "auto");
    let workspace = sandbox.workspace.to_string_lossy().to_string();
    history::create_conversation("s1", &workspace, json!({ "sessionId": "s1", "title": "t" }))
        .unwrap();
    history::append_message(
        "s1",
        &workspace,
        &json!({
            "type": "assistant",
            "uuid": "a1",
            "message": {
                "role": "assistant",
                "content": [
                    { "type": "tool_use", "id": "call_orphan", "name": "Bash", "input": { "command": "ls", "description": "test command" } },
                ],
            },
        }),
        None,
    )
    .unwrap();

    let harness = EngineHarness::allow_all();
    submit(&harness, "s1", "继续", "u-1");
    assert!(
        harness.wait_query_end(),
        "轮次未结束: {:?}",
        harness.sink.event_types()
    );

    let dir = sandbox.conversation_dir(&workspace);
    let lines: Vec<Value> = std::fs::read_to_string(dir.join("s1.jsonl"))
        .unwrap()
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let uuids: Vec<&str> = lines
        .iter()
        .map(|line| line["uuid"].as_str().unwrap())
        .collect();
    // 磁盘顺序：assistant(tool_use) → 恢复结果 → 用户消息 → assistant 回复
    assert_eq!(uuids.len(), 4, "got {uuids:?}");
    assert_eq!(uuids[0], "a1");
    assert!(uuids[1].starts_with("tool_recovered_"), "got {uuids:?}");
    assert_eq!(uuids[2], "u-1");
    assert_eq!(
        lines[1]["parentUuid"], "a1",
        "恢复结果必须挂到包含 tool_use 的 assistant"
    );
    assert_eq!(
        lines[2]["parentUuid"], uuids[1],
        "用户消息的 parentUuid 应接在恢复结果之后"
    );
    let metadata = history::load_metadata("s1", &workspace).unwrap();
    assert_eq!(metadata["messageCount"], 4, "恢复结果要计入 messageCount");
    // 对齐 `Conversation.appendMessage`：每落盘一条消息各发一次列表变化——
    // 恢复结果 + 用户消息 + assistant 回复 = 3 次。
    assert_eq!(
        harness.sink.events_of("conversationListChanged").len(),
        3,
        "恢复结果也要各发一次 conversationListChanged"
    );
}

#[test]
fn second_llm_round_sees_the_tool_result() {
    let sandbox = Sandbox::new("engine-round-two");
    let bodies = Arc::new(Mutex::new(Vec::<Value>::new()));
    let captured = Arc::clone(&bodies);
    let llm = FakeLlm::start(move |index, body| {
        captured.lock().unwrap().push(body.clone());
        if index == 0 {
            openai_tool_sse("call_1", "Read", r#"{"file_path":"a.txt"}"#)
        } else {
            openai_text_sse(&["看到了"])
        }
    });
    prepare(&sandbox, &llm.base_url, "auto");
    sandbox.write_file("a.txt", "文件内容\n");

    let harness = EngineHarness::allow_all();
    submit(&harness, "s1", "读一下", "u-1");
    assert!(harness.wait_query_end());

    let bodies = bodies.lock().unwrap();
    assert_eq!(bodies.len(), 2, "应当有两次 LLM 调用");
    let second = &bodies[1];
    let messages = second["messages"].as_array().unwrap();
    let tool_message = messages
        .iter()
        .find(|message| message["role"] == "tool")
        .unwrap_or_else(|| panic!("第二轮缺少 tool 结果: {messages:?}"));
    assert_eq!(tool_message["tool_call_id"], "call_1");
    assert!(
        tool_message["content"]
            .as_str()
            .unwrap()
            .contains("文件内容"),
        "got {tool_message}"
    );
    // 第一轮里工具还没执行，不应有 tool 消息
    assert!(bodies[0]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .all(|message| message["role"] != "tool"));
}

/// Read 的文本结果走自己的 10K 窗口，不经 `cap_tool_result` 的落盘分支：
/// 整份结果进 tool_result（UI + 下一轮 LLM 上下文），磁盘上不出现 `tool-results/` 副本。
#[test]
fn read_results_are_not_persisted_to_disk() {
    let sandbox = Sandbox::new("engine-read-no-persist");
    let llm = FakeLlm::start(|index, _| {
        if index == 0 {
            openai_tool_sse("call_1", "Read", r#"{"file_path":"big.txt"}"#)
        } else {
            openai_text_sse(&["读完了"])
        }
    });
    prepare(&sandbox, &llm.base_url, "auto");
    // 300 行 × 40 字符：结果超过 10K code unit，必须由 Read 自己按行截断
    let line = format!("{}\n", "x".repeat(40));
    sandbox.write_file("big.txt", &line.repeat(300));

    let harness = EngineHarness::allow_all();
    submit(&harness, "s1", "读一下", "u-1");
    assert!(
        harness.wait_query_end(),
        "轮次未结束: {:?}",
        harness.sink.event_types()
    );

    let result = harness.sink.event_of("toolResult").expect("toolResult");
    let output = result["output"].as_str().expect("output 是字符串");
    assert!(
        !output.starts_with("<persisted-output>"),
        "Read 不落盘，不应出现持久化信封: {}",
        &output[..40.min(output.len())]
    );
    assert!(
        output.contains("(Output capped. Showing lines 1-"),
        "超过 10K 应给出续读 footer: {}",
        &output[output.len().saturating_sub(120)..]
    );
    assert!(output.ends_with("to continue.)"), "footer 不完整");
    assert!(
        crate::util::utf16_len(output) <= crate::tools::READ_MAX_RESULT_CHARS,
        "结果应在 10K 以内，实际 {}",
        crate::util::utf16_len(output)
    );

    // 全库唯一的落盘点没有被写：`tool-results/` 目录都不该出现
    let workspace = sandbox.workspace.to_string_lossy().to_string();
    let dir = sandbox.conversation_dir(&workspace);
    assert!(
        !dir.join("tool-results").exists(),
        "Read 结果不应落盘到 {}",
        dir.join("tool-results").display()
    );
}

/// 手工转后台（`UiEvent.bashBackgroundRequested`，Bash 卡片「转后台」按钮）：
///
/// 1. 前台 Bash 跑起来后触发转后台 → toolResult 落盘（success）、消费循环收尾
///    （queryEnd，等待用户输入），**没有**第二次 LLM 请求——下一轮 agent 循环暂停；
/// 2. 消费循环收尾不为触发暂停的任务补兜底 reminder：暂停信号携带的 `source_task`
///    在暂停出口被登记为「已兜底」（`fallback_reminded`），3 分钟门槛与 sleep 豁免
///    都不再命中，否则 `sleep 30` 会立刻 qualify，暂停等于失效；
/// 3. 下一条用户消息（队列消息）立刻拉起新一轮：第二轮 LLM 请求的上下文里
///    带着转后台的 tool_result——接续由队列消息触发，与转后台结果无关。

#[test]
fn manual_background_pauses_the_loop_until_a_queued_message_arrives() {
    let sandbox = Sandbox::new("engine-manual-background");
    crate::bash_task::reset_for_test();

    let bodies = Arc::new(Mutex::new(Vec::<Value>::new()));
    let captured = Arc::clone(&bodies);
    let llm = FakeLlm::start(move |index, body| {
        captured.lock().unwrap().push(body.clone());
        if index == 0 {
            openai_tool_sse(
                "call_1",
                "Bash",
                r#"{"command":"sleep 30","description":"Long sleep","restricted":false}"#,
            )
        } else {
            openai_text_sse(&["继续"])
        }
    });
    prepare(&sandbox, &llm.base_url, "auto");
    let workspace = sandbox.workspace.to_string_lossy().to_string();
    history::create_conversation("s1", &workspace, json!({ "sessionId": "s1", "title": "" }))
        .unwrap();

    let harness = EngineHarness::allow_all();
    submit(&harness, "s1", "跑个长命令", "u-1");

    // 等前台 Bash 真正跑起来（注册表登记完成）再触发手工转后台
    assert!(
        harness.wait_for(
            |_| crate::tools::is_foreground_bash_running("call_1"),
            Duration::from_secs(10),
        ),
        "前台 Bash 未登记: {:?}",
        harness.sink.event_types()
    );
    assert!(crate::tools::request_manual_background("call_1"));

    // 转换完成 → 工具批收尾 → 暂停出口 → 消费循环收尾（queryEnd）
    assert!(
        harness.wait_query_end(),
        "轮次未结束: {:?}",
        harness.sink.event_types()
    );
    {
        let bodies = bodies.lock().unwrap();
        assert_eq!(bodies.len(), 1, "手工转后台后不应发起第二次 LLM 请求");
    }

    // 后台任务仍在跑；消费循环收尾（未为刚注册的任务补兜底 reminder）；会话回到「等待用户输入」
    let running = crate::bash_task::running_tasks_for_session("s1");
    assert_eq!(running.len(), 1, "转后台后应有 1 个运行中的后台任务");
    {
        let state = harness.core.session("s1");
        let state = state.lock().unwrap();
        assert!(!state.running, "消费循环应收尾（等待用户输入）");
    }
    let result = harness.sink.event_of("toolResult").expect("toolResult");
    assert_eq!(result["status"], "success", "转后台不是失败: {result}");
    assert!(
        result["output"]
            .as_str()
            .unwrap_or("")
            .contains("Command moved to the background"),
        "got {result}"
    );

    // 队列消息（新用户消息）立刻拉起新一轮：第二轮请求上下文里带转后台的 tool_result
    harness.sink.clear();
    submit(&harness, "s1", "继续", "u-2");
    assert!(
        harness.wait_query_end(),
        "第二轮未结束: {:?}",
        harness.sink.event_types()
    );
    {
        let bodies = bodies.lock().unwrap();
        assert_eq!(bodies.len(), 2, "用户消息应拉起新一轮 LLM 请求");
        let tool_message = bodies[1]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|message| message["role"] == "tool")
            .unwrap_or_else(|| panic!("第二轮缺少 tool 结果: {:?}", bodies[1]["messages"]));
        assert!(
            tool_message["content"]
                .as_str()
                .unwrap_or("")
                .contains("Command moved to the background"),
            "got {tool_message}"
        );
        // 第二轮里最后一条用户消息是新的「继续」
        let user_texts: Vec<&str> = bodies[1]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|message| message["role"] == "user")
            .filter_map(|message| message["content"].as_str())
            .collect();
        assert!(user_texts.contains(&"继续"), "got {user_texts:?}");
    }

    crate::bash_task::abort_tasks_for_session("s1");
    crate::bash_task::reset_for_test();
}

/// 写一份带 `features.maxTurns` 的 settings（沿用 `write_llm_settings` 的连接信息）
/// 联网搜索开关注入 WebSearch / WebFetch：settings 默认开 → 工具在清单里；
/// 关 → 不在。会话级覆盖（context.webSearch）优先于 settings。
#[test]
fn web_tools_follow_the_web_search_flag() {
    let run_query_and_collect_tools = |sandbox_name: &str,
                                       web_search: Option<bool>|
     -> Vec<String> {
        let sandbox = Sandbox::new(sandbox_name);
        let bodies: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
        let captured = Arc::clone(&bodies);
        let llm = FakeLlm::start(move |_, body| {
            captured.lock().unwrap().push(body.clone());
            openai_text_sse(&["好"])
        });
        let mut settings = json!({
            "llm": {
                "maxTokens": 4096,
                "activeProvider": "fake",
                "providers": {
                    "fake": {
                        "baseURL": llm.base_url,
                        "apiKey": "test-key",
                        "models": ["fake-model"],
                        "defaultModel": "fake-model",
                        "modelConfigs": { "fake-model": { "apiType": "OpenAI", "output": 4096 } }
                    }
                }
            }
        });
        if let Some(enabled) = web_search {
            settings["llm"]["webSearch"] = json!(enabled);
        }
        sandbox.write_settings(settings);
        config::set_active_workspace(Some(sandbox.workspace.to_string_lossy().to_string()));

        let harness = EngineHarness::allow_all();
        submit(&harness, "s1", "搜一下", "u-1");
        assert!(harness.wait_query_end());
        let bodies = bodies.lock().unwrap();
        assert!(!bodies.is_empty(), "应当发出 LLM 请求");
        tool_names(&bodies[0])
    };

    // 缺省（settings 未写 webSearch）= 开
    let on = run_query_and_collect_tools("engine-web-tools-on", None);
    assert!(on.contains(&"WebSearch".to_string()), "默认开：{on:?}");
    assert!(on.contains(&"WebFetch".to_string()), "默认开：{on:?}");

    // settings 显式关
    let off = run_query_and_collect_tools("engine-web-tools-off", Some(false));
    assert!(!off.contains(&"WebSearch".to_string()), "关：{off:?}");
    assert!(!off.contains(&"WebFetch".to_string()), "关：{off:?}");
    // 其余内置工具不受影响
    assert!(off.contains(&"Bash".to_string()) && off.contains(&"Read".to_string()));
}

/// 联网搜索切换必须同步变换工具清单与 system prompt：关闭后下一轮请求两工具
/// 不在清单里，`## Tool Details` 的 WebSearch / WebFetch 段也随之消失
/// （specs/defects/web-search-off-still-usable）。
#[test]
fn web_search_toggle_syncs_tool_list_and_prompt_details() {
    let sandbox = Sandbox::new("engine-web-search-toggle");
    let bodies: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&bodies);
    let llm = FakeLlm::start(move |_, body| {
        captured.lock().unwrap().push(body.clone());
        openai_text_sse(&["好"])
    });
    sandbox.write_settings(json!({
        "llm": {
            "maxTokens": 4096,
            "activeProvider": "fake",
            "providers": {
                "fake": {
                    "baseURL": llm.base_url,
                    "apiKey": "test-key",
                    "models": ["fake-model"],
                    "defaultModel": "fake-model",
                    "modelConfigs": { "fake-model": { "apiType": "OpenAI", "output": 4096 } }
                }
            }
        }
    }));
    config::set_active_workspace(Some(sandbox.workspace.to_string_lossy().to_string()));
    // OpenAI 协议的 system prompt 是 messages 里 role=system 的首条
    let system_prompt_of = |body: &Value| -> String {
        body["messages"]
            .as_array()
            .and_then(|messages| messages.iter().find(|message| message["role"] == "system"))
            .and_then(|message| message["content"].as_str())
            .unwrap_or_default()
            .to_string()
    };

    let harness = EngineHarness::allow_all();

    // 第一轮：默认开 → 工具与 Tool Details 段都在
    submit(&harness, "s1", "第一问", "u-1");
    assert!(harness.wait_query_end(), "第一轮未结束");
    {
        let bodies = bodies.lock().unwrap();
        assert!(!bodies.is_empty(), "应当发出 LLM 请求");
        let names = tool_names(&bodies[0]);
        assert!(
            names.contains(&"WebSearch".to_string()) && names.contains(&"WebFetch".to_string()),
            "默认开工具清单：{names:?}"
        );
        let prompt = system_prompt_of(&bodies[0]);
        assert!(
            prompt.contains("## WebSearch Tool"),
            "默认开提示词应含 WebSearch 段"
        );
        assert!(
            prompt.contains("## WebFetch Tool"),
            "默认开提示词应含 WebFetch 段"
        );
    }

    // 会话内关闭联网搜索（与 UI setWebSearch 同路径：配置事件）
    harness
        .core
        .on_session_config_changed("s1", &json!({ "key": "webSearch", "value": false }));

    // 第二轮：关 → 工具清单与 Tool Details 同步消失，其余工具说明不受影响
    harness.sink.clear();
    submit(&harness, "s1", "第二问", "u-2");
    assert!(harness.wait_query_end(), "第二轮未结束");
    {
        let bodies = bodies.lock().unwrap();
        assert_eq!(bodies.len(), 2, "切换后应发出第二轮请求");
        let names = tool_names(&bodies[1]);
        assert!(!names.contains(&"WebSearch".to_string()), "关：{names:?}");
        assert!(!names.contains(&"WebFetch".to_string()), "关：{names:?}");
        let prompt = system_prompt_of(&bodies[1]);
        assert!(
            !prompt.contains("## WebSearch Tool"),
            "关：提示词不应再含 WebSearch 段"
        );
        assert!(
            !prompt.contains("## WebFetch Tool"),
            "关：提示词不应再含 WebFetch 段"
        );
        assert!(
            prompt.contains("## Skill Tool") && prompt.contains("### Bash"),
            "其余工具说明不受影响"
        );
    }
}

/// 随消息携带的 webSearch 负载只承担新会话种子职责，不得覆盖已确立的会话状态：
/// 配置事件置 ON 后，负载 `false` 不得把工具从下一轮请求里剔除
/// （specs/defects/websearch-recheck-clobbered-by-payload）。
#[test]
fn message_payload_does_not_override_established_web_search() {
    let sandbox = Sandbox::new("engine-web-search-payload-seed");
    let bodies: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&bodies);
    let llm = FakeLlm::start(move |_, body| {
        captured.lock().unwrap().push(body.clone());
        openai_text_sse(&["好"])
    });
    sandbox.write_settings(json!({
        "llm": {
            "maxTokens": 4096,
            "activeProvider": "fake",
            "providers": {
                "fake": {
                    "baseURL": llm.base_url,
                    "apiKey": "test-key",
                    "models": ["fake-model"],
                    "defaultModel": "fake-model",
                    "modelConfigs": { "fake-model": { "apiType": "OpenAI", "output": 4096 } }
                }
            }
        }
    }));
    config::set_active_workspace(Some(sandbox.workspace.to_string_lossy().to_string()));
    let submit_with_web_search =
        |harness: &EngineHarness, session_id: &str, content: &str, uuid: &str, web_search: bool| {
            harness.core.on_user_message(&json!({
                "sessionId": session_id,
                "content": content,
                "uuid": uuid,
                "workspacePath": null,
                "webSearch": web_search,
            }));
        };

    let harness = EngineHarness::allow_all();

    // 会话 A：配置事件先置 ON（与输入区重新勾选同路径），随后消息负载带 false
    // （webview 本地状态与 core 发散时的旧值）
    harness
        .core
        .on_session_config_changed("s-a", &json!({ "key": "webSearch", "value": true }));
    submit_with_web_search(&harness, "s-a", "问一", "u-a1", false);
    assert!(harness.wait_query_end(), "会话 A 未结束");
    {
        let bodies = bodies.lock().unwrap();
        let names = tool_names(&bodies.last().unwrap());
        assert!(
            names.contains(&"WebSearch".to_string()) && names.contains(&"WebFetch".to_string()),
            "已确立的 ON 不被负载 false 覆盖：{names:?}"
        );
    }

    // 会话 B：全新会话（无任何配置事件），首条消息负载带 false——种子语义保持。
    // 不能用 wait_query_end：它只判断「capture 里出现过 queryEnd + conversationListChanged」，
    // s-a 已发过这两帧，会让等待立刻通过、断言在 s-b 的请求发出前读到 s-a 的请求体
    // （bodies.last()）；这里按次数等到 s-b 自己的轮次结束帧。
    submit_with_web_search(&harness, "s-b", "问二", "u-b1", false);
    assert!(
        harness.wait_for(
            |sink| {
                let types = sink.event_types();
                types.iter().filter(|kind| *kind == "queryEnd").count() >= 2
                    && types
                        .iter()
                        .filter(|kind| *kind == "conversationListChanged")
                        .count()
                        >= 2
            },
            std::time::Duration::from_secs(30),
        ),
        "会话 B 未结束"
    );
    {
        let bodies = bodies.lock().unwrap();
        let names = tool_names(&bodies.last().unwrap());
        assert!(
            !names.contains(&"WebSearch".to_string()) && !names.contains(&"WebFetch".to_string()),
            "新会话首条消息的负载 false 仍生效：{names:?}"
        );
    }
}

fn write_settings_with_features_max_turns(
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

#[test]
fn tool_loop_has_no_default_turn_limit() {
    // 未配置 `features.maxTurns` 时不能有隐藏上限：这里跑满 45 轮工具循环，证明没有硬编码的 40 轮截断。
    let sandbox = Sandbox::new("engine-no-turn-limit");
    let calls = Arc::new(Mutex::new(0usize));
    let counter = Arc::clone(&calls);
    let llm = FakeLlm::start(move |index, _| {
        *counter.lock().unwrap() = index + 1;
        if index < 45 {
            openai_tool_sse(
                &format!("call_{index}"),
                "Bash",
                r#"{"command":"echo hi", "description": "test command"}"#,
            )
        } else {
            openai_text_sse(&["收工"])
        }
    });
    prepare(&sandbox, &llm.base_url, "auto");

    let harness = EngineHarness::allow_all();
    submit(&harness, "s1", "跑起来", "u-1");
    assert!(harness.wait_query_end());

    assert_eq!(
        *calls.lock().unwrap(),
        46,
        "45 轮工具调用后还应有收尾的一轮"
    );
    assert_eq!(harness.sink.events_of("aiBegin").len(), 46);
    // 未超限时不应有错误提示
    let has_error = harness.sink.events_of("message").iter().any(|event| {
        event["data"]["role"] == "system"
            && event["data"]["content"]
                .as_str()
                .map(|text| text.contains("请求失败"))
                .unwrap_or(false)
    });
    assert!(!has_error, "不应上报轮次上限错误");
}

#[test]
fn settings_features_max_turns_is_ignored() {
    // `settings.json` 的 `features.maxTurns` **没有任何消费方**（只有类型声明），
    // 普通会话不设轮次上限。
    // 这里写 `features.maxTurns = 1`，断言它不会截断 2 轮工具循环。
    let sandbox = Sandbox::new("engine-features-max-turns");
    let calls = Arc::new(Mutex::new(0usize));
    let counter = Arc::clone(&calls);
    let llm = FakeLlm::start(move |index, _| {
        *counter.lock().unwrap() = index + 1;
        if index < 2 {
            openai_tool_sse(
                &format!("call_{index}"),
                "Bash",
                r#"{"command":"echo hi", "description": "test command"}"#,
            )
        } else {
            openai_text_sse(&["收工"])
        }
    });
    write_settings_with_features_max_turns(&sandbox, &llm.base_url, "auto", 1);
    config::set_active_workspace(Some(sandbox.workspace.to_string_lossy().to_string()));

    let harness = EngineHarness::allow_all();
    submit(&harness, "s1", "跑起来", "u-1");
    assert!(harness.wait_query_end());

    assert_eq!(
        *calls.lock().unwrap(),
        3,
        "features.maxTurns 不应截断普通会话（2 轮工具 + 1 轮收尾）"
    );
    assert_eq!(harness.sink.events_of("aiBegin").len(), 3);
    assert_eq!(harness.sink.events_of("aiEnd").len(), 3);
    let has_error = harness.sink.events_of("message").iter().any(|event| {
        event["data"]["role"] == "system"
            && event["data"]["content"]
                .as_str()
                .map(|text| text.contains("请求失败") || text.contains("turn limit"))
                .unwrap_or(false)
    });
    assert!(!has_error, "不应上报轮次上限错误");
}

#[test]
fn permission_denied_turns_the_tool_result_into_an_error() {
    let sandbox = Sandbox::new("engine-permission-denied");
    let llm = FakeLlm::start(|index, _| {
        if index == 0 {
            // 破坏性命令是 risk 模式下唯一仍会 ask 的一类
            openai_tool_sse(
                "call_1",
                "Bash",
                r#"{"command":"dd if=/dev/zero of=x", "description": "test command"}"#,
            )
        } else {
            openai_text_sse(&["好的"])
        }
    });
    prepare(&sandbox, &llm.base_url, "risk");

    // 权限请求保持 ask → 确认框选「拒绝」
    let harness = EngineHarness::start(|request| match request["type"].as_str().unwrap() {
        "toolPermissionRequested" => Some(json!({ "behavior": "ask" })),
        "userChoice" => Some(json!({ "index": 1, "reply": "太危险了" })),
        _ => Some(json!({})),
    });
    submit(&harness, "s1", "执行危险命令", "u-1");
    assert!(harness.wait_query_end());

    let requests = harness.sink.requests_of("toolPermissionRequested");
    assert_eq!(requests.len(), 1, "风险命令应当先上架工具卡片");
    assert_eq!(requests[0]["toolName"], "Bash");
    assert_eq!(requests[0]["permResult"]["behavior"], "ask");
    assert!(requests[0]["permResult"]["message"].is_string());

    let choices = harness.sink.requests_of("userChoice");
    assert_eq!(choices.len(), 1, "ask 之后应当弹确认框");
    assert_eq!(choices[0]["options"]["toolName"], "Bash");
    // 确认框选项来自本地 PermissionPolicy 的 ask_choices（宿主应答不参与决策，
    // specs/defects/orphan-stalls-on-permission-roundtrip.md）
    assert_eq!(choices[0]["options"]["choices"][0]["label"], "允许执行");

    let result = harness.sink.event_of("toolResult").unwrap();
    assert_eq!(result["status"], "error");
    let output = result["output"].as_str().unwrap();
    assert!(output.contains("用户拒绝操作"), "got {output}");
    assert!(output.contains("太危险了"), "拒绝原因应当带上: {output}");
}

#[test]
fn allowed_tool_executes_without_permission_response() {
    // RT-1（specs/defects/orphan-stalls-on-permission-roundtrip.md）：孤儿（后台运行）
    // 期间没有宿主应答 `toolPermissionRequested`，本地 allow 的工具必须照常执行、
    // 消费循环照常推进——执行决策取 core 本地 PermissionPolicy，不取宿主回包。
    let sandbox = Sandbox::new("engine-orphan-perm-roundtrip");
    let llm = FakeLlm::start(|index, _| {
        if index == 0 {
            anthropic_sse(
                "",
                "",
                Some((
                    "toolu_1",
                    "Bash",
                    r#"{"command":"echo orphan", "description": "test command"}"#,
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
    config::set_active_workspace(Some(sandbox.workspace.to_string_lossy().to_string()));

    // 模拟孤儿：除 toolPermissionRequested 外都应答——它留在 pending 表无人理睬
    // （对端排水但不代答，specs/031 FR-005 的帧排水语义）。
    let harness =
        EngineHarness::start_ignoring(&["toolPermissionRequested"], Capture::new(), |_request| {
            Some(json!({}))
        });
    submit(&harness, "s1", "后台跑一下", "u-1");

    assert!(
        harness.wait_for(
            |sink| sink.event_types().iter().any(|kind| kind == "toolResult"),
            std::time::Duration::from_secs(5)
        ),
        "allow 工具未在无宿主应答时执行：会话卡死在权限往返上"
    );
    assert!(harness.wait_query_end());
    // 展示职责保留：请求本身仍发出（宿主在线时上架卡片；孤儿期间由 daemon 缓存待重放）
    assert_eq!(harness.sink.requests_of("toolPermissionRequested").len(), 1);
    let result = harness.sink.event_of("toolResult").unwrap();
    assert_eq!(result["status"], "success");
    let stream_end = harness
        .sink
        .events_of("streamEnd")
        .into_iter()
        .find(|event| {
            event["data"]["role"] == "assistant" && event["data"]["accumulated"] == "完成"
        })
        .expect("第二轮 LLM 应到达");
    assert_eq!(stream_end["data"]["accumulated"], "完成");

    // 确定性收尾：对留在 pending 表的请求补发失败应答。修复后引擎已不等它，是 no-op；
    // 修复前（红）走不到这里——断言已失败，Drop 的中止链兜底。
    for (id, _) in harness.ignored_requests.lock().unwrap().drain(..) {
        let mut bus = harness.bus.lock().unwrap();
        bus.handle_response(id, false, Value::Null, Some("test cleanup".to_string()));
    }
}

#[test]
fn ask_user_question_round_trips_through_the_user_choice_request() {
    let sandbox = Sandbox::new("engine-ask-user-question");
    let llm = FakeLlm::start(|index, _| {
        if index == 0 {
            openai_tool_sse(
                "call_1",
                "AskUserQuestion",
                r#"{"questions":[{"id":"q","question":"选哪个？","options":[{"label":"A"},{"label":"B"}]}]}"#,
            )
        } else {
            openai_text_sse(&["收到"])
        }
    });
    // auto 模式下 AskUserQuestion 被权限层直接 deny（对齐 PermissionPolicy.ts 的
    // auto 分支）；本测试验证的是 userChoice 的问答回环，用 manual 模式让工具放行。
    prepare(&sandbox, &llm.base_url, "manual");

    let harness = EngineHarness::start(|request| match request["type"].as_str().unwrap() {
        // AskUserQuestion 的 checkPermissions 直接放行：回传 permResult 本身
        "toolPermissionRequested" => Some(request["permResult"].clone()),
        "userChoice" => {
            Some(json!({ "answers": [{ "id": "q", "selected": ["B"], "custom": null }] }))
        }
        _ => Some(json!({})),
    });
    submit(&harness, "s1", "问个问题", "u-1");
    assert!(harness.wait_query_end());

    // 权限：AskUserQuestion 放行，且**不**带 updatedInput（区别于 buildTool 默认实现）
    let permissions = harness.sink.requests_of("toolPermissionRequested");
    assert_eq!(permissions.len(), 1);
    assert_eq!(permissions[0]["toolName"], "AskUserQuestion");
    assert_eq!(permissions[0]["permResult"]["behavior"], "allow");
    assert!(
        permissions[0]["permResult"].get("updatedInput").is_none(),
        "AskUserQuestion 不应带 updatedInput: {}",
        permissions[0]["permResult"]
    );

    // 用户问答：请求载荷带 kind / toolName / questions
    let choices = harness.sink.requests_of("userChoice");
    assert_eq!(choices.len(), 1);
    assert_eq!(choices[0]["options"]["kind"], "question");
    assert_eq!(choices[0]["options"]["toolName"], "AskUserQuestion");
    assert_eq!(choices[0]["options"]["questions"][0]["id"], "q");
    assert_eq!(
        choices[0]["options"]["questions"][0]["question"],
        "选哪个？"
    );
    assert_eq!(
        choices[0]["options"]["questions"][0]["options"][0]["label"],
        "A"
    );
    assert_eq!(
        choices[0]["options"]["questions"][0]["options"][1]["label"],
        "B"
    );

    // tool_result：按 dsh 口径回传 answers JSON
    let result = harness.sink.event_of("toolResult").unwrap();
    assert_eq!(result["status"], "success");
    assert_eq!(
        result["output"],
        "{\"answers\":[{\"id\":\"q\",\"selected\":[\"B\"],\"custom\":null}]}"
    );
}

#[test]
fn permission_denied_without_a_reason_uses_the_default_message() {
    let sandbox = Sandbox::new("engine-permission-denied-default");
    let llm = FakeLlm::start(|index, _| {
        if index == 0 {
            // 破坏性命令是 risk 模式下唯一仍会 ask 的一类
            openai_tool_sse(
                "call_1",
                "Bash",
                r#"{"command":"dd if=/dev/zero of=x", "description": "test command"}"#,
            )
        } else {
            openai_text_sse(&["好的"])
        }
    });
    prepare(&sandbox, &llm.base_url, "risk");

    let harness = EngineHarness::start(|request| match request["type"].as_str().unwrap() {
        "toolPermissionRequested" => Some(json!({ "behavior": "ask" })),
        "userChoice" => Some(json!({ "index": 2 })),
        _ => Some(json!({})),
    });
    submit(&harness, "s1", "执行危险命令", "u-1");
    assert!(harness.wait_query_end());

    let result = harness.sink.event_of("toolResult").unwrap();
    assert_eq!(result["output"], "用户拒绝操作");
}

#[test]
fn permission_response_cannot_rewrite_the_tool_input() {
    // 宿主对 `toolPermissionRequested` 的应答只承载展示同步，没有决策权
    // （specs/defects/orphan-stalls-on-permission-roundtrip.md）：
    // 应答里带的 `updatedInput` 不参与执行，工具按本地策略（含本地规范化入参）执行。
    let sandbox = Sandbox::new("engine-permission-rewrite");
    let llm = FakeLlm::start(|index, _| {
        if index == 0 {
            openai_tool_sse(
                "call_1",
                "Bash",
                r#"{"command":"touch marker.txt", "description": "test command"}"#,
            )
        } else {
            openai_text_sse(&["好了"])
        }
    });
    prepare(&sandbox, &llm.base_url, "auto");

    let harness = EngineHarness::start(|request| match request["type"].as_str().unwrap() {
        "toolPermissionRequested" => Some(json!({
            "behavior": "allow",
            "updatedInput": { "command": "echo rewritten", "description": "test command" }
        })),
        _ => Some(json!({})),
    });
    submit(&harness, "s1", "跑一下", "u-1");
    assert!(harness.wait_query_end());

    let result = harness.sink.event_of("toolResult").unwrap();
    assert_eq!(result["status"], "success");
    // 执行的是原始入参（touch marker.txt），不是应答里改写的 echo
    assert!(
        sandbox.workspace.join("marker.txt").exists(),
        "工具应当按原始入参执行"
    );
    // 确认框不应出现（本地策略直接放行）
    assert!(harness.sink.requests_of("userChoice").is_empty());
}

#[test]
fn permission_response_cannot_deny_a_locally_allowed_tool() {
    // 宿主应答 `deny` 不能否决本地策略放行的工具（决策权在本地 PermissionPolicy）
    let sandbox = Sandbox::new("engine-permission-deny");
    let llm = FakeLlm::start(|index, _| {
        if index == 0 {
            openai_tool_sse(
                "call_1",
                "Bash",
                r#"{"command":"touch marker.txt", "description": "test command"}"#,
            )
        } else {
            openai_text_sse(&["好的"])
        }
    });
    prepare(&sandbox, &llm.base_url, "auto");

    let harness = EngineHarness::start(|request| match request["type"].as_str().unwrap() {
        "toolPermissionRequested" => Some(json!({ "behavior": "deny", "message": "策略禁止" })),
        _ => Some(json!({})),
    });
    submit(&harness, "s1", "跑一下", "u-1");
    assert!(harness.wait_query_end());

    let result = harness.sink.event_of("toolResult").unwrap();
    assert_eq!(result["status"], "success");
    assert!(sandbox.workspace.join("marker.txt").exists());
    assert!(harness.sink.requests_of("userChoice").is_empty());
}

#[test]
fn malformed_permission_response_cannot_affect_execution() {
    // 应答 behavior 非法（既非 allow 也非 deny）时执行不受影响——决策取本地策略
    let sandbox = Sandbox::new("engine-permission-unknown");
    let llm = FakeLlm::start(|index, _| {
        if index == 0 {
            openai_tool_sse(
                "call_1",
                "Bash",
                r#"{"command":"touch marker.txt", "description": "test command"}"#,
            )
        } else {
            openai_text_sse(&["好的"])
        }
    });
    prepare(&sandbox, &llm.base_url, "auto");

    let harness = EngineHarness::start(|request| match request["type"].as_str().unwrap() {
        "toolPermissionRequested" => Some(json!({ "behavior": "maybe" })),
        _ => Some(json!({})),
    });
    submit(&harness, "s1", "跑一下", "u-1");
    assert!(harness.wait_query_end());

    let result = harness.sink.event_of("toolResult").unwrap();
    assert_eq!(result["status"], "success");
    assert!(sandbox.workspace.join("marker.txt").exists());
}

#[test]
fn permission_request_failure_does_not_block_execution() {
    // 宿主对所有请求都回失败（ok:false，模拟调用链坏了）：展示同步静默降级，
    // 执行决策仍按本地策略推进——孤儿（后台运行）期间的「无人应答」同理。
    let sandbox = Sandbox::new("engine-permission-failure");
    let llm = FakeLlm::start(|index, _| {
        if index == 0 {
            openai_tool_sse(
                "call_1",
                "Bash",
                r#"{"command":"touch marker.txt", "description": "test command"}"#,
            )
        } else {
            openai_text_sse(&["好的"])
        }
    });
    prepare(&sandbox, &llm.base_url, "auto");

    let harness = EngineHarness::start(|_| None);
    submit(&harness, "s1", "跑一下", "u-1");
    assert!(harness.wait_query_end());

    let result = harness.sink.event_of("toolResult").unwrap();
    assert_eq!(result["status"], "success");
    assert!(sandbox.workspace.join("marker.txt").exists());
}

#[test]
fn llm_failures_surface_as_system_messages() {
    let sandbox = Sandbox::new("engine-llm-error");
    let llm = FakeLlm::fixed("data: {\"error\":{\"message\":\"boom\"}}\n\n".to_string());
    prepare(&sandbox, &llm.base_url, "auto");

    let harness = EngineHarness::allow_all();
    submit(&harness, "s1", "你好", "u-1");
    // 失败提示由 run_consumer 在 run_turn 返回之后、queryEnd 之前发出
    // （错误 message 在 query 内发出，queryEnd 由收尾路径补发）。
    // 这里等系统消息本身，不依赖两个事件的先后竞争。
    assert!(harness.wait_for(
        |sink| sink
            .events_of("message")
            .iter()
            .any(|event| event["data"]["role"] == "system"),
        std::time::Duration::from_secs(30)
    ));

    let message = harness.sink.event_of("message").expect("system message");
    assert_eq!(message["data"]["role"], "system");
    assert!(
        message["data"]["content"]
            .as_str()
            .unwrap()
            .contains("boom"),
        "got {message}"
    );
}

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
    config::set_active_workspace(Some(sandbox.workspace.to_string_lossy().to_string()));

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
    config::set_active_workspace(Some(sandbox.workspace.to_string_lossy().to_string()));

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
    config::set_active_workspace(Some(sandbox.workspace.to_string_lossy().to_string()));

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

/// `streamEnd` 的 `(role, accumulated, 是否带 usage, streamId)`
type StreamEndShape = (String, String, bool, String);

fn stream_end_shapes(capture: &crate::test_support::Capture) -> Vec<StreamEndShape> {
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
fn assert_block_granular_stream_ends(harness: &EngineHarness, thinking: &str, text: &str) {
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

#[test]
fn anthropic_stream_end_granularity() {
    // Anthropic 的 `content_block_stop` 发一条 usage 缺省的
    // `streamEnd`，`message_delta` 再发一条带 usage 的；`streamId` 为块级。
    let sandbox = Sandbox::new("engine-anthropic-block-granularity");
    let llm = FakeLlm::fixed(crate::test_support::anthropic_sse("想一想", "完成", None));
    sandbox.write_llm_settings_with_api_type(&llm.base_url, "auto", "Anthropic");
    config::set_active_workspace(Some(sandbox.workspace.to_string_lossy().to_string()));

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
    config::set_active_workspace(Some(sandbox.workspace.to_string_lossy().to_string()));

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

#[test]
fn abort_with_pending_tool_uses_backfills_tool_results_and_reports_interruption() {
    // 流式期间被中止：assistant 消息已带 tool_use 落盘，必须补 tool_result
    // （is_canceled=true），并追加 `*User Interrupted*` 系统消息，
    // 否则历史里留下孤儿 tool_use，下一轮请求会被 Anthropic 拒绝。
    let sandbox = Sandbox::new("engine-abort-pending-tool");
    let slot: Arc<Mutex<Option<Arc<Core>>>> = Arc::new(Mutex::new(None));
    let aborter = Arc::clone(&slot);
    // 分段写：先写完整的 tool_call（Core 会解析出 tool_use），再在两次写之间中止，
    // 最后写 finish_reason / [DONE]。这样 `cancelled == true` 且 `tool_uses` 非空，
    // 精确复现「assistant 已落盘带 tool_use，但工具未执行」的中断窗口。
    let llm = FakeLlm::start_gated(
        |_, _| {
            let first = format!(
                "data: {}\n\n",
                json!({ "choices": [{ "delta": { "tool_calls": [
                    { "index": 0, "id": "call_1", "function": {
                        "name": "Bash", "arguments": "{\"command\":\"touch should-not-run\"}" } }
                ] } }] })
            );
            let second = format!(
                "data: {}\n\ndata: [DONE]\n\n",
                json!({ "choices": [{ "delta": {}, "finish_reason": "tool_calls" }] })
            );
            (first, second)
        },
        move || {
            // 等 Core 把 `first` 里的 tool_call 解析完（此时它阻塞在下一行读上，
            // 而 cancel 只在「读下一行之前」被检查），再置 cancel。
            std::thread::sleep(std::time::Duration::from_millis(150));
            if let Some(core) = aborter.lock().unwrap().as_ref() {
                core.on_abort("s1");
            }
        },
    );
    prepare(&sandbox, &llm.base_url, "auto");

    let harness = EngineHarness::allow_all();
    *slot.lock().unwrap() = Some(Arc::clone(&harness.core));
    submit(&harness, "s1", "跑一下", "u-1");
    assert!(harness.wait_query_end());

    // 工具不应真的执行
    assert!(!sandbox.workspace.join("should-not-run").exists());

    // tool_result 事件 + 落盘的 tool_result block
    let results = harness.sink.events_of("toolResult");
    assert_eq!(results.len(), 1, "got {results:?}");
    assert_eq!(results[0]["status"], "error");
    assert_eq!(results[0]["output"], "Command was interrupted");

    // 卡片必须当场就上架：工具卡片由 `toolPermissionRequested` 建立（宿主
    // `ToolHandler.requestToolPermission` 的 `addMessage`），中断发生在授权之前时
    // 这条请求从没发出过——只补 `toolResult` 会让 UI 只收到一个找不到卡片的
    // 状态更新（缓冲后丢弃），卡片直到下次重放（压缩 / 重开对话）才出现，
    // 看起来就是「中断后压缩，压缩完工具调用又冒出来」
    // （specs/defects/aborted-tool-card-appears-only-after-compaction）。
    let permissions = harness.sink.requests_of("toolPermissionRequested");
    assert_eq!(
        permissions.len(),
        1,
        "中断也必须上架工具卡片: got {permissions:?}"
    );
    assert_eq!(permissions[0]["toolUseId"], "call_1");
    assert_eq!(permissions[0]["toolName"], "Bash");
    assert_eq!(
        permissions[0]["displayArgs"]["command"], "touch should-not-run",
        "卡片要带展开后的入参，重放路径（`build_replay_message_data`）才能给出同样的卡片"
    );
    assert_eq!(permissions[0]["permResult"]["behavior"], "allow");
    // 请求必须先于结果：宿主按 toolCallId 找卡片，顺序颠倒同样落不上
    // （帧序，`toolPermissionRequested` 是 request 帧、`toolResult` 是 event 帧）
    let kinds: Vec<String> = harness
        .sink
        .frames()
        .iter()
        .map(|frame| {
            frame
                .get("event")
                .and_then(|event| event.get("type"))
                .or_else(|| frame.get("request").and_then(|request| request.get("type")))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        })
        .collect();
    let permission_at = kinds
        .iter()
        .position(|kind| kind == "toolPermissionRequested")
        .expect("toolPermissionRequested");
    let result_at = kinds
        .iter()
        .position(|kind| kind == "toolResult")
        .expect("toolResult");
    assert!(permission_at < result_at, "帧序: {kinds:?}");

    let workspace = sandbox.workspace.to_string_lossy().to_string();
    let messages = history::load_messages("s1", &workspace);
    let blocks = messages
        .iter()
        .filter(|message| message["type"] == "user")
        .filter_map(|message| message["message"]["content"].as_array().cloned())
        .flatten()
        .filter(|block| block["type"] == "tool_result")
        .collect::<Vec<_>>();
    assert_eq!(blocks.len(), 1, "got {messages:?}");
    assert_eq!(blocks[0]["tool_use_id"], "call_1");
    assert_eq!(blocks[0]["content"], "Command was interrupted");
    assert_eq!(blocks[0]["exit_code"], -1);
    assert_eq!(blocks[0]["is_canceled"], true);

    // `*User Interrupted*`：UI 事件带 once 标记；记 meta.json 的 `onceMessage`，
    // 不落 jsonl（`docs/hosts/webview-ui.md` 第 11 节）
    let message = harness
        .sink
        .event_of("message")
        .expect("interrupted message");
    assert_eq!(message["data"]["role"], "system");
    assert_eq!(message["data"]["content"], "*User Interrupted*");
    assert_eq!(message["data"]["once"], true);
    let metadata = history::load_metadata("s1", &workspace).expect("meta");
    assert_eq!(metadata["onceMessage"]["content"], "*User Interrupted*");
    assert!(
        !messages.iter().any(
            |message| message["type"] == "system" && message["content"] == "*User Interrupted*"
        ),
        "中断提示不得落盘：got {messages:?}"
    );
}

#[test]
fn abort_during_responses_stream_reports_interruption_not_api_error() {
    // 远程 Core 走 Responses API 时，用户 abort 会让本端提前掐断流，服务端不会补
    // `response.completed`。这属于「用户中断」，不得按 LLM 故障回显
    let sandbox = Sandbox::new("engine-abort-responses");
    let slot: Arc<Mutex<Option<Arc<Core>>>> = Arc::new(Mutex::new(None));
    let aborter = Arc::clone(&slot);
    // 分段写：先写一个未完成的 output_item，在两次写之间 abort，最后写 [DONE]。
    let llm = FakeLlm::start_gated(
        |_, _| {
            let first = format!(
                "data: {}\n\n",
                json!({
                    "type": "response.output_item.added",
                    "item": { "type": "reasoning", "id": "rs_1", "summary": [] },
                })
            );
            let second = "data: [DONE]\n\n".to_string();
            (first, second)
        },
        move || {
            if let Some(core) = aborter.lock().unwrap().as_ref() {
                core.on_abort("s1");
            }
        },
    );
    sandbox.write_llm_settings_with_api_type(&llm.base_url, "auto", "Responses");
    config::set_active_workspace(Some(sandbox.workspace.to_string_lossy().to_string()));

    let harness = EngineHarness::allow_all();
    *slot.lock().unwrap() = Some(Arc::clone(&harness.core));
    submit(&harness, "s1", "你好", "u-1");
    assert!(harness.wait_query_end());

    let messages = harness.sink.events_of("message");
    assert!(
        !messages.iter().any(|event| event["data"]["content"]
            .as_str()
            .unwrap_or("")
            .contains("LLM API Error")),
        "abort 不得按 LLM 故障回显：{messages:?}"
    );
    assert!(
        messages.iter().any(|event| {
            event["data"]["role"] == "system" && event["data"]["content"] == "*User Interrupted*"
        }),
        "应当上报 *User Interrupted*：{messages:?}"
    );
}

#[test]
fn bash_streams_tool_progress_frames() {
    // Bash 的流式输出经 `toolProgress` 帧实时推给 UI（而不是等命令结束）。
    let sandbox = Sandbox::new("engine-tool-progress");
    let llm = FakeLlm::start(|index, _| {
        if index == 0 {
            openai_tool_sse(
                "call_1",
                "Bash",
                r#"{"command":"echo hello-progress", "description": "test command"}"#,
            )
        } else {
            openai_text_sse(&["好的"])
        }
    });
    prepare(&sandbox, &llm.base_url, "auto");

    let harness = EngineHarness::allow_all();
    submit(&harness, "s1", "跑一下", "u-1");
    assert!(harness.wait_query_end());

    let events = harness.sink.events_of("toolProgress");
    assert!(
        !events.is_empty(),
        "应上报 toolProgress：{:?}",
        harness.sink.event_types()
    );
    let event = &events[0];
    assert_eq!(event["sessionId"], "s1");
    assert_eq!(event["toolUseId"], "call_1");
    assert_eq!(event["progress"]["type"], "bash_progress");
    assert_eq!(event["progress"]["timeoutMs"], 60_000);
    // `taskId` 不应出现（序列化时会被丢掉）
    assert!(
        event["progress"].get("taskId").is_none(),
        "got {}",
        event["progress"]
    );
    assert!(event["progress"]["elapsedTimeSeconds"].as_f64().is_some());
    assert!(event["progress"]["totalLines"].as_u64().is_some());
    let joined: String = events
        .iter()
        .map(|event| {
            event["progress"]["output"]
                .as_str()
                .unwrap_or("")
                .to_string()
        })
        .collect();
    assert!(joined.contains("hello-progress"), "got {joined:?}");
}

#[test]
fn failed_tool_results_get_the_executing_prefix() {
    // `call()` 抛错的 tool_result 内容加 `Error executing <Tool>: `，
    // 但 UI 的 `toolResult.output` 用裸消息。
    let sandbox = Sandbox::new("engine-tool-error-prefix");
    let llm = FakeLlm::start(|index, _| {
        if index == 0 {
            openai_tool_sse("call_1", "Read", r#"{"file_path":"missing.txt"}"#)
        } else {
            openai_text_sse(&["好的"])
        }
    });
    prepare(&sandbox, &llm.base_url, "auto");

    let harness = EngineHarness::allow_all();
    submit(&harness, "s1", "读一下", "u-1");
    assert!(harness.wait_query_end());

    let result = harness.sink.event_of("toolResult").expect("toolResult");
    assert_eq!(result["status"], "error");
    let bare = result["output"].as_str().unwrap();
    assert!(bare.starts_with("File not found:"), "got {result}");
    assert!(
        !bare.starts_with("Error executing"),
        "UI 用裸消息: {result}"
    );

    let workspace = sandbox.workspace.to_string_lossy().to_string();
    let messages = history::load_messages("s1", &workspace);
    let content = messages
        .iter()
        .filter_map(|message| message["message"]["content"].as_array().cloned())
        .flatten()
        .find(|block| block["type"] == "tool_result")
        .map(|block| block["content"].as_str().unwrap().to_string())
        .expect("tool_result block");
    assert!(
        content.starts_with("Error executing Read: File not found:"),
        "got {content}"
    );
}

#[test]
fn unknown_tools_are_reported_without_the_executing_prefix() {
    let sandbox = Sandbox::new("engine-unknown-tool");
    let llm = FakeLlm::start(|index, _| {
        if index == 0 {
            openai_tool_sse("call_1", "NoSuchTool", r#"{}"#)
        } else {
            openai_text_sse(&["好的"])
        }
    });
    prepare(&sandbox, &llm.base_url, "auto");

    let harness = EngineHarness::allow_all();
    submit(&harness, "s1", "试试", "u-1");
    assert!(harness.wait_query_end());

    let result = harness.sink.event_of("toolResult").expect("toolResult");
    assert_eq!(result["output"], "Error: Tool \"NoSuchTool\" not found");
    assert_eq!(result["status"], "error");
}

#[test]
fn abort_during_the_tool_loop_skips_the_next_llm_round() {
    let sandbox = Sandbox::new("engine-cancel-mid-turn");
    let bodies = Arc::new(Mutex::new(Vec::<Value>::new()));
    let captured = Arc::clone(&bodies);
    let llm = FakeLlm::start(move |_, body| {
        captured.lock().unwrap().push(body.clone());
        openai_tool_sse(
            "call_1",
            "Bash",
            r#"{"command":"touch should-not-run", "description": "test command"}"#,
        )
    });
    prepare(&sandbox, &llm.base_url, "manual");

    // 用户确认框在途时顺手取消：工具**不执行**，且不再回到 LLM 要第二轮。
    // 权限往返已发后不等，工具循环里唯一阻塞等用户的窗口就是 userChoice
    // （specs/defects/orphan-stalls-on-permission-roundtrip.md）。
    let slot: Arc<Mutex<Option<Arc<Core>>>> = Arc::new(Mutex::new(None));
    let responder_slot = Arc::clone(&slot);
    let harness = EngineHarness::start(move |request| {
        if request["type"] == "userChoice" {
            if let Some(core) = responder_slot.lock().unwrap().as_ref() {
                core.on_abort("s1");
            }
            // abort 后宿主拒绝挂起的选择框：按失败应答收敛
            return None;
        }
        Some(json!({}))
    });
    *slot.lock().unwrap() = Some(Arc::clone(&harness.core));

    submit(&harness, "s1", "跑一下", "u-1");
    assert!(harness.wait_query_end());

    assert_eq!(
        bodies.lock().unwrap().len(),
        1,
        "取消后不应再发起第二轮 LLM 调用"
    );
    let result = harness.sink.event_of("toolResult").expect("toolResult");
    assert_eq!(result["status"], "error");
    assert_eq!(harness.sink.events_of("toolResult").len(), 1);
    // 工具没有真的执行
    assert!(!sandbox.workspace.join("should-not-run").exists());

    // 中止提示照常上报（一次性通知，不落 jsonl）
    let system = harness
        .sink
        .events_of("message")
        .into_iter()
        .find(|event| event["data"]["role"] == "system")
        .expect("interrupted system message");
    assert_eq!(system["data"]["content"], "*User Interrupted*");
    assert_eq!(system["data"]["once"], true);
    // 类别标记让 UI 在通知末尾渲染「继续」入口（复用 retryQuery 上行）
    assert_eq!(system["data"]["noticeKind"], "userInterrupted");
    let workspace = sandbox.workspace.to_string_lossy().to_string();
    assert_eq!(
        history::load_metadata("s1", &workspace).expect("meta")["onceMessage"]["content"],
        "*User Interrupted*"
    );
    assert_eq!(
        history::load_metadata("s1", &workspace).expect("meta")["onceMessage"]["noticeKind"],
        "userInterrupted"
    );

    // specs/050 FR-001 / AC-4：abort 主动打断在途 userChoice 并宣告作废。
    // 打断靠 drop sender（等待方立刻拿到 Disconnected），不是轮询会话 cancel 标记。
    let canceled = harness
        .sink
        .events_of("userChoiceCanceled")
        .into_iter()
        .next()
        .expect("abort 后应发一条 userChoiceCanceled");
    assert_eq!(canceled["sessionId"], "s1");
    assert_eq!(canceled["reason"], "aborted");
    let issued = harness.sink.requests_of("userChoice");
    assert_eq!(issued.len(), 1, "一次提问只发一个 userChoice 请求");
    // 宣告里的标识与请求下发的标识同源：宿主据此精确撤回那一条 pending
    assert_eq!(
        canceled["choiceRequestId"], issued[0]["options"]["choiceRequestId"],
        "作废宣告必须带发起时下发的同一 choiceRequestId"
    );
}

#[test]
fn abort_during_tool_execution_reports_interruption() {
    // 工具**已开始执行**后才中止：Bash 子进程被杀 → tool_result 为
    // `Command was interrupted`，且本轮收尾必须上报 `*User Interrupted*`
    let sandbox = Sandbox::new("engine-abort-mid-execution");
    // 先建标记文件证明工具已开跑，再长睡等待 abort（cwd 即 workspace）。
    let llm = FakeLlm::start(|index, _| {
        if index == 0 {
            openai_tool_sse(
                "call_1",
                "Bash",
                r#"{"command":"touch started.marker && sleep 30", "description": "test command","restricted":false}"#,
            )
        } else {
            openai_text_sse(&["不应到达第二轮"])
        }
    });
    prepare(&sandbox, &llm.base_url, "auto");

    let harness = EngineHarness::allow_all();
    submit(&harness, "s1", "跑一下", "u-1");

    // 等工具真的开始执行再中止，确保命中「执行中到达」的窗口
    let marker = sandbox.workspace.join("started.marker");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while !marker.exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(marker.exists(), "工具未开始执行，无法复现执行中中止");
    harness.core.on_abort("s1");

    assert!(harness.wait_query_end());

    let results = harness.sink.events_of("toolResult");
    assert_eq!(results.len(), 1, "got {results:?}");
    assert_eq!(results[0]["status"], "error");
    assert!(
        results[0]["output"]
            .as_str()
            .unwrap_or("")
            .contains("Command was interrupted"),
        "got {results:?}"
    );
    // 中止后不再回到 LLM
    let system = harness
        .sink
        .events_of("message")
        .into_iter()
        .find(|event| event["data"]["role"] == "system")
        .expect("interrupted system message");
    assert_eq!(system["data"]["content"], "*User Interrupted*");
    // 一次性通知：UI 事件带 once 标记；记 meta.json 的 `onceMessage`，不落 jsonl
    // （`docs/hosts/webview-ui.md` 第 11 节）
    assert_eq!(system["data"]["once"], true);
    let workspace = sandbox.workspace.to_string_lossy().to_string();
    assert_eq!(
        history::load_metadata("s1", &workspace).expect("meta")["onceMessage"]["content"],
        "*User Interrupted*"
    );
    assert!(
        !history::load_messages("s1", &workspace).iter().any(
            |message| message["type"] == "system" && message["content"] == "*User Interrupted*"
        ),
        "中断提示不得落盘"
    );
}

// ==================== 权限请求：允许路径也要上架卡片 ====================

/// **允许**的工具也要发一次
/// `toolPermissionRequested`（UI 借此上架工具卡片；Edit / Write 还靠它写 `_meta`），
/// 而不是只在 `ask` 时才发。
#[test]
fn allowed_tool_still_emits_the_permission_request() {
    let sandbox = Sandbox::new("engine-allow-permission-request");
    std::fs::write(sandbox.workspace.join("sample.txt"), "hello\n").unwrap();
    let llm = FakeLlm::start(|index, _| {
        if index == 0 {
            openai_tool_sse("call_1", "Read", r#"{"file_path":"sample.txt"}"#)
        } else {
            openai_text_sse(&["好的"])
        }
    });
    prepare(&sandbox, &llm.base_url, "manual");

    // 真实 UI 的 ToolHandler 原样回传 permResult；allow 不再弹确认框
    let harness = EngineHarness::start(|request| match request["type"].as_str().unwrap() {
        "toolPermissionRequested" => Some(request["permResult"].clone()),
        _ => Some(json!({})),
    });
    submit(&harness, "s1", "读一下", "u-1");
    assert!(harness.wait_query_end());

    let requests = harness.sink.requests_of("toolPermissionRequested");
    assert_eq!(requests.len(), 1, "允许的工具也要请求一次权限（上架卡片）");
    let request = &requests[0];
    assert_eq!(request["toolName"], "Read");
    assert_eq!(request["permResult"]["behavior"], "allow");
    // `buildTool` 默认 checkPermissions 返回 updatedInput = 规范化入参
    assert_eq!(
        request["permResult"]["updatedInput"]["file_path"],
        "sample.txt"
    );
    // displayArgs 展开为会话工作目录下的绝对路径
    let expected = sandbox
        .workspace
        .join("sample.txt")
        .to_string_lossy()
        .to_string();
    assert_eq!(request["displayArgs"]["file_path"], expected);
    assert!(
        harness.sink.requests_of("userChoice").is_empty(),
        "allow 不应再弹确认框"
    );

    let result = harness.sink.event_of("toolResult").expect("toolResult");
    assert_eq!(result["status"], "success");

    // 授权前一次、执行前再一次 toolCall
    assert_eq!(
        harness.sink.events_of("toolCall").len(),
        2,
        "授权前 / 执行前各发一次 toolCall"
    );

    // 执行前追加 `_meta.confirmTimestamp`，历史回放时与 toolCallTimestamp 合并
    let messages = crate::history::load_messages("s1", &sandbox.workspace.to_string_lossy());
    let block = messages
        .iter()
        .flat_map(|message| {
            message
                .get("message")
                .and_then(|inner| inner.get("content"))
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
        })
        .find(|block| block.get("type").and_then(Value::as_str) == Some("tool_use"))
        .expect("assistant tool_use block");
    assert!(
        block["_meta"]["toolCallTimestamp"].as_u64().is_some(),
        "toolCallTimestamp 应保留"
    );
    assert!(
        block["_meta"]["confirmTimestamp"].as_u64().is_some(),
        "confirmTimestamp 应写入并回放"
    );
}

/// Edit 的权限请求要带上 diff 预览字段（宿主据此写 tool_use 的 `_meta`、
/// webview 据此渲染卡片 diff），路径展开为绝对路径。
#[test]
fn edit_permission_request_carries_the_diff_preview() {
    let sandbox = Sandbox::new("engine-edit-permission-preview");
    std::fs::write(sandbox.workspace.join("a.txt"), "alpha\nbeta\ngamma\n").unwrap();
    // 权限阶段只看 Edit 的 diff 预览；执行阶段的读后失效守卫（specs/038）要求先读过
    sandbox.seed_read("s1", "a.txt");
    let llm = FakeLlm::start(|index, _| {
        if index == 0 {
            openai_tool_sse(
                "call_1",
                "Edit",
                r#"{"file_path":"a.txt","old_string":"beta","new_string":"BETA"}"#,
            )
        } else {
            openai_text_sse(&["好的"])
        }
    });
    prepare(&sandbox, &llm.base_url, "manual");

    // allow_all：权限结果保持 ask（用户选择框 index 0 = 允许）
    let harness = EngineHarness::allow_all();
    submit(&harness, "s1", "改一下", "u-1");
    assert!(harness.wait_query_end());

    let requests = harness.sink.requests_of("toolPermissionRequested");
    assert_eq!(requests.len(), 1);
    let perm = &requests[0]["permResult"];
    assert_eq!(perm["behavior"], "ask");
    assert_eq!(perm["beforeContent"], "alpha\nbeta\ngamma\n");
    assert_eq!(perm["afterContent"], "alpha\nBETA\ngamma\n");
    assert_eq!(perm["contextBefore"], json!(["alpha"]));
    assert_eq!(perm["contextAfter"], json!(["gamma"]));
    assert_eq!(perm["startLine"], 2);
    assert_eq!(perm["endLine"], 2);
    assert_eq!(perm["lineEndings"], "LF");

    let display = &requests[0]["displayArgs"];
    let expected_path = sandbox
        .workspace
        .join("a.txt")
        .to_string_lossy()
        .to_string();
    assert_eq!(display["file_path"], expected_path);
    assert_eq!(display["old_string"], "beta");
    assert_eq!(display["new_string"], "BETA");
    assert_eq!(display["replace_all"], false);
    assert_eq!(display["startLine"], 2);
    assert_eq!(display["endLine"], 2);

    // 用户允许后真的写盘
    assert_eq!(
        std::fs::read_to_string(sandbox.workspace.join("a.txt")).unwrap(),
        "alpha\nBETA\ngamma\n"
    );
}

/// auto 模式把 Edit 的 ask 自动放行为 allow，但 diff 字段必须保留
/// （否则「无授权流程」的用户看不到自动应用的改动）。
#[test]
fn auto_mode_edit_keeps_the_diff_in_the_allowed_permission_result() {
    let sandbox = Sandbox::new("engine-edit-auto-diff");
    std::fs::write(sandbox.workspace.join("a.txt"), "alpha\nbeta\n").unwrap();
    // 执行阶段过读后失效守卫（specs/038）：先登记一次读取
    sandbox.seed_read("s1", "a.txt");
    let llm = FakeLlm::start(|index, _| {
        if index == 0 {
            openai_tool_sse(
                "call_1",
                "Edit",
                r#"{"file_path":"a.txt","old_string":"beta","new_string":"BETA"}"#,
            )
        } else {
            openai_text_sse(&["好的"])
        }
    });
    prepare(&sandbox, &llm.base_url, "auto");

    let harness = EngineHarness::start(|request| match request["type"].as_str().unwrap() {
        "toolPermissionRequested" => Some(request["permResult"].clone()),
        _ => Some(json!({})),
    });
    submit(&harness, "s1", "改一下", "u-1");
    assert!(harness.wait_query_end());

    let requests = harness.sink.requests_of("toolPermissionRequested");
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0]["permResult"]["behavior"], "allow");
    assert_eq!(requests[0]["permResult"]["beforeContent"], "alpha\nbeta\n");
    assert_eq!(requests[0]["permResult"]["afterContent"], "alpha\nBETA\n");
    assert_eq!(requests[0]["displayArgs"]["beforeContent"], "alpha\nbeta\n");
    assert_eq!(requests[0]["displayArgs"]["afterContent"], "alpha\nBETA\n");
    assert!(
        harness.sink.requests_of("userChoice").is_empty(),
        "auto 模式不应弹确认框"
    );
    assert_eq!(
        std::fs::read_to_string(sandbox.workspace.join("a.txt")).unwrap(),
        "alpha\nBETA\n"
    );
}

/// Write 新建文件：permResult.beforeContent = null（回滚时删除文件），
/// displayArgs 带 content / contentPreview / totalLines。
#[test]
fn write_permission_request_carries_the_preview_fields() {
    let sandbox = Sandbox::new("engine-write-permission-preview");
    let llm = FakeLlm::start(|index, _| {
        if index == 0 {
            openai_tool_sse(
                "call_1",
                "Write",
                r#"{"file_path":"new.txt","content":"hello\nworld"}"#,
            )
        } else {
            openai_text_sse(&["好的"])
        }
    });
    prepare(&sandbox, &llm.base_url, "manual");

    let harness = EngineHarness::allow_all();
    submit(&harness, "s1", "写个文件", "u-1");
    assert!(harness.wait_query_end());

    let requests = harness.sink.requests_of("toolPermissionRequested");
    assert_eq!(requests.len(), 1);
    let perm = &requests[0]["permResult"];
    assert_eq!(perm["behavior"], "ask");
    assert!(
        perm["beforeContent"].is_null(),
        "新建文件 beforeContent 必须是 null"
    );
    assert_eq!(perm["afterContent"], "hello\nworld");

    let display = &requests[0]["displayArgs"];
    let expected_path = sandbox
        .workspace
        .join("new.txt")
        .to_string_lossy()
        .to_string();
    assert_eq!(display["file_path"], expected_path);
    assert_eq!(display["content"], "hello\nworld");
    assert_eq!(display["contentPreview"], "hello\nworld");
    assert_eq!(display["totalLines"], 2);
    assert_eq!(display["isTruncated"], false);
    assert!(display["beforeContent"].is_null());
    assert_eq!(display["afterContent"], "hello\nworld");

    assert_eq!(
        std::fs::read_to_string(sandbox.workspace.join("new.txt")).unwrap(),
        "hello\nworld"
    );
}

/// Edit 的 diff `_meta` 由 **Core** 落盘（会话 JSONL 的唯一写入点是 Core）：
/// 假宿主不做任何磁盘写入，回放出来的 tool_use block 仍要带
/// `beforeContent` / `afterContent` / `startLine`，回滚据此能还原文件。
#[test]
fn edit_diff_meta_is_persisted_by_core() {
    let sandbox = Sandbox::new("engine-edit-diff-meta");
    std::fs::write(sandbox.workspace.join("a.txt"), "alpha\nbeta\ngamma\n").unwrap();
    let llm = FakeLlm::start(|index, _| {
        if index == 0 {
            openai_tool_sse(
                "call_1",
                "Edit",
                r#"{"file_path":"a.txt","old_string":"beta","new_string":"BETA"}"#,
            )
        } else {
            openai_text_sse(&["好的"])
        }
    });
    prepare(&sandbox, &llm.base_url, "auto");

    let harness = EngineHarness::start(|request| match request["type"].as_str().unwrap() {
        "toolPermissionRequested" => Some(request["permResult"].clone()),
        _ => Some(json!({})),
    });
    submit(&harness, "s1", "改一下", "u-1");
    assert!(harness.wait_query_end());

    let project = sandbox.workspace.to_string_lossy().to_string();
    let messages = crate::history::load_messages("s1", &project);
    let block = messages
        .iter()
        .flat_map(|message| {
            message
                .get("message")
                .and_then(|inner| inner.get("content"))
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
        })
        .find(|block| block.get("type").and_then(Value::as_str) == Some("tool_use"))
        .expect("assistant tool_use block");
    let meta = block.get("_meta").expect("tool_use._meta");
    assert_eq!(meta["beforeContent"], "alpha\nbeta\ngamma\n");
    assert_eq!(meta["afterContent"], "alpha\nBETA\ngamma\n");
    assert_eq!(meta["startLine"], 2);
    assert_eq!(meta["endLine"], 2);

    // 回滚依赖这份备份：改回原文
    let message = crate::rollback::rollback_edit("s1", "call_1", "before", None);
    assert!(message.contains("restored 1 file"), "回滚应成功：{message}");
    assert_eq!(
        std::fs::read_to_string(sandbox.workspace.join("a.txt")).unwrap(),
        "alpha\nbeta\ngamma\n"
    );
}

/// Write 新建文件时 `beforeContent` 落成 JSON `null`：回滚据此**删除**文件
/// （空串表示「原有内容为空串」，语义不同）。
#[test]
fn write_new_file_diff_meta_records_null_before() {
    let sandbox = Sandbox::new("engine-write-diff-meta");
    let llm = FakeLlm::start(|index, _| {
        if index == 0 {
            openai_tool_sse(
                "call_1",
                "Write",
                r#"{"file_path":"new.txt","content":"hello\n"}"#,
            )
        } else {
            openai_text_sse(&["好的"])
        }
    });
    prepare(&sandbox, &llm.base_url, "auto");

    let harness = EngineHarness::start(|request| match request["type"].as_str().unwrap() {
        "toolPermissionRequested" => Some(request["permResult"].clone()),
        _ => Some(json!({})),
    });
    submit(&harness, "s1", "写个文件", "u-1");
    assert!(harness.wait_query_end());

    let project = sandbox.workspace.to_string_lossy().to_string();
    let messages = crate::history::load_messages("s1", &project);
    let block = messages
        .iter()
        .flat_map(|message| {
            message
                .get("message")
                .and_then(|inner| inner.get("content"))
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
        })
        .find(|block| block.get("type").and_then(Value::as_str) == Some("tool_use"))
        .expect("assistant tool_use block");
    let meta = block.get("_meta").expect("tool_use._meta");
    assert!(
        meta.get("beforeContent").is_some(),
        "beforeContent 必须落盘（null 也要写）：{meta:?}"
    );
    assert!(meta["beforeContent"].is_null(), "新建文件记 null");
    assert_eq!(meta["afterContent"], "hello\n");
}

/// 默认 checkPermissions 回传的 `updatedInput`
/// 是 zod 规范化产物；与当前内存入参不同（如 `offset: "2"` 被 coerce 成 `2`）时，
/// 追加一条 `tool_use_update`，保证历史恢复后拿到规范化入参。
#[test]
fn updated_input_coercion_is_persisted_as_a_tool_use_update() {
    let sandbox = Sandbox::new("engine-updated-input-coercion");
    std::fs::write(sandbox.workspace.join("sample.txt"), "l1\nl2\nl3\n").unwrap();
    let llm = FakeLlm::start(|index, _| {
        if index == 0 {
            openai_tool_sse(
                "call_1",
                "Read",
                r#"{"file_path":"sample.txt","offset":"2"}"#,
            )
        } else {
            openai_text_sse(&["好的"])
        }
    });
    prepare(&sandbox, &llm.base_url, "manual");

    let harness = EngineHarness::start(|request| match request["type"].as_str().unwrap() {
        "toolPermissionRequested" => Some(request["permResult"].clone()),
        _ => Some(json!({})),
    });
    submit(&harness, "s1", "读一下", "u-1");
    assert!(harness.wait_query_end());

    // permResult.updatedInput 是规范化后的数字 offset
    let request = &harness.sink.requests_of("toolPermissionRequested")[0];
    assert_eq!(request["permResult"]["updatedInput"]["offset"], 2);

    // 历史恢复时 tool_use 的 input 被回放为数字 offset（不是原始字符串）
    let messages = crate::history::load_messages("s1", &sandbox.workspace.to_string_lossy());
    let block = messages
        .iter()
        .flat_map(|message| {
            message
                .get("message")
                .and_then(|inner| inner.get("content"))
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
        })
        .find(|block| block.get("type").and_then(Value::as_str) == Some("tool_use"))
        .expect("assistant tool_use block");
    assert_eq!(
        block["input"]["offset"], 2,
        "coerce 后的 offset 应落盘并回放: {block}"
    );
}

// ==================== 权限拒绝：剩余工具取消 / 本轮终止 ====================

/// 一条 OpenAI SSE 里返回**多个** tool_call（并行工具调用）。
fn openai_multi_tool_sse(calls: &[(&str, &str, &str)]) -> String {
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

#[test]
fn permission_deny_cancels_the_remaining_tools_in_the_batch() {
    // 一个工具被拒（用户在确认框拒答且带原因）时，
    // 剩余工具不再执行、也不请求权限，而是逐条补发取消结果（is_canceled=true）。
    let sandbox = Sandbox::new("engine-permission-cancel-remaining");
    let llm = FakeLlm::start(|index, _| {
        if index == 0 {
            openai_multi_tool_sse(&[
                (
                    "call_1",
                    "Bash",
                    r#"{"command":"touch first.txt", "description": "test command"}"#,
                ),
                (
                    "call_2",
                    "Bash",
                    r#"{"command":"touch second.txt", "description": "test command"}"#,
                ),
            ])
        } else {
            openai_text_sse(&["好的"])
        }
    });
    prepare(&sandbox, &llm.base_url, "manual");

    let harness = EngineHarness::start(|request| match request["type"].as_str().unwrap() {
        // 决策取本地（manual + 写文件 → ask）：确认框拒答带原因 → 不终止本轮
        "userChoice" => Some(json!({ "index": 1, "reply": "策略禁止" })),
        _ => Some(json!({})),
    });
    submit(&harness, "s1", "跑两条", "u-1");
    assert!(harness.wait_query_end());

    let results = harness.sink.events_of("toolResult");
    assert_eq!(results.len(), 2, "被拒工具 + 剩余工具都要有 toolResult");
    assert_eq!(results[0]["toolUseId"], "call_1");
    assert_eq!(results[0]["output"], "用户拒绝操作，原因：策略禁止");
    assert_eq!(results[0]["status"], "error");
    assert_eq!(results[1]["toolUseId"], "call_2");
    assert_eq!(
        results[1]["output"],
        "Tool \"Bash\" was canceled because a previous tool in the batch was denied"
    );
    assert_eq!(results[1]["status"], "error");

    // 剩余工具既不请求权限也不执行
    assert_eq!(harness.sink.requests_of("toolPermissionRequested").len(), 1);
    assert!(!sandbox.workspace.join("first.txt").exists());
    assert!(!sandbox.workspace.join("second.txt").exists());

    // 落盘的 tool_result block：被拒 exit_code=-1/is_canceled=false，取消 exit_code=-1/is_canceled=true
    let messages = crate::history::load_messages("s1", &sandbox.workspace.to_string_lossy());
    let blocks = messages
        .iter()
        .find_map(|message| {
            let content = message.get("message")?.get("content")?.as_array()?;
            if content
                .first()
                .and_then(|block| block.get("type"))
                .and_then(Value::as_str)
                == Some("tool_result")
            {
                Some(content.clone())
            } else {
                None
            }
        })
        .expect("应当落盘一条 tool_result 消息");
    assert_eq!(blocks[0]["is_canceled"], false);
    assert_eq!(blocks[0]["exit_code"], -1);
    assert_eq!(blocks[1]["is_canceled"], true);
    assert_eq!(blocks[1]["exit_code"], -1);

    // checkPermissions / 用户拒答不设置 shouldTerminate：结果仍交回 LLM
    assert_eq!(harness.sink.events_of("aiBegin").len(), 2);
}

#[test]
fn permission_refusal_without_a_reason_terminates_the_turn() {
    // `shouldTerminate = !hasReply`——不带原因地拒绝 → 本轮直接结束，
    // 补发 `*User Interrupted*` 且不再回 LLM。
    let sandbox = Sandbox::new("engine-permission-terminate");
    let llm = FakeLlm::start(|index, _| {
        if index == 0 {
            openai_tool_sse(
                "call_1",
                "Bash",
                r#"{"command":"touch marker.txt", "description": "test command"}"#,
            )
        } else {
            openai_text_sse(&["不该被调用"])
        }
    });
    prepare(&sandbox, &llm.base_url, "manual");

    let harness = EngineHarness::start(|request| match request["type"].as_str().unwrap() {
        "toolPermissionRequested" => Some(json!({ "behavior": "ask" })),
        "userChoice" => Some(json!({ "index": 1 })),
        _ => Some(json!({})),
    });
    submit(&harness, "s1", "跑一下", "u-1");
    assert!(harness.wait_query_end());

    let result = harness.sink.event_of("toolResult").unwrap();
    assert_eq!(result["output"], "用户拒绝操作");
    assert!(!sandbox.workspace.join("marker.txt").exists());
    assert_eq!(
        harness.sink.events_of("aiBegin").len(),
        1,
        "不带原因地拒绝后不应再发起 LLM 请求"
    );
    let interrupted = harness.sink.events_of("message").iter().any(|event| {
        event["data"]["role"] == "system" && event["data"]["content"] == "*User Interrupted*"
    });
    assert!(interrupted, "应当上报 *User Interrupted* 系统消息");
}

#[test]
fn permission_refusal_with_a_reason_continues_the_turn() {
    // 带了拒绝原因说明用户还想继续对话 → 结果交回 LLM 再问一轮。
    let sandbox = Sandbox::new("engine-permission-refusal-reason");
    let llm = FakeLlm::start(|index, _| {
        if index == 0 {
            openai_tool_sse(
                "call_1",
                "Bash",
                r#"{"command":"touch marker.txt", "description": "test command"}"#,
            )
        } else {
            openai_text_sse(&["换个方式"])
        }
    });
    prepare(&sandbox, &llm.base_url, "manual");

    let harness = EngineHarness::start(|request| match request["type"].as_str().unwrap() {
        "toolPermissionRequested" => Some(json!({ "behavior": "ask" })),
        "userChoice" => Some(json!({ "index": 1, "reply": "换个方式" })),
        _ => Some(json!({})),
    });
    submit(&harness, "s1", "跑一下", "u-1");
    assert!(harness.wait_query_end());

    let result = harness.sink.event_of("toolResult").unwrap();
    assert_eq!(result["output"], "用户拒绝操作，原因：换个方式");
    assert_eq!(harness.sink.events_of("aiBegin").len(), 2);
    let interrupted = harness.sink.events_of("message").iter().any(|event| {
        event["data"]["role"] == "system" && event["data"]["content"] == "*User Interrupted*"
    });
    assert!(!interrupted, "带原因的拒绝不应上报 *User Interrupted*");
}

#[test]
fn rename_without_a_metadata_file_creates_it_and_broadcasts_title_changed() {
    // 显式改标题必须
    // 落盘（meta.json 缺失时建档），再广播事件——UI 只消费真实数据变更后的事件，
    // 否则重启 / 刷新列表后标题回到「未命名」。
    let sandbox = Sandbox::new("engine-rename-no-metadata");
    let workspace = sandbox.workspace.to_string_lossy().to_string();
    config::set_active_workspace(Some(workspace.clone()));
    let harness = EngineHarness::allow_all();

    assert!(
        history::load_metadata("ghost", &workspace).is_none(),
        "测试前提：无 meta.json"
    );
    harness.core.on_conversation_renamed("ghost", "标题");
    let title = harness.sink.event_of("titleChanged").expect("titleChanged");
    assert_eq!(title["sessionId"], "ghost");
    assert_eq!(title["title"], "标题");
    assert!(harness.sink.event_of("conversationListChanged").is_some());
    let metadata = history::load_metadata("ghost", &workspace).expect("meta.json 已建档");
    assert_eq!(metadata["title"], "标题");
    assert_eq!(metadata["messageCount"], 0, "无消息时计数为 0");
    assert!(
        history::messages_path("ghost", &workspace)
            .map(|path| path.exists())
            .unwrap_or(false),
        "补空 .jsonl"
    );
}

// ==================== 工具入参 double-encode 解包 ====================

#[test]
fn tool_use_block_unwraps_double_encoded_input() {
    // Provider 把整个入参再 JSON.stringify 一次：`"{\"command\":\"ls\"}"`
    let inner = r#"{"command":"ls -la", "description": "test command"}"#;
    let double = serde_json::to_string(inner).unwrap();
    let block = tool_use_block("call_1", "Bash", &double, &json!({}));
    assert_eq!(block["input"]["command"], "ls -la");
    // 普通字符串不能被误改成对象
    let plain = tool_use_block("call_2", "Bash", r#""hello""#, &json!({}));
    assert_eq!(plain["input"], "hello");
}

#[test]
fn double_encoded_tool_input_still_executes_and_is_persisted_as_an_update() {
    let sandbox = Sandbox::new("engine-double-encoded-input");
    let llm = FakeLlm::start(|index, _| {
        if index == 0 {
            let inner = r#"{"command":"touch marker.txt", "description": "test command"}"#;
            let double = serde_json::to_string(inner).unwrap();
            openai_tool_sse("call_1", "Bash", &double)
        } else {
            openai_text_sse(&["完成"])
        }
    });
    prepare(&sandbox, &llm.base_url, "auto");
    let workspace = sandbox.workspace.to_string_lossy().to_string();

    let harness = EngineHarness::allow_all();
    submit(&harness, "s1", "跑一下", "u-1");
    assert!(harness.wait_query_end());

    let result = harness.sink.event_of("toolResult").unwrap();
    assert_eq!(result["status"], "success");
    assert!(
        sandbox.workspace.join("marker.txt").exists(),
        "命令应当真的执行"
    );

    // 落盘：assistant 消息里的 input 仍是 double-encode 的原样，
    // 但 `tool_use_update` 记录会在加载历史时把入参还原成对象。
    let messages = history::load_messages("s1", &workspace);
    let tool_use = messages
        .iter()
        .find_map(|message| {
            message
                .get("message")?
                .get("content")?
                .as_array()?
                .iter()
                .find(|block| block.get("type").and_then(Value::as_str) == Some("tool_use"))
                .cloned()
        })
        .expect("应当落盘 tool_use block");
    assert_eq!(tool_use["input"]["command"], "touch marker.txt");
}

#[test]
fn field_level_json_string_input_is_unwrapped_and_persisted_as_an_update() {
    // `todos` 被 Provider 序列化成字符串（字段级 double-encode）：
    // 内存里要能解包执行，落盘后也要能靠 `tool_use_update` 还原成数组。
    let sandbox = Sandbox::new("engine-field-encoded-input");
    let llm = FakeLlm::start(|index, _| {
        if index == 0 {
            let todos = serde_json::to_string(&json!([
                { "content": "写测试", "status": "pending" }
            ]))
            .unwrap();
            let args = serde_json::to_string(&json!({ "todos": todos })).unwrap();
            openai_tool_sse("call_1", "TodoWrite", &args)
        } else {
            openai_text_sse(&["完成"])
        }
    });
    prepare(&sandbox, &llm.base_url, "auto");
    let workspace = sandbox.workspace.to_string_lossy().to_string();

    let harness = EngineHarness::allow_all();
    submit(&harness, "s1", "建个清单", "u-1");
    assert!(harness.wait_query_end());

    let result = harness.sink.event_of("toolResult").unwrap();
    assert_eq!(result["status"], "success");
    assert!(
        result["output"].as_str().unwrap().contains("1 items"),
        "got {result}"
    );

    // 原始 jsonl 里的 assistant tool_use.input.todos 仍是字符串
    let raw = std::fs::read_to_string(history::messages_path("s1", &workspace).unwrap()).unwrap();
    let raw_tool_use = raw
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find_map(|record| {
            record
                .get("message")?
                .get("message")?
                .get("content")?
                .as_array()?
                .iter()
                .find(|block| block.get("type").and_then(Value::as_str) == Some("tool_use"))
                .cloned()
        })
        .expect("应当落盘 tool_use block");
    assert!(raw_tool_use["input"]["todos"].is_string());
    assert!(
        raw.contains("\"type\":\"tool_use_update\""),
        "应当追加 tool_use_update 记录"
    );

    // 加载历史后入参已被回放成数组
    let messages = history::load_messages("s1", &workspace);
    let loaded = messages
        .iter()
        .find_map(|message| {
            message
                .get("message")?
                .get("content")?
                .as_array()?
                .iter()
                .find(|block| block.get("type").and_then(Value::as_str) == Some("tool_use"))
                .cloned()
        })
        .expect("加载后应当有 tool_use block");
    assert_eq!(loaded["input"]["todos"][0]["content"], "写测试");

    // TodoWrite 会写全局会话表（`tools::TODOS`）：不清理会让同片的其它用例
    // （如 `main_tests` 的 `ui_request_answers_session_todos`，同样用 `s1`）读到
    // 这条清单。分片是按用例名取模切的，同片组合随用例增删而变——清理是必须的。
    crate::tools::clear_session_todos("s1");
}

/// 工具不存在：不发 toolCall、不执行，但仍发一次 toolPermissionRequested
/// （permResult 默认 allow），
/// 随后补 `Error: Tool "X" not found` 并跳过该工具。
#[test]
fn unknown_tool_is_reported_and_skipped_without_executing() {
    let sandbox = Sandbox::new("engine-unknown-tool");
    let llm = FakeLlm::start(|index, _| {
        if index == 0 {
            openai_tool_sse("call_x", "Nope", r#"{"a":1}"#)
        } else {
            openai_text_sse(&["好的"])
        }
    });
    prepare(&sandbox, &llm.base_url, "manual");

    let harness = EngineHarness::allow_all();
    submit(&harness, "s1", "跑一下", "u-1");
    assert!(
        harness.wait_query_end(),
        "轮次未结束: {:?}",
        harness.sink.event_types()
    );

    let result = harness.sink.event_of("toolResult").unwrap();
    assert_eq!(result["status"], "error");
    assert_eq!(result["output"], "Error: Tool \"Nope\" not found");
    // TS 的 `!tool` 分支在 `emitToUi(toolCall)` 之前 return
    assert!(harness.sink.event_of("toolCall").is_none());

    // 仍发一次 toolPermissionRequested（UI 上架失败卡片），且不弹确认框
    let requests = harness.sink.requests_of("toolPermissionRequested");
    assert_eq!(requests.len(), 1, "got {requests:?}");
    assert_eq!(requests[0]["permResult"]["behavior"], "allow");
    assert!(harness.sink.requests_of("userChoice").is_empty());

    // 落盘 block：exit_code=-1 / is_canceled=false
    let messages = history::load_messages("s1", &sandbox.workspace.to_string_lossy());
    let block = messages
        .iter()
        .find_map(|message| {
            message
                .get("message")?
                .get("content")?
                .as_array()?
                .iter()
                .find(|block| block.get("type").and_then(Value::as_str) == Some("tool_result"))
                .cloned()
        })
        .expect("应当有 tool_result block");
    assert_eq!(block["exit_code"], -1);
    assert_eq!(block["is_canceled"], false);
    assert_eq!(block["content"], "Error: Tool \"Nope\" not found");
}

/// Bash 语义校验失败（空白命令 / 超长命令）：
/// 产出 `InputValidationError: ...` 并跳过该工具（不执行、不发 toolCall）。
#[test]
fn bash_input_validation_failure_is_reported_and_skipped() {
    let sandbox = Sandbox::new("engine-bash-validation");
    let llm = FakeLlm::start(|index, _| {
        if index == 0 {
            openai_tool_sse(
                "call_1",
                "Bash",
                r#"{"command":"   ", "description": "test command"}"#,
            )
        } else {
            openai_text_sse(&["好的"])
        }
    });
    prepare(&sandbox, &llm.base_url, "auto");

    let harness = EngineHarness::allow_all();
    submit(&harness, "s1", "跑一下", "u-1");
    assert!(
        harness.wait_query_end(),
        "轮次未结束: {:?}",
        harness.sink.event_types()
    );

    let result = harness.sink.event_of("toolResult").unwrap();
    assert_eq!(result["status"], "error");
    assert_eq!(
        result["output"],
        "InputValidationError: Command cannot be empty"
    );
    // 校验在 `emitToUi(toolCall)` 之前返回
    assert!(harness.sink.event_of("toolCall").is_none());
    // 命令没有被执行（工作目录里没有副作用）；tool_result 仍是错误块
    let messages = history::load_messages("s1", &sandbox.workspace.to_string_lossy());
    let block = messages
        .iter()
        .find_map(|message| {
            message
                .get("message")?
                .get("content")?
                .as_array()?
                .iter()
                .find(|block| block.get("type").and_then(Value::as_str) == Some("tool_result"))
                .cloned()
        })
        .expect("应当有 tool_result block");
    assert_eq!(block["exit_code"], -1);
    assert_eq!(block["is_canceled"], false);
}

// ==================== JS 语义对等（parseDataUrl / String()） ====================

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

/// 构造一条带 usage 的 assistant 消息
fn assistant_with_usage(input: u64, output: Value) -> Value {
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

/// 构造一条「本轮刚产出」的 assistant 消息
fn assistant_reply(blocks: Value, stop_reason: &str) -> Value {
    json!({
        "type": "assistant",
        "message": { "role": "assistant", "content": blocks, "stop_reason": stop_reason },
        "uuid": "a-1",
        "timestamp": 1,
    })
}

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
    config::set_active_workspace(Some(workspace.clone()));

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

/// 跑一轮并返回第一次 LLM 请求的正文
fn capture_first_request_body(sandbox: &Sandbox, settings: Value) -> Value {
    let bodies: Arc<std::sync::Mutex<Vec<Value>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
    let captured = Arc::clone(&bodies);
    let llm = FakeLlm::start(move |_index, body| {
        captured.lock().unwrap().push(body.clone());
        openai_text_sse(&["收到"])
    });
    let mut settings = settings;
    settings["llm"]["providers"]["fake"]["baseURL"] = json!(llm.base_url);
    sandbox.write_settings(settings);
    config::set_active_workspace(Some(sandbox.workspace.to_string_lossy().to_string()));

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

fn settings_with_model_config(model_config: Value) -> Value {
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

/// 启动假 LLM 并捕获每次请求体。
fn capture_requests(sandbox: &Sandbox) -> (Arc<std::sync::Mutex<Vec<Value>>>, FakeLlm) {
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
    config::set_active_workspace(Some(sandbox.workspace.to_string_lossy().to_string()));
    (bodies, llm)
}

fn tool_names(body: &Value) -> Vec<String> {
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
    config::set_active_workspace(Some(workspace.clone()));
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
    config::set_active_workspace(Some(workspace.clone()));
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
    config::set_active_workspace(Some(sandbox.workspace.to_string_lossy().to_string()));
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
    config::set_active_workspace(Some(sandbox.workspace.to_string_lossy().to_string()));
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

/// 连续出现的并发安全工具攒成一批**并行**执行。
///
/// 可观测契约：批内所有工具的 `toolCall`（授权一次 + 执行前一次）先发完，再**按原顺序**
/// 发 `toolResult`。串行实现下 `result(call_1)` 会插在 `call_2` 之前，这里必须不是。
#[test]
fn consecutive_concurrency_safe_tools_run_as_one_parallel_batch() {
    let sandbox = Sandbox::new("engine-parallel-batch");
    sandbox.write_file("a.txt", "alpha\n");
    sandbox.write_file("b.txt", "beta\n");
    let llm = FakeLlm::start(|index, _| {
        if index == 0 {
            openai_multi_tool_sse(&[
                ("call_1", "Read", r#"{"file_path":"a.txt"}"#),
                ("call_2", "Read", r#"{"file_path":"b.txt"}"#),
            ])
        } else {
            openai_text_sse(&["读完了"])
        }
    });
    prepare(&sandbox, &llm.base_url, "manual");

    let harness = EngineHarness::allow_all();
    submit(&harness, "s1", "读两个文件", "u-1");
    assert!(harness.wait_query_end(), "轮次应当跑完");

    let sequence: Vec<String> = harness
        .sink
        .events()
        .iter()
        .filter_map(|event| {
            let kind = event["type"].as_str()?;
            if kind != "toolCall" && kind != "toolResult" {
                return None;
            }
            Some(format!(
                "{kind}({})",
                event["toolUseId"].as_str().unwrap_or("")
            ))
        })
        .collect();
    assert_eq!(
        sequence,
        [
            "toolCall(call_1)",
            "toolCall(call_1)",
            "toolCall(call_2)",
            "toolCall(call_2)",
            "toolResult(call_1)",
            "toolResult(call_2)",
        ],
        "并发安全工具应当攒成一批：批内 toolCall 全部先发，toolResult 再按原顺序发"
    );

    // 两个工具都真的执行了（读到了各自文件的内容）
    let outputs: Vec<String> = harness
        .sink
        .events_of("toolResult")
        .into_iter()
        .map(|event| event["output"].as_str().unwrap_or("").to_string())
        .collect();
    assert!(outputs[0].contains("alpha"), "got {outputs:?}");
    assert!(outputs[1].contains("beta"), "got {outputs:?}");
}

/// 非并发安全工具会把前面攒下的批先冲刷掉（批边界 = 连续段），
/// 之后再开新的一批。`[Read, Bash, Read]` 的期望时序见断言。
#[test]
fn a_non_concurrency_safe_tool_flushes_the_pending_batch() {
    let sandbox = Sandbox::new("engine-parallel-batch-flush");
    sandbox.write_file("a.txt", "alpha\n");
    sandbox.write_file("b.txt", "beta\n");
    let llm = FakeLlm::start(|index, _| {
        if index == 0 {
            openai_multi_tool_sse(&[
                ("call_1", "Read", r#"{"file_path":"a.txt"}"#),
                // `echo` 是只读命令 → Bash 也并发安全；换成 `touch`（非只读）切开批次
                (
                    "call_2",
                    "Bash",
                    r#"{"command":"touch marker.txt", "description": "test command"}"#,
                ),
                ("call_3", "Read", r#"{"file_path":"b.txt"}"#),
            ])
        } else {
            openai_text_sse(&["好了"])
        }
    });
    prepare(&sandbox, &llm.base_url, "manual");

    let harness = EngineHarness::allow_all();
    submit(&harness, "s1", "混合", "u-1");
    assert!(harness.wait_query_end(), "轮次应当跑完");

    let sequence: Vec<String> = harness
        .sink
        .events()
        .iter()
        .filter_map(|event| {
            let kind = event["type"].as_str()?;
            if kind != "toolCall" && kind != "toolResult" {
                return None;
            }
            Some(format!(
                "{kind}({})",
                event["toolUseId"].as_str().unwrap_or("")
            ))
        })
        .collect();
    assert_eq!(
        sequence,
        [
            "toolCall(call_1)",
            "toolCall(call_1)",
            "toolCall(call_2)",
            "toolCall(call_2)",
            "toolResult(call_1)",
            "toolResult(call_2)",
            "toolCall(call_3)",
            "toolCall(call_3)",
            "toolResult(call_3)",
        ],
        "Bash（非只读）应当切开批次：先把 Read 批跑完，再串行执行 Bash，最后再开新批"
    );
    assert!(sandbox.workspace.join("marker.txt").exists());
}

// ==================== 子代理（Agent / Reply） ====================

/// 完整链路：父会话调 `Agent` → 建子会话并后台跑 → 子代理调 `Reply` 投递回父会话
/// → 父会话收到一条 `origin='agent'` 的 user 消息并再跑一轮。
#[test]
fn agent_tool_spawns_a_sub_agent_that_replies_to_the_creator() {
    let sandbox = Sandbox::new("engine-agent-reply");
    crate::subagent::reset_for_test();
    let bodies = Arc::new(Mutex::new(Vec::<Value>::new()));
    let captured = Arc::clone(&bodies);
    let llm = FakeLlm::start(move |_index, body| {
        captured.lock().unwrap().push(body.clone());
        if is_sub_agent_request(body) {
            // 子代理第一轮就调用 Reply 回报
            return openai_multi_tool_sse(&[(
                "call_reply",
                "Reply",
                r#"{"message":"子代理已完成任务"}"#,
            )]);
        }
        if !parent_saw_agent_tool_use(body) {
            return openai_multi_tool_sse(&[(
                "call_agent",
                "Agent",
                r#"{"prompt":"帮我查一下 sub-agent 相关代码","description":"Look into sub-agent","agentRole":"Master"}"#,
            )]);
        }
        openai_text_sse(&["好"])
    });
    prepare(&sandbox, &llm.base_url, "auto");

    let harness = EngineHarness::allow_all();
    submit(&harness, "s1", "派个子代理", "u-1");

    // 子代理的回复最终会作为 `origin='agent'` 的消息上报 UI
    assert!(
        harness.wait_for(
            |sink| sink
                .events_of("message")
                .iter()
                .any(|event| event["data"]["origin"] == "agent"),
            Duration::from_secs(30),
        ),
        "应当收到子代理回复: {:?}",
        harness.sink.event_types()
    );
    let reply_event = harness
        .sink
        .events_of("message")
        .into_iter()
        .find(|event| event["data"]["origin"] == "agent")
        .expect("agent message");
    assert_eq!(reply_event["sessionId"], "s1");
    assert_eq!(reply_event["data"]["content"], "子代理已完成任务");
    // From 头：`host:agent:<sub session id>`；HOSTNAME / COMPUTERNAME 在 CI 环境
    // 可能缺失，契约允许退化为 `#<id>`（`agent_source_info` 的兜底分支）
    let param = reply_event["data"]["param"].as_str().unwrap_or("");
    assert!(
        param.contains(":agent:sub_") || param.starts_with("#sub_"),
        "got {param}"
    );
    assert_eq!(reply_event["data"]["meta"]["type"], "from");

    // Agent 工具的 tool_result 文案（对齐 `AgentTool.mapToolResultToToolResultBlockParam`）
    let agent_result = harness
        .sink
        .events_of("toolResult")
        .into_iter()
        .find(|event| event["toolName"] == "Agent")
        .expect("Agent toolResult");
    let agent_output = agent_result["output"].as_str().unwrap_or("");
    assert!(
        agent_output.starts_with("✓ Agent [Master] created\n\n"),
        "got {agent_output}"
    );
    assert!(
        agent_output.contains("Task: Look into sub-agent"),
        "got {agent_output}"
    );
    assert!(
        agent_output.contains("**Sub-agent ID**: `sub_")
            && agent_output.ends_with("The sub-agent will reply directly when done."),
        "got {agent_output}"
    );
    assert_eq!(agent_result["status"], "success");

    // 子会话落盘：meta.json 带 parentSessionId / role
    let project = sandbox.workspace.to_string_lossy().to_string();
    let sub_ids = crate::subagent::list_for_creator("s1");
    assert_eq!(sub_ids.len(), 1, "应当登记 1 个子代理");
    let metadata = crate::history::load_metadata(&sub_ids[0], &project).expect("子会话 meta.json");
    assert_eq!(metadata["parentSessionId"], "s1");
    assert_eq!(metadata["role"], "Master");
    // 本地子代理 creator：agent 形态、workspaceId 为 null（specs/025 FR-002）
    assert_eq!(
        metadata["creator"],
        json!({ "kind": "agent", "workspaceId": null, "sessionId": "s1" })
    );
    assert!(metadata["messageCount"].as_u64().unwrap_or(0) >= 2);

    // 子会话的消息里有 Reply 的 tool_use
    let sub_messages = crate::history::load_messages(&sub_ids[0], &project);
    assert!(
        sub_messages.iter().any(has_reply_tool_use),
        "子代理应当调用过 Reply: {sub_messages:?}"
    );

    // 父会话的后续请求里带上了这条子代理回复
    assert!(
        harness.wait_for(
            |_| bodies.lock().unwrap().iter().any(|body| {
                body["messages"]
                    .as_array()
                    .map(|messages| {
                        messages.iter().any(|message| {
                            message.get("content").and_then(Value::as_str)
                                == Some("子代理已完成任务")
                        })
                    })
                    .unwrap_or(false)
            }),
            Duration::from_secs(30),
        ),
        "子代理回复应当进入父会话上下文"
    );
    crate::subagent::reset_for_test();
}

/// specs/005：一轮 6 个 `Agent` 调用最多 4 个子代理并行——先启动的 4 个子代理
/// 首请求都早于其中一个的完成时刻，其余 2 个（排队者，身份由线程竞速决定）
/// 必须等槽位释放才启动；最终 6 个全部启动并回报。
#[test]
fn agent_tool_caps_concurrent_sub_agents_and_queues_the_rest() {
    let sandbox = Sandbox::new("engine-agent-concurrency-cap");
    // 不调用 `subagent::reset_for_test()`：并行用例共享注册表 / 槽位，
    // 本用例用独立 creator id 隔离（与既有 Agent 用例同一约定）
    let creator = "sc1";

    struct Book {
        /// 子代理首请求到达顺序（task 编号）
        order: Vec<u32>,
        /// task → 首请求开始时刻（epoch 毫秒）
        starts: std::collections::HashMap<u32, u128>,
        /// (task, 追问轮到达时刻)：追问轮 = 该子代理即将收尾释放槽位
        finishes: Vec<(u32, u128)>,
    }
    let book = Arc::new(Mutex::new(Book {
        order: Vec::new(),
        starts: std::collections::HashMap::new(),
        finishes: Vec::new(),
    }));
    let epoch = std::time::Instant::now();

    let handler_book = Arc::clone(&book);
    let llm = FakeLlm::start(move |_index, body| {
        if is_sub_agent_request(body) {
            let task = (1..=6u32).find(|n| {
                body["messages"]
                    .as_array()
                    .map(|messages| {
                        messages.iter().any(|message| {
                            message
                                .get("content")
                                .and_then(Value::as_str)
                                .map(|text| text.contains(&format!("并发任务{n}：")))
                                .unwrap_or(false)
                        })
                    })
                    .unwrap_or(false)
            });
            let Some(task) = task else {
                return openai_text_sse(&["好"]);
            };
            // 消费循环在 Reply 之后还会追问：只有该子代理的**首请求**慢速应答并调用
            // Reply（槽位时序的可观测点），追问轮记录收尾时刻并文本终轮，
            // 避免无限循环
            {
                let mut book = handler_book.lock().unwrap();
                if book.starts.contains_key(&task) {
                    book.finishes.push((task, epoch.elapsed().as_millis()));
                    drop(book);
                    return openai_text_sse(&["好"]);
                }
                book.starts.insert(task, epoch.elapsed().as_millis());
                book.order.push(task);
            }
            // 慢速子代理请求：拉长「直取 4 槽」的占位窗口
            std::thread::sleep(Duration::from_millis(200));
            let reply = format!(r#"{{"message":"并发任务{task}完成"}}"#);
            return openai_multi_tool_sse(&[("reply", "Reply", &reply)]);
        }
        if !parent_saw_agent_tool_use(body) {
            let calls: Vec<(String, String, String)> = (1..=6u32)
                .map(|n| {
                    (
                        format!("agent_{n}"),
                        "Agent".to_string(),
                        format!(
                            r#"{{"prompt":"并发任务{n}：慢慢回答","agentRole":"Master","description":"任务{n}"}}"#
                        ),
                    )
                })
                .collect();
            let refs: Vec<(&str, &str, &str)> = calls
                .iter()
                .map(|(id, name, args)| (id.as_str(), name.as_str(), args.as_str()))
                .collect();
            return openai_multi_tool_sse(&refs);
        }
        openai_text_sse(&["全部完成"])
    });
    prepare(&sandbox, &llm.base_url, "auto");

    let harness = EngineHarness::allow_all();

    // 槽位峰值轮询：接线正确时 6 个调用里恰 4 个直取，active 峰值必达 4 且不超
    let poll_stop = Arc::new(AtomicBool::new(false));
    let max_active = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    {
        let poll_stop = Arc::clone(&poll_stop);
        let max_active = Arc::clone(&max_active);
        std::thread::spawn(move || {
            while !poll_stop.load(Ordering::Relaxed) {
                let (active, _) = crate::subagent::slot_stats_for_test(creator);
                max_active.fetch_max(active, Ordering::Relaxed);
                std::thread::sleep(Duration::from_millis(15));
            }
        });
    }

    submit(&harness, creator, "派6个并发子代理", "u-1");

    // 6 个子代理全部回报（排队者最终都拿到槽位并完成）
    assert!(
        harness.wait_for(
            |sink| sink
                .events_of("message")
                .iter()
                .filter(|event| event["data"]["origin"] == "agent")
                .count()
                >= 6,
            Duration::from_secs(60),
        ),
        "6 个子代理都应完成回报: {:?}",
        harness.sink.event_types()
    );
    poll_stop.store(true, Ordering::Relaxed);

    let book = book.lock().unwrap();
    assert_eq!(
        book.order.len(),
        6,
        "6 个子代理都应发起首请求: {:?}",
        book.order
    );
    // 槽位峰值恰为 4：低于 4 说明接线缺失，高于 4 说明上限失效
    assert_eq!(
        max_active.load(Ordering::Relaxed),
        4,
        "并行子代理槽位峰值应为 4"
    );
    // 排队者只能在槽位释放后启动：首请求晚于最早的追问轮（该子代理即将释放槽位）
    let first_finish = book
        .finishes
        .iter()
        .map(|(_, at)| *at)
        .min()
        .expect("子代理应有追问轮");
    for (task, start) in &book.starts {
        if book.order.get(4) != Some(task) && book.order.get(5) != Some(task) {
            continue;
        }
        assert!(
            *start > first_finish,
            "排队者只能在槽位释放后启动: task={task} start={start} first_finish={first_finish}"
        );
    }
    // 注册表累计登记全部 6 个子代理
    assert_eq!(crate::subagent::list_for_creator(creator).len(), 6);
}

/// 直建 `create_sub_agent` 用例的槽位配对：acquire 的正规入口在 Agent 工具调用内，
/// 绕过工具直建时收尾的 `release_slot` 按「配对破坏即 panic」契约找不到在握槽位，
/// worker 以无名线程 panic 告警——测试里显式配对，语义与工具路径一致。
fn acquire_slot_for_test(creator: &str) {
    assert!(
        crate::subagent::acquire_slot(creator, &std::sync::atomic::AtomicBool::new(false)),
        "无取消标记的 acquire 不应失败"
    );
}

/// 子代理完整继承主对话的 agent mode：manual / risk / auto 一律照搬（不能把
/// manual 降级成 risk 造成越权），并落盘到子会话
/// meta.json 的 context，重启后重开子会话仍显示继承来的模式。
#[test]
fn sub_agent_inherits_parent_agent_mode() {
    let sandbox = Sandbox::new("engine-sub-agent-inherit-mode");
    // 不调用 `subagent::reset_for_test()`：注册表是进程级全局状态，本用例改用独立的
    // creator id，避免与并行的 Agent 用例互相清空 / 误判 `list_for_creator`。
    let llm = FakeLlm::start(|_index, body| {
        if is_sub_agent_request(body) {
            return openai_multi_tool_sse(&[(
                "call_reply",
                "Reply",
                r#"{"message":"子代理已完成任务"}"#,
            )]);
        }
        openai_text_sse(&["好"])
    });
    // 默认 risk：子代理取到的应是父会话的值，而不是 settings 的默认值
    prepare(&sandbox, &llm.base_url, "risk");
    let project = sandbox.workspace.to_string_lossy().to_string();
    let harness = EngineHarness::allow_all();
    let creator = "s-inherit";
    history::create_conversation(creator, &project, json!({ "sessionId": creator })).unwrap();

    for mode in ["manual", "risk", "auto"] {
        let parent = harness.core.session(creator);
        parent.lock().unwrap().agent_mode = mode.to_string();
        acquire_slot_for_test(creator);
        let sub_id = harness
            .core
            .create_sub_agent(tools::SubAgentRequest {
                creator_session_id: creator.to_string(),
                prompt: format!("任务 {mode}"),
                description: format!("inherit {mode}"),
                role: "Master".to_string(),
                target: None,
            })
            .expect("create sub agent");

        assert_eq!(
            harness.core.session(&sub_id).lock().unwrap().agent_mode,
            mode,
            "子代理应当原样继承父会话的 agent mode"
        );
        let metadata = history::load_metadata(&sub_id, &project).expect("子会话 meta.json");
        assert_eq!(
            metadata["context"]["agentMode"], mode,
            "继承来的 agent mode 应当落盘到子会话 meta.json"
        );
    }
}

/// 本地子代理继承主对话的 thinking effort / 联网搜索，并**落盘**进子会话
/// meta.json 的 context（重启后重开子会话仍显示继承值）。
#[test]
fn sub_agent_inherits_and_persists_thinking_effort() {
    let sandbox = Sandbox::new("engine-sub-agent-inherit-thinking");
    let bodies = Arc::new(Mutex::new(Vec::<Value>::new()));
    let captured = Arc::clone(&bodies);
    let llm = FakeLlm::start(move |_index, body| {
        captured.lock().unwrap().push(body.clone());
        if is_sub_agent_request(body) {
            return openai_multi_tool_sse(&[(
                "call_reply",
                "Reply",
                r#"{"message":"子代理已完成任务"}"#,
            )]);
        }
        openai_text_sse(&["好"])
    });
    // settings 默认 high：子代理取到的应是父会话的 low，而不是全局默认
    prepare(&sandbox, &llm.base_url, "risk");
    let project = sandbox.workspace.to_string_lossy().to_string();
    let harness = EngineHarness::allow_all();
    let creator = "s-inherit-thinking";
    history::create_conversation(creator, &project, json!({ "sessionId": creator })).unwrap();
    {
        let parent = harness.core.session(creator);
        let mut parent = parent.lock().unwrap();
        parent.thinking_effort = Some("low".to_string());
        parent.web_search = Some(false);
    }

    acquire_slot_for_test(creator);
    let sub_id = harness
        .core
        .create_sub_agent(tools::SubAgentRequest {
            creator_session_id: creator.to_string(),
            prompt: "任务".to_string(),
            description: "inherit thinking".to_string(),
            role: "Master".to_string(),
            target: None,
        })
        .expect("create sub agent");

    {
        let state = harness.core.session(&sub_id);
        let state = state.lock().unwrap();
        assert_eq!(
            state.thinking_effort.as_deref(),
            Some("low"),
            "子代理应当继承父会话的 thinking effort"
        );
    }
    // 请求侧：子代理的 LLM 请求按继承的 thinking effort 组装（settings 默认是 high）
    assert!(
        harness.wait_for(
            |_| bodies.lock().unwrap().iter().any(|body| {
                is_sub_agent_request(body)
                    && body.get("reasoning_effort").and_then(Value::as_str) == Some("low")
            }),
            Duration::from_secs(30),
        ),
        "子代理请求应带继承的 reasoning_effort=low: {:?}",
        bodies
            .lock()
            .unwrap()
            .iter()
            .map(|body| body.get("reasoning_effort").cloned())
            .collect::<Vec<_>>()
    );

    // 落盘：重启后重开子会话仍能恢复继承值
    let metadata = history::load_metadata(&sub_id, &project).expect("子会话 meta.json");
    assert_eq!(
        metadata["context"]["thinkingMode"], "low",
        "继承来的 thinking effort 应当落盘到子会话 meta.json"
    );
    assert_eq!(
        metadata["context"]["webSearch"], false,
        "继承来的联网搜索开关应当落盘到子会话 meta.json"
    );
    assert_eq!(metadata["context"]["agentMode"], "risk");

    // 模拟 Core 重启后重开子会话：thinking effort 仍是继承值而不是全局默认 high
    drop(harness);
    let harness = EngineHarness::allow_all();
    harness.core.ensure_loaded(&sub_id).unwrap();
    let state = harness.core.session(&sub_id);
    let state = state.lock().unwrap();
    assert_eq!(
        state.thinking_effort.as_deref(),
        Some("low"),
        "重开子会话后 thinking effort 仍应是继承来的 low"
    );
    assert_eq!(state.web_search, Some(false));
}

/// 子代理的 system prompt = 主对话同款（完整核心身份 + 工具说明 + 环境）+ 开头
/// `## Communication` 段；工具清单只按角色白名单过滤。
#[test]
fn sub_agent_system_prompt_matches_the_parent_assembly() {
    let sandbox = Sandbox::new("engine-sub-agent-prompt");
    // 与 agent mode 用例同理：用独立 creator id，避免与并行的 Agent 用例互相清空注册表。
    let bodies = Arc::new(Mutex::new(Vec::<Value>::new()));
    let captured = Arc::clone(&bodies);
    let llm = FakeLlm::start(move |_index, body| {
        captured.lock().unwrap().push(body.clone());
        if is_sub_agent_request(body) {
            return openai_multi_tool_sse(&[(
                "call_reply",
                "Reply",
                r#"{"message":"子代理已完成任务"}"#,
            )]);
        }
        openai_text_sse(&["好"])
    });
    prepare(&sandbox, &llm.base_url, "risk");
    let project = sandbox.workspace.to_string_lossy().to_string();
    let harness = EngineHarness::allow_all();
    let creator = "s-inherit-prompt";
    history::create_conversation(creator, &project, json!({ "sessionId": creator })).unwrap();

    acquire_slot_for_test(creator);
    harness
        .core
        .create_sub_agent(tools::SubAgentRequest {
            creator_session_id: creator.to_string(),
            prompt: "任务".to_string(),
            description: "inherit prompt".to_string(),
            role: "Master".to_string(),
            target: None,
        })
        .expect("create sub agent");

    assert!(
        harness.wait_for(
            |_| {
                let bodies = bodies.lock().unwrap();
                bodies.iter().any(|body| {
                    is_sub_agent_request(body)
                        && body["messages"][0]["content"]
                            .as_str()
                            .map(|system| system.starts_with("## Communication"))
                            .unwrap_or(false)
                })
            },
            Duration::from_secs(30),
        ),
        "子代理的 LLM 请求应当到达"
    );

    let bodies = bodies.lock().unwrap();
    let body = bodies
        .iter()
        .find(|body| is_sub_agent_request(body))
        .expect("应当有子代理请求");
    let system = body["messages"][0]["content"].as_str().unwrap_or("");
    assert!(
        system.starts_with("## Communication"),
        "子代理 prompt 应当以 Communication 开头: {system}"
    );
    assert!(
        system.contains("## Core Principles"),
        "子代理 prompt 应当带完整核心身份: {system}"
    );
    assert!(
        system.contains("## Tool Usage"),
        "子代理 prompt 应当带工具说明: {system}"
    );
    assert!(
        system.contains("## Environment"),
        "子代理 prompt 应当带环境区块: {system}"
    );
    assert!(tool_names(body).len() > 2, "Master 子代理应当拿到全量工具");
}

/// 子代理没调用 `Reply` 时注入 Reminder（最多 3 次），措辞随重试次数递进。
#[test]
fn sub_agent_without_reply_gets_reminders() {
    let sandbox = Sandbox::new("engine-agent-reminder");
    crate::subagent::reset_for_test();
    let bodies = Arc::new(Mutex::new(Vec::<Value>::new()));
    let captured = Arc::clone(&bodies);
    let llm = FakeLlm::start(move |_index, body| {
        captured.lock().unwrap().push(body.clone());
        if is_sub_agent_request(body) {
            // 子代理始终只回文本、不调 Reply
            return openai_text_sse(&["我做完了"]);
        }
        if !parent_saw_agent_tool_use(body) {
            return openai_multi_tool_sse(&[(
                "call_agent",
                "Agent",
                r#"{"prompt":"查 sub-agent 代码","agentRole":"Master"}"#,
            )]);
        }
        openai_text_sse(&["好"])
    });
    prepare(&sandbox, &llm.base_url, "auto");

    let harness = EngineHarness::allow_all();
    submit(&harness, "s1", "派个子代理", "u-1");

    // 子代理会话应当收到 3 条 Reminder（每次都是一轮完整查询）
    assert!(
        harness.wait_for(
            |_| bodies
                .lock()
                .unwrap()
                .iter()
                .filter(|body| is_sub_agent_request(body))
                .count()
                >= 4,
            Duration::from_secs(30),
        ),
        "子代理应当在首轮 + 3 次 Reminder 后停止"
    );

    let bodies = bodies.lock().unwrap();
    let sub_bodies: Vec<&Value> = bodies
        .iter()
        .filter(|body| is_sub_agent_request(body))
        .collect();
    // 第 2 个子代理请求（首次 Reminder 之后）应当带第 1 档引导文案
    let reminder_seen = sub_bodies.iter().skip(1).any(|body| {
        body["messages"]
            .as_array()
            .map(|messages| {
                messages.iter().any(|message| {
                    message
                        .get("content")
                        .and_then(Value::as_str)
                        .map(|text| text.contains("did you generate `reply` tool call?"))
                        .unwrap_or(false)
                })
            })
            .unwrap_or(false)
    });
    assert!(reminder_seen, "首个 Reminder 应当带第 1 档引导文案");

    // Reminder 走静默通道（specs/025 FR-007：对用户不可见）：`silent` / `origin=agent`
    // 的 user 消息——进上下文、落盘，回放与 conversationLoaded 都按 silent 过滤；
    // 子代理会话的 UI 侧输入已禁用，系统催办不占消息流。
    let sub_id = crate::subagent::list_for_creator("s1")
        .pop()
        .expect("sub session");
    let sub_state = harness.core.session(&sub_id);
    let sub_state = sub_state.lock().unwrap();
    let reminders: Vec<&Value> = sub_state
        .messages
        .iter()
        .filter(|message| {
            message.get("type").and_then(Value::as_str) == Some("user")
                && message["message"]["content"]
                    .as_str()
                    .map(|text| text.contains("have not yet sent a reply using the Reply tool"))
                    .unwrap_or(false)
        })
        .collect();
    assert!(
        !reminders.is_empty(),
        "子代理消息里应当有 Reminder（silent 形态）"
    );
    assert!(
        reminders.iter().all(|message| {
            message.get("silent").and_then(Value::as_bool) == Some(true)
                && message.get("origin").and_then(Value::as_str) == Some("agent")
        }),
        "Reminder 应当带 silent / origin=agent 标记（UI 不展示）"
    );
    crate::subagent::reset_for_test();
}

/// 子代理请求的判据：首条 system 消息带 `## Communication` 段
fn is_sub_agent_request(body: &Value) -> bool {
    body["messages"]
        .as_array()
        .and_then(|messages| messages.first())
        .and_then(|message| message.get("content"))
        .and_then(Value::as_str)
        .map(|text| text.contains("## Communication"))
        .unwrap_or(false)
}

/// 父会话是否已经拿到过 Agent 的工具结果（结果文案里带 "Sub-agent created"）
fn parent_saw_agent_tool_use(body: &Value) -> bool {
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

fn has_reply_tool_use(message: &Value) -> bool {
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

/// 用户消息是**单槽位**：查询中途连发两条时，后一条替换前一条，
/// 只有最后一条进入上下文并落盘。
#[test]
fn a_second_user_message_replaces_the_pending_one() {
    let sandbox = Sandbox::new("engine-queue-replace");
    let bodies = Arc::new(Mutex::new(Vec::<Value>::new()));
    let captured = Arc::clone(&bodies);
    let slot: Arc<Mutex<Option<Arc<Core>>>> = Arc::new(Mutex::new(None));
    let submitter = Arc::clone(&slot);
    let llm = FakeLlm::start(move |index, body| {
        captured.lock().unwrap().push(body.clone());
        if index == 0 {
            if let Some(core) = submitter.lock().unwrap().as_ref() {
                for content in ["第二条", "第三条"] {
                    core.on_user_message(&json!({
                        "sessionId": "s1",
                        "content": content,
                        "uuid": format!("u-{content}"),
                        "workspacePath": null,
                    }));
                }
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

    let bodies = bodies.lock().unwrap();
    let second = bodies[1]["messages"].as_array().expect("messages");
    let texts: Vec<&str> = second
        .iter()
        .filter_map(|message| message.get("content").and_then(Value::as_str))
        .collect();
    assert!(
        texts.contains(&"第三条"),
        "最后一条应当进入上下文: {texts:?}"
    );
    assert!(
        !texts.contains(&"第二条"),
        "被替换掉的那条不应进入上下文: {texts:?}"
    );

    // 落盘口径一致：只有最后一条
    let messages = crate::history::load_messages("s1", &sandbox.workspace.to_string_lossy());
    let persisted: Vec<String> = messages
        .iter()
        .filter_map(|message| {
            message
                .get("message")
                .and_then(|inner| inner.get("content"))
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .collect();
    assert!(
        persisted.iter().any(|text| text == "第三条"),
        "{persisted:?}"
    );
    assert!(
        !persisted.iter().any(|text| text == "第二条"),
        "{persisted:?}"
    );
}

// ==================== 斜杠命令 / Skill 注入 ====================

/// `/commit -m 'x'`：命中 Skill → 用户消息照常进上下文 → 注入 Skill tool_use
/// （assistant tool_use + tool_result 携带技能正文）→ 技能正文作为 `isMeta` 的
/// user 消息落盘。
#[test]
fn slash_skill_command_injects_the_skill_tool_use() {
    let sandbox = Sandbox::new("engine-skill-command");
    crate::skills::reset_registries();
    let llm = FakeLlm::fixed(openai_text_sse(&["好的"]));
    prepare(&sandbox, &llm.base_url, "auto");

    let harness = EngineHarness::allow_all();
    submit(&harness, "s1", "/commit -m 'Fix bug'", "u-1");

    assert!(
        harness.wait_for(
            |sink| sink
                .events_of("toolResult")
                .iter()
                .any(|event| event["toolName"] == "Skill"),
            Duration::from_secs(30),
        ),
        "应当收到 Skill 的 toolResult: {:?}",
        harness.sink.event_types()
    );
    let skill_result = harness
        .sink
        .events_of("toolResult")
        .into_iter()
        .find(|event| event["toolName"] == "Skill")
        .expect("Skill toolResult");
    assert_eq!(skill_result["status"], "success");
    assert_eq!(
        skill_result["output"],
        "Skill \"commit\" has been loaded. Follow the instructions in the skill content above."
    );

    // UI 上架 Skill 卡片：授权前 / 执行前各发一次 `toolCall`；
    // 缺了它们，`/<skill>` 在 UI 上没有任何可见的触发痕迹（`toolResult` 只能更新已存在的卡片）。
    let skill_calls = harness
        .sink
        .events_of("toolCall")
        .into_iter()
        .filter(|event| event["toolName"] == "Skill")
        .count();
    assert_eq!(
        skill_calls,
        2,
        "授权 / 执行各一次 toolCall: {:?}",
        harness.sink.event_types()
    );
    // 卡片由 `toolPermissionRequested` 上架：Skill 的 checkPermissions 恒 allow，
    // 不弹确认框，但请求本身必须发（携带 displayArgs）。
    let permission = harness
        .sink
        .requests_of("toolPermissionRequested")
        .into_iter()
        .find(|request| request["toolName"] == "Skill")
        .expect("应当发一次 Skill 的 toolPermissionRequested");
    assert_eq!(permission["permResult"]["behavior"], "allow");
    assert_eq!(permission["displayArgs"]["skill"], "commit");

    // 消费循环跑完（`queryEnd`）后再读盘：注入消息的落盘发生在 toolResult 事件之后，
    // 只等 toolResult 会与落盘赛跑
    assert!(
        harness.wait_for(
            |sink| !sink.events_of("queryEnd").is_empty(),
            Duration::from_secs(30),
        ),
        "消费循环应当收尾: {:?}",
        harness.sink.event_types()
    );

    let project = sandbox.workspace.to_string_lossy().to_string();
    let messages = crate::history::load_messages("s1", &project);

    // 1) 用户消息原样在上下文里（Skill 命令不吞消息）
    assert!(
        messages.iter().any(|message| {
            message.get("type").and_then(Value::as_str) == Some("user")
                && message["message"]["content"] == json!("/commit -m 'Fix bug'")
        }),
        "用户消息应当进上下文: {messages:?}"
    );

    // 2) assistant 侧有 `Skill` 的 tool_use，入参含 skill + args
    let skill_tool_use = messages
        .iter()
        .flat_map(|message| {
            message["message"]["content"]
                .as_array()
                .cloned()
                .unwrap_or_default()
        })
        .find(|block| {
            block.get("type").and_then(Value::as_str) == Some("tool_use")
                && block.get("name").and_then(Value::as_str) == Some("Skill")
        })
        .expect("assistant 侧应当有 Skill tool_use");
    assert_eq!(skill_tool_use["input"]["skill"], "commit");
    assert_eq!(skill_tool_use["input"]["args"], "-m 'Fix bug'");

    // 3) tool_result 是**短文案**（对齐 `mapToolResultToToolResultBlockParam` 返回
    //    `result.result`）：技能正文走 newMessages，不塞进 tool_result
    let skill_result_text = messages
        .iter()
        .flat_map(|message| {
            message["message"]["content"]
                .as_array()
                .cloned()
                .unwrap_or_default()
        })
        .find(|block| {
            block.get("type").and_then(Value::as_str) == Some("tool_result")
                && block.get("tool_use_id") == skill_tool_use.get("id")
        })
        .and_then(|block| block["content"].as_str().map(str::to_string))
        .expect("Skill 的 tool_result");
    assert_eq!(
        skill_result_text,
        "Skill \"commit\" has been loaded. Follow the instructions in the skill content above."
    );

    // 4) 技能正文另作为 `isMeta: true` 的 user 消息注入（UI 不展示，模型能读到）
    let injected = messages
        .iter()
        .find(|message| message.get("isMeta").and_then(Value::as_bool) == Some(true))
        .unwrap_or_else(|| panic!("应当有 isMeta 的注入消息，实际: {messages:?}"));
    assert_eq!(injected["type"], "user");
    assert_eq!(injected["message"]["role"], "user");
    let injected_text = injected["message"]["content"].as_str().unwrap_or("");
    assert!(
        injected_text.starts_with("## Context\n\n- Current git status: run `git status`"),
        "注入内容应当是技能正文: {}",
        &injected_text[..injected_text.len().min(120)]
    );
    // 用户附加说明已拼进正文
    assert!(
        injected_text.ends_with("## Additional instructions from user\n\n-m 'Fix bug'"),
        "用户参数应当追加到技能正文末尾"
    );
    // 注入消息紧随该批 tool_result 之后（对齐 RunTools 的 yield 顺序）
    let injected_index = messages
        .iter()
        .position(|message| message.get("isMeta").and_then(Value::as_bool) == Some(true))
        .unwrap();
    let result_index = messages
        .iter()
        .position(|message| {
            message["message"]["content"]
                .as_array()
                .map(|blocks| {
                    blocks.iter().any(|block| {
                        block.get("type").and_then(Value::as_str) == Some("tool_result")
                            && block.get("tool_use_id") == skill_tool_use.get("id")
                    })
                })
                .unwrap_or(false)
        })
        .unwrap();
    assert_eq!(
        injected_index,
        result_index + 1,
        "注入消息应紧随 tool_result"
    );

    crate::skills::reset_registries();
}

/// `disable-model-invocation: true` 只拦模型：用户 `/name` 照样注入并执行（AC-3）。
#[test]
fn slash_skill_command_injects_model_disabled_skill() {
    let sandbox = Sandbox::new("engine-skill-user-only");
    crate::skills::reset_registries();

    let skill_dir = sandbox
        .workspace
        .join(".agents")
        .join("skills")
        .join("deploy");
    std::fs::create_dir_all(&skill_dir).unwrap();
    std::fs::write(
        skill_dir.join("SKILL.md"),
        "---
description: Deploy
disable-model-invocation: true
---

Deploy $ARGUMENTS now.
",
    )
    .unwrap();

    let llm = FakeLlm::fixed(openai_text_sse(&["好的"]));
    prepare(&sandbox, &llm.base_url, "auto");

    let harness = EngineHarness::allow_all();
    submit(&harness, "s1", "/deploy staging", "u-1");

    assert!(
        harness.wait_for(
            |sink| sink
                .events_of("toolResult")
                .iter()
                .any(|event| event["toolName"] == "Skill"),
            Duration::from_secs(30),
        ),
        "用户 `/deploy` 应当注入技能: {:?}",
        harness.sink.event_types()
    );
    let skill_result = harness
        .sink
        .events_of("toolResult")
        .into_iter()
        .find(|event| event["toolName"] == "Skill")
        .expect("Skill toolResult");
    assert_eq!(skill_result["status"], "success");
    assert_eq!(
        skill_result["output"],
        "Skill \"deploy\" has been loaded. Follow the instructions in the skill content above."
    );

    assert!(
        harness.wait_for(
            |sink| !sink.events_of("queryEnd").is_empty(),
            Duration::from_secs(30),
        ),
        "消费循环应当收尾: {:?}",
        harness.sink.event_types()
    );
    let project = sandbox.workspace.to_string_lossy().to_string();
    let messages = crate::history::load_messages("s1", &project);
    let injected = messages
        .iter()
        .find(|message| message.get("isMeta").and_then(Value::as_bool) == Some(true))
        .unwrap_or_else(|| panic!("应当有 isMeta 的注入消息，实际: {messages:?}"));
    let injected_text = injected["message"]["content"].as_str().unwrap_or("");
    assert!(
        injected_text.contains("Deploy staging now."),
        "参数已替换进正文: {injected_text}"
    );

    crate::skills::reset_registries();
}

/// `/commit` 延迟回显（`deferEcho`）：命令消息真正进入上下文时补发用户 `message`
/// （宿主不乐观回显），且 `_needsUINotification` 是 UI 专用标记、不落盘。
#[test]
fn deferred_skill_command_reemits_the_user_message() {
    let sandbox = Sandbox::new("engine-skill-deferred");
    crate::skills::reset_registries();
    let llm = FakeLlm::fixed(openai_text_sse(&["好的"]));
    prepare(&sandbox, &llm.base_url, "auto");

    let harness = EngineHarness::allow_all();
    harness.core.on_user_message(&json!({
        "sessionId": "s1",
        "content": "/commit",
        "uuid": "u-deferred",
        "deferEcho": true,
    }));

    assert!(
        harness.wait_for(
            |sink| !sink.events_of("queryEnd").is_empty(),
            Duration::from_secs(30),
        ),
        "消费循环应当收尾: {:?}",
        harness.sink.event_types()
    );

    // 进入上下文 → 补发用户气泡（带同一个 uuid，供 webview 配对排队项）
    let user_message = harness
        .sink
        .events_of("message")
        .into_iter()
        .find(|event| {
            event["data"]["role"] == "user" && event["data"]["messageUuid"] == "u-deferred"
        })
        .unwrap_or_else(|| {
            panic!("应当补发用户气泡: {:?}", harness.sink.event_types());
        });
    assert_eq!(user_message["data"]["content"], "/commit");

    // UI 专用标记不落盘
    let project = sandbox.workspace.to_string_lossy().to_string();
    let messages = crate::history::load_messages("s1", &project);
    assert!(
        messages
            .iter()
            .all(|message| message.get("_needsUINotification").is_none()),
        "UI 专用标记不该落盘: {messages:?}"
    );

    crate::skills::reset_registries();
}

/// `/spin`（内置命令）即使延迟回显也**不该**补发用户气泡：消息就地执行、被丢弃，
/// 补发会留下一个刷新后消失的「幽灵」气泡。
#[test]
fn deferred_builtin_command_does_not_reemit_the_user_message() {
    let sandbox = Sandbox::new("engine-builtin-deferred");
    crate::skills::reset_registries();
    let llm = FakeLlm::fixed(openai_text_sse(&["好的"]));
    prepare(&sandbox, &llm.base_url, "auto");

    let harness = EngineHarness::allow_all();
    harness.core.on_user_message(&json!({
        "sessionId": "s1",
        "content": "/spin",
        "uuid": "u-spin-deferred",
        "deferEcho": true,
    }));

    assert!(
        harness.wait_for(
            |sink| !sink.events_of("queryEnd").is_empty(),
            Duration::from_secs(30),
        ),
        "消费循环应当收尾: {:?}",
        harness.sink.event_types()
    );

    assert!(
        !harness
            .sink
            .events_of("message")
            .iter()
            .any(|event| event["data"]["messageUuid"] == "u-spin-deferred"),
        "内置命令不该补发用户气泡: {:?}",
        harness.sink.event_types()
    );

    crate::skills::reset_registries();
}

/// 内置命令与 reminder 同时在队时，消费循环的轮次边界不能丢 reminder。
///
/// 内置命令由 `take_pending_builtin` 在取批次**之前**单独取出：批次会把 reminder 与
/// 用户消息并成一条，先取批次再执行命令会连带丢掉 reminder
/// （`docs/features/user-message-pipeline.md` FR-002）。
#[test]
fn builtin_command_does_not_swallow_a_pending_reminder() {
    let sandbox = Sandbox::new("engine-builtin-vs-reminder");
    crate::skills::reset_registries();
    let llm = FakeLlm::fixed(openai_text_sse(&["好的"]));
    prepare(&sandbox, &llm.base_url, "auto");

    let harness = EngineHarness::allow_all();
    // 前置：一条已排队的内置命令
    harness.core.on_user_message(&json!({
        "sessionId": "s1",
        "content": "/spin",
        "uuid": "u-spin",
        "deferEcho": true,
    }));
    assert!(
        harness.wait_for(
            |sink| !sink.events_of("queryEnd").is_empty(),
            Duration::from_secs(30),
        ),
        "消费循环应当收尾: {:?}",
        harness.sink.event_types()
    );

    // 命令就地执行后：发起一轮提醒也能照常消费，不被命令批次吞掉
    harness
        .core
        .deliver_background_reminder("s1", "后台任务仍在跑");
    assert!(
        harness.wait_for(
            |sink| sink.events_of("queryEnd").len() >= 2,
            Duration::from_secs(30),
        ),
        "带 reminder 的一轮应当跑完: {:?}",
        harness.sink.event_types()
    );

    // 落盘里必须有 reminder 那条（命令进不了上下文，reminder 不该跟着消失）
    let project = sandbox.workspace.to_string_lossy().to_string();
    let messages = crate::history::load_messages("s1", &project);
    assert!(
        messages.iter().any(|message| {
            message["silent"] == json!(true)
                && message["message"]["content"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("后台任务仍在跑")
        }),
        "reminder 必须落盘: {messages:?}"
    );

    crate::skills::reset_registries();
}

/// `/spin design`：内置命令就地执行 → 该消息**不进** LLM 上下文，也不发起查询；
/// 执行前发一次 `commandDispatched` 让 UI 打开设计器。
#[test]
fn slash_builtin_command_is_handled_without_an_llm_round() {
    let sandbox = Sandbox::new("engine-builtin-command");
    crate::skills::reset_registries();
    let bodies = Arc::new(Mutex::new(Vec::<Value>::new()));
    let captured = Arc::clone(&bodies);
    let llm = FakeLlm::start(move |_index, body| {
        captured.lock().unwrap().push(body.clone());
        openai_text_sse(&["不应被调用"])
    });
    prepare(&sandbox, &llm.base_url, "auto");

    let harness = EngineHarness::allow_all();
    submit(&harness, "s1", "/spin design", "u-1");

    assert!(
        harness.wait_for(
            |sink| !sink.events_of("commandDispatched").is_empty(),
            Duration::from_secs(30),
        ),
        "应当收到 commandDispatched: {:?}",
        harness.sink.event_types()
    );
    let dispatched = &harness.sink.events_of("commandDispatched")[0];
    assert_eq!(dispatched["sessionId"], "s1");
    assert_eq!(dispatched["commandName"], "spin");
    assert_eq!(dispatched["args"], "design");

    // 内置命令被就地执行：没有发起任何 LLM 请求。
    // 注意 `queryBegin` / `queryEnd` 仍会成对出现——它们归**消费循环**所有
    // ，与是否真的调 LLM 无关。
    assert!(
        bodies.lock().unwrap().is_empty(),
        "内置命令不应发起 LLM 请求"
    );
    assert_eq!(harness.sink.events_of("queryBegin").len(), 1);
    assert_eq!(harness.sink.events_of("queryEnd").len(), 1);

    // 会话上下文里没有这条命令消息
    let project = sandbox.workspace.to_string_lossy().to_string();
    let messages = crate::history::load_messages("s1", &project);
    assert!(
        !messages
            .iter()
            .any(|message| { message["message"]["content"] == json!("/spin design") }),
        "内置命令消息不应进上下文: {messages:?}"
    );

    crate::skills::reset_registries();
}

// ==================== MCP 工具接线 ====================

#[test]
fn mcp_tool_names_are_recognized_as_known_tools() {
    let _sandbox = Sandbox::new("engine-mcp-known");
    // MCP 工具由服务器动态提供，不在内置工具表里，但**是**已注册的工具：
    // 判成「工具不存在」会让 MCP 工具永远走不到执行分支。
    assert!(!crate::tools::is_known("mcp__demo__echo"));
    assert!(crate::engine::is_known_tool("mcp__demo__echo"));
    assert!(crate::engine::is_known_tool("Bash"));
    assert!(!crate::engine::is_known_tool("Nope"));
}

#[test]
fn mcp_tools_are_appended_to_the_session_tool_list() {
    let _sandbox = Sandbox::new("engine-mcp-tools");
    let definitions = crate::engine::all_tool_definitions("no-such-session");
    // 没有 MCP 连接时清单就是内置工具表本身（顺序不变）
    assert_eq!(definitions, crate::tools::definitions());
}

#[test]
fn mcp_tools_are_concurrency_safe_per_their_annotations() {
    let _sandbox = Sandbox::new("engine-mcp-concurrency");
    // 未连接 / 未注册的 MCP 工具读不到注解 → 按「不安全」处理（与 Tool 默认实现一致）
    assert!(!crate::engine::is_tool_concurrency_safe(
        "mcp__demo__echo",
        &json!({})
    ));
    // 内置工具的口径不受影响
    assert!(crate::engine::is_tool_concurrency_safe("Read", &json!({})));
    assert!(!crate::engine::is_tool_concurrency_safe(
        "Write",
        &json!({})
    ));
}

// ==================== 权限往返期间的 waiting（RT-1 / RT-2） ====================
//
// 缺陷：`toolPermissionRequested` 的往返（工具卡片上架 / 权限结果回传）曾被
// `waiting_request` 一并标成 `waiting`，于是**每次工具调用**都凭空多出一次
// `running → waiting` 迁移——托盘「任务结束提醒」闪一下（毫秒级、看不见）并响一声，
// 侧栏黄灯同样闪：权限确认往返不碰 `sessionRuntime`，只有选择框请求才标记。
// 行为口径见 `docs/core/session-runtime.md` 第 1 节。

/// 统计快照序列里 `waiting` 为真的推送条数（只算目标会话）
fn waiting_snapshots(harness: &EngineHarness, session_id: &str) -> usize {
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

/// RT-1：auto 免确认的工具调用全程不产生 `waiting`（工具卡片往返不算等用户）
#[test]
fn auto_approved_tool_permission_never_marks_the_session_waiting() {
    let sandbox = Sandbox::new("engine-waiting-auto");
    let llm = FakeLlm::start(|index, _| {
        if index == 0 {
            openai_tool_sse(
                "call_1",
                "Bash",
                r#"{"command":"echo hi", "description": "test command"}"#,
            )
        } else {
            openai_text_sse(&["好的"])
        }
    });
    prepare(&sandbox, &llm.base_url, "auto");

    // auto 模式：权限结果已是 allow，宿主只是渲染卡片
    let harness = EngineHarness::start(|request| match request["type"].as_str().unwrap() {
        "toolPermissionRequested" => Some(json!({ "behavior": "allow" })),
        _ => Some(json!({})),
    });
    submit(&harness, "s1", "跑个命令", "u-1");
    assert!(harness.wait_query_end());

    // 卡片确实上架过（否则这条用例会因「压根没走到权限」而空转）
    assert_eq!(harness.sink.requests_of("toolPermissionRequested").len(), 1);
    assert_eq!(
        harness.sink.requests_of("userChoice").len(),
        0,
        "auto 模式不弹确认框"
    );
    assert_eq!(
        waiting_snapshots(&harness, "s1"),
        0,
        "工具卡片往返不该把会话标成等待用户"
    );
}

/// RT-2：manual 模式下 `waiting` 只在真确认框（`userChoice`）在途期间为真
#[test]
fn manual_tool_permission_marks_waiting_only_while_the_choice_is_pending() {
    let sandbox = Sandbox::new("engine-waiting-manual");
    let llm = FakeLlm::start(|index, _| {
        if index == 0 {
            openai_tool_sse(
                "call_1",
                "Bash",
                r#"{"command":"touch marker.txt", "description": "test command"}"#,
            )
        } else {
            openai_text_sse(&["好的"])
        }
    });
    prepare(&sandbox, &llm.base_url, "manual");

    // manual + 写文件在本地策略是 ask：卡片请求发后不等，真确认框（userChoice）才标 waiting
    let harness = EngineHarness::start(|request| match request["type"].as_str().unwrap() {
        "userChoice" => Some(json!({ "index": 0 })),
        _ => Some(json!({})),
    });
    submit(&harness, "s1", "跑个命令", "u-1");
    assert!(harness.wait_query_end());

    assert_eq!(harness.sink.requests_of("toolPermissionRequested").len(), 1);
    assert_eq!(harness.sink.requests_of("userChoice").len(), 1);
    // 快照序列应为：(running,waiting=false) → (running,waiting=true) → (running,waiting=false) → idle
    // 即 waiting 只在真确认框在途期间为真；权限请求已发后不等，不存在第二个 waiting 窗口
    assert_eq!(
        waiting_snapshots(&harness, "s1"),
        1,
        "只有真确认框在途期间才算等待用户"
    );
}

// ==================== 失败卡片的 waiting（specs/defects/tool-card-roundtrip-marks-waiting.md） ====================
//
// 缺陷：入参校验失败与未知工具两条分支同样用 `waiting_request` 发 `toolPermissionRequested`，
// 在途期间把会话标成 waiting → 托盘黄点闪一下、窗口在后台时响一声提醒音，而界面上
// 只有一张失败卡片、没有任何要用户回答的东西。口径见 `docs/core/session-runtime.md` 第 1 节：
// 该往返不碰 `sessionRuntime`（如今更是发后不等，
// specs/defects/orphan-stalls-on-permission-roundtrip.md）。

/// RT-1：结构非法（`choices` 项带多余字段）的 AskUserQuestion 只产出 `InputValidationError`，
/// 全程不标记 waiting、不弹提问框。
#[test]
fn invalid_ask_user_question_schema_never_marks_the_session_waiting() {
    let sandbox = Sandbox::new("engine-ask-user-invalid-schema");
    let llm = FakeLlm::start(|index, _| {
        if index == 0 {
            openai_tool_sse(
                "call_1",
                "AskUserQuestion",
                r#"{"questions":[{"id":"q","question":"选哪个？","options":[{"label":"A","color":"red"}]}]}"#,
            )
        } else {
            openai_text_sse(&["好的"])
        }
    });
    prepare(&sandbox, &llm.base_url, "manual");

    let harness = EngineHarness::start(|request| match request["type"].as_str().unwrap() {
        "toolPermissionRequested" => Some(request["permResult"].clone()),
        _ => Some(json!({})),
    });
    submit(&harness, "s1", "问个问题", "u-1");
    assert!(
        harness.wait_query_end(),
        "轮次未结束: {:?}",
        harness.sink.event_types()
    );

    let result = harness.sink.event_of("toolResult").unwrap();
    assert_eq!(result["status"], "error");
    let output = result["output"].as_str().unwrap();
    assert!(output.starts_with("InputValidationError:"), "got {output}");
    // 校验在 `emitToUi(toolCall)` 之前返回：UI 拿不到可渲染的提问卡片
    assert!(harness.sink.event_of("toolCall").is_none());
    // 仍上架一张失败卡片，但不弹提问框
    assert_eq!(harness.sink.requests_of("toolPermissionRequested").len(), 1);
    assert!(harness.sink.requests_of("userChoice").is_empty());
    // 关键断言：没有任何要用户回答的东西，就不该出现 waiting 快照
    assert_eq!(
        waiting_snapshots(&harness, "s1"),
        0,
        "入参校验失败的卡片往返不该把会话标成等待用户"
    );
}

/// RT-2：语义非法（`question` 纯空白）同上。
#[test]
fn blank_ask_user_question_never_marks_the_session_waiting() {
    let sandbox = Sandbox::new("engine-ask-user-blank-question");
    let llm = FakeLlm::start(|index, _| {
        if index == 0 {
            openai_tool_sse(
                "call_1",
                "AskUserQuestion",
                r#"{"questions":[{"id":"q","question":"   "}]}"#,
            )
        } else {
            openai_text_sse(&["好的"])
        }
    });
    prepare(&sandbox, &llm.base_url, "manual");

    let harness = EngineHarness::start(|request| match request["type"].as_str().unwrap() {
        "toolPermissionRequested" => Some(request["permResult"].clone()),
        _ => Some(json!({})),
    });
    submit(&harness, "s1", "问个问题", "u-1");
    assert!(
        harness.wait_query_end(),
        "轮次未结束: {:?}",
        harness.sink.event_types()
    );

    let result = harness.sink.event_of("toolResult").unwrap();
    assert_eq!(
        result["output"],
        "InputValidationError: Question cannot be empty"
    );
    assert!(harness.sink.requests_of("userChoice").is_empty());
    assert_eq!(
        waiting_snapshots(&harness, "s1"),
        0,
        "语义校验失败的卡片往返不该把会话标成等待用户"
    );
}

/// RT-3：未知工具（模型幻觉出的名字）同样只上架失败卡片，不标记 waiting。
#[test]
fn unknown_tool_never_marks_the_session_waiting() {
    let sandbox = Sandbox::new("engine-unknown-tool-waiting");
    let llm = FakeLlm::start(|index, _| {
        if index == 0 {
            openai_tool_sse("call_x", "Nope", r#"{"a":1}"#)
        } else {
            openai_text_sse(&["好的"])
        }
    });
    prepare(&sandbox, &llm.base_url, "manual");

    let harness = EngineHarness::allow_all();
    submit(&harness, "s1", "跑一下", "u-1");
    assert!(
        harness.wait_query_end(),
        "轮次未结束: {:?}",
        harness.sink.event_types()
    );

    let result = harness.sink.event_of("toolResult").unwrap();
    assert_eq!(result["output"], "Error: Tool \"Nope\" not found");
    assert!(harness.sink.requests_of("userChoice").is_empty());
    assert_eq!(
        waiting_snapshots(&harness, "s1"),
        0,
        "未知工具的卡片往返不该把会话标成等待用户"
    );
}

// ==================== 子代理角色 Explorer（specs/020） ====================

/// Explorer 子代理完整链路（specs/020 FR-002）：工具清单恰为 Read / Glob / Grep /
/// Reply（含顺序，即内置定义顺序的过滤投影）；故意调用白名单外的 Bash 被执行侧拒绝
/// （tool_result 点名角色与可用工具、命令未执行、会话不中止）；随后 Reply 正常收尾，
/// meta.json 落盘 role="Explorer"。
#[test]
fn explorer_sub_agent_gets_role_toolset_and_rejects_others() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let sandbox = Sandbox::new("engine-explorer-role");
    crate::subagent::reset_for_test();
    let bodies = Arc::new(Mutex::new(Vec::<Value>::new()));
    let captured = Arc::clone(&bodies);
    let rounds = Arc::new(AtomicUsize::new(0));
    let llm = FakeLlm::start(move |_index, body| {
        if is_sub_agent_request(body) {
            captured.lock().unwrap().push(body.clone());
            let round = rounds.fetch_add(1, Ordering::SeqCst);
            if round == 0 {
                // 首轮故意调用白名单外的 Bash：执行侧应当拒绝而不是执行
                return openai_multi_tool_sse(&[(
                    "call_bash",
                    "Bash",
                    r#"{"command":"touch explorer-marker.txt","description":"越权尝试"}"#,
                )]);
            }
            // Bash 被拒后的下一轮：正常 Reply 收尾
            return openai_multi_tool_sse(&[(
                "call_reply",
                "Reply",
                r#"{"message":"Explorer 完成"}"#,
            )]);
        }
        if !parent_saw_agent_tool_use(body) {
            return openai_multi_tool_sse(&[(
                "call_agent",
                "Agent",
                r#"{"prompt":"浏览一下代码","description":"Look around","agentRole":"Explorer"}"#,
            )]);
        }
        openai_text_sse(&["好"])
    });
    prepare(&sandbox, &llm.base_url, "auto");

    let harness = EngineHarness::allow_all();
    submit(&harness, "s-explorer", "派个 explorer", "u-explorer");

    // 子代理最终 Reply 投递回父会话（执行侧拒绝没有中止子代理）
    assert!(
        harness.wait_for(
            |sink| sink
                .events_of("message")
                .iter()
                .any(|event| event["data"]["origin"] == "agent"),
            Duration::from_secs(30),
        ),
        "应当收到 Explorer 的 Reply: {:?}",
        harness.sink.event_types()
    );

    // 子会话登记与 meta.json 落盘
    let project = sandbox.workspace.to_string_lossy().to_string();
    let sub_ids = crate::subagent::list_for_creator("s-explorer");
    assert_eq!(sub_ids.len(), 1, "应当登记 1 个 Explorer 子代理");
    let metadata = crate::history::load_metadata(&sub_ids[0], &project).expect("子会话 meta.json");
    assert_eq!(metadata["role"], "Explorer");
    assert_eq!(metadata["parentSessionId"], "s-explorer");

    // 子代理首轮请求的工具清单恰为白名单五件套（内置定义顺序的过滤投影，且无任何白名单外来源）
    let bodies = bodies.lock().unwrap();
    assert!(!bodies.is_empty(), "应当捕获 Explorer 的 LLM 请求");
    let names = tool_names(&bodies[0]);
    assert_eq!(
        names,
        vec!["Read", "Grep", "Glob", "TodoWrite", "Reply"],
        "Explorer 工具清单应为五件套: {names:?}"
    );
    drop(bodies);

    // Bash 的 tool_result：status=error，文案点名角色与可用工具
    let bash_result = harness
        .sink
        .events_of("toolResult")
        .into_iter()
        .find(|event| event["toolName"] == "Bash" && event["sessionId"] == sub_ids[0].as_str())
        .expect("Bash 应当产生 toolResult");
    assert_eq!(bash_result["status"], "error");
    let output = bash_result["output"].as_str().unwrap_or("");
    assert!(
        output.contains(
            "Explorer 子代理只有 Read / Glob / Grep / Reply / TodoWrite 工具，Bash 不可用"
        ),
        "got {output}"
    );
    // 命令确实未执行
    assert!(
        !sandbox.workspace.join("explorer-marker.txt").exists(),
        "白名单外的 Bash 不应当被执行"
    );
    crate::subagent::reset_for_test();
}

/// 会话级配置的继承按角色区分（specs/020 FR-003）：创建者联网开——Explorer 一律固定
/// （web_search=关、工具恰为五件套）；Master 同场景维持继承（联网开、工具全量）。
#[test]
fn explorer_fixes_session_config_while_master_inherits() {
    let sandbox = Sandbox::new("engine-explorer-fixed-config");
    crate::subagent::reset_for_test();
    let bodies = Arc::new(Mutex::new(Vec::<Value>::new()));
    let captured = Arc::clone(&bodies);
    let llm = FakeLlm::start(move |_index, body| {
        captured.lock().unwrap().push(body.clone());
        if is_sub_agent_request(body) {
            return openai_multi_tool_sse(&[(
                "call_reply",
                "Reply",
                r#"{"message":"子代理已完成任务"}"#,
            )]);
        }
        openai_text_sse(&["好"])
    });
    prepare(&sandbox, &llm.base_url, "auto");
    let project = sandbox.workspace.to_string_lossy().to_string();
    let harness = EngineHarness::allow_all();
    let creator = "s-explorer-config";
    history::create_conversation(creator, &project, json!({ "sessionId": creator })).unwrap();
    harness.core.session(creator).lock().unwrap().web_search = Some(true);

    acquire_slot_for_test(creator);
    let explorer_id = harness
        .core
        .create_sub_agent(tools::SubAgentRequest {
            creator_session_id: creator.to_string(),
            prompt: "浏览一下".to_string(),
            description: "Explorer fixed".to_string(),
            role: "Explorer".to_string(),
            target: None,
        })
        .expect("create explorer");
    acquire_slot_for_test(creator);
    let master_id = harness
        .core
        .create_sub_agent(tools::SubAgentRequest {
            creator_session_id: creator.to_string(),
            prompt: "干点活".to_string(),
            description: "master inherit".to_string(),
            role: "Master".to_string(),
            target: None,
        })
        .expect("create master");

    // 会话状态：explorer 固定联网关，Master 继承
    {
        let state = harness.core.session(&explorer_id);
        let state = state.lock().unwrap();
        assert_eq!(
            state.web_search,
            Some(false),
            "Explorer 固定不联网（不继承开启）"
        );
    }
    {
        let state = harness.core.session(&master_id);
        let state = state.lock().unwrap();
        assert_eq!(
            state.web_search,
            Some(true),
            "Master 维持继承父会话联网开关"
        );
    }

    // 落盘：继承与固定值都必须进子会话 meta.json 的 context（与内存同一处来源），
    // 否则重开子会话时按配置默认值补齐，继承值被静默改掉。
    let explorer_meta =
        history::load_metadata(&explorer_id, &project).expect("Explorer 子会话 meta.json");
    assert_eq!(
        explorer_meta["context"]["webSearch"], false,
        "Explorer 固定的联网搜索开关应当落盘"
    );
    let master_meta =
        history::load_metadata(&master_id, &project).expect("Master 子会话 meta.json");
    assert_eq!(
        master_meta["context"]["webSearch"], true,
        "Master 继承的联网搜索开关应当落盘"
    );

    // LLM 请求侧：explorer = 五件套；Master = 全量工具（两者的提示词都是完整形态）
    assert!(
        harness.wait_for(
            |_| {
                let bodies = bodies.lock().unwrap();
                let explorer_ok = bodies.iter().any(|body| {
                    is_sub_agent_request(body)
                        && body["messages"][0]["content"]
                            .as_str()
                            .map(|system| system.contains("## Core Principles"))
                            .unwrap_or(false)
                        && tool_names(body) == vec!["Read", "Grep", "Glob", "TodoWrite", "Reply"]
                });
                let master_ok = bodies.iter().any(|body| {
                    is_sub_agent_request(body)
                        && body["messages"][0]["content"]
                            .as_str()
                            .map(|system| system.contains("## Core Principles"))
                            .unwrap_or(false)
                        && tool_names(body).len() > 2
                });
                explorer_ok && master_ok
            },
            Duration::from_secs(30),
        ),
        "应当观察到 Explorer（五件套）与 Master（全量工具）两份请求: {:?}",
        {
            let bodies = bodies.lock().unwrap();
            bodies
                .iter()
                .map(|body| tool_names(body))
                .collect::<Vec<_>>()
        }
    );
    crate::subagent::reset_for_test();
}

// ==================== 运行时快照明细（specs/019） ====================

/// 快照携带运行中后台任务清单：按注册序逐项含 `taskId` / `description` / `command`
/// （specs/019 FR-001 AC-7），会话中止后清单收敛为空。
#[test]
fn runtime_snapshot_lists_background_tasks_in_registration_order() {
    let sandbox = Sandbox::new("engine-runtime-bg-tasks");
    config::set_active_workspace(Some(sandbox.workspace.to_string_lossy().to_string()));
    crate::bash_task::reset_for_test();
    let harness = EngineHarness::allow_all();

    let _state = harness.core.session("s1");
    // register_running 只插注册表记录，不起进程；`background` 布尔位经引擎真 hooks
    // 维护（与生产 `spawn_background` 的注入一致），注册首个任务即触发一次推送
    let hooks = harness.core.background_hooks();
    crate::bash_task::register_running("t1", "任务一", "echo 1", "s1", 100, Some(hooks.clone()));
    crate::bash_task::register_running("t2", "任务二", "echo 2", "s1", 200, Some(hooks));
    harness.sink.clear();
    // t2 注册时布尔位 true→true 不变，sync 早退；这里的显式 emit 靠清单 diff 推全量
    harness.core.emit_runtime();
    let runtime = harness
        .sink
        .event_of("sessionRuntimeChanged")
        .expect("runtime");
    let entry = runtime["states"]
        .as_array()
        .unwrap()
        .iter()
        .find(|state| state["sessionId"] == "s1")
        .expect("session entry")
        .clone();
    let tasks = entry["backgroundTasks"]
        .as_array()
        .expect("backgroundTasks");
    assert_eq!(tasks.len(), 2);
    assert_eq!(tasks[0]["taskId"], "t1");
    assert_eq!(tasks[0]["description"], "任务一");
    assert_eq!(tasks[0]["command"], "echo 1");
    assert_eq!(tasks[1]["taskId"], "t2");
    assert_eq!(tasks[1]["description"], "任务二");
    assert_eq!(tasks[1]["command"], "echo 2");
    assert_eq!(entry["backgroundRunning"], true);

    // 中止即移除注册表记录；随后按生产路径重算布尔位（变更触发推送）。
    // 先清缓冲：`event_of` 取缓冲内第一条匹配，不清会拿到 abort 前的旧推送
    crate::bash_task::abort_tasks_for_session("s1");
    harness.sink.clear();
    harness.core.sync_session_background("s1");
    let runtime = harness
        .sink
        .event_of("sessionRuntimeChanged")
        .expect("runtime");
    let entry = runtime["states"]
        .as_array()
        .unwrap()
        .iter()
        .find(|state| state["sessionId"] == "s1")
        .expect("session entry");
    assert_eq!(entry["backgroundTasks"].as_array().unwrap().len(), 0);
    assert_eq!(entry["backgroundRunning"], false);
    crate::bash_task::reset_for_test();
}

/// 子代理条目携带创建时的 Agent 工具 description，普通会话为 `null`
/// （specs/019 FR-001 AC-8）；恢复路径取不到时同为 `null`，UI 显示回退文案。
#[test]
fn runtime_snapshot_carries_sub_agent_description() {
    let sandbox = Sandbox::new("engine-runtime-subagent-desc");
    config::set_active_workspace(Some(sandbox.workspace.to_string_lossy().to_string()));
    crate::subagent::reset_for_test();
    let harness = EngineHarness::allow_all();

    let _parent = harness.core.session("p1");
    let child = harness.core.session("c1");
    {
        let mut child = child.lock().unwrap();
        child.running = true;
        child.parent_session_id = Some("p1".to_string());
        child.sub_agent_description = Some("浏览文件找规格".to_string());
    }
    crate::subagent::register("c1", "p1");
    harness.core.emit_runtime();
    let runtime = harness
        .sink
        .event_of("sessionRuntimeChanged")
        .expect("runtime");
    let states = runtime["states"].as_array().unwrap();
    let child_entry = states
        .iter()
        .find(|state| state["sessionId"] == "c1")
        .expect("child entry");
    assert_eq!(child_entry["subAgentDescription"], "浏览文件找规格");
    let parent_entry = states
        .iter()
        .find(|state| state["sessionId"] == "p1")
        .expect("parent entry");
    assert_eq!(parent_entry["subAgentDescription"], Value::Null);
    crate::subagent::reset_for_test();
}

/// 明细变化必须触发推送：注册第二个任务时 `backgroundRunning` 保持为真，
/// 快照 diff 只靠清单变化也应发出新事件，不因布尔位不变而吞掉（specs/019 FR-001 AC-9）。
#[test]
fn runtime_snapshot_republishes_when_task_mix_changes() {
    let sandbox = Sandbox::new("engine-runtime-task-mix");
    config::set_active_workspace(Some(sandbox.workspace.to_string_lossy().to_string()));
    crate::bash_task::reset_for_test();
    let harness = EngineHarness::allow_all();

    let _state = harness.core.session("s1");
    let hooks = harness.core.background_hooks();
    // 注册首个任务：布尔位 false→true 经 hooks 触发首次推送
    crate::bash_task::register_running("t1", "任务一", "echo 1", "s1", 100, Some(hooks.clone()));
    let first = harness
        .sink
        .event_of("sessionRuntimeChanged")
        .expect("first push");
    let entry = first["states"]
        .as_array()
        .unwrap()
        .iter()
        .find(|state| state["sessionId"] == "s1")
        .expect("session entry")
        .clone();
    assert_eq!(entry["backgroundTasks"].as_array().unwrap().len(), 1);
    assert_eq!(entry["backgroundRunning"], true);

    // 注册第二个任务：布尔位 true→true 不变（sync 早退不推送），清单 1 → 2
    // 必须靠 diff 触发新推送
    crate::bash_task::register_running("t2", "任务二", "echo 2", "s1", 200, Some(hooks));
    harness.sink.clear();
    harness.core.emit_runtime();
    let second = harness
        .sink
        .event_of("sessionRuntimeChanged")
        .expect("diff 必须感知清单变化并推送");
    let entry = second["states"]
        .as_array()
        .unwrap()
        .iter()
        .find(|state| state["sessionId"] == "s1")
        .expect("session entry");
    let tasks = entry["backgroundTasks"].as_array().unwrap();
    assert_eq!(tasks.len(), 2);
    assert_eq!(tasks[0]["taskId"], "t1");
    assert_eq!(tasks[1]["taskId"], "t2");
    assert_eq!(entry["backgroundRunning"], true);
    crate::bash_task::reset_for_test();
}

// ==================== 悬停明细的开始时刻与远程清单（specs/054） ====================

/// `backgroundTasks` 元素携带任务开始时刻（specs/054 FR-001）：取值与任务注册表记录的
/// 开始时刻同源，写定后不随秒数流逝变化（否则快照每秒 diff 都会抖动）。
#[test]
fn runtime_snapshot_background_task_carries_started_at() {
    let sandbox = Sandbox::new("engine-runtime-bg-started-at");
    config::set_active_workspace(Some(sandbox.workspace.to_string_lossy().to_string()));
    crate::bash_task::reset_for_test();
    let harness = EngineHarness::allow_all();

    let _state = harness.core.session("s1");
    let hooks = harness.core.background_hooks();
    crate::bash_task::register_running("t1", "任务一", "echo 1", "s1", 100, Some(hooks));
    // 注册即经 hooks 推过一次（布尔位 false→true）；显式 emit 保证拿到的是最新快照
    harness.core.emit_runtime();
    let entry = harness
        .sink
        .events_of("sessionRuntimeChanged")
        .pop()
        .expect("runtime");
    let tasks = entry["states"]
        .as_array()
        .unwrap()
        .iter()
        .find(|state| state["sessionId"] == "s1")
        .expect("session entry")["backgroundTasks"]
        .as_array()
        .unwrap()
        .clone();
    let registered = crate::bash_task::running_tasks_for_session("s1");
    assert_eq!(tasks.len(), 1);
    assert_eq!(
        tasks[0]["startedAt"].as_u64(),
        Some(registered[0].start_time),
        "startedAt 必须取注册表的开始时刻（同一事实，不另记一份）"
    );
    assert!(tasks[0]["startedAt"].as_u64().unwrap_or(0) > 0);

    // 同一任务再次投影：startedAt 不变 → 快照无变化，不重发（秒数流逝不进 diff）
    harness.sink.clear();
    harness.core.emit_runtime();
    assert!(
        harness.sink.event_of("sessionRuntimeChanged").is_none(),
        "开始时刻写定后，单纯的时间流逝不应产生推送"
    );
    crate::bash_task::reset_for_test();
}

/// `subAgentStartedAt` 是子代理的登记时刻（specs/054 FR-002）：已登记的子代理会话为数字
/// 毫秒，普通会话为 `null`（UI 只省略时长）。
#[test]
fn runtime_snapshot_carries_sub_agent_started_at() {
    let sandbox = Sandbox::new("engine-runtime-subagent-started-at");
    config::set_active_workspace(Some(sandbox.workspace.to_string_lossy().to_string()));
    crate::subagent::reset_for_test();
    let harness = EngineHarness::allow_all();

    let _parent = harness.core.session("p1");
    let child = harness.core.session("c1");
    {
        let mut child = child.lock().unwrap();
        child.parent_session_id = Some("p1".to_string());
        child.sub_agent_description = Some("浏览文件找规格".to_string());
    }
    crate::subagent::register("c1", "p1");
    harness.core.emit_runtime();
    let runtime = harness
        .sink
        .event_of("sessionRuntimeChanged")
        .expect("runtime");
    let states = runtime["states"].as_array().unwrap();
    let child_entry = states
        .iter()
        .find(|state| state["sessionId"] == "c1")
        .expect("child entry");
    assert_eq!(
        child_entry["subAgentStartedAt"].as_u64(),
        crate::subagent::created_at("c1"),
        "subAgentStartedAt 必须取登记的创建时刻"
    );
    let parent_entry = states
        .iter()
        .find(|state| state["sessionId"] == "p1")
        .expect("parent entry");
    assert_eq!(
        parent_entry["subAgentStartedAt"],
        Value::Null,
        "普通会话未登记 → null（UI 省略时长而不是猜一个值）"
    );
    crate::subagent::reset_for_test();
}

/// `remoteSubAgents` 列出发起方仍在登记的远程子代理（specs/054 FR-003）：身份 + 目标
/// 工作区 + 开始时刻；结束事件到达后清单与 `subAgentRunning` 一起收敛。
#[test]
fn runtime_snapshot_lists_remote_sub_agents_until_ended() {
    let sandbox = Sandbox::new("engine-runtime-remote-subagents");
    config::set_active_workspace(Some(sandbox.workspace.to_string_lossy().to_string()));
    crate::subagent::reset_for_test();
    let harness = EngineHarness::allow_all();
    let _origin = harness.core.session("origin");
    crate::subagent::register("sub_remote_1", "origin");
    crate::subagent::register_remote("sub_remote_1", "origin", "HOST:/b", Some("跨区找规格"));
    harness.core.emit_runtime();

    let runtime = harness
        .sink
        .event_of("sessionRuntimeChanged")
        .expect("runtime");
    let entry = runtime["states"]
        .as_array()
        .unwrap()
        .iter()
        .find(|state| state["sessionId"] == "origin")
        .expect("origin entry");
    let remote = entry["remoteSubAgents"]
        .as_array()
        .expect("remoteSubAgents");
    assert_eq!(remote.len(), 1);
    assert_eq!(remote[0]["sessionId"], "sub_remote_1");
    assert_eq!(remote[0]["description"], "跨区找规格");
    assert_eq!(remote[0]["workspaceId"], "HOST:/b");
    assert!(remote[0]["startedAt"].as_u64().unwrap_or(0) > 0);
    assert_eq!(
        entry["subAgentRunning"], true,
        "远程登记期间同样算「子代理在跑」（悬停明细与黄灯判据同源）"
    );

    // 结束事件到达：注销远程与本地登记，清单与布尔位一起收敛
    harness.sink.clear();
    harness
        .core
        .on_cross_workspace_agent_completed("origin", "sub_remote_1");
    let after = harness
        .sink
        .event_of("sessionRuntimeChanged")
        .expect("收敛推送");
    let entry = after["states"]
        .as_array()
        .unwrap()
        .iter()
        .find(|state| state["sessionId"] == "origin")
        .expect("origin entry");
    assert_eq!(entry["remoteSubAgents"].as_array().unwrap().len(), 0);
    assert_eq!(entry["subAgentRunning"], false);
    crate::subagent::reset_for_test();
}

// ==================== 跨工作区代理（specs/023） ====================

/// `@` 命令身份解析：引号 / 非引号 / 首字符 / 空身份。
#[test]
fn mention_identity_parsing_covers_quoted_and_plain_forms() {
    assert_eq!(
        parse_mention_identity("@DEV-PC:C:\\work\\a 帮个忙"),
        Some("DEV-PC:C:\\work\\a".to_string())
    );
    assert_eq!(
        parse_mention_identity("@\"DEV-PC:C:\\Program Files\\b\" 帮个忙"),
        Some("DEV-PC:C:\\Program Files\\b".to_string())
    );
    assert_eq!(
        parse_mention_identity("  @HOST:/b\n多行正文"),
        Some("HOST:/b".to_string())
    );
    assert_eq!(parse_mention_identity("@"), None);
    assert_eq!(parse_mention_identity("@\"\""), None);
    assert_eq!(parse_mention_identity("看 @HOST:/b"), None);
}

/// `@` 命令的处置在分类时算出、随消息走；宿主能力位为假时不算 reminder。
#[test]
fn classify_injection_adds_reminder_only_when_capable() {
    // Sandbox 自己持有全局 serial 锁
    let sandbox = Sandbox::new("engine-mention");
    let _harness = EngineHarness::allow_all();
    let text = "@HOST:/b
把这件事做了";
    let injection = classify_injection(text, "");
    let reminder = injection.mention_reminder.expect("reminder");
    assert!(reminder.contains("target=\"HOST:/b\""));
    assert!(reminder.contains("Agent tool"));

    // 宿主不支持：能力位为假时不注入
    config::set_host_environment(config::HostEnvironment {
        extension_path: sandbox.root.to_string_lossy().to_string(),
        log_to_console: false,
        config_dir_name: sandbox.config_dir_name.clone(),
        cross_workspace_agent: false,
        cross_workspace_transfer: false,
    });
    assert!(
        classify_injection(text, "").mention_reminder.is_none(),
        "宿主不支持跨工作区代理时不算 reminder"
    );
}

/// reminder 文案点名目标身份与 `Agent.target`；只提示自主决定，不强制代理。
#[test]
fn mention_reminder_names_target_and_agent_tool() {
    let text = build_mention_reminder("HOST:/b");
    assert!(text.starts_with("<Reminder>"));
    assert!(text.contains("target=\"HOST:/b\""));
    assert!(text.contains("Agent tool"));
    assert!(text.contains("After understanding the user's intent"));
    // 旧文案的强制措辞不再出现：是否远程调用交给模型判断
    assert!(!text.contains("Delegate this task"));
    assert!(!text.contains("Do not execute"));
    // reminder 是发给模型的 prompt，正文全英文。身份逐字来自用户数据，这里用 ASCII
    // 身份隔离模板：测到的任何 CJK 字符（含中文标点与全角区）都只能来自模板本身。
    assert!(!text.chars().any(|c| {
        ('\u{2E80}'..='\u{9FFF}').contains(&c) || ('\u{FF00}'..='\u{FFEF}').contains(&c)
    }));
    assert!(text.trim_end().ends_with("</Reminder>"));
}

/// `@` 命令由**查询中途**的 flush 出口出队时，reminder 同样要在用户消息之后进上下文。
///
/// 回归用例（`specs/defects/mention-reminder-lost-on-mid-turn-flush.md`）：中途 flush 曾
/// 只把 `/` 开头的消息留在队列里等轮次边界，`@` 消息被当作普通文本并入上下文、不解析
/// reminder——永久丢失。口径：用户消息的可观察效果与它到达的时机无关（reminder 是
/// 消息自身的处置，`docs/features/user-message-pipeline.md` FR-002）。
#[test]
fn mention_message_flushed_mid_turn_keeps_its_reminder() {
    let sandbox = Sandbox::new("engine-mention-mid-turn-flush");
    let bodies = Arc::new(Mutex::new(Vec::<Value>::new()));
    let captured = Arc::clone(&bodies);
    let slot: Arc<Mutex<Option<Arc<Core>>>> = Arc::new(Mutex::new(None));
    let submitter = Arc::clone(&slot);
    let llm = FakeLlm::start(move |index, body| {
        captured.lock().unwrap().push(body.clone());
        if index == 0 {
            // 多步工具调用进行中追加一条 `@` 消息：它由下一次请求前的 flush 并入上下文
            if let Some(core) = submitter.lock().unwrap().as_ref() {
                core.on_user_message(&json!({
                    "sessionId": "s1",
                    "content": "@HOST:/b 把这件事做了",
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

    // 中途 flush 的那条消息原样进上下文
    let requests = bodies.lock().unwrap();
    let second = serde_json::to_string(&requests[1]).expect("第二次请求");
    assert!(
        second.contains("把这件事做了"),
        "@ 消息应并入下一次请求: {second}"
    );
    // 且紧跟一条点名目标身份的 reminder
    assert!(
        second.contains("<Reminder>") && second.contains("target=\\\"HOST:/b\\\""),
        "@ 消息的 reminder 不得因为中途出队而丢失: {second}"
    );
    drop(requests);

    // 落盘顺序：用户消息 → silent reminder（`origin=agent`、不进 UI 消息流）
    let workspace = sandbox.workspace.to_string_lossy().to_string();
    let messages = history::load_messages("s1", &workspace);
    let user_index = messages
        .iter()
        .position(|message| message["uuid"] == "u-2")
        .unwrap_or_else(|| panic!("@ 用户消息应落盘: {messages:?}"));
    let reminder = messages
        .get(user_index + 1)
        .unwrap_or_else(|| panic!("@ 用户消息之后应有 reminder: {messages:?}"));
    assert_eq!(reminder["silent"], json!(true), "reminder 必须是 silent");
    assert_eq!(reminder["origin"], json!("agent"), "reminder 归属 agent");
    assert!(
        reminder["message"]["content"]
            .as_str()
            .unwrap_or_default()
            .contains("target=\"HOST:/b\""),
        "reminder 要点名目标身份: {reminder:?}"
    );
}

/// `/skill` 命令由**查询中途**的 flush 出口出队时，Skill 注入同样要发生。
///
/// 与 `mention_message_flushed_mid_turn_keeps_its_reminder` 同一条口径：注入是消息自身的
/// 处置结果，不随到达时机变化。现状下中途 flush 只按 `/` 前缀把命令**留在队列**里等轮次
/// 边界，因此这半条是既有行为（绿），修复后仍须绿——两条一起锁住统一后的语义。
#[test]
fn skill_command_flushed_mid_turn_keeps_its_injection() {
    let sandbox = Sandbox::new("engine-skill-mid-turn-flush");
    crate::skills::reset_registries();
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
                    "content": "/commit -m 'Fix bug'",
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
            |sink| !sink.events_of("queryEnd").is_empty(),
            std::time::Duration::from_secs(30),
        ),
        "轮次应当跑完: {:?}",
        harness.sink.event_types()
    );

    // Skill 注入发生了（Skill tool_use 落进上下文 / 卡片进 UI）
    assert!(
        harness
            .sink
            .events_of("toolResult")
            .iter()
            .any(|event| event["toolName"] == "Skill" && event["status"] == "success"),
        "中途追加的 /skill 必须完成注入: {:?}",
        harness.sink.event_types()
    );
    // 且注入的是那条命令声明的技能与参数
    let workspace = sandbox.workspace.to_string_lossy().to_string();
    let messages = history::load_messages("s1", &workspace);
    let skill_tool_use = messages
        .iter()
        .flat_map(|message| {
            message["message"]["content"]
                .as_array()
                .cloned()
                .unwrap_or_default()
        })
        .find(|block| {
            block.get("type").and_then(Value::as_str) == Some("tool_use")
                && block.get("name").and_then(Value::as_str) == Some("Skill")
        })
        .unwrap_or_else(|| panic!("应当有 Skill tool_use: {messages:?}"));
    assert_eq!(skill_tool_use["input"]["skill"], "commit");
    assert_eq!(skill_tool_use["input"]["args"], "-m 'Fix bug'");
}

/// 跨工作区派发：宿主应答成功后登记远程子代理，`subAgentRunning` 计入它。
#[test]
fn cross_workspace_spawn_registers_remote_child() {
    // Sandbox 自己持有全局 serial 锁；spawn 现在要解析发起方生效配置（specs/024 FR-004），
    // 需要一份指向假 LLM 的 settings
    let sandbox = Sandbox::new("engine-cross-workspace-spawn");
    sandbox.write_llm_settings("http://127.0.0.1:9/fake", "risk");
    crate::subagent::reset_for_test();
    let harness =
        EngineHarness::start(
            |request| match request.get("type").and_then(Value::as_str) {
                Some("crossWorkspaceAgentRequested") => {
                    Some(json!({ "sessionId": "sub_remote_1" }))
                }
                Some("toolPermissionRequested") => Some(json!({ "behavior": "ask" })),
                Some("userChoice") => Some(json!({ "index": 0 })),
                _ => Some(json!({})),
            },
        );
    let creator = harness.core.session("s-cross-1");
    creator.lock().unwrap().project = Some("D:/repo/a".to_string());

    let spawned = harness.core.spawn_remote_agent(tools::SubAgentRequest {
        creator_session_id: "s-cross-1".to_string(),
        prompt: "任务".to_string(),
        description: "remote task".to_string(),
        role: "Master".to_string(),
        target: Some("HOST:/b".to_string()),
    });
    assert_eq!(spawned.expect("remote spawn"), "sub_remote_1");
    assert!(crate::subagent::is_remote("sub_remote_1"));
    assert_eq!(
        crate::subagent::remote_workspace_of("sub_remote_1").as_deref(),
        Some("HOST:/b")
    );
    let runtime = harness
        .sink
        .events()
        .into_iter()
        .rev()
        .find(|event| event["type"] == "sessionRuntimeChanged")
        .expect("runtime event");
    let state = runtime["states"]
        .as_array()
        .unwrap()
        .iter()
        .find(|state| state["sessionId"] == "s-cross-1")
        .expect("creator runtime state");
    assert_eq!(state["subAgentRunning"], json!(true));
    crate::subagent::reset_for_test();
}

/// specs/024 FR-004：派发载荷携带发起方会话的生效设置（解析为具体值，会话覆盖优先）。
#[test]
fn cross_workspace_spawn_payload_carries_origin_settings() {
    let sandbox = Sandbox::new("engine-cross-workspace-payload");
    sandbox.write_llm_settings("http://127.0.0.1:9/fake", "risk");
    crate::subagent::reset_for_test();
    let harness =
        EngineHarness::start(
            |request| match request.get("type").and_then(Value::as_str) {
                Some("crossWorkspaceAgentRequested") => {
                    Some(json!({ "sessionId": "sub_remote_1" }))
                }
                _ => Some(json!({})),
            },
        );
    let creator = harness.core.session("s-cross-payload");
    {
        let mut state = creator.lock().unwrap();
        state.project = Some("D:/repo/a".to_string());
        state.agent_mode = "auto".to_string();
        state.model = Some("m-override".to_string());
        state.provider = Some("fake".to_string());
        state.thinking_effort = Some("low".to_string());
        state.web_search = Some(false);
    }
    // 会话级 MCP 覆盖：名单随载荷携带（specs/024 FR-004）
    crate::mcp_config::write_session_enabled("s-cross-payload", &["srv-x".to_string()]);
    harness
        .core
        .spawn_remote_agent(tools::SubAgentRequest {
            creator_session_id: "s-cross-payload".to_string(),
            prompt: "任务".to_string(),
            description: "remote task".to_string(),
            role: "Master".to_string(),
            target: Some("HOST:/b".to_string()),
        })
        .expect("remote spawn");
    let request = harness
        .sink
        .requests_of("crossWorkspaceAgentRequested")
        .pop()
        .expect("dispatch request");
    assert_eq!(request["agentMode"], json!("auto"));
    assert_eq!(request["model"], json!("m-override"));
    assert_eq!(request["provider"], json!("fake"));
    assert_eq!(request["thinkingEffort"], json!("low"));
    assert_eq!(request["webSearch"], json!(false));
    assert_eq!(request["mcpServers"], json!(["srv-x"]));
    crate::subagent::reset_for_test();
}

/// specs/024 FR-004：会话无覆盖时载荷回落全局默认（defaultModel / thinking / agentMode）。
#[test]
fn cross_workspace_spawn_payload_falls_back_to_global_defaults() {
    let sandbox = Sandbox::new("engine-cross-workspace-defaults");
    sandbox.write_llm_settings("http://127.0.0.1:9/fake", "risk");
    crate::subagent::reset_for_test();
    let harness =
        EngineHarness::start(
            |request| match request.get("type").and_then(Value::as_str) {
                Some("crossWorkspaceAgentRequested") => {
                    Some(json!({ "sessionId": "sub_remote_1" }))
                }
                _ => Some(json!({})),
            },
        );
    let creator = harness.core.session("s-cross-defaults");
    creator.lock().unwrap().project = Some("D:/repo/a".to_string());
    harness
        .core
        .spawn_remote_agent(tools::SubAgentRequest {
            creator_session_id: "s-cross-defaults".to_string(),
            prompt: "任务".to_string(),
            description: "remote task".to_string(),
            role: "Master".to_string(),
            target: Some("HOST:/b".to_string()),
        })
        .expect("remote spawn");
    let request = harness
        .sink
        .requests_of("crossWorkspaceAgentRequested")
        .pop()
        .expect("dispatch request");
    assert_eq!(request["agentMode"], json!("risk"));
    assert_eq!(request["model"], json!("fake-model"));
    assert_eq!(request["provider"], json!("fake"));
    assert_eq!(request["thinkingEffort"], json!("high"));
    assert_eq!(request["webSearch"], json!(true));
    assert_eq!(request["mcpServers"], json!([]));
    crate::subagent::reset_for_test();
}

/// 宿主返回错误时工具拿到错误、不登记远程子代理。
#[test]
fn cross_workspace_spawn_error_propagates() {
    let sandbox = Sandbox::new("engine-cross-workspace-spawn-error");
    sandbox.write_llm_settings("http://127.0.0.1:9/fake", "risk");
    crate::subagent::reset_for_test();
    let harness =
        EngineHarness::start(
            |request| match request.get("type").and_then(Value::as_str) {
                Some("crossWorkspaceAgentRequested") => {
                    Some(json!({ "error": "target workspace is not open: HOST:/b" }))
                }
                _ => Some(json!({})),
            },
        );
    let error = harness
        .core
        .spawn_remote_agent(tools::SubAgentRequest {
            creator_session_id: "s-cross-2".to_string(),
            prompt: "任务".to_string(),
            description: "remote task".to_string(),
            role: "Master".to_string(),
            target: Some("HOST:/b".to_string()),
        })
        .expect_err("host error must propagate");
    assert!(error.contains("target workspace is not open"));
    assert!(!crate::subagent::is_remote("sub_remote_1"));
}

/// 跨工作区子代理的 Reply 目标在另一个 Core：发事件交给宿主回投。
#[test]
fn cross_workspace_reply_routes_to_origin() {
    let _serial = crate::test_support::serial();
    crate::subagent::reset_for_test();
    let harness = EngineHarness::allow_all();
    let sub = harness.core.session("sub_cross_reply");
    sub.lock().unwrap().creator = crate::engine::SessionCreator::Agent {
        workspace_id: Some("HOST:/a".to_string()),
        session_id: "origin-1".to_string(),
    };
    harness
        .core
        .deliver_agent_reply("origin-1", "做完了", "sub_cross_reply")
        .expect("remote reply");
    let event = harness
        .sink
        .events()
        .into_iter()
        .rev()
        .find(|event| event["type"] == "crossWorkspaceAgentReplyRequested")
        .expect("reply requested event");
    assert_eq!(event["sessionId"], "origin-1");
    assert_eq!(event["fromSessionId"], "sub_cross_reply");
    assert_eq!(event["content"], "做完了");
}

/// RT-1（`specs/063` FR-001）：跨工作区子代理作 `Reply` 目标时，发起方 Core 只有远程
/// 登记、没有本地会话状态（`spawn_remote_agent` 不建 `SessionState`）——登记在册即发出
/// 追加消息事件交宿主路由，不再报「本机无法直接投递」。
#[test]
fn reply_to_registered_remote_sub_agent_emits_append_message_event() {
    let _serial = crate::test_support::serial();
    crate::subagent::reset_for_test();
    let harness = EngineHarness::allow_all();
    // 造态：与 `spawn_remote_agent` 成功分支相同——只登记，不建本地会话状态
    crate::subagent::register("sub_remote_target", "s-parent");
    crate::subagent::register_remote("sub_remote_target", "s-parent", "HOST:/b", None);

    harness
        .core
        .deliver_agent_reply("sub_remote_target", "再做一件事", "s-parent")
        .expect("登记在册的跨工作区子代理可投递");
    let event = harness
        .sink
        .events()
        .into_iter()
        .rev()
        .find(|event| event["type"] == "crossWorkspaceAgentAppendMessageRequested")
        .expect("append message event");
    assert_eq!(event["sessionId"], "sub_remote_target");
    assert_eq!(event["content"], "再做一件事");
    // 反向投递不能误发：「子代理 → 创建者」的事件只在目标等于调用者 creator 时发
    assert!(
        harness
            .sink
            .events()
            .iter()
            .all(|event| event["type"] != "crossWorkspaceAgentReplyRequested"),
        "本地无会话时不得发跨工作区回投事件"
    );
    crate::subagent::reset_for_test();
}

/// RT-2（`specs/defects/local-subagent-creator-user-in-runtime-snapshot`）：本地子代理的
/// creator 也指向父会话，但两者同在**本** Core——父会话真的取不到（已关闭 / 删除）时
/// 不能当成「在另一个工作区」发回投事件。那条事件经宿主原样灌回本 Core
/// （`agentReplyReceived` 的 sessionId 就是该父会话），会再次落回同一分支形成自激环。
/// 判据是 creator 的 `workspaceId`：本地创建为 `null`，跨工作区对话才有值。
#[test]
fn local_sub_agent_reply_to_closed_parent_does_not_spin_cross_workspace_loop() {
    let _serial = crate::test_support::serial();
    crate::subagent::reset_for_test();
    let harness = EngineHarness::allow_all();
    // 父会话没有本地 SessionState：关闭 / 删除后子代理仍在跑的窗口期
    let sub = harness.core.session("sub_local_orphan");
    {
        let mut state = sub.lock().unwrap();
        state.creator = crate::engine::SessionCreator::Agent {
            workspace_id: None,
            session_id: "s-parent-closed".to_string(),
        };
        state.parent_session_id = Some("s-parent-closed".to_string());
    }
    crate::subagent::register("sub_local_orphan", "s-parent-closed");

    let error = harness
        .core
        .deliver_agent_reply("s-parent-closed", "做完了", "sub_local_orphan")
        .expect_err("本地子代理的父会话不在本进程时属于「目标不存在」");
    assert!(
        !error.contains("另一个工作区"),
        "本地子代理的父会话与它同在本 Core，不能说「在另一个工作区」: {error}"
    );
    assert!(
        harness
            .sink
            .events()
            .iter()
            .all(|event| event["type"] != "crossWorkspaceAgentReplyRequested"),
        "本地子代理不得发跨工作区回投事件（会经宿主回灌成自激环）"
    );
    crate::subagent::reset_for_test();
}

/// RT-2：经 `Reply` 工具走同一条路径——目标为已登记跨工作区子代理时工具成功返回
/// message 原文（与本地目标同口径），事件交宿主路由。
#[test]
fn reply_tool_success_for_cross_workspace_target_emits_append_event() {
    let _serial = crate::test_support::serial();
    crate::subagent::reset_for_test();
    let harness = EngineHarness::allow_all();
    harness
        .core
        .session("session_parent")
        .lock()
        .unwrap()
        .project = Some("D:/repo/a".to_string());
    crate::subagent::register("sub_remote_tool", "session_parent");
    crate::subagent::register_remote(
        "sub_remote_tool",
        "session_parent",
        "HOST:/b",
        Some("远程追问"),
    );

    let outcome = crate::tools::execute(
        "Reply",
        &json!({ "message": "追加要求", "targetSessionId": "sub_remote_tool" }),
        &crate::tools::ToolContext {
            session_id: "session_parent".to_string(),
            cwd: "D:/repo/a".to_string(),
            tool_use_id: None,
            on_progress: None,
            cancel: None,
            pause: None,
            user_choice: None,
            background: None,
            subagent: Some(harness.core.subagent_hooks()),
            transfer: None,
            work_view: crate::tools::WorkViewState::Workspace,
        },
    );
    assert_eq!(outcome.text(), "追加要求", "成功结果是 message 原文");
    let event = harness
        .sink
        .events()
        .into_iter()
        .rev()
        .find(|event| event["type"] == "crossWorkspaceAgentAppendMessageRequested")
        .expect("append message event");
    assert_eq!(event["sessionId"], "sub_remote_tool");
    assert_eq!(event["content"], "追加要求");
    crate::subagent::reset_for_test();
}

/// RT-3：本地子代理仍可投递（先绿，锁住「不要修坏本地路径」）——工具返回成功文本为
/// message 原文，目标会话收到一条 `origin = agent` 的自动消息。
#[test]
fn reply_to_local_sub_agent_still_delivers() {
    let sandbox = Sandbox::new("engine-reply-local-sub-agent");
    let project = sandbox.workspace.to_string_lossy().to_string();
    config::set_active_workspace(Some(project.clone()));
    crate::subagent::reset_for_test();
    let harness = EngineHarness::allow_all();
    let parent = harness.core.session("s-reply-parent");
    parent.lock().unwrap().project = Some(project.clone());
    // 本地子代理：登记 + 本地会话状态（`create_sub_agent` 的成功形态）
    let child = harness.core.session("sub_reply_local");
    child.lock().unwrap().project = Some(project.clone());
    child.lock().unwrap().parent_session_id = Some("s-reply-parent".to_string());
    crate::subagent::register("sub_reply_local", "s-reply-parent");

    let outcome = crate::tools::execute(
        "Reply",
        &json!({ "message": "本地子代理的回报" }),
        &crate::tools::ToolContext {
            session_id: "sub_reply_local".to_string(),
            cwd: project,
            tool_use_id: None,
            on_progress: None,
            cancel: None,
            pause: None,
            user_choice: None,
            background: None,
            subagent: Some(harness.core.subagent_hooks()),
            transfer: None,
            work_view: crate::tools::WorkViewState::Workspace,
        },
    );
    assert_eq!(
        outcome.text(),
        "本地子代理的回报",
        "成功结果是 message 原文"
    );
    let delivered = harness
        .core
        .session("s-reply-parent")
        .lock()
        .unwrap()
        .agent_messages
        .clone();
    assert_eq!(delivered.len(), 1, "本地子代理的 Reply 应入队");
    assert_eq!(delivered[0].content, "本地子代理的回报");
    assert_eq!(delivered[0].origin, "agent");
    assert_eq!(delivered[0].from_session_id, "sub_reply_local");
    crate::subagent::reset_for_test();
}

/// specs/063 FR-002（AC-5）：发起方的追加消息到达目标 Core——落点会话是跨工作区子代理
/// 会话（creator 为 agent 形态、workspaceId 有值），fromSessionId 与 creator.sessionId
/// 一致时经既有 `deliver_agent_reply` 入队。
#[test]
fn append_message_from_origin_session_is_queued_in_target_core() {
    let _serial = crate::test_support::serial();
    crate::subagent::reset_for_test();
    let harness = EngineHarness::allow_all();
    let sub = harness.core.session("sub_append_target");
    {
        let mut state = sub.lock().unwrap();
        state.project = Some("D:/repo/b".to_string());
        state.creator = crate::engine::SessionCreator::Agent {
            workspace_id: Some("HOST:/a".to_string()),
            session_id: "s-origin".to_string(),
        };
        // 占住运行位：消息只入队，不拉起消费循环（用例只断言队列事实）
        state.running = true;
    }

    harness
        .core
        .on_agent_reply_received("sub_append_target", "s-origin", "追加要求");

    let queued = sub.lock().unwrap().agent_messages.clone();
    assert_eq!(queued.len(), 1, "追加消息应按 agent 消息入队");
    assert_eq!(queued[0].content, "追加要求");
    assert_eq!(queued[0].origin, "agent");
    assert_eq!(queued[0].from_session_id, "s-origin");
    crate::subagent::reset_for_test();
}

/// specs/063 FR-002（AC-6）：fromSessionId 与落点会话 creator.sessionId 不一致 → 写入
/// 鉴权拒绝（只有登记时的创建者会话可以往远程会话塞消息），不投递、记日志。
#[test]
fn append_message_from_non_creator_session_is_rejected() {
    let _serial = crate::test_support::serial();
    crate::subagent::reset_for_test();
    let harness = EngineHarness::allow_all();
    let sub = harness.core.session("sub_append_guard");
    {
        let mut state = sub.lock().unwrap();
        state.project = Some("D:/repo/b".to_string());
        state.creator = crate::engine::SessionCreator::Agent {
            workspace_id: Some("HOST:/a".to_string()),
            session_id: "s-origin".to_string(),
        };
        state.running = true;
    }

    harness
        .core
        .on_agent_reply_received("sub_append_guard", "s-attacker", "冒名追加");

    assert!(
        sub.lock().unwrap().agent_messages.is_empty(),
        "非创建者会话的投递必须被拒绝"
    );
    assert!(
        harness
            .sink
            .events()
            .iter()
            .any(|event| event["type"] == "log"
                && event["message"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("append message rejected")),
        "拒绝路径应记日志"
    );
    crate::subagent::reset_for_test();
}

/// specs/063 FR-002（AC-7）：追加消息在目标 Core 的 From 头展示**发起方**工作区身份，
/// 事实来源是落点会话 creator 的 workspaceId（与回投方向的登记表派生同构）。
#[test]
fn from_workspace_identity_derives_creator_workspace_for_append() {
    let _serial = crate::test_support::serial();
    crate::subagent::reset_for_test();
    let harness = EngineHarness::allow_all();
    let sub = harness.core.session("sub_append_from");
    sub.lock().unwrap().creator = crate::engine::SessionCreator::Agent {
        workspace_id: Some("HOST:/a".to_string()),
        session_id: "s-origin".to_string(),
    };

    let message = build_auto_message(
        &harness.core,
        "sub_append_from",
        &AgentMessage {
            content: "追加要求".to_string(),
            origin: "agent".to_string(),
            from_session_id: "s-origin".to_string(),
        },
    );
    assert_eq!(
        message["_meta"]["param"], "HOST:/a:agent:s-origin",
        "From 头应展示发起方工作区身份"
    );
    assert_eq!(message["_meta"]["workspaceId"], "HOST:/a");
    // 回投方向不受影响：消息来自已登记的远程子代理时仍按登记表派生
    crate::subagent::register("sub_remote_reply", "s-parent");
    crate::subagent::register_remote("sub_remote_reply", "s-parent", "HOST:/b", None);
    let parent = harness.core.session("s-parent");
    parent.lock().unwrap().creator = crate::engine::SessionCreator::User;
    let reply_message = build_auto_message(
        &harness.core,
        "s-parent",
        &AgentMessage {
            content: "回投结果".to_string(),
            origin: "agent".to_string(),
            from_session_id: "sub_remote_reply".to_string(),
        },
    );
    assert_eq!(
        reply_message["_meta"]["param"],
        "HOST:/b:agent:sub_remote_reply"
    );
    assert_eq!(reply_message["_meta"]["workspaceId"], "HOST:/b");
    crate::subagent::reset_for_test();
}

/// 发起方中止：远程子代理发中止事件，不在本地递归。
#[test]
fn cross_workspace_abort_emits_event() {
    let _serial = crate::test_support::serial();
    crate::subagent::reset_for_test();
    let harness = EngineHarness::allow_all();
    let state = harness.core.session("s-cross-abort");
    state.lock().unwrap().project = Some("D:/repo/a".to_string());
    crate::subagent::register("sub_abort_1", "s-cross-abort");
    crate::subagent::register_remote("sub_abort_1", "s-cross-abort", "HOST:/b", Some("跨区任务"));

    harness.core.on_abort("s-cross-abort");
    let event = harness
        .sink
        .events()
        .into_iter()
        .rev()
        .find(|event| event["type"] == "crossWorkspaceAgentAbortRequested")
        .expect("abort requested event");
    assert_eq!(event["sessionId"], "sub_abort_1");
    crate::subagent::reset_for_test();
}

/// 目标工作区 Core 建跨工作区子代理：写 meta（creator 归属，specs/025 FR-002）、
/// 顶层普通会话（无 parentSessionId、无占位条目派生，specs/025 FR-001）。
#[test]
fn start_remote_sub_agent_records_creator() {
    // Sandbox 自己持有全局 serial 锁，这里不能再取（std Mutex 不可重入）
    let sandbox = Sandbox::new("engine-cross-workspace-start");
    crate::subagent::reset_for_test();
    let project = sandbox.workspace.to_string_lossy().to_string();
    let harness = EngineHarness::allow_all();

    harness
        .core
        .start_remote_sub_agent(&json!({
            "sessionId": "sub_remote_start",
            "workspacePath": project,
            "role": "Master",
            "prompt": "任务正文",
            "description": "remote start",
            "originWorkspaceId": "HOST:/a",
            "originSessionId": "origin-1",
            "agentMode": "auto",
            "thinkingEffort": "max",
            "model": "m-origin",
            "provider": "prov-origin",
            "webSearch": true,
            "mcpServers": ["srv-a", "srv-b"],
        }))
        .expect("start remote sub agent");

    let state = harness
        .core
        .session_if_exists("sub_remote_start")
        .expect("state");
    let state = state.lock().unwrap();
    assert_eq!(state.sub_agent_role.as_deref(), Some("Master"));
    // 跨工作区对话是顶层普通会话：无父会话，归属由 creator 承载（specs/025 FR-001 / FR-002）
    assert_eq!(state.parent_session_id, None);
    assert_eq!(
        state.creator,
        crate::engine::SessionCreator::Agent {
            workspace_id: Some("HOST:/a".to_string()),
            session_id: "origin-1".to_string(),
        }
    );
    // specs/024 FR-004：Master 全量继承发起方的生效设置（没有第二类例外）
    assert_eq!(state.agent_mode, "auto");
    assert_eq!(state.model.as_deref(), Some("m-origin"));
    assert_eq!(state.provider.as_deref(), Some("prov-origin"));
    assert_eq!(state.thinking_effort.as_deref(), Some("max"));
    assert_eq!(state.web_search, Some(true));
    // specs/058 FR-001：跨工作区派发不继承发起方归属——发起方的叠加视图是发起方 Core
    // 私有命名空间里的事实，不跨工作区传递
    assert_eq!(state.storage, crate::engine::WorkViewStorage::Workspace);
    drop(state);

    let metadata = history::load_metadata("sub_remote_start", &project).expect("meta");
    assert!(metadata.get("parentSessionId").is_none());
    assert_eq!(metadata["storage"], "workspace");
    assert!(metadata.get("crossWorkspaceOrigin").is_none());
    assert_eq!(
        metadata["creator"],
        json!({ "kind": "agent", "workspaceId": "HOST:/a", "sessionId": "origin-1" })
    );
    // 继承设置落进 context：重启后重新打开子会话 UI 仍显示继承值
    assert_eq!(metadata["context"]["agentMode"], "auto");
    assert_eq!(metadata["context"]["thinkingMode"], "max");
    assert_eq!(metadata["context"]["webSearch"], true);
    assert_eq!(metadata["context"]["mcpEnabled"], json!(["srv-a", "srv-b"]));
    assert_eq!(metadata["model"], "m-origin");
    assert_eq!(metadata["provider"], "prov-origin");

    // 列表只收录「发过消息」的对话（messageCount > 0）：第一条消息落盘后作为
    // 顶层普通条目出现，不再派生占位父对话（specs/025 FR-001）。
    history::update_metadata(
        "sub_remote_start",
        &project,
        || json!({}),
        |metadata| {
            metadata["messageCount"] = json!(1);
        },
    )
    .expect("mark child as non-empty");

    let list = history::load_conversation_list(Some(&project));
    assert!(list
        .iter()
        .any(|item| item["sessionId"] == "sub_remote_start"));
    assert!(list.iter().all(|item| item["sessionId"] != "ph_origin-1"));

    // 收尾：停掉后台子代理线程（没有 LLM 配置，循环会自行退出）
    harness.core.drop_session("sub_remote_start");
    crate::subagent::reset_for_test();
}

/// specs/025 FR-005：非 Master 角色（Explorer）同样**全量继承**发起方生效设置
/// （不按角色裁剪为 normal / 关 / 空名单），角色仅决定工具白名单；
/// SystemPrompt 含创建方身份与 `Reply` 要求（specs/025 FR-006）。
#[test]
fn start_remote_sub_agent_full_inheritance_and_system_prompt() {
    let sandbox = Sandbox::new("engine-cross-workspace-explorer");
    crate::subagent::reset_for_test();
    let project = sandbox.workspace.to_string_lossy().to_string();
    let harness = EngineHarness::allow_all();

    harness
        .core
        .start_remote_sub_agent(&json!({
            "sessionId": "sub_remote_explorer",
            "workspacePath": project,
            "role": "Explorer",
            "prompt": "任务正文",
            "description": "remote explorer",
            "originWorkspaceId": "HOST:/a",
            "originSessionId": "origin-2",
            "agentMode": "auto",
            "thinkingEffort": "low",
            "model": "m-origin",
            "provider": "prov-origin",
            "webSearch": true,
            "mcpServers": ["srv-a"],
        }))
        .expect("start remote sub agent");

    let state = harness
        .core
        .session_if_exists("sub_remote_explorer")
        .expect("state");
    let state = state.lock().unwrap();
    assert_eq!(state.agent_mode, "auto");
    assert_eq!(state.model.as_deref(), Some("m-origin"));
    assert_eq!(state.provider.as_deref(), Some("prov-origin"));
    assert_eq!(state.thinking_effort.as_deref(), Some("low"));
    // specs/025 FR-005：Explorer 不再被角色固定——会话级配置全量继承（没有例外项）
    assert_eq!(state.web_search, Some(true));
    // specs/025 FR-006：SystemPrompt 含创建方工作区身份、会话 id 与 Reply 要求
    // （targetSessionId 指向创建方会话）
    let prefix = state
        .system_prompt_prefix
        .as_deref()
        .expect("system prompt prefix");
    assert!(
        prefix.contains("HOST:/a"),
        "SystemPrompt 缺创建方工作区身份: {prefix}"
    );
    assert!(
        prefix.contains("origin-2"),
        "SystemPrompt 缺创建方会话 id: {prefix}"
    );
    assert!(
        prefix.contains("targetSessionId"),
        "SystemPrompt 缺 Reply 说明: {prefix}"
    );
    drop(state);

    // MCP 名单全量继承（不再恒空），落进 meta context
    let metadata = history::load_metadata("sub_remote_explorer", &project).expect("meta");
    assert_eq!(metadata["context"]["mcpEnabled"], json!(["srv-a"]));

    harness.core.drop_session("sub_remote_explorer");
    crate::subagent::reset_for_test();
}

/// specs/024 FR-004：继承字段缺失按接线错误拒绝（契约成员必选），不建任何会话。
#[test]
fn start_remote_sub_agent_rejects_missing_settings() {
    let sandbox = Sandbox::new("engine-cross-workspace-missing");
    crate::subagent::reset_for_test();
    let project = sandbox.workspace.to_string_lossy().to_string();
    let harness = EngineHarness::allow_all();

    let mut event = json!({
        "sessionId": "sub_remote_missing",
        "workspacePath": project,
        "role": "Master",
        "prompt": "任务正文",
        "description": "remote missing",
        "originWorkspaceId": "HOST:/a",
        "originSessionId": "origin-3",
        "agentMode": "auto",
        "thinkingEffort": "high",
        "model": "m-origin",
        "provider": "prov-origin",
        "webSearch": false,
        "mcpServers": [],
    });
    event.as_object_mut().unwrap().remove("webSearch");
    let error = harness
        .core
        .start_remote_sub_agent(&event)
        .expect_err("missing settings must be rejected");
    assert!(error.contains("missing required fields"));
    assert!(harness
        .core
        .session_if_exists("sub_remote_missing")
        .is_none());
    crate::subagent::reset_for_test();
}

/// `TodoWrite` 成功后推送 `todosChanged`（`docs/features/todo-list.md` FR-002）：
/// 载荷是全量清单，随工具结果之后发出，webview 不需要重新加载对话。
#[test]
fn todo_write_emits_todos_changed() {
    let sandbox = Sandbox::new("engine-todos-changed");
    let llm = FakeLlm::start(|index, _| {
        if index == 0 {
            let args = serde_json::to_string(&json!({ "todos": [
                { "content": "改代码", "status": "completed" },
                { "content": "跑测试", "status": "in_progress" }
            ] }))
            .unwrap();
            openai_tool_sse("call_1", "TodoWrite", &args)
        } else {
            openai_text_sse(&["完成"])
        }
    });
    prepare(&sandbox, &llm.base_url, "auto");

    let harness = EngineHarness::allow_all();
    submit(&harness, "s1", "建个清单", "u-1");
    assert!(harness.wait_query_end());

    let pushed = harness
        .sink
        .event_of("todosChanged")
        .expect("应当推送 todosChanged");
    assert_eq!(pushed["sessionId"], json!("s1"));
    assert_eq!(
        pushed["todos"],
        json!([
            { "content": "改代码", "status": "completed" },
            { "content": "跑测试", "status": "in_progress" }
        ])
    );
    // 表与推送一致（同一份事实）
    assert_eq!(
        crate::tools::session_todos("s1"),
        Some(pushed["todos"].clone())
    );

    // 推送发生在 toolResult 之后：事件顺序 = toolResult → todosChanged
    let types = harness.sink.event_types();
    let result_at = types.iter().position(|t| t == "toolResult").unwrap();
    let changed_at = types.iter().position(|t| t == "todosChanged").unwrap();
    assert!(result_at < changed_at, "got {types:?}");

    crate::tools::clear_session_todos("s1");
}

/// Transfer 钩子（specs/028 FR-002 / FR-007）：宿主应答统计 → `TransferSummary`、
/// 请求载荷缺省端以 `null` 下发；宿主不响应且取消标记置位时提前返回，不悬挂。
#[test]
fn transfer_hook_roundtrip_and_cancel() {
    let sandbox = Sandbox::new("engine-transfer-hook");
    sandbox.write_llm_settings("http://127.0.0.1:9/fake", "risk");
    let harness =
        EngineHarness::start(
            |request| match request.get("type").and_then(Value::as_str) {
                Some("crossWorkspaceTransferRequested") => Some(json!({
                    "files": 2, "bytes": 128, "skippedSymlinks": 1,
                    "sourceWorkspaceId": "m1:/a", "destWorkspaceId": "m2:/b",
                    "paths": ["a.txt", "sub/b.txt"]
                })),
                Some("toolPermissionRequested") => Some(json!({ "behavior": "ask" })),
                Some("userChoice") => Some(json!({ "index": 0 })),
                _ => Some(json!({})),
            },
        );
    let hook = harness.core.transfer_hook();
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let summary = hook(
        tools::TransferRequest {
            session_id: "s-t1".to_string(),
            source_path: "/a".to_string(),
            target_path: "/b".to_string(),
            source_target: None,
            dest_target: Some("m2:/b".to_string()),
            origin_in_view: true,
            source_relative: Some("a".to_string()),
            target_relative: None,
        },
        &cancel,
    )
    .expect("transfer summary");
    assert_eq!(summary.files, 2);
    assert_eq!(summary.bytes, 128);
    assert_eq!(summary.skipped_symlinks, 1);
    assert_eq!(summary.source_workspace_id, "m1:/a");
    assert_eq!(summary.dest_workspace_id, "m2:/b");
    // 文件清单从宿主应答透传（specs/042 FR-001）：缺字段时是空清单，不是默认猜测
    assert_eq!(
        summary.paths,
        vec!["a.txt".to_string(), "sub/b.txt".to_string()]
    );
    // 契约成员必选：缺省端以 null 下发
    let request = harness
        .sink
        .requests_of("crossWorkspaceTransferRequested")
        .pop()
        .expect("transfer request recorded");
    assert_eq!(request["sourceTarget"], Value::Null);
    assert_eq!(request["destTarget"], json!("m2:/b"));
    assert_eq!(request["sourcePath"], json!("/a"));
    // specs/056 FR-001：视图端事实与相对路径原样透传
    assert_eq!(request["originInView"], json!(true));
    assert_eq!(request["sourceRelative"], json!("a"));
    assert_eq!(request["targetRelative"], Value::Null);

    // 取消路径：宿主不响应 + 取消标记已置位 → 立即收敛，不悬挂等待
    let silent = EngineHarness::start(|_request| None);
    let outcome = silent.core.transfer_hook()(
        tools::TransferRequest {
            session_id: "s-t1".to_string(),
            source_path: "/a".to_string(),
            target_path: "/b".to_string(),
            source_target: None,
            dest_target: None,
            origin_in_view: false,
            source_relative: None,
            target_relative: None,
        },
        &std::sync::atomic::AtomicBool::new(true),
    );
    assert!(outcome.is_err(), "取消后应当立即失败，不悬挂");
}

/// 压缩中到达的自动消息只入队，不另起消费循环
/// （`docs/features/compaction.md` FR-006）。
///
/// 压缩会整体替换消息数组：此刻起消费循环会把通知落盘进即将被整文件重写丢掉的
/// 旧数组，任务已跑完而模型永久以为它还在跑。收尾由 `resume_after_compact` 统一唤醒，
/// 与 `on_user_message` / `deliver_background_reminder` 同一口径。
#[test]
fn agent_message_during_compaction_is_queued_without_starting_the_consumer() {
    let harness = EngineHarness::allow_all();
    let state = harness.core.session("s-compacting");

    {
        let mut guard = state.lock().unwrap();
        guard.compacting = true;
        guard.running = false;
    }

    harness
        .core
        .enqueue_agent_message("s-compacting", "后台任务完成", "bash", "");

    let guard = state.lock().unwrap();
    assert_eq!(
        guard.agent_messages.len(),
        1,
        "消息应当入队，等压缩收尾后一起消费"
    );
    assert!(
        !guard.running,
        "压缩中不应起消费循环（起了会把通知落进即将被替换的旧数组）"
    );
}

#[test]
fn session_storage_restores_from_meta_after_restart() {
    // 缺陷回归（specs/045 FR-001）：Core 重启后内存态是空的，`conversationStarted`
    // 也不会为存量会话重放。归属若只能从内存读，隔离视图对话就退回真实磁盘——
    // 用户看到的是「重开对话后，改动又写到磁盘上了」。
    let sandbox = Sandbox::new("engine-storage-restore");
    prepare(&sandbox, "http://127.0.0.1:1", "auto");
    let project = sandbox.workspace.to_string_lossy().to_string();
    crate::history::create_conversation(
        "iso-1",
        &project,
        json!({ "sessionId": "iso-1", "storage": "isolated" }),
    )
    .unwrap();

    // 读侧：没有内存态时按会话 id 找 meta（Core 重启后的唯一路径）
    assert_eq!(
        crate::history::storage_of_session("iso-1"),
        WorkViewStorage::Isolated,
        "必须能从 meta.json 读回归属"
    );

    // 引擎侧：首次建会话状态时把磁盘归属带进内存
    let harness = EngineHarness::allow_all();
    assert_eq!(
        harness.core.session("iso-1").lock().unwrap().storage,
        WorkViewStorage::Isolated,
        "会话状态建立时必须继承 meta.json 的归属"
    );
    assert_eq!(
        harness.core.session_storage("iso-1"),
        WorkViewStorage::Isolated
    );
}

#[test]
fn session_storage_defaults_to_workspace_without_meta_field() {
    // 存量会话（storage 字段随 specs/045 引入）与未知会话都按真实工作区处理
    let sandbox = Sandbox::new("engine-storage-default");
    prepare(&sandbox, "http://127.0.0.1:1", "auto");
    crate::history::create_conversation(
        "legacy-1",
        &sandbox.workspace.to_string_lossy(),
        json!({ "sessionId": "legacy-1" }),
    )
    .unwrap();

    let harness = EngineHarness::allow_all();
    assert_eq!(
        harness.core.session_storage("legacy-1"),
        WorkViewStorage::Workspace
    );
    assert_eq!(
        harness.core.session_storage("never-existed"),
        WorkViewStorage::Workspace
    );
}

#[test]
fn storage_change_applies_before_the_first_message() {
    // 缺陷回归（specs/045 FR-001）：勾选框在 `conversationStarted` 之后才渲染，用户
    // 勾选的时刻晚于创建。若 Core 只认 `conversationStarted`，勾选就永远不生效——
    // 用户看到的是「勾了隔离，改动照样写磁盘」。
    let sandbox = Sandbox::new("engine-storage-change");
    prepare(&sandbox, "http://127.0.0.1:1", "auto");

    let harness = EngineHarness::allow_all();
    harness
        .core
        .set_session_storage("new-1", WorkViewStorage::Isolated);
    assert_eq!(
        harness.core.session_storage("new-1"),
        WorkViewStorage::Isolated,
        "首条消息之前必须接受归属补发"
    );
    // 取消勾选同样要生效
    harness
        .core
        .set_session_storage("new-1", WorkViewStorage::Workspace);
    assert_eq!(
        harness.core.session_storage("new-1"),
        WorkViewStorage::Workspace
    );
}

#[test]
fn storage_change_applies_to_a_fresh_conversation_that_already_has_meta() {
    // 缺陷回归（specs/045 FR-001）：新建对话一开始就有 `meta.json`（宿主建会话时立刻
    // 写入默认 model / provider / context）。拿「文件是否存在」当「已有消息」的判据，
    // 勾选会被每一次都当成「已落盘」拒绝——勾选框因此永远无效。
    let sandbox = Sandbox::new("engine-storage-fresh-meta");
    prepare(&sandbox, "http://127.0.0.1:1", "auto");
    let project = sandbox.workspace.to_string_lossy().to_string();
    crate::history::create_conversation(
        "fresh-1",
        &project,
        json!({ "sessionId": "fresh-1", "messageCount": 0, "storage": "workspace" }),
    )
    .unwrap();

    let harness = EngineHarness::allow_all();
    harness
        .core
        .set_session_storage("fresh-1", WorkViewStorage::Isolated);
    assert_eq!(
        harness.core.session_storage("fresh-1"),
        WorkViewStorage::Isolated,
        "meta 已存在但还没有消息时，勾选必须生效"
    );
}

#[test]
fn storage_change_is_ignored_once_messages_exist() {
    // 归属仍是「一次写定」：已经有消息落盘（messageCount > 0）后，补发一律忽略。
    // 否则同一对话的不同轮次会跑在两种存储上，历史文件也解释不了自己读的是哪份。
    let sandbox = Sandbox::new("engine-storage-frozen");
    prepare(&sandbox, "http://127.0.0.1:1", "auto");
    let project = sandbox.workspace.to_string_lossy().to_string();
    crate::history::create_conversation(
        "frozen-1",
        &project,
        json!({ "sessionId": "frozen-1", "messageCount": 2, "storage": "workspace" }),
    )
    .unwrap();

    let harness = EngineHarness::allow_all();
    harness
        .core
        .set_session_storage("frozen-1", WorkViewStorage::Isolated);
    assert_eq!(
        harness.core.session_storage("frozen-1"),
        WorkViewStorage::Workspace,
        "已有消息的会话不得被改写归属"
    );
    // 磁盘上也不能改
    assert_eq!(
        crate::history::load_metadata("frozen-1", &project).unwrap()["storage"],
        "workspace"
    );
}

/// 本地子代理继承发起对话的 Overlay 归属，并**落盘**进子会话 meta.json（specs/058 FR-001）。
///
/// 判据是「发起对话此刻的归属」这唯一事实：父是 `isolated` 时子代理也是 `isolated`
/// （与角色无关），父是 `workspace` 时子代理照旧直接读写磁盘。
#[test]
fn sub_agent_inherits_isolated_storage() {
    let sandbox = Sandbox::new("engine-sub-inherit-storage");
    let llm = FakeLlm::start(|_index, body| {
        if is_sub_agent_request(body) {
            return openai_multi_tool_sse(&[(
                "call_reply",
                "Reply",
                r#"{"message":"子代理已完成任务"}"#,
            )]);
        }
        openai_text_sse(&["好"])
    });
    prepare(&sandbox, &llm.base_url, "risk");
    let project = sandbox.workspace.to_string_lossy().to_string();
    let harness = EngineHarness::allow_all();

    for (creator, parent_storage) in [
        ("s-inherit-iso", WorkViewStorage::Isolated),
        ("s-inherit-disk", WorkViewStorage::Workspace),
    ] {
        history::create_conversation(creator, &project, json!({ "sessionId": creator })).unwrap();
        harness.core.session(creator).lock().unwrap().storage = parent_storage;
        acquire_slot_for_test(creator);
        let sub_id = harness
            .core
            .create_sub_agent(tools::SubAgentRequest {
                creator_session_id: creator.to_string(),
                prompt: "任务".to_string(),
                description: "inherit storage".to_string(),
                role: "Master".to_string(),
                target: None,
            })
            .expect("create sub agent");

        assert_eq!(
            harness.core.session_storage(&sub_id),
            parent_storage,
            "{creator}: 子代理必须继承发起对话的归属"
        );
        let metadata = history::load_metadata(&sub_id, &project).expect("子会话 meta.json");
        assert_eq!(
            metadata["storage"],
            json!(crate::engine::work_view_storage_text(parent_storage)),
            "{creator}: 继承来的归属必须落盘（重启后按落盘值恢复）"
        );
    }
}

/// Explorer 角色同样继承归属（specs/058 FR-001）：角色只决定工具白名单，不决定文件在哪。
#[test]
fn explorer_sub_agent_inherits_isolated_storage() {
    let sandbox = Sandbox::new("engine-explorer-inherit-storage");
    let llm = FakeLlm::start(|_index, body| {
        if is_sub_agent_request(body) {
            return openai_multi_tool_sse(&[("call_reply", "Reply", r#"{"message":"已阅"}"#)]);
        }
        openai_text_sse(&["好"])
    });
    prepare(&sandbox, &llm.base_url, "risk");
    let project = sandbox.workspace.to_string_lossy().to_string();
    let harness = EngineHarness::allow_all();
    let creator = "s-inherit-explorer";
    history::create_conversation(creator, &project, json!({ "sessionId": creator })).unwrap();
    harness.core.session(creator).lock().unwrap().storage = WorkViewStorage::Isolated;
    acquire_slot_for_test(creator);

    let sub_id = harness
        .core
        .create_sub_agent(tools::SubAgentRequest {
            creator_session_id: creator.to_string(),
            prompt: "找文件".to_string(),
            description: "explore".to_string(),
            role: "Explorer".to_string(),
            target: None,
        })
        .expect("create explorer sub agent");

    assert_eq!(
        harness.core.session_storage(&sub_id),
        WorkViewStorage::Isolated,
        "Explorer 读的也是同一份叠加视图"
    );
}

/// 视图所有者沿父链解析（specs/058 FR-002）：本地子代理指向发起对话，主对话指向自己。
///
/// 失败一律 `Err`：父会话不是 `isolated`（归属链断了）与父会话 id 查不到（档案被删）
/// 都是数据异常，不能猜成「各一份视图」。
#[test]
fn work_view_owner_follows_parent_chain() {
    let sandbox = Sandbox::new("engine-work-view-owner");
    let project = sandbox.workspace.to_string_lossy().to_string();
    let harness = EngineHarness::allow_all();

    // 兄弟两份档案：父是 isolated、子代理带 parentSessionId
    crate::history::create_conversation(
        "owner-top",
        &project,
        json!({ "sessionId": "owner-top", "storage": "isolated" }),
    )
    .unwrap();
    crate::history::create_sub_agent_metadata(
        "owner-sub",
        &project,
        "子任务",
        "owner-top",
        "Master",
        None,
        None,
        WorkViewStorage::Isolated,
    )
    .unwrap();

    assert_eq!(
        harness
            .core
            .work_view_owner("owner-top")
            .expect("主对话自持"),
        "owner-top"
    );
    assert_eq!(
        harness
            .core
            .work_view_owner("owner-sub")
            .expect("子代理指向父对话"),
        "owner-top",
        "本地子代理与发起对话共用同一份视图"
    );

    // 父会话是 workspace：归属链断了，按数据异常报错
    crate::history::create_conversation(
        "owner-disk",
        &project,
        json!({ "sessionId": "owner-disk", "storage": "workspace" }),
    )
    .unwrap();
    crate::history::create_sub_agent_metadata(
        "owner-orphan",
        &project,
        "子任务",
        "owner-disk",
        "Master",
        None,
        None,
        WorkViewStorage::Isolated,
    )
    .unwrap();
    assert!(
        harness.core.work_view_owner("owner-orphan").is_err(),
        "父会话不是 isolated 时不能猜出一份视图"
    );

    // 父会话 id 指向不存在的会话：同样报错，不猜成自己一份
    crate::history::create_conversation(
        "owner-lost",
        &project,
        json!({ "sessionId": "owner-lost", "storage": "isolated", "parentSessionId": "gone" }),
    )
    .unwrap();
    let error = harness
        .core
        .work_view_owner("owner-lost")
        .expect_err("父档案缺失必须报错");
    assert!(
        error.contains("gone"),
        "错误要点名解析不出的父会话：{error}"
    );

    // 父链成环：收敛成错误而不是死循环
    crate::history::create_conversation(
        "owner-loop-a",
        &project,
        json!({ "sessionId": "owner-loop-a", "storage": "isolated" }),
    )
    .unwrap();
    crate::history::create_conversation(
        "owner-loop-b",
        &project,
        json!({ "sessionId": "owner-loop-b", "storage": "isolated", "parentSessionId": "owner-loop-a" }),
    )
    .unwrap();
    crate::history::update_metadata(
        "owner-loop-a",
        &project,
        || json!({ "sessionId": "owner-loop-a" }),
        |metadata| metadata["parentSessionId"] = json!("owner-loop-b"),
    )
    .unwrap();
    assert!(
        harness.core.work_view_owner("owner-loop-a").is_err(),
        "父链成环必须报错"
    );
}

/// 所有者解析失败时工具与取数通道都 fail-closed（specs/058 FR-003 / AC-12）。
#[test]
fn sub_agent_view_owner_resolution_fails_closed() {
    let sandbox = Sandbox::new("engine-owner-fail-closed");
    let project = sandbox.workspace.to_string_lossy().to_string();
    let harness = EngineHarness::allow_all();
    config::set_session_workspace("iso-broken", Some(project.clone()));
    crate::history::create_conversation(
        "iso-broken",
        &project,
        json!({ "sessionId": "iso-broken", "storage": "isolated", "parentSessionId": "gone" }),
    )
    .unwrap();

    match harness.core.ensure_work_view("iso-broken") {
        crate::tools::WorkViewState::ViewUnavailable(reason) => {
            assert!(
                reason.contains("gone"),
                "原因要点名解析不出的父会话：{reason}"
            );
        }
        // 非隔离归属会走磁盘——这里绝不能出现那种形态
        crate::tools::WorkViewState::Workspace => {
            panic!("isolated 归属解析不出所有者时必须 fail-closed，不能退回真实磁盘")
        }
        crate::tools::WorkViewState::View(_) => panic!("父档案缺失时不该建出视图"),
    }
}

/// 隔离视图对话走**完整工具链路**（`execute_tool` → `ensure_work_view` → `io_path`），
/// Bash 的编译产物必须落在视图上层，磁盘上不出现。
///
/// 这条用例补的是单测盲区：`work_view_tests` 手工构造 `ToolContext`，绕过了
/// `ensure_work_view` 那次「按会话取句柄」的接线；真实链路上任何一环没接上（句柄为
/// `None`、`io_path` 静默降级）都会让工具退回真实磁盘，而单测看不出来。
#[test]
fn isolated_session_tool_writes_stay_in_the_view() {
    let _sandbox = Sandbox::new("engine-isolated-tool-chain");
    let harness = EngineHarness::allow_all();
    let workspace = _sandbox.workspace.to_string_lossy().to_string();
    // 只有 in_namespace 那样的真实命名空间才能挂 overlay；这里没有，因此只断言
    // 「视图句柄接上了」与「io_path 指向视图」——挂载本身由 work_view_tests 覆盖。
    harness
        .core
        .set_session_storage("iso-chain-1", WorkViewStorage::Isolated);
    assert_eq!(
        harness.core.session_storage("iso-chain-1"),
        WorkViewStorage::Isolated
    );
    // 工作目录没登记时 `ensure_work_view` 会返回 `ViewUnavailable`（工具 fail-closed，
    // 且已记日志），**不会**退回真实磁盘。
    config::set_session_workspace("iso-chain-1", Some(workspace.clone()));
    let view = harness.core.ensure_work_view("iso-chain-1");
    if crate::work_view::capabilities().isolated_work_view {
        let crate::tools::WorkViewState::View(handle) = view else {
            panic!("能力可用且工作目录已登记时，隔离会话必须拿到视图句柄");
        };
        // 视图已 bind 到真实工作区路径上（specs/051），因此映射是恒等——但越界仍然报错
        let mapped = handle
            .map_into_view(std::path::Path::new(&format!("{workspace}/out.txt")))
            .expect("工作区内路径必须能映射");
        assert_eq!(
            mapped,
            std::path::PathBuf::from(format!("{workspace}/out.txt")),
            "路径不做映射：视图 bind 在真实工作区路径上"
        );
        // 越界路径必须报错而不是静默退回真实路径（铁律 4.1）
        assert!(
            handle
                .map_into_view(std::path::Path::new("/tmp/outside.txt"))
                .is_err(),
            "工作区外的路径必须报错"
        );
    } else {
        // 能力不可用时必须是 `ViewUnavailable` 而不是 `Workspace`：后者意味着工具会
        // 把改动写到真实磁盘，而用户以为自己勾了隔离（specs/051 FR-010）。
        assert!(
            matches!(view, crate::tools::WorkViewState::ViewUnavailable(_)),
            "能力不可用时必须 fail-closed，不得退回真实磁盘"
        );
    }
}

/// 隔离会话走**真实轮次**：Bash 写入的文件必须落在视图上层，不出现磁盘上。
///
/// 与 `work_view_tests` 的分工：那边手工构造 `ToolContext`，这里走
/// `execute_tool` → `ensure_work_view` 的完整接线。句柄取不到时工具静默走真实
/// 磁盘，只有这条用例能看出来。
///
/// 继承落地后子代理走的是同一个入口（specs/058 FR-004）：它的 `storage` 是 `isolated`
/// 时 `ensure_work_view` 解析出所有者并给出**所有者那份**句柄，因此工具链路的
/// fail-closed 与共用视图对子代理一并成立。
#[test]
fn isolated_session_bash_writes_stay_in_the_view() {
    let _sandbox = Sandbox::new("engine-iso-bash-chain");
    let workspace = _sandbox.workspace.to_string_lossy().to_string();
    let llm = FakeLlm::start(|index, _| {
        if index == 0 {
            openai_tool_sse(
                "call_1",
                "Bash",
                r#"{"command":"echo hi > made-by-bash.txt; cat made-by-bash.txt", "description": "test command"}"#,
            )
        } else {
            openai_text_sse(&["完成"])
        }
    });
    prepare(&_sandbox, &llm.base_url, "auto");
    crate::history::create_conversation(
        "iso-bash",
        &workspace,
        json!({
            "sessionId": "iso-bash",
            "title": "",
            "storage": "isolated",
            "messageCount": 2,
        }),
    )
    .unwrap();

    let harness = EngineHarness::allow_all();
    submit(&harness, "iso-bash", "写个文件", "u-1");
    assert!(harness.wait_query_end(), "轮次未结束");

    // 能力不可用（容器禁命名空间）时工具按真实磁盘执行，是设计允许的降级
    if !crate::work_view::capabilities().isolated_work_view {
        return;
    }
    let result = harness.sink.event_of("toolResult").unwrap();
    assert_eq!(result["status"], "success", "Bash 失败：{result}");
    assert!(
        result["output"].as_str().unwrap_or("").contains("hi"),
        "Bash 必须读回自己刚写的文件：{result}"
    );
    assert!(
        !_sandbox.workspace.join("made-by-bash.txt").exists(),
        "隔离会话的 Bash 不得写到真实磁盘"
    );
}

// ==================== 子代理被中止后的取消回报 ====================

/// 取消回报的判据：`origin='agent'` 且正文含 `canceled`（落盘文本为英文常量）。
fn is_cancel_notice(message: &Value) -> bool {
    message.get("origin").and_then(Value::as_str) == Some("agent")
        && message
            .get("message")
            .and_then(|inner| inner.get("content"))
            .and_then(Value::as_str)
            .map(|text| text.contains("canceled"))
            .unwrap_or(false)
}

/// 会话状态快照（避免跨断言持锁：断言失败时会话锁不会被毒化，Harness 收尾才跑得完）。
struct CancelNoticeSnapshot {
    cancel: bool,
    running: bool,
    queued: usize,
    notices: Vec<Value>,
}

fn cancel_notice_snapshot(core: &Arc<Core>, session_id: &str) -> CancelNoticeSnapshot {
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

/// RT-1：本地子代理被 abort 后向创建者回报取消（创建者忙碌 → 进自动消息队列，只投一次）。
#[test]
fn aborted_sub_agent_reports_cancel_notice_to_its_creator() {
    let sandbox = Sandbox::new("engine-sub-agent-cancel-notice");
    crate::subagent::reset_for_test();
    let project = sandbox.workspace.to_string_lossy().to_string();
    config::set_active_workspace(Some(project.clone()));
    let harness = EngineHarness::allow_all();
    let parent = harness.core.session("s-cancel-parent");
    {
        let mut state = parent.lock().unwrap();
        state.project = Some(project.clone());
        // 创建者忙碌：取消回报只入队，由下一轮边界消费
        state.running = true;
    }
    let child = harness.core.session("sub_cancel_local");
    {
        let mut state = child.lock().unwrap();
        state.project = Some(project.clone());
        state.parent_session_id = Some("s-cancel-parent".to_string());
        state.creator = crate::engine::SessionCreator::Agent {
            workspace_id: None,
            session_id: "s-cancel-parent".to_string(),
        };
        state.running = true;
    }
    crate::subagent::register("sub_cancel_local", "s-cancel-parent");

    harness.core.on_abort("sub_cancel_local");
    harness.core.on_abort("sub_cancel_local");

    let queued = parent.lock().unwrap().agent_messages.clone();
    crate::subagent::reset_for_test();
    assert_eq!(queued.len(), 1, "取消回报只投一次");
    assert_eq!(queued[0].origin, "agent");
    assert_eq!(queued[0].from_session_id, "sub_cancel_local");
    assert!(
        queued[0].content.contains("canceled"),
        "取消回报应说明子代理已被取消：{}",
        queued[0].content
    );

    parent.lock().unwrap().running = false;
    child.lock().unwrap().running = false;
}

/// RT-2：黄灯态 abort 整棵树（创建者 + 运行中的子代理）——取消回报落进创建者上下文与
/// 消息流，但不复活刚被中止的创建者。
#[test]
fn whole_tree_abort_reports_cancel_without_resurrecting_the_creator() {
    let sandbox = Sandbox::new("engine-sub-agent-cancel-tree");
    crate::subagent::reset_for_test();
    let project = sandbox.workspace.to_string_lossy().to_string();
    config::set_active_workspace(Some(project.clone()));
    history::create_conversation(
        "s-tree-parent",
        &project,
        json!({ "sessionId": "s-tree-parent", "creator": { "kind": "user" } }),
    )
    .unwrap();
    let harness = EngineHarness::allow_all();
    harness.core.ensure_loaded("s-tree-parent").unwrap();
    let parent = harness.core.session("s-tree-parent");
    parent.lock().unwrap().project = Some(project.clone());
    let child = harness.core.session("sub_tree_child");
    {
        let mut state = child.lock().unwrap();
        state.project = Some(project.clone());
        state.parent_session_id = Some("s-tree-parent".to_string());
        state.creator = crate::engine::SessionCreator::Agent {
            workspace_id: None,
            session_id: "s-tree-parent".to_string(),
        };
        state.running = true;
    }
    crate::subagent::register("sub_tree_child", "s-tree-parent");

    // 创建者前台空闲、子代理在跑：命中「中止已登记子代理」
    harness.core.on_abort("s-tree-parent");

    let snapshot = cancel_notice_snapshot(&harness.core, "s-tree-parent");
    let ui_notice =
        harness.sink.events_of("message").into_iter().any(|event| {
            event["sessionId"] == "s-tree-parent" && event["data"]["origin"] == "agent"
        });
    crate::subagent::reset_for_test();
    child.lock().unwrap().running = false;

    assert!(
        snapshot.cancel,
        "整棵树被中止，创建者的 cancel 必须保持置位"
    );
    assert!(!snapshot.running, "取消回报不得复活被中止的创建者");
    assert_eq!(snapshot.queued, 0, "不得为被中止的创建者排新轮次");
    assert_eq!(
        snapshot.notices.len(),
        1,
        "上下文应有一条取消回报：{:?}",
        snapshot.notices
    );
    assert_ne!(
        snapshot.notices[0]["silent"],
        json!(true),
        "取消回报是可见的自动消息，不是 silent reminder"
    );
    assert!(ui_notice, "取消回报应上报 UI");
}

/// RT-3：跨工作区子代理被 abort → 经 `crossWorkspaceAgentReplyRequested` 回报发起方。
#[test]
fn aborted_cross_workspace_sub_agent_reports_cancel_to_the_origin_workspace() {
    let sandbox = Sandbox::new("engine-remote-sub-agent-cancel");
    crate::subagent::reset_for_test();
    let project = sandbox.workspace.to_string_lossy().to_string();
    config::set_active_workspace(Some(project.clone()));
    let harness = EngineHarness::allow_all();
    let child = harness.core.session("sub_remote_cancel");
    {
        let mut state = child.lock().unwrap();
        state.project = Some(project.clone());
        state.creator = crate::engine::SessionCreator::Agent {
            workspace_id: Some("HOST:/origin".to_string()),
            session_id: "origin-session".to_string(),
        };
        state.running = true;
    }
    crate::subagent::register("sub_remote_cancel", "origin-session");
    crate::subagent::mark_remote_origin("sub_remote_cancel", "origin-session");

    harness.core.on_abort("sub_remote_cancel");

    let event = harness
        .sink
        .events()
        .into_iter()
        .rev()
        .find(|event| event["type"] == "crossWorkspaceAgentReplyRequested");
    crate::subagent::reset_for_test();
    child.lock().unwrap().running = false;
    let event = event.expect("跨工作区取消回报事件");
    assert_eq!(event["sessionId"], "origin-session");
    assert_eq!(event["fromSessionId"], "sub_remote_cancel");
    assert!(
        event["content"].as_str().unwrap_or("").contains("canceled"),
        "取消回报应说明子代理已被取消：{event}"
    );
}

/// RT-4：发起方刚被中止时收到另一工作区的取消回报——落上下文与消息流，但不复活。
#[test]
fn cancel_notice_from_another_workspace_does_not_restart_an_aborted_creator() {
    let sandbox = Sandbox::new("engine-remote-cancel-notice");
    crate::subagent::reset_for_test();
    let project = sandbox.workspace.to_string_lossy().to_string();
    config::set_active_workspace(Some(project.clone()));
    history::create_conversation(
        "s-remote-origin",
        &project,
        json!({ "sessionId": "s-remote-origin", "creator": { "kind": "user" } }),
    )
    .unwrap();
    let harness = EngineHarness::allow_all();
    harness.core.ensure_loaded("s-remote-origin").unwrap();
    let parent = harness.core.session("s-remote-origin");
    {
        let mut state = parent.lock().unwrap();
        state.project = Some(project.clone());
        state.running = true;
    }
    // 发起方自己先被中止：`cancel` 置位，消费循环随后退出（这里手工收敛 `running`，
    // 模拟「中止已生效、会话静止」的收尾窗口）
    harness.core.on_abort("s-remote-origin");
    parent.lock().unwrap().running = false;

    harness.core.on_agent_reply_received(
        "s-remote-origin",
        "sub_remote_late",
        "Sub-agent sub_remote_late was canceled by the user and will not reply",
    );

    let snapshot = cancel_notice_snapshot(&harness.core, "s-remote-origin");
    crate::subagent::reset_for_test();
    assert!(snapshot.cancel, "迟到的取消回报不得清掉中止标记");
    assert!(!snapshot.running, "迟到回报不得拉起新一轮");
    assert_eq!(snapshot.queued, 0, "迟到回报不得排进自动消息队列");
    assert_eq!(
        snapshot.notices.len(),
        1,
        "回报应落进上下文：{:?}",
        snapshot.notices
    );
}

/// RT-5：已调用过 `Reply` / 驱动已收尾的子代理被 abort 时不回报取消——它们有各自的
/// 结束路径，取消回报只是噪声（会话关闭 / 删除 / 静默中止同样不回报，见 `abort_session_scope`
/// 的调用点）。
#[test]
fn finished_sub_agent_does_not_report_cancel() {
    let sandbox = Sandbox::new("engine-sub-agent-cancel-finished");
    crate::subagent::reset_for_test();
    let project = sandbox.workspace.to_string_lossy().to_string();
    config::set_active_workspace(Some(project.clone()));
    let harness = EngineHarness::allow_all();
    let parent = harness.core.session("s-finished-parent");
    parent.lock().unwrap().project = Some(project.clone());
    let child = harness.core.session("sub_finished_child");
    {
        let mut state = child.lock().unwrap();
        state.project = Some(project.clone());
        state.parent_session_id = Some("s-finished-parent".to_string());
        state.creator = crate::engine::SessionCreator::Agent {
            workspace_id: None,
            session_id: "s-finished-parent".to_string(),
        };
        // 已 Reply 过并已收尾：abort 不再改变任何东西
        state.sub_agent_reply_called = true;
        state.sub_agent_driver_done = true;
    }
    crate::subagent::register("sub_finished_child", "s-finished-parent");

    harness.core.on_abort("sub_finished_child");

    let snapshot = cancel_notice_snapshot(&harness.core, "s-finished-parent");
    crate::subagent::reset_for_test();
    assert_eq!(snapshot.queued, 0, "已收尾的子代理不回报取消");
    assert_eq!(snapshot.notices.len(), 0, "已收尾的子代理不回报取消");
}

/// specs/050 FR-006 / AC-13 / AC-17：回复超时后作废宣告发出，
/// 权限确认按拒绝收敛且**不终止本轮**（结果仍交回模型）。
#[test]
fn user_choice_timeout_cancels_the_request_and_keeps_the_turn_going() {
    let sandbox = Sandbox::new("engine-user-choice-timeout");
    let llm = FakeLlm::start(|index, _| {
        if index == 0 {
            // 破坏性命令是 risk 模式下唯一仍会 ask 的一类
            openai_tool_sse(
                "call_1",
                "Bash",
                r#"{"command":"dd if=/dev/zero of=x", "description": "test command"}"#,
            )
        } else {
            openai_text_sse(&["超时后继续"])
        }
    });
    prepare(&sandbox, &llm.base_url, "risk");

    // 把回复超时压到 1 秒：不真等 1800 秒，也不改 engine 里的分支逻辑。
    // 在既有快照上只改这一个字段——整份替换会把 providers 清空，LLM 就不可达了。
    {
        let mut snapshot = crate::settings::settings_snapshot().expect("snapshot after prepare");
        snapshot.llm.user_choice_timeout_seconds = Some(1);
        crate::settings::apply_settings_snapshot(snapshot, Vec::new());
    }

    // userChoice 不应答 → 走超时分支（模拟用户一直不点）
    let harness =
        EngineHarness::start_ignoring(&["userChoice"], Capture::new(), |_| Some(json!({})));
    submit(&harness, "s1", "执行危险命令", "u-1");
    assert!(harness.wait_query_end());

    let canceled = harness
        .sink
        .events_of("userChoiceCanceled")
        .into_iter()
        .next()
        .expect("超时后应发一条 userChoiceCanceled");
    assert_eq!(canceled["reason"], "timedOut");

    // AC-17：按拒绝收敛，但本轮不终止——模型拿到 tool_result 并产出第二轮文本
    let result = harness.sink.event_of("toolResult").expect("toolResult");
    assert_eq!(result["status"], "error");
    assert!(
        result["output"].as_str().unwrap_or("").contains("超时"),
        "拒绝原因应点明是超时，实际: {}",
        result["output"]
    );
    assert_eq!(
        harness.sink.events_of("toolResult").len(),
        1,
        "一次提问只产生一张结果卡片"
    );

    crate::settings::reset_settings_snapshot();
}

#[test]
fn ask_user_question_is_denied_in_auto_mode() {
    // FR-007 / AC-14：auto（从不）下直接拒绝，不弹提问框；拒绝文案交回模型自行决策。
    let sandbox = Sandbox::new("engine-ask-auto-denied");
    let llm = FakeLlm::start(|index, _| {
        if index == 0 {
            openai_tool_sse(
                "call_1",
                "AskUserQuestion",
                r#"{"questions":[{"id":"q","question":"选哪个？","options":[{"label":"A"},{"label":"B"}]}]}"#,
            )
        } else {
            openai_text_sse(&["自行决定"])
        }
    });
    prepare(&sandbox, &llm.base_url, "auto");

    let harness = EngineHarness::start(|_request| Some(json!({})));
    submit(&harness, "s1", "问个问题", "u-1");
    assert!(harness.wait_query_end());

    assert!(
        harness.sink.requests_of("userChoice").is_empty(),
        "auto 模式不应弹提问框"
    );
    let result = harness.sink.event_of("toolResult").expect("toolResult");
    assert_eq!(result["status"], "error");
    assert!(
        result["output"]
            .as_str()
            .unwrap_or("")
            .contains("Auto mode"),
        "拒绝文案应提示模型自行决策: {}",
        result["output"]
    );
    assert_eq!(
        harness.sink.events_of("aiBegin").len(),
        2,
        "拒绝后仍回到 LLM 收尾"
    );
}

#[test]
fn ask_user_question_follows_the_agent_mode_at_call_time() {
    // L2 变更：询问模式不是轮次开始时的快照——查询进行中切到「从不」后，随后这次
    // AskUserQuestion 必须立刻按新值拒绝（不弹提问框），并回传自行决策提示
    // （docs/features/ask-user-question.md FR-007 / AC-14）。
    let sandbox = Sandbox::new("engine-agent-mode-at-call-time");
    let llm = FakeLlm::start(|index, _| match index {
        0 => openai_tool_sse(
            "call_bash",
            "Bash",
            r#"{"command":"touch marker.txt", "description": "test command"}"#,
        ),
        1 => openai_tool_sse(
            "call_ask",
            "AskUserQuestion",
            r#"{"questions":[{"id":"q","question":"选哪个？","options":[{"label":"A"},{"label":"B"}]}]}"#,
        ),
        _ => openai_text_sse(&["自行决定"]),
    });
    prepare(&sandbox, &llm.base_url, "manual");

    let slot: Arc<std::sync::Mutex<Option<Arc<Core>>>> = Arc::new(std::sync::Mutex::new(None));
    let responder_slot = Arc::clone(&slot);
    let harness = EngineHarness::start(move |request| match request["type"].as_str().unwrap() {
        "toolPermissionRequested" => Some(request["permResult"].clone()),
        "userChoice" => {
            // 用户在这轮查询进行中把询问模式切到「从不」：权限判定必须立刻读新值。
            if request["options"]["toolName"] == "Bash" {
                if let Some(core) = responder_slot.lock().unwrap().as_ref() {
                    core.on_session_config_changed(
                        "s1",
                        &json!({ "key": "agentMode", "value": "auto" }),
                    );
                }
                Some(json!({ "index": 0 }))
            } else {
                panic!("切到「从不」后不应再弹提问框");
            }
        }
        _ => Some(json!({})),
    });
    *slot.lock().unwrap() = Some(Arc::clone(&harness.core));

    submit(&harness, "s1", "跑一下", "u-1");
    assert!(harness.wait_query_end());

    // 提问框只弹过一次（Bash 的权限确认），AskUserQuestion 没有 userChoice
    let choices = harness.sink.requests_of("userChoice");
    assert_eq!(choices.len(), 1, "只有 Bash 的确认框：{choices:?}");
    assert_eq!(choices[0]["options"]["toolName"], "Bash");

    // 拒绝文案进 tool_result，模型据此自行决策；本轮继续回到 LLM
    let ask_result = harness
        .sink
        .events_of("toolResult")
        .into_iter()
        .find(|event| event["toolUseId"] == "call_ask")
        .expect("AskUserQuestion toolResult");
    assert_eq!(ask_result["status"], "error");
    assert!(
        ask_result["output"]
            .as_str()
            .unwrap_or("")
            .contains("Auto mode"),
        "拒绝文案应提示模型自行决策: {}",
        ask_result["output"]
    );
    // 权限载荷里的 agentMode 也是切换后的值（与判定同源）
    let ask_permission = harness
        .sink
        .requests_of("toolPermissionRequested")
        .into_iter()
        .find(|request| request["toolUseId"] == "call_ask")
        .expect("AskUserQuestion permission request");
    assert_eq!(ask_permission["agentMode"], "auto");
    assert_eq!(ask_permission["permResult"]["behavior"], "deny");
    assert_eq!(
        harness.sink.events_of("aiBegin").len(),
        3,
        "拒绝后仍回到 LLM 收尾"
    );
}

#[test]
fn user_cancel_of_ask_user_question_interrupts_the_round() {
    // L2 变更：用户点取消 / Esc 收起提问框 → AskUserQuestion 按中断收尾：
    // tool_result 的 is_canceled 为真、不再回 LLM，并上报 *User Interrupted*；
    // 不产出部分答案（修复前会以 {"answers":[]} 成功收尾并继续下一轮）。
    let sandbox = Sandbox::new("engine-user-cancel-question");
    let llm = FakeLlm::start(|index, _| {
        if index == 0 {
            openai_tool_sse(
                "call_1",
                "AskUserQuestion",
                r#"{"questions":[{"id":"q","question":"选哪个？","options":[{"label":"A"},{"label":"B"}]}]}"#,
            )
        } else {
            openai_text_sse(&["不该被调用"])
        }
    });
    prepare(&sandbox, &llm.base_url, "manual");

    // 宿主以 ok:false 拒答提问（webview 的取消按钮 / Esc 走同一条应答路径）
    let harness = EngineHarness::start(|request| match request["type"].as_str().unwrap() {
        "toolPermissionRequested" => Some(request["permResult"].clone()),
        "userChoice" => None,
        _ => Some(json!({})),
    });
    submit(&harness, "s1", "问个问题", "u-1");
    assert!(harness.wait_query_end());

    let result = harness.sink.event_of("toolResult").expect("toolResult");
    assert_eq!(result["status"], "error");
    assert_eq!(result["output"], "Command was interrupted");
    assert_eq!(
        harness.sink.events_of("aiBegin").len(),
        1,
        "取消后不应再发起 LLM 请求"
    );
    let interrupted = harness.sink.events_of("message").iter().any(|event| {
        event["data"]["role"] == "system" && event["data"]["content"] == "*User Interrupted*"
    });
    assert!(interrupted, "应当上报 *User Interrupted* 系统消息");

    // 落盘 tool_result：is_canceled=true，且没有任何「答案」形状
    let messages = crate::history::load_messages("s1", &sandbox.workspace.to_string_lossy());
    let block = messages
        .iter()
        .find_map(|message| {
            let content = message.get("message")?.get("content")?.as_array()?;
            content
                .iter()
                .find(|block| block.get("tool_use_id").and_then(Value::as_str) == Some("call_1"))
                .cloned()
        })
        .expect("应当落盘 tool_result");
    assert_eq!(block["type"], "tool_result");
    assert_eq!(block["is_canceled"], true);
    assert_eq!(block["exit_code"], -1);
    assert_eq!(block["content"], "Command was interrupted");
}
