//! 命令解析与注入：@ 提及、内置命令、Skill 注入、自动消息与提醒、落盘。
//!
//! 由 `src/engine.rs` 声明为子模块；父模块与兄弟模块的条目经 `use super::…` 引入。

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use crate::bash_task;
use crate::config;
use crate::history;
use crate::util;

use super::consumer::*;
use super::query_loop::*;
use super::*;

// ==================== 命令解析与 Skill 注入 ====================

/// 解析 `@` 工作区命令的身份（specs/023 FR-008）。
///
/// 语法：去首尾空白后以 `@` 开头。身份两种形态——
/// - 引号形态 `@"..."`：到下一个 `"` 止（支持含空格的路径）；
/// - 非引号形态：到第一个空白（空格 / 制表 / 换行）止。
///
/// 身份之后的内容（可多行）是任务正文。
pub(crate) fn parse_mention_identity(text: &str) -> Option<String> {
    let trimmed = util::js_trim(text);
    let rest = trimmed.strip_prefix('@')?;
    let identity = if let Some(inner) = rest.strip_prefix('"') {
        let end = inner.find('"')?;
        &inner[..end]
    } else {
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        &rest[..end]
    };
    if identity.is_empty() {
        None
    } else {
        Some(identity.to_string())
    }
}

/// `@` 命令的 reminder 文案（specs/023 FR-008 / specs/068 FR-007，正文全英文，不夹中文）：
/// 点名目标身份与 `target`；宿主支持 `RemoteBash` 时同时说明该工具可在目标工作区执行
/// shell 命令并返回结果，否则保持只描述 `Agent` 的降级形态。
pub(crate) fn build_mention_reminder(identity: &str, with_remote_bash: bool) -> String {
    if with_remote_bash {
        format!(
            "<Reminder>\n\
             The user addressed workspace \"{identity}\" with @. This means the user's task may \
             need the cross-workspace tools. After understanding the user's intent, call the Agent \
             tool with target=\"{identity}\" to delegate a task to a sub-agent in that workspace, \
             or call the RemoteBash tool with target=\"{identity}\" to run a shell command in that \
             workspace and get its output.\n\
             </Reminder>"
        )
    } else {
        format!(
            "<Reminder>\n\
             The user addressed workspace \"{identity}\" with @. This means the user's task needs \
             the cross-workspace Agent tool. After understanding the user's intent, call the Agent \
             tool with target=\"{identity}\".\n\
             </Reminder>"
        )
    }
}

/// 消息是内置命令时返回它的调用（注册名 + 参数）。
///
/// 只查内存注册表，可在持锁路径调用——引擎用它判断「这条消息要不要等轮次边界」。
pub(crate) fn builtin_invocation(message: &Value) -> Option<crate::commands::BuiltinInvocation> {
    crate::commands::builtin_invocation(&message_text(message))
}

/// 按消息内容算出它自带的处置：`@` reminder 与命中的 `/skill`。
///
/// **唯一的分类点**：入队时算一次，结果随消息走。轮次边界与查询中途 flush 都用它，
/// 不再有「哪个出口才解析」的分叉（`docs/features/user-message-pipeline.md` FR-002）。
///
/// `cwd` 取会话工作目录：技能盘点要读技能目录，因此本函数不持锁调用。
pub(crate) fn classify_injection(text: &str, cwd: &str) -> UserMessageInjection {
    // `@` 只在宿主声明支持跨工作区代理时生效（specs/023 FR-009）；身份是否存在
    // 不在这里校验——不存在时由 `Agent.target` 执行时报错（FR-008）。
    let mention_reminder = if crate::config::cross_workspace_agent() {
        parse_mention_identity(text).map(|identity| {
            build_mention_reminder(&identity, crate::config::cross_workspace_remote_bash())
        })
    } else {
        None
    };
    let skill = crate::commands::skill_invocation(text, cwd).map(|(skill_name, skill_args)| {
        SkillInjection {
            skill_name,
            skill_args,
        }
    });
    UserMessageInjection {
        mention_reminder,
        skill,
    }
}

/// 就地执行一条已出队的内置命令，并把该消息从队列里消掉。
///
/// 内置命令会改会话流程（`/spin` 等），只允许在**轮次边界**执行：查询中途 flush
/// 不消费这类消息，把它们留在队列里等本轮结束（`take_queued_batch`）。其余处置
/// （`@` reminder、`/skill` 注入）与时机无关，随消息自带。
pub(crate) fn run_builtin_command(
    core: &Arc<Core>,
    session_id: &str,
    invocation: &crate::commands::BuiltinInvocation,
    cwd: &str,
) {
    let emitter = Arc::clone(core);
    let spin_core = Arc::clone(core);
    let spin_session = session_id.to_string();
    let spin_cwd = cwd.to_string();
    let context = crate::commands::CommandContext {
        session_id: session_id.to_string(),
        cwd: cwd.to_string(),
        command_name: None,
        emit: Arc::new(move |event| emitter.emit(event)),
        start_spin: Some(Arc::new(move |args: &str| {
            crate::spin_host::run_spin_command(&spin_core, &spin_session, &spin_cwd, args)
        })),
    };
    crate::commands::execute_builtin(invocation, &context);
}

/// 注入 Skill tool_use（assistant tool_use + tool_result 携带技能正文）。
///
/// 不走 LLM，
/// 直接构造一条 assistant 消息（单个 tool_use block）并执行 `Skill` 工具，
/// 把 tool_result 与工具注入的 `newMessages` 落盘 + 进上下文。
///
/// 事件序列：
/// `toolCall`（授权前）→ `toolPermissionRequested`（UI 借此上架 Skill 卡片并拿
/// `displayArgs`）→ `toolCall`（执行前）→ `toolResult`；每条落盘消息各发一次
/// `conversationListChanged`（对齐 `Conversation.appendMessage`）。
pub(crate) fn inject_skill_tool_use(
    core: &Arc<Core>,
    session_id: &str,
    project: &str,
    state: &Arc<Mutex<SessionState>>,
    injection: &SkillInjection,
) -> Result<(), String> {
    // 已请求中止时不再注入（对齐 `submitToolUse` 的 `isAborted()` 早退）
    if state.lock().unwrap().cancel.load(Ordering::Relaxed) {
        return Ok(());
    }

    let tool_use_id = util::unique_id("tooluse");
    // 对齐 `submitToolUse({ input: { skill, args: skillArgs || undefined } })`
    let mut input = json!({ "skill": injection.skill_name });
    if !injection.skill_args.is_empty() {
        input["args"] = json!(injection.skill_args);
    }

    let assistant_message = json!({
        "type": "assistant",
        "message": {
            "role": "assistant",
            "content": [{
                "type": "tool_use",
                "id": tool_use_id,
                "name": "Skill",
                "input": input,
            }],
        },
        "uuid": format!("assistant_{}", util::now_millis()),
        "timestamp": util::now_millis(),
    });
    persist_message(core, session_id, project, state, &assistant_message)?;
    // 每条落盘消息各发一次 `conversationListChanged` 并计入 `meta.json.messageCount`
    // （Skill 注入一次落 3 条消息）。
    announce_message_appended(core, session_id, project, false);

    // 授权前先发一次 `toolCall`（UI 上架 running
    // 卡片），再发一次 `toolPermissionRequested`——UI 的 ToolHandler 借此上架 Skill
    // 卡片并拿到 `displayArgs`。缺了这一步，Standalone 下 `/<skill>` 在 UI 上没有任何
    // 可见的触发痕迹（`toolResult` / `toolArgsUpdated` 只能更新**已存在**的卡片）。
    core.emit(json!({
        "type": "toolCall",
        "sessionId": session_id,
        "toolUseId": tool_use_id,
        "toolName": "Skill",
    }));
    // Skill 的 checkPermissions 恒 allow（见 `permission::base_check`），不会弹确认框；
    // 这里的往返只为让 UI 上架卡片，与授权路径同序。
    let agent_mode = state.lock().unwrap().agent_mode.clone();
    // Skill 的权限判定不读盘（恒 allow），但 `resolve_permission` 的契约要求给出该会话
    // 看到的文件面：传同一个读取点，避免将来在该分支加文件判定时又退回真实磁盘。
    let files = core.ensure_work_view(session_id);
    match core.resolve_permission(
        session_id,
        &tool_use_id,
        "Skill",
        &input,
        &agent_mode,
        project,
        &files,
    ) {
        PermissionOutcome::Allowed { .. } => {
            // 对齐 `executeSingleItem`：执行前再发一次 `toolCall`（卡片转「执行中」）
            core.emit(json!({
                "type": "toolCall",
                "sessionId": session_id,
                "toolUseId": tool_use_id,
                "toolName": "Skill",
            }));
        }
        PermissionOutcome::Denied { message, .. } => {
            // 拒绝分支：卡片置 error，补一条 error tool_result，不执行工具
            core.emit(json!({
                "type": "toolResult",
                "sessionId": session_id,
                "toolUseId": tool_use_id,
                "toolName": "Skill",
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
            persist_message(core, session_id, project, state, &result_message)?;
            emit_highlight_languages(core, &result_message);
            announce_message_appended(core, session_id, project, false);
            return Ok(());
        }
    }

    // 直接执行、**不**经过 `tools::validate_input`：注入来自用户主动的 `/name`，
    // 不能被模型侧开关（`disable-model-invocation`）拦住。来源区分靠调用路径，
    // 不往 tool input 里加标记（ADR-0011）。
    let outcome = execute_tool(
        core,
        session_id,
        project,
        state,
        &tool_use_id,
        "Skill",
        &input,
    );
    let new_messages = outcome.new_messages();
    let block = emit_tool_outcome(core, session_id, project, &tool_use_id, "Skill", &outcome);

    let result_message = json!({
        "type": "user",
        "message": { "role": "user", "content": [block] },
        "uuid": util::unique_id("tool_result"),
        "timestamp": util::now_millis(),
    });
    persist_message(core, session_id, project, state, &result_message)?;
    emit_highlight_languages(core, &result_message);
    announce_message_appended(core, session_id, project, false);

    for message in new_messages {
        persist_message(core, session_id, project, state, &message)?;
        emit_highlight_languages(core, &message);
        // 技能正文（`isMeta` 的 user 消息）同样计入 messageCount 并刷新列表
        announce_message_appended(core, session_id, project, false);
    }
    Ok(())
}

pub(crate) fn run_turn(
    core: &Arc<Core>,
    session_id: &str,
    state: &Arc<Mutex<SessionState>>,
    user_message: Option<QueuedUserMessage>,
) -> Result<(), String> {
    let project = core.project_of(session_id)?;
    // 询问模式不在这里取快照：它是会话事实，工具权限按**该次调用时刻**的
    // `SessionState.agent_mode` 加工（`docs/core/standalone-core.md` 第 4 节）——
    // 查询进行中把模式切到「从不」后，随后发出的 AskUserQuestion 必须立刻按新值拒绝。
    let (model, provider) = {
        let state = state.lock().unwrap();
        (state.model.clone(), state.provider.clone())
    };
    let mut provider_config = config::resolve_provider(provider.as_deref(), model.as_deref())?;
    // 会话级覆盖（消息随带 / 配置事件）优先于全局 settings
    {
        let state = state.lock().unwrap();
        if let Some(effort) = &state.thinking_effort {
            provider_config.thinking_effort = effort.clone();
        }
        if let Some(enabled) = state.web_search {
            provider_config.web_search = enabled;
        }
    }

    // 1. 用户消息落盘 + 通知 UI，并应用这条消息自带的注入（Reminder 轮次没有
    // 用户消息，只跑查询）。
    if let Some(user_message) = user_message {
        append_user_message(core, session_id, &project, state, user_message)?;
    }

    // 2. 轮次循环（`aiBegin` / `aiEnd` 每轮各一次，见 run_query_loop）。
    // `queryBegin` / `queryEnd` 归消费循环（`run_consumer`）所有：一轮用户消息里
    // 可能包含多个 LLM 轮次（含 reminder 追问），它们同属一次 consumer，只发一对。
    let messages_before_query = state.lock().unwrap().messages.len();
    let result = run_query_loop(core, session_id, &project, state, &provider_config);
    // 对齐 `QueryEngine.runQuery` 收尾：本轮最后一条 assistant 回复「像话没说完」时，
    // 记一条 pendingReminder，下一轮消费循环把它作为 silent 用户消息注入。
    if result.is_ok() {
        update_pending_reminder(state, messages_before_query);
    }
    // `conversationListChanged` 已由每次落盘（`announce_message_appended`）发出，
    // 这里不再补发（收尾不发该事件）。
    result
}

/// Reminder 消息（对齐 `QueryEngine.flushReminder` 的 `reminderMsg`）：
/// `silent` / `origin=agent` 的 user 消息。会落盘进 `<sid>.jsonl` 并计入
/// `messageCount`（由 `persist_reminder` 负责），模型可见，UI 消息流与回放不展示。
///
/// 工具自己产出的 reminder（Bash 的 `sed` 读 / 改文件提醒，经 `newMessages` 注入）也用
/// 本函数构造，reminder 的形态只有一份。
pub(crate) fn build_reminder_message(content: &str) -> Value {
    json!({
        "type": "user",
        "message": { "role": "user", "content": content },
        "uuid": format!("reminder_{}", util::now_millis()),
        "timestamp": util::now_millis(),
        "silent": true,
        "origin": "agent",
    })
}

/// 自动消息 From 头的工作区身份（specs/063 FR-002，单一派生点）：
/// - 回投方向（发起方 Core）：消息来自远程子代理，登记表给出它的目标工作区身份；
/// - 追加方向（目标工作区 Core）：消息来自发起方会话，落点会话 `creator` 的
///   `workspaceId` 是唯一事实（creator 指回 from 会话才算，防止误配）。
/// 两个方向按构造互斥，先后顺序只影响可读性。
pub(crate) fn from_workspace_identity(
    core: &Core,
    landing_session_id: &str,
    from_session_id: &str,
) -> Option<String> {
    crate::subagent::remote_workspace_of(from_session_id).or_else(|| {
        let state = core.session_if_exists(landing_session_id)?;
        let guard = state.lock().unwrap();
        match &guard.creator {
            SessionCreator::Agent {
                workspace_id: Some(workspace),
                session_id,
            } if session_id == from_session_id => Some(workspace.clone()),
            _ => None,
        }
    })
}

/// 自动消息（后台 Bash 完成通知 / 子代理 Reply）对应的 user 消息
/// （对齐 `QueryEngine.buildAgentReplyMessage`）。
///
/// 与 reminder 不同：它会**展示**在 UI 上，也会落盘进 `<sid>.jsonl`，
/// 因此不带 `silent` 标记。
pub(crate) fn build_auto_message(core: &Core, session_id: &str, item: &AgentMessage) -> Value {
    let mut message = json!({
        "type": "user",
        "message": { "role": "user", "content": item.content },
        "uuid": util::unique_id("agent_reply"),
        "timestamp": util::now_millis(),
    });
    if let Some(object) = message.as_object_mut() {
        object.insert("origin".to_string(), json!(item.origin));
        if item.origin != "bash" {
            // 子代理回复额外带 agentId 与 From 头（UI 显示 host:agent:<id>）
            object.insert("agentId".to_string(), json!(item.from_session_id));
            // specs/023：跨工作区子代理的 From 头用目标工作区身份（本进程不知道那台机器），
            // 并带上 `workspaceId` 供 UI 跨工作区跳转；specs/063：发起方的追加消息在
            // 目标工作区 Core 里按落点会话 creator 的 workspaceId 同构派生。
            let remote_workspace = from_workspace_identity(core, session_id, &item.from_session_id);
            let source = match &remote_workspace {
                Some(workspace) => format!("{workspace}:agent:{}", item.from_session_id),
                None => agent_source_info(&item.from_session_id),
            };
            let mut meta = json!({ "param": source, "type": "from" });
            if let Some(workspace) = remote_workspace {
                meta["workspaceId"] = json!(workspace);
            }
            object.insert("_meta".to_string(), meta);
        }
    }
    message
}

/// 子代理回复的来源位置（对齐 `QueryEngine.getAgentSourceInfo`）：
/// `hostname:agent:<agentId>`；拿不到主机名时退化为 `#<agentId>`。
pub(crate) fn agent_source_info(agent_id: &str) -> String {
    let hostname = std::env::var("COMPUTERNAME")
        .ok()
        .filter(|value| !value.is_empty())
        .or_else(|| {
            std::env::var("HOSTNAME")
                .ok()
                .filter(|value| !value.is_empty())
        });
    match hostname {
        Some(hostname) => format!("{hostname}:agent:{agent_id}"),
        None => format!("#{agent_id}"),
    }
}

/// 消费循环即将空转时的兜底提醒（对齐 `QueryEngine.maybeRemindBackgroundTasks`）：
/// 本会话仍有满足门槛的运行中后台任务
/// （`bash_task::qualifies_fallback_reminder`：距上次访问满 3 分钟，或命令含 sleep
/// 且本任务还没兜底过）→ 生成一条 reminder 让 LLM 二选一（不再需要的执行 kill 命令 /
/// 都还需要就直接结束本轮等通知，不要 sleep 轮询）。
/// 不满门槛的任务不进列表（刚起 / 刚被周期提醒报告过）；全部不满足时本次不投递
/// （任务留着，后续查询结束再按当时距上次访问的时长判定）。
///
/// 消费循环收尾本身也是一次「访问」：无论本次是否兜底，都把本会话运行中任务的
/// `last_accessed_ms` 刷成当前时刻（`ReminderEntry.last_accessed_ms`）；本次投递的任务
/// 同时登记 `fallback_reminded`，sleep 豁免不再重复命中。
///
/// 另外，由 reminder 拉起的那一轮消费（`SessionState.reminder_driven_run`）直接跳过本
/// 函数：提醒不再接力。
///
/// 与周期提醒（`deliver_background_reminder` / `tick_background_reminders`）的分工：
/// 本条是查询刚结束时的一次性兜底；周期提醒在空闲满 5min 后按 5 / 10 / 20 / 30min
/// 档位持续汇报进度。
pub(crate) fn background_reminder(session_id: &str, state: &mut SessionState) -> Option<String> {
    let now_ms = util::now_millis();
    let running = bash_task::running_tasks_for_session(session_id);
    let mut tasks: Vec<bash_task::RunningTask> = Vec::new();
    for task in &running {
        let entry = state
            .reminder_entries
            .entry(task.task_id.clone())
            .or_insert_with(|| ReminderEntry {
                clock: bash_task::ReminderClock::default(),
                last_tick_ms: now_ms,
                last_accessed_ms: task.start_time,
                fallback_reminded: false,
            });
        if bash_task::qualifies_fallback_reminder(
            entry.last_accessed_ms,
            &task.command,
            entry.fallback_reminded,
            now_ms,
        ) {
            tasks.push(task.clone());
        }
    }
    // 查询结束即一次「访问」：先刷新再入队，提醒触发的查询结束后不会被再次兜底。
    for task in &running {
        if let Some(entry) = state.reminder_entries.get_mut(&task.task_id) {
            entry.last_accessed_ms = now_ms;
        }
    }
    // 本次投递的任务登记「已兜底」：sleep 豁免每个任务只走一次。
    for task in &tasks {
        if let Some(entry) = state.reminder_entries.get_mut(&task.task_id) {
            entry.fallback_reminded = true;
        }
    }
    if tasks.is_empty() {
        return None;
    }

    // specs/069：RemoteBash 后台任务没有发起方可见的 pid / kill 命令，且没有部分输出；
    // 本地 Bash 任务条目与指令保持原样。
    let has_remote = tasks.iter().any(|task| task.target_workspace_id.is_some());
    let has_local = tasks.iter().any(|task| task.target_workspace_id.is_none());
    let lines = tasks
        .iter()
        .map(|task| {
            let command_part = if !task.command.is_empty() && task.command != task.description {
                format!(" — `{}`", task.command)
            } else {
                String::new()
            };
            if let Some(target) = &task.target_workspace_id {
                return format!(
                    "- {} (workspace {}): {}{}",
                    task.task_id, target, task.description, command_part
                );
            }
            let kill_part = if cfg!(windows) {
                format!("\n  kill: taskkill /T /F /PID {}", task.pid)
            } else {
                format!("\n  kill: kill {}", task.pid)
            };
            format!(
                "- {} (pid {}): {}{}{}",
                task.task_id, task.pid, task.description, command_part, kill_part
            )
        })
        .collect::<Vec<_>>()
        .join("\n");

    let header = if has_remote {
        format!(
            "You still have {} background command(s) running:",
            tasks.len()
        )
    } else {
        format!(
            "You still have {} background bash command(s) running:",
            tasks.len()
        )
    };
    let mut message = vec![
        "<reminder>".to_string(),
        header,
        lines,
        String::new(),
        "Review them once and act accordingly:".to_string(),
    ];
    if has_local {
        message.push(
            "- If any of them is no longer needed, run the \"kill:\" command shown next to it (already adapted to this OS)."
                .to_string(),
        );
    }
    if has_remote {
        message.push(
            "- If a task running in another workspace is no longer needed, stop it by aborting the session or closing the conversation."
                .to_string(),
        );
    }
    message.push(
        "- If all of them are still needed, do NOT sleep, poll, or repeatedly check their output. Simply finish this turn and wait — you will be notified automatically when a background command completes."
            .to_string(),
    );
    message.push("</reminder>".to_string());
    Some(message.join("\n"))
}

/// 本轮结束后计算 `pendingReminder`（对齐 `QueryEngine.runQuery` 的收尾判定）。
///
/// - 最后一条 assistant 没有 tool_use 且 `stop_reason` 非空且不是 `end_turn` →
///   「回复未完成」提醒；
/// - 最后一条 assistant 没有 tool_use 且 `stop_reason === 'end_turn'`，正文以冒号
///   （半角 `:` / 全角 `：`）结尾 → 「像是要调用工具却没调用」提醒。
///
/// 用户中断时不注入（abort 后直接 break，收尾判定不执行）。
pub(crate) fn update_pending_reminder(
    state: &Arc<Mutex<SessionState>>,
    messages_before_query: usize,
) {
    let mut state = state.lock().unwrap();
    if state.cancel.load(Ordering::Relaxed) {
        return;
    }
    let start = messages_before_query.min(state.messages.len());
    let assistant = state.messages[start..]
        .iter()
        .rev()
        .find(|message| message.get("type").and_then(Value::as_str) == Some("assistant"))
        .cloned();
    let Some(assistant) = assistant else {
        return;
    };
    let content = assistant
        .get("message")
        .and_then(|inner| inner.get("content"))
        .and_then(Value::as_array);
    let has_tool_use = content
        .map(|blocks| {
            blocks
                .iter()
                .any(|block| block.get("type").and_then(Value::as_str) == Some("tool_use"))
        })
        .unwrap_or(false);
    if has_tool_use {
        return;
    }
    let stop_reason = assistant
        .get("message")
        .and_then(|inner| inner.get("stop_reason"))
        .and_then(Value::as_str);
    match stop_reason {
        Some(reason) if !reason.is_empty() && reason != "end_turn" => {
            state.pending_reminder = Some(format!(
                "<reminder>Your previous response stopped (stop_reason: {reason}), and did not \
                 complete fully. Please continue from where you left off, including any incomplete \
                 tool calls or text.</reminder>"
            ));
        }
        Some("end_turn") => {
            let last_text = content
                .and_then(|blocks| {
                    blocks
                        .iter()
                        .rev()
                        .find(|block| block.get("type").and_then(Value::as_str) == Some("text"))
                })
                .and_then(|block| block.get("text"))
                .and_then(Value::as_str)
                .unwrap_or("");
            // JS trim 去的是 ECMAScript 空白
            // （含 U+FEFF、不含 U+0085），不能用 Rust `str::trim_end`。
            let trimmed = crate::util::js_trim_end(last_text);
            if trimmed.ends_with(':') || trimmed.ends_with('：') {
                state.pending_reminder = Some(
                    "<reminder>You ended your response with a colon (\":\" or \"：\"), which \
                     suggests you intended to continue with a tool call, but didn't actually invoke \
                     any tool. Please think about what tool you need to call next and make the \
                     appropriate tool call to complete the user's request.</reminder>"
                        .to_string(),
                );
            }
        }
        _ => {}
    }
}

/// 被中断的工具结果文案
///
/// `AskUserQuestion` 被用户取消时也复用它（`docs/features/ask-user-question.md` FR-003）：
/// 取消是「本轮中断」而不是工具失败，文案与其它中断结果同一份。
pub(crate) const INTERRUPTED_MESSAGE: &str = "Command was interrupted";

/// 用户中断文案
pub(crate) const USER_INTERRUPTED_MESSAGE: &str = "*User Interrupted*";

/// 子代理被取消的回报正文（落盘 / 进上下文的英文常量，
/// `docs/features/abort-button.md` FR-002）：
/// `Sub-agent <id> was canceled by the user and will not reply`，有描述时附
/// ` (<description>)` 供创建者消歧。创建者据此知道「不必再等这个子代理」。
pub(crate) fn sub_agent_cancel_notice(sub_session_id: &str, description: Option<&str>) -> String {
    let suffix = description
        .filter(|value| !value.is_empty())
        .map(|value| format!(" ({value})"))
        .unwrap_or_default();
    format!("Sub-agent {sub_session_id}{suffix} was canceled by the user and will not reply")
}

/// 构造工具流式进度回调：把 `BashProgress` 转成 `toolProgress` 帧
/// 。
pub(crate) fn tool_progress_emitter(
    core: Arc<Core>,
    session_id: String,
    tool_use_id: String,
) -> Arc<dyn Fn(tools::BashProgress) + Send + Sync> {
    Arc::new(move |progress: tools::BashProgress| {
        core.emit(json!({
            "type": "toolProgress",
            "sessionId": session_id,
            "toolUseId": tool_use_id,
            "progress": {
                "type": "bash_progress",
                "output": progress.output,
                "fullOutput": progress.full_output,
                "elapsedTimeSeconds": progress.elapsed_time_seconds,
                "totalLines": progress.total_lines,
                "totalBytes": progress.total_bytes,
                // `taskId` 键不写（序列化时它会被丢掉）
                "timeoutMs": progress.timeout_ms,
            },
        }));
    })
}

/// LLM 调用失败时给用户看的系统消息（模板逐字锁定）
pub(crate) fn llm_error_message(error: &str) -> String {
    // 宿主环境未就绪时的兜底目录名用 `DEFAULT_CONFIG_DIR_NAME`（project.json 的
    // `configDir`，自带前导点）：换成一个不带点的名字，文案里的路径会缺前导点。
    let config_dir = config::host_environment()
        .map(|env| env.config_dir_name)
        .unwrap_or_else(|| config::DEFAULT_CONFIG_DIR_NAME.to_string());
    format!(
        "❌ **LLM API Error**\n\n```\n{error}\n```\n\nPlease check your API configuration in `~/{config_dir}/settings.json`."
    )
}

/// 上报一条一次性通知（`docs/hosts/webview-ui.md` 第 11 节）：先记进 `meta.json`
/// 的 `onceMessage`（一个对话至多一条，后到的覆盖先到的），再发 `message` 事件。
///
/// `kind` 是通知的类别标记（如 `Some("llmError")` = LLM 失败通知，UI 据此渲染重试
/// 按钮；`Some("userInterrupted")` = 用户中断通知，UI 据此渲染「继续」文本），随消息
/// JSON 整份写进 `meta.json`——重开对话恢复到末位时标记仍在；`None` 即不带类别的普通
/// once 通知。
///
/// 通知本体不进 `<sid>.jsonl`、内存消息列表与 LLM 上下文——它只是时间线末位的提示，
/// 重开对话时由 UI 从 meta 追加回末位。meta 写入失败只记日志：提示本身仍要到达 UI，
/// 落盘是「重开还能看到」的尽力而为，不是事件的前置条件。
pub(crate) fn emit_once_notice(
    core: &Arc<Core>,
    session_id: &str,
    content: &str,
    kind: Option<&str>,
) {
    let mut message = json!({ "role": "system", "content": content });
    if let Some(kind) = kind {
        message["noticeKind"] = json!(kind);
    }
    match core.project_of(session_id) {
        Ok(project) => {
            if let Err(error) = history::save_once_message(session_id, &project, &message) {
                eprintln!("[core] save once message failed: {error}");
            }
        }
        Err(error) => eprintln!("[core] save once message skipped: {error}"),
    }
    let mut data = message;
    data["once"] = json!(true);
    core.emit(json!({ "type": "message", "sessionId": session_id, "data": data }));
}

/// 上报 `*User Interrupted*` 一次性通知（`docs/hosts/webview-ui.md` 第 11 节）。
///
/// 只记 meta 与 UI 事件，不落 `<sid>.jsonl`、不进内存消息列表：中断提示是
/// 「本轮收尾」的瞬时事实，用户看到即可；重开 / 刷新会话由 meta 恢复到末位，
/// 历史里不该出现它（不推进 `last_uuid`，不影响下一轮请求的上下文组装）。
pub(crate) fn emit_user_interrupted(
    core: &Arc<Core>,
    session_id: &str,
    state: &Arc<Mutex<SessionState>>,
) {
    // 静默中止（业务主动结束，如 spin 子代理首次 Reply 后停止自身）：
    // 不向 UI 回显中断消息、不落盘系统消息，直接结束：
    // 回显收敛在本函数，一处检查覆盖全部收尾点。
    if state.lock().unwrap().silent_abort {
        return;
    }
    emit_once_notice(
        core,
        session_id,
        USER_INTERRUPTED_MESSAGE,
        Some("userInterrupted"),
    );
}

/// 把内存中尚未落盘的消息按顺序补写。
///
/// 目前只有崩溃恢复补出的合成 `tool_result` 会走这里：`ensure_tool_results` 把它加进
/// 内存但不落盘，下一次持久化时机（用户消息 / 排队消息 / reminder / 下一轮请求前）
/// 按原始顺序补写，且使用消息自带的 `parentUuid`（指向包含对应 tool_use 的 assistant），
/// 避免合成恢复消息落盘后成为自引用节点、在 BFS 建链时把后续消息整条孤立。
pub(crate) fn persist_unpersisted_messages(
    core: &Arc<Core>,
    session_id: &str,
    project: &str,
    state: &Arc<Mutex<SessionState>>,
) -> Result<(), String> {
    loop {
        let message = {
            let state = state.lock().unwrap();
            if state.persisted_count >= state.messages.len() {
                None
            } else {
                Some(state.messages[state.persisted_count].clone())
            }
        };
        let Some(message) = message else {
            break;
        };
        // 消息自带 parentUuid 时优先（对齐 `resolvePersistParentUuid`）
        let own_parent = message
            .get("parentUuid")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(|value| value.to_string());
        let parent = {
            let state = state.lock().unwrap();
            own_parent.or_else(|| state.last_uuid.clone())
        };
        let uuid = history::append_message(session_id, project, &message, parent.as_deref())?;
        let mut state = state.lock().unwrap();
        state.last_uuid = Some(uuid);
        state.persisted_count += 1;
        drop(state);
        // 每落盘一条消息各发一次列表变化，
        // 并刷新 `meta.json` 的 `messageCount`（补写的是自动消息，不刷 `updatedAt`）。
        announce_message_appended(core, session_id, project, false);
    }
    Ok(())
}

/// 追加一条消息到内存与磁盘（不发事件、不刷 `meta.json`）。
///
/// 写入前先补写内存里尚未落盘的消息，保证磁盘顺序：恢复消息在前、新消息在后。
/// 落盘一条消息（`ui_event.rs` 的回退回执等宿主侧收尾走这里）。
///
/// 与内部 `persist_message` 同一实现：一份写入点，不复制第二份追加逻辑。
pub(crate) fn persist_public_message(
    core: &Arc<Core>,
    session_id: &str,
    project: &str,
    state: &Arc<Mutex<SessionState>>,
    message: &Value,
) -> Result<String, String> {
    persist_message(core, session_id, project, state, message)
}

pub(crate) fn persist_message(
    core: &Arc<Core>,
    session_id: &str,
    project: &str,
    state: &Arc<Mutex<SessionState>>,
    message: &Value,
) -> Result<String, String> {
    persist_unpersisted_messages(core, session_id, project, state)?;
    let parent = state.lock().unwrap().last_uuid.clone();
    let uuid = history::append_message(session_id, project, message, parent.as_deref())?;
    {
        let mut state = state.lock().unwrap();
        state.messages.push(message.clone());
        state.last_uuid = Some(uuid.clone());
        state.persisted_count = state.messages.len();
    }
    Ok(uuid)
}

/// 落盘一条消息后的统一收尾：
/// 更新 `meta.json` 的 `messageCount`（`userInitiated` 时同时刷 `updatedAt`），
/// 并广播 `conversationListChanged`——每追加一条消息就发一次，让侧栏
/// 消息数在对话进行中实时更新（不是每轮只发一次）。
pub(crate) fn announce_message_appended(
    core: &Arc<Core>,
    session_id: &str,
    project: &str,
    user_initiated: bool,
) {
    let (creator, storage) = {
        match core.session_if_exists(session_id) {
            Some(state) => {
                let state = state.lock().unwrap();
                (state.creator.clone(), state.storage)
            }
            // 会话状态不存在（尚无引擎）按用户会话兜底：touch 兜底建档只可能命中
            // 用户路径（子代理 meta 由创建方预建，不会走到 ENOENT）
            None => (SessionCreator::User, WorkViewStorage::Workspace),
        }
    };
    if let Err(error) =
        history::touch_metadata(session_id, project, user_initiated, &creator, storage)
    {
        eprintln!("[core] touch metadata failed: {error}");
    }
    core.emit(json!({ "type": "conversationListChanged" }));
}

/// 落盘一条用户消息。
///
/// 命令消息（`/xxx`）宿主不乐观回显，由这里在「真正进入上下文」时补发气泡；
/// `_needsUINotification` 只服务这次补发，先摘掉再落盘，避免 UI 专用标记写进 JSONL
/// 。
pub(crate) fn persist_user_message(
    core: &Arc<Core>,
    session_id: &str,
    project: &str,
    state: &Arc<Mutex<SessionState>>,
    user_message: &Value,
    user_initiated: bool,
) -> Result<(), String> {
    let mut stripped = None;
    if user_message
        .get("_needsUINotification")
        .and_then(Value::as_bool)
        == Some(true)
    {
        let mut owned = user_message.clone();
        if let Some(object) = owned.as_object_mut() {
            object.remove("_needsUINotification");
        }
        stripped = Some(owned);
    }
    let user_message = stripped.as_ref().unwrap_or(user_message);
    if stripped.is_some() {
        emit_user_message_to_ui(core, session_id, user_message);
    }
    persist_message(core, session_id, project, state, user_message)?;
    emit_highlight_languages(core, user_message);
    // 标题 / `meta.json` 建档必须先于 `touch_metadata`：后者在 meta 缺失时
    // 会用不含 title 的兜底对象建档，抢先建档会让首条消息的标题丢失。
    update_title_if_needed(core, session_id, project);
    announce_message_appended(core, session_id, project, user_initiated);
    Ok(())
}

/// 落盘一条 Reminder（silent / `origin=agent` 的自动消息）。
///
/// 落盘失败不阻塞本轮：仍然进内存上下文。
pub(crate) fn persist_reminder(
    core: &Arc<Core>,
    session_id: &str,
    state: &Arc<Mutex<SessionState>>,
    content: &str,
) {
    let reminder = build_reminder_message(content);
    match core.project_of(session_id) {
        Ok(project) => match persist_message(core, session_id, &project, state, &reminder) {
            Ok(_) => {
                emit_highlight_languages(core, &reminder);
                // 系统自动消息：不刷新 `updatedAt`
                announce_message_appended(core, session_id, &project, false);
            }
            Err(error) => {
                state.lock().unwrap().messages.push(reminder);
                eprintln!("[core] persist reminder failed: {error}");
            }
        },
        Err(error) => {
            state.lock().unwrap().messages.push(reminder);
            eprintln!("[core] resolve project for reminder failed: {error}");
        }
    }
}

/// 落盘一条自动消息（子代理 Reply / 后台 Bash 完成通知）并上报 UI
/// 。
///
/// 落盘失败不阻塞本轮：仍然进内存上下文。
pub(crate) fn persist_auto_message(
    core: &Arc<Core>,
    session_id: &str,
    state: &Arc<Mutex<SessionState>>,
    item: &AgentMessage,
) {
    let message = build_auto_message(core, session_id, item);
    match core.project_of(session_id) {
        Ok(project) => match persist_message(core, session_id, &project, state, &message) {
            Ok(_) => {
                emit_highlight_languages(core, &message);
                // 系统自动消息：不刷新 `updatedAt`
                announce_message_appended(core, session_id, &project, false);
            }
            Err(error) => {
                state.lock().unwrap().messages.push(message);
                eprintln!("[core] persist agent message failed: {error}");
            }
        },
        Err(error) => {
            state.lock().unwrap().messages.push(message);
            eprintln!("[core] resolve project for agent message failed: {error}");
        }
    }
    // UI 上报（对齐 `QueryEngine.notifyAgentReplyToUI`）：
    // - `bash`：纯文本（含 ANSI 颜色），不渲染 markdown；
    // - `agent`：markdown + From 头（`param` 是 `host:agent:<id>`）。
    let data = if item.origin == "bash" {
        json!({ "role": "user", "content": item.content, "origin": "bash" })
    } else {
        let source = agent_source_info(&item.from_session_id);
        json!({
            "role": "user",
            "content": item.content,
            "param": source,
            "origin": "agent",
            "meta": { "param": source, "type": "from" },
        })
    };
    core.emit(json!({ "type": "message", "sessionId": session_id, "data": data }));
}

/// spin 模式下把子代理 Reply 写进主会话上下文并落盘。
///
/// 消息带 `silent` 标记：进上下文、写 `<sid>.jsonl`，但**不发** `message` 事件、
/// 回放时不展示（`replay.rs` 过滤 `silent`）、不通知 UI。落盘失败不阻塞：仍进内存上下文。
pub(crate) fn persist_spin_reply(
    core: &Arc<Core>,
    session_id: &str,
    state: &Arc<Mutex<SessionState>>,
    content: &str,
    from_session_id: &str,
) {
    let item = AgentMessage {
        content: content.to_string(),
        origin: "agent".to_string(),
        from_session_id: from_session_id.to_string(),
    };
    let mut message = build_auto_message(core, session_id, &item);
    if let Some(object) = message.as_object_mut() {
        object.insert("silent".to_string(), json!(true));
    }
    match core.project_of(session_id) {
        Ok(project) => match persist_message(core, session_id, &project, state, &message) {
            Ok(_) => {
                emit_highlight_languages(core, &message);
                // 系统自动消息：不刷新 `updatedAt`
                announce_message_appended(core, session_id, &project, false);
            }
            Err(error) => {
                state.lock().unwrap().messages.push(message);
                eprintln!("[core] persist spin reply failed: {error}");
            }
        },
        Err(error) => {
            state.lock().unwrap().messages.push(message);
            eprintln!("[core] resolve project for spin reply failed: {error}");
        }
    }
}

/// 一批排队消息。
pub(crate) enum QueuedBatch {
    /// 重试批次（specs/036 FR-003）：无用户消息、不落盘，以既有上下文直接重跑
    /// 一轮查询（`run_turn(None)` 的 Reminder 同款形态）。只在会话空闲时受理，
    /// 弹出时不可能与真实消息批次并存。
    Retry,
    /// Reminder 优先；同时有待处理用户消息时并入同一轮（reminder 在前、用户消息在末尾）。
    Reminder {
        content: String,
        user_message: Option<QueuedUserMessage>,
    },
    /// 自动消息（子代理 Reply / 后台 Bash 通知）+ 用户消息合并：自动消息先追加、
    /// 用户消息放末尾，保证同一轮 LLM 按序看到。
    AutoMessages {
        messages: Vec<AgentMessage>,
        user_message: Option<QueuedUserMessage>,
    },
    /// 纯用户消息。
    Message(QueuedUserMessage),
}

/// 轮次边界：队首消息是内置命令时取出并返回，由调用方就地执行。
///
/// 必须在 `take_queued_batch` **之前**判断：批次会把 reminder 与用户消息并成一条，
/// 先取批次再执行命令会连 reminder 一起丢掉（`docs/features/user-message-pipeline.md`
/// FR-002）。
pub(crate) fn take_pending_builtin(
    state: &Arc<Mutex<SessionState>>,
) -> Option<crate::commands::BuiltinInvocation> {
    let mut guard = state.lock().unwrap();
    // Reply 已收尾的子代理不再受理用户输入：命令同样不执行
    if guard.sub_agent_reply_called {
        return None;
    }
    let queued = guard.pending_user_message.as_ref()?;
    if queued.builtin.is_none() {
        return None;
    }
    let queued = guard.pending_user_message.take()?;
    queued.builtin
}

/// 从队列取一批待消费消息（消费优先级）：
/// Reminder > (Agent + 用户合并) > 纯用户 > 纯 Agent。
///
/// 唯一的出队口，轮次边界与查询中途 flush 共用。**唯一的时机差异**：内置命令
/// （`/spin` 等会改会话流程的命令）只在轮次边界消费——`allow_builtin = false` 时
/// 这类消息留在队列里等本轮结束。其余处置（`@` reminder、`/skill` 注入）随消息
/// 自带，两个出口一样（`docs/features/user-message-pipeline.md` FR-002）。
pub(crate) fn take_queued_batch(state: &Arc<Mutex<SessionState>>) -> Option<QueuedBatch> {
    let mut guard = state.lock().unwrap();
    // Reply 已调用的子代理：用户队列就地丢弃——对话进入收尾，不再受理补充输入
    // （docs/features/user-message-pipeline.md 第 3.3 节）。自动消息与 Reminder 照常
    // 排空：收尾轮的 tool_result / 催办仍要走完。丢弃必须落在本函数：消费循环的
    // 轮次边界与 LLM 请求前的 `flush_queued_messages` 共用这一处出队，没有绕过路径。
    if guard.sub_agent_reply_called {
        guard.pending_user_message = None;
    }
    // 重试批次最优先：它只在空闲时受理（`on_query_retry_requested` 的守卫），弹出时
    // 队列必空——顺序无实际歧义，放最前只是让「无消息轮次」一眼可辨。
    if guard.pending_retry {
        guard.pending_retry = false;
        return Some(QueuedBatch::Retry);
    }
    // 内置命令不从这里出队：它由 `take_pending_builtin` 在轮次边界单独取出并就地
    // 执行（改会话流程的命令不能在中途生效）。留在这里会让「等待执行的命令」混进
    // 普通批次，也让中途 flush 有机会把它带进上下文。
    let has_user_message = guard
        .pending_user_message
        .as_ref()
        .map(|queued| queued.builtin.is_none())
        .unwrap_or(false);
    let has_agent_messages = !guard.agent_messages.is_empty();

    if let Some(content) = guard.pending_reminder.take() {
        // 若同时有待处理的用户消息，并入同一轮（reminder 在前、用户消息在末尾）：
        // 只 flush reminder 会让这一轮 LLM 已经带上用户消息并响应一次，随后用户消息
        // 又被移到末尾单独跑一轮 → 用户消息被重复响应。
        let user_message = if has_user_message {
            guard.pending_user_message.take()
        } else {
            None
        };
        return Some(QueuedBatch::Reminder {
            content,
            user_message,
        });
    }
    if has_user_message && has_agent_messages {
        let user_message = guard.pending_user_message.take();
        let messages = guard.agent_messages.drain(..).collect();
        return Some(QueuedBatch::AutoMessages {
            messages,
            user_message,
        });
    }
    if has_user_message {
        return guard.pending_user_message.take().map(QueuedBatch::Message);
    }
    if has_agent_messages {
        let messages = guard.agent_messages.drain(..).collect();
        return Some(QueuedBatch::AutoMessages {
            messages,
            user_message: None,
        });
    }
    None
}

/// 把排队中的消息并入上下文。
///
/// **每次 LLM 请求前**都会 flush 排队消息：多轮工具
/// 调用期间到达的用户消息 / 子代理回复 / Reminder，会在生成下一个 tool_use 之前进入
/// `mutableMessages`，而不是等整轮结束再单独起一轮。被 flush 的消息同步落盘
/// （`persistUnpersistedMessages`），因此这里逐条走与普通消息相同的落盘 / 标题 / 列表刷新路径
/// （用户消息的 `_userInitiated` 为真）。
///
/// 消息自带处置（`QueuedUserMessage`）：`@` reminder 与 `/skill` 注入在这里同样应用，
/// 与轮次边界的效果一致；只有内置命令被留在队列里等轮次边界
/// （`docs/features/user-message-pipeline.md` FR-002）。
pub(crate) fn flush_queued_messages(
    core: &Arc<Core>,
    session_id: &str,
    project: &str,
    state: &Arc<Mutex<SessionState>>,
) -> Result<(), String> {
    // 中途不可消费内置命令：会改会话流程（`/spin` 等）的命令只在轮次边界执行。
    while let Some(batch) = take_queued_batch(state) {
        match batch {
            QueuedBatch::Reminder {
                content,
                user_message,
            } => {
                persist_reminder(core, session_id, state, &content);
                if let Some(user_message) = user_message {
                    append_user_message(core, session_id, project, state, user_message)?;
                }
            }
            QueuedBatch::AutoMessages {
                messages,
                user_message,
            } => {
                for item in &messages {
                    persist_auto_message(core, session_id, state, item);
                }
                if let Some(user_message) = user_message {
                    append_user_message(core, session_id, project, state, user_message)?;
                }
            }
            QueuedBatch::Message(user_message) => {
                append_user_message(core, session_id, project, state, user_message)?;
            }
            QueuedBatch::Retry => {
                // 设计上不可达：重试批次只在会话空闲时受理（`on_query_retry_requested`
                // 的守卫），消费循环出队即消费；`flush_queued_messages` 只在轮次内
                // （`running = true`）执行，槽位此刻必空。空臂不是吞掉重试——重试
                // 不存在于该路径，无可并入的消息。
            }
        }
    }
    Ok(())
}

/// 一条已出队的用户消息进上下文：用户消息本身 + 它自带的注入（`@` reminder、`/skill`）。
///
/// 轮次边界（`run_turn`）与查询中途 flush 都走这里，保证同一条消息在两种时机下产生
/// 相同的上下文与落盘结果（`docs/features/user-message-pipeline.md` FR-002）。
pub(crate) fn append_user_message(
    core: &Arc<Core>,
    session_id: &str,
    project: &str,
    state: &Arc<Mutex<SessionState>>,
    queued: QueuedUserMessage,
) -> Result<(), String> {
    persist_user_message(core, session_id, project, state, &queued.message, true)?;
    // 1.5 Skill 注入：紧跟用户消息，注入一条 assistant tool_use + tool_result（技能正文）
    if let Some(injection) = queued.injection.skill {
        if let Err(error) = inject_skill_tool_use(core, session_id, project, state, &injection) {
            // 注入失败不中断流程，继续走 LLM query
            eprintln!("[core] Skill tool call error: {error}");
        }
    }
    // 1.6 `@` 工作区 reminder（specs/023 FR-008）：用户消息之后紧跟一条 silent 消息
    if let Some(reminder) = queued.injection.mention_reminder {
        persist_reminder(core, session_id, state, &reminder);
    }
    Ok(())
}
