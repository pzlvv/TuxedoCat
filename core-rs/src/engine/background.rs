//! 后台任务：Bash 完成通知、自动消息入队、周期性提醒与 background 事实同步。
//!
//! 由 `src/engine.rs` 声明为子模块；父模块与兄弟模块的条目经 `use super::…` 引入。

use std::collections::HashSet;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use crate::{bash_task, util};

use super::*;

impl Core {
    /// 后台 Bash 任务的引擎钩子（注入 `ToolContext`）。
    ///
    /// - `notify`：任务完成 → 注入一条 `origin='bash'` 的自动消息并唤醒消费循环
    ///   （对齐 `LocalShellTask.notifyEngine` → `enqueueAgentMessage(..., 'bash')`）；
    /// - `sync_background`：任务增减 → 重算 `background`（对齐 `syncBackgroundState`）。
    pub fn background_hooks(self: &Arc<Self>) -> bash_task::Hooks {
        let notify_core = Arc::clone(self);
        let sync_core = Arc::clone(self);
        bash_task::Hooks {
            notify: Arc::new(move |session_id: &str, content: &str| {
                notify_core.enqueue_bash_notification(session_id, content);
            }),
            sync_background: Arc::new(move |session_id: &str| {
                sync_core.sync_session_background(session_id);
            }),
        }
    }

    /// 注入一条后台 Bash 完成通知（`QueryEngine.enqueueAgentMessage(content, _, 'bash')`）。
    pub fn enqueue_bash_notification(self: &Arc<Self>, session_id: &str, content: &str) {
        self.enqueue_agent_message(session_id, content, "bash", "");
    }

    /// 注入一条自动消息（`QueryEngine.enqueueAgentMessage`）。
    ///
    /// 消费循环空闲时立刻起一个（`queryBegin` → 消息进上下文 → LLM 回应 → `queryEnd`）；
    /// 正在跑时只入队，由当前循环在轮次边界取用。
    ///
    /// 压缩中只入队（`compacting`）：压缩会整体替换消息数组，此刻起消费循环会把通知
    /// 落盘进即将被整文件重写丢掉的旧数组。收尾由 `resume_after_compact` 统一唤醒，
    /// 与 `on_user_message` / `deliver_background_reminder` 同一口径
    /// （`docs/features/compaction.md` FR-006）。
    pub fn enqueue_agent_message(
        self: &Arc<Self>,
        session_id: &str,
        content: &str,
        origin: &str,
        from_session_id: &str,
    ) {
        // 会话已关闭 / 被删除：丢弃消息。
        let Some(state) = self.session_if_exists(session_id) else {
            return;
        };
        let should_start = {
            let mut state = state.lock().unwrap();
            // spin 期间父对话完全由 SpinLoop 程序驱动，不跑 LLM 消费循环：
            // 后台通知 / 普通自动消息不得入队，否则 Spin 结束后会被消费循环当成
            // 下一轮 LLM 的输入（docs/features/user-message-pipeline.md 第 3.3 节）。
            if state.work_mode == WorkMode::Spin {
                return;
            }
            // 已收尾子代理（Reply 已调用 / 驱动已退出）不再受理自动消息：后台完成通知 /
            // 追加消息会把「对话已结束」的会话重新拉起；跨工作区时发起方已按结束事件注销
            // 远程登记，主对话会停在 idle
            // （specs/defects/finished-subagent-revived-by-background-notice.md）。
            if state.is_finished_sub_agent() {
                drop(state);
                self.log(&format!(
                    "agentMessage to a finished sub-agent; dropped (session={session_id})"
                ));
                return;
            }
            state.agent_messages.push(AgentMessage {
                content: content.to_string(),
                origin: origin.to_string(),
                from_session_id: from_session_id.to_string(),
            });
            if state.running || state.compacting {
                false
            } else {
                state.running = true;
                state.cancel.store(false, Ordering::Relaxed);
                state.silent_abort = false;
                true
            }
        };
        self.emit_runtime();
        if should_start {
            let core = Arc::clone(self);
            let worker_session = session_id.to_string();
            std::thread::spawn(move || {
                run_consumer(core, worker_session);
            });
        }
    }

    /// 启动后台任务的周期性提醒调度线程（进程级，只调一次）。
    ///
    /// 线程每秒推进一次所有会话的提醒时钟（`tick_background_reminders`）；持 `Weak`
    /// 引用，`Core` 释放后线程自行退出。
    pub fn start_background_reminder_scheduler(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        std::thread::spawn(move || loop {
            std::thread::sleep(Duration::from_millis(
                bash_task::BACKGROUND_REMINDER_TICK_MS,
            ));
            let Some(core) = weak.upgrade() else {
                break;
            };
            core.tick_background_reminders(util::now_millis());
        });
    }

    /// 推进一次所有会话的后台任务提醒时钟。
    ///
    /// 时钟只在会话空闲（`running` / `compacting` 均为假，即 abort 按钮为黄）时前进；
    /// 到点则投递一条 reminder（会启动消费循环让 LLM 立即看到）。
    pub fn tick_background_reminders(self: &Arc<Self>, now_ms: u64) {
        let session_ids: Vec<String> = self.session_order.lock().unwrap().clone();
        for session_id in session_ids {
            let Some(state) = self.session_if_exists(&session_id) else {
                continue;
            };
            // 先取运行中任务快照，再锁会话状态：避免与 `handle_finish`
            // （先锁任务表、后经钩子锁会话状态）形成锁序倒置。
            let running = bash_task::running_tasks_for_session(&session_id);
            if running.is_empty() {
                let mut guard = state.lock().unwrap();
                guard.reminder_entries.clear();
                continue;
            }
            let mut due: Vec<(String, usize)> = Vec::new();
            {
                let mut guard = state.lock().unwrap();
                let awake = !guard.running && !guard.compacting;
                let running_ids: HashSet<&str> =
                    running.iter().map(|task| task.task_id.as_str()).collect();
                guard
                    .reminder_entries
                    .retain(|task_id, _| running_ids.contains(task_id.as_str()));
                for task in &running {
                    let entry = guard
                        .reminder_entries
                        .entry(task.task_id.clone())
                        .or_insert_with(|| ReminderEntry {
                            clock: bash_task::ReminderClock::default(),
                            last_tick_ms: now_ms,
                            last_accessed_ms: task.start_time,
                            fallback_reminded: false,
                        });
                    let delta = now_ms.saturating_sub(entry.last_tick_ms);
                    entry.last_tick_ms = now_ms;
                    if !awake || delta == 0 {
                        continue;
                    }
                    let fired = bash_task::advance_reminder_clock(&mut entry.clock, delta);
                    if let Some(round) = fired.last().copied() {
                        // 投递即一次「访问」：它拉起的那轮查询结束时，
                        // 兜底门槛不会再为同一任务触发。
                        entry.last_accessed_ms = now_ms;
                        due.push((task.task_id.clone(), round));
                    }
                }
            }

            for (task_id, round) in due {
                let Some(task) = running.iter().find(|task| task.task_id == task_id) else {
                    continue;
                };
                let elapsed_ms = now_ms.saturating_sub(task.start_time);
                let content = if let Some(target) = &task.target_workspace_id {
                    bash_task::build_remote_background_reminder_text(
                        &task.task_id,
                        &task.description,
                        &task.command,
                        target,
                        elapsed_ms,
                        &bash_task::background_reminder_interval_label(round + 1),
                    )
                } else {
                    bash_task::build_background_reminder_text(
                        &task.task_id,
                        &task.description,
                        &task.command,
                        elapsed_ms,
                        &bash_task::read_output_tail(
                            &session_id,
                            &task.task_id,
                            bash_task::BACKGROUND_REMINDER_OUTPUT_CHARS,
                        ),
                        &bash_task::background_reminder_interval_label(round + 1),
                        &bash_task::background_reminder_kill_command(task.pid),
                    )
                };
                self.deliver_background_reminder(&session_id, &content);
            }
        }
    }

    /// 投递一条后台任务的周期性提醒：写进 `pending_reminder` 并唤醒消费循环。
    ///
    /// 提醒是 silent 的 user 消息（LLM 可见、UI 不可见）。压缩期间只丢弃：
    /// 调度线程下一轮会再发一次。
    pub fn deliver_background_reminder(self: &Arc<Self>, session_id: &str, content: &str) {
        let Some(state) = self.session_if_exists(session_id) else {
            return;
        };
        let should_start = {
            let mut guard = state.lock().unwrap();
            if guard.cancel.load(Ordering::Relaxed) {
                return;
            }
            // 压缩会整体替换消息数组，此时注入会被覆盖；交给下一轮调度。
            if guard.compacting {
                return;
            }
            // 已收尾子代理不再被周期提醒拉起（与 `enqueue_agent_message` 同一守卫，
            // specs/defects/finished-subagent-revived-by-background-notice.md）。
            if guard.is_finished_sub_agent() {
                drop(guard);
                self.log(&format!(
                    "backgroundReminder to a finished sub-agent; dropped (session={session_id})"
                ));
                return;
            }
            // 同一 tick 可能有多个任务同时到点：追加而不是覆盖，否则先到点的会被顶掉。
            guard.pending_reminder = Some(match guard.pending_reminder.take() {
                Some(existing) => format!("{existing}\n\n{content}"),
                None => content.to_string(),
            });
            // 这一轮由 reminder 拉起（或 reminder 已并入当前这轮）：收尾不再补兜底提醒。
            guard.reminder_driven_run = true;
            if guard.running {
                false
            } else {
                guard.running = true;
                guard.cancel.store(false, Ordering::Relaxed);
                guard.silent_abort = false;
                true
            }
        };
        self.emit_runtime();
        if should_start {
            let core = Arc::clone(self);
            let worker_session = session_id.to_string();
            std::thread::spawn(move || {
                run_consumer(core, worker_session);
            });
        }
    }

    /// 重算并同步会话的 `background` 事实（`markSessionBackground`）。
    pub fn sync_session_background(&self, session_id: &str) {
        let Some(state) = self.session_if_exists(session_id) else {
            return;
        };
        let background = bash_task::running_count_for_session(session_id) > 0;
        {
            let mut state = state.lock().unwrap();
            if state.background == background {
                return;
            }
            state.background = background;
        }
        self.emit_runtime();
    }
}
