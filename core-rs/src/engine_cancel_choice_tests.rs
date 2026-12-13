//! 取消通知与用户选择：子代理取消上报、选择超时、询问模式的权限裁决
//!
//! 夹具（`prepare` / `submit` / `assistant_reply` 等）在 `engine_tests.rs`，这里只装用例。

use super::tests::*;
use super::*;
use crate::test_support::{
    openai_text_sse, openai_tool_sse, Capture, EngineHarness, FakeLlm, Sandbox,
};
use serde_json::json;
use std::sync::Arc;

/// RT-1：本地子代理被 abort 后向创建者回报取消（创建者忙碌 → 进自动消息队列，只投一次）。
#[test]
fn aborted_sub_agent_reports_cancel_notice_to_its_creator() {
    let sandbox = Sandbox::new("engine-sub-agent-cancel-notice");
    crate::subagent::reset_for_test();
    let project = sandbox.workspace.to_string_lossy().to_string();
    config::set_test_default_workspace(Some(project.clone()));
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
    config::set_test_default_workspace(Some(project.clone()));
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
    config::set_test_default_workspace(Some(project.clone()));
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
    config::set_test_default_workspace(Some(project.clone()));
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
    config::set_test_default_workspace(Some(project.clone()));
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
