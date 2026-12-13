//! 并发批次与子代理：并发安全工具的合批、Agent 派发与并发上限、继承与提醒
//!
//! 夹具（`prepare` / `submit` / `assistant_reply` 等）在 `engine_tests.rs`，这里只装用例。

use super::tests::*;
use super::*;
use crate::test_support::{openai_text_sse, openai_tool_sse, EngineHarness, FakeLlm, Sandbox};
use serde_json::json;
use std::sync::Arc;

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
