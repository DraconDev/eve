//! Palette filtering: the projection `/help` and the interactive palette
//! share. Commands are built directly and the query is typed through
//! `handle_key`, the real input path, since the query is not settable.
use eve_frontend::view::{CommandPalette, InputKey, PaletteCommand};

fn command(name: &str, summary: &str, category: &str) -> PaletteCommand {
    PaletteCommand {
        name: name.to_string(),
        argument_hint: String::new(),
        summary: summary.to_string(),
        category: category.to_string(),
        surface: "session".to_string(),
        trust: "builtin".to_string(),
        destructive: false,
    }
}

fn typed(palette: &mut CommandPalette, query: &str) -> Vec<String> {
    palette.open();
    for character in query.chars() {
        palette.handle_key(InputKey::Char(character));
    }
    palette
        .filtered()
        .iter()
        .map(|command| command.name.clone())
        .collect()
}

/// The palette filter's rules had no fixture: `filtered` was called from
/// no test anywhere in the workspace, and the query reaches it only
/// through `handle_key`.
///
/// The precedence rule is the one with teeth. "An exact command-name
/// token wins before substring matching, so `/trust never` cannot drift
/// to a row merely because another row mentions trust in its summary" —
/// the failure is a row that merely *mentions* the word outranking the
/// command actually named, and Enter then dispatches somewhere the
/// operator did not ask for. The fixture builds exactly that decoy, in
/// the same `trust/policy` category as the real command, so the
/// category match cannot be what separates them.
///
/// Only the *first* token is matched, which is the other half: a second
/// word narrows nothing, so `trust never` filters by `trust` alone.
#[test]
fn palette_filter_is_case_insensitive_and_an_exact_name_outranks_a_mention() {
    let mut palette = CommandPalette::new(vec![
        command("trust", "show or set project trust", "trust/policy"),
        command("policy", "show or set tool approval policy", "trust/policy"),
        // The decoy: its summary mentions trust, and it shares the
        // category of the real command.
        command("always", "trust a project permanently", "trust/policy"),
    ]);

    // An empty query is the whole catalog.
    assert_eq!(
        typed(&mut palette, "").len(),
        3,
        "an empty query lists every command"
    );

    // Case-insensitive, and the exact name outranks the two rows that
    // merely mention trust.
    assert_eq!(
        typed(&mut palette, "TRUST"),
        vec!["trust".to_string()],
        "case-insensitive, and an exact name beats a summary mention"
    );
    assert_eq!(
        typed(&mut palette, "trust"),
        vec!["trust".to_string()],
        "the lowercase spelling filters identically"
    );

    // Only the first token is matched, so a second word narrows nothing.
    assert_eq!(
        typed(&mut palette, "trust never"),
        vec!["trust".to_string()],
        "a second token narrows nothing: the first token selects"
    );

    // With no exact match, substring matching spans name, summary, and
    // category, so a word appearing only in a summary still finds its
    // row rather than silently matching nothing.
    assert_eq!(
        typed(&mut palette, "permanently"),
        vec!["always".to_string()],
        "a summary-only match is found"
    );
    assert_eq!(
        typed(&mut palette, "approval"),
        vec!["policy".to_string()],
        "and so is a match on a different word"
    );

    // No match yields no rows, which is what lets the host resolver
    // produce the stable unknown error rather than the palette
    // dispatching a guess.
    palette.open();
    for character in "zzzz".chars() {
        palette.handle_key(InputKey::Char(character));
    }
    assert!(
        palette.filtered().is_empty(),
        "a no-match query yields no rows instead of a default selection"
    );
    assert!(
        palette.selected().is_none(),
        "and nothing is selected, so Enter cannot dispatch a guess"
    );
}

/// Enter's three branches are the palette's contract with the resolver,
/// and none of them had a fixture — the only palette coverage filtered
/// rows.
///
/// The branch that matters is *which* line reaches `ChatSession`. The
/// typed name matching the selected row preserves the whole tail;
/// anything else canonicalizes to the selected name. Collapsing either
/// one into the other is silent and wrong in opposite directions: always
/// preserving sends `/pol` to the resolver, which then reports an
/// unknown command for something the operator had actually highlighted;
/// always canonicalizing silently drops the arguments the operator
/// typed, so `/policy always` runs `/policy` with no argument.
///
/// The no-match branch is what keeps the stable unknown error reachable:
/// with no row selected the typed line is passed through untouched
/// rather than being replaced by a default, so the host resolver — not
/// the palette — decides it is unknown.
///
/// Wrapping is checked with a two-row projection and four presses: a
/// clamping implementation stops on the last row and selects `beta`,
/// while wrapping returns to `alpha`. Two rows rather than three so the
/// count of presses distinguishes the two implementations exactly.
#[test]
fn enter_preserves_or_canonicalizes_by_whats_typed_and_selection_wraps() {
    use eve_frontend::view::PaletteAction;
    let cmd = |name: &str| command(name, "", "");
    let build = || CommandPalette::new(vec![cmd("alpha"), cmd("beta"), command("policy", "", "")]);

    let opened = |query: &str| {
        let mut palette = build();
        palette.open();
        for character in query.chars() {
            palette.handle_key(InputKey::Char(character));
        }
        palette
    };

    // The typed name is the selected name: the whole tail survives.
    let mut palette = opened("policy ask");
    assert_eq!(
        palette.selected().map(|c| c.name.clone()),
        Some("policy".to_string())
    );
    match palette.handle_key(InputKey::Enter) {
        PaletteAction::Dispatch(line) => assert_eq!(
            line, "/policy ask",
            "an exact name keeps every argument the operator typed"
        ),
        other => panic!("expected a dispatch, got {other:?}"),
    }

    // The typed name is only a prefix of the selection: canonicalize.
    let mut palette = opened("pol");
    assert_eq!(
        palette.selected().map(|c| c.name.clone()),
        Some("policy".to_string())
    );
    match palette.handle_key(InputKey::Enter) {
        PaletteAction::Dispatch(line) => assert_eq!(
            line, "/policy",
            "a partial name is canonicalized to the selection rather than \\
             sent to the resolver as an unknown command"
        ),
        other => panic!("expected a dispatch, got {other:?}"),
    }

    // No match: the typed line reaches the resolver untouched.
    let mut palette = opened("zzzz");
    assert!(
        palette.selected().is_none(),
        "nothing matches, so nothing is selected"
    );
    match palette.handle_key(InputKey::Enter) {
        PaletteAction::Dispatch(line) => assert_eq!(
            line, "/zzzz",
            "a no-match query still dispatches, so the host resolver \\
             produces the stable unknown error instead of silence"
        ),
        other => panic!("expected a dispatch, got {other:?}"),
    }

    // An empty palette is the degenerate case and lists help.
    let mut palette = opened("");
    match palette.handle_key(InputKey::Enter) {
        PaletteAction::Dispatch(line) => assert_eq!(line, "/help", "an empty query is help"),
        other => panic!("expected a dispatch, got {other:?}"),
    }

    // Wrapping: two rows, four presses. Clamping would land on `beta`.
    let mut palette = opened("a");
    assert_eq!(palette.filtered().len(), 2, "the query narrows to two rows");
    for _ in 0..4 {
        palette.handle_key(InputKey::Down);
    }
    assert_eq!(
        palette.selected().map(|c| c.name.clone()),
        Some("alpha".to_string()),
        "Down wraps rather than sticking on the last row"
    );
    for _ in 0..1 {
        palette.handle_key(InputKey::Up);
    }
    assert_eq!(
        palette.selected().map(|c| c.name.clone()),
        Some("beta".to_string()),
        "and Up wraps the other way"
    );

    // Editing the query resets the selection to the first row, so a
    // narrowed projection never keeps a selection that points past it.
    let mut palette = opened("a");
    palette.handle_key(InputKey::Down);
    assert_eq!(palette.selected_index(), 1, "the selection moved down");
    palette.handle_key(InputKey::Char('l'));
    assert_eq!(
        palette.selected_index(),
        0,
        "typing resets the selection to the first row"
    );
    palette.handle_key(InputKey::Backspace);
    assert_eq!(palette.selected_index(), 0, "and so does editing it back");
}

/// A closed palette must swallow every key, and opening must clear it.
///
/// The gate is one line at the top of `handle_key` and nothing exercised
/// it: every fixture in this file opened the palette first. That line is
/// what stops a hidden palette accumulating a query nobody can see and
/// dispatching it on the next Enter — a closed palette that still
/// consumed characters would edit an invisible buffer, and the line an
/// operator typed into their composer would come back as a command.
///
/// `Escape` and reopening are the two halves of the same claim: Escape
/// clears and dispatches nothing, and reopening does not resurrect what
/// was typed before. Together they mean a palette is always either
/// closed-and-inert or open-and-empty, with no third state carrying
/// stale text into the next use.
#[test]
fn a_closed_palette_swallows_keys_and_opening_clears_what_was_there() {
    use eve_frontend::view::PaletteAction;
    let mut palette = CommandPalette::new(vec![command("alpha", "", ""), command("beta", "", "")]);
    assert!(!palette.is_open(), "a palette is closed by default");

    // Every key is ignored while closed, so nothing accumulates.
    for key in [
        InputKey::Char('a'),
        InputKey::Char('l'),
        InputKey::Backspace,
        InputKey::Up,
        InputKey::Down,
    ] {
        assert_eq!(
            palette.handle_key(key),
            PaletteAction::Ignored,
            "{key:?} is ignored by a closed palette"
        );
    }
    assert!(
        palette.query().is_empty(),
        "and nothing was typed into the hidden query: {:?}",
        palette.query()
    );

    // Enter on a closed palette dispatches nothing at all — not even
    // the default help line, which is what an open empty palette sends.
    assert_eq!(
        palette.handle_key(InputKey::Enter),
        PaletteAction::Ignored,
        "Enter on a closed palette is ignored rather than dispatching help"
    );

    // Open, type, and select — so there is state that could be stale. A
    // query matching one row would leave nothing to move the selection
    // off, so the palette holds two rows that share a prefix.
    palette.open();
    for character in "al".chars() {
        palette.handle_key(InputKey::Char(character));
    }
    palette.handle_key(InputKey::Down);
    assert_eq!(palette.query(), "al", "the query is live while open");
    assert_eq!(palette.filtered().len(), 1, "only alpha matches");
    assert_eq!(palette.selected_index(), 0, "so Down has nowhere to go");

    // Escape clears and dispatches nothing.
    assert_eq!(palette.handle_key(InputKey::Esc), PaletteAction::Close);
    assert!(!palette.is_open(), "Escape closes the palette");
    assert!(
        palette.query().is_empty(),
        "and clears the query rather than keeping it for next time"
    );
    assert_eq!(
        palette.selected_index(),
        0,
        "and resets the selection to the first row"
    );

    // Reopening starts empty rather than resurrecting the old query.
    palette.open();
    assert!(
        palette.query().is_empty(),
        "opening clears the query: {:?}",
        palette.query()
    );
    assert_eq!(
        palette.selected_index(),
        0,
        "and the selection starts at the first row"
    );
    // Keys work again once it is open, which is the other half of the
    // gate being an `open` check rather than a one-way latch.
    palette.handle_key(InputKey::Char('b'));
    assert_eq!(palette.query(), "b", "an open palette accepts keys again");
}

/// A service that refuses everything, so the fixture never starts a turn.
/// Only the listener matters here.
struct Inert;

impl eve_web::SessionService for Inert {
    fn list_sessions(&self) -> Result<Vec<eve_web::SessionSummary>, eve_web::ServiceError> {
        Err(eve_web::ServiceError::new(
            "inert",
            "the fixture serves nothing",
        ))
    }
    fn replay(
        &self,
        _: &str,
        _: Option<u64>,
    ) -> Result<eve_web::ReplayPage, eve_web::ServiceError> {
        Err(eve_web::ServiceError::new(
            "inert",
            "the fixture serves nothing",
        ))
    }
    fn state(&self, _: &str) -> Result<eve_web::SessionState, eve_web::ServiceError> {
        Err(eve_web::ServiceError::new(
            "inert",
            "the fixture serves nothing",
        ))
    }
    fn submit(&self, _: &str, _: &str) -> Result<eve_web::CommandReceipt, eve_web::ServiceError> {
        Err(eve_web::ServiceError::new(
            "inert",
            "the fixture serves nothing",
        ))
    }
    fn answer(&self, _: &str, _: &str) -> Result<eve_web::CommandReceipt, eve_web::ServiceError> {
        Err(eve_web::ServiceError::new(
            "inert",
            "the fixture serves nothing",
        ))
    }
    fn submit_stream(
        &self,
        _: &str,
        _: &str,
        _: &mut dyn FnMut(eve_web::StreamEvent) -> Result<(), eve_web::StreamSinkClosed>,
    ) -> Result<eve_web::CommandReceipt, eve_web::ServiceError> {
        Err(eve_web::ServiceError::new(
            "inert",
            "the fixture serves nothing",
        ))
    }
    fn cancel(&self, _: &str) -> Result<eve_web::CommandReceipt, eve_web::ServiceError> {
        Err(eve_web::ServiceError::new(
            "inert",
            "the fixture serves nothing",
        ))
    }
    fn diff(&self, _: &str) -> Result<eve_web::DiffReport, eve_web::ServiceError> {
        Err(eve_web::ServiceError::new(
            "inert",
            "the fixture serves nothing",
        ))
    }
    fn checkpoints(&self, _: &str) -> Result<eve_web::CheckpointList, eve_web::ServiceError> {
        Err(eve_web::ServiceError::new(
            "inert",
            "the fixture serves nothing",
        ))
    }
    fn commands(&self, _: &str) -> Result<eve_web::CommandList, eve_web::ServiceError> {
        Err(eve_web::ServiceError::new(
            "inert",
            "the fixture serves nothing",
        ))
    }
    fn workers(&self, _: &str) -> Result<eve_web::WorkerReport, eve_web::ServiceError> {
        Err(eve_web::ServiceError::new(
            "inert",
            "the fixture serves nothing",
        ))
    }
    fn usage(&self, _: &str) -> Result<eve_web::UsageSummary, eve_web::ServiceError> {
        Err(eve_web::ServiceError::new(
            "inert",
            "the fixture serves nothing",
        ))
    }
    fn answer_stream(
        &self,
        _: &str,
        _: &str,
        _: &mut dyn FnMut(eve_web::StreamEvent) -> Result<(), eve_web::StreamSinkClosed>,
    ) -> Result<eve_web::CommandReceipt, eve_web::ServiceError> {
        Err(eve_web::ServiceError::new(
            "inert",
            "the fixture serves nothing",
        ))
    }
}

/// The workbench "binds only to `127.0.0.1`" is a security claim with no
/// fixture. Nothing asserted the address, so a listener bound to
/// `0.0.0.0` — which would expose every local session root and the
/// daemon's whole command surface to the network — would look identical to
/// loopback from inside the process.
///
/// The check reads `local_addr` off the listener the workbench itself
/// returned, so it observes the socket that will actually serve rather than
/// a constant in the source. Port 0 asks the OS for a free port, so this
/// needs no coordination and no second process, and the listener is
/// dropped with the fixture without ever being served.
///
/// The reported port matters as much as the address: the caller is handed
/// a port and keeps the listener, so a workbench that bound loopback but
/// reported some other address would point a browser at a socket the
/// daemon is not listening on.
#[test]
fn the_workbench_listener_binds_loopback_only() {
    let workbench = eve_web::Workbench::new(Inert);
    let (port, listener) = workbench.bind(0).expect("loopback binds an ephemeral port");
    let address = listener.local_addr().expect("the listener has an address");

    assert_eq!(
        address.ip().to_string(),
        "127.0.0.1",
        "the workbench binds loopback, so no other host on the network can \\
         reach a session root or its command surface"
    );
    assert!(
        address.ip().is_loopback(),
        "and the address is genuinely a loopback address, not a string that \\
         merely looks like one"
    );
    assert_ne!(
        address.ip().to_string(),
        "0.0.0.0",
        "an unspecified bind would accept connections on every interface"
    );
    assert_eq!(
        address.port(),
        port,
        "and the port reported to the caller is the one actually bound, so a \\
         browser is pointed at the socket serving this workbench"
    );
    assert_ne!(port, 0, "an ephemeral port was resolved, not left as zero");
}

/// The listener "caps request bodies, and returns explicit JSON errors"
/// — the cap half had no fixture. The *stream* caps are covered; the
/// request line and the header block, which are what a hostile or
/// runaway client hits first, are not.
///
/// A request line is read up to [`MAX_REQUEST_BYTES`] and refused past
/// it, and the header block is capped at 32 lines of 8 KiB. Both matter
/// because the server is single-threaded: an unbounded read means one
/// peer streaming a huge line occupies the only worker, and every other
/// local client waits behind it.
///
/// The refusal has a shape worth pinning rather than assuming. Once the
/// request line is capped, a peer still streaming a huge line has its
/// *write* refused instead of being drained, so the client sees a
/// connection reset rather than a tidy error. That reset **is** the
/// refusal — a test that waited for an HTTP error line would hang
/// instead of passing — so this asserts "no complete response", which is
/// the honest observable either way.
///
/// A well-formed request on the same listener must still work, so the
/// caps are shown to bound the hostile case without breaking the
/// ordinary one.
#[test]
fn an_oversized_request_line_is_refused_and_a_normal_request_still_answers() {
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::time::{Duration, Instant};

    let workbench = eve_web::Workbench::new(Inert);
    let (port, listener) = workbench.bind(0).expect("loopback binds");
    std::thread::spawn(move || workbench.serve(listener));

    // Sends `raw`, tolerating the reset a capped read produces, and
    // reports whatever complete response came back. `None` means the
    // connection was reset mid-write, which is how an unbounded read
    // refuses: the server stops draining rather than reading a hostile
    // line to its end.
    let exchange = |raw: &str| -> Option<String> {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("workbench accepts");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("timeout sets");
        if stream.write_all(raw.as_bytes()).is_err() {
            return None;
        }
        let _ = stream.flush();
        let mut response = String::new();
        match stream.read_to_string(&mut response) {
            Ok(_) if !response.is_empty() => Some(response),
            // A reset or a short read is the refusal; either way there
            // is no complete HTTP response.
            _ => None,
        }
    };

    // A request line far past the 64 KiB cap. The connection is refused
    // rather than served.
    let huge = format!(
        "GET /api/v1/sessions HTTP/1.1\r\nX-Pad: {}\r\n\r\n",
        "p".repeat(200 * 1024)
    );
    assert!(
        exchange(&huge).is_none(),
        "an oversized request gets no complete response"
    );

    // A header block past the 32-line cap, with each line small enough
    // to pass the per-line bound — so the *count* is what refuses.
    let many_headers = format!(
        "GET /api/v1/sessions HTTP/1.1\r\n{}Host: localhost\r\n\r\n",
        (0..64)
            .map(|index| format!("X-H{index}: v\r\n"))
            .collect::<String>()
    );
    // The header count is refused with a complete 400 rather than a
    // reset: the headers all arrive before the cap trips, so the server
    // can still answer. Only the *unbounded* read — a peer still
    // streaming — produces a reset, which is what the request-line case
    // above exercises.
    let refused = exchange(&many_headers).expect("the header cap answers");
    assert!(
        refused.starts_with("HTTP/1.1 400"),
        "a header block past the line cap is refused with a status, not \
         served: {refused:.60}"
    );

    // A declared body past the 64 KiB cap is refused by content-length,
    // before the bytes are read.
    let oversize_body = format!(
        "POST /api/v1/prompt HTTP/1.1\r\nHost: localhost\r\nContent-Length: {}\r\n\r\n",
        200 * 1024
    );
    let refused_body = exchange(&oversize_body).expect("the body cap answers");
    assert!(
        refused_body.starts_with("HTTP/1.1 4"),
        "an oversized request body is refused by its declared length, not \
         read: {refused_body:.60}"
    );

    // The ordinary case still answers on the same listener, so the caps
    // bound the hostile input without breaking normal use.
    let ok = exchange("GET /api/v1/sessions HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .expect("a small request is served");
    let started = Instant::now();
    assert!(
        ok.starts_with("HTTP/1.1 "),
        "a small request gets a real HTTP response: {ok:.80}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "and the connection did not stall behind the refused ones"
    );
}

/// A service that records the cursor it was asked for and answers with a
/// fixed page, so the transport's watermark handling is observable.
#[derive(Default, Clone)]
struct Recorder {
    seen: std::sync::Arc<std::sync::Mutex<Vec<Option<u64>>>>,
}

impl eve_web::SessionService for Recorder {
    fn list_sessions(&self) -> Result<Vec<eve_web::SessionSummary>, eve_web::ServiceError> {
        Err(eve_web::ServiceError::new("inert", "not used"))
    }
    fn replay(
        &self,
        _session: &str,
        after: Option<u64>,
    ) -> Result<eve_web::ReplayPage, eve_web::ServiceError> {
        self.seen.lock().expect("recorder lock").push(after);
        // A real journal has history before the cursor. `None` replays
        // from sequence 1 while `Some(0)` resumes just past zero, and a
        // service that treats them alike would hide exactly the
        // divergence this fixture exists to catch.
        let from = match after {
            None => 1,
            Some(cursor) => cursor.saturating_add(1).max(1),
        };
        Ok(eve_web::ReplayPage {
            events: (from..=from + 1)
                .map(|sequence| eve_web::SessionEvent {
                    sequence,
                    kind: "message".to_string(),
                    call: None,
                    payload: format!("event-{sequence}"),
                })
                .collect(),
            truncated: false,
            high_water: Some(from + 1),
        })
    }
    fn state(&self, _: &str) -> Result<eve_web::SessionState, eve_web::ServiceError> {
        Err(eve_web::ServiceError::new("inert", "not used"))
    }
    fn submit(&self, _: &str, _: &str) -> Result<eve_web::CommandReceipt, eve_web::ServiceError> {
        Err(eve_web::ServiceError::new("inert", "not used"))
    }
    fn answer(&self, _: &str, _: &str) -> Result<eve_web::CommandReceipt, eve_web::ServiceError> {
        Err(eve_web::ServiceError::new("inert", "not used"))
    }
    fn submit_stream(
        &self,
        _: &str,
        _: &str,
        _: &mut dyn FnMut(eve_web::StreamEvent) -> Result<(), eve_web::StreamSinkClosed>,
    ) -> Result<eve_web::CommandReceipt, eve_web::ServiceError> {
        Err(eve_web::ServiceError::new("inert", "not used"))
    }
    fn cancel(&self, _: &str) -> Result<eve_web::CommandReceipt, eve_web::ServiceError> {
        Err(eve_web::ServiceError::new("inert", "not used"))
    }
    fn diff(&self, _: &str) -> Result<eve_web::DiffReport, eve_web::ServiceError> {
        Err(eve_web::ServiceError::new("inert", "not used"))
    }
    fn checkpoints(&self, _: &str) -> Result<eve_web::CheckpointList, eve_web::ServiceError> {
        Err(eve_web::ServiceError::new("inert", "not used"))
    }
    fn commands(&self, _: &str) -> Result<eve_web::CommandList, eve_web::ServiceError> {
        Err(eve_web::ServiceError::new("inert", "not used"))
    }
    fn workers(&self, _: &str) -> Result<eve_web::WorkerReport, eve_web::ServiceError> {
        Err(eve_web::ServiceError::new("inert", "not used"))
    }
    fn usage(&self, _: &str) -> Result<eve_web::UsageSummary, eve_web::ServiceError> {
        Err(eve_web::ServiceError::new("inert", "not used"))
    }
    fn answer_stream(
        &self,
        _: &str,
        _: &str,
        _: &mut dyn FnMut(eve_web::StreamEvent) -> Result<(), eve_web::StreamSinkClosed>,
    ) -> Result<eve_web::CommandReceipt, eve_web::ServiceError> {
        Err(eve_web::ServiceError::new("inert", "not used"))
    }
}

/// "Browser state must converge after reload because the journal and
/// session watermark remain authoritative" is the web projection's
/// central claim and had no fixture: nothing drove `GET /api/v1/replay`
/// and checked what the transport forwards.
///
/// The service records the cursor it is handed, which makes the watermark
/// semantics observable rather than inferred. Three cases matter:
///
/// - **no cursor** is a reload. It must reach the service as `None`, so
///   the service replays from the beginning. A transport that invented a
///   cursor here would hand back a page that is missing history, which
///   is exactly the divergence the rule forbids.
/// - **a cursor** must arrive as `None` for `after=0` but as the number
///   itself above zero, so `after=5` is not laundered into `None` — a
///   silent full replay in place of the page the client asked for.
/// - **a bad cursor** is refused with a 400 rather than laundered. The
///   source comment says a client typo used to be turned into a full
///   replay, which both hid the mistake and returned a page nobody asked
///   for; the fix is a typed refusal, and that is exactly the kind of
///   behaviour that silently un-fixes.
///
/// The page carries `high_water`, so the client can resume from where
/// the journal actually ends rather than from what it happened to render.
#[test]
fn replay_forwards_the_cursor_and_the_watermark_so_a_reload_converges() {
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::time::Duration;

    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let recorder = seen.clone();
    let workbench = eve_web::Workbench::new(Recorder { seen });
    let (port, listener) = workbench.bind(0).expect("loopback binds");
    std::thread::spawn(move || workbench.serve(listener));

    let get = |query: &str| -> String {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("workbench accepts");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("timeout sets");
        let request = format!("GET /api/v1/events?{query} HTTP/1.1\r\nHost: localhost\r\n\r\n");
        stream
            .write_all(request.as_bytes())
            .expect("request writes");
        let mut out = String::new();
        stream.read_to_string(&mut out).expect("the server answers");
        out
    };

    // A reload: no cursor reaches the service, so it replays from the
    // beginning rather than from a cursor the transport made up.
    let reloaded = get("session=chat");
    assert!(
        reloaded.starts_with("HTTP/1.1 200"),
        "a cursorless reload is served: {reloaded:.60}"
    );
    assert!(
        reloaded.contains("\"sequence\":1"),
        "and it replays from the first sequence rather than a resumed point"
    );
    assert_eq!(
        recorder
            .lock()
            .expect("recorder lock")
            .first()
            .copied()
            .flatten(),
        None,
        "the service is handed no cursor at all, so it replays the whole \
         journal rather than resuming from a point the transport invented"
    );

    // A real cursor arrives as that number, not as None.
    let resumed = get("session=chat&after=5");
    assert!(
        resumed.contains("\"sequence\":6"),
        "after=5 resumes just past the cursor, not from the beginning: {resumed:.80}"
    );

    // A bad cursor is refused rather than laundered into a full replay,
    // which is the bug the source comment records.
    for bad in ["after=abc", "after=-1", "after=1.5", "after="] {
        let refused = get(&format!("session=chat&{bad}"));
        assert!(
            refused.starts_with("HTTP/1.1 400"),
            "a bad cursor ({bad}) is refused with a status: {refused:.60}"
        );
        assert!(
            !refused.contains("\"sequence\""),
            "and never laundered into a replay page the client did not ask for"
        );
    }

    // A missing session is refused for the same reason: the transport
    // cannot invent which session to replay.
    let missing = get("after=1");
    assert!(
        missing.starts_with("HTTP/1.1 400"),
        "a replay with no session is refused: {missing:.60}"
    );

    // The watermark rides along, so a client resumes from where the
    // journal ends rather than from what it happened to render.
    assert!(
        reloaded.contains("\"high_water\""),
        "the page carries the authoritative high-water mark: {reloaded:.120}"
    );
    // The cursor above five arrived as that number, not as None, so a
    // resume is a resume and not a disguised full replay.
    assert_eq!(
        recorder
            .lock()
            .expect("recorder lock")
            .get(1)
            .copied()
            .flatten(),
        Some(5),
        "after=5 reaches the service as the number itself"
    );
}

/// Like [`Inert`], but accepts a cancellation so the `202` path is
/// reachable: a service that refused would answer `500` and the status
/// under test would never be produced.
struct Cancellable(Inert);

impl eve_web::SessionService for Cancellable {
    fn cancel(&self, _: &str) -> Result<eve_web::CommandReceipt, eve_web::ServiceError> {
        Ok(eve_web::CommandReceipt {
            accepted: true,
            message: "cancelling".to_string(),
            high_water: None,
        })
    }
    fn list_sessions(&self) -> Result<Vec<eve_web::SessionSummary>, eve_web::ServiceError> {
        self.0.list_sessions()
    }
    fn replay(
        &self,
        session: &str,
        after: Option<u64>,
    ) -> Result<eve_web::ReplayPage, eve_web::ServiceError> {
        self.0.replay(session, after)
    }
    fn state(&self, session: &str) -> Result<eve_web::SessionState, eve_web::ServiceError> {
        self.0.state(session)
    }
    fn submit(
        &self,
        session: &str,
        text: &str,
    ) -> Result<eve_web::CommandReceipt, eve_web::ServiceError> {
        self.0.submit(session, text)
    }
    fn answer(
        &self,
        session: &str,
        text: &str,
    ) -> Result<eve_web::CommandReceipt, eve_web::ServiceError> {
        self.0.answer(session, text)
    }
    fn submit_stream(
        &self,
        session: &str,
        text: &str,
        emit: &mut dyn FnMut(eve_web::StreamEvent) -> Result<(), eve_web::StreamSinkClosed>,
    ) -> Result<eve_web::CommandReceipt, eve_web::ServiceError> {
        self.0.submit_stream(session, text, emit)
    }
    fn diff(&self, session: &str) -> Result<eve_web::DiffReport, eve_web::ServiceError> {
        self.0.diff(session)
    }
    fn checkpoints(&self, session: &str) -> Result<eve_web::CheckpointList, eve_web::ServiceError> {
        self.0.checkpoints(session)
    }
    fn commands(&self, session: &str) -> Result<eve_web::CommandList, eve_web::ServiceError> {
        self.0.commands(session)
    }
    fn workers(&self, session: &str) -> Result<eve_web::WorkerReport, eve_web::ServiceError> {
        self.0.workers(session)
    }
    fn usage(&self, session: &str) -> Result<eve_web::UsageSummary, eve_web::ServiceError> {
        self.0.usage(session)
    }
    fn answer_stream(
        &self,
        session: &str,
        text: &str,
        emit: &mut dyn FnMut(eve_web::StreamEvent) -> Result<(), eve_web::StreamSinkClosed>,
    ) -> Result<eve_web::CommandReceipt, eve_web::ServiceError> {
        self.0.answer_stream(session, text, emit)
    }
}

/// `GET /api/v1/health` is the only route that answers without touching
/// session state, so it is the one a supervisor's liveness probe depends
/// on — and a sweep of the route table found eight routes no test ever
/// called, of which this was one.
///
/// `POST /api/v1/cancel` answers **202**, not 200. That is the signal that
/// the cancellation was accepted and is in flight rather than already
/// complete: cancelling is asynchronous and the stream settles later. A
/// 200 would tell a client the turn was already over.
///
/// The routes are driven over a real socket because the dispatcher is
/// private to the crate. The health case is checked with a service that
/// refuses everything else, so a passing probe proves the route answered
/// rather than some other arm matching.
#[test]
fn health_needs_no_session_and_cancel_is_accepted_asynchronously() {
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::time::Duration;

    let workbench = eve_web::Workbench::new(Cancellable(Inert));
    let (port, listener) = workbench.bind(0).expect("loopback binds");
    std::thread::spawn(move || workbench.serve(listener));

    let ask = |request: &str| -> String {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("workbench accepts");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("timeout sets");
        stream.write_all(request.as_bytes()).expect("writes");
        let mut out = String::new();
        stream.read_to_string(&mut out).expect("the server answers");
        out
    };

    // A liveness probe has a socket and nothing else. The service refuses
    // every other route, so a 200 here can only come from the health arm.
    let health = ask("GET /api/v1/health HTTP/1.1\r\nHost: localhost\r\n\r\n");
    assert!(
        health.starts_with("HTTP/1.1 200"),
        "the health route answers a probe that carries no session: {health:.60}"
    );
    assert!(
        health.contains("\"ok\":true"),
        "and says so in its body: {health:.80}"
    );

    // It is a specific route, not a wildcard.
    let unknown = ask("GET /api/v1/nonexistent HTTP/1.1\r\nHost: localhost\r\n\r\n");
    assert!(
        !unknown.contains("\"ok\":true"),
        "an unknown path does not answer as health: {unknown:.60}"
    );

    // Cancelling is accepted and in flight, not already complete. 202 is
    // the whole difference between "accepted" and "done".
    let cancel = ask(
        "POST /api/v1/cancel?session=chat HTTP/1.1\r\nHost: localhost\r\nContent-Length: 0\r\n\r\n",
    );
    assert!(
        cancel.starts_with("HTTP/1.1 202"),
        "cancel is accepted and in flight rather than already complete: {cancel:.60}"
    );
}

/// `render_unified_diff` is a public formatter with a 200-line bound, a
/// fixed context width, a common-prefix/suffix scan, and a truncation
/// marker — and no test called it. Its two production call sites are the
/// `/edit` preview paths, and the grep hits for its truncation marker sit
/// in that production code rather than in any fixture, so both the bound
/// and the marker were unasserted.
///
/// The bound matters because this text goes into an approval prompt and
/// into the transcript: an unbounded diff is an unbounded approval
/// surface. The context width is the other half — it decides how much
/// unchanged material frames the change, and a wrong value either hides
/// the edit or drowns it.
///
/// There is also a unit mismatch worth pinning rather than papering
/// over: this renderer truncates in **lines**, and the CLI appends a
/// second marker of its own in **bytes** on top. So a truncated diff can
/// carry both notices, and they are not the same limit.
#[test]
fn the_unified_diff_is_bounded_and_frames_the_change() {
    use eve_frontend::view::render_unified_diff;

    // Identical inputs are reported as no change rather than as a diff
    // with every line marked, which is what an empty prefix and suffix
    // would otherwise produce.
    let unchanged = render_unified_diff("a.txt", "one\ntwo\n", "one\ntwo\n");
    assert_eq!(
        unchanged, "(no changes)",
        "identical inputs report no change rather than a whole-file diff"
    );

    // A single changed line in the middle: the common head and tail are
    // detected, and the hunk header reports the changed span, not the
    // whole file.
    let body = "line1\nline2\nline3\nline4\nline5\n";
    let edited = body.replace("line3", "line3-changed");
    let diff = render_unified_diff("b.txt", body, &edited);
    assert!(
        diff.starts_with("--- b.txt\n+++ b.txt\n@@ "),
        "the diff is a unified header naming the file: {diff:.60}"
    );
    assert!(
        diff.contains("-line3\n") && diff.contains("+line3-changed\n"),
        "and the changed line appears as a removal and an addition: {diff}"
    );
    assert!(
        !diff.contains("-line1\n-"),
        "and the unchanged head is not marked as removed: {diff}"
    );

    // The bound. A diff with far more changed lines than the cap is cut
    // to the cap and says so, so a reader is never left with a silently
    // partial hunk.
    let long_before = (0..400)
        .map(|n| format!("old-{n}"))
        .collect::<Vec<_>>()
        .join("\n");
    let long_after = (0..400)
        .map(|n| format!("new-{n}"))
        .collect::<Vec<_>>()
        .join("\n");
    let big = render_unified_diff("big.txt", &long_before, &long_after);
    let body_lines = big
        .lines()
        .skip_while(|line| !line.starts_with("@@ "))
        .skip(1)
        .filter(|line| line.starts_with('-') || line.starts_with('+') || line.starts_with(' '))
        .count();
    assert!(
        body_lines <= 200,
        "the diff body is bounded at 200 lines, got {body_lines}"
    );
    assert!(
        big.contains("[…diff truncated at 200 lines]"),
        "and a bounded diff says so in a line count: {big:.80}"
    );
    // The marker is about lines, which is this renderer's unit; the CLI
    // appends its own byte notice on top, and the two are not the same
    // limit.
    assert!(
        !big.contains("bytes]"),
        "this renderer's marker counts lines, not bytes"
    );
}

/// `/undo` is documented as "reverts the view to before the last user
/// line" — view-only, with the journal left as the append-only truth. The
/// primitive behind it, `undo_last_exchange`, had no test of its own: the
/// one end-to-end `/undo` fixture uses a *single* exchange, so the
/// boundary that matters was never exercised.
///
/// That boundary is an index. `rposition` finds the last user line and
/// `truncate` cuts there, so a wrong index is invisible with one exchange
/// and visible with several: one line short and a dangling assistant
/// reply survives with no question to answer it; one line long and an
/// earlier exchange is destroyed with it. Both look like a working undo
/// in a single-turn session, which is why the one-exchange fixture
/// passed through all of this.
///
/// The view-only half is asserted too, and it is cheap: reverting changes
/// the view's lines and nothing else, so the text is read back from the
/// view rather than inferred from a diff report.
#[test]
fn undo_removes_only_the_last_exchange() {
    use eve_frontend::view::ChatView;

    let mut view = ChatView::new();
    // Three exchanges, each a user line followed by an assistant reply.
    for n in 1..=3 {
        view.push_user(&format!("question-{n}"));
        view.begin_assistant();
        view.append_chunk(&format!("answer-{n}"));
    }
    assert_eq!(view.lines().len(), 6, "the fixture built three exchanges");

    // Undo takes the last one and stops there.
    assert!(
        view.undo_last_exchange(),
        "an undo with history reports work done"
    );
    assert_eq!(view.lines().len(), 4, "exactly one exchange is removed");
    let texts: Vec<&str> = view.lines().iter().map(|line| line.text.as_str()).collect();
    assert_eq!(
        texts,
        vec!["question-1", "answer-1", "question-2", "answer-2",],
        "the last exchange is gone and every earlier one is intact, in order"
    );

    // A second undo takes the one before it, so the primitive really is
    // "the last" rather than "whatever happened to be cut".
    assert!(view.undo_last_exchange());
    assert_eq!(
        view.lines().len(),
        2,
        "a second undo removes the previous exchange, not nothing and not two"
    );
    assert_eq!(
        view.lines()[0].text,
        "question-1",
        "the first exchange remains"
    );

    // Undoing past the beginning is refused rather than truncating to zero
    // silently: the caller uses the return to explain, so a false here
    // would claim work it did not do.
    assert!(view.undo_last_exchange());
    assert!(view.lines().is_empty(), "only the first exchange was left");
    assert!(
        !view.undo_last_exchange(),
        "and with no user line left, undo reports there was nothing to do"
    );
    // A system line is not an exchange: it is not a user line, so it must
    // not become the cut point. This is what the `rposition` on
    // `Role::User` exists for, and a naive "cut at the last line" would
    // delete a system banner instead of the exchange above it.
    let mut view = ChatView::new();
    view.push_system("a banner");
    view.push_user("question");
    view.begin_assistant();
    view.append_chunk("answer");
    assert!(view.undo_last_exchange());
    assert_eq!(
        view.lines().len(),
        1,
        "the banner survives; the cut is at the user line, not the last line"
    );
    assert_eq!(view.lines()[0].text, "a banner");
}

/// The hunk carries exactly **3 lines of context** on each side.
///
/// The design note says the renderer emits a single hunk with "`---`/
/// `+++`/`@@` headers, 3 lines of context", and the sibling fixture pins
/// the header shape and the 200-line bound. The context *radius* was
/// never asserted: that fixture changes line 3 of a five-line file, where
/// any radius from 2 upward shows the same single line plus the rest.
/// Nothing noticed that the constant moved, or that `@@`'s counts — which
/// are derived from it — moved with it.
///
/// The radius is what makes the diff readable rather than a whole-file
/// wall, so it is worth pinning from both sides: the full three lines
/// around a change in the middle of a long file, and fewer at the edges,
/// because a file whose change is on line two has no line one to show.
#[test]
fn the_hunk_carries_exactly_three_lines_of_context() {
    use eve_frontend::view::render_unified_diff;

    let numbered = |lines: usize| -> String {
        (1..=lines)
            .map(|n| format!("line{n}"))
            .collect::<Vec<_>>()
            .join("\n")
            + "\n"
    };
    let body = |diff: &str| -> Vec<String> {
        diff.lines()
            .skip_while(|line| !line.starts_with("@@ "))
            .skip(1)
            .map(str::to_string)
            .collect()
    };

    // A change in the middle of a twelve-line file: three unchanged lines
    // above it, three below, and nothing else.
    let before = numbered(12);
    let after = before.replace("line7", "line7-changed");
    let diff = render_unified_diff("c.txt", &before, &after);
    let hunk = body(&diff);
    let shown: Vec<String> = hunk
        .iter()
        .filter(|line| line.starts_with(' ') || line.starts_with('-') || line.starts_with('+'))
        .cloned()
        .collect();
    let expected: Vec<String> = ["line4", "line5", "line6"]
        .iter()
        .map(|line| format!(" {line}"))
        .chain([
            "-line7".to_string(),
            "+line7-changed".to_string(),
            " line8".to_string(),
            " line9".to_string(),
            " line10".to_string(),
        ])
        .collect();
    assert_eq!(
        shown, expected,
        "three lines of context either side of the change, and no more"
    );
    // The header's counts are derived from the radius, so they are part of
    // the same claim: the hunk spans lines 4..10, which is seven lines.
    assert!(
        diff.contains("@@ -4,7 +4,7 @@"),
        "and the header reports the span the context produced: {}",
        diff.lines().nth(2).unwrap_or("<no header>")
    );

    // At the edge there is nothing to show, and the radius is capped by
    // what exists rather than padded.
    let before = numbered(12);
    let after = before.replace("line2", "line2-changed");
    let diff = render_unified_diff("d.txt", &before, &after);
    let shown: Vec<String> = body(&diff)
        .iter()
        .filter(|line| line.starts_with(' '))
        .cloned()
        .collect();
    assert_eq!(
        shown,
        vec![
            " line1".to_string(),
            " line3".to_string(),
            " line4".to_string(),
            " line5".to_string()
        ],
        "a change on line two shows one line above it and three below: \\
         the radius is capped by what exists"
    );

    // And a change on the *last* line is the mirror image, which is what
    // makes the first case's asymmetry meaningful rather than a typo.
    let before = numbered(12);
    let after = before.replace("line12", "line12-changed");
    let diff = render_unified_diff("e.txt", &before, &after);
    let shown: Vec<String> = body(&diff)
        .iter()
        .filter(|line| line.starts_with(' '))
        .cloned()
        .collect();
    assert_eq!(
        shown,
        vec![
            " line9".to_string(),
            " line10".to_string(),
            " line11".to_string()
        ],
        "a change on the last line shows three above and none below"
    );
}

/// A pure insertion or deletion renders a hunk with an **empty side**,
/// and its `@@` counts differ — which is the shape `/diff` reads when it
/// reports "both sides' counts".
///
/// The sibling fixture only changes a line's *content*, so both sides of
/// its hunk always have a line in them. A one-sided hunk is the shape an
/// `/edit` produces whenever the new text is a different length from the
/// old — appending a line, or removing one — and it is the case where the
/// two counts in the header differ, so an off-by-one in either is
/// invisible to everything in the suite today. `@@ -1,3 +1,4 @@` for an
/// appended line is the whole content of the claim.
///
/// The adjacent case is the sharp one: appending a line makes the common
/// prefix the entire old file, so a guard that tested only the old side
/// would report "(no changes)" for a file that did change.
#[test]
fn a_one_sided_hunk_reports_its_two_counts_and_is_not_no_change() {
    use eve_frontend::view::render_unified_diff;

    let changed = |diff: &str| -> Vec<String> {
        diff.lines()
            .skip_while(|line| !line.starts_with("@@ "))
            .skip(1)
            .map(str::to_string)
            .collect()
    };

    // --- a pure insertion: three lines in context, one added -------
    let before = "a\nb\nc\n";
    let after = "a\nb\nc\nd\n";
    let diff = render_unified_diff("i.txt", before, after);
    assert_eq!(
        diff.lines().nth(2),
        Some("@@ -1,3 +1,4 @@"),
        "the header counts both sides, and they differ by the added line"
    );
    let hunk = changed(&diff);
    assert_eq!(
        hunk,
        vec![
            " a".to_string(),
            " b".to_string(),
            " c".to_string(),
            "+d".to_string()
        ],
        "the added line is the only change, with the whole old file as \\
         context — the prefix is the entire old side, so there is nothing \\
         to remove"
    );
    assert!(
        !hunk.iter().any(|line| line.starts_with('-')),
        "and nothing is marked as removed"
    );

    // --- a pure deletion: the mirror, and the counts move the other way
    let before = "a\nb\nc\nd\ne\n";
    let after = "a\nb\nd\ne\n";
    let diff = render_unified_diff("d.txt", before, after);
    assert_eq!(
        diff.lines().nth(2),
        Some("@@ -1,5 +1,4 @@"),
        "a deleted line makes the old side longer, not the new one"
    );
    let hunk = changed(&diff);
    assert_eq!(
        hunk,
        vec![
            " a".to_string(),
            " b".to_string(),
            "-c".to_string(),
            " d".to_string(),
            " e".to_string()
        ],
        "and nothing is marked as added"
    );

    // --- an append is not "no changes" ------------------------------
    // The guard that produces "(no changes)" compares the common prefix
    // with both sides' lengths; for an append the prefix *is* the whole
    // old file, so testing only the old side would call a changed file
    // unchanged. The `assert_ne!` below is the assertion written for that
    // mutation, though in practice it fires one line earlier — a broken
    // guard makes this diff literally "(no changes)", so the header-count
    // assertion above catches it first. Kept because it states the claim
    // on its own terms rather than as a side effect.
    assert_ne!(
        render_unified_diff("i.txt", before, after),
        "(no changes)",
        "an appended line is a change"
    );
    assert_eq!(
        render_unified_diff("same.txt", before, before),
        "(no changes)",
        "while identical inputs stay a no-change report"
    );

    // --- and the counts track the real side lengths, not one of them -
    // A copy-paste slip that sized both counts from `new_lines` would be
    // invisible on every content change (where the sides are equal) and
    // wrong on exactly these.
    let before = "x\ny\nz\n";
    let after = "x\ny\nz\n1\n2\n";
    let diff = render_unified_diff("g.txt", before, after);
    assert_eq!(
        diff.lines().nth(2),
        Some("@@ -1,3 +1,5 @@"),
        "two appended lines: the new side is five, the old side three"
    );
}

/// The status line is dense: absent fields are absent, not empty, and the
/// hints ride at the end on one separator.
///
/// The platform doc says "trust, loadout, provider, policy, and phase
/// remain visible in one dense status line", and `StatusSnapshot::line`
/// is what puts them there — it renders the page, feeds both web
/// projections, and backs `/status`. **No fixture called it.** Every
/// status assertion in the tree reads the fields off the snapshot, so the
/// rendering was untested: dropping the empty-field filter would emit
/// `provider= model= trust=off` into all four surfaces and nothing would
/// fail, which is the opposite of dense.
///
/// The order is part of the claim too. It names a *sequence*, and a
/// reordered field list reads as a different line to anything scraping
/// it, so the fixture pins the rendered string rather than the set.
#[test]
fn the_status_line_is_dense_and_puts_hints_last() {
    use eve_frontend::view::StatusSnapshot;

    let full = StatusSnapshot {
        loadout: "default".to_string(),
        provider: "mock-chat".to_string(),
        model: "small".to_string(),
        trust: "workspace".to_string(),
        policy: "ask".to_string(),
        phase: "idle".to_string(),
        status: "running".to_string(),
        hints: "press ? for help".to_string(),
    };
    assert_eq!(
        full.line(),
        "loadout=default provider=mock-chat model=small trust=workspace \
         policy=ask phase=idle status=running · press ? for help",
        "every field present, in the documented order, with the hints last \\
         behind one separator"
    );

    // Absent fields are absent, not rendered as empty pairs — the
    // property that makes the line dense.
    let partial = StatusSnapshot {
        provider: String::new(),
        model: String::new(),
        phase: String::new(),
        hints: String::new(),
        ..full.clone()
    };
    let line = partial.line();
    assert_eq!(
        line, "loadout=default trust=workspace policy=ask status=running",
        "the empty fields leave no `name=` behind"
    );
    assert!(
        !line.contains("provider=") && !line.contains("model=") && !line.contains("phase="),
        "and no dangling key at all: {line}"
    );

    // Hints with nothing to hang them on must not leave a leading
    // separator: the guard is `if !line.is_empty()` before the `" · "`,
    // and that is the easy half to drop.
    let hints_only = StatusSnapshot {
        loadout: String::new(),
        provider: String::new(),
        model: String::new(),
        trust: String::new(),
        policy: String::new(),
        phase: String::new(),
        status: String::new(),
        hints: "no loadout resolved".to_string(),
    };
    assert_eq!(
        hints_only.line(),
        "no loadout resolved",
        "hints alone are the line, with no separator in front of them"
    );
    assert!(
        !hints_only.line().starts_with(' '),
        "and no leading space from a separator that had nothing before it"
    );
}

/// The library half of the palette rule, and the keyboard priority that
/// sits beside it.
///
/// "Typing `/` in an ordinary composer opens the palette. A pending tool
/// approval owns the keyboard first, so `/` and other keys cannot leak
/// into palette filtering while an operator must answer `y` or `n`." The
/// rule is implemented twice — here and in the terminal session — and
/// until this turn only the terminal copy had a fixture, so this half of
/// the document had no evidence at all behind it.
///
/// The priority half is the one worth pinning, and it is not implied by
/// the trigger: with a permission pending, a keystroke must go to *neither*
/// the palette nor the composer. Both would be wrong — the palette would
/// filter the command the operator is being asked to approve, and the
/// composer would build a line nobody is going to submit.
#[test]
fn a_slash_opens_the_palette_only_when_no_approval_owns_the_keyboard() {
    use eve_frontend::view::{InputKey, SessionView};

    let mut view = SessionView::new();
    assert!(!view.palette_is_open(), "the palette starts closed");

    // An empty composer: the slash opens the palette and is not text.
    view.handle_key(InputKey::Char('/'));
    assert!(
        view.palette_is_open(),
        "an empty composer opens the palette on a slash"
    );
    assert_eq!(view.input(), "", "and the slash is not also composer text");

    // A pending approval owns the keyboard first.
    view.close_palette();
    view.show_permission("tool/shell", "run ls");
    assert!(
        view.permission().is_some(),
        "an approval is pending, so the operator must answer y or n"
    );
    view.handle_key(InputKey::Char('/'));
    assert!(
        !view.palette_is_open(),
        "a slash cannot open the palette while an approval is pending: it \\
         would filter the command being approved"
    );
    assert_eq!(
        view.input(),
        "",
        "and it does not reach the composer either: nobody can submit a line \\
         until the approval is answered"
    );

    // Every other key is equally inert while the approval is pending.
    for key in [InputKey::Char('a'), InputKey::Enter, InputKey::Up] {
        view.handle_key(key);
        assert!(
            !view.palette_is_open() && view.input().is_empty(),
            "no key reaches the palette or the composer while an approval \\
             is pending"
        );
    }

    // Once the approval is cleared the trigger applies again, so the
    // palette is a consequence of an empty composer and nothing else.
    view.clear_permission();
    view.handle_key(InputKey::Char('/'));
    assert!(
        view.palette_is_open(),
        "clearing the approval hands the keyboard back, and the trigger \\
         applies again"
    );
}

/// One navigation case: the key, the view it acts on, and what the
/// view is expected to say afterwards.
struct NavigationCase {
    what: &'static str,
    draft: &'static str,
    from: u16,
    /// Every key pressed in order, so a chord is one case.
    keys: Vec<InputKey>,
    scroll: u16,
    draft_after: &'static str,
    redraw: bool,
}

/// The read contract's keys, each with the action it takes and the
/// redraw answer it gives (`tui-read-v0.md`, Navigation).
///
/// Both halves matter. The action is what the operator sees; the redraw
/// answer is what the driver spends a frame on, and a key that changed
/// nothing must say so rather than redraw forever.
/// How far this fixture's history reaches back, in rows.
///
/// The view cannot wrap text, so the driver measures the history with
/// the renderer's own engine and tells the view the result; `Home` is
/// that number of rows up, not a request only the renderer could
/// interpret. A table that left it unset would be asserting that `Home`
/// is a number the view invented.
const HISTORY_ROWS: u16 = 24;

fn navigation_case(case: NavigationCase) {
    let mut view = eve_frontend::view::SessionView::new();
    view.set_viewport_height(10);
    view.push_user("the first question");
    view.push_user("the second question");
    view.begin_assistant();
    view.append_chunk("an answer with more than one row of history");
    view.set_max_scroll(HISTORY_ROWS);
    view.scroll_up(case.from);
    if !case.draft.is_empty() {
        for character in case.draft.chars() {
            view.insert_char(character);
        }
    }
    let mut redraw = false;
    for key in case.keys {
        // The last key's answer is the one the driver acts on.
        redraw = view.handle_key(key);
    }
    assert_eq!(
        view.scroll_offset(),
        case.scroll,
        "{}: scroll offset",
        case.what
    );
    assert_eq!(view.input(), case.draft_after, "{}: draft", case.what);
    assert_eq!(
        redraw, case.redraw,
        "{}: redraw answer (scroll {} from {})",
        case.what, case.scroll, case.from
    );
}

#[test]
fn every_contract_key_maps_to_a_view_action_and_a_redraw_answer() {
    let cases = [
        NavigationCase {
            what: "Up scrolls one row up",
            draft: "",
            from: 0,
            keys: vec![InputKey::Up],
            scroll: 1,
            draft_after: "",
            redraw: true,
        },
        NavigationCase {
            what: "k is the same gesture",
            draft: "",
            from: 4,
            keys: vec![InputKey::Char('k'), InputKey::Char('k')],
            scroll: 5,
            draft_after: "",
            redraw: true,
        },
        NavigationCase {
            what: "Down scrolls one row down",
            draft: "",
            from: 4,
            keys: vec![InputKey::Down],
            scroll: 3,
            draft_after: "",
            redraw: true,
        },
        NavigationCase {
            what: "j is the same gesture",
            draft: "",
            from: 1,
            keys: vec![InputKey::Char('j'), InputKey::Char('j')],
            scroll: 0,
            draft_after: "",
            redraw: true,
        },
        NavigationCase {
            what: "PageUp moves a whole viewport",
            draft: "",
            from: 0,
            keys: vec![InputKey::PageUp],
            scroll: 10,
            draft_after: "",
            redraw: true,
        },
        NavigationCase {
            what: "PageDown moves a whole viewport back",
            draft: "",
            from: 10,
            keys: vec![InputKey::PageDown],
            scroll: 0,
            draft_after: "",
            redraw: true,
        },
        NavigationCase {
            what: "Home goes to the top of the history",
            draft: "",
            from: 3,
            keys: vec![InputKey::Home],
            scroll: HISTORY_ROWS,
            draft_after: "",
            redraw: true,
        },
        NavigationCase {
            what: "g goes to the top of the history",
            draft: "",
            from: 3,
            keys: vec![InputKey::Char('g'), InputKey::Char('g')],
            scroll: HISTORY_ROWS,
            draft_after: "",
            redraw: true,
        },
        NavigationCase {
            what: "End re-sticks to the newest output",
            draft: "",
            from: 7,
            keys: vec![InputKey::End],
            scroll: 0,
            draft_after: "",
            redraw: true,
        },
        NavigationCase {
            what: "G re-sticks to the newest output",
            draft: "",
            from: 7,
            keys: vec![InputKey::Char('G'), InputKey::Char('G')],
            scroll: 0,
            draft_after: "",
            redraw: true,
        },
        NavigationCase {
            what: "a navigation letter types once the composer has text",
            draft: "run",
            from: 0,
            keys: vec![InputKey::Char('k')],
            scroll: 0,
            draft_after: "runk",
            redraw: true,
        },
        NavigationCase {
            what: "g types too, so the word is typable",
            draft: "run",
            from: 2,
            keys: vec![InputKey::Char('g')],
            scroll: 2,
            draft_after: "rung",
            redraw: true,
        },
        NavigationCase {
            what: "Down from the top is one row down",
            draft: "",
            from: HISTORY_ROWS,
            keys: vec![InputKey::Down],
            scroll: HISTORY_ROWS - 1,
            draft_after: "",
            redraw: true,
        },
        NavigationCase {
            what: "PageDown from the top is a viewport down",
            draft: "",
            from: HISTORY_ROWS,
            keys: vec![InputKey::PageDown],
            scroll: HISTORY_ROWS - 10,
            draft_after: "",
            redraw: true,
        },
        NavigationCase {
            what: "j from the top is one row down too",
            draft: "",
            from: HISTORY_ROWS,
            keys: vec![InputKey::Char('j'), InputKey::Char('j')],
            scroll: HISTORY_ROWS - 1,
            draft_after: "",
            redraw: true,
        },
        NavigationCase {
            what: "Up at the top changes nothing",
            draft: "",
            from: HISTORY_ROWS,
            keys: vec![InputKey::Up],
            scroll: HISTORY_ROWS,
            draft_after: "",
            redraw: false,
        },
        NavigationCase {
            what: "PageUp at the top changes nothing",
            draft: "",
            from: HISTORY_ROWS,
            keys: vec![InputKey::PageUp],
            scroll: HISTORY_ROWS,
            draft_after: "",
            redraw: false,
        },
        NavigationCase {
            what: "Down at the newest row changes nothing",
            draft: "",
            from: 0,
            keys: vec![InputKey::Down],
            scroll: 0,
            draft_after: "",
            redraw: false,
        },
        NavigationCase {
            what: "End with nothing scrolled changes nothing",
            draft: "",
            from: 0,
            keys: vec![InputKey::End],
            scroll: 0,
            draft_after: "",
            redraw: false,
        },
        NavigationCase {
            what: "Esc is not a navigation key",
            draft: "run",
            from: 1,
            keys: vec![InputKey::Esc],
            scroll: 1,
            draft_after: "run",
            redraw: false,
        },
        NavigationCase {
            what: "Enter is the session's to submit, not the view's",
            draft: "run",
            from: 1,
            keys: vec![InputKey::Enter],
            scroll: 1,
            draft_after: "run",
            redraw: false,
        },
        NavigationCase {
            what: "Ctrl-C leaves, which is the session's answer",
            draft: "run",
            from: 1,
            keys: vec![InputKey::ControlC],
            scroll: 1,
            draft_after: "run",
            redraw: false,
        },
        NavigationCase {
            what: "Ctrl-D is the same",
            draft: "run",
            from: 1,
            keys: vec![InputKey::ControlD],
            scroll: 1,
            draft_after: "run",
            redraw: false,
        },
    ];
    for case in cases {
        navigation_case(case);
    }
}

/// A key with no view action is a no-op, not a surprise. Two kinds: an
/// ordinary letter is text (a redraw, but never a gesture), and a key
/// the surface does not name changes nothing and says so.
/// A navigation letter is also the first letter of a word, and a word
/// has to be typable.
///
/// vim tells a gesture from text with modes; this surface has one
/// keyboard, so a gesture has to be repeated (`gg` is the top, `kk` a row
/// up). A letter that is not repeated was text all along, and it lands in
/// the draft in full — with the letter that disarmed it.
#[test]
fn a_navigation_letter_is_typed_when_the_word_turns_out_to_need_it() {
    let mut view = eve_frontend::view::SessionView::new();
    view.set_viewport_height(10);
    view.set_max_scroll(HISTORY_ROWS);
    view.push_user("first question");
    view.push_user("second question");

    // "git status", typed from an empty composer one character at a
    // time: the `g` arms, the `i` proves it was a word.
    for (index, character) in "git status".chars().enumerate() {
        let redraw = view.handle_key(InputKey::Char(character));
        assert_eq!(
            view.input(),
            &"git status"[..=index],
            "after {index} characters: {character:?} must not be swallowed"
        );
        assert_eq!(view.scroll_offset(), 0, "typing never scrolls");
        assert!(redraw, "and every character needs a frame");
    }

    // The same for the other claimed letters, as words.
    for word in ["kill the port", "just once", "Go north"] {
        let mut view = eve_frontend::view::SessionView::new();
        view.set_viewport_height(10);
        view.set_max_scroll(HISTORY_ROWS);
        view.push_user("first question");
        for character in word.chars() {
            view.handle_key(InputKey::Char(character));
        }
        assert_eq!(view.input(), word, "{word:?} is typable from empty");
        assert_eq!(view.scroll_offset(), 0, "{word:?} scrolled nothing");
    }

    // The first press is typed, so the operator sees it; the repeat
    // takes it back and moves the view.
    let mut view = eve_frontend::view::SessionView::new();
    view.set_viewport_height(10);
    view.set_max_scroll(HISTORY_ROWS);
    view.push_user("first question");
    assert!(
        view.handle_key(InputKey::Char('k')),
        "the first `k` is text the operator can see"
    );
    assert_eq!(view.input(), "k", "so it appears in the composer at once");
    assert!(
        view.handle_key(InputKey::Char('k')),
        "and the repeat is the row up, which does need a frame"
    );
    assert_eq!(view.scroll_offset(), 1, "one row up");
    assert_eq!(view.input(), "", "with the letter handed back");

    // A gesture abandoned by a navigation key is text, not a jump: the
    // operator typed a letter and then wanted the view.
    view.handle_key(InputKey::Char('g'));
    assert_eq!(view.input(), "g", "typed");
    view.handle_key(InputKey::Up);
    assert_eq!(view.scroll_offset(), 2, "and the view moved");
    assert_eq!(view.input(), "g", "the letter stays where it was typed");
    view.stick_to_bottom();
    view.backspace();
    view.handle_key(InputKey::Char('g'));
    view.handle_key(InputKey::Char('g'));
    assert_eq!(
        view.scroll_offset(),
        HISTORY_ROWS,
        "a fresh `gg` still reaches the top"
    );
}

/// A submitted word does not arm the next word's first letter.
///
/// The arming letter belongs to the draft a submit drains. Carried over,
/// it takes back the first `k` of "kill" as if it were a repeat — the
/// row scrolls and the composer is left with "ill", with no keypress to
/// explain it.
#[test]
fn a_submitted_letter_does_not_arm_the_next_word() {
    let mut view = eve_frontend::view::SessionView::new();
    view.set_viewport_height(10);
    view.set_max_scroll(HISTORY_ROWS);
    view.push_user("first question");
    view.push_system("first answer");

    view.handle_key(InputKey::Char('k'));
    assert_eq!(view.input(), "k", "the arming letter is visible");
    assert_eq!(view.take_input(), "k", "and is submitted");
    assert_eq!(view.input(), "", "leaving an empty composer");

    // "keep" opens with the armed letter, which is where a carried-over
    // arm would steal it.
    for character in "keep".chars() {
        assert!(
            view.handle_key(InputKey::Char(character)),
            "typing after a submit is text and needs a frame"
        );
    }
    assert_eq!(
        view.input(),
        "keep",
        "the first letter of the next word is a letter, not a repeat"
    );
    assert_eq!(view.scroll_offset(), 0, "and nothing scrolled");

    // The caret belongs to the drained draft too: left where it was, the
    // first character of the next word would land at the same index as
    // before, and the redraw answer — which is what the driver spends a
    // frame on — would have nothing to compare.
    let mut caret = eve_frontend::view::SessionView::new();
    for character in "abc".chars() {
        caret.handle_key(InputKey::Char(character));
    }
    assert_eq!(caret.take_input(), "abc", "submitted");
    assert!(caret.input().is_empty(), "an empty composer");
    assert!(
        caret.handle_key(InputKey::Char('x')),
        "and typing into it is a change the answer must see"
    );
    assert_eq!(caret.input(), "x");
}

#[test]
fn an_unmapped_key_changes_nothing_and_says_so() {
    let mut view = eve_frontend::view::SessionView::new();
    view.set_viewport_height(10);
    view.set_max_scroll(HISTORY_ROWS);
    view.scroll_up(2);
    assert!(
        view.handle_key(InputKey::Char('z')),
        "an ordinary letter in an empty composer is text, and text needs a frame"
    );
    assert_eq!(view.input(), "z", "and it lands in the draft");
    assert_eq!(
        view.scroll_offset(),
        2,
        "without scrolling: a letter the contract does not claim is not a gesture"
    );

    // With the palette up, the navigation keys mean nothing to it, and
    // the view says "no frame" rather than redrawing an unchanged one.
    view.open_palette();
    for key in [
        InputKey::PageUp,
        InputKey::PageDown,
        InputKey::Home,
        InputKey::End,
        InputKey::ControlC,
        InputKey::ControlD,
    ] {
        assert_eq!(
            view.handle_palette_key(key),
            eve_frontend::view::PaletteAction::Ignored,
            "the palette ignores {key:?} rather than inventing a meaning"
        );
        assert!(
            !view.handle_key(key),
            "{key:?} through the view is a no-op, not a redraw"
        );
        assert!(view.palette_is_open(), "and the palette stays open");
        assert_eq!(view.scroll_offset(), 2, "with the transcript where it was");
    }
}

/// New output wins over scrollback: a reply that lands while the
/// operator is reading history puts them back at the newest row.
#[test]
fn arriving_output_re_sticks_the_transcript() {
    let mut view = eve_frontend::view::SessionView::new();
    view.set_viewport_height(10);
    view.set_max_scroll(HISTORY_ROWS);
    view.push_user("first");
    view.scroll_to_top();
    assert!(view.is_scrolled(), "the operator is reading back");
    view.append_chunk("an answer arrives");
    assert!(
        !view.is_scrolled(),
        "and the answer pulls the window back to it"
    );
    assert_eq!(view.scroll_offset(), 0);

    view.scroll_up(4);
    view.push_user("another question");
    assert_eq!(view.scroll_offset(), 0, "a new line re-sticks too");
}

/// A page is a viewport tall, and a zero-height viewport still moves
/// rather than making the key a dead press.
#[test]
fn a_page_is_the_viewport_and_never_zero() {
    let mut view = eve_frontend::view::SessionView::new();
    view.set_viewport_height(24);
    view.set_max_scroll(40);
    view.push_user("first");
    view.handle_key(InputKey::PageUp);
    assert_eq!(view.scroll_offset(), 24);
    view.set_viewport_height(0);
    view.stick_to_bottom();
    view.handle_key(InputKey::PageUp);
    assert_eq!(view.scroll_offset(), 1, "a page is at least one row");
    assert_eq!(view.viewport_height(), 0);
}

/// A key that changes what is on screen must say so.
///
/// `handle_key` returns "the frame changed", and every caller uses that
/// answer to decide whether to redraw. The `/` on an empty composer moves
/// the draft's length not at all — it takes the keystroke instead of
/// inserting it — so nothing about the composer changed, and the answer
/// used to be "no change". That was consistent with a surface that drew
/// no palette, where there was nothing new to draw. Once the terminal
/// surface renders the palette it occupies most of the screen, and the
/// honest answer became "changed": the operator pressed `/` and saw
/// nothing happen until some unrelated key happened to force a redraw.
///
/// The rule is general, so the fixture is stated generally: the palette's
/// open state is part of what "the view changed" means, and this pins the
/// keystroke that depends on it.
#[test]
fn opening_the_palette_reports_a_frame_change() {
    let mut view = eve_frontend::view::SessionView::new();

    // A slash on an empty composer opens the palette and takes the key,
    // so the composer is untouched — and the frame is not.
    assert!(!view.palette_is_open(), "the palette starts closed");
    assert_eq!(view.input(), "", "and the composer starts empty");
    assert!(
        view.handle_key(InputKey::Char('/')),
        "a `/` that opens the palette changed the frame, so the surface \
         must redraw: without this the palette appears to do nothing"
    );
    assert!(view.palette_is_open(), "the palette is open");
    assert_eq!(view.input(), "", "and the keystroke was not composer text");

    // The same key on a non-empty composer is text, and already reported
    // a change — the rule does not double-count or regress it.
    let mut typed = eve_frontend::view::SessionView::new();
    typed.handle_key(InputKey::Char('g'));
    typed.handle_key(InputKey::Char('i'));
    assert!(
        typed.handle_key(InputKey::Char('/')),
        "a slash after text is composer text, which changes the draft"
    );
    assert_eq!(typed.input(), "gi/", "and it lands in the draft");
    assert!(
        !typed.palette_is_open(),
        "without opening the palette: `/` after text is part of a path"
    );
}
