//! `eve cmd` through the shipped binary.
//!
//! The command is a supervisor's channel for *control* into a session
//! that is already running: the session's own command language, sent
//! from another shell. What matters is not that it prints something —
//! it is that what it writes is **exactly one addressed command**, in a
//! form the session can read without guessing. Every assertion here is
//! against the inbox's own bytes, read through the same contract the
//! session reads, so the test fails if the command changes what it
//! means by a command, not merely how it spells one.
//!
//! The command inbox is a **separate file** from the steer inbox, and
//! the last fixture here is the point of that: a prompt written into
//! the steer inbox is not a command, and a command written into the
//! command inbox is not a prompt. One must not be able to smuggle the
//! other.

use eve_core::inbox::{self, InboxMessage};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn eve() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_eve"))
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("eve-cmd-cli-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch dir");
    dir
}

fn cmd(dir: &Path, args: &[&str]) -> Output {
    Command::new(eve())
        .current_dir(dir)
        .arg("cmd")
        .args(args)
        .output()
        .expect("eve cmd runs")
}

fn stdout_of(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr_of(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// The commands the inbox holds, read the way the session reads them.
fn commands(root: &Path) -> Vec<InboxMessage> {
    let (messages, _) =
        inbox::read_commands_from(&root.join(inbox::COMMAND_FILE), 0).expect("the inbox reads");
    messages
}

#[test]
fn a_command_writes_one_addressed_command() {
    let dir = scratch("one");
    let root = dir.join("session");
    std::fs::create_dir_all(&root).expect("the root exists");
    let root_arg = root.display().to_string();

    let output = cmd(
        &dir,
        &["--dir", &root_arg, "--session", "s-1", "/fork", "2"],
    );
    assert!(
        output.status.success(),
        "the command succeeds: {}",
        stderr_of(&output)
    );
    assert!(
        stdout_of(&output).contains("queued for session s-1"),
        "the command says what it did: {}",
        stdout_of(&output)
    );

    let held = commands(&root);
    assert_eq!(held.len(), 1, "one command is in the inbox: {held:?}");
    assert_eq!(held[0].session, "s-1", "the command is addressed");
    assert_eq!(held[0].text, "/fork 2", "the command is the line");
    assert!(!held[0].token.is_empty(), "the command carries a receipt");
}

#[test]
fn two_commands_are_two_whole_commands() {
    let dir = scratch("two");
    let root = dir.join("session");
    std::fs::create_dir_all(&root).expect("the root exists");
    let root_arg = root.display().to_string();

    for line in ["/tree", "/checkpoint manual"] {
        let output = cmd(&dir, &["--dir", &root_arg, "--session", "s-1", line]);
        assert!(
            output.status.success(),
            "the command succeeds: {}",
            stderr_of(&output)
        );
    }
    let held = commands(&root);
    assert_eq!(held.len(), 2, "both commands are in the inbox: {held:?}");
    assert_ne!(
        held[0].token, held[1].token,
        "two commands never share a receipt"
    );
}

#[test]
fn a_command_without_a_command_is_refused() {
    let dir = scratch("empty");
    let root = dir.join("session");
    std::fs::create_dir_all(&root).expect("the root exists");
    let root_arg = root.display().to_string();

    let output = cmd(&dir, &["--dir", &root_arg, "--session", "s-1"]);
    assert!(
        !output.status.success(),
        "a command with nothing to run is refused: {}",
        stdout_of(&output)
    );
    assert!(
        !root.join(inbox::COMMAND_FILE).exists(),
        "a refused command writes nothing"
    );
}

#[test]
fn a_prompt_is_refused_before_anything_is_written() {
    let dir = scratch("prompt");
    let root = dir.join("session");
    std::fs::create_dir_all(&root).expect("the root exists");
    let root_arg = root.display().to_string();

    let output = cmd(
        &dir,
        &["--dir", &root_arg, "--session", "s-1", "stop", "that"],
    );
    assert!(
        !output.status.success(),
        "a prompt is not a command: {}",
        stdout_of(&output)
    );
    assert!(
        stderr_of(&output).contains("a prompt belongs to `eve steer`"),
        "the refusal points at the other door: {}",
        stderr_of(&output)
    );
    assert!(
        !root.join(inbox::COMMAND_FILE).exists(),
        "a refused command writes nothing"
    );
}

#[test]
fn a_command_addressed_to_another_session_is_left_alone() {
    let dir = scratch("addressed");
    let root = dir.join("session");
    std::fs::create_dir_all(&root).expect("the root exists");
    let root_arg = root.display().to_string();

    let output = cmd(&dir, &["--dir", &root_arg, "--session", "s-2", "/tree"]);
    assert!(output.status.success(), "the command is queued");
    let held = commands(&root);
    assert_eq!(held.len(), 1, "the command is in the inbox");
    assert_eq!(held[0].session, "s-2", "and it names its own session");
}

/// The two channels are separate files under separate schemas.
///
/// A prompt must not be able to smuggle a command, and a command must
/// not be able to pass as a prompt. This is the whole reason the
/// command inbox exists as its own file rather than as a mode of the
/// steer one.
#[test]
fn a_prompt_and_a_command_do_not_read_each_other() {
    let dir = scratch("separate");
    let root = dir.join("session");
    std::fs::create_dir_all(&root).expect("the root exists");
    let root_arg = root.display().to_string();

    let steered = Command::new(eve())
        .current_dir(&dir)
        .arg("steer")
        .args(["--dir", &root_arg, "--session", "s-1", "do it differently"])
        .output()
        .expect("eve steer runs");
    assert!(steered.status.success(), "the steer is queued");

    let output = cmd(&dir, &["--dir", &root_arg, "--session", "s-1", "/tree"]);
    assert!(output.status.success(), "the command is queued");

    // The command inbox holds the command, and only the command.
    let held = commands(&root);
    assert_eq!(held.len(), 1, "the command inbox holds one command");
    assert_eq!(held[0].text, "/tree");

    // The steer inbox holds the prompt, and only the prompt.
    let (prompts, _) = inbox::read_from(&root.join(inbox::INBOX_FILE), 0).expect("the inbox reads");
    assert_eq!(prompts.len(), 1, "the steer inbox holds one prompt");
    assert_eq!(prompts[0].text, "do it differently");
}
