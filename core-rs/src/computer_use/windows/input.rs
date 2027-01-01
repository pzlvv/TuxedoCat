//! Windows 输入投递、键名映射与剪贴板（`specs/072-computer-use/spec.md` FR-006）。
//!
//! - 后台路径：`PostMessageW` 窗口消息（不抢焦点、不动系统指针）；
//! - 系统路径：`SendInput` 键盘 / 鼠标队列（`SetCursorPos` 定位指针）；
//! - `paste`：保存 / 恢复剪贴板，text 与 CF_HTML 两种格式。

use std::ffi::c_void;

use windows_sys::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{ClientToScreen, ScreenToClient};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber, OpenClipboard,
    SetClipboardData,
};
use windows_sys::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_KEYUP,
    KEYEVENTF_UNICODE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
    MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP,
    MOUSEEVENTF_WHEEL, MOUSEINPUT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetForegroundWindow, GetWindowThreadProcessId, PostMessageW, SetCursorPos,
};

use super::super::error::{self, ToolError};
use crate::computer_use::backend::InputRequest;
use crate::computer_use::tools::{Modifier, MouseButton};

/// CF_UNICODETEXT 剪贴板格式
const CF_UNICODETEXT: u32 = 13;

pub fn key_to_vk(name: &str) -> Option<u16> {
    let lower = name.to_ascii_lowercase();
    if lower.len() == 1 {
        let ch = lower.as_bytes()[0];
        if ch.is_ascii_lowercase() {
            return Some(ch.to_ascii_uppercase() as u16);
        }
        if ch.is_ascii_digit() {
            return Some(ch as u16);
        }
    }
    if let Some(rest) = lower.strip_prefix('f') {
        if let Ok(number) = rest.parse::<u16>() {
            if (1..=24).contains(&number) {
                return Some(0x70 + number - 1); // VK_F1..VK_F24
            }
        }
    }
    let vk = match lower.as_str() {
        "enter" | "return" => 0x0D,
        "tab" => 0x09,
        "space" => 0x20,
        "escape" | "esc" => 0x1B,
        "backspace" => 0x08,
        "delete" | "del" => 0x2E,
        "insert" => 0x2D,
        "home" => 0x24,
        "end" => 0x23,
        "pageup" | "pgup" => 0x21,
        "pagedown" | "pgdn" => 0x22,
        "up" => 0x26,
        "down" => 0x28,
        "left" => 0x25,
        "right" => 0x27,
        "shift" => 0x10,
        "ctrl" | "control" => 0x11,
        "alt" => 0x12,
        "win" => 0x5B,
        "capslock" => 0x14,
        "numlock" => 0x90,
        "scrolllock" => 0x91,
        "printscreen" => 0x2C,
        "pause" => 0x13,
        "apps" => 0x5D,
        "numpad0" => 0x60,
        "numpad1" => 0x61,
        "numpad2" => 0x62,
        "numpad3" => 0x63,
        "numpad4" => 0x64,
        "numpad5" => 0x65,
        "numpad6" => 0x66,
        "numpad7" => 0x67,
        "numpad8" => 0x68,
        "numpad9" => 0x69,
        "multiply" => 0x6A,
        "add" => 0x6B,
        "subtract" => 0x6D,
        "decimal" => 0x6E,
        "divide" => 0x6F,
        _ => return None,
    };
    Some(vk)
}

pub fn modifier_vk(modifier: Modifier) -> u16 {
    match modifier {
        Modifier::Ctrl => 0x11,
        Modifier::Alt => 0x12,
        Modifier::Shift => 0x10,
        Modifier::Win => 0x5B,
    }
}

fn key_input(vk: u16, up: bool) -> INPUT {
    let mut input = INPUT::default();
    input.r#type = INPUT_KEYBOARD;
    input.Anonymous = INPUT_0 {
        ki: KEYBDINPUT {
            wVk: vk,
            wScan: 0,
            dwFlags: if up { KEYEVENTF_KEYUP } else { 0 },
            time: 0,
            dwExtraInfo: 0,
        },
    };
    input
}

fn unicode_input(unit: u16, up: bool) -> INPUT {
    let mut input = INPUT::default();
    input.r#type = INPUT_KEYBOARD;
    input.Anonymous = INPUT_0 {
        ki: KEYBDINPUT {
            wVk: 0,
            wScan: unit,
            dwFlags: KEYEVENTF_UNICODE | if up { KEYEVENTF_KEYUP } else { 0 },
            time: 0,
            dwExtraInfo: 0,
        },
    };
    input
}

fn mouse_input(flags: u32, dx: i32, dy: i32, mouse_data: u32) -> INPUT {
    let mut input = INPUT::default();
    input.r#type = INPUT_MOUSE;
    input.Anonymous = INPUT_0 {
        mi: MOUSEINPUT {
            dx,
            dy,
            mouseData: mouse_data,
            dwFlags: flags,
            time: 0,
            dwExtraInfo: 0,
        },
    };
    input
}

unsafe fn send_inputs(inputs: &[INPUT]) {
    if inputs.is_empty() {
        return;
    }
    SendInput(
        inputs.len() as u32,
        inputs.as_ptr(),
        std::mem::size_of::<INPUT>() as i32,
    );
}

/// 发送一次键击（含修饰键按下 / 抬起）
pub fn send_key(vk: u16, modifiers: &[Modifier]) {
    let mut events: Vec<INPUT> = Vec::new();
    for modifier in modifiers {
        events.push(key_input(modifier_vk(*modifier), false));
    }
    events.push(key_input(vk, false));
    events.push(key_input(vk, true));
    for modifier in modifiers.iter().rev() {
        events.push(key_input(modifier_vk(*modifier), true));
    }
    unsafe { send_inputs(&events) };
}

/// 发送 keydown / keyup（`send_key_event` 用）
pub fn send_key_event(vk: u16, down: bool) {
    let input = key_input(vk, !down);
    unsafe { send_inputs(&[input]) };
}

/// 按字面输入文本：换行 / 制表符走虚拟键，其余走 Unicode 注入
pub fn send_literal_text(text: &str) {
    let mut events: Vec<INPUT> = Vec::new();
    for ch in text.chars() {
        match ch {
            '\n' => {
                events.push(key_input(0x0D, false));
                events.push(key_input(0x0D, true));
            }
            '\r' => {}
            '\t' => {
                events.push(key_input(0x09, false));
                events.push(key_input(0x09, true));
            }
            other => {
                let mut buffer = [0u16; 2];
                for unit in other.encode_utf16(&mut buffer) {
                    events.push(unicode_input(*unit, false));
                    events.push(unicode_input(*unit, true));
                }
            }
        }
    }
    unsafe { send_inputs(&events) };
}

pub fn mouse_button_flags(button: MouseButton, down: bool) -> u32 {
    match (button, down) {
        (MouseButton::Left, true) => MOUSEEVENTF_LEFTDOWN,
        (MouseButton::Left, false) => MOUSEEVENTF_LEFTUP,
        (MouseButton::Right, true) => MOUSEEVENTF_RIGHTDOWN,
        (MouseButton::Right, false) => MOUSEEVENTF_RIGHTUP,
        (MouseButton::Middle, true) => MOUSEEVENTF_MIDDLEDOWN,
        (MouseButton::Middle, false) => MOUSEEVENTF_MIDDLEUP,
    }
}

pub fn send_mouse_button(button: MouseButton, down: bool) {
    let input = mouse_input(mouse_button_flags(button, down), 0, 0, 0);
    unsafe { send_inputs(&[input]) };
}

pub fn send_mouse_wheel(horizontal: bool, delta_lines: i64) {
    let delta = (delta_lines.clamp(-10, 10) * 120) as i32;
    let flags = if horizontal {
        MOUSEEVENTF_HWHEEL
    } else {
        MOUSEEVENTF_WHEEL
    };
    let input = mouse_input(flags, 0, 0, delta as u32);
    unsafe { send_inputs(&[input]) };
}

pub fn set_cursor(x: i32, y: i32) {
    unsafe {
        SetCursorPos(x, y);
    }
}

pub fn cursor_position() -> (i32, i32) {
    let mut point = POINT { x: 0, y: 0 };
    unsafe {
        GetCursorPos(&mut point);
    }
    (point.x, point.y)
}

pub fn foreground_window() -> HWND {
    unsafe { GetForegroundWindow() }
}

pub fn window_process_id(hwnd: HWND) -> u32 {
    let mut pid: u32 = 0;
    unsafe {
        GetWindowThreadProcessId(hwnd, &mut pid);
    }
    pid
}

/// 屏幕点 → 窗口客户区坐标（`PostMessage` 的 lParam）
pub fn screen_to_client(hwnd: HWND, x: i32, y: i32) -> (i32, i32) {
    let mut point = POINT { x, y };
    unsafe {
        ScreenToClient(hwnd, &mut point);
    }
    (point.x, point.y)
}

/// 客户区坐标 → 屏幕坐标
pub fn client_to_screen(hwnd: HWND, x: i32, y: i32) -> (i32, i32) {
    let mut point = POINT { x, y };
    unsafe {
        ClientToScreen(hwnd, &mut point);
    }
    (point.x, point.y)
}

fn lparam(x: i32, y: i32) -> LPARAM {
    (((y & 0xffff) << 16) | (x & 0xffff)) as LPARAM
}

pub fn post_message(hwnd: HWND, message: u32, wparam: WPARAM, lparam_value: LPARAM) {
    unsafe {
        PostMessageW(hwnd, message, wparam, lparam_value);
    }
}

/// 窗口消息路径的鼠标按下 / 抬起 / 移动（客户区坐标）
pub fn post_mouse_button(
    hwnd: HWND,
    button: MouseButton,
    down: bool,
    client_x: i32,
    client_y: i32,
    modifiers: &[Modifier],
) {
    let mut wparam: usize = 0;
    for modifier in modifiers {
        wparam |= match modifier {
            Modifier::Shift => 0x0004,
            Modifier::Ctrl => 0x0008,
            Modifier::Alt => 0x0020,
            Modifier::Win => 0,
        };
    }
    let message = match (button, down) {
        (MouseButton::Left, true) => {
            wparam |= 0x0001;
            0x0201
        }
        (MouseButton::Left, false) => 0x0202,
        (MouseButton::Right, true) => {
            wparam |= 0x0002;
            0x0204
        }
        (MouseButton::Right, false) => 0x0205,
        (MouseButton::Middle, true) => {
            wparam |= 0x0010;
            0x0207
        }
        (MouseButton::Middle, false) => 0x0208,
    };
    post_message(hwnd, message, wparam, lparam(client_x, client_y));
}

pub fn post_mouse_move(hwnd: HWND, client_x: i32, client_y: i32) {
    post_message(hwnd, 0x0200, 0, lparam(client_x, client_y));
}

pub fn post_mouse_wheel(hwnd: HWND, screen_x: i32, screen_y: i32, delta: i32) {
    let wparam = ((delta as isize) << 16) as usize;
    post_message(hwnd, 0x020A, wparam, lparam(screen_x, screen_y));
}

pub fn post_mouse_hwheel(hwnd: HWND, screen_x: i32, screen_y: i32, delta: i32) {
    let wparam = ((delta as isize) << 16) as usize;
    post_message(hwnd, 0x020E, wparam, lparam(screen_x, screen_y));
}

pub fn post_key(hwnd: HWND, vk: u16, down: bool) {
    let message = if down { 0x0100 } else { 0x0101 };
    post_message(hwnd, message, vk as usize, 0);
}

// ==================== 剪贴板 ====================

/// 剪贴板快照（恢复时用）：序列号 + UTF-16 文本（若有）
#[derive(Clone, Debug)]
pub struct ClipboardSnapshot {
    pub sequence: u32,
    pub text: Option<Vec<u16>>,
}

fn retry_open_clipboard() -> bool {
    for _ in 0..10 {
        let ok = unsafe { OpenClipboard(std::ptr::null_mut()) };
        if ok != 0 {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    false
}

pub fn clipboard_sequence() -> u32 {
    unsafe { GetClipboardSequenceNumber() }
}

pub fn save_clipboard() -> Result<ClipboardSnapshot, ToolError> {
    let sequence = clipboard_sequence();
    if !retry_open_clipboard() {
        return Err(ToolError::new(
            error::PASTE_NOT_CONSUMED,
            "the clipboard is busy; observe the app before retrying the paste",
        ));
    }
    let text = unsafe {
        let handle = GetClipboardData(CF_UNICODETEXT);
        if handle.is_null() {
            None
        } else {
            let ptr = GlobalLock(handle);
            if ptr.is_null() {
                None
            } else {
                let bytes = GlobalSize(handle);
                let units = bytes / 2;
                let slice = std::slice::from_raw_parts(ptr as *const u16, units);
                let end = slice
                    .iter()
                    .position(|unit| *unit == 0)
                    .unwrap_or(slice.len());
                let owned = slice[..end].to_vec();
                GlobalUnlock(handle);
                Some(owned)
            }
        }
    };
    unsafe {
        CloseClipboard();
    }
    Ok(ClipboardSnapshot { sequence, text })
}

fn write_clipboard_utf16(text: &str) -> Result<(), ToolError> {
    let mut units: Vec<u16> = text.encode_utf16().collect();
    units.push(0);
    let bytes = units.len() * 2;
    if !retry_open_clipboard() {
        return Err(ToolError::new(
            error::PASTE_NOT_CONSUMED,
            "the clipboard is busy",
        ));
    }
    let ok = unsafe {
        EmptyClipboard();
        let handle = GlobalAlloc(GMEM_MOVEABLE, bytes);
        if handle.is_null() {
            CloseClipboard();
            return Err(ToolError::new(
                error::PASTE_NOT_CONSUMED,
                "could not allocate clipboard memory",
            ));
        }
        let ptr = GlobalLock(handle);
        if ptr.is_null() {
            CloseClipboard();
            return Err(ToolError::new(
                error::PASTE_NOT_CONSUMED,
                "could not lock clipboard memory",
            ));
        }
        std::ptr::copy_nonoverlapping(units.as_ptr(), ptr as *mut u16, units.len());
        GlobalUnlock(handle);
        let result = SetClipboardData(CF_UNICODETEXT, handle);
        CloseClipboard();
        !result.is_null()
    };
    if ok {
        Ok(())
    } else {
        Err(ToolError::new(
            error::PASTE_NOT_CONSUMED,
            "SetClipboardData failed",
        ))
    }
}

/// 构造 CF_HTML 载荷（UTF-8 字节偏移的 ASCII 头 + HTML 正文）
pub fn build_cf_html(fragment: &str) -> String {
    let fragment = if fragment.contains("<html") {
        fragment.to_string()
    } else {
        format!("<html><body><!--StartFragment-->{fragment}<!--EndFragment--></body></html>")
    };
    let start_fragment_marker = "<!--StartFragment-->";
    let end_fragment_marker = "<!--EndFragment-->";
    let start_fragment = if let Some(index) = fragment.find(start_fragment_marker) {
        index + start_fragment_marker.len()
    } else {
        0
    };
    let end_fragment = if let Some(index) = fragment.find(end_fragment_marker) {
        index
    } else {
        fragment.len()
    };
    let header_placeholder = "Version:0.9\r\nStartHTML:0000000000\r\nEndHTML:0000000000\r\nStartFragment:0000000000\r\nEndFragment:0000000000\r\n";
    let header_len = header_placeholder.len();
    let start_html = header_len;
    let end_html = header_len + fragment.len();
    format!(
        "Version:0.9\r\nStartHTML:{:010}\r\nEndHTML:{:010}\r\nStartFragment:{:010}\r\nEndFragment:{:010}\r\n{}",
        start_html,
        end_html,
        header_len + start_fragment,
        header_len + end_fragment,
        fragment
    )
}

fn register_format(name: &str) -> u32 {
    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe { windows_sys::Win32::System::DataExchange::RegisterClipboardFormatW(wide.as_ptr()) }
}

/// 写 HTML 剪贴板（CF_HTML，UTF-8 字节）
fn write_clipboard_html(fragment: &str) -> Result<(), ToolError> {
    let payload = build_cf_html(fragment);
    let bytes = payload.as_bytes();
    if !retry_open_clipboard() {
        return Err(ToolError::new(
            error::PASTE_NOT_CONSUMED,
            "the clipboard is busy",
        ));
    }
    let ok = unsafe {
        EmptyClipboard();
        let handle = GlobalAlloc(GMEM_MOVEABLE, bytes.len() + 1);
        if handle.is_null() {
            CloseClipboard();
            return Err(ToolError::new(
                error::PASTE_NOT_CONSUMED,
                "could not allocate clipboard memory",
            ));
        }
        let ptr = GlobalLock(handle);
        if ptr.is_null() {
            CloseClipboard();
            return Err(ToolError::new(
                error::PASTE_NOT_CONSUMED,
                "could not lock clipboard memory",
            ));
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr as *mut u8, bytes.len());
        *(ptr as *mut u8).add(bytes.len()) = 0;
        GlobalUnlock(handle);
        let format = register_format("HTML Format");
        let result = SetClipboardData(format, handle);
        CloseClipboard();
        !result.is_null()
    };
    if ok {
        Ok(())
    } else {
        Err(ToolError::new(
            error::PASTE_NOT_CONSUMED,
            "SetClipboardData(HTML Format) failed",
        ))
    }
}

/// 只写回原剪贴板内容（是否覆盖由调用方按序列号判定）
pub fn restore_clipboard_now(snapshot: &ClipboardSnapshot) {
    if let Some(text) = &snapshot.text {
        let text = String::from_utf16_lossy(text);
        let _ = write_clipboard_utf16(&text);
    }
}

/// 写入粘贴载荷：文本或 HTML
pub fn set_clipboard_payload(text: &str, html: bool) -> Result<(), ToolError> {
    if html {
        write_clipboard_html(text)
    } else {
        write_clipboard_utf16(text)
    }
}

/// 给窗口发送 Ctrl+V（系统输入）
pub fn send_paste_chord() {
    let events = [
        key_input(0x11, false),
        key_input(0x56, false),
        key_input(0x56, true),
        key_input(0x11, true),
    ];
    unsafe { send_inputs(&events) };
}

/// 窗口消息路径下的鼠标目标点（用窗口本地坐标换算到屏幕再转客户区）
pub fn request_route_of(request: &InputRequest) -> super::super::backend::InputRoute {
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
        | InputRequest::Paste { .. } => super::super::backend::InputRoute::SystemInput,
    }
}
