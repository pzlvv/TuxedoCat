//! 会话引擎的共享状态类型：会话状态、排队消息、工作模式与存储归属。
//!
//! 由 `src/engine.rs` 声明为子模块并原样转出；父模块与兄弟模块的条目经 `use super::…` 引入。

use std::collections::{HashMap, HashSet};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use serde_json::Value;

/// 一条待消费的自动消息（对齐 `QueryEngine.agentMessageQueue` 的
/// `{ content, agentId, source }`）。
#[derive(Clone)]
pub struct AgentMessage {
    pub content: String,
    /// `bash` = 后台 Bash 完成通知（纯文本渲染）；`agent` = 子代理 Reply
    /// （markdown + From 头）。
    pub origin: String,
    /// 来源会话：子代理 Reply 是子会话 id；后台任务通知为空串。
    pub from_session_id: String,
}

/// 会话工作模式。
///
/// `spin`：主会话不参与 LLM 消费循环，只由 SpinLoop 循环起子代理
/// 。由 `spin_host.rs` 在 `/spin` 进入时设置；**单向**——SpinLoop 结束（完成 /
/// 中止 / 失败）也不恢复 `Normal`，会话此后一直停留在 spin 态。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkMode {
    Normal,
    Spin,
}

/// 会话的文件存储归属（specs/045 FR-001）。
///
/// `Workspace` = 工具与 Bash 直接操作真实工作区；`Isolated` = 落在本对话私有的叠加
/// 工作视图上（`lowerdir` 是真实工作区，`upperdir` 是本对话的改动）。创建时一次写定。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkViewStorage {
    Workspace,
    Isolated,
}

/// `WorkViewStorage` 的落盘 / 事件文本（`meta.json` 的 `storage` 与
/// `conversationStarted` 载荷共用）。
pub fn work_view_storage_text(storage: WorkViewStorage) -> &'static str {
    match storage {
        WorkViewStorage::Workspace => "workspace",
        WorkViewStorage::Isolated => "isolated",
    }
}

/// 从落盘文本恢复归属：只有显式 `isolated` 是隔离视图，缺失 / 其它值都是真实工作区
/// （存量会话没有该字段）。
pub fn work_view_storage_from_text(text: Option<&str>) -> WorkViewStorage {
    match text {
        Some("isolated") => WorkViewStorage::Isolated,
        _ => WorkViewStorage::Workspace,
    }
}

/// `WorkMode` 的落盘 / 事件文本（`meta.json` 的 `workMode` 字段与
/// `workModeChanged` 载荷共用；specs/016 FR-005）
pub fn work_mode_text(mode: WorkMode) -> &'static str {
    match mode {
        WorkMode::Normal => "normal",
        WorkMode::Spin => "spin",
    }
}

/// 从落盘文本恢复 `WorkMode`；非法 / 缺失值按 `Normal`（存量会话没有该字段）
pub fn work_mode_from_text(text: &str) -> WorkMode {
    if text == "spin" {
        WorkMode::Spin
    } else {
        WorkMode::Normal
    }
}

/// 单个会话的运行时状态
pub struct SessionState {
    pub cancel: Arc<AtomicBool>,
    /// 手工转后台（`UiEvent.bashBackgroundRequested`）的循环暂停标记
    /// 。置位方：前台 Bash 手工
    /// 转后台成功；消费方：`run_query_loop` 在工具批收尾、下一轮 LLM 请求发起前。
    /// 新用户消息与中止都会清除残留标记（暂停只对「当时那轮查询」有意义）。
    pub pause_loop: crate::tools::LoopPauseSignal,
    pub running: bool,
    pub waiting: bool,
    /// 静默中止标记：本次中止是
    /// 业务主动结束（spin 子代理首次 Reply 后停止自身），查询循环收尾时**不回显**
    /// `*User Interrupted*`（见 `emit_user_interrupted`）。新的消费循环启动时随
    /// `cancel` 一并复位。
    pub silent_abort: bool,
    /// 子代理后台驱动已收尾：`run_sub_agent` 的驱动循环退出（完成 / 中止 / 催办耗尽 /
    /// 会话被删），此后不再跑消费循环、不再注入 Reminder，Reply 也不可能再投递。
    /// SpinLoop 的等待循环据此 + 自身 Idle 判定「子对话无 Reply 收尾」
    /// （docs/features/spin-execution.md 第 2 节）；Reminder 轮次之间消费循环短暂
    /// 退出的窗口不算收尾，必须是驱动的最终退出。普通（非子代理）会话恒为假。
    pub sub_agent_driver_done: bool,
    /// 子代理已调用过 `Reply`（`deliver_agent_reply` 按投递来源置位，仅子代理会话——
    /// `parent_session_id` 非空或 creator 为 agent 形态——会置位）：对话进入收尾，
    /// 排队中的用户消息就地丢弃（`take_queued_batch` 唯一收口）、新消息不再入队
    /// （`on_user_message` 守卫，docs/features/user-message-pipeline.md 第 3.3 节）。
    /// 与 `sub_agent_driver_done` 的差别：本标记在 Reply 工具执行的**当轮**置位
    /// （早于驱动退出），盖住「Reply 之后、驱动收尾之前」的窗口。普通会话恒为假。
    pub sub_agent_reply_called: bool,
    /// 已向创建者回报过「本子代理被用户取消」（`specs/defects/subagent-abort-reports-no-cancel-notice`）。
    ///
    /// 只由 [`Core::notify_creator_of_cancel`] 置位，重置只随会话重建：中止是单向的，
    /// 同一子代理不会「取消两次」，重复 abort（两阶段各命中一次）只回报一次。
    /// 普通会话恒为假。
    pub cancel_notice_sent: bool,
    /// 工作模式（`QueryEngine.workMode`）：`spin` 期间子代理 Reply 不进消费队列
    /// （见 `deliver_agent_reply` 的 spin 分支），由 SpinLoop 消费。单向：进入后
    /// 不再写回 `Normal`。
    pub work_mode: WorkMode,
    /// 本会话在 spin 运行期间由 SpinLoop 起的子代理（`from_session_id`）。
    ///
    /// 登记后这些子代理的 Reply 始终按 spin 语义处理（只落 silent 上下文、交给
    /// SpinLoop 判定），即使 Reply 在 SpinLoop 结束之后才到达，也不会被当成普通
    /// 自动消息喂给父对话的 LLM。
    pub spin_sub_agents: HashSet<String>,
    /// 已经在 spin 语义下消费过首条 Reply 的子代理。
    ///
    /// 同一子代理只响应一次：重复 / 迟到的 Reply 直接忽略，不再落盘、不再触发
    /// `emit_reply_delivered`，也不会进入父对话的消费队列。
    pub spin_replied: HashSet<String>,
    /// 待消费的用户消息（`QueryEngine.pendingUserMessage`）。
    ///
    /// **单槽位**：新消息直接
    /// **替换**排队中的旧消息，
    /// 不是追加（Agent 回复才追加，见 `agent_messages`）。
    ///
    /// 消息自带处置（内置命令 / `@` reminder / `/skill` 注入，见 `QueuedUserMessage`），
    /// 会话状态上不再另存待注入信息。
    pub pending_user_message: Option<QueuedUserMessage>,
    /// 待消费的重试批次（`UiEvent.queryRetryRequested`，specs/036 FR-003）。
    ///
    /// 与 `pending_user_message` 同型的单槽位：只在会话空闲时受理（忙碌 / spin /
    /// 已收尾子代理直接丢弃，见 `on_query_retry_requested`），因此不可能与真实
    /// 消息批次并存；消费循环弹出后按 `QueuedBatch::Retry` 跑一轮无用户消息的
    /// 查询（`run_turn(None)` 的既有 Reminder 形态），不落盘、不追加任何消息。
    pub pending_retry: bool,
    /// 内存中的消息（含尚未落盘的）
    pub messages: Vec<Value>,
    /// `messages` 中前多少条已经落盘。
    /// 崩溃恢复补出的合成 `tool_result` 只在内存里，下一次持久化时机按序补写。
    pub persisted_count: usize,
    pub last_uuid: Option<String>,
    pub agent_mode: String,
    pub project: Option<String>,
    /// 会话的文件存储归属（specs/045 FR-001）：`workspace` = 直接操作磁盘，
    /// `isolated` = 读写落在本对话的叠加工作视图上。创建时一次写定，之后不变。
    pub storage: WorkViewStorage,
    pub model: Option<String>,
    pub provider: Option<String>,
    /// 会话级思考强度覆盖（`thinkingEffortChanged` / 消息随带）
    pub thinking_effort: Option<String>,
    /// 会话级 Web Search 覆盖（`webSearchChanged` / 消息随带）
    pub web_search: Option<bool>,
    /// 待注入的 Reminder（`QueryEngine.pendingReminder`）：上一轮 LLM 回复「像话没说完」
    /// 时（stop_reason 非 end_turn，或正文以冒号结尾）自动补一条 silent 用户消息再跑一轮。
    pub pending_reminder: Option<String>,
    /// 待消费的自动消息（`QueryEngine.agentMessageQueue`）：后台 Bash 完成通知与
    /// 子代理 Reply。与用户消息分开存放：自动消息不占用「用户消息」的消费语义
    /// （见 `run_consumer` 的消费优先级）。
    pub agent_messages: Vec<AgentMessage>,
    /// 本会话是否有运行中的后台 Bash 任务（`sessionRuntime.background`）。
    /// 参与 `idle` 判定：有后台任务时该会话不算空闲。
    pub background: bool,
    /// 本会话是否正在压缩（`sessionRuntime.compacting`）。
    ///
    /// 与 `compact::is_compacting` 是两件事：前者是跨层可见的运行时事实（对话树 /
    /// 侧栏流水灯 / 空闲回收），后者给消费循环判断能否并发消费。参与 `idle` 判定。
    pub compacting: bool,
    /// 自动压缩的连续失败计数与轮次（`AutoCompactTrackingState`）
    pub auto_compact_tracking: Option<crate::compact::AutoCompactTracking>,
    /// 后台任务的周期性提醒时钟（`taskId -> 时钟`）。只在会话空闲时前进；
    /// 任务结束 / 会话关闭后清理。时钟项同时记着「上次访问时刻」，
    /// 查询结束的兜底提醒据此冷却。
    pub reminder_entries: HashMap<String, ReminderEntry>,
    /// 当前这轮消费是否由后台任务的 reminder 拉起（`deliver_background_reminder` 置位，
    /// 消费循环收尾消费后清零）。为真时收尾不再补兜底提醒：否则「提醒 → 查询 → 提醒」
    /// 会互相接力。
    pub reminder_driven_run: bool,
    /// 子代理会话的创建者（`AgentTool` 写入；普通会话为 None）。
    pub parent_session_id: Option<String>,
    /// 子代理会话的静态系统提示词（`AgentTool` 的 `staticSystemPrompt`）。
    /// 非空时**整体替换**组装出的系统提示词。
    pub static_system_prompt: Option<String>,
    /// system prompt 前缀（`QueryEngine.systemPromptPrefix`）：非空时拼在组装结果开头
    /// （Master 子代理 = 主对话同款提示词 + 开头 `## Communication` 段）。
    pub system_prompt_prefix: Option<String>,
    /// 跨工作区子代理的对端工作区身份（specs/028 FR-006）：`Transfer` 说明段
    /// 简详双形态的判定依据——`Some` 时 Tool Details 用详细形态并回填该身份。
    /// 形态随会话创建一次确定、会话内恒定。
    pub transfer_counterpart: Option<String>,
    /// 子代理角色（`Master`），落进 `meta.json` 的 `role`。
    pub sub_agent_role: Option<String>,
    /// 子代理创建时 Agent 工具调用的 description（specs/019 FR-001）：随
    /// `sessionRuntimeChanged` 快照暴露给宿主，abort 按钮悬停明细据此显示。
    /// 普通会话与恢复路径取不到时为 `None`（快照为 `null`，UI 显示回退文案）。
    pub sub_agent_description: Option<String>,
    /// 跨工作区子代理的来源已并入 creator（specs/025 FR-002），字段随其删除。
    pub creator: SessionCreator,
}

/// 会话创建者（specs/025 FR-002）：归属的唯一根事实。用户 prompt 发起为 `User`；
/// Agent 创建（本地子代理 / 跨工作区派发）携带创建方工作区身份与创建方会话 id——
/// 本地创建 `workspace_id` 为 `None`（工作区身份算法唯一落点是宿主
/// `workspaceIdentity.ts`，Core 不持该事实）。托盘完成抑制、未读绿灯武装、输入
/// 禁用、`Reply` 回传路由与跨工作区跳转都是它的只读投影；TS 镜像
/// `src/shared/sessionCreator.ts`，meta.json 落盘形态两侧一致。
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum SessionCreator {
    /// 用户 prompt 发起
    User,
    /// Agent 创建
    #[serde(rename_all = "camelCase")]
    Agent {
        /// 创建方工作区身份；本地创建为 `None`
        workspace_id: Option<String>,
        /// 创建方会话 id（本地子代理 = 父会话 id）
        session_id: String,
    },
}

/// 出队时解析出的 Skill 命令（对齐 `SkillDispatchInfo`）
#[derive(Clone, Debug)]
pub struct SkillInjection {
    pub skill_name: String,
    pub skill_args: String,
}

/// 一条用户消息进入上下文时要连带产生的注入。
///
/// 由消息内容算出、跟着消息走，不挂在会话状态上：同一条消息无论从轮次边界还是
/// 查询中途 flush 出队，带上的注入完全相同（`docs/features/user-message-pipeline.md`
/// FR-002）。这也让撤回 / 被替换 / 中止丢弃天然不会留下「上一条消息的注入」。
#[derive(Clone, Debug, Default)]
pub struct UserMessageInjection {
    /// `@` 工作区 command 的 reminder（specs/023 FR-008）
    pub mention_reminder: Option<String>,
    /// 命中的 `/skill` 命令
    pub skill: Option<SkillInjection>,
}

/// 排队中的一条用户消息：消息本体 + 它自带的处置结果。
///
/// 处置（内置命令 / `@` reminder / `/skill` 注入）在**入队时**按消息内容算一次，
/// 之后跟着消息走。这样「同一条消息的可观察效果」与它从哪个出口出队、用户什么时候
/// 按下发送都无关（`docs/features/user-message-pipeline.md` FR-002），撤回 / 被替换 /
/// 中止丢弃也不会把上一条消息的注入留给下一条。
#[derive(Clone, Debug)]
pub struct QueuedUserMessage {
    pub message: Value,
    /// 命中的内置命令（`/spin` 等）：只在轮次边界就地执行，不进 LLM 上下文。
    pub builtin: Option<crate::commands::BuiltinInvocation>,
    /// 进上下文时要连带产生的注入
    pub injection: UserMessageInjection,
}

impl QueuedUserMessage {
    /// 不带任何处置的消息（子代理任务提示、测试构造）。
    pub fn plain(message: Value) -> Self {
        Self {
            message,
            builtin: None,
            injection: UserMessageInjection::default(),
        }
    }
}

/// 一个后台任务的提醒调度项：
/// 纯时钟 + 上次推进时刻 + 上次访问时刻 + 已兜底标记。任务描述 / 命令 / 开始时间在
/// 推进时从注册表读取。
#[derive(Clone, Debug)]
pub struct ReminderEntry {
    pub clock: crate::bash_task::ReminderClock,
    pub last_tick_ms: u64,
    /// 上次「访问」该任务的时刻（周期提醒投递 / 查询结束）：查询结束兜底门槛据此冷却。
    /// 登记时取任务开始时间（任务刚起不算「已访问」）。
    pub last_accessed_ms: u64,
    /// 是否已经兜底提醒过（含手工转后台时预置的抑制标记）：sleep 豁免据此只生效一次
    /// 。
    pub fallback_reminded: bool,
}

impl SessionState {
    pub(super) fn new(agent_mode: String, project: Option<String>) -> Self {
        Self {
            cancel: Arc::new(AtomicBool::new(false)),
            pause_loop: crate::tools::LoopPauseSignal::default(),
            running: false,
            waiting: false,
            silent_abort: false,
            sub_agent_driver_done: false,
            sub_agent_reply_called: false,
            cancel_notice_sent: false,
            work_mode: WorkMode::Normal,
            spin_sub_agents: HashSet::new(),
            spin_replied: HashSet::new(),
            pending_user_message: None,
            pending_retry: false,
            messages: Vec::new(),
            persisted_count: 0,
            last_uuid: None,
            agent_mode,
            project,
            storage: WorkViewStorage::Workspace,
            model: None,
            provider: None,
            thinking_effort: None,
            web_search: None,
            pending_reminder: None,
            agent_messages: Vec::new(),
            background: false,
            compacting: false,
            auto_compact_tracking: None,
            reminder_entries: HashMap::new(),
            reminder_driven_run: false,
            parent_session_id: None,
            static_system_prompt: None,
            system_prompt_prefix: None,
            transfer_counterpart: None,
            sub_agent_role: None,
            sub_agent_description: None,
            creator: SessionCreator::User,
        }
    }

    /// 自身（不含下层子代理）是否空闲。
    ///
    /// 对外只读投影的消费方：SpinLoop 的等待循环判「子对话无 Reply 收尾」时与驱动
    /// 收尾标记合取（docs/features/spin-execution.md 第 2 节）；快照里的 `idle` 是
    /// 递归版本（`is_idle_deep`），两者口径差异见该节术语表。
    pub fn is_idle(&self) -> bool {
        // 对齐 `sessionRuntime.isIdleInSnapshot`：`query`(running) / `waiting` /
        // `compacting` / `background` 任一为真都不算空闲。
        !self.running
            && !self.waiting
            && !self.compacting
            && self.pending_user_message.is_none()
            && !self.background
    }

    /// 本会话是否子代理会话（本地子代理或跨工作区对话）。两个内存事实各覆盖一半：
    /// 本地子代理创建时写 `parent_session_id`，`creator` 要等 `ensure_loaded` 从 meta
    /// 恢复；跨工作区对话创建时写 `creator`（agent 形态）而 `parent_session_id` 恒
    /// `None`（specs/025 FR-001 / FR-002）。取或才是创建即成立的完整判据；
    /// 普通会话两者皆空。
    pub fn is_sub_agent_session(&self) -> bool {
        self.parent_session_id.is_some() || matches!(self.creator, SessionCreator::Agent { .. })
    }

    /// 子代理会话是否已收尾（`Reply` 已调用或驱动已退出）。
    ///
    /// 收尾判据的唯一入口（`docs/features/user-message-pipeline.md` FR-008：收尾即
    /// 对话已结束，队列不再投递）：用户输入（`on_user_message` / `on_query_retry_requested`）
    /// 与后台自动入口（`enqueue_agent_message` / `deliver_background_reminder`）同口径拒收。
    /// 普通会话恒为假：`sub_agent_reply_called` / `sub_agent_driver_done` 只对子代理会话置位
    /// （specs/defects/finished-subagent-revived-by-background-notice.md）。
    pub fn is_finished_sub_agent(&self) -> bool {
        self.is_sub_agent_session() && (self.sub_agent_reply_called || self.sub_agent_driver_done)
    }
}
