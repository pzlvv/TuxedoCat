//! RemoteBash 工具与目标工作区的前台执行实现（specs/068）。
//!
//! 发起方侧只做入参校验、能力位检查与结果映射，真正命令由目标工作区的 Core 通过
//! `UiRequest.remoteBashRequested` 在自己的机器上执行；两端共用这里的执行器，确保本机与
//! SSH 工作区的 shell / PATH / 输出 / 超时口径一致。

use super::*;

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// 工具面描述（与 `specs/068` FR-001 / FR-006 一致）
pub(crate) const REMOTE_BASH_DESCRIPTION: &str =
    "Execute Bash shell commands in another open workspace.";
/// `target` 字段描述
pub(crate) const REMOTE_BASH_TARGET_FIELD: &str =
    "Target workspace agent ID (`hostname:path`). Must name another open workspace.";
/// `cwd` 字段描述
pub(crate) const REMOTE_BASH_CWD_FIELD: &str =
    "Working directory on the target machine. Defaults to the target workspace root.";
/// `detach` 字段描述（防护性最小口径，与 Bash 的 detach 说明同型）
pub(crate) const REMOTE_BASH_DETACH_FIELD: &str =
    "仅当命令的进程必须脱离工具管理、在工具返回后继续运行（如系统级服务）时才设为 true；其余场景不要设置。";

/// RemoteBash 的后台化构造闸门失败文案（只引导 `detach: true`，没有 `run_in_background` 出路）
pub(crate) fn remote_bash_detach_gate_message(construct: &str) -> String {
    format!(
        "RemoteBash: command uses `{construct}`.\n\
         - Need the result: run the command in the foreground.\n\
         - If it must keep running after the command returns — e.g. installing/starting a system-level service or daemon: re-run the same command with detach: true."
    )
}

/// `RemoteBash` 的语义校验（schema 之后的第二道）。
pub(crate) fn validate_remote_bash_input(input: &Value) -> Option<String> {
    let command = input.get("command").and_then(Value::as_str).unwrap_or("");
    if util::js_trim(command).is_empty() {
        return Some("Command cannot be empty".to_string());
    }
    if util::utf16_len(command) > 10_000 {
        return Some("Command is too long (max 10000 characters)".to_string());
    }
    let description = input
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or("");
    if util::js_trim(description).is_empty() {
        return Some("description must not be empty".to_string());
    }
    let target = input.get("target").and_then(Value::as_str).unwrap_or("");
    if util::js_trim(target).is_empty() {
        return Some("target must not be empty".to_string());
    }
    None
}

/// `RemoteBash` 工具入口（发起方 Core）。
pub(crate) fn run_remote_bash(input: &Value, ctx: &ToolContext) -> ToolOutcome {
    if let Some(error) = validate_remote_bash_input(input) {
        return ToolOutcome::Error(error);
    }
    let Some(command) =
        input_str(input, "command").filter(|value| !util::js_trim(value).is_empty())
    else {
        return ToolOutcome::Error("RemoteBash: \"command\" is required".to_string());
    };
    let description = match input_str(input, "description")
        .filter(|value| !util::js_trim(value).is_empty())
    {
        Some(value) => value,
        None => return ToolOutcome::Error("RemoteBash: \"description\" is required".to_string()),
    };
    let Some(target) = input_str(input, "target").filter(|value| !util::js_trim(value).is_empty())
    else {
        return ToolOutcome::Error("RemoteBash: \"target\" is required".to_string());
    };
    let cwd = input_str(input, "cwd").filter(|value| !value.is_empty());
    let detach = js_coerce_bool(input.get("detach"));
    if !crate::config::cross_workspace_remote_bash() {
        return ToolOutcome::Error(
            "current host does not support cross-workspace remote bash".to_string(),
        );
    }
    if !detach {
        if let Some(construct) = find_detach_construct(&command) {
            return ToolOutcome::Error(remote_bash_detach_gate_message(construct));
        }
    }
    let Some(hook) = ctx.remote_bash.as_ref() else {
        return ToolOutcome::Error("RemoteBash: no remote bash runtime available".to_string());
    };
    let cancel = ctx.cancel.clone();
    if cancel_requested(&cancel) {
        return ToolOutcome::CommandFailed {
            text: "(无输出)\nCommand was interrupted".to_string(),
            exit_code: 130,
        };
    }
    // specs/069：前台死线由发起方掌握；schema 不暴露 `timeout`，内部测试可直接传
    // 覆盖值驱动超时自动转后台（与 Bash 的隐藏 timeout 同口径）。
    let timeout_ms =
        input_u64(input, "timeout").unwrap_or_else(|| default_bash_timeout_ms(&command));
    let request = RemoteBashRequest {
        session_id: ctx.session_id.clone(),
        execution_id: crate::util::unique_id("rbrun"),
        target_workspace_id: target,
        command,
        description,
        cwd,
        detach,
        timeout_ms,
    };
    // 手工转后台注册表与 Bash 共用：卡片按钮按 tool_use_id 置位，钩子轮询该标记。
    let manual_bg = ctx.tool_use_id.as_deref().map(register_manual_bg);
    let control = RemoteBashControl {
        cancel: cancel.clone(),
        manual_background: manual_bg,
    };
    let outcome = hook(request, control);
    unregister_manual_bg(ctx.tool_use_id.as_deref());
    match outcome {
        Ok(RemoteBashOutcome::Completed(result)) => {
            let exit_code = if result.canceled {
                130
            } else {
                result.exit_code
            };
            if result.canceled || exit_code != 0 {
                ToolOutcome::CommandFailed {
                    text: result.output,
                    exit_code,
                }
            } else {
                ToolOutcome::Success(result.output)
            }
        }
        Ok(RemoteBashOutcome::Backgrounded(background)) => {
            if background.manual {
                if let Some(pause) = &ctx.pause {
                    pause.request(Some(background.task_id.clone()));
                }
            }
            let reminder_label = crate::bash_task::background_reminder_interval_label(0);
            let text = format!(
                "Command moved to the background after {}ms (task ID: {}). It continues running in workspace `{}`. \
Output will be written to: {}. You will be notified automatically when it completes. \
If it is still running, you will get a progress reminder in {reminder_label}. \
Continue with other tasks in the meantime; if there is nothing else to do, end this turn.",
                background.elapsed_ms,
                background.task_id,
                background.target_workspace_id,
                background.output_path,
            );
            ToolOutcome::Success(text)
        }
        Err(error) => {
            if cancel_requested(&cancel) {
                ToolOutcome::CommandFailed {
                    text: "(无输出)\nCommand was interrupted".to_string(),
                    exit_code: 130,
                }
            } else {
                ToolOutcome::Error(error)
            }
        }
    }
}

/// 目标 Core 的 `UiRequest.remoteBashRequested` 业务执行。
///
/// 返回 `{ output, exitCode, canceled }` 或 `{ error }`；缺字段等协议错误由
/// 调用方（`ui_request.rs`）按 `Err` 报，这里只产出业务结果。目标 Core 不自行超时：
/// 命令执行到自然退出或被取消（发起方掌握前台死线与转后台）。
pub(crate) fn execute_remote_bash_request(
    request: &Value,
    cancel: Arc<AtomicBool>,
) -> Result<Value, String> {
    let workspace_path = request
        .get("workspacePath")
        .and_then(Value::as_str)
        .ok_or_else(|| "remoteBashRequested without workspacePath".to_string())?;
    let command = request
        .get("command")
        .and_then(Value::as_str)
        .ok_or_else(|| "remoteBashRequested without command".to_string())?;
    let cwd = match request.get("cwd") {
        Some(Value::String(value)) if !value.is_empty() => Some(value.clone()),
        Some(Value::String(_)) | Some(Value::Null) => None,
        Some(_) => return Err("remoteBashRequested cwd must be a string or null".to_string()),
        None => return Err("remoteBashRequested without cwd".to_string()),
    };
    let detach = request
        .get("detach")
        .and_then(Value::as_bool)
        .ok_or_else(|| "remoteBashRequested without detach".to_string())?;
    if !crate::config::cross_workspace_remote_bash() {
        return Ok(json!({ "error": "current host does not support cross-workspace remote bash" }));
    }
    if !detach {
        if let Some(construct) = find_detach_construct(command) {
            return Ok(json!({ "error": remote_bash_detach_gate_message(construct) }));
        }
    }
    let cwd_path = resolve_remote_cwd(workspace_path, cwd.as_deref());
    match std::fs::metadata(&cwd_path) {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => {
            return Ok(json!({
                "error": format!(
                    "working directory is not a directory: {}",
                    cwd_path.to_string_lossy()
                )
            }))
        }
        Err(error) => {
            return Ok(json!({
                "error": format!(
                    "working directory is not available: {}: {error}",
                    cwd_path.to_string_lossy()
                )
            }))
        }
    }
    match execute_foreground_command(command, &cwd_path, &cancel) {
        Ok(result) => Ok(json!({
            "output": result.output,
            "exitCode": result.exit_code,
            "canceled": result.canceled,
        })),
        Err(error) => Ok(json!({ "error": error })),
    }
}

fn resolve_remote_cwd(workspace_path: &str, cwd: Option<&str>) -> PathBuf {
    let base = Path::new(workspace_path);
    match cwd.filter(|value| !value.is_empty()) {
        None => base.to_path_buf(),
        Some(value) => {
            let path = Path::new(value);
            if path.is_absolute() {
                path.to_path_buf()
            } else {
                base.join(path)
            }
        }
    }
}

struct ForegroundResult {
    output: String,
    exit_code: i32,
    canceled: bool,
}

/// 在目标机器上执行一次命令：与 Bash 共用 shell 选择、用户 PATH、管道收集与进程树
/// 终止口径；不注册后台任务、不注入 `sed` Reminder。
///
/// 目标 Core 不自行超时（specs/069 FR-006）：执行到自然退出或被取消（发起方已转后台
/// 时命令继续跑；取消由 `remoteBashCancelRequested` 置位 `cancel` 触发）。
fn execute_foreground_command(
    command: &str,
    cwd: &Path,
    cancel: &AtomicBool,
) -> Result<ForegroundResult, String> {
    let shell = crate::shell::shell();
    let mut cmd = Command::new(&shell.path);
    cmd.args(&shell.args)
        .arg(command)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Err(error) = crate::shell_env::apply(&mut cmd) {
        return Err(format!("RemoteBash: {error}"));
    }
    util::hide_console(&mut cmd);
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(error) => return Err(format!("RemoteBash: spawn failed: {error}")),
    };
    let pid = child.id();
    let started = Instant::now();
    let full_output = std::sync::Arc::new(std::sync::Mutex::new(PipeSink::default()));
    let stop_readers = std::sync::Arc::new(AtomicBool::new(false));
    let stdout_handle = child.stdout.take().map(|pipe| {
        let full = std::sync::Arc::clone(&full_output);
        let stop = std::sync::Arc::clone(&stop_readers);
        std::thread::spawn(move || read_pipe(pipe, full, None, started, 0, stop))
    });
    let stderr_handle = child.stderr.take().map(|pipe| {
        let full = std::sync::Arc::clone(&full_output);
        let stop = std::sync::Arc::clone(&stop_readers);
        std::thread::spawn(move || read_pipe(pipe, full, None, started, 0, stop))
    });

    let mut canceled = false;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {}
            Err(error) => {
                crate::bash_task::kill_tree(&mut child, pid);
                stop_readers.store(true, Ordering::Relaxed);
                return Err(format!("RemoteBash: wait failed: {error}"));
            }
        }
        if cancel.load(Ordering::Relaxed) {
            crate::bash_task::kill_tree(&mut child, pid);
            stop_readers.store(true, Ordering::Relaxed);
            canceled = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(30));
    }

    let exit_status = child.wait().ok();
    let status_code = exit_status.and_then(|status| status.code()).unwrap_or(-1);
    let readers_done = readers_drain_within(&stdout_handle, &stderr_handle);
    if !readers_done {
        stop_readers.store(true, Ordering::Relaxed);
    }
    let (stdout, stderr) = if canceled || !readers_done {
        (full_output.lock().unwrap().snapshot_text(), String::new())
    } else {
        let stdout = stdout_handle
            .map(|handle| handle.join().unwrap_or_default())
            .unwrap_or_default();
        let stderr = stderr_handle
            .map(|handle| handle.join().unwrap_or_default())
            .unwrap_or_default();
        (
            crate::text_decode::decode_bytes(&stdout),
            crate::text_decode::decode_bytes(&stderr),
        )
    };

    let mut output = stdout;
    if !stderr.is_empty() {
        if !output.is_empty() {
            output.push('\n');
        }
        output.push_str(&stderr);
    }
    if canceled {
        let base = util::js_trim(&output);
        let mut content = if base.is_empty() {
            "(无输出)".to_string()
        } else {
            base.to_string()
        };
        content.push_str("\nCommand was interrupted");
        return Ok(ForegroundResult {
            output: content,
            exit_code: 130,
            canceled: true,
        });
    }
    if status_code != 0 {
        output.push_str(&format!("\nExit code: {status_code}"));
    }
    let trimmed = util::js_trim(&output);
    let content = if trimmed.is_empty() {
        "(无输出)".to_string()
    } else {
        trimmed.to_string()
    };
    Ok(ForegroundResult {
        output: content,
        exit_code: status_code,
        canceled: false,
    })
}
