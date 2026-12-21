//! 对话工作视图（specs/045）的用例。
//!
//! 每条用例都在 `fork` 出的单线程子进程里跑：`unshare(CLONE_NEWUSER)` 要求调用者
//! `mm_users == 1`，而测试进程是多线程的（cargo test 默认并行）。父进程只负责建沙箱
//! 与收结果，子进程进入命名空间后执行断言。
//!
//! 串行由 `Sandbox::new` 内部持有的全局闸门保证。

use crate::test_support::Sandbox;
use std::sync::{Arc, Mutex};

/// 测试用的内核接口：与实现同口径，直接声明 FFI 而不引 `libc` 依赖
/// （新增直接依赖会改变 cargo 依赖图指纹，让 Windows 目标重编 `ring`）。
mod sys {
    pub type CInt = i32;
    extern "C" {
        pub fn pipe(fds: *mut CInt) -> CInt;
        pub fn fork() -> CInt;
        pub fn close(fd: CInt) -> CInt;
        pub fn read(fd: CInt, buf: *mut std::os::raw::c_void, count: usize) -> isize;
        pub fn waitpid(pid: CInt, status: *mut CInt, options: CInt) -> CInt;
        pub fn _exit(code: CInt) -> !;
    }
}

/// 在 fork 出的子进程里跑 `body`；非零退出即失败。
fn in_namespace(name: &str, body: fn(&Sandbox)) {
    let sandbox = Sandbox::new(name);
    sandbox.write_file("existing.txt", "from-workspace\n");
    std::fs::create_dir_all(sandbox.workspace.join("node_modules")).unwrap();
    std::fs::write(sandbox.workspace.join("node_modules/dep.js"), "dep\n").unwrap();

    let mut fds = [0i32; 2];
    assert_eq!(unsafe { sys::pipe(fds.as_mut_ptr()) }, 0, "pipe failed");
    let (read_fd, write_fd) = (fds[0], fds[1]);

    let pid = unsafe { sys::fork() };
    assert!(pid >= 0, "fork failed");
    if pid == 0 {
        unsafe { sys::close(read_fd) };
        crate::work_view::enter();
        if crate::work_view::capabilities().isolated_work_view {
            // 子进程里的断言失败必须变成非零退出码：`fork` 之后 panic 只会在子进程里
            // unwind 到底，父进程看不到，测试会误报 ok（实测过：Write 没写进视图，
            // 子进程 panic 了，父进程仍判通过）。捕获 panic 后按 1 退出。
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                body(&sandbox);
            }));
            let code = if result.is_ok() { 0 } else { 1 };
            unsafe { sys::_exit(code) };
        }
        // 能力不可用（CI 容器禁 namespaces）：子进程以 77 退出，父进程登记为跳过
        unsafe { sys::_exit(77) };
    }

    unsafe { sys::close(write_fd) };
    let mut buffer = vec![0u8; 8192];
    let mut text = String::new();
    loop {
        let read = unsafe { sys::read(read_fd, buffer.as_mut_ptr() as *mut _, buffer.len()) };
        if read <= 0 {
            break;
        }
        text.push_str(&String::from_utf8_lossy(&buffer[..read as usize]));
    }
    let mut status = 0;
    unsafe { sys::waitpid(pid, &mut status, 0) };
    unsafe { sys::close(read_fd) };

    let code = (status >> 8) & 0xff;
    if code == 77 {
        eprintln!("{name}: 跳过（本机不支持用户命名空间 / overlayfs）");
        return;
    }
    assert_eq!(code, 0, "{name} 失败：{text}");
}

/// 视图建立后能列出工作区已有文件，且写入只落上层（specs/045 FR-002 / FR-003）。
#[test]
fn work_view_mounts_overlay_over_workspace() {
    in_namespace("work-view-mounts", |sandbox| {
        let workspace = sandbox.workspace.to_string_lossy().to_string();
        let session = "sess-mounts";
        let mut view = crate::work_view::WorkView::register(&workspace, session).expect("登记视图");
        view.ensure_mounted().expect("挂载视图");
        let mount = view.mount_point().expect("挂载点");

        let existing = std::fs::read_to_string(mount.join("existing.txt")).expect("读基线文件");
        assert_eq!(existing, "from-workspace\n");
        let dep =
            std::fs::read_to_string(mount.join("node_modules/dep.js")).expect("读 node_modules");
        assert_eq!(dep, "dep\n");

        std::fs::write(mount.join("existing.txt"), "changed\n").expect("写视图");
        std::fs::write(mount.join("created.txt"), "new\n").expect("新建");
        assert_eq!(
            std::fs::read_to_string(mount.join("existing.txt")).unwrap(),
            "changed\n"
        );
        assert_eq!(
            std::fs::read_to_string(sandbox.workspace.join("existing.txt")).unwrap(),
            "from-workspace\n",
            "磁盘上的原文件必须不变"
        );
        assert!(
            !sandbox.workspace.join("created.txt").exists(),
            "新建文件不得出现在磁盘上"
        );
    });
}

/// 两个会话各自一份上层，互不可见（specs/045 FR-004）。
#[test]
fn work_view_isolates_two_sessions() {
    in_namespace("work-view-isolates", |sandbox| {
        let workspace = sandbox.workspace.to_string_lossy().to_string();
        let mut a = crate::work_view::WorkView::register(&workspace, "sess-a").expect("A");
        let mut b = crate::work_view::WorkView::register(&workspace, "sess-b").expect("B");
        a.ensure_mounted().expect("挂 A");
        b.ensure_mounted().expect("挂 B");
        let mount_a = a.mount_point().expect("A mount");
        let mount_b = b.mount_point().expect("B mount");

        std::fs::write(mount_a.join("a-only.txt"), "a\n").expect("A 写");
        std::fs::write(mount_a.join("existing.txt"), "a-changed\n").expect("A 改");

        assert!(
            !mount_b.join("a-only.txt").exists(),
            "A 新建的文件不得出现在 B 里"
        );
        assert_eq!(
            std::fs::read_to_string(mount_b.join("existing.txt")).unwrap(),
            "from-workspace\n",
            "B 必须看到磁盘原内容，不是 A 的改动"
        );
    });
}

/// 删除文件与目录在视图内生效、磁盘不变（specs/045 FR-005）。
#[test]
fn work_view_delete_keeps_baseline() {
    in_namespace("work-view-delete", |sandbox| {
        let workspace = sandbox.workspace.to_string_lossy().to_string();
        let mut view =
            crate::work_view::WorkView::register(&workspace, "sess-delete").expect("登记");
        view.ensure_mounted().expect("挂载");
        let mount = view.mount_point().expect("挂载点");

        std::fs::remove_file(mount.join("existing.txt")).expect("删除文件");
        assert!(!mount.join("existing.txt").exists(), "视图内必须不可见");
        assert!(
            sandbox.workspace.join("existing.txt").exists(),
            "磁盘上的文件必须还在"
        );

        std::fs::remove_dir_all(mount.join("node_modules")).expect("删除目录");
        assert!(!mount.join("node_modules").exists(), "视图内目录必须不可见");
        assert!(
            sandbox.workspace.join("node_modules/dep.js").exists(),
            "磁盘上的目录必须还在"
        );
    });
}

/// 释放保留上层、回收删除目录（specs/045 FR-006）。
#[test]
fn work_view_release_and_remove() {
    in_namespace("work-view-release", |sandbox| {
        let workspace = sandbox.workspace.to_string_lossy().to_string();
        let session = "sess-release";
        let mut view = crate::work_view::WorkView::register(&workspace, session).expect("登记");
        view.ensure_mounted().expect("挂载");
        let mount = view.mount_point().expect("挂载点");
        std::fs::write(mount.join("kept.txt"), "kept\n").expect("写");
        let root = crate::work_view::WorkView::root_of(&workspace, session).expect("根");

        crate::work_view::release(&workspace, session);
        assert!(root.join("upper/kept.txt").exists(), "释放必须保留上层改动");

        crate::work_view::remove(&workspace, session).expect("回收");
        assert!(!root.exists(), "回收必须删掉整个视图目录");
    });
}

/// 句柄只在挂载后可用，且路径映射双向一致（specs/045 FR-002）。
#[test]
fn work_view_handle_maps_paths() {
    in_namespace("work-view-handle", |sandbox| {
        let workspace = sandbox.workspace.to_string_lossy().to_string();
        let session = "sess-handle";
        let mut view = crate::work_view::WorkView::register(&workspace, session).expect("登记");
        assert!(
            crate::work_view::WorkViewHandle::of(session).is_none(),
            "登记但未拉起代理时不该给出句柄"
        );
        view.ensure_mounted().expect("挂载");
        let handle = crate::work_view::WorkViewHandle::of(session).expect("句柄");

        // specs/051：视图已 bind 到**真实工作区路径**上，因此映射是恒等——
        // 脚本里写死的绝对路径、`$PWD`、`cd` 全部照常工作。
        let real = sandbox.workspace.join("existing.txt");
        let in_view = handle.map_into_view(&real).expect("工作区内路径必须放行");
        assert_eq!(in_view, real, "路径不做映射（视图 bind 在真实路径上）");
        // 但越界仍然报错：静默放行会让隔离对话读到视图之外的东西
        assert!(
            handle
                .map_into_view(std::path::Path::new("/tmp/outside.txt"))
                .is_err(),
            "工作区外的路径必须报错"
        );
        // 视图里读得到磁盘基线（overlay 的 lowerdir 就是工作区）
        assert_eq!(
            std::fs::read_to_string(&in_view).unwrap(),
            "from-workspace\n"
        );
    });
}

/// 真实工具链路：Write 写进视图、Read 读回来、Bash 看到同一份内容，磁盘全程不变
/// （specs/045 FR-002 / FR-003）。这条走 `tools::execute` 而不是直接 `std::fs`，验证的是
/// 「工具与 Bash 对视图透明」。
#[test]
fn work_view_tools_and_bash_share_the_overlay() {
    in_namespace("work-view-tools", |sandbox| {
        let workspace = sandbox.workspace.to_string_lossy().to_string();
        let session = "sess-tools";
        let mut view = crate::work_view::WorkView::register(&workspace, session).expect("登记");
        view.ensure_mounted().expect("挂载");
        let handle = crate::work_view::WorkViewHandle::of(session).expect("句柄");

        let context = crate::tools::ToolContext {
            session_id: session.to_string(),
            cwd: workspace.clone(),
            tool_use_id: None,
            on_progress: None,
            cancel: None,
            pause: None,
            user_choice: None,
            background: None,
            subagent: None,
            transfer: None,
            remote_bash: None,
            work_view: crate::tools::WorkViewState::View(handle),
        };

        // Write 一个磁盘上不存在的新文件
        let write = crate::tools::execute(
            "Write",
            &serde_json::json!({
                "file_path": format!("{workspace}/written.txt"),
                "content": "hello-from-view\n",
            }),
            &context,
        );
        assert!(
            matches!(write, crate::tools::ToolOutcome::SuccessWithMeta { .. }),
            "Write 必须成功：{write:?}"
        );
        // 视图内可见、磁盘上不存在
        let in_view = format!("{}/written.txt", view.mount_point().unwrap().display());
        assert_eq!(
            std::fs::read_to_string(&in_view).unwrap(),
            "hello-from-view\n"
        );
        assert!(
            !sandbox.workspace.join("written.txt").exists(),
            "Write 不得写到磁盘"
        );

        // Read 能读回同一份内容（工具之间共享同一视图）
        let read = crate::tools::execute(
            "Read",
            &serde_json::json!({ "file_path": format!("{workspace}/written.txt") }),
            &context,
        );
        assert!(
            format!("{read:?}").contains("hello-from-view"),
            "Read 必须从视图读到刚写的内容：{read:?}"
        );

        // Bash 里同样能看到（私有挂载命名空间把视图 bind 到真实工作区路径）
        let bash = crate::tools::execute(
            "Bash",
            &serde_json::json!({
                "command": format!("cat '{workspace}/written.txt' && cat '{workspace}/node_modules/dep.js'"),
            }),
            &context,
        );
        let bash_text = format!("{bash:?}");
        assert!(
            bash_text.contains("hello-from-view"),
            "Bash 必须看到视图里的新文件：{bash_text}"
        );
        assert!(
            bash_text.contains("dep"),
            "Bash 必须能读到磁盘上的 node_modules：{bash_text}"
        );

        // 磁盘全程未被写入
        assert!(
            !sandbox.workspace.join("written.txt").exists(),
            "整轮工具调用不得在磁盘上留下文件"
        );
    });
}

/// 工作区外的读取回退到真实磁盘，写侧仍拦
/// （`docs/core/conversation-work-view.md` 第 5 节「路径范围读写不对称」）。
///
/// 视图只把工作区那一个路径 bind 成叠加结果，工作区外的路径在代理命名空间里仍是真实
/// 磁盘：读它必须给出磁盘内容而不是「路径不在工作区内」的报错；写它则仍然会被拦下，
/// 否则改动会落在叠加层之外、磁盘上悄悄出现文件。
#[test]
fn work_view_read_outside_workspace_reads_real_disk() {
    in_namespace("work-view-read-outside", |sandbox| {
        let workspace = sandbox.workspace.to_string_lossy().to_string();
        let session = "sess-read-outside";
        let mut view = crate::work_view::WorkView::register(&workspace, session).expect("登记");
        view.ensure_mounted().expect("挂载");
        let handle = crate::work_view::WorkViewHandle::of(session).expect("句柄");

        let context = crate::tools::ToolContext {
            session_id: session.to_string(),
            cwd: workspace.clone(),
            tool_use_id: None,
            on_progress: None,
            cancel: None,
            pause: None,
            user_choice: None,
            background: None,
            subagent: None,
            transfer: None,
            remote_bash: None,
            work_view: crate::tools::WorkViewState::View(handle),
        };

        // 工作区之外（沙箱根目录，不是 workspace）放一份真实磁盘文件
        let outside = sandbox.root.join("outside.txt");
        std::fs::write(&outside, "real-disk\n").expect("写工作区外的文件");
        let outside_path = outside.to_string_lossy().to_string();

        let read = crate::tools::execute(
            "Read",
            &serde_json::json!({ "file_path": outside_path }),
            &context,
        );
        let read_text = format!("{read:?}");
        assert!(
            read_text.contains("real-disk"),
            "工作区外的读取必须回退到真实磁盘内容：{read_text}"
        );

        // 写侧仍是围栏：越界写入报错，磁盘上的文件一个字节都不变
        let write = crate::tools::execute(
            "Write",
            &serde_json::json!({ "file_path": outside_path, "content": "escaped\n" }),
            &context,
        );
        assert!(
            matches!(write, crate::tools::ToolOutcome::Error(_)),
            "工作区外的写入必须报错：{write:?}"
        );
        assert_eq!(
            std::fs::read_to_string(&outside).unwrap(),
            "real-disk\n",
            "越界写入不得落到真实磁盘"
        );
    });
}

/// Bash **写文件**必须落在视图上层：`gcc -o main` 这类编译产物正是这条路径。
///
/// 上面那条用例只验证 Bash 能**读到**视图内容（读走 lowerdir 也能读到）；写才区分
/// 「视图」与「真实磁盘」——`pre_exec` 的 bind 没生效时写入直接落到工作区，磁盘上
/// 出现产物而 `upper` 始终为空。
#[test]
fn work_view_bash_writes_stay_in_the_upper_layer() {
    in_namespace("work-view-bash-writes", |sandbox| {
        let workspace = sandbox.workspace.to_string_lossy().to_string();
        let session = "sess-bash-writes";
        let mut view = crate::work_view::WorkView::register(&workspace, session).expect("登记");
        view.ensure_mounted().expect("挂载");
        let handle = crate::work_view::WorkViewHandle::of(session).expect("句柄");

        let context = crate::tools::ToolContext {
            session_id: session.to_string(),
            cwd: workspace.clone(),
            tool_use_id: None,
            on_progress: None,
            cancel: None,
            pause: None,
            user_choice: None,
            background: None,
            subagent: None,
            transfer: None,
            remote_bash: None,
            work_view: crate::tools::WorkViewState::View(handle),
        };

        let bash = crate::tools::execute(
            "Bash",
            &serde_json::json!({
                "command": "echo built > built-by-bash.txt; cat built-by-bash.txt", "description": "test command",
            }),
            &context,
        );
        let text = format!("{bash:?}");
        assert!(text.contains("built"), "Bash 必须读回自己写的文件：{text}");

        // 关键断言：产物在视图上层，磁盘上没有
        // `upper` 与 `mount` 同级，都在视图根目录下
        let upper = view
            .mount_point()
            .expect("挂载点")
            .parent()
            .expect("视图根目录")
            .join("upper")
            .join("built-by-bash.txt");
        assert!(
            upper.exists(),
            "Bash 写入必须落在视图上层：{} 不存在（磁盘上是否存在={}）",
            upper.display(),
            sandbox.workspace.join("built-by-bash.txt").exists()
        );
        assert!(
            !sandbox.workspace.join("built-by-bash.txt").exists(),
            "Bash 写入不得落到真实磁盘"
        );
    });
}

// ==================== 并发建立 / 注销 ====================
//
// 用例对应 `specs/defects/work-view-concurrent-first-use-double-mounts.md`。

/// 视图挂载点在 `/proc/self/mountinfo` 里出现几次。
///
/// 叠加挂载会在同一个挂载点留下多条记录，而 `mount()` 返回 0 时从返回值看不出来——这正是
/// 本组用例要盯的事实。
fn mount_entries(mount: &std::path::Path) -> usize {
    let text = mount.to_string_lossy();
    std::fs::read_to_string("/proc/self/mountinfo")
        .unwrap_or_default()
        .lines()
        .filter(|line| line.split_whitespace().nth(4) == Some(text.as_ref()))
        .count()
}

/// 首次取句柄：登记；已被别的线程登记过就取回已有记录。与 `Core::ensure_work_view` 同构。
fn open_view(workspace: &str, session: &str) -> Result<crate::work_view::WorkView, String> {
    match crate::work_view::WorkView::register(workspace, session) {
        Ok(view) => Ok(view),
        Err(reason) if reason.contains("已有工作视图") => {
            crate::work_view::WorkView::reopen(workspace, session)
        }
        Err(reason) => Err(reason),
    }
}

/// 同一会话的并发首次工具调用只能挂一层（RT-1）。
///
/// 并行工具批里 `Read` / `Grep` / `Glob` 各占一个线程，都会走到 `ensure_work_view`。
/// 建立过程没有互斥时每个线程都看到「尚未挂载」，于是同一份 `upper` 被叠加挂两次——
/// `mount(2)` 不报错，登记表也只记一层，后续 `release` 只卸得掉一层。
#[test]
fn work_view_concurrent_first_use_mounts_once() {
    in_namespace("work-view-concurrent-first-use", |sandbox| {
        let workspace = sandbox.workspace.to_string_lossy().to_string();
        let session = "sess-concurrent-first-use";
        let root = crate::work_view::WorkView::root_of(&workspace, session).expect("根");
        let mount = root.join("mount");

        // 两个线程同时开始：`Barrier` 保证它们都还没进 `ensure_mounted` 就被一起放行，
        // 否则「先到的挂完、后到的看到 mounted」这条正常路径会让用例假绿。
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let mut handles = Vec::new();
        for _ in 0..2 {
            let workspace = workspace.clone();
            let session = session.to_string();
            let barrier = std::sync::Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                let mut view = open_view(&workspace, &session)?;
                view.ensure_mounted()?;
                crate::work_view::WorkViewHandle::of(&session)
                    .map(|_| ())
                    .ok_or_else(|| "并发建立后取不到视图句柄".to_string())
            }));
        }
        for handle in handles {
            let result = handle.join().expect("线程不得 panic");
            assert!(result.is_ok(), "并发首次建立必须都成功：{result:?}");
        }

        assert_eq!(
            mount_entries(&mount),
            1,
            "同一视图只能挂一层：{} 在 mountinfo 里出现 {} 次",
            mount.display(),
            mount_entries(&mount)
        );
    });
}

/// 并发挂载之后注销与回收都要干净（RT-2）。
///
/// 叠加挂两层时 `release` 只卸一层，登记表却已清空；`remove` 因此跳过 `umount`，
/// 直接删一个仍有挂载的目录 → `EBUSY`，视图目录与挂载双双残留。
#[test]
fn work_view_release_and_remove_after_concurrent_first_use() {
    in_namespace("work-view-concurrent-release", |sandbox| {
        let workspace = sandbox.workspace.to_string_lossy().to_string();
        let session = "sess-concurrent-release";
        let root = crate::work_view::WorkView::root_of(&workspace, session).expect("根");
        let mount = root.join("mount");

        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let mut handles = Vec::new();
        for _ in 0..2 {
            let workspace = workspace.clone();
            let session = session.to_string();
            let barrier = std::sync::Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                let mut view = open_view(&workspace, &session)?;
                view.ensure_mounted()
            }));
        }
        for handle in handles {
            let result = handle.join().expect("线程不得 panic");
            assert!(result.is_ok(), "并发首次建立必须都成功：{result:?}");
        }

        crate::work_view::release(&workspace, session);
        assert_eq!(
            mount_entries(&mount),
            0,
            "注销后不得残留挂载：{} 仍在 mountinfo 里",
            mount.display()
        );

        crate::work_view::remove(&workspace, session).expect("回收视图");
        assert!(!root.exists(), "回收必须删掉整个视图目录");
    });
}

/// 已注销的视图不得再挂载（RT-3）。
///
/// 对话在首次工具调用之前就关闭时，`release` 先注销登记项。之后若还有一次工具调用迟到
/// （注销与建立竞争），`ensure_mounted` 必须报错——否则会挂出一个登记表里没有、谁也回收
/// 不到的视图。
#[test]
fn work_view_mount_after_release_is_refused() {
    in_namespace("work-view-mount-after-release", |sandbox| {
        let workspace = sandbox.workspace.to_string_lossy().to_string();
        let session = "sess-mount-after-release";
        let root = crate::work_view::WorkView::root_of(&workspace, session).expect("根");
        let mount = root.join("mount");

        let view = crate::work_view::WorkView::register(&workspace, session).expect("登记");
        crate::work_view::release(&workspace, session);

        let mut late = view;
        assert!(late.ensure_mounted().is_err(), "已注销的视图不得再挂载");
        assert_eq!(
            mount_entries(&mount),
            0,
            "报错路径不得留下挂载：{} 在 mountinfo 里出现 {} 次",
            mount.display(),
            mount_entries(&mount)
        );
    });
}

// ==================== 列视图目录（specs/046）====================

/// 列出的条目名（按名字排序，方便断言）。
fn entry_names(entries: &[serde_json::Value]) -> Vec<String> {
    let mut names: Vec<String> = entries
        .iter()
        .filter_map(|entry| entry.get("name").and_then(|name| name.as_str()))
        .map(str::to_string)
        .collect();
    names.sort();
    names
}

/// 视图目录列出的是叠加结果：对话内新建的文件在，磁盘上的同目录没有它（specs/046 FR-002）。
#[test]
fn work_view_lists_overlay_directory() {
    in_namespace("work-view-lists", |sandbox| {
        let workspace = sandbox.workspace.to_string_lossy().to_string();
        let session = "sess-lists";
        let mut view = crate::work_view::WorkView::register(&workspace, session).expect("登记");
        view.ensure_mounted().expect("挂载");

        // 对话内新建（只落 upper，磁盘上没有）
        let in_view = view.mount_point().expect("挂载点").join("only-in-view.txt");
        std::fs::write(&in_view, "view\n").expect("写视图");

        let entries = crate::work_view::list_view_dir(session, "").expect("列视图根");
        let names = entry_names(&entries);
        assert!(
            names.contains(&"only-in-view.txt".to_string()),
            "对话内新建的文件必须列出：{names:?}"
        );
        assert!(
            names.contains(&"existing.txt".to_string()),
            "磁盘基线里的文件也必须列出：{names:?}"
        );
        assert!(
            !sandbox.workspace.join("only-in-view.txt").exists(),
            "该文件不得出现在真实磁盘上"
        );

        // 条目形态与本地 / SFTP 的 DirectoryEntry 一致
        let entry = entries
            .iter()
            .find(|entry| {
                entry.get("name").and_then(|name| name.as_str()) == Some("only-in-view.txt")
            })
            .expect("条目");
        assert_eq!(
            entry.get("kind").and_then(|kind| kind.as_str()),
            Some("file")
        );
        assert!(
            entry
                .get("mtimeMs")
                .map(|value| !value.is_null())
                .unwrap_or(false),
            "mtimeMs 必须给出（取不到时才用 null）：{entry:?}"
        );
    });
}

/// 子目录列举与越界拒绝（specs/046 FR-002 / 边界表）。
#[test]
fn work_view_lists_subdirectory_and_rejects_escape() {
    in_namespace("work-view-lists-sub", |sandbox| {
        let workspace = sandbox.workspace.to_string_lossy().to_string();
        let session = "sess-lists-sub";
        let mut view = crate::work_view::WorkView::register(&workspace, session).expect("登记");
        view.ensure_mounted().expect("挂载");

        // node_modules 来自 lowerdir：子目录列举必须能进去
        let entries = crate::work_view::list_view_dir(session, "node_modules").expect("列子目录");
        assert_eq!(entry_names(&entries), vec!["dep.js".to_string()]);

        for bad in ["..", "../etc", "/etc", "a/../../b"] {
            assert!(
                crate::work_view::list_view_dir(session, bad).is_err(),
                "越界路径 {bad} 必须被拒绝"
            );
        }
    });
}

/// 视图文件 IO（specs/056 FR-002 / FR-003）：跨工作区传输的视图端经这一组入口搬运字节。
///
/// 覆盖四件事：定向写在视图里生效且磁盘不变、分块读的 `eof` 边界、暂存改名覆盖语义、
/// 越界路径被拒。
#[test]
fn work_view_file_io_writes_reads_and_renames_in_the_view() {
    in_namespace("work-view-file-io", |sandbox| {
        let workspace = sandbox.workspace.to_string_lossy().to_string();
        let session = "sess-file-io";
        let mut view = crate::work_view::WorkView::register(&workspace, session).expect("登记");
        view.ensure_mounted().expect("挂载");

        // 建目录 + 定向写：第一块 offset 0 覆盖、后续块接着写（执行器的写流就是这样推进的）
        crate::work_view::view_mkdir_all(session, "incoming").expect("建目录");
        let first = crate::work_view::view_write_chunk(session, "incoming/a.txt", 0, b"hello ")
            .expect("写第一块");
        assert_eq!(first, 6);
        let second = crate::work_view::view_write_chunk(session, "incoming/a.txt", 6, b"view")
            .expect("写第二块");
        assert_eq!(second, 10, "offset 写必须接着上一块而不是从 0 重来");

        // 分块读：请求超过剩余长度时 eof 为 true，且内容逐字节一致
        let (chunk, eof) =
            crate::work_view::view_read_chunk(session, "incoming/a.txt", 0, 4).expect("读块");
        assert_eq!(chunk.as_slice(), b"hell");
        assert!(!eof, "还有剩余时必须 eof = false");
        let (tail, tail_eof) =
            crate::work_view::view_read_chunk(session, "incoming/a.txt", 4, 64).expect("读尾部");
        assert_eq!(tail.as_slice(), b"o view");
        assert!(tail_eof, "读到末尾必须 eof = true");

        // 暂存改名：目标已存在时按覆盖语义（执行器收尾那一步）
        crate::work_view::view_write_chunk(
            session,
            "incoming/a.txt.tuxedo-transfer-tmp",
            0,
            b"new",
        )
        .expect("写暂存件");
        crate::work_view::view_rename(
            session,
            "incoming/a.txt.tuxedo-transfer-tmp",
            "incoming/a.txt",
        )
        .expect("覆盖改名");
        let (renamed, _) = crate::work_view::view_read_chunk(session, "incoming/a.txt", 0, 64)
            .expect("读改名后的");
        assert_eq!(renamed.as_slice(), b"new", "改名必须覆盖目标内容");
        // 暂存件已不在，且清理用的 unlink 对不存在的路径也算成功
        assert!(
            crate::work_view::view_read_chunk(session, "incoming/a.txt.tuxedo-transfer-tmp", 0, 8)
                .is_err(),
            "暂存件必须已被改名消费"
        );
        crate::work_view::view_unlink(session, "incoming/never-existed.txt")
            .expect("删不存在算成功");

        // stat 与磁盘隔离：视图里新建的文件不在磁盘上
        let facts = crate::work_view::view_stat(session, "incoming/a.txt").expect("stat");
        assert!(facts.exists && facts.is_file, "{facts:?}");
        assert_eq!(facts.size, 3);
        assert!(
            !sandbox.workspace.join("incoming/a.txt").exists(),
            "改动不得落到真实磁盘"
        );

        // 越界路径全部拒绝
        for bad in ["..", "../etc/passwd", "/etc/passwd", "a/../../b"] {
            assert!(
                crate::work_view::view_stat(session, bad).is_err(),
                "越界路径 {bad} 必须被拒绝"
            );
        }
    });
}

/// 视图未建立（会话还没调用过工具）时列目录报错，不偷偷退回磁盘（specs/046 FR-004）。
#[test]
fn work_view_lists_nothing_when_view_not_mounted() {
    in_namespace("work-view-lists-unmounted", |sandbox| {
        let workspace = sandbox.workspace.to_string_lossy().to_string();
        let session = "sess-lists-unmounted";
        crate::work_view::WorkView::register(&workspace, session).expect("登记");

        let result = crate::work_view::list_view_dir(session, "");
        assert!(result.is_err(), "未挂载时不得返回磁盘内容：{result:?}");

        // 未登记过的会话同样报错
        assert!(crate::work_view::list_view_dir("sess-never-registered", "").is_err());
    });
}

/// 取文件两侧原文：`after` 来自视图、`before` 来自视图里的 HEAD（specs/047 FR-004）。
#[test]
fn work_view_file_diff_reads_both_sides_from_the_view() {
    in_namespace("work-view-file-diff", |sandbox| {
        init_git(&sandbox);
        let workspace = sandbox.workspace.to_string_lossy().to_string();
        let session = "sess-file-diff";
        let mut view = crate::work_view::WorkView::register(&workspace, session).expect("登记");
        view.ensure_mounted().expect("挂载");
        let mount = view.mount_point().expect("挂载点");

        // 对话内改磁盘已有的文件：before 是 HEAD 版本、after 是视图内容
        std::fs::write(mount.join("f.txt"), "a\nB\n").expect("写视图");
        match crate::work_view::file_diff(session, "f.txt").expect("取两侧") {
            crate::work_view::FileDiffOutcome::Git { before, after } => {
                assert_eq!(before.as_deref(), Some("a\nb\n"), "before 必须是 HEAD 版本");
                assert_eq!(after, "a\nB\n", "after 必须是视图内容");
            }
            other => panic!("git 工作区必须走 Git 分支：{other:?}"),
        }
        // 对话内新建：before 为 None（新增），内容来自视图
        std::fs::write(mount.join("new.txt"), "brand new\n").expect("写视图");
        match crate::work_view::file_diff(session, "new.txt").expect("取两侧") {
            crate::work_view::FileDiffOutcome::Git { before, after } => {
                assert_eq!(before, None, "新增文件没有 HEAD 版本");
                assert_eq!(after, "brand new\n");
            }
            other => panic!("git 工作区必须走 Git 分支：{other:?}"),
        }

        // 越界 / 根目录 / 不存在的文件都报错（与目录列举同一份校验）
        assert!(crate::work_view::file_diff(session, "../etc/passwd").is_err());
        assert!(crate::work_view::file_diff(session, "/etc/passwd").is_err());
        assert!(crate::work_view::file_diff(session, "").is_err());
        assert!(crate::work_view::file_diff(session, "nope.txt").is_err());
        // 未挂载的会话
        assert!(crate::work_view::file_diff("sess-never", "a.txt").is_err());
    });
}

// ==================== 视图里的变更清单（specs/047）====================

// ==================== 父子共用同一份视图（specs/058）====================

/// `isolated` 的本地子代理与发起对话共用一份视图（specs/058 FR-002 / AC-5 ~ AC-8）。
///
/// 这条用例走**真实接线**：子代理会话的归属是继承来的 `isolated`，`ensure_work_view`
/// 沿 `parentSessionId` 解析出父对话后，登记 / 挂载 / 取句柄都按父对话做。三个断言分别
/// 对应「只有一份视图」（视图层没有子代理自己的登记）、「共用同一份」（句柄根就是父对话的
/// 视图根）与「写入互见」（子写父读、磁盘不变）。
#[test]
fn work_view_child_writes_are_visible_to_parent() {
    in_namespace("work-view-parent-child", |sandbox| {
        let workspace = sandbox.workspace.to_string_lossy().to_string();
        let owner = "sess-parent";
        let child = "sub_child";
        crate::history::create_conversation(
            owner,
            &workspace,
            serde_json::json!({ "sessionId": owner, "storage": "isolated" }),
        )
        .expect("父对话档案");
        crate::history::create_sub_agent_metadata(
            child,
            &workspace,
            "子任务",
            owner,
            "Master",
            None,
            None,
            crate::engine::WorkViewStorage::Isolated,
        )
        .expect("子代理档案");
        for id in [owner, child] {
            crate::config::set_session_workspace(id, Some(workspace.clone()));
        }

        // 视图层只登记了所有者：子代理 id 在这里取不到任何东西——共用必须由
        // `Core::work_view_owner` 解析，而不是视图层猜。
        // 空 Core 足够：`ensure_work_view` 只读会话状态与视图登记表，不发总线事件
        let sink = crate::test_support::Capture::new();
        let core = crate::engine::Core::new(Arc::new(Mutex::new(crate::bus::CoreBus::<
            crate::bus::FrameWriter,
        >::new(sink.writer()))));
        let handle = match core.ensure_work_view(child) {
            crate::tools::WorkViewState::View(handle) => handle,
            crate::tools::WorkViewState::Workspace => {
                panic!("子代理是 isolated 归属，不能按真实磁盘执行")
            }
            crate::tools::WorkViewState::ViewUnavailable(reason) => {
                panic!("子代理必须拿到父对话那份视图：{reason}")
            }
        };
        let expected_root = crate::work_view::WorkView::root_of(&workspace, owner).expect("视图根");
        assert_eq!(handle.root(), expected_root, "子代理拿到的是父对话的视图根");
        assert_eq!(handle.session_id(), owner, "句柄记的是视图所有者");
        assert!(
            crate::work_view::WorkViewHandle::of(child).is_none(),
            "视图层不该有子代理自己的登记（没有第二份上层）"
        );

        // 子在视图里写，父立刻读到；父改已有文件，子读到新内容
        let mount = expected_root.join("mount");
        std::fs::write(mount.join("made-by-child.txt"), "child\n").expect("子写");
        assert_eq!(
            std::fs::read_to_string(mount.join("made-by-child.txt")).unwrap(),
            "child\n",
            "父对话必须看到子代理写下的文件"
        );
        assert!(
            !sandbox.workspace.join("made-by-child.txt").exists(),
            "子代理的写入不得落在真实磁盘上"
        );
        std::fs::write(mount.join("existing.txt"), "parent-changed\n").expect("父改");
        assert_eq!(
            std::fs::read_to_string(mount.join("existing.txt")).unwrap(),
            "parent-changed\n"
        );
        assert_eq!(
            std::fs::read_to_string(sandbox.workspace.join("existing.txt")).unwrap(),
            "from-workspace\n",
            "磁盘基线全程不变"
        );

        // 所有者删除才回收上层（子代理写过的内容随之一起消失）
        crate::work_view::remove(&workspace, owner).expect("回收");
        assert!(!expected_root.exists(), "所有者删除时整份视图回收");
    });
}

/// 在沙箱工作区建一个 git 仓并提交一次基线（`f.txt` / `doc.md`）。
fn init_git(sandbox: &Sandbox) {
    let run = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .args(args)
            .current_dir(&sandbox.workspace)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@example.com")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@example.com")
            .output()
            .expect("run git");
        assert!(
            output.status.success(),
            "git {args:?} 失败：{}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    // 基线文件：`f.txt` 用于「改磁盘已有文件」，`doc.md` 用于 pathspec 分流
    sandbox.write_file("f.txt", "a\nb\n");
    sandbox.write_file("doc.md", "m\n");
    run(&["init", "-q", "."]);
    run(&["add", "."]);
    run(&["commit", "-qm", "baseline"]);
}

/// 清单里的路径（排序后，方便断言）。
fn change_paths(entries: &[crate::work_view::ChangeEntry]) -> Vec<String> {
    let mut paths: Vec<String> = entries.iter().map(|entry| entry.path.clone()).collect();
    paths.sort();
    paths
}

/// 视图里的改动进清单：改磁盘已有文件、新建文件、以及**只在 Bash 里**写到的工作区路径。
///
/// 第三条是本规格的核心：判据是「视图内容 vs HEAD」，不是工具旁路的记录。
#[test]
fn work_view_changes_lists_view_only_edits() {
    in_namespace("work-view-changes", |sandbox| {
        init_git(&sandbox);
        let workspace = sandbox.workspace.to_string_lossy().to_string();
        let session = "sess-changes";
        let mut view = crate::work_view::WorkView::register(&workspace, session).expect("登记");
        view.ensure_mounted().expect("挂载");
        let mount = view.mount_point().expect("挂载点");

        // 视图内改磁盘已有文件（行数 1/1）
        std::fs::write(mount.join("f.txt"), "a\nB\n").expect("写视图");
        // 视图内新建（未跟踪 → 全文新增）
        std::fs::write(mount.join("created.txt"), "one\ntwo\n").expect("写视图");

        let entries = match crate::work_view::changes(session, "all").expect("取清单") {
            crate::work_view::ChangesOutcome::Ready(entries) => entries,
            other => panic!("git 工作区必须给出清单：{other:?}"),
        };
        assert_eq!(change_paths(&entries), vec!["created.txt", "f.txt"]);
        let modified = entries.iter().find(|e| e.path == "f.txt").expect("f.txt");
        assert_eq!(
            (modified.plus, modified.minus),
            (Some(1), Some(1)),
            "行数按 HEAD 对比"
        );
        assert_eq!(
            modified.status,
            crate::work_view::ChangeStatus::Modified,
            "改磁盘已有文件的状态是 M（specs/055 FR-002）"
        );
        assert_eq!(modified.old_path, None);
        let created = entries
            .iter()
            .find(|e| e.path == "created.txt")
            .expect("created");
        assert_eq!(
            (created.plus, created.minus),
            (Some(2), Some(0)),
            "未跟踪按全文新增计行"
        );
        assert_eq!(
            created.status,
            crate::work_view::ChangeStatus::Added,
            "视图内新建的状态是 A"
        );

        // 磁盘侧看到的是另一份事实：磁盘没改动
        assert_eq!(
            std::fs::read_to_string(sandbox.workspace.join("f.txt")).unwrap(),
            "a\nb\n"
        );
        assert!(!sandbox.workspace.join("created.txt").exists());
    });
}

/// 视图里的二进制改动（git `--numstat` 输出 `-`）同样进清单，行数为 `None`（界面留空）。
#[test]
fn work_view_changes_include_binary_without_counts() {
    in_namespace("work-view-changes-binary", |sandbox| {
        let run = |args: &[&str]| {
            let output = std::process::Command::new("git")
                .args(args)
                .current_dir(&sandbox.workspace)
                .env("GIT_AUTHOR_NAME", "t")
                .env("GIT_AUTHOR_EMAIL", "t@example.com")
                .env("GIT_COMMITTER_NAME", "t")
                .env("GIT_COMMITTER_EMAIL", "t@example.com")
                .output()
                .expect("run git");
            assert!(
                output.status.success(),
                "git {args:?} 失败：{}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        let png = |tag: u8| -> Vec<u8> {
            vec![
                0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, tag,
            ]
        };
        std::fs::write(sandbox.workspace.join("logo.png"), png(1)).expect("写基线二进制");
        run(&["init", "-q", "."]);
        run(&["add", "."]);
        run(&["commit", "-qm", "baseline"]);

        let workspace = sandbox.workspace.to_string_lossy().to_string();
        let session = "sess-changes-binary";
        let mut view = crate::work_view::WorkView::register(&workspace, session).expect("登记");
        view.ensure_mounted().expect("挂载");
        let mount = view.mount_point().expect("挂载点");
        std::fs::write(mount.join("logo.png"), png(2)).expect("视图里改二进制");
        std::fs::write(mount.join("untracked.png"), png(3)).expect("视图里新建二进制");

        let entries = match crate::work_view::changes(session, "all").expect("取清单") {
            crate::work_view::ChangesOutcome::Ready(entries) => entries,
            other => panic!("git 工作区必须给出清单：{other:?}"),
        };
        assert_eq!(change_paths(&entries), vec!["logo.png", "untracked.png"]);
        let logo = entries
            .iter()
            .find(|entry| entry.path == "logo.png")
            .expect("logo.png");
        assert_eq!(logo.status, crate::work_view::ChangeStatus::Modified);
        assert_eq!(
            (logo.plus, logo.minus),
            (None, None),
            "二进制没有行数事实（界面留空）"
        );
        let untracked = entries
            .iter()
            .find(|entry| entry.path == "untracked.png")
            .expect("untracked.png");
        assert_eq!(untracked.status, crate::work_view::ChangeStatus::Added);
        assert_eq!(
            (untracked.plus, untracked.minus),
            (None, None),
            "未跟踪二进制同样没有行数事实（界面留空）"
        );
    });
}

/// `scope: 'doc'` 只出 Markdown，`all` 覆盖全部类型（两者只差 pathspec）。
#[test]
fn work_view_changes_scopes_to_markdown() {
    in_namespace("work-view-changes-scope", |sandbox| {
        init_git(&sandbox);
        let workspace = sandbox.workspace.to_string_lossy().to_string();
        let session = "sess-changes-scope";
        let mut view = crate::work_view::WorkView::register(&workspace, session).expect("登记");
        view.ensure_mounted().expect("挂载");
        let mount = view.mount_point().expect("挂载点");

        std::fs::write(mount.join("f.txt"), "a\nB\n").expect("写视图");
        std::fs::write(mount.join("doc.md"), "m\nmore\n").expect("写视图");
        std::fs::write(mount.join("new.md"), "n\n").expect("写视图");

        let doc = match crate::work_view::changes(session, "doc").expect("取 doc 清单") {
            crate::work_view::ChangesOutcome::Ready(entries) => change_paths(&entries),
            other => panic!("git 工作区必须给出清单：{other:?}"),
        };
        assert_eq!(doc, vec!["doc.md", "new.md"], "doc 范围不含 .txt");

        let all = match crate::work_view::changes(session, "all").expect("取 all 清单") {
            crate::work_view::ChangesOutcome::Ready(entries) => change_paths(&entries),
            other => panic!("git 工作区必须给出清单：{other:?}"),
        };
        assert_eq!(all, vec!["doc.md", "f.txt", "new.md"]);
    });
}

/// 取数不写视图（FR-005）：跑完 git 之后 `upper/` 仍只有用户自己写过的文件。
///
/// 这条是临时索引的验收：`--no-optional-locks` 单独并不够——索引 stat 信息陈旧时
/// git 会重写 `.git/index`，`upper/.git` 就出现在对话私有层里。
#[test]
fn work_view_changes_do_not_write_into_the_view() {
    in_namespace("work-view-changes-readonly", |sandbox| {
        init_git(&sandbox);
        let workspace = sandbox.workspace.to_string_lossy().to_string();
        let session = "sess-changes-readonly";
        let mut view = crate::work_view::WorkView::register(&workspace, session).expect("登记");
        view.ensure_mounted().expect("挂载");
        let mount = view.mount_point().expect("挂载点");
        let upper = mount.parent().expect("视图根").join("upper");

        // 让磁盘文件的 stat 信息陈旧：git 因此会想刷新索引（真正触发写回的条件）
        std::thread::sleep(std::time::Duration::from_millis(1100));
        let touched = sandbox.workspace.join("f.txt");
        let text = std::fs::read_to_string(&touched).unwrap();
        std::fs::write(&touched, &text).unwrap();

        // 只在视图里改一个文件：upper 里因此只该有它
        std::fs::write(mount.join("f.txt"), "a\nB\n").expect("写视图");

        let _ = crate::work_view::changes(session, "all").expect("取清单");
        let _ = crate::work_view::file_diff(session, "f.txt").expect("取两侧");

        let names: Vec<String> = std::fs::read_dir(&upper)
            .expect("读 upper")
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().to_string())
            .collect();
        assert_eq!(names, vec!["f.txt"], "取数不得在视图里留条目：{names:?}");
    });
}

/// 非 git 工作区：变更清单与两侧原文都回「不是 git 仓库」这个事实，不猜。
#[test]
fn work_view_changes_reports_non_git_workspace() {
    in_namespace("work-view-changes-non-git", |sandbox| {
        let workspace = sandbox.workspace.to_string_lossy().to_string();
        let session = "sess-changes-non-git";
        let mut view = crate::work_view::WorkView::register(&workspace, session).expect("登记");
        view.ensure_mounted().expect("挂载");

        assert_eq!(
            crate::work_view::changes(session, "all").expect("取清单"),
            crate::work_view::ChangesOutcome::NotAGitWorkspace
        );
        match crate::work_view::file_diff(session, "existing.txt").expect("取两侧") {
            crate::work_view::FileDiffOutcome::NotAGitWorkspace { after } => {
                assert_eq!(after, "from-workspace\n")
            }
            other => panic!("非 git 工作区必须回 NotAGitWorkspace：{other:?}"),
        }
    });
}

/// 工作区是仓库**子目录**时，清单路径仍是「工作区相对」，不带仓库前缀。
///
/// 这条锁的是 `--relative`：bind 之后 git 从工作区向上找到的是仓库根的 `.git`，
/// 不加它时 `diff` 输出 `pkg/f.txt` 而 `ls-files --others` 输出 `f.txt`——两种口径
/// 混在一份清单里，渲染层会把文件挂到不存在的目录下。
#[test]
fn work_view_changes_use_workspace_relative_paths_in_a_subdirectory() {
    in_namespace("work-view-changes-subdir", |sandbox| {
        let root = sandbox.workspace.to_string_lossy().to_string();
        let pkg = sandbox.workspace.join("pkg");
        std::fs::create_dir_all(&pkg).expect("建子目录");
        std::fs::write(pkg.join("f.txt"), "a\nb\n").expect("写基线");
        std::fs::write(sandbox.workspace.join("root.txt"), "r\n").expect("写基线");
        let run = |args: &[&str]| {
            let output = std::process::Command::new("git")
                .args(args)
                .current_dir(&sandbox.workspace)
                .env("GIT_AUTHOR_NAME", "t")
                .env("GIT_AUTHOR_EMAIL", "t@example.com")
                .env("GIT_COMMITTER_NAME", "t")
                .env("GIT_COMMITTER_EMAIL", "t@example.com")
                .output()
                .expect("run git");
            assert!(
                output.status.success(),
                "git {args:?} 失败：{}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        run(&["init", "-q", "."]);
        run(&["add", "."]);
        run(&["commit", "-qm", "baseline"]);

        // 工作区是子目录 pkg
        let workspace = pkg.to_string_lossy().to_string();
        let session = "sess-changes-subdir";
        let mut view = crate::work_view::WorkView::register(&workspace, session).expect("登记");
        view.ensure_mounted().expect("挂载");
        let mount = view.mount_point().expect("挂载点");

        std::fs::write(mount.join("f.txt"), "a\nB\n").expect("写视图");
        std::fs::write(mount.join("new.txt"), "n\n").expect("写视图");
        // 仓库根上的改动不属于这个工作区（工作区之外）
        std::fs::write(sandbox.workspace.join("root.txt"), "changed\n").expect("写仓库根");

        let entries = match crate::work_view::changes(session, "all").expect("取清单") {
            crate::work_view::ChangesOutcome::Ready(entries) => entries,
            other => panic!("git 工作区必须给出清单：{other:?}"),
        };
        assert_eq!(
            change_paths(&entries),
            vec!["f.txt", "new.txt"],
            "清单路径必须是工作区相对，且不含工作区外的改动"
        );
        let _ = root;
    });
}

/// 对话内自己 `commit` 之后，清单相对**视图 HEAD** 归零（磁盘 HEAD 不变）。
///
/// 这条锁的是「HEAD 以视图为准」：索引若照磁盘那份用，已进视图 HEAD 的文件会被当成
/// 未跟踪文件列出来（一次 commit 即可复现）。实现因此在有 HEAD 时用
/// `read-tree HEAD` 从视图 HEAD 重建临时索引。
#[test]
fn work_view_changes_follow_the_view_head_after_an_in_view_commit() {
    in_namespace("work-view-changes-in-view-commit", |sandbox| {
        init_git(&sandbox);
        let workspace = sandbox.workspace.to_string_lossy().to_string();
        let session = "sess-changes-in-view-commit";
        let mut view = crate::work_view::WorkView::register(&workspace, session).expect("登记");
        view.ensure_mounted().expect("挂载");
        let mount = view.mount_point().expect("挂载点");

        std::fs::write(mount.join("committed.txt"), "committed in view\n").expect("写视图");
        let run_in_view = |args: &[&str]| {
            let output = std::process::Command::new("git")
                .args(args)
                .current_dir(&mount)
                .env("GIT_AUTHOR_NAME", "t")
                .env("GIT_AUTHOR_EMAIL", "t@example.com")
                .env("GIT_COMMITTER_NAME", "t")
                .env("GIT_COMMITTER_EMAIL", "t@example.com")
                .output()
                .expect("run git");
            assert!(
                output.status.success(),
                "git {args:?} 失败：{}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        run_in_view(&["add", "committed.txt"]);
        run_in_view(&["commit", "-qm", "commit inside view"]);

        // 提交后再改一个磁盘已有的文件：清单里只该有它
        std::fs::write(mount.join("f.txt"), "a\nB\n").expect("写视图");

        let entries = match crate::work_view::changes(session, "all").expect("取清单") {
            crate::work_view::ChangesOutcome::Ready(entries) => entries,
            other => panic!("git 工作区必须给出清单：{other:?}"),
        };
        assert_eq!(
            change_paths(&entries),
            vec!["f.txt"],
            "已进视图 HEAD 的文件不得出现在清单里"
        );

        // 磁盘 HEAD 没变：提交只落在视图里
        let disk_log = std::process::Command::new("git")
            .args(["log", "--oneline"])
            .current_dir(&sandbox.workspace)
            .output()
            .expect("run git log");
        let log = String::from_utf8_lossy(&disk_log.stdout).to_string();
        assert_eq!(
            log.lines().count(),
            1,
            "磁盘 HEAD 不得被视图里的提交改变：{log}"
        );
    });
}

/// 未挂载的视图回错误（不偷偷读磁盘）。
#[test]
fn work_view_changes_require_a_mounted_view() {
    let sandbox = Sandbox::new("work-view-changes-unmounted");
    assert!(crate::work_view::changes("sess-never", "all").is_err());
    let _ = sandbox;
}

/// 在代理命名空间里跑一条 git（CWD = 真实工作区，看到的是叠加视图）。
fn run_git_in_view(
    proxy: &Arc<crate::mount_proxy::SessionProxy>,
    workspace: &std::path::Path,
    args: &[&str],
) -> (i32, String, String) {
    let mut argv = vec!["git".to_string()];
    argv.extend(args.iter().map(|arg| arg.to_string()));
    let mut env = crate::shell_env::child_env().expect("child env");
    env.push("GIT_DISCOVERY_ACROSS_FILESYSTEM=1".to_string());
    env.push("GIT_CONFIG_NOSYSTEM=1".to_string());
    env.push("GIT_AUTHOR_NAME=t".to_string());
    env.push("GIT_AUTHOR_EMAIL=t@example.com".to_string());
    env.push("GIT_COMMITTER_NAME=t".to_string());
    env.push("GIT_COMMITTER_EMAIL=t@example.com".to_string());
    let id = proxy
        .start_spawn(crate::mount_proxy::SpawnSpec {
            argv,
            cwd: workspace.to_path_buf(),
            env,
            stdin: None,
        })
        .expect("spawn git in view");
    let outcome = proxy
        .wait_spawn(
            id,
            std::time::Duration::from_secs(20),
            None,
            |_stdout, _stderr| {},
        )
        .expect("wait git in view");
    (
        outcome.code,
        String::from_utf8_lossy(&outcome.stdout).to_string(),
        String::from_utf8_lossy(&outcome.stderr).to_string(),
    )
}

fn disk_git(workspace: &std::path::Path, args: &[&str]) -> (i32, String, String) {
    let output = std::process::Command::new("git")
        .args(args)
        .current_dir(workspace)
        .output()
        .expect("run disk git");
    (
        output.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&output.stdout).to_string(),
        String::from_utf8_lossy(&output.stderr).to_string(),
    )
}

/// specs/065 的真 overlay 端到端：视图里提交的 HEAD 经 publish 变成真实仓库的新分支，
/// 视图与真实仓库的工作树 / HEAD 都不动。
#[test]
fn work_view_publish_syncs_committed_branch_to_disk() {
    in_namespace("work-view-publish", |sandbox| {
        init_git(sandbox);
        let workspace = sandbox.workspace.clone();
        let workspace_text = workspace.to_string_lossy().to_string();
        let session = "sess-publish";
        let mut view =
            crate::work_view::WorkView::register(&workspace_text, session).expect("登记视图");
        view.ensure_mounted().expect("挂载视图");
        let handle = crate::work_view::WorkViewHandle::of(session).expect("取视图句柄");
        let proxy = Arc::clone(handle.proxy());

        // 视图里写一个文件并提交：提交只落 upper，磁盘 HEAD 不动。
        proxy
            .write_file(&workspace.join("published.txt"), b"published\n")
            .expect("写视图文件");
        let (code, _, stderr) = run_git_in_view(&proxy, &workspace, &["add", "published.txt"]);
        assert_eq!(code, 0, "git add 失败：{stderr}");
        let (code, _, stderr) = run_git_in_view(&proxy, &workspace, &["commit", "-qm", "view"]);
        assert_eq!(code, 0, "git commit 失败：{stderr}");
        let view_head = run_git_in_view(&proxy, &workspace, &["rev-parse", "HEAD"])
            .1
            .trim()
            .to_string();
        let base_head = disk_git(&workspace, &["rev-parse", "HEAD"])
            .1
            .trim()
            .to_string();
        assert_ne!(view_head, base_head, "视图提交不得改动磁盘 HEAD");

        let state = crate::work_view::publish_state(session).expect("发布状态");
        assert_eq!(state.kind, "ready", "{state:?}");
        assert_eq!(state.view_commit.as_deref(), Some(view_head.as_str()));
        assert_eq!(state.base_commit.as_deref(), Some(base_head.as_str()));
        assert_eq!(state.base_branch, state.view_branch);

        let outcome = crate::work_view::publish(session, "overlay/e2e").expect("发布");
        assert!(outcome.ok, "{outcome:?}");
        assert_eq!(
            disk_git(&workspace, &["rev-parse", "refs/heads/overlay/e2e"])
                .1
                .trim(),
            view_head,
            "目标分支必须指向视图 HEAD"
        );
        assert_eq!(
            disk_git(&workspace, &["rev-parse", "HEAD"]).1.trim(),
            base_head,
            "发布不得移动真实仓库当前分支"
        );
        assert_eq!(
            disk_git(&workspace, &["status", "--porcelain"]).1.trim(),
            "",
            "发布不得改动真实仓库工作树 / index"
        );
        assert_eq!(
            run_git_in_view(&proxy, &workspace, &["rev-parse", "HEAD"])
                .1
                .trim(),
            view_head,
            "发布不得移动视图 HEAD"
        );
    });
}

/// 发布互斥：在途 IO 挡住发布；发布挡住新的 IO；release 延后到发布结束（specs/065 FR-006）。
#[test]
fn work_view_publish_guards_and_deferred_release() {
    let root = std::env::temp_dir().join(format!("tc-publish-guard-{}", std::process::id()));
    let workspace = root.to_string_lossy().to_string();
    let owner = "sess-publish-guard";
    let _view = crate::work_view::WorkView::register(&workspace, owner).expect("登记视图");
    assert!(!crate::work_view::is_publishing(owner));

    let op = crate::work_view::begin_view_op(owner).expect("登记在途 IO");
    assert!(
        crate::work_view::begin_publish(owner).is_err(),
        "在途 IO 时不得进入发布"
    );
    drop(op);

    let publish_guard = crate::work_view::begin_publish(owner).expect("进入发布");
    assert!(crate::work_view::is_publishing(owner));
    assert!(
        crate::work_view::begin_view_op(owner).is_err(),
        "发布中不得开始新的文件 IO"
    );

    // 发布期间 release：登记项必须还在，等守卫 Drop 后才真正释放。
    crate::work_view::release("", owner);
    assert!(
        crate::work_view::is_publishing(owner),
        "release 必须等发布结束"
    );
    drop(publish_guard);
    for _ in 0..100 {
        if !crate::work_view::is_publishing(owner) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(!crate::work_view::is_publishing(owner));

    // 延后 release 清掉登记项后，同一 owner 才能重新登记。
    let mut re = crate::work_view::WorkView::register(&workspace, owner);
    for _ in 0..100 {
        if re.is_ok() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
        re = crate::work_view::WorkView::register(&workspace, owner);
    }
    assert!(re.is_ok(), "延后 release 应移除登记项");
}
