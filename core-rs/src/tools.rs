//! 内置工具：定义、路径展开与执行。
//!
//! 契约锁定部分：工具名、输入 schema 字段、Read 的行号格式、
//! 工具结果上限（前 2K + 后 2K；Read 例外，见 `READ_MAX_RESULT_CHARS`）。搜索类工具复用
//! 随 Core 分发的 ripgrep 产物（部署布局里与指纹槽位共享的 `ripgrep/` 目录，见
//! `ripgrep_path`）。

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::Ordering;
use std::sync::Mutex;
use std::time::Duration;

use serde_json::{json, Map, Value};

use crate::config;
use crate::util;
use crate::web_search;

// 工具实现按工具族拆在 tools/ 下（子模块是本模块的后代，私有项对它们可见）
mod bash;
mod edit;
mod read;
mod remote_bash;
mod search;
mod todo_ask;
mod transfer;

// 父模块里 execute() / validate_input() 等直接调用的工具入口
use self::{bash::*, edit::*, read::*, remote_bash::*, search::*, todo_ask::*, transfer::*};

// 原本在本模块公开的条目原样转出：外部路径（crate::tools::xxx）保持不变。
// 其中少数只被测试用例引用，非测试构建下看似未用——这是模块对外面的一部分，保留。
#[allow(unused_imports)]
pub(crate) use self::bash::{
    bash_restricted, contains_sleep_command, find_detach_construct, gate_segments,
    is_cd_sed_only_command, js_coerce_bool, restricted_sleep_blocked, should_auto_background,
    BASH_RESTRICTED_SLEEP_BUDGET_MS,
};
#[allow(unused_imports)]
pub(crate) use self::edit::{
    edit_match_error, edit_permission_preview, resolve_replace_all, EditPermissionPreview,
};
#[allow(unused_imports)]
pub(crate) use self::read::{
    base64_encode, image_validation_failure, is_binary_content, strip_png_text_chunks,
};
#[allow(unused_imports)]
pub(crate) use self::remote_bash::{
    execute_remote_bash_request, validate_remote_bash_input, REMOTE_BASH_CWD_FIELD,
    REMOTE_BASH_DESCRIPTION, REMOTE_BASH_DETACH_FIELD, REMOTE_BASH_TARGET_FIELD,
};
#[allow(unused_imports)]
pub(crate) use self::search::ripgrep_path;
#[allow(unused_imports)]
pub(crate) use self::todo_ask::{
    clear_session_todos, ensure_session_todos, session_todos, TodoEntry,
};
#[allow(unused_imports)]
pub(crate) use self::transfer::{
    normalize_transfer_targets, sub_agent_role_tools, SUB_AGENT_ROLES, TRANSFER_PATH_DETAIL_LIMIT,
};

/// Read 的窗口上限
const READ_MAX_SIZE_BYTES: u64 = 256 * 1024;
/// 入参 `limit` 的上界。窗口本身由 `READ_MAX_RESULT_CHARS` 的预算决定——带行号前缀的
/// 2000 行已经超过 10K，行数不是渲染期的独立约束。
const READ_MAX_LINES: usize = 2000;
const READ_MAX_LINE_CHARS: usize = 2000;
/// Read 结果整段上限（含 `N|` 行号前缀与续读 footer，按 UTF-16 code unit 计）
pub const READ_MAX_RESULT_CHARS: usize = 10 * 1024;
/// 截断时续读 footer 的预留量。footer 形如
/// `(Output capped. Showing lines a-b of c. Use offset=d to continue.)`，两端数字各按
/// `usize` 最大位宽计仍在 110 以内；取 160 留余量，保证「正文 + footer」不越过
/// `READ_MAX_RESULT_CHARS`。
const READ_FOOTER_RESERVE_CHARS: usize = 160;
/// 图片文件上限（15MB，对齐 `Read.ts` 的 `MAX_IMAGE_SIZE_BYTES`）
pub(crate) const READ_MAX_IMAGE_BYTES: u64 = 15 * 1024 * 1024;
/// 工具结果上限：前 2K + 后 2K
pub const TOOL_RESULT_HEAD: usize = 2048;
pub const TOOL_RESULT_TAIL: usize = 2048;
/// 工具结果统一上限（Read 例外：`READ_MAX_RESULT_CHARS`，且不落盘）
pub const MAX_RESULT_SIZE_CHARS: usize = 4 * 1024;
/// 持久化文件最大大小（对齐 `toolResultStorage.ts` 的 `MAX_PERSISTED_SIZE`，64MB）
const MAX_PERSISTED_SIZE: usize = 64 * 1024 * 1024;
/// 有后台任务完成通知时，当前前台命令至少要已运行这么久才自动转后台
/// （对齐 `Exec.ts` 的 `AUTO_BG_MIN_RUNNING_MS`）
const AUTO_BG_MIN_RUNNING_MS: u64 = 3000;
/// 前台 Bash 默认超时（毫秒）。含 `sleep` 子命令的命令把死线后移到
/// `max(该值, sleep 时长总和)`（`default_bash_timeout_ms`），不注销死线。
const DEFAULT_BASH_TIMEOUT_MS: u64 = 60_000;
/// shell 退出后等待读线程自然结束（收割已缓冲输出 + 管道 EOF）的排水宽限。
/// 正常命令的读线程在子进程退出后微秒级完成，宽限不会生效；孙进程继承管道
/// 写端时（`detach: true` 放行的 daemon 等）EOF 不会到来，等满宽限后停掉读
/// 线程、用已累积快照收尾——不设宽限就得在「丢尾部输出」与「被孙进程挂死」
/// 之间二选一。
const PIPE_DRAIN_GRACE_MS: u64 = 1000;

/// 工具结果裁剪：超过上限时把**完整内容**落盘，返回带「前 2K + 后 2K」预览的
/// `<persisted-output>` 消息；未超过上限时原样返回。
///
/// `Read` 是唯一例外：它的结果窗口由 `render_read_window` 按 `READ_MAX_RESULT_CHARS`
/// 截到整行边界，返回值本身就是完整的窗口——落盘只会多出一份要随会话清理的副本，
/// 而模型能看到的不会多一个字。因此 `Read` 不落盘、原样返回。
///
/// 对齐 `src/core/tools/RunTools.ts` 的持久化分支与 `toolResultStorage.ts` 的消息格式。
pub fn cap_tool_result(text: &str, session_id: &str, project: &str, tool_name: &str) -> String {
    // `Read` 的窗口上限由 `render_read_window` 承担（整 `READ_MAX_RESULT_CHARS`，
    // 行号前缀与续读 footer 都算在内），续读入口就在 footer 里，落盘副本给不出新内容。
    // 这里不静默裁剪：上游越过上限是接线漂移，debug 构建直接炸出来。
    if tool_name == "Read" {
        debug_assert!(
            util::utf16_len(text) <= READ_MAX_RESULT_CHARS,
            "Read 的结果必须由 render_read_window 截到 {READ_MAX_RESULT_CHARS} code unit 以内"
        );
        return text.to_string();
    }
    // 阈值按 JS `.length`（UTF-16 code unit），不是字节数 / 字符数。
    if util::utf16_len(text) <= MAX_RESULT_SIZE_CHARS {
        return text.to_string();
    }
    match persist_large_output(text, session_id, project, tool_name) {
        Ok(filepath) => build_large_tool_result_message(&filepath, text),
        Err(err) => {
            eprintln!("[core] persist large tool output failed: {err}");
            util::clamp_output(text, TOOL_RESULT_HEAD, TOOL_RESULT_TAIL)
        }
    }
}

/// 把完整输出写到 `<projectConversationDir>/tool-results/<sessionId>__<taskId>.txt`。
fn persist_large_output(
    text: &str,
    session_id: &str,
    project: &str,
    tool_name: &str,
) -> Result<String, String> {
    let dir = config::project_conversation_dir(project)?.join("tool-results");
    std::fs::create_dir_all(&dir)
        .map_err(|err| format!("mkdir {} failed: {err}", dir.display()))?;
    let task_id = format!(
        "tool-{tool_name}-{}",
        util::unique_id("").trim_start_matches('_')
    );
    let filepath = dir.join(format!("{session_id}__{task_id}.txt"));

    // `originalSize = stdout.length`（UTF-16）。
    let total = util::utf16_len(text);
    let content_to_write = if total > MAX_PERSISTED_SIZE {
        let mut truncated: String = util::utf16_take(text, MAX_PERSISTED_SIZE);
        truncated.push_str(&format!(
            "\n... [output truncated to {}MB]",
            MAX_PERSISTED_SIZE / 1024 / 1024
        ));
        truncated
    } else {
        text.to_string()
    };
    std::fs::write(&filepath, content_to_write)
        .map_err(|err| format!("write {} failed: {err}", filepath.display()))?;
    Ok(filepath.to_string_lossy().to_string())
}

/// `<persisted-output>` 预览消息（对齐 `buildLargeToolResultMessage`）。
fn build_large_tool_result_message(filepath: &str, text: &str) -> String {
    let size_kb = (util::utf16_len(text) as f64 / 1024.0).round() as usize;
    let head_k = TOOL_RESULT_HEAD / 1024;
    let tail_k = TOOL_RESULT_TAIL / 1024;
    let preview = util::clamp_output(text, TOOL_RESULT_HEAD, TOOL_RESULT_TAIL);
    format!(
        "<persisted-output>\nOutput too large ({size_kb}KB). Full output saved to: {filepath}\n\n\
         Preview (first {head_k}K + last {tail_k}K):\n{preview}\n</persisted-output>"
    )
}

/// Bash 流式进度。
///
/// `output` 是本次读到的增量（UI 直接追加），`full_output` 是累计输出的
/// 4K 预览（前 2K + 后 2K），规模信息按**完整**输出统计。
#[derive(Clone, Debug)]
pub struct BashProgress {
    pub output: String,
    pub full_output: String,
    pub elapsed_time_seconds: f64,
    pub total_lines: usize,
    pub total_bytes: usize,
    pub timeout_ms: u64,
}

/// 用户问答回调：把已组装好的 `UserChoiceOptions` 发给宿主并阻塞等待应答。
///
/// `Err` 携带没等到的原因（specs/050 FR-006）：超时与中止对工具结果的收敛口径不同，
/// 让原因由类型承载而不是靠调用点分辨。引擎注入真实实现（走 `CoreRequest.userChoice`
/// 帧），单测可注入桩。
pub type UserChoiceFn =
    std::sync::Arc<dyn Fn(&Value) -> Result<Value, crate::engine::UserChoiceFailure> + Send + Sync>;

/// 手工转后台的循环暂停信号。
///
/// 置位方：前台 Bash 手工转后台成功（`UiEvent.bashBackgroundRequested` →
/// `auto_background_command(manual = true)`）；消费方：查询循环在工具批收尾、
/// 下一轮 LLM 请求发起前（结果照常进上下文，但不再发起下一轮）。
///
/// `source_task` 记录触发暂停的后台任务 id：消费方据此把该任务登记为「已兜底」
/// （`ReminderEntry.fallback_reminded`）——查询收尾的兜底提醒会为满足门槛的运行中任务
/// 补一条 reminder 并拉起新查询，那等于转后台结果自己触发了接续循环，违背暂停语义
/// （`docs/features/background-bash.md` FR-002）。
#[derive(Clone, Default)]
pub struct LoopPauseSignal {
    paused: std::sync::Arc<std::sync::atomic::AtomicBool>,
    source_task: std::sync::Arc<std::sync::Mutex<Option<String>>>,
}

impl LoopPauseSignal {
    /// 置暂停标记；`source_task` 是触发暂停的后台任务 id
    pub fn request(&self, source_task: Option<String>) {
        *self.source_task.lock().unwrap() = source_task;
        self.paused.store(true, Ordering::Relaxed);
    }

    /// 取走暂停请求（取走即清除，暂停只生效一次）
    pub fn take(&self) -> bool {
        self.paused.swap(false, Ordering::Relaxed)
    }

    /// 取走触发暂停的后台任务 id（随 `take` 一起消费）
    pub fn take_source_task(&self) -> Option<String> {
        self.source_task.lock().unwrap().take()
    }

    /// 清除残留请求（新用户消息 / 中止时调用；暂停只对「当时那轮查询」有意义）
    pub fn clear(&self) {
        self.paused.store(false, Ordering::Relaxed);
        self.source_task.lock().unwrap().take();
    }
}

// ==================== 手工转后台注册表 ====================

/// 前台 Bash 执行的手工转后台注册表：
/// `tool_use_id -> 请求标记`。`run_bash` spawn 后登记、收尾时注销；
/// `request_manual_background` 置位后由前台等待循环在下一个 30ms 轮询点转入后台。
static MANUAL_BG: Mutex<Vec<(String, std::sync::Arc<std::sync::atomic::AtomicBool>)>> =
    Mutex::new(Vec::new());

fn register_manual_bg(tool_use_id: &str) -> std::sync::Arc<std::sync::atomic::AtomicBool> {
    let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    MANUAL_BG
        .lock()
        .unwrap()
        .push((tool_use_id.to_string(), std::sync::Arc::clone(&flag)));
    flag
}

fn unregister_manual_bg(tool_use_id: Option<&str>) {
    let Some(tool_use_id) = tool_use_id else {
        return;
    };
    let mut registry = MANUAL_BG.lock().unwrap();
    if let Some(position) = registry.iter().position(|(id, _)| id == tool_use_id) {
        registry.remove(position);
    }
}

/// 该 tool_use_id 是否仍有一台前台执行在跑
/// （供单测等待登记完成）
#[cfg_attr(not(test), allow(dead_code))]
pub fn is_foreground_bash_running(tool_use_id: &str) -> bool {
    MANUAL_BG
        .lock()
        .unwrap()
        .iter()
        .any(|(id, _)| id == tool_use_id)
}

/// 触发手工转后台。不存在匹配的前台执行（命令已结束 / 从未登记）时返回 false，
/// 调用方据此什么都不做（幂等，不过度兜底）。
pub fn request_manual_background(tool_use_id: &str) -> bool {
    let registry = MANUAL_BG.lock().unwrap();
    match registry.iter().find(|(id, _)| id == tool_use_id) {
        Some((_, flag)) => {
            flag.store(true, Ordering::Relaxed);
            true
        }
        None => false,
    }
}

/// `Agent` 工具的建会话请求（对齐 `AgentTool.call` 用到的几个入参）
#[derive(Clone, Debug)]
pub struct SubAgentRequest {
    pub creator_session_id: String,
    pub prompt: String,
    /// `input.description || 'Agent: <role>'`（子会话标题）
    pub description: String,
    pub role: String,
    /// 目标工作区代理身份（specs/023）：`None` = 当前策略（本机子代理）；
    /// `Some` = 在目标工作区建子代理会话。
    pub target: Option<String>,
}

/// 子代理的派发结果（[`SubAgentHooks::spawn_queued`] 的返回）。
pub enum SubAgentDispatch {
    /// 当场创建成功（槽位在手），值为子会话 id；槽位由子代理收尾释放
    Created(String),
    /// 并发槽位已满，已入 FIFO 队列：槽位空出后由引擎在后台自动创建，
    /// 工具调用立即返回（主对话不被排队等待阻塞）
    Queued,
    /// 派发时取消标记已置位：不创建、不排队
    Canceled,
}

/// 子代理工具（`Agent` / `Reply`）的引擎钩子。
///
/// 单测不注入时这两个工具报错（「找不到引擎」）。
pub struct SubAgentHooks {
    /// 槽位感知的派发入口：有空位当场创建（`Created`），已满改为排队派生（`Queued`）。
    /// 本机 / 跨工作区两条创建路径按 `SubAgentRequest.target` 在这里分流，不再各留一个
    /// 入口（各自的产物同是子会话 id，分成两个只能让「带了 target 却走本机」变成可能）。
    pub spawn_queued: std::sync::Arc<
        dyn Fn(
                SubAgentRequest,
                std::sync::Arc<std::sync::atomic::AtomicBool>,
            ) -> Result<SubAgentDispatch, String>
            + Send
            + Sync,
    >,
    /// 把回复投递给目标会话：`(target, content, from)`
    pub deliver: std::sync::Arc<dyn Fn(&str, &str, &str) -> Result<(), String> + Send + Sync>,
}

/// `Transfer` 的传输请求（specs/028 FR-002）：经
/// `CoreRequest.crossWorkspaceTransferRequested` 交给宿主解析两端并执行。
#[derive(Clone, Debug)]
pub struct TransferRequest {
    pub session_id: String,
    pub source_path: String,
    pub target_path: String,
    /// `None` = 发起会话所属工作区（缺省端）
    pub source_target: Option<String>,
    pub dest_target: Option<String>,
    /// 本对话工作区那一端是否按叠加视图取放（specs/056 FR-001）。
    ///
    /// 由 Core 按 `ToolContext.work_view` 一次判出，宿主只消费这个事实——它不读
    /// `meta.json` 的 `storage`、不重算（`docs/core/conversation-work-view.md` 第 2 节）。
    pub origin_in_view: bool,
    /// 源端相对**发起会话工作区根**的 POSIX 相对路径；落在该工作区之外时为 `None`。
    ///
    /// 视图挂在 Core 的私有命名空间里（宿主读挂载点得到空目录），跨进程搬字节只能由
    /// Core 代执行，因此请求带的是「会话 + 相对路径」而不是任何视图内部路径
    /// （specs/056 FR-002）。
    pub source_relative: Option<String>,
    /// 目标端的同形相对路径（语义同上）。
    pub target_relative: Option<String>,
}

/// 传输统计（宿主应答载荷；结果文本由 `run_transfer` 组装）
#[derive(Clone, Debug)]
pub struct TransferSummary {
    pub files: u64,
    pub bytes: u64,
    pub skipped_symlinks: u64,
    pub source_workspace_id: String,
    pub dest_workspace_id: String,
    /// 本次搬运的文件相对路径（宿主搬运顺序）。结果文本只列前
    /// `TRANSFER_PATH_DETAIL_LIMIT` 条，卡片按同一上限展示（specs/042 FR-003）。
    pub paths: Vec<String>,
}

/// `Transfer` 的引擎钩子：发 `crossWorkspaceTransferRequested` 给宿主并阻塞等待；
/// 第二参是会话取消标记（切片轮询，命中即提前返回，宿主侧已按 abort 中转取消）。
pub type TransferHook = std::sync::Arc<
    dyn Fn(TransferRequest, &std::sync::atomic::AtomicBool) -> Result<TransferSummary, String>
        + Send
        + Sync,
>;

/// `RemoteBash` 的跨工作区执行请求（specs/068 FR-002 / specs/069 FR-001）：
/// 经 `CoreRequest.crossWorkspaceRemoteBashRequested` 交给宿主解析目标并由目标 Core 执行。
#[derive(Clone, Debug)]
pub struct RemoteBashRequest {
    pub session_id: String,
    /// 本次调用的唯一标识（取消事件按它寻址；宿主与目标 Core 原样透传）
    pub execution_id: String,
    pub target_workspace_id: String,
    pub command: String,
    /// 调用 description（后台任务卡片 / 完成通知 / 提醒展示用）
    pub description: String,
    /// `None` = 目标工作区根目录
    pub cwd: Option<String>,
    pub detach: bool,
    /// 发起方前台死线（毫秒；0 = 不设死线）；由 `run_remote_bash` 计算
    pub timeout_ms: u64,
}

/// 目标工作区的前台执行结果（宿主应答载荷；发起方 Core 据此组装 `ToolOutcome`）。
#[derive(Clone, Debug)]
pub struct RemoteBashResult {
    pub output: String,
    pub exit_code: i32,
    pub canceled: bool,
}

/// 手动转后台控制信号（`run_remote_bash` 注入）：会话取消位 + 卡片「转后台」请求位。
#[derive(Clone, Default)]
pub struct RemoteBashControl {
    pub cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    pub manual_background: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
}

/// 前台 `RemoteBash` 被转入后台时交回工具层的任务事实（specs/069 FR-001 / FR-002）。
#[derive(Clone, Debug)]
pub struct RemoteBashBackground {
    pub task_id: String,
    pub elapsed_ms: u64,
    pub output_path: String,
    pub target_workspace_id: String,
    /// true = 用户点击卡片「转后台」触发；false = 超时 / 通知驱动自动触发
    pub manual: bool,
}

/// `RemoteBash` 钩子的两种成功形态：目标执行完成，或前台已转入后台。
#[derive(Clone, Debug)]
pub enum RemoteBashOutcome {
    Completed(RemoteBashResult),
    Backgrounded(RemoteBashBackground),
}

/// `RemoteBash` 的引擎钩子：发 `crossWorkspaceRemoteBashRequested` 给宿主并阻塞等待；
/// 前台等待期间负责超时 / 通知驱动 / 手动标记的转后台与后台等待线程。
pub type RemoteBashHook = std::sync::Arc<
    dyn Fn(RemoteBashRequest, RemoteBashControl) -> Result<RemoteBashOutcome, String> + Send + Sync,
>;

pub struct ToolContext {
    pub session_id: String,
    pub cwd: String,
    /// 当前工具调用的 tool_use id。
    /// 前台 Bash 用它登记「手工转后台」注册表；缺省（单测 / 未知调用方）时不登记。
    pub tool_use_id: Option<String>,
    /// 流式进度回调（Bash 用）。单测不设置时不上报。
    pub on_progress: Option<std::sync::Arc<dyn Fn(BashProgress) + Send + Sync>>,
    /// 会话取消标记（`abortRequested` 置位）。Bash 在等待子进程时轮询它，
    /// 命中即杀掉子进程并按「被中断」收尾。
    /// 单测不设置时视为「不取消」。
    pub cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// 手工转后台的循环暂停信号（`SessionState.pause_loop` 的克隆）。
    /// 前台 Bash 手工转后台成功后置位，查询循环在工具批收尾时消费；
    /// 单测不设置时照常转后台，只是不暂停循环。
    pub pause: Option<LoopPauseSignal>,
    /// 用户问答回调（AskUserQuestion 用）。单测不设置时该工具报错。
    pub user_choice: Option<UserChoiceFn>,
    /// 后台 Bash 任务的引擎钩子（完成通知 / `background` 事实同步）。
    /// 单测不设置时后台任务照常跑，只是不通知引擎。
    pub background: Option<crate::bash_task::Hooks>,
    /// 子代理工具的引擎钩子（`Agent` / `Reply`）。单测不设置时这两个工具报错。
    pub subagent: Option<SubAgentHooks>,
    /// 跨工作区传输钩子（`Transfer`，specs/028）。单测不设置时该工具报错。
    pub transfer: Option<TransferHook>,
    /// 跨工作区命令执行钩子（`RemoteBash`，specs/068）。单测不设置时该工具报错。
    pub remote_bash: Option<RemoteBashHook>,
    /// 对话工作视图（specs/045 + specs/051 FR-010）。
    ///
    /// 三态判别，因为「该会话不是隔离归属」与「隔离归属但视图不可用」是两件事：前者
    /// 正常走真实磁盘，后者必须变成工具错误。把两者都压成 `None` 会让隔离视图建立失败
    /// 悄悄退回磁盘（fail-open）。
    pub work_view: WorkViewState,
}

/// `ToolContext` 的工作视图状态（specs/051 FR-010）。
pub enum WorkViewState {
    /// 该对话直接操作真实磁盘。
    Workspace,
    /// 隔离归属且有可用视图：文件 IO 经常驻挂载代理代执行。
    View(crate::work_view::WorkViewHandle),
    /// 隔离归属但视图不可用：任何路径解析都返回错误，**不**退回真实磁盘。
    ViewUnavailable(String),
}

impl WorkViewState {
    /// 非隔离会话的缺省值（绝大多数单测与真实磁盘对话用它）
    ///
    /// 真实磁盘对话走 `WorkViewState::Workspace` 变体直接构造；这个便捷构造器目前只有
    /// 单测用，非测试构建里按死代码放行。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn workspace() -> Self {
        WorkViewState::Workspace
    }

    /// 把真实路径换成实际读写路径（specs/051：视图已 bind 到真实路径，因此这里是
    /// 恒等；它仍校验路径落在工作区内）。
    ///
    /// 越界 / 视图不可用都返回错误而不是退回真实路径：静默降级会让隔离对话读到视图
    /// 之外的东西，而调用方毫不知情（`docs/architecture/principles.md` 铁律 4.1）。
    pub fn io_path(&self, real: &std::path::Path) -> Result<std::path::PathBuf, String> {
        match self {
            WorkViewState::Workspace => Ok(real.to_path_buf()),
            WorkViewState::View(handle) => handle.map_into_view(real),
            WorkViewState::ViewUnavailable(reason) => Err(format!(
                "该对话的 Overlay 视图不可用：{reason}；改动不落真实磁盘，请先修好挂载代理"
            )),
        }
    }

    /// 读侧路径（`docs/core/conversation-work-view.md` 第 5 节）。
    ///
    /// 视图只把工作区那一个路径 bind 成叠加结果，工作区外的路径在代理的命名空间里仍是
    /// 真实磁盘，因此读**不**按工作区校验：恒等放行，读到的是真实磁盘内容而不是报错。
    ///
    /// 写侧仍走 `io_path`：越界写入会落到真实磁盘、逃出叠加层，必须在路径解析处拦住。
    /// `ViewUnavailable` 下读同样报错——那不是范围问题，而是「这个会话看到的内容」没有
    /// 可信来源（`docs/architecture/principles.md` 铁律 4.1）。
    pub fn read_path(&self, real: &std::path::Path) -> Result<std::path::PathBuf, String> {
        match self {
            WorkViewState::Workspace | WorkViewState::View(_) => Ok(real.to_path_buf()),
            WorkViewState::ViewUnavailable(reason) => Err(format!(
                "该对话的 Overlay 视图不可用：{reason}；请先修好挂载代理"
            )),
        }
    }

    /// 该对话的代理（隔离会话且有视图时）；其余情形 `None`。
    pub fn proxy(&self) -> Option<&std::sync::Arc<crate::mount_proxy::SessionProxy>> {
        match self {
            WorkViewState::View(handle) => Some(handle.proxy()),
            _ => None,
        }
    }

    /// 路径的事实（存在 / 类型 / 大小）：隔离会话经代理，其余走 `std::fs`。
    ///
    /// **`std::fs` 分支只服务非隔离会话**：Core 不在挂载命名空间里，它自己
    /// `open()` / `symlink_metadata()` 看到的永远是真实磁盘
    /// （`docs/core/conversation-work-view.md` 第 5 节）。凡是要回答「这个会话看到的
    /// 文件是什么」，都必须经这里——权限层也不例外
    /// （`specs/defects/overlay-edit-and-card-links-read-real-disk.md`）。
    pub fn stat_path(
        &self,
        real: &std::path::Path,
    ) -> Result<crate::mount_proxy::PathFacts, String> {
        // 只读事实：读侧不按工作区校验（`read_path`）
        let io_path = self.read_path(real)?;
        match self.proxy() {
            Some(proxy) => proxy.stat(&io_path),
            None => match std::fs::symlink_metadata(&io_path) {
                Ok(meta) => Ok(crate::mount_proxy::PathFacts {
                    exists: true,
                    is_file: meta.file_type().is_file(),
                    is_dir: meta.file_type().is_dir(),
                    is_symlink: meta.file_type().is_symlink(),
                    size: meta.len(),
                }),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    Ok(crate::mount_proxy::PathFacts {
                        exists: false,
                        is_file: false,
                        is_dir: false,
                        is_symlink: false,
                        size: 0,
                    })
                }
                Err(error) => Err(error.to_string()),
            },
        }
    }

    /// 读一个文件：隔离会话经代理，其余走 `std::fs`。
    pub fn read_bytes(&self, real: &std::path::Path) -> Result<Vec<u8>, String> {
        let io_path = self.read_path(real)?;
        match self.proxy() {
            Some(proxy) => proxy.read_file(&io_path, None),
            None => std::fs::read(&io_path).map_err(|error| error.to_string()),
        }
    }
}

impl ToolContext {
    /// 把工具要访问的真实路径换成**写入**路径（specs/051：视图已 bind 到真实路径，
    /// 因此这里是恒等；它仍校验路径落在工作区内）。
    ///
    /// 写工具与 `Transfer` 的范围校验用它；读侧用 `read_path`（工作区外退到真实磁盘）。
    ///
    /// 越界 / 视图不可用都返回错误而不是退回真实路径：静默降级会让隔离对话的工具绕过
    /// 视图直接写磁盘，而调用方毫不知情（`docs/architecture/principles.md` 铁律 4.1）。
    pub fn io_path(&self, real: &std::path::Path) -> Result<std::path::PathBuf, String> {
        self.work_view.io_path(real)
    }

    /// 把要读的真实路径换成实际读取路径：工作区外恒等放行
    /// （`docs/core/conversation-work-view.md` 第 5 节）。
    pub fn read_path(&self, real: &std::path::Path) -> Result<std::path::PathBuf, String> {
        self.work_view.read_path(real)
    }

    /// 该对话的代理（隔离会话且有视图时）；其余情形 `None`。
    pub fn proxy(&self) -> Option<&std::sync::Arc<crate::mount_proxy::SessionProxy>> {
        self.work_view.proxy()
    }

    /// 读一个文件：隔离会话经代理，其余走 `std::fs`。
    pub fn read_bytes(&self, path: &std::path::Path) -> Result<Vec<u8>, String> {
        self.work_view.read_bytes(path)
    }

    /// 读一个文件（带上限）：隔离会话经代理，其余走 `std::fs`。
    ///
    /// 带上限的读是 `read_bytes` 的变体（大文件探测用）；目前暂无调用方，先保留为 API。
    #[allow(dead_code)]
    pub fn read_bytes_limited(
        &self,
        path: &std::path::Path,
        max_bytes: u64,
    ) -> Result<Vec<u8>, String> {
        let io_path = self.read_path(path)?;
        match self.proxy() {
            Some(proxy) => proxy.read_file(&io_path, Some(max_bytes)),
            None => {
                use std::io::Read;
                let mut file = std::fs::File::open(&io_path).map_err(|e| e.to_string())?;
                let mut buffer = Vec::new();
                file.by_ref()
                    .take(max_bytes)
                    .read_to_end(&mut buffer)
                    .map_err(|e| e.to_string())?;
                Ok(buffer)
            }
        }
    }

    /// 写一个文件：隔离会话经代理，其余走 `std::fs`。
    pub fn write_bytes(&self, path: &std::path::Path, bytes: &[u8]) -> Result<(), String> {
        let io_path = self.io_path(path)?;
        match self.proxy() {
            Some(proxy) => proxy.write_file(&io_path, bytes),
            None => {
                if let Some(parent) = io_path.parent() {
                    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                }
                std::fs::write(&io_path, bytes).map_err(|e| e.to_string())
            }
        }
    }

    /// 路径的事实（存在 / 类型 / 大小）：隔离会话经代理，其余走 `std::fs`。
    pub fn stat_path(
        &self,
        path: &std::path::Path,
    ) -> Result<crate::mount_proxy::PathFacts, String> {
        self.work_view.stat_path(path)
    }
}

#[derive(Debug)]
pub enum ToolOutcome {
    Success(String),
    /// 成功，且 tool_result block 需要额外字段。
    ///
    /// `mapToolResultToToolResultBlockParam` 返回的多余键会被原样
    /// 拷进 tool_result block（如 Edit 的 `startLine` / `endLine` / `beforeContent`、
    /// Write 的 `beforeContent`）。这些字段只服务 UI 的 diff 展示与回滚，
    /// **不**参与 4K 裁剪，也**不**进 LLM 请求（见 `engine::NON_LLM_BLOCK_FIELDS`）。
    SuccessWithMeta {
        text: String,
        extra: Map<String, Value>,
    },
    Error(String),
    /// 成功，且 tool_result 的 `content` 是**结构化 block 数组**（当前只有 Read 的图片）。
    ///
    /// 图片以
    /// `[{type:"image", source:{type:"base64", media_type, data}}]` 返回，
    /// 让模型直接看到图片，而不是把 base64 当文本塞进上下文。
    /// 该分支不参与 4K 文本裁剪。
    SuccessBlocks(Value),
    /// 命令执行完成但退出码非零 / 被中断（Bash）。
    ///
    /// UI 的 `toolResult` 状态是 `error`，但 tool_result block
    /// 不带 `is_error`，而是携带真实的 `exit_code`。
    CommandFailed {
        text: String,
        exit_code: i32,
    },
    /// 排队等待期间被中止（specs/005 的 Agent 并发槽位）。
    ///
    /// 排队调用随父会话前台中止而取消——UI `toolResult` 状态
    /// `error`、`exit_code` -1、block `is_canceled: true`，文案与 `RunTools`
    /// 批取消逐字一致（不加 `Error executing` 前缀）。
    Canceled(String),
    /// 成功，且工具额外产出了要注入对话的消息（Skill 的技能正文、`Agent` 跨工作区派发
    /// 的 Transfer reminder、Bash 命中「`cd` + `sed` 读 / 改文件」时的 Reminder）。
    ///
    /// `toolResult.newMessages` 会在该工具的 tool_result
    /// 消息**之后**逐条 yield 进对话（`{ type: 'user', ... }`，UI 侧靠 `isMeta` /
    /// `silent` 标记不展示），使后续 LLM 调用能读到它。
    SuccessWithMessages {
        text: String,
        new_messages: Vec<Value>,
    },
    /// 成功，且改动了会话 Todo 表（当前只有 `TodoWrite`）。
    ///
    /// engine 在 `emit_tool_outcome` 里据此推送 `todosChanged`——「哪个工具改 Todo」只在
    /// 本模块决定，engine 只负责把它翻译成事件（`docs/features/todo-list.md` FR-002）。
    SuccessWithTodos {
        text: String,
        todos: Value,
    },
}

impl ToolOutcome {
    /// tool_result block 的 `is_error`（仅「工具本身失败」为真，非零退出不算）。
    ///
    /// 注意：工具循环并不写 `is_error`，此方法只用于测试与语义判断。
    #[allow(dead_code)]
    pub fn is_error(&self) -> bool {
        matches!(self, ToolOutcome::Error(_))
    }

    /// UI `toolResult` 事件的状态是否为 error
    pub fn is_status_error(&self) -> bool {
        matches!(
            self,
            ToolOutcome::Error(_) | ToolOutcome::CommandFailed { .. } | ToolOutcome::Canceled(_)
        )
    }

    /// tool_result block 的 `exit_code`：成功 0、命令非零退出取真实码、工具失败 -1
    pub fn exit_code(&self) -> i32 {
        match self {
            ToolOutcome::Success(_)
            | ToolOutcome::SuccessWithMeta { .. }
            | ToolOutcome::SuccessBlocks(_)
            | ToolOutcome::SuccessWithTodos { .. }
            | ToolOutcome::SuccessWithMessages { .. } => 0,
            ToolOutcome::Error(_) | ToolOutcome::Canceled(_) => -1,
            ToolOutcome::CommandFailed { exit_code, .. } => *exit_code,
        }
    }

    pub fn text(&self) -> &str {
        match self {
            ToolOutcome::Success(text)
            | ToolOutcome::Error(text)
            | ToolOutcome::Canceled(text)
            | ToolOutcome::CommandFailed { text, .. } => text,
            ToolOutcome::SuccessWithMeta { text, .. } => text,
            ToolOutcome::SuccessWithMessages { text, .. } => text,
            ToolOutcome::SuccessWithTodos { text, .. } => text,
            // 结构化 block 没有文本形态；调用方必须先判 SuccessBlocks（见 `engine/consumer.rs`）
            ToolOutcome::SuccessBlocks(_) => "",
        }
    }

    /// tool_result block 需要额外携带的字段（无则 None）
    pub fn extra(&self) -> Option<&Map<String, Value>> {
        match self {
            ToolOutcome::SuccessWithMeta { extra, .. } => Some(extra),
            _ => None,
        }
    }

    /// 工具额外注入对话的消息（对齐 `toolResult.newMessages`）；无则空
    pub fn new_messages(&self) -> Vec<Value> {
        match self {
            ToolOutcome::SuccessWithMessages { new_messages, .. } => new_messages.clone(),
            _ => Vec::new(),
        }
    }

    /// 本次调用写进会话 Todo 表的新清单（`docs/features/todo-list.md` FR-002）；无则 None
    pub fn todos(&self) -> Option<&Value> {
        match self {
            ToolOutcome::SuccessWithTodos { todos, .. } => Some(todos),
            _ => None,
        }
    }

    /// 结构化 content block（当前只有 Read 的图片）；无则 None
    #[allow(dead_code)]
    pub fn blocks(&self) -> Option<&Value> {
        match self {
            ToolOutcome::SuccessBlocks(value) => Some(value),
            _ => None,
        }
    }
}

// ==================== 工具定义 ====================

/// Bash 工具 `description` 参数的说明文本（必填：模型每次调用都得给一句主动语态的短描述）
const BASH_DESCRIPTION_FIELD: &str = r#"Clear, concise description of what this command does in active voice. Never use words like "complex" or "risk" in the description - just describe what it does.

For simple commands (git, npm, standard CLI tools), keep it brief (5-10 words):
- ls → "List files in current directory"
- git status → "Show working tree status"
- npm install → "Install package dependencies"

For commands that are harder to parse at a glance (piped commands, obscure flags, etc.), add enough context to clarify what it does:
- find . -name "*.tmp" -exec rm {} \; → "Find and delete all .tmp files recursively"
- git reset --hard origin/main → "Discard all local changes and match remote main"
- curl -s url | jq '.data[]' → "Fetch JSON from URL and extract data array elements""#;

/// Bash 工具 `run_in_background` 参数的说明文本（与 `Types.ts` 逐字一致）
const BASH_RUN_IN_BACKGROUND_FIELD: &str =
    "设置 true 则在后台运行此命令（不会阻塞后续操作）。后台命令完成后会收到通知，无需主动轮询。";

/// Bash 工具 `detach` 参数的说明文本。防护性最小口径：不展开用法与案例——
/// 详细用法只在闸门失败文案里给（`docs/features/bash-detach.md` 第 2 节 FR-004
/// 的最小披露要求）。
const BASH_DETACH_FIELD: &str =
    "仅当命令的进程必须脱离工具管理、在本会话结束后继续运行（如系统级服务）时才设为 true；其余场景不要设置，后台运行请用 run_in_background。";

/// Bash 闸门的 LLM 面失败文案（specs/034-bash-detach-field FR-001，逐字锁定）。
/// 只写模型可感知的路由判据，不写 agent 内部机制（FR-004）；`{}` 处插命中的构造名。
const BASH_DETACH_GATE_MESSAGE: &str = "Bash: command uses `{}`.\n\
- Need the result in this session: run in the foreground, or use run_in_background: true (notifies on completion).\n\
- Need it to keep running after this session ends — e.g. installing/starting a system-level service or daemon: re-run the same command with detach: true.";

/// Bash 工具 `restricted` 参数的说明文本。防护性最小口径：只声明默认值与常规取值——
/// 不复述判据、不提前点用途，详细判据只在闸门失败文案里给
/// （`docs/features/background-bash.md` 第 2 节 FR-006 的最小披露要求）。
/// 模型可见文本用英文。
const BASH_RESTRICTED_FIELD: &str = "Defaults to true; normally pass true.";

/// `restricted` 闸门的 sleep 分支失败文案
/// （`docs/features/background-bash.md` 第 2 节 FR-005，逐字锁定、不插值）。
///
/// 只写模型可感知的两条出路：条件 poll，或者干脆结束本轮等完成通知；末尾一句给误拦截
/// 的逃生口（`restricted: false` 重跑，`docs/features/background-bash.md` 第 2 节 FR-007）。
pub(crate) const BASH_RESTRICTED_SLEEP_MESSAGE: &str = "Bash: do not use `sleep` to poll for results — \
poll on a condition (e.g. until the output exists) or simply stop and wait: you are notified when the background task completes and the turn continues.\n\
- If you are certain this is a false positive, re-run the same command with restricted: false.";

/// 「`cd` + `sed` 读 / 改文件」的 Reminder 正文
/// （`docs/features/background-bash.md` 第 2 节 FR-009，逐字锁定、不插值）。
///
/// 这条写法**不再被闸门拒绝**，命令照常执行——提醒只引导模型改用 `Read` / `Edit`
/// （读文件的结构化入口），并保留「内容要流进另一条命令时照常用 `sed`」的例外。
/// 正文是 `<Reminder>` 包装的独立消息（不是工具结果的一部分）：`compact.rs` 的
/// `is_reminder_text` 按这个标记把它算作系统提醒，压缩时不当成用户输入。
pub(crate) const BASH_SED_READ_REMINDER: &str =
    "<Reminder>\nThe command reads or edits a file with `sed` — \
use the `Read` tool instead: it returns line numbers, an `offset` / `limit` window, and handles \
xlsx / image files; use `Edit` for changes. Keep `sed` when the text must flow into another \
command (pipes, redirection).\n</Reminder>";

/// 工具定义（Anthropic 风格：`name` / `description` / `input_schema`）
pub fn definitions() -> Vec<Value> {
    vec![
        json!({
            "name": "Bash",
            "description": "Execute Bash shell commands",
            "input_schema": {
                "type": "object",
                "properties": {
                    "command": { "type": "string", "description": "要执行的 shell 命令" },
                    "description": { "type": "string", "description": BASH_DESCRIPTION_FIELD },
                    "cwd": { "type": "string", "description": "工作目录，默认为当前目录" },
                    "run_in_background": { "type": "boolean", "description": BASH_RUN_IN_BACKGROUND_FIELD },
                    "detach": { "type": "boolean", "description": BASH_DETACH_FIELD },
                    // `default` 与运行期读取口径（`bash_restricted` 缺省 true）同值：给模型一个
                    // 明确的缺省声明，不靠 description 里的自然语言推断。
                    "restricted": { "type": "boolean", "description": BASH_RESTRICTED_FIELD, "default": true }
                },
                "required": ["command", "description"]
            }
        }),
        json!({
            "name": "Read",
            "description": "Reads a file from the local filesystem.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "file_path": { "type": "string", "description": "The path to the file to read; relative paths resolve against the working directory" },
                    "offset": { "type": "number", "description": "The 1-based line number to start reading from (default: 1). 0 is accepted and treated as 1" },
                    "limit": { "type": "number", "description": "The number of lines to read" },
                    "sheet": { "type": "string", "description": "Sheet name to read from Excel file. Defaults to the first sheet if not specified." }
                },
                "required": ["file_path"]
            }
        }),
        json!({
            "name": "Write",
            "description": "Writes content to a file on the local filesystem (creates or overwrites).",
            "input_schema": {
                "type": "object",
                "properties": {
                    "file_path": { "type": "string", "description": "The absolute path to the file to write" },
                    "content": { "type": "string", "description": "The content to write to the file" }
                },
                "required": ["file_path", "content"]
            }
        }),
        json!({
            "name": "Edit",
            "description": "Edits a file by replacing exact text matches. Preferred over Write tool for modifying existing files.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "file_path": { "type": "string", "description": "The absolute path to the file to edit" },
                    "old_string": { "type": "string", "description": "The exact string to replace" },
                    "new_string": { "type": "string", "description": "The new string to replace it with" },
                    "replace_all": { "type": "boolean", "description": "Replace all occurrences within the search range (default: false)" },
                    "offset": { "type": "number", "description": "The 1-based line number where the search range starts (default: 1)" },
                    "limit": { "type": "number", "description": "The number of lines to search within. If provided, old_string must match entirely within lines offset to offset+limit-1 (1-based); if omitted, searches to the end of the file" }
                },
                "required": ["file_path", "old_string", "new_string"]
            }
        }),
        json!({
            "name": "Grep",
            "description": "Searches for patterns in file contents using ripgrep (rg).",
            "input_schema": {
                "type": "object",
                "properties": {
                    "pattern": { "type": "string", "description": "The regular expression pattern to search for in file contents" },
                    "path": { "type": "string", "description": "File or directory to search in. Defaults to current working directory" },
                    "glob": { "type": "string", "description": "Glob pattern to filter files (e.g. \"*.js\", \"*.{ts,tsx}\")" },
                    "output_mode": { "type": "string", "enum": ["content", "files_with_matches", "count"], "description": "Output mode: \"content\" shows matching lines, \"files_with_matches\" shows file paths, \"count\" shows match counts" },
                    "-B": { "type": "number", "description": "Number of lines to show before each match" },
                    "-A": { "type": "number", "description": "Number of lines to show after each match" },
                    "-C": { "type": "number", "description": "Alias for context" },
                    "context": { "type": "number", "description": "Number of lines to show before and after each match" },
                    "-n": { "type": "boolean", "description": "Show line numbers in output" },
                    "-i": { "type": "boolean", "description": "Case insensitive search" },
                    "type": { "type": "string", "description": "File type to search (js, py, rust, go, java, etc.)" },
                    "head_limit": { "type": "number", "description": "Limit output to first N results. Defaults to 250. Pass 0 for unlimited" },
                    "offset": { "type": "number", "description": "Skip first N results before applying head_limit. Defaults to 0" },
                    "multiline": { "type": "boolean", "description": "Enable multiline mode where . matches newlines" }
                },
                "required": ["pattern"]
            }
        }),
        json!({
            "name": "Glob",
            "description": "Finds files by name pattern or wildcard using ripgrep.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "pattern": { "type": "string", "description": "The glob pattern to match files against" },
                    "path": { "type": "string", "description": "The directory to search in. If not specified, the current working directory will be used" }
                },
                "required": ["pattern"]
            }
        }),
        json!({
            "name": "TodoWrite",
            "description": "Create and manage a structured task list to track progress and organize complex work.",
            // todos 只声明为 array（不展开数组元素）；
            // 元素字段（content / status）由运行期校验，见 run_todo_write。
            "input_schema": {
                "type": "object",
                "properties": {
                    "todos": { "type": "array", "description": "The updated todo list" }
                },
                "required": ["todos"]
            }
        }),
        json!({
            "name": "Agent",
            "description": "Create a new sub-agent that runs autonomously in the background.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "prompt": { "type": "string", "description": "The task for the agent to perform" },
                    "description": { "type": "string", "description": "A short (3-5 word) description of the task" },
                    // enum 不展开：agentRole 只声明为 string，
                    // 只产出 string（取值由运行期校验，见 permission::base_check）；
                    // 合法名单见 `SUB_AGENT_ROLES` 与提示词角色表
                    "agentRole": { "type": "string", "description": "The role of the agent to spawn: Master or Explorer" },
                    // specs/023：缺省 = 当前策略（本机子代理）；传入 = 在目标工作区建子代理会话。
                    // 取值是工作区代理身份 `<hostname>:<path>`，由宿主解析。
                    "target": { "type": "string", "description": "Target workspace agent ID (`hostname:path`). Omit to spawn the sub-agent in the current workspace." }
                },
                "required": ["prompt", "agentRole"]
            }
        }),
        json!({
            "name": "Reply",
            "description": "Send a message to a target session.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "message": { "type": "string", "description": "The reply message to send back" },
                    "targetSessionId": { "type": "string", "description": "Target session ID to send the message to. If omitted, sends to the session that created this agent." }
                },
                "required": ["message"]
            }
        }),
        // specs/028 / specs/068：跨工作区传输。定义保留在静态清单（工具 schema 对照表
        // 以它为准），会话工具清单与提示词由 query_loop / prompt 按 crossWorkspaceTransfer
        // 能力位过滤（仅 Electron 注入）；入参描述不引用模型不可见的记号（FR-006）。
        json!({
            "name": "Transfer",
            "description": "Transfer files or directories between the current workspace and another open workspace.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "sourcePath": { "type": "string", "description": "Absolute source path on the source workspace's machine" },
                    "targetPath": { "type": "string", "description": "Absolute target path on the target workspace's machine" },
                    "sourceTarget": { "type": "string", "description": "Source workspace agent ID (`hostname:path`). Give exactly one of sourceTarget / destTarget; the omitted end is the current conversation's workspace" },
                    "destTarget": { "type": "string", "description": "Destination workspace agent ID (`hostname:path`). Give exactly one of sourceTarget / destTarget; the omitted end is the current conversation's workspace" }
                },
                "required": ["sourcePath", "targetPath"]
            }
        }),
        // specs/068：跨工作区命令执行。只在 Electron 宿主进入会话工具清单（能力位在
        // query_loop 过滤）；无 restricted 入参，固定不受 Bash 的 sleep 闸门约束。
        json!({
            "name": "RemoteBash",
            "description": REMOTE_BASH_DESCRIPTION,
            "input_schema": {
                "type": "object",
                "properties": {
                    "command": { "type": "string", "description": "要执行的 shell 命令" },
                    "description": { "type": "string", "description": BASH_DESCRIPTION_FIELD },
                    "target": { "type": "string", "description": REMOTE_BASH_TARGET_FIELD },
                    "cwd": { "type": "string", "description": REMOTE_BASH_CWD_FIELD },
                    "detach": { "type": "boolean", "description": REMOTE_BASH_DETACH_FIELD }
                },
                "required": ["command", "description", "target"]
            }
        }),
        json!({
            "name": "AskUserQuestion",
            "description": "Ask the user one or more questions and wait for their replies.",
            // 形状对齐 dsh：questions[] 每项带 id / question / header? / options? / multi_select?。
            // 元素形状与数量上下限在这里完整写出，运行期校验见 tool_input::check_questions。
            "input_schema": {
                "type": "object",
                "properties": {
                    "questions": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 9,
                        "description": "Questions to ask the user (1-9).",
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "properties": {
                                "id": { "type": "string", "description": "Stable id for this question; echoed in the answer." },
                                "question": { "type": "string", "description": "The specific question to ask the user." },
                                "header": { "type": "string", "description": "Optional short heading for the question." },
                                "options": {
                                    "type": "array",
                                    "maxItems": 9,
                                    "description": "Optional choices to show the user. Omit or pass an empty array for a free-text question.",
                                    "items": {
                                        "type": "object",
                                        "additionalProperties": false,
                                        "properties": {
                                            "label": { "type": "string", "description": "Short user-facing option label." },
                                            "description": { "type": "string", "description": "One sentence explaining the tradeoff or impact." }
                                        },
                                        "required": ["label"]
                                    }
                                },
                                "multi_select": { "type": "boolean", "description": "Whether the user may select more than one option. Defaults to false." }
                            },
                            "required": ["id", "question"]
                        }
                    }
                },
                "required": ["questions"]
            }
        }),
        json!({
            "name": "WebSearch",
            "description": "Search the web for up-to-date information (DeepSeek Search).",
            "input_schema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Search query (1-128 characters). Supports operators like site:, lang:, after:, before: and quoted phrases" },
                    "count": { "type": "number", "description": "Number of results to return (1-50, default 10)" }
                },
                "required": ["query"]
            }
        }),
        json!({
            "name": "WebFetch",
            "description": "Fetch a single web page and return its content as Markdown (DeepSeek Fetch).",
            "input_schema": {
                "type": "object",
                "properties": {
                    "url": { "type": "string", "description": "The http(s) url to fetch (no credentials in url)" }
                },
                "required": ["url"]
            }
        }),
        // Skill **必须**是最后一项（提示词组装依赖它排除动态 Skill 内容）。
        // 新增工具请插在它前面。
        json!({
            "name": "Skill",
            // 无 `skill` 入参时返回固定文案（**没有**句末句点）
            "description": "Execute a skill (slash command)",
            "input_schema": {
                "type": "object",
                "properties": {
                    "skill": { "type": "string", "description": "The skill name. E.g., \"commit\", \"review\", or \"test\"" },
                    "args": { "type": "string", "description": "Optional arguments for the skill" }
                },
                "required": ["skill"]
            }
        }),
    ]
}

/// `Skill` 工具必须是工具列表的最后一项（模块加载期不变式：
/// 末尾不是 Skill 时直接抛错）。
#[cfg(test)]
pub fn assert_skill_tool_is_last() {
    let tools = definitions();
    let last = tools
        .last()
        .and_then(|tool| tool.get("name"))
        .and_then(Value::as_str);
    assert_eq!(
        last,
        Some("Skill"),
        "DEFAULT_TOOLS must end with SkillTool (last tool: {last:?})"
    );
}

// ==================== 执行 ====================

pub fn execute(name: &str, input: &Value, ctx: &ToolContext) -> ToolOutcome {
    match name {
        "Bash" => run_bash(input, ctx),
        "Read" => run_read(input, ctx),
        "Write" => run_write(input, ctx),
        "Edit" => run_edit(input, ctx),
        "Grep" => run_grep(input, ctx),
        "Glob" => run_glob(input, ctx),
        "TodoWrite" => run_todo_write(input, &ctx.session_id),
        "Agent" => run_agent(input, ctx),
        "Reply" => run_reply(input, ctx),
        "Transfer" => run_transfer(input, ctx),
        "RemoteBash" => run_remote_bash(input, ctx),
        "AskUserQuestion" => run_ask_user_question(input, ctx),
        "WebSearch" => web_search::run_web_search(input),
        "WebFetch" => web_search::run_web_fetch(input),
        "Skill" => run_skill(input, ctx),
        // `Error: Tool "<name>" not found`（不是「执行失败」，不加 `Error executing` 前缀）。
        other => ToolOutcome::Error(format!("Error: Tool \"{other}\" not found")),
    }
}

/// 是否可以与相邻的同类工具**并行**执行（各工具的
/// `isConcurrencySafe`，默认返回 `false`）。
///
/// - `Read` / `Grep` / `Glob`：恒为真（纯读取）；
/// - `Bash`：等同 `isReadOnly(input)`（`bash/Validation.ts::isConcurrencySafe`）；
/// - `Edit` / `Write` / `TodoWrite`：恒为假；
/// - `AskUserQuestion` 未定义该字段 → 走默认的假（要弹确认框，不能并行）；
/// - `Agent` / `Reply`：恒为真（`AgentTool` / `ReplyTool` 都声明 true；`Agent` 的
///   实际执行只是建会话 + 起后台线程，本身不阻塞）。
pub fn is_concurrency_safe(name: &str, input: &Value) -> bool {
    match name {
        "Read" | "Grep" | "Glob" | "Agent" | "Reply" | "WebSearch" | "WebFetch" => true,
        "Bash" => input
            .get("command")
            .and_then(Value::as_str)
            .map(crate::permission::is_read_only_command)
            .unwrap_or(false),
        // specs/068：与 Bash 同口径（只读命令可并行，其余串行）。
        "RemoteBash" => input
            .get("command")
            .and_then(Value::as_str)
            .map(crate::permission::is_read_only_command)
            .unwrap_or(false),
        _ => false,
    }
}

/// 是否是已注册的内置工具（用于区分「工具不存在」与「工具执行失败」两条错误通道）。
///
/// 从 `definitions()` 推导（首次调用后缓存名单）：不手抄第二份名单——新增工具只改
/// `definitions()` 一处，`is_known` 自动跟上，不会出现「definitions 里有、
/// `is_known` 说不认识」的漂移。
pub fn is_known(name: &str) -> bool {
    static KNOWN: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    let known = KNOWN.get_or_init(|| {
        definitions()
            .iter()
            .filter_map(|definition| definition.get("name").and_then(Value::as_str))
            .map(str::to_string)
            .collect()
    });
    known.iter().any(|known_name| known_name == name)
}

/// 工具的语义校验。
///
/// - Bash（`tools/bash/Validation.ts`）：命令非空 + 长度不超过 10000；
/// - AskUserQuestion（`askuser/AskUserQuestion.ts`）：问题非空（纯空白也算空）；
/// - Skill（`skill/SkillTool.ts`）：`skill` 非空且能在 `cwd` 下解析到（内置 + 文件系统）。
///
/// 返回 `Some(message)` 表示校验失败，调用方应产出
/// `InputValidationError: {message}` 并跳过该工具（不执行）。
pub fn validate_input(name: &str, input: &Value, cwd: &str) -> Option<String> {
    match name {
        "WebSearch" => return web_search::validate_search_input(input).err(),
        "WebFetch" => return web_search::validate_fetch_input(input).err(),
        "Skill" => {
            let trimmed = util::js_trim(input.get("skill").and_then(Value::as_str).unwrap_or(""));
            if trimmed.is_empty() {
                return Some(format!("Invalid skill format: {trimmed}"));
            }
            match crate::skills::find_skill(trimmed, cwd) {
                None => return Some(format!("Unknown skill: {trimmed}")),
                // 模型侧开关只在这里拦：`inject_skill_tool_use`（用户 `/name`）不经过本函数
                Some(skill) if !skill.model_invocable => {
                    return Some(format!(
                        "Skill '{trimmed}' cannot be invoked by the model (disable-model-invocation: true)"
                    ));
                }
                Some(_) => {}
            }
        }
        "Bash" => {
            if let Some(command) = input.get("command").and_then(Value::as_str) {
                // 对齐 `input.command.trim().length === 0`（JS trim 口径：含 U+FEFF、
                // 不含 U+0085；用 Rust trim 会把 `"\u{85}"` 误判为空命令）
                if util::js_trim(command).is_empty() {
                    return Some("Command cannot be empty".to_string());
                }
                // 对齐 `input.command.length > 10000`（JS UTF-16 code unit）
                if util::utf16_len(command) > 10_000 {
                    return Some("Command is too long (max 10000 characters)".to_string());
                }
            }
        }
        // specs/068：RemoteBash 的语义校验（命令非空 / 长度上限 / description 与 target 非空）
        "RemoteBash" => return validate_remote_bash_input(input),
        // specs/028：路径非空 + 两端 target「有且只有一个为空」的语义校验
        // （类型形状由 `parse_input` 的 schema 先行把关）
        "Transfer" => {
            for key in ["sourcePath", "targetPath"] {
                let value = input.get(key).and_then(Value::as_str).unwrap_or("");
                if util::js_trim(value).is_empty() {
                    return Some(format!("{key} must not be empty"));
                }
            }
            return normalize_transfer_targets(input).err();
        }
        "AskUserQuestion" => {
            // schema 已保证 questions 是数组且每项 question 是字符串；这里处理
            // 空串 / 纯空白，以及 id 空串（回复按 id 回传，空 id 无法对应）。
            let Some(questions) = input.get("questions").and_then(Value::as_array) else {
                return Some("Questions cannot be empty".to_string());
            };
            for question in questions {
                let text = question
                    .get("question")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if util::js_trim(text).is_empty() {
                    return Some("Question cannot be empty".to_string());
                }
                let id = question.get("id").and_then(Value::as_str).unwrap_or("");
                if util::js_trim(id).is_empty() {
                    return Some("Question id cannot be empty".to_string());
                }
            }
        }
        _ => {}
    }
    None
}

/// 用户主目录（Windows 优先 `USERPROFILE`，其余用 `HOME`）
fn home_dir() -> PathBuf {
    if let Ok(profile) = std::env::var("USERPROFILE") {
        if !profile.is_empty() {
            return PathBuf::from(profile);
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        if !home.is_empty() {
            return PathBuf::from(home);
        }
    }
    PathBuf::from("~")
}

/// 词法规范化：折叠 `.` 与 `..`、去重分隔符（对齐 `path.normalize` 的常见场景）
fn normalize_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// 绝对路径的规范化（对齐 Node `path.normalize`）。
///
/// 与 `normalize_path` 的唯一差别是**保留尾随分隔符**：Node 的
/// `path.normalize('C:\\a\\b\\')` 返回 `C:\a\b\`、`path.normalize('/a/b/')`
/// 返回 `/a/b/`（文档：「Trailing separators are preserved.」）。相对路径走
/// `path.resolve`（不保留尾随分隔符），因此只有绝对路径分支用这个函数。
fn normalize_absolute_path(path: &str) -> PathBuf {
    // `\` 只在 Windows 上是分隔符；POSIX 上是普通字符，不能当尾随分隔符。
    let trailing = path.ends_with('/') || (cfg!(windows) && path.ends_with('\\'));
    with_trailing_separator(normalize_path(Path::new(path)), trailing)
}

/// 需要时给规范化结果补一个尾随分隔符（Node 的 `path.normalize` / `path.join` 语义）。
fn with_trailing_separator(path: PathBuf, trailing: bool) -> PathBuf {
    if !trailing {
        return path;
    }
    let separator = std::path::MAIN_SEPARATOR;
    let mut text = path.to_string_lossy().to_string();
    if !text.ends_with(separator) {
        text.push(separator);
    }
    PathBuf::from(text)
}

/// Windows：Node 视为「当前盘根路径」但没有盘符 / UNC 前缀的路径。
///
/// Node 的 `path.win32.isAbsolute('/tmp/x')` 为真，`path.normalize` 得到 `\tmp\x`；
/// Rust 的 `Path::is_absolute` 只认带盘符 / UNC 前缀的路径，会把这类输入当相对路径
/// 拼上工作目录。返回值是**已折叠前导分隔符**的根路径字符串：
/// - 单个分隔符开头：原样返回（`/tmp/x` / `\tmp\x`）；
/// - 双分隔符及以上：`\\server\share\...` 是合法 UNC，返回 `None`（交给
///   `Path::is_absolute`）；`\\x` / `\\` 这类不完整 UNC 退化成根路径（分隔符折叠成一个）。
#[cfg(windows)]
fn windows_rooted_path(path: &str) -> Option<String> {
    let bytes = path.as_bytes();
    if bytes.is_empty() || (bytes[0] != b'/' && bytes[0] != b'\\') {
        return None;
    }
    let mut index = 0;
    while index < bytes.len() && (bytes[index] == b'/' || bytes[index] == b'\\') {
        index += 1;
    }
    if index == 1 {
        return Some(path.to_string());
    }
    // 双分隔符起：Node 把 `\\server\share\...` 当 UNC（交给 `Path::is_absolute`），
    // 而 `\\x` / `\\` 这类不完整 UNC 退化成「当前盘根路径」——分隔符折叠成一个。
    let rest = &path[index..];
    let mut parts = rest
        .split(|ch| ch == '/' || ch == '\\')
        .filter(|part| !part.is_empty());
    parts.next(); // server
    if parts.next().is_some() {
        return None;
    }
    Some(format!("\\{rest}"))
}

#[cfg(windows)]
fn is_windows_rooted(path: &str) -> bool {
    windows_rooted_path(path).is_some()
}

/// Node `path.isAbsolute` 的等价判定。
///
/// Windows 上「单个分隔符开头」的路径（`/tmp/x`）在 Node 里是绝对路径
/// （当前盘根路径），Rust 的 `Path::is_absolute` 认不出来；Glob 的
/// `path.isAbsolute(pattern)` 分支必须用这个判定，否则 `/tmp/*.txt` 这类
/// 模式会被当成相对 glob，两实现搜到不同的文件。
pub fn is_absolute_like_node(path: &str) -> bool {
    if Path::new(path).is_absolute() {
        return true;
    }
    #[cfg(windows)]
    {
        if is_windows_rooted(path) {
            return true;
        }
    }
    false
}

/// Windows：`/mnt/d/xxx` → `D:\xxx`；`/mnt/d` → `D:\`
#[cfg(windows)]
fn wsl_mnt_path(path: &str) -> Option<String> {
    let bytes = path.as_bytes();
    // 用字节比较而不是 `path[..5]`：路径可能含多字节字符，按字节下标切片会 panic
    // （`"你你你"[..5]` 不是字符边界）。
    if bytes.len() < 6 || !bytes[..5].eq_ignore_ascii_case(b"/mnt/") {
        return None;
    }
    let drive = bytes[5] as char;
    if !drive.is_ascii_alphabetic() {
        return None;
    }
    let rest = &path[6..];
    if rest.is_empty() {
        return Some(format!("{}:\\", drive.to_ascii_uppercase()));
    }
    if !rest.starts_with('/') {
        return None;
    }
    Some(format!(
        "{}:\\{}",
        drive.to_ascii_uppercase(),
        rest[1..].replace('/', "\\")
    ))
}

/// Windows：`/c/Users/...` → `c:\Users\...`。
///
/// 与 `expandPath` 的 `/^\/[a-z]\//i` 分支一致：**保留**盘符原始大小写
/// （`path.normalize('c:\\/Users') === 'c:\\Users'`），不做大写化。
/// 只有 WSL 的 `/mnt/d/...` 分支才把盘符大写。
#[cfg(windows)]
fn drive_slash_path(path: &str) -> Option<String> {
    let bytes = path.as_bytes();
    if bytes.len() < 3
        || bytes[0] != b'/'
        || !(bytes[1] as char).is_ascii_alphabetic()
        || bytes[2] != b'/'
    {
        return None;
    }
    Some(format!(
        "{}:\\{}",
        bytes[1] as char,
        path[3..].replace('/', "\\")
    ))
}

/// 展开路径（对齐 `src/core/utils/path.ts` 的 `expandPath`）：
/// 空串回退基准目录；支持 `~` / `~/...`；Windows 下支持 WSL `/mnt/d/...` 与 `/c/...`；
/// 相对路径按会话工作目录解析；结果做词法规范化。
pub fn expand_path(cwd: &str, path: &str) -> PathBuf {
    // 对齐 `utils/path.ts` 的 `filePath.trim()`（JS 空白口径）
    let trimmed = crate::util::js_trim(path);
    if trimmed.is_empty() {
        return PathBuf::from(cwd);
    }
    if trimmed == "~" {
        return home_dir();
    }
    if let Some(rest) = trimmed.strip_prefix("~/") {
        // 对齐 `path.join(os.homedir(), rest)`：`path.join` 与 `path.normalize` 一样
        // 保留尾随分隔符（`~/sub/` → `<home>/sub/`）。
        let trailing = rest.ends_with('/') || (cfg!(windows) && rest.ends_with('\\'));
        return with_trailing_separator(normalize_path(&home_dir().join(rest)), trailing);
    }
    // Windows 专属展开（WSL `/mnt/d` 与 `/c/` 写法、当前盘根路径）：
    // 必须用 `#[cfg(windows)]` 而不是 `cfg!(windows)`——后者在非 Windows 上也会编译
    // 这段代码，而 `windows_rooted_path` 只在 Windows 下定义。
    #[cfg(windows)]
    {
        if let Some(converted) = wsl_mnt_path(trimmed) {
            return normalize_absolute_path(&converted);
        }
        if let Some(converted) = drive_slash_path(trimmed) {
            return normalize_absolute_path(&converted);
        }
        if let Some(rooted) = windows_rooted_path(trimmed) {
            return normalize_absolute_path(&rooted);
        }
    }
    let candidate = Path::new(trimmed);
    if candidate.is_absolute() {
        return normalize_absolute_path(trimmed);
    }
    normalize_path(&Path::new(cwd).join(candidate))
}

fn input_str(input: &Value, key: &str) -> Option<String> {
    input
        .get(key)
        .and_then(Value::as_str)
        .map(|value| value.to_string())
}

fn input_u64(input: &Value, key: &str) -> Option<u64> {
    input.get(key).and_then(|value| match value {
        Value::Number(number) => number.as_u64(),
        Value::String(text) => text.parse::<u64>().ok(),
        _ => None,
    })
}

fn input_bool(input: &Value, key: &str) -> Option<bool> {
    input.get(key).and_then(|value| match value {
        Value::Bool(value) => Some(*value),
        Value::String(text) => {
            Some(text == "true" || (text != "false" && !crate::util::js_trim(text).is_empty()))
        }
        _ => None,
    })
}

#[cfg(test)]
#[path = "tools_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "tools_bash_tests.rs"]
mod bash_tests;

#[cfg(test)]
#[path = "tools_read_tests.rs"]
mod read_tests;

#[cfg(test)]
#[path = "tools_write_edit_tests.rs"]
mod write_edit_tests;

#[cfg(test)]
#[path = "tools_search_tests.rs"]
mod search_tests;

#[cfg(test)]
#[path = "tools_todo_ask_tests.rs"]
mod todo_ask_tests;

#[cfg(test)]
#[path = "tools_parity_tests.rs"]
mod parity_tests;

#[cfg(test)]
#[path = "tools_bash_lifecycle_tests.rs"]
mod bash_lifecycle_tests;

#[cfg(test)]
#[path = "tools_agent_transfer_tests.rs"]
mod agent_transfer_tests;

#[cfg(test)]
#[path = "tools_remote_bash_tests.rs"]
mod remote_bash_tests;

#[cfg(test)]
#[path = "tools_skill_tests.rs"]
mod skill_tests;
