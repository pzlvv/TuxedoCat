//! UiRequest 分发：会话 / 配置 / 视图 / 设计器 / 监听等宿主请求的应答载荷。
//!
//! 由 `src/main.rs` 声明为子模块；帧循环与测试经父模块的 `use` 取用。

use serde_json::{json, Value};

use crate::engine::Core;
use crate::{balance, commands, config, history, prompt, skills, smart_naming, spin};

use super::view_lifecycle::{
    ensure_view_ready, overlay_owner, publish_busy, work_view_changes_payload,
};

/// UI → core 请求的分发（对齐 `UiRequest`，见 `src/core/AssistantEventBus.ts`）。
///
/// 宿主不直接读 core 的磁盘数据（`docs/core/standalone-core-boundaries.md` 第 2 节）：
/// 需要「core 的事实」时经帧通道请求，这里应答。未知类型一律报错而不是回空值——
/// 静默的空结果会让宿主把「契约漂移」误当成「确实没有数据」。
pub(super) fn dispatch_ui_request(core: &Core, request: &Value) -> Result<Value, String> {
    let request_type = request
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| "UI request without a type field".to_string())?;
    match request_type {
        "conversationListRequested" => {
            let workspace = request.get("workspacePath").and_then(Value::as_str);
            Ok(Value::Array(history::load_conversation_list(workspace)))
        }
        // 单会话正文内容搜索（specs/070 FR-002 / FR-003）：Electron 侧栏按对话逐个发起，
        // 宿主按结果逐个显示。缺参数 / 空查询是请求非法回 Err；读文件失败回 ok:false
        // 让宿主按「单对话读取失败」计数，不中断其余对话的扫描。
        "conversationContentSearchRequested" => {
            let session_id = request
                .get("sessionId")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    "conversationContentSearchRequested without sessionId".to_string()
                })?;
            let workspace_path = request
                .get("workspacePath")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    "conversationContentSearchRequested without workspacePath".to_string()
                })?;
            let query = request
                .get("query")
                .and_then(Value::as_str)
                .ok_or_else(|| "conversationContentSearchRequested without query".to_string())?;
            if query.trim().is_empty() {
                return Err("conversationContentSearchRequested with empty query".to_string());
            }
            match history::search_conversation_content(session_id, workspace_path, query) {
                Ok((hits, total_hits)) => Ok(json!({
                    "ok": true,
                    "totalHits": total_hits,
                    "hits": hits,
                })),
                Err(error) => Ok(json!({ "ok": false, "error": error })),
            }
        }
        // 文件存储能力（specs/045 FR-001）：宿主据此决定是否渲染「Overlay 对话」入口。
        // 能力由 Core 自己给出——宿主平台回答不了这个问题（Windows 宿主连 Linux 远端
        // Core 时宿主不是 Linux，但 Core 是）。
        "storageCapabilitiesRequested" => {
            let capabilities = crate::work_view::capabilities();
            Ok(json!({
                "isolatedWorkView": capabilities.isolated_work_view,
                // 代理是否就位（specs/051 FR-001 根字段）
                "mountProxy": capabilities.mount_proxy.as_str(),
                // 派生字段：装代理是否**可能**解决当下的不可用（推导点只在 Core）
                "deployable": capabilities.deployable,
                // 不可用的原因；可用时为空串（契约成员全必选，「没有」用空串而非 null）
                "reason": capabilities.reason,
            }))
        }
        // 列 Overlay 对话的叠加视图目录（specs/046 FR-002）：宿主看不到 Core 私有挂载
        // 命名空间里的视图，文件资源管理器只能经这里取。缺参数时报错，不静默取默认值。
        //
        // 取数前先经 `ensure_work_view` 把视图备好（specs/046 FR-004）：资源管理器可以在
        // 任何时刻展开，包括用户进对话就点开、还没让工具干过任何事的时候——那里必须看到
        // 叠加视图，而不是一条「没有已挂载的视图」错误行。
        "workViewFilesRequested" => {
            let session_id = request
                .get("sessionId")
                .and_then(Value::as_str)
                .ok_or_else(|| "workViewFilesRequested without sessionId".to_string())?;
            let dir = request
                .get("dir")
                .and_then(Value::as_str)
                .ok_or_else(|| "workViewFilesRequested without dir".to_string())?;
            // 越界路径先拒（specs/046 FR-002）：非法请求不该触发建立视图这种副作用
            if let Err(reason) = crate::work_view::check_view_relative(dir) {
                return Ok(json!({ "ok": false, "error": reason }));
            }
            // 按**所有者**取数（specs/058 FR-002）：isolated 的本地子代理与发起对话共用
            // 同一份视图，以子代理 id 请求应得到与父对话一致的内容。
            let owner = match overlay_owner(core, session_id) {
                Ok(owner) => owner,
                Err(reason) => return Ok(json!({ "ok": false, "error": reason })),
            };
            if let Err(reason) = ensure_view_ready(core, &owner) {
                // 视图备不起来是业务失败（宿主显示错误行），不是请求非法（FR-006）
                return Ok(json!({ "ok": false, "error": reason }));
            }
            match crate::work_view::list_view_dir(&owner, dir) {
                Ok(entries) => Ok(json!({ "ok": true, "entries": entries })),
                // 失败回判别联合的失败侧而不是 Err：宿主据此显示错误行（FR-006），
                // 与「请求本身非法」（缺参数）走不同的通道
                Err(reason) => Ok(json!({ "ok": false, "error": reason })),
            }
        }
        // 列 Overlay 对话视图里相对 HEAD 的改动（specs/047 FR-001）：磁盘上的 git 看不到
        // 本对话的改动，必须由 Core 在视图里跑。缺参数报错，不静默取默认范围。
        "workViewChangesRequested" => {
            let session_id = request
                .get("sessionId")
                .and_then(Value::as_str)
                .ok_or_else(|| "workViewChangesRequested without sessionId".to_string())?;
            let scope = request
                .get("scope")
                .and_then(Value::as_str)
                .ok_or_else(|| "workViewChangesRequested without scope".to_string())?;
            let owner = match overlay_owner(core, session_id) {
                Ok(owner) => owner,
                Err(reason) => return Ok(json!({ "ok": false, "kind": "error", "error": reason })),
            };
            if let Err(reason) = ensure_view_ready(core, &owner) {
                return Ok(json!({ "ok": false, "kind": "error", "error": reason }));
            }
            match crate::work_view::changes(&owner, scope) {
                Ok(crate::work_view::ChangesOutcome::Ready(entries)) => Ok(json!({
                    "ok": true,
                    "entries": work_view_changes_payload(entries),
                })),
                // 「不在 git 仓库里」是事实而不是错误：宿主据此显示提示态（specs/047 FR-002）
                Ok(crate::work_view::ChangesOutcome::NotAGitWorkspace) => Ok(json!({
                    "ok": false,
                    "kind": "not-a-git-workspace",
                    "error": "不在 git 仓库内，无法列出变更",
                })),
                Err(reason) => Ok(json!({ "ok": false, "kind": "error", "error": reason })),
            }
        }
        // 取 Overlay 对话里某个文件的两侧原文（specs/047 FR-004）：`after` 来自视图、
        // `before` 来自视图里的 HEAD（null = 新增）。宿主读不到视图里的 `.git`。
        "workViewFileDiffRequested" => {
            let session_id = request
                .get("sessionId")
                .and_then(Value::as_str)
                .ok_or_else(|| "workViewFileDiffRequested without sessionId".to_string())?;
            let path = request
                .get("path")
                .and_then(Value::as_str)
                .ok_or_else(|| "workViewFileDiffRequested without path".to_string())?;
            let owner = match overlay_owner(core, session_id) {
                Ok(owner) => owner,
                Err(reason) => return Ok(json!({ "ok": false, "error": reason })),
            };
            if let Err(reason) = ensure_view_ready(core, &owner) {
                return Ok(json!({ "ok": false, "error": reason }));
            }
            match crate::work_view::file_diff(&owner, path) {
                Ok(crate::work_view::FileDiffOutcome::NotAGitWorkspace { after }) => Ok(json!({
                    "ok": true,
                    "kind": "not-a-git-workspace",
                    "after": after,
                })),
                Ok(crate::work_view::FileDiffOutcome::Git { before, after }) => Ok(json!({
                    "ok": true,
                    "kind": "git",
                    "before": before,
                    "after": after,
                })),
                Err(reason) => Ok(json!({ "ok": false, "error": reason })),
            }
        }
        // 视图里的文件 IO（specs/056 FR-002 / FR-003）：跨工作区传输的一端可能是叠加视图，
        // 而宿主读 Core 私有挂载点只能得到空目录（`docs/core/conversation-work-view.md 第 4 节`）。
        // 因此字节经这里转交代理，路径是「工作区相对」，绝不接受视图内部路径。
        //
        // 失败分两类：视图备不起来 / 路径越界等业务失败回 `{ ok: false, error }`（宿主显示
        // 错误，不退回磁盘）；缺参数是请求非法，回 `Err`。
        "workViewFileIoRequested" => {
            let session_id = request
                .get("sessionId")
                .and_then(Value::as_str)
                .ok_or_else(|| "workViewFileIoRequested without sessionId".to_string())?;
            // `payload` 是按 `op` 判别的联合（`WorkViewFileIoPayload`）：`sessionId` 在帧顶层
            // （宿主路由用），其余字段都在 payload 里。契约成员必选，缺 payload 即协议漂移。
            let request = request
                .get("payload")
                .ok_or_else(|| "workViewFileIoRequested without payload".to_string())?;
            let op = request
                .get("op")
                .and_then(Value::as_str)
                .ok_or_else(|| "workViewFileIoRequested without op".to_string())?;
            // 未知 op 是协议漂移：在「视图备好了吗」之前就报错，别把它掩盖成业务失败
            if !matches!(
                op,
                "stat" | "list" | "mkdirAll" | "rename" | "unlink" | "read" | "write"
            ) {
                return Err(format!("workViewFileIoRequested 未知 op：{op}"));
            }
            // 越界路径先拒（与 `workViewFilesRequested` 同一判据）：非法请求不该触发建立
            // 视图这种副作用。`to` / `from` 成对出现，各自过同一份校验。
            let read_relative = |key: &str| -> Result<&str, String> {
                request
                    .get(key)
                    .and_then(Value::as_str)
                    .ok_or_else(|| format!("workViewFileIoRequested({op}) without {key}"))
            };
            let relative = read_relative("path")?;
            if let Err(reason) = crate::work_view::check_view_relative(relative) {
                return Ok(json!({ "ok": false, "error": reason }));
            }
            match op {
                // `rename` 的第二个路径也要先校验
                "rename" => {
                    let to = read_relative("to")?;
                    if let Err(reason) = crate::work_view::check_view_relative(to) {
                        return Ok(json!({ "ok": false, "error": reason }));
                    }
                }
                _ => {}
            }
            let number = |key: &str, required: bool| -> Result<Option<u64>, String> {
                match request.get(key) {
                    Some(Value::Number(_)) => request
                        .get(key)
                        .and_then(Value::as_u64)
                        .map(Some)
                        .ok_or_else(|| {
                            format!("workViewFileIoRequested({op}) 的 {key} 不能是负数")
                        }),
                    Some(Value::Null) | None if !required => Ok(None),
                    _ => Err(format!("workViewFileIoRequested({op}) without {key}")),
                }
            };
            // 偏移与长度只在读写两个 op 上是必填；其余 op 的帧里不带这两个字段
            let offset = number("offset", matches!(op, "read" | "write"))?;
            let length = number("length", op == "read")?;
            let bytes: Vec<u8> = match request.get("bytes") {
                Some(Value::Array(items)) if op == "write" => {
                    let mut out = Vec::with_capacity(items.len());
                    for item in items {
                        let byte =
                            item.as_u64().filter(|value| *value <= 255).ok_or_else(|| {
                                "workViewFileIoRequested(write) 的 bytes 必须是 0-255 的整数数组"
                                    .to_string()
                            })?;
                        out.push(byte as u8);
                    }
                    out
                }
                Some(Value::Null) | None if op == "write" => {
                    return Err("workViewFileIoRequested(write) without bytes".to_string())
                }
                _ => Vec::new(),
            };
            let owner = match overlay_owner(core, session_id) {
                Ok(owner) => owner,
                Err(reason) => return Ok(json!({ "ok": false, "error": reason })),
            };
            if let Err(reason) = ensure_view_ready(core, &owner) {
                return Ok(json!({ "ok": false, "error": reason }));
            }
            // 在途视图 IO 计入发布互斥（specs/065 FR-006）；发布期间新 IO 直接失败。
            let _op = match crate::work_view::begin_view_op(&owner) {
                Ok(guard) => guard,
                Err(reason) => return Ok(json!({ "ok": false, "error": reason })),
            };
            match op {
                "stat" => match crate::work_view::view_stat(&owner, relative) {
                    Ok(facts) => Ok(json!({
                        "ok": true,
                        "exists": facts.exists,
                        "isFile": facts.is_file,
                        "isDir": facts.is_dir,
                        "isSymlink": facts.is_symlink,
                        "size": facts.size,
                    })),
                    Err(reason) => Ok(json!({ "ok": false, "error": reason })),
                },
                "list" => match crate::work_view::view_list(&owner, relative) {
                    Ok(entries) => Ok(json!({
                        "ok": true,
                        "entries": Value::Array(
                            entries
                                .into_iter()
                                .map(|(name, is_dir)| json!({
                                    "name": name,
                                    "kind": if is_dir { "directory" } else { "file" },
                                }))
                                .collect(),
                        ),
                    })),
                    Err(reason) => Ok(json!({ "ok": false, "error": reason })),
                },
                "mkdirAll" => match crate::work_view::view_mkdir_all(&owner, relative) {
                    Ok(()) => Ok(json!({ "ok": true })),
                    Err(reason) => Ok(json!({ "ok": false, "error": reason })),
                },
                "rename" => {
                    let to = read_relative("to")?;
                    match crate::work_view::view_rename(&owner, relative, to) {
                        Ok(()) => Ok(json!({ "ok": true })),
                        Err(reason) => Ok(json!({ "ok": false, "error": reason })),
                    }
                }
                "unlink" => match crate::work_view::view_unlink(&owner, relative) {
                    Ok(()) => Ok(json!({ "ok": true })),
                    Err(reason) => Ok(json!({ "ok": false, "error": reason })),
                },
                "read" => {
                    let offset = offset.unwrap_or(0);
                    let length = length.unwrap_or(0);
                    match crate::work_view::view_read_chunk(&owner, relative, offset, length) {
                        Ok((bytes, eof)) => Ok(json!({
                            "ok": true,
                            "bytes": Value::Array(
                                bytes.iter().map(|byte| json!(*byte)).collect()
                            ),
                            "eof": eof,
                        })),
                        Err(reason) => Ok(json!({ "ok": false, "error": reason })),
                    }
                }
                "write" => {
                    let offset = offset.unwrap_or(0);
                    match crate::work_view::view_write_chunk(&owner, relative, offset, &bytes) {
                        Ok(size) => Ok(json!({ "ok": true, "size": size })),
                        Err(reason) => Ok(json!({ "ok": false, "error": reason })),
                    }
                }
                other => Err(format!("workViewFileIoRequested 未知 op：{other}")),
            }
        }
        // 发布状态（specs/065 FR-002）：只要求 base / 视图当前分支同名；tip 差异由 base
        // 对话自己合并。状态读取可能按需建立视图，因此是慢请求。
        "workViewPublishStateRequested" => {
            let session_id = request
                .get("sessionId")
                .and_then(Value::as_str)
                .ok_or_else(|| "workViewPublishStateRequested without sessionId".to_string())?;
            let owner = overlay_owner(core, session_id)?;
            if let Some(reason) = publish_busy(core, &owner) {
                let state = crate::work_view::PublishState::blocked("busy", reason);
                return serde_json::to_value(state)
                    .map_err(|error| format!("序列化发布状态失败：{error}"));
            }
            if let Err(reason) = ensure_view_ready(core, &owner) {
                let state = crate::work_view::PublishState::blocked("view-unavailable", reason);
                return serde_json::to_value(state)
                    .map_err(|error| format!("序列化发布状态失败：{error}"));
            }
            if let Some(reason) = publish_busy(core, &owner) {
                let state = crate::work_view::PublishState::blocked("busy", reason);
                return serde_json::to_value(state)
                    .map_err(|error| format!("序列化发布状态失败：{error}"));
            }
            match crate::work_view::publish_state(&owner) {
                Ok(state) => serde_json::to_value(state)
                    .map_err(|error| format!("序列化发布状态失败：{error}")),
                Err(reason) => {
                    let state = crate::work_view::PublishState::blocked("error", reason);
                    serde_json::to_value(state)
                        .map_err(|error| format!("序列化发布状态失败：{error}"))
                }
            }
        }
        // 发布（specs/065 FR-003 / FR-004）：bundle 在视图里生成，真实仓库只解包对象 +
        // 原子 create 一个新 ref；不写工作树 / index / 当前分支。
        "workViewPublishRequested" => {
            let session_id = request
                .get("sessionId")
                .and_then(Value::as_str)
                .ok_or_else(|| "workViewPublishRequested without sessionId".to_string())?;
            let branch = request
                .get("branch")
                .and_then(Value::as_str)
                .ok_or_else(|| "workViewPublishRequested without branch".to_string())?;
            let owner = overlay_owner(core, session_id)?;
            if let Some(reason) = publish_busy(core, &owner) {
                let outcome = crate::work_view::PublishOutcome::failure("busy", reason);
                return serde_json::to_value(outcome)
                    .map_err(|error| format!("序列化发布结果失败：{error}"));
            }
            if let Err(reason) = ensure_view_ready(core, &owner) {
                let outcome = crate::work_view::PublishOutcome::failure("view-unavailable", reason);
                return serde_json::to_value(outcome)
                    .map_err(|error| format!("序列化发布结果失败：{error}"));
            }
            if let Some(reason) = publish_busy(core, &owner) {
                let outcome = crate::work_view::PublishOutcome::failure("busy", reason);
                return serde_json::to_value(outcome)
                    .map_err(|error| format!("序列化发布结果失败：{error}"));
            }
            let _guard = match crate::work_view::begin_publish(&owner) {
                Ok(guard) => guard,
                Err(reason) => {
                    let outcome = crate::work_view::PublishOutcome::failure("busy", reason);
                    return serde_json::to_value(outcome)
                        .map_err(|error| format!("序列化发布结果失败：{error}"));
                }
            };
            match crate::work_view::publish(&owner, branch) {
                Ok(outcome) => serde_json::to_value(outcome)
                    .map_err(|error| format!("序列化发布结果失败：{error}")),
                Err(reason) => {
                    let outcome = crate::work_view::PublishOutcome::failure("error", reason);
                    serde_json::to_value(outcome)
                        .map_err(|error| format!("序列化发布结果失败：{error}"))
                }
            }
        }
        "smartNamingRequested" => {
            let session_id = request
                .get("sessionId")
                .and_then(Value::as_str)
                .ok_or_else(|| "smartNamingRequested without sessionId".to_string())?;
            // specs/032 FR-002：变更全锁——被其他实例持有时拒绝；未装载时取
            // 短持有租约，写入期间持锁，结束即释放
            let lease = crate::session_lock::begin_mutation(core, session_id).map_err(|error| {
                lock_change_rejection_notice(core, session_id, &error);
                error.to_string()
            })?;
            let result = smart_naming::smart_name_session(session_id);
            drop(lease);
            result
        }
        "balanceRequested" => Ok(balance::fetch_balance().unwrap_or(Value::Null)),
        "compactArchiveRequested" => {
            let session_id = request
                .get("sessionId")
                .and_then(Value::as_str)
                .ok_or_else(|| "compactArchiveRequested without sessionId".to_string())?;
            // 归档展开是纯读（合并归档与保留区供展示），不受会话锁限制——
            // 变更入口是 `compactRequested`（specs/defects/manual-compact-lock-guard）
            Ok(compact_archive_display(session_id))
        }
        // MCP 面板列表：配置（快照）+ 会话生效的启用状态 + 运行时状态
        // 。
        "mcpServersRequested" => {
            let session_id = request.get("sessionId").and_then(Value::as_str);
            Ok(Value::Array(crate::mcp::servers_with_runtime(session_id)))
        }
        // 对话空间统计：数据在 Core 的数据目录内，宿主不直接读盘。
        "conversationSpacesRequested" => Ok(Value::Array(history::conversation_spaces())),
        // 等待某会话的挂起持久化完成。Rust 侧的会话写盘是同步的（写锁串行），
        // 请求到达时没有「未完成的持久化」，校验字段后直接应答。
        "flushSessionRequested" => {
            request
                .get("sessionId")
                .and_then(Value::as_str)
                .ok_or_else(|| "flushSessionRequested without sessionId".to_string())?;
            Ok(Value::Null)
        }
        // 会话内容与派生事实：宿主渲染对话 / 工具元数据 / 模型身份用。
        "conversationLoadRequested" => {
            let session_id = request
                .get("sessionId")
                .and_then(Value::as_str)
                .ok_or_else(|| "conversationLoadRequested without sessionId".to_string())?;
            // specs/032 FR-001：装载入口先取会话锁——被其他实例持有时发占用通知
            // 并回错误（`error_response`），不回内容、不建只读视图
            // 目录解析不出的会话（不存在 / 无工作目录登记）没有可锁的数据：照旧走
            // 「空消息 + null 元数据」的新对话路径
            let project_dir = history::project_of_session(session_id)
                .map(Ok)
                .unwrap_or_else(|| core.project_of(session_id));
            if let Ok(project) = project_dir {
                crate::session_lock::acquire_for_core(core, session_id, &project).map_err(
                    |error| {
                        lock_rejection_notice(
                            core,
                            session_id,
                            &error,
                            crate::core_text::SESSION_LOCKED_OPEN,
                        );
                        format!("{}{}", crate::session_lock::LOCK_REJECT_PREFIX, error)
                    },
                )?;
                // 打开对话即视为阅读（US-65 验收第 4 条）：未读完成清零；锁被拒时
                // 走 error_response，不算阅读、不清零
                if let Err(err) = history::clear_unread_completions(session_id, &project) {
                    eprintln!("[core] clear unread completions failed: {err}");
                }
            }
            Ok(conversation_load_payload(core, session_id))
        }
        // 会话当前的 Todo 清单（`docs/features/todo-list.md` FR-002）：表里有就直接给，
        // 没有就按会话文件里最后一条成功的 TodoWrite 重建后写表再给。
        "sessionTodosRequested" => {
            let session_id = request
                .get("sessionId")
                .and_then(Value::as_str)
                .ok_or_else(|| "sessionTodosRequested without sessionId".to_string())?;
            Ok(crate::tools::ensure_session_todos(session_id))
        }
        // 斜杠命令与技能列表（内置命令 + 内置技能 + 会话工作目录下的技能）。
        "skillsRequested" => {
            let session_id = request.get("sessionId").and_then(Value::as_str);
            let cwd = session_id
                .and_then(|id| config::project_root(id).ok())
                .unwrap_or_default();
            Ok(skills_payload(&cwd))
        }
        // Spin 设计器数据：Core 在自己所在机器解析会话工作目录并读盘。
        "spinDesignRequested" => {
            let session_id = request
                .get("sessionId")
                .and_then(Value::as_str)
                .ok_or_else(|| "spinDesignRequested without sessionId".to_string())?;
            Ok(spin_design_read_payload(session_id))
        }
        // Spin 设计器保存：与 SpinLoop 的节点 meta 更新共用同一把写锁。
        "spinDesignSaveRequested" => {
            let session_id = request
                .get("sessionId")
                .and_then(Value::as_str)
                .ok_or_else(|| "spinDesignSaveRequested without sessionId".to_string())?;
            let data = request
                .get("data")
                .ok_or_else(|| "spinDesignSaveRequested without data".to_string())?;
            // specs/032 FR-002：Spin 设计写入是变更入口——同 smartNaming 的守卫
            let lease = crate::session_lock::begin_mutation(core, session_id).map_err(|error| {
                lock_change_rejection_notice(core, session_id, &error);
                error.to_string()
            })?;
            let result = spin_design_save_payload(session_id, data);
            drop(lease);
            Ok(result)
        }
        // 远程工作区文件监听（specs/018 FR-002 / FR-003）：注册 / 注销由宿主驱动，
        // Core 只维护监听表并通过 `workspaceFileChanged` 上报事实。
        "watchWorkspaceFileRequested" => {
            let watch_id = request
                .get("watchId")
                .and_then(Value::as_str)
                .ok_or_else(|| "watchWorkspaceFileRequested without watchId".to_string())?;
            let workspace_path = request
                .get("workspacePath")
                .and_then(Value::as_str)
                .ok_or_else(|| "watchWorkspaceFileRequested without workspacePath".to_string())?;
            let path = request
                .get("path")
                .and_then(Value::as_str)
                .ok_or_else(|| "watchWorkspaceFileRequested without path".to_string())?;
            core.file_watch
                .watch(core.bus.clone(), watch_id.to_string(), workspace_path, path)?;
            Ok(json!({ "ok": true }))
        }
        "unwatchWorkspaceFileRequested" => {
            let watch_id = request
                .get("watchId")
                .and_then(Value::as_str)
                .ok_or_else(|| "unwatchWorkspaceFileRequested without watchId".to_string())?;
            core.file_watch.unwatch(watch_id)?;
            Ok(Value::Null)
        }
        // 跨工作区命令执行（specs/068 FR-003）：目标 Core 在本机前台执行 shell 并回结果。
        // 取消标记先登记再执行（`UiEvent.remoteBashCancelRequested` 按 executionId 置位），
        // 收尾无论成功失败都注销；未知 executionId 的取消幂等忽略。
        "remoteBashRequested" => {
            let execution_id = request
                .get("executionId")
                .and_then(Value::as_str)
                .ok_or_else(|| "remoteBashRequested without executionId".to_string())?;
            let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            core.remote_bash_cancels
                .lock()
                .unwrap()
                .insert(execution_id.to_string(), std::sync::Arc::clone(&cancel));
            let result = crate::tools::execute_remote_bash_request(request, cancel);
            core.remote_bash_cancels
                .lock()
                .unwrap()
                .remove(execution_id);
            result
        }
        other => Err(format!("unknown UI request type: {other}")),
    }
}

/// 会话加载结果：消息 + 元数据 + 派生事实。
///
/// - 会话文件不存在 → 空消息 + `metadata: null`（宿主据此走「新对话」路径）；
/// - 会话空闲时给缺失 tool_result 的 tool_use 补「会话中断」取消结果：否则上次
///   崩溃时正在执行的 tool_use 没有 tool_result，webview 按「无结果且非待确认」推导为
///   running，永远显示运行中；运行中的会话不伪造；
/// - `pendingToolUseIds` 恒为空：Standalone 的工具执行状态不落盘，进程重启后不存在
///   进程内待执行表（中断的工具经上一条补取消结果渲染为失败）；
/// - `agentMode` 取 meta.json 的权威值（缺失为 null，由宿主回退默认值）；
/// - `workMode` 取 meta.json 的 `workMode`（缺失按 normal；specs/016 FR-005）。
fn conversation_load_payload(core: &Core, session_id: &str) -> Value {
    let Some(project) = history::project_of_session(session_id) else {
        return json!({
            "messages": [],
            "metadata": Value::Null,
            "pendingToolUseIds": [],
            "hasCompactArchive": false,
            "agentMode": Value::Null,
            "workMode": "normal",
        });
    };
    let mut messages = history::load_messages(session_id, &project);
    if core.session_is_idle(session_id) {
        history::ensure_tool_results(&mut messages);
    }
    let metadata = history::load_metadata(session_id, &project);
    let has_compact_archive = !history::load_compact_archive(session_id, &project).is_empty();
    let agent_mode = metadata
        .as_ref()
        .map(|metadata| json!(prompt::agent_mode_of(metadata)))
        .unwrap_or(Value::Null);
    let work_mode = metadata
        .as_ref()
        .map(|metadata| {
            json!(crate::engine::work_mode_text(
                metadata
                    .get("workMode")
                    .and_then(Value::as_str)
                    .map(crate::engine::work_mode_from_text)
                    .unwrap_or(crate::engine::WorkMode::Normal)
            ))
        })
        .unwrap_or(json!("normal"));
    json!({
        "messages": messages,
        "metadata": metadata,
        "pendingToolUseIds": [],
        "hasCompactArchive": has_compact_archive,
        "agentMode": agent_mode,
        "workMode": work_mode,
    })
}

/// 斜杠命令与技能列表：内置命令（`isBuiltin=true`）+ 用户可主动触发的技能。
///
/// 技能侧走 `get_all_skills`（已按 rank 仲裁、同名只留一条），再按 `user_invocable`
/// 过滤——菜单是用户侧入口，`user-invocable: false` 的技能只对模型可见（ADR-0011）。
fn skills_payload(cwd: &str) -> Value {
    let mut skills: Vec<Value> = Vec::new();
    for command in commands::builtin_commands() {
        skills.push(json!({
            "name": command.name,
            "description": command.description,
            "isBuiltin": true,
        }));
    }
    for skill in skills::get_all_skills(cwd) {
        if !skill.user_invocable {
            continue;
        }
        skills.push(json!({
            "name": skill.name,
            "description": skill.description,
            "isBuiltin": false,
        }));
    }
    json!({ "skills": skills })
}

/// Spin 设计器技能清单：只要用户可主动触发的技能（与宿主侧旧过滤口径一致）。
fn spin_design_skills(cwd: &str) -> Value {
    let skills: Vec<Value> = skills::get_all_skills(cwd)
        .into_iter()
        .filter(|skill| skill.user_invocable)
        .map(|skill| json!({ "name": skill.name, "description": skill.description }))
        .collect();
    Value::Array(skills)
}

/// Spin 设计器读取：`sessionId` 的会话工作目录在 Core 所在机器。
///
/// 严格用 `session_workspace`（不走 `project_root` 的活动工作区回退）：
/// 多 Connection 下回退会串到别的工作区。
fn spin_design_read_payload(session_id: &str) -> Value {
    let Some(cwd) = config::session_workspace(session_id) else {
        return json!({
            "status": "error",
            "message": format!("session workspace is not registered: {session_id}"),
        });
    };
    match spin::read_spin_json_state(&cwd) {
        Ok(data) => json!({
            "status": "ok",
            "data": data,
            "skills": spin_design_skills(&cwd),
        }),
        Err(error) => json!({ "status": "error", "message": error }),
    }
}

/// Spin 设计器保存：与 SpinLoop 的节点 meta 更新共用同一把写锁。
fn spin_design_save_payload(session_id: &str, data: &Value) -> Value {
    let Some(cwd) = config::session_workspace(session_id) else {
        return json!({
            "status": "error",
            "message": format!("session workspace is not registered: {session_id}"),
        });
    };
    match spin::write_spin_json(&cwd, data) {
        Ok(()) => json!({ "status": "ok" }),
        Err(error) => json!({ "status": "error", "message": error }),
    }
}

/// specs/032：锁拒绝的占用通知只对「他持 / 版本拒外」发——Io 失败（目录解析 /
/// 磁盘错误）不是占用，发占用文案会误导；按技术错误原样上报。
fn lock_rejection_notice(
    core: &Core,
    session_id: &str,
    error: &crate::session_lock::LockError,
    key: &str,
) {
    if error.is_rejection() {
        core.emit_locked_notice(session_id, key, &error.to_string());
    } else {
        eprintln!("[core] session lock io error for {session_id}: {error}");
    }
}

fn lock_change_rejection_notice(
    core: &Core,
    session_id: &str,
    error: &crate::session_lock::LockError,
) {
    lock_rejection_notice(
        core,
        session_id,
        error,
        crate::core_text::SESSION_LOCKED_CHANGE,
    );
}

/// specs/032 FR-002：整空间删除前逐会话取变更锁验证。已装载（Registered）放行；
/// 目录解析不出的条目无数据可锁，放行；他持即拒。
pub(super) fn ensure_space_unlocked(core: &Core, dir_name: &str) -> Result<(), String> {
    let root = config::conversations_root().map_err(|error| error.to_string())?;
    let entries = std::fs::read_dir(root.join(dir_name))
        .map_err(|error| format!("cannot read conversation space {dir_name}: {error}"))?;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let Some(session_id) = name.strip_suffix(".meta.json") else {
            continue;
        };
        match crate::session_lock::begin_mutation(core, session_id) {
            Ok(lease) => drop(lease),
            Err(crate::session_lock::LockError::Io(_)) => {}
            Err(error) => return Err(error.to_string()),
        }
    }
    Ok(())
}

/// 展开压缩归档时要显示的完整序列 + 每代的起始下标。
///
/// - 没有归档 → `null`（宿主据此判定「没有可展开的内容」）；
/// - 各代按代次升序拼接，按 `uuid` 去重（上一代末尾的摘要同时是下一代归档区的第一条，
///   只保留首次出现）→ `{ messages, generationStarts }`；
/// - 旧格式归档没有摘要 → 把主 JSONL 里的摘要补进来（同样去重），随后追加当前保留区。
///
/// `generationStarts[i]` 是第 `i+1` 代**第一条记录**在合并序列里的下标，单调不减。它是
/// 「下钻一层的分界」，不是严格递增：某一代在归档里只含一条与上一代摘要相同、且被去重
/// 的消息时，两代分界落在同一下标（展开这一层可见集合不变，但层级计数照常推进）。
pub(super) fn compact_archive_display(session_id: &str) -> Value {
    let Some(project) = history::project_of_session(session_id) else {
        return Value::Null;
    };
    let records = history::load_compact_archive_records(session_id, &project);
    if records.is_empty() {
        return Value::Null;
    }
    let is_summary = |message: &Value| {
        message.get("type").and_then(Value::as_str) == Some("user")
            && message.get("isCompactSummary").and_then(Value::as_bool) == Some(true)
    };

    // 按代次升序分组（文件顺序已是升序，这里按字段稳定排序兜底加固）
    let mut ordered: Vec<history::CompactArchiveRecord> = records;
    ordered.sort_by_key(|record| record.generation);
    let mut generations: Vec<(u64, Vec<Value>)> = Vec::new();
    for record in ordered {
        match generations.last_mut() {
            Some((generation, bucket)) if *generation == record.generation => {
                bucket.push(record.message);
            }
            _ => generations.push((record.generation, vec![record.message])),
        }
    }

    let mut display: Vec<Value> = Vec::new();
    // uuid → 首次出现的下标；去重与「代次起始点回指上代摘要」共用这张表
    let mut seen: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let mut generation_starts: Vec<usize> = Vec::new();
    let mut summary_count = 0usize;
    for (_, messages) in &generations {
        // 代次分界取本代第一条在去重表里的位置：它就是上一代末尾那条摘要；
        // 上代没有摘要（旧格式）时不会有命中，取当前末尾即可
        let first_uuid = messages
            .first()
            .and_then(|message| message.get("uuid"))
            .and_then(Value::as_str);
        let mut start = first_uuid
            .and_then(|uuid| seen.get(uuid).copied())
            .unwrap_or(display.len());
        // 单调不减：起始下标不得回退到上一层之前
        if let Some(previous) = generation_starts.last() {
            start = start.max(*previous);
        }
        generation_starts.push(start);

        for message in messages {
            if is_summary(message) {
                summary_count += 1;
            }
            let uuid = message
                .get("uuid")
                .and_then(Value::as_str)
                .map(str::to_string);
            if let Some(uuid) = uuid {
                if seen.contains_key(&uuid) {
                    continue;
                }
                seen.insert(uuid, display.len());
            }
            display.push(message.clone());
        }
    }

    let current = history::load_messages(session_id, &project);
    // 旧格式归档不含摘要：主 JSONL 里的摘要补在归档之后、保留区之前
    if summary_count == 0 {
        for message in current.iter().filter(|message| is_summary(message)) {
            if let Some(uuid) = message.get("uuid").and_then(Value::as_str) {
                if seen.contains_key(uuid) {
                    continue;
                }
                seen.insert(uuid.to_string(), display.len());
            }
            display.push(message.clone());
        }
    }
    // 只保留 user / assistant 且非压缩摘要的消息；`compact_boundary` 是 system 消息，
    // 已被类型条件排除。
    for message in current.iter().filter(|message| {
        let kind = message.get("type").and_then(Value::as_str).unwrap_or("");
        (kind == "user" || kind == "assistant") && !is_summary(message)
    }) {
        if let Some(uuid) = message.get("uuid").and_then(Value::as_str) {
            if seen.contains_key(uuid) {
                continue;
            }
            seen.insert(uuid.to_string(), display.len());
        }
        display.push(message.clone());
    }

    json!({
        "messages": display,
        "generationStarts": generation_starts,
    })
}
