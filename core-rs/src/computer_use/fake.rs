//! 单测用假桌面（`specs/072-computer-use/spec.md` 追溯矩阵的「假原生适配层」）。
//!
//! 只模拟服务层关心的事实与副作用：应用 / 窗口、UIA 树与通知、截图、输入投递日志、
//! 桌面状态与输入让路。真实 Win32 / UI Automation 由 `windows/` 实现。

use std::collections::VecDeque;
use std::sync::Mutex;

use serde_json::{json, Value};

use super::backend::{
    ActionDispatch, AppEntry, BackendNotification, DesktopBackend, ElementNode, ElementRef,
    HeldInput, InputDispatch, InputGapEvents, InputRequest, InputRoute, LaunchOutcome,
    PlatformFacts, Rect, Screenshot, SelectTextRequest, TreeRead, WindowEntry, WindowSnapshot,
};
use super::consent::{ElicitAction, ElicitOutcome, Elicitor};
use super::error::{self, ToolError};
use super::png;
use super::tools::TreeOptions;

#[derive(Clone, Debug)]
pub struct FakeWindow {
    pub snapshot: WindowSnapshot,
    pub tree: TreeRead,
    pub notifications: Vec<BackendNotification>,
    pub closed: bool,
    pub root_gone: bool,
    pub obscured: bool,
    pub capture_size: (u32, u32),
}

impl FakeWindow {
    pub fn new(snapshot: WindowSnapshot, tree: TreeRead) -> FakeWindow {
        FakeWindow {
            snapshot,
            tree,
            notifications: Vec::new(),
            closed: false,
            root_gone: false,
            obscured: false,
            capture_size: (800, 600),
        }
    }
}

#[derive(Clone, Debug)]
pub struct FakeApp {
    pub entry: AppEntry,
    pub windows: Vec<FakeWindow>,
    pub discoverable: bool,
}

impl FakeApp {
    pub fn new(id: &str, display_name: &str, executable: Option<&str>, running: bool) -> FakeApp {
        FakeApp {
            entry: AppEntry {
                id: id.to_string(),
                identity: None,
                display_name: display_name.to_string(),
                executable: executable.map(|value| value.to_string()),
                is_running: running,
            },
            windows: Vec::new(),
            discoverable: true,
        }
    }
}

pub fn window_snapshot(
    window_id: &str,
    app_name: &str,
    title: &str,
    bounds: Rect,
) -> WindowSnapshot {
    WindowSnapshot {
        window_id: window_id.to_string(),
        app_id: None,
        app_name: app_name.to_string(),
        title: title.to_string(),
        bounds,
        is_minimized: false,
        is_foreground: false,
        is_visible: true,
    }
}

pub fn simple_tree() -> TreeRead {
    let mut root = ElementNode::leaf("rt-root", "Window", "Demo");
    let mut button = ElementNode::leaf("rt-button", "Button", "Save");
    button.actions = vec!["invoke".to_string()];
    button.bounds = Some(Rect {
        x: 110.0,
        y: 120.0,
        width: 80.0,
        height: 30.0,
    });
    button.identifier = Some("saveButton".to_string());
    let mut edit = ElementNode::leaf("rt-edit", "Edit", "Name");
    edit.value = Some("hello".to_string());
    edit.actions = vec![
        "set_value".to_string(),
        "set_focus".to_string(),
        "select_text".to_string(),
    ];
    edit.identifier = Some("nameEdit".to_string());
    edit.bounds = Some(Rect {
        x: 100.0,
        y: 80.0,
        width: 200.0,
        height: 24.0,
    });
    root.children = vec![button, edit];
    TreeRead {
        root,
        truncated: false,
        has_unreadable_elements: false,
        node_count: 3,
    }
}

pub struct FakeState {
    pub facts: PlatformFacts,
    pub apps: Vec<FakeApp>,
    pub foreground: Option<String>,
    pub input_age_ms: Option<u64>,
    pub input_age_sequence: VecDeque<Option<u64>>,
    pub queue_available: bool,
    pub obscure_all: bool,
    pub elevation_blocked: bool,
    pub launch_error: Option<ToolError>,
    pub launch_outcome: Option<LaunchOutcome>,
    pub find_limit: usize,
    /// 覆盖截图输出（非法 PNG / 超限图片用例）
    pub capture_override: Option<Screenshot>,
    /// 模拟粘贴未被目标消费
    pub paste_not_consumed: bool,
    pub dispatch_log: Vec<InputRequest>,
    pub release_log: Vec<HeldInput>,
    pub show_log: Vec<String>,
    pub activate_log: Vec<String>,
    pub launch_log: Vec<String>,
    pub action_log: Vec<(String, String, Option<Value>)>,
    pub select_log: Vec<SelectTextRequest>,
    pub tree_reads: Vec<(String, TreeOptions)>,
}

impl Default for FakeState {
    fn default() -> FakeState {
        FakeState {
            facts: PlatformFacts {
                platform: "windows",
                app_level_accessibility: false,
                keyboard_scopes: vec!["window"],
                system_input_available: true,
                session_locked: Some(false),
                screen_capture_available: true,
                elevated: false,
                interactive: true,
            },
            apps: Vec::new(),
            foreground: None,
            input_age_ms: Some(10_000),
            input_age_sequence: VecDeque::new(),
            queue_available: true,
            obscure_all: false,
            elevation_blocked: false,
            launch_error: None,
            launch_outcome: None,
            find_limit: 20,
            capture_override: None,
            paste_not_consumed: false,
            dispatch_log: Vec::new(),
            release_log: Vec::new(),
            show_log: Vec::new(),
            activate_log: Vec::new(),
            launch_log: Vec::new(),
            action_log: Vec::new(),
            select_log: Vec::new(),
            tree_reads: Vec::new(),
        }
    }
}

pub struct FakeBackend {
    pub state: Mutex<FakeState>,
}

impl Default for FakeBackend {
    fn default() -> Self {
        FakeBackend {
            state: Mutex::new(FakeState::default()),
        }
    }
}

impl FakeBackend {
    pub fn new() -> FakeBackend {
        FakeBackend::default()
    }

    pub fn add_app(&self, app: FakeApp) {
        self.state.lock().unwrap().apps.push(app);
    }

    pub fn add_window(&self, app_id: &str, window: FakeWindow) {
        let mut state = self.state.lock().unwrap();
        let app = state
            .apps
            .iter_mut()
            .find(|app| app.entry.id == app_id)
            .expect("fake app exists");
        let window_id = window.snapshot.window_id.clone();
        app.windows.push(window);
        if state.foreground.is_none() {
            state.foreground = Some(window_id);
        }
    }

    fn find_window<'a>(state: &'a FakeState, window_id: &str) -> Option<&'a FakeWindow> {
        state
            .apps
            .iter()
            .flat_map(|app| app.windows.iter())
            .find(|window| window.snapshot.window_id == window_id)
    }

    fn find_window_mut<'a>(
        state: &'a mut FakeState,
        window_id: &str,
    ) -> Option<&'a mut FakeWindow> {
        state
            .apps
            .iter_mut()
            .flat_map(|app| app.windows.iter_mut())
            .find(|window| window.snapshot.window_id == window_id)
    }
}

fn route_of(request: &InputRequest) -> InputRoute {
    match request {
        InputRequest::Click { route, .. }
        | InputRequest::MoveTo { route, .. }
        | InputRequest::MoveBy { route, .. }
        | InputRequest::ToggleMouse { route, .. }
        | InputRequest::Drag { route, .. }
        | InputRequest::PressKey { route, .. }
        | InputRequest::SendKeyEvent { route, .. } => *route,
        InputRequest::Scroll { .. }
        | InputRequest::TypeText { .. }
        | InputRequest::Paste { .. } => InputRoute::SystemInput,
    }
}

fn is_pointer_move(request: &InputRequest) -> bool {
    matches!(
        request,
        InputRequest::Click { .. }
            | InputRequest::MoveTo { .. }
            | InputRequest::MoveBy { .. }
            | InputRequest::ToggleMouse { .. }
            | InputRequest::Drag { .. }
    )
}

fn match_query(app: &AppEntry, query: &str) -> bool {
    let lower = query.to_ascii_lowercase();
    if app.display_name.to_ascii_lowercase().contains(&lower)
        || app.id.to_ascii_lowercase().contains(&lower)
    {
        return true;
    }
    match &app.executable {
        Some(exe) if exe.eq_ignore_ascii_case(query) => true,
        Some(exe) => exe.to_ascii_lowercase().contains(&lower),
        None => false,
    }
}

impl DesktopBackend for FakeBackend {
    fn facts(&self) -> PlatformFacts {
        self.state.lock().unwrap().facts.clone()
    }

    fn list_apps(&self) -> Result<Vec<AppEntry>, ToolError> {
        let state = self.state.lock().unwrap();
        Ok(state
            .apps
            .iter()
            .filter(|app| app.entry.is_running)
            .filter(|app| {
                app.windows
                    .iter()
                    .any(|window| !window.closed && window.snapshot.is_visible)
            })
            .map(|app| app.entry.clone())
            .collect())
    }

    fn find_apps(&self, query: Option<&str>) -> Result<Vec<AppEntry>, ToolError> {
        let state = self.state.lock().unwrap();
        let candidates: Vec<AppEntry> = state
            .apps
            .iter()
            .filter(|app| app.discoverable || app.entry.is_running)
            .map(|app| app.entry.clone())
            .collect();
        let matches: Vec<AppEntry> = match query {
            None => candidates,
            Some(query) => candidates
                .into_iter()
                .filter(|app| match_query(app, query))
                .collect(),
        };
        if query.is_some() && matches.len() > state.find_limit {
            return Err(ToolError::new(
                error::AMBIGUOUS_APP,
                format!(
                    "query matches {} apps (limit {}); narrow the query",
                    matches.len(),
                    state.find_limit
                ),
            ));
        }
        Ok(matches)
    }

    fn resolve_app(&self, selector: &str) -> Result<AppEntry, ToolError> {
        let state = self.state.lock().unwrap();
        let lower = selector.to_ascii_lowercase();
        let matches: Vec<AppEntry> = state
            .apps
            .iter()
            .filter(|app| {
                app.entry.id == selector
                    || app.entry.id.eq_ignore_ascii_case(selector)
                    || app
                        .entry
                        .executable
                        .as_ref()
                        .map(|exe| exe.eq_ignore_ascii_case(selector))
                        .unwrap_or(false)
                    || app.entry.display_name.eq_ignore_ascii_case(selector)
            })
            .map(|app| app.entry.clone())
            .collect();
        match matches.len() {
            0 => Err(ToolError::new(
                error::APPLICATION_UNAVAILABLE,
                format!("app not found: {selector} (lookup \"{lower}\")"),
            )),
            1 => Ok(matches[0].clone()),
            _ => Err(ToolError::new(
                error::AMBIGUOUS_APP,
                format!("selector \"{selector}\" matches {} apps", matches.len()),
            )),
        }
    }

    fn launch_app(&self, app: &AppEntry) -> Result<LaunchOutcome, ToolError> {
        let mut state = self.state.lock().unwrap();
        if let Some(error) = &state.launch_error {
            return Err(error.clone());
        }
        state.launch_log.push(app.id.clone());
        if let Some(outcome) = &state.launch_outcome {
            return Ok(outcome.clone());
        }
        let window_id = state
            .apps
            .iter_mut()
            .find(|item| item.entry.id == app.id)
            .map(|item| {
                item.entry.is_running = true;
                item.windows
                    .first()
                    .map(|window| window.snapshot.window_id.clone())
            })
            .unwrap_or(None);
        Ok(LaunchOutcome {
            dispatched: true,
            window_id,
            foreground_changed: Some(false),
        })
    }

    fn list_windows(&self, app: &AppEntry) -> Result<Vec<WindowEntry>, ToolError> {
        let state = self.state.lock().unwrap();
        let Some(record) = state.apps.iter().find(|item| item.entry.id == app.id) else {
            return Err(ToolError::new(
                error::APPLICATION_UNAVAILABLE,
                format!("app not found: {}", app.id),
            ));
        };
        Ok(record
            .windows
            .iter()
            .filter(|window| !window.closed)
            .map(|window| WindowEntry {
                window_id: window.snapshot.window_id.clone(),
                app_name: record.entry.display_name.clone(),
                title: window.snapshot.title.clone(),
                bounds: window.snapshot.bounds,
                is_on_screen: window.snapshot.is_visible && !window.snapshot.is_minimized,
                on_current_space: Some(true),
            })
            .collect())
    }

    fn window_info(&self, window_id: &str) -> Result<WindowSnapshot, ToolError> {
        let state = self.state.lock().unwrap();
        let Some(window) = FakeBackend::find_window(&state, window_id) else {
            return Err(ToolError::new(
                error::WINDOW_NOT_FOUND,
                format!("window not found: {window_id}"),
            ));
        };
        if window.closed {
            return Err(ToolError::new(
                error::WINDOW_NOT_FOUND,
                format!("window {window_id} is closed"),
            ));
        }
        let mut snapshot = window.snapshot.clone();
        snapshot.is_foreground = state.foreground.as_deref() == Some(window_id);
        Ok(snapshot)
    }

    fn window_exists(&self, window_id: &str) -> bool {
        let state = self.state.lock().unwrap();
        FakeBackend::find_window(&state, window_id)
            .map(|window| !window.closed)
            .unwrap_or(false)
    }

    fn show_window(&self, window_id: &str) -> Result<ActionDispatch, ToolError> {
        let mut state = self.state.lock().unwrap();
        let Some(window) = FakeBackend::find_window_mut(&mut state, window_id) else {
            return Err(ToolError::new(
                error::WINDOW_NOT_FOUND,
                format!("window not found: {window_id}"),
            ));
        };
        if window.closed {
            return Err(ToolError::new(
                error::WINDOW_NOT_FOUND,
                format!("window {window_id} is closed"),
            ));
        }
        window.snapshot.is_minimized = false;
        window.snapshot.is_visible = true;
        state.show_log.push(window_id.to_string());
        Ok(ActionDispatch {
            dispatched: true,
            foreground_changed: Some(false),
        })
    }

    fn activate_window(&self, window_id: &str) -> Result<ActionDispatch, ToolError> {
        let mut state = self.state.lock().unwrap();
        let exists = FakeBackend::find_window(&state, window_id)
            .map(|window| !window.closed)
            .unwrap_or(false);
        if !exists {
            return Err(ToolError::new(
                error::WINDOW_NOT_FOUND,
                format!("window not found: {window_id}"),
            ));
        }
        let before = state.foreground.clone();
        state.foreground = Some(window_id.to_string());
        state.activate_log.push(window_id.to_string());
        Ok(ActionDispatch {
            dispatched: true,
            foreground_changed: Some(before.as_deref() != Some(window_id)),
        })
    }

    fn foreground_window_id(&self) -> Option<String> {
        self.state.lock().unwrap().foreground.clone()
    }

    fn read_tree(
        &self,
        window: &WindowSnapshot,
        options: &TreeOptions,
    ) -> Result<TreeRead, ToolError> {
        let mut state = self.state.lock().unwrap();
        state
            .tree_reads
            .push((window.window_id.clone(), options.clone()));
        let window_mut =
            FakeBackend::find_window_mut(&mut state, &window.window_id).ok_or_else(|| {
                ToolError::new(
                    error::WINDOW_NOT_FOUND,
                    format!("window not found: {}", window.window_id),
                )
            })?;
        if window_mut.closed {
            return Err(ToolError::new(
                error::WINDOW_NOT_FOUND,
                format!("window {} is closed", window.window_id),
            ));
        }
        if window_mut.root_gone {
            return Err(ToolError::new(
                error::STALE_SNAPSHOT,
                "the window root element disappeared",
            ));
        }
        let tree = window_mut.tree.clone();
        Ok(apply_tree_options(tree, options))
    }

    fn take_notifications(&self, window_id: &str) -> Vec<BackendNotification> {
        let mut state = self.state.lock().unwrap();
        match FakeBackend::find_window_mut(&mut state, window_id) {
            Some(window) => std::mem::take(&mut window.notifications),
            None => Vec::new(),
        }
    }

    fn capture_window(
        &self,
        window: &WindowSnapshot,
        max_edge: u32,
    ) -> Result<Screenshot, ToolError> {
        let state = self.state.lock().unwrap();
        if let Some(over) = &state.capture_override {
            return Ok(over.clone());
        }
        let Some(record) = FakeBackend::find_window(&state, &window.window_id) else {
            return Err(ToolError::new(
                error::WINDOW_NOT_FOUND,
                format!("window not found: {}", window.window_id),
            ));
        };
        if record.closed {
            return Err(ToolError::new(
                error::WINDOW_NOT_FOUND,
                format!("window {} is closed", window.window_id),
            ));
        }
        let (width, height) =
            png::scale_dimensions(record.capture_size.0, record.capture_size.1, max_edge);
        Ok(Screenshot {
            bytes: png::solid_png(width, height),
            width,
            height,
        })
    }

    fn invoke_default(&self, element: &ElementRef) -> Result<ActionDispatch, ToolError> {
        let mut state = self.state.lock().unwrap();
        if state.elevation_blocked {
            return Err(ToolError::new(
                error::ELEVATION_BLOCKED,
                "the target window is elevated (UIPI)",
            ));
        }
        if let Some(node) = find_node(&state, &element.window_id, &element.runtime_id) {
            let dispatched = node.actions.iter().any(|action| action == "invoke");
            state
                .action_log
                .push((element.runtime_id.clone(), "invoke".to_string(), None));
            Ok(ActionDispatch {
                dispatched,
                foreground_changed: None,
            })
        } else {
            Err(ToolError::new(
                error::STALE_SNAPSHOT,
                format!("element {} no longer exists", element.runtime_id),
            ))
        }
    }

    fn perform_action(
        &self,
        element: &ElementRef,
        action: &str,
        argument: Option<&Value>,
    ) -> Result<ActionDispatch, ToolError> {
        let mut state = self.state.lock().unwrap();
        let Some(node) = find_node(&state, &element.window_id, &element.runtime_id) else {
            return Err(ToolError::new(
                error::STALE_SNAPSHOT,
                format!("element {} no longer exists", element.runtime_id),
            ));
        };
        if !node.actions.iter().any(|candidate| candidate == action) {
            return Err(ToolError::new(
                error::UNSUPPORTED_METHOD,
                format!("action {action} is not supported by this element"),
            ));
        }
        if state.elevation_blocked {
            return Err(ToolError::new(
                error::ELEVATION_BLOCKED,
                "the target window is elevated (UIPI)",
            ));
        }
        state.action_log.push((
            element.runtime_id.clone(),
            action.to_string(),
            argument.cloned(),
        ));
        Ok(ActionDispatch {
            dispatched: true,
            foreground_changed: None,
        })
    }

    fn set_value(&self, element: &ElementRef, value: &Value) -> Result<ActionDispatch, ToolError> {
        let mut state = self.state.lock().unwrap();
        let Some(node) = find_node(&state, &element.window_id, &element.runtime_id) else {
            return Err(ToolError::new(
                error::STALE_SNAPSHOT,
                format!("element {} no longer exists", element.runtime_id),
            ));
        };
        if !node.actions.iter().any(|action| action == "set_value") {
            return Err(ToolError::new(
                error::UNSUPPORTED_METHOD,
                "the element does not support set_value",
            ));
        }
        state.action_log.push((
            element.runtime_id.clone(),
            "set_value".to_string(),
            Some(value.clone()),
        ));
        Ok(ActionDispatch {
            dispatched: true,
            foreground_changed: None,
        })
    }

    fn select_text(
        &self,
        element: &ElementRef,
        request: &SelectTextRequest,
    ) -> Result<ActionDispatch, ToolError> {
        let mut state = self.state.lock().unwrap();
        let Some(node) = find_node(&state, &element.window_id, &element.runtime_id) else {
            return Err(ToolError::new(
                error::STALE_SNAPSHOT,
                format!("element {} no longer exists", element.runtime_id),
            ));
        };
        if !node
            .actions
            .iter()
            .any(|action| action == "select_text" || action == "text_selection")
        {
            return Err(ToolError::new(
                error::UNSUPPORTED_METHOD,
                "the element does not support text selection",
            ));
        }
        let content = node.value.clone().unwrap_or_else(|| node.name.clone());
        let occurrences = count_occurrences(&content, &request.text);
        let matches = if occurrences == 0 {
            0
        } else {
            let prefix = request.prefix.as_deref();
            let suffix = request.suffix.as_deref();
            let mut count = 0;
            let mut from = 0;
            while let Some(index) = content[from..].find(&request.text) {
                let start = from + index;
                let end = start + request.text.len();
                let prefix_ok = prefix
                    .map(|prefix| content[..start].ends_with(prefix))
                    .unwrap_or(true);
                let suffix_ok = suffix
                    .map(|suffix| content[end..].starts_with(suffix))
                    .unwrap_or(true);
                if prefix_ok && suffix_ok {
                    count += 1;
                }
                from = end.max(start + 1);
            }
            count
        };
        if matches == 0 {
            return Err(ToolError::invalid(format!(
                "text \"{}\" was not found in the element content",
                request.text
            )));
        }
        if matches > 1 && (request.prefix.is_none() || request.suffix.is_none()) && occurrences > 1
        {
            return Err(ToolError::invalid(format!(
                "text \"{}\" occurs {matches} times; add prefix / suffix to disambiguate",
                request.text
            )));
        }
        if matches > 1 {
            return Err(ToolError::invalid(format!(
                "text \"{}\" is still ambiguous after prefix / suffix",
                request.text
            )));
        }
        state.select_log.push(request.clone());
        Ok(ActionDispatch {
            dispatched: true,
            foreground_changed: None,
        })
    }

    fn dispatch(&self, request: &InputRequest) -> Result<InputDispatch, ToolError> {
        let mut state = self.state.lock().unwrap();
        let window_id = request.window_id().to_string();
        let closed = FakeBackend::find_window(&state, &window_id)
            .map(|window| window.closed)
            .unwrap_or(true);
        if closed {
            return Err(ToolError::new(
                error::WINDOW_NOT_FOUND,
                format!("window {window_id} is closed"),
            ));
        }
        if state.elevation_blocked {
            return Err(ToolError::new(
                error::ELEVATION_BLOCKED,
                "the target window is elevated (UIPI)",
            ));
        }
        if state.facts.session_locked == Some(true) {
            return Err(ToolError::new(
                error::SESSION_LOCKED,
                "the desktop is locked",
            ));
        }
        if state.paste_not_consumed && matches!(request, InputRequest::Paste { .. }) {
            return Err(ToolError::new(
                error::PASTE_NOT_CONSUMED,
                "the app did not consume the paste; observe before retrying",
            ));
        }
        let route = route_of(request);
        state.dispatch_log.push(request.clone());
        Ok(InputDispatch {
            route,
            pointer_moved: route == InputRoute::SystemInput && is_pointer_move(request),
        })
    }

    fn last_input_age_ms(&self, _events: InputGapEvents) -> Option<u64> {
        let mut state = self.state.lock().unwrap();
        if let Some(next) = state.input_age_sequence.pop_front() {
            return next;
        }
        state.input_age_ms
    }

    fn acquire_desktop_queue(&self) -> Result<(), ToolError> {
        if self.state.lock().unwrap().queue_available {
            Ok(())
        } else {
            Err(ToolError::new(
                error::DESKTOP_QUEUE_TIMEOUT,
                "desktop input queue unavailable",
            ))
        }
    }

    fn is_obscured(&self, window: &WindowSnapshot, _x: f64, _y: f64) -> Result<bool, ToolError> {
        let state = self.state.lock().unwrap();
        if state.obscure_all {
            return Ok(true);
        }
        Ok(FakeBackend::find_window(&state, &window.window_id)
            .map(|item| item.obscured)
            .unwrap_or(false))
    }

    fn release_held(&self, held: &[HeldInput]) {
        self.state
            .lock()
            .unwrap()
            .release_log
            .extend_from_slice(held);
    }
}

fn find_node<'a>(
    state: &'a FakeState,
    window_id: &str,
    runtime_id: &str,
) -> Option<&'a ElementNode> {
    let window = FakeBackend::find_window(state, window_id)?;
    find_node_in(&window.tree.root, runtime_id)
}

fn find_node_in<'a>(node: &'a ElementNode, runtime_id: &str) -> Option<&'a ElementNode> {
    if node.runtime_id == runtime_id {
        return Some(node);
    }
    node.children
        .iter()
        .find_map(|child| find_node_in(child, runtime_id))
}

fn count_occurrences(content: &str, needle: &str) -> usize {
    if needle.is_empty() {
        return 0;
    }
    content.match_indices(needle).count()
}

fn apply_tree_options(mut tree: TreeRead, options: &TreeOptions) -> TreeRead {
    let mut truncated = tree.truncated;
    let mut count = 0usize;
    fn visit(
        node: &mut ElementNode,
        depth: usize,
        options: &TreeOptions,
        count: &mut usize,
        truncated: &mut bool,
    ) {
        if node.unreadable {
            return;
        }
        *count += 1;
        if !options.include_menus && node.role == "Menu" {
            node.children.clear();
        }
        if depth + 1 > options.max_depth as usize {
            if !node.children.is_empty() {
                *truncated = true;
                node.children.clear();
            }
            return;
        }
        let mut kept = Vec::new();
        for mut child in std::mem::take(&mut node.children) {
            if *count >= options.max_elements as usize {
                *truncated = true;
                break;
            }
            visit(&mut child, depth + 1, options, count, truncated);
            kept.push(child);
        }
        node.children = kept;
    }
    visit(&mut tree.root, 0, options, &mut count, &mut truncated);
    tree.truncated = truncated;
    tree.node_count = count;
    tree
}

/// 测试用脚本化 elicitation（按调用顺序弹出预设应答）
pub struct FakeElicitor {
    pub supported: bool,
    pub responses: Mutex<VecDeque<Result<ElicitOutcome, ToolError>>>,
    pub calls: Mutex<Vec<(String, Value)>>,
}

impl FakeElicitor {
    pub fn new(supported: bool, responses: Vec<ElicitOutcome>) -> FakeElicitor {
        FakeElicitor {
            supported,
            responses: Mutex::new(responses.into_iter().map(Ok).collect()),
            calls: Mutex::new(Vec::new()),
        }
    }

    pub fn with_results(
        supported: bool,
        responses: Vec<Result<ElicitOutcome, ToolError>>,
    ) -> FakeElicitor {
        FakeElicitor {
            supported,
            responses: Mutex::new(responses.into()),
            calls: Mutex::new(Vec::new()),
        }
    }

    pub fn allow_session() -> ElicitOutcome {
        ElicitOutcome {
            action: ElicitAction::Accept,
            content: Some(json!({ "decision": "allow_session" })),
        }
    }

    pub fn allow_always() -> ElicitOutcome {
        ElicitOutcome {
            action: ElicitAction::Accept,
            content: Some(json!({ "decision": "allow_always" })),
        }
    }

    pub fn deny() -> ElicitOutcome {
        ElicitOutcome {
            action: ElicitAction::Accept,
            content: Some(json!({ "decision": "deny" })),
        }
    }

    pub fn allow_system_input() -> ElicitOutcome {
        ElicitOutcome {
            action: ElicitAction::Accept,
            content: Some(json!({ "allow": true })),
        }
    }

    pub fn deny_system_input() -> ElicitOutcome {
        ElicitOutcome {
            action: ElicitAction::Accept,
            content: Some(json!({ "allow": false })),
        }
    }

    pub fn call_count(&self) -> usize {
        self.calls.lock().unwrap().len()
    }
}

impl Elicitor for FakeElicitor {
    fn supports_elicitation(&self) -> bool {
        self.supported
    }

    fn elicit(&self, message: &str, requested_schema: &Value) -> Result<ElicitOutcome, ToolError> {
        self.calls
            .lock()
            .unwrap()
            .push((message.to_string(), requested_schema.clone()));
        match self.responses.lock().unwrap().pop_front() {
            Some(result) => result,
            None => Ok(ElicitOutcome::declined()),
        }
    }
}
