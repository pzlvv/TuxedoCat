//! Overlay 视图生命周期：取数前置、发布互斥、关闭 / 删除时的视图释放与回收。
//!
//! 由 `src/main.rs` 声明为子模块；请求 / 事件分发与测试经父模块的 `use` 取用。

use serde_json::{json, Value};

use crate::engine::{self, Core};

/// 取数请求的前置：确保某会话的叠加视图已就位（specs/046 FR-004）。
///
/// 四个 `workView*` 请求共用这一个入口，判据与工具调用完全相同（`ensure_work_view`）：
/// 「用户正在看这个对话的文件」就是「这个对话需要视图」。视图惰性建立
/// （`docs/core/conversation-work-view.md` 第 6 节），资源管理器却可以在任何时刻展开，
/// 因此这里必须能把它建起来，而不是回一条「没有已挂载的视图」让用户以为文件都没了。
///
/// 三态映射：`Workspace`（非隔离归属）与 `ViewUnavailable`（隔离归属但建不起来）都回
/// `Err` —— 前者是「不该问这个对话」，后者是「问了但坏了」，两者对调用方都是失败；
/// 偷偷列磁盘会把两个不同的事实混成一个（`docs/architecture/principles.md` 铁律 4.1）。
///
/// 入参是**视图所有者**（specs/058 FR-002）：`isolated` 的本地子代理与发起对话共用同一
/// 份视图，请求分支先用 [`overlay_owner`] 解析，再按所有者备视图、按所有者取数。
pub(super) fn ensure_view_ready(core: &Core, owner: &str) -> Result<(), String> {
    use crate::tools::WorkViewState;
    match core.ensure_work_view(owner) {
        WorkViewState::View(_) => Ok(()),
        WorkViewState::Workspace => Err(format!("会话 {owner} 不是 Overlay 归属，没有叠加视图")),
        WorkViewState::ViewUnavailable(reason) => Err(reason),
    }
}

/// 某会话的叠加视图所有者；非 `isolated` 归属直接回失败（它不是 Overlay 对话）。
///
/// 归属判据只有一份（`meta.json` 的 `storage`，内存态优先），这里不重述它，只把
/// 「不是 Overlay 对话」翻成调用方要的错误文案；父链解析仍归 `Core::work_view_owner`。
pub(super) fn overlay_owner(core: &Core, session_id: &str) -> Result<String, String> {
    if core.session_storage(session_id) != engine::WorkViewStorage::Isolated {
        return Err(format!("会话 {session_id} 不是 Overlay 归属，没有叠加视图"));
    }
    core.work_view_owner(session_id)
}

/// 发布互斥（specs/065 FR-006）：owner 及其本地子代理、后台 Bash、在途视图 IO、正在
/// 发布任一成立即 busy。返回可读原因，调用方转成 blocked 状态 / 发布失败。
pub(super) fn publish_busy(core: &Core, owner: &str) -> Option<String> {
    if crate::work_view::is_publishing(owner) {
        return Some("视图正在发布".to_string());
    }
    if crate::work_view::active_ops(owner) > 0 {
        return Some("视图还有在途文件 IO".to_string());
    }
    if !core.is_session_idle(owner) {
        return Some("会话或本地子代理仍在运行".to_string());
    }
    if view_group_has_background_bash(owner) {
        return Some("后台 Bash 仍在运行".to_string());
    }
    None
}

/// owner 及其本地子代理是否还有后台 Bash 任务（`is_session_idle` 只看运行轮次，不含后台任务）。
fn view_group_has_background_bash(session_id: &str) -> bool {
    if crate::bash_task::running_count_for_session(session_id) > 0 {
        return true;
    }
    crate::subagent::list_for_creator(session_id)
        .iter()
        .any(|child| view_group_has_background_bash(child))
}

/// 关闭 / 删除分支要用的视图所有者：非 `isolated` 归属回 `None`（普通对话，没有视图可动）。
///
/// 必须在会话被释放**之前**采样：`conversationClosed` / `conversationDeleted` 之后内存态与
/// （删除时）`meta.json` 都没了，父链再也解析不出来。
pub(super) fn owned_view_owner(core: &Core, session_id: &str) -> Option<Result<String, String>> {
    (core.session_storage(session_id) == engine::WorkViewStorage::Isolated)
        .then(|| core.work_view_owner(session_id))
}

/// 会话终结时该对它的叠加视图做什么（specs/058 FR-003）。
///
/// 只判「谁是所有者」，不碰任何资源：四种结论分别对应普通对话（无视图可动）、所有者
/// （释放 / 回收）、使用者（不动共享视图）、解析失败（不动视图，宁可残留也不误删）。
#[derive(Debug, PartialEq, Eq)]
pub(super) enum ViewTeardown {
    /// 该会话不是 `Overlay` 归属，没有任何视图动作。
    NotOverlay,
    /// 它就是视图所有者，按既有语义释放 / 回收。
    Owner(String),
    /// 它是使用者（`isolated` 的本地子代理），共享视图归所有者，不能动。
    User(String),
    /// 归属是 `isolated` 但所有者解析不出：不动视图并留痕。
    Unknown(String),
}

pub(super) fn view_teardown(
    session_id: &str,
    owner: Option<Result<String, String>>,
) -> ViewTeardown {
    match owner {
        None => ViewTeardown::NotOverlay,
        Some(Ok(owner)) if owner == session_id => ViewTeardown::Owner(owner),
        Some(Ok(owner)) => ViewTeardown::User(owner),
        Some(Err(reason)) => ViewTeardown::Unknown(reason),
    }
}

/// 关闭会话时的视图处理（specs/058 FR-003）。
///
/// 所有者的关闭照既有语义执行：丢弃代理、保留上层目录（改动跨重启与重开对话保留）。
/// 使用者的关闭不碰共享视图——所有者可能正在用，`release` 会把它的代理一起丢弃。
pub(super) fn release_owned_work_view(
    core: &Core,
    session_id: &str,
    owner: Option<Result<String, String>>,
) {
    match view_teardown(session_id, owner) {
        ViewTeardown::NotOverlay => {}
        ViewTeardown::Owner(owner) => {
            if let Ok(project) = core.project_of(session_id) {
                crate::work_view::release(&project, &owner);
            }
        }
        ViewTeardown::User(owner) => eprintln!(
            "[core] 会话 {session_id} 只是 Overlay 视图 {owner} 的使用者，关闭时不释放共享视图"
        ),
        ViewTeardown::Unknown(reason) => eprintln!(
            "[core] 会话 {session_id} 的 Overlay 视图所有者解析失败（{reason}），不释放任何视图"
        ),
    }
}

/// 删除会话时的视图处理（specs/058 FR-003）。
///
/// 所有者的删除照既有语义整体回收（含子代理曾写入的上层内容）；子代理会话的删除不动
/// 共享视图目录。失败只记日志，不阻塞删除本身。
pub(super) fn remove_owned_work_view(
    core: &Core,
    session_id: &str,
    owner: Option<Result<String, String>>,
) {
    match view_teardown(session_id, owner) {
        ViewTeardown::NotOverlay => {}
        ViewTeardown::Owner(owner) => {
            if let Ok(project) = core.project_of(session_id) {
                if let Err(reason) = crate::work_view::remove(&project, &owner) {
                    eprintln!("[core] 会话 {owner} 的工作视图回收失败：{reason}");
                }
            }
        }
        ViewTeardown::User(owner) => eprintln!(
            "[core] 会话 {session_id} 只是 Overlay 视图 {owner} 的使用者，删除时保留共享视图与上层目录"
        ),
        ViewTeardown::Unknown(reason) => eprintln!(
            "[core] 会话 {session_id} 的 Overlay 视图所有者解析失败（{reason}），不回收任何视图"
        ),
    }
}

/// `workViewChangesRequested` 的条目序列化（specs/055 FR-006）：状态与旧路径随条目回传，
/// 宿主据此渲染与磁盘口径同一套字母，不从行数反推（`A` / `M` / `R` 是 git 的事实）。
pub(super) fn work_view_changes_payload(entries: Vec<crate::work_view::ChangeEntry>) -> Value {
    Value::Array(
        entries
            .into_iter()
            .map(|entry| {
                json!({
                    "path": entry.path,
                    "plus": entry.plus,
                    "minus": entry.minus,
                    "status": entry.status.letter(),
                    "oldPath": entry.old_path,
                })
            })
            .collect(),
    )
}
