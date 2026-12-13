//! 日志出口：文件 + `--verbose` 时的 stderr；**绝不写 stdout**（stdout 是渲染面，
//! docs/hosts/tui.md 第 11.1 节风险 3）。
use std::path::PathBuf;
use std::sync::Mutex;

/// 日志出口：文件 + `--verbose` 时的 stderr；**绝不写 stdout**（stdout 是渲染面，
/// docs/hosts/tui.md 第 11.1 节风险 3）。
pub struct Logger {
    file: Mutex<Option<std::fs::File>>,
    verbose: bool,
}

impl Logger {
    pub fn new(path: Option<PathBuf>, verbose: bool) -> Logger {
        let file = path.and_then(|path| {
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .ok()
        });
        Logger {
            file: Mutex::new(file),
            verbose,
        }
    }

    pub fn log(&self, line: &str) {
        if self.verbose {
            eprintln!("{line}");
        }
        use std::io::Write;
        if let Ok(mut slot) = self.file.lock() {
            if let Some(file) = slot.as_mut() {
                let _ = writeln!(file, "{line}");
            }
        }
    }
}
