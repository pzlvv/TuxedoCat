//! 完整轮次：工具调用的事件与落盘、图片读取、Web 工具开关、max_turns、权限拒绝
//!
//! 夹具（`prepare` / `submit` / `assistant_reply` 等）在 `engine_tests.rs`，这里只装用例。

use super::tests::*;
use super::*;
use crate::test_support::{
    anthropic_sse, minimal_png_bytes, openai_text_sse, openai_tool_sse, Capture, EngineHarness,
    FakeLlm, Sandbox,
};
use serde_json::json;
use std::sync::Arc;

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
        config::set_test_default_workspace(Some(sandbox.workspace.to_string_lossy().to_string()));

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
    config::set_test_default_workspace(Some(sandbox.workspace.to_string_lossy().to_string()));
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

/// 宿主能力位决定 Transfer / RemoteBash 是否进入会话工具清单与 `## Tool Details`
/// （specs/068 FR-006 / FR-007）：Electron 两工具都在；非 Electron 双向消失，
/// 其余内置工具不受影响。
#[test]
fn transfer_and_remote_bash_follow_host_capabilities() {
    let sandbox = Sandbox::new("engine-cross-workspace-tool-gates");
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
    config::set_test_default_workspace(Some(sandbox.workspace.to_string_lossy().to_string()));
    let system_prompt_of = |body: &Value| -> String {
        body["messages"]
            .as_array()
            .and_then(|messages| messages.iter().find(|message| message["role"] == "system"))
            .and_then(|message| message["content"].as_str())
            .unwrap_or_default()
            .to_string()
    };
    let harness = EngineHarness::allow_all();

    // Electron 形态（Sandbox 默认能力位全 true）：两工具进清单，详情段同步出现
    submit(&harness, "s1", "第一问", "u-1");
    assert!(harness.wait_query_end(), "第一轮未结束");
    {
        let bodies = bodies.lock().unwrap();
        assert!(!bodies.is_empty(), "应当发出 LLM 请求");
        let names = tool_names(&bodies[0]);
        assert!(
            names.contains(&"Transfer".to_string()) && names.contains(&"RemoteBash".to_string()),
            "Electron 工具清单：{names:?}"
        );
        let prompt = system_prompt_of(&bodies[0]);
        assert!(prompt.contains("### Transfer"), "提示词应含 Transfer 段");
        assert!(
            prompt.contains("### RemoteBash"),
            "提示词应含 RemoteBash 段"
        );
    }

    // 非 Electron（能力位 false）：两工具与两段一起消失，其余工具说明保留
    let current = config::host_environment().expect("host env");
    config::set_host_environment(config::HostEnvironment {
        cross_workspace_transfer: false,
        cross_workspace_remote_bash: false,
        ..current
    });
    harness.sink.clear();
    submit(&harness, "s1", "第二问", "u-2");
    assert!(harness.wait_query_end(), "第二轮未结束");
    {
        let bodies = bodies.lock().unwrap();
        assert_eq!(bodies.len(), 2, "切换后应发出第二轮请求");
        let names = tool_names(&bodies[1]);
        assert!(
            !names.contains(&"Transfer".to_string()),
            "非 Electron：{names:?}"
        );
        assert!(
            !names.contains(&"RemoteBash".to_string()),
            "非 Electron：{names:?}"
        );
        let prompt = system_prompt_of(&bodies[1]);
        assert!(
            !prompt.contains("### Transfer"),
            "非 Electron 提示词不应含 Transfer 段"
        );
        assert!(
            !prompt.contains("### RemoteBash"),
            "非 Electron 提示词不应含 RemoteBash 段"
        );
        assert!(
            prompt.contains("### Bash") && prompt.contains("### Agent"),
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
    config::set_test_default_workspace(Some(sandbox.workspace.to_string_lossy().to_string()));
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
    config::set_test_default_workspace(Some(sandbox.workspace.to_string_lossy().to_string()));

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
    config::set_test_default_workspace(Some(sandbox.workspace.to_string_lossy().to_string()));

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
