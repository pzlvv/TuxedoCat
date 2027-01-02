//! 电脑操控（Computer Use）：集成在 Core 里的 Windows 原生 MCP 服务器
//! （`specs/072-computer-use/spec.md`）。
//!
//! 入口是 Core 的隐藏动作 `mcp-computer-use`（`cli.rs` 解析、`main.rs` 分派）：
//! - 以 stdio 说 MCP（`server.rs`）；
//! - 工具集 / 严格校验（`tools.rs`）、模型规则（`instructions.rs`）；
//! - 授权与持久决定（`consent.rs`）、服务层状态机（`service.rs`）；
//! - 原生桌面适配层：生产走 `windows/`（Win32 / UI Automation），单测走 `fake/`；
//! - 窗口截图 PNG 编码（`png.rs`）。
//!
//! 能力仅限 Windows 本机交互式桌面；非 Windows 平台调用直接报不支持（非零退出）。

use std::path::PathBuf;
use std::sync::Arc;

pub mod backend;
pub mod consent;
pub mod error;
pub mod instructions;
pub mod png;
pub mod server;
pub mod service;
pub mod tools;

#[cfg(windows)]
mod windows;

#[cfg(test)]
pub mod fake;

use consent::{ConsentMode, GrantStore};
use service::ServerConfig;

/// `mcp-computer-use` 子命令的选项（`cli.rs` 解析后传入）
#[derive(Clone, Debug, PartialEq)]
pub struct ComputerUseArgs {
    pub consent: ConsentMode,
    pub block_system_input: bool,
    pub config: Option<PathBuf>,
    pub list_grants: bool,
    /// `Some(None)` 撤销全部；`Some(Some(app))` 撤销指定应用
    pub revoke: Option<Option<String>>,
}

impl Default for ComputerUseArgs {
    fn default() -> ComputerUseArgs {
        ComputerUseArgs {
            consent: ConsentMode::Elicit,
            block_system_input: false,
            config: None,
            list_grants: false,
            revoke: None,
        }
    }
}

impl ComputerUseArgs {
    /// 解析 `mcp-computer-use` 之后的参数
    pub fn parse(args: &[String]) -> Result<ComputerUseArgs, String> {
        let mut parsed = ComputerUseArgs::default();
        let mut index = 0;
        while index < args.len() {
            let arg = args[index].as_str();
            match arg {
                "--consent" => {
                    let value = args
                        .get(index + 1)
                        .ok_or("--consent requires a value (elicit | allow)")?;
                    parsed.consent = match value.as_str() {
                        "elicit" => ConsentMode::Elicit,
                        "allow" => ConsentMode::Allow,
                        other => {
                            return Err(format!("--consent must be elicit or allow (got {other})"))
                        }
                    };
                    index += 2;
                }
                "--block-system-input" => {
                    parsed.block_system_input = true;
                    index += 1;
                }
                "--config" => {
                    let value = args.get(index + 1).ok_or("--config requires a path")?;
                    if value.is_empty() {
                        return Err("--config requires a non-empty path".to_string());
                    }
                    parsed.config = Some(PathBuf::from(value));
                    index += 2;
                }
                "--list-grants" => {
                    parsed.list_grants = true;
                    index += 1;
                }
                "--revoke" => {
                    let next = args.get(index + 1);
                    match next {
                        Some(value) if !value.starts_with("--") => {
                            parsed.revoke = Some(Some(value.clone()));
                            index += 2;
                        }
                        _ => {
                            parsed.revoke = Some(None);
                            index += 1;
                        }
                    }
                }
                other if other.starts_with("--revoke=") => {
                    let value = other.trim_start_matches("--revoke=");
                    parsed.revoke = Some(if value.is_empty() {
                        None
                    } else {
                        Some(value.to_string())
                    });
                    index += 1;
                }
                other => return Err(format!("unknown option for mcp-computer-use: {other}")),
            }
        }
        if parsed.list_grants && parsed.revoke.is_some() {
            return Err("--list-grants and --revoke are mutually exclusive".to_string());
        }
        Ok(parsed)
    }
}

/// 当前平台是否支持电脑操控（仅 Windows）
pub fn platform_supported() -> bool {
    cfg!(windows)
}

fn open_grant_store(args: &ComputerUseArgs) -> Result<GrantStore, String> {
    match &args.config {
        Some(path) => Ok(GrantStore::new(path.clone())),
        None => GrantStore::default_path(),
    }
}

/// 管理类动作（不进入 MCP 服务）；返回 `Some(输出文本)` 表示已处理
pub fn run_grants_action(args: &ComputerUseArgs) -> Result<Option<String>, String> {
    // 普通 MCP 模式不打开授权文件（授权文件路径由服务器按需解析）
    if !args.list_grants && args.revoke.is_none() {
        return Ok(None);
    }
    let store = open_grant_store(args)?;
    if args.list_grants {
        let grants = store.list()?;
        if grants.is_empty() {
            return Ok(Some("(no persistent grants)".to_string()));
        }
        let lines: Vec<String> = grants
            .into_iter()
            .map(|(app, decision)| format!("{app}\t{decision}"))
            .collect();
        return Ok(Some(lines.join("\n")));
    }
    if let Some(target) = &args.revoke {
        let count = store.revoke(target.as_deref())?;
        return Ok(Some(format!("revoked {count}")));
    }
    Ok(None)
}

/// 以命令行参数运行子命令（`main.rs` 分派入口）
pub fn run_with(args: ComputerUseArgs) -> i32 {
    match run_grants_action(&args) {
        Ok(Some(output)) => {
            println!("{output}");
            return 0;
        }
        Ok(None) => {}
        Err(err) => {
            eprintln!("[computer-use] {err}");
            return 1;
        }
    }
    if !platform_supported() {
        eprintln!(
            "{{\"code\":\"{}\",\"message\":\"computer use is only supported on Windows interactive desktops\"}}",
            error::SESSION_UNAVAILABLE
        );
        return 1;
    }
    let mut config = ServerConfig {
        consent_mode: args.consent,
        block_system_input: args.block_system_input,
        config_path: args.config.clone(),
        ..ServerConfig::default()
    };
    // 打开授权文件读取可选 inputGap 覆盖
    if let Ok(store) = open_grant_store(&args) {
        config.apply_input_gap_override(store.input_gap_config().as_ref());
    }
    #[cfg(windows)]
    {
        let backend = Arc::new(windows::WindowsBackend::new());
        server::serve_stdio(backend, config)
    }
    #[cfg(not(windows))]
    {
        let _ = config;
        1
    }
}

/// 测试 / 内部入口：解析原始参数并运行
pub fn run(args: &[String]) -> i32 {
    match ComputerUseArgs::parse(args) {
        Ok(parsed) => run_with(parsed),
        Err(message) => {
            eprintln!("mcp-computer-use: {message}");
            2
        }
    }
}
