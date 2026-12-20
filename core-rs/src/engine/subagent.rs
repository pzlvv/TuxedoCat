//! 子代理：后台驱动、工具钩子、派发 / 跨工作区创建与 Reply 投递。
//!
//! 由 `src/engine.rs` 声明为子模块；父模块与兄弟模块的条目经 `use super::…` 引入。

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use crate::{config, history, prompt, tools, util};

use super::*;

/// 子代理 Reply 兜底提醒的最大重试次数（对齐 `AgentTool` 的 `MAX_REMINDER_RETRIES`）
const SUB_AGENT_MAX_REMINDER_RETRIES: usize = 3;

/// RemoteBash 前台等待期间挂的两个完成监听器；离开作用域自动退订（specs/069 FR-001）。
struct RemoteBashListenerGuard {
    bg_subscription: u64,
    reply_subscription: u64,
}

impl Drop for RemoteBashListenerGuard {
    fn drop(&mut self) {
        crate::bash_task::off_task_completed(self.bg_subscription);
        crate::subagent::off_reply_delivered(self.reply_subscription);
    }
}

/// 解析目标 Core 的应答载荷为工具结果（specs/069 FR-006：无 `timedOut`）。
fn parse_remote_bash_response(value: &Value) -> Result<tools::RemoteBashOutcome, String> {
    if let Some(error) = value.get("error").and_then(Value::as_str) {
        return Err(error.to_string());
    }
    let output = value
        .get("output")
        .and_then(Value::as_str)
        .ok_or_else(|| "cross-workspace remote bash response is missing output".to_string())?
        .to_string();
    let exit_code = value
        .get("exitCode")
        .and_then(Value::as_i64)
        .ok_or_else(|| "cross-workspace remote bash response is missing exitCode".to_string())?
        as i32;
    let canceled = value
        .get("canceled")
        .and_then(Value::as_bool)
        .ok_or_else(|| "cross-workspace remote bash response is missing canceled".to_string())?;
    Ok(tools::RemoteBashOutcome::Completed(
        tools::RemoteBashResult {
            output,
            exit_code,
            canceled,
        },
    ))
}

/// 子代理的后台驱动（对齐 `AgentTool.call` 里那个立即执行的后台 async IIFE）。
///
/// 一对 `queryBegin` / `queryEnd` 覆盖**整个**子代理生命周期（含 Reminder 重试），
/// `AgentTool` 手动 emit，消费循环不重复发。
fn run_sub_agent(
    core: Arc<Core>,
    sub_session_id: String,
    creator_session_id: String,
    prompt_text: String,
) {
    core.emit(json!({ "type": "queryBegin", "sessionId": sub_session_id }));

    // 首条任务消息：对齐 `AgentTool` 的 `initialMessages: [taskMessage]`
    {
        let state = core.session(&sub_session_id);
        let mut state = state.lock().unwrap();
        state.pending_user_message = Some(QueuedUserMessage::plain(json!({
            "type": "user",
            "message": { "role": "user", "content": prompt_text },
            "uuid": util::unique_id("subtask"),
            "timestamp": util::now_millis(),
        })));
        state.running = true;
        state.cancel.store(false, Ordering::Relaxed);
        state.silent_abort = false;
    }

    let mut retries = 0usize;
    loop {
        run_consumer_with_ui(Arc::clone(&core), sub_session_id.clone(), false);

        let Some(state) = core.session_if_exists(&sub_session_id) else {
            break;
        };
        // 用户中止：跳过 Reply 检查与 Reminder，直接收尾（对齐 `abortController.signal.aborted`）
        if state.lock().unwrap().cancel.load(Ordering::Relaxed) {
            break;
        }
        if sub_agent_has_reply(&state) {
            break;
        }
        if retries >= SUB_AGENT_MAX_REMINDER_RETRIES {
            core.log(&format!(
                "Sub-agent {sub_session_id} failed to call Reply after {SUB_AGENT_MAX_REMINDER_RETRIES} Reminders"
            ));
            break;
        }
        retries += 1;
        // Reminder 经 `pending_reminder` 入队：消费循环的 Reminder 批走 `persist_reminder`
        // （`silent` / `origin=agent` 的 user 消息——进上下文、落盘，UI 消息流不展示，
        // 回放与 conversationLoaded 都过滤 `silent`）。子代理会话的 UI 侧输入已禁用
        // （specs/025 FR-004），系统注入的催办对用户不可见；LLM 照常看到。
        // `sub_agent_has_reply` 的基准是最后一个非 silent 用户消息——Reminder 不成为
        // 基准，判定回到「任务消息之后是否调用过 Reply」，与本循环「一检出 Reply 即
        // 收尾」的语义一致。
        let reminder = sub_agent_reminder(retries, &creator_session_id);
        let mut state = state.lock().unwrap();
        state.pending_reminder = Some(reminder);
        state.running = true;
        state.cancel.store(false, Ordering::Relaxed);
        state.silent_abort = false;
    }

    // 驱动收尾事实（docs/features/spin-execution.md 第 2 节）：先落标记再发 queryEnd，
    // SpinLoop 的等待循环据此 + 自身 Idle 判「子对话无 Reply 收尾」。会话可能已被
    // 用户删除（状态已释放），取不到就跳过——等待循环对「会话不存在」同按收尾处理。
    // 收尾即弃队（docs/features/user-message-pipeline.md 第 3.3 节）：Reply 检出 /
    // 催办耗尽 / 中止后，排队的用户消息不再投递——对话已结束。abort 路径的消费
    // 循环已清过一次，这里是非 abort 退出（Reply 检出 / 催办耗尽）的兜底。
    if let Some(state) = core.session_if_exists(&sub_session_id) {
        let mut state = state.lock().unwrap();
        state.pending_user_message = None;
        state.pending_reminder = None;
        state.agent_messages.clear();
        state.sub_agent_driver_done = true;
    }
    core.emit(json!({ "type": "queryEnd", "sessionId": sub_session_id }));
    // 刷新对话列表：此时子代理消息已持久化，新子会话能正确出现在对话树里
    core.emit(json!({ "type": "conversationListChanged" }));
    core.emit_runtime();
    // specs/023 FR-010：跨工作区子代理的运行时在目标工作区，结束要通知发起方 Core
    // 注销远程登记并释放槽位；本进程从未取过槽位，不释放。
    // 用进程级登记判断而不是会话状态：会话可能已被用户关闭（状态已释放）。
    if let Some(origin_session_id) = crate::subagent::remote_origin_of(&sub_session_id) {
        core.emit(json!({
            "type": "crossWorkspaceAgentEnded",
            "sessionId": origin_session_id,
            "subSessionId": sub_session_id,
        }));
        return;
    }
    // specs/005：子代理后台任务的唯一退出点——循环内各 break（完成 / 中止 /
    // Reminder 耗尽 / 会话消失）都落到这里，并发槽位在此释放并唤醒最早排队者。
    // 幂等释放：收尾线程与工具线程的 acquire 隔了整段子代理运行，配对事实无从
    // 在本地复核（specs/023 FR-010 同款口径）；生产路径 acquire 必先于 spawn 发生，
    // 槽位状态必然存在，幂等版与严格版行为一致——只有测试的 `reset_for_test()`
    // 清掉台账后会走到「无状态」分支，不放大成无名线程 panic。
    crate::subagent::release_slot_if_held(&creator_session_id);
}

/// 子代理最近一轮里是否调用过 `Reply`（对齐 `AgentTool.checkSubAgentHasReply`）。
///
/// 基准是最后一个「真正的用户输入」：`type=user`、非 `silent`、且
/// `message.content` 是字符串（排除 tool_result 那种数组 content 的消息）。
fn sub_agent_has_reply(state: &Arc<Mutex<SessionState>>) -> bool {
    let state = state.lock().unwrap();
    let messages = &state.messages;
    let start = messages.iter().rposition(|message| {
        message.get("type").and_then(Value::as_str) == Some("user")
            && !history::js_truthy(message.get("silent"))
            && message
                .get("message")
                .and_then(|inner| inner.get("content"))
                .map(Value::is_string)
                .unwrap_or(false)
    });
    let Some(start) = start else {
        return false;
    };
    messages[start + 1..].iter().any(|message| {
        message.get("type").and_then(Value::as_str) == Some("assistant")
            && message
                .get("message")
                .and_then(|inner| inner.get("content"))
                .and_then(Value::as_array)
                .map(|blocks| {
                    blocks.iter().any(|block| {
                        block.get("type").and_then(Value::as_str) == Some("tool_use")
                            && block.get("name").and_then(Value::as_str) == Some("Reply")
                    })
                })
                .unwrap_or(false)
    })
}

/// 子代理「没调用 Reply」的兜底提醒文案（对齐 `AgentTool.buildReminderContent`）：
/// 措辞随重试次数递进，不催促、不威胁。
fn sub_agent_reminder(retry: usize, creator_session_id: &str) -> String {
    let mut lines = vec![
        "<Reminder>".to_string(),
        "You have completed your processing but have not yet sent a reply using the Reply tool."
            .to_string(),
        String::new(),
        "You need to generate a tool call (a \"tool_use\" block) with the name \"Reply\" to send your results back."
            .to_string(),
    ];
    if !creator_session_id.is_empty() {
        lines.push(format!(
            "When calling the Reply tool, set targetSessionId to \"{creator_session_id}\" to ensure the reply reaches the correct session."
        ));
    }
    lines.push(String::new());
    lines.push(
        match retry {
            1 => "No `Reply` tool_use detected in parent, did you generate `reply` tool call?",
            2 => "Make sure the tool_use block is in your response, NOT as plain text.",
            _ => "You only generated text, which means the parent cannot see it. The system requires you to use a specific format to invoke tools for proper processing. Please try using the correct tool call format without any JSON markers.",
        }
        .to_string(),
    );
    lines.push("</Reminder>".to_string());
    lines.join("\n")
}

impl Core {
    /// 跨工作区传输钩子（specs/028 FR-002，注入 `ToolContext`）：
    /// 发 `CoreRequest.crossWorkspaceTransferRequested` 给宿主并阻塞等待。
    ///
    /// 等待期间按 `llm::CANCEL_POLL_SLICE_MS` 切片轮询会话取消标记（FR-007）：
    /// 命中即取消 pending 并提前返回——宿主在 abort 中转时已先行取消传输，
    /// 迟到的应答由 pending 表丢弃，不会留下悬挂等待。
    pub fn transfer_hook(self: &Arc<Self>) -> tools::TransferHook {
        let core = Arc::clone(self);
        Arc::new(
            move |request: tools::TransferRequest,
                  cancel: &std::sync::atomic::AtomicBool|
                  -> Result<tools::TransferSummary, String> {
                let payload = json!({
                    "type": "crossWorkspaceTransferRequested",
                    "sessionId": request.session_id,
                    "sourcePath": request.source_path,
                    "targetPath": request.target_path,
                    "sourceTarget": request.source_target,
                    "destTarget": request.dest_target,
                    // specs/056 FR-001：本对话工作区那一端是否按叠加视图取放（Core 判、
                    // 宿主只消费）；两个相对路径是该端在视图里的寻址依据
                    "originInView": request.origin_in_view,
                    "sourceRelative": request.source_relative,
                    "targetRelative": request.target_relative,
                });
                let Some(result) = core.cancellable_request(payload, cancel) else {
                    return Err(
                        "cross-workspace transfer request failed: host did not respond".to_string(),
                    );
                };
                if let Some(error) = result.get("error").and_then(Value::as_str) {
                    return Err(error.to_string());
                }
                Ok(tools::TransferSummary {
                    files: result.get("files").and_then(Value::as_u64).unwrap_or(0),
                    bytes: result.get("bytes").and_then(Value::as_u64).unwrap_or(0),
                    skipped_symlinks: result
                        .get("skippedSymlinks")
                        .and_then(Value::as_u64)
                        .unwrap_or(0),
                    source_workspace_id: result
                        .get("sourceWorkspaceId")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    dest_workspace_id: result
                        .get("destWorkspaceId")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    // 文件清单的事实源是宿主搬运结果（specs/042 FR-001）；缺字段即空清单
                    paths: result
                        .get("paths")
                        .and_then(Value::as_array)
                        .map(|items| {
                            items
                                .iter()
                                .filter_map(Value::as_str)
                                .map(str::to_string)
                                .collect()
                        })
                        .unwrap_or_default(),
                })
            },
        )
    }

    /// 跨工作区命令执行钩子（specs/068 FR-002 / FR-004，specs/069 FR-001 / FR-002 / FR-003）：
    /// 发 `CoreRequest.crossWorkspaceRemoteBashRequested` 给宿主并在前台等待；等待期间轮询
    /// 会话取消标记、手工转后台标记、前台死线与通知驱动的自动转后台信号。
    ///
    /// 任一转后台信号先到时，把仍在等待的 receiver 交给后台线程继续等目标应答，任务登记
    /// 进 `bash_task` 统一后台任务表；后台线程收到应答后写输出文件、发完成 / 失败通知。
    pub fn remote_bash_hook(self: &Arc<Self>) -> tools::RemoteBashHook {
        let core = Arc::clone(self);
        Arc::new(
            move |request: tools::RemoteBashRequest,
                  control: tools::RemoteBashControl|
                  -> Result<tools::RemoteBashOutcome, String> {
                let interrupted = || {
                    tools::RemoteBashOutcome::Completed(tools::RemoteBashResult {
                        output: "(无输出)\nCommand was interrupted".to_string(),
                        exit_code: 130,
                        canceled: true,
                    })
                };
                let flag_set = |flag: &Option<Arc<std::sync::atomic::AtomicBool>>| {
                    flag.as_ref()
                        .map(|flag| flag.load(Ordering::Relaxed))
                        .unwrap_or(false)
                };
                if flag_set(&control.cancel) {
                    return Ok(interrupted());
                }
                let payload = json!({
                    "type": "crossWorkspaceRemoteBashRequested",
                    "sessionId": request.session_id.clone(),
                    "executionId": request.execution_id.clone(),
                    "targetWorkspaceId": request.target_workspace_id.clone(),
                    "command": request.command.clone(),
                    "cwd": request.cwd.clone(),
                    "detach": request.detach,
                });
                let Some((request_id, receiver)) = core.start_request(payload) else {
                    return Err(
                        "cross-workspace remote bash request failed: host did not respond"
                            .to_string(),
                    );
                };

                // 与 Bash 前台一致的通知驱动判据：任一同会话后台任务完成 / 子代理 Reply 投递。
                let bg_completed = Arc::new(std::sync::atomic::AtomicBool::new(false));
                let session_completed = Arc::new(std::sync::atomic::AtomicBool::new(false));
                let bg_subscription = crate::bash_task::on_task_completed({
                    let any = Arc::clone(&bg_completed);
                    let mine = Arc::clone(&session_completed);
                    let session_id = request.session_id.clone();
                    Arc::new(move |finished: &crate::bash_task::FinishedTask| {
                        any.store(true, Ordering::Relaxed);
                        if finished.session_id == session_id {
                            mine.store(true, Ordering::Relaxed);
                        }
                    })
                });
                let reply_subscription = crate::subagent::on_reply_delivered({
                    let mine = Arc::clone(&session_completed);
                    let session_id = request.session_id.clone();
                    Arc::new(move |target: &str, _from: &str, _message: &str| {
                        if target == session_id {
                            mine.store(true, Ordering::Relaxed);
                        }
                    })
                });
                let _listeners = RemoteBashListenerGuard {
                    bg_subscription,
                    reply_subscription,
                };

                let started = std::time::Instant::now();
                let deadline = if request.timeout_ms == 0 {
                    None
                } else {
                    started.checked_add(std::time::Duration::from_millis(request.timeout_ms))
                };
                let is_sleep = crate::tools::contains_sleep_command(&request.command);

                loop {
                    match receiver.recv_timeout(std::time::Duration::from_millis(
                        crate::llm::CANCEL_POLL_SLICE_MS,
                    )) {
                        Ok(value) => return parse_remote_bash_response(&value),
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                            return Err(
                                "cross-workspace remote bash request failed: host did not respond"
                                    .to_string(),
                            );
                        }
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                    }

                    if flag_set(&control.cancel) {
                        core.cancel_pending_request(request_id);
                        core.emit(json!({
                            "type": "crossWorkspaceRemoteBashCancelRequested",
                            "sessionId": request.session_id,
                            "targetWorkspaceId": request.target_workspace_id,
                            "executionId": request.execution_id,
                        }));
                        return Ok(interrupted());
                    }

                    let manual_requested = flag_set(&control.manual_background);
                    let deadline_passed = deadline
                        .map(|deadline| std::time::Instant::now() >= deadline)
                        .unwrap_or(false);
                    let notify_triggered = crate::tools::should_auto_background(
                        is_sleep,
                        &session_completed,
                        &bg_completed,
                        started,
                    );
                    if !(manual_requested || deadline_passed || notify_triggered) {
                        continue;
                    }

                    let task_id = crate::bash_task::generate_auto_task_id();
                    let target = request.target_workspace_id.clone();
                    let execution_id = request.execution_id.clone();
                    let session_id = request.session_id.clone();
                    let weak_core = Arc::downgrade(&core);
                    let on_kill = {
                        let session_id = session_id.clone();
                        let target = target.clone();
                        let execution_id = execution_id.clone();
                        Arc::new(move || {
                            let Some(core) = weak_core.upgrade() else {
                                return;
                            };
                            core.emit(json!({
                                "type": "crossWorkspaceRemoteBashCancelRequested",
                                "sessionId": session_id,
                                "targetWorkspaceId": target,
                                "executionId": execution_id,
                            }));
                        })
                    };
                    let output_path = match crate::bash_task::register_remote_task(
                        &task_id,
                        &request.description,
                        &request.command,
                        &request.session_id,
                        &target,
                        on_kill,
                        Some(core.background_hooks()),
                    ) {
                        Ok(path) => path,
                        Err(error) => {
                            // 转换失败：取消目标进程树，返回错误，不残留后台事实。
                            core.cancel_pending_request(request_id);
                            core.emit(json!({
                                "type": "crossWorkspaceRemoteBashCancelRequested",
                                "sessionId": request.session_id,
                                "targetWorkspaceId": request.target_workspace_id,
                                "executionId": request.execution_id,
                            }));
                            return Err(format!(
                                "RemoteBash background conversion failed: {error}"
                            ));
                        }
                    };
                    let hooks = core.background_hooks();
                    let worker_task_id = task_id.clone();
                    std::thread::spawn(move || match receiver.recv() {
                        Ok(value) => {
                            if let Some(error) = value.get("error").and_then(Value::as_str) {
                                crate::bash_task::finish_remote_task(
                                    &worker_task_id,
                                    -1,
                                    "",
                                    Some(error),
                                    Some(&hooks),
                                );
                            } else {
                                let output = value
                                    .get("output")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_string();
                                let raw_exit_code =
                                    value.get("exitCode").and_then(Value::as_i64).unwrap_or(-1)
                                        as i32;
                                let canceled = value
                                    .get("canceled")
                                    .and_then(Value::as_bool)
                                    .unwrap_or(false);
                                let exit_code = if canceled { 130 } else { raw_exit_code };
                                crate::bash_task::finish_remote_task(
                                    &worker_task_id,
                                    exit_code,
                                    &output,
                                    None,
                                    Some(&hooks),
                                );
                            }
                        }
                        Err(_) => {
                            crate::bash_task::finish_remote_task(
                                &worker_task_id,
                                -1,
                                "",
                                Some("target workspace connection lost"),
                                Some(&hooks),
                            );
                        }
                    });
                    return Ok(tools::RemoteBashOutcome::Backgrounded(
                        tools::RemoteBashBackground {
                            task_id,
                            elapsed_ms: started.elapsed().as_millis() as u64,
                            output_path: output_path.to_string_lossy().to_string(),
                            target_workspace_id: target,
                            manual: manual_requested,
                        },
                    ));
                }
            },
        )
    }

    /// 子代理工具钩子（注入 `ToolContext`）。
    ///
    /// `spawn_queued` 对应 `AgentTool.call` 的建会话 + 起后台查询（按 `target` 分流
    /// 本机 / 跨工作区）；`deliver` 对应 `ReplyTool.call` 的
    /// `targetEngine.submitMessage(message, 'agent', subAgentId)`。
    pub fn subagent_hooks(self: &Arc<Self>) -> tools::SubAgentHooks {
        let deliver_core = Arc::clone(self);
        let spawn_queued_core = Arc::clone(self);
        tools::SubAgentHooks {
            spawn_queued: Arc::new(move |request, cancel| {
                spawn_queued_core.spawn_sub_agent_queued(request, cancel)
            }),
            deliver: Arc::new(
                move |target: &str, content: &str, from: &str| -> Result<(), String> {
                    deliver_core.deliver_agent_reply(target, content, from)
                },
            ),
        }
    }

    /// 槽位感知的子代理派发（`Agent` 工具入口）：并发槽位已满时改为**排队派生**，
    /// 工具调用立即返回，主对话不被排队等待阻塞。
    ///
    /// - 有空位：当场创建（`Created`）；创建失败在此归还槽位（原 spawn 失败路径）。
    /// - 已满：请求进 FIFO 队列（`Queued`），槽位空出时后台创建；后台创建失败
    ///   同样归还槽位，并向创建者会话发一条带外 message——轮次此时可能已结束，
    ///   这是排队派生下失败唯一的回报通道（静默吞掉违反架构原则 1）。
    /// - 调用时取消标记已置位：不创建、不排队（`Canceled`）。
    pub fn spawn_sub_agent_queued(
        self: &Arc<Self>,
        request: tools::SubAgentRequest,
        cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> Result<tools::SubAgentDispatch, String> {
        let core = Arc::clone(self);
        let deferred_request = request.clone();
        let decision = crate::subagent::request_slot_or_defer(
            &request.creator_session_id,
            cancel,
            move || {
                let creator = deferred_request.creator_session_id.clone();
                let spawned = match &deferred_request.target {
                    Some(_) => core.spawn_remote_agent(deferred_request.clone()),
                    None => core.create_sub_agent(deferred_request.clone()),
                };
                if let Err(error) = spawned {
                    crate::subagent::release_slot(&creator);
                    core.emit(json!({
                        "type": "message",
                        "sessionId": creator,
                        "data": {
                            "role": "user",
                            "content": format!("⚠ Agent queued spawn failed: {error}"),
                            "origin": "bash",
                        },
                    }));
                }
            },
        );
        Ok(match decision {
            crate::subagent::SlotDecision::Acquired => {
                let creator = request.creator_session_id.clone();
                let spawned = match &request.target {
                    Some(_) => self.spawn_remote_agent(request),
                    None => self.create_sub_agent(request),
                };
                match spawned {
                    Ok(sub_session_id) => tools::SubAgentDispatch::Created(sub_session_id),
                    Err(error) => {
                        crate::subagent::release_slot(&creator);
                        return Err(error);
                    }
                }
            }
            crate::subagent::SlotDecision::Queued => tools::SubAgentDispatch::Queued,
            crate::subagent::SlotDecision::Canceled => tools::SubAgentDispatch::Canceled,
        })
    }

    /// 跨工作区派发子代理（specs/023 FR-002）：经宿主在目标工作区建会话。
    ///
    /// 阻塞等宿主应答：失败（目标未打开 / 歧义 / 目标 Core 不可达）直接返回工具错误，
    /// 不创建任何会话。成功后把子会话登记进本地注册表，使 `subAgentRunning`、
    /// `abort_session_scope` 与槽位释放覆盖它。
    pub fn spawn_remote_agent(
        self: &Arc<Self>,
        request: tools::SubAgentRequest,
    ) -> Result<String, String> {
        let Some(target) = request.target.clone() else {
            return Err("target is required for a cross-workspace agent".to_string());
        };
        // specs/024 FR-004：发起方会话的**生效设置**随派发请求携带——子对话继承
        // 发起方，不再取目标工作区默认值。生效值与查询路径同一口径：model / provider 经
        // `config::resolve_provider` 解析为具体值，thinking / webSearch 取会话级
        // 覆盖、缺省回落全局默认，MCP 启用名单取 `read_enabled_mcps` 的会话生效名单
        // （契约成员必选，目标侧不再回落默认值，specs/025 FR-005）。
        let origin_session = self.session(&request.creator_session_id);
        let (agent_mode, model, provider, thinking_effort, web_search, mcp_servers) = {
            let state = origin_session.lock().unwrap();
            let provider_config =
                config::resolve_provider(state.provider.as_deref(), state.model.as_deref())?;
            let provider_key = state
                .provider
                .clone()
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| {
                    crate::settings::settings_snapshot()
                        .map(|snapshot| snapshot.llm.active_provider)
                        .unwrap_or_default()
                });
            (
                state.agent_mode.clone(),
                provider_config.model,
                provider_key,
                state
                    .thinking_effort
                    .clone()
                    .unwrap_or_else(config::default_thinking_effort),
                state.web_search.unwrap_or_else(config::default_web_search),
                crate::mcp_config::read_enabled_mcps(Some(&request.creator_session_id)),
            )
        };
        let payload = json!({
            "type": "crossWorkspaceAgentRequested",
            "sessionId": request.creator_session_id.clone(),
            "targetWorkspaceId": target,
            "role": request.role.clone(),
            "prompt": request.prompt.clone(),
            "description": request.description.clone(),
            "agentMode": agent_mode,
            "thinkingEffort": thinking_effort,
            "model": model,
            "provider": provider,
            "webSearch": web_search,
            "mcpServers": mcp_servers,
        });
        let Some(result) = self.plain_request(HostRenderRequest::new(payload)) else {
            return Err("cross-workspace agent request failed: host did not respond".to_string());
        };
        if result.get("local").and_then(Value::as_bool) == Some(true) {
            // target 就是当前工作区：按缺省策略建本机子代理（specs/023 FR-002）
            return self.create_sub_agent(request);
        }
        if let Some(error) = result.get("error").and_then(Value::as_str) {
            return Err(error.to_string());
        }
        let Some(sub_session_id) = result.get("sessionId").and_then(Value::as_str) else {
            return Err("cross-workspace agent response is missing sessionId".to_string());
        };
        crate::subagent::register(sub_session_id, &request.creator_session_id);
        crate::subagent::register_remote(
            sub_session_id,
            &request.creator_session_id,
            &target,
            Some(&request.description),
        );
        self.emit_runtime();
        Ok(sub_session_id.to_string())
    }

    /// 创建子代理会话并启动它的消费循环（对齐 `AgentTool.call` 的 1–4 步）。
    ///
    /// 返回子会话 id；调用方立刻把结果交回 LLM，子代理在后台跑。
    pub fn create_sub_agent(
        self: &Arc<Self>,
        request: tools::SubAgentRequest,
    ) -> Result<String, String> {
        let creator = request.creator_session_id.clone();
        let project = self.project_of(&creator)?;
        let sub_session_id = crate::subagent::generate_sub_session_id();
        config::set_session_workspace(&sub_session_id, Some(project.clone()));
        // specs/032：子代理会话同为锁持有者（与父会话同 Core，重入放行）
        if let Err(error) = crate::session_lock::acquire_for_core(self, &sub_session_id, &project) {
            return Err(error.to_string());
        }

        // 继承创建者的会话级配置：agent mode（`inheritAgentMode`：完整继承父会话的
        // manual / risk / auto，子代理只是主对话的执行延伸，权限策略必须与主对话一致，
        // 否则会出现「主对话 manual 逐条确认、子代理却自动放行非危险操作」这类越权行为；
        // 父会话未记录时 `session()` 已按 settings 的 `defaultAgentMode` 兜底）、
        // model / provider、thinking effort、联网搜索。
        let (agent_mode, model, provider, thinking_effort, web_search) = {
            let state = self.session(&creator);
            let state = state.lock().unwrap();
            (
                state.agent_mode.clone(),
                state.model.clone(),
                state.provider.clone(),
                state.thinking_effort.clone(),
                state.web_search.clone(),
            )
        };
        // specs/020 FR-003：会话级配置的继承按角色区分——Master 维持继承创建者；
        // 非 Master 角色（见 `tools::sub_agent_role_tools`）一律固定：联网搜索恒关、
        // MCP 恒空（工具清单在 `run_query_loop` 按白名单过滤）。固定值在创建时一次确定，
        // 生命周期内不受迟到的会话级覆盖事件影响。
        let role_tools = crate::tools::sub_agent_role_tools(&request.role);
        let web_search = if role_tools.is_some() {
            Some(false)
        } else {
            web_search
        };
        // 落盘值取「会话生效值」：内存里的 `None`（创建者未显式设置）在查询路径上按配置
        // 默认值生效（`run_turn` 的会话级覆盖只在有值时才盖掉 provider 配置），落盘的
        // `context.*` 因此也写那份默认值——否则重开子会话时按默认值补齐会得到另一个数。
        let persisted_web_search = web_search.unwrap_or_else(config::default_web_search);
        let persisted_thinking_effort = thinking_effort
            .clone()
            .unwrap_or_else(config::default_thinking_effort);
        // 文件存储归属（specs/058 FR-001）：本地子代理继承发起对话此刻的归属。取值走
        // `session_storage` 这唯一读点（内存态优先、`meta.json` 次之），因此父对话是本次
        // 新建勾的 Overlay、还是重启后从落盘恢复的 Overlay，得到的是同一个答案。
        // 角色不参与判定：Explorer 只是工具白名单更窄，读的仍是同一份叠加视图。
        let storage = self.session_storage(&creator);

        let sub_state = self.session(&sub_session_id);
        {
            let mut state = sub_state.lock().unwrap();
            state.project = Some(project.clone());
            state.agent_mode = agent_mode.clone();
            state.model = model.clone();
            state.provider = provider.clone();
            state.thinking_effort = thinking_effort;
            state.web_search = web_search;
            state.storage = storage;
            state.parent_session_id = Some(creator.clone());
            // 归属根事实与树事实同时写定（specs/025 FR-002）：默认 `creator` 是 user，
            // 漏写会让运行时快照把子代理当成用户会话，完成提醒 / 未读绿灯的抑制失效
            // （`specs/defects/local-subagent-creator-user-in-runtime-snapshot`）。取值与
            // `history::create_sub_agent_metadata` 落盘的一致：本地创建 workspaceId 为 null。
            // 不靠 `ensure_loaded` 补——那要等用户打开对话，期间快照一直报 user。
            state.creator = SessionCreator::Agent {
                workspace_id: None,
                session_id: creator.clone(),
            };
            state.sub_agent_role = Some(request.role.clone());
            state.sub_agent_description = Some(request.description.clone());
            // 子代理 system prompt = 主对话同款提示词（同一处组装；非 Master 角色
            // 固定 normal）+ 开头 `## Communication` 段。
            state.system_prompt_prefix = Some(prompt::sub_agent_communication_section(&creator));
            // 子代理创建即进入 running：登记后立刻由 `run_sub_agent` 消费，没有 idle 阶段。
            // 必须在下面的 `emit_runtime()` **之前**置位，否则首次出现在快照里是 idle，
            // 流水灯 / 托盘 / abort 按钮要等第一轮结束才看到「子代理在跑」
            // （`specs/defects/subagent-start-missing-runtime-emit.md`）。
            state.running = true;
        }

        // 预建 meta.json：parentSessionId / role / model 必须落盘，
        // 否则对话树关联不上、点进子会话也拿不到「返回主对话」。
        // 失败必须传播（铁律 1，不静默降级）：静默吞掉会让子会话在对话树里失踪，
        // 且没有任何错误可查。
        history::create_sub_agent_metadata(
            &sub_session_id,
            &project,
            &request.description,
            &creator,
            &request.role,
            model.as_deref(),
            provider.as_deref(),
            storage,
        )
        .map_err(|error| format!("create sub agent metadata: {error}"))?;
        // 同步把继承来的会话级设置落进子会话 meta.json 的 context：
        // 重启后重新打开子会话，UI 仍显示继承自主对话的配置，而不是按配置默认值补齐
        // （specs/defects/subagent-thinking-effort-not-inherited）。各键的取值就是上面
        // 写进 `SessionState` 的那份（同一处来源）：非 Master 角色的 webSearch 是固定值
        // （联网恒关，specs/020 FR-003），落盘照写固定值，与内存一致。写入失败按创建
        // 失败上报（铁律 1，不静默降级）——否则子会话会带着一套与主对话不一致的配置
        // 存活，且没有任何错误可查。
        history::update_context(
            &sub_session_id,
            &project,
            &[
                json!({ "key": "agentMode", "value": agent_mode }),
                json!({
                    "key": "thinkingMode",
                    "value": persisted_thinking_effort,
                }),
                json!({ "key": "webSearch", "value": persisted_web_search }),
            ],
        )
        .map_err(|error| format!("create sub agent context: {error}"))?;

        crate::subagent::register(&sub_session_id, &creator);
        self.emit_runtime();
        // 尽早刷新一次对话列表；子代理收尾时还会再刷一次兜底
        self.emit(json!({ "type": "conversationListChanged" }));

        let core = Arc::clone(self);
        let worker_session = sub_session_id.clone();
        let worker_creator = creator.clone();
        let task = request.prompt.clone();
        std::thread::spawn(move || {
            run_sub_agent(core, worker_session, worker_creator, task);
        });

        Ok(sub_session_id)
    }

    /// 在目标工作区创建跨工作区子代理会话并立即开始执行（specs/023 FR-003）。
    ///
    /// 由宿主经 `UiEvent.remoteSubAgentStarted` 下发到目标工作区 Core。会话级配置
    /// 全量继承发起方（specs/025 FR-005：agentMode / thinking / 模型 provider 成对 /
    /// 联网 / MCP 名单，无例外项）；角色仅决定工具白名单（`run_query_loop` 过滤）。
    pub fn start_remote_sub_agent(self: &Arc<Self>, event: &Value) -> Result<(), String> {
        let field = |key: &str| -> String {
            event
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        };
        let session_id = field("sessionId");
        let workspace_path = field("workspacePath");
        let role = field("role");
        let prompt = field("prompt");
        let description = field("description");
        let origin_workspace_id = field("originWorkspaceId");
        let origin_session_id = field("originSessionId");
        // specs/024 FR-004：继承的会话级设置（发起方 Core 解析出的生效值）。契约成员
        // 必选，缺失按接线错误拒绝；`model` 允许空串（provider 未配置默认模型时合法，
        // 见 `config::resolve_provider`），`mcpServers` 允许空名单。
        for key in ["agentMode", "thinkingEffort", "model", "provider"] {
            if event.get(key).and_then(Value::as_str).is_none() {
                return Err("remoteSubAgentStarted is missing required fields".to_string());
            }
        }
        let Some(mcp_servers) = event
            .get("mcpServers")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str().map(str::to_string))
                    .collect::<Vec<String>>()
            })
        else {
            return Err("remoteSubAgentStarted is missing required fields".to_string());
        };
        let Some(web_search) = event.get("webSearch").and_then(Value::as_bool) else {
            return Err("remoteSubAgentStarted is missing required fields".to_string());
        };
        let agent_mode = field("agentMode");
        let thinking_effort = field("thinkingEffort");
        let model = field("model");
        let provider = field("provider");
        if session_id.is_empty() || workspace_path.is_empty() || origin_session_id.is_empty() {
            return Err("remoteSubAgentStarted is missing required fields".to_string());
        }
        if !tools::SUB_AGENT_ROLES.contains(&role.as_str()) {
            return Err(format!("remoteSubAgentStarted has an unknown role: {role}"));
        }
        config::set_session_workspace(&session_id, Some(workspace_path.clone()));

        let state = self.session(&session_id);
        {
            let mut state = state.lock().unwrap();
            state.project = Some(workspace_path.clone());
            // 会话级配置全量继承发起方（specs/025 FR-005）：载荷携带的就是发起方 Core
            // 解析出的生效值，目标侧不回落默认值、也不按角色裁剪（角色仅决定工具
            // 白名单，`run_query_loop` 过滤）。
            state.agent_mode = agent_mode.clone();
            state.model = Some(model.clone());
            state.provider = Some(provider.clone());
            state.thinking_effort = Some(thinking_effort.clone());
            state.web_search = Some(web_search);
            // 跨工作区对话是顶层普通会话：不写 parent_session_id（specs/025 FR-001），
            // 归属由 creator 承载（specs/025 FR-002）
            state.creator = SessionCreator::Agent {
                workspace_id: Some(origin_workspace_id.clone()),
                session_id: origin_session_id.clone(),
            };
            // 文件存储归属恒 `workspace`（specs/058 FR-001）：发起方的叠加视图是发起方
            // Core 私有命名空间里的事实，不跨工作区传递。派生字段与落盘一致——
            // `create_remote_sub_agent_metadata` 写的是同一个值。
            state.storage = WorkViewStorage::Workspace;
            state.sub_agent_role = Some(role.clone());
            state.sub_agent_description = Some(description.clone());
            // SystemPrompt 由目标 Core 按固定模板组装（specs/025 FR-006）：身份取
            // 派发载荷的 origin 字段（宿主填充，不经模型工具入参），内容含创建方
            // 工作区身份 + 会话 id 与 `Reply` 回传要求
            state.system_prompt_prefix = Some(prompt::remote_sub_agent_system_prompt(
                &origin_workspace_id,
                &origin_session_id,
            ));
            // Transfer 详细形态的对端（specs/028 FR-006）：Tool Details 段随会话
            // 类型切换为详细形态，逐字点名发起方身份
            state.transfer_counterpart = Some(origin_workspace_id.clone());
            state.running = true;
        }

        history::create_remote_sub_agent_metadata(
            &session_id,
            &workspace_path,
            &description,
            &role,
            &origin_workspace_id,
            &origin_session_id,
            Some(&model),
            Some(&provider),
        )?;
        // 继承的会话级设置落进 meta.json 的 context（与 agentMode 的持久化动机相同）：
        // 重启后重新打开子会话，UI 仍显示继承自容器的配置
        self.persist_context(
            &session_id,
            json!({ "key": "agentMode", "value": agent_mode }),
        );
        self.persist_context(
            &session_id,
            json!({ "key": "thinkingMode", "value": thinking_effort }),
        );
        self.persist_context(
            &session_id,
            json!({ "key": "webSearch", "value": web_search }),
        );
        // MCP 启用名单全量继承发起方（specs/025 FR-005）。写成子会话的启用覆盖，
        // 名单里目标 Core 无同名定义的 server 不建立连接（定义是机器本地资源）。
        crate::mcp_config::write_session_enabled(&session_id, &mcp_servers);

        crate::subagent::register(&session_id, &origin_session_id);
        crate::subagent::mark_remote_origin(&session_id, &origin_session_id);
        self.emit_runtime();
        self.emit(json!({ "type": "conversationListChanged" }));

        let core = Arc::clone(self);
        let worker_session = session_id.clone();
        let worker_origin = origin_session_id.clone();
        std::thread::spawn(move || {
            run_sub_agent(core, worker_session, worker_origin, prompt);
        });
        Ok(())
    }

    /// 该会话的跨工作区来源（普通会话为 `None`）
    /// 跨工作区子代理的 Reply 到达发起方会话（specs/023 FR-003）：按普通 agent 消息入队。
    ///
    /// 写入鉴权（specs/063 FR-002）：落点会话是**跨工作区子代理会话**（creator 为 agent
    /// 形态且带工作区身份）时，只受理 `fromSessionId` 等于 `creator.sessionId` 的投递
    /// ——即只有登记时的创建者会话可以往远程会话塞消息。本地回投（落点 creator 为
    /// User）与本地子代理回父（creator 的 workspaceId 为 null）都不触发新校验，
    /// 既有路径零改动。
    pub fn on_agent_reply_received(
        self: &Arc<Self>,
        session_id: &str,
        from_session_id: &str,
        content: &str,
    ) {
        if let Some(state) = self.session_if_exists(session_id) {
            let creator_matches = {
                let guard = state.lock().unwrap();
                match &guard.creator {
                    SessionCreator::Agent {
                        workspace_id: Some(_),
                        session_id: creator_session,
                    } => creator_session == from_session_id,
                    _ => true,
                }
            };
            if !creator_matches {
                self.log(&format!(
                    "cross-workspace append message rejected ({session_id}): \
                     {from_session_id} is not the registered creator"
                ));
                return;
            }
        }
        if let Err(error) = self.deliver_agent_reply(session_id, content, from_session_id) {
            self.log(&format!(
                "cross-workspace reply delivery failed ({session_id}): {error}"
            ));
        }
    }

    /// 跨工作区子代理结束（specs/023 FR-010）：注销远程登记、释放并发槽位、刷新运行时。
    pub fn on_cross_workspace_agent_completed(
        self: &Arc<Self>,
        origin_session_id: &str,
        sub_session_id: &str,
    ) {
        crate::subagent::unregister_remote(sub_session_id);
        crate::subagent::unregister(sub_session_id);
        crate::subagent::release_slot_if_held(origin_session_id);
        self.emit_runtime();
    }

    /// 登记一个由 SpinLoop 起的子代理（`from_session_id`）。
    ///
    /// 登记后它的 Reply 始终按 spin 语义处理（见 [`Self::deliver_agent_reply`]）：
    /// 只落 silent 上下文并交给 SpinLoop 判定，Spin 结束后到达的迟到 Reply 也不会
    /// 进入父对话的消费队列。`spin_host.rs` 在 `run_sub_agent` 拿到子会话 id 后调用。
    pub fn register_spin_sub_agent(&self, parent_session_id: &str, sub_session_id: &str) {
        if let Some(state) = self.session_if_exists(parent_session_id) {
            state
                .lock()
                .unwrap()
                .spin_sub_agents
                .insert(sub_session_id.to_string());
        }
    }

    /// 把子代理的回复投递给目标会话（对齐 `ReplyTool.call` 的 `submitMessage` 分支）。
    ///
    /// spin 语义（docs/features/user-message-pipeline.md 第 3.3 节）：
    /// - 父会话处于 spin，或来源子代理由 SpinLoop 创建时，Reply 只落 silent 上下文并
    ///   经 `emit_reply_delivered` 交给 SpinLoop 做验收判定，绝不进入 `agent_messages`；
    /// - 同一来源子代理只响应一次，重复 / 迟到的 Reply 直接忽略；
    /// - 迟到 Reply 即使到达时 SpinLoop 已结束，也按 spin 语义处理，
    ///   避免父对话被它拉起一轮 LLM。
    pub fn deliver_agent_reply(
        self: &Arc<Self>,
        target_session_id: &str,
        content: &str,
        from_session_id: &str,
    ) -> Result<(), String> {
        // Reply 一经调用即对用户输入关闭（docs/features/user-message-pipeline.md
        // FR-008）：投递去向不限（本地创建方 / 跨工作区回投 / spin 验收），投递
        // 成败也不影响——驱动循环据 `sub_agent_has_reply` 收尾，对话都已进入收尾。
        // 排队中的用户消息由 `take_queued_batch` 丢弃，新消息被 `on_user_message`
        // 守卫拒收。仅子代理会话置位：工具清单含 Reply，普通会话调用 Reply 不得
        // 关闭其自身输入。
        if let Some(from_state) = self.session_if_exists(from_session_id) {
            let mut from_state = from_state.lock().unwrap();
            if from_state.is_sub_agent_session() {
                from_state.sub_agent_reply_called = true;
            }
        }
        let Some(state) = self.session_if_exists(target_session_id) else {
            // specs/023 FR-003：跨工作区子代理的 Reply 目标是发起方会话——它在另一个
            // Core 里。目标等于本会话 creator 指向的会话时交给宿主回投，不当作
            // 「会话不存在」（specs/025 FR-002：归属读 creator）。
            //
            // 只认 `workspaceId` 有值的 agent 形态：本地子代理的 creator 也指向父会话
            // （`workspaceId` 为 `null`），但父会话与本会话同在一个 Core——目标取不到即
            // 父会话真的已关闭 / 删除，不是「在另一个工作区」。放行会发出的回投事件经
            // 宿主原样回灌本 Core（`agentReplyReceived` 的 sessionId 即该父会话），
            // 再次落回本分支，形成自激事件环。
            let remote_creator_target = self.session_if_exists(from_session_id).and_then(|state| {
                let guard = state.lock().unwrap();
                match &guard.creator {
                    SessionCreator::Agent {
                        workspace_id: Some(_),
                        session_id,
                    } => Some(session_id.clone()),
                    _ => None,
                }
            });
            if remote_creator_target.as_deref() == Some(target_session_id) {
                self.emit(json!({
                    "type": "crossWorkspaceAgentReplyRequested",
                    "sessionId": target_session_id,
                    "fromSessionId": from_session_id,
                    "content": content,
                }));
                return Ok(());
            }
            // 反向不成立时区分两种「取不到目标」：目标若是已登记的跨工作区子代理，
            // 它的运行时在目标工作区的 Core 里——追加消息经宿主 link 表路由到目标
            // Connection（specs/063 FR-001），投递语义与本地子代理一致；登记在册即
            // 可投递，不再报「本机无法直接投递」。
            if crate::subagent::remote_workspace_of(target_session_id).is_some() {
                self.emit(json!({
                    "type": "crossWorkspaceAgentAppendMessageRequested",
                    "sessionId": target_session_id,
                    "content": content,
                }));
                return Ok(());
            }
            return Err(format!("目标会话 {target_session_id} 不存在"));
        };

        // 在同一把锁里判定语义并占位「首条 Reply」：并发的重复 Reply 只有一个能通过。
        let spin_reply = {
            let mut guard = state.lock().unwrap();
            let from_spin = from_session_id != target_session_id
                && (guard.work_mode == WorkMode::Spin
                    || guard.spin_sub_agents.contains(from_session_id));
            if from_spin {
                if !guard.spin_replied.insert(from_session_id.to_string()) {
                    return Ok(());
                }
                true
            } else if guard.spin_replied.contains(from_session_id) {
                // 曾在 spin 语义下消费过该来源：后续 Reply 一律忽略
                return Ok(());
            } else {
                false
            }
        };

        if spin_reply {
            persist_spin_reply(self, target_session_id, &state, content, from_session_id);
            // 供前台 `sleep` 命令监听：等待期间收到子代理 Reply 时立刻转入后台。
            // 必须先于静默中止：监听器（SpinLoop / sleep 检测）要先拿到 Reply。
            crate::subagent::emit_reply_delivered(target_session_id, from_session_id, content);
            // 子代理首次 Reply 后立即
            // 静默中止其自身引擎——否则它会拿到 Reply 的 tool_result 后再跑一轮
            // LLM（多余 token，还可能重复 Reply）。
            if from_session_id != target_session_id {
                self.request_silent_abort(from_session_id);
            }
        } else {
            // 目标会话已被中止（用户 abort 之后的收尾窗口）：迟到 / 取消回报只落
            // 上下文与消息流，不拉起新一轮——`enqueue_agent_message` 会复位 `cancel`
            // 并置 `running`，那等于让中止被一条消息复活
            // （`docs/features/abort-button.md` FR-002）。
            let canceled = state.lock().unwrap().cancel.load(Ordering::Relaxed);
            if canceled {
                persist_auto_message(
                    self,
                    target_session_id,
                    &state,
                    &AgentMessage {
                        content: content.to_string(),
                        origin: "agent".to_string(),
                        from_session_id: from_session_id.to_string(),
                    },
                );
            } else {
                self.enqueue_agent_message(target_session_id, content, "agent", from_session_id);
            }
            // 供前台 `sleep` 命令监听：等待期间收到子代理 Reply 时立刻转入后台
            crate::subagent::emit_reply_delivered(target_session_id, from_session_id, content);
        }
        Ok(())
    }
}
