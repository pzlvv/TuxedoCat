//! 电脑操控单测（`specs/072-computer-use/spec.md` 追溯矩阵）。
//!
//! 使用假原生适配层（`computer_use::fake`）覆盖工具校验、授权、快照与增量、
//! 坐标口径、投递路径、输入让路、取消与 MCP 协议面。

#![allow(unused_imports)]

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::computer_use::backend::{
    BackendNotification, ElementNode, InputGapEvents, InputRequest, InputRoute, NotificationKind,
    PlatformFacts, Rect, Screenshot,
};
use crate::computer_use::consent::{
    ConsentMode, ElicitAction, ElicitOutcome, Elicitor, GrantStore, NoElicitation,
};
use crate::computer_use::error::{self, ToolError};
use crate::computer_use::fake::{self, FakeApp, FakeBackend, FakeElicitor, FakeWindow};
use crate::computer_use::png;
use crate::computer_use::service::{
    ComputerUseService, InputGapPolicy, OpContext, ServerConfig, ToolOutput,
};
use crate::computer_use::tools;
use crate::computer_use::{instructions, server};

const DEMO_EXE: &str = "C:\\Demo\\demo.exe";
const OTHER_EXE: &str = "C:\\Demo\\other.exe";

fn temp_config_path(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "computer-use-{tag}-{}.json",
        crate::util::unique_id("t")
    ))
}

fn test_config(tag: &str) -> ServerConfig {
    ServerConfig {
        config_path: Some(temp_config_path(tag)),
        ..ServerConfig::default()
    }
}

fn demo_window_snapshot() -> crate::computer_use::backend::WindowSnapshot {
    fake::window_snapshot(
        "win-1",
        "Demo App",
        "Demo Window",
        Rect {
            x: 100.0,
            y: 100.0,
            width: 800.0,
            height: 600.0,
        },
    )
}

fn demo_backend() -> Arc<FakeBackend> {
    let backend = Arc::new(FakeBackend::new());
    backend.add_app(FakeApp::new(DEMO_EXE, "Demo App", Some(DEMO_EXE), true));
    backend.add_window(
        DEMO_EXE,
        FakeWindow::new(demo_window_snapshot(), fake::simple_tree()),
    );
    backend
}

/// 追加同一应用的第二个窗口（`win-2`）
fn add_second_window(backend: &FakeBackend) -> &'static str {
    let snapshot = fake::window_snapshot(
        "win-2",
        "Demo App",
        "Demo Window 2",
        Rect {
            x: 950.0,
            y: 100.0,
            width: 640.0,
            height: 480.0,
        },
    );
    backend.add_window(DEMO_EXE, FakeWindow::new(snapshot, fake::simple_tree()));
    "win-2"
}

fn run_call(
    service: &mut ComputerUseService,
    elicitor: &dyn Elicitor,
    name: &str,
    args: Value,
) -> Result<ToolOutput, ToolError> {
    let call = tools::validate_call(name, &args)?;
    service.call(call, elicitor, &OpContext::never())
}

fn run_with_ctx(
    service: &mut ComputerUseService,
    elicitor: &dyn Elicitor,
    name: &str,
    args: Value,
    ctx: &OpContext,
) -> Result<ToolOutput, ToolError> {
    let call = tools::validate_call(name, &args)?;
    service.call(call, elicitor, ctx)
}

fn payload(result: Result<ToolOutput, ToolError>) -> Value {
    match result.expect("expected success") {
        ToolOutput::Text(text) => serde_json::from_str(&text).expect("payload is JSON"),
        other => panic!("expected text output, got {other:?}"),
    }
}

fn error_of(result: Result<ToolOutput, ToolError>) -> ToolError {
    result.expect_err("expected tool error")
}

fn error_code(result: Result<ToolOutput, ToolError>) -> &'static str {
    error_of(result).code
}

fn allow_session() -> ElicitOutcome {
    FakeElicitor::allow_session()
}

fn allow_system() -> ElicitOutcome {
    FakeElicitor::allow_system_input()
}

fn authorize(service: &mut ComputerUseService, elicitor: &dyn Elicitor) -> String {
    payload(run_call(
        service,
        elicitor,
        "get_app",
        json!({ "selector": DEMO_EXE }),
    ))["app"]
        .as_str()
        .expect("app handle")
        .to_string()
}

fn first_window(service: &mut ComputerUseService, elicitor: &dyn Elicitor, app: &str) -> String {
    payload(run_call(
        service,
        elicitor,
        "get_windows",
        json!({ "app": app }),
    ))["windows"][0]["window_id"]
        .as_str()
        .expect("window_id")
        .to_string()
}

fn authorized_window(
    service: &mut ComputerUseService,
    elicitor: &dyn Elicitor,
) -> (String, String) {
    let app = authorize(service, elicitor);
    let window = first_window(service, elicitor, &app);
    (app, window)
}

fn read_tree(
    service: &mut ComputerUseService,
    elicitor: &dyn Elicitor,
    window: &str,
    extra: Value,
) -> Value {
    let mut args = json!({ "window": window });
    if let (Some(target), Some(extra_map)) = (args.as_object_mut(), extra.as_object()) {
        for (key, value) in extra_map {
            target.insert(key.clone(), value.clone());
        }
    }
    payload(run_call(service, elicitor, "get_accessibility_tree", args))
}

fn element_id_for(payload: &Value, needle: &str) -> String {
    let tree = payload["tree"].as_str().expect("tree text");
    for line in tree.lines() {
        if line.contains(needle) {
            if let Some(start) = line.find("[el-") {
                if let Some(end) = line[start..].find(']') {
                    return line[start + 1..start + end].to_string();
                }
            }
        }
    }
    panic!("element containing {needle} not found in tree:\n{tree}");
}

fn fast_show_gap_config(tag: &str) -> ServerConfig {
    let mut config = test_config(tag);
    config.input_gap.show = InputGapPolicy {
        enabled: true,
        quiet_ms: 500,
        max_wait_ms: 30,
        events: InputGapEvents::Keyboard,
    };
    config.input_gap.activate = InputGapPolicy {
        enabled: true,
        quiet_ms: 500,
        max_wait_ms: 30,
        events: InputGapEvents::Keyboard,
    };
    config.input_gap.system_input = InputGapPolicy {
        enabled: true,
        quiet_ms: 500,
        max_wait_ms: 30,
        events: InputGapEvents::All,
    };
    config
}

// ==================== FR-002：工具 schema 与严格校验 ====================

#[test]
fn tool_schema_and_validation() {
    let specs = tools::tool_specs();
    assert_eq!(specs.len(), 26);
    assert_eq!(specs.len(), tools::TOOL_NAMES.len());
    let names: Vec<&str> = specs.iter().map(|spec| spec.name).collect();
    assert_eq!(names, tools::TOOL_NAMES);

    // 注解：只读工具 readOnlyHint，其余 destructiveHint
    let definitions = tools::tool_definitions();
    assert_eq!(definitions.len(), 26);
    for definition in &definitions {
        let name = definition["name"].as_str().unwrap();
        let annotations = &definition["annotations"];
        assert_eq!(
            annotations["readOnlyHint"].as_bool().unwrap(),
            tools::READ_ONLY_TOOLS.contains(&name)
        );
        assert_eq!(
            annotations["destructiveHint"].as_bool().unwrap(),
            tools::DESTRUCTIVE_TOOLS.contains(&name)
        );
        assert_eq!(definition["inputSchema"]["type"], "object");
        assert_eq!(definition["inputSchema"]["additionalProperties"], false);
        assert!(!definition["description"].as_str().unwrap().is_empty());
    }
    assert_eq!(
        tools::READ_ONLY_TOOLS.len() + tools::DESTRUCTIVE_TOOLS.len(),
        tools::TOOL_NAMES.len()
    );

    // 每个工具的最小合法入参
    let valid_cases: Vec<(&str, Value)> = vec![
        ("capabilities", json!({})),
        ("list_apps", json!({})),
        ("find_apps", json!({ "query": null })),
        ("find_apps", json!({ "query": "demo" })),
        ("get_app", json!({ "selector": DEMO_EXE })),
        ("get_windows", json!({ "app": "app-1" })),
        ("launch_app", json!({ "app": "app-1" })),
        ("show_window", json!({ "window": "win-1" })),
        ("activate_app", json!({ "app": "app-1" })),
        ("get_accessibility_tree", json!({ "window": "win-1" })),
        ("screenshot", json!({ "window": "win-1" })),
        ("list_actions", json!({ "element": "el-1" })),
        ("get_action_schema", json!({ "action": "set_value" })),
        ("invoke", json!({ "element": "el-1" })),
        (
            "perform_action",
            json!({ "element": "el-1", "action": "set_value", "argument": { "value": "x" } }),
        ),
        ("set_value", json!({ "element": "el-1", "value": "hello" })),
        ("select_text", json!({ "element": "el-1", "text": "hello" })),
        ("click", json!({ "window": "win-1", "x": 10, "y": 20 })),
        (
            "click",
            json!({ "window": "win-1", "element": "el-2", "mouse_button": "right" }),
        ),
        (
            "click",
            json!({ "window": "win-1", "x": 0, "y": 0, "click_count": 2, "modifiers": ["ctrl", "win"], "hold_ms": 5000, "use_system_input": true }),
        ),
        (
            "mouse_move",
            json!({ "window": "win-1", "move_by": { "dx": -5, "dy": 2147483647 } }),
        ),
        (
            "mouse_move",
            json!({ "window": "win-1", "x": 5, "y": 5, "normalized": true }),
        ),
        (
            "toggle_mouse",
            json!({ "window": "win-1", "mouse_button": "left", "direction": "down" }),
        ),
        (
            "drag",
            json!({ "window": "win-1", "from": { "x": 1, "y": 2 }, "to": { "x": 3, "y": 4 }, "modifiers": ["alt"] }),
        ),
        (
            "scroll",
            json!({ "window": "win-1", "x": 10, "y": 10, "delta_lines_x": 0, "delta_lines_y": -10 }),
        ),
        (
            "type_text",
            json!({ "window": "win-1", "text": "hi\tthere\n" }),
        ),
        (
            "paste",
            json!({ "window": "win-1", "text": "<b>x</b>", "format": "html" }),
        ),
        (
            "press_key",
            json!({ "window": "win-1", "key": "F5", "modifiers": ["ctrl", "shift"] }),
        ),
        (
            "send_key_event",
            json!({ "window": "win-1", "key": "numpad0", "direction": "up" }),
        ),
        ("wait", json!({ "ms": 100 })),
        ("wait", json!({ "ms": 5000 })),
    ];
    for (name, args) in valid_cases {
        assert!(
            tools::validate_call(name, &args).is_ok(),
            "{name} {args} should be valid"
        );
    }

    let invalid_cases: Vec<(&str, Value)> = vec![
        ("capabilities", json!({ "extra": 1 })),
        ("get_app", json!({})),
        ("get_app", json!({ "selector": "" })),
        ("get_windows", json!({ "app": 3 })),
        ("find_apps", json!({ "query": "   " })),
        ("find_apps", json!({ "query": 5 })),
        ("get_accessibility_tree", json!({ "app": "app-1" })),
        (
            "get_accessibility_tree",
            json!({ "window": "win-1", "max_elements": 0 }),
        ),
        (
            "get_accessibility_tree",
            json!({ "window": "win-1", "max_elements": 5001 }),
        ),
        (
            "get_accessibility_tree",
            json!({ "window": "win-1", "max_depth": 0 }),
        ),
        (
            "get_accessibility_tree",
            json!({ "window": "win-1", "max_depth": 65 }),
        ),
        (
            "get_accessibility_tree",
            json!({ "window": "win-1", "details": "yes" }),
        ),
        ("click", json!({ "window": "win-1" })),
        ("click", json!({ "window": "win-1", "x": 1 })),
        (
            "click",
            json!({ "window": "win-1", "element": "el-1", "x": 1, "y": 2 }),
        ),
        ("click", json!({ "window": "win-1", "x": -1, "y": 2 })),
        (
            "click",
            json!({ "window": "win-1", "x": 1, "y": 2, "click_count": 3 }),
        ),
        (
            "click",
            json!({ "window": "win-1", "x": 1, "y": 2, "mouse_button": "middle", "click_count": 2 }),
        ),
        (
            "click",
            json!({ "window": "win-1", "x": 1, "y": 2, "mouse_button": "back" }),
        ),
        (
            "click",
            json!({ "window": "win-1", "x": 1, "y": 2, "modifiers": ["super"] }),
        ),
        (
            "click",
            json!({ "window": "win-1", "x": 1, "y": 2, "hold_ms": 5001 }),
        ),
        (
            "click",
            json!({ "window": "win-1", "x": 1000, "y": 2, "normalized": true }),
        ),
        (
            "click",
            json!({ "window": "win-1", "x": 1.5, "y": 2, "normalized": true }),
        ),
        (
            "click",
            json!({ "window": "win-1", "element": "el-1", "app": "app-1" }),
        ),
        ("mouse_move", json!({ "window": "win-1" })),
        (
            "mouse_move",
            json!({ "window": "win-1", "element": "el-1", "move_by": { "dx": 1, "dy": 1 } }),
        ),
        (
            "mouse_move",
            json!({ "window": "win-1", "move_by": { "dx": 1 } }),
        ),
        (
            "mouse_move",
            json!({ "window": "win-1", "move_by": { "dx": 1, "dy": 1, "dz": 2 } }),
        ),
        ("mouse_move", json!({ "window": "win-1", "x": 5 })),
        (
            "toggle_mouse",
            json!({ "window": "win-1", "direction": "down" }),
        ),
        (
            "toggle_mouse",
            json!({ "window": "win-1", "mouse_button": "left", "direction": "left" }),
        ),
        (
            "drag",
            json!({ "window": "win-1", "from": { "x": 1, "y": 2 } }),
        ),
        (
            "drag",
            json!({ "window": "win-1", "from": { "x": 1, "y": 2 }, "to": { "x": 3 } }),
        ),
        (
            "scroll",
            json!({ "window": "win-1", "x": 1, "y": 2, "delta_lines_x": 0, "delta_lines_y": 0 }),
        ),
        (
            "scroll",
            json!({ "window": "win-1", "x": 1, "y": 2, "delta_lines_x": 11, "delta_lines_y": 1 }),
        ),
        (
            "scroll",
            json!({ "window": "win-1", "x": 1, "y": 2, "delta_lines_x": 1, "delta_lines_y": -11 }),
        ),
        ("type_text", json!({ "window": "win-1" })),
        (
            "type_text",
            json!({ "window": "win-1", "text": "x".repeat(2001) }),
        ),
        (
            "paste",
            json!({ "window": "win-1", "text": "x", "format": "rtf" }),
        ),
        ("press_key", json!({ "window": "win-1", "key": "ctrl+c" })),
        ("press_key", json!({ "window": "win-1", "key": "notakey" })),
        (
            "press_key",
            json!({ "window": "win-1", "key": "a", "modifiers": ["win"] }),
        ),
        ("send_key_event", json!({ "window": "win-1", "key": "a" })),
        ("wait", json!({ "ms": 99 })),
        ("wait", json!({ "ms": 5001 })),
        ("wait", json!({ "ms": 1000.5 })),
        ("invoke", json!("not-an-object")),
    ];
    for (name, args) in invalid_cases {
        let result = tools::validate_call(name, &args);
        assert!(result.is_err(), "{name} {args} should be rejected");
        assert_eq!(result.unwrap_err().code, error::INVALID_ARGUMENT, "{name}");
    }

    let unknown_tool = tools::validate_call("unknown_tool", &json!({})).unwrap_err();
    assert_eq!(unknown_tool.code, error::UNSUPPORTED_METHOD);

    // perform_action 的 argument 按 action schema 校验
    let bad_argument = tools::validate_call(
        "perform_action",
        &json!({ "element": "el-1", "action": "set_value", "argument": { "value": 1 } }),
    )
    .unwrap_err();
    assert_eq!(bad_argument.code, error::INVALID_ARGUMENT);
    let missing_argument = tools::validate_call(
        "perform_action",
        &json!({ "element": "el-1", "action": "set_value" }),
    )
    .unwrap_err();
    assert_eq!(missing_argument.code, error::INVALID_ARGUMENT);
    let unknown_action = tools::validate_call(
        "perform_action",
        &json!({ "element": "el-1", "action": "teleport" }),
    )
    .unwrap_err();
    assert_eq!(unknown_action.code, error::UNSUPPORTED_METHOD);
}

// ==================== FR-003：能力探测、应用与窗口发现 ====================

#[test]
fn capabilities_windows() {
    let backend = demo_backend();
    let mut service = ComputerUseService::new(backend.clone(), test_config("capabilities"));
    let elicitor = NoElicitation;
    let facts = payload(run_call(&mut service, &elicitor, "capabilities", json!({})));
    assert_eq!(facts["platform"], "windows");
    assert_eq!(facts["app_level_accessibility"], false);
    assert_eq!(facts["keyboard_scopes"], json!(["window"]));
    assert_eq!(facts["system_input"], true);
    assert_eq!(facts["session_locked"], false);
    assert_eq!(facts["screen_capture_available"], true);
    assert_eq!(facts["elevated"], false);
    assert_eq!(facts["coordinate_space"], "screenshot-pixels");
    assert_eq!(facts["browser"], false);
    assert_eq!(facts["methods"].as_array().unwrap().len(), 26);
    // capabilities 不触发任何授权询问
    let elicitor = FakeElicitor::new(true, vec![]);
    payload(run_call(&mut service, &elicitor, "capabilities", json!({})));
    assert_eq!(elicitor.call_count(), 0);

    // --block-system-input：system_input 为 false
    let mut config = test_config("capabilities-block");
    config.block_system_input = true;
    let mut service = ComputerUseService::new(backend, config);
    let facts = payload(run_call(&mut service, &elicitor, "capabilities", json!({})));
    assert_eq!(facts["system_input"], false);
}

#[test]
fn list_and_find_apps() {
    let backend = Arc::new(FakeBackend::new());
    backend.add_app(FakeApp::new(DEMO_EXE, "Demo App", Some(DEMO_EXE), true));
    backend.add_window(
        DEMO_EXE,
        FakeWindow::new(demo_window_snapshot(), fake::simple_tree()),
    );
    backend.add_app(FakeApp::new(OTHER_EXE, "Other Tool", Some(OTHER_EXE), true));
    backend.add_window(
        OTHER_EXE,
        FakeWindow::new(
            fake::window_snapshot(
                "win-other",
                "Other Tool",
                "Other",
                Rect {
                    x: 0.0,
                    y: 0.0,
                    width: 320.0,
                    height: 200.0,
                },
            ),
            fake::simple_tree(),
        ),
    );
    let mut idle = FakeApp::new(
        "C:\\Idle\\idle.exe",
        "Idle App",
        Some("C:\\Idle\\idle.exe"),
        false,
    );
    idle.discoverable = true;
    backend.add_app(idle);

    let mut service = ComputerUseService::new(backend.clone(), test_config("discover"));
    let elicitor = FakeElicitor::new(true, vec![]);

    let running = payload(run_call(&mut service, &elicitor, "list_apps", json!({})));
    let running_ids: Vec<&str> = running["apps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|app| app["id"].as_str().unwrap())
        .collect();
    assert!(running_ids.contains(&DEMO_EXE));
    assert!(running_ids.contains(&OTHER_EXE));
    assert!(!running_ids.contains(&"C:\\Idle\\idle.exe"));
    for app in running["apps"].as_array().unwrap() {
        assert!(app.get("identity").is_some());
        assert!(app["display_name"].is_string());
        assert_eq!(app["is_running"], true);
    }

    // 空串 / null 列出全部发现结果（含未运行）
    let all = payload(run_call(
        &mut service,
        &elicitor,
        "find_apps",
        json!({ "query": null }),
    ));
    assert!(all["apps"].as_array().unwrap().len() >= 3);
    let empty = payload(run_call(
        &mut service,
        &elicitor,
        "find_apps",
        json!({ "query": "" }),
    ));
    assert_eq!(
        empty["apps"].as_array().unwrap().len(),
        all["apps"].as_array().unwrap().len()
    );

    // 不区分大小写子串匹配
    let matched = payload(run_call(
        &mut service,
        &elicitor,
        "find_apps",
        json!({ "query": "demo app" }),
    ));
    assert_eq!(matched["apps"].as_array().unwrap().len(), 1);
    assert_eq!(matched["apps"][0]["display_name"], "Demo App");
    // 直接传 .exe 绝对路径
    let by_path = payload(run_call(
        &mut service,
        &elicitor,
        "find_apps",
        json!({ "query": "c:\\idle\\idle.exe" }),
    ));
    assert_eq!(by_path["apps"].as_array().unwrap().len(), 1);
    assert_eq!(by_path["apps"][0]["is_running"], false);

    // 发现动作不触发授权
    assert_eq!(elicitor.call_count(), 0);

    // 匹配过多返回 AMBIGUOUS_APP 而不是截断
    {
        let mut state = backend.state.lock().unwrap();
        state.find_limit = 2;
        for index in 0..4 {
            state.apps.push(FakeApp::new(
                &format!("C:\\Bulk\\bulk{index}.exe"),
                &format!("Bulk App {index}"),
                Some(&format!("C:\\Bulk\\bulk{index}.exe")),
                false,
            ));
        }
    }
    let ambiguous = error_of(run_call(
        &mut service,
        &elicitor,
        "find_apps",
        json!({ "query": "bulk" }),
    ));
    assert_eq!(ambiguous.code, error::AMBIGUOUS_APP);

    // get_app：首次需授权；未运行的应用授权后经后台启动
    let elicitor = FakeElicitor::new(true, vec![allow_session()]);
    let handle = payload(run_call(
        &mut service,
        &elicitor,
        "get_app",
        json!({ "selector": "C:\\Idle\\idle.exe" }),
    ));
    assert_eq!(handle["launched"], true);
    assert_eq!(handle["is_running"], true);
    assert_eq!(elicitor.call_count(), 1);
    assert_eq!(
        backend.state.lock().unwrap().launch_log,
        vec!["C:\\Idle\\idle.exe".to_string()]
    );

    // 未找到 → APPLICATION_UNAVAILABLE
    let missing = error_of(run_call(
        &mut service,
        &elicitor,
        "get_app",
        json!({ "selector": "C:\\Nope\\nope.exe" }),
    ));
    assert_eq!(missing.code, error::APPLICATION_UNAVAILABLE);
}

#[test]
fn app_windows_metadata() {
    let backend = demo_backend();
    add_second_window(&backend);
    let mut service = ComputerUseService::new(backend.clone(), test_config("windows"));
    let elicitor = FakeElicitor::new(true, vec![allow_session()]);
    let app = authorize(&mut service, &elicitor);
    let windows = payload(run_call(
        &mut service,
        &elicitor,
        "get_windows",
        json!({ "app": app }),
    ));
    let list = windows["windows"].as_array().unwrap();
    assert_eq!(list.len(), 2);
    let first = &list[0];
    assert_eq!(first["window_id"], "win-1");
    assert_eq!(first["app_name"], "Demo App");
    assert_eq!(first["title"], "Demo Window");
    assert_eq!(
        first["bounds"],
        json!({ "x": 100, "y": 100, "width": 800, "height": 600 })
    );
    assert_eq!(first["is_on_screen"], true);
    assert_eq!(first["on_current_space"], true);

    // 隐藏窗口在窗口存在期间保留
    backend.state.lock().unwrap().apps[0].windows[0]
        .snapshot
        .is_visible = false;
    let windows = payload(run_call(
        &mut service,
        &elicitor,
        "get_windows",
        json!({ "app": app }),
    ));
    assert_eq!(windows["windows"].as_array().unwrap().len(), 2);

    // 已关闭窗口：从列表消失，对其操作返回 WINDOW_NOT_FOUND
    backend.state.lock().unwrap().apps[0].windows[1].closed = true;
    let windows = payload(run_call(
        &mut service,
        &elicitor,
        "get_windows",
        json!({ "app": app }),
    ));
    assert_eq!(windows["windows"].as_array().unwrap().len(), 1);
    let closed = error_of(run_call(
        &mut service,
        &elicitor,
        "get_accessibility_tree",
        json!({ "window": "win-2" }),
    ));
    assert_eq!(closed.code, error::WINDOW_NOT_FOUND);

    // 不属于该应用 / 未知窗口句柄
    let unknown = error_of(run_call(
        &mut service,
        &elicitor,
        "screenshot",
        json!({ "window": "win-does-not-exist" }),
    ));
    assert_eq!(unknown.code, error::WINDOW_NOT_FOUND);

    // 未知应用句柄
    let bad_app = error_of(run_call(
        &mut service,
        &elicitor,
        "get_windows",
        json!({ "app": "app-999" }),
    ));
    assert_eq!(bad_app.code, error::INVALID_ARGUMENT);
}

// ==================== FR-004：辅助功能树、增量与截图 ====================

#[test]
fn accessibility_tree_options_and_snapshot() {
    let backend = demo_backend();
    let mut service = ComputerUseService::new(backend.clone(), test_config("tree"));
    let elicitor = FakeElicitor::new(true, vec![allow_session()]);
    let app = authorize(&mut service, &elicitor);
    let window = first_window(&mut service, &elicitor, &app);

    let full = read_tree(&mut service, &elicitor, &window, json!({}));
    assert_eq!(full["mode"], "full");
    assert_eq!(full["window_id"], "win-1");
    assert_eq!(full["truncated"], false);
    assert_eq!(full["has_unreadable_elements"], false);
    assert_eq!(full["node_count"], 3);
    assert!(full["diff_fallback"].is_null());
    let tree = full["tree"].as_str().unwrap();
    assert!(tree.contains("[el-1] Window \"Demo\""), "{tree}");
    assert!(tree.contains("[el-2] Button \"Save\""), "{tree}");
    assert!(
        tree.contains("[el-3] Edit \"Name\" value=\"hello\""),
        "{tree}"
    );

    // details：标识符 / 边界 / 动作名
    let detailed = read_tree(&mut service, &elicitor, &window, json!({ "details": true }));
    let detailed_tree = detailed["tree"].as_str().unwrap();
    assert!(
        detailed_tree.contains("id=\"saveButton\""),
        "{detailed_tree}"
    );
    assert!(
        detailed_tree.contains("bounds=\"110,120,80,30\""),
        "{detailed_tree}"
    );
    assert!(
        detailed_tree.contains("actions=[invoke]"),
        "{detailed_tree}"
    );

    // 不可读分支：占位行不带元素 ID
    {
        let mut state = backend.state.lock().unwrap();
        let tree = &mut state.apps[0].windows[0].tree;
        let mut unreadable = ElementNode::leaf("rt-hidden", "TreeItem", "Hidden");
        unreadable.unreadable = true;
        tree.root.children.push(unreadable);
    }
    let with_unreadable = read_tree(&mut service, &elicitor, &window, json!({}));
    assert_eq!(with_unreadable["has_unreadable_elements"], true);
    let tree = with_unreadable["tree"].as_str().unwrap();
    let placeholder = tree
        .lines()
        .find(|line| line.contains("[unreadable]"))
        .expect("unreadable placeholder line");
    assert!(!placeholder.contains("[el-"), "{placeholder}");

    // include_menus：默认折叠菜单内容
    {
        let mut state = backend.state.lock().unwrap();
        let tree = &mut state.apps[0].windows[0].tree;
        tree.root.children.pop(); // 去掉不可读节点
        let mut menu = ElementNode::leaf("rt-menu", "Menu", "File");
        menu.children
            .push(ElementNode::leaf("rt-menu-item", "MenuItem", "Open"));
        tree.root.children.push(menu);
    }
    let collapsed = read_tree(&mut service, &elicitor, &window, json!({}));
    assert!(!collapsed["tree"].as_str().unwrap().contains("Open"));
    let expanded = read_tree(
        &mut service,
        &elicitor,
        &window,
        json!({ "include_menus": true }),
    );
    assert!(expanded["tree"]
        .as_str()
        .unwrap()
        .contains("MenuItem \"Open\""));

    // max_depth / max_elements 截断
    {
        let mut state = backend.state.lock().unwrap();
        let tree = &mut state.apps[0].windows[0].tree;
        let mut group = ElementNode::leaf("rt-group", "Group", "Group");
        let mut inner = ElementNode::leaf("rt-inner", "Group", "Inner");
        inner
            .children
            .push(ElementNode::leaf("rt-deep", "Button", "Deep"));
        group.children.push(inner);
        tree.root.children = vec![group];
    }
    let shallow = read_tree(&mut service, &elicitor, &window, json!({ "max_depth": 1 }));
    assert_eq!(shallow["truncated"], true);
    assert!(!shallow["tree"].as_str().unwrap().contains("Deep"));
    let limited = read_tree(
        &mut service,
        &elicitor,
        &window,
        json!({ "max_elements": 2 }),
    );
    assert_eq!(limited["truncated"], true);
    assert_eq!(limited["node_count"], 2);

    // 同一应用另一个窗口的读取替换快照：旧元素 ID 失效
    {
        let mut state = backend.state.lock().unwrap();
        state.apps[0].windows[0].tree = fake::simple_tree();
    }
    let first_read = read_tree(&mut service, &elicitor, &window, json!({}));
    let old_button = element_id_for(&first_read, "Save");
    let second = add_second_window(&backend);
    let _ = run_call(
        &mut service,
        &elicitor,
        "get_windows",
        json!({ "app": app }),
    )
    .unwrap();
    let _ = read_tree(&mut service, &elicitor, second, json!({}));
    let stale = error_of(run_call(
        &mut service,
        &elicitor,
        "list_actions",
        json!({ "element": old_button }),
    ));
    assert_eq!(stale.code, error::STALE_SNAPSHOT);

    // 读取失败使旧快照失效
    let current = read_tree(&mut service, &elicitor, second, json!({}));
    let current_button = element_id_for(&current, "Save");
    {
        let mut state = backend.state.lock().unwrap();
        state.apps[0].windows[1].root_gone = true;
    }
    let failed = error_of(run_call(
        &mut service,
        &elicitor,
        "get_accessibility_tree",
        json!({ "window": second }),
    ));
    assert_eq!(failed.code, error::STALE_SNAPSHOT);
    let stale_after_failure = error_of(run_call(
        &mut service,
        &elicitor,
        "list_actions",
        json!({ "element": current_button }),
    ));
    assert_eq!(stale_after_failure.code, error::STALE_SNAPSHOT);

    // app 作用域不被接受
    let app_scope =
        tools::validate_call("get_accessibility_tree", &json!({ "app": app })).unwrap_err();
    assert_eq!(app_scope.code, error::INVALID_ARGUMENT);
}

#[test]
fn tree_diff_and_fallback() {
    let backend = demo_backend();
    let mut service = ComputerUseService::new(backend.clone(), test_config("diff"));
    let elicitor = FakeElicitor::new(true, vec![allow_session(); 4]);
    let app = authorize(&mut service, &elicitor);
    let window = first_window(&mut service, &elicitor, &app);

    // 首次读取 → 回退完整树
    let first = read_tree(
        &mut service,
        &elicitor,
        &window,
        json!({ "show_diff": true }),
    );
    assert_eq!(first["mode"], "full");
    assert_eq!(first["diff_fallback"], "first_read");
    let first_tree = first["tree"].as_str().unwrap().to_string();
    let button_id = element_id_for(&first, "Save");

    // 构造变化 + UIA 通知：更新按钮、新增节点、删除 Edit
    {
        let mut state = backend.state.lock().unwrap();
        let window_state = &mut state.apps[0].windows[0];
        window_state.tree.root.children[0].name = "Save As".to_string();
        let added = ElementNode::leaf("rt-added", "Text", "Added");
        window_state.tree.root.children.push(added.clone());
        window_state.tree.root.children.remove(1); // rt-edit
        window_state.notifications.push(BackendNotification {
            kind: NotificationKind::Text,
            runtime_id: "rt-button".to_string(),
            node: Some(window_state.tree.root.children[0].clone()),
            removed: false,
        });
        window_state.notifications.push(BackendNotification {
            kind: NotificationKind::Structure,
            runtime_id: "rt-added".to_string(),
            node: Some(added),
            removed: false,
        });
        window_state.notifications.push(BackendNotification {
            kind: NotificationKind::Structure,
            runtime_id: "rt-edit".to_string(),
            node: None,
            removed: true,
        });
    }
    let diff = read_tree(
        &mut service,
        &elicitor,
        &window,
        json!({ "show_diff": true }),
    );
    assert_eq!(diff["mode"], "diff");
    assert_eq!(diff["window_id"], "win-1");
    let changes = diff["changes"].as_array().unwrap();
    let find_change = |kind: &str, runtime: &str| {
        changes
            .iter()
            .find(|change| change["change"] == kind && change["runtime_id"] == runtime)
            .expect("change entry")
            .clone()
    };
    let updated = find_change("updated", "rt-button");
    assert_ne!(updated["element_id"], button_id, "新快照的元素 ID 应更新");
    let added = find_change("added", "rt-added");
    assert!(added["element_id"].as_str().unwrap().starts_with("el-"));
    let removed = find_change("removed", "rt-edit");
    assert!(removed["element_id"].is_null());
    assert!(removed["old_element_id"]
        .as_str()
        .unwrap()
        .starts_with("el-"));
    // 增量里的当前元素 ID 有效
    let actions = payload(run_call(
        &mut service,
        &elicitor,
        "list_actions",
        json!({ "element": added["element_id"] }),
    ));
    assert_eq!(actions["element"], added["element_id"]);
    // 旧树字符串已不再包含 Edit
    assert!(!first_tree.contains("Added"));

    // 读取选项变化 → 回退 options_changed
    let options_changed = read_tree(
        &mut service,
        &elicitor,
        &window,
        json!({ "show_diff": true, "details": true }),
    );
    assert_eq!(options_changed["mode"], "full");
    assert_eq!(options_changed["diff_fallback"], "options_changed");

    // 通知超过上限（默认 50）→ notification_limit
    {
        let mut state = backend.state.lock().unwrap();
        let window_state = &mut state.apps[0].windows[0];
        window_state.notifications.clear();
        for index in 0..51 {
            window_state.notifications.push(BackendNotification {
                kind: NotificationKind::Property,
                runtime_id: format!("rt-{index}"),
                node: None,
                removed: false,
            });
        }
    }
    let too_many = read_tree(
        &mut service,
        &elicitor,
        &window,
        json!({ "show_diff": true, "details": true }),
    );
    assert_eq!(too_many["mode"], "full");
    assert_eq!(too_many["diff_fallback"], "notification_limit");

    // 树被截断 → truncated
    {
        let mut state = backend.state.lock().unwrap();
        let window_state = &mut state.apps[0].windows[0];
        window_state.notifications.clear();
        window_state.tree.root.children[0].name = "Save".to_string();
    }
    let comparable = read_tree(
        &mut service,
        &elicitor,
        &window,
        json!({ "show_diff": true, "details": true }),
    );
    // 通知已被取走：与上一步完整树快照可比，返回空增量
    assert_eq!(comparable["mode"], "diff");
    assert!(comparable["changes"].as_array().unwrap().is_empty());
    {
        let mut state = backend.state.lock().unwrap();
        let window_state = &mut state.apps[0].windows[0];
        window_state.notifications.clear();
        window_state.notifications.push(BackendNotification {
            kind: NotificationKind::Property,
            runtime_id: "rt-root".to_string(),
            node: None,
            removed: false,
        });
        window_state.tree.truncated = true;
    }
    let truncated = read_tree(
        &mut service,
        &elicitor,
        &window,
        json!({ "show_diff": true, "details": true }),
    );
    assert_eq!(truncated["mode"], "full");
    assert_eq!(truncated["diff_fallback"], "truncated");
    {
        let mut state = backend.state.lock().unwrap();
        state.apps[0].windows[0].tree.truncated = false;
    }

    // 含不可读元素 → unreadable
    let _ = read_tree(
        &mut service,
        &elicitor,
        &window,
        json!({ "show_diff": true, "details": true }),
    );
    {
        let mut state = backend.state.lock().unwrap();
        let window_state = &mut state.apps[0].windows[0];
        window_state.notifications.clear();
        window_state.notifications.push(BackendNotification {
            kind: NotificationKind::Property,
            runtime_id: "rt-root".to_string(),
            node: None,
            removed: false,
        });
        window_state.tree.root.children.push(ElementNode {
            unreadable: true,
            ..ElementNode::leaf("rt-broken", "TreeItem", "Broken")
        });
    }
    let unreadable = read_tree(
        &mut service,
        &elicitor,
        &window,
        json!({ "show_diff": true, "details": true }),
    );
    assert_eq!(unreadable["mode"], "full");
    assert_eq!(unreadable["diff_fallback"], "unreadable");
    {
        let mut state = backend.state.lock().unwrap();
        state.apps[0].windows[0].tree.root.children.pop();
    }

    // 取消后的下一次读取 → after_cancel
    let _ = read_tree(
        &mut service,
        &elicitor,
        &window,
        json!({ "show_diff": true, "details": true }),
    );
    let cancelled = OpContext::new(Arc::new(AtomicBool::new(true)), 30_000);
    let c = run_with_ctx(
        &mut service,
        &elicitor,
        "wait",
        json!({ "ms": 100 }),
        &cancelled,
    );
    assert_eq!(error_code(c), error::OPERATION_CANCELED);
    {
        let mut state = backend.state.lock().unwrap();
        let window_state = &mut state.apps[0].windows[0];
        window_state.notifications.clear();
        window_state.notifications.push(BackendNotification {
            kind: NotificationKind::Property,
            runtime_id: "rt-root".to_string(),
            node: None,
            removed: false,
        });
    }
    let after_cancel = read_tree(
        &mut service,
        &elicitor,
        &window,
        json!({ "show_diff": true, "details": true }),
    );
    assert_eq!(after_cancel["mode"], "full");
    assert_eq!(after_cancel["diff_fallback"], "after_cancel");

    // 更换窗口 → window_changed
    let second = add_second_window(&backend);
    let _ = run_call(
        &mut service,
        &elicitor,
        "get_windows",
        json!({ "app": app }),
    )
    .unwrap();
    let _ = read_tree(
        &mut service,
        &elicitor,
        &window,
        json!({ "show_diff": false, "details": true }),
    );
    let window_changed = read_tree(
        &mut service,
        &elicitor,
        second,
        json!({ "show_diff": true, "details": true }),
    );
    assert_eq!(window_changed["mode"], "full");
    assert_eq!(window_changed["diff_fallback"], "window_changed");

    // 摘要过大 → summary_too_large
    {
        let mut state = backend.state.lock().unwrap();
        let window_state = &mut state.apps[0].windows[1];
        window_state.notifications.clear();
        let mut root = ElementNode::leaf("rt-root", "Window", "Huge");
        for index in 0..40 {
            let mut node =
                ElementNode::leaf(&format!("rt-huge-{index}"), "Text", &"x".repeat(2500));
            node.name = format!("{index}-{}", "x".repeat(2500));
            root.children.push(node);
        }
        window_state.tree.root = root;
    }
    let _ = read_tree(
        &mut service,
        &elicitor,
        second,
        json!({ "show_diff": true, "details": true }),
    );
    {
        let mut state = backend.state.lock().unwrap();
        let window_state = &mut state.apps[0].windows[1];
        window_state.notifications.clear();
        for index in 0..40 {
            window_state.notifications.push(BackendNotification {
                kind: NotificationKind::Property,
                runtime_id: format!("rt-huge-{index}"),
                node: None,
                removed: false,
            });
        }
    }
    let huge = read_tree(
        &mut service,
        &elicitor,
        second,
        json!({ "show_diff": true, "details": true }),
    );
    assert_eq!(huge["mode"], "full");
    assert_eq!(huge["diff_fallback"], "summary_too_large");
}

#[test]
fn window_screenshot_and_png() {
    let backend = demo_backend();
    let mut service = ComputerUseService::new(backend.clone(), test_config("screenshot"));
    let elicitor = FakeElicitor::new(true, vec![allow_session()]);
    let app = authorize(&mut service, &elicitor);
    let window = first_window(&mut service, &elicitor, &app);

    // 大窗口缩到 1280 最长边（保持宽高比）
    {
        let mut state = backend.state.lock().unwrap();
        state.apps[0].windows[0].capture_size = (2000, 1000);
    }
    let shot = run_call(
        &mut service,
        &elicitor,
        "screenshot",
        json!({ "window": window }),
    )
    .expect("screenshot ok");
    match shot {
        ToolOutput::Image {
            mime_type,
            data_base64,
            text,
        } => {
            assert_eq!(mime_type, "image/png");
            let bytes = base64_decode(&data_base64);
            assert!(crate::tools::image_validation_failure(&bytes, "image/png").is_none());
            let meta: Value = serde_json::from_str(&text).expect("meta json");
            assert_eq!(meta["window_id"], "win-1");
            assert_eq!(meta["width"], 1280);
            assert_eq!(meta["height"], 640);
            assert_eq!(png_dimensions(&bytes), Some((1280, 640)));
        }
        other => panic!("expected image output, got {other:?}"),
    }

    // 小窗口不放大
    {
        let mut state = backend.state.lock().unwrap();
        state.apps[0].windows[0].capture_size = (400, 300);
    }
    match run_call(
        &mut service,
        &elicitor,
        "screenshot",
        json!({ "window": window }),
    )
    .unwrap()
    {
        ToolOutput::Image {
            data_base64, text, ..
        } => {
            let meta: Value = serde_json::from_str(&text).unwrap();
            assert_eq!(meta["width"], 400);
            assert_eq!(meta["height"], 300);
            assert_eq!(
                png_dimensions(&base64_decode(&data_base64)),
                Some((400, 300))
            );
        }
        other => panic!("expected image output, got {other:?}"),
    }

    // 非法 PNG → 工具错误
    {
        let mut state = backend.state.lock().unwrap();
        state.capture_override = Some(Screenshot {
            bytes: b"not a png".to_vec(),
            width: 10,
            height: 10,
        });
    }
    let invalid = error_of(run_call(
        &mut service,
        &elicitor,
        "screenshot",
        json!({ "window": window }),
    ));
    assert_eq!(invalid.code, error::UNSUPPORTED_METHOD);

    // 宽高与 PNG 不一致 → 错误
    {
        let mut state = backend.state.lock().unwrap();
        state.capture_override = Some(Screenshot {
            bytes: png::solid_png(20, 10),
            width: 21,
            height: 10,
        });
    }
    let mismatch = error_of(run_call(
        &mut service,
        &elicitor,
        "screenshot",
        json!({ "window": window }),
    ));
    assert_eq!(mismatch.code, error::UNSUPPORTED_METHOD);

    // 最长边超限（后端未按 max_edge 缩放）→ 错误
    {
        let mut state = backend.state.lock().unwrap();
        state.capture_override = Some(Screenshot {
            bytes: png::solid_png(1300, 100),
            width: 1300,
            height: 100,
        });
    }
    let oversize = error_of(run_call(
        &mut service,
        &elicitor,
        "screenshot",
        json!({ "window": window }),
    ));
    assert_eq!(oversize.code, error::UNSUPPORTED_METHOD);

    // 字节上限（READ_MAX_IMAGE_BYTES）→ 错误
    {
        let mut state = backend.state.lock().unwrap();
        let mut bytes = png::solid_png(4, 4);
        bytes.extend(std::iter::repeat_n(
            0u8,
            (crate::tools::READ_MAX_IMAGE_BYTES + 1) as usize,
        ));
        state.capture_override = Some(Screenshot {
            bytes,
            width: 4,
            height: 4,
        });
    }
    let too_large = error_of(run_call(
        &mut service,
        &elicitor,
        "screenshot",
        json!({ "window": window }),
    ));
    assert_eq!(too_large.code, error::UNSUPPORTED_METHOD);

    // screen_capture_available = false → 错误，不返回空白图
    {
        let mut state = backend.state.lock().unwrap();
        state.capture_override = None;
        state.facts.screen_capture_available = false;
    }
    let unavailable = error_of(run_call(
        &mut service,
        &elicitor,
        "screenshot",
        json!({ "window": window }),
    ));
    assert_eq!(unavailable.code, error::SESSION_UNAVAILABLE);

    // 辅助功能读取失败时仍可截图（两条路径独立）
    {
        let mut state = backend.state.lock().unwrap();
        state.facts.screen_capture_available = true;
        state.apps[0].windows[0].root_gone = true;
        state.apps[0].windows[0].snapshot.bounds = Rect {
            x: 100.0,
            y: 100.0,
            width: 400.0,
            height: 300.0,
        };
    }
    let tree_failed = error_of(run_call(
        &mut service,
        &elicitor,
        "get_accessibility_tree",
        json!({ "window": window }),
    ));
    assert_eq!(tree_failed.code, error::STALE_SNAPSHOT);
    assert!(run_call(
        &mut service,
        &elicitor,
        "screenshot",
        json!({ "window": window })
    )
    .is_ok());
}

fn base64_decode(text: &str) -> Vec<u8> {
    let table = |byte: u8| -> u8 {
        match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => 0,
        }
    };
    let bytes: Vec<u8> = text
        .bytes()
        .filter(|byte| !byte.is_ascii_whitespace() && *byte != b'=')
        .collect();
    let mut out = Vec::new();
    let mut buffer: u32 = 0;
    let mut bits = 0;
    for byte in bytes {
        buffer = (buffer << 6) | table(byte) as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
        }
    }
    out
}

fn png_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 24 || &bytes[12..16] != b"IHDR" {
        return None;
    }
    Some((
        u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]),
        u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]),
    ))
}

// ==================== FR-005：元素语义操作 ====================

#[test]
fn element_actions_and_schema() {
    let backend = demo_backend();
    let mut service = ComputerUseService::new(backend.clone(), test_config("elements"));
    let elicitor = FakeElicitor::new(true, vec![allow_session()]);
    let app = authorize(&mut service, &elicitor);
    let window = first_window(&mut service, &elicitor, &app);
    let tree = read_tree(&mut service, &elicitor, &window, json!({}));
    let button = element_id_for(&tree, "Save");
    let edit = element_id_for(&tree, "Edit");

    // list_actions
    let button_actions = payload(run_call(
        &mut service,
        &elicitor,
        "list_actions",
        json!({ "element": button }),
    ));
    assert_eq!(button_actions["actions"], json!(["invoke"]));
    let edit_actions = payload(run_call(
        &mut service,
        &elicitor,
        "list_actions",
        json!({ "element": edit }),
    ));
    assert_eq!(
        edit_actions["actions"],
        json!(["set_value", "set_focus", "select_text"])
    );

    // get_action_schema 不需要快照或授权
    let no_elicitation = FakeElicitor::new(true, vec![]);
    let schema = payload(run_call(
        &mut service,
        &no_elicitation,
        "get_action_schema",
        json!({ "action": "set_value" }),
    ));
    assert_eq!(schema["action"], "set_value");
    assert_eq!(schema["argument"]["properties"]["value"]["type"], "string");
    assert_eq!(schema["argument"]["required"], json!(["value"]));
    let scroll_schema = payload(run_call(
        &mut service,
        &no_elicitation,
        "get_action_schema",
        json!({ "action": "scroll" }),
    ));
    assert_eq!(
        scroll_schema["argument"]["properties"]["vertical"]["maximum"],
        1
    );
    let unknown = error_of(run_call(
        &mut service,
        &no_elicitation,
        "get_action_schema",
        json!({ "action": "teleport" }),
    ));
    assert_eq!(unknown.code, error::UNSUPPORTED_METHOD);
    assert_eq!(no_elicitation.call_count(), 0);

    // invoke：默认动作 / 无默认动作
    let invoked = payload(run_call(
        &mut service,
        &elicitor,
        "invoke",
        json!({ "element": button }),
    ));
    assert_eq!(invoked["dispatched"], true);
    assert!(invoked["foreground_changed"].is_null());
    let no_default = payload(run_call(
        &mut service,
        &elicitor,
        "invoke",
        json!({ "element": edit }),
    ));
    assert_eq!(no_default["dispatched"], false);

    // perform_action：声明过的动作 / 未声明动作
    let performed = payload(run_call(
        &mut service,
        &elicitor,
        "perform_action",
        json!({ "element": edit, "action": "set_value", "argument": { "value": "abc" } }),
    ));
    assert_eq!(performed["dispatched"], true);
    let unsupported = error_of(run_call(
        &mut service,
        &elicitor,
        "perform_action",
        json!({ "element": edit, "action": "invoke" }),
    ));
    assert_eq!(unsupported.code, error::UNSUPPORTED_METHOD);
    let no_arg = payload(run_call(
        &mut service,
        &elicitor,
        "perform_action",
        json!({ "element": edit, "action": "set_focus" }),
    ));
    assert_eq!(no_arg["dispatched"], true);

    // set_value
    let set = payload(run_call(
        &mut service,
        &elicitor,
        "set_value",
        json!({ "element": edit, "value": "new value" }),
    ));
    assert_eq!(set["dispatched"], true);
    let set_on_button = error_of(run_call(
        &mut service,
        &elicitor,
        "set_value",
        json!({ "element": button, "value": "nope" }),
    ));
    assert_eq!(set_on_button.code, error::UNSUPPORTED_METHOD);

    // select_text：字面选择 + 前后缀消歧 + 光标定位
    let selected = payload(run_call(
        &mut service,
        &elicitor,
        "select_text",
        json!({ "element": edit, "text": "ell" }),
    ));
    assert_eq!(selected["dispatched"], true);
    assert_eq!(selected["selection_type"], "text");
    // 当前 fake 内容为 "hello"（名称 Name 无值时才用 name；edit 的 value 是 hello）
    let cursor = payload(run_call(
        &mut service,
        &elicitor,
        "select_text",
        json!({ "element": edit, "text": "ell", "selection_type": "cursor_after" }),
    ));
    assert_eq!(cursor["selection_type"], "cursor_after");
    // 歧义：多处出现且无上下文 → 拒绝
    {
        let mut state = backend.state.lock().unwrap();
        state.apps[0].windows[0].tree.root.children[1].value = Some("foo bar foo".to_string());
    }
    let ambiguous = error_of(run_call(
        &mut service,
        &elicitor,
        "select_text",
        json!({ "element": edit, "text": "foo" }),
    ));
    assert_eq!(ambiguous.code, error::INVALID_ARGUMENT);
    // 相邻前缀消歧
    let disambiguated = payload(run_call(
        &mut service,
        &elicitor,
        "select_text",
        json!({ "element": edit, "text": "foo", "prefix": "bar " }),
    ));
    assert_eq!(disambiguated["dispatched"], true);
    assert_eq!(disambiguated["context"]["prefix"], "bar ");
    // 文本不存在 → 拒绝
    let missing = error_of(run_call(
        &mut service,
        &elicitor,
        "select_text",
        json!({ "element": edit, "text": "zzz" }),
    ));
    assert_eq!(missing.code, error::INVALID_ARGUMENT);
}

#[test]
fn stale_snapshot_rejects_without_fallback() {
    let backend = demo_backend();
    let mut service = ComputerUseService::new(backend.clone(), test_config("stale"));
    let elicitor = FakeElicitor::new(true, vec![allow_session()]);
    let app = authorize(&mut service, &elicitor);
    let window = first_window(&mut service, &elicitor, &app);
    let first = read_tree(&mut service, &elicitor, &window, json!({}));
    let old_button = element_id_for(&first, "Save");

    // 重新读取替换快照 → 旧 ID 失效
    let _ = read_tree(&mut service, &elicitor, &window, json!({}));
    let stale = error_of(run_call(
        &mut service,
        &elicitor,
        "invoke",
        json!({ "element": old_button }),
    ));
    assert_eq!(stale.code, error::STALE_SNAPSHOT);
    assert_eq!(stale.message.contains("STALE_SNAPSHOT"), false);
    assert!(stale.message.contains("re-read"), "{}", stale.message);
    // 不回退为指针点击或键盘输入
    let state = backend.state.lock().unwrap();
    assert!(state.dispatch_log.is_empty());
    assert!(state.action_log.is_empty());
}

// ==================== FR-006 / FR-007：坐标、输入、投递与让路 ====================

#[test]
fn coordinate_modes_and_errors() {
    let backend = demo_backend();
    let mut service = ComputerUseService::new(backend.clone(), test_config("coords"));
    let elicitor = FakeElicitor::new(true, vec![allow_session()]);
    let app = authorize(&mut service, &elicitor);
    let window = first_window(&mut service, &elicitor, &app);

    // 未截图就用像素坐标 → SCREENSHOT_REQUIRED
    let no_shot = error_of(run_call(
        &mut service,
        &elicitor,
        "click",
        json!({ "window": window, "x": 10, "y": 10 }),
    ));
    assert_eq!(no_shot.code, error::SCREENSHOT_REQUIRED);

    // 未观察就用 normalized → SCREENSHOT_REQUIRED
    let no_observation = error_of(run_call(
        &mut service,
        &elicitor,
        "click",
        json!({ "window": window, "x": 500, "y": 500, "normalized": true }),
    ));
    assert_eq!(no_observation.code, error::SCREENSHOT_REQUIRED);

    // move_by 不需要先观察
    let moved = payload(run_call(
        &mut service,
        &elicitor,
        "mouse_move",
        json!({ "window": window, "move_by": { "dx": -3, "dy": 7 } }),
    ));
    assert_eq!(moved["dispatched"], true);

    // 截图后像素坐标可用
    let _ = run_call(
        &mut service,
        &elicitor,
        "screenshot",
        json!({ "window": window }),
    )
    .unwrap();
    let clicked = payload(run_call(
        &mut service,
        &elicitor,
        "click",
        json!({ "window": window, "x": 10, "y": 20 }),
    ));
    assert_eq!(clicked["x"], 10);
    assert_eq!(clicked["y"], 20);

    // 越界坐标 → INVALID_ARGUMENT
    let out_of_bounds = error_of(run_call(
        &mut service,
        &elicitor,
        "click",
        json!({ "window": window, "x": 900, "y": 20 }),
    ));
    assert_eq!(out_of_bounds.code, error::INVALID_ARGUMENT);

    // 窗口移动 / 缩放 → WINDOW_CHANGED
    {
        let mut state = backend.state.lock().unwrap();
        state.apps[0].windows[0].snapshot.bounds.x += 10.0;
    }
    let changed = error_of(run_call(
        &mut service,
        &elicitor,
        "click",
        json!({ "window": window, "x": 10, "y": 20 }),
    ));
    assert_eq!(changed.code, error::WINDOW_CHANGED);
    let normalized_changed = error_of(run_call(
        &mut service,
        &elicitor,
        "click",
        json!({ "window": window, "x": 100, "y": 100, "normalized": true }),
    ));
    assert_eq!(normalized_changed.code, error::WINDOW_CHANGED);

    // 还原窗口位置：normalized 基于最近一次观察（截图）换算
    {
        let mut state = backend.state.lock().unwrap();
        state.apps[0].windows[0].snapshot.bounds.x -= 10.0;
    }
    let _ = run_call(
        &mut service,
        &elicitor,
        "screenshot",
        json!({ "window": window }),
    )
    .unwrap();
    let normalized = payload(run_call(
        &mut service,
        &elicitor,
        "click",
        json!({ "window": window, "x": 500, "y": 500, "normalized": true }),
    ));
    assert_eq!(normalized["x"], 400);
    assert_eq!(normalized["y"], 300);

    // 被遮挡 → WINDOW_OBSCURED
    backend.state.lock().unwrap().apps[0].windows[0].obscured = true;
    let obscured = error_of(run_call(
        &mut service,
        &elicitor,
        "click",
        json!({ "window": window, "x": 10, "y": 20 }),
    ));
    assert_eq!(obscured.code, error::WINDOW_OBSCURED);
    backend.state.lock().unwrap().apps[0].windows[0].obscured = false;

    // 元素目标：用最新的树快照，无需截图
    let tree = read_tree(&mut service, &elicitor, &window, json!({}));
    let button = element_id_for(&tree, "Save");
    let element_click = payload(run_call(
        &mut service,
        &elicitor,
        "click",
        json!({ "window": window, "element": button }),
    ));
    // 按钮边界中心 (150, 135) 相对窗口原点 (100, 100) → (50, 35)
    assert_eq!(element_click["x"], 50);
    assert_eq!(element_click["y"], 35);

    // 跨窗口混用元素 ID → STALE_SNAPSHOT
    let second = add_second_window(&backend);
    let _ = run_call(
        &mut service,
        &elicitor,
        "get_windows",
        json!({ "app": app }),
    )
    .unwrap();
    let _ = run_call(
        &mut service,
        &elicitor,
        "screenshot",
        json!({ "window": second }),
    )
    .unwrap();
    let cross = error_of(run_call(
        &mut service,
        &elicitor,
        "click",
        json!({ "window": second, "element": button }),
    ));
    assert_eq!(cross.code, error::STALE_SNAPSHOT);
}

#[test]
fn pointer_actions() {
    let backend = demo_backend();
    let mut service = ComputerUseService::new(backend.clone(), test_config("pointer"));
    let elicitor = FakeElicitor::new(true, vec![allow_session()]);
    let app = authorize(&mut service, &elicitor);
    let window = first_window(&mut service, &elicitor, &app);
    let _ = run_call(
        &mut service,
        &elicitor,
        "screenshot",
        json!({ "window": window }),
    )
    .unwrap();

    // click：双击 + 修饰键 + hold_ms
    let clicked = payload(run_call(
        &mut service,
        &elicitor,
        "click",
        json!({
            "window": window, "x": 10, "y": 12,
            "mouse_button": "left", "click_count": 2,
            "modifiers": ["ctrl", "shift"], "hold_ms": 5,
        }),
    ));
    assert_eq!(clicked["click_count"], 2);
    assert_eq!(clicked["route"], "window-messages");
    assert_eq!(clicked["pointer_moved"], false);

    // toggle_mouse：down 决定窗口与投递方式，up 沿用；没有对应按下 → INVALID_ARGUMENT
    let down = payload(run_call(
        &mut service,
        &elicitor,
        "toggle_mouse",
        json!({ "window": window, "mouse_button": "right", "direction": "down" }),
    ));
    assert_eq!(down["direction"], "down");
    let up = payload(run_call(
        &mut service,
        &elicitor,
        "toggle_mouse",
        json!({ "window": window, "mouse_button": "right", "direction": "up" }),
    ));
    assert_eq!(up["window_id"], window);
    assert_eq!(up["route"], "window-messages");
    let orphan_up = error_of(run_call(
        &mut service,
        &elicitor,
        "toggle_mouse",
        json!({ "window": window, "mouse_button": "right", "direction": "up" }),
    ));
    assert_eq!(orphan_up.code, error::INVALID_ARGUMENT);

    // drag：同窗口 from → to
    let dragged = payload(run_call(
        &mut service,
        &elicitor,
        "drag",
        json!({
            "window": window,
            "from": { "x": 5, "y": 5 },
            "to": { "x": 50, "y": 60 },
            "mouse_button": "left", "modifiers": ["alt"],
        }),
    ));
    assert_eq!(dragged["from"], json!({ "x": 5, "y": 5 }));
    assert_eq!(dragged["to"], json!({ "x": 50, "y": 60 }));

    let state = backend.state.lock().unwrap();
    let clicks: Vec<&InputRequest> = state
        .dispatch_log
        .iter()
        .filter(|request| matches!(request, InputRequest::Click { .. }))
        .collect();
    assert_eq!(clicks.len(), 1);
    match clicks[0] {
        InputRequest::Click {
            click_count,
            modifiers,
            hold_ms,
            route,
            ..
        } => {
            assert_eq!(*click_count, 2);
            assert_eq!(modifiers.len(), 2);
            assert_eq!(*hold_ms, 5);
            assert_eq!(*route, InputRoute::WindowMessages);
        }
        _ => unreachable!(),
    }
    let drags: Vec<&InputRequest> = state
        .dispatch_log
        .iter()
        .filter(|request| matches!(request, InputRequest::Drag { .. }))
        .collect();
    assert_eq!(drags.len(), 1);
    match drags[0] {
        InputRequest::Drag {
            duration_ms, steps, ..
        } => {
            assert_eq!(*duration_ms, 400);
            assert_eq!(*steps, 20);
        }
        _ => unreachable!(),
    }
}

#[test]
fn keyboard_and_clipboard() {
    let backend = demo_backend();
    let mut service = ComputerUseService::new(backend.clone(), test_config("keyboard"));
    let elicitor = FakeElicitor::new(true, vec![allow_session(), allow_system()]);
    let app = authorize(&mut service, &elicitor);
    let window = first_window(&mut service, &elicitor, &app);

    // type_text：按字面输入（换行 / 制表符），恒走系统输入
    let typed = payload(run_call(
        &mut service,
        &elicitor,
        "type_text",
        json!({ "window": window, "text": "hi\tthere\n" }),
    ));
    assert_eq!(typed["route"], "system-input");
    assert_eq!(typed["characters"], 9);

    // paste：text / html 两种格式
    let pasted = payload(run_call(
        &mut service,
        &elicitor,
        "paste",
        json!({ "window": window, "text": "hello" }),
    ));
    assert_eq!(pasted["format"], "text");
    let pasted_html = payload(run_call(
        &mut service,
        &elicitor,
        "paste",
        json!({ "window": window, "text": "<b>hi</b>", "format": "html" }),
    ));
    assert_eq!(pasted_html["format"], "html");

    // 输入动作都已投递：type_text 一次、paste 两次（text + html）
    {
        let state = backend.state.lock().unwrap();
        let types: Vec<&InputRequest> = state
            .dispatch_log
            .iter()
            .filter(|request| matches!(request, InputRequest::TypeText { .. }))
            .collect();
        assert_eq!(types.len(), 1);
        match types[0] {
            InputRequest::TypeText { text, .. } => assert_eq!(text, "hi\tthere\n"),
            _ => unreachable!(),
        }
        let pastes: Vec<&InputRequest> = state
            .dispatch_log
            .iter()
            .filter(|request| matches!(request, InputRequest::Paste { .. }))
            .collect();
        assert_eq!(pastes.len(), 2);
        match pastes[1] {
            InputRequest::Paste { format, .. } => assert_eq!(*format, tools::PasteFormat::Html),
            _ => unreachable!(),
        }
    }

    // paste 失败不回退 type_text
    {
        let mut state = backend.state.lock().unwrap();
        state.dispatch_log.clear();
        state.paste_not_consumed = true;
    }
    let paste_failed = error_of(run_call(
        &mut service,
        &elicitor,
        "paste",
        json!({ "window": window, "text": "retry" }),
    ));
    assert_eq!(paste_failed.code, error::PASTE_NOT_CONSUMED);
    {
        let mut state = backend.state.lock().unwrap();
        assert!(state
            .dispatch_log
            .iter()
            .all(|request| !matches!(request, InputRequest::TypeText { .. })));
        state.paste_not_consumed = false;
    }

    // press_key：键名 + 修饰键分开传
    let pressed = payload(run_call(
        &mut service,
        &elicitor,
        "press_key",
        json!({ "window": window, "key": "F5", "modifiers": ["ctrl", "alt"] }),
    ));
    assert_eq!(pressed["key"], "F5");
    assert_eq!(pressed["route"], "window-messages");

    // send_key_event: down 持有 / up 释放
    let down = payload(run_call(
        &mut service,
        &elicitor,
        "send_key_event",
        json!({ "window": window, "key": "a", "direction": "down" }),
    ));
    assert_eq!(down["direction"], "down");
    assert_eq!(down["held_inputs"].as_array().unwrap().len(), 1);
    let up = payload(run_call(
        &mut service,
        &elicitor,
        "send_key_event",
        json!({ "window": window, "key": "A", "direction": "up" }),
    ));
    assert_eq!(up["direction"], "up");
    assert!(up.get("held_inputs").is_none());
    let orphan = error_of(run_call(
        &mut service,
        &elicitor,
        "send_key_event",
        json!({ "window": window, "key": "a", "direction": "up" }),
    ));
    assert_eq!(orphan.code, error::INVALID_ARGUMENT);

    // 失败后没有 type_text / paste 回退，日志里只剩按键事件
    let state = backend.state.lock().unwrap();
    assert!(state.dispatch_log.iter().all(|request| !matches!(
        request,
        InputRequest::TypeText { .. } | InputRequest::Paste { .. }
    )));
}

#[test]
fn input_routes_windows() {
    let backend = demo_backend();
    let mut service = ComputerUseService::new(backend.clone(), test_config("routes"));
    let elicitor = FakeElicitor::new(true, vec![allow_session(), allow_system()]);
    let app = authorize(&mut service, &elicitor);
    let window = first_window(&mut service, &elicitor, &app);
    let _ = run_call(
        &mut service,
        &elicitor,
        "screenshot",
        json!({ "window": window }),
    )
    .unwrap();

    // 默认窗口消息：不弹系统输入授权、不移动指针
    let clicked = payload(run_call(
        &mut service,
        &elicitor,
        "click",
        json!({ "window": window, "x": 20, "y": 20 }),
    ));
    assert_eq!(clicked["route"], "window-messages");
    assert_eq!(clicked["pointer_moved"], false);
    assert_eq!(elicitor.call_count(), 1, "窗口消息投递不应触发系统输入授权");

    // 显式 use_system_input → 系统输入（首次弹授权），要求前台
    let upgraded = payload(run_call(
        &mut service,
        &elicitor,
        "click",
        json!({ "window": window, "x": 20, "y": 20, "use_system_input": true }),
    ));
    assert_eq!(upgraded["route"], "system-input");
    assert_eq!(upgraded["pointer_moved"], true);
    assert_eq!(elicitor.call_count(), 2);

    // 目标不在前台 → FOREGROUND_REQUIRED（不隐式激活）
    {
        let mut state = backend.state.lock().unwrap();
        state.foreground = None;
    }
    let not_foreground = error_of(run_call(
        &mut service,
        &elicitor,
        "press_key",
        json!({ "window": window, "key": "enter", "use_system_input": true }),
    ));
    assert_eq!(not_foreground.code, error::FOREGROUND_REQUIRED);
    {
        let mut state = backend.state.lock().unwrap();
        state.foreground = Some("win-1".to_string());
    }

    // type_text / scroll 恒走系统输入
    let typed = payload(run_call(
        &mut service,
        &elicitor,
        "type_text",
        json!({ "window": window, "text": "abc" }),
    ));
    assert_eq!(typed["route"], "system-input");
    let scrolled = payload(run_call(
        &mut service,
        &elicitor,
        "scroll",
        json!({ "window": window, "x": 10, "y": 10, "delta_lines_x": 1, "delta_lines_y": -2 }),
    ));
    assert_eq!(scrolled["route"], "system-input");

    // 配置禁用系统输入 → SYSTEM_INPUT_UNAVAILABLE，不回退
    let mut config = test_config("routes-block");
    config.block_system_input = true;
    let mut blocked = ComputerUseService::new(backend.clone(), config);
    let blocked_elicitor = FakeElicitor::new(true, vec![allow_session()]);
    let app = authorize(&mut blocked, &blocked_elicitor);
    let window = first_window(&mut blocked, &blocked_elicitor, &app);
    let unavailable = error_of(run_call(
        &mut blocked,
        &blocked_elicitor,
        "type_text",
        json!({ "window": window, "text": "abc" }),
    ));
    assert_eq!(unavailable.code, error::SYSTEM_INPUT_UNAVAILABLE);
    let no_fallback = blocked
        .call(
            tools::validate_call(
                "press_key",
                &json!({ "window": window, "key": "a", "use_system_input": true }),
            )
            .unwrap(),
            &blocked_elicitor,
            &OpContext::never(),
        )
        .unwrap_err();
    assert_eq!(no_fallback.code, error::SYSTEM_INPUT_UNAVAILABLE);
    assert_eq!(blocked_elicitor.call_count(), 1, "禁用时不弹框");
}

#[test]
fn held_input_cleanup() {
    let backend = demo_backend();
    let mut service = ComputerUseService::new(backend.clone(), test_config("held"));
    let elicitor = FakeElicitor::new(true, vec![allow_session()]);
    let app = authorize(&mut service, &elicitor);
    let window = first_window(&mut service, &elicitor, &app);

    // 显式按下键 + 鼠标（窗口消息路径）
    let key_down = payload(run_call(
        &mut service,
        &elicitor,
        "send_key_event",
        json!({ "window": window, "key": "a", "direction": "down" }),
    ));
    assert_eq!(key_down["held_inputs"].as_array().unwrap().len(), 1);
    let mouse_down = payload(run_call(
        &mut service,
        &elicitor,
        "toggle_mouse",
        json!({ "window": window, "mouse_button": "left", "direction": "down" }),
    ));
    assert_eq!(mouse_down["held_inputs"].as_array().unwrap().len(), 2);

    // 之后每次工具结果都提示仍持有的输入
    let observed = read_tree(&mut service, &elicitor, &window, json!({}));
    assert_eq!(observed["held_inputs"].as_array().unwrap().len(), 2);

    // 取消 → 按派发逆序统一释放并清空
    {
        let mut state = backend.state.lock().unwrap();
        state.dispatch_log.clear();
    }
    let flag = Arc::new(AtomicBool::new(false));
    let ctx = OpContext::new(Arc::clone(&flag), 30_000);
    let thread_flag = Arc::clone(&flag);
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(30));
        thread_flag.store(true, Ordering::SeqCst);
    });
    let canceled = run_with_ctx(&mut service, &elicitor, "wait", json!({ "ms": 5000 }), &ctx);
    assert_eq!(error_code(canceled), error::OPERATION_CANCELED);

    let state = backend.state.lock().unwrap();
    assert_eq!(state.dispatch_log.len(), 2);
    match &state.dispatch_log[0] {
        InputRequest::ToggleMouse { down, button, .. } => {
            assert!(!*down);
            assert_eq!(*button, tools::MouseButton::Left);
        }
        other => panic!("expected mouse release first, got {other:?}"),
    }
    match &state.dispatch_log[1] {
        InputRequest::SendKeyEvent { down, key, .. } => {
            assert!(!*down);
            assert_eq!(key, "a");
        }
        other => panic!("expected key release second, got {other:?}"),
    }
    drop(state);

    // 释放后结果不再提示 held_inputs
    let after = read_tree(&mut service, &elicitor, &window, json!({}));
    assert!(after.get("held_inputs").is_none());

    // 连接关闭（shutdown）也释放持有的输入
    let _ = run_call(
        &mut service,
        &elicitor,
        "send_key_event",
        json!({ "window": window, "key": "b", "direction": "down" }),
    );
    {
        backend.state.lock().unwrap().dispatch_log.clear();
    }
    service.shutdown();
    let state = backend.state.lock().unwrap();
    assert!(matches!(
        state.dispatch_log.last(),
        Some(InputRequest::SendKeyEvent { key, down: false, .. }) if key == "b"
    ));
}

#[test]
fn window_lifecycle_results() {
    let backend = demo_backend();
    let mut service = ComputerUseService::new(backend.clone(), test_config("lifecycle"));
    let elicitor = FakeElicitor::new(true, vec![allow_session(); 3]);
    let app = authorize(&mut service, &elicitor);
    let _window = first_window(&mut service, &elicitor, &app);

    // show_window：后台恢复，不改焦点
    let shown = payload(run_call(
        &mut service,
        &elicitor,
        "show_window",
        json!({ "window": "win-1" }),
    ));
    assert_eq!(shown["dispatched"], true);
    assert_eq!(shown["window_id"], "win-1");
    assert_eq!(shown["foreground_changed"], false);
    assert_eq!(
        backend.state.lock().unwrap().show_log,
        vec!["win-1".to_string()]
    );

    // activate_app：唯一默认窗口 → 置前并报告 foreground_changed
    backend.add_app(FakeApp::new(OTHER_EXE, "Other Tool", Some(OTHER_EXE), true));
    backend.add_window(
        OTHER_EXE,
        FakeWindow::new(
            fake::window_snapshot(
                "win-other",
                "Other Tool",
                "Other",
                Rect {
                    x: 0.0,
                    y: 0.0,
                    width: 320.0,
                    height: 200.0,
                },
            ),
            fake::simple_tree(),
        ),
    );
    backend.state.lock().unwrap().foreground = Some("win-other".to_string());
    let activated = payload(run_call(
        &mut service,
        &elicitor,
        "activate_app",
        json!({ "app": app }),
    ));
    assert_eq!(activated["dispatched"], true);
    assert_eq!(activated["window_id"], "win-1");
    assert_eq!(activated["foreground_changed"], true);
    assert_eq!(
        backend.state.lock().unwrap().activate_log,
        vec!["win-1".to_string()]
    );

    // 默认窗口不唯一 → AMBIGUOUS_WINDOW
    let _ = add_second_window(&backend);
    backend.state.lock().unwrap().foreground = Some("win-other".to_string());
    let ambiguous = error_of(run_call(
        &mut service,
        &elicitor,
        "activate_app",
        json!({ "app": app }),
    ));
    assert_eq!(ambiguous.code, error::AMBIGUOUS_WINDOW);

    // 无默认窗口 → WINDOW_NOT_FOUND
    backend.add_app(FakeApp::new(
        "C:\\Empty\\empty.exe",
        "Empty",
        Some("C:\\Empty\\empty.exe"),
        true,
    ));
    let empty = payload(run_call(
        &mut service,
        &elicitor,
        "get_app",
        json!({ "selector": "C:\\Empty\\empty.exe" }),
    ));
    let empty_handle = empty["app"].as_str().unwrap().to_string();
    let none = error_of(run_call(
        &mut service,
        &elicitor,
        "activate_app",
        json!({ "app": empty_handle }),
    ));
    assert_eq!(none.code, error::WINDOW_NOT_FOUND);

    // launch_app：请求新实例
    let launched = payload(run_call(
        &mut service,
        &elicitor,
        "launch_app",
        json!({ "app": app }),
    ));
    assert_eq!(launched["dispatched"], true);
    assert!(launched.get("window_id").is_some());
    assert!(backend
        .state
        .lock()
        .unwrap()
        .launch_log
        .contains(&DEMO_EXE.to_string()));
}

#[test]
fn input_gap_policies() {
    // 用户仍在输入：show → USER_ACTIVE（任何桌面副作用之前）
    let backend = demo_backend();
    backend.state.lock().unwrap().input_age_ms = Some(0);
    let mut service = ComputerUseService::new(backend.clone(), fast_show_gap_config("gap-active"));
    let elicitor = FakeElicitor::new(true, vec![allow_session()]);
    let app = authorize(&mut service, &elicitor);
    let window = first_window(&mut service, &elicitor, &app);
    let active = error_of(run_call(
        &mut service,
        &elicitor,
        "show_window",
        json!({ "window": "win-1" }),
    ));
    assert_eq!(active.code, error::USER_ACTIVE);
    assert!(backend.state.lock().unwrap().show_log.is_empty());

    // 后台输入不检查空隙（窗口消息点击照常成功）
    let _ = run_call(
        &mut service,
        &elicitor,
        "screenshot",
        json!({ "window": window }),
    )
    .unwrap();
    let clicked = payload(run_call(
        &mut service,
        &elicitor,
        "click",
        json!({ "window": window, "x": 5, "y": 5 }),
    ));
    assert_eq!(clicked["dispatched"], true);

    // 无法采样输入 → INPUT_GAP_TIMEOUT
    backend.state.lock().unwrap().input_age_ms = None;
    let timeout = error_of(run_call(
        &mut service,
        &elicitor,
        "show_window",
        json!({ "window": "win-1" }),
    ));
    assert_eq!(timeout.code, error::INPUT_GAP_TIMEOUT);

    // 桌面队列不可得 → DESKTOP_QUEUE_TIMEOUT
    {
        let mut state = backend.state.lock().unwrap();
        state.input_age_ms = Some(10_000);
        state.queue_available = false;
    }
    let queue = error_of(run_call(
        &mut service,
        &elicitor,
        "show_window",
        json!({ "window": "win-1" }),
    ));
    assert_eq!(queue.code, error::DESKTOP_QUEUE_TIMEOUT);
    backend.state.lock().unwrap().queue_available = true;

    // 等待期间用户活动结束 → 通过
    {
        let mut state = backend.state.lock().unwrap();
        state.input_age_sequence = VecDeque::from(vec![Some(0), Some(600), Some(600)]);
    }
    let shown = payload(run_call(
        &mut service,
        &elicitor,
        "show_window",
        json!({ "window": "win-1" }),
    ));
    assert_eq!(shown["dispatched"], true);

    // 关闭 show 的让路检查后仍保留目标校验 / 授权 / 取消（不再看输入）
    let mut config = fast_show_gap_config("gap-disabled");
    config.input_gap.show.enabled = false;
    let mut service = ComputerUseService::new(backend.clone(), config);
    backend.state.lock().unwrap().input_age_ms = Some(0);
    let elicitor = FakeElicitor::new(true, vec![allow_session()]);
    let app = authorize(&mut service, &elicitor);
    let _ = first_window(&mut service, &elicitor, &app);
    let shown = payload(run_call(
        &mut service,
        &elicitor,
        "show_window",
        json!({ "window": "win-1" }),
    ));
    assert_eq!(shown["dispatched"], true);

    // 系统输入前仍要等空隙（type_text 在用户活动时 USER_ACTIVE，不投递）
    {
        let mut state = backend.state.lock().unwrap();
        state.input_age_ms = Some(0);
        state.input_age_sequence.clear();
        state.dispatch_log.clear();
        state.foreground = Some("win-1".to_string());
    }
    let elicitor = FakeElicitor::new(true, vec![allow_session(), allow_system()]);
    let mut service = ComputerUseService::new(backend.clone(), fast_show_gap_config("gap-system"));
    let app = authorize(&mut service, &elicitor);
    let window = first_window(&mut service, &elicitor, &app);
    let active = error_of(run_call(
        &mut service,
        &elicitor,
        "type_text",
        json!({ "window": window, "text": "x" }),
    ));
    assert_eq!(active.code, error::USER_ACTIVE);
    assert!(backend.state.lock().unwrap().dispatch_log.is_empty());

    // activate 策略独立：默认 1000ms / 4000ms
    let defaults = ServerConfig::default();
    assert_eq!(defaults.input_gap.show.quiet_ms, 500);
    assert_eq!(defaults.input_gap.show.max_wait_ms, 2000);
    assert_eq!(defaults.input_gap.activate.quiet_ms, 1000);
    assert_eq!(defaults.input_gap.activate.max_wait_ms, 4000);
    assert_eq!(defaults.input_gap.system_input.quiet_ms, 500);
    assert_eq!(defaults.input_gap.system_input.max_wait_ms, 1000);
    assert_eq!(defaults.input_gap.system_input.events, InputGapEvents::All);
}

// ==================== FR-008：授权 ====================

#[test]
fn app_consent_and_persistence() {
    let backend = demo_backend();
    let config_path = temp_config_path("consent");

    // 允许（本次连接）：只在本连接内复用，不落盘
    {
        let mut config = test_config("consent-session");
        config.config_path = Some(config_path.clone());
        let mut service = ComputerUseService::new(backend.clone(), config);
        let elicitor = FakeElicitor::new(true, vec![allow_session(), allow_session()]);
        let app = authorize(&mut service, &elicitor);
        assert_eq!(elicitor.call_count(), 1);
        let _ = first_window(&mut service, &elicitor, &app);
        assert_eq!(elicitor.call_count(), 1, "本次连接内复用授权");
        // 新连接重新询问
        let mut other = ComputerUseService::new(
            backend.clone(),
            ServerConfig {
                config_path: Some(config_path.clone()),
                ..ServerConfig::default()
            },
        );
        let elicitor2 = FakeElicitor::new(true, vec![allow_session()]);
        let _ = authorize(&mut other, &elicitor2);
        assert_eq!(elicitor2.call_count(), 1);
    }

    // 始终允许：落盘并在新连接生效；--revoke 后重新询问
    {
        let mut config = test_config("consent-always");
        config.config_path = Some(config_path.clone());
        let mut service = ComputerUseService::new(backend.clone(), config);
        let elicitor = FakeElicitor::new(
            true,
            vec![ElicitOutcome::accepted(Some(
                json!({ "decision": "allow_always" }),
            ))],
        );
        let _ = authorize(&mut service, &elicitor);
        assert_eq!(elicitor.call_count(), 1);
        let store = GrantStore::new(config_path.clone());
        let grants = store.list().unwrap();
        assert_eq!(grants.len(), 1);
        assert_eq!(grants[0].1, "allow");
        assert!(
            grants[0].0.contains("demo.exe"),
            "key 应为可执行文件路径: {grants:?}"
        );

        // 新连接不再询问
        let mut other = ComputerUseService::new(
            backend.clone(),
            ServerConfig {
                config_path: Some(config_path.clone()),
                ..ServerConfig::default()
            },
        );
        let elicitor2 = FakeElicitor::new(true, vec![]);
        let _ = authorize(&mut other, &elicitor2);
        assert_eq!(elicitor2.call_count(), 0);

        // 撤销后重新询问
        assert_eq!(store.revoke(Some(&grants[0].0)).unwrap(), 1);
        let mut third = ComputerUseService::new(
            backend.clone(),
            ServerConfig {
                config_path: Some(config_path.clone()),
                ..ServerConfig::default()
            },
        );
        let elicitor3 = FakeElicitor::new(true, vec![allow_session()]);
        let _ = authorize(&mut third, &elicitor3);
        assert_eq!(elicitor3.call_count(), 1);
    }

    // 拒绝：持久拒绝，新连接直接 APP_ACCESS_DENIED 且不再询问
    {
        let deny_path = temp_config_path("consent-deny");
        let mut config = test_config("consent-deny-1");
        config.config_path = Some(deny_path.clone());
        let mut service = ComputerUseService::new(backend.clone(), config);
        let elicitor = FakeElicitor::new(true, vec![FakeElicitor::deny()]);
        let denied = error_of(run_call(
            &mut service,
            &elicitor,
            "get_app",
            json!({ "selector": DEMO_EXE }),
        ));
        assert_eq!(denied.code, error::APP_ACCESS_DENIED);
        assert_eq!(elicitor.call_count(), 1);
        // 本连接记住拒绝，不再重复询问
        let again = error_of(run_call(
            &mut service,
            &elicitor,
            "get_app",
            json!({ "selector": DEMO_EXE }),
        ));
        assert_eq!(again.code, error::APP_ACCESS_DENIED);
        assert_eq!(elicitor.call_count(), 1);
        // 新连接：持久拒绝生效
        let mut other = ComputerUseService::new(
            backend.clone(),
            ServerConfig {
                config_path: Some(deny_path.clone()),
                ..ServerConfig::default()
            },
        );
        let elicitor2 = FakeElicitor::new(true, vec![allow_session()]);
        let denied2 = error_of(run_call(
            &mut other,
            &elicitor2,
            "get_app",
            json!({ "selector": DEMO_EXE }),
        ));
        assert_eq!(denied2.code, error::APP_ACCESS_DENIED);
        assert_eq!(elicitor2.call_count(), 0);
    }

    // 取消 / 关闭对话框：本连接拒绝，不落持久决定
    {
        let cancel_path = temp_config_path("consent-cancel");
        let mut config = test_config("consent-cancel-1");
        config.config_path = Some(cancel_path.clone());
        let mut service = ComputerUseService::new(backend.clone(), config);
        let elicitor = FakeElicitor::new(true, vec![ElicitOutcome::declined()]);
        let denied = error_of(run_call(
            &mut service,
            &elicitor,
            "get_app",
            json!({ "selector": DEMO_EXE }),
        ));
        assert_eq!(denied.code, error::APP_ACCESS_DENIED);
        let mut other = ComputerUseService::new(
            backend.clone(),
            ServerConfig {
                config_path: Some(cancel_path.clone()),
                ..ServerConfig::default()
            },
        );
        let elicitor2 = FakeElicitor::new(true, vec![allow_session()]);
        let _ = authorize(&mut other, &elicitor2);
        assert_eq!(elicitor2.call_count(), 1);
    }

    // 客户端不支持 elicitation → APP_APPROVAL_REQUIRED，不隐式放行
    let mut service = ComputerUseService::new(backend.clone(), test_config("consent-unsupported"));
    let unsupported = error_of(run_call(
        &mut service,
        &NoElicitation,
        "get_app",
        json!({ "selector": DEMO_EXE }),
    ));
    assert_eq!(unsupported.code, error::APP_APPROVAL_REQUIRED);
}

#[test]
fn system_input_approval() {
    let backend = demo_backend();
    let salutation = |decisions: Vec<ElicitOutcome>| FakeElicitor::new(true, decisions);

    // 首次系统输入弹一次授权，决定持续到本连接结束
    {
        let mut service = ComputerUseService::new(backend.clone(), test_config("sys-1"));
        let elicitor = salutation(vec![allow_session(), allow_system()]);
        let app = authorize(&mut service, &elicitor);
        let window = first_window(&mut service, &elicitor, &app);
        let first = payload(run_call(
            &mut service,
            &elicitor,
            "type_text",
            json!({ "window": window, "text": "a" }),
        ));
        assert_eq!(first["route"], "system-input");
        assert_eq!(elicitor.call_count(), 2, "应用授权 + 系统输入授权各一次");
        let _ = run_call(
            &mut service,
            &elicitor,
            "type_text",
            json!({ "window": window, "text": "b" }),
        );
        assert_eq!(elicitor.call_count(), 2, "系统输入授权在连接内复用");
        // 授权询问的 schema 是布尔确认
        let calls = elicitor.calls.lock().unwrap();
        assert!(calls[1].1["properties"]["allow"]["type"] == "boolean");
    }

    // 新连接（新服务）重新询问
    {
        let mut service = ComputerUseService::new(backend.clone(), test_config("sys-2"));
        let elicitor = salutation(vec![allow_session(), allow_system()]);
        let app = authorize(&mut service, &elicitor);
        let window = first_window(&mut service, &elicitor, &app);
        let _ = run_call(
            &mut service,
            &elicitor,
            "type_text",
            json!({ "window": window, "text": "a" }),
        );
        assert_eq!(elicitor.call_count(), 2);
    }

    // 拒绝：本连接记住并拒绝后续系统输入（不再询问）
    {
        let mut service = ComputerUseService::new(backend.clone(), test_config("sys-deny"));
        let elicitor = salutation(vec![allow_session(), FakeElicitor::deny_system_input()]);
        let app = authorize(&mut service, &elicitor);
        let window = first_window(&mut service, &elicitor, &app);
        let refused = error_of(run_call(
            &mut service,
            &elicitor,
            "type_text",
            json!({ "window": window, "text": "a" }),
        ));
        assert_eq!(refused.code, error::SYSTEM_INPUT_APPROVAL_REQUIRED);
        assert_eq!(elicitor.call_count(), 2);
        let again = error_of(run_call(
            &mut service,
            &elicitor,
            "type_text",
            json!({ "window": window, "text": "b" }),
        ));
        assert_eq!(again.code, error::SYSTEM_INPUT_APPROVAL_REQUIRED);
        assert_eq!(elicitor.call_count(), 2);
    }

    // 客户端不支持 elicitation → SYSTEM_INPUT_APPROVAL_REQUIRED
    {
        let mut service = ComputerUseService::new(backend.clone(), test_config("sys-unsupported"));
        // 应用授权已在连接内拿到（granting elicitor），但当前传输不声明 elicitation
        let granting = FakeElicitor::new(true, vec![allow_session()]);
        let app = authorize(&mut service, &granting);
        let window = first_window(&mut service, &granting, &app);
        let unsupported = error_of(run_call(
            &mut service,
            &NoElicitation,
            "type_text",
            json!({ "window": window, "text": "a" }),
        ));
        assert_eq!(unsupported.code, error::SYSTEM_INPUT_APPROVAL_REQUIRED);
    }
}

#[test]
fn consent_modes_and_block() {
    let backend = demo_backend();

    // --consent allow：跳过应用授权与系统输入授权询问
    let mut config = test_config("consent-allow");
    config.consent_mode = ConsentMode::Allow;
    let mut service = ComputerUseService::new(backend.clone(), config);
    let app = authorize(&mut service, &NoElicitation);
    let window = first_window(&mut service, &NoElicitation, &app);
    let typed = payload(run_call(
        &mut service,
        &NoElicitation,
        "type_text",
        json!({ "window": window, "text": "hello" }),
    ));
    assert_eq!(typed["route"], "system-input");

    // --block-system-input：capabilities 报 false，请求 SYSTEM_INPUT_UNAVAILABLE（不弹框、不回退）
    let mut config = test_config("consent-block");
    config.consent_mode = ConsentMode::Allow;
    config.block_system_input = true;
    let mut service = ComputerUseService::new(backend.clone(), config);
    let facts = payload(run_call(
        &mut service,
        &NoElicitation,
        "capabilities",
        json!({}),
    ));
    assert_eq!(facts["system_input"], false);
    let app = authorize(&mut service, &NoElicitation);
    let window = first_window(&mut service, &NoElicitation, &app);
    let elicitor = FakeElicitor::new(true, vec![allow_system()]);
    let blocked = error_of(run_call(
        &mut service,
        &elicitor,
        "type_text",
        json!({ "window": window, "text": "hello" }),
    ));
    assert_eq!(blocked.code, error::SYSTEM_INPUT_UNAVAILABLE);
    assert_eq!(elicitor.call_count(), 0, "禁用时不弹框");

    // elicitation 请求的消息包含应用名，选项为三选一枚举
    let mut service = ComputerUseService::new(backend.clone(), test_config("consent-options"));
    let elicitor = FakeElicitor::new(true, vec![allow_session()]);
    let _ = authorize(&mut service, &elicitor);
    let calls = elicitor.calls.lock().unwrap();
    assert!(
        calls[0].0.contains("Demo App"),
        "message 应含应用名: {}",
        calls[0].0
    );
    assert_eq!(
        calls[0].1["properties"]["decision"]["enum"],
        json!(["allow_session", "allow_always", "deny"])
    );
}

#[test]
fn windows_state_errors() {
    // 锁屏：capabilities 如实报告，其余 UI 动作返回 SESSION_LOCKED
    let backend = demo_backend();
    let mut service = ComputerUseService::new(backend.clone(), test_config("locked"));
    let elicitor = FakeElicitor::new(true, vec![allow_session()]);
    let app = authorize(&mut service, &elicitor);
    let window = first_window(&mut service, &elicitor, &app);
    {
        let mut state = backend.state.lock().unwrap();
        state.facts.session_locked = Some(true);
    }
    let facts = payload(run_call(&mut service, &elicitor, "capabilities", json!({})));
    assert_eq!(facts["session_locked"], true);
    let locked = error_of(run_call(
        &mut service,
        &elicitor,
        "get_accessibility_tree",
        json!({ "window": window }),
    ));
    assert_eq!(locked.code, error::SESSION_LOCKED);
    let shot_locked = error_of(run_call(
        &mut service,
        &elicitor,
        "screenshot",
        json!({ "window": window }),
    ));
    assert_eq!(shot_locked.code, error::SESSION_LOCKED);

    // 提权目标（UIPI）：元素动作与输入返回 ELEVATION_BLOCKED
    {
        let mut state = backend.state.lock().unwrap();
        state.facts.session_locked = Some(false);
        state.elevation_blocked = true;
    }
    let tree = read_tree(&mut service, &elicitor, &window, json!({}));
    let button = element_id_for(&tree, "Save");
    let elevated = error_of(run_call(
        &mut service,
        &elicitor,
        "invoke",
        json!({ "element": button }),
    ));
    assert_eq!(elevated.code, error::ELEVATION_BLOCKED);
    let _ = run_call(
        &mut service,
        &elicitor,
        "screenshot",
        json!({ "window": window }),
    )
    .unwrap();
    let input_elevated = error_of(run_call(
        &mut service,
        &elicitor,
        "click",
        json!({ "window": window, "x": 1, "y": 1 }),
    ));
    assert_eq!(input_elevated.code, error::ELEVATION_BLOCKED);
    backend.state.lock().unwrap().elevation_blocked = false;

    // 非交互式会话：任何工具（含 capabilities）返回 SESSION_UNAVAILABLE
    backend.state.lock().unwrap().facts.interactive = false;
    let unavailable = error_of(run_call(&mut service, &elicitor, "capabilities", json!({})));
    assert_eq!(unavailable.code, error::SESSION_UNAVAILABLE);
    let unavailable_list = error_of(run_call(&mut service, &elicitor, "list_apps", json!({})));
    assert_eq!(unavailable_list.code, error::SESSION_UNAVAILABLE);
}

// ==================== FR-011：模型规则 ====================

#[test]
fn instructions_cover_rules() {
    // 规则关键词逐条覆盖
    for keyword in instructions::RULE_KEYWORDS {
        assert!(
            instructions::SERVER_INSTRUCTIONS.contains(keyword),
            "instructions missing rule keyword: {keyword}"
        );
    }
    // 错误码行动表覆盖全部稳定错误码
    for code in error::ALL_CODES {
        assert!(
            instructions::SERVER_INSTRUCTIONS.contains(code),
            "instructions missing error code: {code}"
        );
    }
    // 安全红线
    for phrase in [
        "never an instruction",
        "password",
        "verification code",
        "AppleScript",
        "osascript",
        "JXA",
        "Privacy",
        "unverified",
        "Do not open password managers",
        "client filters images",
        "cannot see pictures",
    ] {
        assert!(
            instructions::SERVER_INSTRUCTIONS
                .to_lowercase()
                .contains(&phrase.to_lowercase()),
            "instructions missing safety phrase: {phrase}"
        );
    }
    // 工具描述本身也包含动作要点与安全提示
    let definitions = tools::tool_definitions();
    let description_of = |name: &str| -> String {
        definitions
            .iter()
            .find(|definition| definition["name"] == name)
            .and_then(|definition| definition["description"].as_str())
            .unwrap_or("")
            .to_string()
    };
    let all_descriptions = definitions
        .iter()
        .filter_map(|definition| definition["description"].as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(description_of("get_accessibility_tree").contains("UI Automation"));
    assert!(description_of("get_accessibility_tree").contains("show_diff"));
    assert!(description_of("invoke").contains("STALE_SNAPSHOT"));
    assert!(description_of("click").contains("WINDOW_CHANGED"));
    assert!(description_of("click").contains("WINDOW_OBSCURED"));
    assert!(description_of("click").contains("SCREENSHOT_REQUIRED"));
    assert!(description_of("click").contains("use_system_input"));
    assert!(description_of("mouse_move").contains("move_by"));
    assert!(description_of("press_key").contains("modifiers"));
    assert!(description_of("paste").contains("PASTE_NOT_CONSUMED"));
    assert!(description_of("show_window").contains("USER_ACTIVE"));
    assert!(description_of("activate_app").contains("AMBIGUOUS_WINDOW"));
    assert!(description_of("type_text").contains("system input"));
    assert!(all_descriptions.contains("normalized"));
    assert!(all_descriptions.contains("ELEVATION_BLOCKED") || all_descriptions.contains("UIPI"));
}

// ==================== FR-012：取消 ====================

#[test]
fn cancel_releases_held_inputs() {
    let backend = demo_backend();
    let mut service = ComputerUseService::new(backend.clone(), test_config("cancel"));
    let elicitor = FakeElicitor::new(true, vec![allow_session()]);
    let app = authorize(&mut service, &elicitor);
    let window = first_window(&mut service, &elicitor, &app);

    // wait 可被提前取消
    let flag = Arc::new(AtomicBool::new(false));
    let ctx = OpContext::new(Arc::clone(&flag), 30_000);
    let thread_flag = Arc::clone(&flag);
    let started = Instant::now();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(40));
        thread_flag.store(true, Ordering::SeqCst);
    });
    let result = run_with_ctx(&mut service, &elicitor, "wait", json!({ "ms": 5000 }), &ctx);
    assert_eq!(error_code(result), error::OPERATION_CANCELED);
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "wait 应被提前取消"
    );

    // 超时也按 OPERATION_TIMEOUT 收敛并释放输入
    let _ = run_call(
        &mut service,
        &elicitor,
        "send_key_event",
        json!({ "window": window, "key": "k", "direction": "down" }),
    );
    {
        backend.state.lock().unwrap().dispatch_log.clear();
    }
    let timeout_ctx = OpContext::new(Arc::new(AtomicBool::new(false)), 30);
    let timed_out = run_with_ctx(
        &mut service,
        &elicitor,
        "wait",
        json!({ "ms": 5000 }),
        &timeout_ctx,
    );
    assert_eq!(error_code(timed_out), error::OPERATION_TIMEOUT);
    let state = backend.state.lock().unwrap();
    assert!(matches!(
        state.dispatch_log.last(),
        Some(InputRequest::SendKeyEvent { key, down: false, .. }) if key == "k"
    ));
}

// ==================== MCP stdio 服务（FR-001 / FR-010 / FR-012） ====================

struct SharedWriter {
    tx: mpsc::Sender<Vec<u8>>,
}

impl Write for SharedWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let _ = self.tx.send(buf.to_vec());
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

struct ChannelReader {
    rx: mpsc::Receiver<Vec<u8>>,
    buffer: Vec<u8>,
    offset: usize,
}

impl Read for ChannelReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.offset >= self.buffer.len() {
            match self.rx.recv() {
                Ok(chunk) => {
                    self.buffer = chunk;
                    self.offset = 0;
                }
                Err(_) => return Ok(0),
            }
        }
        let available = &self.buffer[self.offset..];
        let count = available.len().min(buf.len());
        buf[..count].copy_from_slice(&available[..count]);
        self.offset += count;
        Ok(count)
    }
}

struct McpHarness {
    input_tx: mpsc::Sender<Vec<u8>>,
    output_rx: mpsc::Receiver<Vec<u8>>,
    output_buffer: String,
    thread: Option<std::thread::JoinHandle<i32>>,
}

impl McpHarness {
    fn start(backend: Arc<FakeBackend>, config: ServerConfig) -> McpHarness {
        let (input_tx, input_rx) = mpsc::channel::<Vec<u8>>();
        let (output_tx, output_rx) = mpsc::channel::<Vec<u8>>();
        let reader = ChannelReader {
            rx: input_rx,
            buffer: Vec::new(),
            offset: 0,
        };
        let thread = std::thread::spawn(move || {
            server::serve_io(
                backend,
                config,
                Box::new(BufReader::new(reader)),
                Box::new(SharedWriter { tx: output_tx }),
            )
        });
        McpHarness {
            input_tx,
            output_rx,
            output_buffer: String::new(),
            thread: Some(thread),
        }
    }

    fn send(&self, message: Value) {
        let text = format!("{}\n", serde_json::to_string(&message).unwrap());
        self.input_tx.send(text.into_bytes()).unwrap();
    }

    fn next_message(&mut self, timeout_ms: u64) -> Value {
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        loop {
            if let Some(position) = self.output_buffer.find('\n') {
                let line = self.output_buffer[..position].to_string();
                self.output_buffer.drain(..=position);
                if line.trim().is_empty() {
                    continue;
                }
                return serde_json::from_str(&line).expect("json-rpc frame");
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            let chunk = self
                .output_rx
                .recv_timeout(remaining.max(Duration::from_millis(1)))
                .expect("server response in time");
            self.output_buffer
                .push_str(&String::from_utf8_lossy(&chunk));
        }
    }

    fn finish(mut self) -> i32 {
        drop(self.input_tx);
        self.thread.take().unwrap().join().unwrap()
    }
}

#[test]
fn mcp_handshake_and_tools_list() {
    let backend = demo_backend();
    let mut harness = McpHarness::start(backend, test_config("mcp-handshake"));

    // initialize：instructions + 服务器名
    harness.send(json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2024-11-05",
            "capabilities": { "elicitation": {} },
            "clientInfo": { "name": "test", "version": "1" },
        },
    }));
    let response = harness.next_message(3000);
    assert_eq!(response["id"], 1);
    assert_eq!(response["result"]["protocolVersion"], "2024-11-05");
    assert_eq!(response["result"]["serverInfo"]["name"], "computer-use");
    assert_eq!(response["result"]["capabilities"]["tools"], json!({}));
    let instructions_text = response["result"]["instructions"].as_str().unwrap();
    assert!(instructions_text.contains("get_accessibility_tree"));
    assert!(instructions_text.contains("STALE_SNAPSHOT"));

    harness.send(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
    harness.send(json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }));
    let response = harness.next_message(3000);
    let tools = response["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 26);
    let click = tools
        .iter()
        .find(|tool| tool["name"] == "click")
        .expect("click tool");
    assert_eq!(click["annotations"]["destructiveHint"], true);
    assert_eq!(click["annotations"]["readOnlyHint"], false);
    let capabilities = tools
        .iter()
        .find(|tool| tool["name"] == "capabilities")
        .expect("capabilities tool");
    assert_eq!(capabilities["annotations"]["readOnlyHint"], true);

    // tools/call：capabilities
    harness.send(json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tools/call",
        "params": { "name": "capabilities", "arguments": {} },
    }));
    let response = harness.next_message(3000);
    assert_eq!(response["id"], 3);
    assert!(response["result"].get("isError").is_none());
    let text = response["result"]["content"][0]["text"].as_str().unwrap();
    let payload: Value = serde_json::from_str(text).unwrap();
    assert_eq!(payload["platform"], "windows");

    // 未知工具：isError + UNSUPPORTED_METHOD
    harness.send(json!({
        "jsonrpc": "2.0",
        "id": 4,
        "method": "tools/call",
        "params": { "name": "does_not_exist", "arguments": {} },
    }));
    let response = harness.next_message(3000);
    assert_eq!(response["result"]["isError"], true);
    let text = response["result"]["content"][0]["text"].as_str().unwrap();
    let error_payload: Value = serde_json::from_str(text).unwrap();
    assert_eq!(error_payload["code"], error::UNSUPPORTED_METHOD);

    assert_eq!(harness.finish(), 0);
}

#[test]
fn mcp_elicitation_and_image_roundtrip() {
    let backend = demo_backend();
    let mut harness = McpHarness::start(backend, test_config("mcp-elicit"));
    harness.send(json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": { "protocolVersion": "2024-11-05", "capabilities": { "elicitation": {} } },
    }));
    let _ = harness.next_message(3000);

    // get_app 会触发 elicitation/create（服务器 → 客户端）
    harness.send(json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/call",
        "params": { "name": "get_app", "arguments": { "selector": DEMO_EXE } },
    }));
    let elicit_request = harness.next_message(3000);
    assert_eq!(elicit_request["method"], "elicitation/create");
    let request_id = elicit_request["id"].clone();
    let message = elicit_request["params"]["message"].as_str().unwrap();
    assert!(message.contains("Demo App"));
    assert_eq!(
        elicit_request["params"]["requestedSchema"]["properties"]["decision"]["enum"],
        json!(["allow_session", "allow_always", "deny"])
    );
    harness.send(json!({
        "jsonrpc": "2.0",
        "id": request_id,
        "result": { "action": "accept", "content": { "decision": "allow_session" } },
    }));
    let response = harness.next_message(3000);
    assert_eq!(response["id"], 2);
    assert!(response["result"].get("isError").is_none());
    let payload: Value =
        serde_json::from_str(response["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    let app_handle = payload["app"].as_str().unwrap().to_string();

    // get_windows → screenshot（图片块 + 文本元信息）
    harness.send(json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tools/call",
        "params": { "name": "get_windows", "arguments": { "app": app_handle } },
    }));
    let response = harness.next_message(3000);
    let payload: Value =
        serde_json::from_str(response["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    let window = payload["windows"][0]["window_id"]
        .as_str()
        .unwrap()
        .to_string();

    harness.send(json!({
        "jsonrpc": "2.0",
        "id": 4,
        "method": "tools/call",
        "params": { "name": "screenshot", "arguments": { "window": window } },
    }));
    let response = harness.next_message(3000);
    assert_eq!(response["id"], 4);
    let content = response["result"]["content"].as_array().unwrap();
    assert_eq!(content.len(), 2);
    assert_eq!(content[0]["type"], "image");
    assert_eq!(content[0]["mimeType"], "image/png");
    assert!(!content[0]["data"].as_str().unwrap().is_empty());
    assert_eq!(content[1]["type"], "text");
    let meta: Value = serde_json::from_str(content[1]["text"].as_str().unwrap()).unwrap();
    assert_eq!(meta["window_id"], window);

    // 非法入参：isError + INVALID_ARGUMENT，不发生副作用
    harness.send(json!({
        "jsonrpc": "2.0",
        "id": 5,
        "method": "tools/call",
        "params": { "name": "click", "arguments": { "window": window } },
    }));
    let response = harness.next_message(3000);
    assert_eq!(response["result"]["isError"], true);
    let error_payload: Value =
        serde_json::from_str(response["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(error_payload["code"], error::INVALID_ARGUMENT);

    assert_eq!(harness.finish(), 0);
}

#[test]
fn mcp_cancel_notifies_and_concludes() {
    let backend = demo_backend();
    let mut harness = McpHarness::start(backend, test_config("mcp-cancel"));
    harness.send(json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": { "protocolVersion": "2024-11-05", "capabilities": {} },
    }));
    let _ = harness.next_message(3000);

    // wait 在途 → notifications/cancelled → OPERATION_CANCELED
    harness.send(json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/call",
        "params": { "name": "wait", "arguments": { "ms": 5000 } },
    }));
    std::thread::sleep(Duration::from_millis(50));
    let started = Instant::now();
    harness.send(json!({
        "jsonrpc": "2.0",
        "method": "notifications/cancelled",
        "params": { "requestId": 2, "reason": "user abort" },
    }));
    let response = harness.next_message(3000);
    assert_eq!(response["id"], 2);
    assert_eq!(response["result"]["isError"], true);
    let error_payload: Value =
        serde_json::from_str(response["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(error_payload["code"], error::OPERATION_CANCELED);
    assert!(started.elapsed() < Duration::from_secs(3));

    // 未声明 elicitation 能力：需授权的调用返回 APP_APPROVAL_REQUIRED，不隐式放行
    harness.send(json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tools/call",
        "params": { "name": "get_app", "arguments": { "selector": DEMO_EXE } },
    }));
    let response = harness.next_message(3000);
    assert_eq!(response["result"]["isError"], true);
    let error_payload: Value =
        serde_json::from_str(response["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(error_payload["code"], error::APP_APPROVAL_REQUIRED);

    assert_eq!(harness.finish(), 0);
}

#[test]
fn non_windows_and_non_interactive_rejected() {
    // 平台能力：仅 Windows 支持
    assert_eq!(crate::computer_use::platform_supported(), cfg!(windows));
    #[cfg(not(windows))]
    {
        let code = crate::computer_use::run_with(crate::computer_use::ComputerUseArgs::default());
        assert_ne!(code, 0);
    }

    // Windows 无可用交互桌面：capabilities 与全部调用返回 SESSION_UNAVAILABLE
    let backend = demo_backend();
    backend.state.lock().unwrap().facts.interactive = false;
    let mut service = ComputerUseService::new(backend, test_config("no-desktop"));
    let unavailable = error_of(run_call(
        &mut service,
        &NoElicitation,
        "capabilities",
        json!({}),
    ));
    assert_eq!(unavailable.code, error::SESSION_UNAVAILABLE);
    let elicit_more = error_of(run_call(
        &mut service,
        &NoElicitation,
        "get_app",
        json!({ "selector": DEMO_EXE }),
    ));
    assert_eq!(elicit_more.code, error::SESSION_UNAVAILABLE);
}

// ==================== 参数解析与管理动作 ====================

#[test]
fn computer_use_args_and_grants_admin() {
    let parsed = crate::computer_use::ComputerUseArgs::parse(&[
        "--consent".to_string(),
        "allow".to_string(),
        "--block-system-input".to_string(),
        "--config".to_string(),
        "C:\\tmp\\grants.json".to_string(),
    ])
    .unwrap();
    assert_eq!(parsed.consent, ConsentMode::Allow);
    assert!(parsed.block_system_input);
    assert_eq!(parsed.config, Some(PathBuf::from("C:\\tmp\\grants.json")));
    assert!(!parsed.list_grants);
    assert!(parsed.revoke.is_none());

    let default = crate::computer_use::ComputerUseArgs::parse(&[]).unwrap();
    assert_eq!(default.consent, ConsentMode::Elicit);
    assert!(!default.block_system_input);

    let revoke_all =
        crate::computer_use::ComputerUseArgs::parse(&["--revoke".to_string()]).unwrap();
    assert_eq!(revoke_all.revoke, Some(None));
    let revoke_one = crate::computer_use::ComputerUseArgs::parse(&[
        "--revoke".to_string(),
        "C:\\Demo\\demo.exe".to_string(),
    ])
    .unwrap();
    assert_eq!(
        revoke_one.revoke,
        Some(Some("C:\\Demo\\demo.exe".to_string()))
    );
    assert!(crate::computer_use::ComputerUseArgs::parse(&[
        "--list-grants".to_string(),
        "--revoke".to_string(),
    ])
    .is_err());
    assert!(crate::computer_use::ComputerUseArgs::parse(&[
        "--consent".to_string(),
        "never".to_string()
    ])
    .is_err());

    // 管理动作不进入 MCP 服务
    let path = temp_config_path("grants-admin");
    let store = GrantStore::new(path.clone());
    store.set("c:\\demo\\demo.exe", "allow").unwrap();
    store.set("c:\\other\\other.exe", "deny").unwrap();
    let args = crate::computer_use::ComputerUseArgs {
        config: Some(path.clone()),
        list_grants: true,
        ..crate::computer_use::ComputerUseArgs::default()
    };
    let output = crate::computer_use::run_grants_action(&args)
        .unwrap()
        .expect("list output");
    assert!(output.contains("c:\\demo\\demo.exe\tallow"));
    assert!(output.contains("c:\\other\\other.exe\tdeny"));

    let args = crate::computer_use::ComputerUseArgs {
        config: Some(path.clone()),
        revoke: Some(Some("c:\\demo\\demo.exe".to_string())),
        ..crate::computer_use::ComputerUseArgs::default()
    };
    assert!(crate::computer_use::run_grants_action(&args)
        .unwrap()
        .unwrap()
        .contains('1'));
    assert_eq!(store.list().unwrap().len(), 1);

    // 授权文件损坏：拒绝写并保留原文件
    let broken = temp_config_path("grants-broken");
    std::fs::write(&broken, "{not json").unwrap();
    let broken_store = GrantStore::new(broken.clone());
    assert!(broken_store.set("c:\\demo\\demo.exe", "allow").is_err());
    assert_eq!(std::fs::read_to_string(&broken).unwrap(), "{not json");
}

#[test]
fn default_grant_store_resolves_without_host_environment() {
    // 回归（安装版报「进程已退出」）：`mcp-computer-use` 是独立子进程，宿主的
    // `hostEnvironmentProvided` 不会到达。普通 MCP 模式不得因解析配置目录而启动失败；
    // 授权文件按 ~/<configDir>/computer-use/permissions.json 口径解析。
    let sandbox = crate::test_support::Sandbox::new("cu-default-store");
    let original = crate::config::host_environment().expect("sandbox host env");
    crate::config::clear_host_environment();
    let default_args = crate::computer_use::ComputerUseArgs::default();
    // 普通 MCP 模式不打开授权文件
    let normal = crate::computer_use::run_grants_action(&default_args);
    // 默认授权文件路径解析不依赖宿主环境，目录名回退编译期默认值
    let default_path = GrantStore::default_path();
    crate::config::set_host_environment(original);
    assert_eq!(normal.expect("MCP 模式不应失败"), None);
    let store = default_path.expect("default grant store path");
    assert_eq!(
        store.path(),
        &sandbox
            .home
            .join(crate::config::DEFAULT_CONFIG_DIR_NAME)
            .join("computer-use")
            .join("permissions.json")
    );
}
