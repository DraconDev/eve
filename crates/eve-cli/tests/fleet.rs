//! Fleet argv gate: `eve fleet run` runs N sessions under one
//! observer and persists text rows; `eve fleet status` renders the
//! same rows without touching a journal.

use std::path::{Path, PathBuf};
use std::process::Command;

fn eve() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_eve"))
}

fn scratch(name: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("eve-fleet-argv-test-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch dir");
    dir
}

fn run(args: &[&str], dir: &Path) -> (bool, String, String) {
    let _ = dir;
    let output = Command::new(eve()).args(args).output().expect("eve runs");
    (
        output.status.success(),
        String::from_utf8(output.stdout).expect("stdout is text"),
        String::from_utf8(output.stderr).expect("stderr is text"),
    )
}

#[test]
fn fleet_run_renders_one_row_per_session_and_status_replays_them() {
    let dir = scratch("rows").join("fleet");
    let dir_arg = dir.display().to_string();
    let (ok, stdout, stderr) = run(
        &["fleet", "run", "--dir", &dir_arg, "--sessions", "3"],
        &dir,
    );
    assert!(ok, "fleet run succeeds: {stdout} {stderr}");
    for session in ["s-0", "s-1", "s-2"] {
        assert!(
            stdout.contains(&format!("{session} opened outcome=Completed")),
            "one row per session: {stdout}"
        );
    }
    // The smoke script settles one echo call per session.
    assert!(stdout.contains("settled=1"), "{stdout}");
    assert!(
        stdout.contains("fleet: 3/3 opened, 3 completed"),
        "{stdout}"
    );
    // Rows persist beside the session roots, and status replays the
    // same rows without running anything.
    assert!(dir.join("fleet-status.tsv").is_file(), "rows persist");
    let (ok, status_out, status_err) = run(&["fleet", "status", "--dir", &dir_arg], &dir);
    assert!(ok, "fleet status succeeds: {status_out} {status_err}");
    assert_eq!(status_out, stdout, "status replays the run rows");
}

#[test]
fn fleet_run_refuses_bad_counts_before_writing_anything() {
    let dir = scratch("refusals").join("fleet");
    let dir_arg = dir.display().to_string();
    for count in ["0", "65"] {
        let (ok, stdout, stderr) = run(
            &["fleet", "run", "--dir", &dir_arg, "--sessions", count],
            &dir,
        );
        assert!(!ok, "sessions={count} refuses: {stdout} {stderr}");
        assert!(stderr.contains("--sessions must be"), "{stderr}");
    }
    let (ok, _, stderr) = run(&["fleet", "run", "--sessions", "2"], &dir);
    assert!(!ok, "missing --dir refuses: {stderr}");
    let file = scratch("refusals").join("not-a-dir");
    std::fs::write(&file, b"x").expect("file fixture");
    let file_arg = file.display().to_string();
    let (ok, _, stderr) = run(&["fleet", "run", "--dir", &file_arg], &dir);
    assert!(!ok, "a file for --dir refuses: {stderr}");
    assert!(
        !dir.exists() || !dir.join("fleet-status.tsv").exists(),
        "a refused run writes nothing"
    );
}

#[test]
fn fleet_status_on_a_virgin_dir_fails_loudly() {
    let dir = scratch("virgin").join("fleet");
    std::fs::create_dir_all(&dir).expect("virgin dir");
    let dir_arg = dir.display().to_string();
    let (ok, stdout, stderr) = run(&["fleet", "status", "--dir", &dir_arg], &dir);
    assert!(!ok, "no run yet fails: {stdout} {stderr}");
    assert!(stderr.contains("fleet status: read"), "{stderr}");
}
