//! 用户输入与轮次入口：用户消息入队、重试、直连工具执行与手动压缩。
//!
//! 由 `src/engine.rs` 声明为子模块；父模块与兄弟模块的条目经 `use super::…` 引入。

use std::sync::atomic::Ordering;
use std::sync::Arc;

use serde_json::{json, Value};

use crate::{compact, config, util};

use super::*;

/// 压缩保留的最近消息条数（对齐 `compactConversation` 的 `maxMessagesToKeep = 30`）
const COMPACT_MAX_MESSAGES_TO_KEEP: usize = 30;

impl Core {
    pub fn submit_tool_use(
        self: &Arc<Self>,
        session_id: &str,
        tool_name: &str,
        input: &Value,
    ) -> Result<(), String> {
        let state = self.session(session_id);
        // 已请求中止时不再执行
        if state.lock().unwrap().cancel.load(Ordering::Relaxed) {
            return Ok(());
        }
        let project = self.project_of(session_id)?;

        let tool_use_id = util::unique_id("tooluse");
        let assistant_message = json!({
            "type": "assistant",
            "message": {
                "role": "assistant",
                "content": [{
                    "type": "tool_use",
                    "id": tool_use_id,
                    "name": tool_name,
                    "input": input,
                }],
            },
            "uuid": format!("assistant_{}", util::now_millis()),
            "timestamp": util::now_millis(),
        });
        let tool_call_uuid =
            persist_message(self, session_id, &project, &state, &assistant_message)?;
        // 每条落盘消息各发一次 `conversationListChanged`（对齐 `Conversation.appendMessage`）
        announce_message_appended(self, session_id, &project, false);

        // 授权前先发一次 `toolCall`（UI 上架 running 卡片）。
        // `messageUuid` 让卡片的节点身份与 JSONL 行对齐（specs/039 FR-001：右键回退靠它定位）
        self.emit(json!({
            "type": "toolCall",
            "sessionId": session_id,
            "toolUseId": tool_use_id,
            "toolName": tool_name,
            "messageUuid": tool_call_uuid,
        }));
        let agent_mode = state.lock().unwrap().agent_mode.clone();
        // 权限判定要回答「目标文件在这个会话里是否存在 / 内容是什么」——隔离会话里
        // 那份事实在挂载命名空间里，与工具 IO 同一个读取点
        // （`specs/defects/overlay-edit-and-card-links-read-real-disk.md`）。
        let files = self.ensure_work_view(session_id);
        match self.resolve_permission(
            session_id,
            &tool_use_id,
            tool_name,
            input,
            &agent_mode,
            &project,
            &files,
        ) {
            PermissionOutcome::Allowed { .. } => {
                // 执行前再发一次 `toolCall`（卡片转「执行中」）
                self.emit(json!({
                    "type": "toolCall",
                    "sessionId": session_id,
                    "toolUseId": tool_use_id,
                    "toolName": tool_name,
                    "messageUuid": tool_call_uuid,
                }));
            }
            PermissionOutcome::Denied { message, .. } => {
                // 拒绝分支：卡片置 error，补一条 error tool_result，不执行工具
                self.emit(json!({
                    "type": "toolResult",
                    "sessionId": session_id,
                    "toolUseId": tool_use_id,
                    "toolName": tool_name,
                    "output": message,
                    "status": "error",
                }));
                let result_message = json!({
                    "type": "user",
                    "message": { "role": "user", "content": [{
                        "type": "tool_result",
                        "tool_use_id": tool_use_id,
                        "content": message,
                        "exit_code": -1,
                        "is_canceled": false,
                    }] },
                    "uuid": util::unique_id("tool_result"),
                    "timestamp": util::now_millis(),
                });
                persist_message(self, session_id, &project, &state, &result_message)?;
                emit_highlight_languages(self, &result_message);
                announce_message_appended(self, session_id, &project, false);
                return Ok(());
            }
        }

        let outcome = execute_tool(
            self,
            session_id,
            &project,
            &state,
            &tool_use_id,
            tool_name,
            input,
        );
        let block = emit_tool_outcome(
            self,
            session_id,
            &project,
            &tool_use_id,
            tool_name,
            &outcome,
        );
        let result_message = json!({
            "type": "user",
            "message": { "role": "user", "content": [block] },
            "uuid": util::unique_id("tool_result"),
            "timestamp": util::now_millis(),
        });
        persist_message(self, session_id, &project, &state, &result_message)?;
        emit_highlight_languages(self, &result_message);
        announce_message_appended(self, session_id, &project, false);
        Ok(())
    }

    /// `UiEvent.userMessageSubmitted`：消息进队列，必要时拉起消费循环
    pub fn on_user_message(self: &Arc<Self>, payload: &Value) {
        let Some(session_id) = payload.get("sessionId").and_then(Value::as_str) else {
            self.log("userMessageSubmitted without sessionId; dropped");
            return;
        };
        let session_id = session_id.to_string();

        // 快照兜底：Core 重启后会话工作目录表（内存态）丢失，宿主随消息带的活动
        // 工作目录据此恢复登记。仅在该会话**尚未登记**时生效——正规登记入口是
        // `sessionWorkspaceAssigned`（一份事实一个写入点），不在这里覆盖既有登记
        // （活动目录未必是该会话归属的目录）。
        if config::session_workspace(&session_id).is_none() {
            if let Some(project) = payload.get("workspacePath").and_then(Value::as_str) {
                let project = config::normalize_workspace(project);
                config::set_session_workspace(&session_id, Some(project.clone()));
                let state = self.session(&session_id);
                let mut state = state.lock().unwrap();
                if state.project.is_none() {
                    state.project = Some(project);
                }
            }
        }

        // 先把磁盘上的历史 / 会话配置载入内存，再应用随消息携带的会话覆盖。
        // 顺序：先按 meta.json 恢复引擎，
        // 之后才把 payload 的 agentMode / thinkingMode / webSearch /
        // model 应用到引擎——否则 payload 覆盖会被 meta.json 的旧值反向覆盖。
        let _ = self.ensure_loaded(&session_id);

        // 归属在**第一条消息**这一刻生效（specs/045 FR-001，specs/051 FR-003）。
        //
        // webview 的勾选只是本地意图，不上行；归属随本事件带来，这里才是唯一写入点。
        // `set_session_storage` 自己拒绝「已有消息落盘」的改动，因此重复投递同一条
        // 消息（如失败重发）不会把归属改回去。
        //
        // 能力不可用时拒绝 `isolated`（FR-010：不把永久失败的归属写进 meta.json）。
        if let Some(storage) = payload.get("storage").and_then(Value::as_str) {
            if storage == "isolated" {
                let capabilities = crate::work_view::capabilities();
                if capabilities.isolated_work_view {
                    self.set_session_storage(&session_id, WorkViewStorage::Isolated);
                } else {
                    // 不静默改成 workspace：宿主闸门已经保证能力可用才会放行，
                    // 走到这里说明接线不一致——回推事实并丢弃这条消息。
                    self.log(&format!(
                        "userMessageSubmitted with isolated storage but view unavailable: {}",
                        capabilities.reason
                    ));
                }
            }
        }

        // spin 期间父对话完全由 SpinLoop 程序控制，禁止用户输入：UI 已禁用输入框，
        // 这里在 Core 侧兜底，丢弃任何到达的 `userMessageSubmitted`——不入队、不拉起
        // 消费循环，避免 Spin 结束后把这条消息当成下一轮 LLM 输入
        // （docs/features/user-message-pipeline.md 第 3.3 节）。
        {
            let state = self.session(&session_id);
            if state.lock().unwrap().work_mode == WorkMode::Spin {
                self.log("userMessageSubmitted while spin; dropped");
                return;
            }
        }

        // 子代理会话（本地子代理 / 跨工作区对话，UI 按已结束禁用输入）在 Reply 已
        // 调用或驱动已收尾后不再受理用户消息：对话已结束，直接丢弃——不入队、不
        // 拉起消费循环，避免已收尾的子代理被用户消息拉起新一轮
        // （docs/features/user-message-pipeline.md 第 3.3 节）。驱动未收尾时照常
        // 入队（运行中可补充输入，忙时走排队语义）。
        {
            let state = self.session(&session_id);
            let state = state.lock().unwrap();
            if state.is_sub_agent_session()
                && (state.sub_agent_reply_called || state.sub_agent_driver_done)
            {
                drop(state);
                self.log("userMessageSubmitted to a finished sub-agent; dropped");
                return;
            }
        }

        // 随消息携带的会话覆盖：
        // agentMode / thinkingMode / webSearch / model 由宿主按会话解析后带上。
        let mut model_changed: Option<(String, String)> = None;
        {
            let state = self.session(&session_id);
            let mut state = state.lock().unwrap();
            if let Some(mode) = payload.get("agentMode").and_then(Value::as_str) {
                state.agent_mode = mode.to_string();
            }
            if let Some(mode) = payload.get("thinkingMode").and_then(Value::as_str) {
                state.thinking_effort = Some(mode.to_string());
            }
            // webSearch 只由消息负载承担**新会话种子**职责：会话已确立（配置事件
            // 写入、meta.json 恢复值、settings 默认种子都算）时负载不得覆盖——
            // webview 本地值一旦与 core 发散，每条消息都会把勾选拉回旧值
            // （specs/defects/websearch-recheck-clobbered-by-payload，架构原则 4）。
            if state.web_search.is_none() {
                if let Some(enabled) = payload.get("webSearch").and_then(Value::as_bool) {
                    state.web_search = Some(enabled);
                }
            }
            if let Some(model_ref) = payload.get("model") {
                let model = model_ref
                    .get("model")
                    .and_then(Value::as_str)
                    .map(|s| s.to_string());
                let provider = model_ref
                    .get("provider")
                    .and_then(Value::as_str)
                    .map(|s| s.to_string());
                if state.model != model || state.provider != provider {
                    state.model = model.clone();
                    state.provider = provider.clone();
                    if let (Some(model), Some(provider)) = (model, provider) {
                        model_changed = Some((model, provider));
                    }
                }
            }
        }
        if let Some((model, provider)) = model_changed {
            self.persist_context(&session_id, json!({ "key": "model", "value": model }));
            self.persist_context(&session_id, json!({ "key": "provider", "value": provider }));
        }

        let state = self.session(&session_id);
        let message = build_user_message(payload);
        // 处置在入队时按消息内容算一次，随消息走（`QueuedUserMessage`）：此后无论从
        // 轮次边界还是查询中途 flush 出队，效果都相同
        // （docs/features/user-message-pipeline.md FR-002）。技能盘点要读目录，放在
        // 锁外算；内置命令只查内存注册表。
        let builtin = builtin_invocation(&message);
        let injection = match self.project_of(&session_id) {
            Ok(cwd) => classify_injection(&message_text(&message), &cwd),
            // 工作目录解析不出时没有技能清单可查；`@` reminder 不依赖目录，照算。
            Err(_) => classify_injection(&message_text(&message), ""),
        };
        let queued = QueuedUserMessage {
            message,
            builtin,
            injection,
        };
        let should_start = {
            let mut state = state.lock().unwrap();
            // **替换**排队中的旧消息
            state.pending_user_message = Some(queued);
            if state.running || state.compacting {
                // 压缩期间只入队不启动消费循环：
                // 压缩会整体替换消息数组，与运行中的查询并发会互相踩踏）
                false
            } else if state.is_sub_agent_session() {
                // 子代理会话的消费循环由 `run_sub_agent` 驱动持有：Reminder 轮次之间
                // `running` 短暂为假的窗口也不在这里另起裸消费循环，否则会与驱动循环
                // 并发踩踏同一会话；消息留在队列里由驱动的下一轮出队。
                false
            } else {
                state.running = true;
                state.cancel.store(false, Ordering::Relaxed);
                state.silent_abort = false;
                // 手工转后台的暂停标记只对「当时那轮查询」有意义：新用户消息
                // 开启新一轮，清掉残留标记。
                state.pause_loop.clear();
                true
            }
        };
        self.emit_runtime();
        if should_start {
            let core = Arc::clone(self);
            let worker_session = session_id.clone();
            std::thread::spawn(move || {
                run_consumer(core, worker_session);
            });
        }
    }

    /// `UiEvent.queryRetryRequested`（specs/036 FR-003）：以既有上下文重跑一轮查询。
    ///
    /// 失败轮次的用户消息已落盘、已在上下文里，重试不追加、不落盘任何新消息——只
    /// 登记重试批次槽位并拉起消费循环（`QueuedBatch::Retry` → `run_turn(None)`）。
    /// 守卫与 `on_user_message` 同口径（spin / 已收尾子代理丢弃）；会话忙碌（查询 /
    /// 压缩进行中）时丢弃并记日志——幂等忽略，与 `bashBackgroundRequested` 无匹配
    /// 前台执行同口径：按钮可见时会话必为空闲（once 通知在轮次收尾才出现、任何
    /// 新节点追加即被剥除），丢弃只兜多视图与提交时序的竞态。
    pub fn on_query_retry_requested(self: &Arc<Self>, session_id: &str) {
        // spin 期间父对话由 SpinLoop 程序控制（同 `on_user_message` 的兜底）
        {
            let state = self.session(&session_id);
            if state.lock().unwrap().work_mode == WorkMode::Spin {
                self.log("queryRetryRequested while spin; dropped");
                return;
            }
        }
        // 已收尾的子代理不再受理任何新轮次（同 `on_user_message`）
        {
            let state = self.session(&session_id);
            let state = state.lock().unwrap();
            if state.is_sub_agent_session()
                && (state.sub_agent_reply_called || state.sub_agent_driver_done)
            {
                drop(state);
                self.log("queryRetryRequested to a finished sub-agent; dropped");
                return;
            }
        }

        let _ = self.ensure_loaded(&session_id);

        let state = self.session(&session_id);
        let should_start = {
            let mut state = state.lock().unwrap();
            if state.running || state.compacting {
                // 忙碌竞态兜底（见方法注释）：新轮次自会接管，重试作废
                self.log("queryRetryRequested while busy; dropped");
                false
            } else {
                state.pending_retry = true;
                // 启动字段复位与 `on_user_message` 逐字段对齐
                state.running = true;
                state.cancel.store(false, Ordering::Relaxed);
                state.silent_abort = false;
                // 手工转后台的暂停标记只对「当时那轮查询」有意义
                state.pause_loop.clear();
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

    /// 用户手动触发压缩（对齐 `Integration.requestCompact`）。
    ///
    /// - 没有可压缩的消息：什么都不做（不排队、不通知 UI、不替换消息）
    /// - 已在压缩中：忽略重复请求
    /// - 前台仍有工作（abort 红色档）：登记「待压缩」，经运行时快照的 `pendingCompact`
    ///   告知 UI，交由当前轮次结束、消费队列排空时执行
    /// - 否则（前台空闲，abort 黄色 / 灰色）：立即压缩，收尾时唤醒压缩期间入队的消息——
    ///   不等待仍在运行的后台 Bash 任务与子代理
    pub fn request_compact(self: &Arc<Self>, session_id: &str) {
        let Some(state) = self.session_if_exists(session_id) else {
            self.log("compactRequested for unknown session; dropped");
            return;
        };
        // specs/032 FR-002：手动压缩是变更入口（改写 JSONL 与压缩归档）——被其他
        // 实例持有时拒绝、数据零改动；未装载取短持有租约，压缩期间该会话对其他
        // 实例不可装载，结束即释放。Io（目录解析 / 磁盘失败）不是占用：静默返回，
        // 只有锁拒绝发占用通知（specs/defects/manual-compact-lock-guard）。
        let lease = match crate::session_lock::begin_mutation(self, session_id) {
            Ok(lease) => lease,
            Err(error) => {
                if error.is_rejection() {
                    self.emit_locked_notice(
                        session_id,
                        crate::core_text::SESSION_LOCKED_CHANGE,
                        &error.to_string(),
                    );
                }
                return;
            }
        };
        // 租约只在 `Drop` 上起作用（短持有随函数返回释放）：下面要读它保证存活到
        // 写入结束，不读则会被当成未使用。
        let _ = &lease;
        let messages = state.lock().unwrap().messages.clone();
        if !compact::has_compactable_messages(&messages, COMPACT_MAX_MESSAGES_TO_KEEP) {
            self.log("no compactable messages, ignoring compress request");
            return;
        }
        if compact::is_compacting(session_id) {
            self.log("compact already in progress, ignoring request");
            return;
        }
        // 登记先写、前台判据后读：登记是唯一同步点，消费循环的轮次边界与退出复核
        // 都靠原子的 `take_pending_compact` 接手这条登记；反过来（先判前台再登记）
        // 会与循环收尾交错，登记挂到下一条用户消息
        // （specs/defects/queued-compact-waits-for-next-round.md）。
        let already_pending = compact::is_pending_compact(session_id);
        if !already_pending {
            compact::mark_pending_compact(session_id);
        }
        if self.foreground_busy(session_id) {
            // 前台仍在工作：等当前轮次结束、队列排空时执行。排队事实经运行时快照
            // 推给 UI（`pendingCompact`），不发 once 通知。
            if !already_pending {
                self.emit_runtime();
            }
            // 复核：登记之后前台可能已经停下，且循环已过自己的取走点。此时由本线程
            // 接手，否则这条登记要等到下一条用户消息。
            if self.foreground_busy(session_id) {
                return;
            }
        }

        // 前台已停下（abort 黄色 / 灰色）：原子取走并立即压缩。取不到说明消费循环的
        // 退出复核或并发的重复请求先取到了，由那边执行，这里不重复。
        if !compact::take_pending_compact(session_id) {
            return;
        }
        if !self.apply_pending_compact(session_id, &state) {
            self.log("compact skipped (no messages to summarize)");
            return;
        }
        self.resume_after_compact(session_id);
    }

    /// 执行一条已取走的待压缩（`compact::take_pending_compact` 之后的唯一执行点）。
    ///
    /// 返回是否真的替换了消息数组：无可摘要内容 / 项目解析失败时返回 `false`，
    /// 并补发一次运行时快照让 UI 从「准备压缩」还原为用量文本（这两种情况都不会
    /// 进入压缩流程，也就不会由 `compact_conversation` 推送 `compacting` 快照）。
    pub(super) fn apply_pending_compact(
        self: &Arc<Self>,
        session_id: &str,
        state: &Arc<Mutex<SessionState>>,
    ) -> bool {
        let Ok(project) = self.project_of(session_id) else {
            self.emit_runtime();
            return false;
        };
        let applied =
            compact::compact_and_apply_messages(self, session_id, &project, state, false, None);
        if !applied {
            self.emit_runtime();
        }
        applied
    }

    /// 压缩结束后调用：压缩期间入队的消息此时才启动消费循环。
    ///
    /// 压缩过程中 `on_user_message` 只入队不启动 consumer，因此必须在压缩收尾时
    /// 显式唤醒一次，否则消息会一直卡在队列里。已在消费中时不重复启动。
    pub fn resume_after_compact(self: &Arc<Self>, session_id: &str) {
        if compact::is_compacting(session_id) {
            return;
        }
        let Some(state) = self.session_if_exists(session_id) else {
            return;
        };
        let should_start = {
            let mut state = state.lock().unwrap();
            if state.running {
                return;
            }
            let has_queued = state.pending_user_message.is_some()
                || state.pending_reminder.is_some()
                || !state.agent_messages.is_empty();
            if !has_queued {
                return;
            }
            // 子代理会话不在这里另起消费循环：驱动循环（`run_sub_agent`）收尾压缩后
            // 自己继续出队，见 `on_user_message` 的同一抑制。
            if state.is_sub_agent_session() {
                return;
            }
            state.running = true;
            state.cancel.store(false, Ordering::Relaxed);
            state.silent_abort = false;
            true
        };
        if should_start {
            let core = Arc::clone(self);
            let worker_session = session_id.to_string();
            std::thread::spawn(move || {
                run_consumer(core, worker_session);
            });
        }
    }
}
