//! Agent / Reply / Transfer 与子代理角色注册表（specs/020 / specs/028）。
//!
//! 由 `src/tools.rs` 声明为子模块；父模块与兄弟模块的条目经 `use super::…` 引入。

use super::*;
use serde_json::json;

// ==================== Agent / Reply ====================

/// `Agent` 工具：建子代理会话并把结果立刻交回 LLM（对齐 `AgentTool.call`）。
///
/// 真正的工作在引擎侧的后台线程里（`engine::run_sub_agent`）：跑消费循环 →
/// 检查是否调用过 `Reply` → 必要时注入 Reminder 重试。
/// 排队等待期间被中止的工具结果文案
pub(crate) const CANCEL_RESULT_MESSAGE: &str = "Tool was canceled due to abort";

// ==================== 子代理角色注册表（specs/020） ====================

/// 合法子代理角色（单一落点，specs/020 FR-001）：Agent 工具的执行侧校验、
/// 入参枚举（`tool_input::agent_fields`）、权限 deny 文案（`permission::base_check`）、
/// 系统提示词角色表（`prompt`）都从这里推导，禁止再各自写死名单。
pub(crate) const SUB_AGENT_ROLES: &[&str] = &["Master", "Explorer"];

/// 角色的 LLM 工具白名单；`None` = 不限（Master 与普通会话同款全量工具）。
///
/// 白名单含 `Reply`：子代理完成判定与 Reminder 都以「调用过 Reply」为基准
/// （`engine/subagent.rs` 的 `sub_agent_has_reply`），Reply 是生命周期设施，不是工作工具。
/// 非 Master 角色由引擎按白名单过滤工具清单（FR-002），并固定不联网 / 无 MCP
/// （FR-003）——工具集在会话创建时由角色一次确定，生命周期不变。
pub(crate) fn sub_agent_role_tools(role: &str) -> Option<&'static [&'static str]> {
    match role {
        // TodoWrite 也放行：Explorer 的找文件 / 读代码链路长，清单让它能自报进度
        // （`docs/features/todo-list.md` FR-005）。
        "Explorer" => Some(&["Read", "Glob", "Grep", "Reply", "TodoWrite"]),
        _ => None,
    }
}

/// `Agent` 工具：创建子代理。
pub(crate) fn run_agent(input: &Value, ctx: &ToolContext) -> ToolOutcome {
    let Some(prompt) = input.get("prompt").and_then(Value::as_str) else {
        return ToolOutcome::Error("prompt is required and must be a string".to_string());
    };
    let role = input.get("agentRole").and_then(Value::as_str).unwrap_or("");
    // 对齐 `isValidRole`：合法名单见 `SUB_AGENT_ROLES`
    if !SUB_AGENT_ROLES.contains(&role) {
        return ToolOutcome::Error(format!(
            "agentRole is required and must be one of: {}. Got: {role}",
            SUB_AGENT_ROLES.join(", ")
        ));
    }
    let Some(hooks) = ctx.subagent.as_ref() else {
        return ToolOutcome::Error("Agent: no sub-agent runtime available".to_string());
    };
    // `target`（specs/023）：缺省沿用当前策略；空串是入参错误，不静默当缺省。
    let target = match input.get("target") {
        None | Some(Value::Null) => None,
        Some(Value::String(value)) if value.is_empty() => {
            return ToolOutcome::Error("target must not be empty".to_string())
        }
        Some(Value::String(value)) => Some(value.clone()),
        Some(_) => return ToolOutcome::Error("target must be a string".to_string()),
    };
    if target.is_some() && !crate::config::cross_workspace_agent() {
        return ToolOutcome::Error(
            "current host does not support cross-workspace agents".to_string(),
        );
    }
    // 对齐 `input.description || (agentRole ? \`Agent: ${agentRole}\` : 'Sub-agent task')`
    let description = input
        .get("description")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("Agent: {role}"));

    // specs/005：并发槽位——建子代理前先取槽位；同父会话并行子代理超过
    // SUBAGENT_CONCURRENCY_LIMIT 时**不再在本调用内阻塞等待**，改为排队派生
    // （FIFO）：请求进队列、工具立刻返回，槽位空出后由引擎在后台自动创建——
    // 排队等待卡住的是主对话的轮次，等待对 LLM 毫无产出。等待期间随父会话
    // 取消标记退出（文案逐字锁定），不建子代理会话。
    // `ctx.cancel` 缺省（单测 / 未知调用方）时视为不取消。
    let cancel = ctx
        .cancel
        .clone()
        .unwrap_or_else(|| std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)));
    let request = SubAgentRequest {
        creator_session_id: ctx.session_id.clone(),
        prompt: prompt.to_string(),
        description: description.clone(),
        role: role.to_string(),
        target: target.clone(),
    };
    let dispatched = (hooks.spawn_queued)(request, cancel);
    match dispatched {
        Ok(SubAgentDispatch::Created(sub_session_id)) => {
            let workspace_line = match &target {
                Some(target) => format!("**Workspace**: `{target}`\n"),
                None => String::new(),
            };
            let text = format!(
                "✓ Agent [{role}] created\n\n\
                 Sub-agent created with ID: {sub_session_id}. Task: {description}\n\n\
                 **Sub-agent ID**: `{sub_session_id}`\n\
                 {workspace_line}\
                 The sub-agent will reply directly when done."
            );
            // specs/028 FR-006：跨工作区派发后注入 Transfer 详细 Usage reminder
            // （isMeta silent 消息，正文复用公共变量、对端 = 本次目标身份）；
            // 本机派发不注入。
            match &target {
                Some(target) => ToolOutcome::SuccessWithMessages {
                    text,
                    new_messages: vec![json!({
                        "type": "user",
                        "message": {
                            "role": "user",
                            "content": crate::prompt::transfer_reminder(target),
                        },
                        "uuid": format!("transfer_reminder_{}", crate::util::now_millis()),
                        "timestamp": crate::util::now_millis(),
                        "isMeta": true,
                    })],
                },
                None => ToolOutcome::Success(text),
            }
        }
        Ok(SubAgentDispatch::Queued) => {
            let text = format!(
                "⏳ Agent [{role}] queued\n\n\
                 Concurrency limit reached ({limit} running for this session). \
                 Task: {description}\n\n\
                 The sub-agent will be created automatically when a slot frees; \
                 no further action is needed.",
                limit = crate::subagent::SUBAGENT_CONCURRENCY_LIMIT,
            );
            ToolOutcome::Success(text)
        }
        Ok(SubAgentDispatch::Canceled) => ToolOutcome::Canceled(CANCEL_RESULT_MESSAGE.to_string()),
        // `call()` 抛错：由引擎补 `Error executing Agent: ` 前缀（对齐 `executeSingleTool`）。
        // spawn 失败时后台任务不会启动，槽位已由引擎侧归还
        Err(error) => ToolOutcome::Error(error),
    }
}

/// `Reply` 工具：把子代理的回复投递给目标会话（对齐 `ReplyTool.call`）。
pub(crate) fn run_reply(input: &Value, ctx: &ToolContext) -> ToolOutcome {
    let message = match input.get("message").and_then(Value::as_str) {
        Some(value) if !value.is_empty() => value.to_string(),
        _ => return reply_failure("Reply 工具需要提供一个有效的 message 字符串参数"),
    };
    // 调用者会话 id：`Reply` 的发送方，可能是子代理，也可能是普通（用户创建的）会话
    // ——后者只有在显式 `targetSessionId` 时才可能投递，因此不能假定它是子代理。
    let caller_session_id = ctx.session_id.clone();
    let explicit = input
        .get("targetSessionId")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty() && *value != "current_session");

    // 目标解析顺序（对齐 ReplyTool）：显式 targetSessionId → 注册表里的创建者
    // → 引擎的 upstreamSessionId（Rust 侧由 `parent_session_id` 承担同一角色）。
    let target_id = match explicit {
        Some(target) => target.to_string(),
        None => {
            if caller_session_id.is_empty() {
                return reply_failure(
                    "当前 session 未设置 sessionId，且未指定 targetSessionId。请提供 targetSessionId 或确认当前会话有正确的 sessionId",
                );
            }
            match crate::subagent::creator_of(&caller_session_id) {
                Some(creator) => creator,
                None => {
                    return reply_failure(&format!(
                        "当前会话 {caller_session_id} 不是子代理且没有上游会话（upstreamSessionId），请通过 targetSessionId 显式指定回复目标"
                    ))
                }
            }
        }
    };

    let Some(hooks) = ctx.subagent.as_ref() else {
        return reply_failure("no sub-agent runtime available");
    };
    match (hooks.deliver)(&target_id, &message, &caller_session_id) {
        Ok(()) => ToolOutcome::Success(message),
        // 引擎已按目标的真实归属给出可直接照做的文案（不存在 / 跨工作区子代理不可投递），
        // 这里只补「回复创建者不必传 targetSessionId」这一通用提示与调用者会话 id。
        Err(error) => reply_failure(&format!(
            "{error}。如果回复给创建者，请不要设置 targetSessionId 参数，默认会回复到创建者会话。当前会话 {caller_session_id}"
        )),
    }
}

/// `Reply` 失败：tool_result 文案是 `Reply 失败: <err>`、退出码 -1
/// （对齐 `ReplyTool.mapToolResultToToolResultBlockParam`）
pub(crate) fn reply_failure(error: &str) -> ToolOutcome {
    ToolOutcome::CommandFailed {
        text: format!("Reply 失败: {error}"),
        exit_code: -1,
    }
}

// ==================== Transfer（specs/028）====================

/// 结果文本里的路径明细行上限（specs/042 FR-003）：超过即只列前 N 条 +
/// 「还有 M 个文件」一行。卡片按同一上限展示，工具侧只做防爆
/// （specs/042-transfer-tool-card/plan.md 的「先补齐卡片需要的事实」）。
pub(crate) const TRANSFER_PATH_DETAIL_LIMIT: usize = 20;

/// 路径明细行（specs/042 FR-001 / FR-003）：统计行的**下一行**起，
/// 每行 `  - {rel}`；超出 `TRANSFER_PATH_DETAIL_LIMIT` 的尾部折叠成
/// `  ... and {M} more files`。统计行本身逐字不变（specs/042 非目标）。
pub(crate) fn format_transfer_paths(paths: &[String]) -> String {
    if paths.is_empty() {
        return String::new();
    }
    let shown = paths.len().min(TRANSFER_PATH_DETAIL_LIMIT);
    let mut text = String::new();
    for path in &paths[..shown] {
        text.push_str(&format!("\n  - {path}"));
    }
    if paths.len() > shown {
        text.push_str(&format!("\n  ... and {} more files", paths.len() - shown));
    }
    text
}

/// 视图端路径的派生（specs/056 FR-004）：真实路径 → 相对工作区根的 POSIX 相对路径。
///
/// `None` = 该路径落在工作区之外。叠加只覆盖工作区子树，工作区之外在视图里就是真实
/// 磁盘；把它当成视图路径会让 Core 读到视图之外的东西，因此调用方按工具错误拒绝
/// （与 `WorkViewState::io_path` 的越界语义同一条口径）。
///
/// 工作区根本身回空串（视图根的寻址形态），与 `check_view_relative` 的 `''` 约定一致。
pub(crate) fn transfer_view_relative(workspace: &std::path::Path, path: &str) -> Option<String> {
    let target = std::path::Path::new(path);
    let relative = target.strip_prefix(workspace).ok()?;
    let mut segments: Vec<String> = Vec::new();
    for segment in relative.components() {
        match segment {
            std::path::Component::CurDir => continue,
            std::path::Component::Normal(text) => segments.push(text.to_string_lossy().to_string()),
            // `..` / 根 / 前缀分量说明这条路径根本没被规整过：不猜它的落点，按越界拒绝
            _ => return None,
        }
    }
    Some(segments.join("/"))
}

/// `Transfer` 两端 target 的入参规则（specs/028 FR-001）：`sourceTarget` /
/// `destTarget` **有且只有一个为空**——不传、`null`、空串（含纯空白）都算空，
/// 空的那一端即发起会话所属工作区。
///
/// 规则只写在这一处：`validate_input`（跳过执行前的语义校验）、`run_transfer`
/// （执行前的同口径复查）与 `permission.rs`（不弹无效调用的确认框）都调它，
/// 三处看到的文案一致。返回规范化后的两端身份（`None` = 缺省端）。
///
/// 身份本身能否解析到打开的工作区、两端是否同一工作区，只有宿主知道
/// （`src/host/crossWorkspaceRouting.ts` 的 `resolveTransferEnds`）——Core 不比对
/// 身份形态，只管入参形状。
pub(crate) fn normalize_transfer_targets(
    input: &Value,
) -> Result<(Option<String>, Option<String>), String> {
    let read_target = |key: &str| -> Result<Option<String>, String> {
        match input.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(value)) if util::js_trim(value).is_empty() => Ok(None),
            Some(Value::String(value)) => Ok(Some(value.clone())),
            Some(_) => Err(format!("{key} must be a string")),
        }
    };
    let source_target = read_target("sourceTarget")?;
    let dest_target = read_target("destTarget")?;
    match (source_target, dest_target) {
        (Some(_), Some(_)) => Err(
            "exactly one of sourceTarget / destTarget must be empty: omit the end that is the current conversation's workspace"
                .to_string(),
        ),
        (None, None) => Err(
            "both sourceTarget and destTarget are empty: one of them must name the other open workspace (agent ID `hostname:path`); the end left empty is the current conversation's workspace"
                .to_string(),
        ),
        (source_target, dest_target) => Ok((source_target, dest_target)),
    }
}

/// `Transfer` 工具：跨工作区文件传输。
///
/// Core 只做入参校验、能力位检查与结果文本组装；两端解析守卫与搬运都在宿主
/// （`CoreRequest.crossWorkspaceTransferRequested`，engine 注入的 `TransferHook`）。
/// 取消：钩子在等待宿主期间轮询会话取消标记，命中即按「工具被中止」收尾
/// （FR-007；宿主侧在 abort 中转时已先行取消传输）。
pub(crate) fn run_transfer(input: &Value, ctx: &ToolContext) -> ToolOutcome {
    let read_path = |key: &str| -> Result<String, String> {
        match input.get(key) {
            Some(Value::String(value)) if !util::js_trim(value).is_empty() => Ok(value.clone()),
            Some(Value::String(_)) => Err(format!("{key} must not be empty")),
            Some(Value::Null) | None => Err(format!("{key} is required and must be a string")),
            Some(_) => Err(format!("{key} must be a string")),
        }
    };
    let source_path = match read_path("sourcePath") {
        Ok(value) => value,
        Err(error) => return ToolOutcome::Error(error),
    };
    let target_path = match read_path("targetPath") {
        Ok(value) => value,
        Err(error) => return ToolOutcome::Error(error),
    };
    // target 形态（有且只有一个为空）走公共规则；不合规是入参错误，不发给宿主
    let (source_target, dest_target) = match normalize_transfer_targets(input) {
        Ok(targets) => targets,
        Err(error) => return ToolOutcome::Error(error),
    };
    // specs/028 FR-005 / specs/068 FR-006：能力位约束工具暴露与执行；会话清单与提示词
    // 按能力位过滤，这里保留执行侧兜底（直接构造调用时仍报宿主不支持）。
    if !crate::config::cross_workspace_transfer() {
        return ToolOutcome::Error(
            "current host does not support cross-workspace transfer".to_string(),
        );
    }
    let Some(hook) = ctx.transfer.as_ref() else {
        return ToolOutcome::Error("Transfer: no transfer runtime available".to_string());
    };
    // 视图端判定（specs/056 FR-001 / FR-005）：三态在发送前就落地——`ViewUnavailable`
    // 直接报错，不把「隔离归属但视图坏了」的请求交给宿主去搬磁盘
    // （`docs/architecture/principles.md` 铁律 4.1）。
    let origin_in_view = match &ctx.work_view {
        WorkViewState::Workspace => false,
        WorkViewState::View(_) => true,
        WorkViewState::ViewUnavailable(reason) => {
            return ToolOutcome::Error(format!(
                "Transfer: the conversation's Overlay view is unavailable ({reason}); nothing was transferred"
            ));
        }
    };
    // 视图端的相对路径（specs/056 FR-002）：跨进程搬字节只能由 Core 代执行，因此请求带
    // 「会话 + 相对工作区根的路径」。非视图会话不算这份派生值——它们两端都走磁盘 / SFTP。
    let (source_relative, target_relative) = if origin_in_view {
        let cwd = std::path::Path::new(&ctx.cwd);
        let source = transfer_view_relative(cwd, &source_path);
        let target = transfer_view_relative(cwd, &target_path);
        // 两端都在工作区之外：视图只覆盖工作区子树，拿出界的路径会让 Core 去读真实磁盘
        // （FR-004），所以这里就拒绝，两端零写入
        if source.is_none() && target.is_none() {
            return ToolOutcome::Error(format!(
                "Transfer: paths must be inside the conversation workspace when it uses an Overlay view: {source_path} -> {target_path}"
            ));
        }
        (source, target)
    } else {
        (None, None)
    };
    let cancel_never = std::sync::atomic::AtomicBool::new(false);
    let cancel = ctx.cancel.as_deref().unwrap_or(&cancel_never);
    let request = TransferRequest {
        session_id: ctx.session_id.clone(),
        source_path,
        target_path,
        source_target,
        dest_target,
        origin_in_view,
        source_relative,
        target_relative,
    };
    match (hook)(request, cancel) {
        Ok(summary) => {
            let skipped = if summary.skipped_symlinks > 0 {
                format!(" (skipped {} symlinks)", summary.skipped_symlinks)
            } else {
                String::new()
            };
            // 统计行逐字不变（specs/042 非目标）：路径明细只能追加在它之后的独立行
            let mut text = format!(
                "✓ Transferred {} files ({}) from `{}` to `{}`{skipped}",
                summary.files,
                format_byte_size(summary.bytes),
                summary.source_workspace_id,
                summary.dest_workspace_id,
            );
            text.push_str(&format_transfer_paths(&summary.paths));
            ToolOutcome::Success(text)
        }
        Err(error) => {
            // 宿主按 abort 中转取消后回 `{ error: "transfer canceled" }`；
            // 此时取消标记已置位，按「工具被中止」收尾（FR-007）
            if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                ToolOutcome::Canceled(CANCEL_RESULT_MESSAGE.to_string())
            } else {
                ToolOutcome::Error(error)
            }
        }
    }
}

/// 字节数的人类可读形态（结果文本用；B / KB / MB / GB，一位小数）
pub(crate) fn format_byte_size(bytes: u64) -> String {
    const UNIT: f64 = 1024.0;
    let size = bytes as f64;
    if size >= UNIT.powi(3) {
        format!("{:.1} GB", size / UNIT.powi(3))
    } else if size >= UNIT.powi(2) {
        format!("{:.1} MB", size / UNIT.powi(2))
    } else if size >= UNIT {
        format!("{:.1} KB", size / UNIT)
    } else {
        format!("{bytes} B")
    }
}
