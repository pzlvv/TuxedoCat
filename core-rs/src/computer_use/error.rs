//! 电脑操控的稳定错误码（`specs/072-computer-use/spec.md` FR-002）。
//!
//! 失败结果统一用 MCP `isError: true` + 文本 `{"code":"...","message":"..."}`；
//! 错误码是模型可据以决策的稳定契约，消息只给人看。

use serde_json::{json, Value};

pub const INVALID_ARGUMENT: &str = "INVALID_ARGUMENT";
pub const UNSUPPORTED_METHOD: &str = "UNSUPPORTED_METHOD";
pub const SESSION_UNAVAILABLE: &str = "SESSION_UNAVAILABLE";
pub const AMBIGUOUS_APP: &str = "AMBIGUOUS_APP";
pub const APPLICATION_UNAVAILABLE: &str = "APPLICATION_UNAVAILABLE";
pub const APP_APPROVAL_REQUIRED: &str = "APP_APPROVAL_REQUIRED";
pub const APP_ACCESS_DENIED: &str = "APP_ACCESS_DENIED";
pub const SYSTEM_INPUT_APPROVAL_REQUIRED: &str = "SYSTEM_INPUT_APPROVAL_REQUIRED";
pub const SYSTEM_INPUT_UNAVAILABLE: &str = "SYSTEM_INPUT_UNAVAILABLE";
pub const SESSION_LOCKED: &str = "SESSION_LOCKED";
pub const SCREENSHOT_REQUIRED: &str = "SCREENSHOT_REQUIRED";
pub const STALE_SNAPSHOT: &str = "STALE_SNAPSHOT";
pub const WINDOW_CHANGED: &str = "WINDOW_CHANGED";
pub const WINDOW_OBSCURED: &str = "WINDOW_OBSCURED";
pub const WINDOW_NOT_FOUND: &str = "WINDOW_NOT_FOUND";
pub const AMBIGUOUS_WINDOW: &str = "AMBIGUOUS_WINDOW";
pub const FOREGROUND_REQUIRED: &str = "FOREGROUND_REQUIRED";
pub const ELEVATION_BLOCKED: &str = "ELEVATION_BLOCKED";
pub const USER_ACTIVE: &str = "USER_ACTIVE";
pub const INPUT_GAP_TIMEOUT: &str = "INPUT_GAP_TIMEOUT";
pub const DESKTOP_QUEUE_TIMEOUT: &str = "DESKTOP_QUEUE_TIMEOUT";
pub const PASTE_NOT_CONSUMED: &str = "PASTE_NOT_CONSUMED";
pub const OPERATION_TIMEOUT: &str = "OPERATION_TIMEOUT";
pub const OPERATION_CANCELED: &str = "OPERATION_CANCELED";

/// 全部稳定错误码（`instructions_cover_rules` 与文档对照用）
pub const ALL_CODES: &[&str] = &[
    INVALID_ARGUMENT,
    UNSUPPORTED_METHOD,
    SESSION_UNAVAILABLE,
    AMBIGUOUS_APP,
    APPLICATION_UNAVAILABLE,
    APP_APPROVAL_REQUIRED,
    APP_ACCESS_DENIED,
    SYSTEM_INPUT_APPROVAL_REQUIRED,
    SYSTEM_INPUT_UNAVAILABLE,
    SESSION_LOCKED,
    SCREENSHOT_REQUIRED,
    STALE_SNAPSHOT,
    WINDOW_CHANGED,
    WINDOW_OBSCURED,
    WINDOW_NOT_FOUND,
    AMBIGUOUS_WINDOW,
    FOREGROUND_REQUIRED,
    ELEVATION_BLOCKED,
    USER_ACTIVE,
    INPUT_GAP_TIMEOUT,
    DESKTOP_QUEUE_TIMEOUT,
    PASTE_NOT_CONSUMED,
    OPERATION_TIMEOUT,
    OPERATION_CANCELED,
];

#[derive(Clone, Debug, PartialEq)]
pub struct ToolError {
    pub code: &'static str,
    pub message: String,
}

impl ToolError {
    pub fn new(code: &'static str, message: impl Into<String>) -> ToolError {
        ToolError {
            code,
            message: message.into(),
        }
    }

    pub fn invalid(message: impl Into<String>) -> ToolError {
        ToolError::new(INVALID_ARGUMENT, message)
    }

    pub fn unsupported(message: impl Into<String>) -> ToolError {
        ToolError::new(UNSUPPORTED_METHOD, message)
    }

    /// 模型可见的文本内容：`{"code":"...","message":"..."}`
    pub fn to_json(&self) -> Value {
        json!({ "code": self.code, "message": self.message })
    }

    pub fn to_text(&self) -> String {
        crate::util::js_json_stringify(&self.to_json())
    }
}
