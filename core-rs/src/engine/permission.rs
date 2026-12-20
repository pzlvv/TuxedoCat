//! 工具权限与用户选择：权限判定、宿主请求 / 应答与 userChoice 作废。
//!
//! 由 `src/engine.rs` 声明为子模块；父模块与兄弟模块的条目经 `use super::…` 引入。

use std::sync::mpsc::Receiver;
use std::time::Duration;

use serde_json::{json, Map, Value};

use crate::{bus, permission, util};

use super::*;

impl Core {
    // ==================== 权限 ====================

    /// 工具权限：按 agentMode 加工后决定放行 / 拒绝。
    ///
    /// `ask` **不等于拒绝**：它表示「需要弹确认框」，因此再发一次
    /// `CoreRequest.userChoice` 拿用户的选择。
    ///
    /// `files` 是该会话看到的文件（`WorkViewState`）：权限层要判「`Edit` 的目标文件
    /// 是否存在 / 旧内容是什么」，隔离会话里那份事实在挂载命名空间里，不能自己读盘
    /// （`specs/defects/overlay-edit-and-card-links-read-real-disk.md`）。
    pub(super) fn resolve_permission(
        &self,
        session_id: &str,
        tool_use_id: &str,
        tool_name: &str,
        input: &Value,
        agent_mode: &str,
        cwd: &str,
        files: &crate::tools::WorkViewState,
    ) -> PermissionOutcome {
        // 无论 allow / deny / ask，都先发一次
        // `toolPermissionRequested`（UI 借此上架工具卡片、在 manual 模式下打开宿主 diff）；
        // 执行 / 拒绝 / 弹框按**本地** behavior 决定，
        // 不等宿主回包——回包历来是纯回显（决策全部由 PermissionPolicy 本地算出），
        // 阻塞等它只会让孤儿（后台运行，specs/031）期间的会话冻结在权限往返上
        // （specs/defects/orphan-stalls-on-permission-roundtrip.md）。
        let (perm_result, display_args) = permission::resolve_tool_permission(
            tool_name, input, agent_mode, cwd, session_id, files,
        );
        // 权限决策留痕：allow/ask 不弹任何 UI 之外的可观测信号，宿主日志与 daemon 日志
        // 都看不到「为什么没弹确认框」；排障时这条是唯一锚点（e2e 远程 manual 权限
        // 排查即靠它定位——agent_mode 正确、behavior 却是 allow 的白名单路径）。
        util::diag_line(&format!(
            "[engine] resolve_permission: session={} tool={} agent_mode={} behavior={}",
            session_id,
            tool_name,
            agent_mode,
            perm_result
                .get("behavior")
                .and_then(Value::as_str)
                .unwrap_or("?")
        ));
        record_tool_diff_meta(session_id, cwd, tool_use_id, tool_name, &perm_result);
        self.request_tool_permission(
            session_id,
            tool_use_id,
            tool_name,
            &perm_result,
            &display_args,
            agent_mode,
        );
        match perm_result.get("behavior").and_then(Value::as_str) {
            Some("allow") => PermissionOutcome::Allowed {
                updated_input: perm_result.get("updatedInput").cloned(),
            },
            // `checkPermissions` 直接 deny（入参非法 / old_string 找不到或匹配多处）：
            // 权限层未要求终止时只结束本批工具，
            // 结果仍交回 LLM；AgentTool 的嵌套调用拒绝显式带 `shouldTerminate: true`。
            Some("deny") => PermissionOutcome::Denied {
                message: perm_result
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("Permission denied.")
                    .to_string(),
                // AgentTool 的嵌套调用拒绝带 `shouldTerminate: true`（拒绝后直接结束本轮）
                terminate: perm_result
                    .get("shouldTerminate")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            },
            // 权限结果保持 ask：由用户选择框决定
            Some("ask") => self.request_user_choice(session_id, tool_name, &perm_result),
            _ => PermissionOutcome::Denied {
                message: "Permission request failed.".to_string(),
                terminate: false,
            },
        }
    }

    /// `CoreRequest.toolPermissionRequested`：UI 上架工具卡片——**发后不等**
    ///
    /// 这段请求只承载展示同步（上架卡片、manual 下打开宿主 diff），core 不以宿主应答
    /// 为执行前置：回包历来是纯回显（`ToolHandler` 原样返回
    /// permResult，决策全部由 PermissionPolicy 本地算出），阻塞等它只会让孤儿
    /// （后台运行，specs/031）期间的会话冻结在权限往返上
    /// （specs/defects/orphan-stalls-on-permission-roundtrip.md）。
    /// 不改会话的 `waiting`：这段往返不算「等用户」（真确认框由随后的 `userChoice` 弹），
    /// 否则每次工具调用都会凭空多出一次 `running → waiting` 迁移——托盘 / 侧栏会闪一下，
    /// （`docs/core/session-runtime.md` 第 1 节）。
    pub(super) fn request_tool_permission(
        &self,
        session_id: &str,
        tool_use_id: &str,
        tool_name: &str,
        perm_result: &Value,
        display_args: &Value,
        agent_mode: &str,
    ) {
        self.notify_host(HostRenderRequest::new(json!({
            "type": "toolPermissionRequested",
            "sessionId": session_id,
            "toolUseId": tool_use_id,
            "toolName": tool_name,
            "permResult": perm_result,
            "displayArgs": display_args,
            "agentMode": agent_mode,
        })));
    }

    /// `CoreRequest.userChoice`：弹确认框，index 0 = 允许，其余 = 拒绝
    fn request_user_choice(
        &self,
        session_id: &str,
        tool_name: &str,
        perm_result: &Value,
    ) -> PermissionOutcome {
        let choices = perm_result.get("choices").cloned().unwrap_or_else(|| {
            json!([
                { "label": "允许", "description": "继续执行" },
                { "label": "拒绝", "description": "取消操作" },
            ])
        });
        let mut options = Map::new();
        // specs/026：权限确认与 AskUserQuestion 共用 userChoice 通道，用 kind 判别。
        options.insert("kind".to_string(), json!("permission"));
        options.insert("toolName".to_string(), json!(tool_name));
        options.insert(
            "message".to_string(),
            json!(perm_result
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("请确认是否执行此操作")),
        );
        options.insert("choices".to_string(), choices);
        for key in [
            "showPreview",
            "previewContent",
            "previewTitle",
            "beforeContent",
            "afterContent",
            "contextBefore",
            "contextAfter",
        ] {
            if let Some(value) = perm_result.get(key) {
                if !value.is_null() {
                    options.insert(key.to_string(), value.clone());
                }
            }
        }
        let result = match self.waiting_request(UserBlockingRequest::user_choice(
            session_id,
            Value::Object(options),
        )) {
            Ok(result) => result,
            // 回复超时：按拒绝收敛，但**不终止本轮**——模型可换一种方式继续
            // （specs/050 FR-006；与「不带原因拒绝就结束本轮」的既有口径相区分）。
            Err(UserChoiceFailure::TimedOut) => {
                return PermissionOutcome::Denied {
                    message: "用户未在超时时间内回复，按拒绝处理".to_string(),
                    terminate: false,
                };
            }
            // 用户取消 / 中止 / 请求没能发出：沿用既有否定语义（终止本轮，
            // *User Interrupted* 由既有中止路径产出）。权限确认的取消是「拒绝」，
            // 与提问取消的中断口径区分开（`docs/features/ask-user-question.md` FR-003）。
            Err(
                UserChoiceFailure::Canceled
                | UserChoiceFailure::Aborted
                | UserChoiceFailure::Unavailable,
            ) => {
                return PermissionOutcome::Denied {
                    message: "用户拒绝操作".to_string(),
                    terminate: true,
                };
            }
        };
        if result.get("index").and_then(Value::as_i64) == Some(0) {
            return PermissionOutcome::Allowed {
                updated_input: None,
            };
        }
        let mut message = "用户拒绝操作".to_string();
        let mut has_reply = false;
        if let Some(reply) = result.get("reply").and_then(Value::as_str) {
            let reply = crate::util::js_trim(reply);
            if !reply.is_empty() {
                message.push_str(&format!("，原因：{reply}"));
                has_reply = true;
            }
        }
        // `shouldTerminate = !hasReply`——带了拒绝原因说明用户还想继续对话，
        // 否则直接结束本轮（不再把 tool_result 交回 LLM）。
        PermissionOutcome::Denied {
            message,
            terminate: !has_reply,
        }
    }

    /// 把请求交给总线（无订阅者时返回 `None`，由各调用点按自己的口径兜底）
    fn send_request(&self, request: Value) -> Option<(u64, Receiver<Value>)> {
        let mut bus = self.bus.lock().unwrap();
        bus.request(request)
    }

    /// 发一次 CoreRequest 并立刻把 `(id, receiver)` 交回调用方（specs/069）：RemoteBash
    /// 前台等待需要在转后台时把仍在等待的 receiver 交给后台线程，不能在这里等待。
    pub(super) fn start_request(&self, request: Value) -> Option<(u64, Receiver<Value>)> {
        self.send_request(request)
    }

    /// 主动放弃一次待应答请求（转后台失败 / 前台取消时用），避免 pending 表悬挂。
    pub(super) fn cancel_pending_request(&self, id: u64) {
        let mut bus = self.bus.lock().unwrap();
        bus.cancel_request(id);
    }

    /// 等一次应答；超时从 pending 表移除，避免反复超时导致无界增长
    fn await_response(&self, id: u64, receiver: Receiver<Value>) -> Option<Value> {
        let response = bus::wait_response(receiver, Duration::from_secs(3_600));
        if response.is_none() {
            let mut bus = self.bus.lock().unwrap();
            bus.cancel_request(id);
        }
        response
    }

    /// 按指定上限等一次应答（specs/050 FR-006 的用户回复超时）。
    ///
    /// 与 `await_response` 同一口径，只是上限由调用方给（`config::user_choice_timeout()`）。
    /// 等待被打断（abort 侧 drop 了 sender）时 `recv_timeout` 立刻返回 `Disconnected`，
    /// 因此这里不需要轮询——两条来源都只是「等不到」这一个返回 `None`。
    fn await_response_with(
        &self,
        id: u64,
        receiver: Receiver<Value>,
        timeout: Duration,
    ) -> Option<Value> {
        let response = bus::wait_response(receiver, timeout);
        if response.is_none() {
            let mut bus = self.bus.lock().unwrap();
            bus.cancel_request(id);
        }
        response
    }

    /// 发一次「宿主只是展示」的请求，**发后不等**
    ///
    /// 只接受 `HostRenderRequest`：给「core 不取应答」的请求用
    /// （`toolPermissionRequested`：上架工具卡片、manual 下
    /// 打开宿主 diff）——宿主的应答回来时总线查不到 pending 条目，静默丢弃。
    /// 这段请求不算「等用户」、不改变会话的 `waiting`：
    /// `docs/core/session-runtime.md` 第 1 节。
    fn notify_host(&self, request: HostRenderRequest) {
        let mut bus = self.bus.lock().unwrap();
        bus.request_detached(request.0);
    }

    /// 发一次 `CoreRequest` 并等待应答，**不改变**会话的 `waiting`
    ///
    /// 现存唯一用户是 `crossWorkspaceAgentRequested`（宿主在目标工作区创建子代理并
    /// 回传 sessionId）：需要结果，但不算「等用户」——真确认框才走 `waiting_request`
    /// （`docs/core/session-runtime.md` 第 1 节）。
    pub(super) fn plain_request(&self, request: HostRenderRequest) -> Option<Value> {
        let (id, receiver) = self.send_request(request.0)?;
        self.await_response(id, receiver)
    }

    /// 带取消轮询的宿主请求（`Transfer` 用，specs/028 FR-007）：等待应答期间按
    /// `llm::CANCEL_POLL_SLICE_MS` 切片轮询取消标记，命中即从 pending 表移除并
    /// 返回 `None`（调用方按取消收敛）。
    pub(super) fn cancellable_request(
        &self,
        request: Value,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Option<Value> {
        let (id, receiver) = self.send_request(request)?;
        loop {
            if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                let mut bus = self.bus.lock().unwrap();
                bus.cancel_request(id);
                return None;
            }
            match receiver.recv_timeout(std::time::Duration::from_millis(
                crate::llm::CANCEL_POLL_SLICE_MS,
            )) {
                Ok(value) => return Some(value),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return None,
            }
        }
    }

    /// 发一次 `CoreRequest` 并等待应答；在途期间把会话标记为 `waiting`
    ///
    /// 只接受 `UserBlockingRequest`：真的在等用户的请求（`userChoice`）。用户选择框的
    /// 弹出 / 应答由 `userChoicePendingChanged` 与这里共同决定 `waiting`
    /// （`docs/core/session-runtime.md` 第 1 节）。
    pub(super) fn waiting_request(
        &self,
        request: UserBlockingRequest,
    ) -> Result<Value, UserChoiceFailure> {
        let choice_request_id = request.choice_request_id.clone();
        let session_id = request.session_id.clone();
        let Some((id, receiver)) = self.send_request(request.payload) else {
            return Err(UserChoiceFailure::Unavailable);
        };
        if let Some(state) = self.session_if_exists(&session_id) {
            state.lock().unwrap().waiting = true;
        }
        self.emit_runtime();
        // 超时在发起时刻取一次：之后用户改设置不打断在途提问（specs/050 FR-006）
        let timeout = crate::config::user_choice_timeout();
        let response = self.await_response_with(id, receiver, timeout);
        if let Some(state) = self.session_if_exists(&session_id) {
            state.lock().unwrap().waiting = false;
        }
        self.emit_runtime();
        match response {
            // 宿主以 `ok:false` 拒答这次请求（用户点取消 / 请求被同会话的新请求替换 /
            // 宿主放弃该请求）：这不是「用户答了」，按取消收敛。宿主拒绝的载荷形状固定
            // 为 `{ error }`（`CoreRequestResultMap` 的正常结果没有这个字段）。
            Some(value) if value.get("error").is_some() => Err(UserChoiceFailure::Canceled),
            Some(value) => Ok(value),
            None => {
                // 两个来源收敛动作完全相同，但工具结果的口径不同，所以原因必须准。
                // `recv_timeout` 只给出 `Disconnected`，原因由打断侧留在总线上的标记判定。
                let aborted = self.bus.lock().unwrap().take_aborted_choice(id);
                let reason = if aborted {
                    UserChoiceEnd::Aborted
                } else {
                    UserChoiceEnd::TimedOut
                };
                self.cancel_user_choice(&session_id, &choice_request_id, reason);
                Err(match reason {
                    UserChoiceEnd::TimedOut => UserChoiceFailure::TimedOut,
                    UserChoiceEnd::Aborted => UserChoiceFailure::Aborted,
                })
            }
        }
    }

    /// 主动打断该会话在途的 `userChoice`（specs/050 FR-001）。
    ///
    /// 委托总线：移除 pending 条目并 drop sender，等待方立刻从 `recv_timeout` 拿到
    /// `Disconnected`。作废宣告由等待方（`waiting_request`）统一发出，这里只负责打断。
    pub(super) fn abort_pending_user_choice(&self, session_id: &str) {
        let mut bus = self.bus.lock().unwrap();
        bus.abort_pending_user_choice(session_id);
    }

    /// 宣告一次 `userChoice` 作废（specs/050 FR-001 的唯一出口）。
    ///
    /// `waiting` 不在这里改：调用方（`waiting_request`）随后统一置 false 并
    /// `emit_runtime()`，保持「一份事实一个写入点」。
    fn cancel_user_choice(&self, session_id: &str, choice_request_id: &str, reason: UserChoiceEnd) {
        self.emit(json!({
            "type": "userChoiceCanceled",
            "sessionId": session_id,
            "choiceRequestId": choice_request_id,
            "reason": reason.as_wire(),
        }));
    }
}

/// 不标记 `waiting` 的宿主请求（`toolPermissionRequested` / `crossWorkspaceAgentRequested`）。
///
/// 与 [`UserBlockingRequest`] 分成两个类型，是为了让「这次请求算不算在等用户」由载荷
/// 类型承载，而不是由发起点记不记得换 helper 决定：这个类型在入口上就拿不到标记
/// `waiting` 的路径。两个出口按「取不取应答」分叉——展示同步发后不等
/// （[`Core::notify_host`]），跨工作区派发等应答（[`Core::plain_request`]）
/// （`docs/core/session-runtime.md` 第 1 节）。
pub(super) struct HostRenderRequest(Value);

impl HostRenderRequest {
    pub(super) fn new(payload: Value) -> Self {
        Self(payload)
    }
}

/// 真的在等用户的请求（`CoreRequest.userChoice`）：往返期间把会话标记为 `waiting`。
///
/// 只能由 `user_choice` 构造：`type` / `sessionId` / `options` 三字段在这一处组装，
/// 调用方无法把别的请求类型塞进标记 `waiting` 的路径。
pub(super) struct UserBlockingRequest {
    session_id: String,
    /// Core 侧请求标识（specs/050 FR-001）：宿主按它精确撤回这一次请求。
    /// 在 `user_choice` 内生成，与服务端载荷里的 `options.choiceRequestId` 同源。
    choice_request_id: String,
    payload: Value,
}

impl UserBlockingRequest {
    pub(super) fn user_choice(session_id: &str, mut options: Value) -> Self {
        let choice_request_id = crate::util::unique_id("choice");
        // 标识进 options 内层：宿主的 `UserChoiceOptions` 带着它走到 webview，
        // 作废事件带同一个值回来（`docs/architecture/events.md` 第 2.2 节）。
        if let Some(object) = options.as_object_mut() {
            object.insert(
                "choiceRequestId".to_string(),
                json!(choice_request_id.clone()),
            );
        }
        Self {
            session_id: session_id.to_string(),
            choice_request_id,
            payload: json!({
                "type": "userChoice",
                "sessionId": session_id,
                "options": options,
            }),
        }
    }
}

/// `userChoice` 的作废原因（specs/050 FR-001）：只影响文案与工具结果，不改变宿主的收敛动作。
#[derive(Clone, Copy, PartialEq, Eq)]
enum UserChoiceEnd {
    /// 等待用户回复超时（`settings.json` 的 `llm.userChoiceTimeoutSeconds`）
    TimedOut,
    /// 该会话被 abort 中止
    Aborted,
}

impl UserChoiceEnd {
    fn as_wire(self) -> &'static str {
        match self {
            UserChoiceEnd::TimedOut => "timedOut",
            UserChoiceEnd::Aborted => "aborted",
        }
    }
}

/// `waiting_request` 没等到应答的原因（specs/050 FR-006）。
///
/// 让「为什么没等到」由类型承载：`request_user_choice` 与 `run_ask_user_question`
/// 的超时 / 中止收敛口径不同，靠调用点自己分辨容易漏。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum UserChoiceFailure {
    /// 等待用户回复超时
    TimedOut,
    /// 会话被 abort 中止
    Aborted,
    /// 宿主拒答了这次请求（用户点取消 / 请求被替换 / 视图释放）：
    /// `AskUserQuestion` 按中断收尾，权限确认按拒绝收尾
    /// （`docs/features/ask-user-question.md` FR-003）。
    Canceled,
    /// 请求没能发出（总线未接线 / 写帧失败）
    Unavailable,
}

/// 权限决策结果。`updated_input` 只在 UI / 权限层改写了入参时出现，
/// 缺省表示沿用原始入参。
///
/// `terminate` 对应 `shouldPreventContinuation`：
/// 用户在确认框里**不带原因地拒绝**时，本批工具全部收尾后直接结束本轮查询
/// （不再把 tool_result 交回 LLM）；`checkPermissions` 直接 deny 则只结束本批工具，
/// 仍把结果交回 LLM 让它换一种方式重试。
pub(super) enum PermissionOutcome {
    Allowed { updated_input: Option<Value> },
    Denied { message: String, terminate: bool },
}
