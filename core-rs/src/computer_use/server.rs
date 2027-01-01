//! MCP stdio 服务端（`specs/072-computer-use/spec.md` FR-001 / FR-010 / FR-012）。
//!
//! 协议面：`initialize`、`notifications/initialized`、`tools/list`、`tools/call`、
//! `notifications/cancelled`，以及服务器主动发起的 `elicitation/create`。
//! stdout 只写 JSON-RPC 帧（每行一帧），日志走 stderr。

use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};

use super::backend::DesktopBackend;
use super::consent::{ElicitAction, ElicitOutcome, Elicitor};
use super::error::{self, ToolError};
use super::instructions::SERVER_INSTRUCTIONS;
use super::service::{ComputerUseService, OpContext, ServerConfig, ToolOutput};
use super::tools;

/// MCP 协议版本（与宿主 MCP 客户端一致）
pub const PROTOCOL_VERSION: &str = "2024-11-05";
/// 服务器名（与 `mcp.json` 的条目名一致）
pub const SERVER_NAME: &str = "computer-use";
/// 服务器版本
pub const SERVER_VERSION: &str = "1.0.0";
/// elicitation 等待用户应答的上限（会话用户选择超时默认远大于此，这里给 300s）
const ELICIT_TIMEOUT_MS: u64 = 300_000;

struct ServerShared {
    service: Mutex<ComputerUseService>,
    output: Mutex<Box<dyn Write + Send>>,
    next_request_id: AtomicU64,
    elicitation_supported: AtomicBool,
    elicit_waiters: Mutex<HashMap<u64, Sender<Value>>>,
    /// 客户端响应先于 worker 登记 waiter 到达时的暂存（stdin 行处理是单线程）
    early_responses: Mutex<HashMap<u64, Value>>,
    cancel_flags: Mutex<HashMap<String, Arc<AtomicBool>>>,
}

fn write_message(shared: &ServerShared, message: &Value) {
    let text = format!("{}\n", crate::util::js_json_stringify(message));
    let mut guard = shared.output.lock().unwrap();
    if let Err(err) = guard.write_all(text.as_bytes()).and_then(|_| guard.flush()) {
        eprintln!("[computer-use] failed to write to stdout: {err}");
    }
}

fn request_key(id: &Value) -> String {
    match id {
        Value::String(text) => format!("s:{text}"),
        other => format!("s:{}", crate::util::js_json_stringify(other)),
    }
}

fn deliver_elicit_response(shared: &ServerShared, id: u64, value: Value) {
    let waiter = shared.elicit_waiters.lock().unwrap().remove(&id);
    match waiter {
        Some(sender) => {
            let _ = sender.send(value);
        }
        None => {
            shared.early_responses.lock().unwrap().insert(id, value);
        }
    }
}

struct StdioElicitor {
    shared: Arc<ServerShared>,
}

impl Elicitor for StdioElicitor {
    fn supports_elicitation(&self) -> bool {
        self.shared.elicitation_supported.load(Ordering::SeqCst)
    }

    fn elicit(&self, message: &str, requested_schema: &Value) -> Result<ElicitOutcome, ToolError> {
        if !self.supports_elicitation() {
            return Ok(ElicitOutcome::declined());
        }
        let id = self.shared.next_request_id.fetch_add(1, Ordering::SeqCst);
        let (sender, receiver) = mpsc::channel::<Value>();
        let early = self.shared.early_responses.lock().unwrap().remove(&id);
        if let Some(value) = early {
            return Ok(parse_elicit_response(&value));
        }
        self.shared
            .elicit_waiters
            .lock()
            .unwrap()
            .insert(id, sender);
        write_message(
            &self.shared,
            &json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "elicitation/create",
                "params": {
                    "message": message,
                    "requestedSchema": requested_schema,
                },
            }),
        );
        match receiver.recv_timeout(Duration::from_millis(ELICIT_TIMEOUT_MS)) {
            Ok(value) => Ok(parse_elicit_response(&value)),
            Err(_) => {
                self.shared.elicit_waiters.lock().unwrap().remove(&id);
                Ok(ElicitOutcome::declined())
            }
        }
    }
}

fn parse_elicit_response(value: &Value) -> ElicitOutcome {
    let action = match value.get("action").and_then(Value::as_str) {
        Some("accept") => ElicitAction::Accept,
        Some("cancel") => ElicitAction::Cancel,
        _ => ElicitAction::Decline,
    };
    let content = value
        .get("content")
        .cloned()
        .filter(|content| content.is_object());
    ElicitOutcome { action, content }
}

/// 运行 stdio MCP 服务（阻塞直到 stdin EOF）。
///
/// `insert_extra_tools` 预留给未来的扩展点；当前只暴露电脑操控工具集。
pub fn serve_io<B: DesktopBackend + 'static>(
    backend: Arc<B>,
    config: ServerConfig,
    input: Box<dyn BufRead + Send>,
    output: Box<dyn Write + Send>,
) -> i32 {
    let service = ComputerUseService::new(backend, config);
    let shared = Arc::new(ServerShared {
        service: Mutex::new(service),
        output: Mutex::new(output),
        next_request_id: AtomicU64::new(1),
        elicitation_supported: AtomicBool::new(false),
        elicit_waiters: Mutex::new(HashMap::new()),
        early_responses: Mutex::new(HashMap::new()),
        cancel_flags: Mutex::new(HashMap::new()),
    });

    let mut workers: Vec<std::thread::JoinHandle<()>> = Vec::new();
    for line in input.lines() {
        let Ok(line) = line else { break };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let message: Value = match serde_json::from_str(trimmed) {
            Ok(value) => value,
            Err(err) => {
                eprintln!("[computer-use] ignoring malformed JSON-RPC line: {err}");
                continue;
            }
        };
        let method = message.get("method").and_then(Value::as_str);
        let id = message.get("id").cloned();
        match (method, id) {
            // 客户端对服务器请求（elicitation/create）的响应
            (None, Some(id)) => {
                if let Some(number) = id.as_u64() {
                    let value = message
                        .get("result")
                        .cloned()
                        .unwrap_or_else(|| json!({ "action": "decline" }));
                    deliver_elicit_response(&shared, number, value);
                }
            }
            (Some("initialize"), Some(id)) => {
                let params = message.get("params").cloned().unwrap_or(Value::Null);
                let supported = params
                    .get("capabilities")
                    .and_then(|capabilities| capabilities.get("elicitation"))
                    .is_some();
                shared
                    .elicitation_supported
                    .store(supported, Ordering::SeqCst);
                let protocol_version = params
                    .get("protocolVersion")
                    .and_then(Value::as_str)
                    .unwrap_or(PROTOCOL_VERSION)
                    .to_string();
                write_message(
                    &shared,
                    &json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "protocolVersion": protocol_version,
                            "capabilities": { "tools": {} },
                            "serverInfo": { "name": SERVER_NAME, "version": SERVER_VERSION },
                            "instructions": SERVER_INSTRUCTIONS,
                        },
                    }),
                );
            }
            (Some("notifications/initialized"), _) => {}
            (Some("tools/list"), Some(id)) => {
                write_message(
                    &shared,
                    &json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "tools": tools::tool_definitions() },
                    }),
                );
            }
            (Some("tools/call"), Some(id)) => {
                let params = message.get("params").cloned().unwrap_or(Value::Null);
                let tool_name = params
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let arguments = params.get("arguments").cloned().unwrap_or(Value::Null);
                let key = request_key(&id);
                let flag = Arc::new(AtomicBool::new(false));
                shared
                    .cancel_flags
                    .lock()
                    .unwrap()
                    .insert(key.clone(), Arc::clone(&flag));
                let shared_for_worker = Arc::clone(&shared);
                let handle = std::thread::spawn(move || {
                    let timeout_ms = {
                        let guard = shared_for_worker.service.lock().unwrap();
                        guard.config().operation_timeout_ms
                    };
                    let ctx = OpContext::new(flag, timeout_ms);
                    let elicitor = StdioElicitor {
                        shared: Arc::clone(&shared_for_worker),
                    };
                    let result = {
                        let mut service = shared_for_worker.service.lock().unwrap();
                        match tools::validate_call(&tool_name, &arguments) {
                            Ok(call) => service.call(call, &elicitor, &ctx),
                            Err(error) => Err(error),
                        }
                    };
                    let response = match result {
                        Ok(ToolOutput::Text(text)) => json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": { "content": [ { "type": "text", "text": text } ] },
                        }),
                        Ok(ToolOutput::Image {
                            mime_type,
                            data_base64,
                            text,
                        }) => json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "content": [
                                    { "type": "image", "mimeType": mime_type, "data": data_base64 },
                                    { "type": "text", "text": text }
                                ]
                            },
                        }),
                        Err(error) => json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "content": [ { "type": "text", "text": error.to_text() } ],
                                "isError": true,
                            },
                        }),
                    };
                    write_message(&shared_for_worker, &response);
                    shared_for_worker
                        .cancel_flags
                        .lock()
                        .unwrap()
                        .remove(&request_key(&json!(id)));
                });
                workers.push(handle);
            }
            (Some("notifications/cancelled"), _) => {
                let params = message.get("params").cloned().unwrap_or(Value::Null);
                if let Some(request_id) = params.get("requestId") {
                    let key = request_key(request_id);
                    if let Some(flag) = shared.cancel_flags.lock().unwrap().get(&key) {
                        flag.store(true, Ordering::SeqCst);
                    }
                    // 取消的是服务器发起的 elicitation/create（id 命名空间为数字）
                    if let Some(number) = request_id.as_u64() {
                        deliver_elicit_response(&shared, number, json!({ "action": "cancel" }));
                    }
                }
            }
            (Some(other), Some(id)) => {
                write_message(
                    &shared,
                    &json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": { "code": -32601, "message": format!("method not found: {other}") },
                    }),
                );
            }
            (Some(_notification), None) => {}
            (None, None) => {}
        }
    }

    // stdin EOF：取消全部在途调用、回绝等待中的 elicitation，再等 worker 收尾
    for flag in shared.cancel_flags.lock().unwrap().values() {
        flag.store(true, Ordering::SeqCst);
    }
    let waiter_ids: Vec<u64> = shared
        .elicit_waiters
        .lock()
        .unwrap()
        .keys()
        .cloned()
        .collect();
    for id in waiter_ids {
        deliver_elicit_response(&shared, id, json!({ "action": "decline" }));
    }
    for worker in workers {
        let _ = worker.join();
    }
    shared.service.lock().unwrap().shutdown();
    0
}

/// 运行标准输入 / 标准输出的 MCP 服务（供 `main.rs` 与测试入口使用）
pub fn serve_stdio<B: DesktopBackend + 'static>(backend: Arc<B>, config: ServerConfig) -> i32 {
    let input: Box<dyn BufRead + Send> = Box::new(std::io::BufReader::new(std::io::stdin()));
    let output: Box<dyn Write + Send> = Box::new(std::io::stdout());
    serve_io(backend, config, input, output)
}

/// 非 Windows / 非交互桌面下的统一错误（供 `run` 入口使用）
pub fn unavailable_error(message: &str) -> ToolError {
    ToolError::new(error::SESSION_UNAVAILABLE, message.to_string())
}
