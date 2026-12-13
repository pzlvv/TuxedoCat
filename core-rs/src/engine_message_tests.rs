//! LLM 消息组装：user / assistant 消息、tool_use 块、data URL、代码块语言收集
//!
//! 夹具（`prepare` / `submit` / `assistant_reply` 等）在 `engine_tests.rs`，这里只装用例。

use super::tests::*;
use super::*;
use crate::test_support::{openai_text_sse, EngineHarness, FakeLlm, Sandbox};
use serde_json::json;
use std::sync::Arc;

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
