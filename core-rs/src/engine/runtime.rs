//! 会话运行时事实：事件上报、全量运行时快照与空闲 / 前台忙碌判定。
//!
//! 由 `src/engine.rs` 声明为子模块；父模块与兄弟模块的条目经 `use super::…` 引入。

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use crate::{compact, power};

use super::*;

impl Core {
    pub(crate) fn emit(&self, event: Value) {
        let mut bus = self.bus.lock().unwrap();
        bus.emit(event);
    }

    pub(super) fn log(&self, message: &str) {
        let mut bus = self.bus.lock().unwrap();
        bus.log(message);
    }

    /// 推全量会话运行时状态（根事实 + 派生 `idle`）。
    ///
    /// 状态没变时不发事件；
    /// 有变化时按会话插入序推全量快照（消费者不维护状态表）。
    ///
    /// 快照字段（``docs/architecture/principles.md` 第 8 节）：暴露
    /// `queryRunning` / `waiting` / `compacting` / `pendingCompact` /
    /// `backgroundRunning` / `subAgentRunning` 根事实，`idle` 是其余根事实的合取
    /// （`pendingCompact` 不参与——排队不是正在执行的工作）。流水灯 / 托盘读 `idle`；
    /// abort 按钮按根事实推导三态（`docs/features/abort-button.md`）。
    pub fn emit_runtime(&self) {
        let order = self.session_order.lock().unwrap().clone();
        // 先读待压缩注册表再锁 sessions：`drop_session` 的顺序是
        // 「PENDING_COMPACT → sessions」，这里反序会形成锁序倒置。
        let pending_compact: HashMap<String, bool> = order
            .iter()
            .map(|session_id| (session_id.clone(), compact::is_pending_compact(session_id)))
            .collect();
        let sessions = self.sessions.lock().unwrap();
        let states: Vec<Value> = order
            .iter()
            .filter_map(|session_id| sessions.get(session_id).map(|state| (session_id, state)))
            .map(|(session_id, state)| {
                let (
                    running,
                    pending,
                    waiting,
                    compacting,
                    background,
                    parent,
                    sub_agent_desc,
                    creator,
                ) = {
                    let state = state.lock().unwrap();
                    (
                        state.running,
                        state.pending_user_message.is_some(),
                        state.waiting,
                        state.compacting,
                        state.background,
                        state.parent_session_id.clone(),
                        state.sub_agent_description.clone(),
                        state.creator.clone(),
                    )
                };
                // 运行中后台任务清单（specs/019 FR-001）：`TASKS` 锁在此处短暂获取，
                // 锁序单向 `sessions → TASKS`——bash_task 的引擎回调都在释放 `TASKS`
                // 锁之后才发生，无反向路径。
                let background_tasks = crate::bash_task::running_tasks_for_session(session_id);
                // 待压缩登记在进程级注册表（`compact.rs` 的 `PENDING_COMPACT`），
                // 快照只做投影，不在 `SessionState` 里再存一份。
                let pending_compact = pending_compact.get(session_id).copied().unwrap_or(false);
                // `pending_user_message` 是「已入队、消费循环即将接手」的窗口，与
                // 入队即 markQueryRunning(true)。
                let query_running = running || pending;
                // 对齐 `sessionRuntime.toSnapshot`：递归判定——自身不忙**且**所有已登记
                // 子代理都空闲，父会话才算空闲。
                let idle = Core::is_idle_deep(&sessions, session_id, &mut HashSet::new());
                let sub_agent_running = Core::has_busy_subagent(&sessions, session_id);
                // 本地子代理的登记时刻（specs/054 FR-002）：悬停明细的「已执行时间」起点。
                // 未登记（普通会话 / 恢复路径）为 None，UI 只省略时长（AC-4）。
                let sub_agent_started_at = crate::subagent::created_at(session_id);
                // 远程子代理清单（specs/054 FR-003）：发起方只有登记表，投影成明细供
                // 悬停浮层展示；与 `subAgentRunning` 同源同发（都在同一次 emit_runtime）。
                let remote_sub_agents = crate::subagent::remote_sub_agents_for_session(session_id);
                Core::runtime_state_json(
                    session_id,
                    idle,
                    waiting,
                    query_running,
                    compacting,
                    pending_compact,
                    background,
                    sub_agent_running,
                    parent.as_deref(),
                    &creator,
                    &background_tasks,
                    sub_agent_desc.as_deref(),
                    sub_agent_started_at,
                    &remote_sub_agents,
                )
            })
            .collect();
        drop(sessions);
        {
            let mut last = self.last_runtime.lock().unwrap();
            if *last == states {
                return;
            }
            *last = states.clone();
        }
        // 任一会话非 idle → 阻断本进程所在机器的睡眠（宿主侧另有 Electron 的实现，
        // 见 power 模块头注释）。放在 diff 之后：快照没变则忙闲也没变，阻断状态已是对的。
        power::set_prevent_sleep(power::should_prevent_sleep(&states));
        self.emit(json!({ "type": "sessionRuntimeChanged", "states": states }));
    }

    /// 单个会话的运行时快照 JSON。
    ///
    /// 字段集合由 `core-rs/fixtures/runtimeState.json` 锁定（Rust 侧
    /// `main_tests` 的 `runtime_state_fields_match_parity_fixture`；TS 侧无自动锁定，
    /// 镜像类型在 `src/shared/AssistantEventBus.ts` 与 `src/webview/types.ts`）——
    /// 增删字段必须同步 fixture 与两侧类型。
    pub(crate) fn runtime_state_json(
        session_id: &str,
        idle: bool,
        waiting: bool,
        query_running: bool,
        compacting: bool,
        pending_compact: bool,
        background: bool,
        sub_agent_running: bool,
        parent_session_id: Option<&str>,
        creator: &SessionCreator,
        background_tasks: &[crate::bash_task::RunningTask],
        sub_agent_description: Option<&str>,
        sub_agent_started_at: Option<u64>,
        remote_sub_agents: &[crate::subagent::RemoteAgentBrief],
    ) -> Value {
        json!({
            "sessionId": session_id,
            "idle": idle,
            "waiting": waiting,
            "queryRunning": query_running,
            "compacting": compacting,
            // 手动压缩已登记、等前台工作收尾后执行（`compact.rs` 的 `PENDING_COMPACT`）。
            // 不参与 `idle` 派生：排队不是正在执行的工作。
            "pendingCompact": pending_compact,
            "backgroundRunning": background,
            "subAgentRunning": sub_agent_running,
            // 父会话 id（本地子代理会话才有；普通会话与跨工作区对话为 `null`，
            // specs/025 FR-002）。树事实，归属语义读 `creator`。
            "parentSessionId": parent_session_id,
            // 会话创建者（specs/025 FR-002）：归属根事实，完成提醒 / 未读绿灯的
            // 抑制与输入禁用据此判定（TS 镜像 `sessionCreator.ts` 判别联合）。
            "creator": creator,
            // 运行中后台 Bash 任务清单（specs/019 FR-001，注册序；空集为 `[]`）。
            // pid / 输出预览不进契约；`startedAt` 是悬停明细的「已执行时间」起点
            // （specs/054 FR-001），写定后不变，不随秒数流逝参与 diff。
            "backgroundTasks": background_tasks
                .iter()
                .map(|task| {
                    json!({
                        "taskId": task.task_id,
                        "description": task.description,
                        "command": task.command,
                        "startedAt": task.start_time,
                    })
                })
                .collect::<Vec<Value>>(),
            // 子代理创建时的 Agent 工具 description（specs/019 FR-001）；
            // 普通会话与恢复路径为 `null`，UI 显示回退文案。
            "subAgentDescription": sub_agent_description,
            // 本地子代理的登记时刻（specs/054 FR-002）：悬停明细的「已执行时间」起点；
            // 未登记（普通会话 / 恢复路径）为 `null`，UI 只省略时长。
            "subAgentStartedAt": sub_agent_started_at,
            // 发起方会话仍在登记的远程子代理（specs/054 FR-003），登记序；空集为 `[]`。
            // 与 `subAgentRunning` 同源同发：结束事件 / 目标不可达时注销，两者一起收敛。
            "remoteSubAgents": remote_sub_agents
                .iter()
                .map(|agent| {
                    json!({
                        "sessionId": agent.id,
                        "description": agent.description,
                        "workspaceId": agent.target_workspace_id,
                        "startedAt": agent.created_at,
                    })
                })
                .collect::<Vec<Value>>(),
        })
    }

    // ==================== UiEvent 入口 ====================

    /// 递归判定会话是否空闲（对齐 `sessionRuntime.isIdleInSnapshot`）。
    ///
    /// 自身 `query`(running) / `waiting` / `background` 任一为真 → 不空闲；
    /// 再看它登记的子代理是否都空闲（子代理自己也可能有后台 Bash / 更下层子代理）。
    /// 未登记的会话按空闲处理；`visiting` 做环保护。
    ///
    /// 每次只持有一把 `SessionState` 锁（递归前先释放），避免与
    /// `run_consumer` 的「持 SessionState → 取子代理表」顺序交叉成死锁。
    fn is_idle_deep(
        sessions: &HashMap<String, Arc<Mutex<SessionState>>>,
        session_id: &str,
        visiting: &mut HashSet<String>,
    ) -> bool {
        if !visiting.insert(session_id.to_string()) {
            return true;
        }
        if let Some(state) = sessions.get(session_id) {
            if !state.lock().unwrap().is_idle() {
                return false;
            }
        }
        for child in crate::subagent::list_for_creator(session_id) {
            // specs/023 FR-006：跨工作区子代理没有本地会话状态，`is_idle_deep` 会把它
            // 当空闲；结束事件到达前一律按「运行中」计入。
            if crate::subagent::is_remote(&child) {
                return false;
            }
            if !Self::is_idle_deep(sessions, &child, visiting) {
                return false;
            }
        }
        true
    }

    /// 该会话是否有非 idle 的已登记子代理（递归）。
    ///
    /// 对每个已登记子代理单独判定它
    /// 自己的子树是否空闲。子代理完成一轮后可能仍留在注册表里等 Reply，此时它空闲，
    /// 父会话的 `subAgentRunning` 为假（`docs/features/abort-button.md` FR-001）。
    fn has_busy_subagent(
        sessions: &HashMap<String, Arc<Mutex<SessionState>>>,
        session_id: &str,
    ) -> bool {
        for child in crate::subagent::list_for_creator(session_id) {
            // specs/023 FR-006：远程子代理在结束事件到达前一直算忙
            if crate::subagent::is_remote(&child) {
                return true;
            }
            if !Self::is_idle_deep(sessions, &child, &mut HashSet::new()) {
                return true;
            }
        }
        false
    }

    /// 会话是否空闲（`sessionResources.isSessionIdle` 的唯一入口）：
    /// 自身不忙**且**所有已登记子代理都空闲。
    pub fn is_session_idle(&self, session_id: &str) -> bool {
        let sessions = self.sessions.lock().unwrap();
        Core::is_idle_deep(&sessions, session_id, &mut HashSet::new())
    }

    /// 前台是否仍在工作——abort 按钮的红色档。
    ///
    /// 判据只看该会话自身的前台工作（查询 / 压缩 / 排队待消费的用户消息），**不含**
    /// 后台 Bash 任务与非 idle 子代理：后者是按钮的黄色档（`docs/features/abort-button.md`
    /// FR-001）。手动压缩按它决定「立即执行 / 登记待压缩」——后台工作不阻止压缩，
    /// 压缩期间它们的通知只入队（`docs/features/compaction.md` FR-002）。
    pub fn foreground_busy(&self, session_id: &str) -> bool {
        match self.session_if_exists(session_id) {
            None => false,
            Some(state) => {
                let state = state.lock().unwrap();
                state.running || state.compacting || state.pending_user_message.is_some()
            }
        }
    }
}
