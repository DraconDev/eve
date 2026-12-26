#![cfg(unix)]

use eve_core::{lock::SessionLock, segments::LockedSegmentWriter};
use eve_provider::JVal;
use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// One test at a time: a program started by one inherits, until it begins
/// running, the lock another is holding, and would keep it held.
fn alone() -> std::sync::MutexGuard<'static, ()> {
    static TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());
    TURN.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn standalone(root: &Path) -> PathBuf {
    let bin = root.join("install/bin");
    fs::create_dir_all(&bin).expect("isolated install");
    let eve = bin.join("eve");
    let source = env!("CARGO_BIN_EXE_eve");
    if fs::hard_link(source, &eve).is_err() {
        fs::copy(source, &eve).expect("install test binary");
    }
    eve
}

fn write_private(path: &Path, contents: &str, mode: u32) {
    fs::write(path, contents).expect("write fixture");
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("set fixture mode");
}

fn companions(eve: &Path) -> PathBuf {
    let bin = eve.parent().expect("bin directory");
    for name in ["eve-fs", "eve-bash", "eve-git", "git"] {
        write_private(
            &bin.join(name),
            "#!/bin/sh\n: > unexpected-process\n",
            0o700,
        );
    }
    bin.join("git")
}

fn doctor(eve: &Path, project: &Path, git: &Path, args: &[&str]) -> Output {
    Command::new(eve)
        .current_dir(project)
        .env_clear()
        .env("HOME", project)
        .env("EVE_CONFIG_FILE", project.join("user-config"))
        .env("EVE_PROJECT_CONFIG_FILE", project.join("project-config"))
        .env("EVE_CREDENTIALS_FILE", project.join("credentials"))
        .env("EVE_GIT_BINARY", git)
        .args(["doctor", "--format", "json"])
        .args(args)
        .output()
        .expect("run doctor")
}

fn report(output: &Output) -> JVal {
    let report = eve_provider::parse_json(&output.stdout).expect("one JSON report");
    assert_eq!(
        report.get("schema").and_then(JVal::as_str),
        Some("eve/doctor-v0")
    );
    report
}

fn row<'a>(report: &'a JVal, id: &str) -> &'a JVal {
    let Some(JVal::Arr(rows)) = report.get("checks") else {
        panic!("missing checks");
    };
    rows.iter()
        .find(|row| row.get("id").and_then(JVal::as_str) == Some(id))
        .expect("named check")
}

fn status<'a>(report: &'a JVal, id: &str) -> Option<&'a str> {
    row(report, id).get("status").and_then(JVal::as_str)
}

#[test]
fn doctor_checks_a_fresh_install_without_spawning_tools_or_creating_a_session() {
    let _turn = alone();
    let temp = eve_test_support::scratch::scratch("eve-doctor-clean");
    let project = temp.as_path();
    let eve = standalone(project);
    let git = companions(&eve);
    write_private(
        &project.join("credentials"),
        "EVE_PROVIDER_OPENAI_API_KEY=token-must-not-be-disclosed\n",
        0o600,
    );
    let output = doctor(&eve, project, &git, &[]);
    assert!(output.status.success(), "{output:?}");
    assert!(!String::from_utf8_lossy(&output.stdout).contains("token-must-not-be-disclosed"));
    let report = report(&output);
    for id in [
        "git",
        "tool-fs",
        "tool-bash",
        "tool-git",
        "credentials",
        "session-lock",
    ] {
        assert_eq!(status(&report, id), Some("ok"), "{id}");
    }
    assert_eq!(status(&report, "terminal"), Some("note"));
    assert!(!project.join(".eve-chat").exists());
    assert!(!project.join("unexpected-process").exists());

    let output = doctor(&eve, project, &git, &["--require-terminal"]);
    assert_eq!(output.status.code(), Some(1));
    let report = self::report(&output);
    assert_eq!(status(&report, "terminal"), Some("error"));
}

#[test]
fn doctor_aggregates_startup_failures_and_redacts_bad_config_content() {
    let _turn = alone();
    let temp = eve_test_support::scratch::scratch("eve-doctor-broken");
    let project = temp.as_path();
    let eve = standalone(project);
    write_private(
        &project.join("user-config"),
        "secret-canary-key = secret-canary-value\n",
        0o600,
    );
    write_private(&project.join("credentials"), "a malformed secret\n", 0o600);
    let output = doctor(&eve, project, &project.join("missing-git"), &[]);
    assert_eq!(output.status.code(), Some(1));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        !stdout.contains("secret-canary") && !stdout.contains("a malformed secret"),
        "{stdout}"
    );
    let report = report(&output);
    for id in [
        "git",
        "tool-fs",
        "tool-bash",
        "tool-git",
        "credentials",
        "user-config",
    ] {
        assert_eq!(status(&report, id), Some("error"), "{id}");
    }
    assert!(!project.join(".eve-chat").exists());

    let root = project.join("broken-session");
    fs::create_dir(&root).expect("session directory");
    fs::write(root.join("segments"), b"regular file").expect("block journal directory");
    let output = doctor(
        &eve,
        project,
        &project.join("missing-git"),
        &["--session-root", root.to_str().expect("session path")],
    );
    assert_eq!(output.status.code(), Some(1));
    let report = self::report(&output);
    assert_eq!(status(&report, "session-lock"), Some("error"));
    assert!(!root.join("segments.lock").exists());
}

#[test]
fn doctor_reports_live_writer_locks_and_leaves_owner_records_intact() {
    let _turn = alone();
    let temp = eve_test_support::scratch::scratch("eve-doctor-lock");
    let project = temp.as_path();
    let eve = standalone(project);
    let git = companions(&eve);
    let session = project.join("existing");
    fs::create_dir(&session).expect("session directory");
    let mut guards = Vec::new();
    let mut owner_records = Vec::new();
    for name in ["segments", "goals"] {
        let path = LockedSegmentWriter::lock_path(&session.join(name));
        let lock = SessionLock::acquire(path.clone()).expect("hold existing journal lock");
        let before = fs::read(&path).expect("snapshot owner");
        guards.push(lock);
        owner_records.push((path, before));
    }
    let args = ["--session-root", session.to_str().expect("session path")];
    let output = doctor(&eve, project, &git, &args);
    assert_eq!(output.status.code(), Some(1));
    let report = report(&output);
    for id in ["session-lock", "goal-lock"] {
        assert_eq!(status(&report, id), Some("error"), "{id}");
    }

    drop(guards);
    let output = doctor(&eve, project, &git, &args);
    assert!(output.status.success(), "{output:?}");
    for (path, before) in owner_records {
        assert_eq!(fs::read(&path).expect("owner record"), before);
    }
    assert!(!session.join("segments").exists() && !session.join("goals").exists());
}

/// A chat that will not open is named with its file, whichever of the
/// project's chats it is; only the one in question makes Eve unready.
#[test]
fn a_chat_that_will_not_open_is_named() {
    let _turn = alone();
    let root = std::env::temp_dir().join(format!("eve-doctor-files-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let project = root.join("project");
    for chat in [".eve-chat", ".eve-chat-1"] {
        fs::create_dir_all(project.join(chat).join("segments")).expect("chat folder");
    }
    let eve = standalone(&root);
    let git = companions(&eve);
    let files = |args: &[&str]| -> Vec<(String, String)> {
        let report = report(&doctor(&eve, &project, &git, args));
        let Some(JVal::Arr(checks)) = report.get("checks") else {
            panic!("checks listed");
        };
        let field = |check: &JVal, key| {
            check
                .get(key)
                .and_then(JVal::as_str)
                .unwrap_or_default()
                .to_string()
        };
        checks
            .iter()
            .filter(|check| field(check, "id") == "session-files")
            .map(|check| (field(check, "status"), field(check, "detail")))
            .collect()
    };
    assert!(files(&[]).is_empty());
    fs::write(project.join(".eve-chat-1/segments/seg-000001.evej"), "junk").expect("damage");
    let found = files(&[]);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].0, "note");
    assert!(found[0].1.contains("seg-000001.evej"), "{found:?}");
    assert!(files(&["--session-root", ".eve-chat"]).is_empty());
    fs::write(project.join(".eve-chat/notes.md"), "mine").expect("stray");
    let found = files(&["--session-root", ".eve-chat"]);
    assert_eq!(found[0].0, "error");
    assert!(found[0].1.contains("notes.md"), "{found:?}");
    fs::remove_dir_all(root).expect("remove fixture");
}
