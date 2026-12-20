//! `bash_task` 单测：任务注册表、输出文件、完成通知文案、进程生命周期。

use super::*;
use crate::test_support::Sandbox;
use std::sync::Mutex;
use std::time::Instant;

/// 钩子捕获到的调用
#[derive(Default)]
struct Captured {
    notifications: Mutex<Vec<(String, String)>>,
    background_syncs: Mutex<Vec<String>>,
}

fn hooks(captured: &Arc<Captured>) -> Hooks {
    let notify = Arc::clone(captured);
    let sync = Arc::clone(captured);
    Hooks {
        notify: Arc::new(move |session_id: &str, content: &str| {
            notify
                .notifications
                .lock()
                .unwrap()
                .push((session_id.to_string(), content.to_string()));
        }),
        sync_background: Arc::new(move |session_id: &str| {
            sync.background_syncs
                .lock()
                .unwrap()
                .push(session_id.to_string());
        }),
    }
}

fn wait_for_notification(captured: &Captured, timeout_ms: u64) -> Option<(String, String)> {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    loop {
        if let Some(item) = captured.notifications.lock().unwrap().first().cloned() {
            return Some(item);
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn finished(status: TaskStatus, exit_code: i32, duration_ms: u64) -> FinishedTask {
    FinishedTask {
        task_id: "bg-1700000000000-abc".to_string(),
        description: "List files in current directory".to_string(),
        session_id: "s-bg".to_string(),
        status,
        exit_code,
        duration_ms,
        target_workspace_id: None,
    }
}

// ==================== 文案 ====================

#[test]
fn format_duration_matches_spec() {
    assert_eq!(format_duration(0), "0ms");
    assert_eq!(format_duration(999), "999ms");
    assert_eq!(format_duration(1000), "1.0s");
    assert_eq!(format_duration(1500), "1.5s");
    // `toFixed(1)` 的平局远离零进位：1.25 → "1.3"（Rust `{:.1}` 会给 "1.2"）；
    // 1.15 的 double 略小于 1.15，仍是 "1.1"
    assert_eq!(format_duration(1250), "1.3s");
    assert_eq!(format_duration(2250), "2.3s");
    assert_eq!(format_duration(1150), "1.1s");
    assert_eq!(format_duration(1750), "1.8s");
    assert_eq!(format_duration(59_999), "60.0s");
    assert_eq!(format_duration(60_000), "1m 0s");
    assert_eq!(format_duration(95_000), "1m 35s");
}

#[test]
fn task_id_shape() {
    let task_id = generate_task_id();
    assert!(task_id.starts_with("bg-"), "{task_id}");
    assert_eq!(task_id.matches('-').count(), 2, "{task_id}");
    assert_ne!(generate_task_id(), generate_task_id());
}

#[test]
fn completion_notification_matches_spec_text() {
    let completed = finished(TaskStatus::Completed, 0, 1500);
    assert_eq!(
        build_completion_notification(&completed, ""),
        "Background task completed\n\
         Task: bg-1700000000000-abc\n\
         Description: Background command \"List files in current directory\" completed (exit code 0)\n\
         Duration: 1.5s"
    );

    assert_eq!(
        build_completion_notification(&completed, "hello\n"),
        "Background task completed\n\
         Task: bg-1700000000000-abc\n\
         Description: Background command \"List files in current directory\" completed (exit code 0)\n\
         Duration: 1.5s\n\
         Output (first 500 chars):\n\
         hello\n"
    );

    let failed = finished(TaskStatus::Failed, 3, 200);
    assert!(build_completion_notification(&failed, "")
        .contains("Description: Background command \"List files in current directory\" failed with exit code 3"));
    assert!(build_completion_notification(&failed, "").contains("Duration: 200ms"));

    let stopped = finished(TaskStatus::Killed, 1, 200);
    assert!(build_completion_notification(&stopped, "").contains(
        "Description: Background command \"List files in current directory\" was stopped"
    ));
}

#[test]
fn completion_notification_truncates_output_at_five_hundred_chars() {
    let completed = finished(TaskStatus::Completed, 0, 1000);
    let long = "x".repeat(600);
    let notification = build_completion_notification(&completed, &long);
    assert!(notification.ends_with(&format!("{}\n...", "x".repeat(500))));

    // 恰好 500 字符：不追加省略号
    let exact = "y".repeat(500);
    let notification = build_completion_notification(&completed, &exact);
    assert!(notification.ends_with(&exact));
    assert!(!notification.ends_with("..."));
}

// ==================== 输出路径 ====================

#[test]
fn output_path_follows_config_home_per_session() {
    let sandbox = Sandbox::new("bash-task-paths");
    let root = sandbox
        .home
        .join(&sandbox.config_dir_name)
        .join(TASK_OUTPUT_DIR_NAME);
    assert_eq!(task_output_dir().unwrap(), root);
    assert_eq!(
        task_output_path("s-bg", "bg-1-2").unwrap(),
        root.join("s-bg").join("bg-1-2.output")
    );
    // 非法会话 id 拒绝落路径（防路径穿越）
    assert!(task_output_path("../escape", "bg-1-2").is_err());
    assert!(task_output_path("a/b", "bg-1-2").is_err());
}

#[test]
fn delete_outputs_for_session_removes_the_session_directory() {
    let sandbox = Sandbox::new("bash-task-delete-outputs");
    let path = task_output_path("s-bg", "bg-1-2").unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "output").unwrap();
    let other = task_output_path("s-other", "bg-9-9").unwrap();
    std::fs::create_dir_all(other.parent().unwrap()).unwrap();
    std::fs::write(&other, "output").unwrap();

    delete_outputs_for_session("s-bg");
    assert!(!path.exists(), "会话输出目录应整体删除");
    assert!(other.exists(), "其它会话的输出不受影响");
    // 不存在的会话删除不报错
    delete_outputs_for_session("s-gone");
}

// ==================== 注册表与进程 ====================

#[test]
fn spawn_background_writes_output_and_notifies() {
    let sandbox = Sandbox::new("bash-task-spawn");
    reset_for_test();

    let captured = Arc::new(Captured::default());
    let task_id = spawn_background(
        "echo hello",
        &sandbox.workspace.to_string_lossy(),
        "Say hello",
        "s-bg",
        Some(hooks(&captured)),
    )
    .expect("spawn background");

    assert_eq!(running_count_for_session("s-bg"), 1);
    assert_eq!(running_count_for_session("s-other"), 0);

    let (session_id, notification) = wait_for_notification(&captured, 10_000).expect("完成通知");
    assert_eq!(session_id, "s-bg");
    assert!(
        notification.contains("Background task completed"),
        "{notification}"
    );
    assert!(
        notification.contains(&format!("Task: {task_id}")),
        "{notification}"
    );
    assert!(
        notification
            .contains("Description: Background command \"Say hello\" completed (exit code 0)"),
        "{notification}"
    );
    assert!(
        notification.contains("Output (first 500 chars):\nhello"),
        "{notification}"
    );

    // 输出文件就是子进程的 stdout（file mode）
    let path = task_output_path("s-bg", &task_id).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap().trim_end(), "hello");
    assert_eq!(task_status(&task_id), Some(TaskStatus::Completed));
    assert_eq!(running_count_for_session("s-bg"), 0);

    // 增减各同步一次 background 事实（注册时 + 完成时）
    assert_eq!(captured.background_syncs.lock().unwrap().len(), 2);
    reset_for_test();
}

#[test]
fn background_failure_reports_a_non_zero_exit_code() {
    let sandbox = Sandbox::new("bash-task-failure");
    reset_for_test();

    let captured = Arc::new(Captured::default());
    spawn_background(
        "exit 7",
        &sandbox.workspace.to_string_lossy(),
        "Fail",
        "s-bg",
        Some(hooks(&captured)),
    )
    .expect("spawn background");

    let (_, notification) = wait_for_notification(&captured, 10_000).expect("完成通知");
    assert!(
        notification.contains("failed with exit code 7"),
        "{notification}"
    );
    reset_for_test();
}

#[test]
fn aborting_a_session_drops_the_completion_notification() {
    let sandbox = Sandbox::new("bash-task-abort");
    reset_for_test();

    let captured = Arc::new(Captured::default());
    spawn_background(
        "sleep 30",
        &sandbox.workspace.to_string_lossy(),
        "Sleep",
        "s-bg",
        Some(hooks(&captured)),
    )
    .expect("spawn background");
    assert_eq!(running_count_for_session("s-bg"), 1);

    // 对齐 `abortBackgroundTasksForSession`：先移除记录再 kill，
    // 因此完成回调查不到记录，被中止的任务不会发通知。
    assert_eq!(abort_tasks_for_session("s-bg"), 1);
    assert_eq!(abort_tasks_for_session("s-bg"), 0);
    assert_eq!(running_count_for_session("s-bg"), 0);
    assert!(
        wait_for_notification(&captured, 500).is_none(),
        "被中止的任务不应发通知"
    );
    reset_for_test();
}

#[test]
fn completing_tasks_fire_the_completed_event() {
    let sandbox = Sandbox::new("bash-task-event");
    reset_for_test();

    let seen: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&seen);
    let subscription = on_task_completed(Arc::new(move |task: &FinishedTask| {
        sink.lock().unwrap().push(task.task_id.clone());
    }));

    let captured = Arc::new(Captured::default());
    let task_id = spawn_background(
        "echo done",
        &sandbox.workspace.to_string_lossy(),
        "Echo",
        "s-bg",
        Some(hooks(&captured)),
    )
    .expect("spawn background");
    wait_for_notification(&captured, 10_000).expect("完成通知");

    let deadline = Instant::now() + Duration::from_millis(2000);
    while seen.lock().unwrap().is_empty() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        seen.lock().unwrap().as_slice(),
        std::slice::from_ref(&task_id)
    );

    // 取消订阅后不再收到事件
    off_task_completed(subscription);
    let before = seen.lock().unwrap().len();
    let captured = Arc::new(Captured::default());
    spawn_background(
        "echo again",
        &sandbox.workspace.to_string_lossy(),
        "Echo again",
        "s-bg",
        Some(hooks(&captured)),
    )
    .expect("spawn background");
    wait_for_notification(&captured, 10_000).expect("完成通知");
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(seen.lock().unwrap().len(), before);
    reset_for_test();
}

/// 完成收尾的钩子顺序：注册时 `sync`；任务结束时必须 **`notify`（唤醒引擎置
/// running）先于 `sync_background`（清 background）**。顺序反了会先推出一份
/// 「running=false 且 background=false」的瞬时 idle 运行时快照，被宿主差分成
/// running → idle 而误武装「任务完成」绿灯——完成通知触发的接续查询其实还在继续
/// （见 `handle_finish` 的顺序注释）。
#[test]
fn completion_notifies_the_engine_before_clearing_background() {
    let sandbox = Sandbox::new("bash-task-finish-order");
    reset_for_test();

    let events: Arc<Mutex<Vec<&'static str>>> = Arc::new(Mutex::new(Vec::new()));
    let notify_events = Arc::clone(&events);
    let sync_events = Arc::clone(&events);
    let ordered_hooks = Hooks {
        notify: Arc::new(move |_session_id: &str, _content: &str| {
            notify_events.lock().unwrap().push("notify");
        }),
        sync_background: Arc::new(move |_session_id: &str| {
            sync_events.lock().unwrap().push("sync");
        }),
    };
    spawn_background(
        "echo order",
        &sandbox.workspace.to_string_lossy(),
        "Echo order",
        "s-bg",
        Some(ordered_hooks),
    )
    .expect("spawn background");

    let deadline = Instant::now() + Duration::from_millis(10_000);
    while events.lock().unwrap().len() < 3 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        events.lock().unwrap().as_slice(),
        ["sync", "notify", "sync"].as_slice(),
        "注册时 sync 一次；完成收尾必须 notify 先于 sync_background"
    );
    reset_for_test();
}

/// 后台任务提醒对照表测试：数据在 `core-rs/fixtures/backgroundReminder.json`。
///
/// 间隔档位（5 / 10 / 20 / 30 / 30…）、
/// 提醒时钟推进（空闲累加 / 暂停不累加 / 一次跨多档）、提醒文案逐字一致、
/// 兜底提醒门槛（距上次访问满 3 分钟，或还没兜底过的 sleep 任务）逐条一致。
#[test]
fn background_reminder_parity() {
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("../fixtures/backgroundReminder.json"))
            .expect("parse backgroundReminderParity.json");

    let intervals: Vec<u64> = fixture["intervalsMin"]
        .as_array()
        .expect("intervalsMin")
        .iter()
        .map(|value| value.as_u64().expect("interval"))
        .collect();
    assert_eq!(intervals, BACKGROUND_REMINDER_INTERVALS_MIN.to_vec());

    assert_eq!(
        fixture["fallbackMinIntervalMs"]
            .as_u64()
            .expect("fallbackMinIntervalMs"),
        BACKGROUND_FALLBACK_REMINDER_MIN_INTERVAL_MS,
        "兜底门槛的最小提醒间隔与对照表一致"
    );

    assert_eq!(
        fixture["firstLabel"].as_str().expect("firstLabel"),
        background_reminder_interval_label(0)
    );

    for case in fixture["intervalLabelCases"]
        .as_array()
        .expect("intervalLabelCases")
    {
        let round = case["round"].as_u64().expect("round") as usize;
        assert_eq!(
            background_reminder_interval_min(round),
            case["min"].as_u64().expect("min"),
            "round {round}"
        );
        assert_eq!(
            background_reminder_interval_label(round),
            case["label"].as_str().expect("label"),
            "round {round}"
        );
    }

    for case in fixture["clockCases"].as_array().expect("clockCases") {
        let mut clock = ReminderClock::default();
        for step in case["steps"].as_array().expect("steps") {
            let awake_ms = step["awakeMs"].as_u64().expect("awakeMs");
            let expected: Vec<usize> = step["fired"]
                .as_array()
                .expect("fired")
                .iter()
                .map(|value| value.as_u64().expect("round") as usize)
                .collect();
            assert_eq!(
                advance_reminder_clock(&mut clock, awake_ms),
                expected,
                "case: {}",
                case["name"]
            );
        }
    }

    for case in fixture["textCases"].as_array().expect("textCases") {
        let text = build_background_reminder_text(
            case["taskId"].as_str().expect("taskId"),
            case["description"].as_str().expect("description"),
            case["command"].as_str().expect("command"),
            case["elapsedMs"].as_u64().expect("elapsedMs"),
            case["output"].as_str().expect("output"),
            case["nextIntervalLabel"]
                .as_str()
                .expect("nextIntervalLabel"),
            case["killCommand"].as_str().expect("killCommand"),
        );
        assert_eq!(
            text,
            case["expected"].as_str().expect("expected"),
            "case: {}",
            case["name"]
        );
    }

    // 兜底门槛：now 固定，上次访问时刻按 sinceLastAccessMs 倒推，结果与对照表逐条一致
    // （含 sleep 豁免：命令含 sleep 且还没兜底过的任务刚注册也进列表，且只走一次）。
    let fallback_now_ms: u64 = 10 * 60_000;
    for case in fixture["fallbackQualifyCases"]
        .as_array()
        .expect("fallbackQualifyCases")
    {
        let since_last_access_ms = case["sinceLastAccessMs"]
            .as_u64()
            .expect("sinceLastAccessMs");
        let command = case["command"].as_str().expect("command");
        let fallback_reminded = case["fallbackReminded"]
            .as_bool()
            .expect("fallbackReminded");
        assert_eq!(
            qualifies_fallback_reminder(
                fallback_now_ms - since_last_access_ms,
                command,
                fallback_reminded,
                fallback_now_ms,
            ),
            case["expected"].as_bool().expect("expected"),
            "case: {}",
            case["name"]
        );
    }
}

// ==================== 运行中清单（压缩携带） ====================

fn running_task(task_id: &str, description: &str, command: &str) -> RunningTask {
    RunningTask {
        task_id: task_id.to_string(),
        description: description.to_string(),
        command: command.to_string(),
        pid: 4242,
        start_time: 1_700_000_000_000,
        target_workspace_id: None,
    }
}

#[test]
fn running_tasks_section_is_none_for_an_empty_registry() {
    // 空集不产出章节：压缩产物与不实现本特性时逐字节相同
    assert_eq!(build_running_tasks_section(&[]), None);
}

#[test]
fn running_tasks_section_lists_id_and_description_in_registration_order() {
    let section = build_running_tasks_section(&[
        running_task("bg-1", "跑测试", "npm test"),
        running_task("bg-2", "起 dev server", "起 dev server"),
    ])
    .expect("非空集应有章节");

    assert!(section.starts_with("### 后台任务\n"), "{section}");
    // 注册序：bg-1 先于 bg-2
    let first = section.find("- bg-1：跑测试").expect("bg-1 行");
    let second = section.find("- bg-2：起 dev server").expect("bg-2 行");
    assert!(first < second, "{section}");
    // command 与 description 不同时补命令，相同时不重复
    assert!(
        section.contains("- bg-1：跑测试（命令：`npm test`）"),
        "{section}"
    );
    assert_eq!(section.matches("起 dev server").count(), 1, "{section}");
}

#[test]
fn running_tasks_section_omits_volatile_fields() {
    // 已运行时长 / pid / 输出不进正文：它们每秒都变，会让摘要消息在重放与估算里抖动
    let mut task = running_task("bg-1", "跑测试", "npm test");
    task.start_time = 1_700_000_000_000;
    let section = build_running_tasks_section(&[task.clone()]).expect("非空集应有章节");
    assert!(!section.contains("4242"), "{section}");
    assert!(!section.contains("1700000000000"), "{section}");
    // 章节正文是中文：英文 `Elapsed` 抓不到「已运行 5 分钟」这类时长文案，
    // 因此用「换个 start_time 输出必须一模一样」直接锁「不含时长」。
    task.start_time += 3_600_000;
    assert_eq!(
        build_running_tasks_section(&[task]),
        Some(section),
        "start_time 变化不应影响章节正文"
    );
}

#[test]
fn running_tasks_section_caps_the_list_and_reports_the_remainder() {
    let tasks: Vec<RunningTask> = (0..COMPACT_TASKS_MAX + 3)
        .map(|index| running_task(&format!("bg-{index}"), "任务", "任务"))
        .collect();
    let section = build_running_tasks_section(&tasks).expect("非空集应有章节");
    assert_eq!(
        section.matches("- bg-").count(),
        COMPACT_TASKS_MAX,
        "只列前 {COMPACT_TASKS_MAX} 个: {section}"
    );
    assert!(section.contains("另有 3 个运行中任务未列出"), "{section}");
}

#[test]
fn running_tasks_section_is_deterministic_for_the_same_input() {
    // 同一份注册表快照两次渲染结果相同：压缩产物不因时间流逝而变化。
    // 两次调用的系统时间不同，若函数读了时钟（或任何进程状态）这里就会红。
    let tasks = vec![
        running_task("bg-1", "跑测试", "npm test"),
        running_task("bg-2", "起 dev server", "npm run dev"),
    ];
    assert_eq!(
        build_running_tasks_section(&tasks),
        build_running_tasks_section(&tasks)
    );
}

// ==================== RemoteBash 后台任务（specs/069） ====================

#[test]
fn remote_task_register_finish_notifies_with_target_and_output_file() {
    let _sandbox = Sandbox::new("bash-task-remote-finish");
    reset_for_test();
    let captured = Arc::new(Captured::default());
    let hook = hooks(&captured);

    let path = register_remote_task(
        "bg-auto-remote-1",
        "Build project",
        "npm run build",
        "s-remote",
        "HOST:/b",
        Arc::new(|| {}),
        Some(hook.clone()),
    )
    .expect("register remote task");
    assert_eq!(running_count_for_session("s-remote"), 1);
    assert!(path.exists(), "转后台时应创建空输出文件");
    let running = running_tasks_for_session("s-remote");
    assert_eq!(running.len(), 1);
    assert_eq!(running[0].pid, 0);
    assert_eq!(running[0].target_workspace_id.as_deref(), Some("HOST:/b"));

    assert!(finish_remote_task(
        "bg-auto-remote-1",
        0,
        "remote-output",
        None,
        Some(&hook),
    ));
    assert_eq!(running_count_for_session("s-remote"), 0);
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "remote-output",
        "完整输出应写入发起方任务输出文件"
    );
    let (session_id, notification) = wait_for_notification(&captured, 1_000).expect("完成通知");
    assert_eq!(session_id, "s-remote");
    assert!(
        notification.contains("Background task completed"),
        "{notification}"
    );
    assert!(
        notification.contains("Task: bg-auto-remote-1"),
        "{notification}"
    );
    assert!(
        notification.contains("Workspace: HOST:/b"),
        "远程任务完成通知应带目标身份：{notification}"
    );
    assert!(
        notification.contains("Output (first 500 chars):\nremote-output"),
        "{notification}"
    );
    assert_eq!(captured.background_syncs.lock().unwrap().len(), 2);
    reset_for_test();
}

#[test]
fn remote_task_failure_notification_names_error_and_target() {
    let _sandbox = Sandbox::new("bash-task-remote-failure");
    reset_for_test();
    let captured = Arc::new(Captured::default());
    let hook = hooks(&captured);
    let path = register_remote_task(
        "bg-auto-remote-fail",
        "Build project",
        "npm run build",
        "s-remote-fail",
        "HOST:/b",
        Arc::new(|| {}),
        Some(hook.clone()),
    )
    .expect("register remote task");
    assert!(finish_remote_task(
        "bg-auto-remote-fail",
        -1,
        "",
        Some("target workspace connection lost"),
        Some(&hook),
    ));
    let (_, notification) = wait_for_notification(&captured, 1_000).expect("失败通知");
    assert!(
        notification.contains("failed with exit code -1"),
        "{notification}"
    );
    assert!(
        notification.contains("Error: target workspace connection lost"),
        "{notification}"
    );
    assert!(
        notification.contains("Workspace: HOST:/b"),
        "{notification}"
    );
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "target workspace connection lost"
    );
    assert_eq!(running_count_for_session("s-remote-fail"), 0);
    reset_for_test();
}

#[test]
fn remote_task_abort_invokes_kill_callback_and_suppresses_completion() {
    let _sandbox = Sandbox::new("bash-task-remote-abort");
    reset_for_test();
    let kills = Arc::new(Mutex::new(0usize));
    let kill_counter = Arc::clone(&kills);
    let captured = Arc::new(Captured::default());
    let hook = hooks(&captured);
    register_remote_task(
        "bg-auto-remote-abort",
        "Long task",
        "sleep 30",
        "s-remote-abort",
        "HOST:/b",
        Arc::new(move || *kill_counter.lock().unwrap() += 1),
        Some(hook.clone()),
    )
    .expect("register remote task");
    assert_eq!(abort_tasks_for_session("s-remote-abort"), 1);
    assert_eq!(*kills.lock().unwrap(), 1, "中止应调用远程任务的 on_kill");
    assert_eq!(running_count_for_session("s-remote-abort"), 0);
    assert!(
        !finish_remote_task("bg-auto-remote-abort", 0, "late output", None, Some(&hook),),
        "记录已移除后迟到的完成应答应丢弃"
    );
    assert!(
        captured.notifications.lock().unwrap().is_empty(),
        "被中止任务不得发完成通知"
    );
    reset_for_test();
}

#[test]
fn remote_reminder_text_omits_pid_kill_and_output_but_names_target() {
    let text = build_remote_background_reminder_text(
        "bg-auto-1",
        "Build project",
        "npm run build",
        "HOST:/b",
        90_000,
        "10min",
    );
    assert!(text.contains("in workspace HOST:/b"), "{text}");
    assert!(text.contains("Description: Build project"), "{text}");
    assert!(text.contains("Command: npm run build"), "{text}");
    assert!(text.contains("Elapsed: 1m 30s"), "{text}");
    assert!(text.contains("Next reminder in 10min."), "{text}");
    assert!(!text.contains("pid"), "{text}");
    assert!(!text.contains("kill"), "{text}");
    assert!(!text.contains("Current output"), "{text}");
}

#[test]
fn remote_running_tasks_section_lists_target_workspace() {
    let mut remote = running_task("bg-auto-1", "Build project", "npm run build");
    remote.target_workspace_id = Some("HOST:/b".to_string());
    let section = build_running_tasks_section(&[remote]).expect("非空集应有章节");
    assert!(
        section.contains("压缩开始时以下后台任务仍在运行："),
        "{section}"
    );
    assert!(
        section
            .contains("- bg-auto-1：Build project（命令：`npm run build`）（工作区：`HOST:/b`）"),
        "{section}"
    );
}
