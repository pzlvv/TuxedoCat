//! UiEvent 分发：宿主事件到 Core 方法的路由与会话生命周期副作用。
//!
//! 由 `src/main.rs` 声明为子模块；帧循环与测试经父模块的 `use` 取用。

use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use crate::engine::{self, Core};
use crate::{config, history, replay, rewind, rollback, settings};

use super::ui_request::ensure_space_unlocked;
use super::view_lifecycle::{owned_view_owner, release_owned_work_view, remove_owned_work_view};

/// UiEvent 分发（见 `src/core/initializeCoreEvents.ts` 的订阅清单）
pub(super) fn dispatch_ui_event(core: &Arc<Core>, bus: &engine::SharedBus, event: Value) {
    let Some(event_type) = event.get("type").and_then(Value::as_str) else {
        eprintln!("[core] dropped UiEvent without a type field");
        return;
    };
    {
        let mut bus = bus.lock().unwrap();
        bus.handle_ui_event(&event);
    }

    // 就绪前只接受宿主环境与配置快照（`docs/architecture/core-ui-separation.md` 第 7 节）：
    // 其它 UiEvent 说明宿主接线顺序错了，记一条 log 暴露而不是静默生效。
    // 快照就是 core 的就绪判据（`settings.rs`），不需要额外的状态位。
    if event_type != "hostEnvironmentProvided" && !settings::has_settings_snapshot() {
        emit(
            core,
            json!({
                "type": "log",
                "message": format!(
                    "UiEvent.{event_type} arrived before the Core is ready;                      the host must send hostEnvironmentProvided first",
                ),
            }),
        );
        return;
    }

    let session_id = event
        .get("sessionId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    match event_type {
        // ===== 宿主环境 =====
        "hostEnvironmentProvided" => {
            core.on_host_environment(config::HostEnvironment {
                extension_path: event
                    .get("extensionPath")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                log_to_console: event
                    .get("logToConsole")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                config_dir_name: event
                    .get("configDirName")
                    .and_then(Value::as_str)
                    .unwrap_or(config::DEFAULT_CONFIG_DIR_NAME)
                    .to_string(),
                // specs/023 FR-009 / specs/028 FR-005 / specs/068 FR-006：宿主能力位；
                // 缺字段按不支持处理（旧宿主 / TUI）。
                cross_workspace_agent: event
                    .get("crossWorkspaceAgent")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                cross_workspace_transfer: event
                    .get("crossWorkspaceTransfer")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                cross_workspace_remote_bash: event
                    .get("crossWorkspaceRemoteBash")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            });
            // 配置快照：与宿主环境同一条事件一次给齐。缺字段是协议错误，
            // 记一条 log 事件暴露，不静默回落（`docs/architecture/core-ui-separation.md` 第 4.4 节）。
            match settings::apply_from_host_environment(&event) {
                Ok(mcp_defaults_changed) => {
                    // 快照就是就绪判据：应用完才算就绪（`docs/architecture/core-ui-separation.md` 第 7 节）。宿主据此判定
                    // 「Core 已跟上最新配置」，每次重新推送快照后都会再收到一次。
                    emit(core, json!({ "type": "coreReady" }));
                    // MCP 全局默认启用列表变了：让所有已注册会话按新的默认值重同步连接。
                    // 配置变更只经快照到达 core（`docs/architecture/core-ui-separation.md` 第 4.5 节），没有单独的通知事件。
                    if mcp_defaults_changed {
                        crate::mcp::sync_all_sessions();
                    }
                }
                Err(err) => emit(
                    core,
                    json!({ "type": "log", "message": format!("Failed to apply settings snapshot: {err}") }),
                ),
            }
        }
        "sessionWorkspaceAssigned" => {
            // 多工作目录宿主登记「会话 → 工作目录」；`null` / 空串表示清除登记。
            let workspace = event
                .get("workspacePath")
                .and_then(Value::as_str)
                .filter(|path| !path.is_empty());
            config::set_session_workspace(&session_id, workspace.map(str::to_string));
        }
        // ===== 跨工作区子代理（specs/023）=====
        "remoteSubAgentStarted" => {
            if let Err(error) = core.start_remote_sub_agent(&event) {
                emit(
                    core,
                    json!({
                        "type": "log",
                        "message": format!("remoteSubAgentStarted failed: {error}"),
                    }),
                );
            }
        }
        "agentReplyReceived" => {
            let from = event
                .get("fromSessionId")
                .and_then(Value::as_str)
                .unwrap_or("");
            let content = event.get("content").and_then(Value::as_str).unwrap_or("");
            core.on_agent_reply_received(&session_id, from, content);
        }
        "crossWorkspaceAgentCompleted" => {
            let sub_session_id = event
                .get("subSessionId")
                .and_then(Value::as_str)
                .unwrap_or("");
            core.on_cross_workspace_agent_completed(&session_id, sub_session_id);
        }
        // 目标工作区 Core 收到发起方的 RemoteBash 取消请求（specs/068 FR-004）：
        // 按 executionId 置位在途执行线程轮询的取消标记；未知 / 已结束的执行幂等忽略。
        "remoteBashCancelRequested" => {
            let execution_id = event
                .get("executionId")
                .and_then(Value::as_str)
                .unwrap_or("");
            if !execution_id.is_empty() {
                core.cancel_remote_bash(execution_id);
            }
        }
        // ===== 会话生命周期 =====
        "conversationStarted" => {
            start_conversation(core, &session_id, &event);
        }
        // 勾选框在 `conversationStarted` 之后才渲染，用户勾选必然晚于创建：这里补写
        // 内存态的归属（specs/045 FR-001）。归属仍是一次写定——`meta.json` 已存在
        // （也就是已经有消息落盘）时忽略改动，见 `engine::Core::set_session_storage`。
        "storageChanged" => {
            let storage =
                engine::work_view_storage_from_text(event.get("storage").and_then(Value::as_str));
            core.set_session_storage(&session_id, storage);
        }
        "conversationOpened" => {
            core.on_conversation_opened(&session_id);
        }
        "conversationClosed" => {
            // 归属与所有者必须在关会话之前采样（specs/058 FR-003）：`on_conversation_closed`
            // 会丢弃该会话的内存态，之后只剩落盘值可用。
            let owner = owned_view_owner(core, &session_id);
            core.on_conversation_closed(&session_id);
            // 释放挂载但**保留**上层目录：改动要跨 Core 重启与重开对话保留
            // （specs/045 FR-006）。视图属于**所有者**：关闭本地子代理只是使用者退场，
            // 不能丢弃所有者仍在用的代理与上层。
            release_owned_work_view(core, &session_id, owner);
        }
        "conversationRenamed" => {
            let title = event.get("title").and_then(Value::as_str).unwrap_or("");
            core.on_conversation_renamed(&session_id, title);
        }
        "conversationDeleted" => {
            // 同 `conversationClosed`：删除会抹掉会话档案，归属与所有者只能在此之前采样。
            let owner = owned_view_owner(core, &session_id);
            core.on_conversation_deleted(&session_id);
            // 隔离工作视图的上层只属于它的**所有者**（specs/045 FR-006 / specs/058
            // FR-003）：删除子代理会话时共享视图与上层必须留着（所有者还在用，且其中
            // 可能有子代理写过的内容）；所有者那一层的删除照旧整体回收。
            // 失败只记日志：残留目录可以事后清理，对话删除本身不能因此失败。
            remove_owned_work_view(core, &session_id, owner);
        }
        "conversationSpaceCleared" => {
            // `dirName` 是**对话空间目录名**，清空整个空间。
            // mode 决定清理深度（对齐 UiEvent 契约）：`clear` 清内容保留空间目录
            // （workspace 还在，项目映射要留着）；`remove` 整目录删除（workspace 已
            // 不存在，清掉后列表不再显示）。旧宿主不带 mode（两侧同包分发，跨版本
            // 窗口期）按 clear 处理。
            let mode = event.get("mode").and_then(Value::as_str).unwrap_or("clear");
            let dir_name = event
                .get("dirName")
                .and_then(Value::as_str)
                .unwrap_or(&session_id)
                .to_string();
            // specs/032 FR-002：整空间清理是变更入口（clear 清内容、remove 删目录，
            // 两者都销毁空间内的会话数据）——空间内任一会话被其他实例持有时整体
            // 拒绝、数据零改动
            let outcome = match ensure_space_unlocked(core, &dir_name) {
                Err(error) => {
                    core.emit_locked_notice(
                        &session_id,
                        crate::core_text::SESSION_LOCKED_CHANGE,
                        &error,
                    );
                    Err(format!(
                        "{}{}",
                        crate::session_lock::LOCK_REJECT_PREFIX,
                        error
                    ))
                }
                Ok(()) if mode == "remove" => history::remove_conversation_space(&dir_name),
                Ok(()) => history::clear_conversation_space(&dir_name),
            };
            // 成功与失败都必须发 `conversationSpaceCleared` 回执（判别联合）：
            // webview 设置面板的「删除中」按钮靠它解除——UiEvent 是 fire-and-forget，
            // 这是唯一的完成信号，静默失败（此前只 eprintln!）会让面板永远停在「删除中」。
            match outcome {
                Ok((removed_files, removed_bytes)) => {
                    // 清掉归属该空间的内存会话，避免 UI 继续显示已删除的对话
                    clear_memory_sessions_of_space(core, &dir_name);
                    core.emit_runtime();
                    emit(
                        core,
                        json!({
                            "type": "conversationSpaceCleared",
                            "dirName": dir_name,
                            "result": {
                                "status": "complete",
                                "removedFiles": removed_files,
                                "removedBytes": removed_bytes,
                            },
                        }),
                    );
                    emit(core, json!({ "type": "conversationListChanged" }));
                }
                Err(err) => {
                    emit(
                        core,
                        json!({
                            "type": "conversationSpaceCleared",
                            "dirName": dir_name,
                            "result": { "status": "error", "message": err },
                        }),
                    );
                }
            }
        }
        "conversationContextUpdated" => {
            let changes = event
                .get("changes")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            core.on_context_updated(&session_id, &changes);
        }

        // ===== 会话配置 =====
        "modelChanged" => {
            core.on_session_config_changed(
                &session_id,
                &json!({ "key": "model", "value": event.get("ref").cloned().unwrap_or(Value::Null) }),
            );
        }
        "agentModeChanged" => {
            core.on_session_config_changed(
                &session_id,
                &json!({ "key": "agentMode", "value": event.get("mode").cloned().unwrap_or(Value::Null) }),
            );
        }
        "thinkingEffortChanged" => {
            core.on_session_config_changed(
                &session_id,
                &json!({ "key": "thinkingEffort", "value": event.get("mode").cloned().unwrap_or(Value::Null) }),
            );
        }
        "webSearchChanged" => {
            core.on_session_config_changed(
                &session_id,
                &json!({ "key": "webSearch", "value": event.get("enabled").cloned().unwrap_or(Value::Null) }),
            );
        }
        "mcpEnabledChanged" => {
            // 单开关语义：把这次勾选
            // 合并进该会话的启用列表（内存覆盖 + 尽力写 meta.json），再让 MCPHost
            // 按新列表做差量同步。同步完成后由 `notifyServersChanged` 出口广播
            // `sessionConfigChanged(mcpEnabled)`，UI 据此把「连接中」刷新为最终状态，
            // 因此这里不再单独广播（否则会多发一次未收敛的列表）。
            let name = event.get("name").and_then(Value::as_str).unwrap_or("");
            let enabled = event
                .get("enabled")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            crate::mcp_config::set_session_mcp_enabled(Some(session_id.as_str()), name, enabled);
            crate::mcp::on_session_enabled_changed(&session_id);
        }
        "mcpEnabledListChanged" => {
            // 整表覆盖语义：`names`
            // 是该会话启用后的完整列表，直接覆盖（去重、保留首次出现顺序），不做增量。
            // 内存覆盖同步生效——宿主保存默认配置时先发本事件把当前对话钉住，
            // 紧接着的配置写盘触发的 `sync_all_sessions` 必须能读到这个覆盖。
            let names: Vec<String> = event
                .get("names")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            crate::mcp_config::write_session_enabled(&session_id, &names);
            crate::mcp::on_session_enabled_changed(&session_id);
        }

        // ===== 用户选择 =====
        // 宿主上报「该会话的用户选择框是否在 webview 里等待应答」
        // （弹出 / 应答 / 视图销毁时各一次），对齐 `markSessionWaiting`。
        "userChoicePendingChanged" => {
            let pending = event
                .get("pending")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            core.on_user_choice_pending(&session_id, pending);
        }

        // ===== 消息 =====
        "userMessageSubmitted" => {
            core.on_user_message(&event);
        }
        // 失败 once 通知上的「重试」按钮（specs/036 FR-003）：以既有上下文重跑一轮
        "queryRetryRequested" => {
            core.on_query_retry_requested(&session_id);
        }
        "abortRequested" => {
            core.on_abort(&session_id);
        }
        // 用户把正在前台运行的 Bash 命令转入后台（Bash 卡片「转后台」按钮）：
        // 触发转换 + 暂停下一轮 LLM 请求（见 `tools.rs` 的手工转后台注册表）。
        "bashBackgroundRequested" => {
            let tool_use_id = event.get("toolUseId").and_then(Value::as_str).unwrap_or("");
            core.on_bash_background_requested(&session_id, tool_use_id);
        }
        "queuedMessageDiscarded" => {
            // webview 排队项的
            // 「编辑 / 删除」撤回排队消息。按 uuid 配对，未消费才丢弃。
            let uuid = event.get("uuid").and_then(Value::as_str).unwrap_or("");
            core.on_queued_message_discarded(&session_id, uuid);
        }
        "compactRequested" => {
            // 前台已停下（abort 按钮黄 / 灰）立即压缩——只剩后台 Bash 任务或子代理时
            // 不等待它们结束；前台仍在工作（红色档）登记「待压缩」，交由当前轮次
            // 结束、队列排空时执行（`docs/features/compaction.md` FR-002）。
            //
            // 压缩要发一次 LLM 摘要请求（阻塞），放后台线程跑，避免卡住帧通道。
            let core = Arc::clone(core);
            let worker_session = session_id.clone();
            std::thread::spawn(move || {
                core.request_compact(&worker_session);
            });
        }

        // ===== 其它 =====
        "editRolledBack" => {
            // 按会话历史里的
            // `_meta` / `tool_result.beforeContent` 备份恢复磁盘文件，结果作为一条
            // system 消息回传 webview。
            let tool_use_id = event.get("toolUseId").and_then(Value::as_str).unwrap_or("");
            let direction = event
                .get("direction")
                .and_then(Value::as_str)
                .unwrap_or("before");
            let file_path = event.get("filePath").and_then(Value::as_str);
            let content = rollback::rollback_edit(&session_id, tool_use_id, direction, file_path);
            emit(
                core,
                json!({
                    "type": "message",
                    "sessionId": session_id,
                    "data": { "role": "system", "content": content },
                }),
            );
        }
        "conversationRewound" => {
            // 时间线节点「从这里继续」（specs/039）：截断该节点之后的消息、回滚区间内
            // 被 Edit / Write 改过的文件，结果经 `conversationRewoundDone` 回报；
            // 截断后的消息序列由既有 `messagesReplaced` 整批下发（core 是唯一写入点）。
            let target_uuid = event
                .get("targetUuid")
                .and_then(Value::as_str)
                .unwrap_or("");
            handle_conversation_rewind(core, &session_id, target_uuid);
        }
        other => {
            eprintln!("[core] uiEvent: {other}");
        }
    }
}

/// `UiEvent.conversationRewound` 的处理（specs/039 FR-003 ～ FR-006）。
///
/// 会话必须已登记（未打开 → 丢弃并记日志：多视图竞态下的兜底，spec FR-005）。
fn handle_conversation_rewind(core: &Arc<Core>, session_id: &str, target_uuid: &str) {
    let Some(state) = core.session_if_exists(session_id) else {
        eprintln!("[core] rewind skipped: session {session_id} is not open");
        return;
    };
    // 忙守卫（spec FR-005）：只有空闲会话能回退，回执说明而不是静默忽略。
    // 判据与运行时快照的 `idle` 同源（`Core::is_session_idle`：自身与全部子代理都空闲），
    // 因此 UI 侧置灰与这里的裁决口径一致，不会出现「UI 说可以、core 拒绝」。
    if !core.is_session_idle(session_id) {
        emit_rewind_done(
            core,
            session_id,
            target_uuid,
            Err("conversation is busy; retry when it is idle".to_string()),
        );
        return;
    }
    let outcome = rewind::rewind(session_id, target_uuid, &state);
    match outcome {
        Ok(outcome) => {
            // 截断后的消息整批替换（复用压缩 / 展开归档的同一条通道）
            let project = match config::project_root(session_id) {
                Ok(project) => project,
                Err(error) => {
                    emit_rewind_done(core, session_id, target_uuid, Err(error));
                    return;
                }
            };
            // 回执先落盘（作为一条 system 消息，不进 LLM 上下文，spec FR-006）：
            // 它必须出现在随后的整批替换里，否则用户看不到这次回退的结果
            let receipt = rewind::receipt_message(&outcome);
            if let Err(error) = persist_message_for_receipt(core, session_id, &project, &receipt) {
                eprintln!("[core] rewind receipt not persisted: {error}");
            }
            let messages = history::load_messages(session_id, &project);
            emit(
                core,
                json!({
                    "type": "messagesReplaced",
                    "sessionId": session_id,
                    "messages": replay::build_replay_message_data(&messages),
                }),
            );
            emit(
                core,
                json!({
                    "type": "conversationRewoundDone",
                    "sessionId": session_id,
                    "targetUuid": target_uuid,
                    "removed": outcome.removed,
                    "files": outcome.files.iter().map(|file| json!({
                        "path": file.path, "ok": file.ok, "error": file.error,
                    })).collect::<Vec<_>>(),
                    "skipped": outcome.skipped,
                    "hadBash": outcome.had_bash,
                    "error": Value::Null,
                }),
            );
        }
        Err(error) => emit_rewind_done(core, session_id, target_uuid, Err(error)),
    }
}

/// 回退被拒 / 失败时的统一回报（消息与文件都没有变化）
fn emit_rewind_done(
    core: &Arc<Core>,
    session_id: &str,
    target_uuid: &str,
    outcome: Result<(), String>,
) {
    let error = outcome.err().unwrap_or_default();
    emit(
        core,
        json!({
            "type": "conversationRewoundDone",
            "sessionId": session_id,
            "targetUuid": target_uuid,
            "removed": 0,
            "files": [],
            "skipped": [],
            "hadBash": false,
            "error": error,
        }),
    );
}

/// 回退回执落盘：走与普通消息相同的追加路径（`_meta.excludeFromContext` 让它不进上下文）。
fn persist_message_for_receipt(
    core: &Arc<Core>,
    session_id: &str,
    project: &str,
    message: &Value,
) -> Result<(), String> {
    let state = core.session(session_id);
    engine::persist_public_message(core, session_id, project, &state, message).map(|_| ())
}

pub(super) fn emit(core: &Arc<Core>, event: Value) {
    let mut bus = core.bus.lock().unwrap();
    bus.emit(event);
}

/// 清掉 project 归属指定对话空间（目录名）的内存会话
fn clear_memory_sessions_of_space(core: &Arc<Core>, dir_name: &str) {
    let sessions: Vec<Arc<Mutex<engine::SessionState>>> = {
        let map = core.sessions.lock().unwrap();
        map.values().map(Arc::clone).collect()
    };
    for state in sessions {
        let belongs = {
            let project = state.lock().unwrap().project.clone();
            project
                .and_then(|project| config::project_conversation_dir(&project).ok())
                .and_then(|dir| {
                    dir.file_name()
                        .map(|name| name.to_string_lossy().to_string())
                })
                .map(|name| name == dir_name)
                .unwrap_or(false)
        };
        if belongs {
            let mut state = state.lock().unwrap();
            state.messages.clear();
            state.last_uuid = None;
        }
    }
}

/// `conversationStarted`：登记会话归属的工作目录。
///
/// 该事件只登记引擎（内存态），
/// **不创建会话文件、不广播 `sessionCreated` / `conversationListChanged`**——
/// `meta.json` / `.jsonl` 只在第一条消息持久化（`appendMessage`）时创建，
/// 否则「点了新建但没发消息」会在磁盘上留下一个空对话并出现在列表里。
/// 没有工作目录时直接静默返回（不报错）。
fn start_conversation(core: &Arc<Core>, session_id: &str, event: &Value) {
    if session_id.is_empty() {
        return;
    }
    // 会话工作目录的登记入口是 `sessionWorkspaceAssigned`（事件载荷不携带目录，
    // 只按会话解析）。
    let project = config::project_root(session_id).ok().unwrap_or_default();
    if project.is_empty() {
        return;
    }

    // 文件存储归属（specs/045 FR-001）：创建时一次写定，之后不变。缺失即真实工作区
    // （宿主版本较旧 / 存量会话），与落盘口径一致。
    let storage = engine::work_view_storage_from_text(event.get("storage").and_then(Value::as_str));
    {
        let state = core.session(session_id);
        let mut guard = state.lock().unwrap();
        guard.project = Some(project.clone());
        guard.storage = storage;
    }
    // 隔离视图只**登记**，不建目录、不挂载：真正需要是在第一次工具调用时
    // （`ensure_work_view`），纯声明性对话（只发一条消息就关）不留任何磁盘痕迹。
    if storage == engine::WorkViewStorage::Isolated {
        match crate::work_view::WorkView::register(&project, session_id) {
            Ok(_) => {}
            // 能力不可用 / 已登记：记日志即可，工具按真实磁盘执行（FR-007 的设计允许降级，
            // 但必须留痕，不能静默）
            Err(reason) => eprintln!(
                "[core] 会话 {session_id} 的隔离工作视图登记失败：{reason}（工具按真实工作区执行）"
            ),
        }
    }
    core.emit_runtime();
}
