//! `tools` 的单元测试夹具与「定义 / 分派 / 路径解析」用例。
//!
//! 按工具族拆出的用例在兄弟模块里（`tools_bash_tests.rs` / `tools_read_tests.rs` /
//! `tools_write_edit_tests.rs` / `tools_search_tests.rs` / `tools_todo_ask_tests.rs` /
//! `tools_parity_tests.rs` / `tools_bash_lifecycle_tests.rs` /
//! `tools_agent_transfer_tests.rs` / `tools_skill_tests.rs`），
//! 它们统一 `use super::tests::*` 取这里的夹具——夹具只有一份，不在各文件里各写一套。

use super::*;
use crate::test_support::Sandbox;
use serde_json::json;

pub(super) fn context(sandbox: &Sandbox) -> ToolContext {
    ToolContext {
        session_id: "s-tools".to_string(),
        tool_use_id: None,
        pause: None,
        cwd: sandbox.workspace.to_string_lossy().to_string(),
        on_progress: None,
        cancel: None,
        user_choice: None,
        background: None,
        subagent: None,
        transfer: None,
        remote_bash: None,
        work_view: crate::tools::WorkViewState::Workspace,
    }
}

pub(super) fn text(outcome: &ToolOutcome) -> String {
    outcome.text().to_string()
}

/// 十六进制串 -> 字节（对照表夹具用；两侧 parity 测试共享同一份 hex 写法）
pub(super) fn decode_hex(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    let mut index = 0;
    while index + 1 < bytes.len() {
        let high = (bytes[index] as char).to_digit(16).expect("hex high");
        let low = (bytes[index + 1] as char).to_digit(16).expect("hex low");
        out.push((high * 16 + low) as u8);
        index += 2;
    }
    out
}

// ==================== 定义与分发 ====================

pub(super) fn background_hooks(
    captured: &std::sync::Arc<BackgroundCapture>,
) -> crate::bash_task::Hooks {
    let notify = std::sync::Arc::clone(captured);
    let sync = std::sync::Arc::clone(captured);
    crate::bash_task::Hooks {
        notify: std::sync::Arc::new(move |session_id: &str, content: &str| {
            notify
                .notifications
                .lock()
                .unwrap()
                .push((session_id.to_string(), content.to_string()));
        }),
        sync_background: std::sync::Arc::new(move |session_id: &str| {
            sync.background_syncs
                .lock()
                .unwrap()
                .push(session_id.to_string());
        }),
    }
}

pub(super) fn background_context(
    sandbox: &Sandbox,
    captured: std::sync::Arc<BackgroundCapture>,
) -> ToolContext {
    ToolContext {
        session_id: "s-bg".to_string(),
        tool_use_id: None,
        pause: None,
        cwd: sandbox.workspace.to_string_lossy().to_string(),
        on_progress: None,
        cancel: None,
        user_choice: None,
        background: Some(background_hooks(&captured)),
        subagent: None,
        transfer: None,
        remote_bash: None,
        work_view: crate::tools::WorkViewState::Workspace,
    }
}

#[derive(Default)]
pub(super) struct BackgroundCapture {
    pub(super) notifications: std::sync::Mutex<Vec<(String, String)>>,
    pub(super) background_syncs: std::sync::Mutex<Vec<String>>,
}

pub(super) fn wait_for_background_notification(
    captured: &BackgroundCapture,
    timeout_ms: u64,
) -> Option<(String, String)> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
    loop {
        if let Some(item) = captured.notifications.lock().unwrap().first().cloned() {
            return Some(item);
        }
        if std::time::Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// 单测用的最小 xlsx 单元格
pub(super) enum XlsxCell {
    Text(&'static str),
    Number(f64),
    Bool(bool),
    /// `t="d"`（ISO 8601 日期）单元格
    Iso(&'static str),
}

pub(super) fn column_letter(index: usize) -> String {
    let mut n = index;
    let mut out = String::new();
    loop {
        out.insert(0, (b'A' + (n % 26) as u8) as char);
        if n < 26 {
            break;
        }
        n = n / 26 - 1;
    }
    out
}

/// 现造一个最小 xlsx（inline string，无 sharedStrings），只含一个 sheet。
pub(super) fn write_minimal_xlsx(path: &std::path::Path, sheet_name: &str, rows: &[Vec<XlsxCell>]) {
    use std::io::Write;

    let mut cell_xml = String::new();
    for (row_index, row) in rows.iter().enumerate() {
        let row_number = row_index + 1;
        cell_xml.push_str(&format!("<row r=\"{row_number}\">"));
        for (col_index, cell) in row.iter().enumerate() {
            let reference = format!("{}{row_number}", column_letter(col_index));
            match cell {
                XlsxCell::Text(value) => cell_xml.push_str(&format!(
                    "<c r=\"{reference}\" t=\"inlineStr\"><is><t>{value}</t></is></c>"
                )),
                XlsxCell::Number(value) => {
                    cell_xml.push_str(&format!("<c r=\"{reference}\"><v>{value}</v></c>"))
                }
                XlsxCell::Bool(value) => cell_xml.push_str(&format!(
                    "<c r=\"{reference}\" t=\"b\"><v>{}</v></c>",
                    if *value { 1 } else { 0 }
                )),
                XlsxCell::Iso(value) => {
                    cell_xml.push_str(&format!("<c r=\"{reference}\" t=\"d\"><v>{value}</v></c>"))
                }
            }
        }
        cell_xml.push_str("</row>");
    }

    let max_col = rows.iter().map(Vec::len).max().unwrap_or(1).max(1);
    let dimension = format!("A1:{}{}", column_letter(max_col - 1), rows.len().max(1));
    let sheet_xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
         <worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">\
         <dimension ref=\"{dimension}\"/><sheetData>{cell_xml}</sheetData></worksheet>"
    );
    let content_types = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
         <Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\
         <Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\
         <Default Extension=\"xml\" ContentType=\"application/xml\"/>\
         <Override PartName=\"/xl/workbook.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml\"/>\
         <Override PartName=\"/xl/worksheets/sheet1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml\"/>\
         </Types>";
    let root_rels = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
         <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
         <Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"xl/workbook.xml\"/>\
         </Relationships>";
    let workbook = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
         <workbook xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" \
         xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\">\
         <sheets><sheet name=\"{sheet_name}\" sheetId=\"1\" r:id=\"rId1\"/></sheets></workbook>"
    );
    let workbook_rels = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
         <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
         <Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet\" Target=\"worksheets/sheet1.xml\"/>\
         </Relationships>";

    let file = std::fs::File::create(path).expect("create xlsx");
    let mut archive = zip::ZipWriter::new(file);
    for (name, content) in [
        ("[Content_Types].xml", content_types),
        ("_rels/.rels", root_rels),
        ("xl/workbook.xml", workbook.as_str()),
        ("xl/_rels/workbook.xml.rels", workbook_rels),
        ("xl/worksheets/sheet1.xml", sheet_xml.as_str()),
    ] {
        archive
            .start_file(name, zip::write::SimpleFileOptions::default())
            .expect("start_file");
        archive.write_all(content.as_bytes()).expect("write");
    }
    archive.finish().expect("finish xlsx");
}

pub(super) fn grep_sandbox(name: &str) -> Sandbox {
    let sandbox = Sandbox::new(name);
    sandbox.point_extension_at_repo();
    sandbox.write_file(
        "src/a.ts",
        "export const alpha = 1;\nexport const beta = 2;\n",
    );
    sandbox.write_file("src/b.ts", "const gamma = 3;\n");
    sandbox.write_file("notes.md", "alpha\n");
    sandbox
}

/// 造一条 assistant 的 `TodoWrite` tool_use
pub(super) fn todo_tool_use(id: &str, todos: Value) -> Value {
    json!({
        "type": "assistant",
        "message": {
            "role": "assistant",
            "content": [{
                "type": "tool_use",
                "id": id,
                "name": "TodoWrite",
                "input": { "todos": todos },
            }],
        },
        "uuid": format!("a-{id}"),
        "timestamp": 1,
    })
}

/// 造对应的 tool_result（`exit_code` 0 = 成功，非 0 = 失败）
pub(super) fn todo_tool_result(id: &str, exit_code: i64) -> Value {
    json!({
        "type": "user",
        "message": {
            "role": "user",
            "content": [{
                "type": "tool_result",
                "tool_use_id": id,
                "content": "Todos have been modified successfully",
                "exit_code": exit_code,
            }],
        },
        "uuid": format!("r-{id}"),
        "timestamp": 2,
    })
}

/// 把一组消息写成一个对话（含 meta.json，`project_of_session` 才找得到）
pub(super) fn seed_conversation(sandbox: &Sandbox, session_id: &str, messages: Vec<Value>) {
    let project = sandbox.workspace.to_string_lossy().to_string();
    crate::history::create_conversation(
        session_id,
        &project,
        json!({ "sessionId": session_id, "project": project }),
    )
    .unwrap();
    crate::history::replace_messages(session_id, &project, &messages).unwrap();
}

/// 注入固定用户应答的 ToolContext
pub(super) fn ask_context(sandbox: &Sandbox, response: Value) -> ToolContext {
    ToolContext {
        session_id: "s-ask".to_string(),
        tool_use_id: None,
        pause: None,
        cwd: sandbox.workspace.to_string_lossy().to_string(),
        on_progress: None,
        cancel: None,
        user_choice: Some(std::sync::Arc::new(move |_options: &Value| {
            Ok(response.clone())
        })),
        background: None,
        subagent: None,
        transfer: None,
        remote_bash: None,
        work_view: crate::tools::WorkViewState::Workspace,
    }
}

/// 起一个「稍后置位」的取消标记（模拟 `abortRequested`）
pub(super) fn cancel_after(millis: u64) -> std::sync::Arc<std::sync::atomic::AtomicBool> {
    let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let setter = std::sync::Arc::clone(&flag);
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(millis));
        setter.store(true, Ordering::Relaxed);
    });
    flag
}

/// 单测进程的宿主环境快照是全局状态：跨工作区能力位显式设置并持 `serial` 锁。
pub(super) fn set_cross_workspace_capability(enabled: bool) {
    crate::config::set_host_environment(crate::config::HostEnvironment {
        extension_path: "D:/ext".to_string(),
        log_to_console: false,
        config_dir_name: ".test-core".to_string(),
        cross_workspace_agent: enabled,
        cross_workspace_transfer: enabled,
        cross_workspace_remote_bash: enabled,
    });
}

/// 测试用钩子组装：`spawn_queued` 的接线与 `engine::subagent_hooks` 同款——
/// 快路径直取槽位当场创建，超上限进 FIFO 队列由后台创建（失败归还槽位）。
/// 单测没有 Core，后台创建失败不做带外回报（生产路径由引擎 emit message）。
pub(super) fn test_hooks(
    spawn: std::sync::Arc<dyn Fn(SubAgentRequest) -> Result<String, String> + Send + Sync>,
    spawn_remote: std::sync::Arc<dyn Fn(SubAgentRequest) -> Result<String, String> + Send + Sync>,
) -> SubAgentHooks {
    let inline_spawn = std::sync::Arc::clone(&spawn);
    let inline_remote = std::sync::Arc::clone(&spawn_remote);
    let queued_spawn = std::sync::Arc::clone(&spawn);
    let queued_remote = std::sync::Arc::clone(&spawn_remote);
    SubAgentHooks {
        spawn_queued: std::sync::Arc::new(move |request, cancel| {
            let deferred_request = request.clone();
            let deferred_creator = request.creator_session_id.clone();
            match crate::subagent::request_slot_or_defer(&request.creator_session_id, cancel, {
                let queued_spawn = std::sync::Arc::clone(&queued_spawn);
                let queued_remote = std::sync::Arc::clone(&queued_remote);
                move || {
                    let spawned = match &deferred_request.target {
                        Some(_) => queued_remote(deferred_request.clone()),
                        None => queued_spawn(deferred_request.clone()),
                    };
                    if spawned.is_err() {
                        crate::subagent::release_slot(&deferred_creator);
                    }
                }
            }) {
                crate::subagent::SlotDecision::Acquired => {
                    let spawned = match &request.target {
                        Some(_) => inline_remote(request.clone()),
                        None => inline_spawn(request.clone()),
                    };
                    match spawned {
                        Ok(id) => Ok(SubAgentDispatch::Created(id)),
                        Err(error) => {
                            crate::subagent::release_slot(&request.creator_session_id);
                            Err(error)
                        }
                    }
                }
                crate::subagent::SlotDecision::Queued => Ok(SubAgentDispatch::Queued),
                crate::subagent::SlotDecision::Canceled => Ok(SubAgentDispatch::Canceled),
            }
        }),
        deliver: std::sync::Arc::new(|_, _, _| Ok(())),
    }
}

/// 构造 Transfer 测试上下文：钩子与取消标记按需注入。
pub(super) fn transfer_test_context(
    hook: Option<TransferHook>,
    cancel: Option<std::sync::atomic::AtomicBool>,
) -> ToolContext {
    ToolContext {
        session_id: "s-transfer".to_string(),
        cwd: ".".to_string(),
        tool_use_id: None,
        on_progress: None,
        cancel: cancel.map(std::sync::Arc::new),
        pause: None,
        user_choice: None,
        background: None,
        subagent: None,
        transfer: hook,
        remote_bash: None,
        work_view: crate::tools::WorkViewState::Workspace,
    }
}

// ==================== Transfer × Overlay 视图端（specs/056）====================

/// 造一个 `<workspace>/.agents/skills/<name>/SKILL.md`。
pub(super) fn write_workspace_skill(sandbox: &Sandbox, name: &str, frontmatter: &str) {
    let dir = sandbox.workspace.join(".agents").join("skills").join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("SKILL.md"),
        format!(
            "---
{frontmatter}
---

Body of {name}
"
        ),
    )
    .unwrap();
}

/// 守卫用例的公共前置：清空静态表（用例间不串味），返回沙箱与 ctx。
///
/// 与既有用例的区别：这里的用例**刻意不 seed**，走的就是「本会话没读过」的真实
/// 路径；需要「读过」的场景显式调 `seed_read` 或真的跑一次 Read。
pub(super) fn guard_setup(name: &str) -> (Sandbox, ToolContext) {
    let sandbox = Sandbox::new(name);
    crate::read_guard::reset_for_test();
    let ctx = context(&sandbox);
    (sandbox, ctx)
}

/// `Skill` 工具的位置不变式（见 tools.rs 的加载期校验）：
/// 工具列表的最后一项必须是 `Skill`，否则提示词组装会把
/// 动态技能内容当成静态提示词打进系统提示。
#[test]
fn skill_tool_is_last_in_definitions() {
    assert_skill_tool_is_last();
    let names: Vec<String> = definitions()
        .iter()
        .filter_map(|tool| tool.get("name").and_then(Value::as_str).map(str::to_string))
        .collect();
    assert_eq!(
        names,
        vec![
            "Bash",
            "Read",
            "Write",
            "Edit",
            "Grep",
            "Glob",
            "TodoWrite",
            "Agent",
            "Reply",
            "Transfer",
            "RemoteBash",
            "AskUserQuestion",
            "WebSearch",
            "WebFetch",
            "Skill"
        ]
    );
}

#[test]
fn definitions_cover_every_builtin_tool() {
    let definitions = definitions();
    let names: Vec<String> = definitions
        .iter()
        .filter_map(|tool| tool.get("name").and_then(Value::as_str).map(str::to_string))
        .collect();
    assert_eq!(
        names,
        vec![
            "Bash",
            "Read",
            "Write",
            "Edit",
            "Grep",
            "Glob",
            "TodoWrite",
            "Agent",
            "Reply",
            "Transfer",
            "RemoteBash",
            "AskUserQuestion",
            "WebSearch",
            "WebFetch",
            "Skill"
        ]
    );
    for tool in &definitions {
        assert!(
            tool.get("description")
                .and_then(Value::as_str)
                .is_some_and(|text| !text.is_empty()),
            "missing description: {tool}"
        );
        let schema = tool.get("input_schema").expect("input_schema");
        assert_eq!(schema["type"], "object");
        assert!(schema["properties"].is_object());
    }
    // Bash 的 command 与 description 都是必填项（`description` 供卡片标题 / 后台任务
    // 清单 / 完成通知使用，模型必须给）
    let bash = definitions
        .iter()
        .find(|tool| tool["name"] == "Bash")
        .expect("Bash definition");
    assert_eq!(
        bash["input_schema"]["required"],
        json!(["command", "description"])
    );
}

#[test]
fn execute_reports_unknown_tools() {
    let sandbox = Sandbox::new("tools-unknown");
    let outcome = execute("NoSuchTool", &json!({}), &context(&sandbox));
    assert!(outcome.is_error());
    // 工具不存在分支的错误文案
    assert_eq!(text(&outcome), "Error: Tool \"NoSuchTool\" not found");
}

#[test]
fn execute_dispatches_to_the_right_tool() {
    let sandbox = Sandbox::new("tools-dispatch");
    sandbox.write_file("a.txt", "hello\n");
    let ctx = context(&sandbox);

    assert!(!execute("Read", &json!({ "file_path": "a.txt" }), &ctx).is_error());
    assert!(!execute(
        "Write",
        &json!({ "file_path": "b.txt", "content": "x" }),
        &ctx
    )
    .is_error());
    assert!(!execute(
        "Edit",
        &json!({
            "file_path": "b.txt", "old_string": "x", "new_string": "y"
        }),
        &ctx
    )
    .is_error());
    assert!(!execute(
        "Bash",
        &json!({ "command": "echo ok", "description": "test command" }),
        &ctx
    )
    .is_error());
    assert!(!execute("TodoWrite", &json!({ "todos": [] }), &ctx).is_error());
}

// ==================== 路径与入参 ====================

#[test]
fn expand_path_keeps_absolute_and_joins_relative() {
    let cwd = "D:/repo";
    assert_eq!(
        expand_path(cwd, "a/b.txt"),
        Path::new("D:/repo").join("a/b.txt")
    );
    let absolute = if cfg!(windows) {
        "C:/tmp/x.txt"
    } else {
        "/tmp/x.txt"
    };
    assert_eq!(expand_path(cwd, absolute), PathBuf::from(absolute));
}

#[test]
#[cfg(windows)]
fn expand_path_preserves_the_drive_letter_case_for_slash_paths() {
    // 盘符**原样保留**
    // （`path.normalize('c:\\/Users') === 'c:\\Users'`），只有 WSL 的
    // `/mnt/d/...` 才把盘符大写。
    assert_eq!(
        expand_path("D:/repo", "/c/Users/x")
            .to_string_lossy()
            .to_string(),
        "c:\\Users\\x"
    );
    assert_eq!(
        expand_path("D:/repo", "/C/Users/x")
            .to_string_lossy()
            .to_string(),
        "C:\\Users\\x"
    );
    assert_eq!(
        expand_path("D:/repo", "/mnt/d/git/proj")
            .to_string_lossy()
            .to_string(),
        "D:\\git\\proj"
    );
}

#[test]
fn expand_path_handles_multibyte_paths_without_panicking() {
    // 回归：WSL 分支曾用 `path[..5]` 按字节切片比较 `/mnt/`，多字节路径（如中文）
    // 在第 5 个字节不是字符边界时直接 panic，导致 Core 进程崩溃。
    let cwd = "D:/repo";
    assert_eq!(expand_path(cwd, "你你你"), Path::new(cwd).join("你你你"));
    assert_eq!(
        expand_path(cwd, "目录/文件.txt"),
        Path::new(cwd).join("目录/文件.txt")
    );
    // 长度够、但不是 /mnt/ 前缀的多字节路径同样不能 panic
    assert_eq!(
        expand_path(cwd, "你好世界你好"),
        Path::new(cwd).join("你好世界你好")
    );
}

#[test]
fn node_is_absolute_treats_a_leading_separator_as_absolute_on_windows() {
    // 与 Node `path.isAbsolute` 同口径（按宿主平台的 path 模块）：`/tmp/x` 在两个
    // 平台都是绝对；`\tmp\x` 只有 win32 语义下是绝对（当前盘根路径），posix 上
    // 反斜杠是普通文件名字符、它是相对路径（Glob 的绝对模式分支据此拆分基准目录）。
    assert!(is_absolute_like_node("/tmp/x"));
    assert!(!is_absolute_like_node("a/b"));
    assert!(!is_absolute_like_node(""));
    if cfg!(windows) {
        assert!(is_absolute_like_node("\\tmp\\x"));
        assert!(is_absolute_like_node("C:/tmp/x"));
        assert!(is_absolute_like_node("\\\\server\\share\\x"));
        // 相对 glob 不能误判成绝对
        assert!(!is_absolute_like_node("*.txt"));
        assert!(!is_absolute_like_node("sub/*.txt"));
    }
}

// ==================== 路径展开对照表 ====================

mod path_parity_tests {
    use super::*;

    /// 行为对照表（数据见 core-rs/fixtures/）。
    ///
    /// 断言「Rust 的 `tools::expand_path` == 本表」。对照表里的 `__CWD__` / `__HOME__`
    /// 是占位符，分隔符统一为 `/`。
    const FIXTURE: &str = include_str!("../fixtures/path.json");

    fn current_platform() -> &'static str {
        if cfg!(windows) {
            "win32"
        } else if cfg!(target_os = "macos") {
            "darwin"
        } else {
            "linux"
        }
    }

    #[test]
    fn matches_the_shared_path_table() {
        let fixture: Value = serde_json::from_str(FIXTURE).expect("对照表必须是合法 JSON");
        let cases = fixture
            .get("cases")
            .and_then(Value::as_array)
            .expect("对照表缺少 cases");
        assert!(!cases.is_empty(), "对照表不能为空");

        let sandbox = Sandbox::new("tools-path-parity");
        let cwd = sandbox.workspace.to_string_lossy().to_string();
        let forward_cwd = cwd.replace('\\', "/");
        let forward_home = home_dir().to_string_lossy().replace('\\', "/");
        let canonicalize = |value: &str| {
            value
                .replace('\\', "/")
                .replace(&forward_cwd, "__CWD__")
                .replace(&forward_home, "__HOME__")
        };

        let mut failures: Vec<String> = Vec::new();
        for case in cases {
            if let Some(platform) = case.get("platform").and_then(Value::as_str) {
                if platform != current_platform() {
                    continue;
                }
            }
            let name = case
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("<unnamed>");
            let input = case
                .get("input")
                .and_then(Value::as_str)
                .expect("用例缺少 input")
                .replace("__CWD__", &cwd);
            let expected = case
                .get("expected")
                .and_then(Value::as_str)
                .expect("用例缺少 expected");
            let actual = canonicalize(&expand_path(&cwd, &input).to_string_lossy());
            if actual != expected {
                failures.push(format!(
                    "{name}: input={input:?} expected={expected:?} actual={actual:?}"
                ));
            }
        }

        assert!(
            failures.is_empty(),
            "路径展开与对照表不一致：\n{}",
            failures.join("\n")
        );
    }
}
