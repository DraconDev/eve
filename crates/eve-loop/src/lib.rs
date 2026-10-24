//! Minimal core agent loop (EVE-19): scripted provider streams, tool
//! dispatch through the approval (EVE-18) and admission (EVE-12)
//! contracts, bounded per-turn output, and durable per-turn settlement
//! on the segment journal (EVE-08/10).
//!
//! The loop invents no new durability, authorization, or concurrency
//! primitive. Authorization is not containment: tool effects run in the
//! injected [`ToolExecutor`], and an approval grant never implies a
//! sandbox.

use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use eve_core::context::{ContextBudget, ContextEvent};
use eve_core::journal::ReplayItem;
use eve_core::quota::QuotaConfig;
use eve_core::segments::{AdmissionConfig, CallOutcome, LockedSegmentWriter, SegmentConfig};
use eve_core::writer::{WriteMode, WriterError};
use eve_core::{
    encode_envelope, BranchId, CallId, EventEnvelope, EventKind, PluginId, SchemaVersion, Sequence,
    SessionId,
};
use eve_plugin_api::approval::{
    ApprovalGate, ApprovalPolicy, ApprovalRecord, Approver, PolicyRule, ToolCatalog,
};

/// Journal/wire schema tag for turn-boundary markers.
pub const TURN_MARKER_SCHEMA: &str = "eve/loop-turn-v0";
/// Journal/wire schema tag for compaction summaries (EVE-36). A
/// summary is an appended `Custom` entry like any other: it narrows
/// future model-context views, never history.
pub const COMPACTION_SCHEMA: &str = "eve/loop-compact-v0";
/// Journal/wire schema tag for host-side user-prompt notes (EVE-67).
/// The payload is the raw submitted line; replay projects it back as
/// the user transcript line so a resumed view converges with what
/// the killed session showed.
pub const USER_NOTE_SCHEMA: &str = "eve/chat-user-v0";
/// Journal/wire schema tag for a message that arrived from outside
/// the session — a supervisor's steer, carried in the session's inbox
/// (`docs/design/steer-inbox-v0.md`). The payload is the delivery
/// token, a newline, and then the text: the token has no newline in
/// it, so the text is the rest of the frame. The token is the receipt
/// — a session that restarts reads it back and does not deliver the
/// same message twice.
pub const STEER_NOTE_SCHEMA: &str = "eve/chat-steer-v0";
/// Largest turn-marker payload the loop will write or parse.
pub const MAX_TURN_MARKER_BYTES: usize = 128;
/// Provenance stamped on turn markers. The journal requires plugin
/// provenance on custom entries; this names the core loop as the
/// producer for forensics. It claims no sandbox and grants nothing.
pub const LOOP_PLUGIN: &str = "eve-loop";

/// One scripted model-stream event. The loop executes the stream
/// exactly once, in order; v0 is open-loop (tool results are settled
/// durably but not fed back into the stream).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderEvent {
    TextChunk(Vec<u8>),
    ToolCall {
        id: String,
        name: String,
        args: Vec<u8>,
    },
    TurnEnd,
    RunEnd,
    /// One provider call's billed usage. Journaled as an
    /// `EventKind::Usage` frame; marks the turn dirty so a
    /// usage-only turn still closes. Decorators pass it through
    /// untouched — it carries facts, not stream control.
    Usage(CallUsage),
}

/// Ledger schema version for [`CallUsage`] payloads.
pub const USAGE_SCHEMA_VERSION: u32 = 1;

/// One provider call's billed usage (EVE-55 ledger). Tokens are
/// exact provider-reported facts; `cost_usd_micro` is a labeled
/// estimate (`None` when the model has no price row); `latency_ms`
/// is wall time for the turn including retry backoff.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallUsage {
    /// Model id as sent to the provider.
    pub model: String,
    /// Prompt tokens consumed.
    pub prompt_tokens: u64,
    /// Completion tokens generated.
    pub completion_tokens: u64,
    /// Provider-reported total (not recomputed).
    pub total_tokens: u64,
    /// Estimated cost in micro-USD, or `None` when unpriced.
    pub cost_usd_micro: Option<u64>,
    /// Turn wall time in ms.
    pub latency_ms: u64,
    /// Attempts used (1 when the first try succeeded).
    pub attempts: u32,
    /// Pricing table version behind `cost_usd_micro`.
    pub pricing_version: u32,
}

impl CallUsage {
    /// Encodes one JSON object line. The model string is escaped;
    /// every other field is numeric or null, so the payload is
    /// one line with no framing ambiguity.
    pub fn encode(&self) -> String {
        let cost = match self.cost_usd_micro {
            Some(micro) => micro.to_string(),
            None => "null".to_string(),
        };
        format!(
            "{{\"v\":{v},\"model\":\"{model}\",\"prompt\":{prompt},\"completion\":{completion},\"total\":{total},\"cost_usd_micro\":{cost},\"latency_ms\":{latency},\"attempts\":{attempts},\"pricing_v\":{pricing}}}",
            v = USAGE_SCHEMA_VERSION,
            model = esc(&self.model),
            prompt = self.prompt_tokens,
            completion = self.completion_tokens,
            total = self.total_tokens,
            latency = self.latency_ms,
            attempts = self.attempts,
            pricing = self.pricing_version,
        )
    }

    /// Parses exactly what [`CallUsage::encode`] emits: version
    /// pinned, required fields present, unknown fields ignored.
    /// Anything else is `None` — a corrupt usage line must never
    /// poison the summary, it is skipped and counted.
    pub fn parse(payload: &str) -> Option<CallUsage> {
        let body = payload.trim();
        let version = field_number(body, "\"v\":")?;
        if version != u64::from(USAGE_SCHEMA_VERSION) {
            return None;
        }
        Some(CallUsage {
            model: field_string(body, "\"model\":\"")?,
            prompt_tokens: field_number(body, "\"prompt\":")?,
            completion_tokens: field_number(body, "\"completion\":")?,
            total_tokens: field_number(body, "\"total\":")?,
            cost_usd_micro: field_number_or_null(body, "\"cost_usd_micro\":")?,
            latency_ms: field_number(body, "\"latency_ms\":")?,
            attempts: u32::try_from(field_number(body, "\"attempts\":")?).ok()?,
            pricing_version: u32::try_from(field_number(body, "\"pricing_v\":")?).ok()?,
        })
    }
}

/// JSON string escaping for the one free-text field (`model`).
fn esc(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for char in raw.chars() {
        match char {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out
}

/// Number following the first occurrence of `key`, or `None`.
fn field_number(body: &str, key: &str) -> Option<u64> {
    let rest = body.split_once(key)?.1;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    if digits.is_empty() {
        None
    } else {
        digits.parse().ok()
    }
}

/// Number or literal `null` following the first `key`.
fn field_number_or_null(body: &str, key: &str) -> Option<Option<u64>> {
    let rest = body.split_once(key)?.1;
    if rest.starts_with("null") {
        return Some(None);
    }
    field_number(body, key).map(Some)
}

/// Quoted string (with backslash escapes) following `key`.
fn field_string(body: &str, key: &str) -> Option<String> {
    let mut rest = body.split_once(key)?.1.chars();
    let mut out = String::new();
    loop {
        match rest.next()? {
            '"' => return Some(out),
            '\\' => match rest.next()? {
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                'u' => {
                    let hex: String = rest.by_ref().take(4).collect();
                    let code = u32::from_str_radix(&hex, 16).ok()?;
                    out.push(char::from_u32(code)?);
                }
                _ => return None,
            },
            c => out.push(c),
        }
    }
}

/// Model-stream source. `now_ms` comes from the caller's clock; the
/// loop never reads wall time, so scripted streams stay deterministic.
pub trait Provider {
    fn poll(&mut self, now_ms: u64) -> ProviderEvent;
    fn cancel(&mut self);
}

/// Why a tool invocation did not produce output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolError {
    /// The tool ran and reported failure; the bytes are its report.
    Failed(Vec<u8>),
    /// The tool never ran (missing binary, refused spawn, ...).
    Unavailable(&'static str),
}

/// Handle handed to the executor so a running tool can request
/// cancellation of the loop.
#[derive(Debug, Clone)]
pub struct ExecutorCtx {
    cancel: Arc<AtomicBool>,
}

impl ExecutorCtx {
    /// Test handle with no cancellation requested, so plugin crates
    /// can exercise their [`ToolExecutor`] impls outside a loop.
    pub fn for_tests() -> Self {
        Self {
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }
    /// Requests loop cancellation. Checked at the next checkpoint;
    /// in-flight admitted calls settle as outcome-unknown, never as
    /// phantom successes.
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }

    /// Whether cancellation was requested (by anyone holding a handle).
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }
}

/// Executes approved tool calls. Runs inside the loop's dispatch step;
/// deterministic tests inject a scripted executor.
pub trait ToolExecutor {
    fn execute(&mut self, ctx: &ExecutorCtx, name: &str, args: &[u8])
        -> Result<Vec<u8>, ToolError>;

    /// Executes an approved call with a live hook.
    ///
    /// The hook runs while the call is in flight, so a caller that is
    /// blocked on a slow tool can still repaint and read the keyboard
    /// instead of holding the turn for the call's whole deadline. It
    /// answers one question: does the caller want the call stopped?
    ///
    /// The default implementation ignores the hook, so an executor
    /// with no frame to repaint needs no change.
    fn execute_with_live(
        &mut self,
        ctx: &ExecutorCtx,
        name: &str,
        args: &[u8],
        live: &mut dyn FnMut() -> bool,
    ) -> Result<Vec<u8>, ToolError> {
        let _ = live;
        self.execute(ctx, name, args)
    }
}

/// Static loop bounds. Quota and segment budgets live with the writer
/// open arguments, not here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoopConfig {
    /// Maximum turns per `run` call. The run stops with
    /// [`RunOutcome::TurnLimit`] as soon as `max_turns` turns complete,
    /// even mid-stream..
    pub max_turns: u32,
    /// Maximum journaled text bytes per turn; the first chunk that
    /// would cross the bound ends the turn as output-bound.
    pub max_turn_bytes: u32,
    /// Per-call admission bounds (EVE-12).
    pub admission: AdmissionConfig,
}

/// How a run stopped. Counts live in [`RunReport`]; the journal
/// remains the authority on what is durable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunOutcome {
    /// Provider emitted `RunEnd`; every turn committed.
    Completed,
    /// Cancellation won at a checkpoint; in-flight calls are durable
    /// Unknown (or were never admitted).
    Cancelled,
    /// `max_turns` reached; the stream may have more events.
    TurnLimit,
    /// An admission refused `QuotaExceeded`: no new turns, the
    /// refused call journaled nothing.
    QuotaExhausted,
}

/// Loop-observed counts: journaled facts plus approval-log denials.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RunReport {
    pub outcome: Option<RunOutcome>,
    pub turns_completed: u32,
    pub calls_settled: u32,
    pub calls_failed: u32,
    pub calls_unknown: u32,
    pub calls_denied: u32,
    /// Summaries journaled by the compaction hook this run.
    pub compactions_done: u32,
    /// Hook failures (or refused summary writes) this run. The loop
    /// continues with a protected-plus-tail view; history stays intact.
    pub compactions_failed: u32,
}

/// Outcome of one on-demand compaction pass ([`AgentLoop::compact_now`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CompactReport {
    /// Summaries journaled by this pass.
    pub done: u32,
    /// Hook failures (or refused summary writes) this pass.
    pub failed: u32,
}

/// Turn-marker outcomes journaled in `eve/loop-turn-v0` payloads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TurnOutcome {
    Completed,
    OutputBound,
    Cancelled,
    QuotaHalted,
}

impl TurnOutcome {
    fn word(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::OutputBound => "output-bound",
            Self::Cancelled => "cancelled",
            Self::QuotaHalted => "quota-halted",
        }
    }

    fn parse(word: &str) -> Option<Self> {
        match word {
            "completed" => Some(Self::Completed),
            "output-bound" => Some(Self::OutputBound),
            "cancelled" => Some(Self::Cancelled),
            "quota-halted" => Some(Self::QuotaHalted),
            _ => None,
        }
    }
}

/// Host-owned compaction policy (EVE-36). Called at most once per
/// committed turn, exactly when the post-commit context window leaves
/// eligible history out of view. `covered` is the dropped eligible
/// prefix oldest-first; `detail` carries its payload bytes bounded by
/// the turn admission cap. Failure is ordinary — the loop counts it
/// and continues — so policies must fail closed, never partial.
pub trait CompactPolicy: core::fmt::Debug {
    fn summarize(&mut self, covered: &[ContextEvent], detail: &[u8]) -> Result<Vec<u8>, String>;
}

/// Live compaction state: budget, host policy, and the highest covered
/// sequence (recovered from journaled summaries at attach, so resume
/// never re-compacts a provenanced range).
struct Compactor {
    budget: ContextBudget,
    policy: Box<dyn CompactPolicy>,
    covered_through: Option<Sequence>,
}

impl core::fmt::Debug for Compactor {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Compactor")
            .field("budget", &self.budget)
            .field("covered_through", &self.covered_through)
            .finish_non_exhaustive()
    }
}

/// Minimal core agent loop. Owns one writer, one approval gate, one
/// executor and one provider; exactly one `run` at a time (`&mut`).
pub struct AgentLoop<P, E> {
    writer: LockedSegmentWriter,
    session: SessionId,
    branch: BranchId,
    gate: ApprovalGate,
    /// The merged catalog the gate was built from, kept so hosts can
    /// re-derive provider-facing schemas after a reopen. Cloned at
    /// open; the gate owns the approving copy.
    catalog: ToolCatalog,
    executor: E,
    provider: P,
    config: LoopConfig,
    cancel: Arc<AtomicBool>,
    parent: Option<Sequence>,
    next_turn: u32,
    compactor: Option<Compactor>,
    /// Recovery evidence observed while opening the durable journal.
    /// The CLI projects this into its visible transcript; lower-level
    /// embedders can inspect it without losing the notice.
    recovery_notice: Option<eve_core::journal::RecoveryNotice>,
}

impl<P, E> core::fmt::Debug for AgentLoop<P, E> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("AgentLoop")
            .field("session", &self.session)
            .field("next_turn", &self.next_turn)
            .finish_non_exhaustive()
    }
}

impl<P: Provider, E: ToolExecutor> AgentLoop<P, E> {
    /// Opens (creating or recovering) the session journal, then replays
    /// to resume turn numbering. The provider is never polled before
    /// persistence is open and replayed: initialization order is
    /// persistence first, stream second, by construction.
    #[allow(clippy::too_many_arguments)]
    pub fn open(
        dir: &Path,
        session: SessionId,
        branch: BranchId,
        segment: SegmentConfig,
        quota: QuotaConfig,
        catalog: ToolCatalog,
        policy: ApprovalPolicy,
        config: LoopConfig,
        executor: E,
        provider: P,
    ) -> Result<Self, WriterError> {
        let (mut writer, recovery_notice) = LockedSegmentWriter::create_or_recover_with_quota(
            dir,
            session.clone(),
            WriteMode::Strict,
            segment,
            quota,
        )?;
        let next_turn = count_turn_markers(&mut writer)? + 1;
        let parent = writer.high_water();
        Ok(Self {
            writer,
            session,
            branch,
            gate: ApprovalGate::new(catalog.clone(), policy),
            catalog,
            executor,
            provider,
            config,
            cancel: Arc::new(AtomicBool::new(false)),
            parent,
            next_turn,
            compactor: None,
            recovery_notice,
        })
    }

    /// Returns recovery evidence observed while opening the journal.
    pub fn recovery_notice(&self) -> Option<eve_core::journal::RecoveryNotice> {
        self.recovery_notice
    }

    /// Attaches context budgeting with a host compaction policy. Recovers
    /// the highest journaled summary coverage, so a resumed session never
    /// re-compacts a provenanced range. No budget without this call: the
    /// loop journals everything and compacts nothing by default.
    pub fn with_compaction(
        mut self,
        budget: ContextBudget,
        policy: Box<dyn CompactPolicy>,
    ) -> Result<Self, WriterError> {
        let mut covered_through = None;
        self.writer.replay(|item| {
            if let ReplayItem::Record(record) = item {
                let event = record.event();
                let loop_owned = event
                    .plugin
                    .as_ref()
                    .is_some_and(|plugin| plugin.as_str() == LOOP_PLUGIN);
                if event.kind == EventKind::Custom && loop_owned {
                    if let Some(last) = parse_compact_last(&event.payload) {
                        if covered_through.is_none_or(|high: Sequence| last.get() > high.get()) {
                            covered_through = Some(last);
                        }
                    }
                }
            }
            true
        })?;
        self.compactor = Some(Compactor {
            budget,
            policy,
            covered_through,
        });
        Ok(self)
    }

    /// Runs one compaction pass on demand (the `/compact` path).
    /// Same mechanism as the post-commit pass, minus the turn: when
    /// the context window leaves eligible history out of view the
    /// hook summarizes it and the summary journals; otherwise the
    /// pass is a counted no-op. Never fails the session — hook
    /// failures land in `failed`, history stays intact either way.
    pub fn compact_now(&mut self) -> Result<CompactReport, WriterError> {
        let mut report = RunReport::default();
        self.maybe_compact(&mut report)?;
        Ok(CompactReport {
            done: report.compactions_done,
            failed: report.compactions_failed,
        })
    }

    /// Requests cancellation. Idempotent; checked before every
    /// provider poll, before dispatch, and after the executor returns.
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }

    /// Clears a cancel that has already been accounted for.
    ///
    /// A cancel belongs to the turn it stopped, not to the session: the
    /// flag is a latch with no expiry, so a session that was cancelled once
    /// refused every later turn at the loop's first checkpoint. Only valid
    /// between turns -- clearing it while a round is in flight would
    /// resurrect a cancelled one.
    pub fn reset_cancel(&self) {
        self.cancel.store(false, Ordering::SeqCst);
    }

    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }

    /// Number of the turn the next `run` will journal first. Exposed
    /// so restart tests can assert replay-before-poll numbering.
    pub fn next_turn(&self) -> u32 {
        self.next_turn
    }

    /// The durable session this loop journals into. Exposed because a
    /// frontend can open a *second* session in the same directory
    /// (`/new`), and the operator is entitled to be told which one
    /// their next line lands in: a swap that only the loop knew about
    /// would leave the surface claiming a journal it no longer writes.
    pub fn session_id(&self) -> &SessionId {
        &self.session
    }

    /// Highest durable journal sequence currently owned by this loop.
    /// Frontends use this as a projection watermark; it never implies
    /// that an unflushed relaxed frame is durable.
    pub fn high_water(&self) -> Option<Sequence> {
        self.writer.high_water()
    }

    /// Session approval/denial log. Read-only view over the gate's
    /// audit trail in decision order, so integration gates can
    /// assert denials were logged without touching dispatch.
    pub fn approval_log(&self) -> Vec<ApprovalRecord> {
        self.gate.log().to_vec()
    }

    /// Peek at the rule one dispatch would apply — no audit row.
    /// Interactive hosts prompt on `Ask` before queueing the call.
    pub fn approval_rule(&self, tool: &str) -> PolicyRule {
        self.gate.rule_for(tool)
    }

    /// Names currently exposed through the approval catalog.
    pub fn tool_names(&self) -> Vec<String> {
        self.gate.tool_names()
    }

    /// The merged catalog this loop approves and executes against.
    /// Hosts re-derive provider-facing schemas from it after any
    /// reopen, so the offered tools can never drift from the gated
    /// ones.
    pub fn catalog(&self) -> &ToolCatalog {
        &self.catalog
    }

    /// Tools approved for this session so far (asked and allowed).
    /// A second call needs no prompt; its dispatch still records
    /// `AllowedBySession`.
    pub fn session_approvals(&self) -> Vec<String> {
        self.gate.session_approvals()
    }

    /// Installs the decider for `Ask`-ruled tools. Replacing it
    /// mid-session keeps prior session approvals.
    pub fn set_approver(&mut self, approver: Box<dyn Approver>) {
        self.gate.set_approver(approver);
    }

    /// Replaces the default approval rule mid-session. Prior
    /// records stand; the next dispatch records under the new rule.
    pub fn set_approval_default(&mut self, rule: PolicyRule) {
        self.gate.set_default(rule);
    }

    /// Arms or disarms the shape-based destructive gate (EVE-85)
    /// on the held policy. When on and the default is `Allow`,
    /// classified catalog names pin to `Ask` without a per-tool
    /// entry, so dynamic catalogs (skills, local plugins, future
    /// ABI methods) route through the gate alongside the static
    /// four. The gate is suppressed under non-`Allow` defaults.
    /// See [`eve_plugin_api::approval::ApprovalPolicy::with_destructive_gate`].
    pub fn set_approval_destructive_gate(&mut self, on: bool) {
        self.gate.set_destructive_gate(on);
    }

    /// Pins one tool's approval rule mid-session (per-tool
    /// overrides survive default changes).
    pub fn set_approval_tool_rule(&mut self, tool: &str, rule: PolicyRule) {
        self.gate.set_tool_rule(tool, rule);
    }

    /// Drops one tool's pinned rule so the default applies again.
    pub fn clear_approval_tool_rule(&mut self, tool: &str) {
        self.gate.clear_tool_rule(tool);
    }

    /// Whether a per-tool approval override exists. See
    /// `eve_plugin_api::approval::ApprovalPolicy::has_tool_rule`.
    pub fn has_approval_tool_rule(&self, tool: &str) -> bool {
        self.gate.has_tool_rule(tool)
    }

    /// Restores session-approved tools from durable UI state (resume
    /// across restarts). See `ApprovalGate::restore_session_approvals`.
    pub fn restore_session_approvals(&mut self, tools: Vec<String>) {
        self.gate.restore_session_approvals(tools);
    }

    /// Drives the provider stream to a terminal event. Each turn ends
    /// with a journaled marker plus `commit()`; only committed turns
    /// are acknowledged.
    pub fn run(&mut self, clock_ms: u64) -> Result<RunReport, WriterError> {
        let mut idle = || false;
        self.run_with_live(clock_ms, &mut idle)
    }

    /// Drives the provider stream to a terminal event, handing an
    /// admitted call a hook that runs while the call is in flight.
    ///
    /// The hook is the loop's half of the yield: a call that blocks
    /// for its whole deadline would otherwise hold the turn, and the
    /// surface would sit on one frame while the operator watched
    /// nothing move. The hook answers whether the caller wants the
    /// call stopped.
    pub fn run_with_live(
        &mut self,
        clock_ms: u64,
        live: &mut dyn FnMut() -> bool,
    ) -> Result<RunReport, WriterError> {
        let mut report = RunReport {
            outcome: None,
            ..RunReport::default()
        };
        let mut text_bytes: u32 = 0;
        let mut turn_dirty = false;
        if self.cancelled() {
            report.outcome = Some(RunOutcome::Cancelled);
            return Ok(report);
        }
        if self.config.max_turns == 0 {
            report.outcome = Some(RunOutcome::TurnLimit);
            return Ok(report);
        }
        loop {
            if self.cancelled() {
                self.end_turn(TurnOutcome::Cancelled, &mut report)?;
                report.outcome = Some(RunOutcome::Cancelled);
                return Ok(report);
            }
            match self.provider.poll(clock_ms) {
                ProviderEvent::TextChunk(chunk) => {
                    if text_bytes as u64 + chunk.len() as u64 > self.config.max_turn_bytes as u64 {
                        // Bound hit: drop the chunk whole (never journal a
                        // partial chunk) and close the turn as output-bound.
                        self.end_turn(TurnOutcome::OutputBound, &mut report)?;
                        text_bytes = 0;
                        turn_dirty = false;
                        if !self.more_turns(&report) {
                            report.outcome = Some(RunOutcome::TurnLimit);
                            return Ok(report);
                        }
                    } else {
                        text_bytes += chunk.len() as u32;
                        self.append_frame(EventKind::Message, None, chunk)?;
                        turn_dirty = true;
                    }
                }
                ProviderEvent::ToolCall { id, name, args } => {
                    turn_dirty = true;
                    match self.dispatch_call(&id, &name, &args, live) {
                        Ok(SettledAs::Settled) => report.calls_settled += 1,
                        Ok(SettledAs::Failed) => report.calls_failed += 1,
                        Ok(SettledAs::Denied) => report.calls_denied += 1,
                        Ok(SettledAs::Unknown) => report.calls_unknown += 1,
                        Ok(SettledAs::Skipped) => {}
                        Err(DispatchHalt::Quota) => {
                            // Each call settles inline, so no admitted work
                            // is left hanging; stop new turns here.
                            self.end_turn_quota_halt(&mut report)?;
                            report.outcome = Some(RunOutcome::QuotaExhausted);
                            return Ok(report);
                        }
                        Err(DispatchHalt::Writer(error)) => return Err(error),
                    }
                    self.sync_parent();
                    if self.cancelled() {
                        self.end_turn(TurnOutcome::Cancelled, &mut report)?;
                        report.outcome = Some(RunOutcome::Cancelled);
                        return Ok(report);
                    }
                }
                ProviderEvent::TurnEnd => {
                    self.end_turn(TurnOutcome::Completed, &mut report)?;
                    text_bytes = 0;
                    turn_dirty = false;
                    if !self.more_turns(&report) {
                        report.outcome = Some(RunOutcome::TurnLimit);
                        return Ok(report);
                    }
                }
                ProviderEvent::Usage(record) => {
                    let payload = record.encode().into_bytes();
                    self.append_frame(EventKind::Usage, None, payload)?;
                    turn_dirty = true;
                }
                ProviderEvent::RunEnd => {
                    if turn_dirty {
                        self.end_turn(TurnOutcome::Completed, &mut report)?;
                    }
                    report.outcome = Some(RunOutcome::Completed);
                    return Ok(report);
                }
            }
        }
    }

    /// Turns may continue while fewer than `max_turns` completed.
    fn more_turns(&self, report: &RunReport) -> bool {
        report.turns_completed < self.config.max_turns
    }

    /// Journals one turn marker and commits. The marker is part of the
    /// committed turn: a crash before commit loses at most the
    /// uncommitted tail, and restart numbering replays markers only.
    fn end_turn(
        &mut self,
        outcome: TurnOutcome,
        report: &mut RunReport,
    ) -> Result<(), WriterError> {
        let payload = format!("turn={} outcome={}", self.next_turn, outcome.word());
        debug_assert!(payload.len() <= MAX_TURN_MARKER_BYTES);
        self.append_custom(TURN_MARKER_SCHEMA, payload.into_bytes())?;
        self.writer.commit()?;
        self.next_turn += 1;
        report.turns_completed += 1;
        self.maybe_compact(report)?;
        Ok(())
    }

    /// Post-commit compaction (EVE-36): recompute the context window from
    /// durable facts and, when eligible history falls out of view, invoke
    /// the host policy exactly once and journal its summary. Hook and
    /// summary-write failures count and continue — the turn already
    /// committed, and history is authoritative regardless of the view.
    /// One metadata walk per committed turn; payloads are borrowed, never
    /// loaded, and hook detail is capped by the admission bound.
    fn maybe_compact(&mut self, report: &mut RunReport) -> Result<(), WriterError> {
        let (budget, covered) = match self.compactor.as_ref() {
            Some(compactor) => (compactor.budget, compactor.covered_through),
            None => return Ok(()),
        };
        let mut events = Vec::new();
        let mut foreign: HashSet<u64> = HashSet::new();
        self.writer.replay(|item| {
            if let ReplayItem::Record(record) = item {
                let event = record.event();
                let loop_owned = event
                    .plugin
                    .as_ref()
                    .is_some_and(|p| p.as_str() == LOOP_PLUGIN);
                if event.kind == EventKind::Custom && !loop_owned {
                    foreign.insert(event.sequence.get());
                }
                events.push(ContextEvent {
                    sequence: event.sequence,
                    branch: event.branch.clone(),
                    bytes: event.payload.len() as u64,
                    protected: event.sequence.get() == 1
                        || is_turn_marker(&event.payload)
                        || is_compact_summary(&event.payload),
                });
            }
            true
        })?;
        let window = budget.select(&events);
        if window.dropped_events == 0 {
            return Ok(());
        }
        let included: HashSet<u64> = window.included.iter().map(|e| e.sequence.get()).collect();
        // The window counts every out-of-budget event as dropped,
        // including foreign custom entries no compaction pass may
        // cover. A second full replay that can only discard its pass
        // is pure per-turn cost, so skip it unless an eligible event
        // actually fell out of view. This is an in-memory count over
        // the first walk's events, never a third replay.
        let eligible_dropped = events
            .iter()
            .filter(|event| {
                !included.contains(&event.sequence.get())
                    && !foreign.contains(&event.sequence.get())
            })
            .count();
        if eligible_dropped == 0 {
            return Ok(());
        }
        // Second walk, only when something actually fell out of view:
        // collects the dropped eligible prefix plus bounded detail.
        let cap = self.config.admission.max_output_bytes as usize;
        let mut candidates = Vec::new();
        let mut detail = Vec::new();
        self.writer.replay(|item| {
            if let ReplayItem::Record(record) = item {
                let event = record.event();
                let seq = event.sequence.get();
                if !included.contains(&seq)
                    && covered.is_none_or(|high| seq > high.get())
                    && seq != 1
                    && !is_turn_marker(&event.payload)
                    && !is_compact_summary(&event.payload)
                    && !foreign.contains(&seq)
                {
                    if detail.len() < cap {
                        let room = cap - detail.len();
                        let take = event.payload.len().min(room);
                        detail.extend_from_slice(&event.payload[..take]);
                    }
                    candidates.push(ContextEvent {
                        sequence: event.sequence,
                        branch: event.branch.clone(),
                        bytes: event.payload.len() as u64,
                        protected: false,
                    });
                }
            }
            true
        })?;
        if candidates.is_empty() {
            return Ok(());
        }
        let first = candidates.first().expect("guarded non-empty").sequence;
        let last = candidates.last().expect("guarded non-empty").sequence;
        let bytes: u64 = candidates.iter().map(|e| e.bytes).sum();
        let summary = match self
            .compactor
            .as_mut()
            .expect("attached above")
            .policy
            .summarize(&candidates, &detail)
        {
            Ok(summary) => summary,
            Err(_) => {
                report.compactions_failed += 1;
                return Ok(());
            }
        };
        if summary.len() as u64 > self.config.admission.max_output_bytes {
            // Oversize summaries fail closed through the hook error path:
            // never a truncated provenance claim.
            report.compactions_failed += 1;
            return Ok(());
        }
        let header = format!(
            "first={} last={} branch={} bytes={}",
            first.get(),
            last.get(),
            self.branch,
            bytes
        );
        let mut payload = header.into_bytes();
        payload.push(b'\n');
        payload.extend_from_slice(&summary);
        match self.append_custom(COMPACTION_SCHEMA, payload) {
            Ok(()) => {
                self.compactor
                    .as_mut()
                    .expect("attached above")
                    .covered_through = Some(last);
                report.compactions_done += 1;
                Ok(())
            }
            Err(_) => {
                report.compactions_failed += 1;
                Ok(())
            }
        }
    }

    /// Quota halt: the refused call journaled nothing. Journal a
    /// `quota-halted` marker when it still fits; when even the marker
    /// is over budget, commit the tail unmarked WITHOUT advancing the
    /// turn number, so restart reuses it instead of slipping.
    fn end_turn_quota_halt(&mut self, report: &mut RunReport) -> Result<(), WriterError> {
        let payload = format!("turn={} outcome=quota-halted", self.next_turn);
        match self.append_custom(TURN_MARKER_SCHEMA, payload.into_bytes()) {
            Ok(()) => {
                self.writer.commit()?;
                self.next_turn += 1;
                report.turns_completed += 1;
                Ok(())
            }
            Err(WriterError::QuotaExceeded { .. }) => self.writer.commit().map(|_| ()),
            Err(error) => Err(error),
        }
    }

    /// Approval → admission → dispatch → executor → settlement for one
    /// call. Denials journal nothing; journal failures surface as
    /// `SettledAs::Unknown` exactly when the admission contract holds
    /// the call unknown, and halt the run loudly otherwise (a refused
    /// loop-built frame is a loop bug, not a call standing).
    fn dispatch_call(
        &mut self,
        id: &str,
        name: &str,
        args: &[u8],
        live: &mut dyn FnMut() -> bool,
    ) -> Result<SettledAs, DispatchHalt> {
        let call_id =
            CallId::new(id).map_err(|_| DispatchHalt::Writer(WriterError::InvalidMetadata))?;
        if self.gate.check(name, args).is_err() {
            return Ok(SettledAs::Denied);
        }
        if self.cancelled() {
            // Cancelled before admission: nothing journaled, nothing to
            // settle; the caller closes the turn as cancelled.
            return Ok(SettledAs::Skipped);
        }
        let intent = self.intent_frame(&call_id, name)?;
        let token = match self.writer.admit_call(
            call_id.clone(),
            self.branch.clone(),
            intent.len() as u64,
            self.config.admission,
        ) {
            Ok(token) => token,
            Err(WriterError::QuotaExceeded { .. }) => return Err(DispatchHalt::Quota),
            Err(error) => return Err(DispatchHalt::Writer(error)),
        };
        if self.cancelled() {
            return self.settle_cancelled(&call_id);
        }
        if let Err(error) = self.writer.dispatch_intent(&token, &intent) {
            if self.writer.unknown_calls().contains(&call_id) {
                return Ok(SettledAs::Unknown);
            }
            return Err(DispatchHalt::Writer(error));
        }
        self.sync_parent();
        let ctx = ExecutorCtx {
            cancel: Arc::clone(&self.cancel),
        };
        let executed = self.executor.execute_with_live(&ctx, name, args, live);
        if self.cancelled() {
            return self.settle_cancelled(&call_id);
        }
        match executed {
            Ok(output) => {
                if output.len() as u64 > self.config.admission.max_output_bytes {
                    // Oversize output fails closed: nothing journaled for
                    // the output, call closed as Failed (EVE-12).
                    self.writer
                        .fail_call(&token, self.branch.clone(), b"output over bound")
                        .map_err(DispatchHalt::Writer)?;
                    Ok(SettledAs::Failed)
                } else {
                    let output_frame = self.output_frame(&call_id, &output)?;
                    match self.writer.settle_output(&token, &output_frame) {
                        Ok(_) => {
                            self.sync_parent();
                            match self.writer.settle_terminal(
                                &token,
                                self.branch.clone(),
                                CallOutcome::Settled,
                                b"ok",
                            ) {
                                Ok(_) => Ok(SettledAs::Settled),
                                // Mirror the dispatch arm: Unknown exactly
                                // when the admission contract holds the
                                // call unknown; anything else is a loop bug
                                // (refused loop-built frame) and halts loud.
                                Err(_) if self.writer.unknown_calls().contains(&call_id) => {
                                    Ok(SettledAs::Unknown)
                                }
                                Err(error) => Err(DispatchHalt::Writer(error)),
                            }
                        }
                        // Oversize is unreachable (pre-checked above); any
                        // other failure ran the effect without a durable
                        // output record: honestly unknown.
                        Err(_) => Ok(SettledAs::Unknown),
                    }
                }
            }
            Err(ToolError::Failed(report_bytes)) => {
                let reason = truncate_reason(&report_bytes);
                match self.writer.fail_call(&token, self.branch.clone(), &reason) {
                    Ok(_) => Ok(SettledAs::Failed),
                    Err(_) => Ok(SettledAs::Unknown),
                }
            }
            Err(ToolError::Unavailable(_)) => {
                match self
                    .writer
                    .fail_call(&token, self.branch.clone(), b"tool unavailable")
                {
                    Ok(_) => Ok(SettledAs::Failed),
                    Err(_) => Ok(SettledAs::Unknown),
                }
            }
        }
    }

    /// Cancellation with an admitted call in flight: flip to Unknown
    /// without journaling intent, then persist the Unknown terminal
    /// (EVE-17 pattern, in-process). Also stops the scripted stream.
    fn settle_cancelled(&mut self, call: &CallId) -> Result<SettledAs, DispatchHalt> {
        self.writer
            .abandon_unknown(call)
            .map_err(DispatchHalt::Writer)?;
        self.writer
            .settle_unknown(call, b"cancelled")
            .map_err(DispatchHalt::Writer)?;
        self.sync_parent();
        self.provider.cancel();
        Ok(SettledAs::Unknown)
    }

    /// Next dense sequence, read live from the writer: the journal is
    /// the single source of truth, so internally-consumed sequences
    /// (core-built terminal frames) can never slip the loop's cursor.
    /// Nothing is consumed by peeking; a refused frame burns nothing.
    /// The next sequence the journal will accept.
    ///
    /// Read the *written* high water, not the durable one: a call's intent
    /// frame is appended and not yet synced when the output frame is built, so
    /// the durable mark still pointed at the frame before it and the output
    /// was handed a sequence the intent had already used. The writer refused
    /// it as a non-dense sequence, and an approval the operator had just
    /// granted died with `turn failed` instead of running the call.
    fn peek_sequence(&self) -> Result<Sequence, WriterError> {
        match self.written_high_water() {
            None => Ok(Sequence::FIRST),
            Some(high) => high.next().map_err(|_| {
                WriterError::Journal(eve_core::journal::JournalError::SequenceExhausted)
            }),
        }
    }

    fn written_high_water(&self) -> Option<Sequence> {
        self.writer
            .written_high_water()
            .or_else(|| self.writer.high_water())
    }

    /// Re-chains ancestry after a successful journal mutation.
    fn sync_parent(&mut self) {
        self.parent = self.written_high_water();
    }

    /// Appends one envelope frame with dense loop-tracked sequencing.
    fn append_frame(
        &mut self,
        kind: EventKind,
        call: Option<CallId>,
        payload: Vec<u8>,
    ) -> Result<(), WriterError> {
        let sequence = self.peek_sequence()?;
        let event = EventEnvelope {
            session: self.session.clone(),
            branch: self.branch.clone(),
            sequence,
            parent: self.parent,
            kind,
            call,
            plugin: None,
            schema: SchemaVersion::V0,
            payload,
        };
        let raw = encode_envelope(&event).into_bytes();
        self.writer.append(&raw)?;
        self.sync_parent();
        Ok(())
    }

    /// Journals a host-side note (the user's submitted line) as a
    /// loop-owned `Custom` frame under [`USER_NOTE_SCHEMA`]. Notes are
    /// transcript facts journaled before the turn they prompt, so
    /// replay orders user-before-assistant. Journal-first: callers
    /// abort the submit when this fails rather than painting lines
    /// the journal cannot prove.
    pub fn append_note(&mut self, payload: &[u8]) -> Result<(), WriterError> {
        self.append_custom(USER_NOTE_SCHEMA, payload.to_vec())
    }

    /// Journals a message that arrived from outside the session — a
    /// supervisor's steer, carried in the session's inbox.
    ///
    /// The note carries the message's **token** as well as its text:
    /// the token is the receipt. A session that restarts reads the
    /// journal, learns which tokens it has already delivered, and does
    /// not deliver them twice — while a message that was never
    /// delivered is still owed, because nothing in the journal says
    /// otherwise.
    ///
    /// The payload is the schema, the token, and then the text: the
    /// token has no newline in it, so the text is the rest of the
    /// frame.
    pub fn append_steer_note(&mut self, token: &str, text: &str) -> Result<(), WriterError> {
        let payload = format!("{token}\n{text}");
        self.append_custom(STEER_NOTE_SCHEMA, payload.into_bytes())
    }

    fn append_custom(&mut self, schema: &str, payload: Vec<u8>) -> Result<(), WriterError> {
        let mut tagged = schema.as_bytes().to_vec();
        tagged.push(b'\n');
        tagged.extend_from_slice(&payload);
        let sequence = self.peek_sequence()?;
        let event = EventEnvelope {
            session: self.session.clone(),
            branch: self.branch.clone(),
            sequence,
            parent: self.parent,
            kind: EventKind::Custom,
            call: None,
            plugin: Some(PluginId::new(LOOP_PLUGIN).expect("loop plugin id is valid")),
            schema: SchemaVersion::V0,
            payload: tagged,
        };
        let raw = encode_envelope(&event).into_bytes();
        self.writer.append(&raw)?;
        self.sync_parent();
        Ok(())
    }

    fn intent_frame(&self, call: &CallId, tool: &str) -> Result<Vec<u8>, DispatchHalt> {
        let sequence = self.peek_sequence().map_err(DispatchHalt::Writer)?;
        let event = EventEnvelope {
            session: self.session.clone(),
            branch: self.branch.clone(),
            sequence,
            parent: self.parent,
            kind: EventKind::CallAdmitted,
            call: Some(call.clone()),
            plugin: None,
            schema: SchemaVersion::V0,
            payload: format!("tool={tool}").into_bytes(),
        };
        Ok(encode_envelope(&event).into_bytes())
    }

    fn output_frame(&self, call: &CallId, output: &[u8]) -> Result<Vec<u8>, DispatchHalt> {
        let sequence = self.peek_sequence().map_err(DispatchHalt::Writer)?;
        let event = EventEnvelope {
            session: self.session.clone(),
            branch: self.branch.clone(),
            sequence,
            parent: self.parent,
            kind: EventKind::Message,
            call: Some(call.clone()),
            plugin: None,
            schema: SchemaVersion::V0,
            payload: output.to_vec(),
        };
        Ok(encode_envelope(&event).into_bytes())
    }
}

/// Counts durable `eve/loop-turn-v0` markers via a read-only replay.
/// Crash tails contribute no marker, so numbering resumes exactly.
fn count_turn_markers(writer: &mut LockedSegmentWriter) -> Result<u32, WriterError> {
    let mut count: u32 = 0;
    writer.replay(|item| {
        if let ReplayItem::Record(record) = item {
            let event = record.event();
            if event.kind == EventKind::Custom && is_turn_marker(&event.payload) {
                count = count.saturating_add(1);
            }
        }
        true
    })?;
    Ok(count)
}

/// Compaction summaries are `"<schema>\nfirst=<a> last=<b> branch=<id> bytes=<n>\n<summary>"`.
fn is_compact_summary(payload: &[u8]) -> bool {
    payload
        .strip_prefix(COMPACTION_SCHEMA.as_bytes())
        .and_then(|body| body.strip_prefix(b"\n"))
        .is_some()
}

/// Highest covered sequence from a summary payload, or `None` when the
/// header does not parse: a malformed summary never fails the scan, it
/// just cannot suppress re-coverage (still honest — the journal is
/// intact either way).
fn parse_compact_last(payload: &[u8]) -> Option<Sequence> {
    let body = payload
        .strip_prefix(COMPACTION_SCHEMA.as_bytes())?
        .strip_prefix(b"\n")?;
    let header = body.split(|b| *b == b'\n').next()?;
    let text = core::str::from_utf8(header).ok()?;
    for field in text.split(' ') {
        if let Some(value) = field.strip_prefix("last=") {
            let last = value.parse::<u64>().ok()?;
            return Sequence::new(last).ok();
        }
    }
    None
}

/// Turn-marker payloads are `"<schema>\nturn=<N> outcome=<word>"`.
fn is_turn_marker(payload: &[u8]) -> bool {
    payload
        .strip_prefix(TURN_MARKER_SCHEMA.as_bytes())
        .and_then(|body| body.strip_prefix(b"\n"))
        .is_some_and(|body| parse_turn_marker(body).is_some())
}

fn parse_turn_marker(body: &[u8]) -> Option<(u32, TurnOutcome)> {
    let text = core::str::from_utf8(body).ok()?;
    let (turn_part, outcome_part) = text.split_once(' ')?;
    let turn = turn_part.strip_prefix("turn=")?.parse::<u32>().ok()?;
    let outcome = TurnOutcome::parse(outcome_part.strip_prefix("outcome=")?)?;
    Some((turn, outcome))
}

/// Per-call settlement standing for the run report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SettledAs {
    Settled,
    Failed,
    Denied,
    Unknown,
    /// Cancelled before admission: nothing journaled, no counter moves.
    Skipped,
}

/// Run-halting dispatch failures. Anything else is a per-call standing.
#[derive(Debug)]
enum DispatchHalt {
    Quota,
    Writer(WriterError),
}

/// Terminal reasons are bounded (EVE-12); tool reports are truncated
/// to fit rather than failing the failure record.
fn truncate_reason(report: &[u8]) -> Vec<u8> {
    const MAX_REASON: usize = 200;
    const ELLIPSIS: &[u8] = b"...";
    if report.len() <= MAX_REASON {
        return report.to_vec();
    }
    let mut out = report[..MAX_REASON - ELLIPSIS.len()].to_vec();
    out.extend_from_slice(ELLIPSIS);
    out
}
