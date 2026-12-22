//! 帧循环：读帧 / 解码 / 分派，慢请求异步应答与 daemon 控制帧。
//!
//! 由 `src/main.rs` 声明为子模块；入口经父模块的 `use` 转出。

use std::io::BufRead;
use std::sync::Arc;

use serde_json::{json, Value};

use crate::engine::{self, Core};
use crate::frame::{CoreToUiFrame, UiToCoreFrame, CORE_PROTOCOL_VERSION};
use crate::history;
use crate::util::sanitize_json_surrogates;

use super::ui_event::dispatch_ui_event;
use super::ui_request::dispatch_ui_request;

/// 解码一行帧。
///
/// 宿主（TS）用 `JSON.stringify` 序列化帧，而它可能带**孤立代理项**转义（`\ude00`）——
/// 例如历史里那条被按 UTF-16 code unit 切坏的「前 2K + 后 2K」工具输出预览。
/// serde_json 是严格解析器，遇到这种转义会报错，不清洗就会**整帧丢弃**
/// （表现为 Core 收不到消息 / 卡住）。这里先清洗再解析。
pub(super) fn decode_frame(line: &str) -> Result<UiToCoreFrame, serde_json::Error> {
    serde_json::from_str(&sanitize_json_surrogates(line))
}

/// 注册 MCP「服务器集合已变化」的上报出口。
///
/// 会话的 MCP 引用刚建立 / 启用列表
/// 刚变化时，把该会话**当前启用**的 server 名列表广播出去，UI 据此把「连接中」
/// 刷新为已连接 / 失败。走 `sessionConfigChanged` 而不是新造事件——它与
/// `UiEvent.mcpEnabledChanged` 是同一条事实的两个方向。
pub(super) fn install_mcp_servers_changed_sink(shared_bus: &engine::SharedBus) {
    crate::mcp::set_servers_changed_sink({
        let bus = Arc::clone(shared_bus);
        Arc::new(move |session_id: &str, names: Vec<String>| {
            let mut bus = bus.lock().unwrap();
            bus.emit(json!({
                "type": "sessionConfigChanged",
                "sessionId": session_id,
                "change": { "key": "mcpEnabled", "value": names },
            }));
        })
    });
}

/// 帧循环：读一帧、处理一帧，直到标准输入关闭或收到 `shutdown`。
///
/// 返回进程退出码（0 正常；协议不匹配为 2）。独立成函数是为了让
/// 协议层能在进程内被测试（真实宿主由 TS 侧的集成测试覆盖）。
pub(super) fn run_frame_loop(
    mut reader: impl BufRead,
    core: &Arc<Core>,
    shared_bus: &engine::SharedBus,
) -> i32 {
    let mut line = String::new();

    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => break, // 标准输入关闭：宿主退出，Core 随之退出
            Ok(_) => {}
            Err(err) => {
                eprintln!("[core] stdin error: {err}");
                break;
            }
        }

        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        // daemon 的内部控制帧（specs/defects/orphan-completion-unread-light）：孤儿期
        // 检出的「宿主不在场的完成」逐会话递增 meta.json 的 unreadCompletions。它不是
        // `UiToCoreFrame`（TS 宿主从不发送，decode 会按 malformed 丢弃），在 decode 之前
        // 拦截；子串预筛避免给热路径（连接态的流式帧转发）多付一次完整 JSON 解析。
        if trimmed.contains("orphanCompletions") {
            if let Ok(control) = serde_json::from_str::<Value>(&sanitize_json_surrogates(trimmed)) {
                if control.get("kind").and_then(Value::as_str) == Some("orphanCompletions") {
                    handle_orphan_completions(control);
                    continue;
                }
            }
        }

        let frame: UiToCoreFrame = match decode_frame(trimmed) {
            Ok(frame) => frame,
            Err(err) => {
                eprintln!("[core] malformed frame: {err}");
                continue;
            }
        };

        match frame {
            UiToCoreFrame::Hello { protocol } => {
                if protocol != CORE_PROTOCOL_VERSION {
                    eprintln!(
                        "[core] protocol mismatch: host={protocol} core={CORE_PROTOCOL_VERSION}"
                    );
                    return 2;
                }
                let mut bus = shared_bus.lock().unwrap();
                if !bus.send(&CoreToUiFrame::Ready) {
                    break;
                }
            }
            UiToCoreFrame::UiEvent { event } => {
                dispatch_ui_event(core, shared_bus, event);
            }
            UiToCoreFrame::Response {
                id,
                ok,
                result,
                error,
            } => {
                let mut bus = shared_bus.lock().unwrap();
                bus.handle_response(id, ok, result, error);
            }
            UiToCoreFrame::Request { id, request } => {
                // 慢请求移到独立线程执行、应答异步回写（同 id 走 pending 表），期间帧循环
                // 继续处理后续帧：余额是网络出口（specs/defects/balance-fetch-blocks-frame-loop），
                // 视图取数要起 git 子进程并等它结束（specs/047）。
                if is_slow_ui_request(&request) {
                    spawn_slow_request(Arc::clone(core), Arc::clone(shared_bus), id, request);
                    continue;
                }
                let response = match dispatch_ui_request(core, &request) {
                    Ok(result) => CoreToUiFrame::response(id, result),
                    Err(error) => CoreToUiFrame::error_response(id, error),
                };
                let mut bus = shared_bus.lock().unwrap();
                if !bus.send(&response) {
                    break;
                }
            }
            UiToCoreFrame::Shutdown => {
                eprintln!("[core] shutdown requested");
                break;
            }
        }
    }
    0
}

/// daemon 控制帧 `orphanCompletions` 的落点：孤儿期检出「宿主不在场的完成」后，
/// 逐会话把 `meta.json` 的 `unreadCompletions` 递增（specs/defects/orphan-completion-unread-light）。
/// 工作目录由 daemon 随帧给出（孤儿键的一半，即 Core 的 project）；帧形状不对只记
/// 诊断不猜测——漏计只是少亮一次灯。
pub(super) fn handle_orphan_completions(control: Value) {
    let Some(project) = control.get("workspace").and_then(Value::as_str) else {
        eprintln!("[core] orphanCompletions without workspace; dropped");
        return;
    };
    let Some(sessions) = control.get("sessions").and_then(Value::as_array) else {
        eprintln!("[core] orphanCompletions without sessions; dropped");
        return;
    };
    let session_ids: Vec<String> = sessions
        .iter()
        .filter_map(|value| value.as_str().map(str::to_string))
        .collect();
    if session_ids.is_empty() {
        return;
    }
    if let Err(err) = history::record_unread_completions(&session_ids, project) {
        eprintln!("[core] orphanCompletions recording failed: {err}");
    }
}

/// 需要离开帧循环执行的 `UiRequest`（同步网络出口 / 起子进程等）。
///
/// 帧循环是顺序处理的：任何一条阻塞几十毫秒以上的请求都会把后续帧压在队列里
/// （余额查询曾把整个循环挂住，见 `specs/defects/balance-fetch-blocks-frame-loop.md`）。
/// 视图取数要起 `git` 子进程、等它退出，量级同型，因此走同一条异步应答通道。
///
/// 列目录同样在列：视图未建立时它会先拉起代理（建命名空间 + 挂 overlay + bind，量级
/// 与一次工具调用相同，`specs/046` FR-004）。留在帧循环里，用户一展开资源管理器就会把
/// 后续帧全压在后面。
pub(super) fn is_slow_ui_request(request: &Value) -> bool {
    matches!(
        request.get("type").and_then(Value::as_str),
        Some("balanceRequested")
            | Some("workViewFilesRequested")
            | Some("workViewChangesRequested")
            | Some("workViewFileDiffRequested")
            // 传输的分块读写要经代理往返，量级同一次文件操作（specs/056 FR-002）
            | Some("workViewFileIoRequested")
            // 跨工作区命令执行会阻塞到目标命令结束（specs/068 FR-003）
            | Some("remoteBashRequested")
            // 发布状态要拉起视图 / 跑 git；发布要生成 bundle 并写真实仓库（specs/065）
            | Some("workViewPublishStateRequested")
            | Some("workViewPublishRequested")
            // 内容搜索要读会话 JSONL 并解析全部消息（specs/070），大对话不能阻塞帧循环
            | Some("conversationContentSearchRequested")
    )
}

/// 把慢请求交给独立线程执行，应答异步回写（同 id 走 pending 表）。
///
/// 线程只借 `&Core` 的只读事实（provider 查找读配置快照 / 视图登记表），不触碰会话状态。
/// 请求本身要能跨线程：`Value` 与 `Arc<Core>` 都已满足。
fn spawn_slow_request(core: Arc<Core>, shared_bus: engine::SharedBus, id: u64, request: Value) {
    std::thread::spawn(move || {
        let response = match dispatch_ui_request(&core, &request) {
            Ok(result) => CoreToUiFrame::response(id, result),
            Err(error) => CoreToUiFrame::error_response(id, error),
        };
        let mut bus = shared_bus.lock().unwrap();
        if !bus.send(&response) {
            // 帧循环已退出（宿主离开）：pending 表随之销毁，无需清理
            eprintln!("[core] slow request response dropped: frame channel closed");
        }
    });
}
