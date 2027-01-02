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
mod computer_use;
mod config;
mod core_text;
mod daemon;
mod daemon_protocol;
mod engine;
mod file_watch;
mod frame;
mod frame_loop;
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
mod ui_event;
mod ui_request;
mod util;
mod view_lifecycle;
mod web_search;
mod work_view;
mod work_view_publish;

#[cfg(test)]
mod computer_use_tests;
#[cfg(test)]
mod file_watch_tests;
#[cfg(test)]
mod test_support;

use std::io::BufReader;
use std::sync::{Arc, Mutex};

use bus::{CoreBus, FrameWriter};
use engine::Core;

use self::frame_loop::{install_mcp_servers_changed_sink, run_frame_loop};

// 帧循环 / 测试按旧布局取分发入口与纯函数：子模块只经父模块转出。
#[allow(unused_imports)]
pub(crate) use self::frame_loop::{decode_frame, handle_orphan_completions, is_slow_ui_request};
#[allow(unused_imports)]
pub(crate) use self::ui_event::{dispatch_ui_event, emit};
#[allow(unused_imports)]
pub(crate) use self::ui_request::compact_archive_display;
#[allow(unused_imports)]
pub(crate) use self::ui_request::dispatch_ui_request;
#[allow(unused_imports)]
pub(crate) use self::view_lifecycle::{view_teardown, work_view_changes_payload, ViewTeardown};

// 测试模块 `use super::*` 的旧口径：分发 / 帧类型与 JSON 值不经模块名限定。
#[cfg(test)]
#[allow(unused_imports)]
use crate::frame::UiToCoreFrame;
#[cfg(test)]
#[allow(unused_imports)]
use serde_json::{json, Value};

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
        cli::Command::ComputerUse(args) => std::process::exit(computer_use::run_with(args)),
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

#[cfg(test)]
#[path = "main_tests.rs"]
mod tests;
