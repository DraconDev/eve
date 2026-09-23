//! Core agent loop: deterministic multi-turn runs, tool-error
//! settlement, cancellation to durable Unknown, restart numbering,
//! quota halt, and output bounds. No sleeps, no wall clock: the
//! scripted provider and executor answer from queues, and ordering is
//! proven by journal replay.

use eve_core::journal::ReplayItem;
use eve_core::quota::QuotaConfig;
use eve_core::segments::{AdmissionConfig, LockedSegmentWriter, SegmentConfig};
use eve_core::writer::WriteMode;
use eve_core::{EventKind, SessionId};
use eve_loop::{
    AgentLoop, ExecutorCtx, LoopConfig, Provider, ProviderEvent, RunOutcome, ToolError,
    ToolExecutor, TURN_MARKER_SCHEMA,
};
use eve_plugin_api::approval::{
    ApprovalPolicy, ParamField, ParamKind, ParamSchema, PolicyRule, ToolCatalog, ToolDescriptor,
};
use eve_plugin_api::registry::{Activator, Contribution, ContributionKind, Disposable, Registry};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};

fn session() -> SessionId {
    SessionId::new("s-loop").unwrap()
}

fn branch() -> eve_core::BranchId {
    eve_core::BranchId::new("b").unwrap()
}

#[derive(Debug)]
struct NullHandle;
impl Disposable for NullHandle {
    fn describe(&self) -> String {
        "null".to_string()
    }
    fn dispose(self: Box<Self>) -> Result<(), String> {
        Ok(())
    }
}

fn activate_ok() -> Activator {
    Box::new(move || Ok(Box::new(NullHandle) as Box<dyn Disposable>))
}

fn registered(owner: &str, tools: &[&str]) -> Registry {
    use eve_core::ids::PluginId;
    let mut registry = Registry::new();
    let contributions: Vec<Contribution> = tools
        .iter()
        .map(|name| Contribution {
            kind: ContributionKind::Tool,
            name: name.to_string(),
        })
        .collect();
    let staged = registry
        .stage(PluginId::new(owner).unwrap(), contributions)
        .expect("shapes are valid");
    let activators: Vec<Activator> = (0..staged.manifest().contributions.len())
        .map(|_| activate_ok())
        .collect();
    registry.activate(staged, activators).expect("commits");
    registry
}

fn field(name: &str, kind: ParamKind) -> ParamField {
    ParamField {
        name: name.to_string(),
        kind,
    }
}

fn catalog() -> ToolCatalog {
    let registry = registered("p-tools", &["tool/read", "tool/write"]);
    ToolCatalog::build(
        &registry,
        vec![
            ToolDescriptor {
                name: "tool/read".to_string(),
                description: "reads".to_string(),
                params: ParamSchema {
                    required: vec![field("path", ParamKind::String)],
                    optional: vec![field("limit", ParamKind::Integer)],
                },
            },
            ToolDescriptor {
                name: "tool/write".to_string(),
                description: "writes".to_string(),
                params: ParamSchema {
                    required: vec![field("path", ParamKind::String)],
                    optional: vec![],
                },
            },
        ],
    )
    .expect("catalog builds")
}

fn allow_all() -> ApprovalPolicy {
    ApprovalPolicy::new(PolicyRule::Allow)
}

/// Deterministic provider: queued events, poll counter, no clock.
#[derive(Debug)]
struct ScriptedProvider {
    events: VecDeque<ProviderEvent>,
    polls: usize,
    cancelled: bool,
}

impl ScriptedProvider {
    fn new(events: Vec<ProviderEvent>) -> Self {
        Self {
            events: events.into(),
            polls: 0,
            cancelled: false,
        }
    }
}

impl Provider for ScriptedProvider {
    fn poll(&mut self, _now_ms: u64) -> ProviderEvent {
        self.polls += 1;
        self.events.pop_front().unwrap_or(ProviderEvent::RunEnd)
    }

    fn cancel(&mut self) {
        self.cancelled = true;
    }
}

/// Deterministic executor: per-tool scripted outputs; optionally
/// cancels the loop when the named tool runs.
#[derive(Debug)]
struct ScriptedExecutor {
    outputs: HashMap<String, Result<Vec<u8>, ToolError>>,
    cancel_on: Vec<String>,
    calls: Vec<String>,
}

impl ScriptedExecutor {
    fn succeed(tools: &[&str], output: &[u8]) -> Self {
        Self {
            outputs: tools
                .iter()
                .map(|t| (t.to_string(), Ok(output.to_vec())))
                .collect(),
            cancel_on: vec![],
            calls: vec![],
        }
    }
}

impl ToolExecutor for ScriptedExecutor {
    fn execute(
        &mut self,
        ctx: &ExecutorCtx,
        name: &str,
        _args: &[u8],
    ) -> Result<Vec<u8>, ToolError> {
        self.calls.push(name.to_string());
        if self.cancel_on.contains(&name.to_string()) {
            ctx.cancel();
        }
        self.outputs
            .remove(name)
            .unwrap_or(Err(ToolError::Unavailable("not scripted")))
    }
}

fn root(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "eve19-{name}-{}-{}",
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
    budget: u64,
    config: LoopConfig,
    policy: ApprovalPolicy,
    executor: ScriptedExecutor,
    provider: ScriptedProvider,
) -> AgentLoop<ScriptedProvider, ScriptedExecutor> {
    AgentLoop::open(
        set_dir,
        session(),
        branch(),
        SegmentConfig {
            max_segment_bytes: 1 << 20,
        },
        QuotaConfig {
            budget_bytes: budget,
        },
        catalog(),
        policy,
        config,
        executor,
        provider,
    )
    .expect("loop opens")
}

fn generous() -> LoopConfig {
    LoopConfig {
        max_turns: 16,
        max_turn_bytes: 1 << 20,
        admission: AdmissionConfig {
            max_output_bytes: 1024,
        },
    }
}

fn read_args(tool: &str) -> Vec<u8> {
    format!(r#"{{"path": "{tool}-file"}}"#).into_bytes()
}

/// Reopens the journal read path after the loop drops: single-writer
/// released, history intact.
fn reopen(dir: &Path, budget: u64) -> LockedSegmentWriter {
    LockedSegmentWriter::create_or_recover_with_quota(
        dir,
        session(),
        WriteMode::Strict,
        SegmentConfig {
            max_segment_bytes: 1 << 20,
        },
        QuotaConfig {
            budget_bytes: budget,
        },
    )
    .expect("reopens")
    .0
}

fn replay_all(writer: &mut LockedSegmentWriter) -> Vec<(u64, String, Option<String>, Vec<u8>)> {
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
                    EventKind::Custom => "custom",
                };
                out.push((
                    event.sequence.get(),
                    kind.to_string(),
                    event.call.as_ref().map(|c| c.as_str().to_string()),
                    event.payload.clone(),
                ));
            }
            true
        })
        .expect("replay works");
    out
}

fn marker_bodies(records: &[(u64, String, Option<String>, Vec<u8>)]) -> Vec<String> {
    records
        .iter()
        .filter(|(_, kind, _, _)| kind == "custom")
        .map(|(_, _, _, payload)| {
            let body = payload
                .strip_prefix(TURN_MARKER_SCHEMA.as_bytes())
                .and_then(|b| b.strip_prefix(b"\n"))
                .expect("marker schema prefix");
            String::from_utf8(body.to_vec()).expect("marker is text")
        })
        .collect()
}

#[test]
fn multi_turn_run_settles_text_and_tool_calls_durably() {
    let dir = root("multi");
    let set_dir = dir.join("run.segments");
    let budget = 1 << 20;
    let provider = ScriptedProvider::new(vec![
        ProviderEvent::TextChunk(b"hello".to_vec()),
        ProviderEvent::ToolCall {
            id: "c-1".to_string(),
            name: "tool/read".to_string(),
            args: read_args("a"),
        },
        ProviderEvent::TurnEnd,
        ProviderEvent::TextChunk(b"bye".to_vec()),
        ProviderEvent::TurnEnd,
        ProviderEvent::RunEnd,
    ]);
    let mut loopy = open_loop(
        &set_dir,
        budget,
        generous(),
        allow_all(),
        ScriptedExecutor::succeed(&["tool/read"], b"data"),
        provider,
    );
    let report = loopy.run(0).expect("run completes");
    assert_eq!(report.outcome, Some(RunOutcome::Completed));
    assert_eq!(report.turns_completed, 2);
    assert_eq!(report.calls_settled, 1);
    drop(loopy);

    let mut writer = reopen(&set_dir, budget);
    let records = replay_all(&mut writer);
    // Dense from 1: text, intent, output, terminal, marker, text, marker.
    let seqs: Vec<u64> = records.iter().map(|(s, _, _, _)| *s).collect();
    assert_eq!(seqs, vec![1, 2, 3, 4, 5, 6, 7]);
    let kinds: Vec<&str> = records.iter().map(|(_, k, _, _)| k.as_str()).collect();
    assert_eq!(
        kinds,
        vec!["message", "admitted", "message", "settled", "custom", "message", "custom"]
    );
    assert_eq!(
        marker_bodies(&records),
        vec![
            "turn=1 outcome=completed".to_string(),
            "turn=2 outcome=completed".to_string()
        ]
    );
}

#[test]
fn tool_error_closes_call_failed_and_turn_continues() {
    let dir = root("toolerr");
    let set_dir = dir.join("run.segments");
    let budget = 1 << 20;
    let provider = ScriptedProvider::new(vec![
        ProviderEvent::ToolCall {
            id: "c-1".to_string(),
            name: "tool/read".to_string(),
            args: read_args("a"),
        },
        ProviderEvent::ToolCall {
            id: "c-2".to_string(),
            name: "tool/write".to_string(),
            args: read_args("b"),
        },
        ProviderEvent::TurnEnd,
        ProviderEvent::RunEnd,
    ]);
    let mut executor = ScriptedExecutor::succeed(&["tool/write"], b"wrote");
    executor.outputs.insert(
        "tool/read".to_string(),
        Err(ToolError::Failed(b"disk spat it out".to_vec())),
    );
    let mut loopy = open_loop(
        &set_dir,
        budget,
        generous(),
        allow_all(),
        executor,
        provider,
    );
    let report = loopy.run(0).expect("run completes");
    assert_eq!(report.outcome, Some(RunOutcome::Completed));
    assert_eq!((report.calls_failed, report.calls_settled), (1, 1));
    drop(loopy);

    // Both calls terminally closed: admitted×2, settled×2, Failed
    // discriminant (1) on c-1, Settled (0) on c-2.
    let mut writer = reopen(&set_dir, budget);
    let records = replay_all(&mut writer);
    let terminals: Vec<(String, u8)> = records
        .iter()
        .filter(|(_, k, _, _)| k == "settled")
        .map(|(_, _, call, payload)| (call.clone().unwrap(), payload[1]))
        .collect();
    assert_eq!(
        terminals,
        vec![("c-1".to_string(), 1), ("c-2".to_string(), 0)]
    );
}

#[test]
fn denied_and_schema_rejected_calls_journal_nothing() {
    let dir = root("denied");
    let set_dir = dir.join("run.segments");
    let budget = 1 << 20;
    let provider = ScriptedProvider::new(vec![
        ProviderEvent::ToolCall {
            id: "c-1".to_string(),
            name: "tool/read".to_string(),
            args: read_args("a"),
        },
        ProviderEvent::ToolCall {
            id: "c-2".to_string(),
            name: "tool/write".to_string(),
            args: br#"{"path": 7}"#.to_vec(),
        },
        ProviderEvent::TurnEnd,
        ProviderEvent::RunEnd,
    ]);
    let policy = ApprovalPolicy::new(PolicyRule::Deny);
    let mut loopy = open_loop(
        &set_dir,
        budget,
        generous(),
        policy,
        ScriptedExecutor::succeed(&["tool/read", "tool/write"], b"x"),
        provider,
    );
    let report = loopy.run(0).expect("run completes");
    assert_eq!(report.outcome, Some(RunOutcome::Completed));
    // c-1 denied by policy, c-2 rejected by schema before policy.
    assert_eq!(report.calls_denied, 2);
    assert_eq!(report.calls_settled, 0);
    drop(loopy);

    let mut writer = reopen(&set_dir, budget);
    let records = replay_all(&mut writer);
    // Only the turn marker: no intent, output, or terminal frames.
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].1, "custom");
}

#[test]
fn cancel_mid_call_settles_durable_unknown() {
    let dir = root("cancel");
    let set_dir = dir.join("run.segments");
    let budget = 1 << 20;
    let provider = ScriptedProvider::new(vec![
        ProviderEvent::ToolCall {
            id: "c-1".to_string(),
            name: "tool/read".to_string(),
            args: read_args("a"),
        },
        ProviderEvent::TurnEnd,
        ProviderEvent::RunEnd,
    ]);
    let mut executor = ScriptedExecutor::succeed(&["tool/read"], b"too late");
    executor.cancel_on.push("tool/read".to_string());
    let mut loopy = open_loop(
        &set_dir,
        budget,
        generous(),
        allow_all(),
        executor,
        provider,
    );
    let report = loopy.run(0).expect("run stops");
    assert_eq!(report.outcome, Some(RunOutcome::Cancelled));
    assert_eq!(report.calls_unknown, 1);
    assert_eq!(report.turns_completed, 1);
    drop(loopy);

    // Durable Unknown terminal (discriminant 2), then a cancelled
    // marker: no phantom success anywhere.
    let mut writer = reopen(&set_dir, budget);
    let records = replay_all(&mut writer);
    let kinds: Vec<&str> = records.iter().map(|(_, k, _, _)| k.as_str()).collect();
    assert_eq!(kinds, vec!["admitted", "settled", "custom"]);
    assert_eq!(records[1].3[1], 2, "unknown discriminant");
    assert_eq!(records[1].3[4..], b"cancelled"[..]);
    assert_eq!(
        marker_bodies(&records),
        vec!["turn=1 outcome=cancelled".to_string()]
    );
}

#[test]
fn cancel_before_run_never_polls_provider() {
    let dir = root("prepoll");
    let set_dir = dir.join("run.segments");
    let budget = 1 << 20;
    let provider = ScriptedProvider::new(vec![ProviderEvent::RunEnd]);
    let mut loopy = open_loop(
        &set_dir,
        budget,
        generous(),
        allow_all(),
        ScriptedExecutor::succeed(&[], b""),
        provider,
    );
    // Persistence is already open (constructor recovered); cancelling
    // now must stop the run before the first poll.
    loopy.cancel();
    loopy.cancel();
    let report = loopy.run(0).expect("cancel is terminal");
    assert_eq!(report.outcome, Some(RunOutcome::Cancelled));
    assert_eq!(report.turns_completed, 0);
    drop(loopy);

    let writer = reopen(&set_dir, budget);
    assert!(writer.high_water().is_none(), "nothing journaled");
}

#[test]
fn restart_replays_markers_and_resumes_numbering() {
    let dir = root("restart");
    let set_dir = dir.join("run.segments");
    let budget = 1 << 20;
    let first = ScriptedProvider::new(vec![
        ProviderEvent::TextChunk(b"one".to_vec()),
        ProviderEvent::TurnEnd,
        ProviderEvent::TextChunk(b"two".to_vec()),
        ProviderEvent::TurnEnd,
        ProviderEvent::RunEnd,
    ]);
    let config = LoopConfig {
        max_turns: 1,
        ..generous()
    };
    let mut loop1 = open_loop(
        &set_dir,
        budget,
        config,
        allow_all(),
        ScriptedExecutor::succeed(&[], b""),
        first,
    );
    let report = loop1.run(0).expect("first run stops at limit");
    assert_eq!(report.outcome, Some(RunOutcome::TurnLimit));
    assert_eq!(report.turns_completed, 1);

    // Single-writer: a second opener fails loudly while loop1 lives.
    let second = AgentLoop::open(
        &set_dir,
        session(),
        branch(),
        SegmentConfig {
            max_segment_bytes: 1 << 20,
        },
        QuotaConfig {
            budget_bytes: budget,
        },
        catalog(),
        allow_all(),
        generous(),
        ScriptedExecutor::succeed(&[], b""),
        ScriptedProvider::new(vec![]),
    );
    assert!(second.is_err(), "second writer refused");
    drop(loop1);

    // Reopen replays before polling: numbering resumes at turn 2.
    let resume = ScriptedProvider::new(vec![
        ProviderEvent::TextChunk(b"three".to_vec()),
        ProviderEvent::TurnEnd,
        ProviderEvent::RunEnd,
    ]);
    let mut loop2 = open_loop(
        &set_dir,
        budget,
        generous(),
        allow_all(),
        ScriptedExecutor::succeed(&[], b""),
        resume,
    );
    assert_eq!(loop2.next_turn(), 2, "replay-before-poll numbering");
    let report = loop2.run(0).expect("resume completes");
    assert_eq!(report.outcome, Some(RunOutcome::Completed));
    drop(loop2);

    let mut writer = reopen(&set_dir, budget);
    let records = replay_all(&mut writer);
    assert_eq!(
        marker_bodies(&records),
        vec![
            "turn=1 outcome=completed".to_string(),
            "turn=2 outcome=completed".to_string()
        ]
    );
    // text, marker, resumed text, resumed marker: dense across restart.
    let seqs: Vec<u64> = records.iter().map(|(s, _, _, _)| *s).collect();
    assert_eq!(seqs, vec![1, 2, 3, 4]);
}

#[test]
fn output_bound_drops_chunk_whole_and_closes_turn() {
    let dir = root("bound");
    let set_dir = dir.join("run.segments");
    let budget = 1 << 20;
    let config = LoopConfig {
        max_turn_bytes: 10,
        ..generous()
    };
    let provider = ScriptedProvider::new(vec![
        ProviderEvent::TextChunk(b"12345".to_vec()),
        ProviderEvent::TextChunk(b"67890".to_vec()),
        ProviderEvent::TextChunk(b"EXTRA".to_vec()),
        ProviderEvent::TurnEnd,
        ProviderEvent::RunEnd,
    ]);
    let mut loopy = open_loop(
        &set_dir,
        budget,
        config,
        allow_all(),
        ScriptedExecutor::succeed(&[], b""),
        provider,
    );
    let report = loopy.run(0).expect("run completes");
    assert_eq!(report.outcome, Some(RunOutcome::Completed));
    assert_eq!(report.turns_completed, 2);
    drop(loopy);

    let mut writer = reopen(&set_dir, budget);
    let records = replay_all(&mut writer);
    let text: Vec<u8> = records
        .iter()
        .filter(|(_, k, c, _)| k == "message" && c.is_none())
        .flat_map(|(_, _, _, p)| p.clone())
        .collect();
    assert_eq!(text, b"1234567890", "only in-bound chunks journaled");
    assert_eq!(
        marker_bodies(&records),
        vec![
            "turn=1 outcome=output-bound".to_string(),
            "turn=2 outcome=completed".to_string()
        ]
    );
}

#[test]
fn quota_exhaustion_halts_run_without_admitting() {
    let dir = root("quota");
    let set_dir = dir.join("run.segments");
    // Measure creation cost, then reopen with room for a marker (~4KiB
    // accounted) but not for a full call earmark (~25KiB): the
    // admission refuses before any external effect.
    let probe = reopen(&set_dir, 1 << 20);
    let creation_total = probe.quota_total();
    drop(probe);
    let budget = creation_total + 8 * 1024;
    assert!(budget < 1 << 20);

    let provider = ScriptedProvider::new(vec![
        ProviderEvent::ToolCall {
            id: "c-1".to_string(),
            name: "tool/read".to_string(),
            args: read_args("a"),
        },
        ProviderEvent::RunEnd,
    ]);
    let mut loopy = open_loop(
        &set_dir,
        budget,
        generous(),
        allow_all(),
        ScriptedExecutor::succeed(&["tool/read"], b"data"),
        provider,
    );
    let report = loopy.run(0).expect("halt is a report, not an error");
    assert_eq!(report.outcome, Some(RunOutcome::QuotaExhausted));
    assert_eq!(report.calls_settled, 0);
    drop(loopy);

    // The refused call journaled nothing: no admitted frames, and the
    // executor never ran (open-loop proof via the report is backed by
    // the journal carrying no intent).
    let mut writer = reopen(&set_dir, budget);
    let records = replay_all(&mut writer);
    assert!(
        records.iter().all(|(_, k, _, _)| k != "admitted"),
        "no intent journaled: {records:?}"
    );
}
