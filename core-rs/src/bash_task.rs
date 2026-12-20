//! 后台 Bash 任务：注册表、输出文件、完成通知。
//!
//! 未实现的部分（暂无消费方）：
//! - `TaskOutput` 的 pipe mode（内存 buffer + 超限 spill 到磁盘）：前台输出由
//!   `tools::read_pipe` 直接读管道，后台输出由子进程直接写文件 fd，不需要这一层。
//! - 5GB 磁盘看门狗（`SIZE_WATCHDOG_INTERVAL_MS`）：仅在后台输出文件异常膨胀时生效的
//!   保护措施，暂无对应实现。
//! - `TaskOutput` 的进度轮询（`ProgressCallback`）：后台任务不报进度。

use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::util;

/// 任务输出目录名（`src/config/project.json` 的 `tmpTaskDirName`，build.rs 构建期
/// 烧入——源码不持有产品字面量，与 TS 侧同一配置来源）
pub const TASK_OUTPUT_DIR_NAME: &str = env!("TC_TMP_TASK_DIR_NAME");

/// 子进程退出轮询间隔（与前台 `run_bash` 的等待节奏一致）
const POLL_INTERVAL_MS: u64 = 30;

/// 完成通知里附带的 stdout 预览上限（对齐 `buildCompletionNotification`）
const NOTIFICATION_OUTPUT_CHARS: usize = 500;

/// 后台任务周期性提醒的间隔（分钟）：第 1 次 5min，其后 10 / 20 / 30min，再往后固定 30min。
///
pub const BACKGROUND_REMINDER_INTERVALS_MIN: [u64; 4] = [5, 10, 20, 30];

/// 同一任务两次提醒之间的最小间隔（查询结束兜底门槛）：距上次「访问」不足 3 分钟、
/// 且不满足 sleep 豁免的任务，查询结束时不进兜底提醒列表——它刚被周期提醒报告过，
/// 或本轮查询刚刚看过它。
///
pub const BACKGROUND_FALLBACK_REMINDER_MIN_INTERVAL_MS: u64 = 3 * 60_000;

/// 任务是否满足查询结束的兜底门槛：距上次访问满最小间隔，或命令含 `sleep` 子命令、
/// 且本任务还没兜底过（sleep 类任务在等一个定时事件，最需要被提醒「别去轮询，等通知」，
/// 因此刚注册也兜底一次）。
///
/// `last_accessed_ms` 是该任务上次被「访问」的时刻（周期提醒投递 / 查询结束，任务注册时
/// 取开始时间）；`fallback_reminded` 是「已经兜底提醒过」（含手工转后台时预置的抑制标记），
/// sleep 豁免据此只生效一次，否则查询结束会每轮命中。纯函数，供两侧对等测试共用。
pub fn qualifies_fallback_reminder(
    last_accessed_ms: u64,
    command: &str,
    fallback_reminded: bool,
    now_ms: u64,
) -> bool {
    if now_ms.saturating_sub(last_accessed_ms) >= BACKGROUND_FALLBACK_REMINDER_MIN_INTERVAL_MS {
        return true;
    }
    !fallback_reminded && crate::tools::contains_sleep_command(command)
}

/// 提醒里附带的任务输出尾部字符数（与完成通知的 500 保持一致）
pub const BACKGROUND_REMINDER_OUTPUT_CHARS: usize = 500;

/// 提醒调度线程的轮询间隔：1s 粒度足够（最小间隔是分钟级），开销可忽略
pub const BACKGROUND_REMINDER_TICK_MS: u64 = 1000;

/// 第 `round` 次提醒与上一次之间的分钟数（round 从 0 起；越界取最后一档）
pub fn background_reminder_interval_min(round: usize) -> u64 {
    BACKGROUND_REMINDER_INTERVALS_MIN[round.min(BACKGROUND_REMINDER_INTERVALS_MIN.len() - 1)]
}

/// 第 `round` 次提醒的间隔标签（如 `5min` / `30min`）
pub fn background_reminder_interval_label(round: usize) -> String {
    format!("{}min", background_reminder_interval_min(round))
}

/// 按当前 OS 生成可执行的 kill 命令（与提醒文案同一口径）
pub fn background_reminder_kill_command(pid: u32) -> String {
    if cfg!(windows) {
        format!("taskkill /T /F /PID {pid}")
    } else {
        format!("kill {pid}")
    }
}

// ==================== 输出文件 ====================

/// 任务输出根目录：`~/<configDir>/<tmpTaskDirName>`（`tmpTaskDirName` 来自
/// `src/config/project.json`，build.rs 构建期烧入——源码不持有产品字面量）。
///
/// 落点按用户隔离：`configHome` 在用户主目录下，同机多 OS 用户 / 多 SSH 账号
/// 各写各的目录，不存在共享 `/tmp` 上的跨用户权限冲突（第二个用户建不出输出
/// 文件、输出对其他用户可读）。宿主环境或主目录解析不出时返回错误，**不**
/// 回退全局共享目录（架构铁律 1：不过度 fallback）。
pub fn task_output_dir() -> Result<PathBuf, String> {
    Ok(crate::config::config_home()?.join(TASK_OUTPUT_DIR_NAME))
}

/// 任务输出文件路径：`<task_output_dir>/<sessionId>/<taskId>.output`。
///
/// 会话再分一层：对话删除与对话空间清理（`history.rs` 的
/// `delete_single_conversation` / `remove_conversation_space`）按会话 id 整目录
/// 删除，输出文件跟随对话生命周期，不在配置目录里留孤儿。
pub fn task_output_path(session_id: &str, task_id: &str) -> Result<PathBuf, String> {
    crate::history::validate_session_id(session_id)?;
    Ok(task_output_dir()?
        .join(session_id)
        .join(format!("{task_id}.output")))
}

/// 删除指定会话的全部任务输出（对话删除 / 对话空间清理调用）。
///
/// 尽力而为：任务还在跑时输出文件被子进程句柄占着（Windows 上删不掉），删除
/// 对话不应因此失败——与 `history::delete_session_tool_results` 的忽略口径一致。
pub fn delete_outputs_for_session(session_id: &str) {
    let Ok(dir) = task_output_dir() else {
        return;
    };
    let _ = std::fs::remove_dir_all(dir.join(session_id));
}

/// 任务 ID：`bg-<millis>-<suffix>`（对齐 `LocalShellTask.generateTaskId`）
pub fn generate_task_id() -> String {
    format!("bg-{}-{}", util::now_millis(), util::random_suffix())
}

/// 自动转后台的任务 ID：`bg-auto-<millis>-<suffix>`
/// （对齐 `Exec.autoBackgroundCommand` 的 `bg-auto-` 前缀，便于区分两种来源）
pub fn generate_auto_task_id() -> String {
    format!("bg-auto-{}-{}", util::now_millis(), util::random_suffix())
}

// ==================== 引擎钩子 ====================

/// 引擎侧钩子（由 `engine/background.rs` 注入 `ToolContext`）。
///
/// 单测 / 无引擎场景不注入：后台任务照常跑，只是完成通知与 `background` 事实不同步。
#[derive(Clone)]
pub struct Hooks {
    /// 后台任务完成 → 向 `session_id` 注入一条 `origin='bash'` 的自动消息
    /// （对齐 `LocalShellTask.notifyEngine` → `enqueueAgentMessage(..., 'bash')`）。
    pub notify: Arc<dyn Fn(&str, &str) + Send + Sync>,
    /// 后台任务增减 → 重算该会话的 `background` 事实
    /// （对齐 `syncBackgroundState` → `markSessionBackground`）。
    pub sync_background: Arc<dyn Fn(&str) + Send + Sync>,
}

// ==================== 任务注册表 ====================

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TaskStatus {
    Running,
    Completed,
    Failed,
    /// 被中止（落盘 `status: 'killed'`）。
    ///
    /// 生产路径上取不到该状态：`abort_tasks_for_session` 会**先移除记录再 kill**，
    /// 完成回调因此查不到记录（被中止的任务不发通知）。保留该变体是为了让
    /// 「was stopped」文案分支，并供单测构造。
    #[cfg_attr(not(test), allow(dead_code))]
    Killed,
}

/// 完成的任务快照（完成通知与完成事件共用）
#[derive(Clone, Debug)]
pub struct FinishedTask {
    pub task_id: String,
    pub description: String,
    pub session_id: String,
    pub status: TaskStatus,
    pub exit_code: i32,
    pub duration_ms: u64,
    /// `Some(目标工作区身份)` = RemoteBash 后台任务；`None` = 本地 Bash 后台任务
    pub target_workspace_id: Option<String>,
}

/// 运行中的后台任务快照（提醒调度用）
#[derive(Clone, Debug)]
pub struct RunningTask {
    pub task_id: String,
    pub description: String,
    pub command: String,
    pub pid: u32,
    /// 任务开始时间（wall clock，毫秒），用于报告「已执行时间」
    pub start_time: u64,
    /// `Some(目标工作区身份)` = RemoteBash 后台任务；`None` = 本地 Bash 后台任务
    pub target_workspace_id: Option<String>,
}

struct TaskRecord {
    task_id: String,
    description: String,
    command: String,
    session_id: String,
    pid: u32,
    start_time: u64,
    status: TaskStatus,
    exit_code: Option<i32>,
    /// kill 请求标记：置位后等待线程杀掉子进程；记录已被移除时结果直接丢弃
    /// （对齐 `abortBackgroundTasksForSession` 的「先移除再 kill」）。
    kill: Arc<AtomicBool>,
    /// RemoteBash 后台任务的目标工作区身份；本地 Bash 任务为 `None`。
    target_workspace_id: Option<String>,
    /// 远程任务的中止回调（发跨工作区取消事件）；本地任务为 `None`，由 watch 线程看 kill 位。
    on_kill: Option<Arc<dyn Fn() + Send + Sync>>,
}

static TASKS: Mutex<Vec<TaskRecord>> = Mutex::new(Vec::new());

/// 指定会话仍在运行中的后台任务数（`syncBackgroundState` 的判据）
pub fn running_count_for_session(session_id: &str) -> usize {
    TASKS
        .lock()
        .unwrap()
        .iter()
        .filter(|task| task.status == TaskStatus::Running && task.session_id == session_id)
        .count()
}

/// 指定会话仍在运行中的后台任务快照（兜底提醒用）
pub fn running_tasks_for_session(session_id: &str) -> Vec<RunningTask> {
    TASKS
        .lock()
        .unwrap()
        .iter()
        .filter(|task| task.status == TaskStatus::Running && task.session_id == session_id)
        .map(|task| RunningTask {
            task_id: task.task_id.clone(),
            description: task.description.clone(),
            command: task.command.clone(),
            pid: task.pid,
            start_time: task.start_time,
            target_workspace_id: task.target_workspace_id.clone(),
        })
        .collect()
}

/// 任务当前状态（`getBackgroundTaskStatus`）
#[cfg_attr(not(test), allow(dead_code))]
pub fn task_status(task_id: &str) -> Option<TaskStatus> {
    TASKS
        .lock()
        .unwrap()
        .iter()
        .find(|task| task.task_id == task_id)
        .map(|task| task.status)
}

/// 中止指定会话所有运行中的后台任务（对齐 `abortBackgroundTasksForSession`）。
///
/// **先移除记录再置 kill**：等待线程完成时查不到记录，会直接丢弃输出与完成通知，
/// 因此被中止的任务不会给 LLM 发通知。
pub fn abort_tasks_for_session(session_id: &str) -> usize {
    let removed: Vec<TaskRecord> = {
        let mut tasks = TASKS.lock().unwrap();
        let mut removed = Vec::new();
        let mut index = 0;
        while index < tasks.len() {
            if tasks[index].session_id == session_id && tasks[index].status == TaskStatus::Running {
                removed.push(tasks.remove(index));
            } else {
                index += 1;
            }
        }
        removed
    };
    let count = removed.len();
    for task in removed {
        task.kill.store(true, Ordering::Relaxed);
        if let Some(on_kill) = &task.on_kill {
            on_kill();
        }
    }
    count
}

/// 清空注册表（单测隔离用）
#[cfg(test)]
pub fn reset_for_test() {
    TASKS.lock().unwrap().clear();
}

/// 把一条记录标记为完成并返回快照；记录已被移除（中止 / 清理）时返回 `None`。
fn finish_task(task_id: &str, exit_code: i32) -> Option<FinishedTask> {
    finish_task_with_status(task_id, exit_code, false)
}

fn finish_task_with_status(
    task_id: &str,
    exit_code: i32,
    force_failed: bool,
) -> Option<FinishedTask> {
    let mut tasks = TASKS.lock().unwrap();
    let record = tasks.iter_mut().find(|task| task.task_id == task_id)?;
    if record.status != TaskStatus::Running {
        return None;
    }
    record.status = if exit_code == 0 && !force_failed {
        TaskStatus::Completed
    } else {
        TaskStatus::Failed
    };
    record.exit_code = Some(exit_code);
    Some(FinishedTask {
        task_id: record.task_id.clone(),
        description: record.description.clone(),
        session_id: record.session_id.clone(),
        status: record.status,
        exit_code,
        duration_ms: util::now_millis().saturating_sub(record.start_time),
        target_workspace_id: record.target_workspace_id.clone(),
    })
}

// ==================== 完成事件（前台自动转后台的触发源） ====================

type CompletedListener = Arc<dyn Fn(&FinishedTask) + Send + Sync>;

static LISTENERS: Mutex<Vec<(u64, CompletedListener)>> = Mutex::new(Vec::new());
static LISTENER_SEQ: AtomicU64 = AtomicU64::new(0);

/// 订阅后台任务完成事件（对齐 `onBackgroundTaskCompleted`），返回订阅号。
pub fn on_task_completed(listener: CompletedListener) -> u64 {
    let id = LISTENER_SEQ.fetch_add(1, Ordering::Relaxed) + 1;
    LISTENERS.lock().unwrap().push((id, listener));
    id
}

/// 取消订阅（对齐 `onBackgroundTaskCompleted` 返回的 unsubscribe）。
pub fn off_task_completed(id: u64) {
    LISTENERS.lock().unwrap().retain(|(key, _)| *key != id);
}

fn emit_task_completed(finished: &FinishedTask) {
    // 先复制出监听器列表再回调：回调里可能再次操作注册表（如置位自动转后台标记）
    let listeners: Vec<CompletedListener> = LISTENERS
        .lock()
        .unwrap()
        .iter()
        .map(|(_, listener)| Arc::clone(listener))
        .collect();
    for listener in listeners {
        listener(finished);
    }
}

// ==================== 完成通知文案 ====================

/// 时长格式化（对齐 `LocalShellTask.formatDuration`）
pub fn format_duration(ms: u64) -> String {
    if ms < 1000 {
        return format!("{ms}ms");
    }
    if ms < 60_000 {
        // `(ms / 1000).toFixed(1)`：`.25` 要进位成 `.3`（Rust `{:.1}` 会给 `.2`）
        return format!("{}s", crate::util::js_to_fixed_1(ms as f64 / 1000.0));
    }
    let minutes = ms / 60_000;
    let seconds = ((ms % 60_000) as f64 / 1000.0).round() as u64;
    format!("{minutes}m {seconds}s")
}

/// 完成通知文案（对齐 `buildCompletionNotification`）。
///
/// 纯文本、不用 markdown：UI 按普通消息渲染（不走 markdown 路径）。
pub fn build_completion_notification(finished: &FinishedTask, stdout: &str) -> String {
    build_completion_notification_with(finished, stdout, None)
}

/// 完成通知的统一构造：`failure` 非空时追加 `Error:` 行（远程任务失败原因）；
/// `finished.target_workspace_id` 非空时在 `Task:` 后追加 `Workspace:` 行。
fn build_completion_notification_with(
    finished: &FinishedTask,
    stdout: &str,
    failure: Option<&str>,
) -> String {
    let summary = match finished.status {
        TaskStatus::Completed => format!(
            "Background command \"{}\" completed (exit code {})",
            finished.description, finished.exit_code
        ),
        TaskStatus::Failed => format!(
            "Background command \"{}\" failed with exit code {}",
            finished.description, finished.exit_code
        ),
        _ => format!(
            "Background command \"{}\" was stopped",
            finished.description
        ),
    };
    let mut lines = vec![
        "Background task completed".to_string(),
        format!("Task: {}", finished.task_id),
    ];
    if let Some(target) = &finished.target_workspace_id {
        lines.push(format!("Workspace: {target}"));
    }
    lines.push(format!("Description: {summary}"));
    lines.push(format!(
        "Duration: {}",
        format_duration(finished.duration_ms)
    ));
    if let Some(reason) = failure {
        lines.push(format!("Error: {reason}"));
    }
    if !stdout.is_empty() {
        lines.push("Output (first 500 chars):".to_string());
        let mut preview = util::utf16_take(stdout, NOTIFICATION_OUTPUT_CHARS);
        if util::utf16_len(stdout) > NOTIFICATION_OUTPUT_CHARS {
            preview.push_str("\n...");
        }
        lines.push(preview);
    }
    lines.join("\n")
}

// ==================== 周期性提醒 ====================

/// 提醒时钟状态：`round` 是下一次提醒的序号，`accumulated_ms` 是自上次提醒以来
/// 累积的「空闲」时长。
#[derive(Clone, Debug, Default)]
pub struct ReminderClock {
    pub round: usize,
    pub accumulated_ms: u64,
}

/// 推进提醒时钟：累加 `awake_ms`，返回本次到点的提醒轮次（从早到晚）。
///
/// 时钟只由调用方在会话空闲时推进；query engine 有任务时调用方不累加，
/// 因此这里不需要知道查询状态。一次推进可能跨过多个间隔（进程被挂起等），
/// 逐档扣减，保证后续轮次不漂移。
pub fn advance_reminder_clock(clock: &mut ReminderClock, awake_ms: u64) -> Vec<usize> {
    let mut fired = Vec::new();
    clock.accumulated_ms = clock.accumulated_ms.saturating_add(awake_ms);
    loop {
        let due = background_reminder_interval_min(clock.round) * 60_000;
        if clock.accumulated_ms < due {
            break;
        }
        clock.accumulated_ms -= due;
        fired.push(clock.round);
        clock.round += 1;
    }
    fired
}

/// 读取任务输出文件的尾部（最多 `max_chars * 4` 字节，按 UTF-8 解码）。
///
/// 后台任务由子进程直接写文件，这里只取尾部做提醒预览，避免把整个输出读进内存。
pub fn read_output_tail(session_id: &str, task_id: &str, max_chars: usize) -> String {
    use std::io::{Read, Seek, SeekFrom};

    let Ok(path) = task_output_path(session_id, task_id) else {
        return String::new();
    };
    let Ok(mut file) = std::fs::File::open(path) else {
        return String::new();
    };
    let Ok(size) = file.metadata().map(|meta| meta.len()) else {
        return String::new();
    };
    if size == 0 {
        return String::new();
    }
    let byte_count = size.min((max_chars as u64).saturating_mul(4)) as usize;
    if file
        .seek(SeekFrom::Start(size - byte_count as u64))
        .is_err()
    {
        return String::new();
    }
    let mut buffer = vec![0u8; byte_count];
    let read = file.read(&mut buffer).unwrap_or(0);
    buffer.truncate(read);
    // 码页解码（`text_decode`）：`from_utf8_lossy` 会把 GBK 输出变成一片 U+FFFD
    crate::text_decode::decode_bytes(&buffer)
}

/// 构造后台任务的提醒文案（纯文本，纯函数）。
///
/// 文案逐字锁定，差异即对照表测试失败。
#[allow(clippy::too_many_arguments)]
pub fn build_background_reminder_text(
    task_id: &str,
    description: &str,
    command: &str,
    elapsed_ms: u64,
    output: &str,
    next_interval_label: &str,
    kill_command: &str,
) -> String {
    let command_part = if !command.is_empty() && command != description {
        format!("\nCommand: {command}")
    } else {
        String::new()
    };
    let mut lines = vec![
        "<reminder>".to_string(),
        format!("Background task {task_id} is still running."),
        format!("Description: {description}{command_part}"),
        format!("Elapsed: {}", format_duration(elapsed_ms)),
    ];

    let output = util::js_trim_end(output);
    if !output.is_empty() {
        let preview = if util::utf16_len(output) > BACKGROUND_REMINDER_OUTPUT_CHARS {
            format!(
                "...\n{}",
                util::utf16_tail(output, BACKGROUND_REMINDER_OUTPUT_CHARS)
            )
        } else {
            output.to_string()
        };
        lines.push(format!(
            "Current output (last {BACKGROUND_REMINDER_OUTPUT_CHARS} chars):"
        ));
        lines.push(preview);
    }

    lines.push(format!("Next reminder in {next_interval_label}."));
    lines.push(format!(
        "If this task is no longer needed, kill it: {kill_command}"
    ));
    lines.push("Do not sleep or poll; if there is nothing else to do, end this turn.".to_string());
    lines.push("</reminder>".to_string());
    lines.join("\n")
}

/// RemoteBash 后台任务的周期提醒文案（specs/069 FR-004）。
///
/// 与本地 Bash 提醒的差异：带目标工作区身份；不含 pid / kill 命令（发起方不持有目标
/// pid，停止走会话中止 / 关闭）；不含运行中输出预览（输出仅在完成时返回）。
pub fn build_remote_background_reminder_text(
    task_id: &str,
    description: &str,
    command: &str,
    target_workspace_id: &str,
    elapsed_ms: u64,
    next_interval_label: &str,
) -> String {
    let command_part = if !command.is_empty() && command != description {
        format!("\nCommand: {command}")
    } else {
        String::new()
    };
    [
        "<reminder>".to_string(),
        format!("Background task {task_id} is still running in workspace {target_workspace_id}."),
        format!("Description: {description}{command_part}"),
        format!("Elapsed: {}", format_duration(elapsed_ms)),
        "Output will be returned when the task completes.".to_string(),
        format!("Next reminder in {next_interval_label}."),
        "Do not sleep or poll; if there is nothing else to do, end this turn.".to_string(),
        "</reminder>".to_string(),
    ]
    .join("\n")
}

// ==================== 运行中清单（压缩携带） ====================

/// 清单章节标题。构建（[`build_running_tasks_section`]）与剥离
/// （`compact::strip_running_tasks_section`，把上一次的摘要再喂给摘要模型前去掉
/// 这段陈旧快照）共用这一个字面量——两处各写一份，标题一改就会静默漏剥。
pub const RUNNING_TASKS_HEADING: &str = "### 后台任务";

/// 清单最多列出的任务数：超出的只报条数。
///
/// 每行约 60 字符，10 条约 600 字符——够覆盖实际并发度，又不至于让摘要消息膨胀。
const COMPACT_TASKS_MAX: usize = 10;

/// 构造「压缩开始时仍在运行的后台任务」章节；空集返回 `None`（调用方不追加）。
///
/// 存在理由：后台任务的提示文字寄生在 `tool_result` 正文里，压缩会把它摊平成摘要输入、
/// 按条数截断或替换成合成的取消结果，任务仍在跑而模型那一侧的事实已经消失
/// （`docs/features/compaction.md` FR-006）。压缩是唯一能一次性销毁这条事实的时机，
/// 因此在压缩产物里按注册表**现算**一份写进摘要消息。
///
/// 口径：
/// - 只陈述「压缩开始时」的**时点事实**，不是持续承诺：之后完成的任务由完成通知更新，
///   顺序上通知总在这条摘要之后进入上下文。
/// - 不含已运行时长 / pid / 输出尾部：每秒都变的文本会让这条消息在重放与后续估算里
///   反复抖动，而它对模型的决策没有增量信息。
/// - 每条只给 `task_id` 与 description；命令与 description 不同时补命令（与
///   [`build_background_reminder_text`] 同一口径）。
/// - 注册序（`running_tasks_for_session` 的原序），与运行时快照的 `backgroundTasks`
///   一致，不另立排序。
pub fn build_running_tasks_section(tasks: &[RunningTask]) -> Option<String> {
    if tasks.is_empty() {
        return None;
    }
    let has_remote = tasks.iter().any(|task| task.target_workspace_id.is_some());
    let mut lines = vec![
        RUNNING_TASKS_HEADING.to_string(),
        String::new(),
        if has_remote {
            "压缩开始时以下后台任务仍在运行：".to_string()
        } else {
            "压缩开始时以下后台 Bash 任务仍在运行：".to_string()
        },
        String::new(),
    ];
    for task in tasks.iter().take(COMPACT_TASKS_MAX) {
        let command_part = if !task.command.is_empty() && task.command != task.description {
            format!("（命令：`{}`）", task.command)
        } else {
            String::new()
        };
        let workspace_part = task
            .target_workspace_id
            .as_ref()
            .map(|target| format!("（工作区：`{target}`）"))
            .unwrap_or_default();
        lines.push(format!(
            "- {}：{}{}{}",
            task.task_id, task.description, command_part, workspace_part
        ));
    }
    let hidden = tasks.len().saturating_sub(COMPACT_TASKS_MAX);
    if hidden > 0 {
        lines.push(String::new());
        lines.push(format!(
            "另有 {hidden} 个运行中任务未列出（本清单最多列 {COMPACT_TASKS_MAX} 个）。"
        ));
    }
    lines.push(String::new());
    lines.push(
        "这些任务结束时会向本会话注入完成通知并接续本轮。不要用 sleep / ps / pgrep 轮询，\
         也不要反复读输出文件确认进度——通知会自己到达；没有其它事情可做时结束本轮。"
            .to_string(),
    );
    Some(lines.join("\n"))
}

// ==================== 进程 ====================

/// 启动后台命令（对齐 `Exec.execBackground`）：**仅测试用**。
///
/// stdout/stderr 直接重定向到输出文件，立即返回 `taskId`；完成后由等待线程
/// 经 `hooks.notify` 注入通知。
///
/// 生产调用点是 [`spawn_background_with_view`]：视图状态必须由调用方（工具层）显式给出。
/// 这里默认 `None` 等于「该会话不是隔离归属」——那个前提只有测试能保证，生产代码用它会
/// 让隔离会话静默落到本机 spawn（把命令写到真实磁盘，fail-open）。
#[cfg_attr(not(test), allow(dead_code))]
pub fn spawn_background(
    command: &str,
    cwd: &str,
    description: &str,
    session_id: &str,
    hooks: Option<Hooks>,
) -> Result<String, String> {
    // 走 `spawn_background_with_view`，视图状态由调用方（工具层）给出——
    // 这里不能自己用 `WorkViewHandle::of` 猜：那个函数在代理缺失时回 `None`，
    // 于是隔离会话会静默落到本机 spawn，把命令写到真实磁盘（fail-open）。
    spawn_background_with_view(command, cwd, description, session_id, hooks, None)
        .map(|(task_id, _)| task_id)
}

/// 带视图状态的后台命令入口（工具层用这个）。
///
/// `view` 为 `Some(...)` 时命令经代理代执行；隔离归属但视图不可用时回错误，
/// **不**退回本机 spawn。成功时返回 `(taskId, 输出文件路径)`——路径与 spawn 用
/// 同一次解析结果，调用方（tool_result 文案）不重算。
pub fn spawn_background_with_view(
    command: &str,
    cwd: &str,
    description: &str,
    session_id: &str,
    hooks: Option<Hooks>,
    view: Option<&crate::work_view::WorkViewHandle>,
) -> Result<(String, PathBuf), String> {
    let task_id = generate_task_id();
    let path = task_output_path(session_id, &task_id)
        .map_err(|err| format!("Failed to open output file for background command: {err}"))?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|err| format!("mkdir task output dir failed: {err}"))?;
    }
    // file mode：子进程的 stdout/stderr 直接指向同一个文件句柄（三个 fd 共享
    // 同一个文件偏移）。
    let file = std::fs::File::create(&path)
        .map_err(|err| format!("Failed to open output file for background command: {err}"))?;
    let stdout = Stdio::from(
        file.try_clone()
            .map_err(|err| format!("Failed to duplicate output file handle: {err}"))?,
    );
    let stderr = Stdio::from(file);

    let shell = crate::shell::shell();
    let mut cmd = Command::new(&shell.path);
    cmd.args(&shell.args)
        .arg(command)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(stdout)
        .stderr(stderr);
    util::hide_console(&mut cmd);
    // 后台命令与前台命令看同一份 PATH：都经 `$SHELL` 起，用 shell 自己的形式
    // （`docs/core/standalone-core.md` 第 3.2 节）
    crate::shell_env::apply(&mut cmd)?;
    // 隔离视图对话（specs/051 FR-007）：后台命令同样由常驻挂载代理代执行，
    // 否则同一条对话的前台 / 后台 Bash 会看到一个在视图、一个在磁盘。
    //
    // 后台任务需要「进程句柄 + 增量输出」，而代执行是全异步的：代理在**它的**命名空间里
    // 跑命令并把输出写进同一个任务输出文件，Core 只负责收事件。因此后台任务走
    // `spawn_background_through_proxy` 这条独立路径。
    if let Some(handle) = view {
        return spawn_background_through_proxy(
            command,
            cwd,
            description,
            session_id,
            hooks,
            task_id.clone(),
            path.clone(),
            handle,
        )
        .map(|task_id| (task_id, path));
    }

    let child = cmd.spawn().map_err(|err| err.to_string())?;
    let pid = child.id();
    let kill = Arc::new(AtomicBool::new(false));
    TASKS.lock().unwrap().push(TaskRecord {
        task_id: task_id.clone(),
        description: description.to_string(),
        command: command.to_string(),
        session_id: session_id.to_string(),
        pid,
        start_time: util::now_millis(),
        status: TaskStatus::Running,
        exit_code: None,
        kill: Arc::clone(&kill),
        target_workspace_id: None,
        on_kill: None,
    });
    if let Some(hooks) = &hooks {
        (hooks.sync_background)(session_id);
    }
    watch(child, task_id.clone(), pid, kill, hooks);
    Ok((task_id, path))
}

/// 隔离会话的后台命令：由常驻挂载代理代执行，输出写进同一个任务输出文件。
///
/// 与本地分支的差别只有「谁 fork」：
/// - 本地分支 Core 自己 `Command::spawn`，拿到 `Child` 直接 `try_wait` / `kill_tree`；
/// - 这里 Core **没有** `Child`（工具进程是代理的孙子），因此中止翻译成 `kill` 请求，
///   退出码由代理的 `exit` 帧回答。
///
/// 输出落点仍是 `task_output_path`：代理不回写文件（它是零依赖的纯 std 程序），Core 把
/// 收到的块追加进去。这样既保持「后台任务的 stdout 就是文件内容」的既有契约，也不要求
/// 代理会开文件写。
#[allow(clippy::too_many_arguments)]
fn spawn_background_through_proxy(
    command: &str,
    cwd: &str,
    description: &str,
    session_id: &str,
    hooks: Option<Hooks>,
    task_id: String,
    path: std::path::PathBuf,
    handle: &crate::work_view::WorkViewHandle,
) -> Result<String, String> {
    // 先建空文件：任务已登记就必须有可读的输出文件（否则前端读输出会 404）
    std::fs::File::create(&path)
        .map_err(|err| format!("Failed to open output file for background command: {err}"))?;
    let proxy = std::sync::Arc::clone(handle.proxy());
    let shell = crate::shell::shell();
    let mut argv = vec![shell.path.clone()];
    argv.extend(shell.args.iter().cloned());
    argv.push(command.to_string());
    let env = crate::shell_env::child_env()?;
    let id = proxy.start_spawn(crate::mount_proxy::SpawnSpec {
        argv,
        cwd: std::path::PathBuf::from(cwd),
        env,
        stdin: None,
    })?;

    let kill = Arc::new(AtomicBool::new(false));
    TASKS.lock().unwrap().push(TaskRecord {
        task_id: task_id.clone(),
        description: description.to_string(),
        command: command.to_string(),
        session_id: session_id.to_string(),
        // 代理侧的工具 pid 由它自己管；这里登记 0，表示「Core 没有直接子进程」
        pid: 0,
        start_time: util::now_millis(),
        status: TaskStatus::Running,
        exit_code: None,
        kill: Arc::clone(&kill),
        target_workspace_id: None,
        on_kill: None,
    });
    if let Some(hooks) = &hooks {
        (hooks.sync_background)(session_id);
    }

    // 等任务结束：输出追加进文件，中止时发 `kill` 请求
    let thread_task_id = task_id.clone();
    std::thread::spawn(move || {
        let file = Arc::new(Mutex::new(
            std::fs::OpenOptions::new().append(true).open(&path).ok(),
        ));
        let sink = Arc::clone(&file);
        // 没有死线：后台任务本来就允许长跑，中止由 `kill` 标记驱动
        let outcome = proxy.wait_spawn(
            id,
            Duration::from_secs(7 * 24 * 60 * 60),
            Some(kill.as_ref()),
            move |stdout_chunk, stderr_chunk| {
                if let Ok(mut guard) = sink.lock() {
                    if let Some(file) = guard.as_mut() {
                        use std::io::Write;
                        let _ = file.write_all(stdout_chunk);
                        let _ = file.write_all(stderr_chunk);
                    }
                }
            },
        );
        handle_finish(
            &thread_task_id,
            outcome.map(|result| result.code).unwrap_or(-1),
            &hooks,
        );
    });
    Ok(task_id)
}

/// 把一个「已在运行、输出已重定向到文件」的进程登记为后台任务（自动转后台用），
/// 返回它的 kill 标记（交给 `watch_backgrounded`）。
pub fn register_running(
    task_id: &str,
    description: &str,
    command: &str,
    session_id: &str,
    pid: u32,
    hooks: Option<Hooks>,
) -> Arc<AtomicBool> {
    let kill = Arc::new(AtomicBool::new(false));
    TASKS.lock().unwrap().push(TaskRecord {
        task_id: task_id.to_string(),
        description: description.to_string(),
        command: command.to_string(),
        session_id: session_id.to_string(),
        pid,
        start_time: util::now_millis(),
        status: TaskStatus::Running,
        exit_code: None,
        kill: Arc::clone(&kill),
        target_workspace_id: None,
        on_kill: None,
    });
    if let Some(hooks) = &hooks {
        (hooks.sync_background)(session_id);
    }
    kill
}

/// 登记一个 RemoteBash 后台任务并发起跨工作区执行（specs/069 FR-003）。
///
/// 发起方不持有目标 pid：`pid` 记 0，`on_kill` 由调用方提供（发
/// `CoreEvent.crossWorkspaceRemoteBashCancelRequested`）；中止时注册表先移除记录再调它。
/// 创建空的任务输出文件并立即同步 `background` 事实。
#[allow(clippy::too_many_arguments)]
pub fn register_remote_task(
    task_id: &str,
    description: &str,
    command: &str,
    session_id: &str,
    target_workspace_id: &str,
    on_kill: Arc<dyn Fn() + Send + Sync>,
    hooks: Option<Hooks>,
) -> Result<PathBuf, String> {
    let path = task_output_path(session_id, task_id)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|err| format!("mkdir task output dir failed: {err}"))?;
    }
    std::fs::File::create(&path)
        .map_err(|err| format!("Failed to open output file for background command: {err}"))?;
    TASKS.lock().unwrap().push(TaskRecord {
        task_id: task_id.to_string(),
        description: description.to_string(),
        command: command.to_string(),
        session_id: session_id.to_string(),
        pid: 0,
        start_time: util::now_millis(),
        status: TaskStatus::Running,
        exit_code: None,
        kill: Arc::new(AtomicBool::new(false)),
        target_workspace_id: Some(target_workspace_id.to_string()),
        on_kill: Some(on_kill),
    });
    if let Some(hooks) = &hooks {
        (hooks.sync_background)(session_id);
    }
    Ok(path)
}

/// 收尾一个 RemoteBash 后台任务（specs/069 FR-003）。
///
/// 记录不存在 / 已被中止移除时返回 `false`：丢弃输出与通知。否则标记完成（`failure`
/// 非空强制失败）、把完整输出写入任务输出文件、发完成通知并同步 `background` 事实。
pub fn finish_remote_task(
    task_id: &str,
    exit_code: i32,
    output: &str,
    failure: Option<&str>,
    hooks: Option<&Hooks>,
) -> bool {
    let Some(finished) = finish_task_with_status(task_id, exit_code, failure.is_some()) else {
        return false;
    };
    // 完成事件：其它前台命令（Bash / RemoteBash）的自动转后台监听它
    emit_task_completed(&finished);
    let persisted = if !output.is_empty() {
        output
    } else {
        failure.unwrap_or("")
    };
    if !persisted.is_empty() {
        if let Ok(path) = task_output_path(&finished.session_id, task_id) {
            if let Err(err) = std::fs::write(&path, persisted.as_bytes()) {
                eprintln!("[core] write remote task output failed ({task_id}): {err}");
            }
        }
    }
    let notification = build_completion_notification_with(
        &finished,
        if failure.is_some() { "" } else { output },
        failure,
    );
    if let Some(hooks) = hooks {
        (hooks.notify)(&finished.session_id, &notification);
        (hooks.sync_background)(&finished.session_id);
    }
    true
}

/// 把已在运行的子进程交给等待线程（自动转后台用）：线程只负责轮询退出 + 收尾通知。
pub fn watch_backgrounded(
    child: Child,
    task_id: String,
    kill: Arc<AtomicBool>,
    hooks: Option<Hooks>,
) {
    let pid = child.id();
    watch(child, task_id, pid, kill, hooks);
}

fn watch(mut child: Child, task_id: String, pid: u32, kill: Arc<AtomicBool>, hooks: Option<Hooks>) {
    std::thread::spawn(move || {
        let exit_code = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status.code().unwrap_or(-1),
                Ok(None) => {}
                Err(_) => break -1,
            }
            if kill.load(Ordering::Relaxed) {
                kill_tree(&mut child, pid);
                break child
                    .wait()
                    .ok()
                    .and_then(|status| status.code())
                    .unwrap_or(-1);
            }
            std::thread::sleep(Duration::from_millis(POLL_INTERVAL_MS));
        };
        handle_finish(&task_id, exit_code, &hooks);
    });
}

/// 任务结束的统一收尾（对齐 `LocalShellTask` 的 `shellCommand.result.then(...)`）。
///
/// 顺序：慢步骤（读输出文件 / 拼通知 / 完成事件监听器）在前，`notify` 先于
/// `sync_background`。`notify` 唤醒引擎置 `running`（推 idle=false 运行时快照），
/// 随后 `sync_background` 清 `background` 时 `running` 仍真——两份快照的 idle
/// 恒为 false，完成通知触发的接续查询之前不会先推一份「瞬时 idle」被宿主差分成
/// running → idle 而误武装「任务完成」绿灯。引擎不接续（会话已关闭等）时 notify
/// 不置 running，`sync_background` 推出的 idle 才是真实完成，照常武装。
fn handle_finish(task_id: &str, exit_code: i32, hooks: &Option<Hooks>) {
    let Some(finished) = finish_task(task_id, exit_code) else {
        // 记录已被移除（会话中止 / 关闭）：丢弃输出与通知
        return;
    };
    // 完成事件（前台命令据此决定是否自动转后台）
    emit_task_completed(&finished);
    // file mode 的 stdout 就是输出文件内容（对齐 `TaskOutput.getStdout`）。
    // 读**字节**再解码：`read_to_string` 是严格 UTF-8，Windows 上 cmd / 老工具按控制台
    // 代码页（简体中文 936 = GBK）写出时整份读失败、完成通知里的输出预览直接变空。
    let stdout = task_output_path(&finished.session_id, task_id)
        .and_then(|path| std::fs::read(path).map_err(|err| err.to_string()))
        .map(|bytes| crate::text_decode::decode_bytes(&bytes))
        .unwrap_or_default();
    let notification = build_completion_notification(&finished, &stdout);
    if let Some(hooks) = hooks {
        (hooks.notify)(&finished.session_id, &notification);
        (hooks.sync_background)(&finished.session_id);
    }
}

/// 杀掉子进程树（对齐 `ShellCommand._doKill`）。
///
/// Windows 上 `Child::kill` 只终止直接子进程；`bash -c "sleep 30"` 的 `sleep` 是
/// 孙进程，必须用 `taskkill /T` 连树一起杀，否则会留下孤儿进程。
///
/// 顺序是「先 `taskkill` 再 `child.kill()`」：`taskkill /T` 按父 PID 枚举子树，
/// 根进程先被 `child.kill()` 杀掉后进程对象消失，子树枚举可能落空——命令会带着
/// 孤儿继续跑（`specs/defects/bash-abort-does-not-kill-process-tree.md`）。
pub(crate) fn kill_tree(child: &mut Child, pid: u32) {
    #[cfg(windows)]
    {
        let mut cmd = Command::new("taskkill");
        cmd.args(["/T", "/F", "/PID", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        util::hide_console(&mut cmd);
        let _ = cmd.status();
    }
    #[cfg(not(windows))]
    {
        let _ = pid;
    }
    // `taskkill` 不可用 / 根进程已退出时的兜底；已退出时返回 Err，忽略即可。
    let _ = child.kill();
}

#[cfg(test)]
#[path = "bash_task_tests.rs"]
mod tests;
