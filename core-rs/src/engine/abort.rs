//! 会话中止：abort 两阶段、递归中止子代理、取消回报与排队消息撤回。
//!
//! 由 `src/engine.rs` 声明为子模块；父模块与兄弟模块的条目经 `use super::…` 引入。

use std::collections::HashSet;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use serde_json::json;

use crate::bash_task;

use super::*;

impl Core {
    /// `UiEvent.abortRequested`：abort 按钮点击（`docs/features/abort-button.md` FR-002）。
    ///
    /// 按该会话的运行时事实决定中止范围——
    /// - spin 模式：父会话没有 query engine，abort 只中止运行中的子代理（递归含其后台
    ///   任务与下层子代理），并置 `cancel` 让 SpinLoop 在下一个检查点退出；spin 是
    ///   单向模式，循环停下后会话仍保持 spin（完全空闲时点击为空操作）；
    /// - 前台有工作（`running` / `compacting`）→ 只中止前台查询（置 `cancel`），
    ///   后台 Bash 任务与子代理保持运行，等待用户再次点击；
    /// - 前台空闲但仍有后台 Bash 任务或子代理 → 中止它们（含递归子代理）。
    ///
    /// 阶段判定读与 `sessionRuntimeChanged` 同一批事实，与 UI 按钮三态同源。
    /// 中止范围内被取消的子代理向创建者回报「已被取消」
    /// （`docs/features/abort-button.md` FR-002）。
    pub fn on_abort(self: &Arc<Self>, session_id: &str) {
        // spin 子对话不支持 abort（`docs/features/abort-button.md` FR-002）：它的生命周期
        // 由 SpinLoop 拥有，单独中止只会触发 SpinLoop 的无 `Reply` 重试、再起一个新子对话，
        // 等效 abort 失效——要停它只能 abort 整个 spin（中止范围递归含它）。UI 的置灰判据
        // 读对话列表元数据（可能短暂过期），这里按 core 自己的登记事实兜底 no-op。
        if let Some(creator) = crate::subagent::creator_of(session_id) {
            let creator_is_spin = self
                .session_if_exists(&creator)
                .map(|state| state.lock().unwrap().work_mode == WorkMode::Spin)
                .unwrap_or(false);
            if creator_is_spin {
                self.log(&format!(
                    "abort for {session_id} dropped: creator {creator} is in spin mode"
                ));
                return;
            }
        }
        if let Some(state) = self.session_if_exists(session_id) {
            let work_mode = state.lock().unwrap().work_mode;
            if work_mode == WorkMode::Spin {
                // spin 单向：无论循环在跑还是已结束都不退出 spin 模式。
                if !self.is_session_idle(session_id) {
                    // 运行中的 spin：没有 query engine 可中止，范围只含子代理与后台任务。
                    // 父会话的 `cancel` 由 `abort_session_scope` 一并置位，SpinLoop 据此
                    // 在下一个检查点停下；`work_mode` 保持 Spin。
                    let mut canceled = Vec::new();
                    self.abort_session_scope(session_id, &mut HashSet::new(), &mut canceled);
                    self.report_canceled_sub_agents(&canceled);
                }
                return;
            }
        }
        // 会话已登记且完全空闲：无事可做（按钮此时为灰色，这里只兜住渲染到点击之间的竞态）。
        if self.session_if_exists(session_id).is_some() && self.is_session_idle(session_id) {
            return;
        }
        let foreground_busy = self.foreground_busy(session_id);
        if foreground_busy {
            // 同 `abort_session_scope`：先采样「中止前是否已收尾」，再置 cancel。
            let finished_before = self
                .session_if_exists(session_id)
                .map(|state| {
                    let guard = state.lock().unwrap();
                    guard.sub_agent_reply_called || guard.sub_agent_driver_done
                })
                .unwrap_or(true);
            self.abort_foreground(session_id);
            // 前台查询期间也可能有在途 userChoice（工具批里弹着确认框 / 提问）：中止要
            // 一并打断，否则等待方会挂到超时上限才收敛（specs/050 FR-001 / AC-4）。
            self.abort_pending_user_choice(session_id);
            // 本会话自己若是子代理（在它的对话视图里点了 abort），前台停了就不会再有
            // Reply：向创建者回报取消。普通会话由 `notify_creator_of_cancel` 自行
            // no-op；本会话的子代理只停前台、继续跑，不回报。
            if !finished_before {
                self.notify_creator_of_cancel(session_id);
            }
        } else {
            let mut canceled = Vec::new();
            self.abort_session_scope(session_id, &mut HashSet::new(), &mut canceled);
            self.report_canceled_sub_agents(&canceled);
        }
    }

    /// 只中止前台查询（abort 第一阶段）：置 `cancel`，让消费循环清空队列并退出。
    /// 不动后台 Bash 任务与子代理（对齐 `QueryEngine.interruptForeground`）。
    fn abort_foreground(&self, session_id: &str) {
        if let Some(state) = self.session_if_exists(session_id) {
            let state = state.lock().unwrap();
            state.cancel.store(true, Ordering::Relaxed);
            // 中止让暂停标记失效：被中止的那轮查询不会再走到工具批收尾的暂停
            // 出口，残留标记否则会在下一轮查询的工具批后错误地暂停循环。
            state.pause_loop.clear();
        }
    }

    /// 子代理被用户取消后向创建者回报（`docs/features/abort-button.md` FR-002）。
    ///
    /// 创建者据此知道「不必再等这个子代理」——`Agent` 的结果文案与系统提示词都承诺
    /// 「子代理会自己回报」，取消因此也走同一条投递通道。幂等：同一子代理只回报一次
    /// （`cancel_notice_sent`）；已 `Reply` 过或驱动已收尾的子代理不再回报，它们有
    /// 各自的结束路径。
    fn notify_creator_of_cancel(self: &Arc<Self>, sub_session_id: &str) {
        let Some(state) = self.session_if_exists(sub_session_id) else {
            return;
        };
        let (creator, content) = {
            let mut guard = state.lock().unwrap();
            // `sub_agent_driver_done` 不在这里判：调用方在**置 cancel 之前**采样过
            // 「中止前是否已收尾」，之后驱动线程会因 cancel 立刻收尾，此刻再读它只会
            // 把「正是被这次 abort 中止的」误判成「早就结束了」。
            if guard.silent_abort
                || guard.sub_agent_reply_called
                || guard.cancel_notice_sent
                || !guard.is_sub_agent_session()
            {
                return;
            }
            guard.cancel_notice_sent = true;
            let content =
                sub_agent_cancel_notice(sub_session_id, guard.sub_agent_description.as_deref());
            (guard.creator.clone(), content)
        };
        let creator_session_id = match &creator {
            SessionCreator::Agent { session_id, .. } => session_id.clone(),
            SessionCreator::User => return,
        };
        // 运行子代理的 Core 与创建者不在同一个进程时，只能经宿主回投
        // （`docs/features/cross-workspace-agent.md` FR-003 的既有通道，零新增事件）。
        if matches!(
            &creator,
            SessionCreator::Agent {
                workspace_id: Some(_),
                ..
            }
        ) {
            self.emit(json!({
                "type": "crossWorkspaceAgentReplyRequested",
                "sessionId": creator_session_id,
                "fromSessionId": sub_session_id,
                "content": content,
            }));
            return;
        }
        let Some(creator_state) = self.session_if_exists(&creator_session_id) else {
            self.log(&format!(
                "cancel notice for {sub_session_id} dropped: creator {creator_session_id} is not open"
            ));
            return;
        };
        let (creator_canceled, creator_spin) = {
            let guard = creator_state.lock().unwrap();
            (
                guard.cancel.load(Ordering::Relaxed),
                guard.work_mode == WorkMode::Spin,
            )
        };
        // spin 期间父对话由 SpinLoop 程序驱动、不收自动消息
        // （docs/features/user-message-pipeline.md 第 3.3 节）。
        if creator_spin {
            self.log(&format!(
                "cancel notice for {sub_session_id} dropped: creator {creator_session_id} is in spin mode"
            ));
            return;
        }
        let item = AgentMessage {
            content,
            origin: "agent".to_string(),
            from_session_id: sub_session_id.to_string(),
        };
        if creator_canceled {
            // 创建者自己也在这次中止范围内（整棵树被中止）：回报只落上下文与消息流。
            // 入队会拉起新一轮并把刚置位的 `cancel` 复位——中止不许被自身的回报复活。
            persist_auto_message(self, &creator_session_id, &creator_state, &item);
        } else {
            self.enqueue_agent_message(
                &creator_session_id,
                &item.content,
                &item.origin,
                &item.from_session_id,
            );
        }
        // 与 `Reply` 同口径：创建者前台若有 `sleep` 在等这个子代理，立刻转后台，
        // 不再白等到超时（`tools.rs` 里 `sleep` 的 `on_reply_delivered` 监听）。
        crate::subagent::emit_reply_delivered(
            &creator_session_id,
            &item.from_session_id,
            &item.content,
        );
    }

    /// `UiEvent.bashBackgroundRequested`：用户把某台**正在前台运行**的 Bash 命令
    /// 转入后台（Bash 卡片「转后台」按钮）。
    ///
    /// 只触发转换（`tools::request_manual_background` 按 tool_use_id 查注册表）；
    /// 暂停标记由 `auto_background_command(manual = true)` 的成功路径回写
    /// `SessionState.pause_loop`。没有匹配的前台执行时幂等忽略。
    pub fn on_bash_background_requested(&self, _session_id: &str, tool_use_id: &str) {
        if !crate::tools::request_manual_background(tool_use_id) {
            self.log(&format!(
                "bashBackgroundRequested: no foreground bash running for tool_use {tool_use_id}; ignored"
            ));
        }
    }

    /// `UiEvent.queuedMessageDiscarded`：webview 排队项的「编辑 / 删除」撤回排队消息
    /// 。
    ///
    /// 按 uuid 配对：引擎队列里没有该 uuid 的待消费消息（已被消费、被更新的排队
    /// 消息替换，或本来就不存在）时不动，也不置 `cancel`——撤回排队项不打断正在
    /// 运行的查询。
    pub fn on_queued_message_discarded(&self, session_id: &str, uuid: &str) {
        let Some(state) = self.session_if_exists(session_id) else {
            return;
        };
        let mut state = state.lock().unwrap();
        let matches = state
            .pending_user_message
            .as_ref()
            .and_then(|queued| queued.message.get("uuid").and_then(Value::as_str))
            .map(|pending| pending == uuid)
            .unwrap_or(false);
        if matches {
            // 消息与它自带的处置一起丢弃：注入跟着消息走，不存在残留到下一批的路径
            // （docs/features/user-message-pipeline.md FR-002）。
            state.pending_user_message = None;
        }
    }

    /// 中止会话及其递归子代理的运行中工作（abort 第二阶段 / 会话关闭）。
    ///
    /// 前台查询、后台 Bash 任务、
    /// 子代理三条路径都走，幂等。被取消的本地子代理 id 追加进 `canceled`，由调用方
    /// 决定是否向创建者回报「已被取消」（`User abort` 回报，会话关闭 / 删除 /
    /// 静默中止不回报——`docs/features/abort-button.md` FR-002）。
    pub(super) fn abort_session_scope(
        &self,
        session_id: &str,
        visited: &mut HashSet<String>,
        canceled: &mut Vec<String>,
    ) {
        if session_id.is_empty() || !visited.insert(session_id.to_string()) {
            return;
        }
        // 「中止前是否已收尾」必须在置 cancel **之前**采样：置位之后驱动线程会立刻
        // 收尾并写 `sub_agent_driver_done`，那一刻再读就分不清「早就结束」与「被这次
        // abort 中止」。已 Reply / 已收尾的子代理有各自的结束路径，不再回报取消。
        let finished_before = self
            .session_if_exists(session_id)
            .map(|state| {
                let guard = state.lock().unwrap();
                guard.sub_agent_reply_called || guard.sub_agent_driver_done
            })
            .unwrap_or(true);
        self.abort_foreground(session_id);
        self.abort_background_tasks(session_id);
        // 在途的 userChoice 要主动打断（specs/050 FR-001）：移除 pending 条目并 drop 它的
        // sender，等待方阻塞在 `recv_timeout` 上会立刻返回 `Disconnected`，不需要轮询。
        // `waiting_request` 随后按 `session_canceled` 判定原因并补发作废宣告。
        self.abort_pending_user_choice(session_id);
        // 先递归子代理、后收集本会话：回报顺序与中止顺序一致（子代理逐层向自己的
        // 创建者回报，最内层先发）
        let children = crate::subagent::list_for_creator(session_id);
        for child in children {
            // specs/023 FR-006：跨工作区子代理的运行时在目标工作区，本地没有它的会话
            // 状态；发中止事件由宿主转发，不递归本地（递归只会 no-op）。取消回报由
            // 目标工作区 Core 在收到该中止后自行回投（同一 `crossWorkspaceAgentReplyRequested`
            // 通道），发起方无需代发。
            if crate::subagent::is_remote(&child) {
                self.emit(json!({
                    "type": "crossWorkspaceAgentAbortRequested",
                    "sessionId": child,
                }));
                continue;
            }
            self.abort_session_scope(&child, visited, canceled);
        }
        // 被中止的会话本身若是子代理，它也要向创建者回报取消（在子代理全部处理完之后，
        // 保证回报顺序与中止顺序一致）
        if !finished_before && crate::subagent::creator_of(session_id).is_some() {
            canceled.push(session_id.to_string());
        }
    }

    /// 用户中止后逐个回报被取消的子代理（`docs/features/abort-button.md` FR-002）。
    ///
    /// 回报在递归中止全部完成后统一做：投递要读创建者会话状态，与中止的写锁分开，
    /// 避免「持子会话锁去锁创建者」的锁序。
    fn report_canceled_sub_agents(self: &Arc<Self>, canceled: &[String]) {
        for sub_session_id in canceled {
            self.notify_creator_of_cancel(sub_session_id);
        }
    }

    /// 静默中止一个会话：复用 [`Self::abort_session_scope`]
    /// 的完整中止逻辑（前台查询、后台 Bash 任务、递归子代理），但先标记
    /// `silent_abort`，让查询循环收尾时不再向 UI 回显 `*User Interrupted*`。
    ///
    /// 使用场景：spin 模式下子代理首次 Reply 后立即停止自身，避免其继续消耗
    /// token、产生多余消息；主循环仍会正常读取该 Reply 并推进后续节点。
    /// 会话已被中止（用户 abort）时不动——回显语义交给原中止路径
    /// 。
    pub(super) fn request_silent_abort(&self, session_id: &str) {
        let Some(state) = self.session_if_exists(session_id) else {
            return;
        };
        {
            let mut state = state.lock().unwrap();
            if state.cancel.load(Ordering::Relaxed) {
                return;
            }
            state.silent_abort = true;
        }
        // 静默中止是业务主动结束（子代理首次 Reply 后停自身），不是用户取消：
        // 不向创建者回报取消。
        self.abort_session_scope(session_id, &mut HashSet::new(), &mut Vec::new());
    }

    /// 中止某会话所有运行中的后台 Bash 任务，并同步 `background` 事实。
    ///
    /// 被中止任务的记录会先从注册表移除，等待线程收尾时查不到记录，
    /// 因此不会再给 LLM 发完成通知（对齐 `abortBackgroundTasksForSession`）。
    pub fn abort_background_tasks(&self, session_id: &str) {
        if bash_task::abort_tasks_for_session(session_id) > 0 {
            self.sync_session_background(session_id);
        }
    }
}
