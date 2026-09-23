//! `eve usage` summary tests (EVE-55): a scripted session with
//! two billed turns replays through the real binary, and the
//! summary aggregates tokens, estimated cost, and latency.

use eve_core::quota::QuotaConfig;
use eve_core::segments::{AdmissionConfig, SegmentConfig};
use eve_core::{BranchId, SessionId};
use eve_loop::{
    AgentLoop, CallUsage, ExecutorCtx, LoopConfig, Provider, ProviderEvent, ToolError, ToolExecutor,
};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::process::Command;

fn eve() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_eve"))
}

fn scratch() -> PathBuf {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let id = SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    std::env::temp_dir().join(format!("eve55-usage-{}-{id}", std::process::id()))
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

fn billed(model: &str, prompt: u64, completion: u64, cost: Option<u64>) -> CallUsage {
    CallUsage {
        model: model.to_string(),
        prompt_tokens: prompt,
        completion_tokens: completion,
        total_tokens: prompt + completion,
        cost_usd_micro: cost,
        latency_ms: 40,
        attempts: 1,
        pricing_version: 1,
    }
}

/// Two billed turns (one priced, one unpriced) aggregate through
/// the real `eve usage` binary: tokens sum, cost sums the priced
/// turn only, the unpriced turn is counted, latency sums.
#[test]
fn usage_summarizes_billed_turns() {
    let dir = scratch();
    std::fs::create_dir_all(dir.join("segments")).expect("dirs");
    let mut agent_loop = AgentLoop::open(
        &dir.join("segments"),
        SessionId::new("chat").expect("static session id"),
        BranchId::new("b").expect("static branch"),
        SegmentConfig {
            max_segment_bytes: 1 << 20,
        },
        QuotaConfig {
            budget_bytes: 1 << 26,
        },
        eve_plugin_api::approval::ToolCatalog::default(),
        eve_plugin_api::approval::ApprovalPolicy::new(eve_plugin_api::approval::PolicyRule::Allow),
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
                ProviderEvent::TextChunk(b"first".to_vec()),
                ProviderEvent::Usage(billed("gpt-4o-mini", 1_000_000, 500_000, Some(450_000))),
                ProviderEvent::TurnEnd,
                ProviderEvent::TextChunk(b"second".to_vec()),
                ProviderEvent::Usage(billed("mystery-model", 7, 3, None)),
                ProviderEvent::TurnEnd,
                ProviderEvent::RunEnd,
            ]),
        },
    )
    .expect("loop opens");
    agent_loop.run(1).expect("run completes");
    drop(agent_loop);

    let output = Command::new(eve())
        .arg("usage")
        .arg(&dir)
        .output()
        .expect("usage runs");
    assert!(output.status.success(), "exit 0: {output:?}");
    let stdout = String::from_utf8(output.stdout).expect("utf8");
    assert!(stdout.contains("billed turns: 2"), "{stdout}");
    assert!(stdout.contains("prompt tokens: 1000007"), "{stdout}");
    assert!(stdout.contains("completion tokens: 500003"), "{stdout}");
    assert!(stdout.contains("total tokens: 1500010"), "{stdout}");
    assert!(stdout.contains("estimated cost: $0.450000"), "{stdout}");
    assert!(
        stdout.contains("unpriced turns (no estimate row): 1"),
        "{stdout}"
    );
    assert!(stdout.contains("provider latency ms: 80"), "{stdout}");
    assert!(
        stdout.contains("model gpt-4o-mini: 1 turn(s), 1500000 token(s)"),
        "{stdout}"
    );
    assert!(
        stdout.contains("model mystery-model: 1 turn(s), 10 token(s)"),
        "{stdout}"
    );
}

/// An empty session reports zeros instead of failing: no billed
/// calls is a valid ledger, not an error.
#[test]
fn usage_on_empty_session_reports_zeros() {
    let dir = scratch();
    std::fs::create_dir_all(dir.join("segments")).expect("dirs");
    let output = Command::new(eve())
        .arg("usage")
        .arg(&dir)
        .output()
        .expect("usage runs");
    assert!(output.status.success(), "exit 0: {output:?}");
    let stdout = String::from_utf8(output.stdout).expect("utf8");
    assert!(stdout.contains("billed turns: 0"), "{stdout}");
    assert!(stdout.contains("estimated cost: $0.000000"), "{stdout}");
}
