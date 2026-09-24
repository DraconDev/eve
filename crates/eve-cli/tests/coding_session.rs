//! Production-path coverage for the coding loadout.
//!
//! This test deliberately launches the real `eve` executable.  Keeping the
//! executable boundary here means the test exercises `ChatSession::open`,
//! production loadout activation, the provider adapter, the subprocess
//! supervisor, and the journal rather than a test-only session clone.

use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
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
    fs::write(&credentials, "{}\n").expect("write credentials file");
    fs::write(
        &catalog,
        r#"{"ids":["mock-model"],"fetched_at":1,"source":"loopback"}"#,
    )
    .expect("write model catalog");
    fs::write(&config, "[policy]\ndestructive_ask = false\n").expect("write config");

    let server = FixtureServer::start(2).expect("start loopback provider");
    let first_edit = json_string(&project.join("note.txt").to_string_lossy());
    let first_body = tool_plan_response(&first_edit);
    let second_body = text_response("resumed");
    let server_thread = thread::spawn(move || {
        server.serve(vec![first_body, second_body])
    });

    let first = run_eve(
        &project,
        &home,
        &credentials,
        &config,
        &trust,
        &server.base_url,
        &["exec", session_root.to_str().expect("utf-8 session root"), "--", "edit and verify"],
    );
    assert_success("first coding turn", &first);

    let second = run_eve(
        &project,
        &home,
        &credentials,
        &config,
        &trust,
        &server.base_url,
        &["exec", session_root.to_str().expect("utf-8 session root"), "--", "resume"],
    );
    assert_success("resumed coding turn", &second);

    server_thread
        .join()
        .expect("loopback provider thread")
        .expect("serve both provider requests");

    let first_stdout = String::from_utf8_lossy(&first.stdout);
    assert!(first_stdout.contains("verified"), "first turn: {first_stdout}");
    let second_stdout = String::from_utf8_lossy(&second.stdout);
    assert!(second_stdout.contains("resumed"), "second turn: {second_stdout}");
    assert_eq!(
        fs::read_to_string(project.join("note.txt")).expect("read edited file"),
        "after\n"
    );

    let requests = server
        .requests()
        .expect("collect provider requests");
    assert_eq!(requests.len(), 2, "one request per exec turn");
    assert!(requests[0].contains("fs/read"), "request tools: {}", requests[0]);
    assert!(requests[0].contains("fs/edit"), "request tools: {}", requests[0]);
    assert!(requests[0].contains("bash/run"), "request tools: {}", requests[0]);
    assert!(requests[0].contains("mock-model"), "request model: {}", requests[0]);
    assert!(requests[1].contains("fs/edit"), "resumed request tools: {}", requests[1]);

    let journal = fs::read_to_string(session_root.join("segments/00000000.journal"))
        .expect("read coding journal");
    assert!(journal.contains("call-admitted"), "journal: {journal}");
    assert!(journal.contains("call-settled"), "journal: {journal}");
    assert!(journal.contains("call-edit-1"), "journal: {journal}");
    assert!(journal.contains("call-verify-1"), "journal: {journal}");

    let first_replay = run_eve(
        &project,
        &home,
        &credentials,
        &config,
        &trust,
        &server.base_url,
        &["replay", session_root.join("segments").to_str().expect("utf-8 segments"), "chat"],
    );
    assert_success("replay after first turn", &first_replay);
    let first_replay_text = String::from_utf8_lossy(&first_replay.stdout);
    let first_high_water = high_water(&first_replay_text);
    assert!(first_high_water > 0, "replay: {first_replay_text}");

    let final_replay = run_eve(
        &project,
        &home,
        &credentials,
        &config,
        &trust,
        &server.base_url,
        &["replay", session_root.join("segments").to_str().expect("utf-8 segments"), "chat"],
    );
    assert_success("replay after resume", &final_replay);
    let final_replay_text = String::from_utf8_lossy(&final_replay.stdout);
    let final_high_water = high_water(&final_replay_text);
    assert!(
        final_high_water > first_high_water,
        "resume must append journal events: first={first_high_water}, final={final_high_water}"
    );
    assert!(final_replay_text.contains("call-settled"), "replay: {final_replay_text}");
}

struct FixtureServer {
    listener: TcpListener,
    base_url: String,
    requests_rx: Receiver<String>,
    requests_tx: mpsc::Sender<String>,
}

impl FixtureServer {
    fn start(expected_connections: usize) -> std::io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let address = listener.local_addr()?;
        let (requests_tx, requests_rx) = mpsc::channel();
        // Keep the receiver alive until the test collects the requests.  The
        // channel is unbounded, so the server never blocks on a slow assertion.
        drop(requests_rx);
        let (requests_tx, requests_rx) = mpsc::channel();
        let _ = expected_connections;
        Ok(Self {
            listener,
            base_url: format!("http://{address}"),
            requests_rx,
            requests_tx,
        })
    }

    fn serve(self, responses: Vec<String>) -> Result<(), String> {
        self.listener
            .set_nonblocking(true)
            .map_err(|error| format!("set listener nonblocking: {error}"))?;
        let deadline = Instant::now() + SERVER_DEADLINE;
        let mut streams = Vec::new();
        while streams.len() < responses.len() {
            if Instant::now() >= deadline {
                return Err(format!(
                    "timed out waiting for {} provider requests (got {})",
                    responses.len(),
                    streams.len()
                ));
            }
            match self.listener.accept() {
                Ok((stream, _)) => {
                    stream
                        .set_read_timeout(Some(REQUEST_TIMEOUT))
                        .map_err(|error| format!("set read timeout: {error}"))?;
                    stream
                        .set_write_timeout(Some(REQUEST_TIMEOUT))
                        .map_err(|error| format!("set write timeout: {error}"))?;
                    let request = read_http_request(&stream).map_err(|error| {
                        format!("read provider request {}: {error}", streams.len() + 1)
                    })?;
                    self.requests_tx
                        .send(request)
                        .map_err(|error| format!("record provider request: {error}"))?;
                    write_http_response(&stream, &responses[streams.len()])
                        .map_err(|error| format!("write provider response: {error}"))?;
                    streams.push(stream);
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(2));
                }
                Err(error) => return Err(format!("accept provider connection: {error}")),
            }
        }
        Ok(())
    }

    fn requests(self) -> Result<Vec<String>, String> {
        // The server owns the sender, so this method is called only after the
        // serving thread has returned in the test body below.
        unreachable!("requests are collected from FixtureServer::request_channel")
    }
}

// The test needs the receiver after moving the server into its thread.  Keep
// the channel in a separate small handle rather than duplicating request
// bookkeeping in the protocol fixture.
struct ServerHandle {
    base_url: String,
    requests: Receiver<String>,
}

impl FixtureServer {
    fn start_with_handle() -> std::io::Result<(ServerHandle, Self)> {
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let address = listener.local_addr()?;
        let (requests_tx, requests) = mpsc::channel();
        Ok((
            ServerHandle {
                base_url: format!("http://{address}"),
                requests,
            },
            Self {
                listener,
                base_url: String::new(),
                requests_rx: mpsc::channel().1,
                requests_tx,
            },
        ))
    }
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

fn sse_response(text: &str, tool_calls: &str, finish_reason: &str) -> String {
    let text_delta = if text.is_empty() {
        String::new()
    } else {
        format!(
            "data: {{\"choices\":[{{\"delta\":{{\"content\":{}}},\"finish_reason\":null}}]}}\n\n",
            json_string(text)
        )
    };
    let tool_deltas = tool_calls
        .split('\n')
        .filter(|line| !line.is_empty())
        .map(|line| format!("data: {line}\n\n"))
        .collect::<String>();
    format!(
        "{text_delta}{tool_deltas}data: {{\"choices\":[{{\"delta\":{{}},\"finish_reason\":\"{finish_reason}\"}}]}}\n\ndata: {{\"choices\":[],\"usage\":{{\"prompt_tokens\":11,\"completion_tokens\":7,\"total_tokens\":18}}}}\n\ndata: [DONE]\n\n"
    )
}

fn tool_plan_response(edit_path: &str) -> String {
    let read = format!(
        "data: {{\"choices\":[{{\"delta\":{{\"tool_calls\":[{{\"index\":0,\"id\":\"call-read-1\",\"function\":{{\"name\":\"fs/read\",\"arguments\":\"{{\\\"path\\\":{path}}}\"}}}]}},\"finish_reason\":null}}]}}",
        path = edit_path
    );
    let edit = format!(
        "data: {{\"choices\":[{{\"delta\":{{\"tool_calls\":[{{\"index\":1,\"id\":\"call-edit-1\",\"function\":{{\"name\":\"fs/edit\",\"arguments\":\"{{\\\"path\\\":{path},\\\"expected\\\":\\\"before\\\",\\\"replacement\\\":\\\"after\\\"}}\"}}}]}},\"finish_reason\":null}}]}}",
        path = edit_path
    );
    let verify = "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":2,\"id\":\"call-verify-1\",\"function\":{\"name\":\"bash/run\",\"arguments\":\"{\\\"command\\\":\\\"grep -q after note.txt && printf verified\\\"}\"}}]},\"finish_reason\":null}]}";
    format!("{read}\n{edit}\n{verify}\n\ndata: {{\"choices\":[{{\"delta\":{{}},\"finish_reason\":\"tool_calls\"}}]}}\n\ndata: {{\"choices\":[],\"usage\":{{\"prompt_tokens\":11,\"completion_tokens\":7,\"total_tokens\":18}}}}\n\ndata: [DONE]\n\n")
}

fn text_response(text: &str) -> String {
    sse_response(text, "", "stop")
}

fn read_http_request(stream: &TcpStream) -> std::io::Result<String> {
    let mut request = Vec::new();
    let mut buffer = [0_u8; 4096];
    let mut header_end = None;
    while header_end.is_none() {
        let count = stream.read(&mut buffer)?;
        if count == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "request ended before headers",
            ));
        }
        request.extend_from_slice(&buffer[..count]);
        header_end = request.windows(4).position(|window| window == b"\r\n\r\n");
    }
    let header_end = header_end.expect("checked above") + 4;
    let headers = String::from_utf8_lossy(&request[..header_end]).to_ascii_lowercase();
    let content_length = headers
        .lines()
        .find_map(|line| line.strip_prefix("content-length:"))
        .and_then(|value| value.trim().parse::<usize>().ok())
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "missing content-length"))?;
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
    Ok(String::from_utf8_lossy(&request[header_end..header_end + content_length]).to_ascii_lowercase())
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
        .env("PATH", std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_owned()))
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
            Instant::now().elapsed().as_nanos()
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
