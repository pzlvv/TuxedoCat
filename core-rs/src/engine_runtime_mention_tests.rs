//! 运行时快照细节与 @ 提及：后台任务顺序、子代理描述与起始时刻、提及解析与 reminder
//!
//! 夹具（`prepare` / `submit` / `assistant_reply` 等）在 `engine_tests.rs`，这里只装用例。

use super::tests::*;
use super::*;
use crate::test_support::{openai_text_sse, openai_tool_sse, EngineHarness, FakeLlm, Sandbox};
use serde_json::json;
use std::sync::Arc;

/// 快照携带运行中后台任务清单：按注册序逐项含 `taskId` / `description` / `command`
/// （specs/019 FR-001 AC-7），会话中止后清单收敛为空。
#[test]
fn runtime_snapshot_lists_background_tasks_in_registration_order() {
    let sandbox = Sandbox::new("engine-runtime-bg-tasks");
    config::set_test_default_workspace(Some(sandbox.workspace.to_string_lossy().to_string()));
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
    config::set_test_default_workspace(Some(sandbox.workspace.to_string_lossy().to_string()));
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
    config::set_test_default_workspace(Some(sandbox.workspace.to_string_lossy().to_string()));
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
    config::set_test_default_workspace(Some(sandbox.workspace.to_string_lossy().to_string()));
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
    config::set_test_default_workspace(Some(sandbox.workspace.to_string_lossy().to_string()));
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
    config::set_test_default_workspace(Some(sandbox.workspace.to_string_lossy().to_string()));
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
        cross_workspace_remote_bash: false,
    });
    assert!(
        classify_injection(text, "").mention_reminder.is_none(),
        "宿主不支持跨工作区代理时不算 reminder"
    );
}

/// reminder 文案点名目标身份与 `Agent` / `RemoteBash`；只提示自主决定，不强制代理。
#[test]
fn mention_reminder_names_target_and_agent_tool() {
    let text = build_mention_reminder("HOST:/b", true);
    assert!(text.starts_with("<Reminder>"));
    assert!(text.contains("target=\"HOST:/b\""));
    assert!(text.contains("Agent tool"));
    assert!(
        text.contains("RemoteBash tool"),
        "支持 RemoteBash 时应补充其描述"
    );
    assert!(
        text.contains("run a shell command in that workspace and get its output"),
        "reminder 应说明 RemoteBash 的能力：{text}"
    );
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

    // 仅 Agent 能力时保持降级形态：不点名不存在的 RemoteBash
    let agent_only = build_mention_reminder("HOST:/b", false);
    assert!(agent_only.contains("Agent tool"));
    assert!(
        !agent_only.contains("RemoteBash"),
        "无 RemoteBash 能力时不得提及它"
    );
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
