//! Agent / 子代理角色注册表 与 Transfer 工具
//!
//! 夹具（`context` / `text` / `decode_hex` 等）在 `tools_tests.rs`，这里只装用例。

use super::tests::*;
use super::*;
use crate::test_support::Sandbox;
use serde_json::json;

/// 合法角色单一落点：Master 无白名单（不限工具，与主对话同款），Explorer 白名单
/// 恰为五件套（Reply 是生命周期设施、TodoWrite 用于自报进度，见 `sub_agent_role_tools`
/// 的文档注释与 `docs/features/todo-list.md` FR-005）。
#[test]
fn sub_agent_role_registry_lists_roles_and_allowlists() {
    assert_eq!(SUB_AGENT_ROLES, &["Master", "Explorer"]);
    assert_eq!(sub_agent_role_tools("Master"), None);
    assert_eq!(
        sub_agent_role_tools("Explorer"),
        Some(["Read", "Glob", "Grep", "Reply", "TodoWrite"].as_slice())
    );
    // 未知角色没有白名单；角色名精确匹配，大小写变体不合法
    assert_eq!(sub_agent_role_tools("explorer"), None);
    assert_eq!(sub_agent_role_tools(""), None);
}

/// Agent 工具的执行侧校验走注册表：Explorer 合法（继续走到运行时检查），
/// 非法角色（含大小写变体）报注册表全量名单。
#[test]
fn agent_tool_validates_role_against_registry() {
    let sandbox = Sandbox::new("tools-agent-role-registry");
    let ctx = context(&sandbox);
    let outcome = execute("Agent", &json!({ "prompt": "x", "agentRole": "Dev" }), &ctx);
    assert!(
        text(&outcome).contains("must be one of: Master, Explorer"),
        "got {}",
        text(&outcome)
    );
    let outcome = execute(
        "Agent",
        &json!({ "prompt": "x", "agentRole": "explorer" }),
        &ctx,
    );
    assert!(
        text(&outcome).contains("must be one of: Master, Explorer"),
        "got {}",
        text(&outcome)
    );
    // Explorer 合法：本测试的 ctx 没挂 subagent 钩子，应走到「无运行时」而非角色报错
    let outcome = execute(
        "Agent",
        &json!({ "prompt": "x", "agentRole": "Explorer" }),
        &ctx,
    );
    assert_eq!(text(&outcome), "Agent: no sub-agent runtime available");
}

/// 非法 agentRole 的入参校验文案：多值枚举分支（specs/020 FR-001，与
/// fixtures/toolInputValidation.json 的 Agent 枚举用例同口径）。
#[test]
fn agent_role_input_validation_reports_multi_value_enum() {
    let err =
        crate::tool_input::parse_input("Agent", &json!({ "prompt": "x", "agentRole": "Dev" }))
            .expect_err("非法角色应当校验失败");
    // 错误文案是 issue 数组的 JSON（内嵌引号带转义），按结构比对
    let issues: Value = serde_json::from_str(&err).expect("错误应当是 issue 数组 JSON");
    assert_eq!(
        issues,
        json!([{
            "code": "invalid_value",
            "values": ["Master", "Explorer"],
            "path": ["agentRole"],
            "message": "Invalid option: expected one of \"Master\"|\"Explorer\"",
        }])
    );
    // Explorer 合法且规范化通过
    let parsed =
        crate::tool_input::parse_input("Agent", &json!({ "prompt": "x", "agentRole": "Explorer" }))
            .expect("explorer 应当合法");
    assert_eq!(parsed["agentRole"], "Explorer");
}

// ==================== 跨工作区 target（specs/023 FR-002） ====================

/// `Agent` 带 `target` 走跨工作区创建路径，不带 `target` 走本机；空串是入参错误。
#[test]
fn agent_target_selects_remote_spawn_hook() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    let _serial = crate::test_support::serial();
    set_cross_workspace_capability(true);

    let local_called = Arc::new(AtomicBool::new(false));
    let remote_called = Arc::new(AtomicBool::new(false));
    let remote_target = Arc::new(std::sync::Mutex::new(String::new()));

    let local_flag = Arc::clone(&local_called);
    let remote_flag = Arc::clone(&remote_called);
    let remote_target_slot = Arc::clone(&remote_target);
    let hooks = test_hooks(
        Arc::new(move |_request| {
            local_flag.store(true, Ordering::Relaxed);
            Ok("sub_local".to_string())
        }),
        Arc::new(move |request| {
            remote_flag.store(true, Ordering::Relaxed);
            *remote_target_slot.lock().unwrap() = request.target.clone().unwrap_or_default();
            Ok("sub_remote".to_string())
        }),
    );
    let ctx = ToolContext {
        session_id: "s1".to_string(),
        cwd: ".".to_string(),
        tool_use_id: None,
        on_progress: None,
        cancel: None,
        pause: None,
        user_choice: None,
        background: None,
        subagent: Some(hooks),
        transfer: None,
        remote_bash: None,
        work_view: crate::tools::WorkViewState::Workspace,
    };

    // 不带 target：本机钩子
    let outcome = execute(
        "Agent",
        &json!({ "prompt": "x", "agentRole": "Master" }),
        &ctx,
    );
    assert!(matches!(outcome, ToolOutcome::Success(ref text) if text.contains("sub_local")));
    assert!(local_called.load(Ordering::Relaxed));
    assert!(!remote_called.load(Ordering::Relaxed));

    // 带 target：远程钩子，结果里带目标工作区
    let outcome = execute(
        "Agent",
        &json!({ "prompt": "x", "agentRole": "Master", "target": "HOST:/b" }),
        &ctx,
    );
    // specs/028：远程派发的成功形态升为 SuccessWithMessages（附 Transfer reminder）
    assert!(matches!(
        outcome,
        ToolOutcome::SuccessWithMessages { ref text, .. }
            if text.contains("sub_remote") && text.contains("**Workspace**: `HOST:/b`")
    ));
    assert!(remote_called.load(Ordering::Relaxed));
    assert_eq!(*remote_target.lock().unwrap(), "HOST:/b");
    crate::subagent::release_slot("s1");
    crate::subagent::release_slot("s1");
}

/// 超上限时 `Agent` 工具不再阻塞等待：立即返回排队文案、spawn 不当场发生；
/// 槽位空出后由后台创建（specs/005 排队派生语义）。
#[test]
fn agent_over_limit_queues_and_returns_immediately() {
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    let _serial = crate::test_support::serial();
    set_cross_workspace_capability(true);

    let spawned = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let spawned_slot = Arc::clone(&spawned);
    let hooks = test_hooks(
        Arc::new(move |request| {
            spawned_slot.lock().unwrap().push(request.prompt);
            Ok("sub_local".to_string())
        }),
        Arc::new(|_| Ok("sub_remote".to_string())),
    );
    let creator = "s-queue-dispatch";
    let ctx = ToolContext {
        session_id: creator.to_string(),
        cwd: ".".to_string(),
        tool_use_id: None,
        on_progress: None,
        cancel: None,
        pause: None,
        user_choice: None,
        background: None,
        subagent: Some(hooks),
        transfer: None,
        remote_bash: None,
        work_view: crate::tools::WorkViewState::Workspace,
    };

    // 占满槽位（绕过工具直取：测试自身承担 acquire/release 的配对责任）
    let never = AtomicBool::new(false);
    for _ in 0..crate::subagent::SUBAGENT_CONCURRENCY_LIMIT {
        assert!(crate::subagent::acquire_slot(creator, &never));
    }

    let outcome = execute(
        "Agent",
        &json!({ "prompt": "x", "agentRole": "Master" }),
        &ctx,
    );
    assert!(
        matches!(outcome, ToolOutcome::Success(ref text) if text.contains("queued")),
        "超上限应立即返回排队文案: {outcome:?}"
    );
    assert!(spawned.lock().unwrap().is_empty(), "排队路径不得当场 spawn");

    // 释放一个槽位：排队者获得预留，后台创建开始
    crate::subagent::release_slot(creator);
    let deadline = Instant::now() + Duration::from_secs(5);
    while spawned.lock().unwrap().is_empty() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(spawned.lock().unwrap().len(), 1, "槽位空出后应完成后台创建");

    // 清场：后台创建成功持有的槽位（生产路径由 run_sub_agent 收尾释放）+ 直取的 3 个
    crate::subagent::release_slot(creator);
    for _ in 1..crate::subagent::SUBAGENT_CONCURRENCY_LIMIT {
        crate::subagent::release_slot(creator);
    }
    assert_eq!(crate::subagent::slot_stats_for_test(creator), (0, 0));
}

/// 派发前取消标记已置位：不创建、不排队（文案逐字锁定）。
#[test]
fn agent_cancelled_before_dispatch_does_not_queue() {
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

    let _serial = crate::test_support::serial();
    set_cross_workspace_capability(true);

    let called = Arc::new(AtomicBool::new(false));
    let called_slot = Arc::clone(&called);
    let hooks = test_hooks(
        Arc::new(move |_request| {
            called_slot.store(true, Ordering::Relaxed);
            Ok("sub_local".to_string())
        }),
        Arc::new(|_| Ok("sub_remote".to_string())),
    );
    let creator = "s-cancel-dispatch";
    let cancel = Arc::new(AtomicBool::new(true));
    let ctx = ToolContext {
        session_id: creator.to_string(),
        cwd: ".".to_string(),
        tool_use_id: None,
        on_progress: None,
        cancel: Some(Arc::clone(&cancel)),
        pause: None,
        user_choice: None,
        background: None,
        subagent: Some(hooks),
        transfer: None,
        remote_bash: None,
        work_view: crate::tools::WorkViewState::Workspace,
    };

    let outcome = execute(
        "Agent",
        &json!({ "prompt": "x", "agentRole": "Master" }),
        &ctx,
    );
    assert!(
        matches!(outcome, ToolOutcome::Canceled(ref text) if text == "Tool was canceled due to abort"),
        "取消应逐字返回既有文案: {outcome:?}"
    );
    assert!(!called.load(Ordering::Relaxed), "取消路径不得 spawn");
    assert_eq!(
        crate::subagent::slot_stats_for_test(creator),
        (0, 0),
        "取消路径不得占用槽位"
    );
}

/// `target` 空串在入参层通过（string），在 run_agent 里被拒绝——不静默当缺省。
#[test]
fn agent_empty_target_is_rejected() {
    let hooks = test_hooks(
        std::sync::Arc::new(|_| Ok("sub_local".to_string())),
        std::sync::Arc::new(|_| Ok("sub_remote".to_string())),
    );
    let ctx = ToolContext {
        session_id: "s-empty-target".to_string(),
        cwd: ".".to_string(),
        tool_use_id: None,
        on_progress: None,
        cancel: None,
        pause: None,
        user_choice: None,
        background: None,
        subagent: Some(hooks),
        transfer: None,
        remote_bash: None,
        work_view: crate::tools::WorkViewState::Workspace,
    };
    let outcome = execute(
        "Agent",
        &json!({ "prompt": "x", "agentRole": "Master", "target": "" }),
        &ctx,
    );
    assert!(
        matches!(outcome, ToolOutcome::Error(ref text) if text.contains("target must not be empty"))
    );
}

/// 宿主不支持跨工作区代理时，带 target 直接报错（FR-009）。
#[test]
fn agent_target_rejected_when_host_does_not_support_it() {
    let _serial = crate::test_support::serial();
    set_cross_workspace_capability(false);
    let hooks = test_hooks(
        std::sync::Arc::new(|_| Ok("sub_local".to_string())),
        std::sync::Arc::new(|_| Ok("sub_remote".to_string())),
    );
    let ctx = ToolContext {
        session_id: "s-no-cap".to_string(),
        cwd: ".".to_string(),
        tool_use_id: None,
        on_progress: None,
        cancel: None,
        pause: None,
        user_choice: None,
        background: None,
        subagent: Some(hooks),
        transfer: None,
        remote_bash: None,
        work_view: crate::tools::WorkViewState::Workspace,
    };
    // 单测进程没有宿主环境快照 → cross_workspace_agent() 为 false
    let outcome = execute(
        "Agent",
        &json!({ "prompt": "x", "agentRole": "Master", "target": "HOST:/b" }),
        &ctx,
    );
    assert!(matches!(
        outcome,
        ToolOutcome::Error(ref text) if text.contains("does not support cross-workspace agents")
    ));
}

// ==================== Transfer（specs/028）====================

/// `Transfer` 的位置与入参形态：位于 `Reply` 之后、`RemoteBash` 之前（`Skill` 恒最后），
/// 必填 `sourcePath` / `targetPath`；两端 target 都不在 `required`
/// 里——「有且只有一个为空」是语义规则，见 `transfer_input_validation_matrix`（FR-001）。
#[test]
fn transfer_definition_position_and_schema() {
    let tools = definitions();
    let names: Vec<&str> = tools
        .iter()
        .filter_map(|tool| tool.get("name").and_then(Value::as_str))
        .collect();
    let reply = names.iter().position(|name| *name == "Reply").unwrap();
    let transfer = names.iter().position(|name| *name == "Transfer").unwrap();
    let remote = names.iter().position(|name| *name == "RemoteBash").unwrap();
    assert_eq!(transfer, reply + 1, "Transfer 应紧跟 Reply");
    assert_eq!(remote, transfer + 1, "RemoteBash 应紧跟 Transfer");

    let definition = definitions()
        .into_iter()
        .find(|tool| tool.get("name").and_then(Value::as_str) == Some("Transfer"))
        .expect("Transfer 定义");
    assert_eq!(
        definition["input_schema"]["required"],
        json!(["sourcePath", "targetPath"])
    );
}

/// 角色绑定不变式（FR-004）：`Transfer` ∈ 白名单 ⇒ `Agent` ∈ 白名单。
#[test]
fn transfer_follows_agent_in_role_whitelists() {
    for role in SUB_AGENT_ROLES {
        if let Some(allow) = sub_agent_role_tools(role) {
            if allow.contains(&"Transfer") {
                assert!(
                    allow.contains(&"Agent"),
                    "角色 {role} 的白名单含 Transfer 但不含 Agent（specs/028 FR-004 绑定）"
                );
            }
        }
    }
    // 现状口径：Explorer 不含 Agent，因此也不含 Transfer
    let explorer = sub_agent_role_tools("Explorer").unwrap();
    assert!(!explorer.contains(&"Transfer"));
    assert!(!explorer.contains(&"Agent"));
}

/// 入参校验矩阵：schema 缺字段 / 未知字段 / target 非字符串、语义空路径，以及
/// target 的「有且只有一个为空」规则——缺省、`null`、空串（含纯空白）都算空（FR-001）。
#[test]
fn transfer_input_validation_matrix() {
    // 规则文案（工具错误与卡片失败态都逐字依赖它）
    const BOTH_GIVEN: &str = "exactly one of sourceTarget / destTarget must be empty: omit the end that is the current conversation's workspace";
    const BOTH_EMPTY: &str = "both sourceTarget and destTarget are empty: one of them must name the other open workspace (agent ID `hostname:path`); the end left empty is the current conversation's workspace";

    let base = json!({
        "sourcePath": "/a/b.txt",
        "targetPath": "/c/d.txt",
        "destTarget": "host:/ws",
    });
    let broken = json!({ "targetPath": "/c/d.txt" });
    assert!(
        crate::tool_input::parse_input("Transfer", &broken).is_err(),
        "缺 sourcePath 应当 schema 失败"
    );
    let mut unknown = base.clone();
    unknown["extra"] = json!(1);
    assert!(
        crate::tool_input::parse_input("Transfer", &unknown).is_err(),
        "未知字段应当 schema 失败"
    );
    let parsed =
        crate::tool_input::parse_input("Transfer", &base).expect("合法入参应当通过 schema");
    assert_eq!(parsed["destTarget"], json!("host:/ws"));

    // target 的非字符串形态是形状错误；`null` 是「该端为空」的写法之一，形状层放行
    for wrong_type in [json!(7), json!(true), json!({ "a": 1 }), json!(["m:/w"])] {
        let mut input = base.clone();
        input["sourceTarget"] = wrong_type;
        assert!(
            crate::tool_input::parse_input("Transfer", &input).is_err(),
            "target 非字符串应当 schema 失败"
        );
    }
    let mut nullable = base.clone();
    nullable["sourceTarget"] = Value::Null;
    assert!(
        crate::tool_input::parse_input("Transfer", &nullable).is_ok(),
        "target 传 null 应按该端为空放行"
    );

    let mut blank = base.clone();
    blank["sourcePath"] = json!("  ");
    assert_eq!(
        validate_input("Transfer", &blank, "."),
        Some("sourcePath must not be empty".to_string())
    );

    // 语义规则：两端都给与两端都空都违反「有且只有一个为空」；只给一端通过
    let both_given = json!({
        "sourcePath": "/a/b.txt",
        "targetPath": "/c/d.txt",
        "sourceTarget": "m1:/a",
        "destTarget": "m2:/b",
    });
    assert_eq!(
        validate_input("Transfer", &both_given, "."),
        Some(BOTH_GIVEN.to_string())
    );
    let both_empty = json!({ "sourcePath": "/a/b.txt", "targetPath": "/c/d.txt" });
    assert_eq!(
        validate_input("Transfer", &both_empty, "."),
        Some(BOTH_EMPTY.to_string())
    );
    assert_eq!(
        validate_input("Transfer", &base, "."),
        None,
        "只给一端是合法形态"
    );

    // 执行侧同口径：不合规是入参错误，请求不会发给宿主（宿主守卫不再兜形状）
    let _serial = crate::test_support::serial();
    set_cross_workspace_capability(true);
    let calls = std::sync::Arc::new(std::sync::Mutex::new(0usize));
    let counter = std::sync::Arc::clone(&calls);
    let ctx = transfer_test_context(
        Some(std::sync::Arc::new(move |_request, _cancel| {
            *counter.lock().unwrap() += 1;
            Ok(TransferSummary {
                files: 0,
                bytes: 0,
                skipped_symlinks: 0,
                source_workspace_id: String::new(),
                dest_workspace_id: String::new(),
                paths: Vec::new(),
            })
        })),
        None,
    );
    match execute("Transfer", &both_given, &ctx) {
        ToolOutcome::Error(text) => assert_eq!(text, BOTH_GIVEN),
        other => panic!("期望入参错误，得到 {other:?}"),
    }
    match execute("Transfer", &both_empty, &ctx) {
        ToolOutcome::Error(text) => assert_eq!(text, BOTH_EMPTY),
        other => panic!("期望入参错误，得到 {other:?}"),
    }
    assert_eq!(
        *calls.lock().unwrap(),
        0,
        "入参不合规不得发请求给宿主（两端零写入）"
    );
}

/// 「该端为空」的三种写法（不传 / `null` / 空串）等价：都通过校验，并以 `None`
/// 下发给宿主（缺省端 = 发起会话所属工作区，FR-001 / FR-002）。
#[test]
fn transfer_empty_target_forms_map_to_the_default_end() {
    let _serial = crate::test_support::serial();
    set_cross_workspace_capability(true);
    let empty_forms: Vec<(&str, Value)> = vec![
        ("不传", Value::Null),
        ("null", Value::Null),
        ("空串", json!("")),
        ("纯空白", json!("  ")),
    ];
    for (label, empty) in empty_forms {
        let seen: std::sync::Arc<std::sync::Mutex<Vec<TransferRequest>>> =
            std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorder = std::sync::Arc::clone(&seen);
        let ctx = transfer_test_context(
            Some(std::sync::Arc::new(move |request, _cancel| {
                recorder.lock().unwrap().push(request);
                Ok(TransferSummary {
                    files: 1,
                    bytes: 1,
                    skipped_symlinks: 0,
                    source_workspace_id: "m1:/ws1".to_string(),
                    dest_workspace_id: "m2:/ws2".to_string(),
                    paths: vec!["a.txt".to_string()],
                })
            })),
            None,
        );
        let mut input = json!({ "sourcePath": "/a", "targetPath": "/b", "destTarget": "m2:/ws2" });
        if label != "不传" {
            input["sourceTarget"] = empty.clone();
        }
        match execute("Transfer", &input, &ctx) {
            ToolOutcome::Success(_) => {}
            other => panic!("{label} 形态应当被当作缺省放行，得到 {other:?}"),
        }
        let request = seen.lock().unwrap()[0].clone();
        assert_eq!(
            request.source_target, None,
            "{label} 形态应当解析为缺省端（None）"
        );
        assert_eq!(request.dest_target.as_deref(), Some("m2:/ws2"));
    }
}

/// 能力位为假时直接报宿主不支持（specs/028 FR-005 / specs/068 FR-006）；钩子缺省时报运行时缺失。
#[test]
fn transfer_capability_gate_and_missing_hook() {
    let _serial = crate::test_support::serial();
    let input = json!({ "sourcePath": "/a", "targetPath": "/b", "destTarget": "m2:/ws2" });
    let ctx = transfer_test_context(None, None);

    set_cross_workspace_capability(false);
    match execute("Transfer", &input, &ctx) {
        ToolOutcome::Error(text) => assert_eq!(
            text,
            "current host does not support cross-workspace transfer"
        ),
        other => panic!("能力位为假应当报宿主不支持，得到 {other:?}"),
    }

    set_cross_workspace_capability(true);
    match execute("Transfer", &input, &ctx) {
        ToolOutcome::Error(text) => assert_eq!(text, "Transfer: no transfer runtime available"),
        other => panic!("钩子缺省应当报运行时缺失，得到 {other:?}"),
    }
}

/// 成功路径：请求透传入参（缺省端为 None），结果文本含统计与两端身份（FR-003）。
#[test]
fn transfer_success_summary_text() {
    use std::sync::Mutex;

    let _serial = crate::test_support::serial();
    set_cross_workspace_capability(true);
    let seen: Mutex<Vec<TransferRequest>> = Mutex::new(Vec::new());
    let seen_slot = std::sync::Arc::new(seen);
    let recorder = seen_slot.clone();
    let ctx = transfer_test_context(
        Some(std::sync::Arc::new(move |request, _cancel| {
            recorder.lock().unwrap().push(request);
            Ok(TransferSummary {
                files: 3,
                bytes: 4096,
                skipped_symlinks: 2,
                source_workspace_id: "m1:/ws1".to_string(),
                dest_workspace_id: "m2:/ws2".to_string(),
                paths: vec![
                    "src/a.txt".to_string(),
                    "src/sub/b.txt".to_string(),
                    "src/sub/deep/c.txt".to_string(),
                ],
            })
        })),
        None,
    );
    let input = json!({
        "sourcePath": "/a",
        "targetPath": "/b",
        "destTarget": "m2:/ws2",
    });
    match execute("Transfer", &input, &ctx) {
        ToolOutcome::Success(text) => {
            assert!(text.contains("3 files"), "文案应含文件数：{text}");
            assert!(text.contains("4.0 KB"), "文案应含字节数：{text}");
            assert!(text.contains("m1:/ws1"), "文案应含源身份：{text}");
            assert!(text.contains("m2:/ws2"), "文案应含目标身份：{text}");
            assert!(
                text.contains("skipped 2 symlinks"),
                "文案应含跳过数：{text}"
            );
            // 统计行逐字不变（specs/042 非目标）：明细只追加在它之后的行
            let first_line = text.lines().next().unwrap_or("");
            assert_eq!(
                first_line,
                "✓ Transferred 3 files (4.0 KB) from `m1:/ws1` to `m2:/ws2` (skipped 2 symlinks)",
                "统计行必须与改动前逐字一致：{text}"
            );
            assert_eq!(
                text.lines().skip(1).collect::<Vec<_>>(),
                vec![
                    "  - src/a.txt",
                    "  - src/sub/b.txt",
                    "  - src/sub/deep/c.txt"
                ],
                "明细行格式应为 `  - {{rel}}`：{text}"
            );
        }
        other => panic!("期望成功，得到 {other:?}"),
    }
    let requests = seen_slot.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].source_target, None, "缺省端应为 None");
    assert_eq!(requests[0].dest_target.as_deref(), Some("m2:/ws2"));
}

/// 清单超过上限：只列前 `TRANSFER_PATH_DETAIL_LIMIT` 条 + 一行「还有 M 个」（specs/042 FR-003）。
#[test]
fn transfer_path_detail_caps_and_counts_the_rest() {
    let _serial = crate::test_support::serial();
    set_cross_workspace_capability(true);
    let total = TRANSFER_PATH_DETAIL_LIMIT + 7;
    let paths: Vec<String> = (0..total).map(|i| format!("dir/file-{i}.txt")).collect();
    let ctx = transfer_test_context(
        Some(std::sync::Arc::new(move |_request, _cancel| {
            Ok(TransferSummary {
                files: total as u64,
                bytes: 1024,
                skipped_symlinks: 0,
                source_workspace_id: "m1:/ws1".to_string(),
                dest_workspace_id: "m2:/ws2".to_string(),
                paths: paths.clone(),
            })
        })),
        None,
    );
    let input = json!({ "sourcePath": "/a", "targetPath": "/b", "destTarget": "m2:/ws2" });
    match execute("Transfer", &input, &ctx) {
        ToolOutcome::Success(text) => {
            let lines: Vec<&str> = text.lines().collect();
            assert_eq!(
                lines[0], "✓ Transferred 27 files (1.0 KB) from `m1:/ws1` to `m2:/ws2`",
                "统计行不带 skipped 段：{text}"
            );
            assert_eq!(
                lines.len(),
                1 + TRANSFER_PATH_DETAIL_LIMIT + 1,
                "明细行 + 折叠行：{text}"
            );
            assert_eq!(lines[1], "  - dir/file-0.txt");
            assert_eq!(
                lines[TRANSFER_PATH_DETAIL_LIMIT], "  - dir/file-19.txt",
                "最后一条展示的是第 {TRANSFER_PATH_DETAIL_LIMIT} 条"
            );
            assert_eq!(lines[lines.len() - 1], "  ... and 7 more files");
        }
        other => panic!("期望成功，得到 {other:?}"),
    }
}

/// 空清单：统计行之后不带任何明细行（宿主没回 `paths` 的旧版本结果也走这条）。
#[test]
fn transfer_path_detail_is_absent_for_empty_paths() {
    let _serial = crate::test_support::serial();
    set_cross_workspace_capability(true);
    let ctx = transfer_test_context(
        Some(std::sync::Arc::new(|_request, _cancel| {
            Ok(TransferSummary {
                files: 0,
                bytes: 0,
                skipped_symlinks: 0,
                source_workspace_id: "m1:/ws1".to_string(),
                dest_workspace_id: "m2:/ws2".to_string(),
                paths: Vec::new(),
            })
        })),
        None,
    );
    let input = json!({ "sourcePath": "/a", "targetPath": "/b", "destTarget": "m2:/ws2" });
    match execute("Transfer", &input, &ctx) {
        ToolOutcome::Success(text) => {
            assert_eq!(
                text, "✓ Transferred 0 files (0 B) from `m1:/ws1` to `m2:/ws2`",
                "空清单不应追加任何行（也不留尾随换行）：{text:?}"
            );
        }
        other => panic!("期望成功，得到 {other:?}"),
    }
}

/// 宿主回取消错误且会话取消标记已置位：按「工具被中止」收尾（FR-007）。
#[test]
fn transfer_cancel_maps_to_canceled_outcome() {
    let _serial = crate::test_support::serial();
    set_cross_workspace_capability(true);
    let ctx = transfer_test_context(
        Some(std::sync::Arc::new(|_request, _cancel| {
            Err("transfer canceled".to_string())
        })),
        Some(std::sync::atomic::AtomicBool::new(true)),
    );
    let input = json!({ "sourcePath": "/a", "targetPath": "/b", "destTarget": "m2:/ws2" });
    match execute("Transfer", &input, &ctx) {
        ToolOutcome::Canceled(text) => {
            assert_eq!(text, "Tool was canceled due to abort")
        }
        other => panic!("期望被中止，得到 {other:?}"),
    }
}

/// 视图不可用时直接拒绝：隔离归属但代理没起来时，绝不能把请求交给宿主去搬磁盘
/// （specs/056 FR-005；`docs/architecture/principles.md` 铁律 4.1）。
#[test]
fn transfer_view_unavailable_is_rejected_before_the_host() {
    use std::sync::{Arc, Mutex};

    let _serial = crate::test_support::serial();
    set_cross_workspace_capability(true);
    // 钩子被调用即记一次：断言它一次都没被调用（拒绝发生在发请求之前）
    let calls = Arc::new(Mutex::new(0usize));
    let counter = Arc::clone(&calls);
    let mut ctx = transfer_test_context(
        Some(Arc::new(move |_request, _cancel| {
            *counter.lock().unwrap() += 1;
            Ok(TransferSummary {
                files: 0,
                bytes: 0,
                skipped_symlinks: 0,
                source_workspace_id: String::new(),
                dest_workspace_id: String::new(),
                paths: Vec::new(),
            })
        })),
        None,
    );
    ctx.cwd = "/ws".to_string();
    ctx.work_view = crate::tools::WorkViewState::ViewUnavailable("代理缺失".to_string());
    let input = json!({
        "sourcePath": "/ws/a.txt",
        "targetPath": "/other/b.txt",
        "destTarget": "m2:/ws2"
    });
    match execute("Transfer", &input, &ctx) {
        ToolOutcome::Error(text) => {
            assert!(text.contains("Overlay view is unavailable"), "{text}");
            assert!(text.contains("代理缺失"), "应透传原因：{text}");
        }
        other => panic!("视图不可用应当直接报错，得到 {other:?}"),
    }
    assert_eq!(*calls.lock().unwrap(), 0, "拒绝必须发生在发请求之前");
}

/// 视图端的相对路径派生（FR-004）：工作区内给出相对路径，工作区外是 `None`。
#[test]
fn transfer_view_relative_derivation() {
    use std::path::Path;
    let workspace = Path::new("/ws");
    assert_eq!(
        transfer_view_relative(workspace, "/ws/a.txt"),
        Some("a.txt".to_string())
    );
    assert_eq!(
        transfer_view_relative(workspace, "/ws/sub/deep/b.txt"),
        Some("sub/deep/b.txt".to_string())
    );
    // 工作区根本身：空串（视图根的寻址形态）
    assert_eq!(
        transfer_view_relative(workspace, "/ws"),
        Some(String::new())
    );
    // 越界：另一棵树
    assert_eq!(transfer_view_relative(workspace, "/other/a.txt"), None);
    // 未规整的路径不猜落点，按越界拒绝
    assert_eq!(transfer_view_relative(workspace, "/ws/../etc/passwd"), None);
}

/// 带 `target` 的成功派发注入 Transfer reminder（isMeta silent 消息，正文复用
/// 公共变量）；缺省（本机）派发不注入（specs/028 FR-006）。
#[test]
fn agent_dispatch_appends_transfer_reminder() {
    let _serial = crate::test_support::serial();
    set_cross_workspace_capability(true);
    let hooks = test_hooks(
        std::sync::Arc::new(|_request| Ok("sub_local".to_string())),
        std::sync::Arc::new(|_request| Ok("sub_remote".to_string())),
    );
    let ctx = ToolContext {
        session_id: "s1".to_string(),
        cwd: ".".to_string(),
        tool_use_id: None,
        on_progress: None,
        cancel: None,
        pause: None,
        user_choice: None,
        background: None,
        subagent: Some(hooks),
        transfer: None,
        remote_bash: None,
        work_view: crate::tools::WorkViewState::Workspace,
    };

    let remote_input = json!({ "prompt": "x", "agentRole": "Master", "target": "HOST:/b" });
    match execute("Agent", &remote_input, &ctx) {
        ToolOutcome::SuccessWithMessages { text, new_messages } => {
            assert!(text.contains("sub_remote"), "文本应含子会话 id：{text}");
            assert_eq!(new_messages.len(), 1, "应恰好注入一条 reminder");
            assert_eq!(new_messages[0]["isMeta"], json!(true));
            let content = new_messages[0]["message"]["content"]
                .as_str()
                .expect("reminder 内容");
            assert!(content.starts_with("<Reminder>"));
            assert!(
                content.contains("\"HOST:/b\""),
                "应逐字点名目标身份：{content}"
            );
        }
        other => panic!("期望带 reminder 的成功，得到 {other:?}"),
    }

    let local_input = json!({ "prompt": "x", "agentRole": "Master" });
    match execute("Agent", &local_input, &ctx) {
        ToolOutcome::Success(text) => assert!(text.contains("sub_local")),
        other => panic!("本机派发应为纯 Success（不注入 reminder），得到 {other:?}"),
    }
}

// ==================== Skill 的两个调用开关（FR-001） ====================
