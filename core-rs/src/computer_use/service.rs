//! 电脑操控服务层：授权、快照、坐标口径、输入让路、取消与结果组装。
//!
//! 与传输无关：MCP stdio 服务（`server.rs`）与单测都把 [`ToolCall`] 交给
//! [`ComputerUseService::call`]（`specs/072-computer-use/spec.md` FR-003 ～ FR-012）。

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};

pub use super::backend::InputGapEvents;
use super::backend::{
    ActionDispatch, AppEntry, BackendNotification, DesktopBackend, ElementNode, ElementRef,
    HeldInput, InputDispatch, InputRequest, InputRoute, LaunchOutcome, PlatformFacts, Rect,
    Screenshot, SelectTextRequest, WindowEntry, WindowSnapshot,
};
use super::consent::{canonical_app_key, AppDecision, ConsentMode, Elicitor, GrantStore};
use super::error::{self, ToolError};
use super::tools::{
    self, Direction, Modifier, MouseButton, MoveTarget, PasteFormat, PointerTarget, SelectionType,
    ToolCall, TreeOptions, MAX_DIFF_NOTIFICATIONS, MAX_DIFF_SUMMARY_BYTES,
};

// ==================== 配置 ====================

/// 单个场景的输入让路策略
#[derive(Clone, Debug, PartialEq)]
pub struct InputGapPolicy {
    pub enabled: bool,
    pub quiet_ms: u64,
    pub max_wait_ms: u64,
    pub events: InputGapEvents,
}

impl InputGapPolicy {
    fn keyboard(quiet_ms: u64, max_wait_ms: u64) -> InputGapPolicy {
        InputGapPolicy {
            enabled: true,
            quiet_ms,
            max_wait_ms,
            events: InputGapEvents::Keyboard,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct InputGapConfig {
    pub show: InputGapPolicy,
    pub activate: InputGapPolicy,
    pub system_input: InputGapPolicy,
}

impl Default for InputGapConfig {
    fn default() -> InputGapConfig {
        InputGapConfig {
            show: InputGapPolicy::keyboard(500, 2000),
            activate: InputGapPolicy::keyboard(1000, 4000),
            system_input: InputGapPolicy {
                enabled: true,
                quiet_ms: 500,
                max_wait_ms: 1000,
                events: InputGapEvents::All,
            },
        }
    }
}

/// 服务器配置（命令行 + 授权文件里的可选 `inputGap` 覆盖）
#[derive(Clone, Debug)]
pub struct ServerConfig {
    pub consent_mode: ConsentMode,
    pub block_system_input: bool,
    pub config_path: Option<PathBuf>,
    pub input_gap: InputGapConfig,
    /// 单次工具操作的服务器截止时间（默认 30s）
    pub operation_timeout_ms: u64,
    /// 截图最长边（不放大）
    pub screenshot_max_edge: u32,
}

impl Default for ServerConfig {
    fn default() -> ServerConfig {
        ServerConfig {
            consent_mode: ConsentMode::Elicit,
            block_system_input: false,
            config_path: None,
            input_gap: InputGapConfig::default(),
            operation_timeout_ms: 30_000,
            screenshot_max_edge: 1280,
        }
    }
}

impl ServerConfig {
    /// 用授权文件里的可选 `inputGap` 覆盖默认策略
    pub fn apply_input_gap_override(&mut self, override_value: Option<&Value>) {
        let Some(object) = override_value.and_then(Value::as_object) else {
            return;
        };
        if let Some(policy) = object.get("show").and_then(Value::as_object) {
            apply_policy_override(&mut self.input_gap.show, policy);
        }
        if let Some(policy) = object.get("activate").and_then(Value::as_object) {
            apply_policy_override(&mut self.input_gap.activate, policy);
        }
        if let Some(policy) = object.get("systemInput").and_then(Value::as_object) {
            apply_policy_override(&mut self.input_gap.system_input, policy);
        }
    }
}

fn apply_policy_override(policy: &mut InputGapPolicy, object: &Map<String, Value>) {
    if let Some(enabled) = object.get("enabled").and_then(Value::as_bool) {
        policy.enabled = enabled;
    }
    if let Some(quiet) = object.get("quietMs").and_then(Value::as_u64) {
        policy.quiet_ms = quiet;
    }
    if let Some(max_wait) = object.get("maxWaitMs").and_then(Value::as_u64) {
        policy.max_wait_ms = max_wait;
    }
    if let Some(events) = object.get("events").and_then(Value::as_str) {
        if events == "all" {
            policy.events = InputGapEvents::All;
        } else if events == "keyboard" {
            policy.events = InputGapEvents::Keyboard;
        }
    }
}

// ==================== 取消与操作上下文 ====================

/// 单次工具调用的取消标记与截止时间
#[derive(Clone)]
pub struct OpContext {
    flag: Arc<AtomicBool>,
    deadline: Instant,
}

impl OpContext {
    pub fn new(flag: Arc<AtomicBool>, timeout_ms: u64) -> OpContext {
        OpContext {
            flag,
            deadline: Instant::now() + Duration::from_millis(timeout_ms),
        }
    }

    /// 单测默认：永不取消、远未超时
    pub fn never() -> OpContext {
        OpContext {
            flag: Arc::new(AtomicBool::new(false)),
            deadline: Instant::now() + Duration::from_secs(3600),
        }
    }

    pub fn cancel(&self) {
        self.flag.store(true, Ordering::SeqCst);
    }

    pub fn is_canceled(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }

    pub fn flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.flag)
    }

    /// 取消优先于超时（`OPERATION_CANCELED` / `OPERATION_TIMEOUT`）
    pub fn check(&self) -> Result<(), ToolError> {
        if self.flag.load(Ordering::SeqCst) {
            return Err(ToolError::new(
                error::OPERATION_CANCELED,
                "the operation was canceled",
            ));
        }
        if Instant::now() >= self.deadline {
            return Err(ToolError::new(
                error::OPERATION_TIMEOUT,
                "the operation exceeded the server deadline",
            ));
        }
        Ok(())
    }

    /// 可取消的等待：按 10ms 切片检查取消与截止时间
    pub fn sleep(&self, duration: Duration) -> Result<(), ToolError> {
        let end = Instant::now() + duration;
        loop {
            self.check()?;
            let now = Instant::now();
            if now >= end {
                return Ok(());
            }
            let remaining = end - now;
            std::thread::sleep(remaining.min(Duration::from_millis(10)));
        }
    }
}

// ==================== 工具结果 ====================

#[derive(Clone, Debug, PartialEq)]
pub enum ToolOutput {
    Text(String),
    Image {
        mime_type: String,
        data_base64: String,
        text: String,
    },
}

pub type CallResult = Result<ToolOutput, ToolError>;

fn text_output(payload: Value) -> ToolOutput {
    ToolOutput::Text(crate::util::js_json_stringify(&payload))
}

// ==================== 会话状态 ====================

#[derive(Clone, Debug)]
struct SnapshotElement {
    window_id: String,
    runtime_id: String,
    role: String,
    name: String,
    value: Option<String>,
    identifier: Option<String>,
    bounds: Option<Rect>,
    actions: Vec<String>,
}

#[derive(Clone, Debug)]
struct AppSnapshot {
    window_id: String,
    options: TreeOptions,
    tree_text: String,
    truncated: bool,
    has_unreadable_elements: bool,
    node_count: usize,
    entries: HashMap<String, SnapshotElement>,
    runtime_to_element: HashMap<String, String>,
}

#[derive(Clone, Debug)]
struct WindowObservation {
    bounds: Rect,
    width: f64,
    height: f64,
}

#[derive(Default)]
struct SessionState {
    app_handles: HashMap<String, AppEntry>,
    app_keys: HashMap<String, String>,
    app_latest_handle: HashMap<String, String>,
    window_owner: HashMap<String, String>,
    window_entries: HashMap<String, WindowEntry>,
    snapshots: HashMap<String, AppSnapshot>,
    observations: HashMap<String, WindowObservation>,
    screenshots: HashMap<String, WindowObservation>,
    session_app_grants: HashSet<String>,
    session_app_denials: HashSet<String>,
    system_input_approval: Option<bool>,
    held_inputs: Vec<HeldInput>,
    next_app_id: u64,
    next_element_id: u64,
    after_cancel: bool,
}

/// 电脑操控服务（一个 MCP 连接一个实例）
pub struct ComputerUseService {
    backend: Arc<dyn DesktopBackend>,
    config: ServerConfig,
    grants: GrantStore,
    session: SessionState,
}

impl ComputerUseService {
    pub fn new(backend: Arc<dyn DesktopBackend>, mut config: ServerConfig) -> ComputerUseService {
        let grants = match &config.config_path {
            Some(path) => GrantStore::new(path.clone()),
            None => GrantStore::default_path()
                .unwrap_or_else(|_| GrantStore::new(PathBuf::from("permissions.json"))),
        };
        config.apply_input_gap_override(grants.input_gap_config().as_ref());
        ComputerUseService {
            backend,
            config,
            grants,
            session: SessionState::default(),
        }
    }

    pub fn backend(&self) -> &Arc<dyn DesktopBackend> {
        &self.backend
    }

    pub fn config(&self) -> &ServerConfig {
        &self.config
    }

    /// 连接关闭 / 进程退出：按派发逆序释放显式持有的输入
    pub fn shutdown(&mut self) {
        let held = std::mem::take(&mut self.session.held_inputs);
        if held.is_empty() {
            return;
        }
        self.release_held_list(&held);
    }

    fn release_held_list(&mut self, held: &[HeldInput]) {
        // 按派发逆序经正常投递释放；仍失败的交给原生侧兜底（SendInput 键抬起等）
        let mut failed: Vec<HeldInput> = Vec::new();
        for item in held.iter().rev() {
            let request = match item {
                HeldInput::Key {
                    window_id,
                    key,
                    route,
                } => InputRequest::SendKeyEvent {
                    window_id: window_id.clone(),
                    key: key.clone(),
                    down: false,
                    route: *route,
                },
                HeldInput::Mouse {
                    window_id,
                    button,
                    route,
                } => InputRequest::ToggleMouse {
                    window_id: window_id.clone(),
                    button: *button,
                    down: false,
                    route: *route,
                },
            };
            if self.backend.dispatch(&request).is_err() {
                failed.push(item.clone());
            }
        }
        if !failed.is_empty() {
            self.backend.release_held(&failed);
        }
    }

    /// 失败收尾：取消 / 超时时释放持有的输入并让下一次树读取回退完整树
    fn fail(&mut self, error: ToolError) -> CallResult {
        if error.code == error::OPERATION_CANCELED || error.code == error::OPERATION_TIMEOUT {
            let held = std::mem::take(&mut self.session.held_inputs);
            if !held.is_empty() {
                self.release_held_list(&held);
            }
            self.session.after_cancel = true;
        }
        Err(error)
    }

    fn with_held_note(&self, error: ToolError) -> ToolError {
        if self.session.held_inputs.is_empty() {
            return error;
        }
        let held: Vec<String> = self
            .session
            .held_inputs
            .iter()
            .map(|item| item.describe())
            .collect();
        ToolError {
            code: error.code,
            message: format!("{} (held inputs: {})", error.message, held.join(", ")),
        }
    }

    fn success_payload(&self, mut payload: Value) -> CallResult {
        if !self.session.held_inputs.is_empty() {
            if let Some(object) = payload.as_object_mut() {
                object.insert(
                    "held_inputs".to_string(),
                    json!(self
                        .session
                        .held_inputs
                        .iter()
                        .map(|item| item.describe())
                        .collect::<Vec<_>>()),
                );
            }
        }
        Ok(text_output(payload))
    }

    // ==================== 入口 ====================

    /// 执行一次已通过校验的工具调用。
    pub fn call(&mut self, call: ToolCall, elicitor: &dyn Elicitor, ctx: &OpContext) -> CallResult {
        if let Err(error) = ctx.check() {
            return self.fail(error);
        }
        let result = self.dispatch_call(&call, elicitor, ctx);
        match result {
            Ok(output) => Ok(output),
            Err(error) => {
                let error = if error.code == error::OPERATION_CANCELED
                    || error.code == error::OPERATION_TIMEOUT
                {
                    error
                } else {
                    self.with_held_note(error)
                };
                self.fail(error)
            }
        }
    }

    fn dispatch_call(
        &mut self,
        call: &ToolCall,
        elicitor: &dyn Elicitor,
        ctx: &OpContext,
    ) -> CallResult {
        match call {
            ToolCall::Capabilities => self.capabilities(),
            ToolCall::ListApps => self.list_apps(),
            ToolCall::FindApps { query } => self.find_apps(query.as_deref()),
            ToolCall::GetApp { selector } => self.get_app(selector, elicitor, ctx),
            ToolCall::GetWindows { app } => self.get_windows(app, elicitor, ctx),
            ToolCall::LaunchApp { app } => self.launch_app(app, elicitor, ctx),
            ToolCall::ShowWindow { window } => self.show_window(window, elicitor, ctx),
            ToolCall::ActivateApp { app } => self.activate_app(app, elicitor, ctx),
            ToolCall::GetAccessibilityTree { window, options } => {
                self.get_accessibility_tree(window, options, elicitor, ctx)
            }
            ToolCall::Screenshot { window } => self.screenshot(window, elicitor, ctx),
            ToolCall::ListActions { element } => self.list_actions(element, elicitor, ctx),
            ToolCall::GetActionSchema { action } => self.get_action_schema(action),
            ToolCall::Invoke { element } => self.invoke(element, elicitor, ctx),
            ToolCall::PerformAction {
                element,
                action,
                argument,
            } => self.perform_action(element, action, argument.as_ref(), elicitor, ctx),
            ToolCall::SetValue { element, value } => self.set_value(element, value, elicitor, ctx),
            ToolCall::SelectText {
                element,
                text,
                prefix,
                suffix,
                selection_type,
            } => self.select_text(
                element,
                text,
                prefix.as_deref(),
                suffix.as_deref(),
                *selection_type,
                elicitor,
                ctx,
            ),
            ToolCall::Click {
                window,
                target,
                mouse_button,
                click_count,
                modifiers,
                hold_ms,
                normalized,
                use_system_input,
            } => self.click(
                window,
                target,
                *mouse_button,
                *click_count,
                modifiers,
                *hold_ms,
                *normalized,
                *use_system_input,
                elicitor,
                ctx,
            ),
            ToolCall::MouseMove {
                window,
                target,
                normalized,
                use_system_input,
            } => self.mouse_move(
                window,
                target,
                *normalized,
                *use_system_input,
                elicitor,
                ctx,
            ),
            ToolCall::ToggleMouse {
                window,
                mouse_button,
                direction,
                use_system_input,
            } => self.toggle_mouse(
                window,
                *mouse_button,
                *direction,
                *use_system_input,
                elicitor,
                ctx,
            ),
            ToolCall::Drag {
                window,
                from,
                to,
                mouse_button,
                modifiers,
                normalized,
                use_system_input,
            } => self.drag(
                window,
                *from,
                *to,
                *mouse_button,
                modifiers,
                *normalized,
                *use_system_input,
                elicitor,
                ctx,
            ),
            ToolCall::Scroll {
                window,
                x,
                y,
                delta_lines_x,
                delta_lines_y,
                normalized,
            } => self.scroll(
                window,
                *x,
                *y,
                *delta_lines_x,
                *delta_lines_y,
                *normalized,
                elicitor,
                ctx,
            ),
            ToolCall::TypeText { window, text } => self.type_text(window, text, elicitor, ctx),
            ToolCall::Paste {
                window,
                text,
                format,
            } => self.paste(window, text, *format, elicitor, ctx),
            ToolCall::PressKey {
                window,
                key,
                modifiers,
                use_system_input,
            } => self.press_key(window, key, modifiers, *use_system_input, elicitor, ctx),
            ToolCall::SendKeyEvent {
                window,
                key,
                direction,
                use_system_input,
            } => self.send_key_event(window, key, *direction, *use_system_input, elicitor, ctx),
            ToolCall::Wait { ms } => self.wait(*ms, ctx),
        }
    }

    // ==================== 桌面状态与授权 ====================

    /// 交互会话 + 未锁屏检查（`capabilities` / 发现类工具之外的入口都过这里）
    fn ensure_session(&self, check_lock: bool) -> Result<PlatformFacts, ToolError> {
        let facts = self.backend.facts();
        if !facts.interactive {
            return Err(ToolError::new(
                error::SESSION_UNAVAILABLE,
                "no interactive desktop session is available on this machine",
            ));
        }
        if check_lock && facts.session_locked == Some(true) {
            return Err(ToolError::new(
                error::SESSION_LOCKED,
                "the desktop is locked; ask the user to unlock it before any UI action",
            ));
        }
        Ok(facts)
    }

    fn ensure_app_consent(
        &mut self,
        app_handle: &str,
        elicitor: &dyn Elicitor,
        ctx: &OpContext,
    ) -> Result<(), ToolError> {
        let app = self
            .session
            .app_handles
            .get(app_handle)
            .cloned()
            .ok_or_else(|| ToolError::invalid(format!("unknown app handle: {app_handle}")))?;
        let key = self
            .session
            .app_keys
            .get(app_handle)
            .cloned()
            .unwrap_or_else(|| canonical_app_key(&app));
        if self.config.consent_mode == ConsentMode::Allow {
            return Ok(());
        }
        if self.session.session_app_grants.contains(&key) {
            return Ok(());
        }
        if self.session.session_app_denials.contains(&key) {
            return Err(ToolError::new(
                error::APP_ACCESS_DENIED,
                format!("access to app \"{}\" was denied", app.display_name),
            ));
        }
        match self.grants.lookup(&key) {
            Ok(Some(decision)) if decision == "allow" => {
                self.session.session_app_grants.insert(key);
                return Ok(());
            }
            Ok(Some(decision)) if decision == "deny" => {
                self.session.session_app_denials.insert(key);
                return Err(ToolError::new(
                    error::APP_ACCESS_DENIED,
                    format!(
                        "access to app \"{}\" is persistently denied; run mcp-computer-use --revoke to reset",
                        app.display_name
                    ),
                ));
            }
            Ok(_) => {}
            Err(err) => {
                // 授权文件读不出：不隐式放行，也不覆盖文件——继续走 elicitation，
                // 持久化失败只记日志（本次连接允许仍生效）。
                eprintln!("[computer-use] {err}");
            }
        }
        if !elicitor.supports_elicitation() {
            return Err(GrantStore::client_unsupported_error("app"));
        }
        let message = format!(
            "Allow computer use to access the app \"{}\" ({})?",
            app.display_name, app.id
        );
        let outcome = elicitor.elicit(&message, &GrantStore::app_consent_schema())?;
        match GrantStore::parse_app_consent(&outcome) {
            AppDecision::AllowOnce => {
                self.session.session_app_grants.insert(key);
                Ok(())
            }
            AppDecision::AllowAlways => {
                self.session.session_app_grants.insert(key.clone());
                if let Err(err) = self.grants.set(&key, "allow") {
                    eprintln!("[computer-use] {err}");
                }
                Ok(())
            }
            AppDecision::Deny => {
                self.session.session_app_denials.insert(key.clone());
                if let Err(err) = self.grants.set(&key, "deny") {
                    eprintln!("[computer-use] {err}");
                }
                Err(ToolError::new(
                    error::APP_ACCESS_DENIED,
                    format!("access to app \"{}\" was denied", app.display_name),
                ))
            }
            AppDecision::Dismiss => {
                // 取消 / 关闭对话框：本次连接拒绝，不写持久决定
                self.session.session_app_denials.insert(key);
                Err(ToolError::new(
                    error::APP_ACCESS_DENIED,
                    format!("access to app \"{}\" was denied", app.display_name),
                ))
            }
        }
    }

    fn ensure_system_input(
        &mut self,
        elicitor: &dyn Elicitor,
        ctx: &OpContext,
    ) -> Result<(), ToolError> {
        let facts = self.ensure_session(true)?;
        if self.config.block_system_input || !facts.system_input_available {
            return Err(ToolError::new(
                error::SYSTEM_INPUT_UNAVAILABLE,
                "system keyboard / mouse input is disabled or unavailable in this session",
            ));
        }
        if self.config.consent_mode == ConsentMode::Allow {
            return Ok(());
        }
        match self.session.system_input_approval {
            Some(true) => return Ok(()),
            Some(false) => {
                return Err(ToolError::new(
                    error::SYSTEM_INPUT_APPROVAL_REQUIRED,
                    "system input was refused for this connection",
                ))
            }
            None => {}
        }
        if !elicitor.supports_elicitation() {
            self.session.system_input_approval = Some(false);
            return Err(GrantStore::client_unsupported_error("system"));
        }
        let outcome = elicitor.elicit(
            "Allow this computer-use connection to use system keyboard and mouse input?",
            &GrantStore::system_input_schema(),
        )?;
        let allowed = GrantStore::parse_system_input(&outcome);
        self.session.system_input_approval = Some(allowed);
        if allowed {
            Ok(())
        } else {
            Err(ToolError::new(
                error::SYSTEM_INPUT_APPROVAL_REQUIRED,
                "the user refused system keyboard / mouse input for this connection",
            ))
        }
    }

    fn ensure_foreground(&self, window: &WindowSnapshot) -> Result<(), ToolError> {
        if self.backend.facts().session_locked == Some(true) {
            return Err(ToolError::new(
                error::SESSION_LOCKED,
                "the desktop is locked; ask the user to unlock it",
            ));
        }
        if !self.backend.window_exists(&window.window_id) {
            return Err(ToolError::new(
                error::WINDOW_NOT_FOUND,
                format!("window {} no longer exists", window.window_id),
            ));
        }
        let current = self.backend.window_info(&window.window_id).map_err(|_| {
            ToolError::new(
                error::WINDOW_NOT_FOUND,
                format!("window {} no longer exists", window.window_id),
            )
        })?;
        if !current.is_foreground {
            return Err(ToolError::new(
                error::FOREGROUND_REQUIRED,
                "system input requires the target window in the foreground; use activate_app (level 2) first",
            ));
        }
        Ok(())
    }

    /// 输入让路检查（`FR-007`）：安静期 → 取桌面队列 → 最终确认。
    fn perform_input_gap(&self, policy: &InputGapPolicy, ctx: &OpContext) -> Result<(), ToolError> {
        if !policy.enabled {
            return Ok(());
        }
        let deadline = Instant::now() + Duration::from_millis(policy.max_wait_ms);
        loop {
            ctx.check()?;
            let age = self.backend.last_input_age_ms(policy.events);
            let quiet = match age {
                Some(age) => age >= policy.quiet_ms,
                None => false,
            };
            if quiet {
                if self.backend.acquire_desktop_queue().is_err() {
                    return Err(ToolError::new(
                        error::DESKTOP_QUEUE_TIMEOUT,
                        "could not acquire the desktop input queue",
                    ));
                }
                match self.backend.last_input_age_ms(policy.events) {
                    Some(age) if age >= policy.quiet_ms => return Ok(()),
                    Some(_) => {
                        if Instant::now() >= deadline {
                            return Err(ToolError::new(
                                error::USER_ACTIVE,
                                "the user is still interacting with the desktop",
                            ));
                        }
                    }
                    None => {
                        return Err(ToolError::new(
                            error::INPUT_GAP_TIMEOUT,
                            "could not confirm a user input gap before the deadline",
                        ));
                    }
                }
            } else {
                if Instant::now() >= deadline {
                    if age.is_none() {
                        return Err(ToolError::new(
                            error::INPUT_GAP_TIMEOUT,
                            "could not confirm a user input gap before the deadline",
                        ));
                    }
                    return Err(ToolError::new(
                        error::USER_ACTIVE,
                        "the user is still interacting with the desktop",
                    ));
                }
            }
            ctx.sleep(Duration::from_millis(10))?;
        }
    }

    // ==================== 能力与发现（FR-003） ====================

    fn capabilities(&self) -> CallResult {
        let facts = self.ensure_session(false)?;
        let payload = json!({
            "platform": facts.platform,
            "app_level_accessibility": facts.app_level_accessibility,
            "keyboard_scopes": facts.keyboard_scopes,
            "system_input": facts.system_input_available && !self.config.block_system_input,
            "session_locked": facts.session_locked,
            "screen_capture_available": facts.screen_capture_available,
            "elevated": facts.elevated,
            "methods": tools::TOOL_NAMES,
            "coordinate_space": "screenshot-pixels",
            "browser": false,
        });
        self.success_payload(payload)
    }

    fn list_apps(&self) -> CallResult {
        self.ensure_session(false)?;
        let apps = self.backend.list_apps()?;
        let payload = json!({ "apps": apps.iter().map(app_json).collect::<Vec<_>>() });
        self.success_payload(payload)
    }

    fn find_apps(&self, query: Option<&str>) -> CallResult {
        self.ensure_session(false)?;
        let apps = self.backend.find_apps(query)?;
        let payload = json!({
            "query": query,
            "apps": apps.iter().map(app_json).collect::<Vec<_>>(),
        });
        self.success_payload(payload)
    }

    fn get_app(&mut self, selector: &str, elicitor: &dyn Elicitor, ctx: &OpContext) -> CallResult {
        self.ensure_session(true)?;
        let mut app = self.backend.resolve_app(selector)?;
        let handle = self.allocate_app_handle(&app);
        // 先授权（授权询问发生在任何启动 / 访问之前）
        if let Err(error) = self.ensure_app_consent(&handle, elicitor, ctx) {
            self.session.app_handles.remove(&handle);
            return Err(error);
        }
        ctx.check()?;
        let mut launched = false;
        if !app.is_running {
            let outcome = self.backend.launch_app(&app)?;
            launched = outcome.dispatched;
            app.is_running = true;
            self.session.app_handles.insert(handle.clone(), app.clone());
        }
        let payload = json!({
            "app": handle,
            "id": app.id,
            "identity": app.identity,
            "display_name": app.display_name,
            "is_running": app.is_running || launched,
            "launched": launched,
        });
        self.success_payload(payload)
    }

    fn allocate_app_handle(&mut self, app: &AppEntry) -> String {
        let key = canonical_app_key(app);
        if let Some(existing) = self.session.app_latest_handle.get(&key) {
            if self.session.app_handles.contains_key(existing) {
                return existing.clone();
            }
        }
        self.session.next_app_id += 1;
        let handle = format!("app-{}", self.session.next_app_id);
        self.session.app_handles.insert(handle.clone(), app.clone());
        self.session.app_keys.insert(handle.clone(), key.clone());
        self.session.app_latest_handle.insert(key, handle.clone());
        handle
    }

    fn app_entry(&self, handle: &str) -> Result<AppEntry, ToolError> {
        self.session
            .app_handles
            .get(handle)
            .cloned()
            .ok_or_else(|| ToolError::invalid(format!("unknown app handle: {handle}")))
    }

    fn get_windows(
        &mut self,
        app_handle: &str,
        elicitor: &dyn Elicitor,
        ctx: &OpContext,
    ) -> CallResult {
        self.ensure_session(true)?;
        let app = self.app_entry(app_handle)?;
        self.ensure_app_consent(app_handle, elicitor, ctx)?;
        ctx.check()?;
        let listed = self.backend.list_windows(&app)?;
        let key = canonical_app_key(&app);
        let mut merged: Vec<WindowEntry> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        for entry in listed {
            seen.insert(entry.window_id.clone());
            self.session
                .window_owner
                .insert(entry.window_id.clone(), app_handle.to_string());
            self.session
                .window_entries
                .insert(entry.window_id.clone(), entry.clone());
            merged.push(entry);
        }
        // 已接纳的窗口句柄在窗口存在期间保留（含隐藏窗口）
        let previously: Vec<String> = self.session.window_entries.keys().cloned().collect();
        for window_id in previously {
            if seen.contains(&window_id) {
                continue;
            }
            let Some(owner) = self.session.window_owner.get(&window_id) else {
                continue;
            };
            let owner_key = self
                .session
                .app_keys
                .get(owner)
                .cloned()
                .unwrap_or_default();
            if owner_key != key {
                continue;
            }
            if let Ok(info) = self.backend.window_info(&window_id) {
                let entry = WindowEntry {
                    window_id: info.window_id.clone(),
                    app_name: info.app_name.clone(),
                    title: info.title.clone(),
                    bounds: info.bounds,
                    is_on_screen: info.is_visible && !info.is_minimized,
                    on_current_space: Some(true),
                };
                self.session
                    .window_owner
                    .insert(window_id.clone(), app_handle.to_string());
                self.session.window_entries.insert(window_id, entry.clone());
                merged.push(entry);
            } else {
                self.session.window_entries.remove(&window_id);
                self.session.window_owner.remove(&window_id);
            }
        }
        let payload = json!({
            "app": app_handle,
            "windows": merged.iter().map(window_json).collect::<Vec<_>>(),
        });
        self.success_payload(payload)
    }

    /// 解析窗口句柄：必须属于已接纳的应用句柄，窗口仍存在。
    fn resolve_window(&mut self, window_id: &str) -> Result<(String, WindowSnapshot), ToolError> {
        let owner = self
            .session
            .window_owner
            .get(window_id)
            .cloned()
            .ok_or_else(|| {
                ToolError::new(
                    error::WINDOW_NOT_FOUND,
                    format!("window not found: {window_id}"),
                )
            })?;
        let snapshot = self.backend.window_info(window_id).map_err(|_| {
            ToolError::new(
                error::WINDOW_NOT_FOUND,
                format!("window {window_id} no longer exists"),
            )
        })?;
        Ok((owner, snapshot))
    }

    // ==================== 窗口生命周期（FR-007） ====================

    fn launch_app(
        &mut self,
        app_handle: &str,
        elicitor: &dyn Elicitor,
        ctx: &OpContext,
    ) -> CallResult {
        self.ensure_session(true)?;
        let app = self.app_entry(app_handle)?;
        self.ensure_app_consent(app_handle, elicitor, ctx)?;
        ctx.check()?;
        let outcome: LaunchOutcome = self.backend.launch_app(&app)?;
        let payload = json!({
            "dispatched": outcome.dispatched,
            "window_id": outcome.window_id,
            "foreground_changed": outcome.foreground_changed,
        });
        self.success_payload(payload)
    }

    fn show_window(
        &mut self,
        window_id: &str,
        elicitor: &dyn Elicitor,
        ctx: &OpContext,
    ) -> CallResult {
        self.ensure_session(true)?;
        let (owner, _) = self.resolve_window(window_id)?;
        self.ensure_app_consent(&owner, elicitor, ctx)?;
        let policy = self.config.input_gap.show.clone();
        self.perform_input_gap(&policy, ctx)?;
        ctx.check()?;
        let dispatch = self.backend.show_window(window_id)?;
        let payload = json!({
            "dispatched": dispatch.dispatched,
            "window_id": window_id,
            "foreground_changed": dispatch.foreground_changed,
        });
        self.success_payload(payload)
    }

    fn default_window_for_app(&self, app: &AppEntry) -> Result<String, ToolError> {
        let windows = self.backend.list_windows(app)?;
        if let Some(foreground) = self.backend.foreground_window_id() {
            if windows.iter().any(|window| window.window_id == foreground) {
                return Ok(foreground);
            }
        }
        let candidates: Vec<&WindowEntry> = windows
            .iter()
            .filter(|window| window.is_on_screen)
            .collect();
        let pool: Vec<&WindowEntry> = if candidates.is_empty() {
            windows.iter().collect()
        } else {
            candidates
        };
        match pool.len() {
            0 => Err(ToolError::new(
                error::WINDOW_NOT_FOUND,
                format!("app \"{}\" has no window to activate", app.display_name),
            )),
            1 => Ok(pool[0].window_id.clone()),
            _ => Err(ToolError::new(
                error::AMBIGUOUS_WINDOW,
                format!(
                    "app \"{}\" has {} candidate windows; select one explicitly",
                    app.display_name,
                    pool.len()
                ),
            )),
        }
    }

    fn activate_app(
        &mut self,
        app_handle: &str,
        elicitor: &dyn Elicitor,
        ctx: &OpContext,
    ) -> CallResult {
        self.ensure_session(true)?;
        let app = self.app_entry(app_handle)?;
        self.ensure_app_consent(app_handle, elicitor, ctx)?;
        let window_id = self.default_window_for_app(&app)?;
        let policy = self.config.input_gap.activate.clone();
        self.perform_input_gap(&policy, ctx)?;
        ctx.check()?;
        let dispatch = self.backend.activate_window(&window_id)?;
        let payload = json!({
            "dispatched": dispatch.dispatched,
            "window_id": window_id,
            "foreground_changed": dispatch.foreground_changed,
        });
        self.success_payload(payload)
    }

    // ==================== 内容读取（FR-004） ====================

    fn get_accessibility_tree(
        &mut self,
        window_id: &str,
        options: &TreeOptions,
        elicitor: &dyn Elicitor,
        ctx: &OpContext,
    ) -> CallResult {
        self.ensure_session(true)?;
        let (owner, window) = self.resolve_window(window_id)?;
        self.ensure_app_consent(&owner, elicitor, ctx)?;
        ctx.check()?;
        let previous = self.session.snapshots.get(&owner).cloned();
        let read = match self.backend.read_tree(&window, options) {
            Ok(read) => read,
            Err(err) => {
                // 读取失败使旧快照与旧元素 ID 失效
                self.session.snapshots.remove(&owner);
                if err.code == error::OPERATION_CANCELED || err.code == error::OPERATION_TIMEOUT {
                    self.session.after_cancel = true;
                }
                return Err(err);
            }
        };
        let notifications = self.backend.take_notifications(window_id);
        let snapshot = self.build_snapshot(window_id, options, &read);
        self.session.observations.insert(
            window_id.to_string(),
            WindowObservation {
                bounds: window.bounds,
                width: window.bounds.width,
                height: window.bounds.height,
            },
        );
        let after_cancel = self.session.after_cancel;
        self.session.after_cancel = false;

        if options.show_diff {
            if let Some(reason) = diff_fallback_reason(
                previous.as_ref(),
                &snapshot,
                options,
                &notifications,
                after_cancel,
            ) {
                let payload = full_tree_payload(&snapshot, Some(reason));
                self.session.snapshots.insert(owner, snapshot);
                return self.success_payload(payload);
            }
            if let Some(previous) = previous.as_ref() {
                let changes = build_diff(previous, &snapshot, &notifications);
                let payload = json!({
                    "mode": "diff",
                    "window_id": window_id,
                    "changes": changes,
                    "truncated": snapshot.truncated,
                    "has_unreadable_elements": snapshot.has_unreadable_elements,
                });
                let size = crate::util::js_json_stringify(&payload).len();
                if size <= MAX_DIFF_SUMMARY_BYTES {
                    self.session.snapshots.insert(owner, snapshot);
                    return self.success_payload(payload);
                }
                let payload = full_tree_payload(&snapshot, Some("summary_too_large"));
                self.session.snapshots.insert(owner, snapshot);
                return self.success_payload(payload);
            }
        }

        let payload = full_tree_payload(&snapshot, None);
        self.session.snapshots.insert(owner, snapshot);
        self.success_payload(payload)
    }

    fn build_snapshot(
        &mut self,
        window_id: &str,
        options: &TreeOptions,
        read: &super::backend::TreeRead,
    ) -> AppSnapshot {
        let mut snapshot = AppSnapshot {
            window_id: window_id.to_string(),
            options: options.clone(),
            tree_text: String::new(),
            truncated: read.truncated,
            has_unreadable_elements: read.has_unreadable_elements,
            node_count: 0,
            entries: HashMap::new(),
            runtime_to_element: HashMap::new(),
        };
        let mut lines: Vec<String> = Vec::new();
        self.collect_tree(&read.root, 0, options, &mut snapshot, &mut lines);
        snapshot.tree_text = lines.join("\n");
        snapshot
    }

    fn collect_tree(
        &mut self,
        node: &ElementNode,
        depth: usize,
        options: &TreeOptions,
        snapshot: &mut AppSnapshot,
        lines: &mut Vec<String>,
    ) {
        let indent = "  ".repeat(depth);
        if node.unreadable {
            snapshot.has_unreadable_elements = true;
            lines.push(format!(
                "{indent}[unreadable] (cannot enumerate this branch)"
            ));
            return;
        }
        snapshot.node_count += 1;
        self.session.next_element_id += 1;
        let element_id = format!("el-{}", self.session.next_element_id);
        let mut line = format!(
            "{indent}[{element_id}] {} \"{}\"",
            node.role,
            escape_text(&node.name)
        );
        if let Some(value) = &node.value {
            if !node.is_password {
                line.push_str(&format!(" value=\"{}\"", escape_text(value)));
            }
        }
        if options.details {
            if let Some(identifier) = &node.identifier {
                line.push_str(&format!(" id=\"{}\"", escape_text(identifier)));
            }
            if let Some(bounds) = node.bounds {
                line.push_str(&format!(
                    " bounds=\"{},{},{},{}\"",
                    bounds.x.round() as i64,
                    bounds.y.round() as i64,
                    bounds.width.round() as i64,
                    bounds.height.round() as i64
                ));
            }
            if !node.actions.is_empty() {
                line.push_str(&format!(" actions=[{}]", node.actions.join(",")));
            }
            if node.is_password {
                line.push_str(" password=true");
            }
        }
        lines.push(line);

        snapshot.entries.insert(
            element_id.clone(),
            SnapshotElement {
                window_id: snapshot.window_id.clone(),
                runtime_id: node.runtime_id.clone(),
                role: node.role.clone(),
                name: node.name.clone(),
                value: node.value.clone(),
                identifier: node.identifier.clone(),
                bounds: node.bounds,
                actions: node.actions.clone(),
            },
        );
        snapshot
            .runtime_to_element
            .insert(node.runtime_id.clone(), element_id);

        if depth + 1 > options.max_depth as usize {
            if !node.children.is_empty() {
                snapshot.truncated = true;
            }
            return;
        }
        for child in &node.children {
            if snapshot.node_count >= options.max_elements as usize {
                snapshot.truncated = true;
                break;
            }
            self.collect_tree(child, depth + 1, options, snapshot, lines);
        }
    }

    fn screenshot(
        &mut self,
        window_id: &str,
        elicitor: &dyn Elicitor,
        ctx: &OpContext,
    ) -> CallResult {
        self.ensure_session(true)?;
        let (owner, window) = self.resolve_window(window_id)?;
        self.ensure_app_consent(&owner, elicitor, ctx)?;
        let facts = self.backend.facts();
        if !facts.screen_capture_available {
            return Err(ToolError::new(
                error::SESSION_UNAVAILABLE,
                "screen capture is not available in this session",
            ));
        }
        ctx.check()?;
        let shot: Screenshot = self
            .backend
            .capture_window(&window, self.config.screenshot_max_edge)?;
        ctx.check()?;
        let max_edge = shot.width.max(shot.height);
        if max_edge == 0 || max_edge > self.config.screenshot_max_edge {
            return Err(ToolError::new(
                error::UNSUPPORTED_METHOD,
                format!(
                    "captured image edge {max_edge} exceeds the {} px limit",
                    self.config.screenshot_max_edge
                ),
            ));
        }
        if shot.bytes.len() as u64 > crate::tools::READ_MAX_IMAGE_BYTES {
            return Err(ToolError::new(
                error::UNSUPPORTED_METHOD,
                format!(
                    "captured image is {} bytes (max {})",
                    shot.bytes.len(),
                    crate::tools::READ_MAX_IMAGE_BYTES
                ),
            ));
        }
        if let Some(reason) = crate::tools::image_validation_failure(&shot.bytes, "image/png") {
            return Err(ToolError::new(
                error::UNSUPPORTED_METHOD,
                format!("captured image is not a valid PNG ({reason})"),
            ));
        }
        match png_dimensions(&shot.bytes) {
            Some((width, height)) if width == shot.width && height == shot.height => {}
            _ => {
                return Err(ToolError::new(
                    error::UNSUPPORTED_METHOD,
                    "captured image dimensions do not match the PNG header",
                ))
            }
        }
        let observation = WindowObservation {
            bounds: window.bounds,
            width: shot.width as f64,
            height: shot.height as f64,
        };
        self.session
            .observations
            .insert(window_id.to_string(), observation.clone());
        self.session
            .screenshots
            .insert(window_id.to_string(), observation);
        let meta = crate::util::js_json_stringify(&json!({
            "window_id": window_id,
            "width": shot.width,
            "height": shot.height,
        }));
        Ok(ToolOutput::Image {
            mime_type: "image/png".to_string(),
            data_base64: crate::tools::base64_encode(&shot.bytes),
            text: self.apply_held_note_text(meta),
        })
    }

    fn apply_held_note_text(&self, text: String) -> String {
        if self.session.held_inputs.is_empty() {
            return text;
        }
        let held: Vec<String> = self
            .session
            .held_inputs
            .iter()
            .map(|item| item.describe())
            .collect();
        format!("{text}\nheld_inputs: {}", held.join(", "))
    }

    // ==================== 元素操作（FR-005） ====================

    /// 元素 ID → 所属应用句柄与元素信息；旧快照 / 未知 ID 一律 `STALE_SNAPSHOT`
    fn resolve_element(
        &mut self,
        element_id: &str,
        elicitor: &dyn Elicitor,
        ctx: &OpContext,
    ) -> Result<(String, SnapshotElement), ToolError> {
        let mut found: Option<(String, SnapshotElement)> = None;
        for (app_handle, snapshot) in &self.session.snapshots {
            if let Some(entry) = snapshot.entries.get(element_id) {
                found = Some((app_handle.clone(), entry.clone()));
                break;
            }
        }
        let Some((owner, entry)) = found else {
            return Err(ToolError::new(
                error::STALE_SNAPSHOT,
                format!("element {element_id} is not part of the latest tree snapshot; re-read the tree"),
            ));
        };
        self.ensure_app_consent(&owner, elicitor, ctx)?;
        // 窗口已关闭时元素也失效
        if !self.backend.window_exists(&entry.window_id) {
            return Err(ToolError::new(
                error::STALE_SNAPSHOT,
                format!(
                    "window {} for element {element_id} no longer exists",
                    entry.window_id
                ),
            ));
        }
        Ok((owner, entry))
    }

    fn list_actions(
        &mut self,
        element_id: &str,
        elicitor: &dyn Elicitor,
        ctx: &OpContext,
    ) -> CallResult {
        self.ensure_session(true)?;
        let (_, entry) = self.resolve_element(element_id, elicitor, ctx)?;
        let payload = json!({
            "element": element_id,
            "actions": entry.actions,
        });
        self.success_payload(payload)
    }

    fn get_action_schema(&self, action: &str) -> CallResult {
        match tools::action_argument_schema(action) {
            Some(schema) => self.success_payload(json!({
                "action": action,
                "argument": schema,
            })),
            None => Err(ToolError::new(
                error::UNSUPPORTED_METHOD,
                format!("unknown UI Automation action: {action}"),
            )),
        }
    }

    fn invoke(&mut self, element_id: &str, elicitor: &dyn Elicitor, ctx: &OpContext) -> CallResult {
        self.ensure_session(true)?;
        let (owner, entry) = self.resolve_element(element_id, elicitor, ctx)?;
        let _ = owner;
        ctx.check()?;
        let reference = ElementRef {
            window_id: entry.window_id.clone(),
            runtime_id: entry.runtime_id.clone(),
        };
        let dispatch: ActionDispatch = self.backend.invoke_default(&reference)?;
        ctx.check()?;
        self.action_payload(dispatch)
    }

    fn perform_action(
        &mut self,
        element_id: &str,
        action: &str,
        argument: Option<&Value>,
        elicitor: &dyn Elicitor,
        ctx: &OpContext,
    ) -> CallResult {
        self.ensure_session(true)?;
        let (_, entry) = self.resolve_element(element_id, elicitor, ctx)?;
        if !entry.actions.iter().any(|candidate| candidate == action) {
            return Err(ToolError::new(
                error::UNSUPPORTED_METHOD,
                format!("element {element_id} does not declare action \"{action}\""),
            ));
        }
        ctx.check()?;
        let reference = ElementRef {
            window_id: entry.window_id.clone(),
            runtime_id: entry.runtime_id.clone(),
        };
        let dispatch = self.backend.perform_action(&reference, action, argument)?;
        ctx.check()?;
        self.action_payload(dispatch)
    }

    fn set_value(
        &mut self,
        element_id: &str,
        value: &Value,
        elicitor: &dyn Elicitor,
        ctx: &OpContext,
    ) -> CallResult {
        self.ensure_session(true)?;
        let (_, entry) = self.resolve_element(element_id, elicitor, ctx)?;
        ctx.check()?;
        let reference = ElementRef {
            window_id: entry.window_id.clone(),
            runtime_id: entry.runtime_id.clone(),
        };
        let dispatch = self.backend.set_value(&reference, value)?;
        ctx.check()?;
        self.action_payload(dispatch)
    }

    fn select_text(
        &mut self,
        element_id: &str,
        text: &str,
        prefix: Option<&str>,
        suffix: Option<&str>,
        selection_type: SelectionType,
        elicitor: &dyn Elicitor,
        ctx: &OpContext,
    ) -> CallResult {
        self.ensure_session(true)?;
        let (_, entry) = self.resolve_element(element_id, elicitor, ctx)?;
        ctx.check()?;
        let reference = ElementRef {
            window_id: entry.window_id.clone(),
            runtime_id: entry.runtime_id.clone(),
        };
        let request = SelectTextRequest {
            text: text.to_string(),
            prefix: prefix.map(|value| value.to_string()),
            suffix: suffix.map(|value| value.to_string()),
            selection_type,
        };
        let dispatch = self.backend.select_text(&reference, &request)?;
        ctx.check()?;
        let payload = json!({
            "dispatched": dispatch.dispatched,
            "foreground_changed": dispatch.foreground_changed,
            "selection_type": match selection_type {
                SelectionType::Text => "text",
                SelectionType::CursorBefore => "cursor_before",
                SelectionType::CursorAfter => "cursor_after",
            },
            "text": text,
            "context": {
                "prefix": prefix,
                "suffix": suffix,
            },
        });
        self.success_payload(payload)
    }

    fn action_payload(&self, dispatch: ActionDispatch) -> CallResult {
        self.success_payload(json!({
            "dispatched": dispatch.dispatched,
            "foreground_changed": dispatch.foreground_changed,
        }))
    }

    // ==================== 坐标解析（FR-006） ====================

    /// 把元素或坐标解析成窗口本地像素（截图像素空间）；同时完成遮挡与窗口变化校验。
    fn resolve_point(
        &mut self,
        window: &WindowSnapshot,
        element: Option<&str>,
        x: Option<f64>,
        y: Option<f64>,
        normalized: bool,
        elicitor: &dyn Elicitor,
        ctx: &OpContext,
    ) -> Result<(f64, f64), ToolError> {
        let window_id = window.window_id.as_str();
        if let Some(element_id) = element {
            let (_, entry) = self.resolve_element(element_id, elicitor, ctx)?;
            if entry.window_id != window_id {
                return Err(ToolError::new(
                    error::STALE_SNAPSHOT,
                    format!(
                        "element {element_id} belongs to window {}, not {window_id}; re-read the tree of this window",
                        entry.window_id
                    ),
                ));
            }
            let Some(bounds) = entry.bounds else {
                return Err(ToolError::new(
                    error::UNSUPPORTED_METHOD,
                    format!("element {element_id} has no bounds to target"),
                ));
            };
            let (cx, cy) = bounds.center();
            let local_x = cx - window.bounds.x;
            let local_y = cy - window.bounds.y;
            self.check_obscured(window, local_x, local_y)?;
            return Ok((local_x, local_y));
        }
        let (x, y) = match (x, y) {
            (Some(x), Some(y)) => (x, y),
            _ => {
                return Err(ToolError::invalid(
                    "provide either an element or both x and y".to_string(),
                ))
            }
        };
        let (local_x, local_y) = if normalized {
            let Some(observation) = self.session.observations.get(window_id).cloned() else {
                return Err(ToolError::new(
                    error::SCREENSHOT_REQUIRED,
                    "the window has not been observed yet; call screenshot or get_accessibility_tree first",
                ));
            };
            if observation.bounds != window.bounds {
                return Err(ToolError::new(
                    error::WINDOW_CHANGED,
                    "the window moved or resized after the last observation; re-observe first",
                ));
            }
            let px = ((x / 1000.0) * observation.width).floor();
            let py = ((y / 1000.0) * observation.height).floor();
            (
                px.clamp(0.0, (observation.width - 1.0).max(0.0)),
                py.clamp(0.0, (observation.height - 1.0).max(0.0)),
            )
        } else {
            let Some(shot) = self.session.screenshots.get(window_id).cloned() else {
                return Err(ToolError::new(
                    error::SCREENSHOT_REQUIRED,
                    "no screenshot of this window yet; call screenshot before using pixel coordinates",
                ));
            };
            if shot.bounds != window.bounds {
                return Err(ToolError::new(
                    error::WINDOW_CHANGED,
                    "the window moved or resized after the last screenshot; take a new screenshot",
                ));
            }
            if x >= shot.width || y >= shot.height {
                return Err(ToolError::invalid(format!(
                    "coordinate ({x}, {y}) is outside the {:.0}x{:.0} screenshot",
                    shot.width, shot.height
                )));
            }
            (x, y)
        };
        self.check_obscured(window, local_x, local_y)?;
        Ok((local_x, local_y))
    }

    fn check_obscured(&self, window: &WindowSnapshot, x: f64, y: f64) -> Result<(), ToolError> {
        if self.backend.is_obscured(window, x, y)? {
            return Err(ToolError::new(
                error::WINDOW_OBSCURED,
                format!(
                    "target point ({}, {}) of window {} is covered by another window or system UI",
                    x.round(),
                    y.round(),
                    window.window_id
                ),
            ));
        }
        Ok(())
    }

    // ==================== 指针 / 键盘（FR-006） ====================

    fn prepare_route(
        &mut self,
        window: &WindowSnapshot,
        route: InputRoute,
        elicitor: &dyn Elicitor,
        ctx: &OpContext,
    ) -> Result<(), ToolError> {
        if route == InputRoute::SystemInput {
            self.ensure_foreground(window)?;
            self.ensure_system_input(elicitor, ctx)?;
            let policy = self.config.input_gap.system_input.clone();
            self.perform_input_gap(&policy, ctx)?;
        }
        ctx.check()
    }

    fn dispatch_input(
        &mut self,
        request: &InputRequest,
        ctx: &OpContext,
    ) -> Result<InputDispatch, ToolError> {
        ctx.check()?;
        let result = self.backend.dispatch(request)?;
        ctx.check()?;
        Ok(result)
    }

    #[allow(clippy::too_many_arguments)]
    fn click(
        &mut self,
        window_id: &str,
        target: &PointerTarget,
        mouse_button: MouseButton,
        click_count: u32,
        modifiers: &[Modifier],
        hold_ms: u64,
        normalized: bool,
        use_system_input: bool,
        elicitor: &dyn Elicitor,
        ctx: &OpContext,
    ) -> CallResult {
        self.ensure_session(true)?;
        let (owner, window) = self.resolve_window(window_id)?;
        self.ensure_app_consent(&owner, elicitor, ctx)?;
        let (element, x, y) = match target {
            PointerTarget::Element(element) => (Some(element.as_str()), None, None),
            PointerTarget::Point { x, y } => (None, Some(*x), Some(*y)),
        };
        let (px, py) = self.resolve_point(&window, element, x, y, normalized, elicitor, ctx)?;
        let route = if use_system_input {
            InputRoute::SystemInput
        } else {
            InputRoute::WindowMessages
        };
        self.prepare_route(&window, route, elicitor, ctx)?;
        let request = InputRequest::Click {
            window_id: window_id.to_string(),
            x: px,
            y: py,
            button: mouse_button,
            click_count,
            modifiers: modifiers.to_vec(),
            hold_ms,
            route,
        };
        let dispatch = self.dispatch_input(&request, ctx)?;
        let payload = json!({
            "dispatched": true,
            "window_id": window_id,
            "x": px,
            "y": py,
            "mouse_button": mouse_button.as_str(),
            "click_count": click_count,
            "modifiers": modifiers.iter().map(|m| m.as_str()).collect::<Vec<_>>(),
            "route": dispatch.route.as_str(),
            "pointer_moved": dispatch.pointer_moved,
        });
        self.success_payload(payload)
    }

    fn mouse_move(
        &mut self,
        window_id: &str,
        target: &MoveTarget,
        normalized: bool,
        use_system_input: bool,
        elicitor: &dyn Elicitor,
        ctx: &OpContext,
    ) -> CallResult {
        self.ensure_session(true)?;
        let (owner, window) = self.resolve_window(window_id)?;
        self.ensure_app_consent(&owner, elicitor, ctx)?;
        let route = if use_system_input {
            InputRoute::SystemInput
        } else {
            InputRoute::WindowMessages
        };
        let request = match target {
            MoveTarget::MoveBy { dx, dy } => InputRequest::MoveBy {
                window_id: window_id.to_string(),
                dx: *dx,
                dy: *dy,
                route,
            },
            MoveTarget::Element(element) => {
                let (px, py) = self.resolve_point(
                    &window,
                    Some(element),
                    None,
                    None,
                    normalized,
                    elicitor,
                    ctx,
                )?;
                InputRequest::MoveTo {
                    window_id: window_id.to_string(),
                    x: px,
                    y: py,
                    route,
                }
            }
            MoveTarget::Point { x, y } => {
                let (px, py) = self.resolve_point(
                    &window,
                    None,
                    Some(*x),
                    Some(*y),
                    normalized,
                    elicitor,
                    ctx,
                )?;
                InputRequest::MoveTo {
                    window_id: window_id.to_string(),
                    x: px,
                    y: py,
                    route,
                }
            }
        };
        self.prepare_route(&window, route, elicitor, ctx)?;
        let dispatch = self.dispatch_input(&request, ctx)?;
        let payload = json!({
            "dispatched": true,
            "route": dispatch.route.as_str(),
            "pointer_moved": dispatch.pointer_moved,
        });
        self.success_payload(payload)
    }

    fn toggle_mouse(
        &mut self,
        window_id: &str,
        mouse_button: MouseButton,
        direction: Direction,
        use_system_input: bool,
        elicitor: &dyn Elicitor,
        ctx: &OpContext,
    ) -> CallResult {
        self.ensure_session(true)?;
        let (owner, window) = self.resolve_window(window_id)?;
        self.ensure_app_consent(&owner, elicitor, ctx)?;
        match direction {
            Direction::Down => {
                let route = if use_system_input {
                    InputRoute::SystemInput
                } else {
                    InputRoute::WindowMessages
                };
                self.prepare_route(&window, route, elicitor, ctx)?;
                let request = InputRequest::ToggleMouse {
                    window_id: window_id.to_string(),
                    button: mouse_button,
                    down: true,
                    route,
                };
                let dispatch = self.dispatch_input(&request, ctx)?;
                self.session.held_inputs.push(HeldInput::Mouse {
                    window_id: window_id.to_string(),
                    button: mouse_button,
                    route,
                });
                let payload = json!({
                    "dispatched": true,
                    "direction": "down",
                    "mouse_button": mouse_button.as_str(),
                    "route": dispatch.route.as_str(),
                });
                self.success_payload(payload)
            }
            Direction::Up => {
                // 抬起沿用按下时的窗口与投递方式；没有对应按下不隐式补
                let index = self
                    .session
                    .held_inputs
                    .iter()
                    .rposition(|item| {
                        matches!(
                            item,
                            HeldInput::Mouse { window_id: held_window, button, .. }
                                if held_window == window_id && *button == mouse_button
                        )
                    })
                    .ok_or_else(|| {
                        ToolError::invalid(format!(
                            "toggle_mouse: no matching held down for {} in window {window_id}",
                            mouse_button.as_str()
                        ))
                    })?;
                let held = self.session.held_inputs.remove(index);
                let (held_window, route) = match held {
                    HeldInput::Mouse {
                        window_id, route, ..
                    } => (window_id, route),
                    HeldInput::Key { .. } => unreachable!("index matched a mouse entry"),
                };
                let request = InputRequest::ToggleMouse {
                    window_id: held_window.clone(),
                    button: mouse_button,
                    down: false,
                    route,
                };
                let dispatch = self.dispatch_input(&request, ctx)?;
                let payload = json!({
                    "dispatched": true,
                    "direction": "up",
                    "mouse_button": mouse_button.as_str(),
                    "window_id": held_window,
                    "route": dispatch.route.as_str(),
                });
                self.success_payload(payload)
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn drag(
        &mut self,
        window_id: &str,
        from: (f64, f64),
        to: (f64, f64),
        mouse_button: MouseButton,
        modifiers: &[Modifier],
        normalized: bool,
        use_system_input: bool,
        elicitor: &dyn Elicitor,
        ctx: &OpContext,
    ) -> CallResult {
        self.ensure_session(true)?;
        let (owner, window) = self.resolve_window(window_id)?;
        self.ensure_app_consent(&owner, elicitor, ctx)?;
        let (from_x, from_y) = self.resolve_point(
            &window,
            None,
            Some(from.0),
            Some(from.1),
            normalized,
            elicitor,
            ctx,
        )?;
        let (to_x, to_y) = self.resolve_point(
            &window,
            None,
            Some(to.0),
            Some(to.1),
            normalized,
            elicitor,
            ctx,
        )?;
        let route = if use_system_input {
            InputRoute::SystemInput
        } else {
            InputRoute::WindowMessages
        };
        self.prepare_route(&window, route, elicitor, ctx)?;
        let request = InputRequest::Drag {
            window_id: window_id.to_string(),
            from: (from_x, from_y),
            to: (to_x, to_y),
            button: mouse_button,
            modifiers: modifiers.to_vec(),
            route,
            duration_ms: DRAG_DURATION_MS,
            steps: DRAG_STEPS,
        };
        let dispatch = self.dispatch_input(&request, ctx)?;
        let payload = json!({
            "dispatched": true,
            "window_id": window_id,
            "from": { "x": from_x, "y": from_y },
            "to": { "x": to_x, "y": to_y },
            "mouse_button": mouse_button.as_str(),
            "route": dispatch.route.as_str(),
        });
        self.success_payload(payload)
    }

    #[allow(clippy::too_many_arguments)]
    fn scroll(
        &mut self,
        window_id: &str,
        x: f64,
        y: f64,
        delta_lines_x: i64,
        delta_lines_y: i64,
        normalized: bool,
        elicitor: &dyn Elicitor,
        ctx: &OpContext,
    ) -> CallResult {
        self.ensure_session(true)?;
        let (owner, window) = self.resolve_window(window_id)?;
        self.ensure_app_consent(&owner, elicitor, ctx)?;
        let (px, py) =
            self.resolve_point(&window, None, Some(x), Some(y), normalized, elicitor, ctx)?;
        // Windows 上滚动恒走系统输入
        self.prepare_route(&window, InputRoute::SystemInput, elicitor, ctx)?;
        let request = InputRequest::Scroll {
            window_id: window_id.to_string(),
            x: px,
            y: py,
            delta_lines_x,
            delta_lines_y,
        };
        let dispatch = self.dispatch_input(&request, ctx)?;
        let payload = json!({
            "dispatched": true,
            "window_id": window_id,
            "x": px,
            "y": py,
            "delta_lines_x": delta_lines_x,
            "delta_lines_y": delta_lines_y,
            "route": dispatch.route.as_str(),
        });
        self.success_payload(payload)
    }

    fn type_text(
        &mut self,
        window_id: &str,
        text: &str,
        elicitor: &dyn Elicitor,
        ctx: &OpContext,
    ) -> CallResult {
        self.ensure_session(true)?;
        let (owner, window) = self.resolve_window(window_id)?;
        self.ensure_app_consent(&owner, elicitor, ctx)?;
        self.prepare_route(&window, InputRoute::SystemInput, elicitor, ctx)?;
        let request = InputRequest::TypeText {
            window_id: window_id.to_string(),
            text: text.to_string(),
        };
        let dispatch = self.dispatch_input(&request, ctx)?;
        let payload = json!({
            "dispatched": true,
            "window_id": window_id,
            "characters": text.chars().count(),
            "route": dispatch.route.as_str(),
        });
        self.success_payload(payload)
    }

    fn paste(
        &mut self,
        window_id: &str,
        text: &str,
        format: PasteFormat,
        elicitor: &dyn Elicitor,
        ctx: &OpContext,
    ) -> CallResult {
        self.ensure_session(true)?;
        let (owner, window) = self.resolve_window(window_id)?;
        self.ensure_app_consent(&owner, elicitor, ctx)?;
        if text.len() > tools::MAX_PASTE_BYTES {
            return Err(ToolError::invalid(format!(
                "paste: payload exceeds {} bytes",
                tools::MAX_PASTE_BYTES
            )));
        }
        self.prepare_route(&window, InputRoute::SystemInput, elicitor, ctx)?;
        let request = InputRequest::Paste {
            window_id: window_id.to_string(),
            text: text.to_string(),
            format,
        };
        let dispatch = self.dispatch_input(&request, ctx)?;
        let payload = json!({
            "dispatched": true,
            "window_id": window_id,
            "format": format.as_str(),
            "bytes": text.len(),
            "route": dispatch.route.as_str(),
        });
        self.success_payload(payload)
    }

    fn press_key(
        &mut self,
        window_id: &str,
        key: &str,
        modifiers: &[Modifier],
        use_system_input: bool,
        elicitor: &dyn Elicitor,
        ctx: &OpContext,
    ) -> CallResult {
        self.ensure_session(true)?;
        let (owner, window) = self.resolve_window(window_id)?;
        self.ensure_app_consent(&owner, elicitor, ctx)?;
        let route = if use_system_input {
            InputRoute::SystemInput
        } else {
            InputRoute::WindowMessages
        };
        self.prepare_route(&window, route, elicitor, ctx)?;
        let request = InputRequest::PressKey {
            window_id: window_id.to_string(),
            key: key.to_string(),
            modifiers: modifiers.to_vec(),
            route,
        };
        let dispatch = self.dispatch_input(&request, ctx)?;
        let payload = json!({
            "dispatched": true,
            "window_id": window_id,
            "key": key,
            "modifiers": modifiers.iter().map(|m| m.as_str()).collect::<Vec<_>>(),
            "route": dispatch.route.as_str(),
        });
        self.success_payload(payload)
    }

    fn send_key_event(
        &mut self,
        window_id: &str,
        key: &str,
        direction: Direction,
        use_system_input: bool,
        elicitor: &dyn Elicitor,
        ctx: &OpContext,
    ) -> CallResult {
        self.ensure_session(true)?;
        let (owner, window) = self.resolve_window(window_id)?;
        self.ensure_app_consent(&owner, elicitor, ctx)?;
        match direction {
            Direction::Down => {
                let route = if use_system_input {
                    InputRoute::SystemInput
                } else {
                    InputRoute::WindowMessages
                };
                self.prepare_route(&window, route, elicitor, ctx)?;
                let request = InputRequest::SendKeyEvent {
                    window_id: window_id.to_string(),
                    key: key.to_string(),
                    down: true,
                    route,
                };
                let dispatch = self.dispatch_input(&request, ctx)?;
                self.session.held_inputs.push(HeldInput::Key {
                    window_id: window_id.to_string(),
                    key: key.to_string(),
                    route,
                });
                let payload = json!({
                    "dispatched": true,
                    "direction": "down",
                    "key": key,
                    "route": dispatch.route.as_str(),
                });
                self.success_payload(payload)
            }
            Direction::Up => {
                let index = self
                    .session
                    .held_inputs
                    .iter()
                    .rposition(|item| {
                        matches!(
                            item,
                            HeldInput::Key { window_id: held_window, key: held_key, .. }
                                if held_window == window_id && held_key.eq_ignore_ascii_case(key)
                        )
                    })
                    .ok_or_else(|| {
                        ToolError::invalid(format!(
                            "send_key_event: no matching held down for key {key} in window {window_id}"
                        ))
                    })?;
                let held = self.session.held_inputs.remove(index);
                let (held_window, held_key, route) = match held {
                    HeldInput::Key {
                        window_id,
                        key,
                        route,
                    } => (window_id, key, route),
                    HeldInput::Mouse { .. } => unreachable!("index matched a key entry"),
                };
                let request = InputRequest::SendKeyEvent {
                    window_id: held_window.clone(),
                    key: held_key.clone(),
                    down: false,
                    route,
                };
                let dispatch = self.dispatch_input(&request, ctx)?;
                let payload = json!({
                    "dispatched": true,
                    "direction": "up",
                    "key": held_key,
                    "window_id": held_window,
                    "route": dispatch.route.as_str(),
                });
                self.success_payload(payload)
            }
        }
    }

    fn wait(&self, ms: u64, ctx: &OpContext) -> CallResult {
        ctx.sleep(Duration::from_millis(ms))?;
        self.success_payload(json!({ "waited_ms": ms }))
    }
}

/// 拖拽缺省时长（毫秒）与分段数（`FR-006`）
pub const DRAG_DURATION_MS: u64 = 400;
pub const DRAG_STEPS: u32 = 20;

// ==================== 工具函数 ====================

fn app_json(app: &AppEntry) -> Value {
    json!({
        "id": app.id,
        "identity": app.identity,
        "display_name": app.display_name,
        "is_running": app.is_running,
    })
}

fn window_json(window: &WindowEntry) -> Value {
    json!({
        "window_id": window.window_id,
        "app_name": window.app_name,
        "title": window.title,
        "bounds": {
            "x": window.bounds.x,
            "y": window.bounds.y,
            "width": window.bounds.width,
            "height": window.bounds.height,
        },
        "is_on_screen": window.is_on_screen,
        "on_current_space": window.on_current_space,
    })
}

fn escape_text(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
}

fn full_tree_payload(snapshot: &AppSnapshot, fallback: Option<&str>) -> Value {
    let mut payload = json!({
        "mode": "full",
        "window_id": snapshot.window_id,
        "tree": snapshot.tree_text,
        "truncated": snapshot.truncated,
        "has_unreadable_elements": snapshot.has_unreadable_elements,
        "node_count": snapshot.node_count,
    });
    if let Some(reason) = fallback {
        if let Some(object) = payload.as_object_mut() {
            object.insert("diff_fallback".to_string(), json!(reason));
        }
    }
    payload
}

fn options_comparable(a: &TreeOptions, b: &TreeOptions) -> bool {
    a.include_menus == b.include_menus
        && a.details == b.details
        && a.max_elements == b.max_elements
        && a.max_depth == b.max_depth
}

/// 增量回退原因（返回 Some 表示回退完整树）
fn diff_fallback_reason(
    previous: Option<&AppSnapshot>,
    current: &AppSnapshot,
    options: &TreeOptions,
    notifications: &[BackendNotification],
    after_cancel: bool,
) -> Option<&'static str> {
    if after_cancel {
        return Some("after_cancel");
    }
    let Some(previous) = previous else {
        return Some("first_read");
    };
    if previous.window_id != current.window_id {
        return Some("window_changed");
    }
    if !options_comparable(&previous.options, options) {
        return Some("options_changed");
    }
    if current.truncated {
        return Some("truncated");
    }
    if current.has_unreadable_elements {
        return Some("unreadable");
    }
    let mut seen: HashSet<(&'static str, &str)> = HashSet::new();
    for notification in notifications {
        let kind = match notification.kind {
            super::backend::NotificationKind::Structure => "structure",
            super::backend::NotificationKind::Property => "property",
            super::backend::NotificationKind::Text => "text",
        };
        if seen.insert((kind, notification.runtime_id.as_str())) {
            if seen.len() > MAX_DIFF_NOTIFICATIONS {
                return Some("notification_limit");
            }
        }
    }
    None
}

fn build_diff(
    previous: &AppSnapshot,
    current: &AppSnapshot,
    notifications: &[BackendNotification],
) -> Vec<Value> {
    let mut seen: HashSet<(&'static str, String)> = HashSet::new();
    let mut changes: Vec<Value> = Vec::new();
    for notification in notifications {
        let kind_key = match notification.kind {
            super::backend::NotificationKind::Structure => "structure",
            super::backend::NotificationKind::Property => "property",
            super::backend::NotificationKind::Text => "text",
        };
        if !seen.insert((kind_key, notification.runtime_id.clone())) {
            continue;
        }
        let runtime_id = notification.runtime_id.as_str();
        if notification.removed {
            let old_element = previous.runtime_to_element.get(runtime_id);
            if old_element.is_none() {
                continue;
            }
            changes.push(json!({
                "change": "removed",
                "element_id": Value::Null,
                "old_element_id": old_element,
                "runtime_id": runtime_id,
            }));
            continue;
        }
        let Some(element_id) = current.runtime_to_element.get(runtime_id) else {
            continue;
        };
        let Some(entry) = current.entries.get(element_id) else {
            continue;
        };
        let change = match previous.runtime_to_element.get(runtime_id) {
            None => "added",
            Some(old_id) => {
                let old = previous.entries.get(old_id);
                let moved_only = old.map(|old| old.bounds != entry.bounds).unwrap_or(false)
                    && old
                        .map(|old| {
                            old.role == entry.role
                                && old.name == entry.name
                                && old.value == entry.value
                                && old.actions == entry.actions
                        })
                        .unwrap_or(false);
                if moved_only {
                    "moved"
                } else {
                    "updated"
                }
            }
        };
        let mut change_json = json!({
            "change": change,
            "element_id": element_id,
            "runtime_id": runtime_id,
            "role": entry.role,
            "name": entry.name,
            "bounds": entry.bounds.map(|bounds| json!({
                "x": bounds.x, "y": bounds.y, "width": bounds.width, "height": bounds.height,
            })),
            "actions": entry.actions,
        });
        if let Some(value) = &entry.value {
            if let Some(object) = change_json.as_object_mut() {
                object.insert("value".to_string(), json!(value));
            }
        }
        changes.push(change_json);
    }
    changes
}

/// 从 PNG IHDR 读像素宽高（1-based 偏移固定：8 字节签名 + 4 长度 + 4 "IHDR"）
fn png_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 24 {
        return None;
    }
    if &bytes[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    Some((width, height))
}
