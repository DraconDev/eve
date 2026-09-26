//! Local web-workbench transport for Eve.
//!
//! This crate is deliberately transport-only: it serves a small,
//! localhost-only HTTP/1.1 projection over a caller-owned session
//! service. It does not own the AgentLoop, journal, provider, tools,
//! or approval policy. The CLI daemon supplies the service and keeps
//! the existing durable runtime as the single source of truth.

use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::Duration;

pub mod view;

pub const FRONTEND_NAME: &str = "eve-web";
const MAX_REQUEST_BYTES: usize = 64 * 1024;
const MAX_HEADERS: usize = 32;
const LOOPBACK: &str = "127.0.0.1";
/// Per-connection read/write deadline. The server is
/// single-threaded, so without this one stalled client blocks
/// every later request. Loopback requests arrive in milliseconds;
/// anything slower is a wedged or hostile peer.
const REQUEST_DEADLINE: Duration = Duration::from_secs(5);

/// A host-owned session service consumed by the web transport.
///
/// Methods are synchronous so the first web slice can sit in front of
/// the existing `AgentLoop` without introducing a second runtime. A
/// later daemon may serialize calls onto its session worker.
pub trait SessionService {
    fn list_sessions(&self) -> Result<Vec<SessionSummary>, ServiceError>;
    fn replay(&self, session: &str, after: Option<u64>) -> Result<ReplayPage, ServiceError>;
    fn state(&self, session: &str) -> Result<SessionState, ServiceError>;
    fn submit(&self, session: &str, text: &str) -> Result<CommandReceipt, ServiceError>;
    fn answer(&self, session: &str, decision: &str) -> Result<CommandReceipt, ServiceError>;
    fn cancel(&self, session: &str) -> Result<CommandReceipt, ServiceError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceError {
    pub code: &'static str,
    pub message: String,
}

impl ServiceError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl std::fmt::Display for ServiceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for ServiceError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionSummary {
    pub id: String,
    pub high_water: Option<u64>,
    pub phase: String,
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayPage {
    pub events: Vec<SessionEvent>,
    pub truncated: bool,
    pub high_water: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionEvent {
    pub sequence: u64,
    pub kind: String,
    pub call: Option<String>,
    pub payload: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionState {
    pub id: String,
    pub high_water: Option<u64>,
    pub status: String,
    pub phase: String,
    pub pending_approval: Option<PendingApproval>,
    pub transcript: Vec<TranscriptLine>,
    pub tools: Vec<ToolState>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscriptLine {
    pub role: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolState {
    pub name: String,
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingApproval {
    pub tool: String,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandReceipt {
    pub accepted: bool,
    pub message: String,
    pub high_water: Option<u64>,
}

/// A localhost HTTP server. Binding is restricted to the IPv4 loopback
/// address; callers cannot accidentally expose the workbench on LAN.
#[derive(Debug)]
pub struct Workbench<S: SessionService> {
    service: S,
}

impl<S: SessionService> Workbench<S> {
    pub fn new(service: S) -> Self {
        Self { service }
    }

    /// Bind a loopback listener without starting a worker thread. The
    /// caller receives the actual port and can report it before the
    /// blocking `serve` call.
    pub fn bind(&self, port: u16) -> io::Result<(u16, TcpListener)> {
        let listener = TcpListener::bind((LOOPBACK, port))?;
        let local = listener.local_addr()?.port();
        Ok((local, listener))
    }

    /// Serve requests in the calling thread. The first web slice keeps
    /// one owner for the durable session; a future daemon worker can
    /// replace this loop without changing the HTTP contract.
    pub fn serve(self, listener: TcpListener) {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { continue };
            let _ = handle_connection(stream, &self.service);
        }
    }
}

#[derive(Debug)]
struct Request {
    method: String,
    path: String,
    body: String,
}

#[derive(Debug)]
struct Response {
    status: u16,
    content_type: &'static str,
    body: String,
}

impl Response {
    fn json(status: u16, body: String) -> Self {
        Self {
            status,
            content_type: "application/json",
            body,
        }
    }

    fn text(status: u16, body: impl Into<String>) -> Self {
        Self {
            status,
            content_type: "text/plain; charset=utf-8",
            body: body.into(),
        }
    }

    fn html(status: u16, body: impl Into<String>) -> Self {
        Self {
            status,
            content_type: "text/html; charset=utf-8",
            body: body.into(),
        }
    }
}

fn handle_connection<S: SessionService>(mut stream: TcpStream, service: &S) -> io::Result<()> {
    stream.set_read_timeout(Some(REQUEST_DEADLINE))?;
    stream.set_write_timeout(Some(REQUEST_DEADLINE))?;
    let request = match read_request(&mut stream) {
        Ok(request) => request,
        Err(error) => {
            write_response(&mut stream, &Response::text(400, error))?;
            return Ok(());
        }
    };
    let response = route(&request, service);
    write_response(&mut stream, &response)
}

fn read_request(stream: &mut TcpStream) -> Result<Request, String> {
    let mut reader = BufReader::new(stream.try_clone().map_err(|error| error.to_string())?);
    let mut request_line = String::new();
    reader
        .read_line(&mut request_line)
        .map_err(|error| error.to_string())?;
    if request_line.is_empty() || request_line.len() > MAX_REQUEST_BYTES {
        return Err("request line missing or too large".to_string());
    }
    let mut parts = request_line.split_whitespace();
    let method = parts.next().ok_or("missing method")?.to_ascii_uppercase();
    let path = parts.next().ok_or("missing path")?.to_string();
    let version = parts.next().ok_or("missing HTTP version")?;
    if parts.next().is_some() {
        return Err("malformed request line".to_string());
    }
    if version != "HTTP/1.1" && version != "HTTP/1.0" {
        return Err("unsupported HTTP version".to_string());
    }
    let mut headers = BTreeMap::new();
    for _ in 0..MAX_HEADERS {
        let mut line = String::new();
        reader
            .read_line(&mut line)
            .map_err(|error| error.to_string())?;
        if line == "\r\n" || line == "\n" {
            break;
        }
        if line.len() > 8192 {
            return Err("header too large".to_string());
        }
        let (name, value) = line.split_once(':').ok_or("malformed header")?;
        headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
    }
    let length = headers
        .get("content-length")
        .map(|value| value.parse::<usize>())
        .transpose()
        .map_err(|_| "invalid content-length")?
        .unwrap_or(0);
    if length > MAX_REQUEST_BYTES {
        return Err("request body too large".to_string());
    }
    let mut body = vec![0_u8; length];
    reader
        .read_exact(&mut body)
        .map_err(|error| error.to_string())?;
    Ok(Request {
        method,
        path,
        body: String::from_utf8(body).map_err(|_| "body is not UTF-8")?,
    })
}

fn route<S: SessionService>(request: &Request, service: &S) -> Response {
    let (path, query) = request
        .path
        .split_once('?')
        .unwrap_or((request.path.as_str(), ""));
    let response = match (request.method.as_str(), path) {
        ("GET", "/") => Response::html(200, INDEX_HTML),
        ("GET", "/api/v1/health") => Response::json(200, "{\"ok\":true}\n".to_string()),
        ("GET", "/api/v1/sessions") => match service.list_sessions() {
            Ok(sessions) => Response::json(200, json_sessions(&sessions)),
            Err(error) => error_response(error),
        },
        ("GET", "/api/v1/session") => {
            let Some(session) = query_value(query, "session") else {
                return Response::json(400, "{\"error\":\"missing session\"}\n".to_string());
            };
            match service.state(&session) {
                Ok(state) => Response::json(200, json_state(&state)),
                Err(error) => error_response(error),
            }
        }
        ("GET", "/api/v1/events") => {
            let Some(session) = query_value(query, "session") else {
                return Response::json(400, "{\"error\":\"missing session\"}\n".to_string());
            };
            let after = query_value(query, "after").and_then(|value| value.parse().ok());
            match service.replay(&session, after) {
                Ok(page) => Response::json(200, json_replay(&page)),
                Err(error) => error_response(error),
            }
        }
        ("POST", "/api/v1/prompt") => submit_request(request, service, false),
        ("POST", "/api/v1/approval") => submit_request(request, service, true),
        ("POST", "/api/v1/cancel") => {
            let Some(session) = query_value(query, "session") else {
                return Response::json(400, "{\"error\":\"missing session\"}\n".to_string());
            };
            match service.cancel(&session) {
                Ok(receipt) => Response::json(202, json_receipt(&receipt)),
                Err(error) => error_response(error),
            }
        }
        _ => Response::json(404, "{\"error\":\"not found\"}\n".to_string()),
    };
    response
}

fn submit_request<S: SessionService>(request: &Request, service: &S, approval: bool) -> Response {
    let Some(session) = form_value(&request.body, "session") else {
        return Response::json(400, "{\"error\":\"missing session\"}\n".to_string());
    };
    let result = if approval {
        let Some(decision) = form_value(&request.body, "decision") else {
            return Response::json(400, "{\"error\":\"missing decision\"}\n".to_string());
        };
        service.answer(&session, &decision)
    } else {
        let Some(text) = form_value(&request.body, "text") else {
            return Response::json(400, "{\"error\":\"missing text\"}\n".to_string());
        };
        service.submit(&session, &text)
    };
    match result {
        Ok(receipt) => Response::json(202, json_receipt(&receipt)),
        Err(error) => error_response(error),
    }
}

fn query_value(query: &str, key: &str) -> Option<String> {
    query.split('&').find_map(|pair| {
        let (name, value) = pair.split_once('=')?;
        (name == key).then(|| percent_decode(value))
    })
}

fn form_value(body: &str, key: &str) -> Option<String> {
    body.split('&').find_map(|pair| {
        let (name, value) = pair.split_once('=')?;
        (name == key).then(|| percent_decode(value))
    })
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'+' {
            out.push(b' ');
            index += 1;
        } else if bytes[index] == b'%' && index + 2 < bytes.len() {
            let high = (bytes[index + 1] as char).to_digit(16);
            let low = (bytes[index + 2] as char).to_digit(16);
            if let (Some(high), Some(low)) = (high, low) {
                out.push((high * 16 + low) as u8);
                index += 3;
            } else {
                out.push(bytes[index]);
                index += 1;
            }
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn error_response(error: ServiceError) -> Response {
    let status = match error.code {
        "not-found" => 404,
        "invalid-request" => 400,
        "conflict" => 409,
        // A failed prompt submit reaches here after the session
        // attempted it (journal, provider, or turn failure), so it
        // is a server-side failure, not a malformed request. Finer
        // 4xx/5xx classification awaits typed submission outcomes.
        "submit-failed" => 500,
        _ => 500,
    };
    Response::json(
        status,
        format!(
            "{{\"error\":\"{}\",\"message\":\"{}\"}}\n",
            json_escape(error.code),
            json_escape(&error.message)
        ),
    )
}

fn write_response(stream: &mut TcpStream, response: &Response) -> io::Result<()> {
    let reason = match response.status {
        200 => "OK",
        202 => "Accepted",
        400 => "Bad Request",
        404 => "Not Found",
        409 => "Conflict",
        _ => "Internal Server Error",
    };
    write!(stream, "HTTP/1.1 {} {reason}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\nX-Content-Type-Options: nosniff\r\n\r\n{}", response.status, response.content_type, response.body.len(), response.body)
}

fn json_escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            character if character.is_control() => {
                out.push_str(&format!("\\u{:04x}", character as u32))
            }
            character => out.push(character),
        }
    }
    out
}

fn json_sessions(sessions: &[SessionSummary]) -> String {
    let rows = sessions
        .iter()
        .map(|session| {
            format!(
                "{{\"id\":\"{}\",\"high_water\":{},\"phase\":\"{}\",\"status\":\"{}\"}}",
                json_escape(&session.id),
                json_option(session.high_water),
                json_escape(&session.phase),
                json_escape(&session.status)
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    format!("{{\"sessions\":[{rows}]}}\n")
}

fn json_replay(page: &ReplayPage) -> String {
    let rows = page
        .events
        .iter()
        .map(|event| {
            format!(
                "{{\"sequence\":{},\"kind\":\"{}\",\"call\":{},\"payload\":\"{}\"}}",
                event.sequence,
                json_escape(&event.kind),
                event
                    .call
                    .as_deref()
                    .map(|call| format!("\"{}\"", json_escape(call)))
                    .unwrap_or_else(|| "null".to_string()),
                json_escape(&event.payload)
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "{{\"events\":[{rows}],\"truncated\":{},\"high_water\":{}}}\n",
        page.truncated,
        json_option(page.high_water)
    )
}

fn json_state(state: &SessionState) -> String {
    let lines = state
        .transcript
        .iter()
        .map(|line| {
            format!(
                "{{\"role\":\"{}\",\"text\":\"{}\"}}",
                json_escape(&line.role),
                json_escape(&line.text)
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    let tools = state
        .tools
        .iter()
        .map(|tool| {
            format!(
                "{{\"name\":\"{}\",\"status\":\"{}\"}}",
                json_escape(&tool.name),
                json_escape(&tool.status)
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    let approval = state
        .pending_approval
        .as_ref()
        .map(|approval| {
            format!(
                "{{\"tool\":\"{}\",\"detail\":\"{}\"}}",
                json_escape(&approval.tool),
                json_escape(&approval.detail)
            )
        })
        .unwrap_or_else(|| "null".to_string());
    format!("{{\"id\":\"{}\",\"high_water\":{},\"status\":\"{}\",\"phase\":\"{}\",\"pending_approval\":{},\"transcript\":[{}],\"tools\":[{}]}}\n", json_escape(&state.id), json_option(state.high_water), json_escape(&state.status), json_escape(&state.phase), approval, lines, tools)
}

fn json_receipt(receipt: &CommandReceipt) -> String {
    format!(
        "{{\"accepted\":{},\"message\":\"{}\",\"high_water\":{}}}\n",
        receipt.accepted,
        json_escape(&receipt.message),
        json_option(receipt.high_water)
    )
}

fn json_option(value: Option<u64>) -> String {
    value
        .map(|number| number.to_string())
        .unwrap_or_else(|| "null".to_string())
}

const INDEX_HTML: &str = r#"<!doctype html>
<meta charset="utf-8">
<title>Eve Workbench</title>
<style>body{font:14px system-ui;margin:2rem;max-width:70rem}textarea{width:100%;height:8rem}pre{background:#f4f4f4;padding:1rem;white-space:pre-wrap}button{padding:.4rem .8rem}</style>
<h1>Eve Workbench</h1>
<p>Local session projection. The daemon owns execution; this page only renders state.</p>
<label>Session <input id="session" value="chat"></label>
<button onclick="loadState()">Refresh</button>
<button onclick="cancel()">Cancel</button>
<pre id="state">loading…</pre>
<form onsubmit="submitPrompt(event)"><textarea id="prompt" placeholder="Ask Eve to inspect or change code"></textarea><button>Send</button></form>
<pre id="events"></pre>
<script>
async function req(path, options={}) { const r=await fetch(path, options); return {status:r.status, body:await r.text()}; }
async function loadState(){const s=document.getElementById('session').value; const r=await req('/api/v1/session?session='+encodeURIComponent(s)); document.getElementById('state').textContent=r.body; const e=await req('/api/v1/events?session='+encodeURIComponent(s)+'&after=0'); document.getElementById('events').textContent=e.body;}
async function submitPrompt(e){e.preventDefault(); const s=document.getElementById('session').value; const text=document.getElementById('prompt').value; await req('/api/v1/prompt',{method:'POST',headers:{'content-type':'application/x-www-form-urlencoded'},body:'session='+encodeURIComponent(s)+'&text='+encodeURIComponent(text)}); document.getElementById('prompt').value=''; loadState();}
async function cancel(){const s=document.getElementById('session').value; await req('/api/v1/cancel?session='+encodeURIComponent(s),{method:'POST'}); loadState();}
loadState();
</script>
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Fake {
        submitted: Mutex<Vec<(String, String)>>,
    }

    impl SessionService for Fake {
        fn list_sessions(&self) -> Result<Vec<SessionSummary>, ServiceError> {
            Ok(vec![SessionSummary {
                id: "chat".into(),
                high_water: Some(2),
                phase: "ready".into(),
                status: "idle".into(),
            }])
        }
        fn replay(&self, _: &str, _: Option<u64>) -> Result<ReplayPage, ServiceError> {
            Ok(ReplayPage {
                events: vec![],
                truncated: false,
                high_water: Some(2),
            })
        }
        fn state(&self, session: &str) -> Result<SessionState, ServiceError> {
            Ok(SessionState {
                id: session.into(),
                high_water: Some(2),
                status: "idle".into(),
                phase: "ready".into(),
                pending_approval: None,
                transcript: vec![],
                tools: vec![],
            })
        }
        fn submit(&self, session: &str, text: &str) -> Result<CommandReceipt, ServiceError> {
            self.submitted
                .lock()
                .expect("lock")
                .push((session.into(), text.into()));
            Ok(CommandReceipt {
                accepted: true,
                message: "queued".into(),
                high_water: Some(2),
            })
        }
        fn answer(&self, _: &str, _: &str) -> Result<CommandReceipt, ServiceError> {
            Ok(CommandReceipt {
                accepted: true,
                message: "answered".into(),
                high_water: Some(2),
            })
        }
        fn cancel(&self, _: &str) -> Result<CommandReceipt, ServiceError> {
            Ok(CommandReceipt {
                accepted: true,
                message: "cancelled".into(),
                high_water: Some(2),
            })
        }
    }

    #[test]
    fn query_and_form_values_are_bounded_and_decoded() {
        assert_eq!(
            query_value("session=chat&after=3", "session").as_deref(),
            Some("chat")
        );
        assert_eq!(
            form_value("text=hello+world%21", "text").as_deref(),
            Some("hello world!")
        );
        assert_eq!(form_value("text=%ZZ", "text").as_deref(), Some("%ZZ"));
    }

    #[test]
    fn health_and_state_routes_are_json() {
        let fake = Fake::default();
        let request = Request {
            method: "GET".into(),
            path: "/api/v1/health".into(),
            body: String::new(),
        };
        let response = route(&request, &fake);
        assert_eq!(response.status, 200);
        assert!(response.body.contains("\"ok\":true"));
        let request = Request {
            method: "GET".into(),
            path: "/api/v1/session?session=chat".into(),
            body: String::new(),
        };
        assert!(route(&request, &fake).body.contains("\"id\":\"chat\""));
    }

    fn serve_fake() -> u16 {
        let workbench = Workbench::new(Fake::default());
        let (port, listener) = workbench.bind(0).expect("loopback binds");
        std::thread::spawn(move || workbench.serve(listener));
        port
    }

    fn round_trip(port: u16, raw: &str) -> String {
        use std::io::{Read, Write};
        use std::time::Duration;
        let mut stream =
            std::net::TcpStream::connect(("127.0.0.1", port)).expect("workbench accepts");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("timeout sets");
        stream.write_all(raw.as_bytes()).expect("request writes");
        let mut out = String::new();
        stream.read_to_string(&mut out).expect("response reads");
        out
    }

    /// A real browser request line (`GET / HTTP/1.1`) must serve the
    /// workbench page as HTML. The parser once accepted only
    /// two-part lines, so every browser hit 400 "malformed request
    /// line"; and the page was once served as text/plain, which
    /// renders as source under `nosniff` instead of running the UI.
    #[test]
    fn browser_request_line_serves_the_workbench_page() {
        let port = serve_fake();
        let response = round_trip(
            port,
            "GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
        );
        assert!(
            response.starts_with("HTTP/1.1 200 OK\r\n"),
            "browser GET / succeeds: {response:?}"
        );
        assert!(
            response.contains("Content-Type: text/html; charset=utf-8\r\n"),
            "page renders as HTML: {response:?}"
        );
        assert!(
            response.contains("<title>Eve Workbench</title>"),
            "page body served: {response:?}"
        );
    }

    /// HTTP/1.0 and HTTP/1.1 request lines are accepted; anything
    /// else on the line fails closed with 400.
    #[test]
    fn http_versions_are_checked_and_garbage_is_rejected() {
        let port = serve_fake();
        let ok = round_trip(
            port,
            "GET /api/v1/health HTTP/1.0\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
        );
        assert!(
            ok.starts_with("HTTP/1.1 200 OK\r\n"),
            "HTTP/1.0 accepted: {ok:?}"
        );
        for raw in [
            "GET /api/v1/health HTTP/9.9\r\nHost: x\r\n\r\n",
            "GET /api/v1/health\r\nHost: x\r\n\r\n",
            "GET /api/v1/health extra HTTP/1.1\r\nHost: x\r\n\r\n",
        ] {
            let response = round_trip(port, raw);
            assert!(
                response.starts_with("HTTP/1.1 400 "),
                "rejected with 400: {raw:?} -> {response:?}"
            );
        }
    }

    /// One stalled connection must not wedge the single-threaded
    /// server: the incomplete request hits the read deadline, the
    /// server answers and closes, and the next request is served.
    #[test]
    fn stalled_connection_hits_the_deadline() {
        use std::io::{Read, Write};
        use std::time::{Duration, Instant};
        let port = serve_fake();
        let mut stalled =
            std::net::TcpStream::connect(("127.0.0.1", port)).expect("stall connects");
        stalled
            .set_read_timeout(Some(Duration::from_secs(15)))
            .expect("timeout sets");
        stalled
            .write_all(b"GET /api/v1/health HTTP/1.1\r\nHost: x\r\n")
            .expect("partial headers write");
        let start = Instant::now();
        let mut out = String::new();
        stalled
            .read_to_string(&mut out)
            .expect("server closes the stall");
        assert!(
            start.elapsed() < Duration::from_secs(15),
            "deadline fired instead of hanging"
        );
        assert!(
            out.starts_with("HTTP/1.1 400 "),
            "stalled read fails closed: {out:?}"
        );
        let next = round_trip(
            port,
            "GET /api/v1/health HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
        );
        assert!(
            next.starts_with("HTTP/1.1 200 OK\r\n"),
            "later requests are served: {next:?}"
        );
    }

    #[test]
    fn submit_failed_maps_to_server_error() {
        let response = error_response(ServiceError::new("submit-failed", "turn failed"));
        assert_eq!(response.status, 500);
        assert!(response.body.contains("submit-failed"));
    }

    #[test]
    fn prompt_reaches_service_and_receipt_is_accepted() {
        let fake = Fake::default();
        let request = Request {
            method: "POST".into(),
            path: "/api/v1/prompt".into(),
            body: "session=chat&text=inspect".into(),
        };
        let response = route(&request, &fake);
        assert_eq!(response.status, 202);
        assert_eq!(
            fake.submitted.lock().expect("lock").as_slice(),
            &[("chat".into(), "inspect".into())]
        );
    }
}
