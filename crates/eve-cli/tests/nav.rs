//! EVE-35 CLI navigation: `eve list` and `eve resume --headless`
//! over scripted sessions. No sleeps; every run is fully scripted.

use std::path::PathBuf;
use std::process::Command;

fn eve() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_eve"))
}

fn root(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "eve-m35cli-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).unwrap();
    root
}

fn run_headless(root: &PathBuf, session: &str) {
    let run = Command::new(eve())
        .args(["run", "--headless"])
        .arg(root)
        .arg(session)
        .output()
        .expect("eve runs");
    assert!(
        run.status.success(),
        "run failed: {}",
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
fn list_shows_session_after_run() {
    let root = root("list");
    run_headless(&root, "s-navlist");
    let list = Command::new(eve())
        .args(["list"])
        .arg(root.join("segments"))
        .output()
        .expect("eve lists");
    assert!(
        list.status.success(),
        "list failed: {}",
        String::from_utf8_lossy(&list.stderr)
    );
    let out = String::from_utf8(list.stdout).expect("list output is text");
    assert_eq!(out.trim(), "s-navlist", "one session per line: {out:?}");
    let err = String::from_utf8(list.stderr).expect("stderr is text");
    assert!(err.contains("sessions=1"), "count on stderr: {err}");
    assert!(err.contains("skipped=0"), "clean set skips nothing: {err}");
}

#[test]
fn list_counts_strays_and_missing_dir_is_empty() {
    let root = root("stray");
    run_headless(&root, "s-stray");
    std::fs::write(root.join("segments").join("notes.txt"), b"stray").unwrap();
    let list = Command::new(eve())
        .args(["list"])
        .arg(root.join("segments"))
        .output()
        .expect("eve lists");
    assert!(list.status.success(), "strays are never fatal");
    let err = String::from_utf8(list.stderr).expect("stderr is text");
    assert!(err.contains("skipped=1"), "stray counted: {err}");

    let missing = Command::new(eve())
        .args(["list"])
        .arg(root.join("no-such-dir"))
        .output()
        .expect("eve lists");
    assert!(
        missing.status.success(),
        "missing dir is empty, not fatal: {}",
        String::from_utf8_lossy(&missing.stderr)
    );
    let err = String::from_utf8(missing.stderr).expect("stderr is text");
    assert!(err.contains("sessions=0"), "nothing to resume: {err}");
}

#[test]
fn resume_continues_existing_session_and_refuses_empty() {
    let root = root("resume");
    run_headless(&root, "s-resume");
    let resume = Command::new(eve())
        .args(["resume", "--headless"])
        .arg(&root)
        .arg("s-resume")
        .output()
        .expect("eve resumes");
    assert!(
        resume.status.success(),
        "resume failed: {}",
        String::from_utf8_lossy(&resume.stderr)
    );
    let stdout = String::from_utf8(resume.stdout).expect("resume output is text");
    assert!(
        stdout.contains("outcome=Some(Completed)"),
        "resumed run completes: {stdout}"
    );

    // History grew: two scripted runs journaled back to back.
    let replay = Command::new(eve())
        .args(["replay"])
        .arg(root.join("segments"))
        .arg("s-resume")
        .output()
        .expect("eve replays");
    let out = String::from_utf8(replay.stdout).expect("replay output is text");
    assert!(out.contains("high-water=10"), "two runs, ten facts: {out}");

    let empty = Command::new(eve())
        .args(["resume", "--headless"])
        .arg(&root)
        .arg("s-never-ran")
        .output()
        .expect("eve resumes");
    assert!(
        !empty.status.success(),
        "resuming nothing is an error, not a fresh session in disguise"
    );
}
