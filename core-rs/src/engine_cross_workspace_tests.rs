//! 跨工作区与存储归属：远程子代理派发 / 回复 / 中止、Transfer 钩子、会话存储与叠加视图
//!
//! 夹具（`prepare` / `submit` / `assistant_reply` 等）在 `engine_tests.rs`，这里只装用例。

use super::tests::*;
use super::*;
use crate::test_support::{
    openai_text_sse, openai_tool_sse, Capture, EngineHarness, FakeLlm, Sandbox,
};
use serde_json::json;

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

/// 已收尾的跨工作区对话不再被发起方追加消息重新拉起
/// （`specs/defects/finished-subagent-revived-by-background-notice.md` RT-3）：
/// 追加消息沿用自动消息入队路径（`deliver_agent_reply` → `enqueue_agent_message`），
/// 收尾守卫必须一并拦住——否则目标工作区 Core 会把已收尾的跨工作区对话重新置运行态，
/// 而发起方按结束事件已注销远程登记（主对话停在 idle）。
#[test]
fn finished_cross_workspace_subagent_discards_append_message() {
    let sandbox = Sandbox::new("engine-cross-workspace-append-finished");
    let project = sandbox.workspace.to_string_lossy().to_string();
    sandbox.write_llm_settings("http://127.0.0.1:9/fake", "risk");
    crate::subagent::reset_for_test();
    let harness = EngineHarness::allow_all();
    {
        let state = harness.core.session("sub_cross_done");
        let mut state = state.lock().unwrap();
        state.creator = SessionCreator::Agent {
            workspace_id: Some("HOST:/a".to_string()),
            session_id: "origin-1".to_string(),
        };
        state.project = Some(project);
        state.sub_agent_reply_called = true;
    }
    harness.sink.clear();

    harness
        .core
        .on_agent_reply_received("sub_cross_done", "origin-1", "收尾后再追加一件事");

    // 断言前先放锁：修复前失败时避免毒化 Mutex 让用例清理路径二次 panic
    let (has_agent_messages, running, message_count) = {
        let state = harness.core.session("sub_cross_done");
        let state = state.lock().unwrap();
        (
            !state.agent_messages.is_empty(),
            state.running,
            state.messages.len(),
        )
    };
    assert!(
        !has_agent_messages,
        "已收尾的跨工作区对话不得接收发起方追加消息"
    );
    assert!(!running, "已收尾的跨工作区对话不得被追加消息拉起消费循环");
    assert_eq!(message_count, 0, "被丢弃的追加消息不得进上下文");
    assert!(
        harness.core.is_session_idle("sub_cross_done"),
        "已收尾的跨工作区对话应保持空闲"
    );
    assert!(
        harness.sink.events_of("queryBegin").is_empty(),
        "不得由追加消息新起消费循环"
    );
    crate::subagent::reset_for_test();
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
            tool_use_id: None,
            cwd: "D:/repo/a".to_string(),
            on_progress: None,
            cancel: None,
            pause: None,
            user_choice: None,
            background: None,
            subagent: Some(harness.core.subagent_hooks()),
            transfer: None,
            remote_bash: None,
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
    config::set_test_default_workspace(Some(project.clone()));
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
            tool_use_id: None,
            cwd: project,
            on_progress: None,
            cancel: None,
            pause: None,
            user_choice: None,
            background: None,
            subagent: Some(harness.core.subagent_hooks()),
            transfer: None,
            remote_bash: None,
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

/// RemoteBash 钩子（specs/068 FR-002 / FR-004）：请求载荷必选成员、结果解析、宿主错误
/// 透传，以及等待期间取消时发出取消事件并按中断结果收敛。
#[test]
fn remote_bash_hook_roundtrip_and_cancel() {
    let sandbox = Sandbox::new("engine-remote-bash-hook");
    sandbox.write_llm_settings("http://127.0.0.1:9/fake", "risk");
    let harness =
        EngineHarness::start(
            |request| match request.get("type").and_then(Value::as_str) {
                Some("crossWorkspaceRemoteBashRequested") => Some(json!({
                    "output": "hello\n",
                    "exitCode": 0,
                    "canceled": false,
                })),
                Some("toolPermissionRequested") => Some(json!({ "behavior": "ask" })),
                Some("userChoice") => Some(json!({ "index": 0 })),
                _ => Some(json!({})),
            },
        );
    let hook = harness.core.remote_bash_hook();
    let result = hook(
        tools::RemoteBashRequest {
            session_id: "s-rb".to_string(),
            execution_id: "exec-1".to_string(),
            target_workspace_id: "HOST:/b".to_string(),
            command: "echo hi".to_string(),
            description: "echo hi".to_string(),
            cwd: Some("sub".to_string()),
            detach: true,
            timeout_ms: 0,
        },
        tools::RemoteBashControl {
            cancel: Some(std::sync::Arc::new(std::sync::atomic::AtomicBool::new(
                false,
            ))),
            manual_background: None,
        },
    )
    .expect("remote bash result");
    let tools::RemoteBashOutcome::Completed(result) = result else {
        panic!("expected completed outcome");
    };
    assert_eq!(result.output, "hello\n");
    assert_eq!(result.exit_code, 0);
    assert!(!result.canceled);

    let request = harness
        .sink
        .requests_of("crossWorkspaceRemoteBashRequested")
        .pop()
        .expect("remote bash request recorded");
    assert_eq!(request["sessionId"], json!("s-rb"));
    assert_eq!(request["executionId"], json!("exec-1"));
    assert_eq!(request["targetWorkspaceId"], json!("HOST:/b"));
    assert_eq!(request["command"], json!("echo hi"));
    assert_eq!(request["cwd"], json!("sub"));
    assert_eq!(request["detach"], json!(true));

    // 宿主业务错误原样变成 Err
    let error_harness =
        EngineHarness::start(
            |request| match request.get("type").and_then(Value::as_str) {
                Some("crossWorkspaceRemoteBashRequested") => {
                    Some(json!({ "error": "target workspace is not open: HOST:/x" }))
                }
                Some("toolPermissionRequested") => Some(json!({ "behavior": "ask" })),
                Some("userChoice") => Some(json!({ "index": 0 })),
                _ => Some(json!({})),
            },
        );
    let error = error_harness.core.remote_bash_hook()(
        tools::RemoteBashRequest {
            session_id: "s-rb".to_string(),
            execution_id: "exec-2".to_string(),
            target_workspace_id: "HOST:/x".to_string(),
            command: "echo hi".to_string(),
            description: "echo hi".to_string(),
            cwd: None,
            detach: false,
            timeout_ms: 0,
        },
        tools::RemoteBashControl {
            cancel: Some(std::sync::Arc::new(std::sync::atomic::AtomicBool::new(
                false,
            ))),
            manual_background: None,
        },
    )
    .expect_err("宿主错误应透传为 Err");
    assert_eq!(error, "target workspace is not open: HOST:/x");

    // 等待期间取消：宿主不应答（ignored），等待方按取消标记提前返回并发取消事件
    let silent = EngineHarness::start_ignoring(
        &["crossWorkspaceRemoteBashRequested"],
        crate::test_support::Capture::new(),
        |_request| Some(json!({})),
    );
    let cancel_flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let setter = std::sync::Arc::clone(&cancel_flag);
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(120));
        setter.store(true, std::sync::atomic::Ordering::Relaxed);
    });
    let canceled = silent.core.remote_bash_hook()(
        tools::RemoteBashRequest {
            session_id: "s-rb-cancel".to_string(),
            execution_id: "exec-cancel".to_string(),
            target_workspace_id: "HOST:/b".to_string(),
            command: "sleep 30".to_string(),
            description: "sleep 30".to_string(),
            cwd: None,
            detach: false,
            timeout_ms: 0,
        },
        tools::RemoteBashControl {
            cancel: Some(cancel_flag),
            manual_background: None,
        },
    )
    .expect("取消按中断结果收敛");
    let tools::RemoteBashOutcome::Completed(canceled) = canceled else {
        panic!("expected interrupted completed outcome");
    };
    assert!(canceled.canceled);
    assert_eq!(canceled.exit_code, 130);
    assert!(canceled.output.contains("Command was interrupted"));
    let cancel_event = silent
        .sink
        .event_of("crossWorkspaceRemoteBashCancelRequested")
        .expect("取消事件");
    assert_eq!(cancel_event["sessionId"], json!("s-rb-cancel"));
    assert_eq!(cancel_event["targetWorkspaceId"], json!("HOST:/b"));
    assert_eq!(cancel_event["executionId"], json!("exec-cancel"));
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

// ==================== RemoteBash 自动 / 手动转后台（specs/069） ====================

fn wait_until(mut predicate: impl FnMut() -> bool, timeout_ms: u64) -> bool {
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
    loop {
        if predicate() {
            return true;
        }
        if std::time::Instant::now() >= deadline {
            return predicate();
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

fn remote_bash_test_request(
    session_id: &str,
    execution_id: &str,
    command: &str,
    timeout_ms: u64,
) -> tools::RemoteBashRequest {
    tools::RemoteBashRequest {
        session_id: session_id.to_string(),
        execution_id: execution_id.to_string(),
        target_workspace_id: "HOST:/b".to_string(),
        command: command.to_string(),
        description: "Remote task".to_string(),
        cwd: None,
        detach: false,
        timeout_ms,
    }
}

fn ignored_remote_bash_request(harness: &EngineHarness) -> Option<(u64, Value)> {
    harness
        .ignored_requests
        .lock()
        .unwrap()
        .iter()
        .find(|(_, request)| {
            request.get("type").and_then(Value::as_str) == Some("crossWorkspaceRemoteBashRequested")
        })
        .cloned()
}

#[test]
fn remote_bash_hook_auto_backgrounds_on_deadline_and_notifies_on_completion() {
    let _sandbox = Sandbox::new("engine-remote-bash-auto-bg");
    let harness = EngineHarness::start_ignoring(
        &["crossWorkspaceRemoteBashRequested"],
        Capture::new(),
        |_request| Some(json!({})),
    );
    let session_id = "s-rb-auto-bg";
    let state = harness.core.session(session_id);
    state.lock().unwrap().running = true;

    let outcome = harness.core.remote_bash_hook()(
        remote_bash_test_request(session_id, "exec-auto-bg", "echo late", 120),
        tools::RemoteBashControl {
            cancel: Some(std::sync::Arc::new(std::sync::atomic::AtomicBool::new(
                false,
            ))),
            manual_background: None,
        },
    )
    .expect("deadline should convert to background");
    let tools::RemoteBashOutcome::Backgrounded(background) = outcome else {
        panic!("expected backgrounded outcome");
    };
    assert!(background.task_id.starts_with("bg-auto-"));
    assert!(!background.manual);
    assert!(background.elapsed_ms >= 100);
    assert_eq!(background.target_workspace_id, "HOST:/b");
    assert!(std::path::Path::new(&background.output_path).exists());
    let running = crate::bash_task::running_tasks_for_session(session_id);
    assert_eq!(running.len(), 1);
    assert_eq!(running[0].task_id, background.task_id);
    assert_eq!(running[0].target_workspace_id.as_deref(), Some("HOST:/b"));
    assert!(state.lock().unwrap().background);

    assert!(wait_until(
        || ignored_remote_bash_request(&harness).is_some(),
        2_000
    ));
    let (request_id, request) = ignored_remote_bash_request(&harness).unwrap();
    assert_eq!(request["targetWorkspaceId"], json!("HOST:/b"));
    harness.bus.lock().unwrap().handle_response(
        request_id,
        true,
        json!({ "output": "late output", "exitCode": 0, "canceled": false }),
        None,
    );

    assert!(wait_until(
        || crate::bash_task::running_count_for_session(session_id) == 0,
        2_000
    ));
    assert!(wait_until(
        || state
            .lock()
            .unwrap()
            .agent_messages
            .iter()
            .any(|message| message.content.contains("Background task completed")),
        2_000
    ));
    let notification = state
        .lock()
        .unwrap()
        .agent_messages
        .iter()
        .find(|message| message.content.contains("Background task completed"))
        .cloned()
        .unwrap()
        .content;
    assert!(notification.contains(&format!("Task: {}", background.task_id)));
    assert!(notification.contains("Workspace: HOST:/b"));
    assert!(notification.contains("late output"));
    assert_eq!(
        std::fs::read_to_string(&background.output_path).unwrap(),
        "late output"
    );
    assert!(!state.lock().unwrap().background);
    state.lock().unwrap().running = false;
    crate::bash_task::abort_tasks_for_session(session_id);
}

#[test]
fn remote_bash_hook_manual_flag_backgrounds_with_manual_marker() {
    let _sandbox = Sandbox::new("engine-remote-bash-manual-bg");
    let harness = EngineHarness::start_ignoring(
        &["crossWorkspaceRemoteBashRequested"],
        Capture::new(),
        |_request| Some(json!({})),
    );
    let session_id = "s-rb-manual-bg";
    let state = harness.core.session(session_id);
    state.lock().unwrap().running = true;

    let manual = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let setter = std::sync::Arc::clone(&manual);
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(120));
        setter.store(true, std::sync::atomic::Ordering::Relaxed);
    });
    let outcome = harness.core.remote_bash_hook()(
        remote_bash_test_request(session_id, "exec-manual-bg", "sleep 30", 0),
        tools::RemoteBashControl {
            cancel: Some(std::sync::Arc::new(std::sync::atomic::AtomicBool::new(
                false,
            ))),
            manual_background: Some(manual),
        },
    )
    .expect("manual flag should convert to background");
    let tools::RemoteBashOutcome::Backgrounded(background) = outcome else {
        panic!("expected backgrounded outcome");
    };
    assert!(background.manual);
    assert!(background.task_id.starts_with("bg-auto-"));
    assert_eq!(crate::bash_task::running_count_for_session(session_id), 1);

    harness.core.abort_background_tasks(session_id);
    assert_eq!(crate::bash_task::running_count_for_session(session_id), 0);
    assert!(!state.lock().unwrap().background);
    assert!(wait_until(
        || harness
            .sink
            .event_of("crossWorkspaceRemoteBashCancelRequested")
            .is_some(),
        2_000
    ));
    state.lock().unwrap().running = false;
}

#[test]
fn remote_bash_hook_notification_driven_backgrounds_sleep_immediately() {
    let _sandbox = Sandbox::new("engine-remote-bash-notify-bg");
    let harness = EngineHarness::start_ignoring(
        &["crossWorkspaceRemoteBashRequested"],
        Capture::new(),
        |_request| Some(json!({})),
    );
    let session_id = "s-rb-notify-bg";
    let state = harness.core.session(session_id);
    state.lock().unwrap().running = true;

    let hook = harness.core.remote_bash_hook();
    let worker = std::thread::spawn(move || {
        hook(
            remote_bash_test_request(session_id, "exec-notify-bg", "sleep 30", 0),
            tools::RemoteBashControl {
                cancel: Some(std::sync::Arc::new(std::sync::atomic::AtomicBool::new(
                    false,
                ))),
                manual_background: None,
            },
        )
    });
    assert!(wait_until(
        || ignored_remote_bash_request(&harness).is_some(),
        2_000
    ));
    std::thread::sleep(std::time::Duration::from_millis(50));

    crate::bash_task::register_remote_task(
        "bg-trigger-notify",
        "Trigger",
        "echo trigger",
        session_id,
        "HOST:/x",
        std::sync::Arc::new(|| {}),
        None,
    )
    .expect("register trigger task");
    assert!(crate::bash_task::finish_remote_task(
        "bg-trigger-notify",
        0,
        "ok",
        None,
        None,
    ));

    let outcome = worker
        .join()
        .unwrap()
        .expect("notification should convert sleep to background");
    let tools::RemoteBashOutcome::Backgrounded(background) = outcome else {
        panic!("expected backgrounded outcome");
    };
    assert!(!background.manual);
    assert_eq!(background.target_workspace_id, "HOST:/b");
    harness.core.abort_background_tasks(session_id);
    state.lock().unwrap().running = false;
}

#[test]
fn remote_bash_background_abort_emits_cancel_and_suppresses_late_notification() {
    let _sandbox = Sandbox::new("engine-remote-bash-abort-bg");
    let harness = EngineHarness::start_ignoring(
        &["crossWorkspaceRemoteBashRequested"],
        Capture::new(),
        |_request| Some(json!({})),
    );
    let session_id = "s-rb-abort-bg";
    let state = harness.core.session(session_id);
    state.lock().unwrap().running = true;

    let outcome = harness.core.remote_bash_hook()(
        remote_bash_test_request(session_id, "exec-abort-bg", "echo late", 100),
        tools::RemoteBashControl {
            cancel: Some(std::sync::Arc::new(std::sync::atomic::AtomicBool::new(
                false,
            ))),
            manual_background: None,
        },
    )
    .expect("deadline should convert to background");
    assert!(matches!(outcome, tools::RemoteBashOutcome::Backgrounded(_)));
    assert!(wait_until(
        || ignored_remote_bash_request(&harness).is_some(),
        2_000
    ));
    let (request_id, _) = ignored_remote_bash_request(&harness).unwrap();

    harness.core.abort_background_tasks(session_id);
    assert_eq!(crate::bash_task::running_count_for_session(session_id), 0);
    assert!(!state.lock().unwrap().background);
    assert!(wait_until(
        || harness
            .sink
            .event_of("crossWorkspaceRemoteBashCancelRequested")
            .is_some(),
        2_000
    ));
    let event = harness
        .sink
        .event_of("crossWorkspaceRemoteBashCancelRequested")
        .unwrap();
    assert_eq!(event["sessionId"], json!(session_id));
    assert_eq!(event["targetWorkspaceId"], json!("HOST:/b"));
    assert_eq!(event["executionId"], json!("exec-abort-bg"));

    harness.bus.lock().unwrap().handle_response(
        request_id,
        true,
        json!({ "output": "too late", "exitCode": 0, "canceled": false }),
        None,
    );
    std::thread::sleep(std::time::Duration::from_millis(120));
    assert!(state
        .lock()
        .unwrap()
        .agent_messages
        .iter()
        .all(|message| !message.content.contains("Background task completed")));
    state.lock().unwrap().running = false;
}

#[test]
fn remote_bash_background_failure_notifies_target_error() {
    let _sandbox = Sandbox::new("engine-remote-bash-failure");
    let harness = EngineHarness::start_ignoring(
        &["crossWorkspaceRemoteBashRequested"],
        Capture::new(),
        |_request| Some(json!({})),
    );
    let session_id = "s-rb-failure";
    let state = harness.core.session(session_id);
    state.lock().unwrap().running = true;

    let outcome = harness.core.remote_bash_hook()(
        remote_bash_test_request(session_id, "exec-failure", "echo late", 100),
        tools::RemoteBashControl {
            cancel: Some(std::sync::Arc::new(std::sync::atomic::AtomicBool::new(
                false,
            ))),
            manual_background: None,
        },
    )
    .expect("deadline should convert to background");
    assert!(matches!(outcome, tools::RemoteBashOutcome::Backgrounded(_)));
    assert!(wait_until(
        || ignored_remote_bash_request(&harness).is_some(),
        2_000
    ));
    let (request_id, _) = ignored_remote_bash_request(&harness).unwrap();
    harness.bus.lock().unwrap().handle_response(
        request_id,
        false,
        Value::Null,
        Some("target workspace closed".to_string()),
    );

    assert!(wait_until(
        || state
            .lock()
            .unwrap()
            .agent_messages
            .iter()
            .any(|message| message.content.contains("Background task completed")),
        2_000
    ));
    let notification = state
        .lock()
        .unwrap()
        .agent_messages
        .iter()
        .find(|message| message.content.contains("Background task completed"))
        .cloned()
        .unwrap()
        .content;
    assert!(
        notification.contains("Workspace: HOST:/b"),
        "{notification}"
    );
    assert!(
        notification.contains("Error: target workspace closed"),
        "{notification}"
    );
    assert_eq!(crate::bash_task::running_count_for_session(session_id), 0);
    assert!(!state.lock().unwrap().background);
    state.lock().unwrap().running = false;
}

#[test]
fn remote_bash_background_periodic_reminder_names_target_without_pid_or_output() {
    let _sandbox = Sandbox::new("engine-remote-bash-reminder");
    let harness = EngineHarness::allow_all();
    let session_id = "s-rb-reminder";
    let state = harness.core.session(session_id);
    crate::bash_task::register_remote_task(
        "bg-auto-reminder",
        "Remote sleep",
        "sleep 600",
        session_id,
        "HOST:/b",
        std::sync::Arc::new(|| {}),
        Some(harness.core.background_hooks()),
    )
    .expect("register remote task");
    let start_time = crate::bash_task::running_tasks_for_session(session_id)[0].start_time;

    harness
        .core
        .tick_background_reminders(start_time + 5 * 60_000);
    harness
        .core
        .tick_background_reminders(start_time + 10 * 60_000);

    let pending = state
        .lock()
        .unwrap()
        .pending_reminder
        .clone()
        .expect("周期提醒应投递");
    assert!(pending.contains("bg-auto-reminder"), "{pending}");
    assert!(pending.contains("in workspace HOST:/b"), "{pending}");
    assert!(pending.contains("Next reminder in"), "{pending}");
    assert!(!pending.contains("pid"), "{pending}");
    assert!(!pending.contains("kill"), "{pending}");
    assert!(!pending.contains("Current output"), "{pending}");
    state.lock().unwrap().running = false;
    harness.core.abort_background_tasks(session_id);
}

#[test]
fn remote_bash_hook_detach_true_still_auto_backgrounds_on_deadline() {
    let _sandbox = Sandbox::new("engine-remote-bash-detach-bg");
    let harness = EngineHarness::start_ignoring(
        &["crossWorkspaceRemoteBashRequested"],
        Capture::new(),
        |_request| Some(json!({})),
    );
    let session_id = "s-rb-detach-bg";
    let state = harness.core.session(session_id);
    state.lock().unwrap().running = true;
    let mut request = remote_bash_test_request(session_id, "exec-detach-bg", "nohup sleep 30", 100);
    request.detach = true;
    let outcome = harness.core.remote_bash_hook()(
        request,
        tools::RemoteBashControl {
            cancel: Some(std::sync::Arc::new(std::sync::atomic::AtomicBool::new(
                false,
            ))),
            manual_background: None,
        },
    )
    .expect("detach=true should not exempt deadline auto-background");
    assert!(matches!(outcome, tools::RemoteBashOutcome::Backgrounded(_)));
    assert_eq!(crate::bash_task::running_count_for_session(session_id), 1);
    harness.core.abort_background_tasks(session_id);
    state.lock().unwrap().running = false;
}

#[test]
fn remote_bash_hook_conversion_failure_cancels_target_and_errors() {
    let _sandbox = Sandbox::new("engine-remote-bash-convert-fail");
    let harness = EngineHarness::start_ignoring(
        &["crossWorkspaceRemoteBashRequested"],
        Capture::new(),
        |_request| Some(json!({})),
    );
    // 非法 sessionId 会让 task_output_path 拒绝落路径 → 转换失败分支
    let error = harness.core.remote_bash_hook()(
        remote_bash_test_request("../escape", "exec-convert-fail", "echo late", 100),
        tools::RemoteBashControl {
            cancel: Some(std::sync::Arc::new(std::sync::atomic::AtomicBool::new(
                false,
            ))),
            manual_background: None,
        },
    )
    .expect_err("conversion failure should return tool error");
    assert!(
        error.contains("background conversion failed"),
        "unexpected error: {error}"
    );
    assert!(wait_until(
        || ignored_remote_bash_request(&harness).is_some(),
        2_000
    ));
    assert!(wait_until(
        || harness
            .sink
            .event_of("crossWorkspaceRemoteBashCancelRequested")
            .is_some(),
        2_000
    ));
    let event = harness
        .sink
        .event_of("crossWorkspaceRemoteBashCancelRequested")
        .unwrap();
    assert_eq!(event["executionId"], json!("exec-convert-fail"));
    assert_eq!(crate::bash_task::running_count_for_session("../escape"), 0);
}
