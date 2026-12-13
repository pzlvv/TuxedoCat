//! 会话生命周期与配置：内存态登记、加载、关闭 / 删除、标题 / 工作模式 / 会话级配置。
//!
//! 由 `src/engine.rs` 声明为子模块；父模块与兄弟模块的条目经 `use super::…` 引入。

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use crate::{compact, config, history, prompt, tools, util};

use super::*;

impl Core {
    pub fn session(&self, session_id: &str) -> Arc<Mutex<SessionState>> {
        let mut sessions = self.sessions.lock().unwrap();
        if !sessions.contains_key(session_id) {
            let agent_mode = config::default_agent_mode();
            // 存量会话的内存态从 meta.json 恢复归属（specs/045 FR-001）：`conversationStarted`
            // 只为新建对话重放，会话重开（重启后加载）时磁盘是唯一来源。
            //
            // 必须在放锁之后读盘：`storage_of_session` 要枚举项目目录，把它放在
            // `sessions` 锁内会让建会话这一步等磁盘，而磁盘慢时其它会话的读写一起卡住。
            drop(sessions);
            let storage = history::storage_of_session(session_id);
            sessions = self.sessions.lock().unwrap();
            // 重取锁后重新判定：并发建同一会话时只有一个赢家，另一个直接复用它
            if !sessions.contains_key(session_id) {
                let mut state = SessionState::new(agent_mode, None);
                state.storage = storage;
                sessions.insert(session_id.to_string(), Arc::new(Mutex::new(state)));
                self.session_order
                    .lock()
                    .unwrap()
                    .push(session_id.to_string());
            }
        }
        sessions.get(session_id).unwrap().clone()
    }

    pub fn session_if_exists(&self, session_id: &str) -> Option<Arc<Mutex<SessionState>>> {
        self.sessions.lock().unwrap().get(session_id).cloned()
    }

    /// 会话当前是否空闲（未登记视为空闲）。
    /// 运行中的会话不伪造「会话中断」的取消结果。
    pub fn session_is_idle(&self, session_id: &str) -> bool {
        match self.session_if_exists(session_id) {
            None => true,
            Some(state) => state.lock().unwrap().is_idle(),
        }
    }

    pub fn drop_session(&self, session_id: &str) {
        // 会话实例释放即释放会话锁（specs/032）：句柄 Drop 解内核锁；
        // 崩溃 / 被杀路径由内核兜底。删除流程先走这里再删目录（Windows 上活动
        // 句柄会挡住目录删除）
        self.session_locks.lock().unwrap().remove(session_id);
        // 会话已从快照移除；进程级待压缩注册表也要清理，避免 id 复用时残留
        compact::unmark_pending_compact(session_id);
        // 该会话作为子代理的登记条目随会话终结注销（只注销自身、不级联：
        // 存活的子孙会话仍靠登记保持递归中止可达，见
        // specs/defects/subagent-registry-outlives-dropped-sessions 的不变量）
        crate::subagent::unregister(session_id);
        // 读后失效守卫的记录按会话存放（specs/038 FR-003）：所有释放路径都经过
        // 这里，跟着一起清，避免全局表无界增长
        crate::read_guard::clear_session(session_id);
        self.sessions.lock().unwrap().remove(session_id);
        self.session_order
            .lock()
            .unwrap()
            .retain(|id| id != session_id);
    }

    /// 当前登记的全部会话 id（按创建序）。
    ///
    /// 只服务测试 harness 收尾清场（见 `test_support.rs` 的 `EngineHarness::drop`），
    /// 不是 Core 契约的一部分，因此只在测试构建里编译，避免生产构建的 dead_code 告警。
    #[cfg(test)]
    pub fn session_ids(&self) -> Vec<String> {
        self.session_order.lock().unwrap().clone()
    }

    /// 会话工作目录：会话级登记优先，其次 `meta.json` 的 `project`，最后活动工作目录
    pub fn project_of(&self, session_id: &str) -> Result<String, String> {
        if let Some(state) = self.session_if_exists(session_id) {
            if let Some(project) = state.lock().unwrap().project.clone() {
                return Ok(project);
            }
        }
        if let Some(project) = history::project_of_session(session_id) {
            return Ok(project);
        }
        config::project_root(session_id)
    }

    pub fn on_host_environment(&self, env: config::HostEnvironment) {
        config::set_host_environment(env);
        let _ = config::ensure_config_dirs();
        // Core 不感知语言（`docs/architecture/core-ui-separation.md` 第 4.8 节）：宿主环境里没有
        // locale 字段，面向界面的文本以「键 + 参数」经 `CoreEvent.notice` 交给 UI 翻译。
        self.log("Standalone Core ready.");
    }

    pub fn on_conversation_opened(&self, session_id: &str) {
        if let Err(error) = self.ensure_loaded(session_id) {
            // specs/032 FR-001：会话被其他实例持有——硬拒绝：发占用通知、
            // 不建会话状态、不建 MCP 引用
            if crate::session_lock::is_lock_rejection(&error) {
                self.emit_locked_notice(session_id, crate::core_text::SESSION_LOCKED_OPEN, &error);
            }
            return;
        }
        // MCP：会话被打开 → 按该会话的启用列表建立引用（幂等，后台串行执行）。
        // MCP 的生命周期由 core 的会话生命周期驱动，
        // 不绑在 UI 的视图生命周期上。
        crate::mcp::on_session_opened(session_id);
        self.emit_runtime();
    }

    /// `UiEvent.userChoicePendingChanged`：宿主上报「该会话的用户选择框是否在
    /// webview 里等待应答」。
    ///
    /// 这是宿主侧
    /// 「已弹出 / 已应答 / 已释放」的事实，与 core 自己发 `CoreRequest` 期间置位的
    /// `waiting` 共同决定 `sessionRuntime.waiting`。core 发请求时先置 true，应答后
    /// 置 false；宿主这条事件在弹出 / 应答 / 视图销毁时补一次，两边最终一致。
    pub fn on_user_choice_pending(&self, session_id: &str, pending: bool) {
        let state = self.session(session_id);
        state.lock().unwrap().waiting = pending;
        // `emit_runtime` 内部按快照 diff，无变化时不发事件（对齐 `pushIfChanged`）
        self.emit_runtime();
    }

    pub fn on_conversation_closed(&self, session_id: &str) {
        // 对齐 `releaseSessionResources` 的第 1 步（`Integration.abortSessionTree`）：
        // 会话关闭时中止整棵工作树（前台查询 + 后台 Bash + 递归子代理），
        // 避免孤儿进程 / 子代理继续跑。
        self.abort_session_scope(session_id, &mut HashSet::new(), &mut Vec::new());
        self.drop_session(session_id);
        tools::clear_session_todos(session_id);
        // MCP：会话关闭 → 释放该会话的全部引用（归零的 server 进延迟回收）
        crate::mcp::on_session_closed(session_id);
        self.emit_runtime();
    }

    pub fn on_conversation_deleted(&self, session_id: &str) {
        // conversationDeleted 对闭包里每个会话先中止、释放资源再删盘：
        // **先**中止在跑的查询，再删盘。否则运行中的轮次会在删除后继续
        // `append_message`，把 `<sid>.jsonl` / `<sid>.meta.json` 重新建出来，会话"复活"。
        // 受影响闭包与 `deleteConversation` 相同：会话自身 + 所有层级的子孙对话。
        let project = self.project_of(session_id).ok();
        let closure = project
            .as_deref()
            .map(|project| history::conversation_closure(session_id, project))
            .unwrap_or_else(|| vec![session_id.to_string()]);
        // specs/032 FR-002：删除是变更入口——闭包内任一会话被其他实例持有则整体
        // 拒绝、数据零改动（含子孙对话）。已装载（Registered）放行；目录解析不出
        // 的会话无数据可锁，放行
        for id in &closure {
            match crate::session_lock::begin_mutation(self, id) {
                Ok(lease) => drop(lease),
                Err(crate::session_lock::LockError::Io(_)) => {}
                Err(error) => {
                    self.emit_locked_notice(
                        session_id,
                        crate::core_text::SESSION_LOCKED_CHANGE,
                        &error.to_string(),
                    );
                    return;
                }
            }
        }
        for id in &closure {
            // 删除不是用户取消：不回报取消
            self.abort_session_scope(id, &mut HashSet::new(), &mut Vec::new());
            self.drop_session(id);
            tools::clear_session_todos(id);
            // MCP：释放引用 + 清掉会话级启用覆盖（对齐 `clearSessionMcpOverride`）
            crate::mcp::on_session_closed(id);
            crate::mcp_config::clear_session_mcp_override(id);
        }
        if let Some(project) = project {
            let _ = history::delete_conversation(session_id, &project);
        }
        self.emit(json!({ "type": "conversationListChanged" }));
    }

    /// 只写 `meta.json` 的标题，不发任何事件。
    ///
    /// `meta.json` 缺失时**建档**：显式改标题（用户重命名 / 智能命名 / spin 改名）
    /// 必须落到磁盘，否则广播出去的 `titleChanged` 与磁盘不一致——重启 / 刷新列表后
    /// 标题回到「未命名」。`messageCount` 从已落盘的 `.jsonl` 数出（口径同
    /// `touch_metadata`），并补空 `.jsonl`（加载要求文件存在）。
    /// 返回 `false` 表示会话没有工作目录（标题没写成）。
    fn write_conversation_title(&self, session_id: &str, title: &str) -> bool {
        let Ok(project) = self.project_of(session_id) else {
            return false;
        };
        let count = history::count_messages(&history::load_messages(session_id, &project));
        let title = title.to_string();
        let title_for_fallback = title.clone();
        let _ = history::update_metadata(
            session_id,
            &project,
            || {
                json!({
                    "sessionId": session_id,
                    "project": project,
                    "title": title_for_fallback,
                    "createdAt": util::now_millis(),
                    "updatedAt": util::now_millis(),
                    "messageCount": count,
                })
            },
            |metadata| {
                metadata["title"] = json!(title);
            },
        );
        if let Ok(path) = history::messages_path(session_id, &project) {
            if !path.exists() {
                let _ = std::fs::write(&path, "");
            }
        }
        true
    }

    /// `/spin` 等「内部改标题」路径：写 `meta.json` 并广播 `titleChanged`
    /// `titleChanged` 的事件表来源包含 skills/bundled/spin，
    /// webview 靠它刷新打开中对话的标题栏。
    /// 不涉及 `conversationRenamed`——那是 UI 发起重命名的 UiEvent，方向不同。
    /// 列表变化与重命名同口径：标题已落盘，广播 `conversationListChanged` 让宿主
    /// 重读磁盘分发。返回 `false` 表示会话没有工作目录（标题没写成）。
    pub fn update_conversation_title(&self, session_id: &str, title: &str) -> bool {
        if !self.write_conversation_title(session_id, title) {
            return false;
        }
        self.emit(json!({ "type": "titleChanged", "sessionId": session_id, "title": title }));
        self.emit(json!({ "type": "conversationListChanged" }));
        true
    }

    /// 工作模式切换的唯一写入点（specs/016 FR-004 / FR-005）：改
    /// `SessionState.work_mode`、写 `meta.json` 的 `workMode`、广播 `workModeChanged`。
    /// 调用方：`spin_host.rs` 的进入点。spin 单向，生产路径不写回 `Normal`
    /// （`Normal` 只作为缺省值与存量会话的恢复值）。
    /// 会话已删除（`session_if_exists` 为空）时整体跳过——不复活会话、不落盘、不发事件。
    pub fn set_work_mode(&self, session_id: &str, mode: WorkMode) {
        let Some(state) = self.session_if_exists(session_id) else {
            return;
        };
        state.lock().unwrap().work_mode = mode;
        let Ok(project) = self.project_of(session_id) else {
            return;
        };
        let mode_text = work_mode_text(mode);
        let _ = history::update_metadata(
            session_id,
            &project,
            || json!({ "sessionId": session_id, "project": project }),
            |metadata| {
                metadata["workMode"] = json!(mode_text);
            },
        );
        self.emit(json!({
            "type": "workModeChanged",
            "sessionId": session_id,
            "workMode": mode_text,
        }));
    }

    pub fn on_conversation_renamed(&self, session_id: &str, title: &str) {
        // specs/032 FR-002：变更全锁——被其他实例持有时拒绝，数据零改动。
        // 本 Core 已装载（Registered）放行；未装载取短持有租约，锁内写入
        let lease = match crate::session_lock::begin_mutation(self, session_id) {
            Ok(lease) => lease,
            // Io（目录解析 / 磁盘错误）不是占用：静默返回（与既有行为一致），
            // 只有锁拒绝发占用通知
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
        let _ = &lease;
        // meta.json 缺失时建档
        // （标题先落盘），再照常广播事件——UI 只消费真实数据变更后的事件。
        if !self.write_conversation_title(session_id, title) {
            return;
        }
        // 对齐 `initializeCoreEvents` 的 conversationRenamed：
        // 先广播 titleChanged（宿主据此更新标题栏），再广播列表变化。
        self.emit(json!({ "type": "titleChanged", "sessionId": session_id, "title": title }));
        self.emit(json!({ "type": "conversationListChanged" }));
    }

    pub fn on_context_updated(&self, session_id: &str, changes: &[Value]) {
        let Ok(project) = self.project_of(session_id) else {
            return;
        };
        let _ = history::update_context(session_id, &project, changes);
    }

    pub fn on_session_config_changed(&self, session_id: &str, change: &Value) {
        let Some(key) = change.get("key").and_then(Value::as_str) else {
            return;
        };
        // specs/032 FR-002：会话配置变更是变更入口——被其他实例持有时拒绝
        let lease = match crate::session_lock::begin_mutation(self, session_id) {
            Ok(lease) => lease,
            // Io 不是占用：静默返回，只有锁拒绝发占用通知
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
        let _ = &lease;
        let value = change.get("value").cloned().unwrap_or(Value::Null);
        let state = self.session(session_id);
        // 广播给 UI 的 change 与 TS 契约逐字段对齐：model 用 `ref` 承载身份，其余用 `value`。
        let emitted: Value = match key {
            "model" => {
                let model = value
                    .get("model")
                    .and_then(Value::as_str)
                    .map(|value| value.to_string());
                let provider = value
                    .get("provider")
                    .and_then(Value::as_str)
                    .map(|value| value.to_string());
                {
                    let mut state = state.lock().unwrap();
                    state.model = model.clone();
                    state.provider = provider.clone();
                }
                if let Ok(project) = self.project_of(session_id) {
                    let _ = history::update_context(
                        session_id,
                        &project,
                        &[
                            json!({ "key": "model", "value": model }),
                            json!({ "key": "provider", "value": provider }),
                        ],
                    );
                }
                json!({
                    "key": "model",
                    "ref": { "model": model, "provider": provider },
                })
            }
            "agentMode" => {
                let mode = value.as_str().unwrap_or("manual").to_string();
                state.lock().unwrap().agent_mode = mode.clone();
                self.persist_context(session_id, json!({ "key": "agentMode", "value": mode }));
                json!({ "key": "agentMode", "value": mode })
            }
            "thinkingEffort" => {
                let mode = value.as_str().unwrap_or("off").to_string();
                state.lock().unwrap().thinking_effort = Some(mode.clone());
                // 落盘字段沿用既有名字 thinkingMode
                self.persist_context(session_id, json!({ "key": "thinkingMode", "value": mode }));
                json!({ "key": "thinkingEffort", "value": mode })
            }
            "webSearch" => {
                let enabled = value.as_bool().unwrap_or(false);
                state.lock().unwrap().web_search = Some(enabled);
                self.persist_context(session_id, json!({ "key": "webSearch", "value": enabled }));
                json!({ "key": "webSearch", "value": enabled })
            }
            "mcpEnabled" => {
                // `value` 是**该会话启用后的完整 server 名列表**。写入 meta.json 的会话覆盖，
                // 再让 MCPHost 按新列表差量同步连接。
                let names: Vec<String> = value
                    .as_array()
                    .map(|items| {
                        items
                            .iter()
                            .filter_map(Value::as_str)
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                crate::mcp_config::write_session_enabled(session_id, &names);
                crate::mcp::on_session_enabled_changed(session_id);
                json!({ "key": "mcpEnabled", "value": names })
            }
            _ => change.clone(),
        };
        self.emit(json!({
            "type": "sessionConfigChanged",
            "sessionId": session_id,
            "change": emitted,
        }));
    }

    /// 把一条会话级配置写进 `meta.json` 的 context
    pub(super) fn persist_context(&self, session_id: &str, change: Value) {
        if let Ok(project) = self.project_of(session_id) {
            let _ = history::update_context(session_id, &project, &[change]);
        }
    }

    /// 载入会话消息（首次打开时从磁盘读）
    pub fn ensure_loaded(&self, session_id: &str) -> Result<(), String> {
        let project = self.project_of(session_id)?;
        // specs/032 FR-001：装载先取会话锁；被其他实例持有时硬拒绝。
        // 前缀供 `is_lock_rejection` 判别（调用方只对锁拒绝发占用通知）
        if let Err(error) = crate::session_lock::acquire_for_core(self, session_id, &project) {
            return Err(format!(
                "{}{}",
                crate::session_lock::LOCK_REJECT_PREFIX,
                error
            ));
        }
        let state = self.session(session_id);
        let mut state = state.lock().unwrap();
        if state.project.is_none() {
            state.project = Some(project.clone());
        }
        if state.messages.is_empty() {
            let mut messages = history::load_messages(session_id, &project);
            // `last_uuid` 取**落盘**的最后一条消息：从后往前找
            // 第一条非 `tool_recovered_*` 的消息，避免后续新消息的 parentUuid 挂到
            // 合成恢复消息上（其自身 parentUuid 指向 tool_use 所属 assistant）。
            state.last_uuid = messages.iter().rev().find_map(|message| {
                let uuid = message.get("uuid").and_then(Value::as_str)?;
                if uuid.starts_with("tool_recovered_") {
                    None
                } else {
                    Some(uuid.to_string())
                }
            });
            // 磁盘上的消息都视为已落盘；下面补的合成 tool_result 等下一次持久化时机补写
            state.persisted_count = messages.len();
            // 崩溃恢复：给缺失 tool_result 的 tool_use 补取消结果（内存）
            history::ensure_tool_results(&mut messages);
            state.messages = messages;
        }
        if let Some(metadata) = history::load_metadata(session_id, &project) {
            state.agent_mode = prompt::agent_mode_of(&metadata);
            // 恢复创建者归属（specs/025 FR-002）：缺失 / 形态不对是数据异常，加载失败
            // 不回退（未发布无兼容义务）
            state.creator = history::creator_of_metadata(&metadata)?;
            // 驱动收尾是进程内存事实（Core 重启即失）：重启后加载的子代理会话必然
            // 已收尾（子代理驱动不跨重启），按「子代理会话且非运行态」补推导
            // `sub_agent_driver_done`，`on_user_message` 的收尾守卫对重启后打开的
            // 子代理会话同样成立。运行中的子代理状态在内存里（`running = true`），
            // 不会走到这里。
            if state.is_sub_agent_session() && !state.running {
                state.sub_agent_driver_done = true;
            }
            let (provider, model) = history::model_ref_of_session(session_id, &project);
            state.provider = provider;
            state.model = model;
            // 恢复会话级 thinkingMode / webSearch（meta.json 优先，其次 settings 默认）
            let context = metadata.get("context");
            state.thinking_effort = context
                .and_then(|value| value.get("thinkingMode"))
                .and_then(Value::as_str)
                .map(|value| value.to_string())
                .or_else(|| Some(config::default_thinking_effort()));
            state.web_search = context
                .and_then(|value| value.get("webSearch"))
                .and_then(Value::as_bool)
                .or_else(|| Some(config::default_web_search()));
            // 旧会话 meta.json 里残留的 `context.promptMode` 是不读不删的历史键：
            // 读-改-写整份保留即可，这里不做迁移也不参与任何判定。
            // 恢复工作模式（specs/016 FR-005）：应用中断在 spin 执行中时 meta 停在
            // spin，重启加载后保持 spin 态（UI 禁用输入）。spin 单向，恢复出的会话
            // 同样不退出（abort 也不恢复 Normal）。
            if let Some(text) = metadata.get("workMode").and_then(Value::as_str) {
                state.work_mode = work_mode_from_text(text);
            }
        }
        Ok(())
    }
}
