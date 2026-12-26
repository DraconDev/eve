//! MCP argv gate: `eve mcp probe` negotiates the fixture server,
//! lists its capabilities, optionally calls a tool, and fails closed
//! everywhere else.

use std::path::PathBuf;
use std::process::Command;

fn eve() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_eve"))
}

fn fixture_mcp() -> PathBuf {
    eve_test_support::binaries::sibling_bin("fixture-mcp")
}

#[test]
fn mcp_probe_negotiates_and_lists_the_fixture() {
    let output = Command::new(eve())
        .args(["mcp", "probe", "--"])
        .arg(fixture_mcp())
        .arg("good")
        .output()
        .expect("eve runs");
    let stdout = String::from_utf8(output.stdout).expect("probe output is text");
    assert!(
        output.status.success(),
        "probe succeeds against the fixture: {stdout} {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(stdout.contains("negotiated"), "{stdout}");
    assert!(stdout.contains("mcp/fixture-mcp/echo"), "{stdout}");
}

#[test]
fn mcp_probe_call_invokes_one_tool() {
    let output = Command::new(eve())
        .args([
            "mcp",
            "probe",
            "--call",
            "echo",
            "--args",
            "{\"text\":\"alpha-ok\"}",
            "--",
        ])
        .arg(fixture_mcp())
        .arg("good")
        .output()
        .expect("eve runs");
    let stdout = String::from_utf8(output.stdout).expect("probe output is text");
    assert!(
        output.status.success(),
        "probe --call succeeds: {stdout} {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(stdout.contains("call mcp/fixture-mcp/echo"), "{stdout}");
    assert!(stdout.contains("alpha-ok"), "{stdout}");
}

#[test]
fn mcp_probe_fails_closed() {
    // A missing binary names the spawn step and exits 1.
    let output = Command::new(eve())
        .args(["mcp", "probe", "--", "/nonexistent/fixture-mcp"])
        .output()
        .expect("eve runs");
    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("spawn"),
        "spawn step named: {output:?}"
    );
    // Bad verbs exit 2 with usage.
    for args in [
        vec!["mcp"],
        vec!["mcp", "probe"],
        vec!["mcp", "probe", "--", "rel/bin"],
        vec!["mcp", "poke", "--", "/bin/fx"],
    ] {
        let output = Command::new(eve()).args(&args).output().expect("eve runs");
        assert_eq!(
            output.status.code(),
            Some(2),
            "{args:?} exits 2: {output:?}"
        );
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("eve mcp probe"),
            "{args:?} shows usage"
        );
    }
}

/// One provider that answers every request with "ok" and keeps what it was
/// sent.
fn provider() -> (String, std::sync::mpsc::Receiver<String>) {
    use std::io::{Read as _, Write as _};
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("bind");
    let url = format!("http://{}", listener.local_addr().expect("address"));
    let (sender, seen) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.expect("accept");
            let mut raw = Vec::new();
            let mut chunk = [0u8; 8192];
            loop {
                let text = String::from_utf8_lossy(&raw).to_ascii_lowercase();
                if let Some((head, body)) = text.split_once("\r\n\r\n") {
                    let length = head
                        .lines()
                        .find_map(|line| line.strip_prefix("content-length: "))
                        .and_then(|length| length.trim().parse::<usize>().ok())
                        .unwrap_or(0);
                    if body.len() >= length {
                        break;
                    }
                }
                match stream.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(read) => raw.extend_from_slice(&chunk[..read]),
                }
            }
            let _ = sender.send(String::from_utf8_lossy(&raw).into_owned());
            let body = "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    (url, seen)
}

/// A saved server is off until it is turned on, on only in that project,
/// and a server that stops working never stops the chat.
#[test]
fn a_saved_server_reaches_only_the_project_it_is_on_in() {
    let home = std::env::temp_dir().join(format!("eve-saved-servers-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    let (one, two) = (home.join("one"), home.join("two"));
    std::fs::create_dir_all(&one).expect("project");
    std::fs::create_dir_all(&two).expect("project");
    let server = home.join("server");
    // A link, not a copy: a program another test starts would hold the new
    // file open for a moment, and one open for writing cannot be run.
    std::os::unix::fs::symlink(fixture_mcp(), &server).expect("link the fixture");
    let (url, seen) = provider();
    let run = |project: &std::path::Path, args: &[&str]| {
        let output = Command::new(eve())
            .current_dir(project)
            .args(args)
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", &home)
            .env("EVE_CREDENTIALS_FILE", home.join("config/credentials.env"))
            .env("EVE_PROVIDER_MOCK_API_KEY", "loopback-key")
            .env("EVE_PROVIDER_MOCK_BASE_URL", &url)
            .stdin(std::process::Stdio::null())
            .output()
            .expect("eve runs");
        (
            output.status.success(),
            String::from_utf8_lossy(&output.stdout).into_owned()
                + &String::from_utf8_lossy(&output.stderr),
        )
    };
    let ask = |project: &std::path::Path| {
        let (ok, text) = run(
            project,
            &["exec", "--provider", "mock", "--model", "m1", "--", "hi"],
        );
        assert!(ok, "{text}");
        seen.recv_timeout(std::time::Duration::from_secs(5))
            .expect("the model was asked")
    };

    let program = server.to_str().expect("path");
    let (ok, text) = run(&one, &["mcp", "add", "tools", "--", program, "rich"]);
    assert!(ok && text.contains("off until"), "{text}");
    assert!(!ask(&one).contains("mcp__tools__pick"), "off to begin with");
    let (ok, text) = run(&one, &["mcp", "on", "tools"]);
    assert!(ok, "{text}");
    let asked = ask(&one);
    assert!(asked.contains("mcp__tools__pick"), "{asked}");
    assert!(asked.contains(r#""enum":["near","far"]"#), "{asked}");
    assert!(!ask(&two).contains("mcp__tools__pick"), "one project only");
    let (_, text) = run(&two, &["mcp", "list"]);
    assert!(text.contains("tools  off here"), "{text}");

    // Refusals say why and change nothing.
    let (ok, text) = run(&one, &["mcp", "add", "tools", "--", program, "good"]);
    assert!(!ok && text.contains("already saved"), "{text}");
    let (ok, text) = run(&one, &["mcp", "add", "bad", "--", program, "die-on-init"]);
    assert!(!ok && text.contains("did not start"), "{text}");
    let (ok, text) = run(&one, &["mcp", "tools", "tools", "nothing"]);
    assert!(!ok && text.contains("no tool called"), "{text}");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(home.join("config/tool-servers.json"))
            .expect("saved")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    std::fs::remove_file(&server).expect("break the server");
    let asked = ask(&one);
    assert!(!asked.contains("mcp__tools__pick"));
    assert!(
        asked.contains("The tool server tools did not start"),
        "{asked}"
    );
    let _ = std::fs::remove_dir_all(&home);
}
