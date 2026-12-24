//! Production-path coverage for the coding loadout.
//!
//! This test deliberately launches the real `eve` executable. Keeping the
//! executable boundary here means the test exercises `ChatSession::open`,
//! production loadout activation, the provider adapter, the subprocess
//! supervisor, and the journal rather than a test-only session clone.

use eve_core::SessionId;
use eve_frontend::headless::HeadlessRunner;
use eve_loop::SessionPhase;
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const EVE_BIN: &str = env!("CARGO_BIN_EXE_eve");
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const PROCESS_TIMEOUT: Duration = Duration::from_secs(30);
const SERVER_DEADLINE: Duration = Duration::from_secs(45);

fn session_phases(root: &Path) -> Vec<SessionPhase> {
    let runner = HeadlessRunner::open(
        &root.join("segments"),
        SessionId::new("chat").expect("the production session id is valid"),
        "eve-phase-test",
    )
    .expect("the production session opens read-only");
    runner
        .replay(None)
        .expect("the production session replays")
        .events
        .iter()
        .filter_map(|event| SessionPhase::parse_payload(&event.payload))
        .collect()
}

#[test]
#[cfg(unix)]
fn final_json_distinguishes_partial_and_interrupted_provider_runs() {
    use eve_provider::{parse_json, JVal};

    ensure_loadout_binaries();
    let temp = TempDir::new("eve-exec-outcomes");
    let root = temp.path();
    let journal = root.join("session");
    fs::write(
        root.join("catalog-mock.json"),
        r#"{"ids":["mock-model"],"fetched_at":1,"source":"loopback"}"#,
    )
    .unwrap();
    let (endpoint, requests, server) = start_fixture_server(vec![
        text_response("partial answer").replace("\"stop\"", "\"length\""),
        text_response("later complete answer"),
        text_response("half a sent").replace("\"stop\"", "\"length\""),
    ]);
    let command_as = |endpoint: &str, format: &str| {
        let mut command = Command::new(EVE_BIN);
        command
            .current_dir(root)
            .args(["exec", "--format", format, "--session-root"])
            .args([journal.to_str().unwrap(), "--", "test provider outcomes"])
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", root)
            .env("EVE_CONFIG_FILE", root.join("config"))
            .env("EVE_CREDENTIALS_FILE", root.join("credentials"))
            .env("EVE_TRUST_FILE", root.join("trust"))
            .env("EVE_PROVIDER_MOCK_API_KEY", "loopback-key")
            .env("EVE_PROVIDER_MOCK_BASE_URL", endpoint)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    };
    let command = |endpoint: &str| command_as(endpoint, "final-json");
    let partial = command(&endpoint).output().unwrap();
    assert_eq!(partial.status.code(), Some(1), "{partial:?}");
    let partial = parse_json(&partial.stdout).unwrap();
    let field = |key| partial.get(key).and_then(JVal::as_str);
    assert_eq!(field("outcome"), Some("partial"));
    assert_eq!(field("reply"), Some("partial answer"));
    assert_eq!(field("provider"), Some("mock"));
    assert_eq!(field("model"), Some("mock-model"));
    assert_eq!(field("run_id"), Some("chat:1"));

    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let mut child = command(&format!("http://{}", listener.local_addr().unwrap()))
        .spawn()
        .unwrap();
    let deadline = Instant::now() + REQUEST_TIMEOUT;
    let mut stream = loop {
        match listener.accept() {
            Ok((stream, _)) => break stream,
            Err(error)
                if error.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < deadline =>
            {
                thread::sleep(Duration::from_millis(5));
            }
            Err(error) => {
                let _ = child.kill();
                let output = child.wait_with_output().unwrap();
                panic!("interrupted request did not connect: {error}: {output:?}");
            }
        }
    };
    stream.set_read_timeout(Some(REQUEST_TIMEOUT)).unwrap();
    read_http_request(&stream).unwrap();
    stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: 4096\r\n\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"interrupted suffix\"}}]}\n\n").unwrap();
    rustix::process::kill_process(
        rustix::process::Pid::from_child(&child),
        rustix::process::Signal::INT,
    )
    .unwrap();
    let deadline = Instant::now() + REQUEST_TIMEOUT;
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            let _ = child.kill();
            let output = child.wait_with_output().unwrap();
            panic!("interrupted exec failed to exit: {output:?}");
        }
        thread::sleep(Duration::from_millis(5));
    }
    let cancelled = child.wait_with_output().unwrap();
    assert_eq!(cancelled.status.code(), Some(1), "{cancelled:?}");
    let cancelled = parse_json(&cancelled.stdout).unwrap();
    assert_eq!(
        cancelled.get("outcome").and_then(JVal::as_str),
        Some("cancelled")
    );
    assert_eq!(cancelled.get("reply"), Some(&JVal::Null));
    assert_eq!(cancelled.get("event_start"), partial.get("event_end"));
    assert_ne!(cancelled.get("run_id"), partial.get("run_id"));

    let resumed = command(&endpoint).output().unwrap();
    assert_success("resume after SIGINT", &resumed);
    let resumed = parse_json(&resumed.stdout).unwrap();
    assert_eq!(
        resumed.get("outcome").and_then(JVal::as_str),
        Some("completed")
    );
    // Plain text says so too: the reply alone would pass for a whole one.
    let text = command_as(&endpoint, "text").output().unwrap();
    assert_eq!(text.status.code(), Some(1), "{text:?}");
    assert_eq!(text.stdout, b"half a sent\n");
    assert!(String::from_utf8_lossy(&text.stderr).contains("the reply is not complete"));
    assert_eq!(resumed.get("event_start"), cancelled.get("event_end"));
    server.join().unwrap().unwrap();
    let resumed_request = requests.try_iter().last().unwrap();
    assert!(resumed_request.contains("partial answer"));
    assert!(!resumed_request.contains("interrupted suffix"));
    assert_eq!(
        session_phases(&journal),
        [
            SessionPhase::Running,
            SessionPhase::Failed,
            SessionPhase::Running,
            SessionPhase::Failed,
            SessionPhase::Running,
            SessionPhase::Done,
            SessionPhase::Running,
            SessionPhase::Failed
        ]
    );
}

#[test]
fn coding_loadout_drives_edit_verification_replay_and_resume() {
    let installed: Vec<_> = ["EVE_SMOKE_NATIVE_BIN", "EVE_SMOKE_SOURCE_BIN"]
        .into_iter()
        .filter_map(std::env::var_os)
        .collect();
    if installed.is_empty() {
        ensure_loadout_binaries();
        coding_journey(Path::new(EVE_BIN));
    } else {
        for binary in installed {
            coding_journey(Path::new(&binary));
        }
    }
}

#[test]
fn a_direct_edit_is_recoverable_after_reopen_without_touching_the_index() {
    ensure_loadout_binaries();
    let temp = TempDir::new("eve-recover-direct-edit");
    let project = temp.path();
    let root = project.join("session");
    let home = project.join("home");
    fs::create_dir(&home).unwrap();
    let file = project.join("note.txt");
    fs::write(&file, "before\n").unwrap();
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .current_dir(project)
            .env("HOME", &home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args(args)
            .output()
            .unwrap();
        assert_success("Git fixture", &output);
    };
    git(&["init", "--quiet"]);
    git(&["add", "note.txt"]);
    let index = fs::read(project.join(".git/index")).unwrap();
    let run = |line: &str| {
        let output = Command::new(EVE_BIN)
            .current_dir(project)
            .env_clear()
            .env("HOME", &home)
            .env("PATH", std::env::var_os("PATH").unwrap())
            .args(["exec", "--session-root", root.to_str().unwrap(), "--", line])
            .output()
            .unwrap();
        assert_success(line, &output);
        String::from_utf8(output.stdout).unwrap()
    };
    run("/edit note.txt :: before :: after");
    assert_eq!(fs::read_to_string(&file).unwrap(), "after\n");
    assert!(run("/recover").contains("call-1  note.txt"));
    assert!(run("/recover preview call-1").contains("+before"));
    fs::write(&file, "after\nkept\n").unwrap();
    run("/recover apply call-1");
    assert_eq!(fs::read_to_string(&file).unwrap(), "before\nkept\n");
    assert_eq!(fs::read(project.join(".git/index")).unwrap(), index);
}

/// A whole task the way a model works through one: look, run a slow check
/// that fails, read why, fix it, see it pass, and keep going well past
/// what one window holds. Every limit that used to end such a task early
/// is crossed here through the real executable.
#[test]
#[cfg(unix)]
fn a_long_task_survives_slow_commands_failures_and_a_full_window() {
    use eve_provider::{parse_json, JVal};

    ensure_loadout_binaries();
    let temp = TempDir::new("eve-long-task");
    let root = temp.path();
    let project = root.join("project");
    fs::create_dir(&project).unwrap();
    fs::write(
        root.join("catalog-mock.json"),
        r#"{"ids":["mock-model"],"fetched_at":1,"source":"loopback"}"#,
    )
    .unwrap();
    fs::write(project.join("total.txt"), "41\n").unwrap();
    // The reason comes last, after far more output than one result keeps.
    fs::write(
        project.join("check.sh"),
        "i=0; while [ $i -lt 3000 ]; do echo \"case $i ok, nothing to see\"; i=$((i+1)); done\n\
         [ \"$(cat total.txt)\" = 42 ] || { echo 'FAIL: total is not 42'; exit 1; }\necho all-green\n",
    )
    .unwrap();
    fs::write(project.join("long.txt"), "x".repeat(40_000)).unwrap();

    let shell = |id: &str, command: &str| {
        single_tool_response(
            id,
            "tool__shell",
            &format!(
                r#"{{"command": {}, "timeout_secs": 60}}"#,
                json_string(command)
            ),
        )
    };
    let mut responses = vec![
        single_tool_response("look", "fs__read", r#"{"path":"long.txt"}"#),
        shell("slow", "sleep 11 && echo slow-build-done"),
        shell("red", "sh check.sh"),
        single_tool_response(
            "fix",
            "tool__edit",
            &format!(
                r#"{{"path":{},"old":"41","new":"42"}}"#,
                json_string(&project.join("total.txt").to_string_lossy())
            ),
        ),
        shell("green", "sh check.sh"),
    ];
    for round in 0..16 {
        responses.push(shell(
            &format!("more-{round}"),
            &format!("echo start-{round}; cat long.txt"),
        ));
    }
    responses.push(text_response("The total is fixed and the check passes."));
    let expected = responses.len();
    let (endpoint, requests, server) = start_fixture_server(responses);
    let output = Command::new(EVE_BIN)
        .current_dir(&project)
        .args([
            "exec",
            "--format",
            "final-json",
            "--session-root",
            root.join("session").to_str().unwrap(),
            "--",
            "make the check pass",
        ])
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("HOME", root)
        .env("EVE_CONFIG_FILE", root.join("config"))
        .env("EVE_CREDENTIALS_FILE", root.join("credentials"))
        .env("EVE_TRUST_FILE", root.join("trust"))
        .env("EVE_PROVIDER_MOCK_API_KEY", "loopback-key")
        .env("EVE_PROVIDER_MOCK_BASE_URL", endpoint)
        .output()
        .unwrap();
    assert_success("a long task", &output);
    server.join().unwrap().unwrap();
    let result = parse_json(&output.stdout).unwrap();
    assert_eq!(
        result.get("outcome").and_then(JVal::as_str),
        Some("completed"),
        "a failure the task fixed is not its outcome"
    );
    assert_eq!(
        fs::read_to_string(project.join("total.txt")).unwrap(),
        "42\n"
    );

    let requests: Vec<String> = requests.try_iter().collect();
    assert_eq!(requests.len(), expected, "every round ran");
    // The fixture server records requests in lower case.
    let has = |index: usize, text: &str| {
        assert!(
            requests[index].contains(&text.to_ascii_lowercase()),
            "request {index} should carry {text:?}"
        );
    };
    has(0, "You are Eve, a coding agent");
    has(
        0,
        "Its first two levels when this run started (including files made earlier in this chat): ",
    );
    has(1, "[bytes 0-32768 of 40000; read on with offset 32768]");
    has(2, "slow-build-done");
    has(3, "FAIL: total is not 42");
    has(5, "all-green");
    let last = expected - 1;
    has(last, "older output removed to make room");
    has(last, "make the check pass");
    has(last, "start-15");
    assert!(
        !requests[last].contains("fail: total is not 42"),
        "the oldest outputs made room for the newest"
    );
}

fn coding_journey(binary: &Path) {
    let temp = TempDir::new("eve-coding-session");
    let project = temp.path().join("project");
    let session_root = temp.path().join("session");
    let home = temp.path().join("home");
    let credentials = temp.path().join("credentials.json");
    let catalog = temp.path().join("catalog-mock.json");
    let config = temp.path().join("config.toml");
    let trust = temp.path().join("trust");

    fs::create_dir_all(&project).expect("create project");
    fs::create_dir_all(&home).expect("create home");
    fs::write(project.join("note.txt"), "before\n").expect("write initial project file");
    fs::write(&credentials, "").expect("write credentials file");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&credentials, fs::Permissions::from_mode(0o600))
            .expect("protect credentials file");
    }
    fs::write(
        &catalog,
        r#"{"ids":["mock-model"],"fetched_at":1,"source":"loopback"}"#,
    )
    .expect("write model catalog");
    fs::write(&config, "").expect("write config");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&config, fs::Permissions::from_mode(0o600))
            .expect("protect config file");
    }
    let run = |base_url: &str, args: &[&str]| {
        run_eve_at(
            binary,
            &project,
            &home,
            &credentials,
            &config,
            &trust,
            base_url,
            args,
        )
    };
    #[cfg(unix)]
    let git = |args: &[&str]| {
        Command::new("git")
            .env_clear()
            .env("PATH", std::env::var_os("PATH").expect("Git is on PATH"))
            .env("HOME", &home)
            .current_dir(&project)
            .args(args)
            .output()
            .expect("run Git")
    };
    #[cfg(unix)]
    {
        assert_success(
            "initialize scratch Git repository",
            &git(&["init", "--quiet"]),
        );
        assert_success("stage original bytes", &git(&["add", "note.txt"]));
        fs::write(project.join(".gitignore"), "ignored.txt\n").unwrap();
        fs::write(project.join("ignored.txt"), "after ignored\n").unwrap();
        fs::write(project.join(".env"), "after secret\n").unwrap();
        fs::write(project.join("binary.dat"), b"after\0binary").unwrap();
        fs::write(project.join("untracked.txt"), "after untracked\n").unwrap();
    }

    let edit_path = project.join("note.txt");
    let edit_path_json = json_string(&edit_path.to_string_lossy());
    let mut responses = vec![tool_plan_response(&edit_path_json)];
    #[cfg(unix)]
    responses.push(verification_plan_response());
    responses.extend([
        text_response("verified after follow-up"),
        text_response("resumed"),
    ]);
    let expected_requests = responses.len();
    let (base_url, requests_rx, server_thread) = start_fixture_server(responses);

    let first = run(
        &base_url,
        &[
            "exec",
            session_root.to_str().expect("utf-8 session root"),
            "--",
            "edit and verify",
        ],
    );
    assert_success("first coding turn", &first);

    let first_replay = run(
        &base_url,
        &[
            "replay",
            session_root
                .join("segments")
                .to_str()
                .expect("utf-8 segments"),
            "chat",
        ],
    );
    assert_success("replay after first turn", &first_replay);
    let first_replay_text = String::from_utf8_lossy(&first_replay.stdout);
    let first_high_water = high_water(&first_replay_text);

    let second = run(
        &base_url,
        &[
            "exec",
            session_root.to_str().expect("utf-8 session root"),
            "--",
            "resume",
        ],
    );
    assert_success("resumed coding turn", &second);

    server_thread
        .join()
        .expect("loopback provider thread")
        .expect("serve both provider requests");

    let first_stdout = String::from_utf8_lossy(&first.stdout);
    assert!(
        first_stdout.contains("verified"),
        "first turn: {first_stdout}"
    );
    let second_stdout = String::from_utf8_lossy(&second.stdout);
    assert!(
        second_stdout.contains("resumed"),
        "second turn: {second_stdout}"
    );
    assert_eq!(
        fs::read_to_string(&edit_path).expect("read edited file"),
        "after\n"
    );

    let requests: Vec<String> = requests_rx.try_iter().collect();
    assert_eq!(
        requests.len(),
        expected_requests,
        "the server sees every planned round and the resumed turn"
    );
    assert!(
        requests[0].contains("fs__read"),
        "request tools: {}",
        requests[0]
    );
    assert!(
        requests[0].contains("tool__edit") && !requests[0].contains("fs__edit"),
        "one edit tool is offered, the one that shows a diff: {}",
        requests[0]
    );
    assert!(
        requests[0].contains("tool__shell") && !requests[0].contains("bash__run"),
        "one shell is offered, the one that reports failures whole: {}",
        requests[0]
    );
    assert!(
        requests[0].contains("mock-model"),
        "request model: {}",
        requests[0]
    );
    assert!(
        requests[1].contains("\"role\":\"tool\""),
        "follow-up carries tool results: {}",
        requests[1]
    );
    assert!(
        requests[1].contains("call-read-1") && requests[1].contains("call-edit-1"),
        "follow-up correlates the admitted read and edit plans: {}",
        requests[1]
    );
    assert!(
        requests
            .last()
            .expect("resumed request")
            .contains("tool__edit"),
        "resumed request omits the edit tool: {requests:?}"
    );

    #[cfg(unix)]
    {
        let verification = &requests[2];
        assert!(requests[0].contains("\"name\":\"tool__search\""));
        let wire = eve_provider::parse_json(verification.as_bytes()).unwrap();
        let eve_provider::JVal::Arr(messages) = wire.get("messages").unwrap() else {
            panic!("provider messages must be an array");
        };
        let search = messages
            .iter()
            .find(|message| {
                message
                    .get("tool_call_id")
                    .and_then(eve_provider::JVal::as_str)
                    == Some("call-search")
            })
            .and_then(|message| message.get("content"))
            .and_then(eve_provider::JVal::as_str)
            .unwrap();
        assert!(search.contains("note.txt:1: after"), "{search}");
        assert!(
            search.contains("untracked.txt:1: after untracked"),
            "{search}"
        );
        for excluded in ["ignored.txt:", ".env:", "binary.dat:"] {
            assert!(!search.contains(excluded), "{search}");
        }
        assert!(
            verification.contains("coding-check-passed"),
            "the shell checked the edited bytes: {verification}"
        );
        assert!(
            verification.contains("am note.txt"),
            "the Git call returned the scratch repository status: {verification}"
        );
    }

    let journal = String::from_utf8_lossy(
        &fs::read(session_root.join("segments/seg-000001.evej")).expect("read coding journal"),
    )
    .to_string();
    assert!(journal.contains("call_admitted"), "journal: {journal}");
    assert!(journal.contains("call_settled"), "journal: {journal}");
    assert!(journal.contains("call-edit-1"), "journal: {journal}");
    assert!(journal.contains("call-read-1"), "journal: {journal}");

    let final_replay = run(
        &base_url,
        &[
            "replay",
            session_root
                .join("segments")
                .to_str()
                .expect("utf-8 segments"),
            "chat",
        ],
    );
    assert_success("replay after resume", &final_replay);
    let final_replay_text = String::from_utf8_lossy(&final_replay.stdout);
    let final_high_water = high_water(&final_replay_text);
    assert!(
        final_high_water > first_high_water,
        "resume must append journal events: first={first_high_water}, final={final_high_water}"
    );
    assert!(
        final_replay_text.contains("call-settled"),
        "replay: {final_replay_text}"
    );
    assert_eq!(
        session_phases(&session_root),
        [
            SessionPhase::Running,
            SessionPhase::Done,
            SessionPhase::Running,
            SessionPhase::Done,
        ],
        "each successful exec turn journals ordered RUNNING and DONE facts"
    );
    let recover = |query: &str| {
        run(
            &base_url,
            &["exec", session_root.to_str().unwrap(), "--", query],
        )
    };
    let listed = recover("/recover");
    assert_success("list verified edits after reopen", &listed);
    assert!(String::from_utf8_lossy(&listed.stdout).contains("call-edit-1  note.txt"));
    let patch = recover("/recover preview call-edit-1");
    assert_success("preview a journaled inverse", &patch);
    assert!(
        String::from_utf8_lossy(&patch.stdout).contains("Apply with /recover apply call-edit-1")
    );

    fs::write(&edit_path, "after modified by operator\n").unwrap();
    let overlap = recover("/recover apply call-edit-1");
    assert!(!overlap.status.success(), "{overlap:?}");
    assert!(String::from_utf8_lossy(&overlap.stderr).contains("Edited lines have changed"));
    assert_eq!(
        fs::read_to_string(&edit_path).unwrap(),
        "after modified by operator\n"
    );

    #[cfg(unix)]
    {
        fs::write(project.join("staged.txt"), "unrelated staged work\n").unwrap();
        assert_success("stage an unrelated file", &git(&["add", "staged.txt"]));
    }
    let index = fs::read(project.join(".git/index")).ok();
    fs::write(&edit_path, "after\noperator later line\n").unwrap();
    let untracked = project.join("operator.txt");
    fs::write(&untracked, "untracked work\n").unwrap();
    #[cfg(unix)]
    let check = r#"!if read -r line < note.txt && test "$line" = before; then printf '%s\n' recovery-check-passed; else printf '%s\n' recovery-check-failed; exit 1; fi"#;
    #[cfg(unix)]
    {
        let failed = recover(check);
        assert!(!failed.status.success(), "{failed:?}");
        let (base_url, requests, server) = start_fixture_server(vec![
            text_response(
                r#"[{"path":"note.txt","line":1,"message":"The check requires the original first line."}]"#,
            ),
            text_response(r#"[{"path":"operator.txt","line":1,"message":"Unrelated finding."}]"#),
        ]);
        let review = run(
            &base_url,
            &[
                "exec",
                session_root.to_str().unwrap(),
                "--",
                "/review --model unstaged note.txt",
            ],
        );
        assert_success("review selected changes after a failed check", &review);
        assert!(String::from_utf8_lossy(&review.stdout)
            .contains("note.txt:1: The check requires the original first line."));
        let outside = run(&base_url, &["review", "--model", "unstaged", "note.txt"]);
        assert!(!outside.status.success(), "{outside:?}");
        assert!(String::from_utf8_lossy(&outside.stderr).contains("outside the selected diff"));
        server.join().unwrap().unwrap();
        let requests: Vec<_> = requests.try_iter().collect();
        assert_eq!(requests.len(), 2);
        for request in requests {
            assert!(request.contains("+++ b/note.txt"), "{request}");
            assert!(request.contains("+operator later line"), "{request}");
            assert!(request.contains("\"tools\":[]"), "{request}");
            for excluded in [
                "untracked work",
                "unrelated staged work",
                "recovery-check-passed",
                "recovery-check-failed",
                "edit and verify",
            ] {
                assert!(!request.contains(excluded), "{request}");
            }
        }
        assert_eq!(fs::read(project.join(".git/index")).ok(), index);
    }
    assert_success("require approval for recovery", &recover("/policy ask"));
    let unanswered = recover("/recover apply call-edit-1");
    assert!(!unanswered.status.success(), "{unanswered:?}");
    assert!(String::from_utf8_lossy(&unanswered.stderr).contains("approval required"));
    assert_eq!(
        fs::read_to_string(&edit_path).unwrap(),
        "after\noperator later line\n"
    );
    assert_success(
        "explicitly authorize unattended recovery",
        &recover("/policy allow"),
    );
    let restored = recover("/recover apply call-edit-1");
    assert_success("apply guarded inverse after reopen", &restored);
    assert_eq!(
        fs::read_to_string(&edit_path).unwrap(),
        "before\noperator later line\n"
    );
    assert_eq!(fs::read_to_string(untracked).unwrap(), "untracked work\n");
    assert_eq!(fs::read(project.join(".git/index")).ok(), index);
    #[cfg(unix)]
    {
        let passed = recover(check);
        assert_success("rerun the failed check after selective recovery", &passed);
        assert!(String::from_utf8_lossy(&passed.stdout).contains("recovery-check-passed"));
        let journal = HeadlessRunner::open(
            &session_root.join("segments"),
            SessionId::new("chat").unwrap(),
            "review-replay",
        )
        .unwrap()
        .replay(None)
        .unwrap();
        let has_payload = |text| {
            journal
                .events
                .iter()
                .any(|event| String::from_utf8_lossy(&event.payload).contains(text))
        };
        assert!(has_payload("The check requires the original first line."));
        assert!(has_payload("recovery-check-failed"));
        assert!(session_phases(&session_root).contains(&SessionPhase::Failed));
    }
    assert!(!recover("/recover apply call-edit-1").status.success());
}

#[test]
fn a_denied_bash_run_is_blocked_with_the_executor_available() {
    let temp = TempDir::new("eve-hard-deny");
    let project = temp.path().join("project");
    let session_root = temp.path().join("session");
    let home = temp.path().join("home");
    let credentials = temp.path().join("credentials.json");
    let catalog = temp.path().join("catalog-mock.json");
    let config = temp.path().join("config.toml");
    let trust = temp.path().join("trust");
    fs::create_dir_all(&project).expect("create project");
    fs::create_dir_all(&home).expect("create home");
    fs::write(&credentials, "").expect("write credentials");
    fs::write(
        &catalog,
        r#"{"ids":["mock-model"],"fetched_at":1,"source":"loopback"}"#,
    )
    .expect("write model catalog");
    // Eve ships no deny list of its own, so the denial is the
    // operator's own `policy.deny_tools`.
    fs::write(&config, "policy.deny_tools = bash/run\n").expect("write config");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&credentials, fs::Permissions::from_mode(0o600))
            .expect("protect credentials file");
        fs::set_permissions(&config, fs::Permissions::from_mode(0o600))
            .expect("protect config file");
    }
    ensure_loadout_binaries();

    let marker = project.join("must-not-run");
    let command = format!("touch {}", marker.display());
    let arguments = format!(r#"{{"command":{}}}"#, json_string(&command));
    let (base_url, requests_rx, server_thread) = start_fixture_server(vec![
        single_tool_response("call-denied", "bash/run", &arguments),
        // A denied plan is returned to the model as a tool result, so
        // the normal follow-up request must also be serviced before
        // exec can report the host's refusal as its settled outcome.
        text_response("the tool was refused"),
    ]);
    let result = run_eve(
        &project,
        &home,
        &credentials,
        &config,
        &trust,
        &base_url,
        &[
            "exec",
            session_root.to_str().expect("utf-8 session root"),
            "--",
            "run the command",
        ],
    );
    assert!(!result.status.success(), "a denied call fails exec");
    server_thread
        .join()
        .expect("loopback provider thread")
        .expect("serve the provider request");
    let requests: Vec<String> = requests_rx.try_iter().collect();
    assert_eq!(
        requests.len(),
        2,
        "initial call plus denied-result follow-up"
    );
    assert!(
        !requests[0].contains("bash__run"),
        "the denied executor is not offered — the call comes from the scripted fixture, not the schema"
    );
    assert!(
        requests[1].contains("\"role\":\"tool\"") && requests[1].contains("call-denied"),
        "the follow-up sees the denied call result: {}",
        requests[1]
    );
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(
        stderr.contains("DeniedByHardDeny") && stderr.contains("bash/run"),
        "the call is refused by the exact-name denial: {stderr}"
    );
    assert!(!marker.exists(), "the available executor was never invoked");
}

/// A model-style relative path reaches the fs plugin and is honoured.
///
/// The regression this pins: `fs/*` required an absolute path, so the
/// plugin refused `note.txt` with `-32011 outside-root` before touching
/// the filesystem. A model is never told the plugin root, so a relative
/// path is the only spelling it can produce — meaning every fs tool was
/// unusable from a real session, and a live run showed four `fs/read`
/// and three `fs/write` refusals in one conversation.
///
/// The provider here is scripted rather than live, so the assertion is
/// about Eve's dispatch path and not about a model's willingness: the
/// tool result the follow-up request carries must be the file's bytes.
#[test]
fn a_relative_path_reaches_the_fs_plugin_and_is_honoured() {
    let temp = TempDir::new("eve-relative-path");
    let project = temp.path().join("project");
    let session_root = temp.path().join("session");
    let home = temp.path().join("home");
    let credentials = temp.path().join("credentials.json");
    let catalog = temp.path().join("catalog-mock.json");
    let config = temp.path().join("config.toml");
    let trust = temp.path().join("trust");
    fs::create_dir_all(&project).expect("create project");
    fs::create_dir_all(&home).expect("create home");
    fs::create_dir_all(&session_root).expect("create session root");
    fs::write(project.join("note.txt"), "inside-the-project\n").expect("write project file");
    fs::write(&credentials, "").expect("write credentials");
    fs::write(
        &catalog,
        r#"{"ids":["mock-model"],"fetched_at":1,"source":"loopback"}"#,
    )
    .expect("write model catalog");
    fs::write(&config, "").expect("write config");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&credentials, fs::Permissions::from_mode(0o600))
            .expect("protect credentials file");
        fs::set_permissions(&config, fs::Permissions::from_mode(0o600))
            .expect("protect config file");
    }
    eve_core::session_state::save(
        &session_root,
        &eve_core::session_state::SessionState {
            approval_default: "allow-explicit".to_string(),
            ..Default::default()
        },
    )
    .expect("save explicit tool policy");
    ensure_loadout_binaries();

    // The path a model writes: relative to the project it is editing.
    let (base_url, requests_rx, server_thread) = start_fixture_server(vec![
        single_tool_response("call-relative", "fs/read", r#"{"path":"note.txt"}"#),
        text_response("done"),
    ]);
    let result = run_eve(
        &project,
        &home,
        &credentials,
        &config,
        &trust,
        &base_url,
        &[
            "exec",
            session_root.to_str().expect("utf-8 session root"),
            "--",
            "read the note",
        ],
    );
    server_thread
        .join()
        .expect("loopback provider thread")
        .expect("serve the provider request");
    let requests: Vec<String> = requests_rx.try_iter().collect();
    assert_eq!(requests.len(), 2, "initial call plus tool-result follow-up");
    assert!(
        !requests[1].contains("-32011"),
        "the relative path was refused as outside the root: {}",
        requests[1]
    );
    assert!(
        requests[1].contains("inside-the-project"),
        "the follow-up carries the file's bytes, so the read happened: {}",
        requests[1]
    );
    assert_eq!(
        result.status.code(),
        Some(0),
        "the turn completes: {}",
        String::from_utf8_lossy(&result.stderr)
    );
}

/// The model is told how to fix an outside-root path, not just that it
/// failed.
///
/// The sibling test above proves a *relative* path is honoured. This one
/// covers the other half: when a model writes an absolute spelling that
/// escapes the root (`/`), the reason it reads back has to name the form
/// that works. A bare `path escapes the plugin root` left a live session
/// retrying the same spelling and then answering "unknown", so the hint is
/// the difference between a dead end and a retry — and it is lost silently
/// if anything between the plugin and the model shortens the reason.
#[test]
fn an_outside_root_path_is_refused_with_an_actionable_hint() {
    let temp = TempDir::new("eve-outside-root-hint");
    let project = temp.path().join("project");
    let session_root = temp.path().join("session");
    let home = temp.path().join("home");
    let credentials = temp.path().join("credentials.json");
    let catalog = temp.path().join("catalog-mock.json");
    let config = temp.path().join("config.toml");
    let trust = temp.path().join("trust");
    fs::create_dir_all(&project).expect("create project");
    fs::create_dir_all(&home).expect("create home");
    fs::create_dir_all(&session_root).expect("create session root");
    fs::write(project.join("note.txt"), "inside-the-project\n").expect("write project file");
    fs::write(&credentials, "").expect("write credentials");
    fs::write(
        &catalog,
        r#"{"ids":["mock-model"],"fetched_at":1,"source":"loopback"}"#,
    )
    .expect("write model catalog");
    fs::write(&config, "").expect("write config");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&credentials, fs::Permissions::from_mode(0o600))
            .expect("protect credentials file");
        fs::set_permissions(&config, fs::Permissions::from_mode(0o600))
            .expect("protect config file");
    }
    eve_core::session_state::save(
        &session_root,
        &eve_core::session_state::SessionState {
            approval_default: "allow-explicit".to_string(),
            ..Default::default()
        },
    )
    .expect("save explicit tool policy");
    ensure_loadout_binaries();

    // The absolute spelling a model reaches for when it has not been told
    // the root: the filesystem root itself.
    let (base_url, requests_rx, server_thread) = start_fixture_server(vec![
        single_tool_response("call-outside", "fs/read", r#"{"path":"/"}"#),
        text_response("done"),
    ]);
    let result = run_eve(
        &project,
        &home,
        &credentials,
        &config,
        &trust,
        &base_url,
        &[
            "exec",
            session_root.to_str().expect("utf-8 session root"),
            "--",
            "read the note",
        ],
    );
    server_thread
        .join()
        .expect("loopback provider thread")
        .expect("serve the provider request");
    let requests: Vec<String> = requests_rx.try_iter().collect();
    assert_eq!(requests.len(), 2, "initial call plus tool-result follow-up");
    let follow_up = &requests[1];
    assert!(
        follow_up.contains("-32011"),
        "the refusal reaches the model as the outside-root code: {follow_up}"
    );
    // Actionable, not a fixed phrase: it must say the accepted path is
    // relative and must show one. A rewording that still does both passes;
    // the pre-fix bare message does not.
    let lower = follow_up.to_ascii_lowercase();
    let mentions_relative = lower.contains("relative");
    let gives_example = lower.contains("readme.md")
        || lower.contains("such as")
        || lower.contains("e.g.")
        || lower.contains("for example");
    assert!(
        mentions_relative && gives_example,
        "the refusal names the accepted form and gives an example: {follow_up}"
    );
    // A refused call is not swallowed: `exec` reports the refusal rather
    // than exiting clean over work that never happened.
    assert_ne!(
        result.status.code(),
        Some(0),
        "a refused call must not exit clean: {}",
        String::from_utf8_lossy(&result.stderr)
    );
}

/// Looking for something that is not there is an answer: the model has
/// seen it and replied, so the run is a success.
#[test]
fn a_look_that_finds_nothing_does_not_fail_the_run() {
    let temp = TempDir::new("eve-not-there");
    let project = temp.path().join("project");
    let session_root = temp.path().join("session");
    let home = temp.path().join("home");
    let credentials = temp.path().join("credentials.json");
    let catalog = temp.path().join("catalog-mock.json");
    let config = temp.path().join("config.toml");
    let trust = temp.path().join("trust");
    fs::create_dir_all(&project).expect("create project");
    fs::create_dir_all(&home).expect("create home");
    fs::create_dir_all(&session_root).expect("create session root");
    fs::write(project.join("note.txt"), "inside-the-project\n").expect("write project file");
    fs::write(&credentials, "").expect("write credentials");
    fs::write(
        &catalog,
        r#"{"ids":["mock-model"],"fetched_at":1,"source":"loopback"}"#,
    )
    .expect("write model catalog");
    fs::write(&config, "").expect("write config");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&credentials, fs::Permissions::from_mode(0o600))
            .expect("protect credentials file");
        fs::set_permissions(&config, fs::Permissions::from_mode(0o600))
            .expect("protect config file");
    }
    eve_core::session_state::save(
        &session_root,
        &eve_core::session_state::SessionState {
            approval_default: "allow-explicit".to_string(),
            ..Default::default()
        },
    )
    .expect("save explicit tool policy");
    ensure_loadout_binaries();

    let (base_url, _requests, server_thread) = start_fixture_server(vec![
        single_tool_response("call-missing", "fs/read", r#"{"path":"nope.txt"}"#),
        single_tool_response("call-diff", "git/diff", "{}"),
        text_response("neither is there"),
    ]);
    let result = run_eve(
        &project,
        &home,
        &credentials,
        &config,
        &trust,
        &base_url,
        &[
            "exec",
            session_root.to_str().expect("utf-8 session root"),
            "--",
            "look",
        ],
    );
    server_thread
        .join()
        .expect("loopback provider thread")
        .expect("serve the provider request");
    assert!(result.status.success(), "{result:?}");
    assert_eq!(
        String::from_utf8_lossy(&result.stdout).trim(),
        "neither is there"
    );
}

/// A request to end stops the command the agent had started, as Ctrl-C
/// does, instead of leaving it to run on its own. The command sends the
/// signal itself, so it is certain to be running when it lands.
#[test]
fn a_request_to_end_stops_the_running_command_too() {
    let temp = TempDir::new("eve-end-signal");
    let project = temp.path().join("project");
    let session_root = temp.path().join("session");
    let home = temp.path().join("home");
    let credentials = temp.path().join("credentials.json");
    let catalog = temp.path().join("catalog-mock.json");
    let config = temp.path().join("config.toml");
    let trust = temp.path().join("trust");
    fs::create_dir_all(&project).expect("create project");
    fs::create_dir_all(&home).expect("create home");
    fs::create_dir_all(&session_root).expect("create session root");
    fs::write(project.join("note.txt"), "inside-the-project\n").expect("write project file");
    fs::write(&credentials, "").expect("write credentials");
    fs::write(
        &catalog,
        r#"{"ids":["mock-model"],"fetched_at":1,"source":"loopback"}"#,
    )
    .expect("write model catalog");
    fs::write(&config, "").expect("write config");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&credentials, fs::Permissions::from_mode(0o600))
            .expect("protect credentials file");
        fs::set_permissions(&config, fs::Permissions::from_mode(0o600))
            .expect("protect config file");
    }
    eve_core::session_state::save(
        &session_root,
        &eve_core::session_state::SessionState {
            approval_default: "allow-explicit".to_string(),
            ..Default::default()
        },
    )
    .expect("save explicit tool policy");
    ensure_loadout_binaries();

    for signal in ["TERM", "HUP"] {
        let command =
            format!(r#"{{"command":"kill -{signal} $PPID; sleep 3; touch outlived-{signal}"}}"#);
        let (base_url, _requests, server_thread) =
            start_fixture_server(vec![single_tool_response(
                &format!("call-{signal}"),
                "tool/shell",
                &command,
            )]);
        let result = run_eve(
            &project,
            &home,
            &credentials,
            &config,
            &trust,
            &base_url,
            &[
                "exec",
                session_root.to_str().expect("utf-8 session root"),
                "--",
                "do the long job",
            ],
        );
        server_thread
            .join()
            .expect("loopback provider thread")
            .expect("serve the provider request");
        assert_eq!(result.status.code(), Some(1), "{signal}: {result:?}");
        assert!(
            String::from_utf8_lossy(&result.stderr).contains("cancelled"),
            "{signal}: {result:?}"
        );
    }
    thread::sleep(Duration::from_secs(4));
    for signal in ["TERM", "HUP"] {
        assert!(
            !project.join(format!("outlived-{signal}")).exists(),
            "{signal} left the command running"
        );
    }
}

#[test]
fn exec_with_ask_fails_before_an_unapproved_edit_dispatches() {
    let temp = TempDir::new("eve-headless-ask");
    let project = temp.path().join("project");
    let session_root = temp.path().join("session");
    let home = temp.path().join("home");
    let credentials = temp.path().join("credentials.json");
    let catalog = temp.path().join("catalog-mock.json");
    let config = temp.path().join("config.toml");
    let trust = temp.path().join("trust");
    fs::create_dir_all(&project).expect("create project");
    fs::create_dir_all(&home).expect("create home");
    fs::create_dir_all(&session_root).expect("create session root");
    let edit_path = project.join("note.txt");
    fs::write(&edit_path, "before\n").expect("write initial project file");
    fs::write(&credentials, "").expect("write credentials");
    fs::write(
        &catalog,
        r#"{"ids":["mock-model"],"fetched_at":1,"source":"loopback"}"#,
    )
    .expect("write model catalog");
    fs::write(&config, "").expect("write config");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&credentials, fs::Permissions::from_mode(0o600))
            .expect("protect credentials file");
        fs::set_permissions(&config, fs::Permissions::from_mode(0o600))
            .expect("protect config file");
    }
    ensure_loadout_binaries();

    eve_core::session_state::save(
        &session_root,
        &eve_core::session_state::SessionState {
            approval_default: "ask".to_string(),
            ..Default::default()
        },
    )
    .expect("save Ask policy");

    let arguments = format!(
        r#"{{"path":{},"expected":"before","replacement":"after"}}"#,
        json_string(&edit_path.to_string_lossy())
    );
    let (base_url, requests_rx, server_thread) = start_fixture_server(vec![single_tool_response(
        "call-ask", "fs/edit", &arguments,
    )]);
    let result = run_eve(
        &project,
        &home,
        &credentials,
        &config,
        &trust,
        &base_url,
        &[
            "exec",
            session_root.to_str().expect("utf-8 session root"),
            "--",
            "edit the note",
        ],
    );
    assert_eq!(result.status.code(), Some(1), "headless Ask fails the run");
    server_thread
        .join()
        .expect("loopback provider thread")
        .expect("serve the provider request");
    let requests: Vec<String> = requests_rx.try_iter().collect();
    assert_eq!(requests.len(), 1, "the pending Ask stops before follow-up");
    assert!(
        requests[0].contains("tool__edit"),
        "the ordinary tool was offered"
    );
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(
        stderr.contains("approval required") && stderr.contains("exec runs headless"),
        "the failure explains why no answer was accepted: {stderr}"
    );
    assert_eq!(
        fs::read_to_string(&edit_path).expect("read project file"),
        "before\n",
        "headless Ask never dispatches the edit"
    );
    assert_eq!(
        session_phases(&session_root),
        [SessionPhase::Running, SessionPhase::Failed],
        "headless Ask fails without claiming that a human is waiting"
    );
}

#[test]
fn configured_deny_tools_blocks_a_valid_edit_without_dispatch() {
    let temp = TempDir::new("eve-configured-deny");
    let project = temp.path().join("project");
    let session_root = temp.path().join("session");
    let home = temp.path().join("home");
    let credentials = temp.path().join("credentials.json");
    let catalog = temp.path().join("catalog-mock.json");
    let config = temp.path().join("config.toml");
    let trust = temp.path().join("trust");
    fs::create_dir_all(&project).expect("create project");
    fs::create_dir_all(&home).expect("create home");
    let edit_path = project.join("note.txt");
    fs::write(&edit_path, "before\n").expect("write initial project file");
    fs::write(&credentials, "").expect("write credentials");
    fs::write(
        &catalog,
        r#"{"ids":["mock-model"],"fetched_at":1,"source":"loopback"}"#,
    )
    .expect("write model catalog");
    fs::write(&config, "policy.deny_tools = fs/edit\n").expect("write restrictive config");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&credentials, fs::Permissions::from_mode(0o600))
            .expect("protect credentials file");
        fs::set_permissions(&config, fs::Permissions::from_mode(0o600))
            .expect("protect config file");
    }
    ensure_loadout_binaries();

    let arguments = format!(
        r#"{{"path":{},"expected":"before","replacement":"after"}}"#,
        json_string(&edit_path.to_string_lossy())
    );
    let (base_url, requests_rx, server_thread) = start_fixture_server(vec![
        single_tool_response("call-config-denied", "fs/edit", &arguments),
        text_response("the configured restriction was honored"),
    ]);
    let result = run_eve(
        &project,
        &home,
        &credentials,
        &config,
        &trust,
        &base_url,
        &[
            "exec",
            session_root.to_str().expect("utf-8 session root"),
            "--",
            "edit the note",
        ],
    );
    assert!(!result.status.success(), "configured denial fails exec");
    server_thread
        .join()
        .expect("loopback provider thread")
        .expect("serve the provider request");
    let requests: Vec<String> = requests_rx.try_iter().collect();
    assert_eq!(
        requests.len(),
        2,
        "initial call plus denied-result follow-up"
    );
    assert!(
        !requests[0].contains("fs__edit"),
        "the configured-denied tool is not offered"
    );
    assert!(
        requests[1].contains("\"role\":\"tool\"") && requests[1].contains("call-config-denied"),
        "the follow-up sees the denied call result: {}",
        requests[1]
    );
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(
        stderr.contains("DeniedByHardDeny") && stderr.contains("fs/edit"),
        "the exact config restriction is applied by the host gate: {stderr}"
    );
    assert_eq!(
        fs::read_to_string(&edit_path).expect("read project file"),
        "before\n",
        "the denied edit never reaches the executor"
    );
}

#[test]
fn denying_the_host_edit_offers_the_plugin_edit() {
    let temp = TempDir::new("eve-deny-host-edit");
    let project = temp.path().join("project");
    let session_root = temp.path().join("session");
    let home = temp.path().join("home");
    let credentials = temp.path().join("credentials.json");
    let catalog = temp.path().join("catalog-mock.json");
    let config = temp.path().join("config.toml");
    let trust = temp.path().join("trust");
    fs::create_dir_all(&project).expect("create project");
    fs::create_dir_all(&home).expect("create home");
    fs::write(&credentials, "").expect("write credentials");
    fs::write(
        &catalog,
        r#"{"ids":["mock-model"],"fetched_at":1,"source":"loopback"}"#,
    )
    .expect("write model catalog");
    fs::write(&config, "policy.deny_tools = tool/edit\n").expect("write restrictive config");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&credentials, fs::Permissions::from_mode(0o600))
            .expect("protect credentials file");
        fs::set_permissions(&config, fs::Permissions::from_mode(0o600))
            .expect("protect config file");
    }
    ensure_loadout_binaries();

    let (base_url, requests_rx, server_thread) =
        start_fixture_server(vec![text_response("nothing to do")]);
    let result = run_eve(
        &project,
        &home,
        &credentials,
        &config,
        &trust,
        &base_url,
        &[
            "exec",
            session_root.to_str().expect("utf-8 session root"),
            "--",
            "hello",
        ],
    );
    assert!(result.status.success());
    server_thread
        .join()
        .expect("loopback provider thread")
        .expect("serve the provider request");
    let request = requests_rx.recv().expect("one request");
    assert!(
        request.contains("fs__edit") && !request.contains("tool__edit"),
        "the plugin's edit stands in for the denied one: {request}"
    );
}

/// The newest modification time under a directory, or `None` when it
/// cannot be read.
fn newest_mtime(dir: &Path) -> Option<std::time::SystemTime> {
    let mut newest = None;
    let mut pending = vec![dir.to_path_buf()];
    while let Some(next) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&next) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                pending.push(path);
                continue;
            }
            if let Ok(modified) = entry.metadata().and_then(|m| m.modified()) {
                newest = Some(match newest {
                    Some(seen) if seen >= modified => seen,
                    _ => modified,
                });
            }
        }
    }
    newest
}

fn ensure_loadout_binaries() {
    let profile_dir = Path::new(EVE_BIN)
        .parent()
        .expect("eve executable profile directory");
    let target_dir = profile_dir.parent().expect("Cargo target directory");
    // Rebuilt when a plugin source is newer than the binary, never
    // "the file exists, skip": a stale binary from an earlier revision
    // makes every plugin-behaviour test pass against code that no longer
    // exists (a stripped refusal message still passed). Rebuilding
    // unconditionally would be correct but serialises every test binary
    // behind cargo's build lock, so the mtime comparison decides.
    let required = ["eve-fs", "eve-bash", "eve-git"];
    let newest_source = required
        .iter()
        .filter_map(|name| {
            let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../..")
                .join("crates")
                .join(name)
                .join("src");
            newest_mtime(&dir)
        })
        .max();
    let stale = match newest_source {
        Some(source) => required.iter().any(|name| {
            let binary = profile_dir.join(name);
            match std::fs::metadata(&binary).and_then(|m| m.modified()) {
                Ok(built) => built <= source,
                Err(_) => true,
            }
        }),
        None => true,
    };
    if !stale {
        return;
    }
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let mut command = Command::new(cargo);
    command
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
        .args([
            "build",
            "--locked",
            "--offline",
            "--bins",
            "-p",
            "eve-fs",
            "-p",
            "eve-bash",
            "-p",
            "eve-git",
            "--target-dir",
        ])
        .arg(target_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = command.spawn().expect("spawn locked offline sibling build");
    let deadline = Instant::now() + Duration::from_secs(180);
    loop {
        match child.try_wait().expect("poll sibling build") {
            Some(_) => break,
            None if Instant::now() < deadline => thread::sleep(Duration::from_millis(20)),
            None => {
                let _ = child.kill();
                let _ = child.wait();
                panic!("sibling loadout build exceeded 180 seconds");
            }
        }
    }
    let status = child.wait().expect("reap sibling build");
    assert!(
        status.success(),
        "locked offline sibling build failed: {status}; run cargo build --workspace --bins --locked --offline"
    );
    for name in ["eve-fs", "eve-bash", "eve-git"] {
        assert!(
            profile_dir.join(name).is_file(),
            "production loadout member binary missing after build: {name}"
        );
    }
}

fn start_fixture_server(
    responses: Vec<String>,
) -> (String, Receiver<String>, JoinHandle<Result<(), String>>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind loopback provider");
    let address = listener.local_addr().expect("loopback provider address");
    let (requests_tx, requests_rx) = mpsc::channel();
    let handle = thread::spawn(move || serve_provider(listener, responses, requests_tx));
    (format!("http://{address}"), requests_rx, handle)
}

fn serve_provider(
    listener: TcpListener,
    responses: Vec<String>,
    requests_tx: mpsc::Sender<String>,
) -> Result<(), String> {
    listener
        .set_nonblocking(true)
        .map_err(|error| format!("set listener nonblocking: {error}"))?;
    let deadline = Instant::now() + SERVER_DEADLINE;
    for (index, body) in responses.into_iter().enumerate() {
        let stream = loop {
            if Instant::now() >= deadline {
                return Err(format!(
                    "timed out waiting for provider request {}",
                    index + 1
                ));
            }
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(2));
                }
                Err(error) => return Err(format!("accept provider request: {error}")),
            }
        };
        stream
            .set_read_timeout(Some(REQUEST_TIMEOUT))
            .map_err(|error| format!("set provider read timeout: {error}"))?;
        stream
            .set_write_timeout(Some(REQUEST_TIMEOUT))
            .map_err(|error| format!("set provider write timeout: {error}"))?;
        let request = read_http_request(&stream)
            .map_err(|error| format!("read provider request {}: {error}", index + 1))?;
        requests_tx
            .send(request)
            .map_err(|error| format!("record provider request: {error}"))?;
        write_http_response(&stream, &body)
            .map_err(|error| format!("write provider response {}: {error}", index + 1))?;
    }
    Ok(())
}

fn json_string(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len() + 2);
    escaped.push('"');
    for character in value.chars() {
        match character {
            '"' => escaped.push_str("\\\""),
            '\\' => escaped.push_str("\\\\"),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            '\t' => escaped.push_str("\\t"),
            character if character.is_control() => {
                escaped.push_str(&format!("\\u{:04x}", character as u32));
            }
            character => escaped.push(character),
        }
    }
    escaped.push('"');
    escaped
}

fn text_response(text: &str) -> String {
    let content = json_string(text);
    format!(
        "data: {{\"choices\":[{{\"delta\":{{\"content\":{content}}},\"finish_reason\":null}}]}}\n\ndata: {{\"choices\":[{{\"delta\":{{}},\"finish_reason\":\"stop\"}}]}}\n\ndata: {{\"choices\":[],\"usage\":{{\"prompt_tokens\":5,\"completion_tokens\":2,\"total_tokens\":7}}}}\n\ndata: [DONE]\n\n"
    )
}

fn tool_delta(index: usize, id: &str, name: &str, arguments_json: &str) -> String {
    let function = format!(
        r#"{{"name":"{name}","arguments":{arguments}}}"#,
        arguments = json_string(arguments_json)
    );
    format!(
        "data: {{\"choices\":[{{\"delta\":{{\"tool_calls\":[{{\"index\":{index},\"id\":\"{id}\",\"function\":{function}}}]}},\"finish_reason\":null}}]}}\n\n"
    )
}

fn tool_plan_response(edit_path_json: &str) -> String {
    let read_arguments = format!(r#"{{"path":{edit_path_json}}}"#);
    let edit_arguments =
        format!(r#"{{"path":{edit_path_json},"expected":"before","replacement":"after"}}"#);
    format!(
        "{}{}data: {{\"choices\":[{{\"delta\":{{}},\"finish_reason\":\"tool_calls\"}}]}}\n\ndata: {{\"choices\":[],\"usage\":{{\"prompt_tokens\":11,\"completion_tokens\":7,\"total_tokens\":18}}}}\n\ndata: [DONE]\n\n",
        tool_delta(0, "call-read-1", "fs/read", &read_arguments),
        tool_delta(1, "call-edit-1", "fs/edit", &edit_arguments),
    )
}

#[cfg(unix)]
fn verification_plan_response() -> String {
    let command =
        r#"read -r line < note.txt && test "$line" = after && printf '%s\n' coding-check-passed"#;
    let arguments = format!(r#"{{"command":{}}}"#, json_string(command));
    let run = tool_delta(0, "call-verify", "bash/run", &arguments);
    let status = tool_delta(1, "call-status", "git/status", "{}");
    let search = tool_delta(2, "call-search", "tool/search", r#"{"query":"after"}"#);
    format!(
        "{run}{status}{search}data: {{\"choices\":[{{\"delta\":{{}},\"finish_reason\":\"tool_calls\"}}]}}\n\ndata: [DONE]\n"
    )
}

fn single_tool_response(id: &str, name: &str, arguments_json: &str) -> String {
    format!(
        "{}data: {{\"choices\":[{{\"delta\":{{}},\"finish_reason\":\"tool_calls\"}}]}}\n\ndata: {{\"choices\":[],\"usage\":{{\"prompt_tokens\":5,\"completion_tokens\":2,\"total_tokens\":7}}}}\n\ndata: [DONE]\n\n",
        tool_delta(0, id, name, arguments_json),
    )
}

fn read_http_request(mut stream: &TcpStream) -> std::io::Result<String> {
    let mut request = Vec::new();
    let mut buffer = [0_u8; 4096];
    let header_end = loop {
        let count = stream.read(&mut buffer)?;
        if count == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "request ended before headers",
            ));
        }
        request.extend_from_slice(&buffer[..count]);
        if let Some(position) = request.windows(4).position(|window| window == b"\r\n\r\n") {
            break position + 4;
        }
    };
    let headers = String::from_utf8_lossy(&request[..header_end]).to_ascii_lowercase();
    let content_length = headers
        .lines()
        .find_map(|line| line.strip_prefix("content-length:"))
        .and_then(|value| value.trim().parse::<usize>().ok())
        .ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidData, "missing content-length")
        })?;
    while request.len() < header_end + content_length {
        let count = stream.read(&mut buffer)?;
        if count == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "request ended before body",
            ));
        }
        request.extend_from_slice(&buffer[..count]);
    }
    Ok(
        String::from_utf8_lossy(&request[header_end..header_end + content_length])
            .to_ascii_lowercase(),
    )
}

fn write_http_response(mut stream: &TcpStream, body: &str) -> std::io::Result<()> {
    let response = format!(
        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
        body.len(),
        body
    );
    stream.write_all(response.as_bytes())?;
    stream.flush()
}

fn run_eve(
    project: &Path,
    home: &Path,
    credentials: &Path,
    config: &Path,
    trust: &Path,
    base_url: &str,
    args: &[&str],
) -> Output {
    run_eve_at(
        Path::new(EVE_BIN),
        project,
        home,
        credentials,
        config,
        trust,
        base_url,
        args,
    )
}

fn run_eve_at(
    binary: &Path,
    project: &Path,
    home: &Path,
    credentials: &Path,
    config: &Path,
    trust: &Path,
    base_url: &str,
    args: &[&str],
) -> Output {
    let mut command = Command::new(binary);
    command
        .current_dir(project)
        .args(args)
        .env_clear()
        .env(
            "PATH",
            std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_owned()),
        )
        .env("HOME", home)
        .env("EVE_CREDENTIALS_FILE", credentials)
        .env("EVE_CONFIG_FILE", config)
        .env("EVE_TRUST_FILE", trust)
        .env("EVE_PROVIDER_MOCK_API_KEY", "loopback-key")
        .env("EVE_PROVIDER_MOCK_BASE_URL", base_url)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().expect("spawn eve");
    let deadline = Instant::now() + PROCESS_TIMEOUT;
    loop {
        match child.try_wait().expect("poll eve") {
            Some(_) => break,
            None if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
            None => {
                let _ = child.kill();
                let _ = child.wait();
                panic!("eve timed out after {PROCESS_TIMEOUT:?}: {args:?}");
            }
        }
    }
    child.wait_with_output().expect("collect eve output")
}

fn assert_success(label: &str, output: &Output) {
    assert!(
        output.status.success(),
        "{label} failed: status={:?}\nstdout={}\nstderr={}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn high_water(text: &str) -> u64 {
    text.split_whitespace()
        .find_map(|token| token.strip_prefix("high-water="))
        .and_then(|value| value.trim_end_matches(';').parse().ok())
        .unwrap_or_else(|| panic!("replay did not report high-water: {text}"))
}

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let unique = format!(
            "{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("system time after epoch")
                .as_nanos()
        );
        let path = std::env::temp_dir().join("eve-coding-session").join(unique);
        fs::create_dir_all(&path).expect("create temp root");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}
