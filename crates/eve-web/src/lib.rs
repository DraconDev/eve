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
    /// View-vs-journal divergence over assistant text, in order.
    fn diff(&self, session: &str) -> Result<DiffReport, ServiceError>;
    /// Named journal snapshots (names only, no bytes).
    fn checkpoints(&self, session: &str) -> Result<CheckpointList, ServiceError>;
    /// Session-visible command catalog (palette metadata).
    fn commands(&self, session: &str) -> Result<CommandList, ServiceError>;
    /// Accumulated billed usage summed from journaled records.
    fn usage(&self, session: &str) -> Result<UsageSummary, ServiceError>;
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
    /// The tail of the view's lines, at most [`MAX_TRANSCRIPT_LINES`]
    /// entries. The full history is not lost: `/api/v1/replay` serves it
    /// from the journal, which is the durable record.
    pub transcript: Vec<TranscriptLine>,
    /// True when `transcript` is a window and older lines exist.
    pub transcript_truncated: bool,
    pub tools: Vec<ToolState>,
}

/// Transcript lines served per poll. The view appends every streamed
/// token forever, so cloning and re-serializing all of it on each poll
/// made a long session's page — and the daemon's work per request — grow
/// without bound. The window is the tail; `/api/v1/replay` remains the
/// complete, journal-backed history.
pub const MAX_TRANSCRIPT_LINES: usize = 2_000;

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

/// View-vs-journal divergence over assistant text, in order.
/// `divergent` carries at most the first two divergent pairs,
/// matching the CLI `/diff` report cap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffReport {
    pub view_lines: u64,
    pub journal_turns: u64,
    pub divergent: Vec<DivergentPair>,
}

/// One divergent assistant position: what the view shows versus
/// what the journal proves (empty when that side has no line).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DivergentPair {
    pub index: u64,
    pub view: String,
    pub journal: String,
}

/// Named journal snapshots, sorted ascending.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckpointList {
    pub checkpoints: Vec<String>,
}

/// Session-visible command catalog: the same metadata `/help`
/// and the palette render, as data. Argv-only commands absent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandList {
    pub commands: Vec<CommandEntry>,
}

/// One catalog row: canonical name plus discoverability
/// metadata. Markers never replace the approval policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandEntry {
    pub name: String,
    pub argument_hint: String,
    pub summary: String,
    pub category: String,
    pub surface: String,
    pub trust: String,
    pub destructive: bool,
}

/// Accumulated billed usage summed from journaled records.
/// `cost_usd_micro` sums priced rows only; it is null when no
/// priced row exists, and `unpriced_turns` counts the rest so a
/// partial cost is never mistaken for a whole one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageSummary {
    pub turns: u64,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub total_tokens: u64,
    pub cost_usd_micro: Option<u64>,
    pub unpriced_turns: u64,
    pub attempts: u64,
    pub latency_ms: u64,
    pub pricing_version: u32,
    pub skipped: u64,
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

/// Reads one CRLF- (or LF-) terminated line, never buffering more than
/// `cap + 1` bytes.
///
/// Both obvious shapes are post-hoc: `BufRead::read_line` grows a `String`
/// to the newline or EOF, and `read_until` into a `Vec` does the same, so
/// checking `len() > cap` afterwards only rejects memory the peer already
/// made this process allocate. The bound has to live in the reader, so the
/// line is read through `Read::take(cap + 1)`: the `Take` adapter stops
/// handing out bytes at the limit, `read_until` returns at that point even
/// though the stream has more, and the length check then fails on a buffer
/// that never grew past the cap. Nothing after the refused line is read, and
/// the caller answers 400 and closes, so the unread remainder never matters.
fn read_capped_line(reader: &mut impl BufRead, cap: usize, label: &str) -> Result<String, String> {
    let mut raw: Vec<u8> = Vec::new();
    let read = Read::take(reader, cap as u64 + 1)
        .read_until(b'\n', &mut raw)
        .map_err(|error| error.to_string())?;
    if read == 0 {
        return Ok(String::new());
    }
    if raw.len() > cap {
        return Err(format!("{label} too large"));
    }
    String::from_utf8(raw).map_err(|_| format!("{label} is not valid UTF-8"))
}

fn read_request(stream: &mut TcpStream) -> Result<Request, String> {
    let mut reader = BufReader::new(stream.try_clone().map_err(|error| error.to_string())?);
    let request_line = read_capped_line(&mut reader, MAX_REQUEST_BYTES, "request line")?;
    if request_line.is_empty() {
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
    let mut terminated = false;
    for _ in 0..MAX_HEADERS {
        let line = read_capped_line(&mut reader, 8192, "header too large")?;
        if line == "\r\n" || line == "\n" {
            terminated = true;
            break;
        }
        if line.is_empty() {
            return Err("truncated header block".to_string());
        }
        let (name, value) = line.split_once(':').ok_or("malformed header")?;
        // A repeated singleton silently taking the last value is the
        // ambiguity the provider header parser refuses outright, so this
        // parser refuses it too rather than guess which length to trust.
        let name = name.trim().to_ascii_lowercase();
        if headers
            .insert(name.clone(), value.trim().to_string())
            .is_some()
        {
            return Err(format!("duplicate header {name}"));
        }
    }
    // Running out of header slots without seeing the blank line means the
    // remaining header bytes would be read as the request body.
    if !terminated {
        return Err("too many headers".to_string());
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
            let after = match query_value(query, "after") {
                None => None,
                // A cursor is a sequence number. A client typo used to be
                // laundered into a full replay from the beginning, which
                // both hid the mistake and returned a page the client did
                // not ask for; refuse it here, where the contract says a
                // bad cursor is a 400.
                Some(raw) => match raw.parse::<u64>() {
                    Ok(value) => Some(value),
                    Err(_) => {
                        return Response::json(
                            400,
                            "{\"error\":\"invalid after cursor\"}\n".to_string(),
                        )
                    }
                },
            };
            match service.replay(&session, after) {
                Ok(page) => Response::json(200, json_replay(&page)),
                Err(error) => error_response(error),
            }
        }
        ("GET", "/api/v1/diff") => {
            let Some(session) = query_value(query, "session") else {
                return Response::json(400, "{\"error\":\"missing session\"}\n".to_string());
            };
            match service.diff(&session) {
                Ok(report) => Response::json(200, json_diff(&report)),
                Err(error) => error_response(error),
            }
        }
        ("GET", "/api/v1/checkpoints") => {
            let Some(session) = query_value(query, "session") else {
                return Response::json(400, "{\"error\":\"missing session\"}\n".to_string());
            };
            match service.checkpoints(&session) {
                Ok(list) => Response::json(200, json_checkpoints(&list)),
                Err(error) => error_response(error),
            }
        }
        ("GET", "/api/v1/commands") => {
            let Some(session) = query_value(query, "session") else {
                return Response::json(400, "{\"error\":\"missing session\"}\n".to_string());
            };
            match service.commands(&session) {
                Ok(list) => Response::json(200, json_commands(&list)),
                Err(error) => error_response(error),
            }
        }
        ("GET", "/api/v1/usage") => {
            let Some(session) = query_value(query, "session") else {
                return Response::json(400, "{\"error\":\"missing session\"}\n".to_string());
            };
            match service.usage(&session) {
                Ok(summary) => Response::json(200, json_usage(&summary)),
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
        // A route that needs a session another owner is already running
        // is a transient server condition, not a conflicting request: the
        // same request succeeds once the turn settles, and 409 would invite
        // the client to treat it as permanent. 503 with a named code keeps
        // "busy" answerable rather than turning it into a wait.
        "session-busy" => 503,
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

/// Reason phrase for a status line. A 503 that announced
/// "Internal Server Error" would tell the operator the workbench is
/// broken when it is answering "busy", so every status the routes
/// emit is named here.
fn reason_phrase(status: u16) -> &'static str {
    match status {
        200 => "OK",
        202 => "Accepted",
        400 => "Bad Request",
        404 => "Not Found",
        409 => "Conflict",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "Internal Server Error",
    }
}

fn write_response(stream: &mut TcpStream, response: &Response) -> io::Result<()> {
    let reason = reason_phrase(response.status);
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
    format!("{{\"id\":\"{}\",\"high_water\":{},\"status\":\"{}\",\"phase\":\"{}\",\"pending_approval\":{},\"transcript\":[{}],\"transcript_truncated\":{},\"tools\":[{}]}}\n", json_escape(&state.id), json_option(state.high_water), json_escape(&state.status), json_escape(&state.phase), approval, lines, state.transcript_truncated, tools)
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

fn json_diff(report: &DiffReport) -> String {
    let rows = report
        .divergent
        .iter()
        .map(|pair| {
            format!(
                "{{\"index\":{},\"view\":\"{}\",\"journal\":\"{}\"}}",
                pair.index,
                json_escape(&pair.view),
                json_escape(&pair.journal)
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "{{\"view_lines\":{},\"journal_turns\":{},\"divergent\":[{rows}]}}\n",
        report.view_lines, report.journal_turns
    )
}

fn json_checkpoints(list: &CheckpointList) -> String {
    let rows = list
        .checkpoints
        .iter()
        .map(|name| format!("\"{}\"", json_escape(name)))
        .collect::<Vec<_>>()
        .join(",");
    format!("{{\"checkpoints\":[{rows}]}}\n")
}

fn json_commands(list: &CommandList) -> String {
    let rows = list
        .commands
        .iter()
        .map(|command| {
            format!(
                "{{\"name\":\"{}\",\"argument_hint\":\"{}\",\"summary\":\"{}\",\"category\":\"{}\",\"surface\":\"{}\",\"trust\":\"{}\",\"destructive\":{}}}",
                json_escape(&command.name),
                json_escape(&command.argument_hint),
                json_escape(&command.summary),
                json_escape(&command.category),
                json_escape(&command.surface),
                json_escape(&command.trust),
                command.destructive
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    format!("{{\"commands\":[{rows}]}}\n")
}

fn json_usage(summary: &UsageSummary) -> String {
    format!(
        "{{\"turns\":{},\"prompt_tokens\":{},\"completion_tokens\":{},\"total_tokens\":{},\"cost_usd_micro\":{},\"unpriced_turns\":{},\"attempts\":{},\"latency_ms\":{},\"pricing_version\":{},\"skipped\":{}}}\n",
        summary.turns,
        summary.prompt_tokens,
        summary.completion_tokens,
        summary.total_tokens,
        json_option(summary.cost_usd_micro),
        summary.unpriced_turns,
        summary.attempts,
        summary.latency_ms,
        summary.pricing_version,
        summary.skipped
    )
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
<button onclick="showView('diff')">Diff</button>
<button onclick="showView('checkpoints')">Checkpoints</button>
<button onclick="showView('commands')">Commands</button>
<button onclick="showView('usage')">Usage</button>
<pre id="state">loading…</pre>
<form onsubmit="submitPrompt(event)"><textarea id="prompt" placeholder="Ask Eve to inspect or change code"></textarea><button>Send</button></form>
<pre id="events"></pre>
<script>
async function req(path, options={}) { const r=await fetch(path, options); return {status:r.status, body:await r.text()}; }
function isBusy(r){ return r.status===503 && r.body.indexOf('"error":"session-busy"')>=0; }
function show(el, r){ const out=document.getElementById(el); out.textContent = isBusy(r) ? 'session busy — a turn owns it; retry' : r.body; }
async function loadSessions(){const r=await req('/api/v1/sessions'); if(isBusy(r)) return; try{const ids=(JSON.parse(r.body).sessions||[]).map(s=>s.id); if(ids.length) document.getElementById('session').value=ids[0];}catch(e){}}
async function loadState(){const s=document.getElementById('session').value; const r=await req('/api/v1/session?session='+encodeURIComponent(s)); show('state', r); if(isBusy(r)) return; const e=await req('/api/v1/events?session='+encodeURIComponent(s)+'&after=0'); document.getElementById('events').textContent=e.body;}
async function showView(view){const s=document.getElementById('session').value; const r=await req('/api/v1/'+view+'?session='+encodeURIComponent(s)); show('events', r);}
async function submitPrompt(e){e.preventDefault(); const s=document.getElementById('session').value; const text=document.getElementById('prompt').value; const r=await req('/api/v1/prompt',{method:'POST',headers:{'content-type':'application/x-www-form-urlencoded'},body:'session='+encodeURIComponent(s)+'&text='+encodeURIComponent(text)}); if(isBusy(r)){show('state', r); return;} document.getElementById('prompt').value=''; loadState();}
async function cancel(){const s=document.getElementById('session').value; const r=await req('/api/v1/cancel?session='+encodeURIComponent(s),{method:'POST'}); if(isBusy(r)){show('state', r); return;} loadState();}
loadSessions().then(loadState);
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
                transcript_truncated: false,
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
        fn diff(&self, _: &str) -> Result<DiffReport, ServiceError> {
            Ok(DiffReport {
                view_lines: 3,
                journal_turns: 2,
                divergent: vec![DivergentPair {
                    index: 2,
                    view: "new \"text\"".into(),
                    journal: String::new(),
                }],
            })
        }
        fn checkpoints(&self, _: &str) -> Result<CheckpointList, ServiceError> {
            Ok(CheckpointList {
                checkpoints: vec!["safe".into()],
            })
        }
        fn commands(&self, _: &str) -> Result<CommandList, ServiceError> {
            Ok(CommandList {
                commands: vec![CommandEntry {
                    name: "diff".into(),
                    argument_hint: String::new(),
                    summary: "show drift".into(),
                    category: "navigation".into(),
                    surface: "session".into(),
                    trust: "builtin".into(),
                    destructive: false,
                }],
            })
        }
        fn usage(&self, _: &str) -> Result<UsageSummary, ServiceError> {
            Ok(UsageSummary {
                turns: 2,
                prompt_tokens: 11,
                completion_tokens: 7,
                total_tokens: 18,
                cost_usd_micro: None,
                unpriced_turns: 2,
                attempts: 2,
                latency_ms: 40,
                pricing_version: 1,
                skipped: 0,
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

    /// The four read views render byte-exact JSON: divergent text
    /// escapes quotes, and an all-unpriced ledger yields null
    /// cost rather than a zero that would read as free.
    #[test]
    fn read_view_routes_render_byte_exact_json() {
        let fake = Fake::default();
        for (path, expected) in [
            (
                "/api/v1/diff?session=chat",
                "{\"view_lines\":3,\"journal_turns\":2,\"divergent\":[{\"index\":2,\"view\":\"new \\\"text\\\"\",\"journal\":\"\"}]}\n",
            ),
            (
                "/api/v1/checkpoints?session=chat",
                "{\"checkpoints\":[\"safe\"]}\n",
            ),
            (
                "/api/v1/commands?session=chat",
                "{\"commands\":[{\"name\":\"diff\",\"argument_hint\":\"\",\"summary\":\"show drift\",\"category\":\"navigation\",\"surface\":\"session\",\"trust\":\"builtin\",\"destructive\":false}]}\n",
            ),
            (
                "/api/v1/usage?session=chat",
                "{\"turns\":2,\"prompt_tokens\":11,\"completion_tokens\":7,\"total_tokens\":18,\"cost_usd_micro\":null,\"unpriced_turns\":2,\"attempts\":2,\"latency_ms\":40,\"pricing_version\":1,\"skipped\":0}\n",
            ),
        ] {
            let request = Request {
                method: "GET".into(),
                path: path.into(),
                body: String::new(),
            };
            let response = route(&request, &fake);
            assert_eq!(response.status, 200, "{path}");
            assert_eq!(response.body, expected, "{path}");
        }
    }

    /// The served page discovers sessions instead of assuming
    /// `chat`, and links the four read views.
    #[test]
    fn workbench_page_discovers_sessions_and_views() {
        assert!(
            INDEX_HTML.contains("/api/v1/sessions"),
            "page fetches the session list"
        );
        for view in ["diff", "checkpoints", "commands", "usage"] {
            assert!(
                INDEX_HTML.contains(&format!("showView('{view}')")),
                "page links {view}"
            );
        }
    }

    /// A busy session reaches the page as a 503 with a named code, and
    /// the page reports that in words instead of printing the error body
    /// where the transcript belongs. A client that dumped
    /// `{"error":"session-busy",...}` into the state pane would look like
    /// a corrupt session rather than a turn that is still running.
    #[test]
    fn a_busy_route_answers_503_and_the_page_reports_it() {
        let response = error_response(ServiceError::new(
            "session-busy",
            "session chat is running a turn",
        ));
        assert_eq!(response.status, 503, "busy is retryable, not a conflict");
        assert!(
            response.body.contains("\"error\":\"session-busy\""),
            "the code is on the wire: {}",
            response.body
        );
        assert_eq!(
            reason_phrase(503),
            "Service Unavailable",
            "a 503 must not announce itself as a server fault"
        );
        assert!(
            INDEX_HTML.contains("\"error\":\"session-busy\""),
            "the page recognises the busy code"
        );
        assert!(
            INDEX_HTML.contains("session busy"),
            "the page says busy in words instead of printing the error"
        );
    }

    /// A service that answers busy is served as a real 503 over the
    /// socket, reason phrase included, so a client can tell "busy" from
    /// "the daemon is broken".
    #[test]
    fn a_busy_service_answers_503_over_the_socket() {
        struct Busy;
        impl SessionService for Busy {
            fn list_sessions(&self) -> Result<Vec<SessionSummary>, ServiceError> {
                Err(ServiceError::new("session-busy", "a turn owns it"))
            }
            fn replay(&self, _: &str, _: Option<u64>) -> Result<ReplayPage, ServiceError> {
                Err(ServiceError::new("session-busy", "a turn owns it"))
            }
            fn state(&self, _: &str) -> Result<SessionState, ServiceError> {
                Err(ServiceError::new("session-busy", "a turn owns it"))
            }
            fn submit(&self, _: &str, _: &str) -> Result<CommandReceipt, ServiceError> {
                Err(ServiceError::new("session-busy", "a turn owns it"))
            }
            fn answer(&self, _: &str, _: &str) -> Result<CommandReceipt, ServiceError> {
                Err(ServiceError::new("session-busy", "a turn owns it"))
            }
            fn cancel(&self, _: &str) -> Result<CommandReceipt, ServiceError> {
                Err(ServiceError::new("session-busy", "a turn owns it"))
            }
            fn diff(&self, _: &str) -> Result<DiffReport, ServiceError> {
                Err(ServiceError::new("session-busy", "a turn owns it"))
            }
            fn checkpoints(&self, _: &str) -> Result<CheckpointList, ServiceError> {
                Err(ServiceError::new("session-busy", "a turn owns it"))
            }
            fn commands(&self, _: &str) -> Result<CommandList, ServiceError> {
                Err(ServiceError::new("session-busy", "a turn owns it"))
            }
            fn usage(&self, _: &str) -> Result<UsageSummary, ServiceError> {
                Err(ServiceError::new("session-busy", "a turn owns it"))
            }
        }
        let workbench = Workbench::new(Busy);
        let (port, listener) = workbench.bind(0).expect("loopback binds");
        std::thread::spawn(move || workbench.serve(listener));
        let raw = round_trip(
            port,
            "GET /api/v1/session?session=chat HTTP/1.1\r\nHost: localhost\r\n\r\n",
        );
        assert!(
            raw.starts_with("HTTP/1.1 503 Service Unavailable"),
            "busy names itself in the status line: {raw:?}"
        );
        assert!(
            raw.contains("\"error\":\"session-busy\""),
            "the body carries the code: {raw:?}"
        );
    }

    /// Every `?session=` route needs its session: a missing
    /// parameter is an explicit 400, never a default session.
    #[test]
    fn read_view_routes_reject_a_missing_session() {
        let fake = Fake::default();
        for path in [
            "/api/v1/diff",
            "/api/v1/checkpoints",
            "/api/v1/commands",
            "/api/v1/usage",
        ] {
            let request = Request {
                method: "GET".into(),
                path: path.into(),
                body: String::new(),
            };
            let response = route(&request, &fake);
            assert_eq!(response.status, 400, "{path}");
            assert!(response.body.contains("missing session"), "{path}");
        }
    }

    fn serve_fake() -> u16 {
        let workbench = Workbench::new(Fake::default());
        let (port, listener) = workbench.bind(0).expect("loopback binds");
        std::thread::spawn(move || workbench.serve(listener));
        port
    }

    fn round_trip(port: u16, raw: &str) -> String {
        round_trip_allowing_reset(port, raw)
            .expect("the server answered before closing the connection")
    }

    /// Like [`round_trip`], but tolerates the connection reset a client gets
    /// when the server refuses mid-request. Once the request line is capped,
    /// a peer still streaming a huge line has its write refused rather than
    /// being drained: that reset *is* the refusal, so this reports `None`
    /// instead of panicking on the client's side of the close.
    fn round_trip_allowing_reset(port: u16, raw: &str) -> Option<String> {
        use std::io::{ErrorKind, Read, Write};
        use std::time::Duration;
        let mut stream =
            std::net::TcpStream::connect(("127.0.0.1", port)).expect("workbench accepts");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("timeout sets");
        if let Err(error) = stream.write_all(raw.as_bytes()) {
            assert!(
                matches!(
                    error.kind(),
                    ErrorKind::ConnectionReset | ErrorKind::BrokenPipe
                ),
                "only a refused connection is tolerated, got {error}"
            );
            return None;
        }
        let mut out = String::new();
        match stream.read_to_string(&mut out) {
            Ok(_) => Some(out),
            Err(error) if error.kind() == ErrorKind::ConnectionReset => None,
            Err(error) => panic!("response reads: {error}"),
        }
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

    /// A reader that hands out `total` bytes of `b'a'` with no newline and
    /// counts what it produced, so a test can measure how much of a
    /// never-terminating line this process was actually made to buffer.
    struct Unterminated {
        left: usize,
        served: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    }

    impl std::io::Read for Unterminated {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.left == 0 {
                return Ok(0);
            }
            let count = buf.len().min(self.left);
            for slot in buf.iter_mut().take(count) {
                *slot = b'a';
            }
            self.left -= count;
            self.served
                .fetch_add(count, std::sync::atomic::Ordering::SeqCst);
            Ok(count)
        }
    }

    /// Reads a never-terminated line of `total` bytes through
    /// `read_capped_line` and reports how many bytes the source produced.
    fn probe_unterminated(total: usize, cap: usize) -> (usize, Result<String, String>) {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;
        let served = Arc::new(AtomicUsize::new(0));
        let mut source = Unterminated {
            left: total,
            served: Arc::clone(&served),
        };
        let mut reader = std::io::BufReader::new(&mut source as &mut dyn std::io::Read);
        let result = read_capped_line(&mut reader, cap, "request line");
        (served.load(Ordering::SeqCst), result)
    }

    /// The cap must bound the read, not the reply to it. Both `read_line`
    /// and a bare `read_until` grow to the newline or EOF first, so this
    /// test measures the property the finding was about: how much of a
    /// never-terminating line this process is made to buffer must not
    /// depend on how long that line is. A peer sending 1 MiB and a peer
    /// sending 16 MiB must cost the same, and both must stay within the cap
    /// plus the reader's own refill buffer.
    #[test]
    fn an_unterminated_line_never_grows_past_the_cap() {
        let refill = 8 * 1024; // BufReader's default capacity
        let (small, result) = probe_unterminated(1024 * 1024, MAX_REQUEST_BYTES);
        assert!(
            result
                .as_ref()
                .is_err_and(|error| error.contains("too large")),
            "an unterminated line is refused: {result:?}"
        );
        let (large, _) = probe_unterminated(16 * 1024 * 1024, MAX_REQUEST_BYTES);
        assert_eq!(
            small, large,
            "a 16x longer line must not cost 16x the buffering"
        );
        assert!(
            small <= MAX_REQUEST_BYTES + 1 + refill,
            "bounded by the cap plus one refill, got {small}"
        );

        // The same bound holds for a header line, whose cap is smaller.
        let (served, result) = probe_unterminated(1024 * 1024, 8192);
        assert!(
            result
                .as_ref()
                .is_err_and(|error| error.contains("too large")),
            "an unterminated header is refused: {result:?}"
        );
        assert!(
            served <= 8192 + 1 + refill,
            "the header cap bounds the header read too, got {served}"
        );
    }

    /// The parser fails closed on the shapes it used to absorb: a request
    /// line past the cap, a header block with no blank line before the
    /// header count runs out, a repeated header (including a repeated
    /// `Content-Length`), and a non-numeric cursor. Each is refused with 400
    /// or a closed connection rather than absorbed. The allocation bound
    /// those caps provide is measured separately in
    /// `an_unterminated_line_never_grows_past_the_cap`.
    #[test]
    fn request_shapes_fail_closed_instead_of_being_absorbed() {
        let port = serve_fake();
        // A request line far past the cap. The server stops reading at the
        // cap, so either it answers 400 (when the whole request was already
        // buffered) or the client's own write is refused; both are the
        // refusal, and neither may wedge the single-threaded server — the
        // next request is served either way. The allocation bound is
        // measured in `an_unterminated_line_never_grows_past_the_cap`.
        let overflow = "GET /api/v1/health HTTP/1.1 ".to_string() + &"a".repeat(200_000);
        let oversized = round_trip_allowing_reset(port, &format!("{overflow}\r\n\r\n"));
        if let Some(answer) = oversized {
            assert!(
                answer.starts_with("HTTP/1.1 400 "),
                "an oversized request line is refused: {answer:?}"
            );
        }
        // More headers than the cap, with no blank line to end the block.
        let mut many = String::from("GET /api/v1/health HTTP/1.1\r\n");
        for index in 0..(MAX_HEADERS + 4) {
            many.push_str(&format!("X-Filler-{index}: v\r\n"));
        }
        many.push_str("\r\n");
        let response = round_trip(port, &many);
        assert!(
            response.starts_with("HTTP/1.1 400 "),
            "a header block past the cap is refused, not read as body: {response:?}"
        );
        // A repeated Content-Length is ambiguous: refuse rather than take
        // the last one, matching the provider header parser.
        let response = round_trip(
            port,
            "POST /api/v1/prompt HTTP/1.1\r\nHost: x\r\nContent-Length: 2\r\nContent-Length: 4\r\nConnection: close\r\n\r\n{}",
        );
        assert!(
            response.starts_with("HTTP/1.1 400 "),
            "a duplicate content-length is refused: {response:?}"
        );
        // A repeated ordinary header is refused for the same reason.
        let response = round_trip(
            port,
            "GET /api/v1/health HTTP/1.1\r\nHost: x\r\nHost: y\r\nConnection: close\r\n\r\n",
        );
        assert!(
            response.starts_with("HTTP/1.1 400 "),
            "a duplicate header is refused: {response:?}"
        );
        // A malformed cursor is a 400, not a full replay from the start.
        let response = round_trip(
            port,
            "GET /api/v1/events?session=chat&after=abc HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
        );
        assert!(
            response.starts_with("HTTP/1.1 400 "),
            "a non-numeric cursor is refused: {response:?}"
        );
        // A well-formed cursor still serves.
        let ok = round_trip(
            port,
            "GET /api/v1/events?session=chat&after=0 HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
        );
        assert!(
            ok.starts_with("HTTP/1.1 200 OK\r\n"),
            "a numeric cursor still serves: {ok:?}"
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
