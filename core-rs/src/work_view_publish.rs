//! Overlay 分支发布（specs/065）。
//!
//! ## 事实来源
//!
//! publish 只要求「真实仓库当前分支（base）与视图当前分支同名」。两边的 git 事实分别由
//! 两个执行体读取：
//!
//! - 视图侧：`work_view_changes::GitView`——git 必须在代理的挂载命名空间里跑，Core 自己
//!   spawn 的 git 看到的是真实磁盘；
//! - 真实仓库侧：本模块的 `DiskGit`——Core 直接 `git -C <workspace>`，路径就是磁盘。
//!
//! ## 不做的校验
//!
//! 不比较 tip / 祖先 / 分叉，也不自动 rebase / merge。base 与视图 tip 的差异由 base
//! 分支上的对话自己合并、解冲突（specs/065 FR-002 / 非目标）。
//!
//! ## 原子创建
//!
//! bundle 只把对象写进真实仓库，随后用 `git update-ref --stdin` 的 `create` 原子创建
//! `refs/heads/<name>`：ref 已存在 / 前缀冲突时命令失败，目标 ref 不会被创建或移动。
//! 目标分支必须全新，没有快进、force、覆盖路径。

#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

use serde::Serialize;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// 真实仓库的形态判据（specs/065 FR-007）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RepoShape {
    Ready,
    NotGit,
    UnsupportedLayout,
    Shallow,
    Submodule,
}

/// 发布状态：`kind` 为 `ready` / `blocked`，其余字段全必选，「没有」用 `null`。
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PublishState {
    pub kind: &'static str,
    pub reason: Option<&'static str>,
    pub message: String,
    pub base_branch: Option<String>,
    pub base_commit: Option<String>,
    pub view_branch: Option<String>,
    pub view_commit: Option<String>,
    pub suggested_branch: Option<String>,
    pub uncommitted_changes: bool,
}

impl PublishState {
    pub fn blocked(reason: &'static str, message: impl Into<String>) -> Self {
        Self {
            kind: "blocked",
            reason: Some(reason),
            message: message.into(),
            base_branch: None,
            base_commit: None,
            view_branch: None,
            view_commit: None,
            suggested_branch: None,
            uncommitted_changes: false,
        }
    }

    fn blocked_with(
        reason: &'static str,
        message: impl Into<String>,
        base_branch: Option<String>,
        base_commit: Option<String>,
        view_branch: Option<String>,
        view_commit: Option<String>,
        suggested_branch: Option<String>,
        uncommitted_changes: bool,
    ) -> Self {
        Self {
            kind: "blocked",
            reason: Some(reason),
            message: message.into(),
            base_branch,
            base_commit,
            view_branch,
            view_commit,
            suggested_branch,
            uncommitted_changes,
        }
    }

    fn ready(
        base_branch: String,
        base_commit: Option<String>,
        view_branch: String,
        view_commit: String,
        suggested_branch: Option<String>,
        uncommitted_changes: bool,
    ) -> Self {
        Self {
            kind: "ready",
            reason: None,
            message: String::new(),
            base_branch: Some(base_branch),
            base_commit,
            view_branch: Some(view_branch),
            view_commit: Some(view_commit),
            suggested_branch,
            uncommitted_changes,
        }
    }
}

/// 发布结果：`ok` 为真时 `branch` / `commit` 必填；失败时 `reason` / `message` 必填。
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PublishOutcome {
    pub ok: bool,
    pub reason: Option<&'static str>,
    pub message: String,
    pub branch: Option<String>,
    pub commit: Option<String>,
}

impl PublishOutcome {
    pub fn success(branch: impl Into<String>, commit: impl Into<String>) -> Self {
        Self {
            ok: true,
            reason: None,
            message: String::new(),
            branch: Some(branch.into()),
            commit: Some(commit.into()),
        }
    }

    pub fn failure(reason: &'static str, message: impl Into<String>) -> Self {
        Self {
            ok: false,
            reason: Some(reason),
            message: message.into(),
            branch: None,
            commit: None,
        }
    }
}

/// 视图侧的 git 执行体：Linux 上是 `GitView`，测试里是普通仓库的 `git -C`。
pub trait PublishView {
    fn facts(&self) -> Result<crate::work_view::PublishFacts, String>;
    fn bundle_create(
        &self,
        file: &Path,
        view_commit: &str,
        base: Option<&str>,
    ) -> Result<(), String>;
    /// 把视图里存在、真实仓库 LFS 对象库缺失的对象复制到 `disk_lfs_objects`。
    fn copy_missing_lfs_objects(&self, disk_lfs_objects: &Path) -> Result<usize, String>;
}

impl<'a> PublishView for crate::work_view::GitView<'a> {
    fn facts(&self) -> Result<crate::work_view::PublishFacts, String> {
        self.publish_facts()
    }

    fn bundle_create(
        &self,
        file: &Path,
        view_commit: &str,
        base: Option<&str>,
    ) -> Result<(), String> {
        self.bundle_create(file, view_commit, base)
    }

    fn copy_missing_lfs_objects(&self, disk_lfs_objects: &Path) -> Result<usize, String> {
        crate::work_view::GitView::copy_missing_lfs_objects(self, disk_lfs_objects)
    }
}

/// 真实仓库侧的 git 执行体。所有命令都只读 refs / 写对象 + 目标 ref，不碰 index / 工作树。
pub struct DiskGit {
    workspace: PathBuf,
}

impl DiskGit {
    pub fn new(workspace: &Path) -> Self {
        Self {
            workspace: workspace.to_path_buf(),
        }
    }

    fn run(&self, args: &[&str]) -> Result<(i32, String, String), String> {
        let mut command = Command::new("git");
        command
            .arg("-C")
            .arg(&self.workspace)
            .args(args)
            .stdin(Stdio::null());
        // Core 侧每个 spawn 都要隐藏 Windows 控制台窗口（standaloneCoreEngine 静态守卫）。
        crate::util::hide_console(&mut command);
        let output = command
            .output()
            .map_err(|error| format!("启动 git 失败（{error}）"))?;
        Ok((
            output.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&output.stdout).to_string(),
            String::from_utf8_lossy(&output.stderr).to_string(),
        ))
    }

    fn run_stdin(&self, args: &[&str], input: &str) -> Result<(i32, String, String), String> {
        let mut command = Command::new("git");
        command
            .arg("-C")
            .arg(&self.workspace)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        crate::util::hide_console(&mut command);
        let mut child = command
            .spawn()
            .map_err(|error| format!("启动 git 失败（{error}）"))?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(input.as_bytes())
                .map_err(|error| format!("写 git stdin 失败（{error}）"))?;
        }
        let output = child
            .wait_with_output()
            .map_err(|error| format!("等待 git 退出失败（{error}）"))?;
        Ok((
            output.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&output.stdout).to_string(),
            String::from_utf8_lossy(&output.stderr).to_string(),
        ))
    }

    /// 仓库形态（specs/065 FR-007）。`Ready` 之外全部是稳定 blocked reason。
    pub fn repo_shape(&self) -> Result<RepoShape, String> {
        // bare 仓库的 is-inside-work-tree 是 false；必须先判 bare，否则会被误报成 NotGit。
        let (code, stdout, stderr) = self.run(&["rev-parse", "--is-bare-repository"])?;
        if code == 0 && stdout.trim() == "true" {
            return Ok(RepoShape::UnsupportedLayout);
        }
        if code != 0 {
            if stderr.contains("not a git repository") {
                return Ok(RepoShape::NotGit);
            }
            return Err(format!("git rev-parse 失败：{}", stderr.trim()));
        }
        let (code, stdout, stderr) = self.run(&["rev-parse", "--is-inside-work-tree"])?;
        if code != 0 {
            if stderr.contains("not a git repository") {
                return Ok(RepoShape::NotGit);
            }
            return Err(format!("git rev-parse 失败：{}", stderr.trim()));
        }
        if stdout.trim() != "true" {
            return Ok(RepoShape::NotGit);
        }
        let (code, stdout, stderr) = self.run(&["rev-parse", "--show-toplevel"])?;
        if code != 0 {
            return Err(format!(
                "git rev-parse --show-toplevel 失败：{}",
                stderr.trim()
            ));
        }
        let root = PathBuf::from(stdout.trim());
        let git_meta = root.join(".git");
        match std::fs::symlink_metadata(&git_meta) {
            Ok(meta) if meta.is_dir() => {}
            // `.git` 是文件 = worktree / submodule；视图内 git 会直接写真实 gitdir
            Ok(_) | Err(_) => return Ok(RepoShape::UnsupportedLayout),
        }
        let (code, stdout, _) = self.run(&["rev-parse", "--is-shallow-repository"])?;
        if code == 0 && stdout.trim() == "true" {
            return Ok(RepoShape::Shallow);
        }
        if root.join(".gitmodules").exists() {
            return Ok(RepoShape::Submodule);
        }
        Ok(RepoShape::Ready)
    }

    /// 真实仓库当前分支短名；detached HEAD 回 `None`。
    pub fn base_branch(&self) -> Result<Option<String>, String> {
        let (code, stdout, stderr) = self.run(&["symbolic-ref", "--short", "-q", "HEAD"])?;
        if code == 0 {
            return Ok(Some(stdout.trim().to_string()));
        }
        if stderr.trim().is_empty() {
            return Ok(None);
        }
        Err(format!("git symbolic-ref 失败：{}", stderr.trim()))
    }

    /// 真实仓库当前分支 tip；初始分支还没有提交时回 `None`。
    pub fn base_commit(&self) -> Result<Option<String>, String> {
        let (code, stdout, stderr) = self.run(&["rev-parse", "--verify", "-q", "HEAD"])?;
        if code == 0 {
            return Ok(Some(stdout.trim().to_string()));
        }
        if stderr.trim().is_empty() {
            return Ok(None);
        }
        Err(format!("git rev-parse HEAD 失败：{}", stderr.trim()))
    }

    /// 真实仓库的 LFS 对象目录。没有 LFS 时路径可能不存在，调用方按「没有可复制对象」处理。
    pub fn lfs_objects_path(&self) -> Result<PathBuf, String> {
        let (code, stdout, stderr) = self.run(&["rev-parse", "--git-path", "lfs/objects"])?;
        if code != 0 {
            return Err(format!(
                "git rev-parse --git-path lfs/objects 失败：{}",
                stderr.trim()
            ));
        }
        let raw = stdout.trim();
        if raw.is_empty() {
            return Ok(self.workspace.join(".git").join("lfs").join("objects"));
        }
        let path = PathBuf::from(raw);
        Ok(if path.is_absolute() {
            path
        } else {
            self.workspace.join(path)
        })
    }

    pub fn branch_refs(&self) -> Result<Vec<String>, String> {
        let (code, stdout, stderr) =
            self.run(&["for-each-ref", "--format=%(refname)", "refs/heads/"])?;
        if code != 0 {
            return Err(format!("git for-each-ref 失败：{}", stderr.trim()));
        }
        Ok(stdout
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_string)
            .collect())
    }

    pub fn check_ref_format(&self, branch: &str) -> Result<(), String> {
        let (code, _, stderr) = self.run(&["check-ref-format", "--branch", branch])?;
        if code == 0 {
            Ok(())
        } else {
            Err(if stderr.trim().is_empty() {
                format!("分支名 {branch} 不符合 git ref 规则")
            } else {
                stderr.trim().to_string()
            })
        }
    }

    /// 目标分支必须全新：不存在、且不与已有 ref 形成前缀冲突。
    fn target_conflict(&self, branch: &str, refs: &[String]) -> Option<PublishStateFailure> {
        let target = format!("refs/heads/{branch}");
        if refs.iter().any(|reference| reference == &target) {
            return Some(PublishStateFailure {
                reason: "branch-exists",
                message: format!("分支 {branch} 已存在；publish 只创建新分支"),
            });
        }
        if let Some(conflict) = refs.iter().find(|reference| {
            reference.starts_with(&format!("{target}/"))
                || target.starts_with(&format!("{reference}/"))
        }) {
            return Some(PublishStateFailure {
                reason: "ref-conflict",
                message: format!("分支 {branch} 与已有 ref {conflict} 前缀冲突"),
            });
        }
        None
    }

    pub fn suggest_branch(&self, owner: &str) -> Result<String, String> {
        let refs = self.branch_refs()?;
        let mut safe = String::new();
        for ch in owner.chars() {
            if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.') {
                safe.push(ch);
            } else {
                safe.push('-');
            }
            if safe.len() >= 48 {
                break;
            }
        }
        if safe.is_empty() {
            safe.push_str("session");
        }
        for suffix in 1..=999 {
            let candidate = if suffix == 1 {
                format!("overlay/{safe}")
            } else {
                format!("overlay/{safe}-{suffix}")
            };
            if self.check_ref_format(&candidate).is_err() {
                continue;
            }
            if self.target_conflict(&candidate, &refs).is_none() {
                return Ok(candidate);
            }
        }
        let fallback = format!("overlay/publish-{}", std::process::id());
        self.check_ref_format(&fallback)?;
        Ok(fallback)
    }

    pub fn validate_target(&self, branch: &str) -> Result<(), PublishStateFailure> {
        self.check_ref_format(branch)
            .map_err(|message| PublishStateFailure {
                reason: "invalid-branch-name",
                message,
            })?;
        let refs = self.branch_refs().map_err(|message| PublishStateFailure {
            reason: "error",
            message,
        })?;
        match self.target_conflict(branch, &refs) {
            Some(failure) => Err(failure),
            None => Ok(()),
        }
    }

    /// 只把 bundle 里的对象写进真实仓库；不创建 / 移动任何 ref。
    pub fn unbundle(&self, bundle: &Path) -> Result<(), String> {
        let file = bundle
            .to_str()
            .ok_or_else(|| "发布 bundle 路径不是 UTF-8".to_string())?;
        let (code, _, stderr) = self.run(&["bundle", "unbundle", file])?;
        if code != 0 {
            return Err(format!("git bundle unbundle 失败：{}", stderr.trim()));
        }
        Ok(())
    }

    pub fn object_exists(&self, object: &str) -> Result<bool, String> {
        let spec = format!("{object}^{{commit}}");
        let (code, _, stderr) = self.run(&["cat-file", "-e", &spec])?;
        if code == 0 {
            return Ok(true);
        }
        if stderr.trim().is_empty() {
            return Ok(false);
        }
        Err(format!("git cat-file 失败：{}", stderr.trim()))
    }

    /// 原子创建目标分支：`create` 要求 ref 不存在，失败时不创建 / 不移动 ref。
    pub fn create_ref_atomic(&self, branch: &str, commit: &str) -> Result<(), PublishStateFailure> {
        let target = format!("refs/heads/{branch}");
        let input = format!("create {target} {commit}\n");
        let (code, _, stderr) =
            self.run_stdin(&["update-ref", "--stdin"], &input)
                .map_err(|message| PublishStateFailure {
                    reason: "ref-create-failed",
                    message,
                })?;
        if code == 0 {
            return Ok(());
        }
        // 预检查之后仍失败只有两类：并发把 ref 建出来了，或文件/目录型前缀冲突。
        if let Ok(refs) = self.branch_refs() {
            if refs.iter().any(|reference| reference == &target) {
                return Err(PublishStateFailure {
                    reason: "branch-exists",
                    message: format!("分支 {branch} 已存在；publish 只创建新分支"),
                });
            }
            if let Some(conflict) = refs.iter().find(|reference| {
                reference.starts_with(&format!("{target}/"))
                    || target.starts_with(&format!("{reference}/"))
            }) {
                return Err(PublishStateFailure {
                    reason: "ref-conflict",
                    message: format!("分支 {branch} 与已有 ref {conflict} 前缀冲突"),
                });
            }
        }
        Err(PublishStateFailure {
            reason: "ref-create-failed",
            message: format!("git update-ref 创建 {branch} 失败：{}", stderr.trim()),
        })
    }

    pub fn ref_tip(&self, branch: &str) -> Result<Option<String>, String> {
        let target = format!("refs/heads/{branch}");
        let (code, stdout, stderr) = self.run(&["rev-parse", "--verify", "-q", &target])?;
        if code == 0 {
            return Ok(Some(stdout.trim().to_string()));
        }
        if stderr.trim().is_empty() {
            return Ok(None);
        }
        Err(format!("git rev-parse {target} 失败：{}", stderr.trim()))
    }
}

/// 业务失败（原因 + 可读说明），与执行错误分开。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublishStateFailure {
    pub reason: &'static str,
    pub message: String,
}

fn shape_blocked(shape: RepoShape) -> Option<PublishState> {
    let (reason, message) = match shape {
        RepoShape::Ready => return None,
        RepoShape::NotGit => ("not-a-git-workspace", "工作区不在 git 仓库内，无法发布"),
        RepoShape::UnsupportedLayout => (
            "unsupported-git-layout",
            "工作区的 .git 不是普通目录（worktree / submodule / bare），暂不支持发布",
        ),
        RepoShape::Shallow => ("shallow-repository", "浅克隆仓库暂不支持发布"),
        RepoShape::Submodule => ("submodule", "工作区包含子模块，暂不支持发布"),
    };
    Some(PublishState::blocked(reason, message))
}

/// 读取发布状态（specs/065 FR-002）。不写任何工作树 / index / ref。
pub fn state(view: &dyn PublishView, disk: &DiskGit, owner: &str) -> PublishState {
    let shape = match disk.repo_shape() {
        Ok(shape) => shape,
        Err(message) => return PublishState::blocked("error", message),
    };
    if let Some(blocked) = shape_blocked(shape) {
        return blocked;
    }
    let base_branch = match disk.base_branch() {
        Ok(branch) => branch,
        Err(message) => return PublishState::blocked("error", message),
    };
    let base_commit = match disk.base_commit() {
        Ok(commit) => commit,
        Err(message) => return PublishState::blocked("error", message),
    };
    let facts = match view.facts() {
        Ok(facts) => facts,
        Err(message) => return PublishState::blocked("view-unavailable", message),
    };
    let suggested = disk.suggest_branch(owner).ok();
    let Some(base_branch_name) = base_branch.clone() else {
        return PublishState::blocked_with(
            "detached-head",
            "真实仓库当前 HEAD 不在分支上，无法确定 base 分支",
            None,
            base_commit,
            facts.branch,
            facts.head,
            suggested,
            facts.uncommitted,
        );
    };
    let Some(view_branch) = facts.branch.clone() else {
        return PublishState::blocked_with(
            "detached-head",
            "视图当前 HEAD 不在分支上，无法确定要发布的分支",
            Some(base_branch_name),
            base_commit,
            None,
            facts.head,
            suggested,
            facts.uncommitted,
        );
    };
    if base_branch_name != view_branch {
        return PublishState::blocked_with(
            "branch-mismatch",
            format!(
                "base 当前分支是 {base_branch_name}，视图当前分支是 {view_branch}；两者必须同名"
            ),
            Some(base_branch_name),
            base_commit,
            Some(view_branch),
            facts.head,
            suggested,
            facts.uncommitted,
        );
    }
    let Some(view_commit) = facts.head.clone() else {
        return PublishState::blocked_with(
            "no-commits",
            "视图 HEAD 还没有提交，没有可发布的分支",
            Some(base_branch_name),
            base_commit,
            Some(view_branch),
            None,
            suggested,
            facts.uncommitted,
        );
    };
    PublishState::ready(
        base_branch_name,
        base_commit,
        view_branch,
        view_commit,
        suggested,
        facts.uncommitted,
    )
}

/// 执行发布：bundle → 解包对象 → 原子创建新 ref。不写工作树 / index / 当前分支。
pub fn publish(
    view: &dyn PublishView,
    disk: &DiskGit,
    owner: &str,
    branch: &str,
    bundle: &Path,
) -> PublishOutcome {
    let current = state(view, disk, owner);
    if current.kind != "ready" {
        return PublishOutcome::failure(current.reason.unwrap_or("error"), current.message);
    }
    if let Err(failure) = disk.validate_target(branch) {
        return PublishOutcome::failure(failure.reason, failure.message);
    }
    let commit = current.view_commit.clone().unwrap_or_default();
    let base = current.base_commit.as_deref();
    // 用状态检查时捕获的提交，而不是此刻的分支 ref：即使用户在弹框打开后又在视图里提交，
    // publish 也只同步确认时看到的那一颗 HEAD（目标 ref 与 bundle 内容保持一致）。
    if let Err(message) = view.bundle_create(bundle, &commit, base) {
        let _ = std::fs::remove_file(bundle);
        return PublishOutcome::failure("object-transfer-failed", message);
    }
    let result = (|| -> PublishOutcome {
        if let Err(message) = disk.unbundle(bundle) {
            return PublishOutcome::failure("object-transfer-failed", message);
        }
        match disk.object_exists(&commit) {
            Ok(true) => {}
            Ok(false) => {
                return PublishOutcome::failure(
                    "object-transfer-failed",
                    format!("bundle 解包后真实仓库里找不到提交 {commit}"),
                )
            }
            Err(message) => return PublishOutcome::failure("object-transfer-failed", message),
        }
        // LFS 对象按内容寻址单独存放，不在 git bundle 里。先补齐真实仓库缺失的对象，
        // 再做 ref 创建；这一步失败时目标 ref 仍不存在。
        let disk_lfs_objects = match disk.lfs_objects_path() {
            Ok(path) => path,
            Err(message) => return PublishOutcome::failure("object-transfer-failed", message),
        };
        if let Err(message) = view.copy_missing_lfs_objects(&disk_lfs_objects) {
            return PublishOutcome::failure("object-transfer-failed", message);
        }
        if let Err(failure) = disk.create_ref_atomic(branch, &commit) {
            return PublishOutcome::failure(failure.reason, failure.message);
        }
        match disk.ref_tip(branch) {
            Ok(Some(tip)) if tip == commit => PublishOutcome::success(branch, commit),
            Ok(_) => PublishOutcome::failure(
                "ref-create-failed",
                format!("分支 {branch} 创建后 tip 与视图 HEAD 不一致"),
            ),
            Err(message) => PublishOutcome::failure("ref-create-failed", message),
        }
    })();
    let _ = std::fs::remove_file(bundle);
    result
}

#[cfg(test)]
#[path = "work_view_publish_tests.rs"]
mod tests;
