//! Windows 原生桌面适配层（`specs/072-computer-use/spec.md` FR-003 ～ FR-008）。
//!
//! 组成：
//! - 应用 / 窗口发现：`EnumWindows` + 进程可执行文件路径 + 开始菜单快捷方式；
//! - 内容读取：`uia.rs`（UI Automation COM）与 `capture.rs`（窗口截图 PNG）；
//! - 输入：`input.rs`（`PostMessageW` 后台投递 / `SendInput` 系统输入 / 剪贴板）；
//! - 会话状态：锁屏 / 提权 / 输入让路（`GetLastInputInfo` / `OpenInputDesktop`）。
//!
//! 真实 UIA / 输入注入的端到端交互不在自动化单测覆盖范围（`specs/072-computer-use/spec.md`
//! 追溯矩阵）：单测走 `fake` 假桌面；本模块只做编译与人工验证兜底。

mod capture;
mod input;
mod uia;

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::Mutex;
use std::time::Duration;

use windows_sys::Win32::Foundation::{CloseHandle, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows_sys::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_QUERY};
use windows_sys::Win32::System::StationsAndDesktops::{
    CloseDesktop, GetProcessWindowStation, GetUserObjectInformationW, OpenInputDesktop,
    DESKTOP_READOBJECTS, UOI_FLAGS,
};
use windows_sys::Win32::System::SystemInformation::GetTickCount;
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, QueryFullProcessImageNameW,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetForegroundWindow, GetWindow, GetWindowTextLengthW, GetWindowTextW,
    GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible, SetForegroundWindow, ShowWindow,
    WindowFromPoint, GA_ROOT, GW_OWNER, SW_RESTORE, SW_SHOWNOACTIVATE, WSF_VISIBLE,
};

use crate::computer_use::backend::{
    ActionDispatch, AppEntry, BackendNotification, DesktopBackend, ElementNode, ElementRef,
    HeldInput, InputDispatch, InputGapEvents, InputRequest, InputRoute, LaunchOutcome,
    NotificationKind, PlatformFacts, Screenshot, SelectTextRequest, TreeRead, WindowEntry,
    WindowSnapshot,
};
use crate::computer_use::error::{self, ToolError};
use crate::computer_use::tools::TreeOptions;

use self::uia::Uia;

/// 开始菜单快捷方式挑出的应用上限（防目录遍历失控）
const START_MENU_LIMIT: usize = 500;
/// 匹配过多时的上限（`AMBIGUOUS_APP`）
const FIND_MATCH_LIMIT: usize = 20;

struct WinState {
    /// 上次读到的树（合成通知用）
    last_trees: HashMap<usize, TreeRead>,
    /// 待取走的通知（`read_tree` 生成、`take_notifications` 取走）
    pending_notifications: HashMap<usize, Vec<BackendNotification>>,
    /// 窗口消息路径的「当前鼠标点」（窗口本地像素）
    last_window_point: HashMap<usize, (f64, f64)>,
}

impl Default for WinState {
    fn default() -> WinState {
        WinState {
            last_trees: HashMap::new(),
            pending_notifications: HashMap::new(),
            last_window_point: HashMap::new(),
        }
    }
}

pub struct WindowsBackend {
    state: Mutex<WinState>,
    elevated: bool,
}

impl Default for WindowsBackend {
    fn default() -> WindowsBackend {
        WindowsBackend::new()
    }
}

impl WindowsBackend {
    pub fn new() -> WindowsBackend {
        WindowsBackend {
            state: Mutex::new(WinState::default()),
            elevated: current_process_elevated(),
        }
    }
}

// ==================== 窗口 / 进程工具函数 ====================

fn window_id_of(hwnd: HWND) -> String {
    format!("win-{:x}", hwnd as usize)
}

fn hwnd_of(window_id: &str) -> Option<HWND> {
    let hex = window_id.strip_prefix("win-")?;
    usize::from_str_radix(hex, 16)
        .ok()
        .map(|value| value as HWND)
}

unsafe extern "system" fn collect_window(hwnd: HWND, lparam: LPARAM) -> i32 {
    let list = &mut *(lparam as *mut Vec<HWND>);
    list.push(hwnd);
    1
}

fn enumerate_windows() -> Vec<HWND> {
    let mut list: Vec<HWND> = Vec::new();
    unsafe {
        EnumWindows(Some(collect_window), &mut list as *mut Vec<HWND> as LPARAM);
    }
    list
}

fn window_title(hwnd: HWND) -> String {
    unsafe {
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buffer = vec![0u16; (len + 1) as usize];
        let written = GetWindowTextW(hwnd, buffer.as_mut_ptr(), buffer.len() as i32);
        String::from_utf16_lossy(&buffer[..written.max(0) as usize])
    }
}

fn window_process_id(hwnd: HWND) -> u32 {
    let mut pid: u32 = 0;
    unsafe {
        GetWindowThreadProcessId(hwnd, &mut pid);
    }
    pid
}

fn process_executable(pid: u32) -> Option<String> {
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return None;
        }
        let mut buffer = vec![0u16; 1024];
        let mut size = buffer.len() as u32;
        let ok = QueryFullProcessImageNameW(handle, 0, buffer.as_mut_ptr(), &mut size);
        CloseHandle(handle);
        if ok == 0 || size == 0 {
            return None;
        }
        Some(String::from_utf16_lossy(&buffer[..size as usize]))
    }
}

fn stem_of(path: &str) -> String {
    std::path::Path::new(path)
        .file_stem()
        .map(|stem| stem.to_string_lossy().to_string())
        .unwrap_or_else(|| path.to_string())
}

fn is_cloaked(hwnd: HWND) -> bool {
    unsafe {
        let mut cloaked: u32 = 0;
        let hr = DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED as u32,
            &mut cloaked as *mut u32 as *mut c_void,
            4,
        );
        hr >= 0 && cloaked != 0
    }
}

fn is_tool_window(hwnd: HWND) -> bool {
    unsafe {
        let style = windows_sys::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(
            hwnd,
            windows_sys::Win32::UI::WindowsAndMessaging::GWL_EXSTYLE,
        );
        (style & 0x0000_0080) != 0 // WS_EX_TOOLWINDOW
    }
}

fn window_snapshot(hwnd: HWND) -> Result<WindowSnapshot, ToolError> {
    if unsafe { IsWindow(hwnd) } == 0
        || unsafe { IsWindowVisible(hwnd) } == 0 && is_iconic(hwnd) == false && false
    {
        return Err(ToolError::new(
            error::WINDOW_NOT_FOUND,
            format!("window {} no longer exists", window_id_of(hwnd)),
        ));
    }
    if unsafe { IsWindow(hwnd) } == 0 {
        return Err(ToolError::new(
            error::WINDOW_NOT_FOUND,
            "the window no longer exists",
        ));
    }
    let bounds = capture::visible_window_bounds(hwnd).ok_or_else(|| {
        ToolError::new(
            error::WINDOW_NOT_FOUND,
            "the window has no visible bounds (it may have been closed)",
        )
    })?;
    let pid = window_process_id(hwnd);
    let exe = process_executable(pid);
    let app_id = exe.clone();
    let app_name = exe
        .as_deref()
        .map(stem_of)
        .unwrap_or_else(|| "Unknown".to_string());
    Ok(WindowSnapshot {
        window_id: window_id_of(hwnd),
        app_id,
        app_name,
        title: window_title(hwnd),
        bounds,
        is_minimized: is_iconic(hwnd),
        is_foreground: unsafe { GetForegroundWindow() } == hwnd,
        is_visible: unsafe { IsWindowVisible(hwnd) } != 0,
    })
}

fn is_iconic(hwnd: HWND) -> bool {
    unsafe { IsIconic(hwnd) != 0 }
}

fn current_process_elevated() -> bool {
    unsafe {
        let mut token = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return false;
        }
        let mut elevation: u32 = 0;
        let mut returned: u32 = 0;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            &mut elevation as *mut u32 as *mut c_void,
            4,
            &mut returned,
        );
        CloseHandle(token);
        ok != 0 && elevation != 0
    }
}

fn process_elevated(pid: u32) -> Option<bool> {
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            // 打不开通常是权限更高的进程（提权目标）
            return Some(true);
        }
        let mut token = std::ptr::null_mut();
        let opened = OpenProcessToken(handle, TOKEN_QUERY, &mut token);
        CloseHandle(handle);
        if opened == 0 {
            return Some(true);
        }
        let mut elevation: u32 = 0;
        let mut returned: u32 = 0;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            &mut elevation as *mut u32 as *mut c_void,
            4,
            &mut returned,
        );
        CloseHandle(token);
        if ok == 0 {
            None
        } else {
            Some(elevation != 0)
        }
    }
}

fn target_is_blocked_elevation(hwnd: HWND, self_elevated: bool) -> bool {
    if self_elevated {
        return false;
    }
    let pid = window_process_id(hwnd);
    matches!(process_elevated(pid), Some(true))
}

/// 是否存在可用的交互式窗口站（WSL / 服务会话为 false）
fn interactive_session() -> bool {
    unsafe {
        let station = GetProcessWindowStation();
        if station.is_null() {
            return false;
        }
        #[repr(C)]
        struct UserObjectFlags {
            inherit: i32,
            reserved: i32,
            flags: u32,
        }
        let mut flags = UserObjectFlags {
            inherit: 0,
            reserved: 0,
            flags: 0,
        };
        let mut needed: u32 = 0;
        let ok = GetUserObjectInformationW(
            station,
            UOI_FLAGS,
            &mut flags as *mut UserObjectFlags as *mut c_void,
            std::mem::size_of::<UserObjectFlags>() as u32,
            &mut needed,
        );
        ok != 0 && (flags.flags & WSF_VISIBLE as u32) != 0
    }
}

fn desktop_locked() -> Option<bool> {
    if !interactive_session() {
        return None;
    }
    unsafe {
        let desktop = OpenInputDesktop(0, 0, DESKTOP_READOBJECTS);
        if desktop.is_null() {
            Some(true)
        } else {
            CloseDesktop(desktop);
            Some(false)
        }
    }
}

fn foreground_window() -> Option<HWND> {
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.is_null() {
        None
    } else {
        Some(hwnd)
    }
}

fn foreground_changed(before: Option<HWND>) -> Option<bool> {
    let after = foreground_window();
    match (before, after) {
        (Some(before), Some(after)) => Some(before != after),
        (None, None) => Some(false),
        _ => Some(true),
    }
}

fn fatal_window_error(hwnd: HWND) -> ToolError {
    if unsafe { IsWindow(hwnd) } == 0 {
        ToolError::new(
            error::WINDOW_NOT_FOUND,
            format!("window {} no longer exists", window_id_of(hwnd)),
        )
    } else {
        ToolError::new(
            error::UNSUPPORTED_METHOD,
            "the window does not support this operation",
        )
    }
}

// ==================== 应用发现 ====================

fn running_apps() -> Vec<AppEntry> {
    let mut apps: HashMap<String, AppEntry> = HashMap::new();
    for hwnd in enumerate_windows() {
        unsafe {
            if IsWindowVisible(hwnd) == 0 || is_cloaked(hwnd) || is_tool_window(hwnd) {
                continue;
            }
            let owner = GetWindow(hwnd, GW_OWNER);
            if !owner.is_null() {
                continue;
            }
        }
        if window_title(hwnd).is_empty() {
            continue;
        }
        let pid = window_process_id(hwnd);
        let Some(exe) = process_executable(pid) else {
            continue;
        };
        let key = exe.to_ascii_lowercase();
        apps.entry(key).or_insert_with(|| AppEntry {
            id: exe.clone(),
            identity: None,
            display_name: stem_of(&exe),
            executable: Some(exe),
            is_running: true,
        });
    }
    let mut result: Vec<AppEntry> = apps.into_values().collect();
    result.sort_by(|a, b| {
        a.display_name
            .to_lowercase()
            .cmp(&b.display_name.to_lowercase())
    });
    result
}

fn start_menu_shortcuts() -> Vec<AppEntry> {
    let mut roots: Vec<std::path::PathBuf> = Vec::new();
    if let Some(program_data) = std::env::var_os("ProgramData") {
        roots.push(
            std::path::PathBuf::from(program_data).join("Microsoft/Windows/Start Menu/Programs"),
        );
    }
    if let Some(appdata) = std::env::var_os("APPDATA") {
        roots.push(std::path::PathBuf::from(appdata).join("Microsoft/Windows/Start Menu/Programs"));
    }
    let mut entries: Vec<AppEntry> = Vec::new();
    let running = running_apps();
    let mut stack: Vec<std::path::PathBuf> = roots;
    while let Some(dir) = stack.pop() {
        if entries.len() >= START_MENU_LIMIT {
            break;
        }
        let Ok(read_dir) = std::fs::read_dir(&dir) else {
            continue;
        };
        for item in read_dir.flatten() {
            let path = item.path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            let is_shortcut = path
                .extension()
                .map(|ext| ext.to_string_lossy().eq_ignore_ascii_case("lnk"))
                .unwrap_or(false);
            if !is_shortcut {
                continue;
            }
            let display = path
                .file_stem()
                .map(|stem| stem.to_string_lossy().to_string())
                .unwrap_or_default();
            if display.is_empty() {
                continue;
            }
            let file = path.to_string_lossy().to_string();
            let is_running = running.iter().any(|app| {
                app.display_name.eq_ignore_ascii_case(&display)
                    || app
                        .executable
                        .as_deref()
                        .map(|exe| exe.to_ascii_lowercase().contains(&display.to_lowercase()))
                        .unwrap_or(false)
            });
            entries.push(AppEntry {
                id: file.clone(),
                identity: None,
                display_name: display,
                executable: Some(file),
                is_running,
            });
            if entries.len() >= START_MENU_LIMIT {
                break;
            }
        }
    }
    entries
}

fn discoverable_apps() -> Vec<AppEntry> {
    let mut seen: HashMap<String, AppEntry> = HashMap::new();
    for app in running_apps() {
        seen.insert(app.id.to_ascii_lowercase(), app);
    }
    for shortcut in start_menu_shortcuts() {
        let display_key = format!("name:{}", shortcut.display_name.to_ascii_lowercase());
        if seen.contains_key(&display_key) {
            continue;
        }
        seen.insert(shortcut.id.to_ascii_lowercase(), shortcut);
    }
    let mut entries: Vec<AppEntry> = seen.into_values().collect();
    entries.sort_by(|a, b| {
        a.display_name
            .to_lowercase()
            .cmp(&b.display_name.to_lowercase())
    });
    entries
}

fn app_matches_query(app: &AppEntry, query: &str) -> bool {
    let lower = query.to_ascii_lowercase();
    if app.display_name.to_ascii_lowercase().contains(&lower) {
        return true;
    }
    if app.id.to_ascii_lowercase().contains(&lower) {
        return true;
    }
    app.executable
        .as_deref()
        .map(|exe| exe.to_ascii_lowercase().contains(&lower))
        .unwrap_or(false)
}

fn windows_of_app(app: &AppEntry) -> Vec<(HWND, WindowEntry)> {
    let mut result = Vec::new();
    for hwnd in enumerate_windows() {
        let pid = window_process_id(hwnd);
        let Some(exe) = process_executable(pid) else {
            continue;
        };
        let matches = exe.eq_ignore_ascii_case(&app.id)
            || app
                .executable
                .as_deref()
                .map(|candidate| exe.eq_ignore_ascii_case(candidate))
                .unwrap_or(false);
        if !matches {
            continue;
        }
        let Some(bounds) = capture::visible_window_bounds(hwnd) else {
            continue;
        };
        let visible = unsafe { IsWindowVisible(hwnd) } != 0;
        let entry = WindowEntry {
            window_id: window_id_of(hwnd),
            app_name: app.display_name.clone(),
            title: window_title(hwnd),
            bounds,
            is_on_screen: visible && !is_iconic(hwnd),
            on_current_space: Some(true),
        };
        result.push((hwnd, entry));
    }
    result
}

// ==================== DesktopBackend 实现 ====================

impl DesktopBackend for WindowsBackend {
    fn facts(&self) -> PlatformFacts {
        let interactive = interactive_session();
        let locked = desktop_locked();
        PlatformFacts {
            platform: "windows",
            app_level_accessibility: false,
            keyboard_scopes: vec!["window"],
            system_input_available: interactive && locked != Some(true),
            session_locked: locked,
            screen_capture_available: interactive && locked != Some(true),
            elevated: self.elevated,
            interactive,
        }
    }

    fn list_apps(&self) -> Result<Vec<AppEntry>, ToolError> {
        Ok(running_apps())
    }

    fn find_apps(&self, query: Option<&str>) -> Result<Vec<AppEntry>, ToolError> {
        let apps = discoverable_apps();
        let matches: Vec<AppEntry> = match query {
            None => apps,
            Some(query) => apps
                .into_iter()
                .filter(|app| app_matches_query(app, query))
                .collect(),
        };
        if query.is_some() && matches.len() > FIND_MATCH_LIMIT {
            return Err(ToolError::new(
                error::AMBIGUOUS_APP,
                format!(
                    "query matches {} apps (limit {}); narrow the query",
                    matches.len(),
                    FIND_MATCH_LIMIT
                ),
            ));
        }
        Ok(matches)
    }

    fn resolve_app(&self, selector: &str) -> Result<AppEntry, ToolError> {
        let discoverable = discoverable_apps();
        let exact: Vec<AppEntry> = discoverable
            .iter()
            .filter(|app| {
                app.id.eq_ignore_ascii_case(selector)
                    || app.display_name.eq_ignore_ascii_case(selector)
                    || app
                        .executable
                        .as_deref()
                        .map(|exe| exe.eq_ignore_ascii_case(selector))
                        .unwrap_or(false)
            })
            .cloned()
            .collect();
        if exact.len() == 1 {
            return Ok(exact[0].clone());
        }
        if exact.len() > 1 {
            return Err(ToolError::new(
                error::AMBIGUOUS_APP,
                format!("selector \"{selector}\" matches {} apps", exact.len()),
            ));
        }
        // 现有 .exe / 快捷方式绝对路径
        let path = std::path::Path::new(selector);
        if path.is_absolute() && path.exists() {
            let running = running_apps()
                .into_iter()
                .find(|app| app.id.eq_ignore_ascii_case(selector))
                .is_some();
            return Ok(AppEntry {
                id: selector.to_string(),
                identity: None,
                display_name: stem_of(selector),
                executable: Some(selector.to_string()),
                is_running: running,
            });
        }
        Err(ToolError::new(
            error::APPLICATION_UNAVAILABLE,
            format!("app not found: {selector}"),
        ))
    }

    fn launch_app(&self, app: &AppEntry) -> Result<LaunchOutcome, ToolError> {
        let target = app.executable.clone().unwrap_or_else(|| app.id.clone());
        let wide_target: Vec<u16> = target.encode_utf16().chain(std::iter::once(0)).collect();
        let verb: Vec<u16> = "open".encode_utf16().chain(std::iter::once(0)).collect();
        let before = foreground_window();
        let result = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                verb.as_ptr(),
                wide_target.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNOACTIVATE,
            )
        };
        if (result as isize) <= 32 {
            return Err(ToolError::new(
                error::APPLICATION_UNAVAILABLE,
                format!("could not launch app: {target}"),
            ));
        }
        // 给新窗口一点出现时间
        let mut window_id = None;
        for _ in 0..10 {
            std::thread::sleep(Duration::from_millis(50));
            let windows = windows_of_app(app);
            if windows.len() == 1 {
                window_id = Some(windows[0].1.window_id.clone());
                break;
            }
            if windows.len() > 1 {
                break;
            }
        }
        Ok(LaunchOutcome {
            dispatched: true,
            window_id,
            foreground_changed: foreground_changed(before),
        })
    }

    fn list_windows(&self, app: &AppEntry) -> Result<Vec<WindowEntry>, ToolError> {
        Ok(windows_of_app(app)
            .into_iter()
            .map(|(_, entry)| entry)
            .collect())
    }

    fn window_info(&self, window_id: &str) -> Result<WindowSnapshot, ToolError> {
        let hwnd = hwnd_of(window_id).ok_or_else(|| {
            ToolError::new(
                error::WINDOW_NOT_FOUND,
                format!("window not found: {window_id}"),
            )
        })?;
        window_snapshot(hwnd)
    }

    fn window_exists(&self, window_id: &str) -> bool {
        hwnd_of(window_id)
            .map(|hwnd| unsafe { IsWindow(hwnd) } != 0)
            .unwrap_or(false)
    }

    fn show_window(&self, window_id: &str) -> Result<ActionDispatch, ToolError> {
        let hwnd = hwnd_of(window_id).ok_or_else(|| {
            ToolError::new(
                error::WINDOW_NOT_FOUND,
                format!("window not found: {window_id}"),
            )
        })?;
        if unsafe { IsWindow(hwnd) } == 0 {
            return Err(fatal_window_error(hwnd));
        }
        let before = foreground_window();
        unsafe {
            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        Ok(ActionDispatch {
            dispatched: true,
            foreground_changed: foreground_changed(before),
        })
    }

    fn activate_window(&self, window_id: &str) -> Result<ActionDispatch, ToolError> {
        let hwnd = hwnd_of(window_id).ok_or_else(|| {
            ToolError::new(
                error::WINDOW_NOT_FOUND,
                format!("window not found: {window_id}"),
            )
        })?;
        if unsafe { IsWindow(hwnd) } == 0 {
            return Err(fatal_window_error(hwnd));
        }
        let before = foreground_window();
        let dispatched = unsafe {
            if IsIconic(hwnd) != 0 {
                ShowWindow(hwnd, SW_RESTORE);
            }
            SetForegroundWindow(hwnd) != 0
        };
        Ok(ActionDispatch {
            dispatched: dispatched || foreground_window() == Some(hwnd),
            foreground_changed: foreground_changed(before),
        })
    }

    fn foreground_window_id(&self) -> Option<String> {
        foreground_window().map(window_id_of)
    }

    fn read_tree(
        &self,
        window: &WindowSnapshot,
        options: &TreeOptions,
    ) -> Result<TreeRead, ToolError> {
        let hwnd = hwnd_of(&window.window_id).ok_or_else(|| {
            ToolError::new(
                error::WINDOW_NOT_FOUND,
                format!("window not found: {}", window.window_id),
            )
        })?;
        if unsafe { IsWindow(hwnd) } == 0 {
            return Err(fatal_window_error(hwnd));
        }
        let uia =
            Uia::new().map_err(|message| ToolError::new(error::UNSUPPORTED_METHOD, message))?;
        let (root, truncated, has_unreadable, node_count) = uia
            .read_window_tree(
                hwnd,
                options.include_menus,
                options.max_elements as usize,
                options.max_depth as usize,
            )
            .map_err(|message| {
                if unsafe { IsWindow(hwnd) } == 0 {
                    ToolError::new(error::WINDOW_NOT_FOUND, "the window no longer exists")
                } else {
                    ToolError::new(error::UNSUPPORTED_METHOD, message)
                }
            })?;
        let tree = TreeRead {
            root,
            truncated,
            has_unreadable_elements: has_unreadable,
            node_count,
        };

        // 合成 UIA 通知：比较上一次树与本次树（Windows 侧不订阅 COM 事件回调）
        let mut state = self.state.lock().unwrap();
        let key = hwnd as usize;
        let notifications = match state.last_trees.get(&key) {
            Some(previous) => diff_trees(previous, &tree),
            None => Vec::new(),
        };
        if !notifications.is_empty() {
            state.pending_notifications.insert(key, notifications);
        }
        state.last_trees.insert(key, tree.clone());
        Ok(tree)
    }

    fn take_notifications(&self, window_id: &str) -> Vec<BackendNotification> {
        let Some(hwnd) = hwnd_of(window_id) else {
            return Vec::new();
        };
        self.state
            .lock()
            .unwrap()
            .pending_notifications
            .remove(&(hwnd as usize))
            .unwrap_or_default()
    }

    fn capture_window(
        &self,
        window: &WindowSnapshot,
        max_edge: u32,
    ) -> Result<Screenshot, ToolError> {
        let hwnd = hwnd_of(&window.window_id).ok_or_else(|| {
            ToolError::new(
                error::WINDOW_NOT_FOUND,
                format!("window not found: {}", window.window_id),
            )
        })?;
        if unsafe { IsWindow(hwnd) } == 0 {
            return Err(fatal_window_error(hwnd));
        }
        let (bytes, width, height) = capture::capture_window(hwnd, max_edge)?;
        Ok(Screenshot {
            bytes,
            width,
            height,
        })
    }

    fn invoke_default(&self, element: &ElementRef) -> Result<ActionDispatch, ToolError> {
        let hwnd = self.element_window(element)?;
        let uia =
            Uia::new().map_err(|message| ToolError::new(error::UNSUPPORTED_METHOD, message))?;
        let dispatched = uia.invoke_default(hwnd, &element.runtime_id)?;
        Ok(ActionDispatch {
            dispatched,
            foreground_changed: None,
        })
    }

    fn perform_action(
        &self,
        element: &ElementRef,
        action: &str,
        argument: Option<&serde_json::Value>,
    ) -> Result<ActionDispatch, ToolError> {
        let hwnd = self.element_window(element)?;
        let uia =
            Uia::new().map_err(|message| ToolError::new(error::UNSUPPORTED_METHOD, message))?;
        uia.perform_action(hwnd, &element.runtime_id, action, argument)
    }

    fn set_value(
        &self,
        element: &ElementRef,
        value: &serde_json::Value,
    ) -> Result<ActionDispatch, ToolError> {
        let Some(text) = value.as_str() else {
            return Err(ToolError::new(
                error::UNSUPPORTED_METHOD,
                "this control only accepts string values",
            ));
        };
        let hwnd = self.element_window(element)?;
        let uia =
            Uia::new().map_err(|message| ToolError::new(error::UNSUPPORTED_METHOD, message))?;
        uia.set_value(hwnd, &element.runtime_id, text)
    }

    fn select_text(
        &self,
        element: &ElementRef,
        request: &SelectTextRequest,
    ) -> Result<ActionDispatch, ToolError> {
        let hwnd = self.element_window(element)?;
        let uia =
            Uia::new().map_err(|message| ToolError::new(error::UNSUPPORTED_METHOD, message))?;
        uia.select_text(hwnd, &element.runtime_id, request)
    }

    fn dispatch(&self, request: &InputRequest) -> Result<InputDispatch, ToolError> {
        let window_id = request.window_id();
        let hwnd = hwnd_of(window_id).ok_or_else(|| {
            ToolError::new(
                error::WINDOW_NOT_FOUND,
                format!("window not found: {window_id}"),
            )
        })?;
        if unsafe { IsWindow(hwnd) } == 0 {
            return Err(fatal_window_error(hwnd));
        }
        if desktop_locked() == Some(true) {
            return Err(ToolError::new(
                error::SESSION_LOCKED,
                "the desktop is locked",
            ));
        }
        if target_is_blocked_elevation(hwnd, self.elevated) {
            return Err(ToolError::new(
                error::ELEVATION_BLOCKED,
                "the target window is elevated (UIPI blocks input from this process)",
            ));
        }
        let bounds = capture::visible_window_bounds(hwnd).ok_or_else(|| {
            ToolError::new(error::WINDOW_NOT_FOUND, "the window has no visible bounds")
        })?;
        let route = input::request_route_of(request);
        let to_screen = |x: f64, y: f64| -> (i32, i32) {
            ((bounds.x + x).round() as i32, (bounds.y + y).round() as i32)
        };
        let window_local = |x: f64, y: f64| -> (i32, i32) {
            let (sx, sy) = to_screen(x, y);
            input::screen_to_client(hwnd, sx, sy)
        };
        let pointer_request = matches!(
            request,
            InputRequest::Click { .. }
                | InputRequest::MoveTo { .. }
                | InputRequest::MoveBy { .. }
                | InputRequest::ToggleMouse { .. }
                | InputRequest::Drag { .. }
        );
        let pointer_moved = route == InputRoute::SystemInput && pointer_request;

        match request {
            InputRequest::Click {
                x,
                y,
                button,
                click_count,
                modifiers,
                hold_ms,
                route,
                ..
            } => {
                let (sx, sy) = to_screen(*x, *y);
                if *route == InputRoute::SystemInput {
                    input::set_cursor(sx, sy);
                    for _ in 0..*click_count {
                        input::send_mouse_button(*button, true);
                        if *hold_ms > 0 {
                            std::thread::sleep(Duration::from_millis(*hold_ms));
                        }
                        input::send_mouse_button(*button, false);
                    }
                } else {
                    let (cx, cy) = window_local(*x, *y);
                    self.state
                        .lock()
                        .unwrap()
                        .last_window_point
                        .insert(hwnd as usize, (*x, *y));
                    input::post_mouse_move(hwnd, cx, cy);
                    for _ in 0..*click_count {
                        input::post_mouse_button(hwnd, *button, true, cx, cy, modifiers);
                        if *hold_ms > 0 {
                            std::thread::sleep(Duration::from_millis(*hold_ms));
                        }
                        input::post_mouse_button(hwnd, *button, false, cx, cy, modifiers);
                    }
                }
            }
            InputRequest::MoveTo { x, y, route, .. } => {
                let (sx, sy) = to_screen(*x, *y);
                if *route == InputRoute::SystemInput {
                    input::set_cursor(sx, sy);
                } else {
                    let (cx, cy) = window_local(*x, *y);
                    self.state
                        .lock()
                        .unwrap()
                        .last_window_point
                        .insert(hwnd as usize, (*x, *y));
                    input::post_mouse_move(hwnd, cx, cy);
                }
            }
            InputRequest::MoveBy { dx, dy, route, .. } => {
                if *route == InputRoute::SystemInput {
                    let (cx, cy) = input::cursor_position();
                    input::set_cursor(cx.saturating_add(*dx), cy.saturating_add(*dy));
                } else {
                    // 后台位移：只回报「未移动系统指针」，不合成屏幕事件
                    let mut state = self.state.lock().unwrap();
                    let point = state
                        .last_window_point
                        .get(&(hwnd as usize))
                        .copied()
                        .unwrap_or((0.0, 0.0));
                    let next = (point.0 + *dx as f64, point.1 + *dy as f64);
                    state.last_window_point.insert(hwnd as usize, next);
                }
            }
            InputRequest::ToggleMouse {
                button,
                down,
                route,
                ..
            } => {
                if *route == InputRoute::SystemInput {
                    input::send_mouse_button(*button, *down);
                } else {
                    let point = self
                        .state
                        .lock()
                        .unwrap()
                        .last_window_point
                        .get(&(hwnd as usize))
                        .copied()
                        .unwrap_or((bounds.width / 2.0, bounds.height / 2.0));
                    let (cx, cy) = window_local(point.0, point.1);
                    input::post_mouse_button(hwnd, *button, *down, cx, cy, &[]);
                }
            }
            InputRequest::Drag {
                from,
                to,
                button,
                modifiers,
                route,
                duration_ms,
                steps,
                ..
            } => {
                let steps = (*steps).max(1);
                let (from_sx, from_sy) = to_screen(from.0, from.1);
                let (to_sx, to_sy) = to_screen(to.0, to.1);
                if *route == InputRoute::SystemInput {
                    input::set_cursor(from_sx, from_sy);
                    input::send_mouse_button(*button, true);
                    for step in 1..=steps {
                        let t = step as f64 / steps as f64;
                        let x = from_sx as f64 + (to_sx - from_sx) as f64 * t;
                        let y = from_sy as f64 + (to_sy - from_sy) as f64 * t;
                        input::set_cursor(x.round() as i32, y.round() as i32);
                        std::thread::sleep(Duration::from_millis(
                            (*duration_ms / steps as u64).max(1),
                        ));
                    }
                    input::send_mouse_button(*button, false);
                } else {
                    let (from_cx, from_cy) = window_local(from.0, from.1);
                    let (to_cx, to_cy) = window_local(to.0, to.1);
                    input::post_mouse_move(hwnd, from_cx, from_cy);
                    input::post_mouse_button(hwnd, *button, true, from_cx, from_cy, modifiers);
                    for step in 1..=steps {
                        let t = step as f64 / steps as f64;
                        let x = from_cx as f64 + (to_cx - from_cx) as f64 * t;
                        let y = from_cy as f64 + (to_cy - from_cy) as f64 * t;
                        input::post_mouse_move(hwnd, x.round() as i32, y.round() as i32);
                        std::thread::sleep(Duration::from_millis(
                            (*duration_ms / steps as u64).max(1),
                        ));
                    }
                    input::post_mouse_button(hwnd, *button, false, to_cx, to_cy, modifiers);
                }
            }
            InputRequest::Scroll {
                x,
                y,
                delta_lines_x,
                delta_lines_y,
                ..
            } => {
                let (sx, sy) = to_screen(*x, *y);
                input::set_cursor(sx, sy);
                if *delta_lines_y != 0 {
                    input::send_mouse_wheel(false, *delta_lines_y);
                }
                if *delta_lines_x != 0 {
                    input::send_mouse_wheel(true, *delta_lines_x);
                }
            }
            InputRequest::TypeText { text, .. } => {
                input::send_literal_text(text);
            }
            InputRequest::Paste { text, format, .. } => {
                let snapshot = input::save_clipboard()?;
                let is_html = matches!(format, crate::computer_use::tools::PasteFormat::Html);
                input::set_clipboard_payload(text, is_html)?;
                let our_sequence = input::clipboard_sequence();
                input::send_paste_chord();
                std::thread::sleep(Duration::from_millis(150));
                // 期间有其它写入者改了剪贴板就不恢复（不覆盖它的内容）
                if input::clipboard_sequence() == our_sequence {
                    input::restore_clipboard_now(&snapshot);
                }
                if foreground_window() != Some(hwnd) {
                    return Err(ToolError::new(
                        error::PASTE_NOT_CONSUMED,
                        "the target window lost the foreground before the paste was consumed; observe before retrying",
                    ));
                }
            }
            InputRequest::PressKey {
                key,
                modifiers,
                route,
                ..
            } => {
                let vk = input::key_to_vk(key)
                    .ok_or_else(|| ToolError::invalid(format!("unknown key name: {key}")))?;
                if *route == InputRoute::SystemInput {
                    input::send_key(vk, modifiers);
                } else {
                    for modifier in modifiers {
                        input::post_key(hwnd, input::modifier_vk(*modifier), true);
                    }
                    input::post_key(hwnd, vk, true);
                    input::post_key(hwnd, vk, false);
                    for modifier in modifiers.iter().rev() {
                        input::post_key(hwnd, input::modifier_vk(*modifier), false);
                    }
                }
            }
            InputRequest::SendKeyEvent {
                key, down, route, ..
            } => {
                let vk = input::key_to_vk(key)
                    .ok_or_else(|| ToolError::invalid(format!("unknown key name: {key}")))?;
                if *route == InputRoute::SystemInput {
                    input::send_key_event(vk, *down);
                } else {
                    input::post_key(hwnd, vk, *down);
                }
            }
        }
        Ok(InputDispatch {
            route,
            pointer_moved,
        })
    }

    fn last_input_age_ms(&self, _events: InputGapEvents) -> Option<u64> {
        unsafe {
            let mut info = LASTINPUTINFO {
                cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
                dwTime: 0,
            };
            if GetLastInputInfo(&mut info) == 0 {
                return None;
            }
            let now = GetTickCount();
            Some(now.wrapping_sub(info.dwTime) as u64)
        }
    }

    fn acquire_desktop_queue(&self) -> Result<(), ToolError> {
        unsafe {
            let desktop = OpenInputDesktop(0, 0, DESKTOP_READOBJECTS);
            if desktop.is_null() {
                return Err(ToolError::new(
                    error::DESKTOP_QUEUE_TIMEOUT,
                    "could not open the input desktop",
                ));
            }
            CloseDesktop(desktop);
            Ok(())
        }
    }

    fn is_obscured(&self, window: &WindowSnapshot, x: f64, y: f64) -> Result<bool, ToolError> {
        let hwnd = hwnd_of(&window.window_id).ok_or_else(|| {
            ToolError::new(
                error::WINDOW_NOT_FOUND,
                format!("window not found: {}", window.window_id),
            )
        })?;
        if unsafe { IsWindowVisible(hwnd) } == 0 || is_iconic(hwnd) {
            return Ok(true);
        }
        let sx = (window.bounds.x + x).round() as i32;
        let sy = (window.bounds.y + y).round() as i32;
        unsafe {
            let hit = WindowFromPoint(POINT { x: sx, y: sy });
            if hit.is_null() {
                return Ok(true);
            }
            let hit_root = windows_sys::Win32::UI::WindowsAndMessaging::GetAncestor(hit, GA_ROOT);
            let target_root =
                windows_sys::Win32::UI::WindowsAndMessaging::GetAncestor(hwnd, GA_ROOT);
            Ok(hit_root != target_root)
        }
    }

    fn release_held(&self, held: &[HeldInput]) {
        for item in held.iter().rev() {
            match item {
                HeldInput::Key { key, route, .. } => {
                    if let Some(vk) = input::key_to_vk(key) {
                        if *route == InputRoute::SystemInput {
                            input::send_key_event(vk, false);
                        }
                    }
                }
                HeldInput::Mouse { button, route, .. } => {
                    if *route == InputRoute::SystemInput {
                        input::send_mouse_button(*button, false);
                    }
                }
            }
        }
    }
}

impl WindowsBackend {
    fn element_window(&self, element: &ElementRef) -> Result<HWND, ToolError> {
        let hwnd = hwnd_of(&element.window_id).ok_or_else(|| {
            ToolError::new(
                error::WINDOW_NOT_FOUND,
                format!("window not found: {}", element.window_id),
            )
        })?;
        if unsafe { IsWindow(hwnd) } == 0 {
            return Err(fatal_window_error(hwnd));
        }
        if desktop_locked() == Some(true) {
            return Err(ToolError::new(
                error::SESSION_LOCKED,
                "the desktop is locked",
            ));
        }
        if target_is_blocked_elevation(hwnd, self.elevated) {
            return Err(ToolError::new(
                error::ELEVATION_BLOCKED,
                "the target window is elevated (UIPI)",
            ));
        }
        Ok(hwnd)
    }
}

fn flatten_tree(node: &ElementNode, out: &mut HashMap<String, ElementNode>) {
    if node.unreadable {
        return;
    }
    out.insert(node.runtime_id.clone(), node.clone());
    for child in &node.children {
        flatten_tree(child, out);
    }
}

/// 比较两次树快照生成结构 / 属性通知（`show_diff` 的数据来源）
fn diff_trees(previous: &TreeRead, current: &TreeRead) -> Vec<BackendNotification> {
    let mut old: HashMap<String, ElementNode> = HashMap::new();
    let mut new: HashMap<String, ElementNode> = HashMap::new();
    flatten_tree(&previous.root, &mut old);
    flatten_tree(&current.root, &mut new);
    let mut notifications: Vec<BackendNotification> = Vec::new();
    for (runtime_id, node) in &new {
        match old.get(runtime_id) {
            None => notifications.push(BackendNotification {
                kind: NotificationKind::Structure,
                runtime_id: runtime_id.clone(),
                node: Some(strip_children(node)),
                removed: false,
            }),
            Some(previous_node) => {
                let text_changed =
                    previous_node.name != node.name || previous_node.value != node.value;
                let bounds_changed = previous_node.bounds != node.bounds;
                if text_changed {
                    notifications.push(BackendNotification {
                        kind: NotificationKind::Text,
                        runtime_id: runtime_id.clone(),
                        node: Some(strip_children(node)),
                        removed: false,
                    });
                } else if bounds_changed
                    || previous_node.actions != node.actions
                    || previous_node.role != node.role
                {
                    notifications.push(BackendNotification {
                        kind: NotificationKind::Property,
                        runtime_id: runtime_id.clone(),
                        node: Some(strip_children(node)),
                        removed: false,
                    });
                }
            }
        }
    }
    for runtime_id in old.keys() {
        if !new.contains_key(runtime_id) {
            notifications.push(BackendNotification {
                kind: NotificationKind::Structure,
                runtime_id: runtime_id.clone(),
                node: None,
                removed: true,
            });
        }
    }
    notifications
}

fn strip_children(node: &ElementNode) -> ElementNode {
    let mut clone = node.clone();
    clone.children.clear();
    clone
}
