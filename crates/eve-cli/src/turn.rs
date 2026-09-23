//! Stream-then-journal turn helper (EVE-53).
//!
//! One user line becomes one provider `stream()` call whose text
//! fragments fan out two ways: each fragment goes to the live UI
//! callback immediately (visible tokens), and the concatenated full
//! text returns for journaling (byte-identical transcript).
//! Transport/timeout/429/5xx failures retry with bounded backoff;
//! 4xx and protocol errors fail fast. Inputs over budget are
//! refused before any socket opens.

use eve_provider::{
    CancelFlag, ChatMessage, ChatRequest, ChatRole, Chunk, OpenAiAdapter, ProviderError,
};

/// Total attempts per turn (1 initial + 2 retries).
pub const MAX_ATTEMPTS: u32 = 3;
/// Outbound chat input ceiling per turn (context budget v0:
/// single-message turns; history truncation lands with resume).
pub const MAX_CHAT_INPUT_BYTES: usize = 1 << 18;
/// Extended input ceiling for known long-window model families.
/// v0 policy, deliberately conservative: input only, never a
/// claimed window size. Unknown ids fall back to standard.
pub const MAX_CHAT_INPUT_BYTES_EXTENDED: usize = 1 << 20;

/// Substrings marking long-window families (lowercase match).
const EXTENDED_FAMILIES: &[&str] = &[
    "claude", "gpt-4", "gpt-5", "gemini", "grok", "deepseek", "128k", "200k",
];

/// Per-model input budget for one turn: extended ceiling when the
/// model id names a known long-window family, standard otherwise.
/// Unknown or empty ids always get the standard budget — never an
/// error, never an unbounded POST.
pub fn context_budget(model: &str) -> usize {
    let lower = model.to_ascii_lowercase();
    if EXTENDED_FAMILIES
        .iter()
        .any(|family| lower.contains(family))
    {
        MAX_CHAT_INPUT_BYTES_EXTENDED
    } else {
        MAX_CHAT_INPUT_BYTES
    }
}
/// Backoff sleeps between attempts (attempts 1→2, 2→3).
pub const BACKOFF_MS: [u64; 2] = [100, 200];

/// What one streamed turn produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnOutcome {
    /// Concatenated text fragments (what the UI showed).
    pub text: String,
    /// `on_text` invocations (streaming proof: fixtures send >1).
    pub chunks: usize,
    /// Attempts used (1 when the first try succeeds).
    pub attempts: u32,
    /// Billing counters summed across all attempts (failed
    /// attempts still consumed tokens: they journal too).
    pub usage: eve_provider::Usage,
    /// Wall time from first attempt start to return, in ms
    /// (includes backoff sleeps between retries).
    pub elapsed_ms: u64,
}

fn retryable(error: &ProviderError) -> bool {
    match error {
        ProviderError::Transport(_) | ProviderError::Timeout => true,
        ProviderError::Status { code, .. } => *code == 429 || *code >= 500,
        // Protocol errors are deterministic; a cancelled turn must
        // never silently restart (the caller owns retry policy).
        ProviderError::Protocol(_) | ProviderError::Cancelled => false,
    }
}

/// Streams one user line; `on_text` sees every fragment live.
/// Tool-call deltas are ignored (no tools advertised in v0 chat):
/// text shown is text journaled.
///
/// One event sink (not two closures) so a single `&mut` capture
/// serves both fragments and retries without borrow fights.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnEvent<'a> {
    /// One live text fragment, in stream order.
    Fragment(&'a str),
    /// Attempt failed with a retryable error and will restart
    /// after backoff; the turn text restarts from empty.
    Retry,
}

/// Retry paint policy: each attempt restarts the turn text from
/// empty, so a retried turn can never duplicate tokens in the
/// journal. Fragments already emitted by a failed attempt stay
/// painted; `TurnEvent::Retry` fires before every retry so the
/// caller can reset its line (e.g. `ChatView::restart_assistant`)
/// and the retry repaints clean.
pub fn stream_turn(
    adapter: &OpenAiAdapter,
    model: &str,
    user_text: &str,
    max_context_bytes: usize,
    on_event: &mut dyn FnMut(TurnEvent<'_>),
) -> Result<TurnOutcome, ProviderError> {
    if user_text.len() > max_context_bytes {
        return Err(ProviderError::Protocol(format!(
            "input {} bytes exceeds context budget {max_context_bytes}",
            user_text.len()
        )));
    }
    let request = ChatRequest {
        model: model.to_string(),
        messages: vec![ChatMessage {
            role: ChatRole::User,
            content: user_text.to_string(),
        }],
        tools: Vec::new(),
    };
    let started = std::time::Instant::now();
    let mut attempt: u32 = 0;
    let mut usage = eve_provider::Usage::default();
    loop {
        attempt += 1;
        let mut text = String::new();
        let mut chunks = 0;
        let result = adapter.stream(&request, &CancelFlag::new(), &mut |chunk| match chunk {
            Chunk::Text(fragment) => {
                text.push_str(&fragment);
                chunks += 1;
                on_event(TurnEvent::Fragment(&fragment));
            }
            Chunk::Usage(report) => {
                usage.prompt_tokens = usage.prompt_tokens.saturating_add(report.prompt_tokens);
                usage.completion_tokens = usage
                    .completion_tokens
                    .saturating_add(report.completion_tokens);
                usage.total_tokens = usage.total_tokens.saturating_add(report.total_tokens);
            }
            // Tool deltas are ignored (no tools in v0 chat).
            _ => {}
        });
        match result {
            Ok(_) => {
                return Ok(TurnOutcome {
                    text,
                    chunks,
                    attempts: attempt,
                    usage,
                    elapsed_ms: started.elapsed().as_millis().min(u64::MAX as u128) as u64,
                });
            }
            Err(error) if attempt < MAX_ATTEMPTS && retryable(&error) => {
                std::thread::sleep(std::time::Duration::from_millis(
                    BACKOFF_MS[(attempt - 1) as usize],
                ));
                on_event(TurnEvent::Retry);
            }
            Err(error) => return Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    const RECV_BOUND: Duration = Duration::from_secs(10);

    fn sse_data(json: &str) -> String {
        format!("data: {json}\n\n")
    }

    /// Bounded-retry segment reopen (see body): sibling `!` spawns
    /// inherit open lock fds until exec.
    fn reopen_writer(
        segments: &std::path::Path,
    ) -> (
        eve_core::segments::LockedSegmentWriter,
        Option<eve_core::journal::RecoveryNotice>,
    ) {
        use eve_core::segments::{LockedSegmentWriter, SegmentConfig};
        use eve_core::writer::WriteMode;
        use eve_core::SessionId;
        // Bounded retry for segment reopens: a sibling test's `!`
        // spawn inherits every open lock fd process-wide until exec,
        // so a drop+reopen landing in that window hits Held with our
        // own pid in the record. The child always execs-or-exits
        // within milliseconds; genuine double-opens still fail loudly
        // after the budget.
        let start = std::time::Instant::now();
        loop {
            match LockedSegmentWriter::create_or_recover_with_quota(
                segments,
                SessionId::new("chat").expect("static"),
                WriteMode::Strict,
                SegmentConfig {
                    max_segment_bytes: 1 << 20,
                },
                eve_core::quota::QuotaConfig {
                    budget_bytes: 1 << 20,
                },
            ) {
                Ok(opened) => return opened,
                Err(error)
                    if format!("{error:?}").contains("Held")
                        && start.elapsed() < Duration::from_secs(5) =>
                {
                    std::thread::sleep(Duration::from_millis(1));
                }
                Err(error) => panic!("reopens: {error:?}"),
            }
        }
    }

    /// Serves `respond` per connection for up to `connections`
    /// accepts; counts connections so tests can assert retries.
    fn serve_multi(
        connections: usize,
        hits: Arc<AtomicUsize>,
        respond: impl Fn(usize, &mut std::net::TcpStream) + Send + Sync + 'static,
    ) -> String {
        let respond = Arc::new(respond);
        let listener = TcpListener::bind("127.0.0.1:0").expect("mock binds");
        let port = listener.local_addr().expect("addr").port();
        std::thread::spawn(move || {
            // One thread per connection: a stalled first attempt must
            // never block the accept loop for the retry.
            for _ in 0..connections {
                let Ok((stream, _)) = listener.accept() else {
                    return;
                };
                let n = hits.fetch_add(1, Ordering::SeqCst) + 1;
                let respond = Arc::clone(&respond);
                std::thread::spawn(move || {
                    let mut stream = stream;
                    stream.set_read_timeout(Some(RECV_BOUND)).expect("timeout");
                    let mut head = Vec::new();
                    let mut piece = [0u8; 1024];
                    while let Ok(count) = stream.read(&mut piece) {
                        if count == 0 {
                            break;
                        }
                        head.extend_from_slice(&piece[..count]);
                        if head.windows(4).any(|w| w == b"\r\n\r\n") {
                            break;
                        }
                    }
                    respond(n, &mut stream);
                });
            }
        });
        format!("http://127.0.0.1:{port}/")
    }

    fn chat_body(words: &[&str]) -> String {
        let mut body = String::new();
        for word in words {
            body.push_str(&sse_data(&format!(
                "{{\"choices\":[{{\"delta\":{{\"content\":\"{word}\"}},\"finish_reason\":null}}]}}"
            )));
        }
        body.push_str(&sse_data(
            r#"{"choices":[{"delta":{},"finish_reason":"stop"}]}"#,
        ));
        body.push_str("data: [DONE]\n\n");
        body
    }

    fn reply(stream: &mut std::net::TcpStream, body: &str) {
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(head.as_bytes()).expect("mock writes");
        stream.write_all(body.as_bytes()).expect("mock writes");
        stream.flush().expect("mock flushes");
    }

    fn adapter(base: &str) -> OpenAiAdapter {
        OpenAiAdapter::new(&eve_provider::ProviderConfig::new(base, "k", "mock"))
            .expect("mock binds")
    }

    #[test]
    fn context_budgets_differ_per_model_with_safe_fallback() {
        assert_eq!(context_budget("gpt-4o"), MAX_CHAT_INPUT_BYTES_EXTENDED);
        assert_eq!(
            context_budget("claude-sonnet-4-6"),
            MAX_CHAT_INPUT_BYTES_EXTENDED
        );
        assert_eq!(context_budget("mock"), MAX_CHAT_INPUT_BYTES);
        assert_eq!(context_budget(""), MAX_CHAT_INPUT_BYTES);
        // Tier order pinned at compile time, not test time.
        const _: () = assert!(MAX_CHAT_INPUT_BYTES_EXTENDED > MAX_CHAT_INPUT_BYTES);
    }

    #[test]
    fn idle_timeout_retries_with_backoff() {
        let hits = Arc::new(AtomicUsize::new(0));
        let base = serve_multi(2, Arc::clone(&hits), |n, stream| {
            if n == 1 {
                // Headers sent, body stalls past the idle deadline:
                // the client must see Timeout, back off, retry.
                let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
                stream.write_all(head.as_bytes()).expect("mock writes");
                stream.flush().expect("mock flushes");
                std::thread::sleep(Duration::from_millis(400));
                return;
            }
            reply(stream, &chat_body(&["recovered"]));
        });
        let config = eve_provider::ProviderConfig {
            base_url: base,
            api_key: "k".to_string(),
            model: "mock".to_string(),
            connect_timeout: Duration::from_secs(5),
            idle_timeout: Duration::from_millis(100),
        };
        let adapter = OpenAiAdapter::new(&config).expect("mock binds");
        let mut seen = Vec::new();
        let mut retries = 0;
        let outcome = stream_turn(&adapter, "mock", "hi", 1 << 20, &mut |event| match event {
            TurnEvent::Fragment(fragment) => seen.push(fragment.to_string()),
            TurnEvent::Retry => retries += 1,
        })
        .expect("recovers after idle timeout");
        assert_eq!(retries, 1);
        assert_eq!(outcome.text, "recovered");
        assert_eq!(outcome.attempts, 2);
        assert_eq!(seen, vec!["recovered".to_string()]);
        assert_eq!(hits.load(Ordering::SeqCst), 2);
    }

    struct Queue {
        events: std::collections::VecDeque<eve_loop::ProviderEvent>,
    }

    impl eve_loop::Provider for Queue {
        fn poll(&mut self, _now_ms: u64) -> eve_loop::ProviderEvent {
            self.events
                .pop_front()
                .unwrap_or(eve_loop::ProviderEvent::RunEnd)
        }

        fn cancel(&mut self) {
            self.events.clear();
        }
    }

    struct NoTools;

    impl eve_loop::ToolExecutor for NoTools {
        fn execute(
            &mut self,
            _ctx: &eve_loop::ExecutorCtx,
            _name: &str,
            _args: &[u8],
        ) -> Result<Vec<u8>, eve_loop::ToolError> {
            Err(eve_loop::ToolError::Unavailable("not scripted"))
        }
    }

    #[test]
    fn streamed_turn_journals_transcript_byte_identical() {
        use eve_core::journal::ReplayItem;
        use eve_core::segments::SegmentConfig;
        use eve_core::{BranchId, EventKind, SessionId};

        let hits = Arc::new(AtomicUsize::new(0));
        let base = serve_multi(1, Arc::clone(&hits), |_, stream| {
            reply(stream, &chat_body(&["Hello, ", "world"]));
        });
        let mut shown = String::new();
        let outcome = stream_turn(
            &adapter(&base),
            "mock",
            "hi",
            1 << 20,
            &mut |event| match event {
                TurnEvent::Fragment(fragment) => shown.push_str(fragment),
                TurnEvent::Retry => panic!("first attempt succeeds"),
            },
        )
        .expect("streams");
        assert_eq!(outcome.chunks, 2);

        let dir = std::env::temp_dir().join(format!(
            "eve53-journal-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let segments = dir.join("segments");
        std::fs::create_dir_all(&segments).expect("segment dir");
        let mut agent_loop = eve_loop::AgentLoop::open(
            &segments,
            SessionId::new("chat").expect("static"),
            BranchId::new("b").expect("static"),
            SegmentConfig {
                max_segment_bytes: 1 << 20,
            },
            eve_core::quota::QuotaConfig {
                budget_bytes: 1 << 20,
            },
            eve_plugin_api::approval::ToolCatalog::default(),
            eve_plugin_api::approval::ApprovalPolicy::new(
                eve_plugin_api::approval::PolicyRule::Allow,
            ),
            eve_loop::LoopConfig {
                max_turns: 8,
                max_turn_bytes: 1 << 20,
                admission: eve_core::segments::AdmissionConfig {
                    max_output_bytes: 1024,
                },
            },
            NoTools,
            Queue {
                events: [
                    eve_loop::ProviderEvent::TextChunk(outcome.text.as_bytes().to_vec()),
                    eve_loop::ProviderEvent::TurnEnd,
                    eve_loop::ProviderEvent::RunEnd,
                ]
                .into_iter()
                .collect(),
            },
        )
        .expect("loop opens");
        agent_loop.run(0).expect("turn journals");
        drop(agent_loop);

        let (mut writer, _) = reopen_writer(&segments);
        let mut messages = Vec::new();
        writer
            .replay(|item| {
                if let ReplayItem::Record(record) = item {
                    if record.event().kind == EventKind::Message {
                        messages.push(record.event().payload.clone());
                    }
                }
                true
            })
            .expect("replays");
        assert_eq!(messages, vec![b"Hello, world".to_vec()]);
        assert_eq!(shown, "Hello, world");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Done-condition in one test (EVE-53): a peer that vanishes
    /// mid-SSE — after headers and one painted chunk, no `[DONE]` —
    /// is retried as a transport cut; the retry repaints from empty
    /// (no duplicated tokens on screen or in the journal); every
    /// fragment gets its own TestBackend render; replay of the
    /// journaled transcript is byte-identical to what was shown.
    #[test]
    fn mid_stream_truncation_retries_clean_and_journals_identical() {
        use eve_core::journal::ReplayItem;
        use eve_core::segments::SegmentConfig;
        use eve_core::{BranchId, EventKind, SessionId};
        use eve_tui::chat::ChatView;
        use ratatui::backend::TestBackend;
        use ratatui::layout::Position;
        use ratatui::Terminal;

        fn assistant_row(terminal: &Terminal<TestBackend>) -> String {
            let mut row = String::new();
            for x in 0..terminal.backend().buffer().area.width {
                let symbol = terminal.backend().buffer()[Position::new(x, 1)].symbol();
                if !symbol.is_empty() {
                    row.push_str(symbol);
                }
            }
            row.trim_end().to_string()
        }

        let hits = Arc::new(AtomicUsize::new(0));
        let base = serve_multi(2, Arc::clone(&hits), |n, stream| {
            if n == 1 {
                // Headers plus one valid chunk, then the peer
                // vanishes: no Content-Length, no `[DONE]`.
                let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
                stream.write_all(head.as_bytes()).expect("mock writes");
                let chunk = sse_data(
                    r#"{"choices":[{"delta":{"content":"Hello, "},"finish_reason":null}]}"#,
                );
                stream.write_all(chunk.as_bytes()).expect("mock writes");
                stream.flush().expect("mock flushes");
                return; // drop: client sees a truncated stream
            }
            reply(stream, &chat_body(&["Hello, ", "live ", "world"]));
        });

        let mut view = ChatView::new();
        view.push_user("hi");
        view.begin_assistant();
        let mut terminal = Terminal::new(TestBackend::new(30, 10)).expect("backend");
        let mut frames = Vec::new();
        let mut retries = 0;
        let outcome = stream_turn(
            &adapter(&base),
            "mock",
            "hi",
            1 << 20,
            &mut |event| match event {
                TurnEvent::Fragment(fragment) => {
                    view.append_chunk(fragment);
                    terminal.draw(|frame| view.render(frame)).expect("draws");
                    frames.push(assistant_row(&terminal));
                }
                TurnEvent::Retry => {
                    retries += 1;
                    view.restart_assistant();
                    terminal.draw(|frame| view.render(frame)).expect("draws");
                }
            },
        )
        .expect("recovers after mid-stream truncation");

        assert_eq!(outcome.attempts, 2);
        assert_eq!(retries, 1);
        assert_eq!(hits.load(Ordering::SeqCst), 2);
        assert_eq!(outcome.text, "Hello, live world");
        // Attempt 1 painted its partial chunk, the retry reset the
        // line, and attempt 2 repainted every fragment separately.
        assert!(frames.iter().any(|row| row == "eve: Hello,"));
        assert_eq!(
            frames,
            vec![
                "eve: Hello,".to_string(),
                "eve: Hello,".to_string(),
                "eve: Hello, live".to_string(),
                "eve: Hello, live world".to_string(),
            ]
        );
        assert_eq!(view.lines().len(), 2);
        assert_eq!(view.lines()[1].text, "Hello, live world");

        let dir = std::env::temp_dir().join(format!(
            "eve53-truncate-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let segments = dir.join("segments");
        std::fs::create_dir_all(&segments).expect("segment dir");
        let mut agent_loop = eve_loop::AgentLoop::open(
            &segments,
            SessionId::new("chat").expect("static"),
            BranchId::new("b").expect("static"),
            SegmentConfig {
                max_segment_bytes: 1 << 20,
            },
            eve_core::quota::QuotaConfig {
                budget_bytes: 1 << 20,
            },
            eve_plugin_api::approval::ToolCatalog::default(),
            eve_plugin_api::approval::ApprovalPolicy::new(
                eve_plugin_api::approval::PolicyRule::Allow,
            ),
            eve_loop::LoopConfig {
                max_turns: 8,
                max_turn_bytes: 1 << 20,
                admission: eve_core::segments::AdmissionConfig {
                    max_output_bytes: 1024,
                },
            },
            NoTools,
            Queue {
                events: [
                    eve_loop::ProviderEvent::TextChunk(outcome.text.as_bytes().to_vec()),
                    eve_loop::ProviderEvent::TurnEnd,
                    eve_loop::ProviderEvent::RunEnd,
                ]
                .into_iter()
                .collect(),
            },
        )
        .expect("loop opens");
        agent_loop.run(0).expect("turn journals");
        drop(agent_loop);

        let (mut writer, _) = reopen_writer(&segments);
        let mut messages = Vec::new();
        writer
            .replay(|item| {
                if let ReplayItem::Record(record) = item {
                    if record.event().kind == EventKind::Message {
                        messages.push(record.event().payload.clone());
                    }
                }
                true
            })
            .expect("replays");
        assert_eq!(messages, vec![b"Hello, live world".to_vec()]);
        assert_eq!(view.lines()[1].text, "Hello, live world");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn streams_incrementally_and_concatenates() {
        let hits = Arc::new(AtomicUsize::new(0));
        let base = serve_multi(1, Arc::clone(&hits), |_, stream| {
            reply(stream, &chat_body(&["Hello, ", "world"]));
        });
        let mut seen = Vec::new();
        let outcome = stream_turn(
            &adapter(&base),
            "mock",
            "hi",
            1 << 20,
            &mut |event| match event {
                TurnEvent::Fragment(fragment) => seen.push(fragment.to_string()),
                TurnEvent::Retry => panic!("first attempt succeeds"),
            },
        )
        .expect("streams");
        assert_eq!(outcome.text, "Hello, world");
        assert_eq!(outcome.chunks, 2, "two SSE events, two callbacks");
        assert_eq!(seen, vec!["Hello, ".to_string(), "world".to_string()]);
        assert_eq!(outcome.attempts, 1);
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    /// Provider-reported billing counters land in the outcome for
    /// the ledger; latency is recorded (non-zero clock is enough —
    /// exact wall time is environment noise, not a contract).
    #[test]
    fn streamed_usage_lands_in_outcome() {
        let hits = Arc::new(AtomicUsize::new(0));
        let mut body = String::new();
        body.push_str(&sse_data(
            r#"{"choices":[{"delta":{"content":"Hi"},"finish_reason":null}]}"#,
        ));
        body.push_str(&sse_data(
            r#"{"usage":{"prompt_tokens":3,"completion_tokens":5,"total_tokens":8}}"#,
        ));
        body.push_str(&sse_data(
            r#"{"choices":[{"delta":{},"finish_reason":"stop"}]}"#,
        ));
        body.push_str("data: [DONE]\n\n");
        let base = serve_multi(1, Arc::clone(&hits), move |_, stream| {
            reply(stream, &body);
        });
        let outcome = stream_turn(&adapter(&base), "mock", "hi", 1 << 20, &mut |event| {
            if matches!(event, TurnEvent::Retry) {
                panic!("first attempt succeeds");
            }
        })
        .expect("streams");
        assert_eq!(outcome.text, "Hi");
        assert_eq!(outcome.usage.prompt_tokens, 3);
        assert_eq!(outcome.usage.completion_tokens, 5);
        assert_eq!(outcome.usage.total_tokens, 8);
        assert_eq!(outcome.attempts, 1);
    }

    /// Failed attempts still consumed tokens: usage sums across
    /// attempts so the ledger bills what the provider spent.
    #[test]
    fn retried_usage_sums_across_attempts() {
        let hits = Arc::new(AtomicUsize::new(0));
        let base = serve_multi(2, Arc::clone(&hits), |n, stream| {
            let mut body = String::new();
            if n == 1 {
                body.push_str(&sse_data(
                    r#"{"usage":{"prompt_tokens":10,"completion_tokens":0,"total_tokens":10}}"#,
                ));
                // Truncated: no terminal marker, so the turn retries.
                reply(stream, &body);
                return;
            }
            body.push_str(&sse_data(
                r#"{"usage":{"prompt_tokens":3,"completion_tokens":5,"total_tokens":8}}"#,
            ));
            body.push_str(&sse_data(
                r#"{"choices":[{"delta":{},"finish_reason":"stop"}]}"#,
            ));
            body.push_str("data: [DONE]\n\n");
            reply(stream, &body);
        });
        let outcome = stream_turn(&adapter(&base), "mock", "hi", 1 << 20, &mut |_| {})
            .expect("retry succeeds");
        assert_eq!(outcome.attempts, 2);
        assert_eq!(outcome.usage.prompt_tokens, 13, "10 failed + 3 won");
        assert_eq!(outcome.usage.completion_tokens, 5);
        assert_eq!(outcome.usage.total_tokens, 18);
    }

    #[test]
    fn retries_reset_connection_then_succeeds() {
        let hits = Arc::new(AtomicUsize::new(0));
        let base = serve_multi(2, Arc::clone(&hits), |n, stream| {
            if n == 1 {
                return; // drop: client sees a reset/truncated stream
            }
            reply(stream, &chat_body(&["back"]));
        });
        let mut seen = Vec::new();
        let mut retries = 0;
        let outcome = stream_turn(
            &adapter(&base),
            "mock",
            "hi",
            1 << 20,
            &mut |event| match event {
                TurnEvent::Fragment(fragment) => seen.push(fragment.to_string()),
                TurnEvent::Retry => retries += 1,
            },
        )
        .expect("recovers");
        assert_eq!(retries, 1);
        assert_eq!(outcome.text, "back");
        assert_eq!(outcome.attempts, 2);
        assert_eq!(hits.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn refuses_over_budget_before_any_socket() {
        let hits = Arc::new(AtomicUsize::new(0));
        let base = serve_multi(1, Arc::clone(&hits), |_, stream| {
            reply(stream, &chat_body(&["x"]));
        });
        let mut seen = 0;
        let error = stream_turn(
            &adapter(&base),
            "mock",
            "toolong",
            4,
            &mut |event| match event {
                TurnEvent::Fragment(_) => seen += 1,
                TurnEvent::Retry => panic!("refused before any socket"),
            },
        )
        .unwrap_err();
        assert!(error.to_string().contains("budget"), "{error}");
        assert_eq!(seen, 0);
        // Give the (never opened) server no chance: zero hits after settle.
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(hits.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn no_retry_on_401() {
        let hits = Arc::new(AtomicUsize::new(0));
        let base = serve_multi(4, Arc::clone(&hits), |_, stream| {
            let body = r#"{"error":{"message":"bad key"}}"#;
            let response = format!(
                "HTTP/1.1 401 Unauthorized\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(response.as_bytes()).expect("mock writes");
            stream.flush().expect("mock flushes");
        });
        let mut seen = 0;
        let error = stream_turn(
            &adapter(&base),
            "mock",
            "hi",
            1 << 20,
            &mut |event| match event {
                TurnEvent::Fragment(_) => seen += 1,
                TurnEvent::Retry => panic!("401 never retries"),
            },
        )
        .unwrap_err();
        assert!(matches!(error, ProviderError::Status { code: 401, .. }));
        assert_eq!(seen, 0);
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(hits.load(Ordering::SeqCst), 1, "4xx fails fast");
    }
}
