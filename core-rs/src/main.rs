//! Standalone Core（见 docs/core/standalone-core.md）。
//!
//! 进程模型：由宿主（VS Code 扩展宿主 / Electron 主进程）启动，标准输入 / 标准输出
//! 为帧通道，标准错误为诊断输出。一个 Core 进程服务一个宿主实例。
//!
//! 启动顺序：读 `hello` 帧 → 校验协议版本 → 回 `ready` → 进入帧循环。
//! 退出：收到 `shutdown` 帧或标准输入 EOF（宿主退出）。

// Linux 发布产物（musl 静态）的全局分配器是 mimalloc，替掉 musl 自带的 mallocng
// （docs/core/standalone-core.md 第 3.3 节）。开启 `override` 后 mimalloc 连 libc 的
// malloc / free 符号一起接管，ring 这类 C 依赖的分配与 Rust 侧落在同一个堆上。
// Windows 与 ASAN 变体（gnu 三元组）不挂这个分配器：ASAN 要自己拦截 malloc / free。
#[cfg(all(target_os = "linux", target_env = "musl"))]
#[global_allocator]
static GLOBAL_ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

// 保留控制台子系统：这样部署后的 Core 二进制在终端里跑 `--help` / `start` 时输出
// 可见（独立运行的前提）。宿主与 daemon 起本进程时分别用 `windowsHide` /
// `CREATE_NO_WINDOW` 隐藏控制台窗口（`src/host/standalone/CoreDaemon.ts`、
// `util::hide_console`），因此不会出现窗口闪烁。
mod balance;
mod bash_task;
mod bundled_tools;
mod bus;
mod cli;
mod commands;
mod compact;
mod config;
mod core_text;
mod daemon;
mod daemon_protocol;
mod engine;
mod file_watch;
mod frame;
mod history;
mod llm;
mod mcp;
mod mcp_config;
mod mcp_http;
mod mount_proxy;
mod parent_watchdog;
mod permission;
mod power;
mod prompt;
mod read_guard;
mod remote;
mod replay;
mod responses;
mod rewind;
mod rollback;
mod session_lock;
mod settings;
mod shell;
mod shell_env;
mod skills;
mod smart_naming;
mod spin;
mod spin_host;
mod subagent;
mod text_decode;
mod tool_input;
mod tools;
mod util;
mod web_search;
mod work_view;
mod work_view_publish;

#[cfg(test)]
mod file_watch_tests;
#[cfg(test)]
mod test_support;

use std::io::{BufRead, BufReader};
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use bus::{CoreBus, FrameWriter};
use engine::Core;
use frame::{CoreToUiFrame, UiToCoreFrame, CORE_PROTOCOL_VERSION};
use util::sanitize_json_surrogates;

fn main() {
    // 崩溃诊断先于一切动作安装：daemon 与 Core 两种模式都可能异常退出，
    // panic 位置 + 调用栈必须落进日志（见 `util::install_panic_hook`）
    util::install_panic_hook();
    // 动作选择（`docs/core/core-daemon.md` 第 3 节）：`stdio` 是单进程 Core（stdio 是帧通道）；
    // `start`（缺省）是远程服务的启动器（确保后台 daemon 在跑、打印就绪信息后退出），
    // `kill` 结束它，daemon 实体走隐藏动作 `start-daemon`（`docs/core/core-remote.md` 第 2 节）。
    // `--help` / `--version` 与参数错误都在 `cli::parse` 里收口。
    let args: Vec<String> = std::env::args().skip(1).collect();
    match cli::parse(&args) {
        cli::Command::Help => print!("{}", cli::usage()),
        cli::Command::Version => println!("{}", cli::version()),
        cli::Command::Error(message) => {
            let program = cli::program_name();
            eprintln!("{program}: {message}");
            eprintln!("用 `{program} --help` 查看用法。");
            std::process::exit(2);
        }
        cli::Command::Start(options) => std::process::exit(remote::run_start(options)),
        cli::Command::StartDaemon(options) => std::process::exit(remote::run_start_daemon(options)),
        cli::Command::Kill => std::process::exit(remote::run_kill()),
        cli::Command::Stdio => run_core(),
    }
}

/// 单进程 Core 模式：读 `hello` → 回 `ready` → 进入帧循环。
fn run_core() {
    // **Core 自身不建命名空间、不 unshare**（specs/051 FR-007）：隔离视图由常驻挂载代理
    // 提供，Core 只经 socketpair 请求它。这里不再有 `work_view::enter()`——旧形态靠
    // `exec` 进代理的命名空间，会因代理拒绝而让 Core 以代理的退出码退出、触发 daemon
    // 重启风暴（docs/adr/0018-resident-mount-proxy.md）。
    //
    // 代理**按需**拉起：能力查询或首次使用 Overlay 时才 `spawn`，用户从不使用 Overlay
    // 对话时不拉起任何代理进程（specs/051 边界表）。

    // 父进程（宿主）消失后自行退出：扩展升级替换 / 崩溃时 `deactivate` 可能不执行，
    // 标准输入 EOF 也可能因主线程卡在同步处理而迟到。看门狗只按「父进程不存在」判定，
    // 不依赖宿主配合（缺陷 specs/defects/orphan-core-processes-after-host-exit.md）。
    crate::parent_watchdog::spawn(|| std::process::exit(0));

    let stdin = std::io::stdin();
    let reader = BufReader::new(stdin.lock());
    let shared_bus: engine::SharedBus = Arc::new(Mutex::new(CoreBus::<FrameWriter>::new(
        Box::new(std::io::stdout()),
    )));
    install_mcp_servers_changed_sink(&shared_bus);
    // MCP：清掉没有任何会话引用的残留进程（上一次 Core 崩溃留下的孤儿）
    crate::mcp::prune();
    let core = Arc::new(Core::new(Arc::clone(&shared_bus)));
    // 后台任务周期性提醒：进程级调度线程，空闲满一个间隔后向 LLM 投递 reminder
    core.start_background_reminder_scheduler();

    let code = run_frame_loop(reader, &core, &shared_bus);

    // 宿主退出：结束全部 MCP 子进程，避免留下孤儿进程
    crate::mcp::shutdown();
    // 断开常驻挂载代理：关闭 socketpair → 代理读到 EOF → B 退 → A 收尸
    //（specs/051 FR-007b 的回收主路径，不依赖信号）。
    crate::mount_proxy::shutdown();

    {
        let bus = shared_bus.lock().unwrap();
        if bus.pending_count() > 0 {
            eprintln!(
                "[core] exiting with {} pending request(s)",
                bus.pending_count()
            );
        }
    }
    eprintln!("[core] exited");
    if code != 0 {
        std::process::exit(code);
    }
}

/// 解码一行帧。
///
/// 宿主（TS）用 `JSON.stringify` 序列化帧，而它可能带**孤立代理项**转义（`\ude00`）——
/// 例如历史里那条被按 UTF-16 code unit 切坏的「前 2K + 后 2K」工具输出预览。
/// serde_json 是严格解析器，遇到这种转义会报错，不清洗就会**整帧丢弃**
/// （表现为 Core 收不到消息 / 卡住）。这里先清洗再解析。
fn decode_frame(line: &str) -> Result<UiToCoreFrame, serde_json::Error> {
    serde_json::from_str(&sanitize_json_surrogates(line))
}

/// 注册 MCP「服务器集合已变化」的上报出口。
///
/// 会话的 MCP 引用刚建立 / 启用列表
/// 刚变化时，把该会话**当前启用**的 server 名列表广播出去，UI 据此把「连接中」
/// 刷新为已连接 / 失败。走 `sessionConfigChanged` 而不是新造事件——它与
/// `UiEvent.mcpEnabledChanged` 是同一条事实的两个方向。
fn install_mcp_servers_changed_sink(shared_bus: &engine::SharedBus) {
    crate::mcp::set_servers_changed_sink({
        let bus = Arc::clone(shared_bus);
        Arc::new(move |session_id: &str, names: Vec<String>| {
            let mut bus = bus.lock().unwrap();
            bus.emit(json!({
                "type": "sessionConfigChanged",
                "sessionId": session_id,
                "change": { "key": "mcpEnabled", "value": names },
            }));
        })
    });
}

/// 帧循环：读一帧、处理一帧，直到标准输入关闭或收到 `shutdown`。
///
/// 返回进程退出码（0 正常；协议不匹配为 2）。独立成函数是为了让
/// 协议层能在进程内被测试（真实宿主由 TS 侧的集成测试覆盖）。
fn run_frame_loop(
    mut reader: impl BufRead,
    core: &Arc<Core>,
    shared_bus: &engine::SharedBus,
) -> i32 {
    let mut line = String::new();

    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => break, // 标准输入关闭：宿主退出，Core 随之退出
            Ok(_) => {}
            Err(err) => {
                eprintln!("[core] stdin error: {err}");
                break;
            }
        }

        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        // daemon 的内部控制帧（specs/defects/orphan-completion-unread-light）：孤儿期
        // 检出的「宿主不在场的完成」逐会话递增 meta.json 的 unreadCompletions。它不是
        // `UiToCoreFrame`（TS 宿主从不发送，decode 会按 malformed 丢弃），在 decode 之前
        // 拦截；子串预筛避免给热路径（连接态的流式帧转发）多付一次完整 JSON 解析。
        if trimmed.contains("orphanCompletions") {
            if let Ok(control) = serde_json::from_str::<Value>(&sanitize_json_surrogates(trimmed)) {
                if control.get("kind").and_then(Value::as_str) == Some("orphanCompletions") {
                    handle_orphan_completions(control);
                    continue;
                }
            }
        }

        let frame: UiToCoreFrame = match decode_frame(trimmed) {
            Ok(frame) => frame,
            Err(err) => {
                eprintln!("[core] malformed frame: {err}");
                continue;
            }
        };

        match frame {
            UiToCoreFrame::Hello { protocol } => {
                if protocol != CORE_PROTOCOL_VERSION {
                    eprintln!(
                        "[core] protocol mismatch: host={protocol} core={CORE_PROTOCOL_VERSION}"
                    );
                    return 2;
                }
                let mut bus = shared_bus.lock().unwrap();
                if !bus.send(&CoreToUiFrame::Ready) {
                    break;
                }
            }
            UiToCoreFrame::UiEvent { event } => {
                dispatch_ui_event(core, shared_bus, event);
            }
            UiToCoreFrame::Response {
                id,
                ok,
                result,
                error,
            } => {
                let mut bus = shared_bus.lock().unwrap();
                bus.handle_response(id, ok, result, error);
            }
            UiToCoreFrame::Request { id, request } => {
                // 慢请求移到独立线程执行、应答异步回写（同 id 走 pending 表），期间帧循环
                // 继续处理后续帧：余额是网络出口（specs/defects/balance-fetch-blocks-frame-loop），
                // 视图取数要起 git 子进程并等它结束（specs/047）。
                if is_slow_ui_request(&request) {
                    spawn_slow_request(Arc::clone(core), Arc::clone(shared_bus), id, request);
                    continue;
                }
                let response = match dispatch_ui_request(core, &request) {
                    Ok(result) => CoreToUiFrame::response(id, result),
                    Err(error) => CoreToUiFrame::error_response(id, error),
                };
                let mut bus = shared_bus.lock().unwrap();
                if !bus.send(&response) {
                    break;
                }
            }
            UiToCoreFrame::Shutdown => {
                eprintln!("[core] shutdown requested");
                break;
            }
        }
    }
    0
}

/// daemon 控制帧 `orphanCompletions` 的落点：孤儿期检出「宿主不在场的完成」后，
/// 逐会话把 `meta.json` 的 `unreadCompletions` 递增（specs/defects/orphan-completion-unread-light）。
/// 工作目录由 daemon 随帧给出（孤儿键的一半，即 Core 的 project）；帧形状不对只记
/// 诊断不猜测——漏计只是少亮一次灯。
fn handle_orphan_completions(control: Value) {
    let Some(project) = control.get("workspace").and_then(Value::as_str) else {
        eprintln!("[core] orphanCompletions without workspace; dropped");
        return;
    };
    let Some(sessions) = control.get("sessions").and_then(Value::as_array) else {
        eprintln!("[core] orphanCompletions without sessions; dropped");
        return;
    };
    let session_ids: Vec<String> = sessions
        .iter()
        .filter_map(|value| value.as_str().map(str::to_string))
        .collect();
    if session_ids.is_empty() {
        return;
    }
    if let Err(err) = history::record_unread_completions(&session_ids, project) {
        eprintln!("[core] orphanCompletions recording failed: {err}");
    }
}

/// 需要离开帧循环执行的 `UiRequest`（同步网络出口 / 起子进程等）。
///
/// 帧循环是顺序处理的：任何一条阻塞几十毫秒以上的请求都会把后续帧压在队列里
/// （余额查询曾把整个循环挂住，见 `specs/defects/balance-fetch-blocks-frame-loop.md`）。
/// 视图取数要起 `git` 子进程、等它退出，量级同型，因此走同一条异步应答通道。
///
/// 列目录同样在列：视图未建立时它会先拉起代理（建命名空间 + 挂 overlay + bind，量级
/// 与一次工具调用相同，`specs/046` FR-004）。留在帧循环里，用户一展开资源管理器就会把
/// 后续帧全压在后面。
fn is_slow_ui_request(request: &Value) -> bool {
    matches!(
        request.get("type").and_then(Value::as_str),
        Some("balanceRequested")
            | Some("workViewFilesRequested")
            | Some("workViewChangesRequested")
            | Some("workViewFileDiffRequested")
            // 传输的分块读写要经代理往返，量级同一次文件操作（specs/056 FR-002）
            | Some("workViewFileIoRequested")
            // 发布状态要拉起视图 / 跑 git；发布要生成 bundle 并写真实仓库（specs/065）
            | Some("workViewPublishStateRequested")
            | Some("workViewPublishRequested")
    )
}

/// 把慢请求交给独立线程执行，应答异步回写（同 id 走 pending 表）。
///
/// 线程只借 `&Core` 的只读事实（provider 查找读配置快照 / 视图登记表），不触碰会话状态。
/// 请求本身要能跨线程：`Value` 与 `Arc<Core>` 都已满足。
fn spawn_slow_request(core: Arc<Core>, shared_bus: engine::SharedBus, id: u64, request: Value) {
    std::thread::spawn(move || {
        let response = match dispatch_ui_request(&core, &request) {
            Ok(result) => CoreToUiFrame::response(id, result),
            Err(error) => CoreToUiFrame::error_response(id, error),
        };
        let mut bus = shared_bus.lock().unwrap();
        if !bus.send(&response) {
            // 帧循环已退出（宿主离开）：pending 表随之销毁，无需清理
            eprintln!("[core] slow request response dropped: frame channel closed");
        }
    });
}

/// 取数请求的前置：确保某会话的叠加视图已就位（specs/046 FR-004）。
///
/// 四个 `workView*` 请求共用这一个入口，判据与工具调用完全相同（`ensure_work_view`）：
/// 「用户正在看这个对话的文件」就是「这个对话需要视图」。视图惰性建立
/// （`docs/core/conversation-work-view.md` 第 6 节），资源管理器却可以在任何时刻展开，
/// 因此这里必须能把它建起来，而不是回一条「没有已挂载的视图」让用户以为文件都没了。
///
/// 三态映射：`Workspace`（非隔离归属）与 `ViewUnavailable`（隔离归属但建不起来）都回
/// `Err` —— 前者是「不该问这个对话」，后者是「问了但坏了」，两者对调用方都是失败；
/// 偷偷列磁盘会把两个不同的事实混成一个（`docs/architecture/principles.md` 铁律 4.1）。
///
/// 入参是**视图所有者**（specs/058 FR-002）：`isolated` 的本地子代理与发起对话共用同一
/// 份视图，请求分支先用 [`overlay_owner`] 解析，再按所有者备视图、按所有者取数。
fn ensure_view_ready(core: &Core, owner: &str) -> Result<(), String> {
    use crate::tools::WorkViewState;
    match core.ensure_work_view(owner) {
        WorkViewState::View(_) => Ok(()),
        WorkViewState::Workspace => Err(format!("会话 {owner} 不是 Overlay 归属，没有叠加视图")),
        WorkViewState::ViewUnavailable(reason) => Err(reason),
    }
}

/// 某会话的叠加视图所有者；非 `isolated` 归属直接回失败（它不是 Overlay 对话）。
///
/// 归属判据只有一份（`meta.json` 的 `storage`，内存态优先），这里不重述它，只把
/// 「不是 Overlay 对话」翻成调用方要的错误文案；父链解析仍归 `Core::work_view_owner`。
fn overlay_owner(core: &Core, session_id: &str) -> Result<String, String> {
    if core.session_storage(session_id) != engine::WorkViewStorage::Isolated {
        return Err(format!("会话 {session_id} 不是 Overlay 归属，没有叠加视图"));
    }
    core.work_view_owner(session_id)
}

/// 发布互斥（specs/065 FR-006）：owner 及其本地子代理、后台 Bash、在途视图 IO、正在
/// 发布任一成立即 busy。返回可读原因，调用方转成 blocked 状态 / 发布失败。
fn publish_busy(core: &Core, owner: &str) -> Option<String> {
    if crate::work_view::is_publishing(owner) {
        return Some("视图正在发布".to_string());
    }
    if crate::work_view::active_ops(owner) > 0 {
        return Some("视图还有在途文件 IO".to_string());
    }
    if !core.is_session_idle(owner) {
        return Some("会话或本地子代理仍在运行".to_string());
    }
    if view_group_has_background_bash(owner) {
        return Some("后台 Bash 仍在运行".to_string());
    }
    None
}

/// owner 及其本地子代理是否还有后台 Bash 任务（`is_session_idle` 只看运行轮次，不含后台任务）。
fn view_group_has_background_bash(session_id: &str) -> bool {
    if crate::bash_task::running_count_for_session(session_id) > 0 {
        return true;
    }
    crate::subagent::list_for_creator(session_id)
        .iter()
        .any(|child| view_group_has_background_bash(child))
}

/// 关闭 / 删除分支要用的视图所有者：非 `isolated` 归属回 `None`（普通对话，没有视图可动）。
///
/// 必须在会话被释放**之前**采样：`conversationClosed` / `conversationDeleted` 之后内存态与
/// （删除时）`meta.json` 都没了，父链再也解析不出来。
fn owned_view_owner(core: &Core, session_id: &str) -> Option<Result<String, String>> {
    (core.session_storage(session_id) == engine::WorkViewStorage::Isolated)
        .then(|| core.work_view_owner(session_id))
}

/// 会话终结时该对它的叠加视图做什么（specs/058 FR-003）。
///
/// 只判「谁是所有者」，不碰任何资源：四种结论分别对应普通对话（无视图可动）、所有者
/// （释放 / 回收）、使用者（不动共享视图）、解析失败（不动视图，宁可残留也不误删）。
#[derive(Debug, PartialEq, Eq)]
enum ViewTeardown {
    /// 该会话不是 `Overlay` 归属，没有任何视图动作。
    NotOverlay,
    /// 它就是视图所有者，按既有语义释放 / 回收。
    Owner(String),
    /// 它是使用者（`isolated` 的本地子代理），共享视图归所有者，不能动。
    User(String),
    /// 归属是 `isolated` 但所有者解析不出：不动视图并留痕。
    Unknown(String),
}

fn view_teardown(session_id: &str, owner: Option<Result<String, String>>) -> ViewTeardown {
    match owner {
        None => ViewTeardown::NotOverlay,
        Some(Ok(owner)) if owner == session_id => ViewTeardown::Owner(owner),
        Some(Ok(owner)) => ViewTeardown::User(owner),
        Some(Err(reason)) => ViewTeardown::Unknown(reason),
    }
}

/// 关闭会话时的视图处理（specs/058 FR-003）。
///
/// 所有者的关闭照既有语义执行：丢弃代理、保留上层目录（改动跨重启与重开对话保留）。
/// 使用者的关闭不碰共享视图——所有者可能正在用，`release` 会把它的代理一起丢弃。
fn release_owned_work_view(core: &Core, session_id: &str, owner: Option<Result<String, String>>) {
    match view_teardown(session_id, owner) {
        ViewTeardown::NotOverlay => {}
        ViewTeardown::Owner(owner) => {
            if let Ok(project) = core.project_of(session_id) {
                crate::work_view::release(&project, &owner);
            }
        }
        ViewTeardown::User(owner) => eprintln!(
            "[core] 会话 {session_id} 只是 Overlay 视图 {owner} 的使用者，关闭时不释放共享视图"
        ),
        ViewTeardown::Unknown(reason) => eprintln!(
            "[core] 会话 {session_id} 的 Overlay 视图所有者解析失败（{reason}），不释放任何视图"
        ),
    }
}

/// 删除会话时的视图处理（specs/058 FR-003）。
///
/// 所有者的删除照既有语义整体回收（含子代理曾写入的上层内容）；子代理会话的删除不动
/// 共享视图目录。失败只记日志，不阻塞删除本身。
fn remove_owned_work_view(core: &Core, session_id: &str, owner: Option<Result<String, String>>) {
    match view_teardown(session_id, owner) {
        ViewTeardown::NotOverlay => {}
        ViewTeardown::Owner(owner) => {
            if let Ok(project) = core.project_of(session_id) {
                if let Err(reason) = crate::work_view::remove(&project, &owner) {
                    eprintln!("[core] 会话 {owner} 的工作视图回收失败：{reason}");
                }
            }
        }
        ViewTeardown::User(owner) => eprintln!(
            "[core] 会话 {session_id} 只是 Overlay 视图 {owner} 的使用者，删除时保留共享视图与上层目录"
        ),
        ViewTeardown::Unknown(reason) => eprintln!(
            "[core] 会话 {session_id} 的 Overlay 视图所有者解析失败（{reason}），不回收任何视图"
        ),
    }
}

/// UI → core 请求的分发（对齐 `UiRequest`，见 `src/core/AssistantEventBus.ts`）。
///
/// 宿主不直接读 core 的磁盘数据（`docs/core/standalone-core-boundaries.md` 第 2 节）：
/// 需要「core 的事实」时经帧通道请求，这里应答。未知类型一律报错而不是回空值——
/// 静默的空结果会让宿主把「契约漂移」误当成「确实没有数据」。
/// `workViewChangesRequested` 的条目序列化（specs/055 FR-006）：状态与旧路径随条目回传，
/// 宿主据此渲染与磁盘口径同一套字母，不从行数反推（`A` / `M` / `R` 是 git 的事实）。
fn work_view_changes_payload(entries: Vec<crate::work_view::ChangeEntry>) -> Value {
    Value::Array(
        entries
            .into_iter()
            .map(|entry| {
                json!({
                    "path": entry.path,
                    "plus": entry.plus,
                    "minus": entry.minus,
                    "status": entry.status.letter(),
                    "oldPath": entry.old_path,
                })
            })
            .collect(),
    )
}

fn dispatch_ui_request(core: &Core, request: &Value) -> Result<Value, String> {
    let request_type = request
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| "UI request without a type field".to_string())?;
    match request_type {
        "conversationListRequested" => {
            let workspace = request.get("workspacePath").and_then(Value::as_str);
            Ok(Value::Array(history::load_conversation_list(workspace)))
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
fn ensure_space_unlocked(core: &Core, dir_name: &str) -> Result<(), String> {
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
fn compact_archive_display(session_id: &str) -> Value {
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

/// UiEvent 分发（见 `src/core/initializeCoreEvents.ts` 的订阅清单）
fn dispatch_ui_event(core: &Arc<Core>, bus: &engine::SharedBus, event: Value) {
    let Some(event_type) = event.get("type").and_then(Value::as_str) else {
        eprintln!("[core] dropped UiEvent without a type field");
        return;
    };
    {
        let mut bus = bus.lock().unwrap();
        bus.handle_ui_event(&event);
    }

    // 就绪前只接受宿主环境与配置快照（`docs/architecture/core-ui-separation.md` 第 7 节）：
    // 其它 UiEvent 说明宿主接线顺序错了，记一条 log 暴露而不是静默生效。
    // 快照就是 core 的就绪判据（`settings.rs`），不需要额外的状态位。
    if event_type != "hostEnvironmentProvided" && !settings::has_settings_snapshot() {
        emit(
            core,
            json!({
                "type": "log",
                "message": format!(
                    "UiEvent.{event_type} arrived before the Core is ready;                      the host must send hostEnvironmentProvided first",
                ),
            }),
        );
        return;
    }

    let session_id = event
        .get("sessionId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    match event_type {
        // ===== 宿主环境 =====
        "hostEnvironmentProvided" => {
            core.on_host_environment(config::HostEnvironment {
                extension_path: event
                    .get("extensionPath")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                log_to_console: event
                    .get("logToConsole")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                config_dir_name: event
                    .get("configDirName")
                    .and_then(Value::as_str)
                    .unwrap_or(config::DEFAULT_CONFIG_DIR_NAME)
                    .to_string(),
                // specs/023 FR-009 / specs/028 FR-005：宿主能力位；缺字段按不支持处理
                // （旧宿主 / TUI）。
                cross_workspace_agent: event
                    .get("crossWorkspaceAgent")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                cross_workspace_transfer: event
                    .get("crossWorkspaceTransfer")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            });
            // 配置快照：与宿主环境同一条事件一次给齐。缺字段是协议错误，
            // 记一条 log 事件暴露，不静默回落（`docs/architecture/core-ui-separation.md` 第 4.4 节）。
            match settings::apply_from_host_environment(&event) {
                Ok(mcp_defaults_changed) => {
                    // 快照就是就绪判据：应用完才算就绪（`docs/architecture/core-ui-separation.md` 第 7 节）。宿主据此判定
                    // 「Core 已跟上最新配置」，每次重新推送快照后都会再收到一次。
                    emit(core, json!({ "type": "coreReady" }));
                    // MCP 全局默认启用列表变了：让所有已注册会话按新的默认值重同步连接。
                    // 配置变更只经快照到达 core（`docs/architecture/core-ui-separation.md` 第 4.5 节），没有单独的通知事件。
                    if mcp_defaults_changed {
                        crate::mcp::sync_all_sessions();
                    }
                }
                Err(err) => emit(
                    core,
                    json!({ "type": "log", "message": format!("Failed to apply settings snapshot: {err}") }),
                ),
            }
        }
        "sessionWorkspaceAssigned" => {
            // 多工作目录宿主登记「会话 → 工作目录」；`null` / 空串表示清除登记。
            let workspace = event
                .get("workspacePath")
                .and_then(Value::as_str)
                .filter(|path| !path.is_empty());
            config::set_session_workspace(&session_id, workspace.map(str::to_string));
        }
        // ===== 跨工作区子代理（specs/023）=====
        "remoteSubAgentStarted" => {
            if let Err(error) = core.start_remote_sub_agent(&event) {
                emit(
                    core,
                    json!({
                        "type": "log",
                        "message": format!("remoteSubAgentStarted failed: {error}"),
                    }),
                );
            }
        }
        "agentReplyReceived" => {
            let from = event
                .get("fromSessionId")
                .and_then(Value::as_str)
                .unwrap_or("");
            let content = event.get("content").and_then(Value::as_str).unwrap_or("");
            core.on_agent_reply_received(&session_id, from, content);
        }
        "crossWorkspaceAgentCompleted" => {
            let sub_session_id = event
                .get("subSessionId")
                .and_then(Value::as_str)
                .unwrap_or("");
            core.on_cross_workspace_agent_completed(&session_id, sub_session_id);
        }
        // ===== 会话生命周期 =====
        "conversationStarted" => {
            start_conversation(core, &session_id, &event);
        }
        // 勾选框在 `conversationStarted` 之后才渲染，用户勾选必然晚于创建：这里补写
        // 内存态的归属（specs/045 FR-001）。归属仍是一次写定——`meta.json` 已存在
        // （也就是已经有消息落盘）时忽略改动，见 `engine::Core::set_session_storage`。
        "storageChanged" => {
            let storage =
                engine::work_view_storage_from_text(event.get("storage").and_then(Value::as_str));
            core.set_session_storage(&session_id, storage);
        }
        "conversationOpened" => {
            core.on_conversation_opened(&session_id);
        }
        "conversationClosed" => {
            // 归属与所有者必须在关会话之前采样（specs/058 FR-003）：`on_conversation_closed`
            // 会丢弃该会话的内存态，之后只剩落盘值可用。
            let owner = owned_view_owner(core, &session_id);
            core.on_conversation_closed(&session_id);
            // 释放挂载但**保留**上层目录：改动要跨 Core 重启与重开对话保留
            // （specs/045 FR-006）。视图属于**所有者**：关闭本地子代理只是使用者退场，
            // 不能丢弃所有者仍在用的代理与上层。
            release_owned_work_view(core, &session_id, owner);
        }
        "conversationRenamed" => {
            let title = event.get("title").and_then(Value::as_str).unwrap_or("");
            core.on_conversation_renamed(&session_id, title);
        }
        "conversationDeleted" => {
            // 同 `conversationClosed`：删除会抹掉会话档案，归属与所有者只能在此之前采样。
            let owner = owned_view_owner(core, &session_id);
            core.on_conversation_deleted(&session_id);
            // 隔离工作视图的上层只属于它的**所有者**（specs/045 FR-006 / specs/058
            // FR-003）：删除子代理会话时共享视图与上层必须留着（所有者还在用，且其中
            // 可能有子代理写过的内容）；所有者那一层的删除照旧整体回收。
            // 失败只记日志：残留目录可以事后清理，对话删除本身不能因此失败。
            remove_owned_work_view(core, &session_id, owner);
        }
        "conversationSpaceCleared" => {
            // `dirName` 是**对话空间目录名**，清空整个空间。
            // mode 决定清理深度（对齐 UiEvent 契约）：`clear` 清内容保留空间目录
            // （workspace 还在，项目映射要留着）；`remove` 整目录删除（workspace 已
            // 不存在，清掉后列表不再显示）。旧宿主不带 mode（两侧同包分发，跨版本
            // 窗口期）按 clear 处理。
            let mode = event.get("mode").and_then(Value::as_str).unwrap_or("clear");
            let dir_name = event
                .get("dirName")
                .and_then(Value::as_str)
                .unwrap_or(&session_id)
                .to_string();
            // specs/032 FR-002：整空间清理是变更入口（clear 清内容、remove 删目录，
            // 两者都销毁空间内的会话数据）——空间内任一会话被其他实例持有时整体
            // 拒绝、数据零改动
            let outcome = match ensure_space_unlocked(core, &dir_name) {
                Err(error) => {
                    core.emit_locked_notice(
                        &session_id,
                        crate::core_text::SESSION_LOCKED_CHANGE,
                        &error,
                    );
                    Err(format!(
                        "{}{}",
                        crate::session_lock::LOCK_REJECT_PREFIX,
                        error
                    ))
                }
                Ok(()) if mode == "remove" => history::remove_conversation_space(&dir_name),
                Ok(()) => history::clear_conversation_space(&dir_name),
            };
            // 成功与失败都必须发 `conversationSpaceCleared` 回执（判别联合）：
            // webview 设置面板的「删除中」按钮靠它解除——UiEvent 是 fire-and-forget，
            // 这是唯一的完成信号，静默失败（此前只 eprintln!）会让面板永远停在「删除中」。
            match outcome {
                Ok((removed_files, removed_bytes)) => {
                    // 清掉归属该空间的内存会话，避免 UI 继续显示已删除的对话
                    clear_memory_sessions_of_space(core, &dir_name);
                    core.emit_runtime();
                    emit(
                        core,
                        json!({
                            "type": "conversationSpaceCleared",
                            "dirName": dir_name,
                            "result": {
                                "status": "complete",
                                "removedFiles": removed_files,
                                "removedBytes": removed_bytes,
                            },
                        }),
                    );
                    emit(core, json!({ "type": "conversationListChanged" }));
                }
                Err(err) => {
                    emit(
                        core,
                        json!({
                            "type": "conversationSpaceCleared",
                            "dirName": dir_name,
                            "result": { "status": "error", "message": err },
                        }),
                    );
                }
            }
        }
        "conversationContextUpdated" => {
            let changes = event
                .get("changes")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            core.on_context_updated(&session_id, &changes);
        }

        // ===== 会话配置 =====
        "modelChanged" => {
            core.on_session_config_changed(
                &session_id,
                &json!({ "key": "model", "value": event.get("ref").cloned().unwrap_or(Value::Null) }),
            );
        }
        "agentModeChanged" => {
            core.on_session_config_changed(
                &session_id,
                &json!({ "key": "agentMode", "value": event.get("mode").cloned().unwrap_or(Value::Null) }),
            );
        }
        "thinkingEffortChanged" => {
            core.on_session_config_changed(
                &session_id,
                &json!({ "key": "thinkingEffort", "value": event.get("mode").cloned().unwrap_or(Value::Null) }),
            );
        }
        "webSearchChanged" => {
            core.on_session_config_changed(
                &session_id,
                &json!({ "key": "webSearch", "value": event.get("enabled").cloned().unwrap_or(Value::Null) }),
            );
        }
        "mcpEnabledChanged" => {
            // 单开关语义：把这次勾选
            // 合并进该会话的启用列表（内存覆盖 + 尽力写 meta.json），再让 MCPHost
            // 按新列表做差量同步。同步完成后由 `notifyServersChanged` 出口广播
            // `sessionConfigChanged(mcpEnabled)`，UI 据此把「连接中」刷新为最终状态，
            // 因此这里不再单独广播（否则会多发一次未收敛的列表）。
            let name = event.get("name").and_then(Value::as_str).unwrap_or("");
            let enabled = event
                .get("enabled")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            crate::mcp_config::set_session_mcp_enabled(Some(session_id.as_str()), name, enabled);
            crate::mcp::on_session_enabled_changed(&session_id);
        }
        "mcpEnabledListChanged" => {
            // 整表覆盖语义：`names`
            // 是该会话启用后的完整列表，直接覆盖（去重、保留首次出现顺序），不做增量。
            // 内存覆盖同步生效——宿主保存默认配置时先发本事件把当前对话钉住，
            // 紧接着的配置写盘触发的 `sync_all_sessions` 必须能读到这个覆盖。
            let names: Vec<String> = event
                .get("names")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            crate::mcp_config::write_session_enabled(&session_id, &names);
            crate::mcp::on_session_enabled_changed(&session_id);
        }

        // ===== 用户选择 =====
        // 宿主上报「该会话的用户选择框是否在 webview 里等待应答」
        // （弹出 / 应答 / 视图销毁时各一次），对齐 `markSessionWaiting`。
        "userChoicePendingChanged" => {
            let pending = event
                .get("pending")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            core.on_user_choice_pending(&session_id, pending);
        }

        // ===== 消息 =====
        "userMessageSubmitted" => {
            core.on_user_message(&event);
        }
        // 失败 once 通知上的「重试」按钮（specs/036 FR-003）：以既有上下文重跑一轮
        "queryRetryRequested" => {
            core.on_query_retry_requested(&session_id);
        }
        "abortRequested" => {
            core.on_abort(&session_id);
        }
        // 用户把正在前台运行的 Bash 命令转入后台（Bash 卡片「转后台」按钮）：
        // 触发转换 + 暂停下一轮 LLM 请求（见 `tools.rs` 的手工转后台注册表）。
        "bashBackgroundRequested" => {
            let tool_use_id = event.get("toolUseId").and_then(Value::as_str).unwrap_or("");
            core.on_bash_background_requested(&session_id, tool_use_id);
        }
        "queuedMessageDiscarded" => {
            // webview 排队项的
            // 「编辑 / 删除」撤回排队消息。按 uuid 配对，未消费才丢弃。
            let uuid = event.get("uuid").and_then(Value::as_str).unwrap_or("");
            core.on_queued_message_discarded(&session_id, uuid);
        }
        "compactRequested" => {
            // 前台已停下（abort 按钮黄 / 灰）立即压缩——只剩后台 Bash 任务或子代理时
            // 不等待它们结束；前台仍在工作（红色档）登记「待压缩」，交由当前轮次
            // 结束、队列排空时执行（`docs/features/compaction.md` FR-002）。
            //
            // 压缩要发一次 LLM 摘要请求（阻塞），放后台线程跑，避免卡住帧通道。
            let core = Arc::clone(core);
            let worker_session = session_id.clone();
            std::thread::spawn(move || {
                core.request_compact(&worker_session);
            });
        }

        // ===== 其它 =====
        "editRolledBack" => {
            // 按会话历史里的
            // `_meta` / `tool_result.beforeContent` 备份恢复磁盘文件，结果作为一条
            // system 消息回传 webview。
            let tool_use_id = event.get("toolUseId").and_then(Value::as_str).unwrap_or("");
            let direction = event
                .get("direction")
                .and_then(Value::as_str)
                .unwrap_or("before");
            let file_path = event.get("filePath").and_then(Value::as_str);
            let content = rollback::rollback_edit(&session_id, tool_use_id, direction, file_path);
            emit(
                core,
                json!({
                    "type": "message",
                    "sessionId": session_id,
                    "data": { "role": "system", "content": content },
                }),
            );
        }
        "conversationRewound" => {
            // 时间线节点「从这里继续」（specs/039）：截断该节点之后的消息、回滚区间内
            // 被 Edit / Write 改过的文件，结果经 `conversationRewoundDone` 回报；
            // 截断后的消息序列由既有 `messagesReplaced` 整批下发（core 是唯一写入点）。
            let target_uuid = event
                .get("targetUuid")
                .and_then(Value::as_str)
                .unwrap_or("");
            handle_conversation_rewind(core, &session_id, target_uuid);
        }
        other => {
            eprintln!("[core] uiEvent: {other}");
        }
    }
}

/// `UiEvent.conversationRewound` 的处理（specs/039 FR-003 ～ FR-006）。
///
/// 会话必须已登记（未打开 → 丢弃并记日志：多视图竞态下的兜底，spec FR-005）。
fn handle_conversation_rewind(core: &Arc<Core>, session_id: &str, target_uuid: &str) {
    let Some(state) = core.session_if_exists(session_id) else {
        eprintln!("[core] rewind skipped: session {session_id} is not open");
        return;
    };
    // 忙守卫（spec FR-005）：只有空闲会话能回退，回执说明而不是静默忽略。
    // 判据与运行时快照的 `idle` 同源（`Core::is_session_idle`：自身与全部子代理都空闲），
    // 因此 UI 侧置灰与这里的裁决口径一致，不会出现「UI 说可以、core 拒绝」。
    if !core.is_session_idle(session_id) {
        emit_rewind_done(
            core,
            session_id,
            target_uuid,
            Err("conversation is busy; retry when it is idle".to_string()),
        );
        return;
    }
    let outcome = rewind::rewind(session_id, target_uuid, &state);
    match outcome {
        Ok(outcome) => {
            // 截断后的消息整批替换（复用压缩 / 展开归档的同一条通道）
            let project = match config::project_root(session_id) {
                Ok(project) => project,
                Err(error) => {
                    emit_rewind_done(core, session_id, target_uuid, Err(error));
                    return;
                }
            };
            // 回执先落盘（作为一条 system 消息，不进 LLM 上下文，spec FR-006）：
            // 它必须出现在随后的整批替换里，否则用户看不到这次回退的结果
            let receipt = rewind::receipt_message(&outcome);
            if let Err(error) = persist_message_for_receipt(core, session_id, &project, &receipt) {
                eprintln!("[core] rewind receipt not persisted: {error}");
            }
            let messages = history::load_messages(session_id, &project);
            emit(
                core,
                json!({
                    "type": "messagesReplaced",
                    "sessionId": session_id,
                    "messages": replay::build_replay_message_data(&messages),
                }),
            );
            emit(
                core,
                json!({
                    "type": "conversationRewoundDone",
                    "sessionId": session_id,
                    "targetUuid": target_uuid,
                    "removed": outcome.removed,
                    "files": outcome.files.iter().map(|file| json!({
                        "path": file.path, "ok": file.ok, "error": file.error,
                    })).collect::<Vec<_>>(),
                    "skipped": outcome.skipped,
                    "hadBash": outcome.had_bash,
                    "error": Value::Null,
                }),
            );
        }
        Err(error) => emit_rewind_done(core, session_id, target_uuid, Err(error)),
    }
}

/// 回退被拒 / 失败时的统一回报（消息与文件都没有变化）
fn emit_rewind_done(
    core: &Arc<Core>,
    session_id: &str,
    target_uuid: &str,
    outcome: Result<(), String>,
) {
    let error = outcome.err().unwrap_or_default();
    emit(
        core,
        json!({
            "type": "conversationRewoundDone",
            "sessionId": session_id,
            "targetUuid": target_uuid,
            "removed": 0,
            "files": [],
            "skipped": [],
            "hadBash": false,
            "error": error,
        }),
    );
}

/// 回退回执落盘：走与普通消息相同的追加路径（`_meta.excludeFromContext` 让它不进上下文）。
fn persist_message_for_receipt(
    core: &Arc<Core>,
    session_id: &str,
    project: &str,
    message: &Value,
) -> Result<(), String> {
    let state = core.session(session_id);
    engine::persist_public_message(core, session_id, project, &state, message).map(|_| ())
}

fn emit(core: &Arc<Core>, event: Value) {
    let mut bus = core.bus.lock().unwrap();
    bus.emit(event);
}

/// 清掉 project 归属指定对话空间（目录名）的内存会话
fn clear_memory_sessions_of_space(core: &Arc<Core>, dir_name: &str) {
    let sessions: Vec<Arc<Mutex<engine::SessionState>>> = {
        let map = core.sessions.lock().unwrap();
        map.values().map(Arc::clone).collect()
    };
    for state in sessions {
        let belongs = {
            let project = state.lock().unwrap().project.clone();
            project
                .and_then(|project| config::project_conversation_dir(&project).ok())
                .and_then(|dir| {
                    dir.file_name()
                        .map(|name| name.to_string_lossy().to_string())
                })
                .map(|name| name == dir_name)
                .unwrap_or(false)
        };
        if belongs {
            let mut state = state.lock().unwrap();
            state.messages.clear();
            state.last_uuid = None;
        }
    }
}

/// `conversationStarted`：登记会话归属的工作目录。
///
/// 该事件只登记引擎（内存态），
/// **不创建会话文件、不广播 `sessionCreated` / `conversationListChanged`**——
/// `meta.json` / `.jsonl` 只在第一条消息持久化（`appendMessage`）时创建，
/// 否则「点了新建但没发消息」会在磁盘上留下一个空对话并出现在列表里。
/// 没有工作目录时直接静默返回（不报错）。
fn start_conversation(core: &Arc<Core>, session_id: &str, event: &Value) {
    if session_id.is_empty() {
        return;
    }
    // 会话工作目录的登记入口是 `sessionWorkspaceAssigned`（事件载荷不携带目录，
    // 只按会话解析）。
    let project = config::project_root(session_id).ok().unwrap_or_default();
    if project.is_empty() {
        return;
    }

    // 文件存储归属（specs/045 FR-001）：创建时一次写定，之后不变。缺失即真实工作区
    // （宿主版本较旧 / 存量会话），与落盘口径一致。
    let storage = engine::work_view_storage_from_text(event.get("storage").and_then(Value::as_str));
    {
        let state = core.session(session_id);
        let mut guard = state.lock().unwrap();
        guard.project = Some(project.clone());
        guard.storage = storage;
    }
    // 隔离视图只**登记**，不建目录、不挂载：真正需要是在第一次工具调用时
    // （`ensure_work_view`），纯声明性对话（只发一条消息就关）不留任何磁盘痕迹。
    if storage == engine::WorkViewStorage::Isolated {
        match crate::work_view::WorkView::register(&project, session_id) {
            Ok(_) => {}
            // 能力不可用 / 已登记：记日志即可，工具按真实磁盘执行（FR-007 的设计允许降级，
            // 但必须留痕，不能静默）
            Err(reason) => eprintln!(
                "[core] 会话 {session_id} 的隔离工作视图登记失败：{reason}（工具按真实工作区执行）"
            ),
        }
    }
    core.emit_runtime();
}

#[cfg(test)]
#[path = "main_tests.rs"]
mod tests;
