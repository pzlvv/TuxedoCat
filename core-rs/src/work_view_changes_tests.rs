//! `work_view_changes` 的纯解析用例（specs/047 FR-001）。
//!
//! 只驱动不依赖命名空间的部分：`-z` 输出的分段与过滤、行数口径。真正在视图里跑 git 的
//! 用例在 `work_view_tests.rs`（需要 `unshare` + overlay）。
//!
//! 模块路径：本文件由 `work_view.rs` 里的 `git_view` 模块以 `#[path]` 引入，`super` 即
//! 该模块。

use super::{
    count_lines, parse_name_status_z, parse_numstat_z, parse_paths_z, ChangeScope, ChangeStatus,
};

/// 取数路径的越界校验（specs/046 FR-002）：平台无关、无副作用，因此请求分支能在
/// **建立视图之前**先拒掉非法请求——非法路径不该触发拉起代理。
#[test]
fn relative_path_check_rejects_escapes() {
    for bad in ["..", "../etc", "/etc", "a/../../b", "dir\\file"] {
        assert!(
            crate::work_view::check_view_relative(bad).is_err(),
            "越界 / 反斜杠路径 {bad} 必须被拒绝"
        );
    }
    for good in ["", ".", "src", "src/app/main.ts", "src//app"] {
        assert!(
            crate::work_view::check_view_relative(good).is_ok(),
            "合法相对路径 {good} 不该被拒绝"
        );
    }
}

/// 普通条目：`<add>\t<del>\t<path>\0`
#[test]
fn parses_plain_numstat_entries() {
    let entries = parse_numstat_z("1\t1\tf.txt\0003\t0\tsrc/a.ts\0");
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].path, "f.txt");
    assert_eq!((entries[0].plus, entries[0].minus), (Some(1), Some(1)));
    assert_eq!(entries[0].old_path, None);
    assert_eq!(entries[1].path, "src/a.ts");
    assert_eq!((entries[1].plus, entries[1].minus), (Some(3), Some(0)));
}

/// 重命名：`<add>\t<del>\t\0<old>\0<new>\0` —— 取新名并带上旧名。
#[test]
fn parses_renamed_entries_with_new_path() {
    let entries = parse_numstat_z("2\t1\t\0old.txt\0new.txt\0");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].path, "new.txt");
    assert_eq!(entries[0].old_path.as_deref(), Some("old.txt"));
    assert_eq!((entries[0].plus, entries[0].minus), (Some(2), Some(1)));
}

/// 纯重命名（0/0）不再在这里丢：它要作为 `R` 行显示（specs/055 FR-003），
/// 「该不该丢」由 name-status 判定（`entries_against_head` 里）。
#[test]
fn keeps_pure_renames_for_status_merge() {
    let entries = parse_numstat_z("0\t0\t\0a.txt\0b.txt\0");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].path, "b.txt");
    assert_eq!(entries[0].old_path.as_deref(), Some("a.txt"));
    // 单侧 0/0（仅文件模式变更）也保留，同样交给状态判定
    assert_eq!(parse_numstat_z("0\t0\tsame.txt\0").len(), 1);
}

/// 二进制条目（`-\t-`）保留，行数为 `None`（界面留空）：条目本身仍是 git 的变更事实。
/// 二进制重命名同样是 `<add>\t<del>\t\0<old>\0<new>\0`，两段路径不能被漏成独立条目。
#[test]
fn keeps_binary_entries_without_counts() {
    let entries = parse_numstat_z("-\t-\tlogo.png\0-\t-\t\0old.png\0new.png\0");
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].path, "logo.png");
    assert_eq!((entries[0].plus, entries[0].minus), (None, None));
    assert_eq!(entries[0].old_path, None);
    assert_eq!(entries[1].path, "new.png");
    assert_eq!(entries[1].old_path.as_deref(), Some("old.png"));
    assert_eq!((entries[1].plus, entries[1].minus), (None, None));
}

/// 文件名允许首尾空格与中文——原样保留，不 trim、不转义。
#[test]
fn keeps_spaces_and_unicode_in_paths() {
    let entries = parse_numstat_z("1\t0\t lead.txt\0001\t0\t中文.txt\0");
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].path, " lead.txt");
    assert_eq!(entries[1].path, "中文.txt");
}

/// 畸形条目（非数字行数）跳过而不是把整个清单打成错误。
#[test]
fn skips_malformed_entries() {
    assert!(parse_numstat_z("x\ty\tf.txt\0").is_empty());
    assert!(
        parse_numstat_z("1\t1\0").is_empty(),
        "缺路径的重命名条目应跳过"
    );
}

/// `--name-status -z`：`<状态>\0<新路径>\0`；重命名多一段旧路径。
#[test]
fn parses_name_status_entries() {
    let entries =
        parse_name_status_z("M\0docs/a.md\0R100\0old.md\0new.md\0A\0fresh.md\0T\0link.md\0");
    assert_eq!(entries.len(), 4);
    assert_eq!(entries[0].path, "docs/a.md");
    assert_eq!(entries[0].status, ChangeStatus::Modified);
    assert_eq!(entries[0].old_path, None);
    assert_eq!(entries[1].path, "new.md");
    assert_eq!(entries[1].status, ChangeStatus::Renamed);
    assert_eq!(entries[1].old_path.as_deref(), Some("old.md"));
    assert_eq!(entries[2].path, "fresh.md");
    assert_eq!(entries[2].status, ChangeStatus::Added);
    // 类型变更（文件 ↔ 符号链接）按内容改动呈现
    assert_eq!(entries[3].status, ChangeStatus::Modified);
}

/// 复制按新增（对用户来说是多了个文件），截断的重命名段跳过。
#[test]
fn parse_name_status_treats_copy_as_added_and_skips_truncated() {
    let entries = parse_name_status_z("C100\0src/a.ts\0src/b.ts\0R100\0only-old.md\0");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].path, "src/b.ts");
    assert_eq!(entries[0].status, ChangeStatus::Added);
}

/// 状态字母的序列化值与宿主渲染的字母同一个值（specs/055 FR-001 / FR-006）。
#[test]
fn change_status_letters_match_the_host() {
    assert_eq!(ChangeStatus::Added.letter(), "A");
    assert_eq!(ChangeStatus::Modified.letter(), "M");
    assert_eq!(ChangeStatus::Renamed.letter(), "R");
}

/// `ls-files -z`：每段一个路径，空段丢弃。
#[test]
fn parses_nul_separated_paths() {
    assert_eq!(parse_paths_z("a.txt\0b/c.md\0"), vec!["a.txt", "b/c.md"]);
    assert_eq!(
        parse_paths_z("a b.txt\0中文.md\0"),
        vec!["a b.txt", "中文.md"]
    );
    assert!(parse_paths_z("").is_empty());
}

/// 行数口径：末尾换行不另计一行；空文件 0 行（与 `electron/sidebarDocView.ts::countLines` 一致）。
#[test]
fn counts_lines_like_the_host() {
    assert_eq!(count_lines(""), 0);
    assert_eq!(count_lines("a"), 1);
    assert_eq!(count_lines("a\n"), 1);
    assert_eq!(count_lines("a\nb"), 2);
    assert_eq!(count_lines("a\nb\n"), 2);
    assert_eq!(count_lines("\n"), 1);
}

/// `scope` 只接受两个判别值：拼错时拒绝而不是猜一个默认范围。
#[test]
fn scope_parsing_rejects_unknown_values() {
    assert_eq!(ChangeScope::parse("doc"), Ok(ChangeScope::Doc));
    assert_eq!(ChangeScope::parse("all"), Ok(ChangeScope::All));
    assert!(ChangeScope::parse("markdown").is_err());
    assert!(ChangeScope::parse("").is_err());
}
