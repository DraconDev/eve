//! `eve events`: a session's journal as a machine-readable stream.
//!
//! A hundred headless workers with no way to say what they are doing
//! is a hundred processes to poll. This reads one session's durable
//! record and writes it as **one JSON object per event, one line each**
//! — the projection the frontend contract already sanctions, at a
//! transport a supervisor can consume.
//!
//! Four rules the rest of this file exists to keep:
//!
//! - **The journal is the truth.** Every line is a record the session
//!   actually holds; the stream is a projection of it, never a second
//!   one. The payload is base64, the encoding the journal itself uses.
//! - **The stream pages; it never pretends to be the whole.** The
//!   contract's replay is bounded, so a session with more events than
//!   one page holds is read in pages, each one after the last
//!   sequence of the one before. `--after` starts a consumer where it
//!   left off, which is how a supervisor catches up after a gap.
//! - **Reading creates nothing.** A session root that never ran is an
//!   empty stream, not an error and not a new journal.
//! - **The session id is the operator's to state.** There is no
//!   default: reading the wrong session's journal silently is worse
//!   than one more argument.

use eve_core::{Sequence, SessionId};
use eve_frontend::events_json::event_to_json;
use eve_frontend::headless::HeadlessRunner;
use std::path::PathBuf;

const USAGE: &str = "usage: eve events --dir <session-root> --session <id> [--after <sequence>]";

/// What one invocation of `eve events` is asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Plan {
    /// The session root. Its `segments/` subdirectory holds the
    /// journal — the same root `--session-root` names elsewhere, so
    /// the operator never repeats the layout.
    pub(crate) dir: PathBuf,
    /// The session to read.
    pub(crate) session: String,
    /// The sequence to read *after* — the resume point for a consumer
    /// that already holds a prefix.
    pub(crate) after: Option<u64>,
}

/// `eve events --dir <session-root> --session <id> [--after <seq>]`,
/// parsed without touching the filesystem. Every shape outside that
/// grammar is a usage error, so a mistyped flag can never be read as a
/// session root.
pub(crate) fn plan(args: &[String]) -> Result<Plan, String> {
    let mut dir: Option<String> = None;
    let mut session: Option<String> = None;
    let mut after: Option<u64> = None;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--dir" => {
                index += 1;
                let Some(root) = args.get(index) else {
                    return Err(format!("--dir needs a directory; {USAGE}"));
                };
                if dir.is_some() {
                    return Err(format!("--dir given twice; {USAGE}"));
                }
                dir = Some(root.clone());
            }
            "--session" => {
                index += 1;
                let Some(name) = args.get(index) else {
                    return Err(format!("--session needs an id; {USAGE}"));
                };
                if session.is_some() {
                    return Err(format!("--session given twice; {USAGE}"));
                }
                session = Some(name.clone());
            }
            "--after" => {
                index += 1;
                let Some(raw) = args.get(index) else {
                    return Err(format!("--after needs a sequence; {USAGE}"));
                };
                let value = raw
                    .parse::<u64>()
                    .map_err(|_| format!("--after needs a number; {USAGE}"))?;
                if value == 0 {
                    return Err(format!("--after needs a sequence above zero; {USAGE}"));
                }
                after = Some(value);
            }
            other if other.starts_with('-') => {
                return Err(format!("unknown events option {other:?}; {USAGE}"));
            }
            other => {
                return Err(format!("unexpected argument {other:?}; {USAGE}"));
            }
        }
        index += 1;
    }
    let Some(dir) = dir else {
        return Err(format!("--dir is required; {USAGE}"));
    };
    let Some(session) = session else {
        return Err(format!("--session is required; {USAGE}"));
    };
    // A session id the contract would refuse must be refused here too,
    // before a directory is touched.
    SessionId::new(session.clone())
        .map_err(|error| format!("--session {session:?} is not a usable id: {error}"))?;
    Ok(Plan {
        dir: PathBuf::from(dir),
        session,
        after,
    })
}

/// Writes the session's events, one JSON object per line, to stdout.
///
/// The replay is bounded, so this pages: it reads a page, writes it,
/// and asks for the next one after the last sequence it wrote. A
/// consumer that reads the whole stream sees every event, in order,
/// without the command ever holding the whole session in memory.
fn stream(plan: &Plan) -> Result<(), String> {
    let session_id = SessionId::new(plan.session.clone())
        .map_err(|error| format!("session id refused: {error}"))?;
    let segments = plan.dir.join("segments");
    // A root that never ran is an empty stream, not an error: a
    // supervisor polls a hundred roots and most of them may not have
    // started yet. The note on stderr says *which* root is empty, so
    // this is never a silent empty success — and it creates nothing.
    if !segments.exists() {
        eprintln!("events: no session at {} yet", plan.dir.display());
        return Ok(());
    }
    if !segments.is_dir() {
        return Err(format!("events: {} is not a directory", segments.display()));
    }
    let runner = HeadlessRunner::open(&segments, session_id, "eve-events")
        .map_err(|error| format!("events: open {}: {error}", segments.display()))?;
    let mut after = plan.after;
    loop {
        let cursor = match after {
            Some(value) => {
                Some(Sequence::new(value).map_err(|error| format!("--after refused: {error}"))?)
            }
            None => None,
        };
        let page = runner
            .replay(cursor)
            .map_err(|error| format!("events: read {}: {error}", segments.display()))?;
        let mut last = after;
        for event in &page.events {
            println!("{}", event_to_json(event));
            if event.sequence > 0 {
                last = Some(event.sequence);
            }
        }
        if !page.truncated {
            break;
        }
        // A truncated page with no forward progress would spin: stop
        // rather than loop, and let the consumer see what there was.
        if last == after {
            break;
        }
        after = last;
    }
    Ok(())
}

/// Entry point for `eve events`. Exit 0 is a stream read, 1 is a read
/// that failed, 2 is a refusal that read nothing.
pub(crate) fn run(args: Vec<String>) -> ! {
    let plan = match plan(&args) {
        Ok(plan) => plan,
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(2);
        }
    };
    match stream(&plan) {
        Ok(()) => std::process::exit(0),
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(list: &[&str]) -> Vec<String> {
        list.iter().map(|word| (*word).to_string()).collect()
    }

    #[test]
    fn a_plan_needs_a_root_and_a_session() {
        assert!(plan(&words(&[])).is_err());
        assert!(plan(&words(&["--dir"])).is_err());
        assert!(plan(&words(&["--dir", "r"])).is_err(), "no session");
        assert!(plan(&words(&["--session", "s"])).is_err(), "no root");
        assert!(plan(&words(&["--dir", "r", "--dir", "s"])).is_err());
        assert!(plan(&words(&["--dir", "r", "--session", "a", "--session", "b"])).is_err());
        assert!(plan(&words(&["--dir", "r", "--session"])).is_err());
        assert!(plan(&words(&["--dir", "r", "--after"])).is_err());
        assert!(plan(&words(&["--dir", "r", "--after", "0"])).is_err());
        assert!(plan(&words(&["--dir", "r", "--after", "x"])).is_err());
        assert!(plan(&words(&["--dir", "r", "--bogus"])).is_err());
        assert!(plan(&words(&["--dir", "r", "stray"])).is_err());
    }

    #[test]
    fn a_plan_takes_an_optional_cursor() {
        let parsed = plan(&words(&["--dir", "r", "--session", "s-1"])).expect("the plan parses");
        assert_eq!(parsed.dir, PathBuf::from("r"));
        assert_eq!(parsed.session, "s-1");
        assert_eq!(parsed.after, None);
        let full = plan(&words(&["--dir", "r", "--session", "s-1", "--after", "12"]))
            .expect("the plan parses");
        assert_eq!(full.session, "s-1");
        assert_eq!(full.after, Some(12));
    }

    #[test]
    fn an_unusable_session_id_refuses_before_a_directory_is_touched() {
        // A session id is printable ASCII without a quote or a
        // backslash; a space is ordinary, so the refused case is the
        // byte the contract refuses, not a word it dislikes.
        assert!(plan(&words(&["--dir", "r", "--session", "not a session"])).is_ok());
        assert!(plan(&words(&["--dir", "r", "--session", "bad\"id"])).is_err());
        assert!(plan(&words(&["--dir", "r", "--session", ""])).is_err());
    }
}
