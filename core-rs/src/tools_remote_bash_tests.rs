//! RemoteBash 工具：定义 / 入参校验 / 权限前置 / 目标执行 / 转后台工具层
//! （specs/068、specs/069）。

use super::tests::*;
use super::*;
use crate::test_support::Sandbox;
use serde_json::json;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

fn remote_bash_context(
    sandbox: &Sandbox,
    hook: Option<RemoteBashHook>,
    cancel: Option<Arc<AtomicBool>>,
) -> ToolContext {
    let mut ctx = context(sandbox);
    ctx.cwd = sandbox.workspace.to_string_lossy().to_string();
    ctx.remote_bash = hook;
    ctx.cancel = cancel;
    ctx
}

fn set_remote_bash_capability(sandbox: &Sandbox, enabled: bool) {
    let current = crate::config::host_environment().expect("host env");
    crate::config::set_host_environment(crate::config::HostEnvironment {
        cross_workspace_remote_bash: enabled,
        ..current
    });
    let _ = sandbox;
}

fn completed(output: &str, exit_code: i32, canceled: bool) -> RemoteBashOutcome {
    RemoteBashOutcome::Completed(RemoteBashResult {
        output: output.to_string(),
        exit_code,
        canceled,
    })
}

#[test]
fn remote_bash_definition_position_and_schema() {
    let tools = definitions();
    let names: Vec<&str> = tools
        .iter()
        .filter_map(|tool| tool.get("name").and_then(Value::as_str))
        .collect();
    let transfer = names.iter().position(|name| *name == "Transfer").unwrap();
    let remote = names.iter().position(|name| *name == "RemoteBash").unwrap();
    let ask = names
        .iter()
        .position(|name| *name == "AskUserQuestion")
        .unwrap();
    assert_eq!(remote, transfer + 1, "RemoteBash 应紧跟 Transfer");
    assert_eq!(ask, remote + 1, "AskUserQuestion 应紧跟 RemoteBash");
    assert_eq!(*names.last().unwrap(), "Skill", "Skill 仍应是最后一个工具");

    let definition = tools
        .iter()
        .find(|tool| tool.get("name").and_then(Value::as_str) == Some("RemoteBash"))
        .expect("RemoteBash 定义");
    assert_eq!(
        definition["description"],
        json!(REMOTE_BASH_DESCRIPTION),
        "工具描述"
    );
    assert_eq!(
        definition["input_schema"]["required"],
        json!(["command", "description", "target"])
    );
    let properties = definition["input_schema"]["properties"]
        .as_object()
        .expect("properties");
    let keys: Vec<&str> = properties.keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        vec!["command", "description", "target", "cwd", "detach"],
        "RemoteBash 入参集合（无 restricted / run_in_background）"
    );
    assert!(!properties.contains_key("restricted"));
    assert!(!properties.contains_key("run_in_background"));
}

#[test]
fn remote_bash_input_validation_matrix() {
    let base = json!({
        "command": "echo hi",
        "description": "Print a greeting",
        "target": "HOST:/workspace-b",
    });
    assert!(
        crate::tool_input::parse_input("RemoteBash", &base).is_ok(),
        "合法入参应当通过 schema"
    );
    assert_eq!(validate_input("RemoteBash", &base, "."), None);

    for (label, input) in [
        (
            "缺 command",
            json!({ "description": "x", "target": "H:/b" }),
        ),
        (
            "缺 description",
            json!({ "command": "echo hi", "target": "H:/b" }),
        ),
        (
            "缺 target",
            json!({ "command": "echo hi", "description": "x" }),
        ),
    ] {
        assert!(
            crate::tool_input::parse_input("RemoteBash", &input).is_err(),
            "{label}: schema 应拒绝"
        );
    }

    for extra in ["restricted", "run_in_background", "timeout"] {
        let mut input = base.clone();
        input[extra] = json!(true);
        let error = crate::tool_input::parse_input("RemoteBash", &input)
            .expect_err("未声明字段应被严格对象拒绝");
        assert!(
            error.contains("unrecognized_keys") || error.contains(extra),
            "{extra}: 错误应点名未知字段，实际 {error}"
        );
    }

    let mut wrong_type = base.clone();
    wrong_type["cwd"] = json!(7);
    assert!(
        crate::tool_input::parse_input("RemoteBash", &wrong_type).is_err(),
        "cwd 非字符串应 reject"
    );
    // detach 与 Bash 的 z.coerce.boolean() 同口径：非空对象被 coerce 成 true
    let mut coerced = base.clone();
    coerced["detach"] = json!({ "truthy": true });
    let parsed = crate::tool_input::parse_input("RemoteBash", &coerced).expect("coerce boolean");
    assert_eq!(parsed["detach"], json!(true));

    let mut blank_command = base.clone();
    blank_command["command"] = json!("   ");
    assert_eq!(
        validate_input("RemoteBash", &blank_command, "."),
        Some("Command cannot be empty".to_string())
    );

    let mut long_command = base.clone();
    long_command["command"] = json!("x".repeat(10_001));
    assert_eq!(
        validate_input("RemoteBash", &long_command, "."),
        Some("Command is too long (max 10000 characters)".to_string())
    );

    let mut blank_description = base.clone();
    blank_description["description"] = json!(" ");
    assert_eq!(
        validate_input("RemoteBash", &blank_description, "."),
        Some("description must not be empty".to_string())
    );

    let mut blank_target = base.clone();
    blank_target["target"] = json!("  ");
    assert_eq!(
        validate_input("RemoteBash", &blank_target, "."),
        Some("target must not be empty".to_string())
    );
}

#[test]
fn remote_bash_capability_bit_gate() {
    let sandbox = Sandbox::new("remote-bash-capability");
    let calls = Arc::new(std::sync::Mutex::new(0usize));
    let counter = Arc::clone(&calls);
    let hook: RemoteBashHook = Arc::new(move |_request, _control| {
        *counter.lock().unwrap() += 1;
        Ok(completed("ok", 0, false))
    });
    let input = json!({
        "command": "echo hi",
        "description": "Print",
        "target": "HOST:/workspace-b",
    });

    set_remote_bash_capability(&sandbox, false);
    let ctx = remote_bash_context(&sandbox, Some(Arc::clone(&hook)), None);
    match execute("RemoteBash", &input, &ctx) {
        ToolOutcome::Error(text) => {
            assert_eq!(
                text,
                "current host does not support cross-workspace remote bash"
            )
        }
        other => panic!("能力位为假应返回宿主不支持错误，实际 {other:?}"),
    }
    assert_eq!(*calls.lock().unwrap(), 0, "能力位为假不得调用钩子");

    set_remote_bash_capability(&sandbox, true);
    let ctx = remote_bash_context(&sandbox, None, None);
    match execute("RemoteBash", &input, &ctx) {
        ToolOutcome::Error(text) => {
            assert_eq!(text, "RemoteBash: no remote bash runtime available")
        }
        other => panic!("缺钩子应报运行时缺失，实际 {other:?}"),
    }
}

#[test]
fn remote_bash_is_fixed_non_restricted_and_gates_detach() {
    let sandbox = Sandbox::new("remote-bash-gates");
    let seen = Arc::new(std::sync::Mutex::new(Vec::<RemoteBashRequest>::new()));
    let recorder = Arc::clone(&seen);
    let hook: RemoteBashHook = Arc::new(move |request, _control| {
        recorder.lock().unwrap().push(request);
        Ok(completed("done", 0, false))
    });
    let ctx = remote_bash_context(&sandbox, Some(hook), None);

    // 固定非 restricted：sleep 不被 Bash 的睡眠闸门拦截（这里钩子直接返回成功）。
    let sleep_input = json!({
        "command": "sleep 30",
        "description": "Wait thirty seconds",
        "target": "HOST:/b",
    });
    match execute("RemoteBash", &sleep_input, &ctx) {
        ToolOutcome::Success(text) => assert_eq!(text, "done"),
        other => panic!("sleep 不应被 restricted 闸门拦截，实际 {other:?}"),
    }
    assert_eq!(seen.lock().unwrap().len(), 1);
    // 前台死线由发起方按 default_bash_timeout_ms 计算（sleep 30 延时后移）。
    assert!(seen.lock().unwrap()[0].timeout_ms >= 30_000);

    // detach 缺省命中后台化构造：失败且不发请求。
    let detach_input = json!({
        "command": "nohup server &",
        "description": "Start server",
        "target": "HOST:/b",
    });
    match execute("RemoteBash", &detach_input, &ctx) {
        ToolOutcome::Error(text) => {
            assert!(
                text.contains("RemoteBash: command uses `nohup`"),
                "文案: {text}"
            );
            assert!(
                text.contains("detach: true"),
                "文案应引导 detach: true: {text}"
            );
            assert!(
                !text.contains("run_in_background"),
                "RemoteBash 不应引导 run_in_background"
            );
        }
        other => panic!("命中 detach 闸门应失败，实际 {other:?}"),
    }
    assert_eq!(seen.lock().unwrap().len(), 1, "闸门拒绝时不得调用钩子");

    let mut detach_true = detach_input.clone();
    detach_true["detach"] = json!(true);
    match execute("RemoteBash", &detach_true, &ctx) {
        ToolOutcome::Success(text) => assert_eq!(text, "done"),
        other => panic!("detach=true 应放行，实际 {other:?}"),
    }
    let requests = seen.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert!(requests[1].detach);
}

#[test]
fn remote_bash_maps_hook_results_to_tool_outcomes() {
    let sandbox = Sandbox::new("remote-bash-outcomes");
    let input = json!({
        "command": "echo hi",
        "description": "Print",
        "target": "HOST:/b",
    });

    let run_with = |result: RemoteBashOutcome| {
        let hook: RemoteBashHook = Arc::new(move |_request, _control| Ok(result.clone()));
        let ctx = remote_bash_context(&sandbox, Some(hook), None);
        execute("RemoteBash", &input, &ctx)
    };

    // 成功
    match run_with(completed("hi", 0, false)) {
        ToolOutcome::Success(text) => assert_eq!(text, "hi"),
        other => panic!("成功结果映射错误: {other:?}"),
    }
    // 非零退出
    match run_with(completed("bad\nExit code: 7", 7, false)) {
        ToolOutcome::CommandFailed { text, exit_code } => {
            assert_eq!(text, "bad\nExit code: 7");
            assert_eq!(exit_code, 7);
        }
        other => panic!("非零退出映射错误: {other:?}"),
    }
    // 取消：退出码固定 130
    match run_with(completed("(无输出)\nCommand was interrupted", 1, true)) {
        ToolOutcome::CommandFailed { text, exit_code } => {
            assert_eq!(text, "(无输出)\nCommand was interrupted");
            assert_eq!(exit_code, 130);
        }
        other => panic!("取消结果映射错误: {other:?}"),
    }
    // 转入后台：成功结果带任务 ID / 目标身份 / 输出文件位置与通知承诺
    match run_with(RemoteBashOutcome::Backgrounded(RemoteBashBackground {
        task_id: "bg-auto-123-abc".to_string(),
        elapsed_ms: 1500,
        output_path: "/tmp/task.output".to_string(),
        target_workspace_id: "HOST:/b".to_string(),
        manual: false,
    })) {
        ToolOutcome::Success(text) => {
            assert!(text.contains("bg-auto-123-abc"), "{text}");
            assert!(text.contains("1500ms"), "{text}");
            assert!(text.contains("HOST:/b"), "{text}");
            assert!(text.contains("/tmp/task.output"), "{text}");
            assert!(text.contains("progress reminder in 5min"), "{text}");
        }
        other => panic!("转后台结果映射错误: {other:?}"),
    }

    // 钩子抛错（能力位为真、未取消）
    let hook: RemoteBashHook =
        Arc::new(|_request, _control| Err("target workspace is not open".into()));
    let ctx = remote_bash_context(&sandbox, Some(hook), None);
    match execute("RemoteBash", &input, &ctx) {
        ToolOutcome::Error(text) => assert_eq!(text, "target workspace is not open"),
        other => panic!("宿主错误应转工具错误: {other:?}"),
    }
}

#[test]
fn remote_bash_abort_before_dispatch_returns_interrupted_without_hook() {
    let sandbox = Sandbox::new("remote-bash-pre-abort");
    let calls = Arc::new(std::sync::Mutex::new(0usize));
    let counter = Arc::clone(&calls);
    let hook: RemoteBashHook = Arc::new(move |_request, _control| {
        *counter.lock().unwrap() += 1;
        Ok(completed("should not run", 0, false))
    });
    let ctx = remote_bash_context(&sandbox, Some(hook), Some(Arc::new(AtomicBool::new(true))));
    let input = json!({
        "command": "echo hi",
        "description": "Print",
        "target": "HOST:/b",
    });
    match execute("RemoteBash", &input, &ctx) {
        ToolOutcome::CommandFailed { text, exit_code } => {
            assert_eq!(text, "(无输出)\nCommand was interrupted");
            assert_eq!(exit_code, 130);
        }
        other => panic!("已取消时不应执行钩子: {other:?}"),
    }
    assert_eq!(*calls.lock().unwrap(), 0);
}

#[test]
fn remote_bash_background_outcome_pauses_only_when_manual() {
    let sandbox = Sandbox::new("remote-bash-bg-pause");
    let input = json!({
        "command": "sleep 30",
        "description": "Long sleep",
        "target": "HOST:/b",
    });
    let run = |manual: bool| {
        let hook: RemoteBashHook = Arc::new(move |_request, _control| {
            Ok(RemoteBashOutcome::Backgrounded(RemoteBashBackground {
                task_id: "bg-auto-1".to_string(),
                elapsed_ms: 100,
                output_path: "/tmp/bg-auto-1.output".to_string(),
                target_workspace_id: "HOST:/b".to_string(),
                manual,
            }))
        });
        let mut ctx = remote_bash_context(&sandbox, Some(hook), None);
        let pause = crate::tools::LoopPauseSignal::default();
        ctx.pause = Some(pause.clone());
        let outcome = execute("RemoteBash", &input, &ctx);
        let paused = pause.take();
        let source = pause.take_source_task();
        (outcome, paused, source)
    };

    let (manual_outcome, paused, source) = run(true);
    assert!(matches!(manual_outcome, ToolOutcome::Success(_)));
    assert!(paused, "手工转后台应暂停下一轮 LLM 请求");
    assert_eq!(source.as_deref(), Some("bg-auto-1"));

    let (auto_outcome, paused, source) = run(false);
    assert!(matches!(auto_outcome, ToolOutcome::Success(_)));
    assert!(!paused, "自动转后台不得暂停下一轮 LLM 请求");
    assert_eq!(source, None);
}

#[test]
fn remote_bash_manual_background_registry_roundtrip() {
    let sandbox = Sandbox::new("remote-bash-manual-registry");
    let hook: RemoteBashHook = Arc::new(move |_request, control| {
        let flag = control
            .manual_background
            .as_ref()
            .expect("tool_use_id 存在时应登记手工转后台标记");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while std::time::Instant::now() < deadline {
            if flag.load(std::sync::atomic::Ordering::Relaxed) {
                return Ok(RemoteBashOutcome::Backgrounded(RemoteBashBackground {
                    task_id: "bg-auto-manual".to_string(),
                    elapsed_ms: 50,
                    output_path: "/tmp/bg-auto-manual.output".to_string(),
                    target_workspace_id: "HOST:/b".to_string(),
                    manual: true,
                }));
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        Err("manual background was not requested".to_string())
    });
    let mut ctx = remote_bash_context(&sandbox, Some(hook), None);
    ctx.tool_use_id = Some("tu-manual".to_string());
    let pause = crate::tools::LoopPauseSignal::default();
    ctx.pause = Some(pause.clone());

    let clicker = std::thread::spawn(|| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while std::time::Instant::now() < deadline {
            if request_manual_background("tu-manual") {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        false
    });
    let input = json!({
        "command": "sleep 30",
        "description": "Long sleep",
        "target": "HOST:/b",
    });
    let outcome = execute("RemoteBash", &input, &ctx);
    assert!(
        clicker.join().unwrap(),
        "卡片点击应命中前台 RemoteBash 登记"
    );
    assert!(matches!(outcome, ToolOutcome::Success(_)));
    assert!(pause.take());
    assert_eq!(pause.take_source_task().as_deref(), Some("bg-auto-manual"));
    assert!(
        !is_foreground_bash_running("tu-manual"),
        "钩子返回后应注销手工转后台登记"
    );
    assert!(!request_manual_background("tu-manual"));
}

#[test]
fn execute_remote_bash_request_runs_in_target_workspace() {
    let sandbox = Sandbox::new("remote-bash-exec");
    let workspace = sandbox.workspace.to_string_lossy().to_string();
    let request = |command: &str, cwd: Value| {
        json!({
            "executionId": "exec-1",
            "workspacePath": workspace,
            "command": command,
            "cwd": cwd,
            "detach": false,
        })
    };

    let result = execute_remote_bash_request(
        &request("echo hello-remote-bash", Value::Null),
        Arc::new(AtomicBool::new(false)),
    )
    .expect("业务结果");
    assert_eq!(result["exitCode"], json!(0));
    assert_eq!(result["canceled"], json!(false));
    assert!(
        result.get("timedOut").is_none(),
        "结果契约不再有 timedOut 字段：{result}"
    );
    assert!(
        result["output"]
            .as_str()
            .unwrap_or("")
            .contains("hello-remote-bash"),
        "输出应含命令内容，实际 {result}"
    );

    let failed = execute_remote_bash_request(
        &request("echo oops 1>&2; exit 3", Value::Null),
        Arc::new(AtomicBool::new(false)),
    )
    .expect("业务结果");
    assert_eq!(failed["exitCode"], json!(3));
    assert!(
        failed["output"]
            .as_str()
            .unwrap_or("")
            .contains("Exit code: 3"),
        "非零退出应追加 Exit code，实际 {failed}"
    );

    // 相对 cwd 相对目标工作区根解析
    std::fs::create_dir_all(sandbox.workspace.join("sub")).unwrap();
    let relative_cwd = execute_remote_bash_request(
        &request("echo in-subdir", json!("sub")),
        Arc::new(AtomicBool::new(false)),
    )
    .expect("业务结果");
    assert_eq!(relative_cwd["exitCode"], json!(0));
    assert!(relative_cwd["output"]
        .as_str()
        .unwrap_or("")
        .contains("in-subdir"));

    // 目录不存在：错误且不启动 shell
    let missing_cwd = execute_remote_bash_request(
        &request("echo never", json!("missing-dir")),
        Arc::new(AtomicBool::new(false)),
    )
    .expect("业务结果");
    assert!(
        missing_cwd["error"]
            .as_str()
            .unwrap_or("")
            .contains("working directory is not available"),
        "缺目录应报错，实际 {missing_cwd}"
    );
}

#[test]
fn execute_remote_bash_request_cancel_and_unbounded_run() {
    let sandbox = Sandbox::new("remote-bash-cancel-unbounded");
    let workspace = sandbox.workspace.to_string_lossy().to_string();
    let make_request = |command: &str| {
        json!({
            "executionId": "exec-cancel",
            "workspacePath": workspace,
            "command": command,
            "cwd": Value::Null,
            "detach": false,
        })
    };

    // 取消：运行中置位取消标记
    let cancel = Arc::new(AtomicBool::new(false));
    let setter = Arc::clone(&cancel);
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(150));
        setter.store(true, std::sync::atomic::Ordering::Relaxed);
    });
    let canceled = execute_remote_bash_request(&make_request("sleep 5"), cancel).expect("业务结果");
    assert_eq!(canceled["canceled"], json!(true));
    assert_eq!(canceled["exitCode"], json!(130));
    assert!(canceled["output"]
        .as_str()
        .unwrap_or("")
        .contains("Command was interrupted"));

    // 目标 Core 不自行超时（specs/069 FR-006）：未取消的命令一直跑到自然退出。
    let completed = execute_remote_bash_request(
        &make_request("sleep 0.2; echo finished"),
        Arc::new(AtomicBool::new(false)),
    )
    .expect("业务结果");
    assert_eq!(completed["exitCode"], json!(0));
    assert_eq!(completed["canceled"], json!(false));
    assert!(completed["output"]
        .as_str()
        .unwrap_or("")
        .contains("finished"));
    assert!(completed.get("timedOut").is_none());
}

#[test]
fn remote_bash_permission_matrix() {
    let files = crate::tools::WorkViewState::workspace();
    let perm = |args: Value, mode: &str| {
        crate::permission::resolve_tool_permission("RemoteBash", &args, mode, ".", "s-perm", &files)
            .0
    };
    let args = |command: &str, target: &str| {
        json!({
            "command": command,
            "description": "probe",
            "target": target,
        })
    };

    // 只读命令：三档都直接放行
    for mode in ["manual", "risk", "auto"] {
        let result = perm(args("ls -la", "HOST:/b"), mode);
        assert_eq!(result["behavior"], json!("allow"), "mode={mode}");
    }

    // 非只读命令：manual 询问且文案含目标身份与命令
    let manual = perm(args("npm test", "HOST:/b"), "manual");
    assert_eq!(manual["behavior"], json!("ask"));
    assert!(
        manual["message"].as_str().unwrap_or("").contains("HOST:/b")
            && manual["message"]
                .as_str()
                .unwrap_or("")
                .contains("npm test"),
        "确认文案应含目标身份与命令：{manual}"
    );
    // risk 模式普通非只读放行；破坏性命令询问
    assert_eq!(
        perm(args("npm test", "HOST:/b"), "risk")["behavior"],
        json!("allow")
    );
    let destructive = perm(args("dd if=/dev/zero of=x", "HOST:/b"), "risk");
    assert_eq!(destructive["behavior"], json!("ask"));
    assert!(destructive["message"].as_str().unwrap_or("").contains("⚠️"));
    // risk 模式 detach 逃生询问
    let detach = perm(
        json!({
            "command": "nohup server &",
            "description": "start server",
            "target": "HOST:/b",
            "detach": true,
        }),
        "risk",
    );
    assert_eq!(detach["behavior"], json!("ask"));
    assert!(detach["message"]
        .as_str()
        .unwrap_or("")
        .contains("脱离管理"));
    // auto 模式放行非只读（含 sleep）——固定非 restricted 的睡眠闸门不在这里拦
    assert_eq!(
        perm(args("npm test", "HOST:/b"), "auto")["behavior"],
        json!("allow")
    );
    assert_eq!(
        perm(args("sleep 30", "HOST:/b"), "auto")["behavior"],
        json!("allow")
    );
    // 固定非 restricted：manual 下 sleep 30 只是普通非只读询问，不返回 sleep 闸门文案
    let sleep_manual = perm(args("sleep 30", "HOST:/b"), "manual");
    assert_eq!(sleep_manual["behavior"], json!("ask"));
    assert!(!sleep_manual["message"]
        .as_str()
        .unwrap_or("")
        .contains("do not use `sleep`"));

    // 非法入参：直接拒绝，不弹确认框
    let invalid_command = perm(args("", "HOST:/b"), "manual");
    assert_eq!(invalid_command["behavior"], json!("deny"));
    let invalid_target = perm(args("npm test", "  "), "manual");
    assert_eq!(invalid_target["behavior"], json!("deny"));
    assert!(invalid_target["message"]
        .as_str()
        .unwrap_or("")
        .contains("Invalid target"));

    // 并发安全判定与 Bash 同口径
    assert!(is_concurrency_safe(
        "RemoteBash",
        &args("ls -la", "HOST:/b")
    ));
    assert!(!is_concurrency_safe(
        "RemoteBash",
        &args("npm test", "HOST:/b")
    ));
    // Explorer 角色白名单不含 RemoteBash
    let explorer = sub_agent_role_tools("Explorer").expect("Explorer 白名单");
    assert!(!explorer.contains(&"RemoteBash"));
}

/// 发起会话的 Overlay 状态与 Bash 的 sed Reminder 都不参与 RemoteBash：
/// 目标端永远按真实磁盘语义执行，且成功结果不附带 `sed` silent 提醒（specs/068 FR-003）。
#[test]
fn remote_bash_ignores_origin_overlay_and_sed_reminder() {
    let sandbox = Sandbox::new("remote-bash-overlay");
    let hook: RemoteBashHook = Arc::new(|_request, _control| Ok(completed("sed-output", 0, false)));
    let mut ctx = remote_bash_context(&sandbox, Some(hook), None);
    ctx.work_view = crate::tools::WorkViewState::ViewUnavailable("origin view broken".to_string());
    let input = json!({
        "command": "sed -n 1p f",
        "description": "Read with sed",
        "target": "HOST:/b",
    });
    match execute("RemoteBash", &input, &ctx) {
        ToolOutcome::Success(text) => assert_eq!(text, "sed-output"),
        other => panic!("Overlay 状态不应阻塞 RemoteBash，实际 {other:?}"),
    }
    assert!(
        execute("RemoteBash", &input, &ctx)
            .new_messages()
            .is_empty(),
        "RemoteBash 不应注入 Bash 的 sed Reminder"
    );
}

#[test]
fn execute_remote_bash_request_checks_capability_and_detach_gate() {
    let sandbox = Sandbox::new("remote-bash-target-gates");
    let workspace = sandbox.workspace.to_string_lossy().to_string();
    let request = json!({
        "executionId": "exec-gate",
        "workspacePath": workspace,
        "command": "nohup server &",
        "cwd": Value::Null,
        "detach": false,
    });
    let gated =
        execute_remote_bash_request(&request, Arc::new(AtomicBool::new(false))).expect("业务结果");
    assert!(gated["error"]
        .as_str()
        .unwrap_or("")
        .contains("RemoteBash: command uses `nohup`"));

    let mut detached = request.clone();
    detached["command"] = json!("echo ok");
    set_remote_bash_capability(&sandbox, false);
    let blocked =
        execute_remote_bash_request(&detached, Arc::new(AtomicBool::new(false))).expect("业务结果");
    assert_eq!(
        blocked["error"],
        json!("current host does not support cross-workspace remote bash")
    );
}
