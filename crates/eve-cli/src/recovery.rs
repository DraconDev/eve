//! Record and reverse bounded text edits using the existing fs/edit tool.

use std::collections::VecDeque;
use std::path::Path;

const MAX_CONTEXT: usize = 4096;
const MAX_LIST: usize = 32;

pub(crate) struct EditReceipt {
    pub call: String,
    root: String,
    pub path: String,
    pub(crate) before: String,
    pub(crate) after: String,
}

pub(crate) struct EditProbe {
    receipt: EditReceipt,
    predicted: String,
}

impl EditProbe {
    /// A bounded overwrite can be reversed with a conditional fs/edit.
    /// A creation has no prior text image and must never be undone by
    /// replacing a file with an empty file.
    pub(crate) fn capture_write(root: &Path, call: &str, args: &[u8]) -> Option<Self> {
        let fields = eve_provider::parse_json(args).ok()?;
        let root = root.canonicalize().ok()?;
        let path = local_file(&root, fields.get("path")?.as_str()?).ok()?;
        let before = read_text(&root, &path).ok()?;
        let after = fields.get("content")?.as_str()?;
        if before.len() > MAX_CONTEXT
            || after.is_empty()
            || after.len() > MAX_CONTEXT
            || before == after
        {
            return None;
        }
        Some(Self {
            receipt: EditReceipt {
                call: call.into(),
                root: root.to_str()?.into(),
                path,
                before,
                after: after.into(),
            },
            predicted: after.into(),
        })
    }

    pub(crate) fn capture(root: &Path, call: &str, args: &[u8]) -> Option<Self> {
        let fields = eve_provider::parse_json(args).ok()?;
        let path = fields.get("path")?.as_str()?;
        let old = fields.get("expected")?.as_str()?;
        let new = fields.get("replacement")?.as_str()?;
        Self::capture_edit(root, call, path, old, new)
    }

    pub(crate) fn capture_edit(
        root: &Path,
        call: &str,
        path: &str,
        old: &str,
        new: &str,
    ) -> Option<Self> {
        let root = root.canonicalize().ok()?;
        let path = local_file(&root, path).ok()?;
        let before = read_text(&root, &path).ok()?;
        let at = unique_match(&before, old)?;
        if old == new {
            return None;
        }
        let end = at + old.len();
        let start_line = before[..at].rfind('\n').map_or(0, |index| index + 1);
        let end_line = before[end..]
            .find('\n')
            .map_or(before.len(), |index| end + index + 1);
        let after = format!("{}{new}{}", &before[start_line..at], &before[end..end_line]);
        let source = &before[start_line..end_line];
        if after.is_empty() || after.len() > MAX_CONTEXT || source.len() > MAX_CONTEXT {
            return None;
        }
        let predicted = format!("{}{after}{}", &before[..start_line], &before[end_line..]);
        Some(Self {
            receipt: EditReceipt {
                call: call.into(),
                root: root.to_str()?.into(),
                path,
                before: source.into(),
                after,
            },
            predicted,
        })
    }

    pub(crate) fn verify(self) -> Option<EditReceipt> {
        let root = Path::new(&self.receipt.root);
        let path = local_file(root, &self.receipt.path).ok()?;
        let current = read_text(root, &path).ok()?;
        (current == self.predicted).then_some(self.receipt)
    }
}

impl EditReceipt {
    pub(crate) fn encode(&self) -> String {
        use eve_provider::esc;
        format!(
            r#"{{"call":{},"root":{},"path":{},"before":{},"after":{}}}"#,
            esc(&self.call),
            esc(&self.root),
            esc(&self.path),
            esc(&self.before),
            esc(&self.after),
        )
    }

    pub(crate) fn decode(bytes: &[u8]) -> Option<Self> {
        let fields = eve_provider::parse_json(bytes).ok()?;
        let field = |key: &str| fields.get(key)?.as_str().map(str::to_owned);
        let record = Self {
            call: field("call")?,
            root: field("root")?,
            path: field("path")?,
            before: field("before")?,
            after: field("after")?,
        };
        (!record.after.is_empty()
            && record.after.len() <= MAX_CONTEXT
            && record.before.len() <= MAX_CONTEXT
            && record.before != record.after)
            .then_some(record)
    }

    pub(crate) fn preview(&self) -> String {
        eve_frontend::view::render_unified_diff(&self.path, &self.after, &self.before)
    }

    /// Builds a conditional inverse that the plugin checks again immediately
    /// before applying. Using the current file as the expected value also
    /// rejects changes made while the approval is open.
    pub(crate) fn inverse(&self, project: &Path) -> Result<Vec<u8>, String> {
        let root = project.canonicalize().map_err(|error| error.to_string())?;
        if root != Path::new(&self.root) {
            return Err("This edit belongs to a different project directory".into());
        }
        let path = local_file(&root, &self.path)?;
        let current = read_text(&root, &path)?;
        let at = unique_match(&current, &self.after).ok_or_else(overlap)?;
        let end = at + self.after.len();
        if (at > 0 && current.as_bytes()[at - 1] != b'\n')
            || (!self.after.ends_with('\n') && end != current.len())
        {
            return Err(overlap());
        }
        // A file too long to travel whole is anchored on the edited lines
        // alone. They were just shown to be unique, and the tool checks
        // them again before it writes.
        if current.len() > eve_fs::MAX_WRITE_BYTES {
            return Ok(format!(
                r#"{{"path":{},"expected":{},"replacement":{}}}"#,
                eve_provider::esc(&path),
                eve_provider::esc(&self.after),
                eve_provider::esc(&self.before),
            )
            .into_bytes());
        }
        let restored = format!("{}{}{}", &current[..at], self.before, &current[end..]);
        Ok(format!(
            r#"{{"path":{},"expected":{},"replacement":{}}}"#,
            eve_provider::esc(&path),
            eve_provider::esc(&current),
            eve_provider::esc(&restored),
        )
        .into_bytes())
    }
}

fn overlap() -> String {
    "Edited lines have changed or are ambiguous. Review the recorded inverse and resolve it manually.".into()
}

fn unique_match(text: &str, needle: &str) -> Option<usize> {
    if needle.is_empty() {
        return None;
    }
    let at = text.find(needle)?;
    // Byte windows catch overlapping occurrences too, just as fs/edit does.
    (!text.as_bytes()[at + 1..]
        .windows(needle.len())
        .any(|window| window == needle.as_bytes()))
    .then_some(at)
}

fn local_file(root: &Path, path: &str) -> Result<String, String> {
    let path = root.join(path);
    let canonical = path.canonicalize().map_err(|error| error.to_string())?;
    let relative = canonical
        .strip_prefix(root)
        .map_err(|_| "Edit target is outside the project")?;
    if path != canonical
        || relative.components().any(|part| {
            part.as_os_str() == ".git"
                || part.as_os_str() == ".eve-chat"
                || part
                    .as_os_str()
                    .to_str()
                    .is_none_or(crate::session::is_secret_file_name)
        })
    {
        return Err("Recovery needs a regular project path without symlinks".into());
    }
    relative
        .to_str()
        .map(str::to_owned)
        .ok_or_else(|| "Recovery path is not UTF-8".into())
}

fn read_text(root: &Path, path: &str) -> Result<String, String> {
    let bytes = eve_fs::read_edit_source(root, path).map_err(|error| error.message)?;
    if bytes.contains(&0) {
        return Err("Recovery needs a text file".into());
    }
    String::from_utf8(bytes).map_err(|_| "Recovery needs a UTF-8 text file".into())
}

pub(crate) fn read(
    segments: &Path,
    session: &eve_core::SessionId,
    selection: Option<&str>,
) -> Result<VecDeque<EditReceipt>, String> {
    use eve_core::journal::ReplayItem;
    let mut edits = VecDeque::new();
    let mut torn_tail = false;
    eve_core::segments::replay_session_dir(segments, session, |item| {
        match item {
            ReplayItem::RecoveredTail(_) => torn_tail = true,
            ReplayItem::Record(record) => {
                let event = record.event();
                if event.kind == eve_core::EventKind::Custom {
                    if let Some(body) = event
                        .payload
                        .strip_prefix(eve_loop::EDIT_RECEIPT_SCHEMA.as_bytes())
                        .and_then(|body| body.strip_prefix(b"\n"))
                    {
                        if let Some(receipt) = EditReceipt::decode(body) {
                            if selection.is_none_or(|call| receipt.call == call) {
                                if edits.len() == MAX_LIST {
                                    edits.pop_front();
                                }
                                edits.push_back(receipt);
                            }
                        }
                    }
                }
            }
        }
        true
    })
    .map_err(|error| error.to_string())?;
    if torn_tail {
        return Err("Journal has an incomplete tail. Repair it before recovering an edit.".into());
    }
    Ok(edits)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn receipt_round_trips_quoted_and_multibyte_text() {
        let receipt = EditReceipt {
            call: "call-1".into(),
            root: "/fixture".into(),
            path: "notes \"one\".txt".into(),
            before: "α\n".into(),
            after: "β\n".into(),
        };
        let decoded = EditReceipt::decode(receipt.encode().as_bytes()).unwrap();
        assert_eq!(decoded.path, receipt.path);
        assert_eq!(decoded.before, receipt.before);
        assert_eq!(decoded.after, receipt.after);
    }

    #[test]
    fn probe_requires_the_expected_file_transition_and_refuses_ambiguous_inverses() {
        let root = eve_test_support::scratch::scratch("eve-edit-receipt");
        let file = root.join("note.txt");
        std::fs::write(&file, "original\nsecond line\n").unwrap();
        let args = br#"{"path":"note.txt","expected":"original","replacement":"changed"}"#;
        assert!(EditProbe::capture(root.as_path(), "call-1", args)
            .unwrap()
            .verify()
            .is_none());
        let probe = EditProbe::capture(root.as_path(), "call-1", args).unwrap();
        std::fs::write(&file, "changed\nsecond line\n").unwrap();
        let recorded = probe.verify().unwrap();
        std::fs::write(&file, "changed\nsecond line\nchanged\n").unwrap();
        assert!(recorded
            .inverse(root.as_path())
            .unwrap_err()
            .contains("ambiguous"));
        std::fs::write(&file, "changed\noperator edit\n").unwrap();
        let args = recorded.inverse(root.as_path()).unwrap();
        let json = eve_provider::parse_json(&args).unwrap();
        assert_eq!(
            json.get("replacement").unwrap().as_str(),
            Some("original\noperator edit\n")
        );
    }

    #[test]
    fn an_edit_in_a_long_file_is_reversed_by_its_own_lines() {
        let root = eve_test_support::scratch::scratch("eve-edit-receipt-long");
        let file = root.join("long.txt");
        let filler = "filler\n".repeat(20_000);
        std::fs::write(&file, format!("{filler}original\n{filler}")).unwrap();
        let args = br#"{"path":"long.txt","expected":"original","replacement":"changed"}"#;
        let probe = EditProbe::capture(root.as_path(), "call-1", args).unwrap();
        std::fs::write(&file, format!("{filler}changed\n{filler}")).unwrap();
        let inverse = probe.verify().unwrap().inverse(root.as_path()).unwrap();
        assert!(inverse.len() < 200, "the whole file does not travel");
        eve_fs::dispatch(root.as_path(), "fs/edit", &inverse).unwrap();
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            format!("{filler}original\n{filler}")
        );
    }
}
