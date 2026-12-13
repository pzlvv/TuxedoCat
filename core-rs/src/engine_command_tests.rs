//! 命令与权限等待态：/skill 与内置命令注入、MCP 工具、waiting 快照、Explorer 角色工具集
//!
//! 夹具（`prepare` / `submit` / `assistant_reply` 等）在 `engine_tests.rs`，这里只装用例。

use super::tests::*;
use super::*;
use crate::test_support::{openai_text_sse, openai_tool_sse, EngineHarness, FakeLlm, Sandbox};
use serde_json::json;
use std::sync::Arc;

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
