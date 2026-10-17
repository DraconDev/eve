//! `eve tui` at the process boundary: the retired-notice contract.
//!
//! The terminal surface is gone; the name stays so the operator who
//! types it gets guidance instead of an "unknown command" wall. What
//! cannot be asserted anywhere but here is what the binary does with
//! the name: whether it exits non-zero without touching a terminal,
//! whether it names the replacements, and whether the notice stays
//! free of escape sequences on a pipe.

use std::path::PathBuf;
use std::process::Command;

fn eve() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_eve"))
}

fn scratch() -> PathBuf {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let id = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("eve-retired-tui-cli-{}-{id}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("scratch dir");
    dir
}

/// The notice is the whole point of this test: a retired surface must
/// say so and stop, naming the commands that do work. Without the
/// check the run could enter raw mode (or fail deeper in), and the
/// worst outcome — escape sequences and cursor moves in a CI log —
/// is invisible until someone reads the log.
///
/// The ESC assertion is the part that actually bites: a message on
/// stderr is easy, and a clean stream with no escape byte is what
/// makes the notice trustworthy.
#[test]
fn tui_is_retired_and_writes_no_escape_sequences() {
    let dir = scratch();
    let output = Command::new(eve())
        .arg("tui")
        .arg(dir.join("sess"))
        .output()
        .expect("eve runs");

    assert_eq!(
        output.status.code(),
        Some(2),
        "a retired surface is a usage-grade refusal, not an attempt"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("retired"), "and it says why: {stderr:?}");
    for alternative in ["eve chat", "eve exec"] {
        assert!(
            stderr.contains(alternative),
            "naming {alternative} as the way to run now: {stderr:?}"
        );
    }
    assert!(
        !output.stderr.contains(&0x1b) && !output.stdout.contains(&0x1b),
        "no escape byte reaches a pipe or a log: stdout={:?} stderr={stderr:?}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(
        !dir.join("sess").exists(),
        "a refused command line writes no session root either: {}",
        dir.join("sess").display()
    );
}

/// `eve tui` takes an optional session root and nothing else. Extra
/// words are a usage error rather than a silently ignored tail, which
/// is the same rule every other single-argument command follows —
/// retired or not, the argv shape still holds.
#[test]
fn tui_takes_a_session_root_and_nothing_else() {
    let dir = scratch();
    let output = Command::new(eve())
        .args(["tui", "one", "two"])
        .current_dir(&dir)
        .output()
        .expect("eve runs");
    assert_eq!(
        output.status.code(),
        Some(2),
        "extra arguments are usage: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        !String::from_utf8_lossy(&output.stderr).is_empty(),
        "and the refusal is written down"
    );
}

/// A retirement nobody can find is not a retirement. `eve --help`
/// is the discovery path a renamed command has to appear on, and
/// the argv-only surface column is how the registry says where it
/// may run.
#[test]
fn the_tui_retirement_is_discoverable_from_help_and_the_registry() {
    let dir = scratch();
    let help = Command::new(eve())
        .arg("--help")
        .current_dir(&dir)
        .output()
        .expect("eve runs");
    let text = String::from_utf8_lossy(&help.stdout);
    assert!(text.contains("tui"), "help lists the tui command: {text}");
    assert!(
        text.to_lowercase().contains("retired"),
        "and marks it retired: {text}"
    );
    assert!(
        !text.contains("\u{1b}"),
        "and plain help stays free of escape bytes"
    );

    // The in-session surface refuses it before any dispatch: a terminal
    // cannot be opened from inside one, so `/tui` is the registry's
    // stated refusal rather than a silent no-op.
    let mut session = Command::new(eve());
    session
        .args([
            "exec",
            dir.join("sess").to_str().expect("path"),
            "--",
            "/tui",
        ])
        .current_dir(&dir)
        .env("EVE_CREDENTIALS_FILE", dir.join("no-credentials.env"));
    let typed = session.output().expect("eve runs");
    let refusal = String::from_utf8_lossy(&typed.stderr);
    assert!(
        refusal.contains("unavailable on session") && refusal.contains("eve subcommand"),
        "the session surface refuses an argv-only command by name: {refusal:?}"
    );
}
