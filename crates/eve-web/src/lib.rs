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

// The shared view model now lives in `eve-frontend`, where the other
// transport-independent frontend state lives. It was never this crate's:
// it has no transport, no markup and no service, and hosting it here
// made every terminal crate depend on a crate named `eve-web` for a
// model the web merely happened to draw first. See `eve_frontend::view`.

pub const FRONTEND_NAME: &str = "eve-web";
const MAX_REQUEST_BYTES: usize = 64 * 1024;
const MAX_HEADERS: usize = 32;
const LOOPBACK: &str = "127.0.0.1";
/// Per-connection read/write deadline. The server is
/// single-threaded, so without this one stalled client blocks
/// every later request. Loopback requests arrive in milliseconds;
/// anything slower is a wedged or hostile peer.
const REQUEST_DEADLINE: Duration = Duration::from_secs(5);
/// One `data:` line of a streamed turn. A provider fragment can be a
/// whole model reply, so a frame is split at a character boundary rather
/// than written as one unbounded line: framing is the part a peer
/// controls, and an unbounded frame is a memory and parser hazard for
/// whoever reads it.
const MAX_STREAM_FRAME_BYTES: usize = 64 * 1024;
/// Total bytes one streamed response may write. The turn loop already
/// bounds a turn's own output, so this is the transport's independent
/// bound: past it the stream stops and says `truncated`, rather than
/// growing with whatever a session produces.
const MAX_STREAM_BYTES: usize = 2 * 1024 * 1024;
/// How long one streamed response may stay open. A turn's work is bounded
/// by the loop, not here; this bounds the *response*, so a wedged peer
/// cannot hold a connection for as long as its provider takes.
const STREAM_DEADLINE: Duration = Duration::from_secs(300);

/// The client went away mid-stream. Returned by a stream's emitter so the
/// service can stop the turn it is running: work nobody is watching must
/// not hold the only session lock the daemon has. The transport cannot do
/// this itself — it is inside the turn's own emit callback, and the session
/// it would have to reach is the one already borrowed by that turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamSinkClosed;

/// What a turn reports while it runs. Transport-neutral: the HTTP layer
/// owns the framing, the service owns the meaning.
///
/// `Text` carries only the *new* text of the line being written, because
/// the view mutates one assistant line in place as fragments arrive;
/// re-sending the whole line per fragment would be quadratic in the turn's
/// size. `Reset` is the retry case, where the line is cleared and repainted
/// and the client must drop what it had buffered for that line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamEvent {
    /// New text for the line currently being written. The field is `delta`
    /// here and `"text"` on the wire, so a payload that needs splitting is
    /// the same shape whether it fits or not.
    Text { role: &'static str, delta: String },
    /// The current line was cleared and is being repainted.
    Reset { role: &'static str },
    /// New line appended to the view (system output, tool status, a shell
    /// result) after the line in progress.
    Line { role: &'static str, text: String },
    /// The turn settled: `high_water` is the journal's durable mark and
    /// `bytes` is what this response wrote.
    Done {
        high_water: Option<u64>,
        bytes: usize,
        truncated: bool,
    },
    /// The turn failed after the response was already open.
    Failed { code: &'static str, message: String },
}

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
    /// Runs one turn and reports it as it happens.
    ///
    /// The emitter is called with the view's changes while the turn runs and
    /// with a terminal event when it settles. It returns [`StreamSinkClosed`]
    /// once the client is gone, and a service that has a turn to stop should
    /// stop it: that is the only cancel path that exists while the transport
    /// serves one connection at a time, because a cancel request on a second
    /// connection cannot even be read until this call returns.
    ///
    /// A service that refuses before emitting anything (`not-found`,
    /// `session-busy`, a pending approval) must return the error without
    /// emitting, so the transport can still answer with an ordinary status
    /// code; a failure after the first event is reported as
    /// [`StreamEvent::Failed`] instead.
    ///
    /// The streamed text is the view's own projection. The journal stays
    /// authoritative, and the terminal event carries the durable high-water
    /// mark.
    fn submit_stream(
        &self,
        session: &str,
        text: &str,
        emit: &mut dyn FnMut(StreamEvent) -> Result<(), StreamSinkClosed>,
    ) -> Result<CommandReceipt, ServiceError>;
    fn answer(&self, session: &str, decision: &str) -> Result<CommandReceipt, ServiceError>;
    /// Answers a pending approval and reports what follows it.
    ///
    /// Answering is a streamed write for the same reason submitting is: the
    /// answer settles the call and may continue a whole follow-up chain, so
    /// its receipt would arrive minutes after the operator pressed Allow with
    /// nothing in between. A client that closes the stream cancels the chain
    /// (clause 2d), and a service that refuses before emitting anything --
    /// an unknown session, a busy one, or a decision that is not
    /// allow/deny/cancel -- must return the error without emitting, so the
    /// transport can still answer with a status code.
    fn answer_stream(
        &self,
        session: &str,
        decision: &str,
        emit: &mut dyn FnMut(StreamEvent) -> Result<(), StreamSinkClosed>,
    ) -> Result<CommandReceipt, ServiceError>;
    fn cancel(&self, session: &str) -> Result<CommandReceipt, ServiceError>;
    /// View-vs-journal divergence over assistant text, in order.
    fn diff(&self, session: &str) -> Result<DiffReport, ServiceError>;
    /// Named journal snapshots (names only, no bytes).
    fn checkpoints(&self, session: &str) -> Result<CheckpointList, ServiceError>;
    /// Session-visible command catalog (palette metadata).
    fn commands(&self, session: &str) -> Result<CommandList, ServiceError>;
    /// One row per worker of this session's fan-out, newest outcome last.
    ///
    /// The rows are a projection of the session's own handoff journal, so
    /// a reader sees a worker's state after the fact, not a live feed: a
    /// fan-out in flight owns the session and this route answers
    /// `session-busy` like every other read.
    fn workers(&self, session: &str) -> Result<WorkerReport, ServiceError>;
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
    /// entries. The full history is not lost: `/api/v1/events` serves it
    /// from the journal, which is the durable record.
    pub transcript: Vec<TranscriptLine>,
    /// True when `transcript` is a window and older lines exist.
    pub transcript_truncated: bool,
    pub tools: Vec<ToolState>,
}

/// Transcript lines served per poll. The view appends every streamed
/// token forever, so cloning and re-serializing all of it on each poll
/// made a long session's page — and the daemon's work per request — grow
/// without bound. The window is the tail; `/api/v1/events` remains the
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
/// One fan-out worker's projected outcome, as the workbench renders it.
/// `state` is `running` while a worker has a journaled spawn and no
/// terminal yet -- which is what a fan-out that died mid-run leaves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerRow {
    pub child_session: String,
    pub state: String,
    pub summary: String,
    pub reason: String,
    pub output_bytes: u64,
}

/// Every worker of one session's fan-out, in the order the parent
/// journaled them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerReport {
    pub workers: Vec<WorkerRow>,
}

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
    /// `Accept`, kept because one route changes its response shape by
    /// content negotiation and nothing else needs the header block.
    accept: Option<String>,
    /// `Host`, `Origin`, `Referer`: kept so the state-changing POST
    /// routes can refuse cross-site writes. The loopback server has no
    /// auth, so the browser's own origin headers are the only thing
    /// standing between a malicious site and ambient-authority prompts.
    host: Option<String>,
    origin: Option<String>,
    referer: Option<String>,
}

impl Request {
    fn header(&self, name: &str) -> Option<&str> {
        (name == "accept")
            .then_some(self.accept.as_deref())
            .flatten()
    }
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
    if is_event_stream_prompt(&request) {
        // The streamed write is the same state change as the JSON
        // route, so it gets the same origin check before any service
        // contact: without this, a cross-site client could dodge the
        // gate in `route` by naming `text/event-stream`.
        if let Some(refusal) = refuse_foreign_write(&request) {
            write_response(&mut stream, &refusal)?;
            return Ok(());
        }
        return stream_turn(&mut stream, &request, service);
    }
    let response = route(&request, service);
    write_response(&mut stream, &response)
}

/// Whether this request asked for a turn as a stream.
///
/// Content negotiation, not a second route: `POST /api/v1/prompt` keeps
/// its `202 application/json` receipt for every client that does not name
/// `text/event-stream`, so the existing contract is byte-for-byte intact
/// and only a client that asks for a stream gets one.
fn is_event_stream_prompt(request: &Request) -> bool {
    request.method == "POST"
        && matches!(
            request.path.split('?').next(),
            Some("/api/v1/prompt") | Some("/api/v1/approval")
        )
        && request
            .header("accept")
            .is_some_and(|accept| accept.contains("text/event-stream"))
}

/// Serves one streamed write — a prompt submit or an approval answer — as
/// an event stream. The response header goes out with the first event, not
/// before: a service that refuses before emitting anything (unknown
/// session, busy session, a pending approval) still gets the ordinary
/// status code and JSON error body, because no byte of the stream exists
/// yet to contradict.
fn stream_turn<S: SessionService>(
    stream: &mut TcpStream,
    request: &Request,
    service: &S,
) -> io::Result<()> {
    let Some(session) = form_value(&request.body, "session") else {
        return write_response(stream, &Response::json(400, missing_field("session")));
    };
    let approval = request.path.split('?').next() == Some("/api/v1/approval");
    let Some(argument) = form_value(&request.body, if approval { "decision" } else { "text" })
    else {
        return write_response(
            stream,
            &Response::json(
                400,
                missing_field(if approval { "decision" } else { "text" }),
            ),
        );
    };
    let started = std::time::Instant::now();
    let mut writer = FrameWriter {
        stream,
        written: 0,
        truncated: false,
        open: false,
        failed: false,
        closed: false,
        started,
    };
    let mut emit = |event: StreamEvent| {
        // A client that stopped reading is told so, and the service decides
        // what that means: with one connection at a time, a closed stream is
        // the only cancel that can reach a running turn, and work nobody is
        // watching must not keep the only session lock busy. Until the
        // service answers, writes are skipped rather than retried, so a dead
        // peer costs one failed write.
        if writer.failed {
            return Err(StreamSinkClosed);
        }
        if writer.push(&event).is_err() {
            writer.failed = true;
            writer.closed = true;
            return Err(StreamSinkClosed);
        }
        Ok(())
    };
    let call = service_call(service, &session, &argument, approval, &mut emit);
    match call {
        Ok(receipt) => {
            if !writer.failed {
                let bytes = writer.written;
                writer.push(&StreamEvent::Done {
                    high_water: receipt.high_water,
                    bytes,
                    truncated: writer.truncated,
                })?;
            }
        }
        Err(error) => {
            if !writer.open {
                return write_response(stream, &error_response(error));
            }
            writer.push(&StreamEvent::Failed {
                code: error.code,
                message: error.message,
            })?;
        }
    }
    writer.finish()
}

/// Runs the streamed write the request asked for. An approval answer is a
/// streamed write for the same reason a prompt is: answering can continue a
/// whole follow-up chain, so a client that only got a receipt would stare at
/// a silent page for the length of that chain.
fn service_call<S: SessionService>(
    service: &S,
    session: &str,
    argument: &str,
    approval: bool,
    emit: &mut dyn FnMut(StreamEvent) -> Result<(), StreamSinkClosed>,
) -> Result<CommandReceipt, ServiceError> {
    if approval {
        service.answer_stream(session, argument, emit)
    } else {
        service.submit_stream(session, argument, emit)
    }
}

fn missing_field(field: &str) -> String {
    format!("{{\"error\":\"missing {field}\"}}\n")
}

/// Writes event-stream frames under this response's own bounds.
struct FrameWriter<'a> {
    stream: &'a mut TcpStream,
    written: usize,
    truncated: bool,
    open: bool,
    failed: bool,
    /// The peer went away mid-stream: reported to the service, which stops
    /// the turn rather than running it for nobody.
    closed: bool,
    started: std::time::Instant,
}

impl FrameWriter<'_> {
    fn push(&mut self, event: &StreamEvent) -> io::Result<()> {
        // The terminal event is what tells the client the stream ended on
        // purpose, so the budget never swallows it: a cut stream that says
        // nothing is indistinguishable from one that finished.
        let terminal = matches!(event, StreamEvent::Done { .. } | StreamEvent::Failed { .. });
        if !terminal && self.out_of_budget() {
            self.truncated = true;
            return Ok(());
        }
        self.open()?;
        for frame in frames_for(event) {
            if !terminal && self.written + frame.len() > MAX_STREAM_BYTES {
                self.truncated = true;
                break;
            }
            self.written = self.written.saturating_add(frame.len());
            write!(self.stream, "{frame}")?;
        }
        self.stream.flush()
    }

    fn out_of_budget(&self) -> bool {
        self.written >= MAX_STREAM_BYTES || self.started.elapsed() >= STREAM_DEADLINE
    }

    /// Writes the response header with the first event, not before: a
    /// refusal that arrives while no byte has been written can still be
    /// answered with an ordinary status code and body.
    fn open(&mut self) -> io::Result<()> {
        if self.open {
            return Ok(());
        }
        // No Content-Length: the body ends when the connection closes,
        // which is the only way a stream can say "more is coming".
        write!(
            self.stream,
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-store\r\nConnection: close\r\nX-Content-Type-Options: nosniff\r\n\r\n"
        )?;
        self.stream.flush()?;
        self.open = true;
        Ok(())
    }

    fn finish(&mut self) -> io::Result<()> {
        if self.open {
            self.stream.flush()?;
        }
        let _ = self.stream.shutdown(std::net::Shutdown::Write);
        Ok(())
    }
}

/// The frames one [`StreamEvent`] writes. `Text` and `Line` are the same
/// wire shape with different names, because a client appends a line's text
/// or a whole line with the same operation.
///
/// A payload larger than the frame cap is delivered as consecutive frames
/// of the *same* event whose `text` fields concatenate; every piece but the
/// last carries `"cont":true`. The cut is always inside the text and always
/// on a character boundary, so a JSON escape can never be divided, each
/// frame is a complete JSON document, and a client needs one rule (join
/// while `cont`) rather than a guess at whether two same-named frames are
/// one payload or two. Splitting the *document* instead would make a
/// continuation indistinguishable from a second line — the first version of
/// this did exactly that, and the browser silently dropped every line over
/// the cap.
fn frames_for(event: &StreamEvent) -> Vec<String> {
    match event {
        StreamEvent::Text { role, delta } => split_frames("text", "role", role, "text", delta),
        StreamEvent::Line { role, text } => split_frames("line", "role", role, "text", text),
        StreamEvent::Reset { role } => vec![sse_frame("reset", &role_text_json(role, ""))],
        StreamEvent::Done {
            high_water,
            bytes,
            truncated,
        } => vec![sse_frame(
            "done",
            &format!(
                "{{\"high_water\":{},\"bytes\":{bytes},\"truncated\":{truncated}}}",
                json_option(*high_water)
            ),
        )],
        StreamEvent::Failed { code, message } => {
            split_frames("failed", "code", code, "message", message)
        }
    }
}

fn role_text_json(role: &str, text: &str) -> String {
    format!(
        "{{\"role\":\"{}\",\"text\":\"{}\"}}",
        json_escape(role),
        json_escape(text)
    )
}

/// One event, as one or more complete SSE frames, each at most
/// [`MAX_STREAM_FRAME_BYTES`].
fn split_frames(name: &str, key: &str, fixed: &str, field: &str, text: &str) -> Vec<String> {
    let head = format!("{{\"{key}\":\"{}\",\"{field}\":", json_escape(fixed));
    // Everything in a frame that is not the text itself, measured rather
    // than guessed: the event line, the `data:` prefix, the fixed field, the
    // continuation marker, and the closing punctuation.
    let overhead = head.len() + name.len() + "event: \ndata: \",\"cont\":true}\n\n".len();
    if overhead >= MAX_STREAM_FRAME_BYTES {
        // A fixed field longer than the whole frame cannot be segmented
        // into anything legal; one piece is still better than a frame that
        // breaks the client instead of the contract.
        return vec![sse_frame(
            name,
            &format!("{head}\"{}\"}}", json_escape(text)),
        )];
    }
    let budget = MAX_STREAM_FRAME_BYTES - overhead;
    let pieces = split_by_escaped_len(text, budget);
    if pieces.len() == 1 {
        return vec![sse_frame(
            name,
            &format!("{head}\"{}\"}}", json_escape(pieces[0])),
        )];
    }
    pieces
        .iter()
        .enumerate()
        .map(|(index, piece)| {
            let last = index + 1 == pieces.len();
            let tail = if last { "\"}" } else { "\",\"cont\":true}" };
            sse_frame(name, &format!("{head}\"{}{tail}", json_escape(piece)))
        })
        .collect()
}

/// Splits `text` so each piece's *escaped* form fits `budget` bytes. The
/// escaped length is what the frame spends, so a piece of control
/// characters is cut sooner than a piece of plain text — the cap holds for
/// the worst case instead of the average one.
fn split_by_escaped_len(text: &str, budget: usize) -> Vec<&str> {
    if text.is_empty() {
        return vec![""];
    }
    let mut pieces = Vec::new();
    let mut start = 0;
    let mut used = 0;
    for (index, character) in text.char_indices() {
        let cost = escaped_len(character);
        if used + cost > budget && index > start {
            pieces.push(&text[start..index]);
            start = index;
            used = 0;
        }
        used += cost;
    }
    pieces.push(&text[start..]);
    pieces
}

/// Bytes one character costs once escaped, matching [`json_escape`].
fn escaped_len(character: char) -> usize {
    match character {
        '"' | '\\' => 2,
        character if character.is_control() => 6,
        character => character.len_utf8(),
    }
}

fn sse_frame(name: &str, data: &str) -> String {
    format!("event: {name}\ndata: {data}\n\n")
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
        accept: headers.get("accept").cloned(),
        host: headers.get("host").cloned(),
        origin: headers.get("origin").cloned(),
        referer: headers.get("referer").cloned(),
        body: String::from_utf8(body).map_err(|_| "body is not UTF-8")?,
    })
}

/// Refuses a state-changing POST the workbench page could not have
/// made. The loopback server has no auth, so the browser's own
/// `Origin`/`Referer` is what stops a malicious site from firing
/// blind ambient-authority prompts and approvals: a `Host` that is
/// not loopback is a rebound DNS name, and an `Origin` (else
/// `Referer`) naming any other host is a cross-site write. Requests
/// carrying neither header are non-browser clients (`curl`), which
/// cannot be told apart from the page and stay allowed.
fn refuse_foreign_write(request: &Request) -> Option<Response> {
    let Some(host) = request.host.as_deref() else {
        return Some(Response::json(
            403,
            "{\"error\":\"foreign host\"}\n".to_string(),
        ));
    };
    if !is_loopback_host(host) {
        return Some(Response::json(
            403,
            "{\"error\":\"foreign host\"}\n".to_string(),
        ));
    }
    let claimed = request.origin.as_deref().or(request.referer.as_deref());
    let Some(claimed) = claimed else {
        return None;
    };
    match origin_authority(claimed) {
        Some(authority) if authority.eq_ignore_ascii_case(host) => None,
        _ => Some(Response::json(
            403,
            "{\"error\":\"foreign origin\"}\n".to_string(),
        )),
    }
}

/// The host half of a `Host` header is loopback: `127.0.0.1`,
/// `localhost`, or `::1`, with or without a port. Anything else on a
/// socket bound to the loopback address is a rebound DNS name.
fn is_loopback_host(host: &str) -> bool {
    let host = host.trim();
    let bare = if let Some(rest) = host.strip_prefix('[') {
        rest.split_once(']').map(|(h, _)| h).unwrap_or(host)
    } else if host.chars().filter(|&c| c == ':').count() > 1 {
        host
    } else {
        host.split_once(':').map(|(h, _)| h).unwrap_or(host)
    };
    matches!(
        bare.to_ascii_lowercase().as_str(),
        "127.0.0.1" | "localhost" | "::1"
    )
}

/// The `scheme://authority` prefix of an `Origin` (else `Referer`)
/// value: `http://127.0.0.1:8080` out of the full origin, `None`
/// when there is no authority to check (`null`, `data:`, garbage).
/// An unverifiable claimant is refused, never trusted.
fn origin_authority(value: &str) -> Option<&str> {
    let (_, rest) = value.split_once("://")?;
    Some(rest.split('/').next().unwrap_or(rest))
}

fn route<S: SessionService>(request: &Request, service: &S) -> Response {
    let (path, query) = request
        .path
        .split_once('?')
        .unwrap_or((request.path.as_str(), ""));
    // The three writes run with ambient authority: check the origin
    // before any service contact, so a refused write touches nothing.
    if request.method.as_str() == "POST"
        && matches!(
            path,
            "/api/v1/prompt" | "/api/v1/approval" | "/api/v1/cancel"
        )
    {
        if let Some(refusal) = refuse_foreign_write(request) {
            return refusal;
        }
    }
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
        ("GET", "/api/v1/workers") => {
            let Some(session) = query_value(query, "session") else {
                return Response::json(400, "{\"error\":\"missing session\"}\n".to_string());
            };
            match service.workers(&session) {
                Ok(report) => Response::json(200, json_workers(&report)),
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
        // A turn that was cancelled is the request conflicting with the
        // session's state — the operator asked for it — and the code is what
        // a client branches on, not the class of the failure.
        "turn-cancelled" => 409,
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
        403 => "Forbidden",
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

fn json_workers(report: &WorkerReport) -> String {
    let rows = report
        .workers
        .iter()
        .map(|worker| {
            format!(
                "{{\"child_session\":\"{}\",\"state\":\"{}\",\"summary\":\"{}\",\"reason\":\"{}\",\"output_bytes\":{}}}",
                json_escape(&worker.child_session),
                json_escape(&worker.state),
                json_escape(&worker.summary),
                json_escape(&worker.reason),
                worker.output_bytes
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    format!("{{\"workers\":[{rows}]}}\n")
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
<style>body{font:14px system-ui;margin:2rem;max-width:70rem}textarea{width:100%;height:8rem}pre{background:#f4f4f4;padding:1rem;white-space:pre-wrap}button{padding:.4rem .8rem}#approval-text{white-space:pre-wrap;font-family:ui-monospace,monospace}#tabs button{margin-right:.3rem}#tabs button.on{background:#333;color:#fff;border-color:#333}
.pane{border:1px solid #ddd;padding:.6rem;margin:.5rem 0;background:#fafafa}
.pane .head{font-weight:600;margin-bottom:.3rem}
.pane .row,.pane .note,.pane .error,.pane .line{padding:.15rem 0;white-space:pre-wrap}
.pane .note{color:#666;font-style:italic}
.pane .error{color:#a00}
.pane .lines{margin-top:.4rem}
.pane pre{background:#f0f0f0;padding:.4rem;margin:.2rem 0;white-space:pre-wrap}
.md{margin:.2rem 0}
.md>:first-child{margin-top:0}
.md>:last-child{margin-bottom:0}
.md h3,.md h4,.md h5,.md h6{font-size:1rem;margin:.5rem 0 .1rem}
.md ul,.md ol{margin:.2rem 0;padding-left:1.4rem}
.md li{margin:.1rem 0}
.md code{background:#e8ecf1;padding:0 .15rem;border-radius:.15rem;font-family:ui-monospace,monospace}
.md pre code{background:none;padding:0;border-radius:0}
.md-p{white-space:pre-wrap;overflow-wrap:anywhere}
.md-role{font-weight:600}
.md pre,.md-text{overflow-wrap:anywhere}
.md-text{white-space:pre-wrap}
#turn{background:#f4f4f4;padding:1rem;white-space:pre-wrap}
#turn .line{padding:.15rem 0}
#turn .line+.line{margin-top:.3rem}
#turn pre{background:#f0f0f0;padding:.4rem;margin:.2rem 0;white-space:pre-wrap}
.md-stop{color:#666;font-style:italic}</style>
<h1>Eve Workbench</h1>
<p>Local session projection. The daemon owns execution; this page only renders state.</p>
<div id="tabs"></div>
<button onclick="loadSessions().then(loadState)">Refresh</button>
<button onclick="cancel()">Cancel</button>
<button onclick="showView('diff')">Diff</button>
<button onclick="showView('checkpoints')">Checkpoints</button>
<button onclick="showView('commands')">Commands</button>
<button onclick="showView('workers')">Workers</button>
<button onclick="showView('usage')">Usage</button>
<h2>Session</h2>
<div id="state" class="pane">loading…</div>
<div id="approval" hidden><p id="approval-text"></p><button onclick="answer('allow')">Allow</button><button onclick="answer('deny')">Deny</button><button onclick="answer('cancel')">Discard</button></div>
<div id="turn">no turn yet</div>
<form onsubmit="submitPrompt(event)"><textarea id="prompt" placeholder="Ask Eve to inspect or change code"></textarea><button>Send</button></form>
<h2>View</h2>
<div id="view" class="pane">pick a view: diff, checkpoints, commands, workers, usage</div>
<h2>Events</h2>
<div id="events" class="pane">no events yet</div>
<script>
// One record per session, and every read or frame is dropped unless it
// belongs to the tab on screen: without that, a response that arrives after
// a switch paints the previous session's transcript, and a stream that
// keeps arriving after a switch writes another session's turn into this
// one. `busy` is what the page observed for that session, so a tab can say
// so on its own.
const sessions = {};
let active = 'chat';
let discovered = [];
function rec(sid){
  if (!sessions[sid]) sessions[sid] = {raw:'', turn:[], note:[], pending:'', events:'{}', view:null, busy:false, approval:null};
  const r = sessions[sid];
  // A tab's lifecycle notes are a transcript, not a log: keep the last few
  // so a page left open all day cannot grow one without bound.
  if (r.note.length > 8) r.note = r.note.slice(r.note.length - 8);
  return r;
}
function render(){
  const r = rec(active);
  renderState(r);
  renderView(r);
  renderEvents(r);
  renderTurn(r);
  renderApproval(r);
  const box = document.getElementById('tabs');
  box.textContent = '';
  for (const id of discovered){
    // Built as nodes with the click attached as a property: the page never
    // builds markup by concatenation, so a session id cannot become an
    // attribute, a handler, or an element.
    const tab = node('button', id + (rec(id).busy ? ' · busy' : ''), id===active ? 'on' : null);
    tab.onclick = () => select(id);
    box.appendChild(tab);
  }
}
function select(sid){ active = sid; render(); loadState(); }
// Every value the daemon sends reaches the DOM as text: a model reply, a
// file's contents or a diff line can all carry markup, and a pane built by
// concatenation is one paste away from running it. These two helpers are
// the only way anything is written into a pane.
function node(tag, text, cls){
  const n = document.createElement(tag);
  if (text !== undefined && text !== null) n.textContent = String(text);
  if (cls) n.className = cls;
  return n;
}
function fill(id, kids){
  const box = document.getElementById(id);
  box.textContent = '';
  for (const kid of kids) box.appendChild(kid);
}
function note(text){ return node('div', text, 'note'); }
function errorLine(text){ return node('div', text, 'error'); }
function head(text){ return node('div', text, 'head'); }
function row(k, v){ return node('div', k + ': ' + v, 'row'); }
// ---- Bounded markdown, rendered here, by hand --------------------------
// Assistant output is markdown, and this page renders it itself: no CDN,
// no network, no vendored bundle, so there is nothing to keep in step
// with the page and nothing that can reach off it. Every number in MD
// bounds the work one message may cost, so a hostile or merely enormous
// reply degrades to text instead of becoming the thing that stops the
// page. The supported subset is headings, consecutive-item lists (nested
// up to `depth`), fenced code, and inline `code` with `**strong**` and
// *em* inside a paragraph. Everything else -- links, tables, raw HTML, a
// marker with no partner -- stays the characters it was written as.
const MD = {message:65536, line:8192, blocks:500, inlines:2000, depth:4};
// Shown, not parsed, with the bound it hit. A line too large to parse is
// still readable: it is shown as text, clipped to a length the pane can
// lay out, and the clip says how much is not on screen.
function mdText(text, why){
  const kept = text.length > 2000 ? text.slice(0, 2000) + '… (first 2000 of ' + utf8Bytes(text) + ' bytes)' : text;
  return node('pre', kept + (why ? '\n\n(' + why + ')' : ''), 'md-text');
}
// One run of text: `code`, **strong**, *em*. A marker with no partner
// later in the same run stays a character -- a reply that says "2 * 3"
// does not lose half of itself -- and emphasis is only ever looked for
// outside a code span, so markup inside one stays characters.
function mdInline(text, budget){
  const out = [];
  let plain = '';
  const flush = () => { if (plain){ out.push(node('span', plain)); plain = ''; } };
  let i = 0;
  while (i < text.length){
    if (budget.inlines <= 0){ plain += text.slice(i); break; }
    const c = text.charAt(i);
    if (c === '`'){
      const end = text.indexOf('`', i + 1);
      if (end > i + 1){
        flush();
        out.push(node('code', text.slice(i + 1, end)));
        budget.inlines--;
        i = end + 1;
        continue;
      }
    }
    if (c === '*' || c === '_'){
      const wide = text.charAt(i + 1) === c;
      const mark = wide ? c + c : c;
      const close = text.indexOf(mark, i + mark.length);
      // `_` only closes a word that does not run on, so snake_case_names
      // stay names rather than becoming emphasis around a fragment.
      if (close > i + mark.length && (c !== '_' || !/[A-Za-z0-9]/.test(text.charAt(close + 1)))){
        flush();
        out.push(node(wide ? 'strong' : 'em', text.slice(i + mark.length, close)));
        budget.inlines--;
        i = close + mark.length;
        continue;
      }
    }
    plain += c;
    i++;
  }
  flush();
  return out;
}
function mdInto(tag, text, cls, budget){
  const n = node(tag, null, cls);
  for (const kid of mdInline(text, budget)) n.appendChild(kid);
  return n;
}
function mdBlocks(src, budget){
  const lines = src.split('\n');
  const kids = [];
  const lists = [];                  // {depth, list, item}, innermost last
  let para = [];
  const take = () => {
    if (para.length){
      kids.push(mdInto('div', para.join('\n'), 'md-p', budget));
      para = [];
      budget.blocks--;
    }
    lists.length = 0;
  };
  for (let i = 0; i < lines.length; i++){
    const line = lines[i];
    const size = utf8Bytes(line);
    if (size > MD.line){
      // One line past the line cap is not parsed at all: it is shown as
      // text, names the bound, and the rest of the reply still renders.
      take();
      kids.push(mdText(line, 'this line is ' + size + ' bytes, over the ' + MD.line + '-byte line cap'));
      continue;
    }
    if (budget.blocks <= 0){
      take();
      kids.push(node('div', '… (render stopped: over the ' + MD.blocks + '-block cap)', 'md-stop'));
      break;
    }
    const fence = /^\s{0,3}(`{3,}|~{3,})[ \t]*([A-Za-z0-9_+.-]*)[ \t]*$/.exec(line);
    if (fence){
      take();
      const open = fence[1];
      const body = [];
      let closed = false;
      for (let j = i + 1; j < lines.length; j++){
        const closer = /^\s{0,3}(`{3,}|~{3,})[ \t]*$/.exec(lines[j]);
        if (closer && closer[1].charAt(0) === open.charAt(0) && closer[1].length >= open.length){
          closed = true;
          i = j;
          break;
        }
        body.push(lines[j]);
      }
      // An unclosed fence runs to the end of the message, which the
      // message cap has already bounded.
      if (!closed) i = lines.length;
      const pre = node('pre');
      pre.appendChild(node('code', body.join('\n'), fence[2] ? 'lang-' + fence[2] : null));
      kids.push(pre);
      budget.blocks--;
      continue;
    }
    const heading = /^\s{0,3}(#{1,6})[ \t]+(.*?)[ \t]*#*[ \t]*$/.exec(line);
    if (heading){
      take();
      // The page owns h1 and h2, so a reply's own top heading is an h3
      // here: a heading inside a reply cannot outrank the page around it.
      kids.push(mdInto('h' + Math.min(6, heading[1].length + 2), heading[2], null, budget));
      budget.blocks--;
      continue;
    }
    const item = /^([ \t]*)([-*+]|\d{1,9}[.)])[ \t]+(.*)$/.exec(line);
    if (item && item[3]){
      if (para.length){ kids.push(mdInto('div', para.join('\n'), 'md-p', budget)); para = []; budget.blocks--; }
      const depth = Math.min(MD.depth, Math.floor(item[1].replace(/\t/g, '  ').length / 2) + 1);
      while (lists.length && lists[lists.length - 1].depth > depth) lists.pop();
      let top = lists[lists.length - 1];
      if (!top || top.depth < depth){
        const list = node(/^\d/.test(item[2]) ? 'ol' : 'ul', null, 'md-list');
        const parent = top ? top.item : null;
        if (parent) parent.appendChild(list); else kids.push(list);
        top = {depth, list, item: null};
        lists.push(top);
        budget.blocks--;
      }
      // One item per line. The li a nested list hangs from is the item
      // above it, not the item after it.
      top.item = node('li');
      top.list.appendChild(top.item);
      for (const kid of mdInline(item[3], budget)) top.item.appendChild(kid);
      continue;
    }
    if (!line.trim()){ take(); continue; }
    // A non-blank line that is not an item: indented, it continues the
    // item above it; at the margin, it ends the list and opens a paragraph.
    const last = lists.length ? lists[lists.length - 1] : null;
    if (last && last.item && /^[ \t]+/.test(line)){
      for (const kid of mdInline('\n' + line.trim(), budget)) last.item.appendChild(kid);
      continue;
    }
    take();
    para.push(line);
  }
  take();
  return kids;
}
// One assistant message, as nodes. Over the message cap it is not parsed
// at all, and neither is a line over the line cap: both degrade to text
// that says which bound they hit, and the pane around them is untouched.
function markdown(text){
  const src = text === null || text === undefined ? '' : String(text);
  const size = utf8Bytes(src);
  if (size > MD.message){
    return [mdText(src, 'this message is ' + size + ' bytes, over the ' + MD.message + '-byte render cap')];
  }
  const kids = mdBlocks(src, {blocks: MD.blocks, inlines: MD.inlines});
  return kids.length ? kids : [node('div', '', 'md-p')];
}
// One transcript entry or one streamed turn: a prompt or a lifecycle note
// is the characters it was written as, and an assistant reply is the
// markdown it wrote.
function mdLine(role, text){
  if (role !== 'assistant') return node('div', role + ': ' + text, 'line');
  const line = node('div', null, 'line md');
  line.appendChild(node('span', 'assistant: ', 'md-role'));
  for (const kid of markdown(text)) line.appendChild(kid);
  return line;
}
// The error a route reported, or the status alone. The body is never shown
// raw: a refusal is a sentence, not a JSON document.
function errorText(status, body){
  try{
    const e = JSON.parse(body);
    if (e && e.error) return e.error + (e.message ? ' — ' + e.message : '');
  }catch(err){}
  return 'HTTP ' + status;
}
const RENDER = {
  diff: (d) => {
    const kids = [head('view vs journal: ' + d.view_lines + ' view line(s), ' + d.journal_turns + ' journaled')];
    const pairs = d.divergent || [];
    if (!pairs.length) { kids.push(note('the view and the journal agree')); return kids; }
    for (const pair of pairs){
      kids.push(node('div', 'line ' + pair.index + ' differs', 'head'));
      kids.push(node('pre', pair.view || '(nothing in the view)'));
      kids.push(node('pre', pair.journal || '(nothing journaled)'));
    }
    return kids;
  },
  checkpoints: (d) => {
    const names = d.checkpoints || [];
    if (!names.length) return [head('checkpoints'), note('no checkpoints yet')];
    return [head('checkpoints: ' + names.length)].concat(names.map((n) => node('div', n, 'row')));
  },
  commands: (d) => {
    const rows = d.commands || [];
    if (!rows.length) return [head('commands'), note('no session-visible commands')];
    const kids = [head('session-visible commands: ' + rows.length)];
    for (const c of rows){
      const marks = [c.category, c.surface, 'trust=' + c.trust].concat(c.destructive ? ['destructive'] : []);
      kids.push(node('div', '/' + c.name + ' ' + (c.argument_hint || '') + '  [' + marks.join(' ') + ']', 'row'));
      if (c.summary) kids.push(node('div', c.summary, 'note'));
    }
    return kids;
  },
  // One row per worker of this session's fan-out. A worker with a
  // journaled spawn and no terminal yet reads as running: that is exactly
  // what a fan-out that died mid-run leaves behind, and the row says so
  // rather than looking like a worker that is still working.
  workers: (d) => {
    const rows = d.workers || [];
    if (!rows.length) return [head('workers'), note('this session has run no fan-out')];
    const done = rows.filter((w) => w.state === 'completed').length;
    const kids = [head('workers: ' + rows.length + ' (' + done + ' completed)')];
    for (const w of rows){
      kids.push(node('div', w.child_session + '  [' + w.state + ']', 'row'));
      if (w.summary) kids.push(node('div', w.summary, 'note'));
      if (w.reason) kids.push(node('div', w.reason, 'error'));
      if (w.state === 'completed') kids.push(node('div', w.output_bytes + ' bytes admitted', 'note'));
    }
    return kids;
  },
  usage: (d) => [head('usage: ' + d.turns + ' billed turn(s)'),
    row('prompt / completion / total', d.prompt_tokens + ' / ' + d.completion_tokens + ' / ' + d.total_tokens),
    row('cost', d.cost_usd_micro === null || d.cost_usd_micro === undefined
      ? 'unpriced — no priced row for this model'
      : '$' + (d.cost_usd_micro / 1000000).toFixed(6) + ' (' + d.unpriced_turns + ' unpriced)'),
    row('attempts', d.attempts + ' (' + d.latency_ms + ' ms provider latency)'),
    row('pricing version', d.pricing_version),
    row('skipped records', d.skipped)],
};
function renderView(r){
  const v = r.view;
  if (!v) { fill('view', [note('pick a view: diff, checkpoints, commands, workers, usage')]); return; }
  if (v.busy) { fill('view', [note('session busy — a turn owns it; retry')]); return; }
  if (v.status !== 200) { fill('view', [head(v.name), errorLine('this view failed: ' + errorText(v.status, v.body))]); return; }
  let d = null;
  try{ d = JSON.parse(v.body); }catch(err){ fill('view', [head(v.name), errorLine('this view returned a body this page cannot read')]); return; }
  const render = RENDER[v.name];
  if (!render) { fill('view', [head(v.name), errorLine('no renderer for this view')]); return; }
  fill('view', render(d));
}
function renderState(r){
  if (r.busy){ fill('state', [note('session busy — a turn owns it; retry')]); return; }
  let s = null;
  try{ s = JSON.parse(r.raw); }catch(err){ fill('state', [note('this session state could not be read')]); return; }
  const kids = [head('session ' + s.id + ' — ' + s.phase)];
  kids.push(row('status', s.status || '(none)'));
  kids.push(row('journal high_water', s.high_water === null || s.high_water === undefined ? 'none' : s.high_water));
  if (s.tools && s.tools.length) kids.push(row('tools', s.tools.map((t) => t.name + ':' + t.status).join(', ')));
  if (s.transcript_truncated) kids.push(note('transcript truncated: showing the last window, /api/v1/events has the whole journal'));
  const lines = node('div', null, 'lines');
  for (const l of (s.transcript || [])) lines.appendChild(mdLine(l.role, l.text));
  kids.push(lines);
  fill('state', kids);
}
// A size shown in a pane is a size in bytes, the unit the event feed's own
// `bytes` field counts in. A JavaScript string length is UTF-16 units, so
// quoting one as "bytes" understates every non-ASCII payload.
function utf8Bytes(s){ return new TextEncoder().encode(s).length; }
function renderEvents(r){
  if (r.busy){ fill('events', [note('session busy — a turn owns it; retry')]); return; }
  let d = null;
  try{ d = JSON.parse(r.events); }catch(err){ fill('events', [note('no events yet')]); return; }
  const rows = d.events || [];
  if (!rows.length) { fill('events', [note('no events yet')]); return; }
  const kids = [head('journal events: ' + rows.length)];
  if (d.truncated) kids.push(note('truncated: re-read with a later cursor for the rest'));
  // A payload is clipped for the pane, and says so: a silent cut reads as a
  // short record rather than a long one. The cut is at 200 characters; the
  // size it reports is the whole payload in bytes.
  const CLIP = 200;
  for (const e of rows){
    const payload = e.payload || '';
    const shown = payload.length > CLIP ? payload.slice(0, CLIP) + '… (clipped, ' + utf8Bytes(payload) + ' bytes)' : payload;
    kids.push(node('div', e.sequence + '  ' + e.kind + '  ' + shown, 'row'));
  }
  fill('events', kids);
}
async function req(path, options={}) { const r=await fetch(path, options); return {status:r.status, body:await r.text()}; }
function isBusy(r){ return r.status===503 && r.body.indexOf('"error":"session-busy"')>=0; }
// The tab bar: every session the root serves, and which one is on
// screen. A session a turn owns is listed busy rather than dropped --
// one running turn must not make the other tabs disappear.
async function loadSessions(){
  const r=await req('/api/v1/sessions');
  if (r.status!==200) return;
  let list=[];
  try{ list=JSON.parse(r.body).sessions||[]; }catch(e){ return; }
  discovered = list.map(s=>s.id);
  for (const s of list) rec(s.id).busy = (s.phase==='busy');
  if (discovered.indexOf(active)<0 && discovered.length) active = discovered[0];
  render();
}
// One session's state, events, and approval. Every response carries the
// session it was asked about and is dropped when that is no longer the tab
// on screen, so a slow read cannot paint another session's transcript.
async function loadState(){
  const sid = active;
  const r=await req('/api/v1/session?session='+encodeURIComponent(sid));
  if (sid!==active) return;
  const rec_ = rec(sid);
  rec_.busy = isBusy(r);
  rec_.raw = r.body;
  let approval=null;
  if (r.status===200){
    try{ approval=JSON.parse(r.body).pending_approval; }catch(e){ approval=null; }
  }
  rec_.approval = approval;
  if (!rec_.busy){
    const e=await req('/api/v1/events?session='+encodeURIComponent(sid)+'&after=0');
    if (sid!==active) return;
    rec_.events = e.body;
  }
  render();
}
// The Ask this session is waiting on, as a card. An approval is what a turn
// *returns*, so the session is idle while one is pending and this route can
// be read; a busy session has no approval to show.
function renderApproval(r){
  const box=document.getElementById('approval');
  const pending=r && r.approval;
  if (!pending){ box.hidden=true; return; }
  document.getElementById('approval-text').textContent = 'approve '+pending.tool+': '+(pending.detail||'');
  box.hidden=false;
}
// Answering settles the call and continues whatever chain it unblocked, so
// it streams like a submit: the tool result and the chain's text arrive as
// they are produced, and closing the stream stops the chain.
async function answer(decision){
  const s = active;
  rec(s).approval = null;
  rec(s).turn = [];
  rec(s).note.push({role:'note', text:decision+'…'});
  render();
  const r=await streamPost('/api/v1/approval?session='+encodeURIComponent(s), 'session='+encodeURIComponent(s)+'&decision='+encodeURIComponent(decision), s);
  if(isBusy(r)){ rec(s).busy=true; render(); return; }
  if(!r.streamed && r.status>=400){ rec(s).note.push({role:'note', text:'answer refused: ' + errorText(r.status, r.body)}); render(); loadState(); return; }
  loadState();
}
async function showView(view){
  const sid=active;
  const r=await req('/api/v1/'+view+'?session='+encodeURIComponent(sid));
  if(sid!==active) return;
  rec(sid).view = {name:view, status:r.status, body:r.body, busy:isBusy(r)};
  render();
}
// A streamed turn: lines the daemon has already written appear here as it
// writes them, so the page needs no Refresh. The state pane is refreshed
// once at the end and stays the journal-backed projection.
// The stream names its own session: frames that arrive after the operator
// switched tabs are dropped, so a turn cannot write into the session now
// on screen. The turn keeps running; its own tab shows the result when
// they come back to it.
let streamSession = 'chat';
function renderTurn(r){
  const all = (r.note||[]).concat(r.turn||[]);
  if (!all.length){ document.getElementById('turn').textContent = 'no turn yet'; return; }
  fill('turn', all.map((l) => mdLine(l.role, l.text)));
}
function handleFrame(sid, frame){
  let name=null, data=null;
  for (const line of frame.split('\n')){
    if (line.startsWith('event: ')) name=line.slice(7).trim();
    else if (line.startsWith('data: ')) data=line.slice(6);
  }
  if (!name) return;
  let payload={};
  try{ payload=JSON.parse(data||'{}'); }catch(e){ return; }
  if (sid !== streamSession) return;
  const r = rec(sid);
  // A payload too large for one frame arrives as consecutive frames of the
  // same event whose text concatenates; every piece but the last says
  // cont. Joining them is the whole reassembly rule.
  if (payload.cont){ r.pending = (r.pending||'') + (payload.text||''); return; }
  const whole = (r.pending||'') + (payload.text||'');
  r.pending = '';
  const line = (role, text) => r.turn.push({role:role||'system', text:text||''});
  const last = () => r.turn[r.turn.length-1];
  if (name==='line') line(payload.role, whole);
  else if (name==='text'){ if(last()) last().text += whole; else line(payload.role, whole); }
  else if (name==='reset'){ if(last()) last().text = ''; }
  else if (name==='failed' && payload.code==='turn-cancelled') r.note.push({role:'note', text:'turn cancelled'+(payload.message?': '+payload.message:'')});
  else if (name==='failed') r.note.push({role:'note', text:'turn failed: '+whole+(payload.message||'')});
  else if (name==='done') r.note.push({role:'note', text:'committed through journal sequence '+(payload.high_water===null||payload.high_water===undefined?'?':payload.high_water)});
  render();
}
// The controller of the turn in flight. Cancel aborts it: the daemon serves
// one connection at a time, so a cancel request on a second connection
// cannot be read until the turn is over -- closing the stream is how a
// running turn learns to stop, and the transport reports the closed sink to
// it. `turnRunning` says which case this is.
let turnController=null;
let turnRunning=false;
async function streamPost(path, body, sid){
  streamSession = sid;
  turnController = new AbortController();
  turnRunning = true;
  let res;
  try { res = await fetch(path, {method:'POST', headers:{'content-type':'application/x-www-form-urlencoded','accept':'text/event-stream'}, body: body||'', signal:turnController.signal}); }
  catch(e){ turnRunning=false; return {status:0, body:'', aborted:true}; }
  const type = res.headers.get('content-type')||'';
  // A refused submit (or any other plain answer) is not a turn: drop the
  // flag before returning, or a later Cancel mistakes the idle session
  // for a running turn and polls instead of posting the cancel route.
  if (type.indexOf('text/event-stream')<0){ turnRunning=false; return {status:res.status, body:await res.text()}; }
  const reader = res.body.getReader();
  const decoder = new TextDecoder();
  let buffer='';
  try {
    for(;;){
      const chunk = await reader.read();
      if (chunk.done) break;
      buffer += decoder.decode(chunk.value, {stream:true});
      let cut = buffer.indexOf('\n\n');
      while (cut >= 0){
        handleFrame(sid, buffer.slice(0, cut));
        buffer = buffer.slice(cut+2);
        cut = buffer.indexOf('\n\n');
      }
    }
  } catch(e){ turnRunning=false; return {status:0, body:'', aborted:true}; }
  turnRunning=false;
  return {status:200, body:'', streamed:true};
}
async function submitPrompt(e){
  e.preventDefault();
  const s = active;
  const text = document.getElementById('prompt').value;
  const r0 = rec(s);
  r0.turn = []; r0.pending='';
  r0.note.push({role:'note', text:'working…'});
  render();
  const r=await streamPost('/api/v1/prompt','session='+encodeURIComponent(s)+'&text='+encodeURIComponent(text), s);
  if(isBusy(r)){ rec(s).busy=true; render(); return; }
  if(!r.streamed && r.status>=400){ rec(s).note.push({role:'note', text:'submit refused: ' + errorText(r.status, r.body)}); render(); return; }
  document.getElementById('prompt').value='';
  loadState();
}
// Cancel: a running turn is stopped by closing its stream, because the
// daemon cannot be asked twice at once. An idle session has no stream to
// close, so the route is the cancel there -- and it answers busy for a
// session a turn owns, which is a true answer, not a failed cancel.
async function cancel(){
  const s = active;
  if (turnRunning && turnController && streamSession===s){
    rec(s).note.push({role:'note', text:'cancelling…'});
    render();
    turnController.abort();
    await settleAfterCancel(s);
    return;
  }
  const r=await req('/api/v1/cancel?session='+encodeURIComponent(s),{method:'POST'});
  if(isBusy(r)){ rec(s).busy=true; render(); return; }
  loadState();
}
// The daemon winds the turn down after the stream closes, so the state can
// still be busy for a moment. Poll a bounded number of times, and say what
// the session settled as rather than showing a busy notice.
async function settleAfterCancel(s){
  for (let attempt=0; attempt<40; attempt++){
    await new Promise(r=>setTimeout(r,250));
    const r=await req('/api/v1/session?session='+encodeURIComponent(s));
    if (r.status===200){
      rec(s).busy=false; rec(s).raw=r.body;
      let approval=null;
      try{ approval=JSON.parse(r.body).pending_approval; }catch(e){ approval=null; }
      rec(s).approval = approval;
      render();
      return;
    }
  }
  rec(s).busy=true;
  rec(s).note.push({role:'note', text:'cancel requested; the session is still busy'});
  render();
}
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
        fn answer_stream(
            &self,
            _: &str,
            decision: &str,
            emit: &mut dyn FnMut(StreamEvent) -> Result<(), StreamSinkClosed>,
        ) -> Result<CommandReceipt, ServiceError> {
            let _ = emit(StreamEvent::Line {
                role: "system",
                text: format!("call {decision}"),
            });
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
        fn submit_stream(
            &self,
            _: &str,
            text: &str,
            emit: &mut dyn FnMut(StreamEvent) -> Result<(), StreamSinkClosed>,
        ) -> Result<CommandReceipt, ServiceError> {
            for piece in ["echo: ", text] {
                emit(StreamEvent::Text {
                    role: "assistant",
                    delta: piece.to_string(),
                });
            }
            Ok(CommandReceipt {
                accepted: true,
                message: "queued".into(),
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
        fn workers(&self, _: &str) -> Result<WorkerReport, ServiceError> {
            Ok(WorkerReport {
                workers: vec![
                    WorkerRow {
                        child_session: "worker-w1-1".into(),
                        state: "completed".into(),
                        summary: "read the readme".into(),
                        reason: String::new(),
                        output_bytes: 24,
                    },
                    WorkerRow {
                        child_session: "worker-w2-2".into(),
                        state: "failed".into(),
                        summary: String::new(),
                        reason: "lost its child".into(),
                        output_bytes: 0,
                    },
                    WorkerRow {
                        child_session: "worker-w3-3".into(),
                        state: "running".into(),
                        summary: String::new(),
                        reason: String::new(),
                        output_bytes: 0,
                    },
                ],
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
            accept: None,
            host: None,
            origin: None,
            referer: None,
        };
        let response = route(&request, &fake);
        assert_eq!(response.status, 200);
        assert!(response.body.contains("\"ok\":true"));
        let request = Request {
            method: "GET".into(),
            path: "/api/v1/session?session=chat".into(),
            body: String::new(),
            accept: None,
            host: None,
            origin: None,
            referer: None,
        };
        assert!(route(&request, &fake).body.contains("\"id\":\"chat\""));
    }

    /// The workers route serves the fan-out projection: one row per worker
    /// with its state, its summary, its reason, and the bytes it admitted.
    /// A worker with a spawn and no terminal reads as `running`, which is
    /// what a fan-out that died mid-run leaves.
    #[test]
    fn the_workers_route_serves_one_row_per_worker() {
        let fake = Fake::default();
        let request = Request {
            method: "GET".into(),
            accept: None,
            path: "/api/v1/workers?session=chat".into(),
            body: String::new(),
            host: None,
            origin: None,
            referer: None,
        };
        let response = route(&request, &fake);
        assert_eq!(response.status, 200, "{}", response.body);
        assert_eq!(
            response.body,
            "{\"workers\":[{\"child_session\":\"worker-w1-1\",\"state\":\"completed\",\"summary\":\"read the readme\",\"reason\":\"\",\"output_bytes\":24},{\"child_session\":\"worker-w2-2\",\"state\":\"failed\",\"summary\":\"\",\"reason\":\"lost its child\",\"output_bytes\":0},{\"child_session\":\"worker-w3-3\",\"state\":\"running\",\"summary\":\"\",\"reason\":\"\",\"output_bytes\":0}]}\n"
        );
    }

    /// The route is a read route: it needs a session like every other one,
    /// and a service that is busy or does not know the session says so
    /// rather than inventing an empty fan-out.
    #[test]
    fn the_workers_route_refuses_what_it_cannot_answer() {
        let request = Request {
            method: "GET".into(),
            accept: None,
            path: "/api/v1/workers".into(),
            body: String::new(),
            host: None,
            origin: None,
            referer: None,
        };
        assert_eq!(route(&request, &Fake::default()).status, 400);
        let busy = Busy;
        let request = Request {
            method: "GET".into(),
            accept: None,
            path: "/api/v1/workers?session=chat".into(),
            body: String::new(),
            host: None,
            origin: None,
            referer: None,
        };
        assert_eq!(route(&request, &busy).status, 503);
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
                accept: None,
                host: None,
                origin: None,
                referer: None,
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
        for view in ["diff", "checkpoints", "commands", "workers", "usage"] {
            assert!(
                INDEX_HTML.contains(&format!("showView('{view}')")),
                "page links {view}"
            );
        }
    }

    /// The page streams a turn instead of asking for one and refreshing:
    /// it negotiates the event stream, reads frames as they arrive, and
    /// handles the retry reset, so a repainted line is not shown twice.
    #[test]
    fn the_page_streams_a_turn_without_a_manual_refresh() {
        assert!(
            INDEX_HTML.contains("'accept':'text/event-stream'"),
            "the page asks for the stream by content negotiation"
        );
        assert!(
            INDEX_HTML.contains("res.body.getReader()"),
            "the page reads the response as it arrives"
        );
        for event in ["line", "text", "reset", "failed", "done"] {
            assert!(
                INDEX_HTML.contains(&format!("name==='{event}'")),
                "the page handles the {event} frame"
            );
        }
        assert!(
            INDEX_HTML.contains("payload.cont") && INDEX_HTML.contains("r.pending"),
            "the page joins a payload that arrived in pieces; a split frame it \
             dropped silently would leave the operator with nothing"
        );
    }

    /// Cancel closes the stream: the daemon serves one connection at a
    /// time, so a cancel request on a second connection is not read until
    /// the turn is over. The page therefore aborts the turn it is watching
    /// and then polls the state — a bounded wait that shows how the session
    /// settled instead of printing the busy answer it got on the way.
    #[test]
    fn the_page_cancels_by_closing_the_stream_it_is_watching() {
        assert!(
            INDEX_HTML.contains("new AbortController()")
                && INDEX_HTML.contains("signal:turnController.signal"),
            "the turn is fetched with a controller the page can abort"
        );
        assert!(
            INDEX_HTML.contains("turnController.abort()"),
            "cancel aborts the turn in flight"
        );
        assert!(
            INDEX_HTML.contains("settleAfterCancel") && INDEX_HTML.contains("r.status===200"),
            "cancel waits for the session to settle and shows its state"
        );
        assert!(
            INDEX_HTML.contains("payload.code==='turn-cancelled'"),
            "a cancelled turn reads as cancelled, not as a provider failure"
        );
        assert!(
            INDEX_HTML.contains("id=\"turn\""),
            "the streamed turn has somewhere to render"
        );
    }

    /// A non-stream answer is not a turn: after one, the page must not
    /// think a turn is running, so Cancel posts the cancel route instead
    /// of aborting a stale controller and polling the session. A refused
    /// submit that left the flag set sent every later Cancel down the
    /// bounded session-poll path on an idle session.
    #[test]
    fn cancel_after_a_non_stream_answer_takes_the_cancel_route() {
        let out = run_page_script(
            r#"
await loadSessions();
const seen = [];
const baseFetch = globalThis.fetch;
globalThis.fetch = async (url, opts) => { seen.push(((opts && opts.method) || 'GET') + ' ' + String(url)); return baseFetch(url, opts); };
await streamPost('/api/v1/prompt', 'session=alpha&text=hi', 'alpha');
OUT.push('turnRunning after non-stream answer: ' + turnRunning);
await cancel();
OUT.push('cancel took route: ' + seen.some((u) => u.indexOf('POST /api/v1/cancel') === 0));
"#,
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success(),
            "the served page script must evaluate clean:\n{stdout}\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            !stdout.contains("THROWN"),
            "no call on the page may throw:\n{stdout}"
        );
        assert!(
            stdout.contains("turnRunning after non-stream answer: false"),
            "a plain answer leaves no turn running:\n{stdout}"
        );
        assert!(
            stdout.contains("cancel took route: true"),
            "cancel on an idle session posts the cancel route:\n{stdout}"
        );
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

    /// A service that answers busy on every route.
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
        fn answer_stream(
            &self,
            _: &str,
            _: &str,
            _: &mut dyn FnMut(StreamEvent) -> Result<(), StreamSinkClosed>,
        ) -> Result<CommandReceipt, ServiceError> {
            Err(ServiceError::new("session-busy", "a turn owns it"))
        }
        fn cancel(&self, _: &str) -> Result<CommandReceipt, ServiceError> {
            Err(ServiceError::new("session-busy", "a turn owns it"))
        }
        fn submit_stream(
            &self,
            _: &str,
            _: &str,
            _: &mut dyn FnMut(StreamEvent) -> Result<(), StreamSinkClosed>,
        ) -> Result<CommandReceipt, ServiceError> {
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
        fn workers(&self, _: &str) -> Result<WorkerReport, ServiceError> {
            Err(ServiceError::new("session-busy", "a turn owns it"))
        }
        fn usage(&self, _: &str) -> Result<UsageSummary, ServiceError> {
            Err(ServiceError::new("session-busy", "a turn owns it"))
        }
    }

    /// A service that answers busy is served as a real 503 over the
    /// socket, reason phrase included, so a client can tell "busy" from
    /// "the daemon is broken".
    #[test]
    fn a_busy_service_answers_503_over_the_socket() {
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
        // Every session-addressed route names the missing session with
        // a 400 before it touches the service: the four read views, the
        // session and event reads, the worker projection, and cancel.
        for (method, path) in [
            ("GET", "/api/v1/session"),
            ("GET", "/api/v1/events"),
            ("GET", "/api/v1/diff"),
            ("GET", "/api/v1/checkpoints"),
            ("GET", "/api/v1/commands"),
            ("GET", "/api/v1/workers"),
            ("GET", "/api/v1/usage"),
            ("POST", "/api/v1/cancel"),
        ] {
            let request = Request {
                method: method.into(),
                accept: None,
                host: Some("localhost".into()),
                origin: None,
                referer: None,
                path: path.into(),
                body: String::new(),
            };
            let response = route(&request, &fake);
            assert_eq!(response.status, 400, "{method} {path}");
            assert!(response.body.contains("missing session"), "{method} {path}");
        }
    }

    /// An unknown path is a 404 with a named error, never a guess at
    /// which route was meant and never a call into the service.
    #[test]
    fn unknown_paths_answer_404_without_touching_the_service() {
        let fake = Fake::default();
        for (method, path) in [
            ("GET", "/api/v1/replay"),
            ("GET", "/api/v1/prompt"),
            ("POST", "/api/v1/session"),
            ("DELETE", "/api/v1/session?session=chat"),
        ] {
            let request = Request {
                method: method.into(),
                accept: None,
                host: None,
                origin: None,
                referer: None,
                path: path.into(),
                body: String::new(),
            };
            let response = route(&request, &fake);
            assert_eq!(response.status, 404, "{method} {path}");
            assert!(
                response.body.contains("\"error\":\"not found\""),
                "{method} {path}"
            );
        }
        assert!(
            fake.submitted.lock().expect("lock").is_empty(),
            "no write reached the service"
        );
    }

    /// The two writes name their missing fields with a 400 before the
    /// service is consulted: a prompt needs its session and its text,
    /// an approval answer needs its session and its decision.
    #[test]
    fn prompt_and_approval_refuse_missing_fields_before_touching_the_service() {
        let fake = Fake::default();
        for (path, body, missing) in [
            ("/api/v1/prompt", "text=hi", "missing session"),
            ("/api/v1/prompt", "session=chat", "missing text"),
            ("/api/v1/approval", "decision=allow", "missing session"),
            ("/api/v1/approval", "session=chat", "missing decision"),
        ] {
            let request = Request {
                method: "POST".into(),
                accept: None,
                host: Some("localhost".into()),
                origin: None,
                referer: None,
                path: path.into(),
                body: body.into(),
            };
            let response = route(&request, &fake);
            assert_eq!(response.status, 400, "{path} {body}");
            assert!(response.body.contains(missing), "{path} {body}");
        }
        assert!(
            fake.submitted.lock().expect("lock").is_empty(),
            "no write reached the service"
        );
    }

    /// The three writes run with ambient authority and the loopback
    /// server has no auth, so a cross-site POST is refused before any
    /// service contact: a foreign `Origin` (or `Referer` when there is
    /// no origin) answers 403, while the page's own same-origin POST
    /// and headerless non-browser clients still reach the route.
    #[test]
    fn cross_site_posts_are_refused_before_touching_the_service() {
        fn post(
            path: &str,
            host: Option<&str>,
            origin: Option<&str>,
            referer: Option<&str>,
        ) -> Request {
            Request {
                method: "POST".into(),
                accept: None,
                host: host.map(str::to_string),
                origin: origin.map(str::to_string),
                referer: referer.map(str::to_string),
                path: path.into(),
                body: "session=chat&text=hi&decision=allow".into(),
            }
        }
        let fake = Fake::default();
        for path in ["/api/v1/prompt", "/api/v1/approval", "/api/v1/cancel"] {
            // A malicious site firing a blind write at the loopback port.
            let response = route(
                &post(
                    path,
                    Some("127.0.0.1:8080"),
                    Some("http://evil.example"),
                    None,
                ),
                &fake,
            );
            assert_eq!(response.status, 403, "{path}");
            assert!(response.body.contains("foreign origin"), "{path}");
            // Referer-only clients (no Origin) are checked the same way.
            let response = route(
                &post(
                    path,
                    Some("127.0.0.1:8080"),
                    None,
                    Some("http://evil.example/page"),
                ),
                &fake,
            );
            assert_eq!(response.status, 403, "{path} referer");
            // An unverifiable claimant (`null`, `data:`, garbage) is
            // refused, never trusted.
            for claimed in ["null", "data:text/plain,hi", "evil.example"] {
                let response = route(&post(path, Some("localhost"), Some(claimed), None), &fake);
                assert_eq!(response.status, 403, "{path} {claimed}");
            }
            // A rebound DNS name is refused even when the origin
            // agrees with it: neither names the loopback socket.
            let response = route(
                &post(
                    path,
                    Some("evil.example"),
                    Some("http://evil.example"),
                    None,
                ),
                &fake,
            );
            assert_eq!(response.status, 403, "{path} rebound");
            assert!(response.body.contains("foreign host"), "{path} rebound");
            // A missing Host is malformed, not a pass.
            let response = route(&post(path, None, None, None), &fake);
            assert_eq!(response.status, 403, "{path} missing host");
        }
        assert!(
            fake.submitted.lock().expect("lock").is_empty(),
            "no write reached the service"
        );
        // The page's own same-origin POST reaches the route: cancel
        // with no session names it with a 400 past the gate.
        let request = Request {
            method: "POST".into(),
            accept: None,
            host: Some("localhost".into()),
            origin: Some("http://localhost".into()),
            referer: None,
            path: "/api/v1/cancel".into(),
            body: "text=hi".into(),
        };
        let response = route(&request, &fake);
        assert_eq!(response.status, 400);
        assert!(response.body.contains("missing session"));
        // Headerless non-browser clients (`curl`) stay allowed.
        let request = Request {
            method: "POST".into(),
            accept: None,
            host: Some("localhost".into()),
            origin: None,
            referer: None,
            path: "/api/v1/cancel".into(),
            body: "text=hi".into(),
        };
        let response = route(&request, &fake);
        assert_eq!(response.status, 400);
    }

    /// The refusal holds over the socket too: a cross-site prompt
    /// answers 403 Forbidden with the headers parsed off the wire,
    /// while the same POST without an origin still reaches the
    /// service and streams.
    #[test]
    fn a_cross_site_prompt_is_refused_over_the_socket() {
        let port = serve_fake();
        let body = "session=chat&text=hi";
        let raw = round_trip(
            port,
            &format!(
                "POST /api/v1/prompt HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://evil.example\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            ),
        );
        assert!(
            raw.starts_with("HTTP/1.1 403 Forbidden"),
            "a foreign origin is forbidden: {raw:?}"
        );
        assert!(raw.contains("foreign origin"), "{raw:?}");
        // The streamed variants are the same state change, so they
        // get the same refusal: naming `text/event-stream` must not
        // dodge the gate into an executed turn.
        for (target, body) in [
            ("/api/v1/prompt", "session=chat&text=hi"),
            (
                "/api/v1/approval?session=chat",
                "session=chat&decision=allow",
            ),
        ] {
            let streamed = round_trip(
                port,
                &format!(
                    "POST {target} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://evil.example\r\nAccept: text/event-stream\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                ),
            );
            assert!(
                streamed.starts_with("HTTP/1.1 403 Forbidden"),
                "a foreign streamed write is forbidden: {streamed:?}"
            );
            assert!(streamed.contains("foreign origin"), "{streamed:?}");
            assert!(
                !streamed.contains("text/event-stream"),
                "no stream opens for a refused write: {streamed:?}"
            );
        }
    }

    fn serve_fake() -> u16 {
        let workbench = Workbench::new(Fake::default());
        let (port, listener) = workbench.bind(0).expect("loopback binds");
        std::thread::spawn(move || workbench.serve(listener));
        port
    }

    /// A service that streams exactly the events it was built with, then
    /// either settles or fails. Used to drive the transport's own bounds
    /// without a provider in the picture.
    struct Streamer {
        events: Vec<StreamEvent>,
        fail_after: Option<ServiceError>,
    }

    impl Streamer {
        fn from(events: Vec<StreamEvent>) -> Self {
            Self {
                events,
                fail_after: None,
            }
        }
    }

    impl SessionService for Streamer {
        fn list_sessions(&self) -> Result<Vec<SessionSummary>, ServiceError> {
            Ok(Vec::new())
        }
        fn replay(&self, _: &str, _: Option<u64>) -> Result<ReplayPage, ServiceError> {
            Err(ServiceError::new("not-found", "unknown session"))
        }
        fn state(&self, _: &str) -> Result<SessionState, ServiceError> {
            Err(ServiceError::new("not-found", "unknown session"))
        }
        fn submit(&self, _: &str, _: &str) -> Result<CommandReceipt, ServiceError> {
            Err(ServiceError::new("not-found", "unknown session"))
        }
        fn answer(&self, _: &str, _: &str) -> Result<CommandReceipt, ServiceError> {
            Err(ServiceError::new("not-found", "unknown session"))
        }
        fn answer_stream(
            &self,
            _: &str,
            _: &str,
            emit: &mut dyn FnMut(StreamEvent) -> Result<(), StreamSinkClosed>,
        ) -> Result<CommandReceipt, ServiceError> {
            for event in &self.events {
                if emit(event.clone()).is_err() {
                    return Err(ServiceError::new("session-busy", "a turn owns it"));
                }
            }
            Ok(CommandReceipt {
                accepted: true,
                message: "answered".into(),
                high_water: Some(7),
            })
        }
        fn cancel(&self, _: &str) -> Result<CommandReceipt, ServiceError> {
            Err(ServiceError::new("not-found", "unknown session"))
        }
        fn diff(&self, _: &str) -> Result<DiffReport, ServiceError> {
            Err(ServiceError::new("not-found", "unknown session"))
        }
        fn checkpoints(&self, _: &str) -> Result<CheckpointList, ServiceError> {
            Err(ServiceError::new("not-found", "unknown session"))
        }
        fn commands(&self, _: &str) -> Result<CommandList, ServiceError> {
            Err(ServiceError::new("not-found", "unknown session"))
        }
        fn workers(&self, _: &str) -> Result<WorkerReport, ServiceError> {
            Err(ServiceError::new("not-found", "unknown session"))
        }
        fn usage(&self, _: &str) -> Result<UsageSummary, ServiceError> {
            Err(ServiceError::new("not-found", "unknown session"))
        }
        fn submit_stream(
            &self,
            _: &str,
            _: &str,
            emit: &mut dyn FnMut(StreamEvent) -> Result<(), StreamSinkClosed>,
        ) -> Result<CommandReceipt, ServiceError> {
            for event in &self.events {
                emit(event.clone());
            }
            match &self.fail_after {
                Some(error) => Err(ServiceError::new(error.code, error.message.clone())),
                None => Ok(CommandReceipt {
                    accepted: true,
                    message: "queued".into(),
                    high_water: Some(7),
                }),
            }
        }
    }

    fn serve_streamer(streamer: Streamer) -> u16 {
        let workbench = Workbench::new(streamer);
        let (port, listener) = workbench.bind(0).expect("loopback binds");
        std::thread::spawn(move || workbench.serve(listener));
        port
    }

    fn stream_request(accept: Option<&str>) -> String {
        let accept = accept
            .map(|value| format!("Accept: {value}\r\n"))
            .unwrap_or_default();
        format!(
            "POST /api/v1/prompt HTTP/1.1\r\nHost: localhost\r\n{accept}Content-Type: application/x-www-form-urlencoded\r\nContent-Length: 20\r\n\r\nsession=chat&text=go"
        )
    }

    /// A turn asked for as a stream answers SSE frames: the header goes
    /// out with the first event, carries no Content-Length (the body ends
    /// when the connection closes), and terminates with the journal's
    /// durable mark so the client knows what it can keep.
    #[test]
    fn a_prompt_asked_for_as_a_stream_answers_frames() {
        let port = serve_fake();
        let raw = round_trip(port, &stream_request(Some("text/event-stream")));
        assert!(
            raw.starts_with("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream"),
            "stream responses name their type: {raw:?}"
        );
        assert!(
            !raw.contains("Content-Length"),
            "a stream cannot promise a length it does not have yet: {raw:?}"
        );
        assert!(
            raw.contains("event: text\ndata: {\"role\":\"assistant\",\"text\":\"echo: \"}"),
            "{raw:?}"
        );
        assert!(
            raw.contains("event: text\ndata: {\"role\":\"assistant\",\"text\":\"go\"}"),
            "{raw:?}"
        );
        assert!(
            raw.contains("event: done\ndata: {\"high_water\":2,\"bytes\":"),
            "the stream ends with what is durable: {raw:?}"
        );
    }

    /// Content negotiation is fail-closed by default: the same POST
    /// without `text/event-stream` still gets the byte-for-byte receipt, so
    /// the existing client contract is untouched.
    #[test]
    fn a_prompt_without_the_stream_accept_still_gets_its_receipt() {
        let port = serve_fake();
        let raw = round_trip(port, &stream_request(None));
        assert!(
            raw.starts_with("HTTP/1.1 202 Accepted"),
            "the default is still the receipt: {raw:?}"
        );
        assert!(!raw.contains("text/event-stream"), "{raw:?}");
        let raw = round_trip(port, &stream_request(Some("application/json")));
        assert!(raw.starts_with("HTTP/1.1 202 Accepted"), "{raw:?}");
    }

    /// A refusal that arrives before any frame keeps its status code: the
    /// status line is written lazily with the first event, so a service
    /// that never emitted anything (unknown session, busy session) is
    /// still an ordinary JSON error the client can branch on.
    #[test]
    fn a_refusal_before_the_first_frame_keeps_its_status_code() {
        let workbench = Workbench::new(Busy);
        let (port, listener) = workbench.bind(0).expect("loopback binds");
        std::thread::spawn(move || workbench.serve(listener));
        let raw = round_trip(port, &stream_request(Some("text/event-stream")));
        assert!(
            raw.starts_with("HTTP/1.1 503 Service Unavailable"),
            "busy keeps its status: {raw:?}"
        );
        assert!(
            raw.contains("\"error\":\"session-busy\""),
            "the body is the shared error shape: {raw:?}"
        );
        assert!(
            !raw.contains("text/event-stream"),
            "a refusal never opens a stream: {raw:?}"
        );
    }

    /// A failure after the stream is open cannot revise the status line,
    /// so it is a frame — and it is the last one, so a client reading
    /// frames in order sees the turn end in failure rather than in
    /// silence.
    #[test]
    fn a_failure_after_the_stream_opens_is_a_failed_frame() {
        let mut streamer = Streamer::from(vec![StreamEvent::Text {
            role: "assistant",
            delta: "half a th".to_string(),
        }]);
        streamer.fail_after = Some(ServiceError::new("turn-failed", "provider gave up"));
        let port = serve_streamer(streamer);
        let raw = round_trip(port, &stream_request(Some("text/event-stream")));
        assert!(raw.starts_with("HTTP/1.1 200 OK"), "{raw:?}");
        assert!(raw.contains("event: text"), "{raw:?}");
        assert!(
            raw.contains(
                "event: failed\ndata: {\"code\":\"turn-failed\",\"message\":\"provider gave up\"}"
            ),
            "the failure names itself: {raw:?}"
        );
        assert!(
            !raw.contains("event: done"),
            "a failed turn never claims to be done: {raw:?}"
        );
    }

    /// A turn the operator stopped is its own outcome on the wire: a
    /// `failed` frame carrying `turn-cancelled`, and the same code mapped to
    /// 409 when the outcome is known before a response is open. A client
    /// branches on the code, so a stop must never arrive as a provider
    /// failure.
    #[test]
    fn a_cancelled_turn_reports_its_own_code() {
        let mut streamer = Streamer::from(vec![StreamEvent::Text {
            role: "assistant",
            delta: "half a th".to_string(),
        }]);
        streamer.fail_after = Some(ServiceError::new("turn-cancelled", "turn cancelled"));
        let port = serve_streamer(streamer);
        let raw = round_trip(port, &stream_request(Some("text/event-stream")));
        assert!(raw.starts_with("HTTP/1.1 200 OK"), "{raw:?}");
        assert!(
            raw.contains("event: failed\ndata: {\"code\":\"turn-cancelled\""),
            "the code the client branches on is on the wire: {raw:?}"
        );
        assert!(
            !raw.contains("event: done"),
            "a stopped turn is not done: {raw:?}"
        );
        // The same code before a response is open: a conflict with the
        // session's state, not a server fault.
        assert_eq!(
            error_response(ServiceError::new("turn-cancelled", "x")).status,
            409
        );
        assert_eq!(reason_phrase(409), "Conflict");
    }

    /// The Ask a session is waiting on is a card, and answering it streams:
    /// the answer settles the call and continues whatever chain it
    /// unblocked, so a receipt alone would leave the page silent for the
    /// length of that chain.
    #[test]
    fn the_page_renders_and_answers_a_pending_approval() {
        assert!(
            INDEX_HTML.contains("renderApproval") && INDEX_HTML.contains("pending_approval"),
            "the page reads the approval the state route already reports"
        );
        for decision in ["allow", "deny", "cancel"] {
            assert!(
                INDEX_HTML.contains(&format!("answer('{decision}')")),
                "the page offers {decision}"
            );
        }
        assert!(
            INDEX_HTML.contains("'/api/v1/approval?session='")
                && INDEX_HTML.contains("streamPost("),
            "the answer goes through the approval route as a stream"
        );
        assert!(
            INDEX_HTML.contains("box.hidden=true"),
            "a session with no pending approval shows no card"
        );
        assert!(
            INDEX_HTML.contains("text:'answer refused: ' + errorText(r.status, r.body)"),
            "a refused answer is reported and the session is re-read, so the \
             card comes back instead of leaving the Ask invisible until a refresh"
        );
        assert!(
            INDEX_HTML.contains("#approval-text{white-space:pre-wrap"),
            "the Ask detail keeps its newlines, so a diff reads as a diff"
        );
    }

    /// An approval answer asked for as a stream answers frames and ends
    /// with its own terminal frame, and the same POST without the header
    /// still gets the `202` receipt — the negotiation is unchanged by the
    /// second streamed write.
    #[test]
    fn an_approval_answer_asked_for_as_a_stream_answers_frames() {
        let port = serve_fake();
        let body = "session=chat&decision=allow";
        let raw = round_trip(
            port,
            &format!(
                "POST /api/v1/approval?session=chat HTTP/1.1\r\nHost: localhost\r\nAccept: text/event-stream\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            ),
        );
        assert!(
            raw.starts_with("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream"),
            "the answer streams like a submit: {raw:?}"
        );
        assert!(
            raw.contains("event: line\ndata: {\"role\":\"system\",\"text\":\"call allow\"}"),
            "the settled call is reported: {raw:?}"
        );
        assert!(raw.contains("event: done"), "{raw:?}");

        let plain = round_trip(
            port,
            &format!(
                "POST /api/v1/approval?session=chat HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            ),
        );
        assert!(
            plain.starts_with("HTTP/1.1 202 Accepted"),
            "without the header it is still the receipt: {plain:?}"
        );
        assert!(plain.contains("\"message\":\"answered\""), "{plain:?}");
    }

    /// A missing decision is refused before any frame: the status code is
    /// the client's answer, so a malformed answer must not open a stream.
    #[test]
    fn a_streamed_approval_without_a_decision_is_refused() {
        let port = serve_fake();
        let raw = round_trip(
            port,
            "POST /api/v1/approval?session=chat HTTP/1.1\r\nHost: localhost\r\nAccept: text/event-stream\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: 12\r\n\r\nsession=chat",
        );
        assert!(raw.starts_with("HTTP/1.1 400 Bad Request"), "{raw:?}");
        assert!(raw.contains("missing decision"), "{raw:?}");
        assert!(!raw.contains("text/event-stream"), "{raw:?}");
    }

    /// The workbench is tabbed: one bar of the sessions the root serves,
    /// one record per session for its state, turn, views, and approval, and
    /// a guard on every read and every frame so a response or a stream that
    /// arrives after a switch cannot paint the session no longer on screen.
    /// A busy session is marked on its own tab, because one running turn
    /// must not make the other tabs disappear.
    #[test]
    fn the_page_is_tabbed_and_never_paints_another_session() {
        assert!(
            INDEX_HTML.contains("id=\"tabs\"") && INDEX_HTML.contains("function select(sid)"),
            "every discovered session is a tab"
        );
        assert!(
            INDEX_HTML.contains("const sessions = {}") && INDEX_HTML.contains("function rec(sid)"),
            "one record per session, not one pane for all of them"
        );
        assert!(
            INDEX_HTML.contains("if (sid!==active) return;"),
            "a read that resolves after a switch is dropped"
        );
        assert!(
            INDEX_HTML.contains("if (sid !== streamSession) return;"),
            "a frame that arrives after a switch is dropped"
        );
        assert!(
            INDEX_HTML.contains("renderApproval") && INDEX_HTML.contains("r.approval"),
            "each session's approval card is its own"
        );
        assert!(
            INDEX_HTML.contains("rec(id).busy") && INDEX_HTML.contains("\u{b7} busy"),
            "a busy session is marked on its own tab"
        );
        assert!(
            !INDEX_HTML.contains("id=\"session\""),
            "the single session field is gone: a field cannot hold per-tab state"
        );
        // The three things the audit found true in the DOM but not on the
        // screen or in the contract: the active tab has to look active,
        // discovery has to be repeatable, and a tab's notes have to be
        // bounded.
        assert!(
            INDEX_HTML.contains("#tabs button.on{"),
            "the active tab is visibly active, not only class=\"on\""
        );
        assert!(
            INDEX_HTML.contains("onclick=\"loadSessions().then(loadState)\""),
            "Refresh re-reads the session list, so a session created after \
             load gets its tab"
        );
        assert!(
            INDEX_HTML.contains("r.note.length > 8"),
            "a tab's lifecycle notes are capped, not accumulated forever"
        );
    }

    /// The page script, as `node` sees it: a DOM and `fetch` stub, then
    /// the served script verbatim, then the drives.
    ///
    /// This exists because string assertions cannot see a runtime error, and
    /// one shipped that way (a note cap reading a `const` from the wrong
    /// scope) left every page call throwing while the whole suite stayed
    /// green. The script is executed or this test fails — including when
    /// `node` is missing, because a check that quietly stops checking is
    /// how that defect survived.
    fn page_script_with_drives(drives: &str) -> String {
        page_script(served_page_script(), drives)
    }

    /// The served page's script, verbatim.
    fn served_page_script() -> &'static str {
        INDEX_HTML
            .split_once("<script>")
            .and_then(|(_, rest)| rest.split_once("</script>"))
            .map(|(script, _)| script)
            .expect("the served page carries one script block")
    }

    fn page_script(body: &str, drives: &str) -> String {
        let style = INDEX_HTML
            .split_once("<style>")
            .and_then(|(_, rest)| rest.split_once("</style>"))
            .map(|(css, _)| css)
            .expect("the served page carries its stylesheet");
        let style_json = json_escape(style);
        let session_list = r#"{"sessions":[{"id":"alpha","high_water":2,"phase":"ready","status":"idle"},{"id":"beta","high_water":null,"phase":"busy","status":"session busy"}]}"#;
        let alpha_state = r#"{"id":"alpha","phase":"ready","status":"idle","high_water":2,"transcript_truncated":true,"tools":[{"name":"fs/read","status":"done"}],"transcript":[{"role":"user","text":"hi"},{"role":"assistant","text":"line one\\nline two\\nline three"}]}"#;
        format!(
            r##"const OUT = [];
// The DOM stub models the one rule the page leans on: assigning
// `textContent` drops the children. Without it every re-render piles onto
// the last one, and an assertion finds the first thing the pane ever
// showed instead of what it shows now.
function el(id){{
  const n = {{id, innerHTML:'', hidden:false, className:'', kids:[],
    appendChild(k){{ this.kids.push(k); }},
    set textContent(v){{ this._text = String(v); this.kids = []; }},
    get textContent(){{ return this._text || ''; }},
    text(){{ return this._text || ''; }}}};
  return n;
}}
const NODES = {{state: el('state'), view: el('view'), events: el('events'), turn: el('turn'),
  tabs: el('tabs'), approval: el('approval'), 'approval-text': el('approval-text'),
  prompt: el('prompt')}};
globalThis.document = {{
  getElementById: (id) => NODES[id] || el(id),
  createElement: (tag) => el(tag),
}};
const BODIES = {{
  '/api/v1/sessions': {{status:200, body: '{session_list}'}},
  '/api/v1/session?session=alpha': {{status:200, body: '{alpha_state}'}},
  '/api/v1/session?session=beta': {{status:200, body: '{{"id":"beta","pending_approval":null}}'}},
  '/api/v1/events': {{status:200, body: '{{"events":[{{"sequence":1,"kind":"custom","payload":"eve/chat-user-v0"}}],"truncated":true,"high_water":2}}'}},
  '/api/v1/diff': {{status:200, body: '{{"view_lines":1,"journal_turns":0,"divergent":[{{"index":0,"view":"<img src=x onerror=boom>","journal":""}}]}}'}},
  '/api/v1/checkpoints': {{status:200, body: '{{"checkpoints":[]}}'}},
  '/api/v1/commands': {{status:200, body: '{{"commands":[{{"name":"undo","argument_hint":"","summary":"remove the last exchange","category":"navigation","surface":"session","trust":"builtin","destructive":true}}]}}'}},
  '/api/v1/workers': {{status:200, body: '{{"workers":[{{"child_session":"worker-w1-1","state":"completed","summary":"read the readme","reason":"","output_bytes":24}},{{"child_session":"worker-w2-2","state":"failed","summary":"","reason":"lost its child","output_bytes":0}}]}}'}},
  '/api/v1/usage': {{status:200, body: '{{"turns":2,"prompt_tokens":11,"completion_tokens":7,"total_tokens":18,"cost_usd_micro":null,"unpriced_turns":2,"attempts":2,"latency_ms":40,"pricing_version":1,"skipped":0}}'}},
  '/api/v1/broken': {{status:503, body: '{{"error":"session-busy","message":"a turn owns it"}}'}},
}};
globalThis.fetch = async (url) => {{
  const key = String(url).split('?')[0];
  const body = BODIES[String(url)] || BODIES[key] || {{status:404, body: '{{"error":"not-found"}}'}};
  return {{status: body.status, async text(){{ return body.body; }},
           headers: {{get: () => 'application/json'}}, body: null}};
}};
process.on('unhandledRejection', (error) => {{ OUT.push('THROWN: ' + error); }});
const INDEX_HTML_STYLE = "{style_json}";
const preWrapRules = (INDEX_HTML_STYLE || '').match(/\.pane[^\n]*/g) || [];
{body}
{drives}
console.log(OUT.join('\n'));
"##,
            session_list = session_list,
            alpha_state = alpha_state,
            style_json = style_json,
        )
    }

    /// A temp directory unique to one invocation: the page tests share a
    /// process, and a shared directory removed by whichever finished first
    /// made the *next* run fail for a reason that had nothing to do with the
    /// page.
    fn page_temp_dir(tag: &str) -> std::path::PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0);
        let dir =
            std::env::temp_dir().join(format!("eve-web-page-{}-{tag}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    /// `node` from `PATH`. Required, not optional: a check that quietly
    /// stops checking is how a page that threw on every call stayed green.
    fn node_binary() -> std::ffi::OsString {
        let probe = std::process::Command::new("node").arg("--version").output();
        match probe {
            Ok(out) if out.status.success() => "node".into(),
            _ => panic!(
                "node is required to execute the served page: the page's own \
                 runtime errors are invisible to string assertions, and that is \
                 how a ReferenceError shipped green"
            ),
        }
    }

    fn run_page_script(drives: &str) -> std::process::Output {
        let node = node_binary();
        let dir = page_temp_dir("run");
        let script = dir.join("page.mjs");
        std::fs::write(&script, page_script_with_drives(drives)).expect("write page");
        let out = std::process::Command::new(node)
            .arg(&script)
            .output()
            .expect("node runs the page");
        let _ = std::fs::remove_dir_all(&dir);
        out
    }

    fn page_output(drives: &str) -> String {
        let out = run_page_script(drives);
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    /// The drives both page runs perform: discovery, a tab click, the note
    /// cap. The broken-copy run uses the same drives, so the free
    /// identifier it introduces is actually reached.
    const PAGE_DRIVES: &str = r#"
await loadSessions();
const barText = () => NODES.tabs.kids.map((k) => k.textContent).join('|');
OUT.push('tabs: ' + barText());
OUT.push('active: ' + active);
OUT.push('busyMarked: ' + barText().includes('beta · busy'));
OUT.push('activeClassed: ' + (NODES.tabs.kids[0].className === 'on'));
select('beta');
OUT.push('afterSelect: ' + active);
const r = rec('alpha');
for (let i = 0; i < 20; i++) r.note.push({role:'note', text:'n' + i});
OUT.push('noteCap: ' + rec('alpha').note.length);
"#;

    /// The served script actually runs: discovery fills the tab bar, the
    /// active tab is marked, a second session can be selected, and the note
    /// cap keeps a tab's transcript bounded.
    #[test]
    fn the_served_page_script_runs() {
        let out = run_page_script(PAGE_DRIVES);
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success(),
            "the served page script must evaluate clean:\n{stdout}\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            !stdout.contains("THROWN"),
            "no call on the page may throw:\n{stdout}"
        );
        assert!(stdout.contains("tabs: alpha|beta · busy"), "{stdout}");
        assert!(stdout.contains("activeClassed: true"), "{stdout}");
        assert!(stdout.contains("busyMarked: true"), "{stdout}");
        assert!(stdout.contains("afterSelect: beta"), "{stdout}");
        assert!(stdout.contains("noteCap: 8"), "{stdout}");
    }

    /// The four views render: readable content, their own empty state, their
    /// own error state, and a truncated note where the route has one. Every
    /// daemon-supplied value goes in as text, so a diff line carrying markup
    /// shows up as the characters it is instead of becoming an element, and
    /// a refusal shows as its error and not as a raw JSON body.
    #[test]
    fn the_views_render_readable_panes() {
        let out = run_page_script(
            r#"
function textOf(n){
  if (n === undefined || n === null) return '';
  let out = n.textContent || '';
  for (const k of (n.kids || [])) out += ' ' + textOf(k);
  return out;
}
await loadSessions();
await loadState();
OUT.push('stateHasSession: ' + textOf(NODES.state).includes('session alpha'));
OUT.push('stateTruncated: ' + textOf(NODES.state).includes('transcript truncated'));
OUT.push('stateHasLine: ' + textOf(NODES.state).includes('line one'));
const flat = textOf(NODES.state);
OUT.push('multiLineKept: ' + (flat.indexOf('line one') < flat.indexOf('line two')
  && flat.indexOf('line two') < flat.indexOf('line three')));
// Every daemon text row is pre-wrapped, so a file's contents in a
// transcript line read as lines rather than as one smear.
OUT.push('linePreWrap: ' + preWrapRules.some((rule) => /\.line\b[^}]*white-space:\s*pre-wrap/.test(rule)));
OUT.push('eventsTruncated: ' + textOf(NODES.events).includes('truncated: re-read'));
OUT.push('eventsHasRow: ' + textOf(NODES.events).includes('chat-user-v0'));
// a hostile value in a diff line is text, never an element
const imgs = [];
const realCreate = document.createElement;
document.createElement = (tag) => { const n = realCreate(tag); imgs.push(tag); return n; };
await showView('diff');
document.createElement = realCreate;
OUT.push('diffSaysDiffers: ' + textOf(NODES.view).includes('line 0 differs'));
OUT.push('diffHasHostileText: ' + textOf(NODES.view).includes('<img src=x onerror=boom>'));
OUT.push('diffNoImgElement: ' + (imgs.indexOf('img') < 0));
OUT.push('viewHasNoRawJson: ' + (textOf(NODES.view).trim().indexOf('{') !== 0));
// empty, error, and the two list views
await showView('checkpoints');
OUT.push('checkpointsEmpty: ' + textOf(NODES.view).includes('no checkpoints yet'));
await showView('commands');
OUT.push('commandsRow: ' + textOf(NODES.view).includes('/undo'));
OUT.push('commandsDestructive: ' + textOf(NODES.view).includes('destructive'));
await showView('workers');
OUT.push('workersRow: ' + textOf(NODES.view).includes('worker-w1-1  [completed]'));
OUT.push('workersSummary: ' + textOf(NODES.view).includes('read the readme'));
OUT.push('workersReason: ' + textOf(NODES.view).includes('lost its child'));
OUT.push('workersTotals: ' + textOf(NODES.view).includes('workers: 2 (1 completed)'));
rec(active).view = {name:'workers', status:200, body:'{"workers":[]}', busy:false};
render();
OUT.push('workersEmpty: ' + textOf(NODES.view).includes('this session has run no fan-out'));
await showView('usage');
OUT.push('usageUnpriced: ' + textOf(NODES.view).includes('unpriced'));
OUT.push('usageTurns: ' + textOf(NODES.view).includes('2 billed turn(s)'));
rec(active).view = {name:'broken', status:503, body:'{"error":"session-busy","message":"a turn owns it"}', busy:true};
render();
OUT.push('viewBusy: ' + textOf(NODES.view).includes('session busy'));
rec(active).view = {name:'diff', status:500, body:'{"error":"submit-failed","message":"boom"}', busy:false};
render();
OUT.push('viewError: ' + textOf(NODES.view).includes('submit-failed — boom'));
OUT.push('viewErrorNoRawBody: ' + (textOf(NODES.view).indexOf('{"error"') < 0));
// a clipped payload names the size it was cut to in bytes, the unit the feed
// counts in: a UTF-8 payload is longer than its UTF-16 length, and quoting the
// length there would understate every non-ASCII record
rec(active).events = JSON.stringify({truncated:false, events:[{sequence:9, kind:'note', payload:'é'.repeat(250)}]});
renderEvents(rec(active));
const clipText = textOf(NODES.events);
OUT.push('clipInBytes: ' + clipText.includes('(clipped, 500 bytes)'));
OUT.push('clipNotChars: ' + !clipText.includes('(clipped, 250 bytes)'));
"#,
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && !stdout.contains("THROWN"),
            "the view drives must evaluate clean:\n{stdout}\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        for (line, what) in [
            (
                "stateHasSession: true",
                "the session pane names its session",
            ),
            ("stateTruncated: true", "a truncated transcript says so"),
            ("stateHasLine: true", "the transcript renders its lines"),
            (
                "multiLineKept: true",
                "a multi-line assistant reply keeps its lines",
            ),
            (
                "linePreWrap: true",
                "a daemon text row is pre-wrapped, so newlines read as lines",
            ),
            ("eventsTruncated: true", "a truncated event feed says so"),
            ("eventsHasRow: true", "the event feed renders its rows"),
            ("diffSaysDiffers: true", "a divergent pair is named"),
            ("diffHasHostileText: true", "a hostile value shows as text"),
            (
                "diffNoImgElement: true",
                "a hostile value never becomes an element",
            ),
            (
                "viewHasNoRawJson: true",
                "a view never leads with a raw body",
            ),
            (
                "checkpointsEmpty: true",
                "an empty view says why it is empty",
            ),
            ("commandsRow: true", "the command catalog renders its rows"),
            (
                "commandsDestructive: true",
                "a destructive command is marked",
            ),
            (
                "workersRow: true",
                "a completed worker renders with its state",
            ),
            ("workersSummary: true", "a worker's own summary is shown"),
            ("workersReason: true", "a failed worker shows why it failed"),
            (
                "workersTotals: true",
                "the worker view counts what completed",
            ),
            ("workersEmpty: true", "a session with no fan-out says so"),
            (
                "usageUnpriced: true",
                "unpriced usage says so rather than $0",
            ),
            ("usageTurns: true", "usage renders its totals"),
            ("viewBusy: true", "a busy view says the session is busy"),
            ("viewError: true", "a failed view names the error"),
            (
                "viewErrorNoRawBody: true",
                "a failed view shows no raw body",
            ),
            (
                "clipInBytes: true",
                "a clipped payload names its size in bytes",
            ),
            (
                "clipNotChars: true",
                "a clipped payload does not quote a character count as bytes",
            ),
        ] {
            assert!(stdout.contains(line), "{what} — {line}\n{stdout}");
        }
    }

    /// The markdown renderer, driven through the served page: an assistant
    /// reply is parsed into the elements it wrote -- heading, paragraph with
    /// inline code, unordered list with a nested list, ordered list, fenced
    /// code kept verbatim -- in the order it wrote them, and every bound
    /// degrades to text that says which bound it hit. Nothing here comes
    /// from off the page: the renderer is the page.
    #[test]
    fn assistant_markdown_renders_bounded_elements() {
        let out = run_page_script(
            r#"
function walk(n, out){
  out = out || [];
  if (!n) return out;
  if (n.id) out.push(n);
  for (const k of (n.kids || [])) walk(k, out);
  return out;
}
function textOf(n){
  if (n === undefined || n === null) return '';
  let out = n.textContent || '';
  for (const k of (n.kids || [])) out += ' ' + textOf(k);
  return out;
}
function firstWith(root, tag, cls){
  for (const n of walk(root)) if (n.id === tag && (!cls || (n.className || '').indexOf(cls) >= 0)) return n;
  return null;
}
function say(text){ rec('alpha').raw = JSON.stringify({id:'alpha', phase:'ready', status:'idle', high_water:2,
  transcript:[{role:'user', text:'hi'}, {role:'assistant', text:text}]}); renderState(rec('alpha')); }
const md = ['# Findings', '', 'A line with `inline code` and **bold** text.', '', '- first item', '- second item', '  - nested item', '', '1. step one', '2. step two', '', '```rust', 'fn main() { let x = **1**; }', '```'].join('\n');
say(md);
const tags = walk(NODES.state).map((n) => n.id);
const h3 = firstWith(NODES.state, 'h3');
OUT.push('mdHeading: ' + (!!h3 && textOf(h3).trim() === 'Findings'));
OUT.push('mdHeadingRank: ' + (tags.indexOf('h1') < 0 && tags.indexOf('h2') < 0 && tags.indexOf('h3') >= 0));
const code = firstWith(NODES.state, 'code');
OUT.push('mdInlineCode: ' + (!!code && textOf(code) === 'inline code'));
const strong = firstWith(NODES.state, 'strong');
OUT.push('mdStrong: ' + (!!strong && textOf(strong) === 'bold'));
const ul = firstWith(NODES.state, 'ul');
const items = (ul ? ul.kids : []).filter((n) => n.id === 'li');
OUT.push('mdUlItems: ' + (items.length === 2 && textOf(items[0]).trim() === 'first item'));
OUT.push('mdNested: ' + (items.length === 2 && items[1].kids.some((n) => n.id === 'ul'
  && n.kids.length === 1 && textOf(n.kids[0]).trim() === 'nested item')));
const ol = firstWith(NODES.state, 'ol');
const steps = (ol ? ol.kids : []).filter((n) => n.id === 'li');
OUT.push('mdOlItems: ' + (steps.length === 2 && textOf(steps[0]).trim() === 'step one'));
const fence = firstWith(NODES.state, 'pre');
OUT.push('mdFenceLang: ' + (!!fence && fence.kids.length === 1 && fence.kids[0].id === 'code'
  && fence.kids[0].className === 'lang-rust'));
OUT.push('mdFenceVerbatim: ' + (!!fence && textOf(fence).trim() === 'fn main() { let x = **1**; }'));
OUT.push('mdBlockOrder: ' + (tags.indexOf('h3') < tags.indexOf('ul')
  && tags.indexOf('ul') < tags.indexOf('ol') && tags.indexOf('ol') < tags.indexOf('pre')));
OUT.push('mdUserPlain: ' + textOf(NODES.state).includes('user: hi'));
// a line over the line cap is not parsed: it is shown as text, says the
// bound, and the list around it still renders
say('- one\n' + 'x'.repeat(9000) + '\n- two');
const fallback = walk(NODES.state).filter((n) => (n.className || '') === 'md-text');
OUT.push('oversizeLineText: ' + (fallback.length === 1));
OUT.push('oversizeLineSaysBound: ' + (fallback.length === 1 && textOf(fallback[0]).includes('over the 8192-byte line cap')));
OUT.push('oversizeLineClipped: ' + (fallback.length === 1 && textOf(fallback[0]).includes('first 2000 of 9000 bytes')));
// A degraded line is still text in a pane, not a 2000-character run that
// stretches the page: the stylesheet breaks it inside its own box.
OUT.push('oversizeWraps: ' + (INDEX_HTML_STYLE.indexOf('overflow-wrap:anywhere') >= 0));
const liCount = walk(NODES.state).filter((n) => n.id === 'li').length;
OUT.push('oversizeLineKeepsList: ' + liCount);
// a message over the message cap is not parsed at all
say('y'.repeat(70000));
const whole = firstWith(NODES.state, 'pre', 'md-text');
OUT.push('oversizeMessageText: ' + !!whole);
OUT.push('oversizeMessageSaysBound: ' + (!!whole && textOf(whole).includes('over the 65536-byte render cap')));
OUT.push('oversizeMessageKeepsPage: ' + textOf(NODES.state).includes('session alpha'));
// malformed input is text, not a broken pane
say('unclosed:\n```js\nconst a = 1;');
const stray = firstWith(NODES.state, 'pre');
OUT.push('unclosedFenceIsCode: ' + (!!stray && textOf(stray).trim() === 'const a = 1;'));
say('a ** b _ c ` d snake_case_name');
OUT.push('strayMarkersStayText: ' + textOf(NODES.state).includes('a ** b _ c ` d snake_case_name'));
// a streamed reply is markdown too, not a plain dump
rec('alpha').turn = [{role:'assistant', text:'# Streamed\n\n- one'}];
renderTurn(rec('alpha'));
OUT.push('turnIsMarkdown: ' + (walk(NODES.turn).some((n) => n.id === 'h3')));
// the other two bounds bind too: a message over the block cap stops and says
// so, and the inline cap keeps the characters it stopped parsing
say(Array.from({length: 600}, () => 'a paragraph line\n').join(''));
const stop = firstWith(NODES.state, 'div', 'md-stop');
OUT.push('blockCapStops: ' + (!!stop && textOf(stop).includes('over the 500-block cap')));
say(Array.from({length: 21}, () => Array.from({length: 100}, () => '`c`').join(' ')).join('\n'));
const codes = walk(NODES.state).filter((n) => n.id === 'code').length;
OUT.push('inlineCapBinds: ' + codes);
OUT.push('inlineCapKeepsText: ' + (textOf(NODES.state).indexOf('`c`') >= 0));
"#,
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && !stdout.contains("THROWN"),
            "the markdown drives must evaluate clean:\n{stdout}\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        for (line, what) in [
            ("mdHeading: true", "a `#` line becomes a heading"),
            (
                "mdHeadingRank: true",
                "a reply's heading cannot outrank the page's own h1",
            ),
            ("mdInlineCode: true", "`code` becomes inline code"),
            ("mdStrong: true", "`**strong**` becomes strong"),
            ("mdUlItems: true", "a `-` list renders as a list of items"),
            (
                "mdNested: true",
                "an indented item nests under the item above",
            ),
            ("mdOlItems: true", "a `1.` list renders as an ordered list"),
            (
                "mdFenceLang: true",
                "a fenced block keeps its language as a class",
            ),
            (
                "mdFenceVerbatim: true",
                "a fenced block is not parsed as inline markup",
            ),
            (
                "mdBlockOrder: true",
                "the blocks appear in the order the reply wrote them",
            ),
            ("mdUserPlain: true", "a prompt is not markdown-rendered"),
            (
                "oversizeLineText: true",
                "a line over the line cap degrades to text",
            ),
            (
                "oversizeLineSaysBound: true",
                "a degraded line names the bound it hit",
            ),
            (
                "oversizeLineClipped: true",
                "a degraded line says how much is not on screen",
            ),
            (
                "oversizeWraps: true",
                "a degraded line wraps inside the pane instead of stretching the page",
            ),
            (
                "oversizeLineKeepsList: 2",
                "one oversized line does not cost the reply around it",
            ),
            (
                "oversizeMessageText: true",
                "a message over the message cap degrades to text",
            ),
            (
                "oversizeMessageSaysBound: true",
                "a degraded message names the cap it hit",
            ),
            (
                "oversizeMessageKeepsPage: true",
                "a degraded message leaves the pane around it rendering",
            ),
            (
                "unclosedFenceIsCode: true",
                "an unclosed fence ends as code, not as a broken pane",
            ),
            (
                "strayMarkersStayText: true",
                "a marker with no partner stays a character",
            ),
            ("turnIsMarkdown: true", "a streamed reply is markdown too"),
            (
                "blockCapStops: true",
                "a message over the block cap stops and names the cap",
            ),
            (
                "inlineCapBinds: 2000",
                "the inline cap bounds one message's inline elements",
            ),
            (
                "inlineCapKeepsText: true",
                "input the inline cap stopped parsing is still on screen",
            ),
        ] {
            assert!(stdout.contains(line), "{what} — {line}\n{stdout}");
        }
        // No CDN, no network, no vendored bundle: the renderer is the page,
        // so a page that works offline works, and a supply-chain question
        // about assistant output has no third party in it.
        for banned in [
            "<script src",
            "<link ",
            "@import",
            "import(",
            "http://",
            "https://",
        ] {
            assert!(
                !INDEX_HTML.contains(banned),
                "the page must not reach off itself for its renderer: found {banned:?}"
            );
        }
    }

    /// The page harness itself has to bite. A copy of the served script
    /// with one identifier broken the way the shipped one was must make the
    /// same harness fail, or the check above proves nothing.
    #[test]
    fn the_page_harness_fails_on_a_broken_script() {
        let broken = INDEX_HTML.replacen(
            "function rec(sid){\n  if (!sessions[sid])",
            "function rec(sid){\n  if (neverDeclared.x) console.log(neverDeclared.x);\n  if (!sessions[sid])",
            1,
        );
        assert_ne!(broken, INDEX_HTML, "the fixture actually broke the script");
        let body = broken
            .split_once("<script>")
            .and_then(|(_, rest)| rest.split_once("</script>"))
            .map(|(script, _)| script)
            .expect("script block");
        let dir = page_temp_dir("broken");
        let script_path = dir.join("broken.mjs");
        std::fs::write(&script_path, page_script(body, PAGE_DRIVES)).expect("write");
        let node = node_binary();
        let out = std::process::Command::new(node)
            .arg(&script_path)
            .output()
            .expect("node runs");
        let _ = std::fs::remove_dir_all(&dir);
        let combined = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            !out.status.success() || combined.contains("THROWN"),
            "a script with a free identifier must not pass as clean:\n{combined}"
        );
    }

    /// The bounds, proved red: a service that emits one enormous reply
    /// gets its `data:` lines split instead of one unbounded line, and a
    /// service that never stops emitting is cut at the total cap with the
    /// terminal frame saying so. Without these the browser's parser is the
    /// only thing bounding a response.
    /// A payload over the frame cap is delivered, not dropped: consecutive
    /// frames of the same event whose `text` fields concatenate, every
    /// piece but the last marked `"cont":true`. Each piece is a complete
    /// JSON document, so a client parses every frame and joins on one
    /// rule — and the pieces must reassemble to the exact original text,
    /// including a backslash, a quote, a control character and a multi-byte
    /// character sitting at a cut boundary.
    #[test]
    fn an_oversized_payload_is_delivered_in_reassemblable_pieces() {
        // Build a payload whose 64 KiB boundary lands between the two
        // backslashes of an escaped pair, then inside a quote, then inside a
        // control character, then inside a multi-byte character.
        let mut text = String::new();
        for index in 0..(MAX_STREAM_FRAME_BYTES + 4096) {
            match index % 4 {
                0 => text.push('x'),
                1 => text.push('\\'),
                2 => text.push('"'),
                _ => text.push('\u{1}'),
            }
        }
        text.push_str("\"quoted\" and \u{1}\u{1} tail ✓");
        let port = serve_streamer(Streamer::from(vec![StreamEvent::Line {
            role: "assistant",
            text: text.clone(),
        }]));
        let raw = round_trip(port, &stream_request(Some("text/event-stream")));
        let mut pieces: Vec<String> = Vec::new();
        let mut continuations = 0;
        for frame in raw.split("\n\n") {
            let name = frame
                .lines()
                .find_map(|line| line.strip_prefix("event: "))
                .unwrap_or_default();
            if name != "line" && name != "text" {
                continue;
            }
            let Some(data) = frame.lines().find_map(|line| line.strip_prefix("data: ")) else {
                continue;
            };
            assert!(
                data.len() <= MAX_STREAM_FRAME_BYTES,
                "one data line is bounded: {} bytes",
                data.len()
            );
            let value: serde_json_lite::Value =
                serde_json_lite::parse(data).unwrap_or_else(|error| {
                    panic!("every piece is one JSON document: {error} in {data:.120}")
                });
            if value.cont {
                continuations += 1;
            }
            pieces.push(value.text);
        }
        assert!(continuations > 0, "a payload over the cap is in pieces");
        assert_eq!(
            pieces.concat(),
            text,
            "the pieces concatenate back to the exact payload"
        );
    }

    /// A tiny stand-in for the two JSON facts the stream tests read: a
    /// frame's `text` field and its `cont` marker. The crate parses nothing
    /// else, so a dependency would buy nothing.
    mod serde_json_lite {
        pub struct Value {
            pub text: String,
            pub cont: bool,
        }

        pub fn parse(data: &str) -> Result<Value, String> {
            let text = field(data, "text").ok_or("no text field")?;
            // The continuation marker is a boolean, not a string field.
            let cont = data.contains("\"cont\":true");
            Ok(Value { text, cont })
        }

        /// Reads one string field's value, resolving the escapes
        /// `json_escape` writes, so the comparison is against the original
        /// text and not against its wire form.
        fn field(data: &str, name: &str) -> Option<String> {
            let key = format!("\"{name}\":\"");
            let start = data.find(&key)? + key.len();
            let mut out = String::new();
            let mut chars = data[start..].chars();
            while let Some(character) = chars.next() {
                match character {
                    '"' => return Some(out),
                    '\\' => match chars.next()? {
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        't' => out.push('\t'),
                        'u' => {
                            let hex: String = chars.by_ref().take(4).collect();
                            let code = u32::from_str_radix(&hex, 16).ok()?;
                            out.push(char::from_u32(code)?);
                        }
                        escaped => out.push(escaped),
                    },
                    character => out.push(character),
                }
            }
            None
        }
    }

    #[test]
    fn a_stream_is_bounded_by_its_frame_and_total_caps() {
        let huge = "x".repeat(MAX_STREAM_FRAME_BYTES * 3);
        let port = serve_streamer(Streamer::from(vec![StreamEvent::Text {
            role: "assistant",
            delta: huge.clone(),
        }]));
        let raw = round_trip(port, &stream_request(Some("text/event-stream")));
        let mut lines = 0;
        for line in raw.lines() {
            if let Some(data) = line.strip_prefix("data: ") {
                lines += 1;
                assert!(
                    data.len() <= MAX_STREAM_FRAME_BYTES,
                    "one data line is bounded: {} bytes",
                    data.len()
                );
            }
        }
        assert!(
            lines >= 3,
            "the oversized reply is split, not dropped: {lines}"
        );

        // A turn that never ends: the response stops at the cap and the
        // terminal frame says the stream was cut.
        let filler = "y".repeat(MAX_STREAM_FRAME_BYTES - 128);
        let events: Vec<StreamEvent> = (0..64)
            .map(|_| StreamEvent::Line {
                role: "system",
                text: filler.clone(),
            })
            .collect();
        let port = serve_streamer(Streamer::from(events));
        let raw = round_trip(port, &stream_request(Some("text/event-stream")));
        assert!(
            raw.len() <= MAX_STREAM_BYTES + MAX_STREAM_FRAME_BYTES,
            "the response stops at the cap: {} bytes",
            raw.len()
        );
        assert!(
            raw.contains("\"truncated\":true"),
            "a cut stream says so instead of ending quietly: {}",
            &raw[raw.len().saturating_sub(200)..]
        );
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

    /// Every service error code the contract names maps to its status:
    /// the client branches on the code, and the status says how to
    /// treat it. `conflict` is mapped though nothing emits it yet, so
    /// the first emitter cannot silently inherit the 500 fallback.
    #[test]
    fn error_codes_map_to_their_status() {
        for (code, status) in [
            ("not-found", 404),
            ("invalid-request", 400),
            ("conflict", 409),
            ("session-busy", 503),
            ("turn-cancelled", 409),
            ("submit-failed", 500),
            ("history-unavailable", 500),
            ("session-lock-failed", 500),
            ("session-open-failed", 500),
            ("something-new", 500),
        ] {
            let response = error_response(ServiceError::new(code, "detail"));
            assert_eq!(response.status, status, "{code}");
            assert!(response.body.contains(code), "{code}");
            assert_eq!(
                reason_phrase(status),
                match status {
                    404 => "Not Found",
                    400 => "Bad Request",
                    409 => "Conflict",
                    503 => "Service Unavailable",
                    _ => "Internal Server Error",
                }
            );
        }
    }

    #[test]
    fn prompt_reaches_service_and_receipt_is_accepted() {
        let fake = Fake::default();
        let request = Request {
            method: "POST".into(),
            path: "/api/v1/prompt".into(),
            accept: None,
            host: Some("localhost".into()),
            origin: None,
            referer: None,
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
