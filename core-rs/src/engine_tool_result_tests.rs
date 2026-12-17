//! 工具结果与中止回填：中断标记、失败前缀、diff 元数据、双重编码入参、未知工具与入参校验
//!
//! 夹具（`prepare` / `submit` / `assistant_reply` 等）在 `engine_tests.rs`，这里只装用例。

use super::tests::*;
use super::*;
use crate::test_support::{openai_text_sse, openai_tool_sse, EngineHarness, FakeLlm, Sandbox};
use serde_json::json;
use std::sync::Arc;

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
    config::set_test_default_workspace(Some(sandbox.workspace.to_string_lossy().to_string()));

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
    // 权限层前置的读后失效守卫（docs/core/tool-read-guard.md 第 3 节）要求先读过，
    // 登记读取后才进入 diff 预览路径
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

/// 未读过的既有文件被 Edit：读后失效守卫在权限层前置拒绝
/// （docs/core/tool-read-guard.md 第 3 节）——`toolPermissionRequested` 的 deny
/// 结果不带 diff（宿主不打开 diff 窗口、webview 卡片无 diff）、不弹确认框，
/// 该次调用以工具错误收尾、磁盘不变。
#[test]
fn edit_without_prior_read_is_denied_before_the_diff_preview() {
    let sandbox = Sandbox::new("engine-edit-unread-denied");
    std::fs::write(sandbox.workspace.join("a.txt"), "alpha\nbeta\n").unwrap();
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

    let harness = EngineHarness::allow_all();
    submit(&harness, "s1", "改一下", "u-1");
    assert!(harness.wait_query_end());

    let requests = harness.sink.requests_of("toolPermissionRequested");
    assert_eq!(requests.len(), 1, "卡片仍要上架（失败卡）");
    let perm = &requests[0]["permResult"];
    assert_eq!(perm["behavior"], "deny", "{perm}");
    let message = perm["message"].as_str().unwrap_or("");
    assert!(
        message.starts_with("Please read the file before editing it: a.txt"),
        "got {message}"
    );
    assert!(
        perm.get("beforeContent").is_none() && perm.get("afterContent").is_none(),
        "deny 不得携带 diff：{perm}"
    );
    let display = &requests[0]["displayArgs"];
    assert!(
        display.get("beforeContent").is_none() && display.get("afterContent").is_none(),
        "displayArgs 不得携带 diff：{display}"
    );
    assert!(
        harness.sink.requests_of("userChoice").is_empty(),
        "前置拒绝不弹确认框"
    );

    let result = harness.sink.event_of("toolResult").expect("toolResult");
    assert_eq!(result["status"], "error");
    assert!(
        result["output"]
            .as_str()
            .unwrap_or("")
            .starts_with("Please read the file before editing it: a.txt"),
        "got {}",
        result["output"]
    );
    assert_eq!(
        std::fs::read_to_string(sandbox.workspace.join("a.txt")).unwrap(),
        "alpha\nbeta\n"
    );
}

/// auto 模式把 Edit 的 ask 自动放行为 allow，但 diff 字段必须保留
/// （否则「无授权流程」的用户看不到自动应用的改动）。
#[test]
fn auto_mode_edit_keeps_the_diff_in_the_allowed_permission_result() {
    let sandbox = Sandbox::new("engine-edit-auto-diff");
    std::fs::write(sandbox.workspace.join("a.txt"), "alpha\nbeta\n").unwrap();
    // 权限层前置的读后失效守卫（docs/core/tool-read-guard.md 第 3 节）要求先读过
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
    // 权限层前置的读后失效守卫（docs/core/tool-read-guard.md 第 3 节）要求先读过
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
    config::set_test_default_workspace(Some(workspace.clone()));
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
