//! The working tree's own facts: the folder the session is in, and
//! the branch that folder is on.
//!
//! The strip's state line says *where* the session is. The folder is
//! the session's project dir; the branch comes from the working
//! tree's own `HEAD`, read as a file — the reference implementation
//! reads it the same way, so a strip refresh costs one small read and
//! never a `git` subprocess.
//!
//! The branch is a reading, not a watch: Eve reads it when the
//! session opens and when a turn starts. A branch the operator
//! switches mid-turn shows up on the next turn, not the next frame.

use std::path::{Path, PathBuf};

/// The branch the working tree is on, or `None` when the folder is
/// not inside a repository.
///
/// `HEAD` names a branch (`ref: refs/heads/main`) or a commit (a
/// detached HEAD). A detached HEAD reads as `detached`, because a
/// commit id is not a branch name and printing one would be a
/// different fact.
pub(crate) fn branch(folder: &Path) -> Option<String> {
    let head = read_head(folder)?;
    let head = head.trim();
    if let Some(reference) = head.strip_prefix("ref: refs/heads/") {
        return Some(reference.to_string());
    }
    if head.is_empty() {
        return None;
    }
    Some("detached".to_string())
}

/// The folder as the strip shows it: the home directory becomes `~`,
/// so the path names the project without naming the account.
pub(crate) fn short_folder(folder: &Path) -> String {
    let text = folder.to_string_lossy().replace('\\', "/");
    let Some(home) = std::env::var_os("HOME") else {
        return text;
    };
    let home = PathBuf::from(home);
    if folder == home {
        return "~".to_string();
    }
    match folder.strip_prefix(&home) {
        Ok(rest) => {
            let rest = rest.to_string_lossy().replace('\\', "/");
            if rest.is_empty() {
                "~".to_string()
            } else {
                format!("~/{rest}")
            }
        }
        Err(_) => text,
    }
}

/// The repository's `HEAD` file, walking up from `folder`.
///
/// A worktree's `.git` is a file pointing at the real git directory,
/// so the walk follows that pointer rather than looking for a `HEAD`
/// beside it.
fn read_head(folder: &Path) -> Option<String> {
    let mut current = Some(folder);
    while let Some(dir) = current {
        let dot_git = dir.join(".git");
        if dot_git.is_dir() {
            return std::fs::read_to_string(dot_git.join("HEAD")).ok();
        }
        if dot_git.is_file() {
            let pointer = std::fs::read_to_string(&dot_git).ok()?;
            let target = pointer.trim().strip_prefix("gitdir:")?.trim();
            let git_dir = PathBuf::from(target);
            let git_dir = if git_dir.is_absolute() {
                git_dir
            } else {
                dir.join(git_dir)
            };
            return std::fs::read_to_string(git_dir.join("HEAD")).ok();
        }
        current = dir.parent();
    }
    None
}
