//! What stops a saved chat from opening, in words a person can act on.
//!
//! The journal refuses anything it cannot vouch for, and says so without
//! naming a file. That is right for the journal and a dead end for the
//! person reading it. This module looks again, read-only, only once an
//! open has failed or `eve doctor` asks, and names the file and a way on.

use std::path::{Path, PathBuf};

use eve_core::journal::{Journal, JournalError, ReplayItem};
use eve_core::quota::{classify_name, is_desktop_litter, is_project_folder};

/// The storage walk's own depth limit.
const MAX_DEPTH: usize = 16;

/// Words the browser companion knows each trouble by, in lower case.
pub(crate) const STRAY: &str = "is not one of eve's files";
pub(crate) const DAMAGED: &str = "chat's record is damaged";

/// One thing in the way of a saved chat.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Trouble {
    pub(crate) path: PathBuf,
    kind: Kind,
}

#[derive(Debug, PartialEq, Eq)]
enum Kind {
    /// A file Eve did not put there.
    Stray,
    /// A journal file that no longer reads back, with the reason.
    Damaged(String),
}

impl Trouble {
    /// The way on, as one sentence or two.
    pub(crate) fn detail(&self, root: &Path) -> String {
        match &self.kind {
            Kind::Stray => format!(
                "{} is not one of Eve's files, and Eve opens a chat only when it knows every file in its folder. Move it out of {} and try again.",
                self.path.display(),
                root.display()
            ),
            Kind::Damaged(reason) => {
                let mut text = format!(
                    "This chat's record is damaged in {} ({reason}). Eve left it as it is. A backup copy of that file would bring the chat back.",
                    self.path.display()
                );
                if let Some(next) = crate::session::free_sibling_root(root) {
                    text.push_str(&format!(
                        " To carry on in a new chat: eve chat '{}'",
                        next.display()
                    ));
                }
                text
            }
        }
    }
}

/// The failure with its cause and a way on, when one can be found.
pub(crate) fn explain(root: &Path, error: &str) -> String {
    // A busy lock or a full disk says enough already.
    if !error.contains("journal") {
        return error.to_string();
    }
    match trouble(root) {
        Some(trouble) => format!("{error}\n{}", trouble.detail(root)),
        None => error.to_string(),
    }
}

/// The first thing that would keep the chat in `root` from opening.
pub(crate) fn trouble(root: &Path) -> Option<Trouble> {
    stray(root, 0, false)
        .map(|path| Trouble {
            path,
            kind: Kind::Stray,
        })
        .or_else(|| damaged(&root.join("segments")))
}

/// The first entry the storage walk would refuse, by the walk's own rules.
fn stray(dir: &Path, depth: usize, in_assets: bool) -> Option<PathBuf> {
    if depth > MAX_DEPTH {
        return None;
    }
    let mut entries: Vec<_> = std::fs::read_dir(dir).ok()?.flatten().collect();
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for entry in entries {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let name = entry.file_name();
        let name = name.to_str();
        if depth == 0 && name.is_some_and(is_project_folder) {
            continue;
        }
        if kind.is_symlink() {
            return Some(entry.path());
        }
        if kind.is_dir() {
            let assets = depth == 0 && name == Some("assets");
            if let Some(found) = stray(&entry.path(), depth + 1, assets) {
                return Some(found);
            }
            continue;
        }
        if name
            .is_none_or(|name| !is_desktop_litter(name) && classify_name(name, in_assets).is_err())
        {
            return Some(entry.path());
        }
    }
    None
}

/// The first journal file that does not read back.
fn damaged(segments: &Path) -> Option<Trouble> {
    let mut paths: Vec<PathBuf> = std::fs::read_dir(segments)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("seg-") && name.ends_with(".evej"))
        })
        .collect();
    paths.sort();
    let last = paths.pop()?;
    let mut high = None;
    let refused = |path: &Path, error: JournalError| {
        Some(Trouble {
            path: path.to_path_buf(),
            kind: Kind::Damaged(error.to_string()),
        })
    };
    for path in &paths {
        let mut top = high;
        let read = Journal::replay_file_readonly(path, high, |item| {
            if let ReplayItem::Record(record) = item {
                top = Some(record.event().sequence);
            }
        });
        if let Err(error) = read {
            return refused(path, error);
        }
        high = top;
    }
    // Opening finishes or drops an incomplete last record by itself, so
    // only what it would refuse counts here.
    Journal::check_file(&last, high)
        .err()
        .and_then(|error| refused(&last, error))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root(name: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("eve-open-help-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("segments")).unwrap();
        root
    }

    #[test]
    fn a_stray_file_is_named_and_a_file_browsers_leftovers_are_not() {
        let root = root("stray");
        std::fs::create_dir_all(root.join("skills")).unwrap();
        std::fs::write(root.join("skills/any.md"), "x").unwrap();
        std::fs::write(root.join(".DS_Store"), "x").unwrap();
        assert_eq!(trouble(&root), None);
        std::fs::write(root.join("segments/notes.md"), "x").unwrap();
        let found = trouble(&root).unwrap();
        assert_eq!(found.path, root.join("segments/notes.md"));
        assert!(found.detail(&root).contains("Move it out"));
        let told = explain(&root, "corrupt journal: foreign file in session root");
        assert!(told.contains("notes.md"), "{told}");
        // Another kind of failure keeps its own words.
        assert_eq!(explain(&root, "lock held by 12"), "lock held by 12");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_damaged_record_is_named_with_a_way_on() {
        let root = root("damaged");
        std::fs::write(root.join("segments/seg-000001.evej"), "not a journal").unwrap();
        let found = trouble(&root).unwrap();
        assert_eq!(found.path, root.join("segments/seg-000001.evej"));
        let detail = found.detail(&root);
        assert!(detail.contains("damaged"), "{detail}");
        assert!(detail.contains("eve chat '"), "{detail}");
        std::fs::remove_dir_all(root).unwrap();
    }
}
