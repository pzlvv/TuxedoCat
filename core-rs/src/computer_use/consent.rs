//! 应用授权与持久决定（`specs/072-computer-use/spec.md` FR-008）。
//!
//! - 连接级（本次连接允许 / 拒绝、系统输入授权）在服务层内存；
//! - 持久决定（「始终允许」「拒绝」）落 `~/<configDir>/computer-use/permissions.json`
//!   （可用 `--config <path>` 覆盖），格式 `{ "version": 1, "apps": { "<key>": "allow"|"deny" } }`，
//!   文件里还可带 `inputGap` 覆盖项（`ServerConfig` 读取）。

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_json::{json, Value};

use super::backend::AppEntry;
use super::error::{self, ToolError};

/// 授权模式：`elicit`（默认，走 MCP elicitation）或 `allow`（无人值守直接放行）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConsentMode {
    Elicit,
    Allow,
}

/// 用户对应用授权询问的选择
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppDecision {
    AllowOnce,
    AllowAlways,
    /// 明确选择「拒绝」：本次连接拒绝并持久保存
    Deny,
    /// 用户取消 / 关闭对话框：本次连接拒绝，不落持久决定
    Dismiss,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ElicitAction {
    Accept,
    Decline,
    Cancel,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ElicitOutcome {
    pub action: ElicitAction,
    pub content: Option<Value>,
}

impl ElicitOutcome {
    pub fn accepted(content: Option<Value>) -> ElicitOutcome {
        ElicitOutcome {
            action: ElicitAction::Accept,
            content,
        }
    }

    pub fn declined() -> ElicitOutcome {
        ElicitOutcome {
            action: ElicitAction::Decline,
            content: None,
        }
    }
}

/// MCP elicitation 往返（stdio 传输实现；单测用脚本化实现）。
pub trait Elicitor: Send + Sync {
    /// 客户端是否在 `initialize` 里声明了 elicitation 能力
    fn supports_elicitation(&self) -> bool;
    /// 发 `elicitation/create` 并等待用户应答；取消 / 错误也以 outcome 或 Err 返回
    fn elicit(&self, message: &str, requested_schema: &Value) -> Result<ElicitOutcome, ToolError>;
}

/// 无 elicitation 能力的客户端（HTTP 或未声明能力的 stdio 客户端）
pub struct NoElicitation;

impl Elicitor for NoElicitation {
    fn supports_elicitation(&self) -> bool {
        false
    }

    fn elicit(
        &self,
        _message: &str,
        _requested_schema: &Value,
    ) -> Result<ElicitOutcome, ToolError> {
        Ok(ElicitOutcome::declined())
    }
}

/// 应用身份键：AUMID / 可执行文件路径等；路径类不区分大小写（FR-008）
pub fn canonical_app_key(app: &AppEntry) -> String {
    let raw = app
        .executable
        .clone()
        .or_else(|| app.identity.clone())
        .unwrap_or_else(|| app.id.clone());
    let trimmed = raw.trim();
    let looks_like_path = trimmed.contains('\\')
        || trimmed.contains('/')
        || trimmed.to_ascii_lowercase().ends_with(".exe");
    if looks_like_path {
        trimmed.to_ascii_lowercase()
    } else {
        trimmed.to_string()
    }
}

/// 原子落盘（同目录临时文件 + rename；Windows 占用时退避重试）
fn write_atomic(path: &PathBuf, text: &str) -> Result<(), String> {
    let parent = path
        .parent()
        .map(|dir| dir.to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."));
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| "permissions.json".to_string());
    let temp = parent.join(format!(".{file_name}.{}.tmp", std::process::id()));
    std::fs::write(&temp, text)
        .map_err(|err| format!("写入临时文件 {} 失败: {err}", temp.display()))?;
    let mut last_error = String::new();
    for attempt in 0..10 {
        match std::fs::rename(&temp, path) {
            Ok(()) => return Ok(()),
            Err(err) => {
                last_error = err.to_string();
                std::thread::sleep(std::time::Duration::from_millis(5 * (attempt + 1) as u64));
            }
        }
    }
    let _ = std::fs::remove_file(&temp);
    Err(format!("替换 {} 失败: {last_error}", path.display()))
}

fn permissions_file_path() -> Result<PathBuf, String> {
    // `mcp-computer-use` 是独立子进程：宿主的 `hostEnvironmentProvided` 不会到达，
    // `config::config_home()` 会以「host environment is not provided yet」失败。这里按同一
    // 目录口径解析——宿主环境已注入时优先用它的 configDirName，否则取编译期默认值
    // （与 project.json 同源）。
    let config_dir_name = crate::config::host_environment()
        .map(|env| env.config_dir_name)
        .unwrap_or_else(|| crate::config::DEFAULT_CONFIG_DIR_NAME.to_string());
    Ok(crate::config::home_dir()?
        .join(config_dir_name)
        .join("computer-use")
        .join("permissions.json"))
}

/// 持久授权存储（服务器自有文件）
#[derive(Clone, Debug)]
pub struct GrantStore {
    path: PathBuf,
}

impl GrantStore {
    pub fn default_path() -> Result<GrantStore, String> {
        Ok(GrantStore {
            path: permissions_file_path()?,
        })
    }

    pub fn new(path: PathBuf) -> GrantStore {
        GrantStore { path }
    }

    pub fn path(&self) -> &PathBuf {
        &self.path
    }

    /// 读全部持久决定与可选配置；文件不存在视为空表，解析失败返回 Err（调用方拒绝写）
    fn load_document(&self) -> Result<BTreeMap<String, Value>, String> {
        let text = match std::fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
            Err(err) => return Err(format!("读取 {} 失败: {err}", self.path.display())),
        };
        if text.trim().is_empty() {
            return Ok(BTreeMap::new());
        }
        let value: Value = serde_json::from_str(&text)
            .map_err(|err| format!("解析 {} 失败: {err}", self.path.display()))?;
        let Some(object) = value.as_object() else {
            return Err(format!("解析 {} 失败: 根节点不是对象", self.path.display()));
        };
        Ok(object
            .iter()
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect())
    }

    fn save_document(&self, document: &BTreeMap<String, Value>) -> Result<(), String> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|err| format!("创建 {} 失败: {err}", parent.display()))?;
        }
        let mut object = serde_json::Map::new();
        for (key, value) in document {
            object.insert(key.clone(), value.clone());
        }
        let text = serde_json::to_string_pretty(&Value::Object(object))
            .map_err(|err| format!("序列化授权文件失败: {err}"))?;
        write_atomic(&self.path, &text)
    }

    /// 读某应用的持久决定（`"allow"` / `"deny"`）
    pub fn lookup(&self, app_key: &str) -> Result<Option<String>, String> {
        let document = self.load_document()?;
        let decision = document
            .get("apps")
            .and_then(Value::as_object)
            .and_then(|apps| apps.get(app_key))
            .and_then(Value::as_str)
            .map(|text| text.to_string());
        Ok(decision)
    }

    /// 写入某应用的持久决定（保留 `inputGap` 等其它键与全部既有条目）
    pub fn set(&self, app_key: &str, decision: &str) -> Result<(), String> {
        let mut document = self.load_document()?;
        let entry = document
            .entry("version".to_string())
            .or_insert_with(|| json!(1));
        if entry.as_i64().is_none() {
            *entry = json!(1);
        }
        let apps = document
            .entry("apps".to_string())
            .or_insert_with(|| json!({}));
        if !apps.is_object() {
            *apps = json!({});
        }
        if let Some(map) = apps.as_object_mut() {
            map.insert(app_key.to_string(), json!(decision));
        }
        self.save_document(&document)
    }

    /// 撤销全部（`app_key == None`）或单个应用的持久决定；返回撤销条数
    pub fn revoke(&self, app_key: Option<&str>) -> Result<usize, String> {
        let mut document = self.load_document()?;
        let Some(apps) = document.get_mut("apps").and_then(Value::as_object_mut) else {
            return Ok(0);
        };
        let count = match app_key {
            Some(key) => {
                if apps.remove(key).is_some() {
                    1
                } else {
                    0
                }
            }
            None => {
                let count = apps.len();
                apps.clear();
                count
            }
        };
        if count > 0 {
            self.save_document(&document)?;
        }
        Ok(count)
    }

    /// 列出全部持久决定（按 key 排序）
    pub fn list(&self) -> Result<Vec<(String, String)>, String> {
        let document = self.load_document()?;
        let mut result: Vec<(String, String)> = document
            .get("apps")
            .and_then(Value::as_object)
            .map(|apps| {
                apps.iter()
                    .filter_map(|(key, value)| {
                        value
                            .as_str()
                            .map(|decision| (key.clone(), decision.to_string()))
                    })
                    .collect()
            })
            .unwrap_or_default();
        result.sort();
        Ok(result)
    }

    /// 文件里的可选 `inputGap` 配置（`FR-007` 的可覆盖策略）
    pub fn input_gap_config(&self) -> Option<Value> {
        self.load_document()
            .ok()
            .and_then(|document| document.get("inputGap").cloned())
    }

    /// 无人值守 / 客户端不支持 elicitation 时的统一拒绝错误
    pub fn client_unsupported_error(kind: &str) -> ToolError {
        let (code, label) = if kind == "system" {
            (error::SYSTEM_INPUT_APPROVAL_REQUIRED, "system input")
        } else {
            (error::APP_APPROVAL_REQUIRED, "app access")
        };
        ToolError::new(
            code,
            format!(
                "{label} requires user approval but the MCP client did not declare elicitation capability"
            ),
        )
    }

    /// 应用授权询问的 schema（枚举单选）
    pub fn app_consent_schema() -> Value {
        json!({
            "type": "object",
            "properties": {
                "decision": {
                    "type": "string",
                    "title": "App access",
                    "enum": ["allow_session", "allow_always", "deny"],
                    "enumNames": ["Allow for this connection", "Always allow", "Deny"],
                }
            },
            "required": ["decision"],
        })
    }

    /// 解析应用授权询问结果（accept + decision；decline / cancel 视为拒绝）
    pub fn parse_app_consent(outcome: &ElicitOutcome) -> AppDecision {
        match outcome.action {
            ElicitAction::Accept => match outcome
                .content
                .as_ref()
                .and_then(|content| content.get("decision"))
                .and_then(Value::as_str)
            {
                Some("allow_always") => AppDecision::AllowAlways,
                Some("allow_session") => AppDecision::AllowOnce,
                Some("deny") => AppDecision::Deny,
                _ => AppDecision::Dismiss,
            },
            ElicitAction::Decline | ElicitAction::Cancel => AppDecision::Dismiss,
        }
    }

    /// 系统输入授权询问的 schema（布尔确认）
    pub fn system_input_schema() -> Value {
        json!({
            "type": "object",
            "properties": {
                "allow": {
                    "type": "boolean",
                    "title": "Allow system keyboard and mouse input",
                    "default": false,
                }
            },
            "required": ["allow"],
        })
    }

    /// 解析系统输入授权结果（只有 accept + allow=true 才算允许）
    pub fn parse_system_input(outcome: &ElicitOutcome) -> bool {
        if outcome.action != ElicitAction::Accept {
            return false;
        }
        outcome
            .content
            .as_ref()
            .and_then(|content| content.get("allow"))
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }
}
