//! specs/065 FR-002 / FR-003 / FR-004 / FR-007 的发布逻辑用例。
//!
//! 视图侧用一个普通临时 git 仓库实现 `PublishView`：发布算法本身不依赖 overlay，
//! 真实 overlay 上的 git 执行由 `work_view_tests` 覆盖。这里重点锁：
//!
//! - base / 视图当前分支同名才 ready，tip 不同（前进 / 分歧）仍 ready；
//! - 目标必须全新、原子 create、同名再次发布报 branch-exists；
//! - 发布只新增 ref + 对象，真实仓库工作树 / HEAD 与视图 HEAD 都不动；
//! - `.git` 文件（worktree）、LFS、子模块、non-git 的形态判据与子模块发布的 gitlink 携带。

use super::*;
use crate::work_view::PublishFacts;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "tc-publish-{label}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn git(dir: &Path, args: &[&str]) -> (i32, String, String) {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .expect("git 应可启动");
    (
        output.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&output.stdout).to_string(),
        String::from_utf8_lossy(&output.stderr).to_string(),
    )
}

fn git_ok(dir: &Path, args: &[&str]) {
    let (code, stdout, stderr) = git(dir, args);
    assert_eq!(
        code,
        0,
        "git {:?} 在 {} 失败：stdout={stdout} stderr={stderr}",
        args,
        dir.display()
    );
}

fn init_repo(path: &Path) {
    fs::create_dir_all(path).unwrap();
    git_ok(path, &["init", "-q"]);
    git_ok(path, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    git_ok(path, &["config", "user.email", "publish-test@example.com"]);
    git_ok(path, &["config", "user.name", "Publish Test"]);
    git_ok(path, &["config", "commit.gpgsign", "false"]);
}

fn commit_file(path: &Path, name: &str, content: &str, message: &str) -> String {
    fs::write(path.join(name), content).unwrap();
    git_ok(path, &["add", name]);
    git_ok(path, &["commit", "-q", "-m", message]);
    git(path, &["rev-parse", "HEAD"]).1.trim().to_string()
}

fn clone_repo(base: &Path, view: &Path) {
    let base_text = base.to_string_lossy().to_string();
    let view_text = view.to_string_lossy().to_string();
    git_ok(base, &["clone", "-q", &base_text, &view_text]);
    git_ok(view, &["config", "user.email", "publish-test@example.com"]);
    git_ok(view, &["config", "user.name", "Publish Test"]);
    git_ok(view, &["config", "commit.gpgsign", "false"]);
    git_ok(view, &["checkout", "-q", "main"]);
}

fn branch_tip(path: &Path, branch: &str) -> Option<String> {
    let reference = format!("refs/heads/{branch}");
    let (code, stdout, _) = git(path, &["rev-parse", "--verify", "-q", &reference]);
    (code == 0).then(|| stdout.trim().to_string())
}

fn current_branch(path: &Path) -> String {
    git(path, &["symbolic-ref", "--short", "-q", "HEAD"])
        .1
        .trim()
        .to_string()
}

fn head_commit(path: &Path) -> String {
    git(path, &["rev-parse", "HEAD"]).1.trim().to_string()
}

fn status_porcelain(path: &Path) -> String {
    git(path, &["status", "--porcelain"]).1
}

/// 普通仓库实现的「视图侧」执行体；真实实现是 `GitView`（走代理命名空间）。
struct DiskViewGit {
    path: PathBuf,
}

impl DiskViewGit {
    fn new(path: &Path) -> Self {
        Self {
            path: path.to_path_buf(),
        }
    }

    fn branch_ref(&self) -> Result<Option<String>, String> {
        let (code, stdout, stderr) = git(&self.path, &["symbolic-ref", "-q", "HEAD"]);
        if code == 0 {
            return Ok(Some(stdout.trim().to_string()));
        }
        if code == 1 && stderr.trim().is_empty() {
            return Ok(None);
        }
        Err(stderr)
    }
}

impl PublishView for DiskViewGit {
    fn facts(&self) -> Result<PublishFacts, String> {
        let branch_ref = self.branch_ref()?;
        let branch = branch_ref
            .as_deref()
            .map(|full| full.strip_prefix("refs/heads/").unwrap_or(full).to_string());
        let (code, stdout, stderr) = git(&self.path, &["rev-parse", "--verify", "-q", "HEAD"]);
        let head = if code == 0 {
            Some(stdout.trim().to_string())
        } else if stderr.trim().is_empty() {
            None
        } else {
            return Err(format!("rev-parse HEAD 失败：{stderr}"));
        };
        let uncommitted = match head {
            Some(_) => !status_porcelain(&self.path).trim().is_empty(),
            None => true,
        };
        Ok(PublishFacts {
            branch,
            branch_ref,
            head,
            uncommitted,
        })
    }

    fn bundle_create(
        &self,
        file: &Path,
        view_commit: &str,
        base: Option<&str>,
    ) -> Result<(), String> {
        let branch_ref = self
            .branch_ref()?
            .ok_or_else(|| "视图 HEAD 不在分支上".to_string())?;
        let (code, stdout, stderr) = git(&self.path, &["rev-parse", &branch_ref]);
        if code != 0 || stdout.trim() != view_commit {
            return Err(format!("视图 HEAD 在发布准备期间变化：{stderr}"));
        }
        let file = file
            .to_str()
            .ok_or_else(|| "bundle 路径不是 UTF-8".to_string())?;
        let base = match base {
            Some(base) => {
                let spec = format!("{base}^{{commit}}");
                let (exists, _, _) = git(&self.path, &["cat-file", "-e", &spec]);
                if exists != 0 {
                    None
                } else {
                    let (ancestor, _, _) = git(
                        &self.path,
                        &["merge-base", "--is-ancestor", view_commit, base],
                    );
                    if ancestor == 0 {
                        None
                    } else {
                        Some(base)
                    }
                }
            }
            None => None,
        };
        let mut args = vec!["bundle", "create", file, branch_ref.as_str()];
        if let Some(base) = base {
            args.push("--not");
            args.push(base);
        }
        let (code, _, stderr) = git(&self.path, &args);
        if code != 0 {
            return Err(format!("bundle create 失败：{stderr}"));
        }
        let (code, stdout, stderr) = git(&self.path, &["bundle", "list-heads", file]);
        if code != 0 {
            return Err(format!("bundle list-heads 失败：{stderr}"));
        }
        let tip = stdout
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().next())
            .unwrap_or("");
        if tip != view_commit {
            return Err(format!("bundle tip 不一致：{tip} != {view_commit}"));
        }
        Ok(())
    }

    fn copy_missing_lfs_objects(&self, disk_lfs_objects: &Path) -> Result<usize, String> {
        copy_missing_tree(
            &self.path.join(".git").join("lfs").join("objects"),
            disk_lfs_objects,
        )
    }
}

/// 测试用：把普通目录里的 LFS 对象复制到目标，已存在的不覆盖。
fn copy_missing_tree(src: &Path, dst: &Path) -> Result<usize, String> {
    if !src.exists() {
        return Ok(0);
    }
    std::fs::create_dir_all(dst).map_err(|error| format!("建 LFS 目录失败：{error}"))?;
    let mut copied = 0;
    for entry in std::fs::read_dir(src).map_err(|error| format!("列 LFS 目录失败：{error}"))?
    {
        let entry = entry.map_err(|error| format!("读 LFS 条目失败：{error}"))?;
        let src_child = entry.path();
        let dst_child = dst.join(entry.file_name());
        if src_child.is_dir() {
            copied += copy_missing_tree(&src_child, &dst_child)?;
        } else if !dst_child.exists() {
            std::fs::copy(&src_child, &dst_child)
                .map_err(|error| format!("复制 LFS 对象失败：{error}"))?;
            copied += 1;
        }
    }
    Ok(copied)
}

fn prepare_pair(label: &str) -> (TempDir, PathBuf, PathBuf) {
    let temp = TempDir::new(label);
    let base = temp.path().join("base");
    let view = temp.path().join("view");
    init_repo(&base);
    commit_file(&base, "a.txt", "base\n", "A");
    clone_repo(&base, &view);
    (temp, base, view)
}

#[test]
fn state_ready_when_branches_match_and_view_is_ahead() {
    let (temp, base, view) = prepare_pair("ready");
    let view_commit = commit_file(&view, "a.txt", "view\n", "B");
    let base_commit = head_commit(&base);
    let disk = DiskGit::new(&base);
    let state = state(&DiskViewGit::new(&view), &disk, "session-1");
    assert_eq!(state.kind, "ready");
    assert_eq!(state.reason, None);
    assert_eq!(state.base_branch.as_deref(), Some("main"));
    assert_eq!(state.view_branch.as_deref(), Some("main"));
    assert_eq!(state.base_commit.as_deref(), Some(base_commit.as_str()));
    assert_eq!(state.view_commit.as_deref(), Some(view_commit.as_str()));
    assert!(state
        .suggested_branch
        .as_deref()
        .unwrap_or_default()
        .starts_with("overlay/session-1"));
    assert!(!state.uncommitted_changes);
    assert!(temp.path().exists());
}

#[test]
fn state_blocks_branch_mismatch() {
    let (_temp, base, view) = prepare_pair("mismatch");
    git_ok(&view, &["checkout", "-q", "-b", "feature"]);
    commit_file(&view, "b.txt", "feature\n", "B");
    let state = state(&DiskViewGit::new(&view), &DiskGit::new(&base), "session-1");
    assert_eq!(state.kind, "blocked");
    assert_eq!(state.reason, Some("branch-mismatch"));
    assert!(state.message.contains("main"));
    assert!(state.message.contains("feature"));
}

#[test]
fn state_blocks_detached_view() {
    let (_temp, base, view) = prepare_pair("detached");
    git_ok(&view, &["checkout", "-q", "--detach"]);
    let state = state(&DiskViewGit::new(&view), &DiskGit::new(&base), "session-1");
    assert_eq!(state.kind, "blocked");
    assert_eq!(state.reason, Some("detached-head"));
}

#[test]
fn state_blocks_view_without_commit() {
    let temp = TempDir::new("no-commits");
    let base = temp.path().join("base");
    let view = temp.path().join("view");
    init_repo(&base);
    commit_file(&base, "a.txt", "base\n", "A");
    init_repo(&view);
    let state = state(&DiskViewGit::new(&view), &DiskGit::new(&base), "session-1");
    assert_eq!(state.kind, "blocked");
    assert_eq!(state.reason, Some("no-commits"));
}

#[test]
fn state_allows_diverged_tips_and_publish_falls_back_to_full_bundle() {
    let (temp, base, view) = prepare_pair("diverged");
    let view_commit = commit_file(&view, "a.txt", "view\n", "B");
    let base_commit = commit_file(&base, "a.txt", "base-new\n", "C");
    let state = state(&DiskViewGit::new(&view), &DiskGit::new(&base), "session-1");
    assert_eq!(state.kind, "ready");
    assert_eq!(state.base_commit.as_deref(), Some(base_commit.as_str()));
    assert_eq!(state.view_commit.as_deref(), Some(view_commit.as_str()));

    let bundle = temp.path().join("publish.bundle");
    let outcome = publish(
        &DiskViewGit::new(&view),
        &DiskGit::new(&base),
        "session-1",
        "overlay/diverged",
        &bundle,
    );
    assert!(outcome.ok, "{:?}", outcome);
    assert_eq!(
        branch_tip(&base, "overlay/diverged"),
        Some(view_commit.clone())
    );
    // 真实仓库 HEAD 不动，视图 HEAD 也不动。
    assert_eq!(head_commit(&base), base_commit);
    assert_eq!(head_commit(&view), view_commit);
}

#[test]
fn publish_creates_new_branch_and_leaves_both_worktrees_untouched() {
    let (temp, base, view) = prepare_pair("publish");
    let view_commit = commit_file(&view, "a.txt", "view\n", "B");
    let base_head = head_commit(&base);
    let view_head = head_commit(&view);
    let base_status = status_porcelain(&base);
    let view_status = status_porcelain(&view);
    let disk = DiskGit::new(&base);

    let bundle = temp.path().join("first.bundle");
    let first = publish(
        &DiskViewGit::new(&view),
        &disk,
        "session-1",
        "overlay/first",
        &bundle,
    );
    assert!(first.ok, "{first:?}");
    assert_eq!(first.branch.as_deref(), Some("overlay/first"));
    assert_eq!(first.commit.as_deref(), Some(view_commit.as_str()));
    assert_eq!(
        branch_tip(&base, "overlay/first"),
        Some(view_commit.clone())
    );
    assert_eq!(head_commit(&base), base_head);
    assert_eq!(head_commit(&view), view_head);
    assert_eq!(current_branch(&base), "main");
    assert_eq!(current_branch(&view), "main");
    assert_eq!(status_porcelain(&base), base_status);
    assert_eq!(status_porcelain(&view), view_status);

    // 同名再次发布：目标必须全新，不覆盖已有 ref。
    let same = publish(
        &DiskViewGit::new(&view),
        &disk,
        "session-1",
        "overlay/first",
        &temp.path().join("same.bundle"),
    );
    assert!(!same.ok);
    assert_eq!(same.reason, Some("branch-exists"));
    assert_eq!(
        branch_tip(&base, "overlay/first"),
        Some(view_commit.clone())
    );

    // 同一 tip 发布到另一个新分支名：允许（FR-008）。
    let second = publish(
        &DiskViewGit::new(&view),
        &disk,
        "session-1",
        "overlay/second",
        &temp.path().join("second.bundle"),
    );
    assert!(second.ok, "{second:?}");
    assert_eq!(branch_tip(&base, "overlay/second"), Some(view_commit));
}

#[test]
fn publish_rejects_invalid_existing_and_prefix_conflicting_names() {
    let (temp, base, view) = prepare_pair("names");
    commit_file(&view, "a.txt", "view\n", "B");
    let disk = DiskGit::new(&base);
    let view_git = DiskViewGit::new(&view);

    let invalid = publish(
        &view_git,
        &disk,
        "session-1",
        "bad name",
        &temp.path().join("invalid.bundle"),
    );
    assert_eq!(invalid.reason, Some("invalid-branch-name"));

    let existing = publish(
        &view_git,
        &disk,
        "session-1",
        "main",
        &temp.path().join("existing.bundle"),
    );
    assert_eq!(existing.reason, Some("branch-exists"));

    git_ok(&base, &["branch", "overlay"]);
    let conflict = publish(
        &view_git,
        &disk,
        "session-1",
        "overlay/child",
        &temp.path().join("conflict.bundle"),
    );
    assert_eq!(conflict.reason, Some("ref-conflict"));
    assert_eq!(branch_tip(&base, "overlay"), Some(head_commit(&base)));
}

#[test]
fn atomic_create_ref_rejects_existing_ref_without_moving_it() {
    let (_temp, base, _view) = prepare_pair("atomic");
    let disk = DiskGit::new(&base);
    let head = head_commit(&base);
    let outcome = disk.create_ref_atomic("main", &head);
    assert!(outcome.is_err());
    let failure = outcome.unwrap_err();
    assert_eq!(failure.reason, "branch-exists");
    assert_eq!(branch_tip(&base, "main"), Some(head));
}

#[test]
fn repo_shape_classifies_non_git_worktree_and_allows_lfs_and_submodules() {
    let non_git = TempDir::new("non-git");
    assert_eq!(
        DiskGit::new(non_git.path()).repo_shape().unwrap(),
        RepoShape::NotGit
    );

    let bare_temp = TempDir::new("bare");
    let bare = bare_temp.path().join("repo.git");
    let bare_text = bare.to_string_lossy().to_string();
    git_ok(bare_temp.path(), &["init", "--bare", "-q", &bare_text]);
    assert_eq!(
        DiskGit::new(&bare).repo_shape().unwrap(),
        RepoShape::UnsupportedLayout
    );

    let worktree_temp = TempDir::new("worktree");
    let base = worktree_temp.path().join("base");
    init_repo(&base);
    commit_file(&base, "a.txt", "base\n", "A");
    let worktree = worktree_temp.path().join("wt");
    let worktree_text = worktree.to_string_lossy().to_string();
    git_ok(
        &base,
        &["worktree", "add", "-q", "--detach", &worktree_text],
    );
    assert_eq!(
        DiskGit::new(&worktree).repo_shape().unwrap(),
        RepoShape::UnsupportedLayout
    );

    let lfs_temp = TempDir::new("lfs");
    let lfs = lfs_temp.path().join("repo");
    init_repo(&lfs);
    fs::write(
        lfs.join(".gitattributes"),
        "*.bin filter=lfs diff=lfs merge=lfs -text\n",
    )
    .unwrap();
    git_ok(&lfs, &["add", ".gitattributes"]);
    git_ok(&lfs, &["commit", "-q", "-m", "lfs"]);
    assert_eq!(DiskGit::new(&lfs).repo_shape().unwrap(), RepoShape::Ready);

    let sub_temp = TempDir::new("submodule");
    let sub = sub_temp.path().join("repo");
    init_repo(&sub);
    fs::write(
        sub.join(".gitmodules"),
        "[submodule \"x\"]\n\tpath = x\n\turl = ./x\n",
    )
    .unwrap();
    git_ok(&sub, &["add", ".gitmodules"]);
    git_ok(&sub, &["commit", "-q", "-m", "submodule"]);
    assert_eq!(DiskGit::new(&sub).repo_shape().unwrap(), RepoShape::Ready);
}

#[test]
fn publish_copies_missing_lfs_objects_and_keeps_worktree_unchanged() {
    let temp = TempDir::new("lfs-publish");
    let base = temp.path().join("base");
    let view = temp.path().join("view");
    init_repo(&base);
    commit_file(
        &base,
        ".gitattributes",
        "*.bin filter=lfs diff=lfs merge=lfs -text\n",
        "attrs",
    );
    clone_repo(&base, &view);

    // 视图里已有、真实仓库里缺失的 LFS 对象：按 OID 目录落位。
    let oid = "a".repeat(64);
    let rel = format!("{}/{}", &oid[0..2], &oid[2..4]);
    let view_object_dir = view.join(".git").join("lfs").join("objects").join(&rel);
    fs::create_dir_all(&view_object_dir).unwrap();
    let payload = b"lfs object payload\n";
    fs::write(view_object_dir.join(&oid), payload).unwrap();

    let view_commit = head_commit(&view);
    let state = state(
        &DiskViewGit::new(&view),
        &DiskGit::new(&base),
        "session-lfs",
    );
    assert_eq!(state.kind, "ready", "{state:?}");

    let outcome = publish(
        &DiskViewGit::new(&view),
        &DiskGit::new(&base),
        "session-lfs",
        "overlay/lfs",
        &temp.path().join("lfs.bundle"),
    );
    assert!(outcome.ok, "{outcome:?}");
    assert_eq!(branch_tip(&base, "overlay/lfs"), Some(view_commit));

    let disk_object = base
        .join(".git")
        .join("lfs")
        .join("objects")
        .join(&rel)
        .join(&oid);
    assert_eq!(fs::read(&disk_object).unwrap(), payload);

    // LFS 对象补齐与 ref 创建都不碰工作树 / 当前分支。
    assert_eq!(current_branch(&base), "main");
    assert!(
        status_porcelain(&base).trim().is_empty(),
        "{:?}",
        status_porcelain(&base)
    );
}

#[test]
fn publish_with_submodule_carries_gitlink_and_leaves_both_worktrees_untouched() {
    let temp = TempDir::new("submodule-publish");
    let sub = temp.path().join("sub");
    init_repo(&sub);
    let old_sub = commit_file(&sub, "s.txt", "sub-1\n", "S1");
    let new_sub = commit_file(&sub, "s.txt", "sub-2\n", "S2");

    let base = temp.path().join("base");
    init_repo(&base);
    commit_file(&base, "a.txt", "base\n", "A");
    fs::write(
        base.join(".gitmodules"),
        "[submodule \"lib\"]\n\tpath = lib\n\turl = ./sub\n",
    )
    .unwrap();
    git_ok(&base, &["add", ".gitmodules"]);
    let old_gitlink = format!("160000,{old_sub},lib");
    git_ok(
        &base,
        &["update-index", "--add", "--cacheinfo", &old_gitlink],
    );
    git_ok(&base, &["commit", "-q", "-m", "add submodule"]);

    let view = temp.path().join("view");
    clone_repo(&base, &view);
    // 视图里把子模块指针前移到子模块的新提交，再提交超级项目。
    let new_gitlink = format!("160000,{new_sub},lib");
    git_ok(
        &view,
        &["update-index", "--add", "--cacheinfo", &new_gitlink],
    );
    git_ok(&view, &["commit", "-q", "-m", "bump submodule"]);
    let view_commit = head_commit(&view);
    let base_head = head_commit(&base);
    let base_status = status_porcelain(&base);
    let view_status = status_porcelain(&view);

    let disk = DiskGit::new(&base);
    let state = state(&DiskViewGit::new(&view), &disk, "session-submodule");
    assert_eq!(state.kind, "ready", "{state:?}");

    let outcome = publish(
        &DiskViewGit::new(&view),
        &disk,
        "session-submodule",
        "overlay/submodule",
        &temp.path().join("submodule.bundle"),
    );
    assert!(outcome.ok, "{outcome:?}");
    assert_eq!(
        branch_tip(&base, "overlay/submodule"),
        Some(view_commit.clone())
    );
    assert_eq!(head_commit(&base), base_head);
    assert_eq!(head_commit(&view), view_commit);
    assert_eq!(status_porcelain(&base), base_status);
    assert_eq!(status_porcelain(&view), view_status);

    // 目标分支里的 gitlink 原样指向视图里的子模块提交；子模块仓库本身不参与发布。
    let (code, tree, stderr) = git(&base, &["ls-tree", "overlay/submodule", "lib"]);
    assert_eq!(code, 0, "git ls-tree 失败：{stderr}");
    assert!(
        tree.starts_with("160000 commit ") && tree.contains(&new_sub),
        "{tree}"
    );
}

#[test]
fn publish_to_empty_base_branch_creates_initial_branch() {
    let temp = TempDir::new("empty-base");
    let base = temp.path().join("base");
    let view = temp.path().join("view");
    init_repo(&base);
    init_repo(&view);
    let view_commit = commit_file(&view, "a.txt", "view\n", "B");
    let state = state(&DiskViewGit::new(&view), &DiskGit::new(&base), "session-1");
    assert_eq!(state.kind, "ready");
    assert_eq!(state.base_commit, None);
    assert_eq!(state.view_commit.as_deref(), Some(view_commit.as_str()));

    let outcome = publish(
        &DiskViewGit::new(&view),
        &DiskGit::new(&base),
        "session-1",
        "overlay/initial",
        &temp.path().join("initial.bundle"),
    );
    assert!(outcome.ok, "{outcome:?}");
    assert_eq!(branch_tip(&base, "overlay/initial"), Some(view_commit));
    assert_eq!(current_branch(&base), "main");
}
