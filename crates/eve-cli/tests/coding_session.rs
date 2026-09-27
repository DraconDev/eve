//! Production-path coverage for the coding loadout.
//!
//! This test deliberately launches the real `eve` executable. Keeping the
//! executable boundary here means the test exercises `ChatSession::open`,
//! production loadout activation, the provider adapter, the subprocess
//! supervisor, and the journal rather than a test-only session clone.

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

#[test]
fn coding_loadout_drives_edit_verification_replay_and_resume() {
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
    fs::write(&config, "policy.destructive_ask = false\n").expect("write config");
    ensure_loadout_binaries();

    let edit_path = project.join("note.txt");
    let edit_path_json = json_string(&edit_path.to_string_lossy());
    // R1 follow-ups run on the exec path too: the first turn's
    // three settled plans queue one follow-up round, so the
    // server scripts the plan, the follow-up answer, then the
    // resumed turn's answer.
    let (base_url, requests_rx, server_thread) = start_fixture_server(vec![
        tool_plan_response(&edit_path_json),
        text_response("verified after follow-up"),
        text_response("resumed"),
    ]);

    let first = run_eve(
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
            "edit and verify",
        ],
    );
    assert_success("first coding turn", &first);

    let first_replay = run_eve(
        &project,
        &home,
        &credentials,
        &config,
        &trust,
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

    let second = run_eve(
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
        3,
        "first exec sends initial plus one follow-up, resume sends one"
    );
    assert!(
        requests[0].contains("fs/read"),
        "request tools: {}",
        requests[0]
    );
    assert!(
        requests[0].contains("fs/edit"),
        "request tools: {}",
        requests[0]
    );
    assert!(
        requests[0].contains("bash/run"),
        "request tools: {}",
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
        requests[1].contains("call-edit-1") && requests[1].contains("call-verify-1"),
        "follow-up correlates every settled plan: {}",
        requests[1]
    );
    assert!(
        requests[2].contains("fs/edit"),
        "resumed request tools: {}",
        requests[2]
    );

    let journal = String::from_utf8_lossy(
        &fs::read(session_root.join("segments/seg-000001.evej")).expect("read coding journal"),
    )
    .to_string();
    assert!(journal.contains("call_admitted"), "journal: {journal}");
    assert!(journal.contains("call_settled"), "journal: {journal}");
    assert!(journal.contains("call-edit-1"), "journal: {journal}");
    assert!(journal.contains("call-verify-1"), "journal: {journal}");

    let final_replay = run_eve(
        &project,
        &home,
        &credentials,
        &config,
        &trust,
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
}

fn ensure_loadout_binaries() {
    let profile_dir = Path::new(EVE_BIN)
        .parent()
        .expect("eve executable profile directory");
    let target_dir = profile_dir.parent().expect("Cargo target directory");
    let required = ["eve-fs", "eve-bash", "eve-git"];
    if required.iter().all(|name| profile_dir.join(name).is_file()) {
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
    for name in required {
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
    let verify_arguments = r#"{"command":"grep -q after note.txt && printf verified"}"#;
    format!(
        "{}{}{}data: {{\"choices\":[{{\"delta\":{{}},\"finish_reason\":\"tool_calls\"}}]}}\n\ndata: {{\"choices\":[],\"usage\":{{\"prompt_tokens\":11,\"completion_tokens\":7,\"total_tokens\":18}}}}\n\ndata: [DONE]\n\n",
        tool_delta(0, "call-read-1", "fs/read", &read_arguments),
        tool_delta(1, "call-edit-1", "fs/edit", &edit_arguments),
        tool_delta(2, "call-verify-1", "bash/run", verify_arguments),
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
    let mut command = Command::new(EVE_BIN);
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
