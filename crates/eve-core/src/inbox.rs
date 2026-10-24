//! A session's steer inbox: the channel a supervisor steers a running
//! session through.
//!
//! The session's own queue lives in the session's memory, so a
//! supervisor in another shell had no way to say anything to a run that
//! was already working. This is that way: an **append-only file in the
//! session root** that one process writes and the session reads.
//!
//! Four rules make it a channel rather than a file:
//!
//! - **The file is addressed, not shared.** One line is one message, and
//!   the line names the session it is for, so a root that holds more
//!   than one session does not hand a session another's message.
//! - **An append is atomic.** The writer opens the file for append and
//!   writes the whole line in one call, so two supervisors writing at
//!   once produce two whole lines and never half of one.
//! - **A torn tail is not a message.** Only a complete line is a
//!   message; a half-written one is left for the writer to finish, and
//!   the reader's offset does not move past it.
//! - **The journal is the receipt.** The inbox says what was *said*;
//!   the session's journal says what was *delivered*. A message is
//!   delivered once, and a session that restarts reads the journal to
//!   know which messages it has already delivered.
//!
//! The wire form of one line is deliberately dull:
//!
//! ```text
//! eve/steer-v0 <base64 text> <token> <session>
//! ```
//!
//! The text is base64 because a session id may contain a space and the
//! text may contain anything at all; base64 keeps the line's fields
//! unambiguous without an escaping scheme. The session id comes last
//! because it is the one field that may contain a space.

use crate::envelope::b64_decode;
use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// The schema tag every inbox line carries.
///
/// The tag travels in every line so a reader that meets a line it does
/// not understand can say *what* it did not understand rather than
/// guessing at a message.
pub const STEER_SCHEMA: &str = "eve/steer-v0";

/// The inbox file's name inside a session root.
///
/// The name is also what the quota ledger classifies (see
/// [`crate::quota::classify_name`]): the inbox is a core-managed file
/// in the session root, so it is accounted for like one.
pub const INBOX_FILE: &str = "steer.inbox";

/// The largest message text the inbox accepts, in bytes.
///
/// The bound is the plugin frame budget: a steer is an instruction, and
/// an instruction longer than a frame is a file the operator meant to
/// send somewhere else.
pub const MAX_MESSAGE_BYTES: usize = 64 * 1024;

/// The inbox file for a session root.
pub fn inbox_path(root: &Path) -> PathBuf {
    root.join(INBOX_FILE)
}

/// One message addressed to a session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SteerMessage {
    /// The delivery token: unique per message, and the receipt the
    /// session's journal keeps.
    pub token: String,
    /// The session this message is for.
    pub session: String,
    /// The text the supervisor wrote.
    pub text: String,
}

/// What can go wrong at the inbox.
#[derive(Debug)]
pub enum InboxError {
    /// The file could not be read or written.
    Io(std::io::Error),
    /// A message was refused before it was written.
    Refused(String),
}

impl std::fmt::Display for InboxError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error) => write!(f, "io: {error}"),
            Self::Refused(reason) => write!(f, "{reason}"),
        }
    }
}

impl std::error::Error for InboxError {}

impl From<std::io::Error> for InboxError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

/// Encodes one message as its wire line, without the newline.
///
/// The fields are fixed-width in the front and free-form at the back:
/// the schema, the base64 text and the token carry no spaces, so the
/// session id — the one field that may contain one — can be the rest
/// of the line.
fn encode_line(message: &SteerMessage) -> String {
    format!(
        "{STEER_SCHEMA} {} {} {}",
        crate::envelope::b64_encode(message.text.as_bytes()),
        message.token,
        message.session
    )
}

/// Decodes one wire line.
///
/// Returns `None` for a line this format does not describe. A line it
/// does not understand is not an error: the reader steps over it, so a
/// foreign line cannot wedge the channel.
fn decode_line(line: &str) -> Option<SteerMessage> {
    let mut parts = line.splitn(4, ' ');
    let schema = parts.next()?;
    if schema != STEER_SCHEMA {
        return None;
    }
    let text = parts.next()?;
    let token = parts.next()?;
    let session = parts.next()?;
    if token.is_empty() || session.is_empty() {
        return None;
    }
    let bytes = b64_decode(text)?;
    let text = String::from_utf8(bytes).ok()?;
    Some(SteerMessage {
        token: token.to_string(),
        session: session.to_string(),
        text,
    })
}

/// Appends one message to the inbox.
///
/// The append is one write of one whole line: the file is opened for
/// append, and the line is written in a single call, so a second
/// writer appending at the same moment produces a second whole line
/// rather than a half of one. A short write is refused rather than
/// retried, because a retry would split the line in two.
pub fn append(path: &Path, message: &SteerMessage) -> Result<(), InboxError> {
    if message.text.len() > MAX_MESSAGE_BYTES {
        return Err(InboxError::Refused(format!(
            "steer message is {} bytes; the inbox takes at most {MAX_MESSAGE_BYTES}",
            message.text.len()
        )));
    }
    if message.token.is_empty() || message.token.chars().any(char::is_whitespace) {
        return Err(InboxError::Refused(
            "steer token must be non-empty and carry no whitespace".to_string(),
        ));
    }
    if message.session.is_empty() {
        return Err(InboxError::Refused(
            "steer message needs a session".to_string(),
        ));
    }
    let mut line = encode_line(message);
    line.push('\n');
    let mut file = OpenOptions::new().append(true).create(true).open(path)?;
    let written = file.write(line.as_bytes())?;
    if written != line.len() {
        return Err(InboxError::Refused(format!(
            "steer message was not written whole ({written} of {} bytes)",
            line.len()
        )));
    }
    file.flush()?;
    Ok(())
}

/// Reads the messages from `offset`, and the offset just past them.
///
/// The offset is a byte offset into the file: the reader keeps it, and
/// the next read starts where the last one stopped. A file shorter than
/// the offset is read from its start instead — the inbox was replaced
/// under the reader, and the journal's receipt is what decides what was
/// already delivered, so re-reading is safe.
///
/// A line that is not complete — the tail of a write that is still in
/// flight — is left where it is: the offset stops before it, and the
/// next read picks it up once the writer has finished it.
pub fn read_from(path: &Path, offset: u64) -> Result<(Vec<SteerMessage>, u64), InboxError> {
    let mut file = match std::fs::File::open(path) {
        Ok(file) => file,
        // A root that has never been steered has no inbox: that is an
        // empty channel, not an error. The offset restarts, so an
        // inbox that comes back is read whole — and what was already
        // delivered is decided by the journal's receipt, not by the
        // file's shape.
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok((Vec::new(), 0));
        }
        Err(error) => return Err(error.into()),
    };
    let length = file.metadata()?.len();
    let start = if length < offset { 0 } else { offset };
    if length == start {
        return Ok((Vec::new(), start));
    }
    use std::io::Seek;
    file.seek(std::io::SeekFrom::Start(start))?;
    let mut buffer = Vec::with_capacity((length - start) as usize);
    file.read_to_end(&mut buffer)?;
    let mut messages = Vec::new();
    let mut consumed = 0usize;
    for line in buffer.split_inclusive(|byte| *byte == b'\n') {
        if !line.ends_with(b"\n") {
            // A torn tail: the writer is still writing it. Stop here
            // and let the next read see the whole line.
            break;
        }
        consumed += line.len();
        let text = String::from_utf8_lossy(line.strip_suffix(b"\n").unwrap_or(line));
        if let Some(message) = decode_line(&text) {
            messages.push(message);
        }
    }
    Ok((messages, start + consumed as u64))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("eve-inbox-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        dir
    }

    fn message(token: &str, session: &str, text: &str) -> SteerMessage {
        SteerMessage {
            token: token.to_string(),
            session: session.to_string(),
            text: text.to_string(),
        }
    }

    #[test]
    fn a_message_survives_the_round_trip() {
        let dir = scratch("round-trip");
        let path = inbox_path(&dir);
        append(
            &path,
            &message("t-1", "s-1", "stop and do the other thing instead"),
        )
        .expect("the message appends");
        let (messages, offset) = read_from(&path, 0).expect("the inbox reads");
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].token, "t-1");
        assert_eq!(messages[0].session, "s-1");
        assert_eq!(messages[0].text, "stop and do the other thing instead");
        assert!(offset > 0);
    }

    #[test]
    fn a_message_may_hold_anything_the_operator_typed() {
        let dir = scratch("anything");
        let path = inbox_path(&dir);
        let text = "line one\nline two\t\"quoted\" — and a space ";
        append(&path, &message("t-1", "s-1", text)).expect("the message appends");
        let (messages, _) = read_from(&path, 0).expect("the inbox reads");
        assert_eq!(messages[0].text, text);
    }

    #[test]
    fn a_session_id_may_hold_a_space() {
        let dir = scratch("space");
        let path = inbox_path(&dir);
        append(&path, &message("t-1", "a session", "hello")).expect("the message appends");
        let (messages, _) = read_from(&path, 0).expect("the inbox reads");
        assert_eq!(messages[0].session, "a session");
        assert_eq!(messages[0].text, "hello");
    }

    #[test]
    fn two_writes_are_two_whole_lines() {
        let dir = scratch("two");
        let path = inbox_path(&dir);
        append(&path, &message("t-1", "s-1", "first")).expect("the first appends");
        append(&path, &message("t-2", "s-1", "second")).expect("the second appends");
        let (messages, offset) = read_from(&path, 0).expect("the inbox reads");
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0].text, "first");
        assert_eq!(messages[1].text, "second");
        // The second read starts where the first stopped.
        let (again, _) = read_from(&path, offset).expect("the inbox reads again");
        assert!(again.is_empty(), "a read offset is a position, not a reset");
    }

    #[test]
    fn a_torn_tail_is_not_a_message() {
        let dir = scratch("torn");
        let path = inbox_path(&dir);
        append(&path, &message("t-1", "s-1", "whole")).expect("the message appends");
        // A writer caught mid-line: the bytes are there, the newline is
        // not.
        let mut file = OpenOptions::new()
            .append(true)
            .open(&path)
            .expect("the inbox opens");
        file.write_all(b"eve/steer-v0 aGVsbG8= t-2 s-1")
            .expect("the torn write");
        let (messages, offset) = read_from(&path, 0).expect("the inbox reads");
        assert_eq!(messages.len(), 1, "the torn tail is not a message yet");
        assert_eq!(messages[0].text, "whole");
        // The writer finishes the line; the next read sees it.
        let mut file = OpenOptions::new()
            .append(true)
            .open(&path)
            .expect("the inbox opens");
        file.write_all(b"\n").expect("the newline writes");
        let (more, _) = read_from(&path, offset).expect("the inbox reads again");
        assert_eq!(more.len(), 1);
        assert_eq!(more[0].text, "hello");
    }

    #[test]
    fn a_line_this_format_does_not_describe_is_stepped_over() {
        let dir = scratch("foreign");
        let path = inbox_path(&dir);
        std::fs::write(&path, b"not an inbox line at all\n").expect("the line writes");
        let (messages, offset) = read_from(&path, 0).expect("the inbox reads");
        assert!(messages.is_empty(), "a foreign line is not a message");
        assert!(offset > 0, "and it does not wedge the reader");
    }

    #[test]
    fn a_missing_inbox_is_an_empty_channel() {
        let dir = scratch("missing");
        let (messages, offset) = read_from(&inbox_path(&dir), 0).expect("the inbox reads");
        assert!(messages.is_empty());
        assert_eq!(offset, 0);
    }

    #[test]
    fn a_missing_inbox_restarts_the_offset() {
        // An inbox that has gone is read whole when it comes back: the
        // file's shape is not the receipt, the journal is.
        let dir = scratch("vanished");
        let path = inbox_path(&dir);
        append(&path, &message("t-1", "s-1", "first")).expect("the message appends");
        let (_, offset) = read_from(&path, 0).expect("the inbox reads");
        assert!(offset > 0);
        std::fs::remove_file(&path).expect("the inbox goes");
        let (messages, offset) = read_from(&path, offset).expect("the inbox reads");
        assert!(messages.is_empty(), "a missing inbox holds nothing");
        assert_eq!(offset, 0, "and the offset restarts");
    }

    #[test]
    fn a_replaced_inbox_is_read_from_its_start() {
        let dir = scratch("replaced");
        let path = inbox_path(&dir);
        append(&path, &message("t-1", "s-1", "first")).expect("the message appends");
        let (_, offset) = read_from(&path, 0).expect("the inbox reads");
        std::fs::write(&path, b"eve/steer-v0 aGk= t-9 s-1\n").expect("the file is replaced");
        let (messages, _) = read_from(&path, offset).expect("the inbox reads");
        assert_eq!(messages.len(), 1, "a shorter file is read whole");
        assert_eq!(messages[0].text, "hi");
    }

    #[test]
    fn an_oversized_message_is_refused_before_it_is_written() {
        let dir = scratch("oversized");
        let path = inbox_path(&dir);
        let text = "x".repeat(MAX_MESSAGE_BYTES + 1);
        let error =
            append(&path, &message("t-1", "s-1", &text)).expect_err("the message is refused");
        assert!(error.to_string().contains("at most"));
        assert!(!path.exists(), "a refused message writes nothing");
    }

    #[test]
    fn a_field_that_would_break_the_line_is_refused() {
        let dir = scratch("fields");
        let path = inbox_path(&dir);
        // The token carries the line's fields apart: whitespace in it
        // would make the line say something else.
        assert!(append(&path, &message("t 1", "s-1", "hi")).is_err());
        assert!(append(&path, &message("t-1\n", "s-1", "hi")).is_err());
        assert!(append(&path, &message("", "s-1", "hi")).is_err());
        // A message addressed to nobody is not a message.
        assert!(append(&path, &message("t-1", "", "hi")).is_err());
        assert!(!path.exists(), "a refused message writes nothing");
    }
}
