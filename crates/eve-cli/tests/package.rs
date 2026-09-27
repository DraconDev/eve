//! EVE-43 gate: local packaged-artifact smoke on the build host.
//! Runs `dist/package.sh` (debug profile) into a temp dir, then
//! `dist/smoke.sh` (checksums, version probe, WASM preamble,
//! notices coverage, cargo-install channel). Linux-only: other
//! platforms are explicitly unvalidated (see the design doc).

#![cfg(target_os = "linux")]

use std::path::PathBuf;
use std::process::Command;
use std::sync::Mutex;

// Both tests drive `dist/package.sh` against the shared
// `target/` tree, so they serialize here; the lock is
// poison-tolerant so one failure still reports once.
static DIST_LOCK: Mutex<()> = Mutex::new(());

fn lock_dist() -> std::sync::MutexGuard<'static, ()> {
    DIST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

fn repo_root() -> PathBuf {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest
        .parent()
        .and_then(|p| p.parent())
        .expect("crates/eve-cli layout")
        .to_path_buf()
}

fn run(script: &str, arg: &str) {
    let status = Command::new(script)
        .arg(arg)
        .current_dir(repo_root())
        .status()
        .unwrap_or_else(|e| panic!("failed to run {script}: {e}"));
    assert!(status.success(), "{script} exited {status}");
}

#[test]
fn packaged_artifacts_smoke() {
    let _guard = lock_dist();
    let out = std::env::temp_dir().join(format!(
        "eve-dist-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_secs()
    ));
    std::fs::create_dir_all(&out).expect("temp out dir");
    let out_str = out.to_str().expect("utf8 temp dir").to_string();

    let root = repo_root();
    let package = root.join("dist/package.sh");
    let smoke = root.join("dist/smoke.sh");
    run(package.to_str().unwrap(), &out_str);
    run(smoke.to_str().unwrap(), &out_str);

    // Manifest honesty: the stamped target is this host, validated.
    let target = String::from_utf8(
        Command::new("rustc")
            .args(["-vV"])
            .output()
            .expect("rustc")
            .stdout,
    )
    .expect("utf8")
    .lines()
    .find_map(|l| l.strip_prefix("host: ").map(str::to_string))
    .expect("host triple");
    let entries: Vec<_> = std::fs::read_dir(&out)
        .expect("read out")
        .map(|e| e.expect("entry").file_name())
        .collect();
    assert!(
        entries
            .iter()
            .any(|n| n.to_string_lossy().ends_with(".tar.gz")),
        "tarballs present: {entries:?}"
    );
    // Target-stamped native tarball exists for THIS host only —
    // no other triple is claimed as validated.
    assert!(
        entries
            .iter()
            .any(|n| n.to_string_lossy().contains(&format!("-{target}.tar.gz"))),
        "native tarball stamped {target}: {entries:?}"
    );

    std::fs::remove_dir_all(&out).ok();
}

#[test]
fn stale_wasm_artifact_fails_closed() {
    let _guard = lock_dist();
    let root = repo_root();
    // Provenance: an ambiguous guest artifact must never ship
    // silently. The double-dash plant is not a name `cargo
    // clean -p` recognizes, so it survives the clean rebuild:
    // first-sorted selection ships something unproven (red)
    // while the uniqueness check refuses (green). Cleanup runs
    // before asserting so a red run cannot poison later runs.
    let stale_dir = root.join("target/debug/build/eve-plugin-wasm--staleprobe/out");
    std::fs::create_dir_all(&stale_dir).expect("plant stale dir");
    std::fs::write(
        stale_dir.join("eve-guest-fixture.wasm"),
        b"stale-fixture-not-a-component",
    )
    .expect("plant stale wasm");
    let out = std::env::temp_dir().join(format!(
        "eve-dist-stale-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ));
    std::fs::create_dir_all(&out).expect("temp out dir");
    let status = Command::new(root.join("dist/package.sh"))
        .arg(out.to_str().expect("utf8 temp dir"))
        .current_dir(&root)
        .status()
        .expect("run package.sh");
    std::fs::remove_dir_all(stale_dir.parent().expect("plant parent")).ok();
    std::fs::remove_dir_all(&out).ok();
    assert!(
        !status.success(),
        "packaging with an ambiguous guest artifact must fail, exited {status}"
    );
}
