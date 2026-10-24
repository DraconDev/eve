//! `eve events` through the shipped binary.
//!
//! The command exists for a supervisor that watches many sessions at
//! once, so what matters is not that it prints something — it is that
//! what it prints is **exactly the journal**, in order, with nothing
//! added and nothing dropped. Every assertion here is against the
//! journal's own bytes, not against a golden string: the expected
//! lines are computed from the same contract the command reads, so
//! the test fails if the command changes what it means by an event,
//! not merely if it changes how it spells one.
//!
//! The headless run that produces the journal is the shipped
//! `eve run --headless`, which uses a scripted provider: no network,
//! no credential, no model.

use eve_core::journal::ReplayItem;
use eve_core::SessionId;
use eve_frontend::events_json::event_to_json;
use eve_frontend::headless::HeadlessRunner;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

fn eve() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_eve"))
}

/// A private scratch directory per call.
fn scratch(name: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let attempt = COUNTER.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "eve-events-cli-{name}-{}-{attempt}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).expect("scratch root");
    path
}

/// One headless turn, journalled under `root`.
fn headless_run(cwd: &Path, root: &Path, session: &str) -> Output {
    let mut command = Command::new(eve());
    command
        .current_dir(cwd)
        .arg("run")
        .arg("--headless")
        .arg(root)
        .arg(session);
    command.env("EVE_CREDENTIALS_FILE", cwd.join("no-credentials.env"));
    command.output().expect("eve run --headless runs")
}

/// The stream, read the way a supervisor reads it.
fn events(cwd: &Path, root: &Path, session: &str, extra: &[&str]) -> Output {
    let mut command = Command::new(eve());
    command
        .current_dir(cwd)
        .arg("events")
        .arg("--dir")
        .arg(root)
        .arg("--session")
        .arg(session)
        .args(extra);
    command.env("EVE_CREDENTIALS_FILE", cwd.join("no-credentials.env"));
    command.output().expect("eve events runs")
}

fn stdout_of(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr_of(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// The journal's own record count, read without the frontend.
fn journal_records(root: &Path, session: &SessionId) -> usize {
    let mut count = 0usize;
    eve_core::segments::replay_session_dir(&root.join("segments"), session, |item| {
        if let ReplayItem::Record(_) = item {
            count += 1;
        }
        true
    })
    .expect("the journal reads");
    count
}

/// The lines a consumer would get from the contract's own projection.
fn contract_lines(root: &Path, session: &SessionId) -> Vec<String> {
    let runner = HeadlessRunner::open(&root.join("segments"), session.clone(), "eve-events-test")
        .expect("the session opens");
    runner
        .replay(None)
        .expect("the session replays")
        .events
        .iter()
        .map(event_to_json)
        .collect()
}

#[test]
fn a_headless_run_reads_back_as_one_json_object_per_line() {
    let dir = scratch("read-back");
    let root = dir.join("sess");
    std::fs::create_dir_all(&root).expect("the root exists");
    let run = headless_run(&dir, &root, "s-test");
    assert!(
        run.status.success(),
        "the headless run exits 0, stderr: {}",
        stderr_of(&run)
    );

    let output = events(&dir, &root, "s-test", &[]);
    assert!(
        output.status.success(),
        "the stream exits 0, stderr: {}",
        stderr_of(&output)
    );
    let text = stdout_of(&output);
    let lines: Vec<&str> = text.lines().collect();
    assert!(!lines.is_empty(), "the run journalled something: {text}");
    for line in &lines {
        assert!(
            line.starts_with('{') && line.ends_with('}'),
            "every line is one JSON object: {line}"
        );
        assert!(
            line.contains("\"schema\":\"eve/session-events-v0\""),
            "every line names its schema: {line}"
        );
        assert!(
            !line.contains('\n') && !line.contains('\t'),
            "a line never breaks: {line}"
        );
    }

    // The stream is the contract's projection, byte for byte: the
    // command adds nothing and drops nothing.
    let session = SessionId::new("s-test").expect("a usable id");
    assert_eq!(
        lines,
        contract_lines(&root, &session),
        "the stream is the contract's projection, exactly"
    );

    // And the stream is a view of the journal: one line per record.
    assert_eq!(
        lines.len(),
        journal_records(&root, &session),
        "one line per journalled record"
    );
}

#[test]
fn the_stream_holds_only_what_comes_after_the_sequence_it_is_given() {
    let dir = scratch("after");
    let root = dir.join("sess");
    std::fs::create_dir_all(&root).expect("the root exists");
    let run = headless_run(&dir, &root, "s-test");
    assert!(
        run.status.success(),
        "the headless run exits 0, stderr: {}",
        stderr_of(&run)
    );

    let whole = stdout_of(&events(&dir, &root, "s-test", &[]));
    let whole: Vec<&str> = whole.lines().collect();
    assert!(whole.len() >= 3, "the run journalled a few events");

    // The resync point: everything after the given sequence, and
    // nothing at or before it.
    let output = events(&dir, &root, "s-test", &["--after", "2"]);
    assert!(
        output.status.success(),
        "the stream exits 0, stderr: {}",
        stderr_of(&output)
    );
    let tail = stdout_of(&output);
    let tail: Vec<&str> = tail.lines().collect();
    assert_eq!(
        tail.len(),
        whole.len() - 2,
        "the tail is the whole minus its first two: {tail:?}"
    );
    assert_eq!(tail, &whole[2..], "the tail is the rest, in order");

    // A cursor past the end is an empty stream, not an error: the
    // supervisor has already seen everything.
    let output = events(&dir, &root, "s-test", &["--after", "999"]);
    assert!(
        output.status.success(),
        "a cursor past the end exits 0, stderr: {}",
        stderr_of(&output)
    );
    assert_eq!(stdout_of(&output), "", "and it says nothing");

    // A cursor of zero is refused: sequence zero is reserved, so it
    // cannot mean "from the beginning".
    let output = events(&dir, &root, "s-test", &["--after", "0"]);
    assert_eq!(output.status.code(), Some(2), "a zero cursor refuses");
}

#[test]
fn a_root_that_never_ran_is_an_empty_stream_and_stays_empty() {
    let dir = scratch("never-ran");
    let root = dir.join("sess");
    std::fs::create_dir_all(&root).expect("the root exists");

    let output = events(&dir, &root, "s-test", &[]);
    assert!(
        output.status.success(),
        "a root that never ran exits 0, stderr: {}",
        stderr_of(&output)
    );
    assert_eq!(stdout_of(&output), "", "and it says nothing");
    // Not a silent empty success: the note names the root that is
    // empty, so an operator can see which one has not started.
    assert!(
        stderr_of(&output).contains("sess"),
        "the note names the root: {}",
        stderr_of(&output)
    );

    // And reading created nothing: no journal, no segments directory.
    let entries: Vec<String> = std::fs::read_dir(&root)
        .expect("the root reads")
        .map(|entry| {
            entry
                .expect("an entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert!(
        entries.is_empty(),
        "reading wrote nothing into the root: {entries:?}"
    );
}

#[test]
fn a_refused_read_reads_nothing() {
    let dir = scratch("refused");
    let root = dir.join("sess");
    std::fs::create_dir_all(&root).expect("the root exists");

    // No session: the id is the operator's to state, so a missing one
    // is a refusal, not a guess.
    let output = events(&dir, &root, "s-test", &[]);
    assert!(output.status.success());

    let mut command = Command::new(eve());
    command
        .current_dir(&dir)
        .arg("events")
        .arg("--dir")
        .arg(&root);
    command.env("EVE_CREDENTIALS_FILE", dir.join("no-credentials.env"));
    let output = command.output().expect("eve events runs");
    assert_eq!(output.status.code(), Some(2), "a missing session refuses");
    assert!(
        stderr_of(&output).contains("--session is required"),
        "the refusal says what is missing: {}",
        stderr_of(&output)
    );
    assert_eq!(stdout_of(&output), "", "a refusal writes no stream");

    // A session id the contract would refuse is refused here too: the
    // contract refuses a quote or a backslash, not a space.
    let output = events(&dir, &root, "bad\"id", &[]);
    assert_eq!(output.status.code(), Some(2), "a bad session id refuses");
    assert_eq!(stdout_of(&output), "", "a refusal writes no stream");
}
