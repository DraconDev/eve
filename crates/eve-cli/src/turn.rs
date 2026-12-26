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
    CancelFlag, ChatMessage, ChatRequest, Chunk, FinishReason, OpenAiAdapter, ProviderError,
    ProviderEvent, ThinkingLevel, ToolDef,
};
use std::collections::BTreeMap;

/// Where a turn's stream comes from.
///
/// The turn is the same whoever answers it: the request is built
/// once, the events are the provider crate's vocabulary, and the
/// assembly, the retry, and the cancel rules stay here. An HTTP
/// adapter pushes; a contributed provider plugin is pulled, one
/// polled event at a time. This trait is the seam between the two,
/// so the turn path grows no branch per provider — a new provider is
/// a new source, not a new shape of turn.
pub trait TurnSource {
    /// Streams one request, handing over every event as it arrives.
    ///
    /// The callback sees text fragments, tool-call deltas, usage, and
    /// the heartbeat that says the provider is quiet but the turn is
    /// still live. A heartbeat is not a fragment and not a finish.
    fn stream(
        &mut self,
        request: &ChatRequest,
        cancel: &CancelFlag,
        on_event: &mut dyn FnMut(ProviderEvent),
    ) -> Result<FinishReason, ProviderError>;
}

impl TurnSource for OpenAiAdapter {
    fn stream(
        &mut self,
        request: &ChatRequest,
        cancel: &CancelFlag,
        on_event: &mut dyn FnMut(ProviderEvent),
    ) -> Result<FinishReason, ProviderError> {
        self.stream_with_heartbeat(request, cancel, on_event)
    }
}

/// Total attempts per turn. How many of them a failure gets depends on
/// its kind (see [`retry_wait`]).
pub const MAX_ATTEMPTS: u32 = 6;
/// Outbound chat input ceiling per turn: the whole request, the tool
/// schemas and the conversation's earlier turns together. The ceiling
/// is a byte count, not the model's real window
/// (`docs/reviews/pi-gap-tasklist.md`).
pub const MAX_CHAT_INPUT_BYTES: usize = 1 << 18;
/// Assembled tool-call plan bounds. These are deliberately separate
/// from provider response limits: a provider must not make the loop
/// allocate an unbounded number of calls or argument strings.
/// Tool-call assembly bounds (EVE-13): per-slot shape and size.
/// Models ask for a folder of files in one reply, one call each.
pub const MAX_TOOL_CALLS: usize = 128;
pub const MAX_TOOL_ID_BYTES: usize = eve_core::ids::MAX_ID_LEN;
pub const MAX_TOOL_NAME_BYTES: usize = 128;
pub const MAX_TOOL_ARGUMENT_BYTES: usize = 256 << 10;
/// Accumulated streamed text cap (EVE-13, text side): one attempt's
/// text is garbage until the turn completes, so it is bounded while
/// the stream is still in flight — the tool-call assembly is
/// bounded the same way, so no unbounded growth path remains.
/// The loop's own admission bound (1 MiB) converges on the same
/// number, so a provider streaming past either fails with the same
/// deterministic refusal rather than a quarter-billion of text.
const MAX_STREAMED_TEXT_BYTES: usize = 1 << 20;

/// Extended input ceiling for known long-window model families.
/// v0 policy, deliberately conservative: input only, never a
/// claimed window size. Unknown ids fall back to standard.
pub const MAX_CHAT_INPUT_BYTES_EXTENDED: usize = 1 << 20;

/// Substrings marking long-window families (lowercase match).
const EXTENDED_FAMILIES: &[&str] = &[
    "claude", "gpt-4", "gpt-5", "gemini", "grok", "deepseek", "hy4", "minimax", "128k", "200k",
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
/// Waits after a busy answer (429 or 5xx). A rate limit clears in
/// seconds to a minute, and giving up sooner throws away a long task.
const BUSY_BACKOFF_MS: [u64; 5] = [250, 2_000, 5_000, 12_000, 25_000];
/// Waits after a dropped, refused or silent connection. An endpoint that
/// is not there has to be reported soon, so there are only two.
const DROPPED_BACKOFF_MS: [u64; 2] = [100, 1_000];

/// Shorter waits pass unmentioned: a line that flashes by explains nothing.
const WAIT_WORTH_SAYING: std::time::Duration = std::time::Duration::from_secs(1);

/// How long to wait before trying again after `attempt` failed, or `None`
/// when trying again is pointless.
fn retry_wait(error: &ProviderError, attempt: u32) -> Option<std::time::Duration> {
    let waits: &[u64] = match error {
        ProviderError::Status { .. } => &BUSY_BACKOFF_MS,
        _ => &DROPPED_BACKOFF_MS,
    };
    retryable(error)
        .then(|| waits.get(attempt as usize - 1).copied())
        .flatten()
        .map(std::time::Duration::from_millis)
}

/// Waits, still answering the caller: the surface repaints, the keyboard
/// is read, and a cancel ends the wait at once.
fn wait_to_retry(
    wait: std::time::Duration,
    cancel: &CancelFlag,
    on_event: &mut dyn FnMut(TurnEvent<'_>),
) {
    let started = std::time::Instant::now();
    while let Some(left) = wait.checked_sub(started.elapsed()) {
        if cancel.is_cancelled() {
            return;
        }
        std::thread::sleep(left.min(std::time::Duration::from_millis(100)));
        on_event(TurnEvent::Heartbeat);
    }
}

/// What one streamed turn produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnOutcome {
    /// Concatenated text fragments (what the UI showed).
    pub text: String,
    /// Whether the provider reached its output limit.
    pub output_limited: bool,
    /// Complete tool calls assembled from this successful attempt.
    pub tool_calls: Vec<ToolCallPlan>,
    /// The turn's own content blocks, to be sent back unchanged (see
    /// [`eve_provider::Chunk::Replay`]).
    pub replay: Option<String>,
    /// `on_text` invocations (streaming proof: fixtures send >1).
    pub chunks: usize,
    /// Attempts used (1 when the first try succeeds).
    pub attempts: u32,
    /// Billing counters summed across all attempts (failed
    /// attempts still consumed tokens: they journal too).
    pub usage: eve_provider::Usage,
    /// Whether the successful response included provider usage.
    pub usage_reported: bool,
    /// Wall time from first attempt start to return, in ms
    /// (includes backoff sleeps between retries).
    pub elapsed_ms: u64,
    /// The request size that worked after the provider refused a longer
    /// one (see [`crate::room`]).
    pub learned_budget: Option<usize>,
}

/// One complete provider-originated call ready for the durable loop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCallPlan {
    pub id: String,
    pub name: String,
    pub args: Vec<u8>,
}

#[derive(Debug, Default)]
struct PartialToolCall {
    id: String,
    name: String,
    arguments: String,
}

fn finish_tool_calls(
    mut partial_calls: BTreeMap<u32, PartialToolCall>,
    finish: FinishReason,
    assembly_error: Option<ProviderError>,
) -> Result<Vec<ToolCallPlan>, ProviderError> {
    if let Some(error) = assembly_error {
        return Err(error);
    }
    if partial_calls.len() > MAX_TOOL_CALLS {
        return Err(ProviderError::Protocol(format!(
            "provider emitted {} tool calls; maximum is {MAX_TOOL_CALLS}",
            partial_calls.len()
        )));
    }
    if partial_calls.is_empty() {
        return match finish {
            FinishReason::Stop | FinishReason::Length => Ok(Vec::new()),
            FinishReason::ToolCalls => Err(ProviderError::Protocol(
                "provider finished with tool_calls but emitted no tool deltas".to_string(),
            )),
        };
    }
    if finish == FinishReason::Stop {
        return Err(ProviderError::Protocol(
            "provider emitted tool deltas without a tool_calls finish".to_string(),
        ));
    }
    if finish == FinishReason::Length {
        // The model ran out of room while writing its last call. What came
        // of it stays in the plan: arguments that stop halfway do not parse,
        // so the approval gate refuses them and the model is told why. Ones
        // that never began must not pass for a call without arguments.
        if let Some(mut last) = partial_calls.last_entry() {
            if last.get().id.is_empty() || last.get().name.is_empty() {
                last.remove();
            } else if last.get().arguments.trim().is_empty() {
                last.get_mut().arguments = "{".to_string();
            }
        }
    }
    let mut plans = Vec::with_capacity(partial_calls.len());
    for (expected, (index, call)) in partial_calls.into_iter().enumerate() {
        if index != expected as u32 {
            return Err(ProviderError::Protocol(format!(
                "tool call indexes are not contiguous at {index}"
            )));
        }
        if call.id.is_empty() || call.name.is_empty() {
            return Err(ProviderError::Protocol(format!(
                "tool call index {index} is missing an id or name"
            )));
        }
        if call.id.len() > MAX_TOOL_ID_BYTES || eve_core::CallId::new(&call.id).is_err() {
            return Err(ProviderError::Protocol(format!(
                "tool call index {index} has an invalid id"
            )));
        }
        // Arguments that do not parse stay in the plan as they came. The
        // approval gate refuses them by reason, so the model reads what was
        // wrong and can correct it; dropping the reply would tell it nothing.
        if call.name.len() > MAX_TOOL_NAME_BYTES {
            return Err(ProviderError::Protocol(format!(
                "tool call index {index} name exceeds {MAX_TOOL_NAME_BYTES} bytes"
            )));
        }
        if call.arguments.len() > MAX_TOOL_ARGUMENT_BYTES {
            return Err(ProviderError::Protocol(format!(
                "tool call index {index} arguments exceed {MAX_TOOL_ARGUMENT_BYTES} bytes"
            )));
        }
        if plans.iter().any(|plan: &ToolCallPlan| plan.id == call.id) {
            return Err(ProviderError::Protocol(format!(
                "tool call id {:?} appears more than once",
                call.id
            )));
        }
        plans.push(ToolCallPlan {
            id: call.id,
            name: call.name,
            args: tidy_arguments(call.arguments).into_bytes(),
        });
    }
    Ok(plans)
}

/// Valid arguments on one line, each repeated field said once.
///
/// Models lay JSON out over several lines, and some name a field twice with
/// the same value. Both mean what they say, but tool arguments travel in
/// one-line frames whose reader refuses either. Text that is not a JSON
/// object, and a field repeated with two different values, pass unchanged
/// for the approval gate to refuse.
fn tidy_arguments(raw: String) -> String {
    if !matches!(
        eve_provider::parse_json_floats(raw.as_bytes()),
        Ok(eve_provider::JVal::Obj(_))
    ) {
        return raw;
    }
    // Layout is whitespace outside strings. Members are the spans between
    // the commas of the outermost object.
    let mut members: Vec<String> = Vec::new();
    let mut member = String::new();
    let (mut depth, mut in_string, mut escaped) = (0usize, false, false);
    for c in raw.chars() {
        if in_string {
            member.push(c);
            in_string = escaped || c != '"';
            escaped = !escaped && c == '\\';
            continue;
        }
        match c {
            ' ' | '\t' | '\r' | '\n' => continue,
            '"' => in_string = true,
            '{' | '[' => {
                depth += 1;
                if depth == 1 {
                    continue;
                }
            }
            '}' | ']' => {
                depth -= 1;
                if depth == 0 {
                    continue;
                }
            }
            ',' if depth == 1 => {
                members.push(std::mem::take(&mut member));
                continue;
            }
            _ => {}
        }
        member.push(c);
    }
    members.push(member);
    let mut seen = std::collections::BTreeSet::new();
    members.retain(|member| seen.insert(member.clone()));
    format!("{{{}}}", members.join(","))
}

/// The arguments a call carries when it is sent back as history. A provider
/// refuses a request whose history holds a call that is not a JSON object, so
/// a malformed one goes back empty beside the result that says what was wrong.
pub(crate) fn wire_arguments(args: &[u8]) -> String {
    match eve_provider::parse_json_floats(args) {
        Ok(eve_provider::JVal::Obj(_)) => String::from_utf8_lossy(args).into_owned(),
        _ => "{}".to_string(),
    }
}

fn retryable(error: &ProviderError) -> bool {
    match error {
        ProviderError::Transport(_) | ProviderError::Timeout => true,
        ProviderError::Status { code, .. } => *code == 429 || *code >= 500,
        // Protocol errors are deterministic; a cancelled turn must
        // never silently restart (the caller owns retry policy).
        // A Refused (blocked/filtered) answer is also
        // deterministic — repeating the same request gets the
        // same verdict — but it is a content outcome, not wire
        // corruption; the caller surfaces it differently.
        ProviderError::Protocol(_) | ProviderError::Cancelled | ProviderError::Refused { .. } => {
            false
        }
    }
}

/// Streams one user line without advertising tools.
///
/// Test-only, like the whole text-only shape: the live path streams a
/// turn's assembled history through [`stream_turn_with_history`],
/// which advertises the tool defs and carries the session's own cancel
/// latch. A production caller that reached for this wrapper (or for
/// [`stream_turn_with_tools`]) would be starting an uncancellable turn
/// — `stream_turn` builds a fresh [`CancelFlag`], so nothing can raise
/// it.
///
/// One event sink (not two closures) so a single `&mut` capture
/// serves both fragments and retries without borrow fights.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnEvent<'a> {
    /// One live text fragment, in stream order.
    Fragment(&'a str),
    /// An attempt failed and the next one starts only after `wait`, which
    /// is long enough for a person to wonder. `Retry` follows.
    Waiting {
        why: &'a ProviderError,
        wait: std::time::Duration,
    },
    /// Attempt failed with a retryable error and will restart
    /// after backoff; the turn text restarts from empty.
    Retry,
    /// The provider is quiet and the read yielded.
    ///
    /// The turn is still live: this is the moment to repaint the frame
    /// and read the keyboard, so a stop pressed while the provider
    /// thinks reaches the turn instead of waiting for the next
    /// fragment. It is not a fragment and not a retry — the turn's
    /// text is untouched.
    Heartbeat,
}

/// Retry paint policy: each attempt restarts the turn text from
/// empty, so a retried turn can never duplicate tokens in the
/// journal. Fragments already emitted by a failed attempt stay
/// painted; `TurnEvent::Retry` fires before every retry so the
/// caller can reset its line (e.g. `ChatView::restart_assistant`)
/// and the retry repaints clean.
///
/// Test-only on purpose. This wrapper builds its own [`CancelFlag`],
/// so a turn it starts can never be cancelled — the bug
/// [`run_turn`] documents having fixed. It was kept as `pub` behind
/// `#[allow(dead_code)]`, which is exactly how a future production
/// caller would have picked up an uncancellable turn: the retired
/// fullscreen driver used to call it before the live path moved to
/// [`stream_turn_with_history`]. The live path always passes the
/// session's own cancel latch, so this shape exists only for the
/// fixtures that stream a bare turn.
#[cfg(test)]
pub fn stream_turn(
    source: &mut dyn TurnSource,
    model: &str,
    user_text: &str,
    max_context_bytes: usize,
    thinking: ThinkingLevel,
    on_event: &mut dyn FnMut(TurnEvent<'_>),
) -> Result<TurnOutcome, ProviderError> {
    stream_turn_with_tools(
        source,
        model,
        user_text,
        max_context_bytes,
        &[],
        thinking,
        &CancelFlag::new(),
        on_event,
    )
}

/// Stream one turn and assemble only complete, successful tool plans.
/// Assembly state is recreated for every attempt, so a truncated or
/// failed attempt can never leak a partial call into execution.
///
/// Test-only, like [`stream_turn`]: every production turn goes through
/// [`stream_turn_with_history`], which is this body plus the assembled
/// history and the caller's cancel latch.
// The eight parameters are the request's parts plus the turn's
// controls; bundling them would hide the call sites, not simplify
// them.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub fn stream_turn_with_tools(
    source: &mut dyn TurnSource,
    model: &str,
    user_text: &str,
    max_context_bytes: usize,
    tools: &[ToolDef],
    thinking: ThinkingLevel,
    cancel: &CancelFlag,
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
            role: eve_provider::ChatRole::User,
            content: user_text.to_string(),
            tool_call_id: None,
            tool_calls: Vec::new(),
            images: Vec::new(),
            replay: None,
        }],
        tools: tools.to_vec(),
        thinking,
    };
    run_turn(source, &request, MAX_ATTEMPTS, cancel, on_event)
}

/// Wire bytes the budget counts for one follow-up history: the escaped
/// length of every text, correlation id, echoed call id, name, and argument
/// string, plus the tool schemas that ride along on every round.
///
/// Counting raw `String::len` undercounted the request: the renderer escapes
/// `"` and `\` to two bytes and every other control byte to six, and the
/// `tools` array — the whole loadout schema set — was re-sent on every round
/// and counted nowhere. A history full of quoted shell output could pass the
/// local guard and then be refused by the provider with a 400, which is the
/// opposite of "refuses over-budget chains before any socket opens".
pub fn history_bytes(messages: &[ChatMessage]) -> usize {
    messages.iter().fold(0usize, |total, message| {
        let calls = message.tool_calls.iter().fold(0usize, |sum, call| {
            sum.saturating_add(escaped_len(&call.id))
                .saturating_add(escaped_len(&call.name))
                .saturating_add(escaped_len(&call.arguments))
        });
        total
            .saturating_add(escaped_len(&message.content))
            .saturating_add(message.tool_call_id.as_deref().map_or(0, escaped_len))
            .saturating_add(calls)
            .saturating_add(message.replay.as_deref().map_or(0, str::len))
    })
}

/// Bytes the `tools` array adds to every round's request: the schemas are
/// re-sent with each follow-up call, so a budget that ignored them
/// undercounted the body by the whole loadout catalog.
fn tools_bytes(tools: &[ToolDef]) -> usize {
    tools.iter().fold(0usize, |total, tool| {
        total
            .saturating_add(eve_provider::esc(&tool.name).len())
            .saturating_add(eve_provider::esc(&tool.description).len())
            .saturating_add(eve_provider::esc(&tool.parameters_json).len())
    })
}

/// The bytes left for the conversation's earlier turns.
///
/// The budget is the model's whole input ceiling. This turn's request
/// and the tool schemas take their share first — they are not
/// optional, and the request is what the turn is about — and what is
/// left is what the earlier turns may have.
///
/// The measure is the wire's: the same escaped length the request is
/// counted with, so the room left over is the room the provider
/// actually has.
pub fn history_budget(
    max_context_bytes: usize,
    request: &[ChatMessage],
    tools: &[ToolDef],
) -> usize {
    max_context_bytes
        .saturating_sub(history_bytes(request))
        .saturating_sub(tools_bytes(tools))
}

/// Bytes one string occupies on the wire, including its JSON quotes.
///
/// This asks the renderer's own `esc` rather than restating its escape
/// table: a second copy of those rules is exactly how a byte count drifts
/// from what is actually sent.
fn escaped_len(value: &str) -> usize {
    eve_provider::esc(value).len()
}

/// Streams one round over an explicit history.
///
/// The history *is* the request: the conversation so far, then the
/// turn's own question. The whole assembled history counts against the
/// per-model budget, and a request that exceeds it ends the turn
/// loudly before any socket opens.
// The eight parameters are the request's parts plus the turn's
// controls; bundling them would hide the call sites, not simplify
// them.
#[allow(clippy::too_many_arguments)]
pub fn stream_turn_with_history(
    source: &mut dyn TurnSource,
    model: &str,
    messages: Vec<ChatMessage>,
    max_context_bytes: usize,
    tools: &[ToolDef],
    thinking: ThinkingLevel,
    max_attempts: u32,
    cancel: &CancelFlag,
    on_event: &mut dyn FnMut(TurnEvent<'_>),
) -> Result<TurnOutcome, ProviderError> {
    check_history_request(&messages, tools, max_context_bytes)?;
    let mut request = ChatRequest {
        model: model.to_string(),
        messages,
        tools: tools.to_vec(),
        thinking,
    };
    let mut learned = None;
    let mut shrinks = 0;
    loop {
        match run_turn(source, &request, max_attempts, cancel, on_event) {
            Ok(outcome) => {
                return Ok(TurnOutcome {
                    learned_budget: learned,
                    ..outcome
                })
            }
            // One attempt means one admitted request: the caller counts them.
            Err(error)
                if max_attempts > 1
                    && shrinks < crate::room::MAX_SHRINKS
                    && crate::room::is_too_long(&error) =>
            {
                shrinks += 1;
                learned = crate::room::shrink(&mut request.messages, tools, model);
                if learned.is_none() {
                    return Err(error);
                }
                on_event(TurnEvent::Retry);
            }
            Err(error) => return Err(error),
        }
    }
}

/// Wire bytes of a history and the tools that ride along.
pub(crate) fn request_bytes(messages: &[ChatMessage], tools: &[ToolDef]) -> usize {
    history_bytes(messages).saturating_add(tools_bytes(tools))
}

pub(crate) fn check_history_request(
    messages: &[ChatMessage],
    tools: &[ToolDef],
    max_context_bytes: usize,
) -> Result<(), ProviderError> {
    let bytes = request_bytes(messages, tools);
    if bytes > max_context_bytes {
        return Err(ProviderError::Protocol(format!(
            "request {bytes} bytes exceeds context budget {max_context_bytes}"
        )));
    }
    if messages.is_empty() {
        return Err(ProviderError::Protocol(
            "follow-up history must hold at least the user turn".to_string(),
        ));
    }
    Ok(())
}

pub(crate) fn accumulate_usage(total: &mut eve_provider::Usage, report: eve_provider::Usage) {
    total.prompt_tokens = total.prompt_tokens.saturating_add(report.prompt_tokens);
    total.completion_tokens = total
        .completion_tokens
        .saturating_add(report.completion_tokens);
    total.total_tokens = total.total_tokens.saturating_add(report.total_tokens);
    total.cache_read_tokens = total
        .cache_read_tokens
        .saturating_add(report.cache_read_tokens);
    total.cache_write_tokens = total
        .cache_write_tokens
        .saturating_add(report.cache_write_tokens);
}

/// Merge the usage snapshot attached to a refusal with the usage chunks
/// emitted earlier in that same attempt. Provider errors carry the
/// counters reported with the refusal event (Anthropic's output count is
/// a running total), so fieldwise max preserves both sources without
/// counting a repeated cumulative value twice.
pub(crate) fn max_usage(
    left: eve_provider::Usage,
    right: eve_provider::Usage,
) -> eve_provider::Usage {
    eve_provider::Usage {
        prompt_tokens: left.prompt_tokens.max(right.prompt_tokens),
        completion_tokens: left.completion_tokens.max(right.completion_tokens),
        total_tokens: left.total_tokens.max(right.total_tokens),
        cache_read_tokens: left.cache_read_tokens.max(right.cache_read_tokens),
        cache_write_tokens: left.cache_write_tokens.max(right.cache_write_tokens),
    }
}

/// A refusal ends the stream with an error, but usage chunks from earlier
/// events have already been accumulated. Preserve that billed usage while
/// keeping `None` when neither the stream nor the refusal reported usage.
fn preserve_refused_usage(
    error: ProviderError,
    earlier_attempts: eve_provider::Usage,
    earlier_attempts_reported: bool,
    attempt_usage: eve_provider::Usage,
    attempt_usage_reported: bool,
) -> ProviderError {
    match error {
        ProviderError::Refused { reason, usage } => {
            let attempt_usage = match (usage, attempt_usage_reported) {
                (Some(event_usage), true) => Some(max_usage(event_usage, attempt_usage)),
                (Some(event_usage), false) => Some(event_usage),
                (None, true) => Some(attempt_usage),
                (None, false) => None,
            };
            let usage = match (attempt_usage, earlier_attempts_reported) {
                (Some(current), true) => {
                    let mut total = earlier_attempts;
                    accumulate_usage(&mut total, current);
                    Some(total)
                }
                (Some(current), false) => Some(current),
                (None, true) => Some(earlier_attempts),
                (None, false) => None,
            };
            ProviderError::Refused { reason, usage }
        }
        other => other,
    }
}

/// Shared attempt loop: streams one request, assembles complete
/// tool plans, and retries transport-level failures with
/// bounded backoff. First-attempt text and assembly state are
/// recreated per attempt, so a failed attempt can never leak a
/// partial call into execution.
fn run_turn(
    source: &mut dyn TurnSource,
    request: &ChatRequest,
    max_attempts: u32,
    cancel: &CancelFlag,
    on_event: &mut dyn FnMut(TurnEvent<'_>),
) -> Result<TurnOutcome, ProviderError> {
    let started = std::time::Instant::now();
    let mut attempt: u32 = 0;
    let mut usage = eve_provider::Usage::default();
    let mut usage_reported = false;
    loop {
        attempt += 1;
        let mut attempt_usage = eve_provider::Usage::default();
        let mut attempt_usage_reported = false;
        let mut text = String::new();
        let mut chunks = 0;
        let mut partial_calls: BTreeMap<u32, PartialToolCall> = BTreeMap::new();
        let mut assembly_error = None;
        let mut replay = None;
        // A fresh `CancelFlag::new()` per attempt meant nothing could ever
        // set it: neither `/cancel` nor Ctrl-C could interrupt a turn. The
        // caller owns the flag, so the session's cancel reaches the socket.
        if cancel.is_cancelled() {
            return Err(ProviderError::Cancelled);
        }
        let result = source.stream(request, cancel, &mut |event| match event {
            ProviderEvent::Heartbeat => {
                // The provider is quiet. The turn is still live, so the
                // caller repaints and reads the keyboard; nothing about
                // the turn's own text changes.
                on_event(TurnEvent::Heartbeat);
            }
            ProviderEvent::Chunk(chunk) => match chunk {
                Chunk::Text(fragment) => {
                    // Once an error is recorded, stop touching the
                    // text buffer entirely: a provider could keep
                    // sending fragments and grow an already-rejected
                    // turn without limit while the transport drains.
                    if assembly_error.is_some() {
                        return;
                    }
                    text.push_str(&fragment);
                    chunks += 1;
                    on_event(TurnEvent::Fragment(&fragment));
                    if text.len() > MAX_STREAMED_TEXT_BYTES {
                        // Same assembly-error contract as the
                        // tool-call bounds above: stop handing the
                        // assembler more text, fail the turn with a
                        // protocol error rather than growing memory
                        // without limit until the turn ends.
                        assembly_error = Some(ProviderError::Protocol(format!(
                            "provider streamed more than {MAX_STREAMED_TEXT_BYTES} bytes of text"
                        )));
                    }
                }
                Chunk::Usage(report) => {
                    attempt_usage_reported = true;
                    accumulate_usage(&mut attempt_usage, report);
                }
                Chunk::ToolCallDelta {
                    index,
                    id,
                    name,
                    arguments,
                } => {
                    // Keep the assembly bounded while the stream is still in
                    // flight, not only once a terminal finish arrives. Once
                    // a bound or shape error is recorded, stop touching the
                    // map entirely: a provider could otherwise keep sending
                    // continuation deltas and grow one already-rejected call
                    // without limit while the transport drains the response.
                    if assembly_error.is_some() {
                        return;
                    }
                    // A provider can otherwise allocate one map entry per
                    // sparse index before the finalizer sees the count
                    // violation.
                    if !partial_calls.contains_key(&index) && partial_calls.len() >= MAX_TOOL_CALLS
                    {
                        assembly_error = Some(ProviderError::Protocol(format!(
                            "provider emitted more than {MAX_TOOL_CALLS} tool calls"
                        )));
                        return;
                    }
                    let call = partial_calls.entry(index).or_default();
                    if !id.is_empty() {
                        if call.id.is_empty() {
                            call.id = id;
                        } else if call.id != id {
                            assembly_error = Some(ProviderError::Protocol(format!(
                                "tool call index {index} changed id"
                            )));
                            return;
                        }
                    }
                    call.name.push_str(&name);
                    call.arguments.push_str(&arguments);
                    if call.id.len() > MAX_TOOL_ID_BYTES
                        || call.name.len() > MAX_TOOL_NAME_BYTES
                        || call.arguments.len() > MAX_TOOL_ARGUMENT_BYTES
                    {
                        assembly_error = Some(ProviderError::Protocol(format!(
                            "tool call index {index} exceeds the assembly size limit"
                        )));
                    }
                }
                Chunk::Replay(blocks) => replay = Some(blocks),
                Chunk::Finish(_) => {}
            },
        });
        match result {
            Ok(finish_reason) => {
                accumulate_usage(&mut usage, attempt_usage);
                let tool_calls = finish_tool_calls(partial_calls, finish_reason, assembly_error)?;
                return Ok(TurnOutcome {
                    text,
                    output_limited: finish_reason == FinishReason::Length,
                    tool_calls,
                    replay,
                    chunks,
                    attempts: attempt,
                    usage,
                    usage_reported: usage_reported || attempt_usage_reported,
                    elapsed_ms: started.elapsed().as_millis().min(u64::MAX as u128) as u64,
                    learned_budget: None,
                });
            }
            Err(error)
                if attempt < max_attempts.min(MAX_ATTEMPTS)
                    && retry_wait(&error, attempt).is_some() =>
            {
                accumulate_usage(&mut usage, attempt_usage);
                usage_reported |= attempt_usage_reported;
                if let Some(wait) = retry_wait(&error, attempt) {
                    if wait >= WAIT_WORTH_SAYING {
                        on_event(TurnEvent::Waiting { why: &error, wait });
                    }
                    wait_to_retry(wait, cancel, on_event);
                }
                on_event(TurnEvent::Retry);
            }
            Err(error) => {
                return Err(preserve_refused_usage(
                    error,
                    usage,
                    usage_reported,
                    attempt_usage,
                    attempt_usage_reported,
                ));
            }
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

    /// The text-only turn wrappers are gated to the test build.
    ///
    /// `stream_turn` builds its own cancel latch, so a turn it starts
    /// can never be cancelled — the exact defect `run_turn` documents
    /// having fixed. It was kept as `pub` behind an
    /// `#[allow(dead_code)]`, which is precisely how a future
    /// production caller would have picked up an uncancellable turn:
    /// the compiler's own dead-code diagnostic was suppressed, so
    /// nothing said the shape was unreachable. The `#[cfg(test)]` gate
    /// keeps it out of the production build entirely, and a production
    /// caller now gets a compile error instead of an uncancellable
    /// turn.
    ///
    /// The gate is a property of the source, so this pins the source:
    /// every text-only wrapper that is not the production entry point
    /// sits behind `#[cfg(test)]`.
    #[test]
    fn the_text_only_turn_wrappers_are_gated_to_the_test_build() {
        let source = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/turn.rs"))
            .expect("the turn module is readable");
        for wrapper in ["pub fn stream_turn(", "pub fn stream_turn_with_tools("] {
            let at = source
                .find(wrapper)
                .unwrap_or_else(|| panic!("the wrapper {wrapper} is in the module"));
            // The attributes are the block directly above the
            // signature: doc comments and blank lines are not part of
            // it, and the first line that is neither ends the block.
            let mut attributes: Vec<&str> = Vec::new();
            for line in source[..at].lines().rev() {
                let trimmed = line.trim();
                if trimmed.is_empty() || trimmed.starts_with("///") || trimmed.starts_with("//!") {
                    continue;
                }
                if trimmed.starts_with('#') || trimmed.starts_with(']') || trimmed.ends_with(')') {
                    attributes.push(trimmed);
                    continue;
                }
                break;
            }
            assert!(
                attributes
                    .iter()
                    .any(|attribute| attribute.contains("cfg(test)")),
                "the wrapper {wrapper} is gated to the test build: {attributes:?}"
            );
        }
    }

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
                        // The body too: closing with part of it unread
                        // resets the connection, reply and all.
                        let Some(end) = head.windows(4).position(|w| w == b"\r\n\r\n") else {
                            continue;
                        };
                        let length = String::from_utf8_lossy(&head[..end])
                            .to_ascii_lowercase()
                            .split("content-length:")
                            .nth(1)
                            .and_then(|rest| rest.lines().next()?.trim().parse().ok())
                            .unwrap_or(0usize);
                        if head.len() >= end + 4 + length {
                            break;
                        }
                    }
                    respond(n, &mut stream);
                });
            }
        });
        format!("http://127.0.0.1:{port}/")
    }

    fn tool_body(parts: &[&str], finish: &str) -> String {
        let mut body = String::new();
        for part in parts {
            body.push_str(&sse_data(part));
        }
        body.push_str(&sse_data(&format!(
            "{{\"choices\":[{{\"delta\":{{}},\"finish_reason\":\"{finish}\"}}]}}"
        )));
        body.push_str("data: [DONE]\n\n");
        body
    }

    /// A failed attempt's tokens still bill, so usage sums across
    /// attempts rather than reporting only the last one.
    ///
    /// The design note is explicit and counterintuitive: "stream_turn
    /// sums Chunk::Usage across all attempts (failed attempts still
    /// consumed tokens: they bill too)". The existing usage fixture
    /// serves a single successful attempt, so it can only observe the
    /// one-attempt case — where "summed across attempts" and "last
    /// attempt wins" are the same number.
    ///
    /// The distinction is worth real money. A retry after an idle
    /// timeout has already billed the tokens the provider generated
    /// before the stream stalled; reporting only the successful attempt
    /// under-reports spend on exactly the turns that cost the most. And
    /// the failure is silent — a smaller number is not an obviously
    /// wrong one, so nothing downstream can notice.
    ///
    /// The accumulator is declared outside the retry loop, which is what
    /// makes this work; declaring it inside would pass the single-attempt
    /// fixture untouched. The fixture therefore serves a first attempt
    /// that emits real usage and *then* stalls past the idle deadline,
    /// so the retry path runs with tokens already on the books.
    #[test]
    fn a_failed_attempt_still_contributes_its_tokens_to_the_billed_turn() {
        let hits = Arc::new(AtomicUsize::new(0));
        let base = serve_multi(2, Arc::clone(&hits), |n, stream| {
            if n == 1 {
                // Usage first, then stall: the provider has already
                // billed these tokens when the stream dies.
                let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
                stream.write_all(head.as_bytes()).expect("mock writes");
                stream
                    .write_all(
                        sse_data(r#"{"usage":{"prompt_tokens":100,"completion_tokens":40,"total_tokens":140}}"#)
                            .as_bytes(),
                    )
                    .expect("mock writes usage");
                stream.flush().expect("mock flushes");
                std::thread::sleep(Duration::from_millis(400));
                return;
            }
            // The usage chunk must precede [DONE]: an SSE client stops
            // reading at the terminator, so a usage line appended after
            // chat_body's [DONE] is never delivered. An earlier draft of
            // this fixture put it there and reported 100 prompt tokens
            // — the first attempt's alone — which looked like the
            // accounting bug it was meant to catch.
            let mut body =
                sse_data(r#"{"choices":[{"delta":{"content":"recovered"},"finish_reason":null}]}"#);
            body.push_str(&sse_data(&format!(
                r#"{{"usage":{{"prompt_tokens":7,"completion_tokens":3,"total_tokens":10}}}}"#
            )));
            body.push_str(&sse_data(
                r#"{"choices":[{"delta":{},"finish_reason":"stop"}]}"#,
            ));
            body.push_str("data: [DONE]\n\n");
            reply(stream, &body);
        });
        let config = eve_provider::ProviderConfig {
            base_url: base,
            api_key: "k".to_string(),
            model: "mock".to_string(),
            connect_timeout: Duration::from_secs(5),
            idle_timeout: Duration::from_millis(100),
        };
        let mut adapter = OpenAiAdapter::new(&config).expect("mock binds");
        let outcome = stream_turn(
            &mut adapter,
            "mock",
            "hi",
            1 << 20,
            ThinkingLevel::Off,
            &mut |_| {},
        )
        .expect("recovers after the stalled attempt");

        assert_eq!(outcome.attempts, 2, "the turn really did retry");
        assert_eq!(hits.load(Ordering::SeqCst), 2);
        // 100 + 7 prompt, 40 + 3 completion: the failed attempt's tokens
        // are on the books alongside the successful one's.
        assert_eq!(
            outcome.usage.prompt_tokens, 107,
            "a stalled attempt still consumed prompt tokens"
        );
        assert_eq!(
            outcome.usage.completion_tokens, 43,
            "and completion tokens: {:?}",
            outcome.usage
        );
        assert_eq!(
            outcome.usage.total_tokens, 150,
            "so the billed total covers both attempts: {:?}",
            outcome.usage
        );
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
        let mut adapter = OpenAiAdapter::new(&config).expect("mock binds");
        let mut seen = Vec::new();
        let mut retries = 0;
        let outcome = stream_turn(
            &mut adapter,
            "mock",
            "hi",
            1 << 20,
            ThinkingLevel::Off,
            &mut |event| match event {
                TurnEvent::Fragment(fragment) => seen.push(fragment.to_string()),
                TurnEvent::Retry => retries += 1,
                TurnEvent::Heartbeat | TurnEvent::Waiting { .. } => {}
            },
        )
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
    fn assembles_indexed_tool_call_deltas() {
        let hits = Arc::new(AtomicUsize::new(0));
        let body = tool_body(
            &[
                r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","function":{"name":"fs/","arguments":"{\"pa"}}]},"finish_reason":null}]}"#,
                r#"{"choices":[{"delta":{"tool_calls":[{"index":1,"id":"call_2","function":{"name":"bash/run","arguments":"{\"command\":\"pwd\"}"}}]},"finish_reason":null}]}"#,
                r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"name":"read","arguments":"th\":\"x\"}"}}]},"finish_reason":null}]}"#,
            ],
            "tool_calls",
        );
        let base = serve_multi(1, Arc::clone(&hits), move |_, stream| reply(stream, &body));
        let outcome = stream_turn_with_tools(
            &mut adapter(&base),
            "mock",
            "inspect",
            1 << 20,
            &[ToolDef {
                name: "fs/read".to_string(),
                description: "read".to_string(),
                parameters_json: "{}".to_string(),
            }],
            ThinkingLevel::Off,
            &CancelFlag::new(),
            &mut |_| {},
        )
        .expect("assembles");
        assert_eq!(outcome.tool_calls.len(), 2);
        assert_eq!(outcome.tool_calls[0].id, "call_1");
        assert_eq!(outcome.tool_calls[0].name, "fs/read");
        assert_eq!(outcome.tool_calls[0].args, br#"{"path":"x"}"#.to_vec());
        assert_eq!(outcome.tool_calls[1].name, "bash/run");
    }

    /// A set cancel flag must end the round. Each attempt used to build a
    /// fresh `CancelFlag::new()`, so nothing could set it: neither `/cancel`
    /// nor Ctrl-C interrupted an in-flight turn, and a submitted line could
    /// hold the single-threaded workbench for the whole chain.
    #[test]
    fn a_set_cancel_flag_ends_the_turn_before_any_request() {
        let mut adapter = adapter("http://127.0.0.1:1/v1");
        let cancel = CancelFlag::new();
        cancel.cancel();
        let error = stream_turn_with_tools(
            &mut adapter,
            "mock",
            "hello",
            1 << 20,
            &[],
            ThinkingLevel::Off,
            &cancel,
            &mut |_| {},
        )
        .expect_err("a cancelled turn refuses");
        assert!(
            matches!(error, eve_provider::ProviderError::Cancelled),
            "the cancel is the reported cause: {error:?}"
        );
    }

    #[test]
    fn rejects_duplicate_ids_and_noncontiguous_indexes() {
        let duplicate = BTreeMap::from([
            (
                0,
                PartialToolCall {
                    id: "call_1".into(),
                    name: "a".into(),
                    arguments: "{}".into(),
                },
            ),
            (
                1,
                PartialToolCall {
                    id: "call_1".into(),
                    name: "b".into(),
                    arguments: "{}".into(),
                },
            ),
        ]);
        assert!(finish_tool_calls(duplicate, FinishReason::ToolCalls, None)
            .expect_err("duplicate id")
            .to_string()
            .contains("more than once"));
        let sparse = BTreeMap::from([(
            1,
            PartialToolCall {
                id: "call_1".into(),
                name: "a".into(),
                arguments: "{}".into(),
            },
        )]);
        assert!(finish_tool_calls(sparse, FinishReason::ToolCalls, None)
            .expect_err("sparse index")
            .to_string()
            .contains("not contiguous"));
    }

    #[test]
    fn oversized_delta_stops_later_tool_deltas() {
        // Each delta is legal alone; the second one crosses the bound.
        let first_chunk = "a".repeat(MAX_TOOL_ARGUMENT_BYTES - 10);
        let second_chunk = "b".repeat(20);
        let first = format!(
            r#"{{"choices":[{{"delta":{{"tool_calls":[{{"index":0,"id":"call_1","function":{{"name":"fs/read","arguments":"{}"}}}}]}},"finish_reason":null}}]}}"#,
            first_chunk
        );
        let second = format!(
            r#"{{"choices":[{{"delta":{{"tool_calls":[{{"index":0,"function":{{"name":"","arguments":"{}"}}}}]}},"finish_reason":null}}]}}"#,
            second_chunk
        );
        let third = r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_2","function":{"name":"fs/read","arguments":"{}"}}]},"finish_reason":null}]}"#;
        let parts = [first.as_str(), second.as_str(), third];
        let body = tool_body(&parts, "tool_calls");
        let hits = Arc::new(AtomicUsize::new(0));
        let base = serve_multi(1, Arc::clone(&hits), move |_, stream| reply(stream, &body));
        let error = stream_turn_with_tools(
            &mut adapter(&base),
            "mock",
            "inspect",
            1 << 20,
            &[],
            ThinkingLevel::Off,
            &CancelFlag::new(),
            &mut |_| {},
        )
        .expect_err("oversized delta refuses the plan");
        let message = error.to_string();
        assert!(message.contains("assembly size limit"), "{message}");
        assert!(
            !message.contains("changed id"),
            "later deltas must not overwrite the first assembly error: {message}"
        );
    }

    #[test]
    fn rejects_incomplete_or_oversized_tool_plans() {
        let incomplete = BTreeMap::from([(
            0,
            PartialToolCall {
                id: String::new(),
                name: "a".into(),
                arguments: "{}".into(),
            },
        )]);
        assert!(finish_tool_calls(incomplete, FinishReason::ToolCalls, None).is_err());
        let bad_json = BTreeMap::from([(
            0,
            PartialToolCall {
                id: "call_1".into(),
                name: "a".into(),
                arguments: "not-json".into(),
            },
        )]);
        let plans = finish_tool_calls(bad_json, FinishReason::ToolCalls, None)
            .expect("the approval gate, not the assembler, refuses these");
        assert_eq!(plans[0].args, b"not-json");
        assert_eq!(wire_arguments(&plans[0].args), "{}");
        assert_eq!(wire_arguments(br#"{"a":1.5}"#), r#"{"a":1.5}"#);
        let long_args = "a".repeat(MAX_TOOL_ARGUMENT_BYTES + 1);
        let oversized = BTreeMap::from([(
            0,
            PartialToolCall {
                id: "call_1".into(),
                name: "a".into(),
                arguments: format!("\"{long_args}\""),
            },
        )]);
        assert!(finish_tool_calls(oversized, FinishReason::ToolCalls, None).is_err());
    }

    /// Live models sent both of these: arguments laid out over several
    /// lines, and one field named twice with the same value.
    #[test]
    fn arguments_are_tidied_without_changing_what_they_say() {
        for (raw, tidy) in [
            ("{}", "{}"),
            (
                "{\n  \"a\": 1.50,\n\t\"b\": [1, 2]\n}",
                r#"{"a":1.50,"b":[1,2]}"#,
            ),
            (r#"{"p":"x","n":1,"p":"x"}"#, r#"{"p":"x","n":1}"#),
            // Strings keep their spaces, escapes and punctuation.
            (
                r#"{"s": "a, \"b\" \\", "t": "{ }"}"#,
                r#"{"s":"a, \"b\" \\","t":"{ }"}"#,
            ),
            // Two different values, or no object at all: left for the gate.
            (r#"{"p":"x","p":"y"}"#, r#"{"p":"x","p":"y"}"#),
            ("[1, 2]", "[1, 2]"),
            ("not json", "not json"),
        ] {
            assert_eq!(tidy_arguments(raw.to_string()), tidy, "{raw}");
        }
    }

    #[test]
    fn retry_discards_partial_tool_state() {
        let hits = Arc::new(AtomicUsize::new(0));
        let first = sse_data(
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"bad","function":{"name":"a","arguments":"{"}}]},"finish_reason":null}]}"#,
        );
        let second = tool_body(
            &[
                r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"good","function":{"name":"b","arguments":"{}"}}]},"finish_reason":null}]}"#,
            ],
            "tool_calls",
        );
        let base = serve_multi(2, Arc::clone(&hits), move |n, stream| {
            reply(stream, if n == 1 { &first } else { &second })
        });
        let outcome = stream_turn_with_tools(
            &mut adapter(&base),
            "mock",
            "x",
            1 << 20,
            &[],
            ThinkingLevel::Off,
            &CancelFlag::new(),
            &mut |_| {},
        )
        .expect("second attempt succeeds");
        assert_eq!(outcome.attempts, 2);
        assert_eq!(outcome.tool_calls[0].id, "good");
        assert_eq!(outcome.tool_calls[0].name, "b");
    }

    /// A tool-only close whose calls are complete synthesizes a
    /// `ToolCalls` finish instead of retrying as truncated: the
    /// call arrived whole, only the finish marker is missing. The
    /// mirror of the retry case above — completeness is what
    /// separates a clean marker-less close from a truncated
    /// stream, and one attempt suffices.
    #[test]
    fn complete_tool_call_close_synthesizes_tool_calls_finish() {
        let hits = Arc::new(AtomicUsize::new(0));
        let only = sse_data(
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"good","function":{"name":"b","arguments":"{}"}}]},"finish_reason":null}]}"#,
        );
        let base = serve_multi(1, Arc::clone(&hits), move |_, stream| reply(stream, &only));
        let outcome = stream_turn_with_tools(
            &mut adapter(&base),
            "mock",
            "x",
            1 << 20,
            &[],
            ThinkingLevel::Off,
            &CancelFlag::new(),
            &mut |_| {},
        )
        .expect("the complete call succeeds without a retry");
        assert_eq!(outcome.attempts, 1);
        assert_eq!(outcome.tool_calls.len(), 1);
        assert_eq!(outcome.tool_calls[0].id, "good");
        assert_eq!(outcome.tool_calls[0].name, "b");
    }

    /// A provider streaming unbounded text is refused in-flight:
    /// the assembled text is bounded while the stream runs, so a
    /// provider cannot grow the turn buffer without limit until
    /// finish the way tool-call assembly is bounded.
    #[test]
    fn unbounded_streamed_text_is_bounded_in_flight() {
        let hits = Arc::new(AtomicUsize::new(0));
        // One chunk of a megabyte of 'a's: the cap is 1 << 20, so two
        // such chunks already breach it without dozens of round trips.
        let base = serve_multi(1, Arc::clone(&hits), move |_, stream| {
            let mut body = String::new();
            for _ in 0..2 {
                body.push_str("data: {\"choices\":[{\"delta\":{\"content\":\"");
                body.push_str(&"a".repeat(1 << 20));
                body.push_str("\"},\"finish_reason\":null}]}\n\n");
            }
            body.push_str(&sse_data(
                "{\"choices\":[{\"delta\":{\"content\":\"b\"},\"finish_reason\":\"stop\"}]}",
            ));
            body.push_str("data: [DONE]\n\n");
            reply(stream, &body);
        });
        let error = stream_turn(
            &mut adapter(&base),
            "mock",
            "x",
            1 << 20,
            ThinkingLevel::Off,
            &mut |_| {},
        )
        .expect_err("unbounded text fails deterministically");
        assert_eq!(hits.load(Ordering::SeqCst), 1, "never retried");
        assert!(
            matches!(error, ProviderError::Protocol(_)),
            "bound errors are protocol, not transport: {error:?}"
        );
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
            &mut adapter(&base),
            "mock",
            "hi",
            1 << 20,
            ThinkingLevel::Off,
            &mut |event| match event {
                TurnEvent::Fragment(fragment) => shown.push_str(fragment),
                TurnEvent::Retry => panic!("first attempt succeeds"),
                TurnEvent::Heartbeat | TurnEvent::Waiting { .. } => {}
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
        use eve_frontend::view::SessionView as ChatView;

        let hits = Arc::new(AtomicUsize::new(0));
        let base = serve_multi(2, Arc::clone(&hits), |n, stream| {
            if n == 1 {
                // Headers plus an empty-delta chunk, then the peer
                // vanishes: no Content-Length, no `[DONE]`. A
                // content-bearing truncation now synthesizes Stop
                // (marker-less close after content), so to exercise
                // the retry path the first attempt must deliver
                // *no* content before truncation.
                let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
                stream.write_all(head.as_bytes()).expect("mock writes");
                let chunk = sse_data(r#"{"choices":[{"delta":{},"finish_reason":null}]}"#);
                stream.write_all(chunk.as_bytes()).expect("mock writes");
                stream.flush().expect("mock flushes");
                return; // drop: client sees a truncated stream
            }
            reply(stream, &chat_body(&["Hello, ", "live ", "world"]));
        });

        let mut view = ChatView::new();
        view.push_user("hi");
        view.begin_assistant();
        let mut retries = 0;
        let outcome = stream_turn(
            &mut adapter(&base),
            "mock",
            "hi",
            1 << 20,
            ThinkingLevel::Off,
            &mut |event| match event {
                TurnEvent::Fragment(fragment) => {
                    view.append_chunk(fragment);
                }
                TurnEvent::Retry => {
                    retries += 1;
                    view.restart_assistant();
                }
                TurnEvent::Heartbeat | TurnEvent::Waiting { .. } => {}
            },
        )
        .expect("recovers after mid-stream truncation");

        assert_eq!(outcome.attempts, 2);
        assert_eq!(retries, 1);
        assert_eq!(hits.load(Ordering::SeqCst), 2);
        assert_eq!(outcome.text, "Hello, live world");
        // The retry reset the partial line and the final view contains
        // only the successful response.
        assert_eq!(view.lines().len(), 2);
        assert_eq!(view.lines()[1].text, "Hello, live world");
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
            &mut adapter(&base),
            "mock",
            "hi",
            1 << 20,
            ThinkingLevel::Off,
            &mut |event| match event {
                TurnEvent::Fragment(fragment) => seen.push(fragment.to_string()),
                TurnEvent::Retry => panic!("first attempt succeeds"),
                TurnEvent::Heartbeat | TurnEvent::Waiting { .. } => {}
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
        let outcome = stream_turn(
            &mut adapter(&base),
            "mock",
            "hi",
            1 << 20,
            ThinkingLevel::Off,
            &mut |event| {
                if matches!(event, TurnEvent::Retry) {
                    panic!("first attempt succeeds");
                }
            },
        )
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
        let outcome = stream_turn(
            &mut adapter(&base),
            "mock",
            "hi",
            1 << 20,
            ThinkingLevel::Off,
            &mut |_| {},
        )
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
            &mut adapter(&base),
            "mock",
            "hi",
            1 << 20,
            ThinkingLevel::Off,
            &mut |event| match event {
                TurnEvent::Fragment(fragment) => seen.push(fragment.to_string()),
                TurnEvent::Retry => retries += 1,
                TurnEvent::Heartbeat | TurnEvent::Waiting { .. } => {}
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
            &mut adapter(&base),
            "mock",
            "toolong",
            4,
            ThinkingLevel::Off,
            &mut |event| match event {
                TurnEvent::Fragment(_) => seen += 1,
                TurnEvent::Retry => panic!("refused before any socket"),
                TurnEvent::Heartbeat | TurnEvent::Waiting { .. } => {}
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
            &mut adapter(&base),
            "mock",
            "hi",
            1 << 20,
            ThinkingLevel::Off,
            &mut |event| match event {
                TurnEvent::Fragment(_) => seen += 1,
                TurnEvent::Retry => panic!("401 never retries"),
                TurnEvent::Heartbeat | TurnEvent::Waiting { .. } => {}
            },
        )
        .unwrap_err();
        assert!(matches!(error, ProviderError::Status { code: 401, .. }));
        assert_eq!(seen, 0);
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(hits.load(Ordering::SeqCst), 1, "4xx fails fast");
    }

    /// The audit's failure sequence, pinned end to end: a
    /// safety-filtered answer must surface as
    /// [`ProviderError::Refused`] — a content verdict — not as
    /// the `Protocol` string a garbled SSE frame produces.
    /// `retryable` keeps both non-retryable (repeating a blocked
    /// request cannot succeed), so the turn loop hits the
    /// fail-fast path either way; what changes is what the
    /// operator and the journal are told. Before the fix,
    /// `finish_reason: "content_filter"` matched the `other =>`
    /// arm and produced
    /// `Protocol("unknown finish_reason: content_filter")`.
    #[test]
    fn a_filtered_finish_reason_is_refused_not_protocol_and_is_not_retried() {
        let hits = Arc::new(AtomicUsize::new(0));
        let base = serve_multi(2, Arc::clone(&hits), |_, stream| {
            let body = format!(
                "{}{}",
                sse_data(r#"{"choices":[{"delta":{"content":"partial"},"finish_reason":null}]}"#),
                sse_data(r#"{"choices":[{"delta":{},"finish_reason":"content_filter"}]}"#),
            );
            reply(&mut *stream, &body);
        });
        let mut seen = 0;
        let error = stream_turn(
            &mut adapter(&base),
            "mock",
            "hi",
            1 << 20,
            ThinkingLevel::Off,
            &mut |event| match event {
                TurnEvent::Fragment(_) => seen += 1,
                TurnEvent::Retry => panic!("a filtered answer must never retry"),
                TurnEvent::Heartbeat | TurnEvent::Waiting { .. } => {}
            },
        )
        .unwrap_err();
        assert_eq!(
            error,
            ProviderError::Refused {
                reason: "content_filter".to_string(),
                usage: None,
            },
            "content_filter is a content verdict, not wire corruption"
        );
        assert_eq!(seen, 1, "the partial fragment still streams out");
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(
            hits.load(Ordering::SeqCst),
            1,
            "a filtered answer fails fast, exactly as the Protocol reading did"
        );
    }

    #[test]
    fn a_refusal_preserves_usage_chunks_emitted_before_the_error() {
        struct RefusesAfterUsage;

        impl TurnSource for RefusesAfterUsage {
            fn stream(
                &mut self,
                _request: &ChatRequest,
                _cancel: &CancelFlag,
                on_event: &mut dyn FnMut(ProviderEvent),
            ) -> Result<FinishReason, ProviderError> {
                on_event(ProviderEvent::Chunk(Chunk::Usage(eve_provider::Usage {
                    prompt_tokens: 17,
                    completion_tokens: 3,
                    total_tokens: 0,
                    cache_read_tokens: 0,
                    cache_write_tokens: 0,
                })));
                Err(ProviderError::Refused {
                    reason: "refusal".to_string(),
                    usage: None,
                })
            }
        }

        let error = stream_turn(
            &mut RefusesAfterUsage,
            "mock",
            "hi",
            1 << 20,
            ThinkingLevel::Off,
            &mut |_| {},
        )
        .expect_err("a refusal remains an error");
        assert_eq!(
            error,
            ProviderError::Refused {
                reason: "refusal".to_string(),
                usage: Some(eve_provider::Usage {
                    prompt_tokens: 17,
                    completion_tokens: 3,
                    total_tokens: 0,
                    cache_read_tokens: 0,
                    cache_write_tokens: 0,
                }),
            },
            "usage delivered before the refusal error remains attached to it"
        );
    }

    /// A turn that retried is billed for every attempt, so the reported
    /// flag has to cover every attempt too.
    ///
    /// `TurnOutcome.usage` sums all attempts because a failed attempt still
    /// consumed tokens; `usage_reported` was taken from the successful
    /// attempt alone. When the first attempt reported usage and the retry
    /// closed without a usage chunk, the caller saw billed counters beside
    /// `usage_reported: false`, `settle_estimated_attempt` refused to settle
    /// the estimated request, and every later capped call was refused with
    /// "an earlier estimated request has unsettled usage" until restart.
    #[test]
    fn a_retried_turn_that_succeeds_silently_still_reports_billed_usage() {
        struct RetryThenSilent {
            attempts: usize,
        }

        impl TurnSource for RetryThenSilent {
            fn stream(
                &mut self,
                _request: &ChatRequest,
                _cancel: &CancelFlag,
                on_event: &mut dyn FnMut(ProviderEvent),
            ) -> Result<FinishReason, ProviderError> {
                self.attempts += 1;
                if self.attempts == 1 {
                    on_event(ProviderEvent::Chunk(Chunk::Usage(eve_provider::Usage {
                        prompt_tokens: 11,
                        completion_tokens: 2,
                        total_tokens: 0,
                        cache_read_tokens: 0,
                        cache_write_tokens: 0,
                    })));
                    return Err(ProviderError::Transport("connection reset".to_string()));
                }
                on_event(ProviderEvent::Chunk(Chunk::Text("ok".to_string())));
                Ok(FinishReason::Stop)
            }
        }

        let outcome = stream_turn(
            &mut RetryThenSilent { attempts: 0 },
            "mock",
            "hi",
            1 << 20,
            ThinkingLevel::Off,
            &mut |_| {},
        )
        .expect("the retry succeeds");
        assert_eq!(outcome.attempts, 2, "the first attempt was retried");
        assert_eq!(
            outcome.usage.prompt_tokens, 11,
            "and its usage is billed into the turn total"
        );
        assert!(
            outcome.usage_reported,
            "so the flag covers it too; otherwise settlement refuses the \
             billed turn and every later capped call is refused"
        );
    }
}
