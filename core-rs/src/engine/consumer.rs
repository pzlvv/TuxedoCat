//! 消费循环：会话消费线程、取消与批次收尾、工具执行与结果上报。
//!
//! 由 `src/engine.rs` 声明为子模块；父模块与兄弟模块的条目经 `use super::…` 引入。

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use crate::compact;
use crate::tools::{ToolContext, ToolOutcome};

use super::command::*;
use super::*;

// ==================== 消费循环 ====================

pub(crate) fn run_consumer(core: Arc<Core>, session_id: String) {
    run_consumer_with_ui(core, session_id, true);
}

/// 消费循环；`emit_ui` 控制是否由本函数发 `queryBegin` / `queryEnd`。
///
/// 子代理由 `AgentTool` 自己管一对（手动 emit、不重复发），因此传 `false`。
pub(crate) fn run_consumer_with_ui(core: Arc<Core>, session_id: String, emit_ui: bool) {
    // `queryBegin` / `queryEnd` 是**消费循环**级：
    // queryBegin 在启动 consumer 时发一次，`finalizeIdle` 在队列彻底排空 / 中止时
    // 发一次 queryEnd）。一轮用户消息内部可能包含「reminder 追问」「排队消息并入」
    // 等多个 LLM 轮次，它们同属一次 consumer，只应有一对 queryBegin / queryEnd；
    // 不能按 `run_turn` 逐轮发，否则 reminder 追问会让 UI 看到「结束又立即开始」。
    if core.session_if_exists(&session_id).is_none() {
        // 会话已被关闭 / 删除：不跑任何轮次，也不发 queryBegin / queryEnd
        return;
    }
    if emit_ui {
        core.emit(json!({ "type": "queryBegin", "sessionId": session_id }));
    }
    loop {
        // 用 `session_if_exists` 而不是 `session`：会话被关闭 / 删除（`drop_session`）
        // 后消费循环必须立刻退出，否则会「复活」一个刚删除的会话，
        // 并且与宿主重新拉起的新循环抢同一个会话的队列。
        let Some(state) = core.session_if_exists(&session_id) else {
            break;
        };
        // 取消（`abortRequested`）：清空队列并退出消费循环。
        {
            let mut guard = state.lock().unwrap();
            if guard.cancel.load(Ordering::Relaxed) {
                guard.pending_user_message = None;
                guard.pending_reminder = None;
                // reminder 已被丢弃：标记一并清掉，否则会顺延抑制下一轮的兜底提醒。
                guard.reminder_driven_run = false;
                guard.agent_messages.clear();
                guard.running = false;
                drop(guard);
                // 中止同时取消排队中的手动压缩：避免中止后补跑压缩
                compact::unmark_pending_compact(&session_id);
                core.emit_runtime();
                break;
            }
        }
        // 内置命令：轮次边界是唯一允许就地执行的位置。必须在取批次**之前**取出——
        // 批次会把 reminder 与该用户消息并成一条，先取批次再执行命令会连带丢掉 reminder
        // （`docs/features/user-message-pipeline.md` FR-002）。
        if let Some(invocation) = take_pending_builtin(&state) {
            match core.project_of(&session_id) {
                Ok(cwd) => run_builtin_command(&core, &session_id, &invocation, &cwd),
                // 工作目录解析不出时命令仍要执行（`/spin design` 之类不依赖目录），
                // 空目录只影响技能盘点——内置命令不查技能。
                Err(_) => run_builtin_command(&core, &session_id, &invocation, ""),
            }
            core.emit_runtime();
            continue;
        }
        // 取一批排队消息：与 `flush_queued_messages` 共用同一实现（唯一出队口）。
        // 消息自带的注入（`@` reminder / `/skill`）两个出口一样，由
        // `append_user_message` 应用。
        let step = match take_queued_batch(&state) {
            Some(batch) => Some(batch),
            None => {
                // 用户排队的压缩：本轮结束、队列排空时立即执行，不再等下一轮用户消息。
                // `running` 保持 true——轮次末尾到压缩开始之间的间隙仍属同一段连续任务，
                // 压缩完成后才允许进入 idle。
                if compact::take_pending_compact(&session_id) {
                    core.apply_pending_compact(&session_id, &state);
                    // 压缩期间可能有新消息入队：回到循环顶部重新取
                    continue;
                }
                let mut guard = state.lock().unwrap();
                // 本轮由 reminder 拉起：收尾不再补兜底提醒，避免「提醒 → 查询 → 提醒」接力
                // （标记取走即清除，只对刚结束的这一轮有意义）。
                let reminder_driven = std::mem::take(&mut guard.reminder_driven_run);
                let reminder = if reminder_driven {
                    None
                } else {
                    background_reminder(&session_id, &mut guard)
                };
                if reminder.is_some() {
                    // 兜底提醒拉起的这一轮同样算「由 reminder 拉起」：收尾不再补兜底。
                    guard.reminder_driven_run = true;
                }
                match reminder {
                    // 队列即将排空、但本会话仍有满足门槛的后台任务：补一条 reminder 再跑一轮
                    // （对齐 `finalizeIdle` → `maybeRemindBackgroundTasks`）。
                    Some(content) => Some(QueuedBatch::Reminder {
                        content,
                        user_message: None,
                    }),
                    None => {
                        // 队列排空：会话转空闲。后台任务的周期性提醒由进程级调度线程
                        // （`tick_background_reminders`）在空闲满一个间隔后另行投递。
                        guard.running = false;
                        None
                    }
                }
            }
        };
        let Some(step) = step else {
            // 收尾复核：登记「待压缩」与「队列排空」可能交错——请求到达时前台仍
            // `running`（于是只登记），循环这边已经判断过队列为空。把 `running` 标回
            // 真并回到循环顶部，由常规路径原子取走这条登记，否则它会挂到下一条用户消息
            // （specs/defects/queued-compact-waits-for-next-round.md）。
            //
            // 注册表与 `SessionState` 两把锁**不嵌套**（先问注册表再锁会话，与
            // `emit_runtime` 的取锁顺序一致）。中间没有 emit。
            if compact::is_pending_compact(&session_id) {
                state.lock().unwrap().running = true;
                continue;
            }
            break;
        };

        let result = match step {
            QueuedBatch::Retry => {
                // specs/036 FR-003：无用户消息、不落盘，以既有上下文直接重跑一轮。
                run_turn(&core, &session_id, &state, None)
            }
            QueuedBatch::Reminder {
                content,
                user_message,
            } => {
                // Reminder 与普通用户消息一样落盘：
                // 它是一条 `silent` / `origin=agent` 的 user 消息，UI 不展示，但会写进
                // `<sid>.jsonl`、计入 `meta.json` 的 `messageCount`，并刷新对话列表。
                persist_reminder(&core, &session_id, &state, &content);
                run_turn(&core, &session_id, &state, user_message)
            }
            QueuedBatch::Message(user_message) => {
                run_turn(&core, &session_id, &state, Some(user_message))
            }
            QueuedBatch::AutoMessages {
                messages,
                user_message,
            } => {
                for item in &messages {
                    persist_auto_message(&core, &session_id, &state, item);
                }
                run_turn(&core, &session_id, &state, user_message)
            }
        };

        if let Err(error) = result {
            // 一次性通知：记 meta + 时间线末位显示，下一轮新节点追加前被移除。
            // `llmError` 类别标记供 UI 渲染重试按钮（specs/036 FR-001）。
            emit_once_notice(
                &core,
                &session_id,
                &llm_error_message(&error),
                Some("llmError"),
            );
        }
        core.emit_runtime();
    }
    // 消费循环退出（队列排空 / 中止 / 会话被关闭）时发一次 queryEnd。
    // `running` 已在退出判定里置 false，再发 queryEnd。
    // MCP：查询结束后把会话级启用选择补写进 `meta.json`——设置时它可能还不存在
    // （新会话的第一条消息尚未落盘），此刻一定有了。对齐 `flushSessionMcpToMeta`。
    crate::mcp_config::flush_session_mcp_to_meta(&session_id);
    if emit_ui {
        // 顺序：先把会话标回空闲并广播状态，再发 queryEnd
        // （`sessionRuntime` 的推送在 `queryEnd` 之前）。
        // 反过来的话 UI 会先收到 queryEnd、后收到「空闲」，托盘/流水灯的收尾晚一拍。
        core.emit_runtime();
        core.emit(json!({ "type": "queryEnd", "sessionId": session_id }));
    }
}

/// 已批准、等待并行执行的工具
pub(crate) struct PendingTool {
    pub(crate) tool_use_id: String,
    pub(crate) tool_name: String,
    pub(crate) input: Value,
}

/// 补一条取消结果（对齐 `RunTools.cancelApprovedItems` / `cancelRemainingTools`）：
/// UI 卡片是 error 态、tool_result 带 `is_canceled: true`。
pub(crate) fn emit_cancel_result(
    core: &Arc<Core>,
    session_id: &str,
    tool_use_id: &str,
    tool_name: &str,
    message: &str,
    results: &mut Vec<Value>,
) {
    core.emit(json!({
        "type": "toolResult",
        "sessionId": session_id,
        "toolUseId": tool_use_id,
        "toolName": tool_name,
        "output": message,
        "status": "error",
    }));
    results.push(json!({
        "type": "tool_result",
        "tool_use_id": tool_use_id,
        "content": message,
        "exit_code": -1,
        "is_canceled": true,
    }));
}

/// 丢弃尚未执行的批并补取消结果（权限拒绝路径）。
pub(crate) fn cancel_pending_batch(
    core: &Arc<Core>,
    session_id: &str,
    pending: &mut Vec<PendingTool>,
    results: &mut Vec<Value>,
) {
    for item in std::mem::take(pending) {
        emit_cancel_result(
            core,
            session_id,
            &item.tool_use_id,
            &item.tool_name,
            "Tool was canceled because a later tool in the batch was denied",
            results,
        );
    }
}

/// 并行执行一批已批准的并发安全工具。
///
/// 顺序契约：批内所有工具的 `toolCall` 已在授权阶段发完，这里先**并发执行**，
/// 再**按原顺序**逐条上报 `toolResult`——因此 tool_result 的顺序与内容与串行实现
/// 完全一致，差别只在耗时与 `toolCall` 的时序（整批发完才开始执行）。
pub(crate) fn flush_pending_batch(
    core: &Arc<Core>,
    session_id: &str,
    project: &str,
    state: &Arc<Mutex<SessionState>>,
    pending: &mut Vec<PendingTool>,
    results: &mut Vec<Value>,
    new_messages: &mut Vec<Value>,
    terminate_after_batch: &mut bool,
) {
    if pending.is_empty() {
        return;
    }
    let batch = std::mem::take(pending);

    // 执行前会话已被中止：整批补取消结果（对齐 `executeParallelBatch` 的
    // `signal?.aborted` 分支），不再执行任何工具。
    if state.lock().unwrap().cancel.load(Ordering::Relaxed) {
        for item in &batch {
            emit_cancel_result(
                core,
                session_id,
                &item.tool_use_id,
                &item.tool_name,
                "Command was aborted before execution",
                results,
            );
        }
        *terminate_after_batch = true;
        return;
    }

    // 并发执行：每个工具一个线程（`tools::execute` 是阻塞调用）
    let handles: Vec<std::thread::JoinHandle<ToolOutcome>> = batch
        .iter()
        .map(|item| {
            let core = Arc::clone(core);
            let session_id = session_id.to_string();
            let project = project.to_string();
            let state = Arc::clone(state);
            let tool_use_id = item.tool_use_id.clone();
            let tool_name = item.tool_name.clone();
            let input = item.input.clone();
            std::thread::spawn(move || {
                execute_tool(
                    &core,
                    &session_id,
                    &project,
                    &state,
                    &tool_use_id,
                    &tool_name,
                    &input,
                )
            })
        })
        .collect();

    for (position, handle) in handles.into_iter().enumerate() {
        let item = &batch[position];
        match handle.join() {
            Ok(outcome) => {
                // `newMessages`（当前只有 Skill 的技能正文）按批内原顺序收集，
                // 由调用方在 tool_result 消息之后逐条注入（对齐 RunTools 的 yield 顺序）
                new_messages.extend(outcome.new_messages());
                results.push(emit_tool_outcome(
                    core,
                    session_id,
                    project,
                    &item.tool_use_id,
                    &item.tool_name,
                    &outcome,
                ))
            }
            // 线程 panic：同样按失败分支收尾
            Err(_) => {
                let message = format!("Error executing {}: tool thread panicked", item.tool_name);
                core.emit(json!({
                    "type": "toolResult",
                    "sessionId": session_id,
                    "toolUseId": item.tool_use_id,
                    "toolName": item.tool_name,
                    "output": message,
                    "status": "error",
                }));
                results.push(json!({
                    "type": "tool_result",
                    "tool_use_id": item.tool_use_id,
                    "content": message,
                    "exit_code": -1,
                    "is_canceled": false,
                }));
            }
        }
    }
    // 整批执行完成后会话才被中止：本批收尾后不再回到 LLM，由调用方的
    // `terminate_after_batch` 分支上报 `*User Interrupted*`。
    // 中止若在整批开始**之前**到达，已由上面的取消分支处理，不会走到这里。
    if state.lock().unwrap().cancel.load(Ordering::Relaxed) {
        *terminate_after_batch = true;
    }
}

/// 执行一个已批准的工具。
///
/// 与调用方解耦成独立函数是为了让「并行工具批」能把多个工具丢进各自的线程：
/// 这里只碰 `core` / `state`（都是 `Arc`）与入参，不持有外层循环的可变状态。
pub(crate) fn execute_tool(
    core: &Arc<Core>,
    session_id: &str,
    project: &str,
    state: &Arc<Mutex<SessionState>>,
    tool_use_id: &str,
    tool_name: &str,
    effective_input: &Value,
) -> ToolOutcome {
    // specs/020 FR-002：非 Master 角色的执行侧防线——LLM 工具清单虽已按角色白名单
    // 过滤，模型仍可能幻觉调用清单外工具（含 `mcp__*`）：这里直接拒绝并点名可用工具，
    // 不执行、不静默降级、不中止会话。所有工具执行路径（串行 / 并行批 / Skill 注入）
    // 都经过本入口；压缩不走工具执行，不受影响。Master 与普通会话白名单为 None，直通。
    let role_allow = {
        let state = state.lock().unwrap();
        state
            .sub_agent_role
            .clone()
            .and_then(|role| crate::tools::sub_agent_role_tools(&role).map(|allow| (role, allow)))
    };
    if let Some((role, allow)) = role_allow {
        if !allow.contains(&tool_name) {
            return ToolOutcome::Error(format!(
                "{role} 子代理只有 {} 工具，{tool_name} 不可用",
                allow.join(" / ")
            ));
        }
    }
    // AskUserQuestion 的问答回调：把已组装的 `UserChoiceOptions` 经
    // `CoreRequest.userChoice` 发给宿主并阻塞等待应答。
    let user_choice_session = session_id.to_string();
    let user_choice_tool_use_id = tool_use_id.to_string();
    let user_choice_core = Arc::clone(core);
    let user_choice: tools::UserChoiceFn = Arc::new(move |options: &Value| {
        // 发起这次提问的工具调用 id 随请求下发（specs/050 FR-003）：webview 在该工具
        // 产出结果时按它收框，不需要等宿主再发一条撤回消息。
        let mut options = options.clone();
        if let Some(object) = options.as_object_mut() {
            object.insert(
                "toolUseId".to_string(),
                json!(user_choice_tool_use_id.clone()),
            );
        }
        user_choice_core.waiting_request(UserBlockingRequest::user_choice(
            &user_choice_session,
            options,
        ))
    });
    // 隔离工作视图（specs/045 + specs/051 FR-010）：三态，`ViewUnavailable` 时工具
    // 一律报错而不是退回真实磁盘。
    let work_view = core.ensure_work_view(session_id);
    let mode = core.session_storage(session_id);
    let view_state = match &work_view {
        crate::tools::WorkViewState::Workspace => "workspace",
        crate::tools::WorkViewState::View(_) => "view",
        crate::tools::WorkViewState::ViewUnavailable(_) => "viewUnavailable",
    };
    eprintln!("[core] 工具 {tool_name} 会话 {session_id} 归属={mode:?} 视图={view_state}");
    // 取共享句柄必须在字面量之外：字段表达式产生的临时 guard 存活到整条
    // let 语句结束，两个字段各写一次 state.lock() 会让第二个与第一个尚未
    // 释放的 guard 互斥，自死锁。
    let (cancel, pause_loop) = {
        let state = state.lock().unwrap();
        (state.cancel.clone(), state.pause_loop.clone())
    };
    let context = ToolContext {
        session_id: session_id.to_string(),
        cwd: project.to_string(),
        // 手工转后台按 tool_use_id 登记（Bash 卡片「转后台」按钮）
        tool_use_id: Some(tool_use_id.to_string()),
        // 工具流式进度 → `toolProgress` 帧
        on_progress: Some(tool_progress_emitter(
            Arc::clone(core),
            session_id.to_string(),
            tool_use_id.to_string(),
        )),
        // 会话取消标记：Bash 等待子进程时轮询它，命中即杀子进程
        cancel: Some(cancel),
        // 手工转后台的循环暂停信号：前台 Bash 转后台成功后置位
        pause: Some(pause_loop),
        user_choice: Some(user_choice),
        // 后台 Bash 任务钩子：完成通知注入 + `background` 事实同步
        background: Some(core.background_hooks()),
        // 子代理工具钩子（Agent 建会话 / Reply 投递）
        subagent: Some(core.subagent_hooks()),
        // 跨工作区传输钩子（Transfer，specs/028）
        transfer: Some(core.transfer_hook()),
        // 跨工作区命令执行钩子（RemoteBash，specs/068）
        remote_bash: Some(core.remote_bash_hook()),
        work_view,
    };
    // MCP 工具（`mcp__<server>__<tool>`）不在内置工具表里：必须先分流，
    // 否则会落到 `tools::execute` 的兜底分支被报成「工具不存在」。
    if crate::mcp::is_mcp_tool(tool_name) {
        // specs/072 FR-010 / FR-012：把既有的 userChoice 通道接到 elicitation，
        // 并带上会话取消标记（中止时向服务器发 notifications/cancelled）。
        let elicitation = context.user_choice.clone().map(|callback| {
            Arc::new(move |message: &str, schema: &Value| -> Value {
                let options = crate::mcp::elicitation_user_choice_options(message, schema);
                match callback(&options) {
                    Ok(result) => crate::mcp::elicitation_response_from_choice(schema, &result),
                    Err(_) => json!({ "action": "cancel" }),
                }
            }) as crate::mcp::ElicitationHandler
        });
        let mcp_ctx = crate::mcp::ToolCallContext {
            cancel: context.cancel.clone(),
            elicitation,
        };
        return crate::mcp::execute_tool_with_context(tool_name, effective_input, &mcp_ctx);
    }
    tools::execute(tool_name, effective_input, &context)
}

/// 工具清单：内置工具 + 该会话启用列表里的 MCP 工具。
///
/// MCP 工具的启用列表按会话解析
/// （会话覆盖 → 全局默认），因此同一个 Core 进程里不同会话看到不同的 MCP 工具。
pub(crate) fn all_tool_definitions(session_id: &str) -> Vec<Value> {
    let mut definitions = tools::definitions();
    definitions.extend(crate::mcp::tools_for_session(session_id));
    definitions
}

/// 是否是「已注册的工具」：内置工具或 MCP 工具。
///
/// 用于区分「工具不存在」与「工具执行失败」两条错误通道——MCP 工具由服务器
/// 动态提供，不在内置工具表里，但**是**已注册的工具。
pub(crate) fn is_known_tool(name: &str) -> bool {
    tools::is_known(name) || crate::mcp::is_mcp_tool(name)
}

/// 工具能否与相邻同类工具并行执行：MCP 工具按服务器给的 `readOnlyHint` 注解判定
/// 。
pub(crate) fn is_tool_concurrency_safe(name: &str, input: &Value) -> bool {
    if crate::mcp::is_mcp_tool(name) {
        return crate::mcp::is_concurrency_safe(name);
    }
    tools::is_concurrency_safe(name, input)
}

/// 上报工具结果（`toolResult` 帧）并产出 tool_result block。
///
/// 串行与并行两条路径共用：并行批必须**按原顺序**逐条上报。
pub(crate) fn emit_tool_outcome(
    core: &Arc<Core>,
    session_id: &str,
    project: &str,
    tool_use_id: &str,
    tool_name: &str,
    outcome: &ToolOutcome,
) -> Value {
    let status = if outcome.is_status_error() {
        "error"
    } else {
        "success"
    };
    // 结构化 block（Read 的图片）：content 原样透传，不走文本裁剪
    // 。
    //
    // UI 的 `toolResult.output` 是 `string`：数组 content 一律
    // 上报 `'[Image]'`（图片本体只进 tool_result block，不进 UI 事件）。
    let (output, block_content) = match outcome {
        ToolOutcome::SuccessBlocks(blocks) => (json!("[Image]"), blocks.clone()),
        _ => {
            // UI 的 `toolResult.output` 用裸消息；只有 **工具执行本身失败**
            // （`call()` 抛错）的 tool_result 内容才加 `Error executing <Tool>: `
            // 前缀。
            // 工具不存在（`is_known` 为假）与权限拒绝都不加。
            let raw = outcome.text();
            let tool_result_text =
                if matches!(outcome, ToolOutcome::Error(_)) && is_known_tool(tool_name) {
                    format!("Error executing {tool_name}: {raw}")
                } else {
                    raw.to_string()
                };
            (
                json!(tools::cap_tool_result(raw, session_id, project, tool_name)),
                json!(tools::cap_tool_result(
                    &tool_result_text,
                    session_id,
                    project,
                    tool_name
                )),
            )
        }
    };
    core.emit(json!({
        "type": "toolResult",
        "sessionId": session_id,
        "toolUseId": tool_use_id,
        "toolName": tool_name,
        "output": output,
        "status": status,
    }));
    // Todo 表变更 → 推全量清单（`docs/features/todo-list.md` FR-002）。
    // 串行与并行两条执行路径共用本函数，所以推送只接这一处；webview 收到即更新，
    // 不需要重新加载对话。
    if let Some(todos) = outcome.todos() {
        core.emit(json!({
            "type": "todosChanged",
            "sessionId": session_id,
            "todos": todos,
        }));
    }
    // tool_result block 口径：始终带 exit_code / is_canceled；
    // 工具执行失败（含权限拒绝）**不**写 is_error（只有模型错误兜底才写）。
    // is_canceled 仅「排队等待期间被中止」为真。
    let mut block = json!({
        "type": "tool_result",
        "tool_use_id": tool_use_id,
        "content": block_content,
        "exit_code": outcome.exit_code(),
        "is_canceled": matches!(outcome, ToolOutcome::Canceled(_)),
    });
    // `mapToolResultToToolResultBlockParam` 的多余键原样拷进 block
    // （Edit 的 startLine / endLine / beforeContent、Write 的 beforeContent）。
    // 它们只服务 UI 的 diff 与回滚，请求载荷里会被 NON_LLM_BLOCK_FIELDS 剔除。
    if let Some(extra) = outcome.extra() {
        if let Some(object) = block.as_object_mut() {
            for (key, value) in extra {
                object.insert(key.clone(), value.clone());
            }
        }
    }
    block
}
