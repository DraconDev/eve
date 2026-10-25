//! EVE-36 bounded context: oversized input, branch context, failed
//! compaction, resume provenance, and journal-intact proofs. Scripted
//! provider/executor, no sleeps: every claim is proven by journal replay.

use eve_core::context::{ContextBudget, ContextEvent};
use eve_core::journal::ReplayItem;
use eve_core::quota::QuotaConfig;
use eve_core::segments::{AdmissionConfig, LockedSegmentWriter, SegmentConfig};
use eve_core::writer::WriteMode;
use eve_core::{BranchId, EventKind, SessionId};
use eve_loop::{
    AgentLoop, CompactPolicy, ExecutorCtx, LoopConfig, Provider, ProviderEvent, RunOutcome,
    SummaryKind, ToolError, ToolExecutor, COMPACTION_SCHEMA,
};
use eve_plugin_api::approval::{ApprovalPolicy, PolicyRule, ToolCatalog};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};

fn session() -> SessionId {
    SessionId::new("s-compact").unwrap()
}

fn branch(name: &str) -> BranchId {
    BranchId::new(name).unwrap()
}

fn catalog() -> ToolCatalog {
    ToolCatalog::build(&eve_plugin_api::registry::Registry::new(), vec![])
        .expect("empty catalog builds")
}

#[derive(Debug)]
struct ScriptedProvider {
    events: VecDeque<ProviderEvent>,
}

impl ScriptedProvider {
    fn new(events: Vec<ProviderEvent>) -> Self {
        Self {
            events: events.into(),
        }
    }
}

impl Provider for ScriptedProvider {
    fn poll(&mut self, _now_ms: u64) -> ProviderEvent {
        self.events.pop_front().unwrap_or(ProviderEvent::RunEnd)
    }

    fn cancel(&mut self) {}
}

#[derive(Debug)]
struct ScriptedExecutor;
impl ToolExecutor for ScriptedExecutor {
    fn execute(
        &mut self,
        _ctx: &ExecutorCtx,
        _name: &str,
        _args: &[u8],
    ) -> Result<Vec<u8>, ToolError> {
        Err(ToolError::Unavailable("not scripted"))
    }
}

/// Policy that journals a fixed summary and records what it covered.
#[derive(Debug, Default)]
struct ScriptPolicy {
    covered: Vec<Vec<u64>>,
}

impl CompactPolicy for ScriptPolicy {
    fn kind(&self) -> SummaryKind {
        SummaryKind::Account
    }

    fn summarize(
        &mut self,
        covered: &[ContextEvent],
        _detail: &[u8],
        _previous: &[u8],
    ) -> Result<Vec<u8>, String> {
        self.covered
            .push(covered.iter().map(|e| e.sequence.get()).collect());
        Ok(b"covered history summarized".to_vec())
    }
}

/// Policy that always fails: compaction must never block the loop.
#[derive(Debug, Default)]
struct FailPolicy;

impl CompactPolicy for FailPolicy {
    fn kind(&self) -> SummaryKind {
        SummaryKind::Account
    }

    fn summarize(
        &mut self,
        _covered: &[ContextEvent],
        _detail: &[u8],
        _previous: &[u8],
    ) -> Result<Vec<u8>, String> {
        Err("hook down".to_string())
    }
}

/// Policy returning an oversize summary: must fail closed, never a
/// truncated provenance claim.
#[derive(Debug, Default)]
struct BigPolicy;

impl CompactPolicy for BigPolicy {
    fn kind(&self) -> SummaryKind {
        SummaryKind::Account
    }

    fn summarize(
        &mut self,
        _covered: &[ContextEvent],
        _detail: &[u8],
        _previous: &[u8],
    ) -> Result<Vec<u8>, String> {
        Ok(vec![b'x'; 4096])
    }
}

fn root(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "eve36-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).unwrap();
    root
}

fn open_loop(
    set_dir: &Path,
    branch: BranchId,
    budget: u64,
    policy: Box<dyn CompactPolicy>,
    provider: ScriptedProvider,
) -> AgentLoop<ScriptedProvider, ScriptedExecutor> {
    AgentLoop::open(
        set_dir,
        session(),
        branch,
        SegmentConfig {
            max_segment_bytes: 1 << 20,
        },
        QuotaConfig {
            budget_bytes: 1 << 20,
        },
        catalog(),
        ApprovalPolicy::new(PolicyRule::Allow),
        LoopConfig {
            max_turns: 16,
            max_turn_bytes: 1 << 20,
            admission: AdmissionConfig {
                max_output_bytes: 1024,
            },
        },
        ScriptedExecutor,
        provider,
    )
    .expect("loop opens")
    .with_compaction(ContextBudget { max_bytes: budget }, policy)
    .expect("compaction attaches")
}

fn turns(words: &[&[u8]]) -> ScriptedProvider {
    let mut events = Vec::new();
    for word in words {
        events.push(ProviderEvent::TextChunk(word.to_vec()));
        events.push(ProviderEvent::TurnEnd);
    }
    events.push(ProviderEvent::RunEnd);
    ScriptedProvider::new(events)
}

/// Full history record: sequence, kind tag, branch, parent, payload.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Record {
    seq: u64,
    kind: String,
    branch: String,
    parent: Option<u64>,
    payload: Vec<u8>,
}

/// Full history oldest-first.
fn replay_all(set_dir: &Path) -> Vec<Record> {
    let (mut writer, _notice) = LockedSegmentWriter::create_or_recover_with_quota(
        set_dir,
        session(),
        WriteMode::Strict,
        SegmentConfig {
            max_segment_bytes: 1 << 20,
        },
        QuotaConfig {
            budget_bytes: 1 << 20,
        },
    )
    .expect("reopens");
    let mut out = Vec::new();
    writer
        .replay(|item| {
            if let ReplayItem::Record(record) = item {
                let event = record.event();
                let kind = match event.kind {
                    EventKind::Message => "message",
                    EventKind::CallAdmitted => "admitted",
                    EventKind::CallSettled => "settled",
                    EventKind::Usage => "usage",
                    EventKind::Custom => {
                        if event.payload.starts_with(COMPACTION_SCHEMA.as_bytes()) {
                            "summary"
                        } else {
                            "custom"
                        }
                    }
                };
                out.push(Record {
                    seq: event.sequence.get(),
                    kind: kind.to_string(),
                    branch: event.branch.to_string(),
                    parent: event.parent.map(|p| p.get()),
                    payload: event.payload.clone(),
                });
            }
            true
        })
        .expect("replay works");
    out
}

fn assert_dense_chain(records: &[Record]) {
    let seqs: Vec<u64> = records.iter().map(|r| r.seq).collect();
    let expected: Vec<u64> = (1..=records.len() as u64).collect();
    assert_eq!(seqs, expected, "sequences stay dense: {seqs:?}");
    assert_eq!(records[0].parent, None, "session root has no parent");
    for window in records.windows(2) {
        assert_eq!(
            window[1].parent,
            Some(window[0].seq),
            "parent chain intact across compaction"
        );
    }
}

#[test]
fn oversized_input_journals_whole_and_compacts() {
    let dir = root("oversize");
    let set_dir = dir.join("run.segments");
    let big = vec![b'z'; 500];
    let mut loopy = open_loop(
        &set_dir,
        branch("b"),
        16,
        Box::new(ScriptPolicy::default()),
        turns(&[b"small", &big]),
    );
    let report = loopy.run(0).expect("run completes");
    assert_eq!(report.outcome, Some(RunOutcome::Completed));
    assert_eq!(report.turns_completed, 2);
    assert_eq!(
        report.compactions_done, 1,
        "the dropped prefix compacts once"
    );
    assert_eq!(report.compactions_failed, 0);
    drop(loopy);

    let records = replay_all(&set_dir);
    assert_dense_chain(&records);
    let kinds: Vec<&str> = records.iter().map(|r| r.kind.as_str()).collect();
    assert_eq!(
        kinds,
        vec!["message", "custom", "message", "custom", "summary"],
        "history only grows: text, markers, plus one summary"
    );
    let huge = records
        .iter()
        .find(|r| r.kind == "message" && r.payload.len() == 500)
        .expect("oversized input journaled whole, never truncated");
    assert_eq!(huge.payload.len(), 500);
}

#[test]
fn failed_compaction_completes_with_history_intact() {
    let dir = root("fail");
    let set_dir = dir.join("run.segments");
    let mut loopy = open_loop(
        &set_dir,
        branch("b"),
        16,
        Box::new(FailPolicy),
        turns(&[b"one", b"two", b"three"]),
    );
    let report = loopy.run(0).expect("run completes despite hook failure");
    assert_eq!(report.outcome, Some(RunOutcome::Completed));
    assert_eq!(report.turns_completed, 3);
    assert_eq!(report.compactions_done, 0, "nothing journaled on failure");
    // First turn is root-plus-marker (all protected, nothing drops);
    // every later turn drops its text and calls the failing hook.
    assert_eq!(report.compactions_failed, 2);
    drop(loopy);

    let records = replay_all(&set_dir);
    assert_dense_chain(&records);
    assert!(
        !records.iter().any(|r| r.kind == "summary"),
        "failed hooks journal no summaries"
    );
    assert_eq!(
        records.len(),
        6,
        "three texts plus three markers, nothing else"
    );
}

#[test]
fn oversize_summary_fails_closed() {
    let dir = root("bigsummary");
    let set_dir = dir.join("run.segments");
    let mut loopy = open_loop(
        &set_dir,
        branch("b"),
        16,
        Box::new(BigPolicy),
        turns(&[b"one", b"two"]),
    );
    let report = loopy.run(0).expect("run completes");
    assert_eq!(report.outcome, Some(RunOutcome::Completed));
    assert_eq!(
        report.compactions_done, 0,
        "oversize summary never journals"
    );
    assert_eq!(report.compactions_failed, 1);
    drop(loopy);

    let records = replay_all(&set_dir);
    assert_dense_chain(&records);
    assert!(
        !records.iter().any(|r| r.kind == "summary"),
        "no truncated provenance claim"
    );
}

fn summary_ranges(records: &[Record]) -> Vec<(u64, u64)> {
    let mut ranges = Vec::new();
    for record in records {
        if record.kind == "summary" {
            let text = std::str::from_utf8(&record.payload).expect("summary is text");
            let header = text.lines().nth(1).expect("summary has a header");
            let (mut first, mut last) = (0, 0);
            for field in header.split(' ') {
                if let Some(v) = field.strip_prefix("first=") {
                    first = v.parse().expect("first parses");
                }
                if let Some(v) = field.strip_prefix("last=") {
                    last = v.parse().expect("last parses");
                }
            }
            ranges.push((first, last));
        }
    }
    ranges
}

#[test]
fn resume_suppresses_recompaction_of_provenanced_range() {
    let dir = root("resume");
    let set_dir = dir.join("run.segments");
    let mut loop1 = open_loop(
        &set_dir,
        branch("b"),
        16,
        Box::new(ScriptPolicy::default()),
        turns(&[b"one", b"two"]),
    );
    let report = loop1.run(0).expect("first run completes");
    assert_eq!(report.compactions_done, 1);
    drop(loop1);

    let mut loop2 = open_loop(
        &set_dir,
        branch("b"),
        16,
        Box::new(ScriptPolicy::default()),
        turns(&[b"three"]),
    );
    let report = loop2.run(0).expect("resume completes");
    assert_eq!(report.outcome, Some(RunOutcome::Completed));
    assert_eq!(
        report.compactions_done, 1,
        "only the new dropped prefix compacts"
    );
    drop(loop2);

    let records = replay_all(&set_dir);
    assert_dense_chain(&records);
    let ranges = summary_ranges(&records);
    assert_eq!(ranges.len(), 2, "exactly two summaries journaled");
    assert!(
        ranges[0].1 < ranges[1].0,
        "provenanced range never re-covered: {ranges:?}"
    );
}

/// Policy that records the summary it was handed and writes one that
/// carries it forward.
#[derive(Debug, Clone, Default)]
struct CarryPolicy {
    seen: std::rc::Rc<std::cell::RefCell<Vec<Vec<u8>>>>,
}

impl CompactPolicy for CarryPolicy {
    fn kind(&self) -> SummaryKind {
        SummaryKind::Account
    }

    fn summarize(
        &mut self,
        _covered: &[ContextEvent],
        _detail: &[u8],
        previous: &[u8],
    ) -> Result<Vec<u8>, String> {
        self.seen.borrow_mut().push(previous.to_vec());
        let mut summary = b"account: ".to_vec();
        summary.extend_from_slice(previous);
        Ok(summary)
    }
}

/// The summary so far is handed to the policy, so the account grows
/// instead of restarting.
///
/// Each pass covers only the slice that fell out this time. A policy
/// that writes prose has to be given the earlier summary, or the
/// summary describes one turn instead of the session.
#[test]
fn the_previous_summary_is_handed_to_the_policy() {
    let dir = root("carry");
    let set_dir = dir.join("run.segments");
    let seen: std::rc::Rc<std::cell::RefCell<Vec<Vec<u8>>>> =
        std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let mut loop1 = open_loop(
        &set_dir,
        branch("b"),
        16,
        Box::new(CarryPolicy {
            seen: std::rc::Rc::clone(&seen),
        }),
        turns(&[b"one", b"two"]),
    );
    let report = loop1.run(0).expect("first run completes");
    assert_eq!(report.compactions_done, 1, "the first pass compacts");
    drop(loop1);

    let mut loop2 = open_loop(
        &set_dir,
        branch("b"),
        16,
        Box::new(CarryPolicy {
            seen: std::rc::Rc::clone(&seen),
        }),
        turns(&[b"three"]),
    );
    let report = loop2.run(0).expect("resume completes");
    assert_eq!(report.compactions_done, 1, "the second pass compacts");
    drop(loop2);

    let seen = seen.borrow();
    assert_eq!(seen.len(), 2, "the policy was asked twice: {seen:?}");
    assert!(
        seen[0].is_empty(),
        "the first pass has no summary to carry: {seen:?}"
    );
    assert!(
        seen[1].starts_with(b"account: "),
        "the second pass is handed the first summary: {seen:?}"
    );
}

/// A resumed session's policy is handed the summary the journal kept.
///
/// The account is durable: a session that restarts does not restart the
/// story, it continues it.
#[test]
fn a_resumed_policy_is_handed_the_journalled_summary() {
    let dir = root("carry-resume");
    let set_dir = dir.join("run.segments");
    let seen: std::rc::Rc<std::cell::RefCell<Vec<Vec<u8>>>> =
        std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let mut loop1 = open_loop(
        &set_dir,
        branch("b"),
        16,
        Box::new(CarryPolicy {
            seen: std::rc::Rc::clone(&seen),
        }),
        turns(&[b"one", b"two"]),
    );
    let report = loop1.run(0).expect("first run completes");
    assert_eq!(report.compactions_done, 1, "the first pass compacts");
    drop(loop1);

    let mut loop2 = open_loop(
        &set_dir,
        branch("b"),
        16,
        Box::new(CarryPolicy {
            seen: std::rc::Rc::clone(&seen),
        }),
        turns(&[b"three"]),
    );
    let report = loop2.run(0).expect("resume completes");
    assert_eq!(report.compactions_done, 1, "the resumed pass compacts");
    drop(loop2);

    let seen = seen.borrow();
    let last = seen.last().expect("the policy was asked");
    assert!(
        last.starts_with(b"account: "),
        "the resumed policy was handed the journalled summary: {seen:?}"
    );
}

/// Policy that writes a ledger: a coverage record, not an account.
#[derive(Debug, Clone, Default)]
struct LedgerPolicy {
    seen: std::rc::Rc<std::cell::RefCell<Vec<Vec<u8>>>>,
}

impl CompactPolicy for LedgerPolicy {
    fn kind(&self) -> SummaryKind {
        SummaryKind::Ledger
    }

    fn summarize(
        &mut self,
        _covered: &[ContextEvent],
        _detail: &[u8],
        previous: &[u8],
    ) -> Result<Vec<u8>, String> {
        self.seen.borrow_mut().push(previous.to_vec());
        Ok(b"ledger: nothing said".to_vec())
    }
}

/// A ledger is not carried forward.
///
/// It says how much was elided and nothing about what, so there is
/// nothing in it to carry: the next account starts from the history,
/// not from a count.
#[test]
fn a_ledger_is_not_carried_forward() {
    let dir = root("ledger-carry");
    let set_dir = dir.join("run.segments");
    let seen: std::rc::Rc<std::cell::RefCell<Vec<Vec<u8>>>> =
        std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let mut loop1 = open_loop(
        &set_dir,
        branch("b"),
        16,
        Box::new(LedgerPolicy {
            seen: std::rc::Rc::clone(&seen),
        }),
        turns(&[b"one", b"two"]),
    );
    let report = loop1.run(0).expect("first run completes");
    assert_eq!(report.compactions_done, 1, "the first pass compacts");
    drop(loop1);

    let mut loop2 = open_loop(
        &set_dir,
        branch("b"),
        16,
        Box::new(LedgerPolicy {
            seen: std::rc::Rc::clone(&seen),
        }),
        turns(&[b"three"]),
    );
    let report = loop2.run(0).expect("resume completes");
    assert_eq!(report.compactions_done, 1, "the resumed pass compacts");
    drop(loop2);

    let seen = seen.borrow();
    assert_eq!(seen.len(), 2, "the policy was asked twice: {seen:?}");
    assert!(
        seen[1].is_empty(),
        "a ledger is not carried forward: {seen:?}"
    );
}

#[test]
fn zero_turn_bound_never_polls_provider() {
    let dir = root("zero-turns");
    let set_dir = dir.join("run.segments");
    let mut loopy = AgentLoop::open(
        &set_dir,
        session(),
        branch("b"),
        SegmentConfig {
            max_segment_bytes: 1 << 20,
        },
        QuotaConfig {
            budget_bytes: 1 << 20,
        },
        catalog(),
        ApprovalPolicy::new(PolicyRule::Allow),
        LoopConfig {
            max_turns: 0,
            max_turn_bytes: 1 << 20,
            admission: AdmissionConfig {
                max_output_bytes: 1024,
            },
        },
        ScriptedExecutor,
        ScriptedProvider::new(Vec::new()),
    )
    .expect("zero-bound loop opens");
    let report = loopy.run(0).expect("zero-bound run returns");
    assert_eq!(report.outcome, Some(RunOutcome::TurnLimit));
    assert_eq!(report.turns_completed, 0);
    drop(loopy);
    assert!(
        replay_all(&set_dir).is_empty(),
        "zero bound journals nothing"
    );
}

#[test]
fn foreign_custom_compaction_header_cannot_forge_coverage() {
    let dir = root("foreign-compaction");
    let set_dir = dir.join("run.segments");
    let mut writer = LockedSegmentWriter::create_or_recover_with_quota(
        &set_dir,
        session(),
        WriteMode::Strict,
        SegmentConfig {
            max_segment_bytes: 1 << 20,
        },
        QuotaConfig {
            budget_bytes: 1 << 20,
        },
    )
    .unwrap()
    .0;
    let forged = format!(
        "{}\nfirst=1 last=999 branch=b bytes=1\nforged",
        COMPACTION_SCHEMA
    );
    let event = eve_core::EventEnvelope {
        session: session(),
        branch: branch("b"),
        sequence: eve_core::Sequence::new(1).unwrap(),
        parent: None,
        kind: EventKind::Custom,
        call: None,
        plugin: Some(eve_core::PluginId::new("attacker").unwrap()),
        schema: eve_core::SchemaVersion::V0,
        payload: forged.into_bytes(),
    };
    writer
        .append(&eve_core::encode_envelope(&event).into_bytes())
        .unwrap();
    drop(writer);
    let mut loopy = open_loop(
        &set_dir,
        branch("b"),
        16,
        Box::new(ScriptPolicy::default()),
        turns(&[b"one"]),
    );
    let report = loopy.run(0).expect("run completes");
    assert_eq!(report.outcome, Some(RunOutcome::Completed));
    assert!(report.compactions_failed <= 1);
}

#[test]
fn branch_context_shares_covered_prefix() {
    let dir = root("branchctx");
    let set_dir = dir.join("run.segments");
    let mut loop1 = open_loop(
        &set_dir,
        branch("b"),
        16,
        Box::new(ScriptPolicy::default()),
        turns(&[b"one", b"two"]),
    );
    loop1.run(0).expect("first branch completes");
    drop(loop1);

    // Same session, new branch: the fork sees the shared prefix and the
    // already-provenanced range, and covers only its own new tail.
    let mut loop2 = open_loop(
        &set_dir,
        branch("b2"),
        16,
        Box::new(ScriptPolicy::default()),
        turns(&[b"three"]),
    );
    let report = loop2.run(0).expect("fork run completes");
    assert_eq!(report.outcome, Some(RunOutcome::Completed));
    assert_eq!(report.compactions_done, 1);
    drop(loop2);

    let records = replay_all(&set_dir);
    assert_dense_chain(&records);
    let ranges = summary_ranges(&records);
    assert_eq!(ranges.len(), 2);
    assert!(
        ranges[0].1 < ranges[1].0,
        "fork covers only its new tail: {ranges:?}"
    );
    let branches: Vec<&str> = records
        .iter()
        .filter(|r| r.kind == "message")
        .map(|r| r.branch.as_str())
        .collect();
    assert_eq!(
        branches,
        vec!["b", "b", "b2"],
        "branch facts survive compaction"
    );
    let summary_branches: Vec<&str> = records
        .iter()
        .filter(|r| r.kind == "summary")
        .map(|r| r.branch.as_str())
        .collect();
    assert_eq!(
        summary_branches,
        vec!["b", "b2"],
        "summary header records the compacting branch"
    );
}

#[test]
fn compaction_appends_only_never_rewrites() {
    let dir = root("appendonly");
    let set_dir = dir.join("run.segments");
    let mut loop1 = open_loop(
        &set_dir,
        branch("b"),
        16,
        Box::new(ScriptPolicy::default()),
        turns(&[b"one"]),
    );
    loop1.run(0).expect("first turn completes");
    drop(loop1);
    let before = replay_all(&set_dir);
    assert_eq!(before.len(), 2, "root plus marker before any compaction");

    let mut loop2 = open_loop(
        &set_dir,
        branch("b"),
        16,
        Box::new(ScriptPolicy::default()),
        turns(&[b"two", b"three"]),
    );
    loop2.run(0).expect("compacting run completes");
    drop(loop2);

    let after = replay_all(&set_dir);
    assert_dense_chain(&after);
    assert_eq!(
        &after[..before.len()],
        &before[..],
        "compaction never rewrites: the durable prefix is byte-identical"
    );
    assert!(after.len() > before.len(), "the journal only grows");
}

/// On-demand pass (`/compact`): with history over budget, one
/// `compact_now` journals exactly one summary through the hook and
/// reports it; a second pass with everything covered is a no-op.
#[test]
fn compact_now_summarizes_on_demand() {
    let dir = root("now");
    let set_dir = dir.join("segments");
    let big: Vec<u8> = vec![b'x'; 400];
    let words: Vec<&[u8]> = vec![&big; 8];
    let mut agent_loop = open_loop(
        &set_dir,
        branch("b"),
        512,
        Box::new(ScriptPolicy::default()),
        turns(&words),
    );
    let report = agent_loop.run(0).expect("turns complete");
    let first = agent_loop.compact_now().expect("on-demand pass runs");
    assert_eq!(first.done, 1, "one summary journaled: {first:?}");
    assert_eq!(first.failed, 0);
    let second = agent_loop.compact_now().expect("second pass runs");
    assert_eq!(
        second.done, 0,
        "covered history never re-compacts: {second:?}"
    );
    let auto = report.compactions_done;
    drop(agent_loop);
    let records = replay_all(&set_dir);
    let summaries = records
        .iter()
        .filter(|record| {
            // The harness tags compaction summaries distinctly.
            record.kind == "summary"
                && record
                    .payload
                    .starts_with(eve_loop::COMPACTION_SCHEMA.as_bytes())
        })
        .count();
    assert_eq!(
        summaries,
        (auto + 1) as usize,
        "auto passes plus exactly one on-demand summary"
    );
}

/// Records the exact candidate set the compactor hands it, so a test can
/// compare what was summarized against what the header claims. The
/// journalled header is the compactor's *word*; this is its evidence.
#[derive(Debug, Clone, Default)]
struct RecordingPolicy {
    seen: std::rc::Rc<std::cell::RefCell<Vec<Vec<u64>>>>,
}

impl CompactPolicy for RecordingPolicy {
    fn kind(&self) -> SummaryKind {
        SummaryKind::Account
    }

    fn summarize(
        &mut self,
        covered: &[ContextEvent],
        _detail: &[u8],
        _previous: &[u8],
    ) -> Result<Vec<u8>, String> {
        self.seen
            .borrow_mut()
            .push(covered.iter().map(|e| e.sequence.get()).collect());
        Ok(b"covered history summarized".to_vec())
    }
}

/// The summary-header section records a **defect**, not a guarantee:
/// `first..=last` is the min and max of the summarized set, so when the
/// selection admits a hole the header describes a range the summary
/// never covered — "the header claims `first=2 last=4` — covering
/// sequence 3, which was in the view and was never summarized".
///
/// No fixture could produce that shape. Every compaction fixture here
/// floods one *newest* oversized event, so the admitted set is a true
/// suffix, the candidates are contiguous, and `first == last - 1` by
/// accident. The documented hole was therefore invisible: a change that
/// made the walk admit holes would have shipped without contradicting
/// anything in the suite, and a change that fixed the walk would have
/// left the doc lying in the other direction.
///
/// This is a characterisation test of that documented state, not an
/// endorsement: it pins the numbers the doc quotes, so **fixing the
/// selection walk has to update this test and the doc together** — which
/// is what the doc itself asks for ("recording it here so the two are not
/// read as independent"). The selection *policy* stays unpinned on
/// purpose; `context_window.rs` in `eve-core` documents that the walk is
/// an open decision, and this test only pins what the compactor does with
/// whatever the walk returns.
#[test]
fn a_hole_in_the_view_yields_a_non_contiguous_summary_header() {
    let big = vec![b'z'; 500];
    // One turn, four text records: small, big, small, big. Sequence 1 is
    // protected (the session root's own slot) and the turn marker is
    // protected, so the only records the budget can turn away are the
    // two 500-byte texts — and the small text between them is admitted
    // behind the first one, which is the hole.
    let scripted = |words: Vec<Vec<u8>>| {
        let mut events: Vec<ProviderEvent> =
            words.into_iter().map(ProviderEvent::TextChunk).collect();
        events.push(ProviderEvent::TurnEnd);
        events.push(ProviderEvent::RunEnd);
        ScriptedProvider::new(events)
    };
    let history = vec![b"tiny".to_vec(), big.clone(), b"tiny".to_vec(), big.clone()];

    // Measure the real record sizes first: a budget of 1 MiB cannot drop
    // anything, so the probe run compacts nothing and leaves the history
    // exactly as the second run will see it.
    let probe_dir = root("hole-probe");
    let probe_set = probe_dir.join("run.segments");
    let mut probe = open_loop(
        &probe_set,
        branch("b"),
        1 << 20,
        Box::new(RecordingPolicy::default()),
        scripted(history.clone()),
    );
    let report = probe.run(0).expect("probe run completes");
    assert_eq!(
        report.compactions_done, 0,
        "an unreachable budget never compacts"
    );
    drop(probe);
    let probe_records = replay_all(&probe_set);
    let kinds: Vec<&str> = probe_records.iter().map(|r| r.kind.as_str()).collect();
    assert_eq!(
        kinds,
        vec!["message", "message", "message", "message", "custom"],
        "four texts and one turn marker: the fixture shape this defect needs"
    );
    // The budget that admits every record except the two oversized ones.
    let budget: u64 = probe_records
        .iter()
        .filter(|r| r.payload.len() != big.len())
        .map(|r| r.payload.len() as u64)
        .sum();
    assert!(
        budget < 500,
        "that budget cannot hold an oversized text, or the fixture is vacuous: {budget}"
    );

    let dir = root("hole");
    let set_dir = dir.join("run.segments");
    let policy = RecordingPolicy::default();
    let seen = policy.seen.clone();
    let mut loopy = open_loop(
        &set_dir,
        branch("b"),
        budget,
        Box::new(policy),
        scripted(history),
    );
    let report = loopy.run(0).expect("run completes");
    assert_eq!(report.outcome, Some(RunOutcome::Completed));
    assert_eq!(
        report.compactions_done, 1,
        "the dropped records compact once"
    );
    assert_eq!(report.compactions_failed, 0);
    drop(loopy);

    // What the compactor was actually handed: the two 500-byte records,
    // with the small record between them *not* among them.
    let summarized = seen.borrow().clone();
    assert_eq!(
        summarized,
        vec![vec![2, 4]],
        "the candidate set is the two oversized texts, and they are not contiguous"
    );

    // What it wrote: the min and max of that set, as the doc's header
    // promises.
    let records = replay_all(&set_dir);
    assert_dense_chain(&records);
    let ranges = summary_ranges(&records);
    assert_eq!(ranges, vec![(2, 4)], "the header claims 2..=4");

    // The defect, stated as the consequence: sequence 3 sits inside the
    // claimed range, was never summarized, and was in the view — the
    // "treated as already covered, so its facts could be dropped without
    // ever passing through a summary" case. The view membership is
    // recomputed from the same recorded sizes core was handed, so this
    // is measured rather than assumed.
    let events: Vec<ContextEvent> = records
        .iter()
        .filter(|r| r.kind != "summary")
        .map(|r| ContextEvent {
            sequence: eve_core::versioning::Sequence::new(r.seq).expect("recorded sequence"),
            branch: branch("b"),
            bytes: r.payload.len() as u64,
            // What `maybe_compact` protects: the session root's slot and
            // the turn marker.
            protected: r.seq == 1 || r.kind == "custom",
        })
        .collect();
    let in_view: Vec<u64> = ContextBudget { max_bytes: budget }
        .select(&events)
        .included
        .iter()
        .map(|e| e.sequence.get())
        .collect();
    assert!(
        in_view.contains(&3) && !summarized[0].contains(&3),
        "sequence 3 was in the view and was never summarized"
    );
    assert!(
        (2..=4).contains(&3) && !summarized[0].contains(&3),
        "and the header claims it anyway: first=2 last=4"
    );
}

/// Foreign-only drops never reach the hook: a large plugin-owned
/// custom entry outside the budget keeps `dropped_events >= 1` on
/// every turn, but no compaction pass may cover it, so the post-commit
/// pass must skip the second replay instead of walking the journal
/// twice per turn forever. FailPolicy makes any hook call observable
/// as a failure count. (Sequence 1 is force-protected in the walk,
/// so the dropped foreign entry sits at sequence 2 behind a small
/// sequence-1 entry while the turn text still fits the budget.)
#[test]
fn foreign_only_drops_never_reach_the_hook() {
    let dir = root("foreign-only-drops");
    let set_dir = dir.join("run.segments");
    let mut writer = LockedSegmentWriter::create_or_recover_with_quota(
        &set_dir,
        session(),
        WriteMode::Strict,
        SegmentConfig {
            max_segment_bytes: 1 << 20,
        },
        QuotaConfig {
            budget_bytes: 1 << 20,
        },
    )
    .unwrap()
    .0;
    let foreign = |sequence: u64, parent: Option<u64>, bytes: usize| eve_core::EventEnvelope {
        session: session(),
        branch: branch("b"),
        sequence: eve_core::Sequence::new(sequence).unwrap(),
        parent: parent.map(|seq| eve_core::Sequence::new(seq).unwrap()),
        kind: EventKind::Custom,
        call: None,
        plugin: Some(eve_core::PluginId::new("attacker").unwrap()),
        schema: eve_core::SchemaVersion::V0,
        payload: vec![b'f'; bytes],
    };
    writer
        .append(&eve_core::encode_envelope(&foreign(1, None, 10)).into_bytes())
        .unwrap();
    writer
        .append(&eve_core::encode_envelope(&foreign(2, Some(1), 200)).into_bytes())
        .unwrap();
    drop(writer);
    let mut loopy = open_loop(
        &set_dir,
        branch("b"),
        64,
        Box::new(FailPolicy),
        turns(&[b"one"]),
    );
    let report = loopy.run(0).expect("run completes");
    assert_eq!(report.outcome, Some(RunOutcome::Completed));
    assert_eq!(report.compactions_done, 0, "nothing eligible to cover");
    assert_eq!(
        report.compactions_failed, 0,
        "the hook is never reached for foreign-only drops"
    );
}
