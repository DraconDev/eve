//! Credential-gated live matrix for the MiniMax plan model.
//!
//! Run with:
//!   EVE_LIVE_TEST=1 cargo test -p eve-cli --offline \
//!     --test live_minimax_plan -- --ignored
//!
//! The harness reads the MiniMax plan bearer read-only and sends only
//! synthetic prompts and files. A missing or rejected credential is a
//! failure here, not a silent skip: the goal contract requires the
//! live matrix, and the printed reason tells the operator what to fix.

use std::path::PathBuf;
use std::process::Command;

fn workspace_script() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|path| path.parent())
        .expect("the workspace root")
        .join("scripts")
        .join("minimax-plan-check.sh")
}

#[cfg(unix)]
#[test]
fn minimax_check_owns_only_its_private_run_directory() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    let scratch = eve_test_support::scratch::scratch("minimax-run-directory");
    let root = scratch.as_path();
    let parent = root.join("caller parent");
    fs::create_dir(&parent).expect("caller parent");
    let sentinel = parent.join("credentials.env");
    fs::write(&sentinel, "caller-owned").expect("caller sentinel");

    let auth = root.join("auth.json");
    fs::write(&auth, r#"{"minimax-coding-plan":{"key":"fixture-only"}}"#)
        .expect("synthetic auth file");
    let stub = root.join("stub");
    fs::write(
        &stub,
        r#"#!/usr/bin/env bash
parent=$(cd -- "$EVE_MINIMAX_CHECK_DIR" && pwd -P) || exit 70
[[ "$PWD" == "$parent"/eve-minimax-check.* ]] || exit 70
[[ "$EVE_CREDENTIALS_FILE" == "$PWD/credentials.env" && -f "$EVE_CREDENTIALS_FILE" ]] || exit 71
if [[ "$1" == auth ]]; then
    case "$FIXTURE_OUTCOME" in
        rejected) echo '401 Unauthorized'; exit 1 ;;
        failure) echo 'synthetic provider failure'; exit 1 ;;
    esac
else
    echo 'minimax-basic-ok'
fi
"#,
    )
    .expect("write stub");
    fs::set_permissions(&stub, fs::Permissions::from_mode(0o700)).expect("executable stub");

    for (outcome, status, marker) in [
        ("success", 0, "PASS S1"),
        ("missing", 3, "SKIP: no readable"),
        ("rejected", 3, "SKIP PROBE"),
        ("failure", 1, "FAIL PROBE"),
        ("keep", 0, "PASS S1"),
    ] {
        let mut command = Command::new("bash");
        command
            .arg(workspace_script())
            .arg("S1")
            .env("EVE_BIN", &stub)
            .env("EVE_MINIMAX_CHECK_DIR", &parent)
            .env("FIXTURE_OUTCOME", outcome)
            .env(
                "EVE_OPENCODE_AUTH_FILE",
                if outcome == "missing" {
                    root.join("missing.json")
                } else {
                    auth.clone()
                },
            )
            .env_remove("EVE_MINIMAX_CHECK_KEEP");
        if outcome == "keep" {
            command.env("EVE_MINIMAX_CHECK_KEEP", "1");
        }
        let output = command.output().expect("run the offline harness");
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.status.code(), Some(status), "{outcome}: {text}");
        assert!(text.contains(marker), "{outcome}: {text}");
        assert_eq!(fs::read_to_string(&sentinel).unwrap(), "caller-owned");
        let children: Vec<_> = fs::read_dir(&parent)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path != &sentinel)
            .collect();
        if outcome == "keep" {
            assert_eq!(children.len(), 1);
            let child = fs::canonicalize(&children[0]).expect("physical child path");
            assert!(text.contains(&format!("work dir: {}", child.display())));
            let store = children[0].join("credentials.env");
            assert_eq!(
                fs::metadata(&children[0]).unwrap().permissions().mode() & 0o777,
                0o700
            );
            assert_eq!(
                fs::metadata(&store).unwrap().permissions().mode() & 0o777,
                0o600
            );
            assert_eq!(fs::read(&store).unwrap(), b"");
        } else {
            assert!(children.is_empty(), "{outcome}: {children:?}");
        }
    }
}

#[test]
#[ignore = "requires EVE_LIVE_TEST=1 and a live MiniMax plan credential"]
fn live_minimax_plan_agentic_matrix() {
    if std::env::var("EVE_LIVE_TEST").as_deref() != Ok("1") {
        eprintln!("live matrix skipped: set EVE_LIVE_TEST=1 to opt in");
        return;
    }
    let script = workspace_script();
    assert!(
        script.is_file(),
        "the live harness exists: {}",
        script.display()
    );
    let output = Command::new("bash")
        .arg(&script)
        .env("EVE_BIN", env!("CARGO_BIN_EXE_eve"))
        .output()
        .expect("the harness runs");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    println!("{stdout}");
    eprintln!("{stderr}");
    assert!(
        output.status.success(),
        "the live matrix passed (stdout: {stdout}; stderr: {stderr})"
    );
    for scenario in ["PASS S1", "PASS S2", "PASS S3", "PASS R1", "PASS M1"] {
        assert!(
            stdout.contains(scenario),
            "the report records {scenario}: {stdout}"
        );
    }
}
