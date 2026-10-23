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

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("eve-repo-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        dir
    }

    #[test]
    fn a_branch_is_read_from_head_without_a_git_subprocess() {
        let dir = scratch("branch");
        std::fs::create_dir_all(dir.join(".git")).expect("git dir");
        std::fs::write(dir.join(".git/HEAD"), "ref: refs/heads/feature/strip\n")
            .expect("HEAD writes");
        assert_eq!(branch(&dir).as_deref(), Some("feature/strip"));
    }

    #[test]
    fn a_detached_head_is_not_a_branch_name() {
        let dir = scratch("detached");
        std::fs::create_dir_all(dir.join(".git")).expect("git dir");
        std::fs::write(dir.join(".git/HEAD"), "9f2b1c4d\n").expect("HEAD writes");
        assert_eq!(branch(&dir).as_deref(), Some("detached"));
    }

    #[test]
    fn a_worktree_follows_its_gitdir_pointer() {
        let dir = scratch("worktree");
        let real = dir.join("repo.git");
        std::fs::create_dir_all(&real).expect("git dir");
        std::fs::write(real.join("HEAD"), "ref: refs/heads/main\n").expect("HEAD writes");
        std::fs::write(dir.join(".git"), "gitdir: repo.git\n").expect("pointer writes");
        assert_eq!(branch(&dir).as_deref(), Some("main"));
    }

    #[test]
    fn a_folder_outside_a_repository_has_no_branch() {
        let dir = scratch("plain");
        assert_eq!(branch(&dir), None);
    }

    #[test]
    fn the_home_directory_is_shortened() {
        let home = std::env::var_os("HOME").expect("a home");
        let home = PathBuf::from(home);
        assert_eq!(short_folder(&home), "~");
        assert_eq!(short_folder(&home.join("Dev/eve")), "~/Dev/eve");
        assert_eq!(short_folder(Path::new("/tmp/elsewhere")), "/tmp/elsewhere");
    }
}
