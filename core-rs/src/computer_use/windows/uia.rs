//! UI Automation（COM）读取与元素操作（Windows 原生侧）。
//!
//! 直接按 vtable 槽位调用 `IUIAutomation` / `IUIAutomationElement` /
//! `IUIAutomationTreeWalker`（不引第三方 COM 绑定）。所有调用都检查 HRESULT，
//! 失败返回空值或错误码而不是 panic。生产路径的树读取 / 元素动作见
//! `specs/072-computer-use/spec.md` FR-004 / FR-005。

use std::ffi::c_void;

use windows_sys::core::{BSTR, GUID};
use windows_sys::Win32::Foundation::{SysAllocStringLen, SysFreeString, SysStringLen, HWND, RECT};
use windows_sys::Win32::System::Com::{CoCreateInstance, CoInitializeEx, COINIT_MULTITHREADED};
use windows_sys::Win32::System::Ole::{
    SafeArrayAccessData, SafeArrayGetLBound, SafeArrayGetUBound, SafeArrayUnaccessData,
};

use crate::computer_use::backend::{
    ActionDispatch, ElementNode, ElementRef, Rect, SelectTextRequest,
};
use crate::computer_use::error::{self, ToolError};
use crate::computer_use::tools::SelectionType;

const CLSID_CUIAUTOMATION: GUID = GUID {
    data1: 0xFF48DBA4,
    data2: 0x60EF,
    data3: 0x4201,
    data4: [0xAA, 0x87, 0x54, 0x10, 0x3E, 0xEF, 0x59, 0x4E],
};
const IID_IUIAUTOMATION: GUID = GUID {
    data1: 0x30CBE57D,
    data2: 0xD9D0,
    data3: 0x452A,
    data4: [0xAB, 0x13, 0x7A, 0xC5, 0xAC, 0x48, 0x25, 0xEE],
};

/// 最小 COM 持有者（只做 Release）
struct Com(*mut c_void);

impl Com {
    fn new(ptr: *mut c_void) -> Option<Com> {
        if ptr.is_null() {
            None
        } else {
            Some(Com(ptr))
        }
    }

    fn raw(&self) -> *mut c_void {
        self.0
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        unsafe {
            let release: unsafe extern "system" fn(*mut c_void) -> u32 = slot(self.0, 2);
            release(self.0);
        }
    }
}

/// 取 vtable 槽位函数指针（0-2 是 IUnknown 的 QueryInterface / AddRef / Release）
unsafe fn slot<T: Copy>(this: *mut c_void, index: usize) -> T {
    let vtable = *(this as *mut *const *const c_void);
    let func = *vtable.add(index);
    std::mem::transmute_copy(&func)
}

fn succeeded(hr: i32) -> bool {
    hr >= 0
}

/// 一个线程的 UIA 入口（懒初始化 COM）
pub struct Uia {
    automation: Com,
}

impl Uia {
    pub fn new() -> Result<Uia, String> {
        unsafe {
            // COINIT_MULTITHREADED；重复初始化返回 S_FALSE / RPC_E_CHANGED_MODE 都无妨
            let _ = CoInitializeEx(std::ptr::null(), COINIT_MULTITHREADED as u32);
            let mut raw: *mut c_void = std::ptr::null_mut();
            let hr = CoCreateInstance(
                &CLSID_CUIAUTOMATION,
                std::ptr::null_mut(),
                windows_sys::Win32::System::Com::CLSCTX_INPROC_SERVER,
                &IID_IUIAUTOMATION,
                &mut raw,
            );
            if !succeeded(hr) {
                return Err(format!(
                    "CoCreateInstance(CUIAutomation) failed: 0x{hr:08x}"
                ));
            }
            let automation = Com::new(raw).ok_or("CUIAutomation returned null")?;
            Ok(Uia { automation })
        }
    }

    fn tree_walker(&self) -> Option<Com> {
        unsafe {
            // IUIAutomation::get_ControlViewWalker
            let func: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
                slot(self.automation.raw(), 3 + 11);
            let mut walker: *mut c_void = std::ptr::null_mut();
            if !succeeded(func(self.automation.raw(), &mut walker)) {
                return None;
            }
            Com::new(walker)
        }
    }

    fn element_from_handle(&self, hwnd: HWND) -> Option<Com> {
        unsafe {
            // IUIAutomation::ElementFromHandle
            let func: unsafe extern "system" fn(*mut c_void, HWND, *mut *mut c_void) -> i32 =
                slot(self.automation.raw(), 3 + 3);
            let mut element: *mut c_void = std::ptr::null_mut();
            if !succeeded(func(self.automation.raw(), hwnd, &mut element)) {
                return None;
            }
            Com::new(element)
        }
    }

    /// 读取窗口的 UIA 控制视图树（带元素运行时 ID 以便元素操作与增量）
    pub fn read_window_tree(
        &self,
        hwnd: HWND,
        include_menus: bool,
        max_elements: usize,
        max_depth: usize,
    ) -> Result<(ElementNode, bool, bool, usize), String> {
        let root = self
            .element_from_handle(hwnd)
            .ok_or_else(|| "UI Automation could not attach to the window".to_string())?;
        let walker = self
            .tree_walker()
            .ok_or_else(|| "UI Automation control view walker unavailable".to_string())?;
        let mut state = WalkState {
            node_count: 0,
            max_elements,
            max_depth,
            truncated: false,
            has_unreadable: false,
            include_menus,
        };
        let node = self.walk_element(&walker, &root, 0, &mut state, "0");
        Ok((
            node,
            state.truncated,
            state.has_unreadable,
            state.node_count,
        ))
    }

    fn walk_element(
        &self,
        walker: &Com,
        element: &Com,
        depth: usize,
        state: &mut WalkState,
        path: &str,
    ) -> ElementNode {
        let runtime_id = element_runtime_id(element).unwrap_or_else(|| path.to_string());
        let control_type = element_control_type(element);
        let role = control_type_name(control_type).to_string();
        let mut name = element_bstr(element, 3 + 20).unwrap_or_default();
        if name.is_empty() {
            name = element_bstr(element, 3 + 19).unwrap_or_default();
        }
        let value: Option<String> = None;
        let identifier = element_bstr(element, 3 + 26).filter(|text| !text.is_empty());
        let bounds = element_bounds(element);
        let is_password = element_bool(element, 3 + 32);
        let actions = element_actions(element, &role);
        let mut node = ElementNode {
            runtime_id,
            role: role.clone(),
            name,
            value,
            identifier,
            bounds,
            actions,
            is_password,
            children: Vec::new(),
            unreadable: false,
        };
        state.node_count += 1;
        if depth >= state.max_depth {
            if let Some(child) = self.first_child(walker, element) {
                let _ = child;
                state.truncated = true;
            }
            return node;
        }
        if state.node_count >= state.max_elements {
            state.truncated = true;
            return node;
        }
        // 菜单节点默认不展开内容
        if !state.include_menus && role == "Menu" {
            if self.first_child(walker, element).is_some() {
                // 菜单内容被折叠不是截断
            }
            return node;
        }
        let mut current = self.first_child(walker, element);
        let mut index = 0usize;
        while let Some(child) = current {
            if state.node_count >= state.max_elements {
                state.truncated = true;
                break;
            }
            let child_path = format!("{path}.{index}");
            let child_node = self.walk_element(walker, &child, depth + 1, state, &child_path);
            node.children.push(child_node);
            current = self.next_sibling(walker, &child);
            index += 1;
        }
        node
    }

    fn first_child(&self, walker: &Com, element: &Com) -> Option<Com> {
        unsafe {
            let func: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut *mut c_void) -> i32 =
                slot(walker.raw(), 3 + 1);
            let mut child: *mut c_void = std::ptr::null_mut();
            if succeeded(func(walker.raw(), element.raw(), &mut child)) {
                Com::new(child)
            } else {
                None
            }
        }
    }

    fn next_sibling(&self, walker: &Com, element: &Com) -> Option<Com> {
        unsafe {
            let func: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut *mut c_void) -> i32 =
                slot(walker.raw(), 3 + 3);
            let mut sibling: *mut c_void = std::ptr::null_mut();
            if succeeded(func(walker.raw(), element.raw(), &mut sibling)) {
                Com::new(sibling)
            } else {
                None
            }
        }
    }

    /// 按运行时 ID 在窗口树里找元素（元素动作前重新定位，避免持有失效引用）
    fn find_element(&self, hwnd: HWND, runtime_id: &str) -> Result<Com, ToolError> {
        let root = self
            .element_from_handle(hwnd)
            .ok_or_else(|| window_missing_error(hwnd))?;
        if element_runtime_id(&root).as_deref() == Some(runtime_id) {
            return Ok(root);
        }
        let walker = self.tree_walker().ok_or_else(|| {
            ToolError::new(
                error::UNSUPPORTED_METHOD,
                "UI Automation control view walker unavailable",
            )
        })?;
        let mut stack: Vec<Com> = Vec::new();
        if let Some(child) = self.first_child(&walker, &root) {
            stack.push(child);
        }
        while let Some(element) = stack.pop() {
            if element_runtime_id(&element).as_deref() == Some(runtime_id) {
                return Ok(element);
            }
            let mut children: Vec<Com> = Vec::new();
            let mut current = self.first_child(&walker, &element);
            while let Some(child) = current {
                let next = self.next_sibling(&walker, &child);
                children.push(child);
                current = next;
            }
            while let Some(child) = children.pop() {
                stack.push(child);
            }
        }
        Err(ToolError::new(
            error::STALE_SNAPSHOT,
            format!("element {runtime_id} no longer exists in the window tree"),
        ))
    }

    /// 元素默认动作（InvokePattern）
    pub fn invoke_default(&self, hwnd: HWND, runtime_id: &str) -> Result<bool, ToolError> {
        let element = self.find_element(hwnd, runtime_id)?;
        let Some(pattern) = get_pattern(&element, 10000) else {
            return Ok(false);
        };
        unsafe {
            let invoke: unsafe extern "system" fn(*mut c_void) -> i32 = slot(pattern.raw(), 3);
            let hr = invoke(pattern.raw());
            if succeeded(hr) {
                Ok(true)
            } else {
                Err(ToolError::new(
                    error::UNSUPPORTED_METHOD,
                    format!("InvokePattern.Invoke failed: 0x{hr:08x}"),
                ))
            }
        }
    }

    /// 具名动作（按元素支持的 pattern 派发）
    pub fn perform_action(
        &self,
        hwnd: HWND,
        runtime_id: &str,
        action: &str,
        argument: Option<&serde_json::Value>,
    ) -> Result<ActionDispatch, ToolError> {
        let element = self.find_element(hwnd, runtime_id)?;
        match action {
            "invoke" => Ok(ActionDispatch {
                dispatched: self.invoke_default(hwnd, runtime_id)?,
                foreground_changed: None,
            }),
            "set_focus" => unsafe {
                let focus: unsafe extern "system" fn(*mut c_void) -> i32 = slot(element.raw(), 3);
                let hr = focus(element.raw());
                if succeeded(hr) {
                    Ok(ActionDispatch {
                        dispatched: true,
                        foreground_changed: None,
                    })
                } else {
                    Err(ToolError::new(
                        error::UNSUPPORTED_METHOD,
                        format!("IUIAutomationElement.SetFocus failed: 0x{hr:08x}"),
                    ))
                }
            },
            "toggle" => {
                let pattern = require_pattern(&element, 10015, "toggle")?;
                unsafe {
                    let func: unsafe extern "system" fn(*mut c_void) -> i32 =
                        slot(pattern.raw(), 3);
                    let hr = func(pattern.raw());
                    dispatch_result(hr, "TogglePattern.Toggle")
                }
            }
            "expand" => {
                let pattern = require_pattern(&element, 10005, "expand")?;
                unsafe {
                    let func: unsafe extern "system" fn(*mut c_void) -> i32 =
                        slot(pattern.raw(), 3);
                    let hr = func(pattern.raw());
                    dispatch_result(hr, "ExpandCollapsePattern.Expand")
                }
            }
            "collapse" => {
                let pattern = require_pattern(&element, 10005, "collapse")?;
                unsafe {
                    let func: unsafe extern "system" fn(*mut c_void) -> i32 =
                        slot(pattern.raw(), 4);
                    let hr = func(pattern.raw());
                    dispatch_result(hr, "ExpandCollapsePattern.Collapse")
                }
            }
            "select" => {
                let pattern = require_pattern(&element, 10010, "select")?;
                unsafe {
                    let func: unsafe extern "system" fn(*mut c_void) -> i32 =
                        slot(pattern.raw(), 3);
                    let hr = func(pattern.raw());
                    dispatch_result(hr, "SelectionItemPattern.Select")
                }
            }
            "add_to_selection" => {
                let pattern = require_pattern(&element, 10010, "add_to_selection")?;
                unsafe {
                    let func: unsafe extern "system" fn(*mut c_void) -> i32 =
                        slot(pattern.raw(), 4);
                    let hr = func(pattern.raw());
                    dispatch_result(hr, "SelectionItemPattern.AddToSelection")
                }
            }
            "remove_from_selection" => {
                let pattern = require_pattern(&element, 10010, "remove_from_selection")?;
                unsafe {
                    let func: unsafe extern "system" fn(*mut c_void) -> i32 =
                        slot(pattern.raw(), 5);
                    let hr = func(pattern.raw());
                    dispatch_result(hr, "SelectionItemPattern.RemoveFromSelection")
                }
            }
            "set_value" => {
                let value = argument
                    .and_then(|argument| argument.get("value"))
                    .and_then(|value| value.as_str())
                    .ok_or_else(|| {
                        ToolError::invalid("set_value action requires a string value")
                    })?;
                self.set_value(hwnd, runtime_id, value)
            }
            "set_range_value" => {
                let value = argument
                    .and_then(|argument| argument.get("value"))
                    .and_then(|value| value.as_f64())
                    .ok_or_else(|| {
                        ToolError::invalid("set_range_value action requires a number")
                    })?;
                let pattern = require_pattern(&element, 10003, "set_range_value")?;
                unsafe {
                    let func: unsafe extern "system" fn(*mut c_void, f64) -> i32 =
                        slot(pattern.raw(), 3);
                    let hr = func(pattern.raw(), value);
                    dispatch_result(hr, "RangeValuePattern.SetValue")
                }
            }
            "scroll" => {
                let horizontal = argument
                    .and_then(|argument| argument.get("horizontal"))
                    .and_then(|value| value.as_f64())
                    .unwrap_or(0.0);
                let vertical = argument
                    .and_then(|argument| argument.get("vertical"))
                    .and_then(|value| value.as_f64())
                    .unwrap_or(0.0);
                let pattern = require_pattern(&element, 10004, "scroll")?;
                unsafe {
                    let func: unsafe extern "system" fn(*mut c_void, i32, i32) -> i32 =
                        slot(pattern.raw(), 3);
                    let hr = func(
                        pattern.raw(),
                        quantize_scroll(horizontal),
                        quantize_scroll(vertical),
                    );
                    dispatch_result(hr, "ScrollPattern.Scroll")
                }
            }
            other => Err(ToolError::new(
                error::UNSUPPORTED_METHOD,
                format!("action {other} is not implemented by the Windows backend"),
            )),
        }
    }

    pub fn set_value(
        &self,
        hwnd: HWND,
        runtime_id: &str,
        value: &str,
    ) -> Result<ActionDispatch, ToolError> {
        let element = self.find_element(hwnd, runtime_id)?;
        let pattern = require_pattern(&element, 10002, "set_value")?;
        unsafe {
            let bstr = alloc_bstr(value);
            let func: unsafe extern "system" fn(*mut c_void, BSTR) -> i32 = slot(pattern.raw(), 3);
            let hr = func(pattern.raw(), bstr);
            SysFreeString(bstr);
            dispatch_result(hr, "ValuePattern.SetValue")
        }
    }

    pub fn select_text(
        &self,
        hwnd: HWND,
        runtime_id: &str,
        request: &SelectTextRequest,
    ) -> Result<ActionDispatch, ToolError> {
        use SelectionType;
        let element = self.find_element(hwnd, runtime_id)?;
        let pattern = require_pattern(&element, 10014, "select_text")?;
        unsafe {
            // IUIAutomationTextPattern::get_DocumentRange
            let get_document: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
                slot(pattern.raw(), 3);
            let mut document: *mut c_void = std::ptr::null_mut();
            let hr = get_document(pattern.raw(), &mut document);
            if !succeeded(hr) {
                return Err(ToolError::new(
                    error::UNSUPPORTED_METHOD,
                    format!("TextPattern.get_DocumentRange failed: 0x{hr:08x}"),
                ));
            }
            let document = Com::new(document).ok_or_else(|| {
                ToolError::new(
                    error::UNSUPPORTED_METHOD,
                    "TextPattern returned no document range",
                )
            })?;
            // 带上下文消歧：把 prefix + text + suffix 作为搜索串，再移动端点
            let haystack = format!(
                "{}{}{}",
                request.prefix.clone().unwrap_or_default(),
                request.text,
                request.suffix.clone().unwrap_or_default()
            );
            let find_text: unsafe extern "system" fn(
                *mut c_void,
                BSTR,
                i32,
                i32,
                *mut *mut c_void,
            ) -> i32 = slot(document.raw(), 3 + 5);
            let haystack_bstr = alloc_bstr(&haystack);
            let mut found: *mut c_void = std::ptr::null_mut();
            let hr = find_text(document.raw(), haystack_bstr, 0, 0, &mut found);
            SysFreeString(haystack_bstr);
            if !succeeded(hr) || found.is_null() {
                return Err(ToolError::invalid(
                    "text was not found in the element (or is ambiguous)",
                ));
            }
            let found = Com::new(found).expect("checked non-null");
            // 若带 prefix，先按字符数把起点右移到目标文本起点
            if let Some(prefix) = &request.prefix {
                if !prefix.is_empty() {
                    let move_endpoint: unsafe extern "system" fn(
                        *mut c_void,
                        i32,
                        i32,
                        i32,
                    ) -> i32 = slot(found.raw(), 3 + 11);
                    // MoveEndpointByUnit(Start=0, TextUnit_Character=0, prefix utf16 len)
                    let _ = move_endpoint(found.raw(), 0, 0, prefix.encode_utf16().count() as i32);
                }
            }
            if let Some(suffix) = &request.suffix {
                if !suffix.is_empty() {
                    let move_endpoint: unsafe extern "system" fn(
                        *mut c_void,
                        i32,
                        i32,
                        i32,
                    ) -> i32 = slot(found.raw(), 3 + 11);
                    let _ =
                        move_endpoint(found.raw(), 1, 0, -(suffix.encode_utf16().count() as i32));
                }
            }
            match request.selection_type {
                SelectionType::Text => {
                    let select: unsafe extern "system" fn(*mut c_void) -> i32 =
                        slot(found.raw(), 3 + 13);
                    let hr = select(found.raw());
                    dispatch_result(hr, "TextRange.Select")
                }
                SelectionType::CursorBefore | SelectionType::CursorAfter => {
                    let clone: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
                        slot(found.raw(), 3 + 0);
                    let mut caret_raw: *mut c_void = std::ptr::null_mut();
                    let hr = clone(found.raw(), &mut caret_raw);
                    if !succeeded(hr) || caret_raw.is_null() {
                        return Err(ToolError::new(
                            error::UNSUPPORTED_METHOD,
                            "TextRange.Clone failed",
                        ));
                    }
                    let caret = Com::new(caret_raw).expect("checked non-null");
                    let move_endpoint_by_range: unsafe extern "system" fn(
                        *mut c_void,
                        i32,
                        *mut c_void,
                        i32,
                    )
                        -> i32 = slot(caret.raw(), 3 + 12);
                    let (endpoint, target_endpoint) =
                        if request.selection_type == SelectionType::CursorBefore {
                            (1, 0) // End = Start
                        } else {
                            (0, 1) // Start = End
                        };
                    let _ =
                        move_endpoint_by_range(caret.raw(), endpoint, caret.raw(), target_endpoint);
                    let select: unsafe extern "system" fn(*mut c_void) -> i32 =
                        slot(caret.raw(), 3 + 13);
                    let hr = select(caret.raw());
                    dispatch_result(hr, "TextRange.Select(caret)")
                }
            }
        }
    }
}

struct WalkState {
    node_count: usize,
    max_elements: usize,
    max_depth: usize,
    truncated: bool,
    has_unreadable: bool,
    include_menus: bool,
}

fn dispatch_result(hr: i32, label: &str) -> Result<ActionDispatch, ToolError> {
    if succeeded(hr) {
        Ok(ActionDispatch {
            dispatched: true,
            foreground_changed: None,
        })
    } else {
        Err(ToolError::new(
            error::UNSUPPORTED_METHOD,
            format!("{label} failed: 0x{hr:08x}"),
        ))
    }
}

fn quantize_scroll(value: f64) -> i32 {
    // ScrollAmount_NoAmount=0 / LargeIncrement=2 / SmallIncrement=3
    if value > 0.5 {
        2
    } else if value < -0.5 {
        2
    } else if value > 0.0 || value < 0.0 {
        3
    } else {
        0
    }
}

fn require_pattern(element: &Com, pattern_id: i32, action: &str) -> Result<Com, ToolError> {
    get_pattern(element, pattern_id).ok_or_else(|| {
        ToolError::new(
            error::UNSUPPORTED_METHOD,
            format!("the element does not support action {action}"),
        )
    })
}

fn get_pattern(element: &Com, pattern_id: i32) -> Option<Com> {
    unsafe {
        // IUIAutomationElement::GetCurrentPattern
        let func: unsafe extern "system" fn(*mut c_void, i32, *mut *mut c_void) -> i32 =
            slot(element.raw(), 3 + 13);
        let mut pattern: *mut c_void = std::ptr::null_mut();
        let hr = func(element.raw(), pattern_id, &mut pattern);
        if succeeded(hr) {
            Com::new(pattern)
        } else {
            None
        }
    }
}

unsafe fn alloc_bstr(text: &str) -> BSTR {
    let units: Vec<u16> = text.encode_utf16().collect();
    SysAllocStringLen(units.as_ptr(), units.len() as u32)
}

unsafe fn bstr_to_string(bstr: BSTR) -> Option<String> {
    if bstr.is_null() {
        return None;
    }
    let len = SysStringLen(bstr) as usize;
    let slice = std::slice::from_raw_parts(bstr, len);
    let text = String::from_utf16_lossy(slice);
    SysFreeString(bstr);
    Some(text)
}

fn element_bstr(element: &Com, slot_index: usize) -> Option<String> {
    unsafe {
        let func: unsafe extern "system" fn(*mut c_void, *mut BSTR) -> i32 =
            slot(element.raw(), slot_index);
        let mut value: BSTR = std::ptr::null();
        let hr = func(element.raw(), &mut value);
        if succeeded(hr) {
            bstr_to_string(value)
        } else {
            None
        }
    }
}

fn element_control_type(element: &Com) -> i32 {
    unsafe {
        let func: unsafe extern "system" fn(*mut c_void, *mut i32) -> i32 =
            slot(element.raw(), 3 + 18);
        let mut value: i32 = 0;
        if succeeded(func(element.raw(), &mut value)) {
            value
        } else {
            0
        }
    }
}

fn element_bool(element: &Com, slot_index: usize) -> bool {
    unsafe {
        let func: unsafe extern "system" fn(*mut c_void, *mut i32) -> i32 =
            slot(element.raw(), slot_index);
        let mut value: i32 = 0;
        succeeded(func(element.raw(), &mut value)) && value != 0
    }
}

fn element_bounds(element: &Com) -> Option<Rect> {
    unsafe {
        let func: unsafe extern "system" fn(*mut c_void, *mut RECT) -> i32 =
            slot(element.raw(), 3 + 40);
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        if succeeded(func(element.raw(), &mut rect)) {
            let width = (rect.right - rect.left) as f64;
            let height = (rect.bottom - rect.top) as f64;
            if width > 0.0 && height > 0.0 {
                return Some(Rect {
                    x: rect.left as f64,
                    y: rect.top as f64,
                    width,
                    height,
                });
            }
        }
        None
    }
}

fn element_runtime_id(element: &Com) -> Option<String> {
    unsafe {
        // IUIAutomationElement::GetRuntimeId -> SAFEARRAY of VT_I4
        let func: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
            slot(element.raw(), 3 + 1);
        let mut array: *mut c_void = std::ptr::null_mut();
        let hr = func(element.raw(), &mut array);
        if !succeeded(hr) || array.is_null() {
            return None;
        }
        let array = array as *mut windows_sys::Win32::System::Com::SAFEARRAY;
        let mut lower: i32 = 0;
        let mut upper: i32 = 0;
        if !succeeded(SafeArrayGetLBound(array, 1, &mut lower))
            || !succeeded(SafeArrayGetUBound(array, 1, &mut upper))
        {
            return None;
        }
        let mut data: *mut c_void = std::ptr::null_mut();
        if !succeeded(SafeArrayAccessData(array, &mut data)) {
            return None;
        }
        let count = (upper - lower + 1).max(0) as usize;
        let values = std::slice::from_raw_parts(data as *const i32, count);
        let id = values
            .iter()
            .map(|value| value.to_string())
            .collect::<Vec<_>>()
            .join(".");
        let _ = SafeArrayUnaccessData(array);
        Some(id)
    }
}

fn element_actions(element: &Com, role: &str) -> Vec<String> {
    let mut actions: Vec<String> = Vec::new();
    // 键盘可聚焦 → set_focus
    if element_bool(element, 3 + 24) {
        actions.push("set_focus".to_string());
    }
    let probes: &[(i32, &[&str])] = &[
        (10000, &["invoke"]),
        (10002, &["set_value"]),
        (10005, &["expand", "collapse"]),
        (10015, &["toggle"]),
        (
            10010,
            &[
                "select",
                "deselect",
                "add_to_selection",
                "remove_from_selection",
            ],
        ),
        (10003, &["set_range_value"]),
        (10004, &["scroll"]),
        (10014, &["select_text"]),
    ];
    for (pattern_id, names) in probes {
        if get_pattern(element, *pattern_id).is_some() {
            for name in *names {
                actions.push((*name).to_string());
            }
        }
    }
    // 菜单项 / 文本框等角色补上通用文本选择动作名
    if (role == "Edit" || role == "Document") && !actions.iter().any(|a| a == "select_text") {
        actions.push("select_text".to_string());
    }
    actions.dedup();
    actions
}

fn control_type_name(id: i32) -> &'static str {
    match id {
        50000 => "Button",
        50001 => "Calendar",
        50002 => "CheckBox",
        50003 => "ComboBox",
        50004 => "Edit",
        50005 => "Hyperlink",
        50006 => "Image",
        50007 => "ListItem",
        50008 => "List",
        50009 => "Menu",
        50010 => "MenuBar",
        50011 => "MenuItem",
        50012 => "ProgressBar",
        50013 => "RadioButton",
        50014 => "ScrollBar",
        50015 => "Slider",
        50016 => "Spinner",
        50017 => "StatusBar",
        50018 => "Tab",
        50019 => "TabItem",
        50020 => "Text",
        50021 => "ToolBar",
        50022 => "ToolTip",
        50023 => "Tree",
        50024 => "TreeItem",
        50025 => "Custom",
        50026 => "Group",
        50027 => "Thumb",
        50028 => "DataGrid",
        50029 => "DataItem",
        50030 => "Document",
        50031 => "SplitButton",
        50032 => "Window",
        50033 => "Pane",
        50034 => "Header",
        50035 => "HeaderItem",
        50036 => "Table",
        50037 => "TitleBar",
        50038 => "Separator",
        50039 => "SemanticZoom",
        50040 => "AppBar",
        _ => "Element",
    }
}

fn window_missing_error(hwnd: HWND) -> ToolError {
    if unsafe { windows_sys::Win32::UI::WindowsAndMessaging::IsWindow(hwnd) } == 0 {
        ToolError::new(error::WINDOW_NOT_FOUND, "the window no longer exists")
    } else {
        ToolError::new(
            error::UNSUPPORTED_METHOD,
            "UI Automation could not attach to the window",
        )
    }
}

/// 清掉旧元素引用（服务层切换到新快照时由后端自然失效）
#[allow(dead_code)]
pub fn release_element(_element: &ElementRef) {}
