//! 会话状态与生命周期：创建 / 丢弃、运行时快照、子代理与 Spin 会话、abort、消费循环、加载与恢复
//!
//! 夹具（`prepare` / `submit` / `assistant_reply` 等）在 `engine_tests.rs`，这里只装用例。

use super::tests::*;
use super::*;
use crate::test_support::{openai_text_sse, openai_tool_sse, EngineHarness, FakeLlm, Sandbox};
use serde_json::json;
use std::sync::Arc;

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
fn project_of_prefers_state_then_metadata_then_session_workspace() {
    let sandbox = Sandbox::new("engine-project");
    let workspace = sandbox.workspace.to_string_lossy().to_string();
    let harness = EngineHarness::allow_all();

    // 都没有 → 报错
    assert!(harness.core.project_of("s1").is_err());

    // 会话工作目录登记
    config::set_session_workspace("s1", Some(workspace.clone()));
    assert_eq!(harness.core.project_of("s1").unwrap(), workspace);

    // meta.json 里的 project 优先于会话工作目录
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
fn host_environment_updates_are_recorded() {
    let sandbox = Sandbox::new("engine-env");
    let harness = EngineHarness::allow_all();

    harness.core.on_host_environment(config::HostEnvironment {
        extension_path: "D:/ext".to_string(),
        log_to_console: true,
        config_dir_name: sandbox.config_dir_name.clone(),
        cross_workspace_agent: true,
        cross_workspace_transfer: true,
        cross_workspace_remote_bash: true,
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
}

#[test]
fn emit_runtime_reports_idle_and_waiting_flags() {
    let sandbox = Sandbox::new("engine-runtime");
    let workspace = sandbox.workspace.to_string_lossy().to_string();
    config::set_test_default_workspace(Some(workspace));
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
    config::set_test_default_workspace(Some(workspace));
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
    config::set_test_default_workspace(Some(project.clone()));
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
    config::set_test_default_workspace(Some(project.clone()));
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
    config::set_test_default_workspace(Some(project.clone()));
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
    config::set_test_default_workspace(Some(project.clone()));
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
    config::set_test_default_workspace(Some(project.clone()));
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

/// 收尾守卫同样覆盖后台自动入口（`specs/defects/finished-subagent-revived-by-background-notice.md`
/// RT-1）：全部 `Reply` 已调用（`sub_agent_reply_called`）的子代理会话收到后台 Bash
/// 完成通知后，通知既不入队也不得把会话重新拉起——否则已发结束信号的跨工作区子代理
/// 会在发起方注销远程登记之后继续运行（`docs/features/user-message-pipeline.md` FR-008：
/// 收尾即对话已结束，队列不再投递）。
#[test]
fn finished_sub_agent_ignores_background_completion_notice() {
    let sandbox = Sandbox::new("engine-sub-finished-bg-notice");
    let project = sandbox.workspace.to_string_lossy().to_string();
    sandbox.write_llm_settings("http://127.0.0.1:9/fake", "risk");
    config::set_test_default_workspace(Some(project.clone()));
    let harness = EngineHarness::allow_all();
    history::create_conversation("sub1", &project, json!({ "sessionId": "sub1" })).unwrap();
    {
        let state = harness.core.session("sub1");
        let mut state = state.lock().unwrap();
        state.parent_session_id = Some("p1".to_string());
        state.sub_agent_reply_called = true;
    }
    harness.sink.clear();

    harness
        .core
        .enqueue_bash_notification("sub1", "Background task completed (exit code 0)");

    // 断言前先放锁：修复前失败时避免毒化 Mutex 让用例清理路径二次 panic
    let (has_agent_messages, running, message_count) = {
        let state = harness.core.session("sub1");
        let state = state.lock().unwrap();
        (
            !state.agent_messages.is_empty(),
            state.running,
            state.messages.len(),
        )
    };
    assert!(!has_agent_messages, "收尾后的子代理不得接收后台完成通知");
    assert!(!running, "收尾后的子代理不得被后台完成通知拉起消费循环");
    assert_eq!(message_count, 0, "被丢弃的通知不得进上下文");
    assert!(
        harness.core.is_session_idle("sub1"),
        "收尾后的子代理应保持空闲"
    );
    assert!(
        harness.sink.events_of("queryBegin").is_empty(),
        "不得由后台完成通知新起消费循环"
    );
}

/// 收尾守卫覆盖后台任务周期提醒（`specs/defects/finished-subagent-revived-by-background-notice.md`
/// RT-2）：驱动已收尾（`sub_agent_driver_done`）的子代理会话不得被
/// `deliver_background_reminder` 重新拉起——周期提醒与完成通知是同一类自动入口。
#[test]
fn finished_sub_agent_ignores_background_reminder() {
    let sandbox = Sandbox::new("engine-sub-finished-bg-reminder");
    let project = sandbox.workspace.to_string_lossy().to_string();
    sandbox.write_llm_settings("http://127.0.0.1:9/fake", "risk");
    config::set_test_default_workspace(Some(project.clone()));
    let harness = EngineHarness::allow_all();
    history::create_conversation("sub1", &project, json!({ "sessionId": "sub1" })).unwrap();
    {
        let state = harness.core.session("sub1");
        let mut state = state.lock().unwrap();
        state.parent_session_id = Some("p1".to_string());
        state.sub_agent_driver_done = true;
    }
    harness.sink.clear();

    harness
        .core
        .deliver_background_reminder("sub1", "Background task task_1 is still running.");

    // 断言前先放锁：修复前失败时避免毒化 Mutex 让用例清理路径二次 panic
    let (has_pending_reminder, running) = {
        let state = harness.core.session("sub1");
        let state = state.lock().unwrap();
        (state.pending_reminder.is_some(), state.running)
    };
    assert!(
        !has_pending_reminder,
        "收尾后的子代理不得写入后台任务周期提醒"
    );
    assert!(!running, "收尾后的子代理不得被周期提醒拉起消费循环");
    assert!(
        harness.core.is_session_idle("sub1"),
        "收尾后的子代理应保持空闲"
    );
    assert!(
        harness.sink.events_of("queryBegin").is_empty(),
        "不得由周期提醒新起消费循环"
    );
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
    config::set_test_default_workspace(Some(workspace.clone()));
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
    config::set_test_default_workspace(Some(workspace.clone()));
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
    config::set_test_default_workspace(Some(workspace.clone()));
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
    config::set_test_default_workspace(Some(workspace.clone()));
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
    config::set_test_default_workspace(Some(workspace.clone()));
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
    config::set_test_default_workspace(Some(workspace.clone()));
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
    config::set_test_default_workspace(Some(workspace.clone()));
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
    config::set_test_default_workspace(Some(workspace.clone()));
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
    config::set_test_default_workspace(Some(workspace.clone()));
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
    config::set_test_default_workspace(Some(workspace.clone()));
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
    config::set_test_default_workspace(Some(workspace.clone()));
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
    config::set_test_default_workspace(Some(workspace.clone()));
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
    config::set_test_default_workspace(Some(workspace));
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
