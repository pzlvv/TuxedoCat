//! 压缩的引擎级端到端用例（假 LLM）：手动 / 自动触发、延后执行、并发保护、
//! 运行时状态上报。纯函数对等由 `compact_tests.rs` 覆盖。

use super::*;
use crate::test_support::{openai_text_sse, openai_tool_sse, EngineHarness, FakeLlm, Sandbox};
use std::path::Path;

/// 让 `resolve_provider` 指向假 LLM，并登记活动工作目录
fn prepare(sandbox: &Sandbox, base_url: &str, agent_mode: &str) {
    sandbox.write_llm_settings(base_url, agent_mode);
    config::set_test_default_workspace(Some(sandbox.workspace.to_string_lossy().to_string()));
    // 会话工作目录也显式登记：`project_of` 先查会话表，避免落到全局活动工作目录
    config::set_session_workspace("s1", Some(sandbox.workspace.to_string_lossy().to_string()));
}

fn submit(harness: &EngineHarness, session_id: &str, content: &str, uuid: &str) {
    harness.core.on_user_message(&json!({
        "sessionId": session_id,
        "content": content,
        "uuid": uuid,
        "workspacePath": null,
    }));
}

/// 预置 `count` 条用户消息：整文件写入 + 直接装进内存。
///
/// 不依赖 `ensure_loaded` 的「按 `project_of` 解析目录再读盘」路径——那会让
/// 「会话工作目录」这个全局状态参与判定，测试之间容易互相干扰。
fn seed_messages(harness: &EngineHarness, session_id: &str, project: &str, count: usize) {
    config::set_session_workspace(session_id, Some(project.to_string()));
    let messages: Vec<Value> = (0..count)
        .map(|index| {
            json!({
                "type": "user",
                "message": { "role": "user", "content": format!("消息 {index}") },
                "uuid": format!("u-{index}"),
                "timestamp": index as u64,
            })
        })
        .collect();
    crate::history::replace_messages(session_id, project, &messages).unwrap();
    let state = harness.core.session(session_id);
    let mut state = state.lock().unwrap();
    state.project = Some(project.to_string());
    state.messages = messages.clone();
    state.persisted_count = messages.len();
    state.last_uuid = messages
        .last()
        .and_then(|message| message.get("uuid"))
        .and_then(Value::as_str)
        .map(str::to_string);
}

/// 在当前会话末尾追加 `count` 条用户消息（从 `start` 开始编号），并落盘。
fn append_messages(
    harness: &EngineHarness,
    session_id: &str,
    project: &str,
    start: usize,
    count: usize,
) {
    let state = harness.core.session(session_id);
    let messages = {
        let mut state = state.lock().unwrap();
        for index in start..start + count {
            state.messages.push(json!({
                "type": "user",
                "message": { "role": "user", "content": format!("消息 {index}") },
                "uuid": format!("u-{index}"),
                "timestamp": index as u64,
            }));
        }
        state.persisted_count = state.messages.len();
        let last_uuid = state
            .messages
            .last()
            .and_then(|message| message.get("uuid"))
            .and_then(Value::as_str)
            .map(str::to_string);
        state.last_uuid = last_uuid;
        state.messages.clone()
    };
    crate::history::replace_messages(session_id, project, &messages).unwrap();
}

/// 手动压缩：`compactBegin` / `compactEnd` / `messagesReplaced`，jsonl 被整文件重写，
/// 归档写出被摘要掉的部分，`meta.json` 标记 `isCompacted`。
#[test]
fn manual_compact_rewrites_the_conversation_and_archives_the_rest() {
    let sandbox = Sandbox::new("engine-compact-manual");
    crate::compact::reset_for_test();
    let llm = FakeLlm::fixed(openai_text_sse(&["## 对话摘要\n\n摘要正文"]));
    prepare(&sandbox, &llm.base_url, "auto");
    let harness = EngineHarness::allow_all();

    let project = sandbox.workspace.to_string_lossy().to_string();
    seed_messages(&harness, "s1", &project, 40);

    harness.core.request_compact("s1");

    // 事件：compactBegin → compactEnd(complete) → messagesReplaced
    let begins = harness.sink.events_of("compactBegin");
    assert_eq!(
        begins.len(),
        1,
        "事件: {:?} / log: {:?}",
        harness.sink.event_types(),
        harness.sink.events_of("log")
    );
    assert_eq!(begins[0]["sessionId"], "s1");
    let ends = harness.sink.events_of("compactEnd");
    assert_eq!(ends.len(), 1);
    assert_eq!(ends[0]["result"]["status"], "complete");

    let replaced = harness.sink.events_of("messagesReplaced");
    assert_eq!(replaced.len(), 1, "事件: {:?}", harness.sink.event_types());
    let replaced_messages = replaced[0]["messages"].as_array().unwrap();
    // 边界标记不进重放；摘要 + 12 条保留区（默认高档：40 条保留 12）= 13 条
    assert_eq!(replaced_messages.len(), 13);
    assert_eq!(replaced_messages[0]["isCompactSummary"], json!(true));
    assert_eq!(replaced_messages[1]["content"], json!("消息 28"));

    // jsonl：边界 + 摘要 + 12 条保留区 = 14 条
    let messages = crate::history::load_messages("s1", &project);
    assert_eq!(messages.len(), 14, "jsonl 应当被整文件重写");
    assert_eq!(messages[0]["type"], "system");
    assert_eq!(messages[0]["subtype"], "compact_boundary");
    assert_eq!(messages[0]["compactMetadata"]["trigger"], "manual");
    assert!(messages[0]["content"]
        .as_str()
        .unwrap()
        .starts_with("[Manual compaction boundary] "));
    assert_eq!(messages[1]["isCompactSummary"], true);
    let summary = messages[1]["message"]["content"].as_str().unwrap();
    assert!(summary.starts_with("以下是之前对话的摘要：\n\n## 对话摘要"));
    // 用户输入历史章节（被摘要掉的前 28 条：最早 4 + 最近 8）
    assert!(summary.contains("### 用户输入历史"), "got {summary}");
    assert!(summary.contains("1. 消息 0"), "got {summary}");
    assert_eq!(messages[2]["message"]["content"], "消息 28");

    // 归档：被摘要的 28 条 + 摘要本身 = 29 条
    let archive =
        std::fs::read_to_string(crate::history::compact_archive_path("s1", &project).unwrap())
            .unwrap();
    let archive_messages: Vec<Value> = archive
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .collect();
    assert_eq!(archive_messages.len(), 29);
    assert_eq!(
        archive_messages[0]["message"]["message"]["content"],
        "消息 0"
    );

    // meta.json 的压缩状态 + 消息数
    let metadata = crate::history::load_metadata("s1", &project).unwrap();
    assert_eq!(metadata["context"]["isCompacted"], true);
    assert_eq!(metadata["context"]["isExpanded"], false);
    assert_eq!(metadata["messageCount"], 14);

    // 内存里的消息也已替换，且压缩标记复位
    let state = harness.core.session_if_exists("s1").unwrap();
    assert_eq!(state.lock().unwrap().messages.len(), 14);
    assert!(!state.lock().unwrap().compacting, "压缩结束后应当复位");

    crate::compact::reset_for_test();
}

/// 压缩后上下文占用事实被产出（specs/defects/compact-context-facts-stale-across-views）：
/// `compactEnd.postCompactTokenCount` 是压缩产物按运行时同款口径的重算值（不再取摘要
/// 生成调用的 output tokens），`meta.json` 的 `context.totalContextTokens` 同步写回——
/// 不写回的话切回视图的用量条与 core 自己的估算兜底都拿压缩前旧值。
#[test]
fn manual_compact_writes_post_compact_context_tokens() {
    let sandbox = Sandbox::new("engine-compact-tokens");
    crate::compact::reset_for_test();
    let llm = FakeLlm::fixed(openai_text_sse(&["## 对话摘要\n\n摘要正文"]));
    prepare(&sandbox, &llm.base_url, "auto");
    let harness = EngineHarness::allow_all();

    let project = sandbox.workspace.to_string_lossy().to_string();
    seed_messages(&harness, "s1", &project, 40);

    // 造一个压缩前的大占用（模拟逼近阈值的真实用量），压缩后不得停留该值
    crate::history::update_context(
        "s1",
        &project,
        &[json!({ "key": "totalContextTokens", "value": 999_999 })],
    )
    .unwrap();

    harness.core.request_compact("s1");

    let ends = harness.sink.events_of("compactEnd");
    assert_eq!(ends.len(), 1);
    assert_eq!(ends[0]["result"]["status"], "complete");
    let post_compact = ends[0]["result"]["postCompactTokenCount"]
        .as_u64()
        .expect("postCompactTokenCount is a number");
    assert!(post_compact > 0, "压缩产物估算应大于 0");
    assert_ne!(post_compact, 999_999, "不得停留在压缩前旧值");

    let metadata = crate::history::load_metadata("s1", &project).unwrap();
    assert_eq!(
        metadata["context"]["totalContextTokens"],
        json!(post_compact),
        "meta.json 写回与 compactEnd 同一值"
    );

    crate::compact::reset_for_test();
}

/// 多次压缩：摘要里的用户输入历史头部来自上一次持久化的历史，
/// 会话最初的用户输入不会因为再次压缩而丢失（见 `docs/features/compaction.md`）。
#[test]
fn repeated_compact_keeps_the_global_user_input_head() {
    let sandbox = Sandbox::new("engine-compact-repeat");
    crate::compact::reset_for_test();
    let llm = FakeLlm::fixed(openai_text_sse(&["## 对话摘要\n\n摘要正文"]));
    prepare(&sandbox, &llm.base_url, "auto");
    let harness = EngineHarness::allow_all();

    let project = sandbox.workspace.to_string_lossy().to_string();
    seed_messages(&harness, "s1", &project, 40);

    // 第一次压缩（默认高档 40 条保留 12）：归档区是「消息 0」..「消息 27」，28 条 → 头部 4 + 尾部 8 = 12 条。
    harness.core.request_compact("s1");
    let after_first = crate::history::load_messages("s1", &project);
    let first_history = after_first[1]["compactUserInputHistory"]
        .as_array()
        .unwrap();
    assert_eq!(first_history.len(), 12, "首次压缩归档 28 条、取首尾 12 条");
    assert_eq!(first_history[0]["content"], json!("消息 0"));
    assert_eq!(first_history[11]["content"], json!("消息 27"));

    // 追加 40 条新消息，让会话再次超过压缩阈值后压缩第二次。
    append_messages(&harness, "s1", &project, 40, 40);
    harness.core.request_compact("s1");

    let after_second = crate::history::load_messages("s1", &project);
    let summary = after_second[1]["message"]["content"].as_str().unwrap();
    let second_history = after_second[1]["compactUserInputHistory"]
        .as_array()
        .unwrap();
    // 头部 = 会话最早的 4 条（从上次持久化历史沿用，不因再次压缩而丢失）；
    // 尾部 = 本次归档区最近 8 条（「消息 59」..「消息 66」）。
    assert_eq!(second_history.len(), 12, "got {second_history:?}");
    assert_eq!(second_history[0]["content"], json!("消息 0"));
    assert_eq!(second_history[3]["content"], json!("消息 3"));
    assert_eq!(second_history[11]["content"], json!("消息 66"));
    assert!(summary.contains("1. 消息 0"), "got {summary}");
    assert!(summary.contains("12. 消息 66"), "got {summary}");

    crate::compact::reset_for_test();
}

/// 多次压缩：归档按代次累积（specs/048 FR-001）——第二次压缩不覆盖第一次的原文，
/// 两代记录都在文件里，代次 1 / 2 单调递增。
#[test]
fn repeated_compact_appends_a_second_archive_generation() {
    let sandbox = Sandbox::new("engine-compact-archive-generations");
    crate::compact::reset_for_test();
    let llm = FakeLlm::fixed(openai_text_sse(&["## 对话摘要\n\n摘要正文"]));
    prepare(&sandbox, &llm.base_url, "auto");
    let harness = EngineHarness::allow_all();

    let project = sandbox.workspace.to_string_lossy().to_string();
    seed_messages(&harness, "s1", &project, 40);
    harness.core.request_compact("s1");

    let archive_path = crate::history::compact_archive_path("s1", &project).unwrap();
    let after_first = std::fs::read_to_string(&archive_path).unwrap();
    let first_records = crate::history::load_compact_archive_records("s1", &project);
    assert!(
        first_records.iter().all(|record| record.generation == 1),
        "首次压缩全部落第 1 代"
    );

    // 追加消息触发第二次压缩：本代归档区从「上一次的摘要」开始
    append_messages(&harness, "s1", &project, 40, 40);
    harness.core.request_compact("s1");

    let after_second = std::fs::read_to_string(&archive_path).unwrap();
    assert!(
        after_second.starts_with(&after_first),
        "第 1 代记录必须逐字节保留"
    );
    let records = crate::history::load_compact_archive_records("s1", &project);
    let generations: Vec<u64> = records.iter().map(|record| record.generation).collect();
    assert!(
        generations.contains(&1) && generations.contains(&2),
        "两代都在：{generations:?}"
    );
    assert!(
        generations.windows(2).all(|pair| pair[0] <= pair[1]),
        "代次按文件顺序单调不减：{generations:?}"
    );

    crate::compact::reset_for_test();
}

/// 手动压缩：没有可压缩的消息时**什么都不做**（不发事件、不替换、不排队）。
#[test]
fn manual_compact_is_a_noop_without_compactable_messages() {
    let sandbox = Sandbox::new("engine-compact-noop");
    crate::compact::reset_for_test();
    let llm = FakeLlm::fixed(openai_text_sse(&["摘要"]));
    prepare(&sandbox, &llm.base_url, "auto");
    let harness = EngineHarness::allow_all();

    let project = sandbox.workspace.to_string_lossy().to_string();
    seed_messages(&harness, "s1", &project, 5);

    harness.core.request_compact("s1");

    assert!(harness.sink.events_of("compactBegin").is_empty());
    assert!(harness.sink.events_of("messagesReplaced").is_empty());
    assert!(!crate::compact::is_pending_compact("s1"));
    assert_eq!(crate::history::load_messages("s1", &project).len(), 5);

    crate::compact::reset_for_test();
}

/// 自动压缩：上下文 token 超过阈值时，在**本轮请求之前**压缩。
#[test]
fn auto_compact_triggers_when_the_context_exceeds_the_threshold() {
    let sandbox = Sandbox::new("engine-compact-auto");
    crate::compact::reset_for_test();
    let bodies = Arc::new(Mutex::new(Vec::<Value>::new()));
    let captured = Arc::clone(&bodies);
    let llm = FakeLlm::start(move |_index, body| {
        captured.lock().unwrap().push(body.clone());
        openai_text_sse(&["摘要"])
    });
    // 上下文窗口压到 2000、输出上限压到 1000 → 阈值 = 2000 - min(50K, 300) = 1700，
    // 随便几条消息就会超。
    sandbox.write_llm_settings(&llm.base_url, "auto");
    let mut settings = sandbox.read_settings();
    settings["llm"]["maxTokens"] = json!(1000);
    settings["llm"]["providers"]["fake"]["modelConfigs"]["fake-model"]["context"] = json!(2000);
    settings["llm"]["providers"]["fake"]["modelConfigs"]["fake-model"]["output"] = json!(1000);
    sandbox.write_settings(settings);
    config::set_test_default_workspace(Some(sandbox.workspace.to_string_lossy().to_string()));

    let harness = EngineHarness::allow_all();
    let project = sandbox.workspace.to_string_lossy().to_string();
    seed_messages(&harness, "s1", &project, 40);

    submit(&harness, "s1", "继续", "u-100");

    assert!(
        harness.wait_for(
            |sink| !sink.events_of("compactBegin").is_empty(),
            Duration::from_secs(30),
        ),
        "应当触发自动压缩: {:?}",
        harness.sink.event_types()
    );
    assert!(
        harness.wait_for(
            |sink| !sink.events_of("messagesReplaced").is_empty(),
            Duration::from_secs(30),
        ),
        "压缩后应当重放消息: {:?}",
        harness.sink.event_types()
    );

    let messages = crate::history::load_messages("s1", &project);
    assert_eq!(messages[0]["subtype"], "compact_boundary");
    assert_eq!(messages[0]["compactMetadata"]["trigger"], "auto");
    assert!(messages[0]["content"]
        .as_str()
        .unwrap()
        .starts_with("[Auto compaction boundary] "));

    // 等本轮收尾，再看请求顺序
    assert!(
        harness.wait_for(
            |sink| !sink.events_of("queryEnd").is_empty(),
            Duration::from_secs(30),
        ),
        "本轮应当收尾: {:?}",
        harness.sink.event_types()
    );

    // 压缩发生在**本轮请求之前**：第 1 次请求是摘要，之后才是真正的对话请求
    let bodies = bodies.lock().unwrap();
    assert!(
        bodies.len() >= 2,
        "应当有摘要请求 + 对话请求，实际 {}",
        bodies.len()
    );
    assert!(
        bodies[0]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|message| message["content"]
                .as_str()
                .map(|text| text.contains("请总结以下对话的要点"))
                .unwrap_or(false)),
        "第 1 次请求应当是摘要"
    );

    crate::compact::reset_for_test();
}

/// 会话非空闲时手动压缩只登记「待压缩」，并提示用户；下一轮对话开始时执行。
#[test]
fn manual_compact_is_deferred_while_the_session_is_busy() {
    let sandbox = Sandbox::new("engine-compact-deferred");
    crate::compact::reset_for_test();
    let llm = FakeLlm::fixed(openai_text_sse(&["摘要"]));
    prepare(&sandbox, &llm.base_url, "auto");
    let harness = EngineHarness::allow_all();

    let project = sandbox.workspace.to_string_lossy().to_string();
    seed_messages(&harness, "s1", &project, 40);

    // 伪造「正在跑一轮」：`running` 为真即视为非空闲
    let state = harness.core.session_if_exists("s1").unwrap();
    state.lock().unwrap().running = true;

    harness.core.request_compact("s1");
    assert!(crate::compact::is_pending_compact("s1"));
    assert!(harness.sink.events_of("compactBegin").is_empty());
    assert!(
        harness.sink.events_of("message").is_empty(),
        "排队提示不再走 message 事件"
    );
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

    // 重复请求不重复登记、不重复推送
    let snapshots = harness.sink.events_of("sessionRuntimeChanged").len();
    harness.core.request_compact("s1");
    assert_eq!(
        harness.sink.events_of("sessionRuntimeChanged").len(),
        snapshots,
        "重复请求不应再次推送快照"
    );

    // 放回空闲 → 下一轮对话开始时执行延后的压缩
    state.lock().unwrap().running = false;
    submit(&harness, "s1", "继续", "u-100");
    assert!(
        harness.wait_for(
            |sink| !sink.events_of("messagesReplaced").is_empty(),
            Duration::from_secs(30),
        ),
        "延后的压缩应当在本轮开始时执行: {:?}",
        harness.sink.event_types()
    );
    assert!(!crate::compact::is_pending_compact("s1"), "标记应当被清掉");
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
    assert_eq!(entry["pendingCompact"], false, "消费后快照应当清除待压缩");
    let messages = crate::history::load_messages("s1", &project);
    assert_eq!(messages[0]["compactMetadata"]["trigger"], "manual");

    crate::compact::reset_for_test();
}

/// 前台空闲、只剩后台工作（abort 按钮为黄）时手动压缩立即执行：
/// 不登记「待压缩」、不等后台任务与子代理结束（`docs/features/compaction.md` FR-002）。
#[test]
fn manual_compact_runs_immediately_while_only_background_work_remains() {
    let sandbox = Sandbox::new("engine-compact-background-only");
    crate::compact::reset_for_test();
    crate::bash_task::reset_for_test();
    crate::subagent::reset_for_test();
    let llm = FakeLlm::fixed(openai_text_sse(&["## 对话摘要\n\n摘要正文"]));
    prepare(&sandbox, &llm.base_url, "auto");
    let harness = EngineHarness::allow_all();

    let project = sandbox.workspace.to_string_lossy().to_string();
    seed_messages(&harness, "s1", &project, 40);

    // 黄色档的两个来源同时在场：运行中的后台 Bash 任务 + 非 idle 子代理
    let hooks = harness.core.background_hooks();
    let _kill =
        crate::bash_task::register_running("t1", "跑长测试", "sleep 30", "s1", 4242, Some(hooks));
    let child = harness.core.session("child-1");
    child.lock().unwrap().running = true;
    child.lock().unwrap().parent_session_id = Some("s1".to_string());
    crate::subagent::register("child-1", "s1");
    harness.core.emit_runtime();
    let entry = harness
        .sink
        .events_of("sessionRuntimeChanged")
        .into_iter()
        .last()
        .expect("runtime snapshot")["states"]
        .as_array()
        .expect("states")
        .iter()
        .find(|state| state["sessionId"] == "s1")
        .expect("s1 in runtime snapshot")
        .clone();
    assert_eq!(entry["idle"], false, "后台工作让会话整体非空闲（黄）");
    assert_eq!(entry["queryRunning"], false, "前台没有查询在跑");
    assert_eq!(entry["compacting"], false, "前台没有压缩在跑");
    assert_eq!(entry["backgroundRunning"], true);
    assert_eq!(entry["subAgentRunning"], true);

    harness.core.request_compact("s1");

    assert!(
        !crate::compact::is_pending_compact("s1"),
        "前台空闲即可压缩，不应登记待压缩"
    );
    let begins = harness.sink.events_of("compactBegin");
    assert_eq!(
        begins.len(),
        1,
        "应当立即压缩: {:?} / log: {:?}",
        harness.sink.event_types(),
        harness.sink.events_of("log")
    );
    assert_eq!(
        harness.sink.events_of("compactEnd")[0]["result"]["status"],
        "complete"
    );
    let messages = crate::history::load_messages("s1", &project);
    assert_eq!(messages[0]["compactMetadata"]["trigger"], "manual");
    // 后台工作不受压缩影响：任务仍在册、子代理登记仍在
    assert_eq!(crate::bash_task::running_count_for_session("s1"), 1);

    // 收尾：子代理的 `running` 是伪造的（没有驱动循环会把它停下），
    // 先归零再清注册表，免得 harness 收尾白等深度空闲超时
    harness.core.session("child-1").lock().unwrap().running = false;
    crate::bash_task::reset_for_test();
    crate::subagent::reset_for_test();
    crate::compact::reset_for_test();
}

/// 待压缩被消费但消息不足（不可压缩）：清除标记并推送快照，不进入压缩。
#[test]
fn pending_compact_is_cleared_when_there_is_nothing_to_summarize() {
    let sandbox = Sandbox::new("engine-compact-pending-skip");
    crate::compact::reset_for_test();
    let llm = FakeLlm::fixed(openai_text_sse(&["不应被调用"]));
    prepare(&sandbox, &llm.base_url, "auto");
    let harness = EngineHarness::allow_all();

    let project = sandbox.workspace.to_string_lossy().to_string();
    seed_messages(&harness, "s1", &project, 5);
    crate::compact::mark_pending_compact("s1");
    harness.core.emit_runtime();
    let snapshots_before = harness.sink.events_of("sessionRuntimeChanged").len();

    submit(&harness, "s1", "继续", "u-100");
    assert!(
        harness.wait_for(
            |sink| !sink.events_of("aiBegin").is_empty(),
            Duration::from_secs(30),
        ),
        "本轮应当正常开始: {:?}",
        harness.sink.event_types()
    );
    assert!(!crate::compact::is_pending_compact("s1"), "标记应当被清掉");
    assert!(
        harness.sink.events_of("compactBegin").is_empty(),
        "不可压缩时不进入压缩"
    );
    assert!(
        harness.sink.events_of("sessionRuntimeChanged").len() > snapshots_before,
        "清除待压缩应当推送快照: {:?}",
        harness.sink.event_types()
    );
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
    assert_eq!(
        entry["pendingCompact"], false,
        "跳过压缩后快照应当清除待压缩"
    );

    crate::compact::reset_for_test();
}

/// 当前轮次最后一次 LLM 往返期间请求压缩：轮次结束后应当自动执行，
/// 不能等到用户再发一条消息（specs/defects/queued-compact-waits-for-next-round.md RT-1）。
#[test]
fn pending_compact_runs_when_the_current_turn_ends() {
    let sandbox = Sandbox::new("engine-compact-turn-end");
    crate::compact::reset_for_test();
    let (started_tx, started_rx) = std::sync::mpsc::channel::<()>();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let gated = Arc::new(AtomicBool::new(false));
    let worker_gated = Arc::clone(&gated);
    let llm = FakeLlm::start(move |_index, body| {
        let is_compact = body.to_string().contains("请总结以下对话的要点");
        if !is_compact && !worker_gated.swap(true, Ordering::SeqCst) {
            let _ = started_tx.send(());
            let _ = release_rx.recv();
        }
        openai_text_sse(&["回复"])
    });
    prepare(&sandbox, &llm.base_url, "auto");
    let harness = EngineHarness::allow_all();

    let project = sandbox.workspace.to_string_lossy().to_string();
    seed_messages(&harness, "s1", &project, 40);

    submit(&harness, "s1", "最后一条", "u-100");
    // 同步点不是性能断言：预算与本文件其余 wait_for 同为 30s——进程冷启动
    // （spawn / 首次提示词组装）的波动不该转成用例偶发红
    assert!(
        started_rx.recv_timeout(Duration::from_secs(30)).is_ok(),
        "查询应当发出 LLM 请求"
    );
    // 会话正在跑最后一次往返：请求压缩只会登记待压缩
    harness.core.request_compact("s1");
    assert!(crate::compact::is_pending_compact("s1"), "应当登记待压缩");
    release_tx.send(()).expect("release llm");

    assert!(
        harness.wait_for(
            |sink| !sink.events_of("queryEnd").is_empty(),
            Duration::from_secs(30),
        ),
        "本轮应当结束: {:?}",
        harness.sink.event_types()
    );
    assert!(
        harness.wait_for(
            |sink| !sink.events_of("messagesReplaced").is_empty(),
            Duration::from_secs(10),
        ),
        "轮次结束后应当执行排队的压缩: {:?}",
        harness.sink.event_types()
    );
    assert!(!crate::compact::is_pending_compact("s1"), "标记应当被清掉");

    // 轮次末尾到压缩开始之间不允许出现 idle：间隙仍属同一段连续任务
    let events = harness.sink.events();
    let compact_at = events
        .iter()
        .position(|event| event["type"] == "compactBegin")
        .expect("compactBegin");
    let idle_before_compact = events[..compact_at].iter().any(|event| {
        event["type"] == "sessionRuntimeChanged"
            && event["states"]
                .as_array()
                .map(|states| {
                    states
                        .iter()
                        .any(|state| state["sessionId"] == "s1" && state["idle"] == true)
                })
                .unwrap_or(false)
    });
    assert!(
        !idle_before_compact,
        "压缩开始前会话不应进入 idle: {:?}",
        harness.sink.event_types()
    );
    let replaced_at = events
        .iter()
        .position(|event| event["type"] == "messagesReplaced")
        .expect("messagesReplaced");
    let query_end_at = events
        .iter()
        .position(|event| event["type"] == "queryEnd")
        .expect("queryEnd");
    assert!(replaced_at < query_end_at, "queryEnd 应当在压缩完成之后");

    crate::compact::reset_for_test();
}

/// 中止时清除待压缩：中止后不补跑压缩（specs/defects/queued-compact-waits-for-next-round.md RT-2）。
#[test]
fn abort_clears_pending_compact() {
    let sandbox = Sandbox::new("engine-compact-abort-pending");
    crate::compact::reset_for_test();
    let (started_tx, started_rx) = std::sync::mpsc::channel::<()>();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let gated = Arc::new(AtomicBool::new(false));
    let worker_gated = Arc::clone(&gated);
    let llm = FakeLlm::start(move |_index, body| {
        let is_compact = body.to_string().contains("请总结以下对话的要点");
        if !is_compact && !worker_gated.swap(true, Ordering::SeqCst) {
            let _ = started_tx.send(());
            let _ = release_rx.recv();
        }
        openai_text_sse(&["回复"])
    });
    prepare(&sandbox, &llm.base_url, "auto");
    let harness = EngineHarness::allow_all();

    let project = sandbox.workspace.to_string_lossy().to_string();
    seed_messages(&harness, "s1", &project, 40);

    submit(&harness, "s1", "最后一条", "u-100");
    assert!(
        started_rx.recv_timeout(Duration::from_secs(30)).is_ok(),
        "查询应当发出 LLM 请求"
    );
    harness.core.request_compact("s1");
    assert!(crate::compact::is_pending_compact("s1"), "应当登记待压缩");
    harness.core.on_abort("s1");
    release_tx.send(()).expect("release llm");

    assert!(
        harness.wait_for(
            |sink| !sink.events_of("queryEnd").is_empty(),
            Duration::from_secs(30),
        ),
        "本轮应当结束: {:?}",
        harness.sink.event_types()
    );
    assert!(
        !crate::compact::is_pending_compact("s1"),
        "中止后应当清除待压缩"
    );
    assert!(
        harness.sink.events_of("compactBegin").is_empty(),
        "中止后不应补跑压缩"
    );

    crate::compact::reset_for_test();
}

/// 压缩期间到达的用户消息只入队不启动消费循环；压缩收尾时唤醒。
#[test]
fn messages_arriving_during_compact_are_queued_then_resumed() {
    let sandbox = Sandbox::new("engine-compact-resume");
    crate::compact::reset_for_test();
    let llm = FakeLlm::fixed(openai_text_sse(&["摘要"]));
    prepare(&sandbox, &llm.base_url, "auto");
    let harness = EngineHarness::allow_all();

    let project = sandbox.workspace.to_string_lossy().to_string();
    seed_messages(&harness, "s1", &project, 40);

    // 模拟压缩进行中
    let state = harness.core.session_if_exists("s1").unwrap();
    crate::compact::mark_compacting("s1");
    state.lock().unwrap().compacting = true;

    submit(&harness, "s1", "压缩期间发的消息", "u-200");
    assert!(!state.lock().unwrap().running, "压缩期间不应启动消费循环");
    assert!(state.lock().unwrap().pending_user_message.is_some());

    // 压缩结束 → 唤醒
    crate::compact::unmark_compacting("s1");
    state.lock().unwrap().compacting = false;
    harness.core.resume_after_compact("s1");
    assert!(state.lock().unwrap().running, "应当启动消费循环");

    assert!(
        harness.wait_for(
            |sink| !sink.events_of("queryEnd").is_empty(),
            Duration::from_secs(30),
        ),
        "排队消息应当被消费: {:?}",
        harness.sink.event_types()
    );
    let messages = crate::history::load_messages("s1", &project);
    assert!(
        messages
            .iter()
            .any(|message| message["message"]["content"] == json!("压缩期间发的消息")),
        "排队消息应当进上下文，实际 {} 条: {messages:?}",
        messages.len()
    );

    crate::compact::reset_for_test();
}

/// 压缩期间会话不算空闲（`compacting` 是内部记账位，只通过 `idle` 体现）。
#[test]
fn runtime_snapshot_reports_compacting() {
    let sandbox = Sandbox::new("engine-compact-runtime");
    crate::compact::reset_for_test();
    let llm = FakeLlm::fixed(openai_text_sse(&["摘要"]));
    prepare(&sandbox, &llm.base_url, "auto");
    let harness = EngineHarness::allow_all();

    let project = sandbox.workspace.to_string_lossy().to_string();
    seed_messages(&harness, "s1", &project, 40);

    let state = harness.core.session_if_exists("s1").unwrap();
    state.lock().unwrap().compacting = true;
    harness.core.emit_runtime();

    let snapshot = harness.sink.events_of("sessionRuntimeChanged");
    let latest = snapshot.last().expect("应当有运行时快照");
    let entry = latest["states"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["sessionId"] == "s1")
        .expect("应当有 s1");
    // 快照导出根事实 + 派生 `idle`：
    // `compacting` 既是根事实，也通过 `idle` 体现
    assert_eq!(entry["idle"], false, "压缩中不算空闲");
    assert_eq!(entry["compacting"], true, "compacting 进快照");

    state.lock().unwrap().compacting = false;
    harness.core.emit_runtime();
    let latest = harness
        .sink
        .events_of("sessionRuntimeChanged")
        .pop()
        .unwrap();
    let entry = latest["states"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["sessionId"] == "s1")
        .unwrap();
    assert_eq!(entry["idle"], true);

    crate::compact::reset_for_test();
}

// ==================== Todo 表 × 压缩（specs/027） ====================
//
// Todo 表由 Core 持有（`docs/features/todo-list.md` FR-001）：压缩重写的是消息数组与
// 会话文件，与表无关。这组用例锁住三件事——① 压缩（含多次压缩）不动表；② 压缩把
// `TodoWrite` 调用从文件里摘要掉之后，表仍然是唯一事实；③ 进程重启（表清空）后重建
// 只能重建到「还在保留区里的最后一条成功调用」。

/// 造一个只带 `session_id` 的工具上下文（TodoWrite 不读 cwd，但字段必填）
fn todo_ctx(sandbox: &Sandbox, session_id: &str) -> crate::tools::ToolContext {
    crate::tools::ToolContext {
        session_id: session_id.to_string(),
        tool_use_id: None,
        pause: None,
        cwd: sandbox.workspace.to_string_lossy().to_string(),
        on_progress: None,
        cancel: None,
        user_choice: None,
        background: None,
        subagent: None,
        transfer: None,
        remote_bash: None,
        work_view: crate::tools::WorkViewState::Workspace,
    }
}

/// 走真实的 `TodoWrite` 执行路径（写表 + 返回 `SuccessWithTodos`）
fn write_todos(sandbox: &Sandbox, session_id: &str, todos: Value) -> crate::tools::ToolOutcome {
    let outcome = crate::tools::execute(
        "TodoWrite",
        &json!({ "todos": todos }),
        &todo_ctx(sandbox, session_id),
    );
    assert!(
        !outcome.is_error(),
        "TodoWrite 应当成功: {}",
        outcome.text()
    );
    outcome
}

/// 往会话末尾追加「assistant TodoWrite tool_use + user tool_result」一对消息
/// （同步内存与落盘，`exit_code` 0 = 成功、非 0 = 失败）
fn append_todo_call(
    harness: &EngineHarness,
    session_id: &str,
    project: &str,
    id: &str,
    todos: Value,
    exit_code: i64,
) {
    let state = harness.core.session(session_id);
    let messages = {
        let mut state = state.lock().unwrap();
        state.messages.push(json!({
            "type": "assistant",
            "message": {
                "role": "assistant",
                "content": [{
                    "type": "tool_use",
                    "id": id,
                    "name": "TodoWrite",
                    "input": { "todos": todos },
                }],
            },
            "uuid": format!("a-{id}"),
            "timestamp": 10_000,
        }));
        state.messages.push(json!({
            "type": "user",
            "message": {
                "role": "user",
                "content": [{
                    "type": "tool_result",
                    "tool_use_id": id,
                    "content": "Todos have been modified successfully",
                    "exit_code": exit_code,
                }],
            },
            "uuid": format!("r-{id}"),
            "timestamp": 10_001,
        }));
        state.persisted_count = state.messages.len();
        state.last_uuid = Some(format!("r-{id}"));
        state.messages.clone()
    };
    crate::history::replace_messages(session_id, project, &messages).unwrap();
}

/// 会话文件里是否还留着某次 `TodoWrite` 调用
fn file_has_todo_call(project: &str, session_id: &str, id: &str) -> bool {
    crate::history::load_messages(session_id, project)
        .iter()
        .filter_map(|message| message["message"]["content"].as_array())
        .flatten()
        .any(|block| block["type"] == json!("tool_use") && block["id"] == json!(id))
}

/// 准备「早期写过 Todo、之后又堆了很多消息」的会话：TodoWrite 落在保留区之外
fn seed_with_early_todo(harness: &EngineHarness, sandbox: &Sandbox) -> (String, Value) {
    let project = sandbox.workspace.to_string_lossy().to_string();
    let todos = json!([
        { "content": "改代码", "status": "completed" },
        { "content": "跑测试", "status": "in_progress" },
        { "content": "写文档", "status": "pending" },
        { "content": "收敛", "status": "pending" }
    ]);
    seed_messages(harness, "s1", &project, 5);
    append_todo_call(harness, "s1", &project, "tu-early", todos.clone(), 0);
    // 再堆 40 条：压缩只保留末尾 30 条，早期这对消息会被摘要掉
    append_messages(harness, "s1", &project, 5, 40);
    (project, todos)
}

#[test]
fn todo_table_survives_manual_compact() {
    let sandbox = Sandbox::new("engine-compact-todo-manual");
    crate::compact::reset_for_test();
    let llm = FakeLlm::fixed(openai_text_sse(&["## 对话摘要\n\n摘要正文"]));
    prepare(&sandbox, &llm.base_url, "auto");
    let harness = EngineHarness::allow_all();

    let (project, todos) = seed_with_early_todo(&harness, &sandbox);
    // 真实写入路径：表里有这份清单
    write_todos(&sandbox, "s1", todos);
    let before = crate::tools::session_todos("s1").expect("表里应有该会话");

    harness.core.request_compact("s1");

    // ① 表不变
    assert_eq!(crate::tools::session_todos("s1"), Some(before));
    // ② 文件里那条调用已被摘要掉——证明状态不是从文件推出来的
    assert!(
        !file_has_todo_call(&project, "s1", "tu-early"),
        "早期 TodoWrite 应当已被摘要替换"
    );
    // ③ 压缩确实发生了
    let messages = crate::history::load_messages("s1", &project);
    assert_eq!(messages[0]["subtype"], json!("compact_boundary"));

    crate::tools::clear_session_todos("s1");
    crate::compact::reset_for_test();
}

#[test]
fn todo_table_survives_repeated_compaction() {
    let sandbox = Sandbox::new("engine-compact-todo-repeat");
    crate::compact::reset_for_test();
    let llm = FakeLlm::fixed(openai_text_sse(&["## 对话摘要\n\n摘要正文"]));
    prepare(&sandbox, &llm.base_url, "auto");
    let harness = EngineHarness::allow_all();

    let (project, todos) = seed_with_early_todo(&harness, &sandbox);
    write_todos(&sandbox, "s1", todos);
    let before = crate::tools::session_todos("s1").expect("表里应有该会话");

    harness.core.request_compact("s1");
    assert_eq!(crate::tools::session_todos("s1"), Some(before.clone()));

    // 追加消息让会话再次超阈值，压第二次
    append_messages(&harness, "s1", &project, 45, 40);
    harness.core.request_compact("s1");

    assert_eq!(
        crate::tools::session_todos("s1"),
        Some(before),
        "多次压缩后表仍是最初写入的那份清单"
    );
    assert_eq!(
        crate::history::load_messages("s1", &project)[0]["subtype"],
        json!("compact_boundary")
    );

    crate::tools::clear_session_todos("s1");
    crate::compact::reset_for_test();
}

#[test]
fn todo_table_survives_compaction_after_new_write() {
    let sandbox = Sandbox::new("engine-compact-todo-rewrite");
    crate::compact::reset_for_test();
    let llm = FakeLlm::fixed(openai_text_sse(&["## 对话摘要\n\n摘要正文"]));
    prepare(&sandbox, &llm.base_url, "auto");
    let harness = EngineHarness::allow_all();

    let (project, todos) = seed_with_early_todo(&harness, &sandbox);
    write_todos(&sandbox, "s1", todos);
    harness.core.request_compact("s1");

    // 压缩之后再写一次（真实写入路径）
    let second = json!([
        { "content": "只剩一件", "status": "in_progress" }
    ]);
    write_todos(&sandbox, "s1", second);
    // 再压一次：第二次的清单不受影响
    append_messages(&harness, "s1", &project, 85, 40);
    harness.core.request_compact("s1");

    assert_eq!(
        crate::tools::session_todos("s1"),
        Some(json!([
            { "content": "只剩一件", "status": "in_progress" }
        ]))
    );

    crate::tools::clear_session_todos("s1");
    crate::compact::reset_for_test();
}

#[test]
fn todo_rebuild_after_compaction_and_restart_returns_empty() {
    let sandbox = Sandbox::new("engine-compact-todo-restart-empty");
    crate::compact::reset_for_test();
    let llm = FakeLlm::fixed(openai_text_sse(&["## 对话摘要\n\n摘要正文"]));
    prepare(&sandbox, &llm.base_url, "auto");
    let harness = EngineHarness::allow_all();

    let (_project, todos) = seed_with_early_todo(&harness, &sandbox);
    write_todos(&sandbox, "s1", todos);
    harness.core.request_compact("s1");

    // 模拟进程重启：表清空
    crate::tools::clear_session_todos("s1");
    assert_eq!(crate::tools::session_todos("s1"), None);

    // 重建：最后一条成功调用已被摘要替换 → 视为没有 Todo
    assert_eq!(crate::tools::ensure_session_todos("s1"), json!([]));

    crate::tools::clear_session_todos("s1");
    crate::compact::reset_for_test();
}

#[test]
fn todo_rebuild_after_compaction_and_restart_uses_surviving_write() {
    let sandbox = Sandbox::new("engine-compact-todo-restart-survive");
    crate::compact::reset_for_test();
    let llm = FakeLlm::fixed(openai_text_sse(&["## 对话摘要\n\n摘要正文"]));
    prepare(&sandbox, &llm.base_url, "auto");
    let harness = EngineHarness::allow_all();

    let (project, todos) = seed_with_early_todo(&harness, &sandbox);
    write_todos(&sandbox, "s1", todos);
    harness.core.request_compact("s1");

    // 压缩后再写一次：这次落在保留区里
    let survivor = json!([
        { "content": "压缩后写的", "status": "pending" }
    ]);
    write_todos(&sandbox, "s1", survivor.clone());
    append_todo_call(&harness, "s1", &project, "tu-survivor", survivor, 0);

    // 模拟进程重启：表清空后重建
    crate::tools::clear_session_todos("s1");
    assert_eq!(
        crate::tools::ensure_session_todos("s1"),
        json!([
            { "content": "压缩后写的", "status": "pending" }
        ]),
        "保留区里的最后一条成功调用可以被重建出来"
    );

    crate::tools::clear_session_todos("s1");
    crate::compact::reset_for_test();
}

#[test]
fn todo_table_survives_auto_compact() {
    let sandbox = Sandbox::new("engine-compact-todo-auto");
    crate::compact::reset_for_test();
    let llm = FakeLlm::fixed(openai_text_sse(&["## 对话摘要\n\n摘要正文"]));
    // 上下文窗口压到 2000、输出上限压到 1000 → 阈值 1700，随便几条消息就会超
    sandbox.write_llm_settings(&llm.base_url, "auto");
    let mut settings = sandbox.read_settings();
    settings["llm"]["maxTokens"] = json!(1000);
    settings["llm"]["providers"]["fake"]["modelConfigs"]["fake-model"]["context"] = json!(2000);
    settings["llm"]["providers"]["fake"]["modelConfigs"]["fake-model"]["output"] = json!(1000);
    sandbox.write_settings(settings);
    config::set_test_default_workspace(Some(sandbox.workspace.to_string_lossy().to_string()));
    let harness = EngineHarness::allow_all();

    let (_project, todos) = seed_with_early_todo(&harness, &sandbox);
    write_todos(&sandbox, "s1", todos);
    let before = crate::tools::session_todos("s1").expect("表里应有该会话");

    // 自动压缩由本轮请求前的阈值判定触发
    submit(&harness, "s1", "继续", "u-100");
    assert!(
        harness.wait_for(
            |sink| !sink.events_of("messagesReplaced").is_empty(),
            Duration::from_secs(30),
        ),
        "应当触发自动压缩: {:?}",
        harness.sink.event_types()
    );
    assert!(
        harness.wait_for(
            |sink| !sink.events_of("queryEnd").is_empty(),
            Duration::from_secs(30),
        ),
        "本轮应当收尾: {:?}",
        harness.sink.event_types()
    );

    assert_eq!(
        crate::tools::session_todos("s1"),
        Some(before),
        "自动压缩路径同样不动表"
    );

    crate::tools::clear_session_todos("s1");
    crate::compact::reset_for_test();
}

/// 压缩携带运行中后台任务清单（`docs/features/compaction.md` FR-006）。
///
/// 场景：后台任务的提示文字原本寄生在 `tool_result` 正文里，压缩会把归档区的
/// `tool_result` 摊平成摘要输入，保留区的又可能被 `sanitize_tool_pairing` 换成合成结果。
/// 清单是压缩时按注册表现算写进摘要消息的，因此这条用例直接断言压缩产物的正文里
/// 有 taskId——不依赖任何一条 tool_result 活下来。
#[test]
fn compact_carries_the_running_background_tasks_into_the_summary_message() {
    let sandbox = Sandbox::new("engine-compact-running-tasks");
    crate::compact::reset_for_test();
    crate::bash_task::reset_for_test();

    let llm = FakeLlm::fixed(openai_text_sse(&["## 对话摘要\n\n摘要正文"]));
    prepare(&sandbox, &llm.base_url, "auto");
    let harness = EngineHarness::allow_all();

    let project = sandbox.workspace.to_string_lossy().to_string();
    seed_messages(&harness, "s1", &project, 40);

    let task_id = crate::bash_task::spawn_background("sleep 30", &project, "跑长测试", "s1", None)
        .expect("spawn background");
    assert_eq!(crate::bash_task::running_count_for_session("s1"), 1);

    harness.core.request_compact("s1");

    let messages = crate::history::load_messages("s1", &project);
    assert_eq!(messages[0]["subtype"], json!("compact_boundary"));
    let summary = messages[1]["message"]["content"]
        .as_str()
        .expect("摘要消息正文");
    assert!(
        summary.contains("### 后台任务"),
        "压缩产物应带运行中任务章节: {summary}"
    );
    assert!(
        summary.contains(&task_id),
        "章节应点名仍在运行的任务 {task_id}: {summary}"
    );
    assert!(summary.contains("跑长测试"), "章节应带任务描述: {summary}");
    // 压缩产物仍是 [边界, 摘要, ...保留区] 三段形态：清单并进摘要消息，不另开一条
    assert_eq!(messages[2]["message"]["content"], json!("消息 28"));

    // 任务结束之后清单不再更新：它是压缩那一刻的时点事实，之后由完成通知接续
    crate::bash_task::abort_tasks_for_session("s1");
    let messages = crate::history::load_messages("s1", &project);
    assert!(
        messages[1]["message"]["content"]
            .as_str()
            .expect("摘要消息正文")
            .contains(&task_id),
        "已完成任务的清单留在压缩产物里，不回写"
    );

    crate::bash_task::reset_for_test();
    crate::compact::reset_for_test();
}

/// 无运行中任务时压缩产物不带该章节（零额外内容）。
#[test]
fn compact_without_running_tasks_adds_no_section() {
    let sandbox = Sandbox::new("engine-compact-no-running-tasks");
    crate::compact::reset_for_test();
    crate::bash_task::reset_for_test();
    let llm = FakeLlm::fixed(openai_text_sse(&["## 对话摘要\n\n摘要正文"]));
    prepare(&sandbox, &llm.base_url, "auto");
    let harness = EngineHarness::allow_all();

    let project = sandbox.workspace.to_string_lossy().to_string();
    seed_messages(&harness, "s1", &project, 40);

    harness.core.request_compact("s1");

    let messages = crate::history::load_messages("s1", &project);
    // 正向对照：先证明压缩真的发生了。缺这一行时，压缩彻底不执行
    // （`compact_and_apply_messages` 提前 return false）也能让下面的负向断言通过。
    assert_eq!(
        messages[0]["subtype"],
        json!("compact_boundary"),
        "压缩应当发生"
    );
    let summary = messages[1]["message"]["content"]
        .as_str()
        .expect("摘要消息正文");
    assert!(
        !summary.contains("### 后台任务"),
        "空清单不应产出章节: {summary}"
    );

    crate::compact::reset_for_test();
}

// ==================== 已加载技能随压缩携带（FR-007） ====================

/// 在 `<cwd>/.agents/skills/<name>/SKILL.md` 写一个技能
fn write_workspace_skill(workspace: &Path, name: &str, body: &str) {
    let dir = workspace.join(".agents").join("skills").join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("SKILL.md"),
        format!("---\ndescription: {name} 的描述\n---\n\n{body}\n"),
    )
    .unwrap();
}

/// 消息数组里追加一条 `Skill` 工具调用（`tool_use` 名字即契约）
fn skill_tool_use_message(name: &str) -> Value {
    json!({
        "type": "assistant",
        "message": { "role": "assistant", "content": [
            { "type": "tool_use", "id": format!("tu-{name}"), "name": "Skill",
              "input": { "skill": name } }
        ] },
        "uuid": format!("tu-msg-{name}"),
        "timestamp": 1,
    })
}

/// 把一条消息插到会话里（内存 + 落盘），随后由压缩当作归档区 / 保留区的一部分处理。
fn push_message(harness: &EngineHarness, session_id: &str, project: &str, message: Value) {
    let state = harness.core.session(session_id);
    let messages = {
        let mut state = state.lock().unwrap();
        state.messages.push(message);
        state.persisted_count = state.messages.len();
        state.last_uuid = state
            .messages
            .last()
            .and_then(|message| message.get("uuid"))
            .and_then(Value::as_str)
            .map(str::to_string);
        state.messages.clone()
    };
    crate::history::replace_messages(session_id, project, &messages).unwrap();
}

fn summary_text(messages: &[Value]) -> String {
    messages[1]["message"]["content"]
        .as_str()
        .expect("摘要消息正文")
        .to_string()
}

/// 调用过技能 → 压缩后摘要正文带该技能的磁盘正文与调用记录字段。
#[test]
fn compact_reloads_an_invoked_skill_from_disk() {
    let sandbox = Sandbox::new("engine-compact-reload-skill");
    crate::compact::reset_for_test();
    let llm = FakeLlm::fixed(openai_text_sse(&["## 对话摘要\n\n摘要正文"]));
    prepare(&sandbox, &llm.base_url, "auto");
    let harness = EngineHarness::allow_all();
    let project = sandbox.workspace.to_string_lossy().to_string();
    write_workspace_skill(&sandbox.workspace, "fix", "缺陷修复流程正文");

    seed_messages(&harness, "s1", &project, 40);
    // 把技能调用放在归档区（最早的位置），确保它会被摘要掉
    let state = harness.core.session("s1");
    {
        let mut state = state.lock().unwrap();
        state.messages.insert(3, skill_tool_use_message("fix"));
        state.persisted_count = state.messages.len();
        let messages = state.messages.clone();
        drop(state);
        crate::history::replace_messages("s1", &project, &messages).unwrap();
    }

    harness.core.request_compact("s1");

    let messages = crate::history::load_messages("s1", &project);
    assert_eq!(
        messages[0]["subtype"],
        json!("compact_boundary"),
        "压缩应当发生"
    );
    let summary = summary_text(&messages);
    assert!(
        summary.contains(crate::compact::LOADED_SKILLS_HEADING),
        "{summary}"
    );
    assert!(
        summary.contains("缺陷修复流程正文"),
        "重挂正文应在摘要里: {summary}"
    );
    assert_eq!(
        messages[1]["compactLoadedSkills"],
        json!([{ "name": "fix", "args": "" }]),
        "调用记录随摘要落盘"
    );

    crate::compact::reset_for_test();
}

/// 二次压缩：第一代技能已不在保留区，第二代仍要重挂（跨代继承字段）。
#[test]
fn repeated_compact_keeps_reloading_the_skill() {
    let sandbox = Sandbox::new("engine-compact-reload-repeat");
    crate::compact::reset_for_test();
    let llm = FakeLlm::fixed(openai_text_sse(&["## 对话摘要\n\n摘要正文"]));
    prepare(&sandbox, &llm.base_url, "auto");
    let harness = EngineHarness::allow_all();
    let project = sandbox.workspace.to_string_lossy().to_string();
    write_workspace_skill(&sandbox.workspace, "fix", "第一代正文");

    seed_messages(&harness, "s1", &project, 40);
    let state = harness.core.session("s1");
    {
        let mut state = state.lock().unwrap();
        state.messages.insert(3, skill_tool_use_message("fix"));
        state.persisted_count = state.messages.len();
        let messages = state.messages.clone();
        drop(state);
        crate::history::replace_messages("s1", &project, &messages).unwrap();
    }

    harness.core.request_compact("s1");
    let after_first = crate::history::load_messages("s1", &project);
    assert!(summary_text(&after_first).contains("第一代正文"));
    // 第一次压缩后摘要消息里的重挂章节本身是 `isCompactSummary` 消息的一部分，
    // 它会在第二次压缩时进归档区并被剥掉——这里先确认它确实在。
    assert_eq!(
        after_first[1]["compactLoadedSkills"],
        json!([{ "name": "fix", "args": "" }])
    );

    // 磁盘内容改写：第二代重挂要取新版，证明「压缩那一刻的磁盘」而不是旧副本
    write_workspace_skill(&sandbox.workspace, "fix", "第二代正文");
    append_messages(&harness, "s1", &project, 40, 40);
    harness.core.request_compact("s1");

    let after_second = crate::history::load_messages("s1", &project);
    let summary = summary_text(&after_second);
    assert!(
        summary.contains(crate::compact::LOADED_SKILLS_HEADING),
        "第二代仍应重挂: {summary}"
    );
    assert!(summary.contains("第二代正文"), "应取磁盘新版: {summary}");
    assert!(!summary.contains("第一代正文"), "不应复用旧副本: {summary}");
    assert_eq!(
        after_second[1]["compactLoadedSkills"],
        json!([{ "name": "fix", "args": "" }]),
        "记录跨代保留"
    );

    crate::compact::reset_for_test();
}

/// 技能的正文仍在保留区里 → 不重复重挂，但记录照常保留。
#[test]
fn skill_still_in_the_keep_region_is_not_reloaded() {
    let sandbox = Sandbox::new("engine-compact-reload-keep");
    crate::compact::reset_for_test();
    let llm = FakeLlm::fixed(openai_text_sse(&["## 对话摘要\n\n摘要正文"]));
    prepare(&sandbox, &llm.base_url, "auto");
    let harness = EngineHarness::allow_all();
    let project = sandbox.workspace.to_string_lossy().to_string();
    write_workspace_skill(&sandbox.workspace, "fix", "正文不该重复出现");

    seed_messages(&harness, "s1", &project, 40);
    // 调用与注入正文都放在末尾（保留区）：保留区是最近 30 条
    push_message(&harness, "s1", &project, skill_tool_use_message("fix"));
    push_message(
        &harness,
        "s1",
        &project,
        json!({
            "type": "user",
            "message": { "role": "user", "content": "注入的技能正文" },
            "uuid": "body-fix",
            "timestamp": 2,
            "isMeta": true,
            "skillName": "fix",
        }),
    );

    harness.core.request_compact("s1");

    let messages = crate::history::load_messages("s1", &project);
    assert_eq!(
        messages[0]["subtype"],
        json!("compact_boundary"),
        "压缩应当发生"
    );
    let summary = summary_text(&messages);
    assert!(
        !summary.contains(crate::compact::LOADED_SKILLS_HEADING),
        "正文仍在保留区时不应重复重挂: {summary}"
    );
    assert_eq!(
        messages[1]["compactLoadedSkills"],
        json!([{ "name": "fix", "args": "" }]),
        "记录仍要记下来（下次压缩继续继承）"
    );

    crate::compact::reset_for_test();
}

/// 技能文件在压缩前被删除：压缩照常完成，摘要点名缺席，不留调用记录以外的痕迹。
#[test]
fn deleted_skill_is_named_and_compaction_still_completes() {
    let sandbox = Sandbox::new("engine-compact-reload-deleted");
    crate::compact::reset_for_test();
    let llm = FakeLlm::fixed(openai_text_sse(&["## 对话摘要\n\n摘要正文"]));
    prepare(&sandbox, &llm.base_url, "auto");
    let harness = EngineHarness::allow_all();
    let project = sandbox.workspace.to_string_lossy().to_string();
    write_workspace_skill(&sandbox.workspace, "gone", "会被删掉的正文");

    seed_messages(&harness, "s1", &project, 40);
    {
        let state = harness.core.session("s1");
        let mut state = state.lock().unwrap();
        state.messages.insert(3, skill_tool_use_message("gone"));
        state.persisted_count = state.messages.len();
        let messages = state.messages.clone();
        drop(state);
        crate::history::replace_messages("s1", &project, &messages).unwrap();
    }
    std::fs::remove_dir_all(
        sandbox
            .workspace
            .join(".agents")
            .join("skills")
            .join("gone"),
    )
    .unwrap();

    harness.core.request_compact("s1");

    let messages = crate::history::load_messages("s1", &project);
    assert_eq!(
        messages[0]["subtype"],
        json!("compact_boundary"),
        "压缩应当发生"
    );
    let summary = summary_text(&messages);
    assert!(
        summary.contains("无法重新读取"),
        "缺席要单独说明: {summary}"
    );
    assert!(summary.contains("gone"), "要点名: {summary}");
    assert!(!summary.contains("会被删掉的正文"), "{summary}");
    assert_eq!(
        messages[1]["compactLoadedSkills"],
        json!([{ "name": "gone", "args": "" }]),
        "记录留着，下次再试"
    );

    crate::compact::reset_for_test();
}

/// 压缩保留区里的 Edit 卡片保留 diff（specs/defects/compact-drops-retained-edit-diff.md）：
/// Edit / Write 的 diff 字段以 `tool_use_update` 追加记录写在会话文件里，内存消息只有
/// 基础字段；压缩整文件重写 + `messagesReplaced` 从内存快照重放时若不回放这些更新，
/// 保留区的 Edit / Write 卡片就丢 diff。本用例走真实 Edit 轮次，再手动压缩。
#[test]
fn compact_keeps_edit_diff_of_retained_messages() {
    let sandbox = Sandbox::new("engine-compact-keeps-edit-diff");
    crate::compact::reset_for_test();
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

    let project = sandbox.workspace.to_string_lossy().to_string();
    seed_messages(&harness, "s1", &project, 40);
    submit(&harness, "s1", "改一下", "u-1");
    assert!(harness.wait_query_end());

    harness.core.request_compact("s1");

    // 1. 压缩后的 messagesReplaced 里，保留区的 Edit 卡片仍带 beforeContent / afterContent
    let replaced = harness.sink.events_of("messagesReplaced");
    assert_eq!(replaced.len(), 1, "事件: {:?}", harness.sink.event_types());
    let replaced_messages = replaced[0]["messages"].as_array().unwrap();
    let edit_card = replaced_messages
        .iter()
        .find(|message| {
            message["toolName"] == json!("Edit") && message["toolCallId"] == json!("call_1")
        })
        .unwrap_or_else(|| panic!("保留区的 Edit 卡片不见了：{replaced_messages:?}"));
    assert_eq!(
        edit_card["toolArgs"]["beforeContent"],
        json!("alpha\nbeta\ngamma\n")
    );
    assert_eq!(
        edit_card["toolArgs"]["afterContent"],
        json!("alpha\nBETA\ngamma\n")
    );

    // 2. 整文件重写后的 jsonl 里，保留区 tool_use 的 `_meta` 仍带 diff
    let messages = crate::history::load_messages("s1", &project);
    let meta = messages
        .iter()
        .flat_map(|message| {
            message
                .get("message")
                .and_then(|inner| inner.get("content"))
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
        })
        .find(|block| {
            block.get("type").and_then(Value::as_str) == Some("tool_use")
                && block.get("id").and_then(Value::as_str) == Some("call_1")
        })
        .and_then(|block| block.get("_meta").cloned())
        .expect("重写后保留区的 Edit tool_use 应带 `_meta`");
    assert_eq!(meta["beforeContent"], json!("alpha\nbeta\ngamma\n"));
    assert_eq!(meta["afterContent"], json!("alpha\nBETA\ngamma\n"));

    crate::compact::reset_for_test();
}

/// 往会话末尾追加 `count` 条用户消息（只追加、不整文件重写，保留已有的
/// `tool_use_update` 记录）。
fn append_messages_in_place(
    harness: &EngineHarness,
    session_id: &str,
    project: &str,
    start: usize,
    count: usize,
) {
    let state = harness.core.session(session_id);
    let mut state = state.lock().unwrap();
    for index in start..start + count {
        let message = json!({
            "type": "user",
            "message": { "role": "user", "content": format!("消息 {index}") },
            "uuid": format!("u-{index}"),
            "timestamp": index as u64,
        });
        let parent = state.last_uuid.clone();
        let uuid = crate::history::append_message(session_id, project, &message, parent.as_deref())
            .unwrap();
        state.messages.push(message);
        state.last_uuid = Some(uuid);
        state.persisted_count = state.messages.len();
    }
}

/// 归档区里的 Edit 在展开归档时同样保留 diff：归档记录由压缩时的消息快照写出，
/// 若不先把 `tool_use_update` 的 `_meta` 回放到快照上，归档里的 tool_use 也没有 diff。
#[test]
fn compact_keeps_edit_diff_of_archived_messages() {
    let sandbox = Sandbox::new("engine-compact-keeps-archived-edit-diff");
    crate::compact::reset_for_test();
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

    let project = sandbox.workspace.to_string_lossy().to_string();
    submit(&harness, "s1", "改一下", "u-1");
    assert!(harness.wait_query_end());
    // 追加 40 条，把这次 Edit 挤进归档区（默认中档：保留区只留最近一半）
    append_messages_in_place(&harness, "s1", &project, 40, 40);

    harness.core.request_compact("s1");

    let archived_messages: Vec<Value> =
        crate::history::load_compact_archive_records("s1", &project)
            .into_iter()
            .map(|record| record.message)
            .collect();
    assert!(!archived_messages.is_empty(), "归档应当有内容");
    let cards = crate::replay::build_replay_message_data(&archived_messages);
    let edit_card = cards
        .iter()
        .find(|card| card["toolCallId"] == json!("call_1"))
        .unwrap_or_else(|| panic!("归档重放里没有 Edit 卡片：{cards:?}"));
    assert_eq!(
        edit_card["toolArgs"]["beforeContent"],
        json!("alpha\nbeta\ngamma\n")
    );
    assert_eq!(
        edit_card["toolArgs"]["afterContent"],
        json!("alpha\nBETA\ngamma\n")
    );

    crate::compact::reset_for_test();
}

/// 写一份带压缩强度档位的设置并刷新快照（specs/067）：与 `prepare` 同形的假 provider。
fn set_compact_level(sandbox: &Sandbox, base_url: &str, level: &str) {
    sandbox.write_settings(json!({
        "defaultAgentMode": "auto",
        "llm": {
            "maxTokens": 4096,
            "activeProvider": "fake",
            "compactLevel": level,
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

/// 档位决定单次压缩的保留条数（specs/067 FR-001 / AC-6）：80 条消息下低 / 中 / 高
/// 分别保留 60 / 40 / 20 条，压缩产物 = 边界 + 摘要 + 保留区。
#[test]
fn compact_level_decides_how_many_recent_messages_are_kept() {
    let sandbox = Sandbox::new("engine-compact-level-keep");
    let llm = FakeLlm::fixed(openai_text_sse(&["## 对话摘要\n\n摘要正文"]));
    let project = sandbox.workspace.to_string_lossy().to_string();

    for (level, expected_kept) in [("low", 60usize), ("medium", 40usize), ("high", 20usize)] {
        crate::compact::reset_for_test();
        prepare(&sandbox, &llm.base_url, "auto");
        set_compact_level(&sandbox, &llm.base_url, level);
        let harness = EngineHarness::allow_all();
        let session_id = format!("s-{level}");
        seed_messages(&harness, &session_id, &project, 80);

        harness.core.request_compact(&session_id);

        let messages = crate::history::load_messages(&session_id, &project);
        assert_eq!(
            messages.len(),
            expected_kept + 2,
            "{level} 档：边界 + 摘要 + {expected_kept} 条保留区；事件: {:?}",
            harness.sink.event_types()
        );
        assert_eq!(
            messages[2]["message"]["content"],
            json!(format!("消息 {}", 80 - expected_kept)),
            "{level} 档保留区第一条"
        );
    }

    crate::compact::reset_for_test();
}

/// 改档位对下一次压缩生效（specs/067 FR-004 / AC-15）：第一次按中档保留 20，
/// 改成高档后追加 40 条再压 → 边界后 61 条按高档保留 15 条。
#[test]
fn compact_level_change_applies_to_the_next_compaction() {
    let sandbox = Sandbox::new("engine-compact-level-next");
    crate::compact::reset_for_test();
    let llm = FakeLlm::fixed(openai_text_sse(&["## 对话摘要\n\n摘要正文"]));
    prepare(&sandbox, &llm.base_url, "auto");
    set_compact_level(&sandbox, &llm.base_url, "medium");
    let harness = EngineHarness::allow_all();

    let project = sandbox.workspace.to_string_lossy().to_string();
    seed_messages(&harness, "s1", &project, 40);
    harness.core.request_compact("s1");
    let after_first = crate::history::load_messages("s1", &project);
    assert_eq!(after_first.len(), 22, "中档 40 条保留 20");

    // 追加 40 条（消息 40..79）：边界之后 = 摘要 1 + 20 保留 + 40 新增 = 61 条
    append_messages(&harness, "s1", &project, 40, 40);
    set_compact_level(&sandbox, &llm.base_url, "high");
    harness.core.request_compact("s1");

    let after_second = crate::history::load_messages("s1", &project);
    // 高档 61 条保留 floor(61 / 4) = 15 条（≥ 下限 12）
    assert_eq!(after_second.len(), 17, "高档 61 条保留 15");
    assert_eq!(after_second[2]["message"]["content"], json!("消息 65"));

    crate::compact::reset_for_test();
}

/// 压缩进行中改档位不影响本次（specs/067 FR-004 / AC-16）：档位在压缩入口取一次，
/// 已取定的本次压缩沿用开始时的档位。
#[test]
fn compact_level_is_read_once_per_compaction() {
    use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};

    let sandbox = Sandbox::new("engine-compact-level-mid");
    crate::compact::reset_for_test();
    let gate_entered = Arc::new(AtomicBool::new(false));
    let gate_flag = Arc::clone(&gate_entered);
    // 门闩在首个 SSE 块之后：此时本次压缩已取定档位、摘要仍在等模型回包。
    let llm = FakeLlm::start_gated(
        |_, _| {
            let first = format!(
                "data: {}\n\n",
                json!({ "choices": [{ "delta": { "content": "## 对话摘要" } }] })
            );
            (first, "data: [DONE]\n\n".to_string())
        },
        move || {
            gate_flag.store(true, AtomicOrdering::SeqCst);
            std::thread::sleep(std::time::Duration::from_millis(500));
        },
    );
    prepare(&sandbox, &llm.base_url, "auto");
    set_compact_level(&sandbox, &llm.base_url, "low");
    let harness = EngineHarness::allow_all();

    let project = sandbox.workspace.to_string_lossy().to_string();
    seed_messages(&harness, "s1", &project, 80);

    let core = Arc::clone(&harness.core);
    let worker = std::thread::spawn(move || core.request_compact("s1"));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !gate_entered.load(AtomicOrdering::SeqCst) {
        assert!(
            std::time::Instant::now() < deadline,
            "假 LLM 5s 内未收到摘要请求；事件: {:?}",
            harness.sink.event_types()
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    // 压缩仍在进行：把档位改成高档
    set_compact_level(&sandbox, &llm.base_url, "high");
    worker.join().expect("compact worker");

    let messages = crate::history::load_messages("s1", &project);
    // 本次仍按开始时取到的低档：80 条保留 60 → 边界 + 摘要 + 60 = 62 条
    assert_eq!(messages.len(), 62, "压缩进行中改档位不得影响本次压缩");
    assert_eq!(messages[2]["message"]["content"], json!("消息 20"));

    crate::compact::reset_for_test();
}
