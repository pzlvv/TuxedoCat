//! 会话引擎：查询循环、工具执行、事件上报、落盘。
//!
//! 一个会话同一时刻只有一个消费循环；用户消息进队列，循环在轮次边界取用。
//! 循环跑在独立线程上，通过 `SharedBus` 上报 `CoreEvent`。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use crate::bus::{CoreBus, FrameWriter};
use crate::{llm, tools};

// 测试模块与旧布局同口径：经 `use super::*` 取引擎用到的模块与标准库类型。
#[cfg(test)]
#[allow(unused_imports)]
use crate::{bash_task, compact, config, history, power, prompt, util};
#[cfg(test)]
#[allow(unused_imports)]
use serde_json::Map;
#[cfg(test)]
#[allow(unused_imports)]
use std::collections::HashSet;
#[cfg(test)]
#[allow(unused_imports)]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(test)]
#[allow(unused_imports)]
use std::sync::mpsc::Receiver;
#[cfg(test)]
#[allow(unused_imports)]
use std::time::Duration;

pub type SharedBus = Arc<Mutex<CoreBus<FrameWriter>>>;

// 引擎按职责拆在 engine/ 下：状态类型 / 消费循环 / 命令解析 / 查询循环 / 消息组装 /
// 运行时快照 / 会话生命周期 / 中止 / 后台任务 / 子代理 / 轮次入口 / 权限请求。
mod abort;
mod background;
mod command;
mod consumer;
mod message;
mod permission;
mod query_loop;
mod runtime;
mod session;
mod state;
mod subagent;
mod turn;
mod work_view;

// 父模块与兄弟模块直接调用的入口
use self::permission::{HostRenderRequest, PermissionOutcome, UserBlockingRequest};
use self::{command::*, consumer::*, message::*};

// 原本在本模块公开的条目原样转出：外部路径（crate::engine::xxx）保持不变
#[allow(unused_imports)]
pub(crate) use self::command::{
    build_reminder_message, persist_public_message, INTERRUPTED_MESSAGE,
};
#[allow(unused_imports)]
pub(crate) use self::consumer::{all_tool_definitions, is_known_tool, is_tool_concurrency_safe};
#[allow(unused_imports)]
pub(crate) use self::message::{
    build_llm_messages_from, sanitize_anthropic_messages, serialize_tool_arguments,
    unwrap_tool_input_for_adapter,
};
pub use self::permission::UserChoiceFailure;
pub use self::state::*;

/// 被 abort 打断的 `userChoice` 帧 id（specs/050 FR-001）。
///
/// 打断靠 drop sender，等待方只能拿到 `Disconnected`，无法自行分辨「超时」与「被中止」；
/// 而两者的工具结果口径不同（超时保留本轮、中止按既有语义收尾）。打断侧在**总线实例**
/// （`CoreBus::aborted_choice_requests`）里留下原因，等待方消费后即删——不读会话的
/// `cancel` 标志：那个标志会被消费循环随查询收尾复位，事后读到的值不能代表「这次等待
/// 是被谁打断的」。标记归总线而不是进程级全局：请求 id 是每条总线各自计数，全局表在
/// 同进程多 Core（测试并行）时会跨实例撞 id（见 `bus.rs` 该字段的说明）。

pub struct Core {
    pub bus: SharedBus,
    pub sessions: Mutex<HashMap<String, Arc<Mutex<SessionState>>>>,
    /// 远程工作区文件监听注册表（specs/018 FR-002）：按 watchId 持有 watcher。
    pub file_watch: crate::file_watch::FileWatchRegistry,
    /// 会话创建顺序：
    /// `sessionRuntimeChanged.states` 必须按插入序输出，HashMap 迭代序不保证。
    session_order: Mutex<Vec<String>>,
    /// 上一次已推送的运行时快照；无变化时不重发（对齐 `pushIfChanged` 的 diff）。
    last_runtime: Mutex<Vec<Value>>,
    /// 会话独占锁注册表（specs/032）：键 = sessionId，持有者 = 会话实例。
    /// 宿主断开 / detach / 孤儿化（specs/031）不动它——认领换宿主是同 Core 重入。
    pub session_locks: Mutex<HashMap<String, crate::session_lock::SessionLockHandle>>,
    /// 在途跨工作区 RemoteBash 执行的取消标记（specs/068 FR-004）：
    /// 键 = executionId，值 = 执行线程轮询的取消位；`UiEvent.remoteBashCancelRequested`
    /// 置位，执行收尾时注销。
    pub remote_bash_cancels: Mutex<HashMap<String, Arc<std::sync::atomic::AtomicBool>>>,
}

impl Core {
    pub fn new(bus: SharedBus) -> Self {
        Self {
            bus,
            sessions: Mutex::new(HashMap::new()),
            file_watch: crate::file_watch::FileWatchRegistry::new(),
            session_order: Mutex::new(Vec::new()),
            last_runtime: Mutex::new(Vec::new()),
            session_locks: Mutex::new(HashMap::new()),
            remote_bash_cancels: Mutex::new(HashMap::new()),
        }
    }

    /// 置位一次在途 RemoteBash 执行的取消标记（specs/068 FR-004 幂等取消）。
    pub fn cancel_remote_bash(&self, execution_id: &str) {
        let cancels = self.remote_bash_cancels.lock().unwrap();
        if let Some(flag) = cancels.get(execution_id) {
            flag.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }

    /// 会话被占用的通知（specs/032）：键 + 参数交 UI 翻译，`pid` 从错误文案提取
    /// （`LockError` 的 Display 都带 `(pid=…)`；读不出为 `unknown`）。
    pub fn emit_locked_notice(&self, session_id: &str, key: &str, error: &str) {
        let pid = error
            .split("pid=")
            .nth(1)
            .map(|rest| {
                rest.chars()
                    .take_while(|c| c.is_ascii_alphanumeric())
                    .collect::<String>()
            })
            .filter(|pid| !pid.is_empty())
            .unwrap_or_else(|| "unknown".to_string());
        self.emit(json!({
            "type": "notice",
            "sessionId": session_id,
            "key": key,
            "params": { "pid": pid },
            "level": "error",
        }));
    }
}

#[cfg(test)]
#[path = "engine_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "engine_message_tests.rs"]
mod message_tests;

#[cfg(test)]
#[path = "engine_session_tests.rs"]
mod session_tests;

#[cfg(test)]
#[path = "engine_turn_tests.rs"]
mod turn_tests;

#[cfg(test)]
#[path = "engine_stream_tests.rs"]
mod stream_tests;

#[cfg(test)]
#[path = "engine_tool_result_tests.rs"]
mod tool_result_tests;

#[cfg(test)]
#[path = "engine_context_reminder_tests.rs"]
mod context_reminder_tests;

#[cfg(test)]
#[path = "engine_request_tests.rs"]
mod request_tests;

#[cfg(test)]
#[path = "engine_subagent_tests.rs"]
mod subagent_tests;

#[cfg(test)]
#[path = "engine_command_tests.rs"]
mod command_tests;

#[cfg(test)]
#[path = "engine_runtime_mention_tests.rs"]
mod runtime_mention_tests;

#[cfg(test)]
#[path = "engine_cross_workspace_tests.rs"]
mod cross_workspace_tests;

#[cfg(test)]
#[path = "engine_cancel_choice_tests.rs"]
mod cancel_choice_tests;

/// 压缩的引擎级端到端用例单独成文件（与 `engine_tests.rs` 那套按主题拆开的用例分开）
#[cfg(test)]
#[path = "compact_engine_tests.rs"]
mod compact_engine_tests;
