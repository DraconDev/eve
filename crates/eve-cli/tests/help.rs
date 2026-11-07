//! `eve <cmd> --help` tests (C11): a leading dash in a path position
//! is a flag, never a path. `--help` prints the command's usage and
//! exits 0; any other dash token is refused with exit 2; neither
//! mints a directory.

use std::path::PathBuf;
use std::process::Command;

fn eve() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_eve"))
}

fn scratch(tag: &str) -> PathBuf {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let id = SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    std::env::temp_dir().join(format!("eve-c11-help-{tag}-{}-{id}", std::process::id()))
}

/// `eve chat --help` prints chat's usage and mints nothing — the
/// defect as reported: it used to mint a `--help` directory.
#[test]
fn chat_help_prints_usage_and_mints_no_directory() {
    let dir = scratch("chat-help");
    std::fs::create_dir_all(&dir).unwrap();
    let out = Command::new(eve())
        .args(["chat", "--help"])
        .current_dir(&dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "chat --help exits 0: {out:?}");
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("eve [chat [session-root]]"),
        "chat's own usage line: {text:?}"
    );
    assert!(
        !dir.join("--help").exists(),
        "no --help directory was minted"
    );
    assert!(
        !dir.join(".eve-chat").exists(),
        "no default root was minted either"
    );
}

/// The rule is shared, not a chat special-case: `eve state --help`
/// prints state's usage and mints nothing.
#[test]
fn state_help_prints_usage_and_mints_no_directory() {
    let dir = scratch("state-help");
    std::fs::create_dir_all(&dir).unwrap();
    let out = Command::new(eve())
        .args(["state", "--help"])
        .current_dir(&dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "state --help exits 0: {out:?}");
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("eve state [session-root]"),
        "state's own usage line: {text:?}"
    );
    assert!(
        !dir.join("--help").exists(),
        "no --help directory was minted"
    );
}

/// Any other dash token in a path position is refused, not minted.
#[test]
fn chat_unknown_flag_is_refused_and_mints_no_directory() {
    let dir = scratch("chat-flag");
    std::fs::create_dir_all(&dir).unwrap();
    let out = Command::new(eve())
        .args(["chat", "--frobnicate"])
        .current_dir(&dir)
        .output()
        .unwrap();
    assert!(!out.status.success(), "an unknown flag exits non-zero");
    let text = String::from_utf8_lossy(&out.stderr);
    assert!(
        text.contains("unknown flag"),
        "the refusal names the token as a flag: {text:?}"
    );
    assert!(
        !dir.join("--frobnicate").exists(),
        "no --frobnicate directory was minted"
    );
}

/// The rule reaches the nested parsers' path positions too: a skill
/// install into `--help` answers with the install usage instead of
/// creating a `--help` skill root.
#[test]
fn skills_install_into_a_flag_is_refused_and_mints_no_directory() {
    let dir = scratch("skills-install");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    let out = Command::new(eve())
        .args(["skills", "install", "src", "--help"])
        .current_dir(&dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "install --help exits 0: {out:?}");
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("eve skills install"),
        "the install usage line: {text:?}"
    );
    assert!(
        !dir.join("--help").exists(),
        "no --help skill root was minted"
    );
}

/// Every per-command `--help` line is the grammar's own line: each
/// path-taking command answers `--help` with its usage, and the full
/// usage carries the same line, so the literals cannot drift apart.
#[test]
fn every_command_help_line_matches_the_full_usage() {
    let dir = scratch("usage-drift");
    std::fs::create_dir_all(&dir).unwrap();
    let full = Command::new(eve())
        .args(["chat", "--frobnicate"])
        .current_dir(&dir)
        .output()
        .unwrap();
    assert!(!full.status.success(), "an unknown flag exits non-zero");
    let full_text = String::from_utf8_lossy(&full.stderr).to_string();
    let cases: &[(&[&str], &str)] = &[
        (&["completion", "--help"], "eve completion <bash|zsh|fish>"),
        (&["chat", "--help"], "eve [chat [session-root]]"),
        (&["usage", "--help"], "eve usage [session-root]"),
        (&["state", "--help"], "eve state [session-root]"),
        (
            &["report", "--help"],
            "eve report [session-root] [--out <file>]",
        ),
        (
            &["replay", "--help", "some-session"],
            "eve replay <session-segments-dir> <session-id>",
        ),
        (
            &["run", "--headless", "--help"],
            "eve run --headless <session-root> [session-id]",
        ),
        (&["list", "--help"], "eve list <session-segments-dir>"),
        (
            &["resume", "--headless", "--help", "some-session"],
            "eve resume --headless <session-root> <session-id>",
        ),
        (&["eval", "run", "--help"], "eve eval run <fixtures-dir>"),
        (
            &["fanout", "--help", "1", "task"],
            "eve fanout <session-root> <workers> <task words...>",
        ),
        (
            &["skills", "list", "--help"],
            "eve skills list [skill-root]",
        ),
        (
            &["skills", "install", "--help"],
            "eve skills install <local-dir> [skill-root] [--replace]",
        ),
        (
            &["skills", "run", "s", "t", "--help"],
            "eve skills run <skill> <tool> [skill-root] [--params <json>] [--timeout <secs>]",
        ),
        (
            &["plugin", "new", "name", "--help"],
            "eve plugin new <name> <dir> [--lang rust|typescript|python]",
        ),
        (
            &["plugin", "dev", "--help"],
            "eve plugin dev [dir] [--watch]",
        ),
        (
            &["plugin", "trace", "--help", "frames"],
            "eve plugin trace <binary> <frames-file> [--timeout <secs>]",
        ),
    ];
    for (args, line) in cases {
        let out = Command::new(eve())
            .args(*args)
            .current_dir(&dir)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?} exits 0: {out:?}");
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(text.contains(line), "{args:?} prints its line: {text:?}");
        assert!(
            full_text.contains(line),
            "the full usage still carries {line:?}"
        );
    }
    assert!(
        !dir.join("--help").exists(),
        "no --help directory was minted by any of them"
    );
}
