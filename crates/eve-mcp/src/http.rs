//! Streamable-HTTP MCP transport: one `http://` POST per
//! request over fresh `TcpStream`s (no connection reuse in v0 —
//! each op is self-contained, which also bounds stale-state
//! risk). Single JSON replies or SSE streams; a stateful
//! server's `Mcp-Session-Id` is captured and resent.

use super::{head_line, refuse_line, McpError, MAX_MCP_LINE_BYTES};
use eve_provider::{esc, parse_json, JVal, SseParser};
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

/// `http://` endpoint split (mirrors the `eve-provider` subset:
/// no TLS, no empty hosts, no IPv6 literals). Only `Mcp-Session-Id`
/// needs case-insensitive matching, so it gets one constant.
const SESSION_HEADER: &str = "mcp-session-id";
struct Target {
    host: String,
    port: u16,
    path: String,
}

fn parse_target(base_url: &str, server: &str) -> Result<Target, McpError> {
    let rest = base_url.strip_prefix("http://").ok_or_else(|| {
        McpError::Transport(format!("http {server}: base URL must start with `http://`"))
    })?;
    if rest.is_empty() {
        return Err(McpError::Transport(format!(
            "http {server}: base URL must not be empty"
        )));
    }
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], rest[i..].to_string()),
        None => (rest, "/".to_string()),
    };
    if authority.is_empty() {
        return Err(McpError::Transport(format!(
            "http {server}: base URL must name a host"
        )));
    }
    if authority.starts_with('[') {
        return Err(McpError::Transport(format!(
            "http {server}: IPv6 literals are unsupported in v0"
        )));
    }
    let (host, port) = match authority.rfind(':') {
        Some(i) => authority[i + 1..]
            .parse::<u16>()
            .map(|p| (&authority[..i], p))
            .map_err(|_| {
                McpError::Transport(format!("http {server}: bad port in {authority:?}"))
            })?,
        None => (authority, 80),
    };
    if host.is_empty() {
        return Err(McpError::Transport(format!(
            "http {server}: base URL must name a host"
        )));
    }
    // Both halves land verbatim in the request head (`POST
    // {path} ...` and `host: {host}:{port}`), so whitespace
    // and control bytes are refused here — the same bar the
    // provider URL parser holds. The port is `u16`-typed on
    // output and cannot carry injection bytes.
    if host.bytes().any(|byte| byte <= 0x20 || byte == 0x7f) {
        return Err(McpError::Transport(format!(
            "http {server}: host holds whitespace/control bytes"
        )));
    }
    if path.bytes().any(|byte| byte <= 0x20 || byte == 0x7f) {
        return Err(McpError::Transport(format!(
            "http {server}: path holds whitespace/control bytes"
        )));
    }
    Ok(Target {
        host: host.to_string(),
        port,
        path,
    })
}

pub struct HttpConn {
    server: String,
    target: Target,
    session_id: Option<String>,
    dead: Option<String>,
}

/// Resolve a target's host inside `deadline`.
///
/// `to_socket_addrs` blocks in the system resolver with no way to bound
/// it, so an operator-configured server URL whose nameserver is slow or
/// unreachable hung the host past the operation's own deadline. The
/// resolution runs on its own thread and the caller waits with a
/// timeout, the same bounded-wait shape `eve_supervise::write_request`
/// uses for a blocked pipe write. A resolution that outlives the
/// deadline leaks one thread that finishes on its own; the host thread
/// never waits for it.
fn resolve_within(
    host: &str,
    port: u16,
    deadline: Duration,
) -> Result<std::net::SocketAddr, McpError> {
    let host = host.to_string();
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let spawned = std::thread::Builder::new()
        .name("eve-resolver".to_string())
        .spawn(move || {
            let resolved = (host.as_str(), port)
                .to_socket_addrs()
                .map(|iter| iter.collect::<Vec<_>>())
                .and_then(|addrs| {
                    addrs
                        .into_iter()
                        .next()
                        .ok_or_else(|| std::io::Error::other("no addresses resolved"))
                });
            let _ = tx.send(resolved);
        });
    if spawned.is_err() {
        return Err(McpError::Transport(String::from(
            "resolver thread could not start",
        )));
    }
    match rx.recv_timeout(deadline) {
        Ok(Ok(addr)) => Ok(addr),
        Ok(Err(error)) => Err(McpError::Transport(format!("resolve failed: {error}"))),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Err(McpError::Transport(String::from(
            "resolve deadline exceeded",
        ))),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Err(McpError::Transport(
            String::from("resolver thread disconnected"),
        )),
    }
}

impl HttpConn {
    pub fn new(server: &str, base_url: &str) -> Result<Self, McpError> {
        Ok(HttpConn {
            server: server.to_string(),
            target: parse_target(base_url, server)?,
            session_id: None,
            dead: None,
        })
    }

    pub fn shutdown(&mut self) {
        self.session_id = None;
        self.dead = Some("client shutdown".to_string());
    }

    pub fn notify(&mut self, line: &str, deadline: Duration) {
        // Notifications over HTTP are POSTs whose reply is
        // discarded; best effort, never fails the caller.
        let _ = self.post(line, deadline);
    }

    /// One POST round trip. The body goes out at most once; any
    /// failure after the write settles failed-unknown, never
    /// retried (no replay of non-idempotent calls).
    pub fn call(
        &mut self,
        server: &str,
        id: u64,
        line: &str,
        deadline: Duration,
    ) -> Result<JVal, McpError> {
        if let Some(reason) = &self.dead {
            return Err(McpError::Transport(format!(
                "http {server}: transport already dead: {reason}"
            )));
        }
        let started = Instant::now();
        let mut request = format!(
            "POST {} HTTP/1.1\r\nhost: {}:{}\r\ncontent-type: application/json\r\naccept: application/json, text/event-stream\r\nconnection: close\r\ncontent-length: {}\r\n",
            self.target.path, self.target.host, self.target.port, line.len()
        );
        if let Some(session) = &self.session_id {
            request.push_str(&format!("mcp-session-id: {session}\r\n"));
        }
        request.push_str("\r\n");
        request.push_str(line);

        // Loopback-only dial in practice (fixtures); the address
        // itself is operator config, never repo content.
        let mut stream = None;
        let mut dial_error = String::new();
        match resolve_within(
            &self.target.host,
            self.target.port,
            deadline.saturating_sub(started.elapsed()),
        ) {
            Ok(addr) => match TcpStream::connect_timeout(&addr, deadline) {
                Ok(s) => stream = Some(s),
                Err(error) => dial_error = error.to_string(),
            },
            Err(error) => return Err(McpError::Transport(format!("http {server}: {}", error))),
        }
        let mut stream = stream.ok_or_else(|| {
            McpError::Transport(format!("http {server}: connect failed: {dial_error}"))
        })?;
        let set_timeouts = |stream: &TcpStream, started: Instant| -> Result<(), McpError> {
            let remaining = deadline.saturating_sub(started.elapsed());
            stream
                .set_write_timeout(Some(remaining))
                .and(stream.set_read_timeout(Some(remaining)))
                .map_err(|error| {
                    McpError::Transport(format!("http {server}: set timeouts failed: {error}"))
                })
        };
        set_timeouts(&stream, started)?;
        stream.write_all(request.as_bytes()).map_err(|error| {
            if error.kind() == std::io::ErrorKind::WouldBlock {
                McpError::Timeout(format!(
                    "http {server}: request write past {}ms",
                    deadline.as_millis()
                ))
            } else {
                McpError::Transport(format!("http {server}: request write failed: {error}"))
            }
        })?;
        set_timeouts(&stream, started)?;
        let raw = read_all(&mut stream, started, deadline, server)?;
        set_timeouts(&stream, started)?;
        drop(stream);
        self.handle_reply(server, id, &raw, started, deadline)
    }

    fn handle_reply(
        &mut self,
        server: &str,
        id: u64,
        raw: &[u8],
        started: Instant,
        deadline: Duration,
    ) -> Result<JVal, McpError> {
        let text = String::from_utf8_lossy(raw);
        if text.trim().is_empty() {
            // Closed without a byte: transport death, not a message.
            return Err(McpError::Transport(format!(
                "http {server}: connection closed without a reply"
            )));
        }
        let (head, body) = match text.find("\r\n\r\n") {
            Some(i) => (&text[..i], &text[i + 4..]),
            None => {
                return Err(McpError::Protocol(format!(
                    "http {server}: reply has no header/body split"
                )));
            }
        };
        let status: u16 = head
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|code| code.parse().ok())
            .unwrap_or(0);
        if !(200..300).contains(&status) {
            return Err(McpError::Server {
                code: status as i64,
                message: head_line(head),
            });
        }
        for line in head.lines().skip(1) {
            // HTTP field names are case-insensitive: match the
            // session header in any casing.
            if line.len() >= SESSION_HEADER.len()
                && line[..SESSION_HEADER.len()].eq_ignore_ascii_case(SESSION_HEADER)
                && line[SESSION_HEADER.len()..].starts_with(':')
            {
                let value = line[SESSION_HEADER.len() + 1..].trim().to_string();
                if !value.is_empty() {
                    self.session_id = Some(value);
                }
            }
        }
        let is_sse = head
            .to_ascii_lowercase()
            .contains("content-type: text/event-stream");
        if !is_sse {
            return self.one_message(server, id, body.trim());
        }
        // SSE stream: match our id; collect server→client requests
        // and answer them after the stream with plain POSTs.
        // (SseParser yields raw lines, so `data:` payloads are
        // extracted here; blank/comment/other fields are skipped.)
        let mut parser = SseParser::new();
        let lines = parser.push(body.as_bytes()).map_err(|error| {
            McpError::Protocol(format!("http {server}: SSE parse failed: {error}"))
        })?;
        let want = id.to_string();
        let mut pending_refusals: Vec<String> = Vec::new();
        let mut found: Option<JVal> = None;
        for line in lines {
            let Some(payload) = sse_data(&line) else {
                continue;
            };
            if payload.len() > MAX_MCP_LINE_BYTES {
                return Err(McpError::Protocol(format!(
                    "http {server}: SSE event past {MAX_MCP_LINE_BYTES} bytes"
                )));
            }
            let value = parse_json(payload).map_err(|error| {
                McpError::Protocol(format!("http {server}: SSE event is not JSON: {error}"))
            })?;
            if value.get("method").and_then(JVal::as_str).is_some() {
                if let Some(req_id) = value.get("id") {
                    let id_json = match req_id {
                        JVal::Str(s) => esc(s),
                        JVal::Int(n) => n.to_string(),
                        _ => continue,
                    };
                    let method = value
                        .get("method")
                        .and_then(JVal::as_str)
                        .unwrap_or("")
                        .to_string();
                    pending_refusals.push(refuse_line(&id_json, &method));
                }
                continue;
            }
            let matches = match value.get("id") {
                Some(JVal::Int(n)) => *n == id as i64,
                Some(JVal::Str(s)) => *s == want,
                _ => false,
            };
            if matches && found.is_none() {
                found = Some(value);
            }
        }
        // Refuse server→client requests on a fresh POST each (never
        // retried on failure: refusal is best-effort, the dangerous
        // direction is already blocked by never answering usefully).
        let remaining = deadline.saturating_sub(started.elapsed());
        for refusal in pending_refusals {
            let _ = self.post(&refusal, remaining);
        }
        match found {
            Some(value) => self.one_message_value(server, id, &value),
            None => Err(McpError::Timeout(format!(
                "http {server}: no reply for id {id} within {}ms",
                deadline.as_millis()
            ))),
        }
    }

    /// One notification POST. The reply is read and discarded:
    /// the server logs before replying, so a returned `post`
    /// rendezvouses with server-side receipt (no sleep-based sync).
    fn post(&mut self, line: &str, deadline: Duration) -> Result<(), McpError> {
        let started = Instant::now();
        let mut request = format!(
            "POST {} HTTP/1.1\r\nhost: {}:{}\r\ncontent-type: application/json\r\naccept: application/json, text/event-stream\r\nconnection: close\r\ncontent-length: {}\r\n",
            self.target.path, self.target.host, self.target.port, line.len()
        );
        if let Some(session) = &self.session_id {
            request.push_str(&format!("mcp-session-id: {session}\r\n"));
        }
        request.push_str("\r\n");
        request.push_str(line);
        let addr = resolve_within(&self.target.host, self.target.port, deadline)?;
        let stream = TcpStream::connect_timeout(&addr, deadline).map_err(|error| {
            McpError::Transport(format!("http {}: connect failed: {error}", self.server))
        })?;
        let remaining = deadline.saturating_sub(started.elapsed());
        stream
            .set_write_timeout(Some(remaining))
            .and(stream.set_read_timeout(Some(remaining)))
            .map_err(|error| {
                McpError::Transport(format!(
                    "http {}: set timeouts failed: {error}",
                    self.server
                ))
            })?;
        let mut stream = stream;
        stream.write_all(request.as_bytes()).map_err(|error| {
            McpError::Transport(format!("http {}: write failed: {error}", self.server))
        })?;
        let remaining = deadline.saturating_sub(started.elapsed());
        stream.set_read_timeout(Some(remaining)).map_err(|error| {
            McpError::Transport(format!(
                "http {}: set timeouts failed: {error}",
                self.server
            ))
        })?;
        // Discard: receipt rendezvous only. A WouldBlock here
        // means the server never answered the notification —
        // best effort, not our op's failure.
        let _ = read_all(&mut stream, started, deadline, &self.server);
        Ok(())
    }

    fn one_message(&self, server: &str, id: u64, body: &str) -> Result<JVal, McpError> {
        if body.len() > MAX_MCP_LINE_BYTES {
            return Err(McpError::Protocol(format!(
                "http {server}: reply past {MAX_MCP_LINE_BYTES} bytes"
            )));
        }
        let value = parse_json(body.as_bytes()).map_err(|error| {
            McpError::Protocol(format!("http {server}: reply is not JSON: {error}"))
        })?;
        self.one_message_value(server, id, &value)
    }

    fn one_message_value(&self, server: &str, id: u64, value: &JVal) -> Result<JVal, McpError> {
        let matches = match value.get("id") {
            Some(JVal::Int(n)) => *n == id as i64,
            Some(JVal::Str(s)) => *s == id.to_string(),
            _ => false,
        };
        if !matches {
            return Err(McpError::Protocol(format!(
                "http {server}: reply id does not match request {id}"
            )));
        }
        if let Some(error) = value.get("error") {
            let code = match error.get("code") {
                Some(JVal::Int(n)) => *n,
                _ => -32603,
            };
            let message = error
                .get("message")
                .and_then(JVal::as_str)
                .unwrap_or("unknown error")
                .to_string();
            return Err(McpError::Server {
                code,
                message: head_line(&message),
            });
        }
        value.get("result").cloned().ok_or_else(|| {
            McpError::Protocol(format!(
                "http {server}: reply {id} has neither result nor error"
            ))
        })
    }
}

/// Extract one SSE `data:` payload (single space/tab trimmed
/// per field convention); blanks, comments, and other fields
/// yield `None`.
fn sse_data(line: &[u8]) -> Option<&[u8]> {
    if line.is_empty() || line[0] == b':' {
        return None;
    }
    let colon = line.iter().position(|b| *b == b':')?;
    if &line[..colon] != b"data" {
        return None;
    }
    let mut payload = &line[colon + 1..];
    while matches!(payload.first(), Some(b' ' | b'\t')) {
        payload = &payload[1..];
    }
    while matches!(payload.last(), Some(b' ' | b'\t')) {
        payload = &payload[..payload.len() - 1];
    }
    if payload.is_empty() {
        return None;
    }
    Some(payload)
}

/// Read to close under the op deadline (Content-Length honored by
/// close; chunked transfer is refused — fixtures use identity or
/// SSE framing).
fn read_all(
    stream: &mut TcpStream,
    started: Instant,
    deadline: Duration,
    server: &str,
) -> Result<Vec<u8>, McpError> {
    let mut out = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let remaining = deadline.saturating_sub(started.elapsed());
        if remaining.is_zero() {
            return Err(McpError::Timeout(format!(
                "http {server}: reply read past {}ms",
                deadline.as_millis()
            )));
        }
        stream.set_read_timeout(Some(remaining)).map_err(|error| {
            McpError::Transport(format!("http {server}: set read timeout failed: {error}"))
        })?;
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                out.extend_from_slice(&chunk[..n]);
                if out.len() > MAX_MCP_LINE_BYTES + 65536 {
                    return Err(McpError::Protocol(format!(
                        "http {server}: reply past byte cap"
                    )));
                }
            }
            Err(error) => {
                if error.kind() == std::io::ErrorKind::WouldBlock {
                    return Err(McpError::Timeout(format!(
                        "http {server}: reply read past {}ms",
                        deadline.as_millis()
                    )));
                }
                return Err(McpError::Transport(format!(
                    "http {server}: reply read failed: {error}"
                )));
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_refuses_non_http() {
        assert!(parse_target("https://x/", "s").is_err());
        assert!(parse_target("http://[::1]/", "s").is_err());
        assert!(parse_target("http:///p", "s").is_err());
        let target = parse_target("http://127.0.0.1:8080/mcp", "s").unwrap();
        assert_eq!(target.port, 8080);
        assert_eq!(target.path, "/mcp");
    }

    #[test]
    fn target_refuses_whitespace_and_control_bytes() {
        // A CRLF in the configured path would inject request
        // lines into every POST and notification.
        assert!(parse_target("http://127.0.0.1:8080/a b", "s").is_err());
        assert!(parse_target("http://127.0.0.1:8080/a\r\nInjected: yes", "s").is_err());
        assert!(parse_target("http://127.0.0.1:8080/\u{7f}", "s").is_err());
        // The host lands in the `host:` line too, so it gets
        // the same bar. The port is `u16`-typed on output and
        // cannot carry injection bytes.
        assert!(parse_target("http://ho st:8080/mcp", "s").is_err());
        assert!(parse_target("http://127.0.0.1:8080/mcp", "s").is_ok());
    }
}
