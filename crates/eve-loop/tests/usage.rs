//! Usage ledger tests (EVE-55): every provider call journals
//! tokens, cost estimate, and latency as an `EventKind::Usage`
//! frame, and the codec round-trips hostile payloads. Codec tests
//! run inline; the journaling proof drives a scripted loop and
//! replays the session directory.

use eve_core::journal::ReplayItem;
use eve_core::quota::QuotaConfig;
use eve_core::segments::{AdmissionConfig, SegmentConfig};
use eve_core::{EventKind, SessionId};
use eve_loop::{
    AgentLoop, CallUsage, ExecutorCtx, LoopConfig, Provider, ProviderEvent, ToolError,
    ToolExecutor, USAGE_SCHEMA_VERSION,
};
use eve_plugin_api::approval::{ApprovalPolicy, PolicyRule, ToolCatalog};
use std::collections::VecDeque;
use std::path::PathBuf;

fn session() -> SessionId {
    SessionId::new("s-usage").unwrap()
}

fn branch() -> eve_core::BranchId {
    eve_core::BranchId::new("b").unwrap()
}

#[derive(Debug)]
struct QueuedProvider {
    events: VecDeque<ProviderEvent>,
}

impl Provider for QueuedProvider {
    fn poll(&mut self, _now_ms: u64) -> ProviderEvent {
        self.events.pop_front().unwrap_or(ProviderEvent::RunEnd)
    }

    fn cancel(&mut self) {}
}

#[derive(Debug)]
struct NullExecutor;

impl ToolExecutor for NullExecutor {
    fn execute(
        &mut self,
        _ctx: &ExecutorCtx,
        _name: &str,
        _args: &[u8],
    ) -> Result<Vec<u8>, ToolError> {
        Err(ToolError::Unavailable("no tools"))
    }
}

fn root(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "eve55-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).unwrap();
    root
}

fn billed(model: &str, prompt: u64, completion: u64, cost: Option<u64>) -> CallUsage {
    CallUsage {
        model: model.to_string(),
        prompt_tokens: prompt,
        completion_tokens: completion,
        total_tokens: prompt + completion,
        cost_usd_micro: cost,
        latency_ms: 12,
        attempts: 1,
        pricing_version: 1,
    }
}

/// Every `Usage` event journals exactly one usage frame with the
/// billed facts, inside the turn's commit.
#[test]
fn usage_events_journal_billed_facts() {
    let dir = root("journal");
    let set_dir = dir.join("segments");
    let mut agent_loop = AgentLoop::open(
        &set_dir,
        session(),
        branch(),
        SegmentConfig {
            max_segment_bytes: 1 << 20,
        },
        QuotaConfig {
            budget_bytes: 1 << 26,
        },
        ToolCatalog::default(),
        ApprovalPolicy::new(PolicyRule::Allow),
        LoopConfig {
            max_turns: 8,
            max_turn_bytes: 1 << 20,
            admission: AdmissionConfig {
                max_output_bytes: 1024,
            },
        },
        NullExecutor,
        QueuedProvider {
            events: VecDeque::from([
                ProviderEvent::TextChunk(b"hi".to_vec()),
                ProviderEvent::Usage(billed("gpt-4o-mini", 10, 5, Some(4))),
                ProviderEvent::TurnEnd,
                ProviderEvent::Usage(billed("mystery-model", 3, 1, None)),
                ProviderEvent::TurnEnd,
                ProviderEvent::RunEnd,
            ]),
        },
    )
    .expect("loop opens");
    agent_loop.run(1).expect("run completes");
    drop(agent_loop);

    let mut found: Vec<CallUsage> = Vec::new();
    eve_core::segments::replay_session_dir(&set_dir, &session(), |item| {
        let ReplayItem::Record(record) = item else {
            return true;
        };
        if record.event().kind == EventKind::Usage {
            let payload = String::from_utf8_lossy(&record.event().payload);
            found.push(CallUsage::parse(&payload).expect("usage parses"));
        }
        true
    })
    .expect("replay works");
    assert_eq!(found.len(), 2, "one frame per billed call: {found:?}");
    assert_eq!(found[0].model, "gpt-4o-mini");
    assert_eq!(found[0].prompt_tokens, 10);
    assert_eq!(found[0].completion_tokens, 5);
    assert_eq!(found[0].total_tokens, 15);
    assert_eq!(found[0].cost_usd_micro, Some(4));
    assert_eq!(found[1].model, "mystery-model");
    assert_eq!(found[1].cost_usd_micro, None, "unpriced journals null");
}

/// A usage-only turn (no text) still closes: the record marks the
/// turn dirty so `RunEnd` commits a turn marker for it.
#[test]
fn usage_only_turn_still_closes() {
    let dir = root("usage-only");
    let set_dir = dir.join("segments");
    let mut agent_loop = AgentLoop::open(
        &set_dir,
        session(),
        branch(),
        SegmentConfig {
            max_segment_bytes: 1 << 20,
        },
        QuotaConfig {
            budget_bytes: 1 << 26,
        },
        ToolCatalog::default(),
        ApprovalPolicy::new(PolicyRule::Allow),
        LoopConfig {
            max_turns: 8,
            max_turn_bytes: 1 << 20,
            admission: AdmissionConfig {
                max_output_bytes: 1024,
            },
        },
        NullExecutor,
        QueuedProvider {
            events: VecDeque::from([
                ProviderEvent::Usage(billed("gpt-4o", 7, 7, Some(100))),
                ProviderEvent::RunEnd,
            ]),
        },
    )
    .expect("loop opens");
    let report = agent_loop.run(1).expect("run completes");
    assert_eq!(report.turns_completed, 1, "usage-only turn commits");
}

/// Codec round-trips the hostile model id and the null cost.
#[test]
fn codec_roundtrips_hostile_model_and_null_cost() {
    let record = billed("weird\"model\\with\nnewline☃", 1, 2, None);
    let encoded = record.encode();
    assert!(!encoded.contains('\n'), "one line: {encoded:?}");
    let parsed = CallUsage::parse(&encoded).expect("round-trips");
    assert_eq!(parsed, record);
}

/// The parser refuses version drift, garbage, truncation, and
/// overflowing counters instead of inventing a record.
#[test]
fn codec_refuses_garbage_and_drift() {
    assert!(CallUsage::parse("not json").is_none());
    assert!(CallUsage::parse("").is_none());
    let record = billed("gpt-4o", 1, 1, Some(1));
    let encoded = record.encode();
    // Truncated mid-model.
    assert!(CallUsage::parse(&encoded[..20]).is_none());
    // Wrong schema version.
    assert!(CallUsage::parse(&encoded.replacen("\"v\":1", "\"v\":2", 1)).is_none());
    // Counter overflowing u32 must not truncate into a record.
    assert!(
        CallUsage::parse(&encoded.replacen("\"attempts\":1", "\"attempts\":99999999999", 1))
            .is_none()
    );
    // Missing cost field is not a record.
    assert!(CallUsage::parse(&encoded.replacen(",\"cost_usd_micro\":1", "", 1)).is_none());
    // Schema version constant matches the encoded tag.
    assert!(encoded.starts_with(&format!("{{\"v\":{USAGE_SCHEMA_VERSION}")));
}
