//! 非 Linux 平台：对话级 overlay 工作视图不可用（specs/045）。
//!
//! overlayfs 与非特权用户命名空间只在 Linux 上存在。这里编译出同签名类型，能力恒回
//! 不可用，让界面给出明确原因而不是静默降级。
//!
//! 本文件只在非 Linux 编译；其中 `enter` / `mount_point` 等成员没有调用方，整组按
//! 死代码放行，与 Linux 侧保持同签名。
#![allow(dead_code)]

use super::Capabilities;
use std::path::Path;

/// 非 Linux：不需要进命名空间，no-op。
pub fn enter() {}

/// 能力恒不可用，原因点名平台。
pub fn capabilities() -> Capabilities {
    Capabilities::unavailable("对话工作视图只在 Linux Core 上可用")
}

/// 占位类型：非 Linux 上不可构造。
pub struct WorkView;

impl WorkView {
    pub fn register(_workspace: &str, _session_id: &str) -> Result<Self, String> {
        Err("对话工作视图只在 Linux Core 上可用".to_string())
    }

    pub fn reopen(_workspace: &str, _session_id: &str) -> Result<Self, String> {
        Err("对话工作视图只在 Linux Core 上可用".to_string())
    }

    pub fn ensure_mounted(&mut self) -> Result<(), String> {
        Err("对话工作视图只在 Linux Core 上可用".to_string())
    }

    /// 只在测试与 Linux 实现里用；非 Linux 上 `ensure_mounted` 恒失败，没有调用方。
    #[allow(dead_code)]
    pub fn mount_point(&self) -> Option<std::path::PathBuf> {
        None
    }
}

/// 占位句柄：非 Linux 上永远取不到（`of` 恒 `None`），因此下面几个方法都没有调用方。
/// 保留是为了让两个平台实现同一组符号，`ToolContext` 的字段类型不必按平台分叉。
pub struct WorkViewHandle;

impl WorkViewHandle {
    pub fn of(_session_id: &str) -> Option<Self> {
        None
    }

    #[allow(dead_code)]
    pub fn to_view_path(&self, real: &Path) -> Result<std::path::PathBuf, String> {
        Ok(real.to_path_buf())
    }

    #[allow(dead_code)]
    pub fn to_real_path(&self, view: &Path) -> Result<std::path::PathBuf, String> {
        Ok(view.to_path_buf())
    }

    pub fn map_into_view(&self, real: &Path) -> Result<std::path::PathBuf, String> {
        Ok(real.to_path_buf())
    }

    /// 非 Linux 上永远取不到句柄，因此没有调用方（同本结构的其它方法）
    #[allow(dead_code)]
    pub fn proxy(&self) -> &std::sync::Arc<crate::mount_proxy::SessionProxy> {
        unreachable!("非 Linux 上 WorkViewHandle 不可构造")
    }

    pub fn mount_point(&self) -> std::path::PathBuf {
        std::path::PathBuf::new()
    }
}

pub fn release(_workspace: &str, _owner: &str) {}

pub fn remove(_workspace: &str, _owner: &str) -> Result<(), String> {
    Ok(())
}

/// 非 Linux 上没有 Overlay 对话，发布互斥恒为空。
pub fn is_publishing(_owner: &str) -> bool {
    false
}

pub fn active_ops(_owner: &str) -> usize {
    0
}

/// 与 Linux 实现同名的守卫类型（非 Linux 上不可构造）。
pub struct ViewOpGuard;

pub struct PublishGuard;

pub fn begin_view_op(_owner: &str) -> Result<ViewOpGuard, String> {
    Err("Overlay 对话只在 Linux Core 上可用".to_string())
}

pub fn begin_publish(_owner: &str) -> Result<PublishGuard, String> {
    Err("Overlay 对话只在 Linux Core 上可用".to_string())
}

/// 同 `list_view_dir`：非 Linux 上没有 Overlay 对话，发布状态必然失败。
pub fn publish_state(_owner: &str) -> Result<crate::work_view_publish::PublishState, String> {
    Err("Overlay 对话只在 Linux Core 上可用".to_string())
}

/// 同 `publish_state`。
pub fn publish(
    _owner: &str,
    _branch: &str,
) -> Result<crate::work_view_publish::PublishOutcome, String> {
    Err("Overlay 对话只在 Linux Core 上可用".to_string())
}

/// 非 Linux 上永远取不到句柄（`WorkViewHandle::of` 恒 `None`），列目录必然失败。
///
/// 保留这个签名是为了让两个平台实现同一组符号，`ui_request.rs` 的请求分支不必到处 `cfg`。
pub fn list_view_dir(_owner: &str, _dir: &str) -> Result<Vec<serde_json::Value>, String> {
    Err("Overlay 对话只在 Linux Core 上可用".to_string())
}

/// 同 `list_view_dir`：非 Linux 上没有 Overlay 对话，变更清单必然失败。
pub fn changes(_owner: &str, _scope: &str) -> Result<super::ChangesOutcome, String> {
    Err("Overlay 对话只在 Linux Core 上可用".to_string())
}

/// 同 `list_view_dir`：非 Linux 上没有 Overlay 对话，取两侧原文必然失败。
pub fn file_diff(_owner: &str, _path: &str) -> Result<super::FileDiffOutcome, String> {
    Err("Overlay 对话只在 Linux Core 上可用".to_string())
}

/// 视图文件 IO（specs/056 FR-002 / FR-003）：非 Linux 上没有 Overlay 对话，恒失败。
///
/// 保留这一组签名是为了让两个平台编译出同一组符号，`ui_request.rs` 的请求分支不必到处 `cfg`。
pub fn view_stat(_owner: &str, _relative: &str) -> Result<super::ViewPathFacts, String> {
    Err("Overlay 对话只在 Linux Core 上可用".to_string())
}

/// 同 `view_stat`。
pub fn view_list(_owner: &str, _relative: &str) -> Result<Vec<(String, bool)>, String> {
    Err("Overlay 对话只在 Linux Core 上可用".to_string())
}

/// 同 `view_stat`。
pub fn view_mkdir_all(_owner: &str, _relative: &str) -> Result<(), String> {
    Err("Overlay 对话只在 Linux Core 上可用".to_string())
}

/// 同 `view_stat`。
pub fn view_rename(_owner: &str, _from: &str, _to: &str) -> Result<(), String> {
    Err("Overlay 对话只在 Linux Core 上可用".to_string())
}

/// 同 `view_stat`。
pub fn view_unlink(_owner: &str, _relative: &str) -> Result<(), String> {
    Err("Overlay 对话只在 Linux Core 上可用".to_string())
}

/// 同 `view_stat`。
pub fn view_read_chunk(
    _owner: &str,
    _relative: &str,
    _offset: u64,
    _length: u64,
) -> Result<(Vec<u8>, bool), String> {
    Err("Overlay 对话只在 Linux Core 上可用".to_string())
}

/// 同 `view_stat`。
pub fn view_write_chunk(
    _owner: &str,
    _relative: &str,
    _offset: u64,
    _bytes: &[u8],
) -> Result<u64, String> {
    Err("Overlay 对话只在 Linux Core 上可用".to_string())
}

/// 非 Linux 上永远不会被调用：`capabilities()` 恒回不可用，因此不会有会话归属为
/// `isolated`，Bash 的 bind 分支（`tools.rs` 的 `#[cfg(target_os = "linux")]`）也就
/// 走不到。保留这个签名是为了让两个平台实现同一组符号，调用方不必到处 `cfg`。
#[allow(dead_code)]
pub fn bind_view_onto_workspace(_mount_point: &Path, _workspace: &Path) -> Result<(), String> {
    Err("对话工作视图只在 Linux Core 上可用".to_string())
}
