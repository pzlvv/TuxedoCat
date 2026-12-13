//! TodoWrite / AskUserQuestion / Skill 工具。
//!
//! 由 `src/tools.rs` 声明为子模块；父模块与兄弟模块的条目经 `use super::…` 引入。

use super::*;
use serde_json::json;

// ==================== TodoWrite ====================

/// 会话 Todo 条目（`TodoWrite` 的元素，`docs/features/todo-list.md` FR-001）。
///
/// 字段名与 `src/shared/types.ts` 的 `TodoEntry` 逐字对应；两个字段全必选，缺省值由
/// `run_todo_write` 的校验与 `rebuild_todos_from_history` 的规范化各自补齐。
#[derive(Clone, serde::Serialize)]
pub(crate) struct TodoEntry {
    pub content: String,
    pub status: String,
}

/// 会话 Todo 表：`sessionId → 清单`。
///
/// 它是 Todo 状态的**唯一持有者**（`docs/features/todo-list.md` FR-001）：`TodoWrite` 成功
/// 即写表，宿主经 `sessionTodosRequested` 索取，变更时由 `todosChanged` 推送。进程重启后
/// 表为空，首次被索取 / 写入前由 `rebuild_todos_from_history` 从会话文件重建。
pub(crate) static TODOS: std::sync::Mutex<Option<HashMap<String, Vec<TodoEntry>>>> =
    std::sync::Mutex::new(None);

/// 取表锁；锁中毒（持锁线程 panic）时沿用内部数据继续，不让后续每次调用都 panic。
pub(crate) fn lock_todos() -> std::sync::MutexGuard<'static, Option<HashMap<String, Vec<TodoEntry>>>>
{
    TODOS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 会话关闭 / 删除时清掉该会话的 Todo 表，避免全局表无界增长。
pub(crate) fn clear_session_todos(session_id: &str) {
    if let Some(table) = lock_todos().as_mut() {
        table.remove(session_id);
    }
}

/// 清单 → 契约载荷（`TodoEntry[]`）。空清单也是合法载荷（表示「没有 Todo」）。
pub(crate) fn todos_to_value(entries: &[TodoEntry]) -> Value {
    Value::Array(
        entries
            .iter()
            .map(|entry| serde_json::to_value(entry).unwrap_or(Value::Null))
            .collect(),
    )
}

/// 写表并返回清单载荷；`TodoWrite` 成功与重建共用这一个写入点。
pub(crate) fn store_session_todos(session_id: &str, entries: Vec<TodoEntry>) -> Value {
    let value = todos_to_value(&entries);
    let mut guard = lock_todos();
    guard
        .get_or_insert_with(HashMap::new)
        .insert(session_id.to_string(), entries);
    value
}

/// 会话当前清单；表中没有该会话时返回 `None`（调用方决定是否重建）。
pub(crate) fn session_todos(session_id: &str) -> Option<Value> {
    lock_todos()
        .as_ref()
        .and_then(|table| table.get(session_id))
        .map(|entries| todos_to_value(entries))
}

/// 索取会话清单：表里有就直接给，没有就按会话文件重建后写表再给
/// （`docs/features/todo-list.md` FR-002；`sessionTodosRequested` 的应答实现）。
pub(crate) fn ensure_session_todos(session_id: &str) -> Value {
    if let Some(value) = session_todos(session_id) {
        return value;
    }
    // 读盘不持锁：重建期间可能有 TodoWrite 并发写表，以写表者为准（后者覆盖前者，
    // 因为 TodoWrite 的入参比文件里的旧快照新）。
    let rebuilt = rebuild_todos_from_history(session_id);
    store_session_todos(session_id, rebuilt)
}

/// 把 `todos` 入参规范化成清单条目；非数组 / 非对象条目按「无效」处理。
///
/// 校验失败的入参不写表（`run_todo_write` 先校验再调本函数），所以这里的宽松口径只服务
/// 重建路径——会话文件里存的是模型原始入参，可能缺 `status`。
pub(crate) fn normalize_todos(value: &Value) -> Option<Vec<TodoEntry>> {
    let items = value.as_array()?;
    let mut entries = Vec::with_capacity(items.len());
    for item in items {
        let object = item.as_object()?;
        let content = object.get("content").and_then(Value::as_str)?;
        let status = object
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("pending");
        entries.push(TodoEntry {
            content: content.to_string(),
            status: status.to_string(),
        });
    }
    Some(entries)
}

/// 从会话文件重建清单：取**最后一条成功**的 `TodoWrite` 调用的 `todos` 入参。
///
/// 「成功」以该次调用的 `tool_result.exit_code == 0` 为准（缺 `exit_code` 视为成功，与
/// `replayMessages` 的判定同口径）；失败调用与找不到结果的调用都不参与。
/// 文件不存在 / 解析失败 / 没有成功调用时返回空清单，不报错——「该对话没有 Todo」
/// 与「文件读不到」在这一层是同一个可观察结果（`docs/features/todo-list.md` 边界）。
pub(crate) fn rebuild_todos_from_history(session_id: &str) -> Vec<TodoEntry> {
    let Some(project) = crate::history::project_of_session(session_id) else {
        return Vec::new();
    };
    let messages = crate::history::load_messages(session_id, &project);

    // 第一遍：tool_use_id → 是否成功（缺 exit_code 视为成功）
    let mut succeeded: HashMap<String, bool> = HashMap::new();
    for message in &messages {
        let Some(blocks) = message
            .get("message")
            .and_then(|inner| inner.get("content"))
            .and_then(Value::as_array)
        else {
            continue;
        };
        for block in blocks {
            if block.get("type").and_then(Value::as_str) != Some("tool_result") {
                continue;
            }
            let Some(tool_use_id) = block.get("tool_use_id").and_then(Value::as_str) else {
                continue;
            };
            let exit_code = block.get("exit_code").and_then(Value::as_i64).unwrap_or(0);
            succeeded.insert(tool_use_id.to_string(), exit_code == 0);
        }
    }

    // 第二遍：按文件顺序记最后一条成功的 TodoWrite
    let mut last: Option<Vec<TodoEntry>> = None;
    for message in &messages {
        let Some(blocks) = message
            .get("message")
            .and_then(|inner| inner.get("content"))
            .and_then(Value::as_array)
        else {
            continue;
        };
        for block in blocks {
            if block.get("type").and_then(Value::as_str) != Some("tool_use") {
                continue;
            }
            if block.get("name").and_then(Value::as_str) != Some("TodoWrite") {
                continue;
            }
            let tool_use_id = block.get("id").and_then(Value::as_str).unwrap_or("");
            if succeeded.get(tool_use_id) != Some(&true) {
                continue;
            }
            let Some(mut input) = block.get("input").cloned() else {
                continue;
            };
            // 字段级 double-encode：模型把 todos 序列化成字符串时按 JSON 解析
            if let Some(text) = input.get("todos").and_then(Value::as_str) {
                let Ok(parsed) = serde_json::from_str::<Value>(text) else {
                    continue;
                };
                if let Some(object) = input.as_object_mut() {
                    object.insert("todos".to_string(), parsed);
                }
            }
            let Some(todos) = input.get("todos") else {
                continue;
            };
            let Some(entries) = normalize_todos(todos) else {
                continue;
            };
            last = Some(entries);
        }
    }
    last.unwrap_or_default()
}

pub(crate) fn run_todo_write(input: &Value, session_id: &str) -> ToolOutcome {
    let mut todos = input.get("todos").cloned().unwrap_or(json!([]));
    // LLM 有时把 todos 序列化成 JSON 字符串
    if let Some(text) = todos.as_str() {
        match serde_json::from_str::<Value>(text) {
            Ok(parsed) => todos = parsed,
            Err(_) => {
                return ToolOutcome::Error(
                    "todos is required and must be an array, but received an unparseable string"
                        .to_string(),
                )
            }
        }
    }
    let Some(items) = todos.as_array() else {
        return ToolOutcome::Error("todos is required and must be an array".to_string());
    };

    // 运行期校验
    for (index, item) in items.iter().enumerate() {
        let content_ok = item
            .get("content")
            .and_then(Value::as_str)
            .map(|value| !value.is_empty())
            .unwrap_or(false);
        if !content_ok {
            return ToolOutcome::Error(format!(
                "InputValidationError: todos[{index}].content: Content cannot be empty"
            ));
        }
        if let Some(status) = item.get("status") {
            match status.as_str() {
                Some("pending") | Some("in_progress") | Some("completed") => {}
                _ => {
                    return ToolOutcome::Error(format!(
                        "InputValidationError: todos[{index}].status: Invalid enum value"
                    ))
                }
            }
        }
    }

    // 校验通过 → 写表（唯一写入点，`docs/features/todo-list.md` FR-001）。
    // 清空清单用 `todos: []` 表达；不再有「全部完成即清空」的特殊分支——
    // 已完成项要留在表里，进度按钮才显示得出 `4/4`。
    let Some(entries) = normalize_todos(&todos) else {
        return ToolOutcome::Error("todos is required and must be an array".to_string());
    };
    let stored = store_session_todos(session_id, entries);

    fn status_of(item: &Value) -> &str {
        item.get("status")
            .and_then(Value::as_str)
            .unwrap_or("pending")
    }
    let total = items.len();
    let completed = items
        .iter()
        .filter(|item| status_of(item) == "completed")
        .count();
    let in_progress = items
        .iter()
        .filter(|item| status_of(item) == "in_progress")
        .count();
    let pending = items
        .iter()
        .filter(|item| status_of(item) == "pending")
        .count();

    let mut text = "Todos have been modified successfully. Ensure that you continue to use the todo list to track your progress. Please proceed with the current tasks if applicable".to_string();
    text.push_str(&format!(
        "\n\nCurrent todo list: {total} items ({completed} completed, {in_progress} in progress, {pending} pending)"
    ));
    if total > 0 {
        // 标题行自带一个 `\n`
        // （`'\n\nTasks:\n'`），随后每个条目再以 `\n` 开头，因此标题与第 1 条之间
        // 是空行（`Tasks:\n\n1. ...`）。
        text.push_str("\n\nTasks:\n");
        for (index, item) in items.iter().enumerate() {
            let icon = match status_of(item) {
                "completed" => "[x]",
                "in_progress" => "[~]",
                _ => "[ ]",
            };
            let content = item.get("content").and_then(Value::as_str).unwrap_or("");
            text.push_str(&format!("\n{}. {icon} {content}", index + 1));
        }
    }
    // 带上新清单：engine 据此推送 `todosChanged`（`docs/features/todo-list.md` FR-002）
    ToolOutcome::SuccessWithTodos {
        text,
        todos: stored,
    }
}

// ==================== AskUserQuestion ====================

/// AskUserQuestion：把 `questions` 经 `CoreRequest.userChoice` 弹给用户，阻塞等待回复。
///
/// - 请求载荷 `{ kind: "question", toolName: "AskUserQuestion", questions }`；
/// - 用户回复 `{ kind: "question", answers: [{ id, selected, custom? }] }` 后，
///   按 dsh 的 `render` 口径产出 `{"answers":[...]}` JSON
///   （`docs/features/ask-user-question.md` FR-005）。
pub(crate) fn run_ask_user_question(input: &Value, ctx: &ToolContext) -> ToolOutcome {
    let questions = normalize_questions(input);
    let options = json!({
        "kind": "question",
        "toolName": "AskUserQuestion",
        "questions": questions,
    });

    // 超时 / 请求没能发出走 `ToolOutcome::Error`，最终产出
    // `Error executing AskUserQuestion: ...`；用户取消则按中断收尾（不产出部分答案，
    // `docs/features/ask-user-question.md` FR-003）。
    let Some(callback) = ctx.user_choice.as_ref() else {
        return ToolOutcome::Error("Failed to request user choice".to_string());
    };
    let response = match callback(&options) {
        Ok(response) => response,
        Err(crate::engine::UserChoiceFailure::TimedOut) => {
            return ToolOutcome::Error(
                "AskUserQuestion timed out waiting for the user's reply".to_string(),
            );
        }
        // 用户主动取消提问 = 中断本轮（`docs/features/ask-user-question.md` FR-003）：
        // 置会话取消标记让轮次收尾走 `*User Interrupted*`，工具结果按「取消」产出
        // （UI error + tool_result `is_canceled: true`），不给出任何部分答案。
        Err(crate::engine::UserChoiceFailure::Canceled) => {
            if let Some(cancel) = ctx.cancel.as_ref() {
                cancel.store(true, Ordering::Relaxed);
            }
            return ToolOutcome::Canceled(crate::engine::INTERRUPTED_MESSAGE.to_string());
        }
        Err(_) => {
            return ToolOutcome::Error("Failed to request user choice".to_string());
        }
    };

    let answers = response
        .get("answers")
        .cloned()
        .unwrap_or_else(|| json!([]));
    ToolOutcome::Success(
        serde_json::to_string(&json!({ "answers": answers }))
            .unwrap_or_else(|_| "{\"answers\":[]}".to_string()),
    )
}

/// 把入参的 `questions` 规范化成内部必选字段形态：
/// `header` 缺失 → null，`options` 缺失 → []，`description` 缺失 → null，
/// `multi_select` 缺失 → false（`docs/features/ask-user-question.md` FR-001）。
pub(crate) fn normalize_questions(input: &Value) -> Vec<Value> {
    let raw = input
        .get("questions")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    raw.iter()
        .map(|question| {
            let options = question
                .get("options")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .map(|option| {
                            json!({
                                "label": option.get("label").cloned().unwrap_or(Value::Null),
                                "description": option.get("description").cloned().unwrap_or(Value::Null),
                            })
                        })
                        .collect::<Vec<Value>>()
                })
                .unwrap_or_default();
            json!({
                "id": question.get("id").cloned().unwrap_or(Value::Null),
                "question": question.get("question").cloned().unwrap_or(Value::Null),
                "header": question.get("header").cloned().unwrap_or(Value::Null),
                "options": options,
                "multi_select": question.get("multi_select").and_then(Value::as_bool).unwrap_or(false),
            })
        })
        .collect()
}

/// `Skill` 工具。
///
/// 工作流程：`validateInput` 已保证 skill 可解析 → 取技能正文 → 替换
/// `${SKILL_DIR}` / `${SESSION_ID}` → 包装成 `isMeta: true` 的 user 消息随
/// `newMessages` 注入对话（UI 不直接展示，但模型能读到）。
///
/// 这里**不**校验 `disable-model-invocation`：用户 `/name` 的注入路径
/// （`engine::inject_skill_tool_use`）与模型调用共用本函数，模型侧开关只在校验入口
/// `validate_input` 生效。搬到这里会连带拦掉用户自己的触发（ADR-0011）。
pub(crate) fn run_skill(input: &Value, ctx: &ToolContext) -> ToolOutcome {
    let skill = input.get("skill").and_then(Value::as_str).unwrap_or("");
    let args = input.get("args").and_then(Value::as_str).unwrap_or("");
    let trimmed = crate::util::js_trim(skill);
    let trimmed = trimmed.strip_prefix('/').unwrap_or(trimmed);

    let Some(command) = crate::skills::find_skill(trimmed, &ctx.cwd) else {
        // 对齐 `call()` 的 `throw new Error(\`Skill '${trimmed}' not found\`)`
        return ToolOutcome::Error(format!("Skill '{trimmed}' not found"));
    };

    // 渲染口径只有 `skills::render_skill_body` 一份：压缩后的重挂（
    // `compact::build_loaded_skills_section`）调同一个函数，两处不会漂移
    // （`docs/features/compaction.md` FR-007）。
    let final_content = crate::skills::render_skill_body(&command, args, &ctx.session_id);

    eprintln!(
        "[core] SkillTool: Injecting skill '{trimmed}' prompt ({} chars)",
        crate::util::utf16_len(&final_content)
    );

    // 包装为 UserMessage（`isMeta=true` 表示不被 UI 直接显示）。
    //
    // `skillName` 只服务「压缩时判断该技能的正文是否仍在保留区」（重启后的场景更要靠它，
    // 内容比对随文件改动立刻失效）；它不进 LLM 载荷，`build_raw_api_messages` 只取
    // `role` / `content`。
    let user_message = json!({
        "type": "user",
        "message": { "role": "user", "content": final_content },
        "uuid": format!("skill_{}", crate::util::now_millis()),
        "timestamp": crate::util::now_millis(),
        "isMeta": true,
        "skillName": command.name,
    });

    ToolOutcome::SuccessWithMessages {
        text: format!(
            "Skill \"{trimmed}\" has been loaded. Follow the instructions in the skill content above."
        ),
        new_messages: vec![user_message],
    }
}
