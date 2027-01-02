//! 查询循环：一轮 LLM 往返的编排（工具批次、权限、压缩、重试）。
//!
//! 由 `src/engine.rs` 声明为子模块；父模块与兄弟模块的条目经 `use super::…` 引入。

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use crate::bash_task;
use crate::compact;
use crate::config;
use crate::history;
use crate::llm::{LlmEvent, LlmRequest, Usage};
use crate::permission;
use crate::prompt;
use crate::tool_input;
use crate::util;

use super::command::*;
use super::consumer::*;
use super::*;

pub(crate) fn run_query_loop(
    core: &Arc<Core>,
    session_id: &str,
    project: &str,
    state: &Arc<Mutex<SessionState>>,
    provider: &config::ProviderConfig,
) -> Result<(), String> {
    // 工具清单 = 内置工具 + 该会话启用列表里的 MCP 服务器工具。
    // 联网搜索生效值（会话覆盖 → settings 默认，已并入 `provider.web_search`）
    // 决定 WebSearch / WebFetch 是否注入；MCP 工具不受影响。
    // specs/020 FR-002：非 Master 角色的会话在此之上按角色白名单过滤——
    // 一处过滤同时落实「无 `mcp__*`、不联网」（白名单外的工具一律不注入，
    // Bash / Edit 里）；Master 与普通会话白名单为 None，清单不变。
    let role_tools = state
        .lock()
        .unwrap()
        .sub_agent_role
        .as_deref()
        .and_then(crate::tools::sub_agent_role_tools);
    let all_tools: Vec<Value> = {
        let base: Vec<Value> = all_tool_definitions(session_id)
            .into_iter()
            .filter(|tool| {
                let name = tool.get("name").and_then(Value::as_str);
                match name {
                    Some("WebSearch") | Some("WebFetch") => provider.web_search,
                    // specs/068 FR-006：Transfer / RemoteBash 只在具备对应能力位的宿主
                    // （Electron）进入会话工具清单；提示词详情段跟随同一份清单拼接。
                    Some("Transfer") => config::cross_workspace_transfer(),
                    Some("RemoteBash") => config::cross_workspace_remote_bash(),
                    _ => true,
                }
            })
            .collect();
        match role_tools {
            Some(allow) => base
                .into_iter()
                .filter(|tool| {
                    tool.get("name")
                        .and_then(Value::as_str)
                        .map(|name| allow.contains(&name))
                        .unwrap_or(false)
                })
                .collect(),
            None => base,
        }
    };
    // 轮次上限：**普通会话恒为不限**。
    //
    // `settings.json` 里虽然声明了 `features.maxTurns`，但没有任何消费方
    // （只有类型声明）。因此不读该配置、不设上限。
    // 保留下面的 `max_turns` 判定，供后续迁入 Spin / Agent 时按子会话传入。
    let max_turns: Option<u64> = None;
    let mut turn_count: u64 = 0;
    loop {
        // 上一轮工具批收尾之后才到达的中止：
        // 这里在发起请求前拦下，同样上报 `*User Interrupted*`，不再进入下一轮。
        if state.lock().unwrap().cancel.load(Ordering::Relaxed) {
            emit_user_interrupted(core, session_id, state);
            return Ok(());
        }
        // 排队消息在**下一次 LLM 请求前**并入上下文：多轮工具调用期间到达的用户消息，
        // 会在生成下一个 tool_use 之前插入上下文，而不是等整轮结束再单独起一轮。
        flush_queued_messages(core, session_id, project, state)?;
        // 每轮 LLM 往返各发一次 aiBegin / aiEnd
        // 工具清单只受会话级联网搜索 / MCP 名单与角色白名单（Explorer）三条既有链路过滤。
        let tools = all_tools.clone();
        // `static_system_prompt` 整体替换组装结果；`system_prompt_prefix` 只在组装结果前
        // 加一段：Master 子代理 = 主对话同款提示词 +
        // 开头 `## Communication` 段。
        let (static_prompt, prompt_prefix, transfer_counterpart) = {
            let state = state.lock().unwrap();
            (
                state.static_system_prompt.clone(),
                state.system_prompt_prefix.clone(),
                state.transfer_counterpart.clone(),
            )
        };
        let base_prompt = match static_prompt {
            Some(prompt) => prompt,
            // PATH 解析失败会在这里成为整轮查询的错误（`docs/core/standalone-core.md` 第 3.2 节）
            None => {
                // specs/072 FR-010 / FR-011：启用服务器且其工具进入本会话清单时才拼 instructions
                let mcp_instructions = crate::mcp::instructions_for_tools(
                    &crate::mcp::instructions_for_session(session_id),
                    &tools,
                );
                prompt::build_system_prompt_with_mcp(
                    project,
                    &tools,
                    transfer_counterpart.as_deref(),
                    &mcp_instructions,
                )?
            }
        };
        let system_prompt = match prompt_prefix {
            Some(prefix) => format!("{prefix}\n\n{base_prompt}"),
            None => base_prompt,
        };

        // Auto compact 检查（含手动触发但被延后的压缩）。
        //
        // 位置：在**本轮读取消息之前**、`aiBegin` 之前。
        // 手动触发压缩时会话若非空闲会登记「待压缩」，这里把它当作「已达到需要压缩
        // 的条件」，与自动压缩走同一条安全路径。
        //
        // 上下文占用不含 tools 的增量估算（`tools` 传 `None`）；存量 / 增量口径见
        // `estimate_next_context_tokens`。
        {
            let context_token_count =
                estimate_next_context_tokens(state, session_id, project, &system_prompt, None);
            // 取走必须原子（`take_pending_compact`）：消费循环的队列排空分支也在消费
            // 同一条登记，各自「先查再清」会让同一次请求压两遍。
            let pending_compact = compact::take_pending_compact(session_id);
            let tracking = state.lock().unwrap().auto_compact_tracking.clone();
            let should_compact = pending_compact
                || compact::should_auto_compact(
                    tracking.as_ref(),
                    Some(context_token_count),
                    provider.context_window as u64,
                    provider.max_tokens as u64,
                );
            if should_compact {
                // 延后的手动压缩按 manual 记录边界（trigger = 'manual'）；自动压缩保持 'auto'
                let applied = compact::compact_and_apply_messages(
                    core,
                    session_id,
                    project,
                    state,
                    !pending_compact,
                    None,
                );
                if applied {
                    // 压缩会重建消息数组，`last_uuid` / `persisted_count` 已由
                    // `compact_and_apply_messages` 指向新的末尾消息
                    eprintln!("[core] compact: applied for session {session_id}");
                } else if pending_compact {
                    // 待压缩标记已清除但压缩提前返回（无可摘要内容）：补一次快照，
                    // 让 UI 从「准备压缩」还原为用量文本
                    core.emit_runtime();
                }
            }
        }

        // 每轮 LLM 往返各发一次 aiBegin / aiEnd
        core.emit(json!({ "type": "aiBegin", "sessionId": session_id }));
        let llm_messages = build_llm_messages(state);
        let cancel = state.lock().unwrap().cancel.clone();

        // 落盘消息的累积内容（整轮所有块拼接）
        let mut text = String::new();
        let mut thinking = String::new();
        // UI 流式累积：**每个块重置**（block_stop / message_delta
        // 时用它们作为 `streamEnd.accumulated`，多块时只反映最后一个块）。
        let mut streamed_text = String::new();
        let mut streamed_thinking = String::new();
        let mut thinking_signature = String::new();
        let mut tool_uses: Vec<Value> = Vec::new();
        // (id, name, 累积的 input JSON, content_block_start 里的初始 input)
        let mut current_tool: Option<(String, String, String, Value)> = None;
        let mut usage = Usage::default();
        let mut stop_reason = String::new();
        // 轮次级 id：纯 tool_use 轮次的 `streamEnd` 与块级 id 缺失时的兜底都用它
        // 。
        let stream_id = util::unique_id("msg");
        // 块级 id（`blk_*`）。
        // 同一个块内的 `streamMessage` / `streamEnd` 共用，跨块互不覆盖。
        let mut current_thinking_stream_id: Option<String> = None;
        let mut current_text_stream_id: Option<String> = None;
        let mut current_block_type: Option<llm::BlockKind> = None;
        // 对齐三个适配器的 `if (effectiveThinkingEffort && effectiveThinkingEffort !== 'off')`：
        // 空串是假值，同样视为关闭思考。
        let thinking_enabled =
            !provider.thinking_effort.is_empty() && provider.thinking_effort != "off";
        let mut error: Option<String> = None;

        // 本次请求的 max output：min(output, context - current_context)（对齐 Query.ts
        // 的 `getAvailableOutputTokens`）。输出预留不能超过上下文窗口的剩余空间，
        // 否则「输入 + 输出」会超出窗口导致请求失败。
        //
        // 当前上下文占用见 `estimate_next_context_tokens`：存量是上一轮 API 返回的真实
        // 用量（已含当轮 system prompt 与 tools），只对锚点之后的新增消息做文本估算；
        // 没有 usage 锚点时（首轮 / 压缩后）退回整体估算并取 max。只信文本估算的旧实现
        // 会在真实上下文大于估算值时（多模态图片等）把输出空间留大，导致
        // `input + max_tokens` 超出窗口被服务端拒绝。
        let current_context_tokens = estimate_next_context_tokens(
            state,
            session_id,
            project,
            &system_prompt,
            Some(&Value::Array(tools.clone())),
        );
        let available_output = available_output_tokens(
            provider.context_window as u64,
            provider.max_tokens as u64,
            current_context_tokens,
        );
        let mut turn_provider = provider.clone();
        turn_provider.max_tokens = turn_provider.max_tokens.min(available_output);

        {
            let request = LlmRequest {
                provider: &turn_provider,
                system_prompt: &system_prompt,
                messages: &llm_messages,
                tools: &tools,
                session_id,
                thinking_enabled,
                cancel: &cancel,
                first_byte_timeout_ms: llm::DEFAULT_FIRST_BYTE_TIMEOUT_MS,
                idle_timeout_ms: llm::DEFAULT_STREAM_IDLE_TIMEOUT_MS,
            };
            let core_ref = Arc::clone(core);
            let session = session_id.to_string();
            let stream_id_ref = stream_id.clone();
            let mut emit = |event: LlmEvent| match event {
                // 块开始：分配块级 streamId，并重置该角色的流式累积
                // 。
                LlmEvent::BlockStart(kind) => match kind {
                    llm::BlockKind::Thinking => {
                        streamed_thinking.clear();
                        current_thinking_stream_id = Some(util::unique_id("blk"));
                        current_block_type = Some(llm::BlockKind::Thinking);
                    }
                    llm::BlockKind::Text => {
                        streamed_text.clear();
                        current_text_stream_id = Some(util::unique_id("blk"));
                        current_block_type = Some(llm::BlockKind::Text);
                    }
                    llm::BlockKind::ToolUse => {
                        current_block_type = Some(llm::BlockKind::ToolUse);
                    }
                },
                // 块结束：立刻补一条 `usage` 缺省的 `streamEnd`，把对应流式消息
                // 标记为完成。
                // 只有 thinking / text 块、且块内有内容时才发。
                LlmEvent::BlockStop => {
                    let finished = match current_block_type {
                        Some(llm::BlockKind::Thinking) if !streamed_thinking.is_empty() => Some((
                            "thinking",
                            streamed_thinking.clone(),
                            current_thinking_stream_id.clone(),
                        )),
                        Some(llm::BlockKind::Text) if !streamed_text.is_empty() => Some((
                            "assistant",
                            streamed_text.clone(),
                            current_text_stream_id.clone(),
                        )),
                        _ => None,
                    };
                    if let Some((role, accumulated, block_id)) = finished {
                        let id = block_id.unwrap_or_else(|| stream_id_ref.clone());
                        core_ref.emit(json!({
                            "type": "streamEnd",
                            "sessionId": session,
                            "data": { "role": role, "accumulated": accumulated, "streamId": id },
                        }));
                    }
                    current_block_type = None;
                }
                // 流接近结束：带 usage 的收尾 `streamEnd`。每个有内容的角色一条；
                // 纯 tool_use 轮次补一条 `accumulated` 为空的 assistant 事件，
                // 把 usage 带给 UI。
                LlmEvent::MessageDelta => {
                    let usage_json = usage.to_json();
                    if !streamed_thinking.is_empty() {
                        let id = current_thinking_stream_id
                            .clone()
                            .unwrap_or_else(|| stream_id_ref.clone());
                        core_ref.emit(json!({
                            "type": "streamEnd",
                            "sessionId": session,
                            "data": { "role": "thinking", "accumulated": streamed_thinking, "usage": usage_json, "streamId": id },
                        }));
                    }
                    if !streamed_text.is_empty() {
                        let id = current_text_stream_id
                            .clone()
                            .unwrap_or_else(|| stream_id_ref.clone());
                        core_ref.emit(json!({
                            "type": "streamEnd",
                            "sessionId": session,
                            "data": { "role": "assistant", "accumulated": streamed_text, "usage": usage_json, "streamId": id },
                        }));
                    }
                    if streamed_thinking.is_empty() && streamed_text.is_empty() {
                        core_ref.emit(json!({
                            "type": "streamEnd",
                            "sessionId": session,
                            "data": { "role": "assistant", "accumulated": "", "usage": usage_json, "streamId": stream_id_ref },
                        }));
                    }
                }
                LlmEvent::TextDelta(delta) => {
                    text.push_str(&delta);
                    streamed_text.push_str(&delta);
                    let id = current_text_stream_id
                        .clone()
                        .unwrap_or_else(|| stream_id_ref.clone());
                    core_ref.emit(json!({
                        "type": "streamMessage",
                        "sessionId": session,
                        "data": { "role": "assistant", "delta": delta, "accumulated": streamed_text, "streamId": id },
                    }));
                }
                LlmEvent::ThinkingDelta(delta) => {
                    thinking.push_str(&delta);
                    streamed_thinking.push_str(&delta);
                    let id = current_thinking_stream_id
                        .clone()
                        .unwrap_or_else(|| stream_id_ref.clone());
                    core_ref.emit(json!({
                        "type": "streamMessage",
                        "sessionId": session,
                        "data": { "role": "thinking", "delta": delta, "accumulated": streamed_thinking, "streamId": id },
                    }));
                }
                LlmEvent::ThinkingSignatureStart(signature) => {
                    // 设置语义：覆盖本轮已累积的签名（`content_block_start` 里的初始值）
                    thinking_signature = signature;
                }
                LlmEvent::ThinkingSignatureDelta(delta) => {
                    thinking_signature.push_str(&delta);
                }
                LlmEvent::ToolUseStart { id, name, input } => {
                    if let Some((prev_id, prev_name, prev_json, prev_input)) = current_tool.take() {
                        tool_uses.push(tool_use_block(
                            &prev_id,
                            &prev_name,
                            &prev_json,
                            &prev_input,
                        ));
                    }
                    current_tool = Some((id, name, String::new(), input));
                }
                LlmEvent::ToolUseInputDelta(delta) => {
                    if let Some((_, _, json_text, _)) = current_tool.as_mut() {
                        json_text.push_str(&delta);
                    }
                }
                LlmEvent::Usage(delta) => {
                    if delta.input_tokens > 0 {
                        usage.input_tokens = delta.input_tokens;
                    }
                    if delta.output_tokens > 0 {
                        usage.output_tokens = delta.output_tokens;
                    }
                    if delta.cache_read_input_tokens.is_some() {
                        usage.cache_read_input_tokens = delta.cache_read_input_tokens;
                    }
                    if delta.cache_creation_input_tokens.is_some() {
                        usage.cache_creation_input_tokens = delta.cache_creation_input_tokens;
                    }
                    if delta.reasoning_tokens.is_some() {
                        usage.reasoning_tokens = delta.reasoning_tokens;
                    }
                }
                LlmEvent::StopReason(reason) => stop_reason = reason,
                // 服务端在终止事件里给出的权威输出：整体替换本轮累积
                // （对齐 `syncContentBlocksFromOutput`）
                LlmEvent::AuthoritativeBlocks(blocks) => {
                    text.clear();
                    thinking.clear();
                    tool_uses.clear();
                    current_tool = None;
                    for block in &blocks {
                        match block.get("type").and_then(Value::as_str) {
                            Some("text") => text
                                .push_str(block.get("text").and_then(Value::as_str).unwrap_or("")),
                            Some("thinking") => thinking.push_str(
                                block.get("thinking").and_then(Value::as_str).unwrap_or(""),
                            ),
                            Some("tool_use") => tool_uses.push(block.clone()),
                            _ => {}
                        }
                    }
                }
                // 退化重复被检出、即将重试：丢弃本次尝试已产生的全部输出
                // 。
                LlmEvent::Reset => {
                    text.clear();
                    thinking.clear();
                    streamed_text.clear();
                    streamed_thinking.clear();
                    thinking_signature.clear();
                    tool_uses.clear();
                    current_tool = None;
                    usage = Usage::default();
                    stop_reason.clear();
                    current_thinking_stream_id = None;
                    current_text_stream_id = None;
                    current_block_type = None;
                }
            };
            if let Err(err) = llm::stream(&request, &mut emit) {
                error = Some(err);
            }
        }
        if let Some((id, name, json_text, input)) = current_tool.take() {
            tool_uses.push(tool_use_block(&id, &name, &json_text, &input));
        }

        // 流式收尾的 `streamEnd`（`block_stop` 一条 usage 缺省 + `message_delta`
        // 一条带 usage）由上面的 `emit` 闭包在处理 `LlmEvent::BlockStop` /
        // `LlmEvent::MessageDelta` 时发出，这里不再补发。

        if let Some(error) = error {
            core.emit(json!({ "type": "aiEnd", "sessionId": session_id }));
            // 用户主动取消（abort）导致的失败不是 LLM 故障——上报 `*User Interrupted*` 并正常
            // 结束本轮，而不是把错误文案当 API 失败回显给用户。
            if state.lock().unwrap().cancel.load(Ordering::Relaxed) {
                emit_user_interrupted(core, session_id, state);
                return Ok(());
            }
            return Err(error);
        }
        let cancelled = state.lock().unwrap().cancel.load(Ordering::Relaxed);

        // 组装 assistant 消息并落盘（带 stop_reason 与 usage）
        let assistant = build_assistant_message(
            &text,
            &thinking,
            &thinking_signature,
            &tool_uses,
            &stop_reason,
            &usage,
        );
        let _ = persist_message(core, session_id, project, state, &assistant)?;
        emit_highlight_languages(core, &assistant);
        announce_message_appended(core, session_id, project, false);
        // 上下文占用（input + output）写回 meta.json（对齐 QueryEngine 的 totalContextTokens）。
        // 只在 `totalContextTokens > 0` 时更新（0 视为「本轮 usage 不可信」）。
        let total = usage.input_tokens + usage.output_tokens;
        if total > 0 {
            let _ = history::update_context(
                session_id,
                project,
                &[json!({ "key": "totalContextTokens", "value": total })],
            );
        }

        if cancelled || tool_uses.is_empty() {
            if cancelled {
                // assistant 消息已经带 tool_use 落盘，
                // 必须为每个未执行的 tool_use 补一条 `Command was interrupted` 的 tool_result
                // （`is_canceled: true` / `exit_code: -1`），否则历史里留下孤儿 tool_use，
                // 下一轮请求会被 Anthropic 以「tool_use ids were found without tool_result
                // blocks」拒绝。随后再补一条 `*User Interrupted*` 系统消息。
                let interrupted: Vec<Value> = tool_uses
                    .iter()
                    .map(|tool_use| {
                        let tool_use_id = tool_use
                            .get("id")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let tool_name = tool_use
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let raw_input = tool_use.get("input").cloned().unwrap_or(json!({}));
                        // 中断发生在授权之前，这条工具从没走过权限请求——卡片也就
                        // 从没上架过。只补 `toolResult` 会让 UI 收到一条找不到卡片的
                        // 状态更新（进缓冲后被丢弃），卡片直到下次重放（压缩 / 重开
                        // 对话）才出现，看起来就是「中断后压缩，压缩完工具调用又冒
                        // 出来」（specs/defects/aborted-tool-card-appears-only-after-compaction）。
                        // 因此这里先按「工具不存在」同款形态发一次
                        // `toolPermissionRequested`（`permResult` 恒 allow，只为上架
                        // 卡片），`displayArgs` 与正常授权路径同一份展开实现——重放
                        // 路径产出的卡片形状因此与实时路径一致。
                        let agent_mode = state.lock().unwrap().agent_mode.clone();
                        core.request_tool_permission(
                            session_id,
                            &tool_use_id,
                            &tool_name,
                            &json!({ "behavior": "allow" }),
                            &permission::display_args_for_unknown(&tool_name, &raw_input, project),
                            &agent_mode,
                        );
                        core.emit(json!({
                            "type": "toolResult",
                            "sessionId": session_id,
                            "toolUseId": tool_use_id,
                            "toolName": tool_name,
                            "output": INTERRUPTED_MESSAGE,
                            "status": "error",
                        }));
                        json!({
                            "type": "tool_result",
                            "tool_use_id": tool_use_id,
                            "content": INTERRUPTED_MESSAGE,
                            "exit_code": -1,
                            "is_canceled": true,
                        })
                    })
                    .collect();
                if !interrupted.is_empty() {
                    let result_message = json!({
                        "type": "user",
                        "message": { "role": "user", "content": interrupted },
                        "uuid": util::unique_id("tool_result"),
                        "timestamp": util::now_millis(),
                    });
                    let _ = persist_message(core, session_id, project, state, &result_message)?;
                    announce_message_appended(core, session_id, project, false);
                }
                emit_user_interrupted(core, session_id, state);
            }
            core.emit(json!({ "type": "aiEnd", "sessionId": session_id }));
            return Ok(());
        }

        // 执行工具
        let mut results: Vec<Value> = Vec::new();
        // 工具额外注入对话的消息（`toolResult.newMessages`，当前只有 Skill）：
        // 在该批 tool_result 消息**之后**按序注入
        let mut new_messages: Vec<Value> = Vec::new();
        // 用户在确认框里**不带原因地**拒绝：本批工具收尾后直接结束本轮
        // 。
        let mut terminate_after_batch = false;
        // 已批准、等待并行执行的并发安全工具：
        // 连续出现的并发安全工具攒成一批，遇到非并发安全工具 / 批末时统一并行执行。
        let mut pending: Vec<PendingTool> = Vec::new();
        let mut index = 0;
        while index < tool_uses.len() {
            let tool_use = &tool_uses[index];
            let tool_use_id = tool_use
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let tool_name = tool_use
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let raw_input = tool_use.get("input").cloned().unwrap_or(json!({}));
            // 询问模式按**该次调用时刻**的会话值加工，不在轮次开始时取快照：
            // 查询进行中切到「从不」之后，随后这次 AskUserQuestion 必须立刻拒绝，
            // 而不是沿用本轮的旧模式弹框（`docs/core/standalone-core.md` 第 4 节）。
            let agent_mode = state.lock().unwrap().agent_mode.clone();

            // 工具不存在：
            // 不执行、不弹确认框；仍发一次 `toolPermissionRequested`（`permResult`
            // 默认 `allow`，UI 借此上架失败卡片），随后补 `Error: Tool "X" not found`
            // 并**跳过**该工具（skip 而非 stop：后面的工具继续）。
            if !is_known_tool(&tool_name) {
                // 工具不存在时不跑工具自身权限校验，
                // permResult 恒为 allow，displayArgs 仍按工具名做路径展开。
                // 复用 `request_tool_permission`（发后不等）：只是让 UI 上架失败卡片，
                // 没有在等用户（`docs/core/session-runtime.md` 第 1 节）。
                core.request_tool_permission(
                    session_id,
                    &tool_use_id,
                    &tool_name,
                    &json!({ "behavior": "allow" }),
                    &permission::display_args_for_unknown(&tool_name, &raw_input, project),
                    &agent_mode,
                );
                let message = format!("Error: Tool \"{tool_name}\" not found");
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
                    "is_canceled": false,
                }));
                index += 1;
                continue;
            }

            // 入参 schema 校验：
            // 先按原样 `safeParse`；失败时用 `fixToolInput` 修字段级 double-encode，
            // 再校验一次（仍失败则用修复后的错误文案）。校验通过后使用**规范化**数据
            // （zod 的 coerce / default 产物）。
            let mut input = raw_input.clone();
            // 实际被采纳的修复入参：只有它真的不同
            // 才落 `tool_use_update`。
            let mut used_input: Option<Value> = None;
            let mut schema_error: Option<String> = None;
            match tool_input::parse_input(&tool_name, &input) {
                Ok(parsed) => input = parsed,
                Err(first_error) => {
                    if let Some(fixed) = fix_tool_input(&raw_input) {
                        match tool_input::parse_input(&tool_name, &fixed) {
                            Ok(parsed) => {
                                input = parsed;
                                used_input = Some(fixed);
                            }
                            Err(fixed_error) => schema_error = Some(fixed_error),
                        }
                    } else {
                        schema_error = Some(first_error);
                    }
                }
            }
            // 只有确实用了修复后的入参才落 `tool_use_update`。
            if let Some(fixed) = &used_input {
                let _ = history::append_tool_use_update(
                    session_id,
                    project,
                    &tool_use_id,
                    &json!({ "input": fixed }),
                );
            }

            // 语义校验：
            // 失败时先发一次 `toolPermissionRequested`（permResult 取权限层判定，
            // UI 上架卡片），再补 `InputValidationError: ...` 并跳过该工具。
            let validation_message =
                schema_error.or_else(|| tools::validate_input(&tool_name, &input, project));
            if let Some(validation_message) = validation_message {
                // 非对象入参（典型：LLM 返回的非法 JSON 参数解析失败后残留的原文
                // string）在这里收敛成空对象并落一条 `tool_use_update`：
                // 否则该字符串随历史在后续每轮请求中原样
                // 回传给 Provider，严格校验 arguments 的服务商会一直 400，表现为
                // 「此后所有输入都失败」。对象型入参即使校验失败也可安全序列化，保持原样。
                if !raw_input.is_object() {
                    let _ = history::append_tool_use_update(
                        session_id,
                        project,
                        &tool_use_id,
                        &json!({ "input": {} }),
                    );
                }
                // 验证失败时同样先发一次 toolPermissionRequested
                // （工具实例在场，checkPermissions 会跑；displayArgs 照常展开）。
                let (perm_result, display_args) = permission::resolve_tool_permission(
                    &tool_name,
                    &input,
                    &agent_mode,
                    project,
                    session_id,
                    &core.ensure_work_view(session_id),
                );
                // 同样只是让 UI 上架失败卡片：复用 `request_tool_permission`（发后不等），
                // 不标记 `waiting`（`docs/core/session-runtime.md` 第 1 节）。
                core.request_tool_permission(
                    session_id,
                    &tool_use_id,
                    &tool_name,
                    &perm_result,
                    &display_args,
                    &agent_mode,
                );
                let message = format!("InputValidationError: {validation_message}");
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
                    "is_canceled": false,
                }));
                index += 1;
                continue;
            }

            core.emit(json!({
                "type": "toolCall",
                "sessionId": session_id,
                "toolUseId": tool_use_id,
                "toolName": tool_name,
            }));
            core.emit(json!({
                "type": "toolArgsUpdated",
                "sessionId": session_id,
                "toolUseId": tool_use_id,
                "args": input,
            }));

            // 权限层要读「目标文件在这个会话里是否存在 / 旧内容是什么」：隔离会话的
            // 答案在挂载命名空间里，必须经与该工具同一个读取点拿
            // （`specs/defects/overlay-edit-and-card-links-read-real-disk.md`）。
            let perm_files = core.ensure_work_view(session_id);
            let outcome = match core.resolve_permission(
                session_id,
                &tool_use_id,
                &tool_name,
                &input,
                &agent_mode,
                project,
                &perm_files,
            ) {
                PermissionOutcome::Allowed { updated_input } => {
                    // 执行前会话已被中止：不执行工具，
                    // 补一条 `Command was aborted before execution` 的取消结果，
                    // 并结束本批（`shouldPreventContinuation` → 不再回到 LLM）。
                    if state.lock().unwrap().cancel.load(Ordering::Relaxed) {
                        // 已批准的并发安全批先收尾（同样按中止取消），再取消当前工具：
                        // 这样结果顺序仍是「批内按原顺序 + 当前工具」。
                        flush_pending_batch(
                            core,
                            session_id,
                            project,
                            state,
                            &mut pending,
                            &mut results,
                            &mut new_messages,
                            &mut terminate_after_batch,
                        );
                        emit_cancel_result(
                            core,
                            session_id,
                            &tool_use_id,
                            &tool_name,
                            "Command was aborted before execution",
                            &mut results,
                        );
                        terminate_after_batch = true;
                        index += 1;
                        continue;
                    }
                    // 权限层回传 `updatedInput`
                    // （`buildTool` 默认 checkPermissions 的规范化产物）时，若与当前内存
                    // 入参不同则追加一条 `tool_use_update`（zod coerce / default 的差异）。
                    if let Some(updated) = updated_input.as_ref() {
                        let current_input = used_input.clone().unwrap_or_else(|| raw_input.clone());
                        let changed = serde_json::to_string(&current_input).ok()
                            != serde_json::to_string(updated).ok();
                        if changed {
                            let _ = history::append_tool_use_update(
                                session_id,
                                project,
                                &tool_use_id,
                                &json!({ "input": updated }),
                            );
                        }
                    }
                    let effective_input = updated_input.unwrap_or_else(|| input.clone());
                    // 执行前追加 `_meta.confirmTimestamp`（宿主 UI 不读，但历史回放要用），
                    // 并**再发一次** `toolCall` 表示开始执行。
                    let confirm_now = crate::util::now_millis();
                    let _ = history::append_tool_use_update(
                        session_id,
                        project,
                        &tool_use_id,
                        &json!({ "meta": { "confirmTimestamp": confirm_now } }),
                    );
                    core.emit(json!({
                        "type": "toolCall",
                        "sessionId": session_id,
                        "toolUseId": tool_use_id,
                        "toolName": tool_name,
                    }));
                    // 并发安全工具：先攒批（`toolCall` 已在上面的授权阶段发完，
                    // 整批发完 toolCall 后再执行）。
                    if is_tool_concurrency_safe(&tool_name, &effective_input) {
                        pending.push(PendingTool {
                            tool_use_id: tool_use_id.clone(),
                            tool_name: tool_name.clone(),
                            input: effective_input,
                        });
                        index += 1;
                        continue;
                    }
                    // 非并发安全工具：先把攒下的批跑完，再串行执行本工具
                    flush_pending_batch(
                        core,
                        session_id,
                        project,
                        state,
                        &mut pending,
                        &mut results,
                        &mut new_messages,
                        &mut terminate_after_batch,
                    );
                    execute_tool(
                        core,
                        session_id,
                        project,
                        state,
                        &tool_use_id,
                        &tool_name,
                        &effective_input,
                    )
                }
                // 权限拒绝：文案原样进 tool_result，
                // 随后把**剩余**工具一并标记为取消并结束本批，剩余工具不再执行。
                PermissionOutcome::Denied { message, terminate } => {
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
                        "is_canceled": false,
                    }));
                    for remaining in tool_uses.iter().skip(index + 1) {
                        let remaining_id = remaining
                            .get("id")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let remaining_name = remaining
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let cancel = format!(
                            "Tool \"{remaining_name}\" was canceled because a previous tool in the batch was denied"
                        );
                        core.emit(json!({
                            "type": "toolResult",
                            "sessionId": session_id,
                            "toolUseId": remaining_id,
                            "toolName": remaining_name,
                            "output": cancel,
                            "status": "error",
                        }));
                        results.push(json!({
                            "type": "tool_result",
                            "tool_use_id": remaining_id,
                            "content": cancel,
                            "exit_code": -1,
                            "is_canceled": true,
                        }));
                    }
                    // 已批准但尚未执行的并发安全批：补取消结果
                    // （注意顺序在取消剩余工具之后）
                    cancel_pending_batch(core, session_id, &mut pending, &mut results);
                    terminate_after_batch = terminate;
                    break;
                }
            };
            new_messages.extend(outcome.new_messages());
            results.push(emit_tool_outcome(
                core,
                session_id,
                project,
                &tool_use_id,
                &tool_name,
                &outcome,
            ));
            // 工具执行完成后会话才被中止：本批收尾后不再回到 LLM，由下面的
            // `terminate_after_batch` 分支上报 `*User Interrupted*`。
            // 中止若在执行**之前**到达，已由上面的取消分支处理，不会走到这里。
            if state.lock().unwrap().cancel.load(Ordering::Relaxed) {
                terminate_after_batch = true;
            }
            index += 1;
        }
        // 批末收尾：把最后一段并发安全工具跑完
        flush_pending_batch(
            core,
            session_id,
            project,
            state,
            &mut pending,
            &mut results,
            &mut new_messages,
            &mut terminate_after_batch,
        );

        let result_message = json!({
            "type": "user",
            "message": { "role": "user", "content": results },
            "uuid": util::unique_id("tool_result"),
            "timestamp": util::now_millis(),
        });
        let _ = persist_message(core, session_id, project, state, &result_message)?;
        emit_highlight_languages(core, &result_message);
        announce_message_appended(core, session_id, project, false);

        // 工具额外注入的消息（Skill 的技能正文）：紧随该批 tool_result 之后落盘 +
        // 进上下文。`isMeta: true` → UI 不展示；
        // 每条同样计入 `messageCount` 并各发一次 `conversationListChanged`
        // （对齐 `Conversation.appendMessage`，与 `inject_skill_tool_use` 同一口径）。
        for message in new_messages {
            let _ = persist_message(core, session_id, project, state, &message)?;
            emit_highlight_languages(core, &message);
            announce_message_appended(core, session_id, project, false);
        }

        if cancelled {
            core.emit(json!({ "type": "aiEnd", "sessionId": session_id }));
            return Ok(());
        }
        if terminate_after_batch {
            // 清掉本轮排队中的用户消息 → 上报 `*User Interrupted*` → 不再回 LLM
            // （该分支不补发 `aiEnd`）。
            state.lock().unwrap().pending_user_message = None;
            emit_user_interrupted(core, session_id, state);
            return Ok(());
        }
        // 手工转后台（`UiEvent.bashBackgroundRequested`）：本批工具结果照常进上下文，
        // 但不再发起下一轮 LLM 请求。
        // 会话由消费循环按队列状态收尾——队列为空 → 结束本轮等用户输入；队列有消息
        // （用户消息 / 后台完成通知 / 提醒）→ 立刻拉起新一轮，性质与用户触发的查询
        // 一致（接续由队列消息触发，与转后台结果无关）。
        if state.lock().unwrap().pause_loop.take() {
            // 触发暂停的任务登记「已兜底」：消费收尾的兜底提醒不再为它立刻补 reminder
            // （否则等于转后台结果自己触发了接续循环，违背暂停语义）。
            let source_task = state.lock().unwrap().pause_loop.take_source_task();
            if let Some(task_id) = source_task {
                let now_ms = util::now_millis();
                let mut guard = state.lock().unwrap();
                let entry =
                    guard
                        .reminder_entries
                        .entry(task_id)
                        .or_insert_with(|| ReminderEntry {
                            clock: bash_task::ReminderClock::default(),
                            last_tick_ms: now_ms,
                            last_accessed_ms: now_ms,
                            fallback_reminded: true,
                        });
                entry.fallback_reminded = true;
            }
            core.emit(json!({ "type": "aiEnd", "sessionId": session_id }));
            return Ok(());
        }
        // 本轮结束
        core.emit(json!({ "type": "aiEnd", "sessionId": session_id }));
        turn_count += 1;
        // 自动压缩跟踪（对齐 `Query.ts` 的 `nextTracking`）：只推进轮次计数，
        // 连续失败计数保持原值（从不递增，熔断实际靠 `shouldAutoCompact`）。
        {
            let mut state = state.lock().unwrap();
            let previous = state.auto_compact_tracking.clone().unwrap_or_default();
            state.auto_compact_tracking = Some(compact::AutoCompactTracking {
                consecutive_failures: previous.consecutive_failures,
                compacted: true,
                turn_id: session_id.to_string(),
                turn_counter: turn_count,
            });
        }
        if let Some(limit) = max_turns {
            if turn_count > limit {
                // 超出 `maxTurns` 时静默停止（`max_turns_reached`
                // attachment 既不落盘也不上报，`aiEnd` 已在上面发过）。
                return Ok(());
            }
        }
    }
}
