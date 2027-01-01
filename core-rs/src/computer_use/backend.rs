//! 原生桌面适配层（`specs/072-computer-use/spec.md` FR-003 ～ FR-008）。
//!
//! 服务层（工具语义、授权、快照、坐标、输入让路、取消）在这里只依赖抽象：
//! - 生产路径：`windows` 模块用 Win32 / UI Automation 实现；
//! - 单测：`fake` 模块用可控的假桌面实现，覆盖所有错误码与分支。
//!
//! 适配层只回答「桌面事实与副作用」，不做授权判断，也不认识 MCP。

use serde_json::Value;

use super::error::ToolError;
use super::tools::{Modifier, MouseButton, PasteFormat, SelectionType, TreeOptions};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Rect {
    pub fn center(&self) -> (f64, f64) {
        (self.x + self.width / 2.0, self.y + self.height / 2.0)
    }
}

/// 运行时能力事实（`capabilities` 的数据来源）
#[derive(Clone, Debug, PartialEq)]
pub struct PlatformFacts {
    pub platform: &'static str,
    pub app_level_accessibility: bool,
    pub keyboard_scopes: Vec<&'static str>,
    pub system_input_available: bool,
    pub session_locked: Option<bool>,
    pub screen_capture_available: bool,
    pub elevated: bool,
    /// 是否存在可用的交互式桌面会话（WSL / 服务会话 / 无桌面为 false）
    pub interactive: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AppEntry {
    pub id: String,
    pub identity: Option<String>,
    pub display_name: String,
    pub executable: Option<String>,
    pub is_running: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WindowEntry {
    pub window_id: String,
    pub app_name: String,
    pub title: String,
    pub bounds: Rect,
    pub is_on_screen: bool,
    pub on_current_space: Option<bool>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WindowSnapshot {
    pub window_id: String,
    pub app_id: Option<String>,
    pub app_name: String,
    pub title: String,
    pub bounds: Rect,
    pub is_minimized: bool,
    pub is_foreground: bool,
    pub is_visible: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ElementNode {
    /// 原生侧稳定运行时 ID（同一元素在多次读取间保持）
    pub runtime_id: String,
    pub role: String,
    pub name: String,
    pub value: Option<String>,
    pub identifier: Option<String>,
    pub bounds: Option<Rect>,
    pub actions: Vec<String>,
    pub is_password: bool,
    pub children: Vec<ElementNode>,
    /// 读取过程中消失 / 无法继续枚举的分支占位（不带元素 ID）
    pub unreadable: bool,
}

impl ElementNode {
    pub fn leaf(runtime_id: &str, role: &str, name: &str) -> ElementNode {
        ElementNode {
            runtime_id: runtime_id.to_string(),
            role: role.to_string(),
            name: name.to_string(),
            value: None,
            identifier: None,
            bounds: None,
            actions: Vec::new(),
            is_password: false,
            children: Vec::new(),
            unreadable: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct TreeRead {
    pub root: ElementNode,
    pub truncated: bool,
    pub has_unreadable_elements: bool,
    pub node_count: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotificationKind {
    Structure,
    Property,
    Text,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BackendNotification {
    pub kind: NotificationKind,
    pub runtime_id: String,
    /// 新增 / 更新后的节点（删除通知为 None）
    pub node: Option<ElementNode>,
    pub removed: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Screenshot {
    pub bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ActionDispatch {
    pub dispatched: bool,
    pub foreground_changed: Option<bool>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LaunchOutcome {
    pub dispatched: bool,
    pub window_id: Option<String>,
    pub foreground_changed: Option<bool>,
}

/// 元素操作的目标（原生侧用它定位元素）
#[derive(Clone, Debug, PartialEq)]
pub struct ElementRef {
    pub window_id: String,
    pub runtime_id: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SelectTextRequest {
    pub text: String,
    pub prefix: Option<String>,
    pub suffix: Option<String>,
    pub selection_type: SelectionType,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputRoute {
    /// 窗口消息后台投递：不抢焦点、不移动系统指针
    WindowMessages,
    /// 系统输入队列（SendInput）
    SystemInput,
}

impl InputRoute {
    pub fn as_str(self) -> &'static str {
        match self {
            InputRoute::WindowMessages => "window-messages",
            InputRoute::SystemInput => "system-input",
        }
    }
}

/// 输入动作请求。坐标是**窗口本地的截图像素**（服务层已完成校验与换算）。
#[derive(Clone, Debug, PartialEq)]
pub enum InputRequest {
    Click {
        window_id: String,
        x: f64,
        y: f64,
        button: MouseButton,
        click_count: u32,
        modifiers: Vec<Modifier>,
        hold_ms: u64,
        route: InputRoute,
    },
    MoveTo {
        window_id: String,
        x: f64,
        y: f64,
        route: InputRoute,
    },
    MoveBy {
        window_id: String,
        dx: i32,
        dy: i32,
        route: InputRoute,
    },
    ToggleMouse {
        window_id: String,
        button: MouseButton,
        down: bool,
        route: InputRoute,
    },
    Drag {
        window_id: String,
        from: (f64, f64),
        to: (f64, f64),
        button: MouseButton,
        modifiers: Vec<Modifier>,
        route: InputRoute,
        duration_ms: u64,
        steps: u32,
    },
    Scroll {
        window_id: String,
        x: f64,
        y: f64,
        delta_lines_x: i64,
        delta_lines_y: i64,
    },
    TypeText {
        window_id: String,
        text: String,
    },
    Paste {
        window_id: String,
        text: String,
        format: PasteFormat,
    },
    PressKey {
        window_id: String,
        key: String,
        modifiers: Vec<Modifier>,
        route: InputRoute,
    },
    SendKeyEvent {
        window_id: String,
        key: String,
        down: bool,
        route: InputRoute,
    },
}

impl InputRequest {
    pub fn window_id(&self) -> &str {
        match self {
            InputRequest::Click { window_id, .. }
            | InputRequest::MoveTo { window_id, .. }
            | InputRequest::MoveBy { window_id, .. }
            | InputRequest::ToggleMouse { window_id, .. }
            | InputRequest::Drag { window_id, .. }
            | InputRequest::Scroll { window_id, .. }
            | InputRequest::TypeText { window_id, .. }
            | InputRequest::Paste { window_id, .. }
            | InputRequest::PressKey { window_id, .. }
            | InputRequest::SendKeyEvent { window_id, .. } => window_id,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct InputDispatch {
    pub route: InputRoute,
    /// 系统指针是否被请求移动（后台窗口消息为 false）
    pub pointer_moved: bool,
}

/// 输入让路检查的事件集合（`specs/072-computer-use/spec.md` FR-007）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputGapEvents {
    Keyboard,
    All,
}

/// 显式持有（尚未抬起）的键 / 鼠标键
#[derive(Clone, Debug, PartialEq)]
pub enum HeldInput {
    Key {
        window_id: String,
        key: String,
        route: InputRoute,
    },
    Mouse {
        window_id: String,
        button: MouseButton,
        route: InputRoute,
    },
}

impl HeldInput {
    pub fn describe(&self) -> String {
        match self {
            HeldInput::Key {
                window_id,
                key,
                route,
            } => format!("key {key} on {window_id} ({})", route.as_str()),
            HeldInput::Mouse {
                window_id,
                button,
                route,
            } => format!(
                "mouse button {} on {window_id} ({})",
                button.as_str(),
                route.as_str()
            ),
        }
    }
}

/// 桌面原生适配层。
pub trait DesktopBackend: Send + Sync {
    /// 当前会话的运行时事实；不发起任何系统权限弹窗
    fn facts(&self) -> PlatformFacts;

    // -------- 应用与窗口发现（FR-003） --------
    fn list_apps(&self) -> Result<Vec<AppEntry>, ToolError>;
    fn find_apps(&self, query: Option<&str>) -> Result<Vec<AppEntry>, ToolError>;
    /// 按 id 或绝对 .exe 路径解析应用（不启动）
    fn resolve_app(&self, selector: &str) -> Result<AppEntry, ToolError>;
    fn launch_app(&self, app: &AppEntry) -> Result<LaunchOutcome, ToolError>;
    fn list_windows(&self, app: &AppEntry) -> Result<Vec<WindowEntry>, ToolError>;
    fn window_info(&self, window_id: &str) -> Result<WindowSnapshot, ToolError>;
    /// 窗口是否仍在（不存在返回 None，不区分错误类型）
    fn window_exists(&self, window_id: &str) -> bool;

    // -------- 窗口生命周期（FR-007） --------
    fn show_window(&self, window_id: &str) -> Result<ActionDispatch, ToolError>;
    fn activate_window(&self, window_id: &str) -> Result<ActionDispatch, ToolError>;
    fn foreground_window_id(&self) -> Option<String>;

    // -------- 内容读取（FR-004） --------
    fn read_tree(
        &self,
        window: &WindowSnapshot,
        options: &TreeOptions,
    ) -> Result<TreeRead, ToolError>;
    /// 取走自上次调用以来累积的 UIA 通知（用于增量）
    fn take_notifications(&self, window_id: &str) -> Vec<BackendNotification>;
    fn capture_window(
        &self,
        window: &WindowSnapshot,
        max_edge: u32,
    ) -> Result<Screenshot, ToolError>;

    // -------- 语义操作（FR-005） --------
    fn invoke_default(&self, element: &ElementRef) -> Result<ActionDispatch, ToolError>;
    fn perform_action(
        &self,
        element: &ElementRef,
        action: &str,
        argument: Option<&Value>,
    ) -> Result<ActionDispatch, ToolError>;
    fn set_value(&self, element: &ElementRef, value: &Value) -> Result<ActionDispatch, ToolError>;
    fn select_text(
        &self,
        element: &ElementRef,
        request: &SelectTextRequest,
    ) -> Result<ActionDispatch, ToolError>;

    // -------- 输入与桌面状态（FR-006 / FR-007 / FR-008） --------
    fn dispatch(&self, request: &InputRequest) -> Result<InputDispatch, ToolError>;
    /// 最近一次用户输入距今毫秒数；None 表示不可采样
    fn last_input_age_ms(&self, events: InputGapEvents) -> Option<u64>;
    /// 尝试获取桌面执行队列；拿不到（锁屏 / 安全桌面 / 队列忙）返回错误
    fn acquire_desktop_queue(&self) -> Result<(), ToolError>;
    /// 目标点是否被其它窗口或系统界面遮挡
    fn is_obscured(&self, window: &WindowSnapshot, x: f64, y: f64) -> Result<bool, ToolError>;
    /// 尽力释放显式持有的输入（取消 / 断连 / 退出时按逆序调用）
    fn release_held(&self, held: &[HeldInput]);
}
