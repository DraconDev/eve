//! `eve recall`: one question, one request, the whole session.
//!
//! The contract this file holds down is the one the command exists
//! for — not "an answer came back", but *how* the answer was asked
//! for: every frame of the journal, in one request, with nothing
//! summarised, retrieved or chunked out of it. A mock provider is the
//! only honest witness to that: it counts requests and reads the body,
//! so a future change that starts paging the transcript fails here
//! instead of quietly answering from a window.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("eve-recall-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch");
        Self(dir)
    }
    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn eve() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_eve"))
}

fn isolated_cmd(dir: &Path, creds: &Path) -> Command {
    let mut cmd = Command::new(eve());
    cmd.current_dir(dir)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").expect("PATH"))
        .env("HOME", dir)
        .env("EVE_CONFIG_FILE", dir.join("config"))
        .env("EVE_PROJECT_CONFIG_FILE", dir.join("project-config"))
        .env("EVE_CREDENTIALS_FILE", creds)
        .env("EVE_NO_OPEN", "1");
    cmd
}

fn write_creds(path: &Path, base_url: &str) {
    std::fs::write(
        path,
        format!(
            "EVE_PROVIDER_OPENAI_API_KEY=sk-recall\nEVE_PROVIDER_OPENAI_BASE_URL={base_url}/v1\n"
        ),
    )
    .expect("creds");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).expect("0600");
    }
}

/// Reads one HTTP request, answering it with a single SSE chat reply.
///
/// The body is returned so the test can read exactly what the model
/// was shown; `requests` counts the calls, which is the claim.
fn serve_once(listener: &TcpListener, reply: &str) -> (String, u32) {
    let mut body = String::new();
    let mut requests = 0;
    listener.set_nonblocking(true).expect("nonblocking");
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        match listener.accept() {
            Ok((stream, _)) => {
                read_request(&stream, &mut body);
                requests += 1;
                respond(stream, reply);
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => break,
        }
    }
    (body, requests)
}

fn read_request(stream: &TcpStream, body: &mut String) {
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .expect("read timeout");
    let mut reader = BufReader::new(stream);
    let mut content_len = 0usize;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            break;
        }
        if let Some(rest) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            content_len = rest.trim().parse().unwrap_or(0);
        }
        if line == "\r\n" || line == "\n" {
            break;
        }
    }
    let mut buf = vec![0u8; content_len];
    if content_len > 0 {
        let _ = reader.read_exact(&mut buf);
    }
    body.push_str(&String::from_utf8_lossy(&buf));
}

fn respond(mut stream: TcpStream, reply: &str) {
    let frame = |delta: &str, finish: bool| {
        format!(
            "data: {{\"choices\":[{{\"delta\":{{\"content\":\"{delta}\"}},\"finish_reason\":{}}}]}}\n\n",
            if finish { "\"stop\"" } else { "null" }
        )
    };
    let sse = format!("{}{}data: [DONE]\n\n", frame(reply, false), frame("", true));
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n\r\n",
        sse.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(sse.as_bytes());
    let _ = stream.flush();
}

fn seed(root: &Path, creds: &Path, prompt: &str) {
    let out = isolated_cmd(root.parent().expect("parent"), creds)
        .args(["exec", "--demo", "--session-root"])
        .arg(root)
        .arg("--")
        .arg(prompt)
        .output()
        .expect("seed journal");
    assert!(
        out.status.success(),
        "seed failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn the_whole_journal_goes_in_one_request() {
    let scratch = Scratch::new("one");
    let dir = scratch.path();
    let proj = dir.join("proj");
    std::fs::create_dir_all(&proj).expect("proj");
    let creds = dir.join("credentials.env");
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    write_creds(&creds, &format!("http://127.0.0.1:{port}"));
    let root = proj.join(".eve-chat");
    seed(&root, &creds, "plant the first marker");
    seed(&root, &creds, "plant the second marker");

    let server = std::thread::spawn(move || serve_once(&listener, "both markers were planted"));
    // The seed writes `last-model`, so the recall asks with the model the
    // session used; the mock accepts any id.
    let out = isolated_cmd(&proj, &creds)
        .args(["recall", "--session-root"])
        .arg(&root)
        .args(["--provider", "openai", "--model", "gpt-4o-mini"])
        .arg("--")
        .arg("which markers were planted?")
        .output()
        .expect("run recall");
    let (body, requests) = server.join().expect("server");

    assert!(
        out.status.success(),
        "recall failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    // The claim: exactly one request, carrying both prompts.
    assert_eq!(requests, 1, "recall must make exactly one request");
    assert!(
        body.contains("plant the first marker"),
        "first prompt missing from the request: {body}"
    );
    assert!(
        body.contains("plant the second marker"),
        "second prompt missing from the request: {body}"
    );
    let answer = String::from_utf8_lossy(&out.stdout);
    assert!(
        answer.contains("both markers were planted"),
        "answer not printed: {answer}"
    );
    let receipt = String::from_utf8_lossy(&out.stderr);
    assert!(receipt.contains("1 request"), "receipt: {receipt}");
    assert!(receipt.contains("no chunking"), "receipt: {receipt}");
}

#[test]
fn the_subq_provider_path_carries_the_whole_transcript() {
    // The entry names SubQ Savant, so the provider name the contest uses
    // has to work through the same path: `subq` is not a key-optional
    // local provider, so this test stores a dummy key against a loopback
    // endpoint. What it proves is the wire path and the model id, not the
    // vendor's availability.
    let scratch = Scratch::new("subq");
    let dir = scratch.path();
    let proj = dir.join("proj");
    std::fs::create_dir_all(&proj).expect("proj");
    let creds = dir.join("credentials.env");
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    std::fs::write(
        &creds,
        format!(
            "EVE_PROVIDER_SUBQ_API_KEY=sk-mock\nEVE_PROVIDER_SUBQ_BASE_URL=http://127.0.0.1:{port}/v1\n"
        ),
    )
    .expect("creds");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&creds, std::fs::Permissions::from_mode(0o600)).expect("0600");
    }
    let root = proj.join(".eve-chat");
    seed(&root, &creds, "the savant path marker");

    let server = std::thread::spawn(move || serve_once(&listener, "savant read it all"));
    let out = isolated_cmd(&proj, &creds)
        .args(["recall", "--session-root"])
        .arg(&root)
        .args(["--provider", "subq", "--model", "subq-savant-latest"])
        .arg("--")
        .arg("what marker is in the journal?")
        .output()
        .expect("run recall");
    let (body, requests) = server.join().expect("server");

    assert!(
        out.status.success(),
        "subq recall failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(requests, 1, "the savant path is still exactly one request");
    assert!(body.contains("the savant path marker"), "{body}");
    assert!(
        body.contains("subq-savant-latest"),
        "the model id must reach the wire: {body}"
    );
    assert!(String::from_utf8_lossy(&out.stderr).contains("subq/subq-savant-latest"));
}

#[test]
fn a_transcript_over_budget_is_refused_not_trimmed() {
    let scratch = Scratch::new("budget");
    let dir = scratch.path();
    let proj = dir.join("proj");
    std::fs::create_dir_all(&proj).expect("proj");
    let creds = dir.join("credentials.env");
    write_creds(&creds, "http://127.0.0.1:9");
    let root = proj.join(".eve-chat");
    seed(&root, &creds, "a marker that will not fit");

    let out = isolated_cmd(&proj, &creds)
        .args(["recall", "--session-root"])
        .arg(&root)
        .args(["--budget-kb", "0"])
        .arg("--dry-run")
        .arg("--")
        .arg("anything")
        .output()
        .expect("run recall");
    assert_eq!(out.status.code(), Some(3), "refusal exit code");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("refused"), "{err}");
    assert!(err.contains("reads everything or sends nothing"), "{err}");
    assert!(out.stdout.is_empty(), "a refusal prints no answer");
}

#[test]
fn a_dry_run_measures_without_calling_anything() {
    let scratch = Scratch::new("dry");
    let dir = scratch.path();
    let proj = dir.join("proj");
    std::fs::create_dir_all(&proj).expect("proj");
    let creds = dir.join("credentials.env");
    write_creds(&creds, "http://127.0.0.1:9");
    let root = proj.join(".eve-chat");
    seed(&root, &creds, "measure me");

    let out = isolated_cmd(&proj, &creds)
        .args(["recall", "--session-root"])
        .arg(&root)
        .args([
            "--dry-run",
            "--provider",
            "openai",
            "--model",
            "gpt-4o-mini",
        ])
        .arg("--")
        .arg("what was measured?")
        .output()
        .expect("run recall");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("would send"), "{text}");
    assert!(text.contains("in one request"), "{text}");
}
