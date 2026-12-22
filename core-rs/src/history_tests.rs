//! `history` 的单元测试：会话文件读写、消息回放、标题推导。

use super::*;
use crate::engine::{SessionCreator, WorkViewStorage};
use crate::test_support::Sandbox;
use serde_json::json;

const PROJECT: &str = "D:/repo/demo";

fn user_message(text: &str, uuid: &str) -> Value {
    json!({
        "type": "user",
        "uuid": uuid,
        "message": { "role": "user", "content": text },
    })
}

#[test]
fn session_paths_live_in_the_project_directory() {
    let sandbox = Sandbox::new("history-paths");
    let dir = sandbox.conversation_dir(PROJECT);
    assert_eq!(
        metadata_path("s1", PROJECT).unwrap(),
        dir.join("s1.meta.json")
    );
    assert_eq!(messages_path("s1", PROJECT).unwrap(), dir.join("s1.jsonl"));
}

#[test]
fn session_ids_with_separators_or_dots_are_rejected() {
    let _sandbox = Sandbox::new("history-bad-session-id");
    for bad in ["../evil", "a/b", "a\\b", "..", "."] {
        assert!(metadata_path(bad, PROJECT).is_err(), "metadata_path({bad})");
        assert!(messages_path(bad, PROJECT).is_err(), "messages_path({bad})");
        assert!(delete_conversation(bad, PROJECT).is_err(), "delete({bad})");
    }
    assert!(metadata_path("ok-id", PROJECT).is_ok());
}

#[test]
fn update_metadata_coerces_non_object_metadata_instead_of_panicking() {
    let sandbox = Sandbox::new("history-non-object-meta");
    let dir = sandbox.conversation_dir(PROJECT);
    std::fs::write(dir.join("weird.meta.json"), "[]").unwrap();
    let updated = update_metadata(
        "weird",
        PROJECT,
        || json!({ "sessionId": "weird" }),
        |metadata| {
            metadata["title"] = json!("ok");
        },
    )
    .unwrap();
    assert_eq!(updated["title"], "ok");
    assert_eq!(load_metadata("weird", PROJECT).unwrap()["title"], "ok");
}

#[test]
fn load_metadata_returns_none_for_missing_or_broken_files() {
    let sandbox = Sandbox::new("history-load-meta");
    assert!(load_metadata("missing", PROJECT).is_none());

    let dir = sandbox.conversation_dir(PROJECT);
    std::fs::write(dir.join("broken.meta.json"), "{ not json").unwrap();
    assert!(load_metadata("broken", PROJECT).is_none());

    std::fs::write(
        dir.join("ok.meta.json"),
        json!({ "sessionId": "ok" }).to_string(),
    )
    .unwrap();
    assert_eq!(load_metadata("ok", PROJECT).unwrap()["sessionId"], "ok");
}

#[test]
fn update_metadata_seeds_from_fallback_then_reads_modify_writes() {
    let _sandbox = Sandbox::new("history-update-meta");
    let created = update_metadata(
        "s1",
        PROJECT,
        || json!({ "sessionId": "s1", "title": "" }),
        |metadata| metadata["messageCount"] = json!(1),
    )
    .unwrap();
    assert_eq!(created["sessionId"], "s1");
    assert_eq!(created["messageCount"], 1);

    // 第二次调用沿用盘上的内容（fallback 不再生效）
    let updated = update_metadata(
        "s1",
        PROJECT,
        || json!({ "sessionId": "SHOULD-NOT-BE-USED" }),
        |metadata| metadata["title"] = json!("新标题"),
    )
    .unwrap();
    assert_eq!(updated["sessionId"], "s1");
    assert_eq!(updated["title"], "新标题");
    assert_eq!(load_metadata("s1", PROJECT).unwrap()["messageCount"], 1);
}

#[test]
fn create_conversation_writes_meta_and_keeps_existing_messages() {
    let sandbox = Sandbox::new("history-create");
    create_conversation("s1", PROJECT, json!({ "sessionId": "s1", "title": "" })).unwrap();
    let dir = sandbox.conversation_dir(PROJECT);
    assert!(dir.join("s1.meta.json").is_file());
    assert_eq!(std::fs::read_to_string(dir.join("s1.jsonl")).unwrap(), "");

    std::fs::write(dir.join("s1.jsonl"), "existing\n").unwrap();
    create_conversation(
        "s1",
        PROJECT,
        json!({ "sessionId": "s1", "title": "again" }),
    )
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.join("s1.jsonl")).unwrap(),
        "existing\n"
    );
    assert_eq!(load_metadata("s1", PROJECT).unwrap()["title"], "again");
}

#[test]
fn delete_conversation_removes_all_related_files() {
    let sandbox = Sandbox::new("history-delete");
    create_conversation("s1", PROJECT, json!({ "sessionId": "s1" })).unwrap();
    append_message("s1", PROJECT, &user_message("hi", "u1"), None).unwrap();
    let dir = sandbox.conversation_dir(PROJECT);
    std::fs::write(dir.join("s1.compact_archive.jsonl"), "archived").unwrap();
    // 后台任务输出文件跟随删除（`<tmpTaskDirName>/<sessionId>/` 整目录）
    let output = crate::bash_task::task_output_path("s1", "bg-1-2").unwrap();
    std::fs::create_dir_all(output.parent().unwrap()).unwrap();
    std::fs::write(&output, "out").unwrap();

    delete_conversation("s1", PROJECT).unwrap();
    assert!(!dir.join("s1.meta.json").exists());
    assert!(!dir.join("s1.jsonl").exists());
    assert!(!dir.join("s1.compact_archive.jsonl").exists());
    assert!(!output.exists(), "任务输出应随会话删除");
    // 删除不存在的会话不报错
    delete_conversation("s1", PROJECT).unwrap();
}

#[test]
fn remove_conversation_space_also_removes_task_outputs() {
    let sandbox = Sandbox::new("history-space-outputs");
    create_conversation("s1", PROJECT, json!({ "sessionId": "s1" })).unwrap();
    create_conversation("s2", PROJECT, json!({ "sessionId": "s2" })).unwrap();
    let output1 = crate::bash_task::task_output_path("s1", "bg-1-1").unwrap();
    std::fs::create_dir_all(output1.parent().unwrap()).unwrap();
    std::fs::write(&output1, "out").unwrap();
    let output2 = crate::bash_task::task_output_path("s2", "bg-2-1").unwrap();
    std::fs::create_dir_all(output2.parent().unwrap()).unwrap();
    std::fs::write(&output2, "out").unwrap();

    let dir_name = sandbox
        .conversation_dir(PROJECT)
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    let (files, bytes) = remove_conversation_space(&dir_name).unwrap();
    assert!(files > 0 && bytes > 0);
    assert!(!output1.exists(), "空间清理应带走 s1 的任务输出");
    assert!(!output2.exists(), "空间清理应带走 s2 的任务输出");
}

/// 删除后由在途写盘触发建档不得让会话复活
/// （`specs/defects/deleted-conversation-meta-resurrected-by-inflight-persist.md`）。
///
/// 机制：删除只置取消标志、不 join 在途查询线程，线程随后的 `touch_metadata` /
/// `append_message` 会以「meta 缺失即兜底建档」的语义把文件写回来。修复后墓碑挡住这些写。
#[test]
fn deleted_conversation_is_not_resurrected_by_late_writes() {
    let sandbox = Sandbox::new("history-delete-tombstone");
    create_conversation("s1", PROJECT, json!({ "sessionId": "s1" })).unwrap();
    append_message("s1", PROJECT, &user_message("hi", "u1"), None).unwrap();
    let dir = sandbox.conversation_dir(PROJECT);
    delete_conversation("s1", PROJECT).unwrap();

    // 模拟在途线程的迟到写：两条落盘入口都不该重建文件
    append_message("s1", PROJECT, &user_message("late", "u2"), None).unwrap();
    touch_metadata(
        "s1",
        PROJECT,
        true,
        &SessionCreator::User,
        WorkViewStorage::Workspace,
    )
    .unwrap();
    update_metadata(
        "s1",
        PROJECT,
        || json!({ "sessionId": "s1", "title": "复活" }),
        |metadata| {
            metadata["title"] = json!("复活");
        },
    )
    .unwrap();

    assert!(
        !dir.join("s1.meta.json").exists(),
        "迟到的 meta 写盘不得重建文件"
    );
    assert!(!dir.join("s1.jsonl").exists(), "迟到的消息落盘不得重建文件");
}

#[test]
fn delete_conversation_also_removes_sub_conversations() {
    // 沿 `parentSessionId` 递归删除子孙对话
    // （子代理可以再起子代理，链可以任意深）。
    let sandbox = Sandbox::new("history-delete-closure");
    let dir = sandbox.conversation_dir(PROJECT);
    for (id, parent) in [
        ("root", None),
        ("child", Some("root")),
        ("grandchild", Some("child")),
        ("unrelated", None),
    ] {
        let mut metadata = json!({ "sessionId": id });
        if let Some(parent) = parent {
            metadata["parentSessionId"] = json!(parent);
        }
        create_conversation(id, PROJECT, metadata).unwrap();
        append_message(id, PROJECT, &user_message("hi", "u1"), None).unwrap();
    }

    delete_conversation("root", PROJECT).unwrap();

    for id in ["root", "child", "grandchild"] {
        assert!(
            !dir.join(format!("{id}.meta.json")).exists(),
            "{id} meta 未删除"
        );
        assert!(
            !dir.join(format!("{id}.jsonl")).exists(),
            "{id} jsonl 未删除"
        );
    }
    // 与 root 无父子关系的会话必须保留
    assert!(dir.join("unrelated.meta.json").exists());
    assert!(dir.join("unrelated.jsonl").exists());
}

#[test]
fn clear_conversation_keeps_metadata_but_drops_messages() {
    let sandbox = Sandbox::new("history-clear");
    create_conversation("s1", PROJECT, json!({ "sessionId": "s1", "title": "标题" })).unwrap();
    append_message("s1", PROJECT, &user_message("hi", "u1"), None).unwrap();
    clear_conversation("s1", PROJECT).unwrap();

    assert!(load_messages("s1", PROJECT).is_empty());
    assert_eq!(load_metadata("s1", PROJECT).unwrap()["title"], "标题");
    assert!(sandbox.conversation_dir(PROJECT).join("s1.jsonl").is_file());
}

#[test]
fn append_message_records_uuid_parent_and_timestamp() {
    let _sandbox = Sandbox::new("history-append");
    let first = append_message("s1", PROJECT, &user_message("hi", "u1"), None).unwrap();
    assert_eq!(first, "u1");

    let second = append_message("s1", PROJECT, &user_message("again", "u2"), Some(&first)).unwrap();
    assert_eq!(second, "u2");

    let records: Vec<Value> = std::fs::read_to_string(messages_path("s1", PROJECT).unwrap())
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(records.len(), 2);
    assert!(records[0]["parentUuid"].is_null());
    assert_eq!(records[1]["parentUuid"], "u1");
    assert!(records[0]["timestamp"].as_u64().unwrap() > 1_600_000_000_000);
    // 落盘是「信封 + 消息」两层：信封带 uuid/parentUuid/timestamp，消息是内部消息本体
    assert_eq!(records[0]["message"]["uuid"], "u1");
    assert_eq!(records[0]["message"]["message"]["content"], "hi");

    // 读回来的是内部消息本体
    let loaded = load_messages("s1", PROJECT);
    assert_eq!(loaded.len(), 2);
    assert_eq!(loaded[0]["uuid"], "u1");
    assert_eq!(loaded[0]["message"]["content"], "hi");
    assert_eq!(loaded[1]["message"]["content"], "again");
}

#[test]
fn append_message_generates_a_uuid_when_absent() {
    let _sandbox = Sandbox::new("history-append-uuid");
    let message = json!({ "type": "user", "message": { "role": "user", "content": "hi" } });
    let uuid = append_message("s1", PROJECT, &message, None).unwrap();
    assert!(uuid.starts_with("s1_"), "got {uuid}");
    // 生成的 uuid 落在信封上；入参没有 uuid 时内部消息本体不带
    let raw: Value = serde_json::from_str(
        std::fs::read_to_string(messages_path("s1", PROJECT).unwrap())
            .unwrap()
            .trim(),
    )
    .unwrap();
    assert_eq!(raw["uuid"], uuid);
}

#[test]
fn load_messages_returns_empty_without_a_file() {
    let _sandbox = Sandbox::new("history-load-empty");
    assert!(load_messages("nope", PROJECT).is_empty());
}

#[test]
fn load_messages_skips_blank_and_malformed_lines() {
    let sandbox = Sandbox::new("history-load-lines");
    let dir = sandbox.conversation_dir(PROJECT);
    let record = json!({
        "uuid": "u1",
        "parentUuid": Value::Null,
        "timestamp": 1,
        "message": { "type": "user", "message": { "role": "user", "content": "hi" } },
    });
    std::fs::write(
        dir.join("s1.jsonl"),
        format!("{record}\n\n   \n{{ broken\n"),
    )
    .unwrap();

    let messages = load_messages("s1", PROJECT);
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0]["message"]["content"], "hi");
}

#[test]
fn load_messages_replays_tool_use_updates_in_order() {
    let sandbox = Sandbox::new("history-replay");
    let dir = sandbox.conversation_dir(PROJECT);
    let assistant = json!({
        "uuid": "a1",
        "timestamp": 1,
        "message": {
            "type": "assistant",
            "message": {
                "role": "assistant",
                "content": [
                    { "type": "tool_use", "id": "t1", "name": "Bash", "input": { "command": "old", "description": "test command" } },
                    { "type": "tool_use", "id": "t2", "name": "Read", "input": {} }
                ]
            }
        }
    });
    let update_one = json!({
        "type": "tool_use_update", "toolUseId": "t1",
        "input": { "command": "new", "description": "test command" }, "meta": { "status": "running" }
    });
    let update_two = json!({
        "type": "tool_use_update", "toolUseId": "t2",
        "input": { "file_path": "a.txt" }
    });
    // tool_use_update 出现在消息之后，仍要覆盖前面的 block
    let lines = format!("{assistant}\n{update_one}\n{update_two}\n");
    std::fs::write(dir.join("s1.jsonl"), lines).unwrap();

    let messages = load_messages("s1", PROJECT);
    assert_eq!(messages.len(), 1, "更新记录本身不是消息: {messages:?}");
    let blocks = messages[0]["message"]["content"].as_array().unwrap();
    assert_eq!(blocks[0]["input"]["command"], "new");
    assert_eq!(blocks[0]["_meta"]["status"], "running");
    assert_eq!(blocks[1]["input"]["file_path"], "a.txt");
}

#[test]
fn load_messages_rebuilds_the_chain_by_parent_uuid() {
    let sandbox = Sandbox::new("history-chain-bfs");
    let dir = sandbox.conversation_dir(PROJECT);
    // 行序与链序不同：b 先于父节点 a 写入
    let lines = [
        json!({ "uuid": "b", "parentUuid": "a", "timestamp": 2, "message": { "type": "assistant", "marker": "b" } }),
        json!({ "uuid": "a", "parentUuid": Value::Null, "timestamp": 1, "message": { "type": "user", "marker": "a" } }),
        json!({ "uuid": "c", "parentUuid": "b", "timestamp": 3, "message": { "type": "user", "marker": "c" } }),
    ];
    std::fs::write(
        dir.join("s1.jsonl"),
        lines
            .iter()
            .map(|line| format!("{line}\n"))
            .collect::<String>(),
    )
    .unwrap();

    let loaded = load_messages("s1", PROJECT);
    let markers: Vec<&str> = loaded
        .iter()
        .map(|message| message["marker"].as_str().unwrap())
        .collect();
    assert_eq!(markers, ["a", "b", "c"]);
}

#[test]
fn load_messages_orders_siblings_by_timestamp_in_breadth_first_order() {
    let sandbox = Sandbox::new("history-chain-siblings");
    let dir = sandbox.conversation_dir(PROJECT);
    let lines = [
        json!({ "uuid": "a", "parentUuid": Value::Null, "timestamp": 1, "message": { "marker": "a" } }),
        json!({ "uuid": "c", "parentUuid": "a", "timestamp": 3, "message": { "marker": "c" } }),
        json!({ "uuid": "b", "parentUuid": "a", "timestamp": 2, "message": { "marker": "b" } }),
        json!({ "uuid": "d", "parentUuid": "b", "timestamp": 4, "message": { "marker": "d" } }),
    ];
    std::fs::write(
        dir.join("s1.jsonl"),
        lines
            .iter()
            .map(|line| format!("{line}\n"))
            .collect::<String>(),
    )
    .unwrap();

    let loaded = load_messages("s1", PROJECT);
    let markers: Vec<&str> = loaded
        .iter()
        .map(|message| message["marker"].as_str().unwrap())
        .collect();
    // BFS：a → b、c（按时间）→ d；若按文件序会得到 a、c、b、d
    assert_eq!(markers, ["a", "b", "c", "d"]);
}

#[test]
fn load_messages_degrades_missing_parents_to_roots() {
    let sandbox = Sandbox::new("history-chain-missing-parent");
    let dir = sandbox.conversation_dir(PROJECT);
    let lines = [
        json!({ "uuid": "a", "parentUuid": Value::Null, "timestamp": 1, "message": { "marker": "a" } }),
        json!({ "uuid": "x", "parentUuid": "ghost", "timestamp": 2, "message": { "marker": "x" } }),
        json!({ "uuid": "b", "parentUuid": "x", "timestamp": 3, "message": { "marker": "b" } }),
    ];
    std::fs::write(
        dir.join("s1.jsonl"),
        lines
            .iter()
            .map(|line| format!("{line}\n"))
            .collect::<String>(),
    )
    .unwrap();

    let loaded = load_messages("s1", PROJECT);
    let markers: Vec<&str> = loaded
        .iter()
        .map(|message| message["marker"].as_str().unwrap())
        .collect();
    assert_eq!(markers, ["a", "x", "b"]);
}

#[test]
fn load_messages_repairs_self_referencing_recovered_tool_results() {
    let sandbox = Sandbox::new("history-chain-self-ref");
    let dir = sandbox.conversation_dir(PROJECT);
    let assistant = json!({
        "uuid": "a1",
        "parentUuid": Value::Null,
        "timestamp": 1,
        "message": {
            "type": "assistant",
            "marker": "a1",
            "message": {
                "role": "assistant",
                "content": [{ "type": "tool_use", "id": "call_1", "name": "Bash", "input": {} }]
            }
        }
    });
    // 旧版本 bug：恢复消息落盘时 parentUuid === 自身 uuid，BFS 到不了
    let recovered = json!({
        "uuid": "r1",
        "parentUuid": "r1",
        "timestamp": 2,
        "message": {
            "type": "user",
            "marker": "r1",
            "message": {
                "role": "user",
                "content": [{ "type": "tool_result", "tool_use_id": "call_1", "content": "ok" }]
            }
        }
    });
    std::fs::write(dir.join("s1.jsonl"), format!("{assistant}\n{recovered}\n")).unwrap();

    let messages = load_messages("s1", PROJECT);
    let markers: Vec<&str> = messages
        .iter()
        .map(|message| message["marker"].as_str().unwrap())
        .collect();
    assert_eq!(markers, ["a1", "r1"], "自引用修复后应能从根节点到达");
}

#[test]
fn load_messages_keeps_first_position_for_duplicate_uuids() {
    let sandbox = Sandbox::new("history-chain-duplicate-uuid");
    let dir = sandbox.conversation_dir(PROJECT);
    let lines = [
        json!({ "uuid": "a", "parentUuid": Value::Null, "timestamp": 1, "message": { "marker": "a-old" } }),
        json!({ "uuid": "b", "parentUuid": "a", "timestamp": 2, "message": { "marker": "b" } }),
        json!({ "uuid": "a", "parentUuid": Value::Null, "timestamp": 3, "message": { "marker": "a-new" } }),
    ];
    std::fs::write(
        dir.join("s1.jsonl"),
        lines
            .iter()
            .map(|line| format!("{line}\n"))
            .collect::<String>(),
    )
    .unwrap();

    let loaded = load_messages("s1", PROJECT);
    let markers: Vec<&str> = loaded
        .iter()
        .map(|message| message["marker"].as_str().unwrap())
        .collect();
    assert_eq!(markers, ["a-new", "b"]);
}

/// 行为对照表数据在 `core-rs/fixtures/historyChain.json`：
/// 用同一组 jsonl 行跑链重建，断言消息顺序逐项一致。
/// 运行方式：`npm run test:all -- history-chain-parity`。
#[test]
fn load_messages_matches_the_chain_fixture() {
    const FIXTURE: &str = include_str!("../fixtures/historyChain.json");
    let fixture: Value = serde_json::from_str(FIXTURE).expect("parse historyChainParity.json");
    let cases = fixture["cases"].as_array().expect("cases");
    assert!(!cases.is_empty());
    for case in cases {
        let name = case["name"].as_str().unwrap_or("");
        let mut text = String::new();
        for line in case["lines"].as_array().expect("lines") {
            match line {
                Value::String(raw) => text.push_str(raw),
                other => text.push_str(&serde_json::to_string(other).unwrap()),
            }
            text.push('\n');
        }
        let messages = parse_messages(&text);
        let markers: Vec<String> = messages
            .iter()
            .map(|message| {
                message
                    .get("marker")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string()
            })
            .collect();
        let expected: Vec<String> = case["expected"]
            .as_array()
            .expect("expected")
            .iter()
            .map(|value| value.as_str().unwrap_or("").to_string())
            .collect();
        assert_eq!(markers, expected, "case: {name}");
    }
}

#[test]
fn tool_use_updates_merge_meta_instead_of_replacing_it() {
    let sandbox = Sandbox::new("history-replay-meta-merge");
    let dir = sandbox.conversation_dir(PROJECT);
    let assistant = json!({
        "uuid": "a1",
        "timestamp": 1,
        "message": {
            "type": "assistant",
            "message": {
                "role": "assistant",
                "content": [
                    {
                        "type": "tool_use", "id": "t1", "name": "Bash", "input": {},
                        "_meta": { "toolCallTimestamp": 111 }
                    }
                ]
            }
        }
    });
    // 第二条只带 confirmTimestamp：必须与已有 toolCallTimestamp 合并而不是覆盖
    let first = json!({
        "type": "tool_use_update", "toolUseId": "t1", "meta": { "status": "running" }
    });
    let second = json!({
        "type": "tool_use_update", "toolUseId": "t1", "meta": { "confirmTimestamp": 222 }
    });
    std::fs::write(
        dir.join("s1.jsonl"),
        format!("{assistant}\n{first}\n{second}\n"),
    )
    .unwrap();

    let messages = load_messages("s1", PROJECT);
    let meta = &messages[0]["message"]["content"][0]["_meta"];
    assert_eq!(meta["toolCallTimestamp"], 111);
    assert_eq!(meta["status"], "running");
    assert_eq!(meta["confirmTimestamp"], 222);
}

#[test]
fn tool_use_update_without_id_is_ignored() {
    let sandbox = Sandbox::new("history-replay-no-id");
    let dir = sandbox.conversation_dir(PROJECT);
    std::fs::write(
        dir.join("s1.jsonl"),
        format!(
            "{}\n{}\n",
            json!({ "type": "tool_use_update", "input": {} }),
            json!({ "type": "tool_use_update" })
        ),
    )
    .unwrap();
    assert!(load_messages("s1", PROJECT).is_empty());
}

#[test]
fn ensure_tool_results_backfills_missing_tool_results_in_memory() {
    // assistant 已落盘 tool_use，但进程崩溃导致
    // tool_result 缺失时，恢复出的消息必须补一条「会话中断」的取消结果，否则下一轮
    // Anthropic 请求会因 tool_use 没有配对 tool_result 而 400。
    let mut messages = vec![
        user_message("hi", "u1"),
        json!({
            "type": "assistant",
            "uuid": "a1",
            "message": {
                "role": "assistant",
                "content": [
                    { "type": "text", "text": "查一下" },
                    { "type": "tool_use", "id": "call_1", "name": "Bash", "input": { "command": "ls", "description": "test command" } },
                ],
            },
        }),
    ];
    ensure_tool_results(&mut messages);
    assert_eq!(messages.len(), 3);
    let recovered = &messages[2];
    assert_eq!(recovered["type"], "user");
    assert_eq!(recovered["parentUuid"], "a1");
    assert!(recovered["uuid"]
        .as_str()
        .unwrap()
        .starts_with("tool_recovered_"));
    let block = &recovered["message"]["content"][0];
    assert_eq!(block["type"], "tool_result");
    assert_eq!(block["tool_use_id"], "call_1");
    assert_eq!(block["is_canceled"], true);
    assert_eq!(
        block["content"],
        "[Previous session interrupted] Tool \"Bash\" was canceled before execution."
    );
}

#[test]
fn ensure_tool_results_keeps_completed_tool_uses_untouched() {
    let mut messages = vec![
        json!({
            "type": "assistant",
            "uuid": "a1",
            "message": {
                "role": "assistant",
                "content": [
                    { "type": "tool_use", "id": "call_1", "name": "Bash", "input": {} },
                    { "type": "tool_use", "id": "call_2", "name": "Read", "input": {} },
                ],
            },
        }),
        json!({
            "type": "user",
            "message": {
                "role": "user",
                "content": [{ "type": "tool_result", "tool_use_id": "call_1", "content": "ok" }],
            },
        }),
    ];
    ensure_tool_results(&mut messages);
    // 只补缺失的 call_2
    assert_eq!(messages.len(), 3);
    let block = &messages[2]["message"]["content"][0];
    assert_eq!(block["tool_use_id"], "call_2");
    assert_eq!(messages[2]["parentUuid"], "a1");
}

#[test]
fn ensure_tool_results_dedupes_repeated_tool_use_ids() {
    // 同一 id 重复出现只补一条 tool_result，
    // name / parentUuid 取最后一次写入，顺序仍按第一次出现的位置。
    let mut messages = vec![
        json!({
            "type": "assistant",
            "uuid": "a1",
            "message": {
                "role": "assistant",
                "content": [{ "type": "tool_use", "id": "call_1", "name": "Bash", "input": {} }],
            },
        }),
        json!({
            "type": "assistant",
            "uuid": "a2",
            "message": {
                "role": "assistant",
                "content": [{ "type": "tool_use", "id": "call_1", "name": "Read", "input": {} }],
            },
        }),
    ];
    ensure_tool_results(&mut messages);
    assert_eq!(messages.len(), 3, "重复 id 只补一条: {messages:?}");
    let recovered = &messages[2];
    assert_eq!(recovered["parentUuid"], "a2");
    assert_eq!(
        recovered["message"]["content"][0]["content"],
        "[Previous session interrupted] Tool \"Read\" was canceled before execution."
    );
}

#[test]
fn touch_metadata_refreshes_timestamp_and_count() {
    let _sandbox = Sandbox::new("history-touch");
    create_conversation(
        "s1",
        PROJECT,
        json!({ "sessionId": "s1", "messageCount": 0 }),
    )
    .unwrap();
    append_message("s1", PROJECT, &user_message("hi", "u1"), None).unwrap();
    append_message("s1", PROJECT, &user_message("again", "u2"), None).unwrap();

    touch_metadata(
        "s1",
        PROJECT,
        true,
        &SessionCreator::User,
        WorkViewStorage::Workspace,
    )
    .unwrap();
    let metadata = load_metadata("s1", PROJECT).unwrap();
    assert_eq!(metadata["messageCount"], 2);
    assert!(metadata["updatedAt"].as_u64().unwrap() > 1_600_000_000_000);
}

#[test]
fn touch_metadata_keeps_updated_at_for_background_messages() {
    // 只有用户主动发送的消息（`_userInitiated`）
    // 才刷新 updatedAt，后台自动消息（reminder / 子代理回复）不得把旧会话顶到列表最前。
    let _sandbox = Sandbox::new("history-touch-background");
    create_conversation(
        "s1",
        PROJECT,
        json!({ "sessionId": "s1", "messageCount": 0, "updatedAt": 111 }),
    )
    .unwrap();
    append_message("s1", PROJECT, &user_message("hi", "u1"), None).unwrap();

    touch_metadata(
        "s1",
        PROJECT,
        false,
        &SessionCreator::User,
        WorkViewStorage::Workspace,
    )
    .unwrap();
    let metadata = load_metadata("s1", PROJECT).unwrap();
    assert_eq!(metadata["messageCount"], 1);
    assert_eq!(metadata["updatedAt"], 111);
}

#[test]
fn save_once_message_keeps_a_single_slot_and_new_message_clears_it() {
    // 一个对话至多一条一次性通知：后到的覆盖先到的；新消息落盘即清空
    // （`docs/hosts/webview-ui.md` 第 2 节）。
    let _sandbox = Sandbox::new("history-once-slot");
    create_conversation(
        "s1",
        PROJECT,
        json!({ "sessionId": "s1", "messageCount": 0 }),
    )
    .unwrap();

    save_once_message(
        "s1",
        PROJECT,
        &json!({ "role": "system", "content": "第一条" }),
    )
    .unwrap();
    save_once_message(
        "s1",
        PROJECT,
        &json!({ "role": "system", "content": "第二条" }),
    )
    .unwrap();
    let metadata = load_metadata("s1", PROJECT).unwrap();
    assert_eq!(metadata[ONCE_MESSAGE_KEY]["content"], "第二条");
    assert_eq!(metadata[ONCE_MESSAGE_KEY]["role"], "system");

    append_message("s1", PROJECT, &user_message("hi", "u1"), None).unwrap();
    touch_metadata(
        "s1",
        PROJECT,
        true,
        &SessionCreator::User,
        WorkViewStorage::Workspace,
    )
    .unwrap();
    assert!(
        load_metadata("s1", PROJECT)
            .unwrap()
            .get(ONCE_MESSAGE_KEY)
            .is_none(),
        "新消息落盘后 once 槽位必须清空"
    );
}

#[test]
fn replace_messages_clears_once_message() {
    // 压缩 / 清空整批替换时间线：末位提示一并消失（`docs/features/compaction.md` FR-002）
    let _sandbox = Sandbox::new("history-once-replace");
    create_conversation(
        "s1",
        PROJECT,
        json!({ "sessionId": "s1", "messageCount": 0 }),
    )
    .unwrap();
    save_once_message(
        "s1",
        PROJECT,
        &json!({ "role": "system", "content": "压缩已排队" }),
    )
    .unwrap();

    replace_messages("s1", PROJECT, &[user_message("hi", "u1")]).unwrap();
    let metadata = load_metadata("s1", PROJECT).unwrap();
    assert_eq!(metadata["messageCount"], 1);
    assert!(
        metadata.get(ONCE_MESSAGE_KEY).is_none(),
        "整批替换后 once 槽位必须清空"
    );
}

#[test]
fn derive_title_uses_the_first_user_text() {
    let messages = vec![
        json!({ "type": "assistant", "message": { "content": "ignored" } }),
        json!({ "type": "user", "isMeta": true, "message": { "content": "跳过" } }),
        json!({ "type": "user", "message": { "content": "  修复登录 bug  " } }),
        json!({ "type": "user", "message": { "content": "第二条" } }),
    ];
    assert_eq!(derive_title(&messages).as_deref(), Some("修复登录 bug"));
}

#[test]
fn derive_title_joins_text_blocks_and_skips_empty_candidates() {
    // 多个 text block 用 `\n` 拼接（不是空格）。
    let messages = vec![
        json!({ "type": "user", "message": { "content": [] } }),
        json!({ "type": "user", "message": { "content": [{ "type": "image" }] } }),
        json!({ "type": "user", "message": { "content": [
            { "type": "text", "text": "第一段" },
            { "type": "image", "source": {} },
            { "type": "text", "text": "第二段" }
        ] } }),
    ];
    assert_eq!(derive_title(&messages).as_deref(), Some("第一段\n第二段"));
    assert!(derive_title(&[]).is_none());
    assert!(
        derive_title(&[json!({ "type": "assistant", "message": { "content": "x" } })]).is_none()
    );
}

#[test]
fn derive_title_falls_back_to_image_for_image_only_messages() {
    // 纯图片（无文本）时兜底 `Image`。
    let messages = vec![json!({ "type": "user", "message": { "content": [
        { "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "aGk=" } }
    ] } })];
    assert_eq!(derive_title(&messages).as_deref(), Some("Image"));

    // 没有可解析 dataUrl 的 image block 不算图片，标题取不到
    let bogus = vec![json!({ "type": "user", "message": { "content": [
        { "type": "image", "source": { "type": "url", "url": "x" } }
    ] } })];
    assert!(derive_title(&bogus).is_none());
}

#[test]
fn derive_title_uses_image_size_for_image_only_messages() {
    // 仅图片时优先用消息顶层 `imageSizes`
    // 里第一张有宽高的图片生成 `Image[<w>*<h>]`。
    let messages = vec![json!({
        "type": "user",
        "message": { "content": [
            { "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "aGk=" } }
        ] },
        "imageSizes": [{ "width": 800, "height": 600 }],
    })];
    assert_eq!(derive_title(&messages).as_deref(), Some("Image[800*600]"));

    // 宽高缺失（或为假值）时退化为 `Image`
    let no_size = vec![json!({
        "type": "user",
        "message": { "content": [
            { "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "aGk=" } }
        ] },
        "imageSizes": [{ "width": 0, "height": 0 }],
    })];
    assert_eq!(derive_title(&no_size).as_deref(), Some("Image"));

    // `imageSizes` 只与**有效图片**（能解析出 dataUrl 的块）按顺序对应：
    // 第一个块没有 dataUrl，不占位；有效图片是第 1 张 → 用 `imageSizes[0]`。
    let aligned = vec![json!({
        "type": "user",
        "message": { "content": [
            { "type": "image", "source": { "type": "url", "url": "x" } },
            { "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "aGk=" } }
        ] },
        "imageSizes": [{ "width": 10, "height": 20 }, { "width": 800, "height": 600 }],
    })];
    assert_eq!(derive_title(&aligned).as_deref(), Some("Image[10*20]"));

    // `imageSizes[0]` 缺失/为 null 时，有效图片的第 1 张没有尺寸 → 退化 `Image`
    // （下标按有效图片对齐，不能拿 `imageSizes[1]` 去配第 1 张图）
    let misaligned = vec![json!({
        "type": "user",
        "message": { "content": [
            { "type": "image", "source": { "type": "url", "url": "x" } },
            { "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "aGk=" } }
        ] },
        "imageSizes": [null, { "width": 800, "height": 600 }],
    })];
    assert_eq!(derive_title(&misaligned).as_deref(), Some("Image"));

    // 文本优先于图片尺寸
    let with_text = vec![json!({
        "type": "user",
        "message": { "content": [
            { "type": "text", "text": "看这张图" },
            { "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "aGk=" } }
        ] },
        "imageSizes": [{ "width": 800, "height": 600 }],
    })];
    assert_eq!(derive_title(&with_text).as_deref(), Some("看这张图"));
}

#[test]
fn derive_title_truncates_to_fifty_characters() {
    let text = "字".repeat(80);
    let messages = vec![json!({ "type": "user", "message": { "content": text } })];
    let title = derive_title(&messages).unwrap();
    assert_eq!(title.chars().count(), 50);
}

/// 第 50 个 UTF-16 code unit 落在代理对中间时，标题必须在边界前停住，既不切开代理对，
/// 也不产出孤立代理项——宿主侧 `buildConversationTitle` 用 `surrogateSafeHeadEnd` 对齐到
/// 同一口径（specs/defects/conversation-title-truncates-surrogate-pair.md）。
#[test]
fn derive_title_never_splits_a_surrogate_pair() {
    // 49 个 ASCII + 1 个占 2 个 code unit 的字符：整对放不下 → 只保留 49 个单元
    let text = format!("{}😀 tail", "a".repeat(49));
    let messages = vec![json!({ "type": "user", "message": { "content": text } })];
    let title = derive_title(&messages).unwrap();
    assert_eq!(title, "a".repeat(49));
    assert!(!title
        .chars()
        .any(|ch| (0xD800..=0xDFFF).contains(&(ch as u32))));

    // 48 个 ASCII + 同一个字符：整对放得下 → 完整保留
    let fits = format!("{}😀 tail", "a".repeat(48));
    let messages = vec![json!({ "type": "user", "message": { "content": fits } })];
    let title = derive_title(&messages).unwrap();
    assert_eq!(title, format!("{}😀", "a".repeat(48)));
}

#[test]
fn count_messages_excludes_stream_events_and_tool_use_updates() {
    // `tool_use_update` 只回放更新、不算消息。
    let messages = vec![
        json!({ "type": "user" }),
        json!({ "type": "assistant" }),
        json!({ "type": "stream_event" }),
        json!({ "type": "stream_request_start" }),
        json!({ "type": "tombstone" }),
        json!({ "type": "tool_use_update" }),
        json!({}),
    ];
    assert_eq!(count_messages(&messages), 3);
    assert_eq!(count_messages(&[]), 0);
}

#[test]
fn project_of_session_scans_the_conversation_directories() {
    let sandbox = Sandbox::new("history-project-of");
    assert!(project_of_session("s1").is_none());

    create_conversation(
        "s1",
        PROJECT,
        json!({ "sessionId": "s1", "project": PROJECT }),
    )
    .unwrap();
    assert_eq!(project_of_session("s1").as_deref(), Some(PROJECT));

    // meta 存在但没有 project 字段
    create_conversation("s2", PROJECT, json!({ "sessionId": "s2" })).unwrap();
    assert_eq!(project_of_session("s2"), None);
    assert!(sandbox.home.exists());
}

#[test]
fn model_ref_reads_flat_fields_then_context() {
    let _sandbox = Sandbox::new("history-model-ref");
    assert_eq!(model_ref_of_session("missing", PROJECT), (None, None));

    create_conversation(
        "s1",
        PROJECT,
        json!({ "sessionId": "s1", "model": "m-flat", "provider": "p-flat" }),
    )
    .unwrap();
    assert_eq!(
        model_ref_of_session("s1", PROJECT),
        (Some("p-flat".to_string()), Some("m-flat".to_string()))
    );

    create_conversation(
        "s2",
        PROJECT,
        json!({ "sessionId": "s2", "context": { "model": "m-ctx", "provider": "p-ctx" } }),
    )
    .unwrap();
    assert_eq!(
        model_ref_of_session("s2", PROJECT),
        (Some("p-ctx".to_string()), Some("m-ctx".to_string()))
    );

    // 只有 model、没有 provider：对齐 `modelRefOf`——整个模型身份视为未登记
    // （否则会拿旧模型去配当前活动 provider，与默认模型回退口径不一致）
    create_conversation(
        "s3",
        PROJECT,
        json!({ "sessionId": "s3", "model": "m-only" }),
    )
    .unwrap();
    assert_eq!(model_ref_of_session("s3", PROJECT), (None, None));

    // provider 为空串 / 只有空白同样未登记；provider 有值、model 缺省时 model 为空串
    create_conversation(
        "s4",
        PROJECT,
        json!({ "sessionId": "s4", "provider": "  ", "model": "m-only" }),
    )
    .unwrap();
    assert_eq!(model_ref_of_session("s4", PROJECT), (None, None));

    create_conversation(
        "s5",
        PROJECT,
        json!({ "sessionId": "s5", "provider": "  p-trim  ", "model": "  m-trim  " }),
    )
    .unwrap();
    assert_eq!(
        model_ref_of_session("s5", PROJECT),
        (Some("p-trim".to_string()), Some("m-trim".to_string()))
    );

    create_conversation(
        "s6",
        PROJECT,
        json!({ "sessionId": "s6", "provider": "p-only" }),
    )
    .unwrap();
    assert_eq!(
        model_ref_of_session("s6", PROJECT),
        (Some("p-only".to_string()), Some(String::new()))
    );
}

#[test]
fn update_context_writes_nested_context_and_flattens_model_identity() {
    let _sandbox = Sandbox::new("history-update-context");
    // 没有 meta.json 时兜底建档（specs/defects/session-config-lost-before-first-message）：
    // 首条消息前切配置也要能从对话恢复；建档带 user 归属（specs/025 FR-002）
    update_context(
        "missing",
        PROJECT,
        &[json!({ "key": "model", "value": "m" })],
    )
    .unwrap();
    let fallback = load_metadata("missing", PROJECT).expect("配置更新应兜底建档");
    assert_eq!(fallback["creator"], json!({ "kind": "user" }));
    assert_eq!(fallback["context"]["model"], "m");
    assert_eq!(fallback["model"], "m", "模型身份保持顶层扁平双写");

    create_conversation("s1", PROJECT, json!({ "sessionId": "s1" })).unwrap();
    update_context(
        "s1",
        PROJECT,
        &[
            json!({ "key": "model", "value": "m1" }),
            json!({ "key": "provider", "value": "p1" }),
            json!({ "key": "agentMode", "value": "auto" }),
            json!({ "value": "no key" }),
            json!({ "key": "noValue" }),
        ],
    )
    .unwrap();

    let metadata = load_metadata("s1", PROJECT).unwrap();
    assert_eq!(metadata["context"]["model"], "m1");
    assert_eq!(metadata["context"]["provider"], "p1");
    assert_eq!(metadata["context"]["agentMode"], "auto");
    assert_eq!(metadata["context"]["noValue"], Value::Null);
    // 模型身份在顶层保持扁平，供会话列表直接读取
    assert_eq!(metadata["model"], "m1");
    assert_eq!(metadata["provider"], "p1");
    assert!(metadata.get("agentMode").is_none());
}

#[test]
fn update_context_creates_the_context_object_when_absent() {
    let _sandbox = Sandbox::new("history-update-context-new");
    create_conversation("s1", PROJECT, json!({ "sessionId": "s1" })).unwrap();
    update_context(
        "s1",
        PROJECT,
        &[json!({ "key": "currentFile", "value": "a.ts" })],
    )
    .unwrap();
    assert_eq!(
        load_metadata("s1", PROJECT).unwrap()["context"]["currentFile"],
        "a.ts"
    );
}

/// 宿主（TS）用 JS 的 `String.slice` 截断工具输出预览时可能切开代理对，
/// 于是历史行里出现 `"\ude00"`。serde_json 是严格解析器，不清洗会**整行丢弃**——
/// 表现为 Rust Core 打开会话后少消息 / 元数据读不出来。
#[test]
fn load_messages_reads_lines_with_lone_surrogate_escapes() {
    let sandbox = Sandbox::new("history-lone-surrogate");
    let dir = sandbox.conversation_dir(PROJECT);
    // 直接写原始文本：合法行 + 带 `\ude00` 的行（等价于 JSON.stringify 的输出）
    let broken = concat!(
        r#"{"uuid":"u1","parentUuid":null,"timestamp":1,"#,
        r#""message":{"type":"user","message":{"role":"user","content":"hi"}}}"#,
        "\n",
        r#"{"uuid":"u2","parentUuid":"u1","timestamp":2,"#,
        r#""message":{"type":"user","message":{"role":"user","content":"emoji \ude00"}}}"#,
        "\n",
    );
    std::fs::write(dir.join("s1.jsonl"), broken).unwrap();

    // 严格解析器单独看第二行会失败（这就是不加清洗时的行为）
    assert!(serde_json::from_str::<Value>(broken.lines().nth(1).unwrap()).is_err());

    let messages = load_messages("s1", PROJECT);
    assert_eq!(messages.len(), 2, "坏行不应被丢掉：{messages:?}");
    assert_eq!(messages[0]["message"]["content"], "hi");
    let content = messages[1]["message"]["content"].as_str().unwrap();
    assert!(content.starts_with("emoji "), "got {content:?}");
    assert!(content.ends_with('\u{FFFD}'), "got {content:?}");
}

#[test]
fn load_metadata_reads_files_with_lone_surrogate_escapes() {
    let sandbox = Sandbox::new("history-lone-surrogate-meta");
    let dir = sandbox.conversation_dir(PROJECT);
    let broken = concat!(
        r#"{"sessionId":"s1","title":"带 emoji \ude00 的标题","#,
        r#""project":"D:/repo/demo"}"#,
    );
    std::fs::write(dir.join("s1.meta.json"), broken).unwrap();

    let metadata = load_metadata("s1", PROJECT).expect("清洗后应能读出元数据");
    assert_eq!(metadata["sessionId"], "s1");
    assert_eq!(metadata["title"], "带 emoji \u{FFFD} 的标题");
}

/// 会话文件由多进程共写，异常退出可能留下半截多字节序列（无效 UTF-8 字节）。
/// Node 侧 `readFile(path, 'utf8')` 的宽松解码只损失一个替换字符；
/// Rust 侧 `read_to_string` 严格校验会让**整个会话**被当成空——这里锁住宽松口径。
#[test]
fn load_messages_replaces_invalid_utf8_bytes_instead_of_dropping_the_file() {
    let sandbox = Sandbox::new("history-invalid-utf8");
    let dir = sandbox.conversation_dir(PROJECT);
    // 第二行 content 里塞一个孤立的 0xE4（三字节序列的头，后面没跟续字节）
    let mut bytes: Vec<u8> = Vec::new();
    bytes.extend_from_slice(
        br#"{"uuid":"u1","parentUuid":null,"timestamp":1,"message":{"type":"user","message":{"role":"user","content":"ok"}}}"#,
    );
    bytes.push(b'\n');
    bytes.extend_from_slice(
        br#"{"uuid":"u2","parentUuid":"u1","timestamp":2,"message":{"type":"user","message":{"role":"user","content":"a"#,
    );
    bytes.push(0xE4);
    bytes.extend_from_slice(br#"b"}}}"#);
    bytes.push(b'\n');
    std::fs::write(dir.join("s1.jsonl"), bytes).unwrap();

    // 严格解码单独看这个文件会失败（这就是 read_to_string 的行为）
    let raw = std::fs::read(dir.join("s1.jsonl")).unwrap();
    assert!(String::from_utf8(raw).is_err());

    let messages = load_messages("s1", PROJECT);
    assert_eq!(
        messages.len(),
        2,
        "无效字节只损失一个替换字符，不该丢整个会话：{messages:?}"
    );
    assert_eq!(messages[0]["message"]["content"], "ok");
    assert_eq!(messages[1]["message"]["content"], "a\u{FFFD}b");
}

#[test]
fn load_metadata_replaces_invalid_utf8_bytes() {
    let sandbox = Sandbox::new("history-invalid-utf8-meta");
    let dir = sandbox.conversation_dir(PROJECT);
    let mut bytes: Vec<u8> = Vec::new();
    bytes.extend_from_slice(br#"{"sessionId":"s1","title":"a"#);
    bytes.push(0xFF);
    bytes.extend_from_slice(br#"b","project":"D:/repo/demo"}"#);
    std::fs::write(dir.join("s1.meta.json"), bytes).unwrap();

    let metadata = load_metadata("s1", PROJECT).expect("宽松解码后应能读出元数据");
    assert_eq!(metadata["sessionId"], "s1");
    assert_eq!(metadata["title"], "a\u{FFFD}b");
}

#[test]
fn conversation_list_excludes_workspace_manifest() {
    // 工作区清单（workspace.meta.json）不是会话，
    // 混进列表会渲染成「(未命名对话) NaN/NaN/NaN」的幽灵条目
    let sandbox = Sandbox::new("history-list-manifest");
    // 调用只为触发 ensure 写入 workspace.meta.json，路径本身用不上
    sandbox.conversation_dir(PROJECT);
    create_conversation("s1", PROJECT, json!({ "sessionId": "s1", "title": "s1" })).unwrap();
    append_message("s1", PROJECT, &user_message("hi", "u1"), None).unwrap();
    // messageCount 由引擎在 append 后刷新（append_message 本身不写 meta）；
    // messageCount == 0 的空对话不进列表
    touch_metadata(
        "s1",
        PROJECT,
        true,
        &SessionCreator::User,
        WorkViewStorage::Workspace,
    )
    .unwrap();

    let list = load_conversation_list(Some(PROJECT));
    assert_eq!(list.len(), 1, "清单不能混进会话列表：{list:?}");
    assert_eq!(list[0]["sessionId"], "s1");
}

/// 列表条目必须带两个数字时间戳：宿主按数字格式化相对时间，缺任一项就渲染成
/// `NaN/NaN/NaN`（specs/defects/conversation-list-nan-from-missing-meta-timestamps）。
///
/// 存量 Spin 会话的 meta.json 实测形态：只有 `title` / `workMode` / `messageCount`，
/// `createdAt` 与 `updatedAt` 都不在盘上。
#[test]
fn conversation_list_fills_timestamps_for_legacy_metadata() {
    let sandbox = Sandbox::new("history-list-legacy-timestamps");
    let dir = sandbox.conversation_dir(PROJECT);
    std::fs::write(
        dir.join("s1.meta.json"),
        serde_json::to_string(&json!({
            "sessionId": "s1",
            "project": PROJECT,
            "title": "Spin Design",
            "workMode": "spin",
            "messageCount": 33,
            "creator": { "kind": "user" },
        }))
        .unwrap(),
    )
    .unwrap();

    let list = load_conversation_list(Some(PROJECT));
    let entry = list
        .iter()
        .find(|item| item["sessionId"] == "s1")
        .unwrap_or_else(|| panic!("列表应包含该会话：{list:?}"));
    let created = entry["createdAt"]
        .as_u64()
        .unwrap_or_else(|| panic!("createdAt 必须是数字：{entry}"));
    let updated = entry["updatedAt"]
        .as_u64()
        .unwrap_or_else(|| panic!("updatedAt 必须是数字：{entry}"));
    assert!(created > 0 && updated > 0, "时间戳必须是真实毫秒：{entry}");
    assert!(created <= updated, "createdAt 不得晚于 updatedAt：{entry}");
}

/// 任何写入 meta.json 的路径落盘后都带 `createdAt` / `updatedAt`：
/// 补齐职责收在唯一写入点，调用方不各自记着写。
///
/// 这里直接读原始文件，绕开读取侧的存量补齐。
#[test]
fn metadata_writes_land_both_timestamps() {
    let sandbox = Sandbox::new("history-write-timestamps");
    let dir = sandbox.conversation_dir(PROJECT);
    let read_raw = |session_id: &str| -> Value {
        let text = std::fs::read_to_string(dir.join(format!("{session_id}.meta.json"))).unwrap();
        serde_json::from_str(&text).unwrap()
    };

    // (a) 首条消息前的配置兜底建档（update_context 的 fallback 只写 sessionId / project / creator）
    update_context(
        "bootstrap",
        PROJECT,
        &[json!({ "key": "webSearch", "value": false })],
    )
    .unwrap();
    let bootstrapped = read_raw("bootstrap");
    assert!(
        bootstrapped["createdAt"].as_u64().is_some()
            && bootstrapped["updatedAt"].as_u64().is_some(),
        "配置兜底建档必须带两个时间戳：{bootstrapped}"
    );

    // (b) 存量档案只有 updatedAt、没有 createdAt：后台消息的 touch 也要补上 createdAt，
    //     同时不得改写既有 updatedAt（后台消息不刷「最后消息时间」）
    std::fs::write(
        dir.join("s2.meta.json"),
        serde_json::to_string(&json!({
            "sessionId": "s2",
            "project": PROJECT,
            "messageCount": 0,
            "updatedAt": 111,
        }))
        .unwrap(),
    )
    .unwrap();
    append_message("s2", PROJECT, &user_message("hi", "u1"), None).unwrap();
    touch_metadata(
        "s2",
        PROJECT,
        false,
        &SessionCreator::User,
        WorkViewStorage::Workspace,
    )
    .unwrap();

    let legacy = read_raw("s2");
    assert!(
        legacy["createdAt"].as_u64().is_some(),
        "存量档案的 createdAt 必须补齐：{legacy}"
    );
    assert_eq!(
        legacy["updatedAt"], 111,
        "后台消息不得改写 updatedAt：{legacy}"
    );
}

#[test]
fn delete_conversation_keeps_workspace_manifest() {
    // 闭包输入不含工作区清单——
    // 它没有 sessionId，混进闭包只会被当成名为 "workspace" 的会话删掉
    let sandbox = Sandbox::new("history-delete-manifest");
    let dir = sandbox.conversation_dir(PROJECT);
    create_conversation("s1", PROJECT, json!({ "sessionId": "s1" })).unwrap();
    append_message("s1", PROJECT, &user_message("hi", "u1"), None).unwrap();

    delete_conversation("s1", PROJECT).unwrap();
    assert!(!dir.join("s1.meta.json").exists());
    assert!(
        dir.join("workspace.meta.json").exists(),
        "清单不是会话，不能被删"
    );
}

#[test]
fn touch_metadata_persists_isolated_storage() {
    // 缺陷回归（specs/045 FR-001）：`conversationStarted` 只登记内存态，meta.json 由
    // 首条消息创建。建档时不写 `storage`，Core 重启后归属读不回来，隔离视图的对话
    // 就退回真实磁盘——用户看到的现象是「勾了隔离，改动照样落在磁盘上」。
    let _sandbox = Sandbox::new("history-storage-isolated");
    append_message("s1", PROJECT, &user_message("hi", "u1"), None).unwrap();
    touch_metadata(
        "s1",
        PROJECT,
        true,
        &SessionCreator::User,
        WorkViewStorage::Isolated,
    )
    .unwrap();

    let metadata = load_metadata("s1", PROJECT).unwrap();
    assert_eq!(
        metadata["storage"], "isolated",
        "建档必须写下归属：{metadata}"
    );
    assert_eq!(storage_of_session("s1"), WorkViewStorage::Isolated);
}

#[test]
fn touch_metadata_keeps_existing_storage() {
    // 归属只写一次：meta.json 里已有值一律保留。否则会话被重开、状态从默认值重建后
    // 再落一条消息，就会把 `isolated` 覆盖成 `workspace`，隔离视图静默失效。
    let _sandbox = Sandbox::new("history-storage-keep");
    create_conversation(
        "s1",
        PROJECT,
        json!({ "sessionId": "s1", "storage": "isolated" }),
    )
    .unwrap();
    append_message("s1", PROJECT, &user_message("hi", "u1"), None).unwrap();
    touch_metadata(
        "s1",
        PROJECT,
        true,
        &SessionCreator::User,
        WorkViewStorage::Workspace,
    )
    .unwrap();

    let metadata = load_metadata("s1", PROJECT).unwrap();
    assert_eq!(
        metadata["storage"], "isolated",
        "已有归属不得被覆盖：{metadata}"
    );
}

#[test]
fn storage_of_session_defaults_to_workspace_when_absent() {
    // 存量会话没有 `storage` 字段（该字段随 specs/045 引入）：读侧必须按真实工作区
    // 处理，与 `conversationStarted` 缺字段的口径一致。
    let _sandbox = Sandbox::new("history-storage-legacy");
    create_conversation("s1", PROJECT, json!({ "sessionId": "s1" })).unwrap();

    assert_eq!(storage_of_session("s1"), WorkViewStorage::Workspace);
    assert_eq!(storage_of_session("missing"), WorkViewStorage::Workspace);
}

#[test]
fn local_sub_agent_metadata_persists_inherited_storage() {
    // specs/058 FR-001：本地子代理的归属由创建路径传入并**落盘**（`meta.json` 的
    // `storage`）——重启后 `storage_of_session` 读的就是这一格，不向父会话追问。
    let _sandbox = Sandbox::new("history-sub-agent-storage");
    create_sub_agent_metadata(
        "sub_1",
        PROJECT,
        "子任务",
        "parent_1",
        "Master",
        None,
        None,
        WorkViewStorage::Isolated,
    )
    .unwrap();

    let metadata = load_metadata("sub_1", PROJECT).unwrap();
    assert_eq!(metadata["parentSessionId"], "parent_1");
    assert_eq!(
        metadata["storage"], "isolated",
        "继承来的归属必须落盘：{metadata}"
    );
    assert_eq!(storage_of_session("sub_1"), WorkViewStorage::Isolated);
}

#[test]
fn remote_sub_agent_metadata_is_always_workspace() {
    // specs/058 FR-001：跨工作区派发不继承发起方归属（叠加视图是发起方 Core 私有的
    // 事实），meta 显式写 `workspace` 而不是靠缺字段回落。
    let _sandbox = Sandbox::new("history-remote-agent-storage");
    create_remote_sub_agent_metadata(
        "sub_remote_1",
        PROJECT,
        "跨工作区",
        "Master",
        "HOST:/a",
        "origin_1",
        None,
        None,
    )
    .unwrap();

    let metadata = load_metadata("sub_remote_1", PROJECT).unwrap();
    assert_eq!(metadata["storage"], "workspace");
    assert!(metadata.get("parentSessionId").is_none());
    assert_eq!(
        storage_of_session("sub_remote_1"),
        WorkViewStorage::Workspace
    );
}

#[test]
fn legacy_sub_agent_metadata_keeps_workspace() {
    // specs/058 FR-005：改动前创建的本地子代理（meta 里已是 `workspace`）不追溯。
    // 归属一次写定，首条消息建档时同样不覆盖既有值。
    let _sandbox = Sandbox::new("history-legacy-sub-agent");
    create_sub_agent_metadata(
        "sub_legacy",
        PROJECT,
        "子任务",
        "parent_1",
        "Master",
        None,
        None,
        WorkViewStorage::Workspace,
    )
    .unwrap();
    append_message("sub_legacy", PROJECT, &user_message("hi", "u1"), None).unwrap();
    touch_metadata(
        "sub_legacy",
        PROJECT,
        true,
        &SessionCreator::User,
        WorkViewStorage::Isolated,
    )
    .unwrap();

    assert_eq!(
        load_metadata("sub_legacy", PROJECT).unwrap()["storage"],
        "workspace",
        "存量归属不得被首条消息改写"
    );
    assert_eq!(storage_of_session("sub_legacy"), WorkViewStorage::Workspace);
}

#[test]
fn compact_archive_appends_generations_instead_of_overwriting() {
    // 归档只增不改（specs/048 FR-001）：第二次压缩把第 2 代追加在末尾，
    // 第 1 代的记录逐字节保留。
    let _sandbox = Sandbox::new("history-archive-generations");
    create_conversation("s1", PROJECT, json!({ "sessionId": "s1" })).unwrap();
    let path = compact_archive_path("s1", PROJECT).unwrap();

    let first_generation = vec![
        user_message("第一代 1", "g1-a"),
        user_message("第一代 2", "g1-b"),
    ];
    let generation = append_compact_archive("s1", PROJECT, &first_generation).unwrap();
    assert_eq!(generation, 1, "首次压缩是第 1 代");
    let after_first = std::fs::read_to_string(&path).unwrap();

    let second_generation = vec![user_message("第二代 1", "g2-a")];
    let generation = append_compact_archive("s1", PROJECT, &second_generation).unwrap();
    assert_eq!(generation, 2, "代次 = 既有最大代次 + 1");

    let after_second = std::fs::read_to_string(&path).unwrap();
    assert!(
        after_second.starts_with(&after_first),
        "第 1 代记录必须逐字节不变：{after_second}"
    );

    let records = load_compact_archive_records("s1", PROJECT);
    assert_eq!(records.len(), 3, "两代记录都在");
    assert_eq!(
        records.iter().map(|r| r.generation).collect::<Vec<_>>(),
        vec![1, 1, 2]
    );
    assert_eq!(records[2].message["message"]["content"], "第二代 1");
}

#[test]
fn compact_archive_records_without_generation_read_as_the_first() {
    // 旧格式（改动前写下的归档）没有 `compactGeneration`：按第 1 代读，
    // 且升级后第一次压缩紧接着排第 2 代——不迁移、不改写旧行。
    let _sandbox = Sandbox::new("history-archive-legacy");
    create_conversation("s1", PROJECT, json!({ "sessionId": "s1" })).unwrap();
    let path = compact_archive_path("s1", PROJECT).unwrap();
    let legacy = json!({
        "uuid": "legacy-1",
        "parentUuid": Value::Null,
        "timestamp": 1u64,
        "message": user_message("旧格式原文", "legacy-1"),
    });
    std::fs::write(&path, format!("{legacy}\n")).unwrap();

    let records = load_compact_archive_records("s1", PROJECT);
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].generation, 1);

    let generation =
        append_compact_archive("s1", PROJECT, &[user_message("升级后第一条", "g2-a")]).unwrap();
    assert_eq!(generation, 2, "旧格式占用第 1 代");

    let text = std::fs::read_to_string(&path).unwrap();
    let first_line = text.lines().next().unwrap();
    assert_eq!(
        first_line,
        serde_json::to_string(&legacy).unwrap(),
        "旧行不被重写"
    );
}

#[test]
fn compact_archive_skips_half_written_lines() {
    // 进程在写一半时崩溃留下的半行不能毁掉整份归档，也不阻塞下一次追加。
    let _sandbox = Sandbox::new("history-archive-truncated");
    create_conversation("s1", PROJECT, json!({ "sessionId": "s1" })).unwrap();
    let path = compact_archive_path("s1", PROJECT).unwrap();
    append_compact_archive("s1", PROJECT, &[user_message("完整一条", "g1-a")]).unwrap();
    {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        writeln!(file, "{{\"uuid\":\"half\"").unwrap();
    }

    let records = load_compact_archive_records("s1", PROJECT);
    assert_eq!(records.len(), 1, "坏行跳过，完整行照常读出");
    assert_eq!(records[0].message["message"]["content"], "完整一条");

    let generation =
        append_compact_archive("s1", PROJECT, &[user_message("下一次压缩", "g2-a")]).unwrap();
    assert_eq!(generation, 2);
}

#[test]
fn search_conversation_content_only_matches_user_and_assistant_text_blocks() {
    let _sandbox = Sandbox::new("history-content-search-scope");
    create_conversation("s1", PROJECT, json!({ "sessionId": "s1" })).unwrap();
    append_message("s1", PROJECT, &user_message("第一条 缓存 缓存", "u1"), None).unwrap();
    let assistant = json!({
        "type": "assistant",
        "uuid": "a1",
        "message": {
            "role": "assistant",
            "content": [
                { "type": "thinking", "thinking": "思考里也有 缓存" },
                { "type": "text", "text": "正文里提到缓存一次" },
                { "type": "tool_use", "id": "t1", "name": "Bash", "input": { "command": "echo 缓存" } }
            ]
        }
    });
    append_message("s1", PROJECT, &assistant, Some("u1")).unwrap();
    let user_with_tool = json!({
        "type": "user",
        "uuid": "u2",
        "message": {
            "role": "user",
            "content": [
                { "type": "tool_result", "tool_use_id": "t1", "content": "工具输出 缓存" },
                { "type": "text", "text": "后续又问到 CACHE" }
            ]
        }
    });
    append_message("s1", PROJECT, &user_with_tool, Some("a1")).unwrap();
    append_message(
        "s1",
        PROJECT,
        &json!({
            "type": "system",
            "uuid": "sys1",
            "subtype": "compact_boundary",
            "message": { "role": "system", "content": "缓存" }
        }),
        Some("u2"),
    )
    .unwrap();
    append_message(
        "s1",
        PROJECT,
        &json!({
            "type": "user",
            "uuid": "sum1",
            "isCompactSummary": true,
            "message": { "role": "user", "content": "摘要里也有 缓存" }
        }),
        Some("sys1"),
    )
    .unwrap();
    append_message(
        "s1",
        PROJECT,
        &json!({
            "type": "user",
            "uuid": "silent1",
            "silent": true,
            "message": { "role": "user", "content": "静默 缓存" }
        }),
        Some("sum1"),
    )
    .unwrap();
    append_message(
        "s1",
        PROJECT,
        &json!({
            "type": "user",
            "uuid": "meta1",
            "isMeta": true,
            "message": { "role": "user", "content": "元消息 缓存" }
        }),
        Some("silent1"),
    )
    .unwrap();
    append_compact_archive("s1", PROJECT, &[user_message("归档里的 缓存", "arch-u1")]).unwrap();

    let (hits, total_hits) = search_conversation_content("s1", PROJECT, "缓存").unwrap();
    assert_eq!(total_hits, 2, "只计数用户 / 助手正文文本块");
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0]["messageId"], "u1");
    assert_eq!(hits[0]["role"], "user");
    assert_eq!(hits[0]["occurrences"], 2, "同一正文块多次出现只占一项");
    assert_eq!(hits[1]["messageId"], "a1");
    assert_eq!(hits[1]["role"], "assistant");
    assert_eq!(hits[1]["occurrences"], 1);

    // 大小写不敏感；用户数组 content 里的 text 块可命中
    let (case_hits, case_total) = search_conversation_content("s1", PROJECT, "cache").unwrap();
    assert_eq!(case_total, 1);
    assert_eq!(case_hits[0]["messageId"], "u2");
    assert_eq!(case_hits[0]["occurrences"], 1);

    // tool_use 入参 / tool_result / thinking / 摘要 / 归档里的词不命中
    for excluded in [
        "工具输出",
        "echo 缓存",
        "思考里也有",
        "摘要里也有",
        "归档里的",
    ] {
        let (_, total) = search_conversation_content("s1", PROJECT, excluded).unwrap();
        assert_eq!(total, 0, "排除内容不应命中: {excluded}");
    }
}

#[test]
fn search_conversation_content_caps_hits_at_limit_and_keeps_message_order() {
    let _sandbox = Sandbox::new("history-content-search-cap");
    create_conversation("s1", PROJECT, json!({ "sessionId": "s1" })).unwrap();
    let mut parent: Option<String> = None;
    for index in 0..8 {
        let uuid = format!("u{index}");
        let message = user_message(&format!("第 {index} 条 缓存"), &uuid);
        append_message("s1", PROJECT, &message, parent.as_deref()).unwrap();
        parent = Some(uuid);
    }

    let (hits, total_hits) = search_conversation_content("s1", PROJECT, "缓存").unwrap();
    assert_eq!(total_hits, 8);
    assert_eq!(hits.len(), CONTENT_SEARCH_HIT_LIMIT);
    let ids: Vec<&str> = hits
        .iter()
        .map(|hit| hit["messageId"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec!["u0", "u1", "u2", "u3", "u4"]);
}

#[test]
fn search_conversation_content_is_literal_and_handles_missing_or_bad_input() {
    let _sandbox = Sandbox::new("history-content-search-literal");
    create_conversation("s1", PROJECT, json!({ "sessionId": "s1" })).unwrap();
    append_message(
        "s1",
        PROJECT,
        &user_message("价格 a.b 与 aXb 都在这里", "u1"),
        None,
    )
    .unwrap();

    // 正则元字符按字面匹配，且查询首尾空白被忽略
    let (hits, total) = search_conversation_content("s1", PROJECT, "  a.b  ").unwrap();
    assert_eq!(total, 1);
    assert_eq!(hits[0]["occurrences"], 1);

    // 文件尚不存在（新会话未落盘）按空会话处理
    let (missing_hits, missing_total) =
        search_conversation_content("not-written-yet", PROJECT, "缓存").unwrap();
    assert!(missing_hits.is_empty());
    assert_eq!(missing_total, 0);

    // 非法 sessionId / 空查询请求返回 Err
    assert!(search_conversation_content("../evil", PROJECT, "缓存").is_err());
    assert!(search_conversation_content("s1", PROJECT, "   ").is_err());
}

#[test]
fn search_conversation_content_excludes_bash_and_subagent_auto_notifications() {
    let _sandbox = Sandbox::new("history-content-search-auto-origin");
    create_conversation("s1", PROJECT, json!({ "sessionId": "s1" })).unwrap();
    append_message(
        "s1",
        PROJECT,
        &json!({
            "type": "user",
            "uuid": "u1",
            "origin": "user",
            "message": { "role": "user", "content": "真实用户输入 专属词" }
        }),
        None,
    )
    .unwrap();
    append_message(
        "s1",
        PROJECT,
        &json!({
            "type": "assistant",
            "uuid": "a1",
            "message": {
                "role": "assistant",
                "content": [{ "type": "text", "text": "助手输出 专属词" }]
            }
        }),
        Some("u1"),
    )
    .unwrap();
    let auto_messages = [
        (
            "b1",
            json!({
                "type": "user",
                "uuid": "b1",
                "origin": "bash",
                "message": { "role": "user", "content": "后台命令完成 专属词" }
            }),
        ),
        (
            "g1",
            json!({
                "type": "user",
                "uuid": "g1",
                "origin": "agent",
                "message": { "role": "user", "content": "子代理回复 专属词" }
            }),
        ),
        (
            "legacy-bash",
            json!({
                "type": "user",
                "uuid": "legacy-bash",
                "fromBashTask": true,
                "message": { "role": "user", "content": "旧格式后台通知 专属词" }
            }),
        ),
        (
            "legacy-agent",
            json!({
                "type": "user",
                "uuid": "legacy-agent",
                "fromSubAgent": true,
                "message": { "role": "user", "content": "旧格式子代理通知 专属词" }
            }),
        ),
    ];
    let mut parent = "a1".to_string();
    for (uuid, message) in &auto_messages {
        append_message("s1", PROJECT, message, Some(&parent)).unwrap();
        parent = (*uuid).to_string();
    }

    // 自动通知里的正文不命中：只剩真实用户输入 + assistant 输出两项
    let (hits, total_hits) = search_conversation_content("s1", PROJECT, "专属词").unwrap();
    assert_eq!(total_hits, 2);
    let ids: Vec<&str> = hits
        .iter()
        .map(|hit| hit["messageId"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec!["u1", "a1"]);

    // 只在 bash / 子代理通知里出现的词必须搜不到
    for phrase in [
        "后台命令完成",
        "子代理回复",
        "旧格式后台通知",
        "旧格式子代理通知",
    ] {
        let (_, total) = search_conversation_content("s1", PROJECT, phrase).unwrap();
        assert_eq!(total, 0, "自动通知不应参与搜索: {phrase}");
    }
}
