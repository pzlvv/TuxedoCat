//! 会话的文件存储归属与叠加工作视图：归属读写、父链所有者解析、视图就绪。
//!
//! 由 `src/engine.rs` 声明为子模块；父模块与兄弟模块的条目经 `use super::…` 引入。

use serde_json::{json, Value};

use crate::history;

use super::*;

/// 父链上溯的深度上限（specs/058 FR-002）：`parentSessionId` 成环时用它收敛成错误，
/// 而不是死循环。本地子代理最多一层（子代理内禁止再调 `Agent`），64 足够宽。
const WORK_VIEW_OWNER_DEPTH_LIMIT: usize = 64;

impl Core {
    /// 确保某会话的隔离工作视图已就绪，返回工具该用的状态（specs/045 FR-002 /
    /// specs/051 FR-010）。
    ///
    /// **三态而不是 `Option`**：「该会话不是隔离归属」（正常走真实磁盘）与「隔离归属但
    /// 视图不可用」（必须让工具报错）是两件事。把后者压成 `None` 会让视图建立失败悄悄
    /// 退回磁盘——正是 FR-010 要禁止的 fail-open。
    ///
    /// Core 重启后登记表是空的，因此这里按需补登记：会话归属存在 `meta.json` 里，
    /// 与「第一次工具调用」之间没有任何别的时机能重建它。
    ///
    /// **视图按所有者解析**（specs/058 FR-002）：`isolated` 的本地子代理与发起对话共用
    /// 同一份视图（同一上层目录、同一常驻代理），因此登记 / 取回 / 挂载 / 取句柄全部按
    /// `work_view_owner` 的结果做。所有者解析失败是数据异常，按视图不可用处理。
    pub fn ensure_work_view(&self, session_id: &str) -> crate::tools::WorkViewState {
        use crate::tools::WorkViewState;
        if self.session_storage(session_id) != WorkViewStorage::Isolated {
            return WorkViewState::Workspace;
        }
        let owner = match self.work_view_owner(session_id) {
            Ok(owner) => owner,
            Err(reason) => {
                eprintln!("[core] 会话 {session_id} 的隔离工作视图不可用：{reason}");
                return WorkViewState::ViewUnavailable(reason);
            }
        };
        // 发布期间视图的 HEAD / refs 保持只读：新的工具调用 / 视图取数直接报 busy，
        // 不排队到发布结束（specs/065 FR-006）。
        if crate::work_view::is_publishing(&owner) {
            return WorkViewState::ViewUnavailable(format!(
                "会话 {owner} 的视图正在发布，暂不接受新的视图操作"
            ));
        }
        if let Some(handle) = crate::work_view::WorkViewHandle::of(&owner) {
            return WorkViewState::View(handle);
        }
        let Some(project) = self.project_of(&owner).ok() else {
            let reason = "会话没有工作目录，无法建立隔离视图".to_string();
            eprintln!("[core] 会话 {owner} 的隔离工作视图不可用：{reason}");
            return WorkViewState::ViewUnavailable(reason);
        };
        let view = match crate::work_view::WorkView::register(&project, &owner) {
            Ok(view) => view,
            Err(reason) if reason.contains("已有工作视图") => {
                match crate::work_view::WorkView::reopen(&project, &owner) {
                    Ok(view) => view,
                    Err(reason) => {
                        eprintln!("[core] 会话 {owner} 的隔离工作视图取回失败：{reason}");
                        return WorkViewState::ViewUnavailable(reason);
                    }
                }
            }
            Err(reason) => {
                eprintln!("[core] 会话 {owner} 的隔离工作视图登记失败：{reason}");
                return WorkViewState::ViewUnavailable(reason);
            }
        };
        let mut view = view;
        if let Err(reason) = view.ensure_mounted() {
            // 不退回真实磁盘：隔离会话的工具必须报错（FR-010），改动不落磁盘
            eprintln!("[core] 会话 {owner} 的隔离工作视图建立失败：{reason}");
            return WorkViewState::ViewUnavailable(reason);
        }
        eprintln!(
            "[core] 会话 {owner} 的隔离工作视图已就绪：{}",
            view.mount_point()
                .map(|path| path.display().to_string())
                .unwrap_or_else(|| "<无挂载点>".to_string())
        );
        match crate::work_view::WorkViewHandle::of(&owner) {
            Some(handle) => WorkViewState::View(handle),
            None => WorkViewState::ViewUnavailable(
                "视图已建立但句柄取不到（登记表可能被并发清理）".to_string(),
            ),
        }
    }

    /// 某会话的父会话 id（`specs/058 FR-002` 的所有者解析用）。
    ///
    /// 两级来源，与归属读侧同构：内存态优先（创建时就写定，子代理运行中命中），内存态
    /// 没有时读 `meta.json` 的 `parentSessionId`（Core 重启 / 会话重新加载后唯一来源——
    /// `ensure_loaded` 不还原这一格）。且**先判是不是子代理**：主对话的每次工具调都不该
    /// 为了一次父链查询付一次目录枚举。
    ///
    /// 返回 `None` 的含义是「没有父会话」，与「父会话 id 查不到」不同——后者只在
    /// 调用方明确需要时由 [`Self::work_view_owner`] 判成数据异常。
    pub fn parent_session_of(&self, session_id: &str) -> Option<String> {
        if let Some(state) = self.session_if_exists(session_id) {
            let state = state.lock().unwrap();
            // 主对话（含跨工作区派发的顶层会话）恒没有父会话：`is_sub_agent_session`
            // 会认 `creator` 为 agent 形态的会话，那种会话的 `parent_session_id` 是空，
            // 这里直接回 `None`，不为主对话的每次工具调用多付一次目录枚举。
            if !state.is_sub_agent_session() {
                return None;
            }
            if state.parent_session_id.is_some() {
                return state.parent_session_id.clone();
            }
        }
        // 内存态还没建（Core 重启后首次问到），或内存态是重新加载出来的子代理会话
        // （`ensure_loaded` 只还原 `creator`、不还原 `parent_session_id`）：按落盘值判定。
        history::metadata_of_session(session_id)?
            .get("parentSessionId")
            .and_then(Value::as_str)
            .map(|value| value.to_string())
    }

    /// 这份 `isolated` 视图的所有者会话 id（specs/058 FR-002 / FR-003）。
    ///
    /// 沿 `parentSessionId` 上溯到「没有父会话」的那一层：本地子代理继承发起对话的归属，
    /// 两者共用同一份视图，视图目录、常驻代理与上层只属于所有者。主对话（含跨工作区对话）
    /// 自己就是所有者，因此这是一次空转。
    ///
    /// 失败一律 `Err`（调用方转成视图不可用，不退回真实磁盘）：
    /// - 子代理查不到父会话 id：父档案被删掉是数据异常，不猜「父不在就自己一份」；
    /// - 父会话归属是 `workspace`：归属链断了（子代理 `isolated` 而父不是），同样是数据异常；
    /// - 上溯超过 [`WORK_VIEW_OWNER_DEPTH_LIMIT`] 层：父链成环，报错而不是死循环。
    pub fn work_view_owner(&self, session_id: &str) -> Result<String, String> {
        let mut current = session_id.to_string();
        for _ in 0..WORK_VIEW_OWNER_DEPTH_LIMIT {
            let Some(parent) = self.parent_session_of(&current) else {
                return Ok(current);
            };
            if parent == current {
                return Err(format!(
                    "会话 {current} 的 parentSessionId 指向自己，无法确定 Overlay 视图的所有者"
                ));
            }
            if self.session_storage(&parent) != WorkViewStorage::Isolated {
                return Err(format!(
                    "会话 {session_id} 是 isolated 归属，但父会话 {parent} 不是；无法确定共用哪份 Overlay 视图"
                ));
            }
            current = parent;
        }
        Err(format!(
            "会话 {session_id} 的父会话链超过 {WORK_VIEW_OWNER_DEPTH_LIMIT} 层，无法确定 Overlay 视图的所有者"
        ))
    }

    /// 会话的文件存储归属（specs/045 FR-001）；未知会话按真实工作区处理。
    ///
    /// 内存态优先：`conversationStarted` 在**首条消息落盘之前**到达，此时 meta.json
    /// 还不存在，只有内存记得本次新建勾了隔离。内存态是「本次进程内已确定」的归属，
    /// 一定比磁盘新。
    ///
    /// 内存态缺失（Core 重启 / 会话是刚加载的存量会话）时读 meta.json：
    /// `conversationStarted` 不会为存量会话重放，重启后唯一的归属来源就是落盘值。
    /// 两处都读不到才回 `Workspace`——那是「没有 storage 字段的旧会话」的正确定义。
    pub fn session_storage(&self, session_id: &str) -> WorkViewStorage {
        if let Some(state) = self.session_if_exists(session_id) {
            return state.lock().unwrap().storage;
        }
        history::storage_of_session(session_id)
    }

    /// 改会话的文件存储归属（specs/045 FR-001）：`UiEvent.storageChanged` 的落点。
    ///
    /// 存在只因为一个时序事实：勾选框在新建对话之后才渲染，用户勾选必然晚于
    /// `conversationStarted`。这里是那次补发，不是「归属可变」——已经有消息落盘时
    /// 直接忽略，归属仍然是写一次不变。
    ///
    /// 拒绝时记日志：静默忽略会让「勾了没生效」无从排查。
    pub fn set_session_storage(&self, session_id: &str, storage: WorkViewStorage) {
        if Self::has_persisted_messages(session_id) {
            eprintln!("[core] 会话 {session_id} 已有消息落盘，忽略归属变更（specs/045 FR-001）");
            return;
        }
        let state = self.session(session_id);
        state.lock().unwrap().storage = storage;
        // 已有 meta 要当场补写归属：建档入口不止 `touch_metadata` 一个（`update_context`
        // 兜底也会建档），逐处补写必然漏——新建对话时宿主写默认配置就建档了，而那时
        // 用户还没勾选。归属的唯一写入口在这里，就地补最稳妥。
        // meta 缺失时不预建：纯声明性对话（只发一条消息就关）不留磁盘痕迹。
        if history::metadata_of_session(session_id).is_some() {
            if let Ok(project) = self.project_of(session_id) {
                let text = work_view_storage_text(storage);
                if let Err(error) = history::update_metadata(
                    session_id,
                    &project,
                    || json!({ "sessionId": session_id, "project": project }),
                    |metadata| metadata["storage"] = json!(text),
                ) {
                    eprintln!("[core] 会话 {session_id} 的归属写入 meta 失败：{error}");
                }
            }
        }
        // 已登记的视图随归属一起作废：先勾上、又取消时不能留下旧登记（否则工具仍按
        // 视图读写）。`release` 只卸载与注销，**保留** upper 目录——用户可能再勾回来。
        if storage == WorkViewStorage::Isolated {
            match self.project_of(session_id) {
                Ok(project) => {
                    if let Err(reason) = crate::work_view::WorkView::register(&project, session_id)
                    {
                        // 已登记（重复勾选）不是错误；其它原因记日志，工具按真实磁盘执行
                        if !reason.contains("已有工作视图") {
                            eprintln!("[core] 会话 {session_id} 的隔离工作视图登记失败：{reason}");
                        }
                    }
                }
                // 工作目录还没登记（`sessionWorkspaceAssigned` 未到）：留痕，不 panic。
                // 工具执行时 `ensure_work_view` 还会按 meta / 登记表补救一次。
                Err(reason) => {
                    eprintln!("[core] 会话 {session_id} 的隔离工作视图暂不能登记：{reason}")
                }
            }
        } else if let Ok(project) = self.project_of(session_id) {
            crate::work_view::release(&project, session_id);
        }
        // 不发 `emit_runtime`：归属是存储事实，不进 `sessionRuntime` 快照
        // （`docs/core/conversation-work-view.md` 第 2 节）。勾选期间发一次全量运行时快照
        // 只会让 UI 无谓地重算，不携带任何新信息。
    }

    /// 该会话是否已经有消息落盘（= 归属不可再改）。
    ///
    /// 判据是 `messageCount > 0`，**不是**「`meta.json` 是否存在」：新建对话一开始就有
    /// meta（宿主建会话时立刻写入默认 model / provider / context），拿「文件存在」当
    /// 判据会让每一次勾选都被当成「已有消息」拒绝——勾选框因此永远无效。
    fn has_persisted_messages(session_id: &str) -> bool {
        history::metadata_of_session(session_id)
            .map(|metadata| {
                metadata
                    .get("messageCount")
                    .and_then(Value::as_u64)
                    .unwrap_or(0)
                    > 0
            })
            .unwrap_or(false)
    }
}
