//! 工具集、严格 JSON Schema 与入参校验（`specs/072-computer-use/spec.md` FR-002）。
//!
//! 工具名与字段名是模型可见契约：严格对象校验（未知字段、缺失必填、类型 / 范围 /
//! 枚举非法、互斥字段）一律 `INVALID_ARGUMENT`，校验失败不发生任何桌面副作用。

use serde_json::{json, Map, Value};

use super::error::{self, ToolError};

pub const TOOL_CAPABILITIES: &str = "capabilities";
pub const TOOL_LIST_APPS: &str = "list_apps";
pub const TOOL_FIND_APPS: &str = "find_apps";
pub const TOOL_GET_APP: &str = "get_app";
pub const TOOL_GET_WINDOWS: &str = "get_windows";
pub const TOOL_LAUNCH_APP: &str = "launch_app";
pub const TOOL_SHOW_WINDOW: &str = "show_window";
pub const TOOL_ACTIVATE_APP: &str = "activate_app";
pub const TOOL_GET_ACCESSIBILITY_TREE: &str = "get_accessibility_tree";
pub const TOOL_SCREENSHOT: &str = "screenshot";
pub const TOOL_LIST_ACTIONS: &str = "list_actions";
pub const TOOL_GET_ACTION_SCHEMA: &str = "get_action_schema";
pub const TOOL_INVOKE: &str = "invoke";
pub const TOOL_PERFORM_ACTION: &str = "perform_action";
pub const TOOL_SET_VALUE: &str = "set_value";
pub const TOOL_SELECT_TEXT: &str = "select_text";
pub const TOOL_CLICK: &str = "click";
pub const TOOL_MOUSE_MOVE: &str = "mouse_move";
pub const TOOL_TOGGLE_MOUSE: &str = "toggle_mouse";
pub const TOOL_DRAG: &str = "drag";
pub const TOOL_SCROLL: &str = "scroll";
pub const TOOL_TYPE_TEXT: &str = "type_text";
pub const TOOL_PASTE: &str = "paste";
pub const TOOL_PRESS_KEY: &str = "press_key";
pub const TOOL_SEND_KEY_EVENT: &str = "send_key_event";
pub const TOOL_WAIT: &str = "wait";

/// 只读类工具（`readOnlyHint: true`，权限层三档模式都放行）
pub const READ_ONLY_TOOLS: &[&str] = &[
    TOOL_CAPABILITIES,
    TOOL_LIST_APPS,
    TOOL_FIND_APPS,
    TOOL_GET_APP,
    TOOL_GET_WINDOWS,
    TOOL_GET_ACCESSIBILITY_TREE,
    TOOL_LIST_ACTIONS,
    TOOL_GET_ACTION_SCHEMA,
    TOOL_SCREENSHOT,
    TOOL_WAIT,
];

/// 会改变桌面 / 应用状态或抢焦点的工具（`destructiveHint: true`）
pub const DESTRUCTIVE_TOOLS: &[&str] = &[
    TOOL_LAUNCH_APP,
    TOOL_SHOW_WINDOW,
    TOOL_ACTIVATE_APP,
    TOOL_INVOKE,
    TOOL_PERFORM_ACTION,
    TOOL_SET_VALUE,
    TOOL_SELECT_TEXT,
    TOOL_CLICK,
    TOOL_MOUSE_MOVE,
    TOOL_TOGGLE_MOUSE,
    TOOL_DRAG,
    TOOL_SCROLL,
    TOOL_TYPE_TEXT,
    TOOL_PASTE,
    TOOL_PRESS_KEY,
    TOOL_SEND_KEY_EVENT,
];

/// 全部工具名（顺序与 `tools/list` 一致）
pub const TOOL_NAMES: &[&str] = &[
    TOOL_CAPABILITIES,
    TOOL_LIST_APPS,
    TOOL_FIND_APPS,
    TOOL_GET_APP,
    TOOL_GET_WINDOWS,
    TOOL_LAUNCH_APP,
    TOOL_SHOW_WINDOW,
    TOOL_ACTIVATE_APP,
    TOOL_GET_ACCESSIBILITY_TREE,
    TOOL_SCREENSHOT,
    TOOL_LIST_ACTIONS,
    TOOL_GET_ACTION_SCHEMA,
    TOOL_INVOKE,
    TOOL_PERFORM_ACTION,
    TOOL_SET_VALUE,
    TOOL_SELECT_TEXT,
    TOOL_CLICK,
    TOOL_MOUSE_MOVE,
    TOOL_TOGGLE_MOUSE,
    TOOL_DRAG,
    TOOL_SCROLL,
    TOOL_TYPE_TEXT,
    TOOL_PASTE,
    TOOL_PRESS_KEY,
    TOOL_SEND_KEY_EVENT,
    TOOL_WAIT,
];

/// 默认节点上限（Windows 缺省 2000 节点）
pub const DEFAULT_MAX_ELEMENTS: u32 = 2000;
/// 默认深度上限（Windows 缺省 25 层）
pub const DEFAULT_MAX_DEPTH: u32 = 25;
/// `max_elements` 上界
pub const MAX_ELEMENTS_LIMIT: u32 = 5000;
/// `max_depth` 上界
pub const MAX_DEPTH_LIMIT: u32 = 64;
/// `hold_ms` 上限
pub const MAX_HOLD_MS: u64 = 5000;
/// `type_text` 字符数上限
pub const MAX_TYPE_TEXT_CHARS: usize = 2000;
/// `paste` 字节上限（32MB）
pub const MAX_PASTE_BYTES: usize = 32 * 1024 * 1024;
/// `wait` 毫秒范围
pub const MIN_WAIT_MS: u64 = 100;
pub const MAX_WAIT_MS: u64 = 5000;
/// 通知条数上限（增量读取超过即回退完整树）
pub const MAX_DIFF_NOTIFICATIONS: usize = 50;
/// 增量摘要字节上限（超过回退完整树）
pub const MAX_DIFF_SUMMARY_BYTES: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
}

impl MouseButton {
    pub fn as_str(self) -> &'static str {
        match self {
            MouseButton::Left => "left",
            MouseButton::Right => "right",
            MouseButton::Middle => "middle",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Modifier {
    Ctrl,
    Alt,
    Shift,
    Win,
}

impl Modifier {
    pub fn as_str(self) -> &'static str {
        match self {
            Modifier::Ctrl => "ctrl",
            Modifier::Alt => "alt",
            Modifier::Shift => "shift",
            Modifier::Win => "win",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Down,
    Up,
}

impl Direction {
    pub fn as_str(self) -> &'static str {
        match self {
            Direction::Down => "down",
            Direction::Up => "up",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectionType {
    Text,
    CursorBefore,
    CursorAfter,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasteFormat {
    Text,
    Html,
}

impl PasteFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            PasteFormat::Text => "text",
            PasteFormat::Html => "html",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum PointerTarget {
    Element(String),
    Point { x: f64, y: f64 },
}

#[derive(Clone, Debug, PartialEq)]
pub enum MoveTarget {
    Element(String),
    Point { x: f64, y: f64 },
    MoveBy { dx: i32, dy: i32 },
}

#[derive(Clone, Debug, PartialEq)]
pub struct TreeOptions {
    pub include_menus: bool,
    pub details: bool,
    pub show_diff: bool,
    pub max_elements: u32,
    pub max_depth: u32,
}

impl Default for TreeOptions {
    fn default() -> TreeOptions {
        TreeOptions {
            include_menus: false,
            details: false,
            show_diff: false,
            max_elements: DEFAULT_MAX_ELEMENTS,
            max_depth: DEFAULT_MAX_DEPTH,
        }
    }
}

/// 校验通过的调用（typed；执行侧不再重新解释原始 JSON）
#[derive(Clone, Debug, PartialEq)]
pub enum ToolCall {
    Capabilities,
    ListApps,
    FindApps {
        query: Option<String>,
    },
    GetApp {
        selector: String,
    },
    GetWindows {
        app: String,
    },
    LaunchApp {
        app: String,
    },
    ShowWindow {
        window: String,
    },
    ActivateApp {
        app: String,
    },
    GetAccessibilityTree {
        window: String,
        options: TreeOptions,
    },
    Screenshot {
        window: String,
    },
    ListActions {
        element: String,
    },
    GetActionSchema {
        action: String,
    },
    Invoke {
        element: String,
    },
    PerformAction {
        element: String,
        action: String,
        argument: Option<Value>,
    },
    SetValue {
        element: String,
        value: Value,
    },
    SelectText {
        element: String,
        text: String,
        prefix: Option<String>,
        suffix: Option<String>,
        selection_type: SelectionType,
    },
    Click {
        window: String,
        target: PointerTarget,
        mouse_button: MouseButton,
        click_count: u32,
        modifiers: Vec<Modifier>,
        hold_ms: u64,
        normalized: bool,
        use_system_input: bool,
    },
    MouseMove {
        window: String,
        target: MoveTarget,
        normalized: bool,
        use_system_input: bool,
    },
    ToggleMouse {
        window: String,
        mouse_button: MouseButton,
        direction: Direction,
        use_system_input: bool,
    },
    Drag {
        window: String,
        from: (f64, f64),
        to: (f64, f64),
        mouse_button: MouseButton,
        modifiers: Vec<Modifier>,
        normalized: bool,
        use_system_input: bool,
    },
    Scroll {
        window: String,
        x: f64,
        y: f64,
        delta_lines_x: i64,
        delta_lines_y: i64,
        normalized: bool,
    },
    TypeText {
        window: String,
        text: String,
    },
    Paste {
        window: String,
        text: String,
        format: PasteFormat,
    },
    PressKey {
        window: String,
        key: String,
        modifiers: Vec<Modifier>,
        use_system_input: bool,
    },
    SendKeyEvent {
        window: String,
        key: String,
        direction: Direction,
        use_system_input: bool,
    },
    Wait {
        ms: u64,
    },
}

impl ToolCall {
    /// 工具名（`tools/list` 与卡片摘要用）
    pub fn tool_name(&self) -> &'static str {
        match self {
            ToolCall::Capabilities => TOOL_CAPABILITIES,
            ToolCall::ListApps => TOOL_LIST_APPS,
            ToolCall::FindApps { .. } => TOOL_FIND_APPS,
            ToolCall::GetApp { .. } => TOOL_GET_APP,
            ToolCall::GetWindows { .. } => TOOL_GET_WINDOWS,
            ToolCall::LaunchApp { .. } => TOOL_LAUNCH_APP,
            ToolCall::ShowWindow { .. } => TOOL_SHOW_WINDOW,
            ToolCall::ActivateApp { .. } => TOOL_ACTIVATE_APP,
            ToolCall::GetAccessibilityTree { .. } => TOOL_GET_ACCESSIBILITY_TREE,
            ToolCall::Screenshot { .. } => TOOL_SCREENSHOT,
            ToolCall::ListActions { .. } => TOOL_LIST_ACTIONS,
            ToolCall::GetActionSchema { .. } => TOOL_GET_ACTION_SCHEMA,
            ToolCall::Invoke { .. } => TOOL_INVOKE,
            ToolCall::PerformAction { .. } => TOOL_PERFORM_ACTION,
            ToolCall::SetValue { .. } => TOOL_SET_VALUE,
            ToolCall::SelectText { .. } => TOOL_SELECT_TEXT,
            ToolCall::Click { .. } => TOOL_CLICK,
            ToolCall::MouseMove { .. } => TOOL_MOUSE_MOVE,
            ToolCall::ToggleMouse { .. } => TOOL_TOGGLE_MOUSE,
            ToolCall::Drag { .. } => TOOL_DRAG,
            ToolCall::Scroll { .. } => TOOL_SCROLL,
            ToolCall::TypeText { .. } => TOOL_TYPE_TEXT,
            ToolCall::Paste { .. } => TOOL_PASTE,
            ToolCall::PressKey { .. } => TOOL_PRESS_KEY,
            ToolCall::SendKeyEvent { .. } => TOOL_SEND_KEY_EVENT,
            ToolCall::Wait { .. } => TOOL_WAIT,
        }
    }
}

/// 单个工具的静态描述（`tools/list` 的 `description` / `inputSchema` / 注解）
pub struct ToolSpec {
    pub name: &'static str,
    pub description: &'static str,
    pub input_schema: Value,
    pub read_only: bool,
}

fn object_schema(properties: Value, required: &[&str]) -> Value {
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": false,
    })
}

fn string_prop(description: &str) -> Value {
    json!({ "type": "string", "description": description })
}

fn bool_prop(description: &str) -> Value {
    json!({ "type": "boolean", "description": description })
}

fn int_prop(description: &str, minimum: i64, maximum: i64) -> Value {
    json!({ "type": "integer", "minimum": minimum, "maximum": maximum, "description": description })
}

fn number_prop(description: &str, minimum: i64) -> Value {
    json!({ "type": "number", "minimum": minimum, "description": description })
}

fn modifiers_schema(allow_win: bool) -> Value {
    let values = if allow_win {
        json!(["ctrl", "alt", "shift", "win"])
    } else {
        json!(["ctrl", "alt", "shift"])
    };
    json!({
        "type": "array",
        "items": { "type": "string", "enum": values },
        "description": "Modifier keys held with the action (default [])",
    })
}

fn point_schema(description: &str) -> Value {
    json!({
        "type": "object",
        "description": description,
        "properties": {
            "x": number_prop("Window-local pixels (or 0-999 per-mille when normalized)", 0),
            "y": number_prop("Window-local pixels (or 0-999 per-mille when normalized)", 0),
        },
        "required": ["x", "y"],
        "additionalProperties": false,
    })
}

const DESCRIPTION_CAPABILITIES: &str = "Read runtime capabilities of this Windows session without prompting for any permission: platform, app_level_accessibility (false on Windows), keyboard_scopes ([\"window\"]), system_input, session_locked, screen_capture_available, elevated, methods, coordinate_space (\"screenshot-pixels\"), browser (false). Call this first.";
const DESCRIPTION_LIST_APPS: &str = "List running apps aggregated from visible top-level windows of the interactive desktop (id, identity, display_name, is_running). Discovery only: never starts apps, reads content or asks for app authorization.";
const DESCRIPTION_FIND_APPS: &str = "Discover installable apps from the Windows app catalog (StartApps / AppsFolder), complemented by running windows. Empty string or null lists all results; a non-empty query matches display name / id / executable path case-insensitively. Too many matches returns AMBIGUOUS_APP instead of truncation. Discovery never starts apps or triggers app authorization. Note: on Windows the catalog is approximated by Start Menu shortcuts plus running executables.";
const DESCRIPTION_GET_APP: &str = "Select an app by id (from list_apps / find_apps) or absolute .exe path. The first selection requires app authorization via MCP elicitation (or --consent allow); returns an opaque app handle. If the app is not running it may be started in the background through Explorer after authorization. Does not read content or activate the app.";
const DESCRIPTION_GET_WINDOWS: &str = "List current windows of an authorized app handle: window_id, app_name, title, bounds {x,y,width,height}, is_on_screen, on_current_space. Closed or foreign windows are rejected on use.";
const DESCRIPTION_LAUNCH_APP: &str = "Request a new instance of an authorized app (level 1-3 side effect; the app may only activate an existing singleton). Reports dispatched, restored window_id when available and foreground_changed (null when unsamplable). Prefer focusing an existing window first.";
const DESCRIPTION_SHOW_WINDOW: &str = "Restore / show a minimized window without stealing focus (disturbance level 3). Waits for a user input gap first (USER_ACTIVE / INPUT_GAP_TIMEOUT / DESKTOP_QUEUE_TIMEOUT before any side effect). Reports dispatched, window_id and foreground_changed.";
const DESCRIPTION_ACTIVATE_APP: &str = "Bring the app's default window to the foreground (disturbance level 2; steals focus, tell the user first). Waits for an input gap (1000ms quiet / up to 4000ms by default). Returns WINDOW_NOT_FOUND when there is no default window and AMBIGUOUS_WINDOW when it is not unique.";
const DESCRIPTION_GET_ACCESSIBILITY_TREE: &str = "Read the UI Automation accessibility tree of a window (preferred observation; works in the background). Returns a text tree with opaque element IDs valid only for the latest successful read of the owning app. Options: include_menus, details (identifier, native bounds, full action names), show_diff (incremental changes from UIA notifications when comparable; otherwise falls back to a full tree with diff_fallback), max_elements (1-5000, default 2000), max_depth (1-64, default 25). Unreadable branches are placeholder lines without element IDs and set has_unreadable_elements; reaching a limit sets truncated. Only window scope is supported on Windows (app_level_accessibility is false).";
const DESCRIPTION_SCREENSHOT: &str = "Capture only the given window (invisible resize borders cropped; no desktop or other windows). Returns an image content block (image/png, max 1280 px on the longest edge, never upscaled; byte limit shared with Read) plus a text block with window_id and pixel width/height. Screenshots do not replace the accessibility snapshot. If the client filters images, do not use this tool. screen_capture_available=false or a locked session returns an error.";
const DESCRIPTION_LIST_ACTIONS: &str = "List the UI Automation action names declared by an element from the latest successful tree snapshot (can be an empty array).";
const DESCRIPTION_GET_ACTION_SCHEMA: &str = "Return the JSON Schema of the argument for an action name (property-set actions included). Needs no element or snapshot; the schema does not prove an element supports the action.";
const DESCRIPTION_INVOKE: &str = "Invoke the default UI Automation action of an element (no focus request, no pointer movement). Returns dispatched: false when the element has no default action (not an error). Uses the latest snapshot only; stale element IDs return STALE_SNAPSHOT and never fall back to pointer or keyboard input.";
const DESCRIPTION_PERFORM_ACTION: &str = "Perform a named UI Automation action on an element (from list_actions) with an argument matching get_action_schema. Omit argument or pass null for actions without arguments. Element actions dispatch only (dispatched evidence); re-read the content to confirm the result.";
const DESCRIPTION_SET_VALUE: &str = "Set the observed control value of an element through UI Automation. Supported value types depend on the control; unsupported values return an error. Uses the latest snapshot only.";
const DESCRIPTION_SELECT_TEXT: &str = "Select exactly one literal occurrence of text in a UI Automation text element, disambiguated by prefix / suffix, and verify the selection. selection_type: text (default), cursor_before or cursor_after. Ambiguous, unsupported or changed text is rejected; never falls back to keyboard input.";
const DESCRIPTION_CLICK: &str = "Click in an authorized window. Target is either an element ID from the latest snapshot or window-local x/y pixels. Default coordinates are pixels of the latest screenshot of that window (SCREENSHOT_REQUIRED if none, WINDOW_CHANGED if the window moved/resized, WINDOW_OBSCURED if covered); normalized=true uses 0-999 per-mille from the latest tree or screenshot observation. mouse_button left/right/middle (right/middle only click_count 1), click_count 1-2, modifiers, hold_ms 0-5000 (default 0; released on cancel/timeout). By default input is posted as window messages (no focus change, no pointer movement); use_system_input=true upgrades to system input (approval, foreground and input gap required). Elevated targets (UIPI) return ELEVATION_BLOCKED and a locked desktop returns SESSION_LOCKED.";
const DESCRIPTION_MOUSE_MOVE: &str = "Move the pointer to an element, a window-local coordinate (same coordinate rules as click), or send a signed 32-bit physical pixel move_by delta {dx,dy} (needs no prior observation). Reports the delivery route and whether the system pointer was requested to move. Background window messages never move the system pointer.";
const DESCRIPTION_TOGGLE_MOUSE: &str = "Press or release a mouse button once at the current pointer position (no coordinates). direction down decides the route; up reuses the window and route of the matching down. An explicit down is held input: it is reported on later results and released in reverse order on failure, cancel, disconnect or exit.";
const DESCRIPTION_DRAG: &str = "Drag inside one window from {x,y} to {x,y} (same coordinate rules as click; default 400ms, 20 steps). The mouse button is released on cancel, timeout or gesture failure. Waits for an input gap only when use_system_input is true.";
const DESCRIPTION_SCROLL: &str = "Scroll at x/y of an authorized window by delta_lines_x / delta_lines_y integers in -10..10 with at least one non-zero (positive exposes content above or to the left). Always uses system input on Windows (approval, foreground and input gap required); WINDOW_OBSCURED when covered.";
const DESCRIPTION_TYPE_TEXT: &str = "Type literal text into an authorized window (newlines and tabs included; max 2000 characters). Always uses system input on Windows (approval, foreground and input gap required); cancelling may leave a typed prefix. Good for short text; prefer paste for longer content.";
const DESCRIPTION_PASTE: &str = "Paste text (default format) or HTML through the app's paste command. Saves the clipboard and restores it afterwards (limit 32MB; rejected before replacing the clipboard); does not overwrite if another writer changed the clipboard meanwhile. Failure never falls back to type_text; PASTE_NOT_CONSUMED means observe before retrying. Always uses system input on Windows.";
const DESCRIPTION_PRESS_KEY: &str = "Press and release one full key stroke in an authorized window. Key names are case-insensitive single keys (a-z, 0-9, f1-f24, enter, tab, space, escape, backspace, delete, insert, home, end, pageup, pagedown, arrows, numpad0-9, ...); modifiers are passed separately (ctrl / alt / shift, never a chord). Defaults to window messages; use_system_input=true upgrades to system input.";
const DESCRIPTION_SEND_KEY_EVENT: &str = "Send a single key down or up event. An explicit down is held across calls, reported on every later tool result, and released in dispatch-reverse order on failure, cancel, disconnect or exit. Defaults to window messages; use_system_input=true upgrades to system input.";
const DESCRIPTION_WAIT: &str = "Wait locally on the server for ms milliseconds (100-5000). Cancellable: an abort returns immediately with OPERATION_CANCELED.";

/// 工具清单（MCP `tools/list` 顺序与注解）
pub fn tool_specs() -> Vec<ToolSpec> {
    let window_only = |window_desc: &str| string_prop(window_desc);
    vec![
        ToolSpec {
            name: TOOL_CAPABILITIES,
            description: DESCRIPTION_CAPABILITIES,
            input_schema: object_schema(json!({}), &[]),
            read_only: true,
        },
        ToolSpec {
            name: TOOL_LIST_APPS,
            description: DESCRIPTION_LIST_APPS,
            input_schema: object_schema(json!({}), &[]),
            read_only: true,
        },
        ToolSpec {
            name: TOOL_FIND_APPS,
            description: DESCRIPTION_FIND_APPS,
            input_schema: object_schema(
                json!({
                    "query": {
                        "type": ["string", "null"],
                        "description": "Literal case-insensitive substring over display name / id / executable path, an absolute .exe path, or null / empty string for all results",
                    }
                }),
                &[],
            ),
            read_only: true,
        },
        ToolSpec {
            name: TOOL_GET_APP,
            description: DESCRIPTION_GET_APP,
            input_schema: object_schema(
                json!({ "selector": string_prop("App id from list_apps / find_apps, or an absolute .exe path") }),
                &["selector"],
            ),
            read_only: true,
        },
        ToolSpec {
            name: TOOL_GET_WINDOWS,
            description: DESCRIPTION_GET_WINDOWS,
            input_schema: object_schema(
                json!({ "app": string_prop("Opaque app handle returned by get_app") }),
                &["app"],
            ),
            read_only: true,
        },
        ToolSpec {
            name: TOOL_LAUNCH_APP,
            description: DESCRIPTION_LAUNCH_APP,
            input_schema: object_schema(
                json!({ "app": string_prop("Opaque app handle returned by get_app") }),
                &["app"],
            ),
            read_only: false,
        },
        ToolSpec {
            name: TOOL_SHOW_WINDOW,
            description: DESCRIPTION_SHOW_WINDOW,
            input_schema: object_schema(
                json!({ "window": window_only("Opaque window_id returned by get_windows") }),
                &["window"],
            ),
            read_only: false,
        },
        ToolSpec {
            name: TOOL_ACTIVATE_APP,
            description: DESCRIPTION_ACTIVATE_APP,
            input_schema: object_schema(
                json!({ "app": string_prop("Opaque app handle returned by get_app") }),
                &["app"],
            ),
            read_only: false,
        },
        ToolSpec {
            name: TOOL_GET_ACCESSIBILITY_TREE,
            description: DESCRIPTION_GET_ACCESSIBILITY_TREE,
            input_schema: object_schema(
                json!({
                    "window": string_prop("Opaque window_id returned by get_windows (window scope only; app scope is not supported on Windows)"),
                    "include_menus": bool_prop("Expand menu contents (default false: menu items only)"),
                    "details": bool_prop("Include control identifier, native bounds and full action names"),
                    "show_diff": bool_prop("Return a UIA notification diff relative to the last comparable read when possible"),
                    "max_elements": int_prop("Maximum nodes for this read (1-5000, default 2000)", 1, MAX_ELEMENTS_LIMIT as i64),
                    "max_depth": int_prop("Maximum depth for this read (1-64, default 25)", 1, MAX_DEPTH_LIMIT as i64),
                }),
                &["window"],
            ),
            read_only: true,
        },
        ToolSpec {
            name: TOOL_SCREENSHOT,
            description: DESCRIPTION_SCREENSHOT,
            input_schema: object_schema(
                json!({ "window": string_prop("Opaque window_id returned by get_windows") }),
                &["window"],
            ),
            read_only: true,
        },
        ToolSpec {
            name: TOOL_LIST_ACTIONS,
            description: DESCRIPTION_LIST_ACTIONS,
            input_schema: object_schema(
                json!({ "element": string_prop("Opaque element ID from the latest tree snapshot") }),
                &["element"],
            ),
            read_only: true,
        },
        ToolSpec {
            name: TOOL_GET_ACTION_SCHEMA,
            description: DESCRIPTION_GET_ACTION_SCHEMA,
            input_schema: object_schema(
                json!({ "action": string_prop("Action name returned by list_actions") }),
                &["action"],
            ),
            read_only: true,
        },
        ToolSpec {
            name: TOOL_INVOKE,
            description: DESCRIPTION_INVOKE,
            input_schema: object_schema(
                json!({ "element": string_prop("Opaque element ID from the latest tree snapshot") }),
                &["element"],
            ),
            read_only: false,
        },
        ToolSpec {
            name: TOOL_PERFORM_ACTION,
            description: DESCRIPTION_PERFORM_ACTION,
            input_schema: object_schema(
                json!({
                    "element": string_prop("Opaque element ID from the latest tree snapshot"),
                    "action": string_prop("Action name from list_actions"),
                    "argument": { "description": "Action argument matching get_action_schema (omit or null when the action takes none)" },
                }),
                &["element", "action"],
            ),
            read_only: false,
        },
        ToolSpec {
            name: TOOL_SET_VALUE,
            description: DESCRIPTION_SET_VALUE,
            input_schema: object_schema(
                json!({
                    "element": string_prop("Opaque element ID from the latest tree snapshot"),
                    "value": { "description": "Value to set (string / number / boolean depending on the control)" },
                }),
                &["element", "value"],
            ),
            read_only: false,
        },
        ToolSpec {
            name: TOOL_SELECT_TEXT,
            description: DESCRIPTION_SELECT_TEXT,
            input_schema: object_schema(
                json!({
                    "element": string_prop("Opaque element ID from the latest tree snapshot"),
                    "text": string_prop("Non-empty literal text to select"),
                    "prefix": string_prop("Context immediately before the text to disambiguate"),
                    "suffix": string_prop("Context immediately after the text to disambiguate"),
                    "selection_type": {
                        "type": "string",
                        "enum": ["text", "cursor_before", "cursor_after"],
                        "description": "Select the text (default) or place the caret before / after it",
                    },
                }),
                &["element", "text"],
            ),
            read_only: false,
        },
        ToolSpec {
            name: TOOL_CLICK,
            description: DESCRIPTION_CLICK,
            input_schema: object_schema(
                json!({
                    "window": string_prop("Opaque window_id returned by get_windows"),
                    "element": string_prop("Target element ID from the latest snapshot (exclusive with x/y)"),
                    "x": number_prop("Window-local x (exclusive with element; requires both x and y)", 0),
                    "y": number_prop("Window-local y (exclusive with element; requires both x and y)", 0),
                    "mouse_button": { "type": "string", "enum": ["left", "right", "middle"], "description": "Mouse button (default left)" },
                    "click_count": { "type": "integer", "minimum": 1, "maximum": 2, "description": "1 (default) or 2; right/middle only allow 1" },
                    "modifiers": modifiers_schema(true),
                    "hold_ms": int_prop("Milliseconds to hold the button before release (0-5000, default 0)", 0, MAX_HOLD_MS as i64),
                    "normalized": bool_prop("Interpret x/y as 0-999 per-mille of the window size"),
                    "use_system_input": bool_prop("Upgrade from window messages to system input (default false)"),
                }),
                &["window"],
            ),
            read_only: false,
        },
        ToolSpec {
            name: TOOL_MOUSE_MOVE,
            description: DESCRIPTION_MOUSE_MOVE,
            input_schema: object_schema(
                json!({
                    "window": string_prop("Opaque window_id returned by get_windows"),
                    "element": string_prop("Target element ID from the latest snapshot"),
                    "x": number_prop("Window-local x (requires both x and y)", 0),
                    "y": number_prop("Window-local y (requires both x and y)", 0),
                    "move_by": {
                        "type": "object",
                        "description": "Signed 32-bit physical pixel delta (exclusive with element and x/y; needs no prior observation)",
                        "properties": {
                            "dx": { "type": "integer", "minimum": -2147483648i64, "maximum": 2147483647i64 },
                            "dy": { "type": "integer", "minimum": -2147483648i64, "maximum": 2147483647i64 },
                        },
                        "required": ["dx", "dy"],
                        "additionalProperties": false,
                    },
                    "normalized": bool_prop("Interpret x/y as 0-999 per-mille of the window size"),
                    "use_system_input": bool_prop("Upgrade from window messages to system input (default false)"),
                }),
                &["window"],
            ),
            read_only: false,
        },
        ToolSpec {
            name: TOOL_TOGGLE_MOUSE,
            description: DESCRIPTION_TOGGLE_MOUSE,
            input_schema: object_schema(
                json!({
                    "window": string_prop("Opaque window_id returned by get_windows"),
                    "mouse_button": { "type": "string", "enum": ["left", "right", "middle"], "description": "Mouse button" },
                    "direction": { "type": "string", "enum": ["down", "up"], "description": "Press or release" },
                    "use_system_input": bool_prop("Route for a down event; up reuses the matching down's route"),
                }),
                &["window", "mouse_button", "direction"],
            ),
            read_only: false,
        },
        ToolSpec {
            name: TOOL_DRAG,
            description: DESCRIPTION_DRAG,
            input_schema: object_schema(
                json!({
                    "window": string_prop("Opaque window_id returned by get_windows"),
                    "from": point_schema("Start point inside the window"),
                    "to": point_schema("End point inside the window"),
                    "mouse_button": { "type": "string", "enum": ["left", "right", "middle"], "description": "Mouse button (default left)" },
                    "modifiers": modifiers_schema(true),
                    "normalized": bool_prop("Interpret coordinates as 0-999 per-mille of the window size"),
                    "use_system_input": bool_prop("Upgrade from window messages to system input (default false)"),
                }),
                &["window", "from", "to"],
            ),
            read_only: false,
        },
        ToolSpec {
            name: TOOL_SCROLL,
            description: DESCRIPTION_SCROLL,
            input_schema: object_schema(
                json!({
                    "window": string_prop("Opaque window_id returned by get_windows"),
                    "x": number_prop("Window-local x of the scroll position", 0),
                    "y": number_prop("Window-local y of the scroll position", 0),
                    "delta_lines_x": int_prop("Horizontal lines in -10..10", -10, 10),
                    "delta_lines_y": int_prop("Vertical lines in -10..10; positive exposes content above", -10, 10),
                    "normalized": bool_prop("Interpret x/y as 0-999 per-mille of the window size"),
                }),
                &["window", "x", "y", "delta_lines_x", "delta_lines_y"],
            ),
            read_only: false,
        },
        ToolSpec {
            name: TOOL_TYPE_TEXT,
            description: DESCRIPTION_TYPE_TEXT,
            input_schema: object_schema(
                json!({
                    "window": string_prop("Opaque window_id returned by get_windows"),
                    "text": string_prop("Literal text to type (max 2000 characters, newlines and tabs included)"),
                }),
                &["window", "text"],
            ),
            read_only: false,
        },
        ToolSpec {
            name: TOOL_PASTE,
            description: DESCRIPTION_PASTE,
            input_schema: object_schema(
                json!({
                    "window": string_prop("Opaque window_id returned by get_windows"),
                    "text": string_prop("Clipboard payload (max 32MB)"),
                    "format": { "type": "string", "enum": ["text", "html"], "description": "Clipboard format (default text)" },
                }),
                &["window", "text"],
            ),
            read_only: false,
        },
        ToolSpec {
            name: TOOL_PRESS_KEY,
            description: DESCRIPTION_PRESS_KEY,
            input_schema: object_schema(
                json!({
                    "window": string_prop("Opaque window_id returned by get_windows"),
                    "key": string_prop("Single key name (case-insensitive, never a chord like ctrl+c)"),
                    "modifiers": modifiers_schema(false),
                    "use_system_input": bool_prop("Upgrade from window messages to system input (default false)"),
                }),
                &["window", "key"],
            ),
            read_only: false,
        },
        ToolSpec {
            name: TOOL_SEND_KEY_EVENT,
            description: DESCRIPTION_SEND_KEY_EVENT,
            input_schema: object_schema(
                json!({
                    "window": string_prop("Opaque window_id returned by get_windows"),
                    "key": string_prop("Single key name (case-insensitive)"),
                    "direction": { "type": "string", "enum": ["down", "up"], "description": "Key down or up" },
                    "use_system_input": bool_prop("Route for a down event; up reuses the matching down's route"),
                }),
                &["window", "key", "direction"],
            ),
            read_only: false,
        },
        ToolSpec {
            name: TOOL_WAIT,
            description: DESCRIPTION_WAIT,
            input_schema: object_schema(
                json!({ "ms": int_prop("Wait duration in milliseconds (100-5000)", MIN_WAIT_MS as i64, MAX_WAIT_MS as i64) }),
                &["ms"],
            ),
            read_only: true,
        },
    ]
}

/// MCP `tools/list` 的 `tools` 数组
pub fn tool_definitions() -> Vec<Value> {
    tool_specs()
        .into_iter()
        .map(|spec| {
            json!({
                "name": spec.name,
                "description": spec.description,
                "inputSchema": spec.input_schema,
                "annotations": {
                    "readOnlyHint": spec.read_only,
                    "destructiveHint": !spec.read_only,
                },
            })
        })
        .collect()
}

// ==================== 动作 schema（get_action_schema） ====================

/// 已知 UI Automation 动作 → `argument` 的 JSON Schema；未知动作返回 None。
pub fn action_argument_schema(action: &str) -> Option<Value> {
    let no_arg = json!({
        "type": "object",
        "properties": {},
        "additionalProperties": false,
    });
    match action {
        "invoke"
        | "set_focus"
        | "toggle"
        | "expand"
        | "collapse"
        | "select"
        | "deselect"
        | "add_to_selection"
        | "remove_from_selection" => Some(no_arg),
        "set_value" => Some(json!({
            "type": "object",
            "properties": { "value": { "type": "string" } },
            "required": ["value"],
            "additionalProperties": false,
        })),
        "set_range_value" => Some(json!({
            "type": "object",
            "properties": { "value": { "type": "number" } },
            "required": ["value"],
            "additionalProperties": false,
        })),
        "scroll" => Some(json!({
            "type": "object",
            "properties": {
                "horizontal": { "type": "number", "minimum": -1, "maximum": 1 },
                "vertical": { "type": "number", "minimum": -1, "maximum": 1 },
            },
            "additionalProperties": false,
        })),
        "select_text" => Some(json!({
            "type": "object",
            "properties": {
                "text": { "type": "string" },
                "prefix": { "type": "string" },
                "suffix": { "type": "string" },
                "selection_type": { "type": "string", "enum": ["text", "cursor_before", "cursor_after"] },
            },
            "required": ["text"],
            "additionalProperties": false,
        })),
        _ => None,
    }
}

/// 动作参数按 schema 做结构校验（未知字段 / 缺必填 / 类型 / 枚举）
pub fn validate_action_argument(action: &str, argument: Option<&Value>) -> Result<(), ToolError> {
    let schema = action_argument_schema(action).ok_or_else(|| {
        ToolError::new(
            error::UNSUPPORTED_METHOD,
            format!("unknown UI Automation action: {action}"),
        )
    })?;
    let Some(argument) = argument else {
        if schema.get("required").is_some() {
            return Err(ToolError::invalid(format!(
                "action {action} requires an argument"
            )));
        }
        return Ok(());
    };
    if argument.is_null() {
        if schema.get("required").is_some() {
            return Err(ToolError::invalid(format!(
                "action {action} requires an argument"
            )));
        }
        return Ok(());
    }
    let Some(obj) = argument.as_object() else {
        return Err(ToolError::invalid(format!(
            "action {action} argument must be an object"
        )));
    };
    let properties = schema
        .get("properties")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    for key in obj.keys() {
        if !properties.contains_key(key) {
            return Err(ToolError::invalid(format!(
                "action {action} argument has unknown field: {key}"
            )));
        }
    }
    if let Some(required) = schema.get("required").and_then(Value::as_array) {
        for name in required {
            let Some(name) = name.as_str() else { continue };
            if !obj.contains_key(name) {
                return Err(ToolError::invalid(format!(
                    "action {action} argument is missing required field: {name}"
                )));
            }
        }
    }
    for (key, value) in obj {
        let Some(prop) = properties.get(key) else {
            continue;
        };
        let Some(kind) = prop.get("type").and_then(Value::as_str) else {
            continue;
        };
        let ok = match kind {
            "string" => value.is_string(),
            "number" => value.is_number(),
            "boolean" => value.is_boolean(),
            _ => true,
        };
        if !ok {
            return Err(ToolError::invalid(format!(
                "action {action} argument field {key} must be a {kind}"
            )));
        }
        if let Some(allowed) = prop.get("enum").and_then(Value::as_array) {
            if !allowed.iter().any(|item| item == value) {
                return Err(ToolError::invalid(format!(
                    "action {action} argument field {key} is not an allowed value"
                )));
            }
        }
        if let (Some(number), Some(min)) =
            (value.as_f64(), prop.get("minimum").and_then(Value::as_f64))
        {
            if number < min {
                return Err(ToolError::invalid(format!(
                    "action {action} argument field {key} is below the minimum"
                )));
            }
        }
        if let (Some(number), Some(max)) =
            (value.as_f64(), prop.get("maximum").and_then(Value::as_f64))
        {
            if number > max {
                return Err(ToolError::invalid(format!(
                    "action {action} argument field {key} exceeds the maximum"
                )));
            }
        }
    }
    Ok(())
}

// ==================== 严格入参校验 ====================

/// 合法键名（不区分大小写；键名与修饰键分开传，不接受和弦串）
const KEY_NAMES: &[&str] = &[
    "enter",
    "return",
    "tab",
    "space",
    "escape",
    "esc",
    "backspace",
    "delete",
    "del",
    "insert",
    "home",
    "end",
    "pageup",
    "pagedown",
    "pgup",
    "pgdn",
    "up",
    "down",
    "left",
    "right",
    "shift",
    "ctrl",
    "control",
    "alt",
    "win",
    "capslock",
    "numlock",
    "scrolllock",
    "printscreen",
    "pause",
    "apps",
    "numpad0",
    "numpad1",
    "numpad2",
    "numpad3",
    "numpad4",
    "numpad5",
    "numpad6",
    "numpad7",
    "numpad8",
    "numpad9",
    "multiply",
    "add",
    "subtract",
    "decimal",
    "divide",
];

/// 键名是否合法（单个字母 / 数字 / 功能键 / 已知命名键）
pub fn is_valid_key_name(key: &str) -> bool {
    if key.is_empty() {
        return false;
    }
    let lower = key.to_ascii_lowercase();
    if lower.len() == 1 {
        let ch = lower.as_bytes()[0];
        return ch.is_ascii_lowercase() || ch.is_ascii_digit();
    }
    if let Some(rest) = lower.strip_prefix('f') {
        if let Ok(number) = rest.parse::<u32>() {
            return (1..=24).contains(&number);
        }
    }
    KEY_NAMES.contains(&lower.as_str())
}

fn reject_unknown(obj: &Map<String, Value>, allowed: &[&str], tool: &str) -> Result<(), ToolError> {
    for key in obj.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(ToolError::invalid(format!(
                "{tool}: unknown field \"{key}\""
            )));
        }
    }
    Ok(())
}

fn require_string(obj: &Map<String, Value>, key: &str, tool: &str) -> Result<String, ToolError> {
    match obj.get(key) {
        Some(Value::String(text)) if !text.is_empty() => Ok(text.clone()),
        Some(Value::String(_)) => Err(ToolError::invalid(format!(
            "{tool}: \"{key}\" must be a non-empty string"
        ))),
        Some(_) => Err(ToolError::invalid(format!(
            "{tool}: \"{key}\" must be a string"
        ))),
        None => Err(ToolError::invalid(format!(
            "{tool}: missing required field \"{key}\""
        ))),
    }
}

fn optional_string(
    obj: &Map<String, Value>,
    key: &str,
    tool: &str,
) -> Result<Option<String>, ToolError> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(ToolError::invalid(format!(
            "{tool}: \"{key}\" must be a string"
        ))),
    }
}

fn optional_bool(
    obj: &Map<String, Value>,
    key: &str,
    tool: &str,
) -> Result<Option<bool>, ToolError> {
    match obj.get(key) {
        None => Ok(None),
        Some(Value::Bool(value)) => Ok(Some(*value)),
        Some(_) => Err(ToolError::invalid(format!(
            "{tool}: \"{key}\" must be a boolean"
        ))),
    }
}

fn bool_or(
    obj: &Map<String, Value>,
    key: &str,
    default: bool,
    tool: &str,
) -> Result<bool, ToolError> {
    Ok(optional_bool(obj, key, tool)?.unwrap_or(default))
}

fn optional_u64_range(
    obj: &Map<String, Value>,
    key: &str,
    min: u64,
    max: u64,
    tool: &str,
) -> Result<Option<u64>, ToolError> {
    match obj.get(key) {
        None => Ok(None),
        Some(value) => {
            let number = value
                .as_i64()
                .filter(|n| *n >= 0)
                .map(|n| n as u64)
                .ok_or_else(|| {
                    ToolError::invalid(format!(
                        "{tool}: \"{key}\" must be an integer between {min} and {max}"
                    ))
                })?;
            if number < min || number > max {
                return Err(ToolError::invalid(format!(
                    "{tool}: \"{key}\" must be between {min} and {max}"
                )));
            }
            Ok(Some(number))
        }
    }
}

fn require_number(
    obj: &Map<String, Value>,
    key: &str,
    min: f64,
    tool: &str,
) -> Result<f64, ToolError> {
    match obj.get(key) {
        Some(Value::Number(number)) => {
            let value = number.as_f64().unwrap_or(f64::NAN);
            if !value.is_finite() || value < min {
                return Err(ToolError::invalid(format!(
                    "{tool}: \"{key}\" must be a number >= {min}"
                )));
            }
            Ok(value)
        }
        Some(_) => Err(ToolError::invalid(format!(
            "{tool}: \"{key}\" must be a number"
        ))),
        None => Err(ToolError::invalid(format!(
            "{tool}: missing required field \"{key}\""
        ))),
    }
}

fn optional_number(
    obj: &Map<String, Value>,
    key: &str,
    min: f64,
    tool: &str,
) -> Result<Option<f64>, ToolError> {
    match obj.get(key) {
        None => Ok(None),
        Some(Value::Number(number)) => {
            let value = number.as_f64().unwrap_or(f64::NAN);
            if !value.is_finite() || value < min {
                return Err(ToolError::invalid(format!(
                    "{tool}: \"{key}\" must be a number >= {min}"
                )));
            }
            Ok(Some(value))
        }
        Some(_) => Err(ToolError::invalid(format!(
            "{tool}: \"{key}\" must be a number"
        ))),
    }
}

fn parse_mouse_button(
    obj: &Map<String, Value>,
    key: &str,
    default: MouseButton,
    tool: &str,
) -> Result<MouseButton, ToolError> {
    match obj.get(key) {
        None => Ok(default),
        Some(Value::String(text)) => match text.as_str() {
            "left" => Ok(MouseButton::Left),
            "right" => Ok(MouseButton::Right),
            "middle" => Ok(MouseButton::Middle),
            _ => Err(ToolError::invalid(format!(
                "{tool}: \"{key}\" must be one of left / right / middle"
            ))),
        },
        Some(_) => Err(ToolError::invalid(format!(
            "{tool}: \"{key}\" must be a string"
        ))),
    }
}

fn parse_modifiers(
    obj: &Map<String, Value>,
    allow_win: bool,
    tool: &str,
) -> Result<Vec<Modifier>, ToolError> {
    let Some(value) = obj.get("modifiers") else {
        return Ok(Vec::new());
    };
    let Some(items) = value.as_array() else {
        return Err(ToolError::invalid(format!(
            "{tool}: \"modifiers\" must be an array"
        )));
    };
    let mut result: Vec<Modifier> = Vec::new();
    for item in items {
        let Some(text) = item.as_str() else {
            return Err(ToolError::invalid(format!(
                "{tool}: \"modifiers\" entries must be strings"
            )));
        };
        let modifier = match text {
            "ctrl" | "control" => Modifier::Ctrl,
            "alt" => Modifier::Alt,
            "shift" => Modifier::Shift,
            "win" if allow_win => Modifier::Win,
            _ => {
                return Err(ToolError::invalid(format!(
                    "{tool}: unsupported modifier \"{text}\""
                )))
            }
        };
        if !result.contains(&modifier) {
            result.push(modifier);
        }
    }
    Ok(result)
}

/// 校验一次 `tools/call` 的入参并转成 typed 调用。
pub fn validate_call(name: &str, arguments: &Value) -> Result<ToolCall, ToolError> {
    let empty = Map::new();
    let obj = match arguments {
        Value::Null => &empty,
        Value::Object(map) => map,
        _ => {
            return Err(ToolError::invalid(
                "tool arguments must be a JSON object".to_string(),
            ))
        }
    };
    match name {
        TOOL_CAPABILITIES => {
            reject_unknown(obj, &[], name)?;
            Ok(ToolCall::Capabilities)
        }
        TOOL_LIST_APPS => {
            reject_unknown(obj, &[], name)?;
            Ok(ToolCall::ListApps)
        }
        TOOL_FIND_APPS => {
            reject_unknown(obj, &["query"], name)?;
            let query = match obj.get("query") {
                None | Some(Value::Null) => None,
                Some(Value::String(text)) => {
                    if !text.is_empty() && text.trim().is_empty() {
                        return Err(ToolError::invalid(
                            "find_apps: query must not contain only whitespace".to_string(),
                        ));
                    }
                    if text.is_empty() {
                        None
                    } else {
                        Some(text.clone())
                    }
                }
                Some(_) => {
                    return Err(ToolError::invalid(
                        "find_apps: \"query\" must be a string or null".to_string(),
                    ))
                }
            };
            Ok(ToolCall::FindApps { query })
        }
        TOOL_GET_APP => {
            reject_unknown(obj, &["selector"], name)?;
            Ok(ToolCall::GetApp {
                selector: require_string(obj, "selector", name)?,
            })
        }
        TOOL_GET_WINDOWS => {
            reject_unknown(obj, &["app"], name)?;
            Ok(ToolCall::GetWindows {
                app: require_string(obj, "app", name)?,
            })
        }
        TOOL_LAUNCH_APP => {
            reject_unknown(obj, &["app"], name)?;
            Ok(ToolCall::LaunchApp {
                app: require_string(obj, "app", name)?,
            })
        }
        TOOL_SHOW_WINDOW => {
            reject_unknown(obj, &["window"], name)?;
            Ok(ToolCall::ShowWindow {
                window: require_string(obj, "window", name)?,
            })
        }
        TOOL_ACTIVATE_APP => {
            reject_unknown(obj, &["app"], name)?;
            Ok(ToolCall::ActivateApp {
                app: require_string(obj, "app", name)?,
            })
        }
        TOOL_GET_ACCESSIBILITY_TREE => {
            reject_unknown(
                obj,
                &[
                    "window",
                    "include_menus",
                    "details",
                    "show_diff",
                    "max_elements",
                    "max_depth",
                ],
                name,
            )?;
            let window = require_string(obj, "window", name)?;
            let include_menus = bool_or(obj, "include_menus", false, name)?;
            let details = bool_or(obj, "details", false, name)?;
            let show_diff = bool_or(obj, "show_diff", false, name)?;
            let max_elements =
                optional_u64_range(obj, "max_elements", 1, MAX_ELEMENTS_LIMIT as u64, name)?
                    .unwrap_or(DEFAULT_MAX_ELEMENTS as u64) as u32;
            let max_depth = optional_u64_range(obj, "max_depth", 1, MAX_DEPTH_LIMIT as u64, name)?
                .unwrap_or(DEFAULT_MAX_DEPTH as u64) as u32;
            Ok(ToolCall::GetAccessibilityTree {
                window,
                options: TreeOptions {
                    include_menus,
                    details,
                    show_diff,
                    max_elements,
                    max_depth,
                },
            })
        }
        TOOL_SCREENSHOT => {
            reject_unknown(obj, &["window"], name)?;
            Ok(ToolCall::Screenshot {
                window: require_string(obj, "window", name)?,
            })
        }
        TOOL_LIST_ACTIONS => {
            reject_unknown(obj, &["element"], name)?;
            Ok(ToolCall::ListActions {
                element: require_string(obj, "element", name)?,
            })
        }
        TOOL_GET_ACTION_SCHEMA => {
            reject_unknown(obj, &["action"], name)?;
            Ok(ToolCall::GetActionSchema {
                action: require_string(obj, "action", name)?,
            })
        }
        TOOL_INVOKE => {
            reject_unknown(obj, &["element"], name)?;
            Ok(ToolCall::Invoke {
                element: require_string(obj, "element", name)?,
            })
        }
        TOOL_PERFORM_ACTION => {
            reject_unknown(obj, &["element", "action", "argument"], name)?;
            let element = require_string(obj, "element", name)?;
            let action = require_string(obj, "action", name)?;
            let argument = match obj.get("argument") {
                None | Some(Value::Null) => None,
                Some(value) => Some(value.clone()),
            };
            validate_action_argument(&action, argument.as_ref())?;
            Ok(ToolCall::PerformAction {
                element,
                action,
                argument,
            })
        }
        TOOL_SET_VALUE => {
            reject_unknown(obj, &["element", "value"], name)?;
            let element = require_string(obj, "element", name)?;
            let value = match obj.get("value") {
                Some(Value::String(_)) | Some(Value::Number(_)) | Some(Value::Bool(_)) => {
                    obj.get("value").cloned().unwrap_or(Value::Null)
                }
                Some(_) => {
                    return Err(ToolError::invalid(
                        "set_value: \"value\" must be a string, number or boolean".to_string(),
                    ))
                }
                None => {
                    return Err(ToolError::invalid(
                        "set_value: missing required field \"value\"".to_string(),
                    ))
                }
            };
            Ok(ToolCall::SetValue { element, value })
        }
        TOOL_SELECT_TEXT => {
            reject_unknown(
                obj,
                &["element", "text", "prefix", "suffix", "selection_type"],
                name,
            )?;
            let element = require_string(obj, "element", name)?;
            let text = require_string(obj, "text", name)?;
            if text.is_empty() {
                return Err(ToolError::invalid(
                    "select_text: \"text\" must not be empty".to_string(),
                ));
            }
            let prefix = optional_string(obj, "prefix", name)?;
            let suffix = optional_string(obj, "suffix", name)?;
            let selection_type = match obj.get("selection_type") {
                None => SelectionType::Text,
                Some(Value::String(text)) => match text.as_str() {
                    "text" => SelectionType::Text,
                    "cursor_before" => SelectionType::CursorBefore,
                    "cursor_after" => SelectionType::CursorAfter,
                    _ => {
                        return Err(ToolError::invalid(
                            "select_text: \"selection_type\" must be text / cursor_before / cursor_after"
                                .to_string(),
                        ))
                    }
                },
                Some(_) => {
                    return Err(ToolError::invalid(
                        "select_text: \"selection_type\" must be a string".to_string(),
                    ))
                }
            };
            Ok(ToolCall::SelectText {
                element,
                text,
                prefix,
                suffix,
                selection_type,
            })
        }
        TOOL_CLICK => {
            reject_unknown(
                obj,
                &[
                    "window",
                    "element",
                    "x",
                    "y",
                    "mouse_button",
                    "click_count",
                    "modifiers",
                    "hold_ms",
                    "normalized",
                    "use_system_input",
                ],
                name,
            )?;
            let window = require_string(obj, "window", name)?;
            let element = optional_string(obj, "element", name)?;
            let x = optional_number(obj, "x", 0.0, name)?;
            let y = optional_number(obj, "y", 0.0, name)?;
            let target = match (element, x, y) {
                (Some(element), None, None) => PointerTarget::Element(element),
                (None, Some(x), Some(y)) => PointerTarget::Point { x, y },
                (Some(_), _, _) => {
                    return Err(ToolError::invalid(
                        "click: \"element\" conflicts with x / y".to_string(),
                    ))
                }
                (None, _, _) => {
                    return Err(ToolError::invalid(
                        "click: provide either \"element\" or both \"x\" and \"y\"".to_string(),
                    ))
                }
            };
            let mouse_button = parse_mouse_button(obj, "mouse_button", MouseButton::Left, name)?;
            let click_count =
                optional_u64_range(obj, "click_count", 1, 2, name)?.unwrap_or(1) as u32;
            if mouse_button != MouseButton::Left && click_count != 1 {
                return Err(ToolError::invalid(
                    "click: right / middle button only allows click_count 1".to_string(),
                ));
            }
            let modifiers = parse_modifiers(obj, true, name)?;
            let hold_ms = optional_u64_range(obj, "hold_ms", 0, MAX_HOLD_MS, name)?.unwrap_or(0);
            let normalized = bool_or(obj, "normalized", false, name)?;
            let use_system_input = bool_or(obj, "use_system_input", false, name)?;
            validate_normalized_coords(
                normalized,
                match &target {
                    PointerTarget::Point { x, y } => Some((*x, *y)),
                    _ => None,
                },
                name,
            )?;
            Ok(ToolCall::Click {
                window,
                target,
                mouse_button,
                click_count,
                modifiers,
                hold_ms,
                normalized,
                use_system_input,
            })
        }
        TOOL_MOUSE_MOVE => {
            reject_unknown(
                obj,
                &[
                    "window",
                    "element",
                    "x",
                    "y",
                    "move_by",
                    "normalized",
                    "use_system_input",
                ],
                name,
            )?;
            let window = require_string(obj, "window", name)?;
            let element = optional_string(obj, "element", name)?;
            let x = optional_number(obj, "x", 0.0, name)?;
            let y = optional_number(obj, "y", 0.0, name)?;
            let move_by = match obj.get("move_by") {
                None => None,
                Some(Value::Object(map)) => {
                    reject_unknown(map, &["dx", "dy"], "mouse_move.move_by")?;
                    let dx = match map.get("dx") {
                        Some(Value::Number(number)) => number
                            .as_i64()
                            .filter(|value| i32::try_from(*value).is_ok())
                            .ok_or_else(|| {
                                ToolError::invalid(
                                    "mouse_move: \"move_by.dx\" must be a signed 32-bit integer"
                                        .to_string(),
                                )
                            })? as i32,
                        _ => {
                            return Err(ToolError::invalid(
                                "mouse_move: \"move_by.dx\" is required and must be a signed 32-bit integer"
                                    .to_string(),
                            ))
                        }
                    };
                    let dy = match map.get("dy") {
                        Some(Value::Number(number)) => number
                            .as_i64()
                            .filter(|value| i32::try_from(*value).is_ok())
                            .ok_or_else(|| {
                                ToolError::invalid(
                                    "mouse_move: \"move_by.dy\" must be a signed 32-bit integer"
                                        .to_string(),
                                )
                            })? as i32,
                        _ => {
                            return Err(ToolError::invalid(
                                "mouse_move: \"move_by.dy\" is required and must be a signed 32-bit integer"
                                    .to_string(),
                            ))
                        }
                    };
                    Some((dx, dy))
                }
                Some(_) => {
                    return Err(ToolError::invalid(
                        "mouse_move: \"move_by\" must be an object {dx, dy}".to_string(),
                    ))
                }
            };
            let has_point = x.is_some() || y.is_some();
            let target = match (element, x, y, move_by) {
                (Some(element), None, None, None) => MoveTarget::Element(element),
                (None, Some(x), Some(y), None) => MoveTarget::Point { x, y },
                (None, None, None, Some((dx, dy))) => MoveTarget::MoveBy { dx, dy },
                (Some(_), _, _, _) => {
                    return Err(ToolError::invalid(
                        "mouse_move: \"element\" conflicts with x/y or move_by".to_string(),
                    ))
                }
                (None, _, _, Some(_)) => {
                    return Err(ToolError::invalid(
                        "mouse_move: \"move_by\" conflicts with element or x/y".to_string(),
                    ))
                }
                (None, Some(_), None, None) | (None, None, Some(_), None) => {
                    return Err(ToolError::invalid(
                        "mouse_move: provide both \"x\" and \"y\"".to_string(),
                    ))
                }
                (None, None, None, None) => {
                    return Err(ToolError::invalid(
                        "mouse_move: provide one of \"element\", \"x\"/\"y\" or \"move_by\""
                            .to_string(),
                    ))
                }
            };
            let normalized = bool_or(obj, "normalized", false, name)?;
            let use_system_input = bool_or(obj, "use_system_input", false, name)?;
            validate_normalized_coords(
                normalized,
                match &target {
                    MoveTarget::Point { x, y } => Some((*x, *y)),
                    _ => None,
                },
                name,
            )?;
            Ok(ToolCall::MouseMove {
                window,
                target,
                normalized,
                use_system_input,
            })
        }
        TOOL_TOGGLE_MOUSE => {
            reject_unknown(
                obj,
                &["window", "mouse_button", "direction", "use_system_input"],
                name,
            )?;
            let window = require_string(obj, "window", name)?;
            let mouse_button = match obj.get("mouse_button") {
                None => {
                    return Err(ToolError::invalid(
                        "toggle_mouse: missing required field \"mouse_button\"".to_string(),
                    ))
                }
                Some(_) => parse_mouse_button(obj, "mouse_button", MouseButton::Left, name)?,
            };
            let direction = parse_direction(obj, name)?;
            let use_system_input = bool_or(obj, "use_system_input", false, name)?;
            Ok(ToolCall::ToggleMouse {
                window,
                mouse_button,
                direction,
                use_system_input,
            })
        }
        TOOL_DRAG => {
            reject_unknown(
                obj,
                &[
                    "window",
                    "from",
                    "to",
                    "mouse_button",
                    "modifiers",
                    "normalized",
                    "use_system_input",
                ],
                name,
            )?;
            let window = require_string(obj, "window", name)?;
            let from = parse_point_field(obj, "from", name)?;
            let to = parse_point_field(obj, "to", name)?;
            let mouse_button = parse_mouse_button(obj, "mouse_button", MouseButton::Left, name)?;
            let modifiers = parse_modifiers(obj, true, name)?;
            let normalized = bool_or(obj, "normalized", false, name)?;
            let use_system_input = bool_or(obj, "use_system_input", false, name)?;
            validate_normalized_coords(normalized, Some(from), name)?;
            validate_normalized_coords(normalized, Some(to), name)?;
            Ok(ToolCall::Drag {
                window,
                from,
                to,
                mouse_button,
                modifiers,
                normalized,
                use_system_input,
            })
        }
        TOOL_SCROLL => {
            reject_unknown(
                obj,
                &[
                    "window",
                    "x",
                    "y",
                    "delta_lines_x",
                    "delta_lines_y",
                    "normalized",
                ],
                name,
            )?;
            let window = require_string(obj, "window", name)?;
            let x = require_number(obj, "x", 0.0, name)?;
            let y = require_number(obj, "y", 0.0, name)?;
            let delta_lines_x = require_int_range(obj, "delta_lines_x", -10, 10, name)?;
            let delta_lines_y = require_int_range(obj, "delta_lines_y", -10, 10, name)?;
            if delta_lines_x == 0 && delta_lines_y == 0 {
                return Err(ToolError::invalid(
                    "scroll: delta_lines_x and delta_lines_y cannot both be zero".to_string(),
                ));
            }
            let normalized = bool_or(obj, "normalized", false, name)?;
            validate_normalized_coords(normalized, Some((x, y)), name)?;
            Ok(ToolCall::Scroll {
                window,
                x,
                y,
                delta_lines_x,
                delta_lines_y,
                normalized,
            })
        }
        TOOL_TYPE_TEXT => {
            reject_unknown(obj, &["window", "text"], name)?;
            let window = require_string(obj, "window", name)?;
            let text = match obj.get("text") {
                Some(Value::String(text)) => text.clone(),
                Some(_) => {
                    return Err(ToolError::invalid(
                        "type_text: \"text\" must be a string".to_string(),
                    ))
                }
                None => {
                    return Err(ToolError::invalid(
                        "type_text: missing required field \"text\"".to_string(),
                    ))
                }
            };
            if text.chars().count() > MAX_TYPE_TEXT_CHARS {
                return Err(ToolError::invalid(format!(
                    "type_text: text exceeds {MAX_TYPE_TEXT_CHARS} characters"
                )));
            }
            Ok(ToolCall::TypeText { window, text })
        }
        TOOL_PASTE => {
            reject_unknown(obj, &["window", "text", "format"], name)?;
            let window = require_string(obj, "window", name)?;
            let text = match obj.get("text") {
                Some(Value::String(text)) => text.clone(),
                Some(_) => {
                    return Err(ToolError::invalid(
                        "paste: \"text\" must be a string".to_string(),
                    ))
                }
                None => {
                    return Err(ToolError::invalid(
                        "paste: missing required field \"text\"".to_string(),
                    ))
                }
            };
            if text.len() > MAX_PASTE_BYTES {
                return Err(ToolError::invalid(format!(
                    "paste: text exceeds {MAX_PASTE_BYTES} bytes"
                )));
            }
            let format = match obj.get("format") {
                None => PasteFormat::Text,
                Some(Value::String(text)) => match text.as_str() {
                    "text" => PasteFormat::Text,
                    "html" => PasteFormat::Html,
                    _ => {
                        return Err(ToolError::invalid(
                            "paste: \"format\" must be text or html".to_string(),
                        ))
                    }
                },
                Some(_) => {
                    return Err(ToolError::invalid(
                        "paste: \"format\" must be a string".to_string(),
                    ))
                }
            };
            Ok(ToolCall::Paste {
                window,
                text,
                format,
            })
        }
        TOOL_PRESS_KEY => {
            reject_unknown(
                obj,
                &["window", "key", "modifiers", "use_system_input"],
                name,
            )?;
            let window = require_string(obj, "window", name)?;
            let key = require_key(obj, name)?;
            let modifiers = parse_modifiers(obj, false, name)?;
            let use_system_input = bool_or(obj, "use_system_input", false, name)?;
            Ok(ToolCall::PressKey {
                window,
                key,
                modifiers,
                use_system_input,
            })
        }
        TOOL_SEND_KEY_EVENT => {
            reject_unknown(
                obj,
                &["window", "key", "direction", "use_system_input"],
                name,
            )?;
            let window = require_string(obj, "window", name)?;
            let key = require_key(obj, name)?;
            let direction = parse_direction(obj, name)?;
            let use_system_input = bool_or(obj, "use_system_input", false, name)?;
            Ok(ToolCall::SendKeyEvent {
                window,
                key,
                direction,
                use_system_input,
            })
        }
        TOOL_WAIT => {
            reject_unknown(obj, &["ms"], name)?;
            let ms = optional_u64_range(obj, "ms", MIN_WAIT_MS, MAX_WAIT_MS, name)?
                .ok_or_else(|| ToolError::invalid("wait: missing required field \"ms\""))?;
            Ok(ToolCall::Wait { ms })
        }
        _ => Err(ToolError::new(
            error::UNSUPPORTED_METHOD,
            format!("unknown tool: {name}"),
        )),
    }
}

fn require_key(obj: &Map<String, Value>, tool: &str) -> Result<String, ToolError> {
    let key = require_string(obj, "key", tool)?;
    if key.contains('+') {
        return Err(ToolError::invalid(format!(
            "{tool}: pass modifiers separately; a chord like \"ctrl+c\" is not accepted"
        )));
    }
    if !is_valid_key_name(&key) {
        return Err(ToolError::invalid(format!(
            "{tool}: unknown key name \"{key}\""
        )));
    }
    Ok(key)
}

fn parse_direction(obj: &Map<String, Value>, tool: &str) -> Result<Direction, ToolError> {
    match obj.get("direction") {
        Some(Value::String(text)) if text == "down" => Ok(Direction::Down),
        Some(Value::String(text)) if text == "up" => Ok(Direction::Up),
        Some(_) => Err(ToolError::invalid(format!(
            "{tool}: \"direction\" must be down or up"
        ))),
        None => Err(ToolError::invalid(format!(
            "{tool}: missing required field \"direction\""
        ))),
    }
}

fn require_int_range(
    obj: &Map<String, Value>,
    key: &str,
    min: i64,
    max: i64,
    tool: &str,
) -> Result<i64, ToolError> {
    match obj.get(key) {
        Some(Value::Number(number)) => {
            let value = number
                .as_i64()
                .filter(|value| *value >= min && *value <= max)
                .ok_or_else(|| {
                    ToolError::invalid(format!(
                        "{tool}: \"{key}\" must be an integer between {min} and {max}"
                    ))
                })?;
            Ok(value)
        }
        Some(_) => Err(ToolError::invalid(format!(
            "{tool}: \"{key}\" must be an integer between {min} and {max}"
        ))),
        None => Err(ToolError::invalid(format!(
            "{tool}: missing required field \"{key}\""
        ))),
    }
}

fn parse_point_field(
    obj: &Map<String, Value>,
    key: &str,
    tool: &str,
) -> Result<(f64, f64), ToolError> {
    let Some(value) = obj.get(key) else {
        return Err(ToolError::invalid(format!(
            "{tool}: missing required field \"{key}\""
        )));
    };
    let Some(map) = value.as_object() else {
        return Err(ToolError::invalid(format!(
            "{tool}: \"{key}\" must be an object {{x, y}}"
        )));
    };
    reject_unknown(map, &["x", "y"], tool)?;
    let x = require_number(map, "x", 0.0, tool)?;
    let y = require_number(map, "y", 0.0, tool)?;
    Ok((x, y))
}

fn validate_normalized_coords(
    normalized: bool,
    point: Option<(f64, f64)>,
    tool: &str,
) -> Result<(), ToolError> {
    if !normalized {
        return Ok(());
    }
    if let Some((x, y)) = point {
        if x > 999.0 || y > 999.0 {
            return Err(ToolError::invalid(format!(
                "{tool}: normalized coordinates must be between 0 and 999"
            )));
        }
        if x.fract() != 0.0 || y.fract() != 0.0 {
            return Err(ToolError::invalid(format!(
                "{tool}: normalized coordinates must be integers"
            )));
        }
    }
    Ok(())
}
