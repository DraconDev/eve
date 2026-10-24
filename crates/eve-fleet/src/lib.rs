//! Headless fleet mode: many sessions under one observer.
//!
//! One [`Fleet`] owns N sessions; one [`FleetObserver`] sees them all.
//! Each session runs on its own thread with its own root dir (own
//! journal, own kernel lock — sessions never share state), a scripted
//! provider, and an echo executor. Sessions report home over an mpsc
//! channel; a session that fails to open reports [`SessionReport`]
//! with `opened: false` instead of wedging the observer.
//!
//! The workers are a **pool**, not one thread per session: the briefs
//! queue and a worker takes the next one when it finishes, so the
//! fleet's resident cost is the pool's and not the session count's.
//! That is the difference between a fleet of a hundred agents and a
//! machine that can hold a hundred agents.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use eve_core::ids::PluginId;
use eve_core::quota::QuotaConfig;
use eve_core::segments::{AdmissionConfig, SegmentConfig};
use eve_core::{BranchId, SessionId};
use eve_loop::{
    AgentLoop, ExecutorCtx, LoopConfig, Provider, ProviderEvent, RunReport, ToolError, ToolExecutor,
};
use eve_plugin_api::approval::{
    ApprovalPolicy, ParamSchema, PolicyRule, ToolCatalog, ToolDescriptor,
};
use eve_plugin_api::registry::{Activator, Contribution, ContributionKind, Disposable, Registry};

/// Hard cap on sessions per fleet: bounded fan-out, never implicit.
pub const MAX_SESSIONS: usize = 64;

/// Re-exported: session outcomes ride on [`SessionReport`].
pub use eve_loop::RunOutcome;

/// One scripted provider step, cloned into every session.
#[derive(Debug, Clone)]
pub enum ScriptEvent {
    Text(String),
    ToolCall {
        id: String,
        name: String,
        args: Vec<u8>,
    },
    TurnEnd,
    RunEnd,
}

/// What the fleet runs: isolated sessions, one brief each.
#[derive(Debug, Clone)]
pub struct FleetSpec {
    /// Session count, capped at [`MAX_SESSIONS`].
    pub sessions: usize,
    /// How many workers may run at once, capped at [`MAX_SESSIONS`].
    ///
    /// A fleet's memory is its pool's memory: sixty-four workers open
    /// at once are sixty-four agents' worth of resident bytes at the
    /// same moment, which is the thing a machine cannot hold. The
    /// briefs queue instead, and a worker takes the next one when it
    /// finishes — so the fleet's cost is the pool's cost, not the
    /// session count's.
    ///
    /// The width is a cap, not a demand: a fleet of four with a pool
    /// of eight runs four, and a pool wider than the fleet is the
    /// fleet's own width.
    pub concurrency: usize,
    /// Turn budget per session.
    pub turns_each: u32,
    /// Tool names every session commits.
    pub tools: Vec<String>,
    /// One provider script per session, in session order.
    ///
    /// A fleet is a fleet because its workers do **different** things:
    /// one brief each, so a table of the fleet shows one row per task
    /// rather than the same task N times. The count must match
    /// `sessions` — a fleet that quietly repeats a brief is a fixture
    /// pretending to be a fleet.
    pub scripts: Vec<Vec<ScriptEvent>>,
}

/// What one worker is doing, as the fleet can see it.
///
/// The vocabulary is the operator's, not the loop's: a hundred
/// workers need one word per row, and the word has to say what the
/// operator should do next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkerState {
    /// The worker has not had its turn yet: the pool is full.
    ///
    /// A fleet with a pool has more briefs than workers, and a brief
    /// that has not started is not a worker that failed. The two are
    /// different rows, and a table that cannot tell them apart is a
    /// table the operator cannot act on.
    Queued,
    /// The run has not finished yet.
    Running,
    /// The run stopped without delivering a completed result — out of
    /// turns, out of budget, or cancelled. The work is unfinished and
    /// unproven, so someone has to look at it.
    Verifying,
    /// A call the policy asked about went unanswered. In a headless
    /// fleet nobody answers, so the worker is left **waiting for a
    /// human** — the state the fleet table exists to show, because it
    /// is the one a person can unblock.
    WaitingForHuman,
    /// The run completed.
    Done,
    /// The session never opened, or the run broke.
    Failed,
}

impl WorkerState {
    /// The stable wire word for the state.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Verifying => "verifying",
            Self::WaitingForHuman => "waiting-for-human",
            Self::Done => "done",
            Self::Failed => "failed",
        }
    }

    /// Whether this state is the one a person can unblock.
    pub const fn needs_a_human(self) -> bool {
        matches!(self, Self::WaitingForHuman)
    }
}

/// Per-session outcome, mirroring the loop's [`RunReport`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionReport {
    pub session: String,
    pub opened: bool,
    pub outcome: Option<RunOutcome>,
    pub turns_completed: u32,
    pub calls_settled: u32,
    pub calls_failed: u32,
    pub calls_denied: u32,
    pub error: Option<String>,
}

impl SessionReport {
    /// The worker's state, as the fleet can see it.
    ///
    /// The order of the answers is the order of the operator's
    /// questions. A worker that hit a call the policy asked about is
    /// **waiting for a human** even when its turn ended: the denial
    /// is the thing that needs a person, and it outranks the run's
    /// own completion. A worker whose run stopped without delivering
    /// is **verifying** — the work is unfinished and unproven, which
    /// is not the same as broken.
    pub fn state(&self) -> WorkerState {
        if self.error.is_some() {
            return WorkerState::Failed;
        }
        if !self.opened {
            return WorkerState::Queued;
        }
        if self.calls_denied > 0 {
            return WorkerState::WaitingForHuman;
        }
        match self.outcome {
            None => WorkerState::Running,
            Some(RunOutcome::Completed) => WorkerState::Done,
            Some(_) => WorkerState::Verifying,
        }
    }

    /// Whether the fleet knows this worker's counts yet.
    ///
    /// A queued worker has done nothing and a running worker has done
    /// something the fleet cannot see, so a count of zero for either
    /// is a false zero. The counts are known once the run has an
    /// outcome, and they are known to be whatever the loop reported
    /// before it stopped when the run broke.
    pub fn counts_known(&self) -> bool {
        self.outcome.is_some() || self.error.is_some()
    }
}

/// The single observer over every fleet session.
pub struct FleetObserver {
    _private: (),
    rx: Receiver<SessionReport>,
    /// The latest report per session, in session order.
    ///
    /// A worker reports three times — queued, running, and its
    /// outcome — so the observer keeps the latest of each rather than
    /// the stream. What a caller wants is the fleet's rows, not its
    /// history.
    latest: Vec<SessionReport>,
}

impl FleetObserver {
    /// The fleet's current rows, one per session, in session order;
    /// never blocks.
    ///
    /// The rows are the fleet as it is now: a session that has not
    /// had its turn yet is **queued**, one that is running says so,
    /// and one that has finished carries its outcome. A caller that
    /// wants to know what changed can compare two polls.
    pub fn poll(&mut self) -> Vec<SessionReport> {
        while let Ok(report) = self.rx.try_recv() {
            match self
                .latest
                .iter_mut()
                .find(|row| row.session == report.session)
            {
                Some(row) => *row = report,
                None => self.latest.push(report),
            }
        }
        self.latest
            .sort_by(|left, right| left.session.cmp(&right.session));
        self.latest.clone()
    }
}

impl core::fmt::Debug for FleetObserver {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("FleetObserver").finish_non_exhaustive()
    }
}

/// Join handle for the fleet's session threads.
pub struct FleetHandle {
    threads: Vec<JoinHandle<()>>,
    _private: (),
}

impl core::fmt::Debug for FleetHandle {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("FleetHandle")
            .field("threads", &self.threads.len())
            .finish()
    }
}

impl FleetHandle {
    /// Joins every session thread; reports already went to the observer.
    pub fn join(self) {
        for thread in self.threads {
            let _ = thread.join();
        }
    }

    /// Whether every worker has finished.
    ///
    /// A caller that watches a fleet needs to know when the last brief
    /// is done without blocking on the join: the rows are a view of
    /// the fleet, and a view that only appears after the last worker
    /// stops is not a view of a running fleet.
    pub fn is_finished(&self) -> bool {
        self.threads.iter().all(|thread| thread.is_finished())
    }
}

#[derive(Debug)]
struct EchoExecutor;

impl ToolExecutor for EchoExecutor {
    fn execute(
        &mut self,
        _ctx: &ExecutorCtx,
        _name: &str,
        args: &[u8],
    ) -> Result<Vec<u8>, ToolError> {
        Ok(args.to_vec())
    }
}

#[derive(Debug)]
struct ScriptedProvider {
    events: VecDeque<ProviderEvent>,
}

impl Provider for ScriptedProvider {
    fn poll(&mut self, _now_ms: u64) -> ProviderEvent {
        self.events.pop_front().unwrap_or(ProviderEvent::TurnEnd)
    }

    fn cancel(&mut self) {}
}

#[derive(Debug)]
struct NullHandle;

impl Disposable for NullHandle {
    fn describe(&self) -> String {
        "fleet-fixture".to_string()
    }

    fn dispose(self: Box<Self>) -> Result<(), String> {
        Ok(())
    }
}

fn session_catalog(tools: &[String]) -> Result<ToolCatalog, String> {
    let mut registry = Registry::new();
    let contributions: Vec<Contribution> = tools
        .iter()
        .map(|name| Contribution {
            kind: ContributionKind::Tool,
            name: name.clone(),
        })
        .collect();
    let staged = registry
        .stage(
            PluginId::new("fleet-fixture").map_err(|e| format!("plugin id: {e:?}"))?,
            contributions,
        )
        .map_err(|e| format!("stage: {e}"))?;
    let activators: Vec<Activator> = tools
        .iter()
        .map(|_| {
            let maker: Activator =
                Box::new(move || Ok(Box::new(NullHandle) as Box<dyn Disposable>));
            maker
        })
        .collect();
    registry
        .activate(staged, activators)
        .map_err(|e| format!("activate: {e}"))?;
    let descriptors: Vec<ToolDescriptor> = tools
        .iter()
        .map(|name| ToolDescriptor {
            name: name.clone(),
            description: "fleet fixture tool".to_string(),
            params: ParamSchema::default(),
        })
        .collect();
    ToolCatalog::build(&registry, descriptors).map_err(|e| format!("catalog: {e}"))
}

fn run_one_inner(
    spec: &FleetSpec,
    root: &Path,
    name: &str,
    script: &[ScriptEvent],
) -> SessionReport {
    let blank = SessionReport {
        session: name.to_string(),
        opened: false,
        outcome: None,
        turns_completed: 0,
        calls_settled: 0,
        calls_failed: 0,
        calls_denied: 0,
        error: None,
    };
    let catalog = match session_catalog(&spec.tools) {
        Ok(catalog) => catalog,
        Err(error) => {
            let mut report = blank;
            report.error = Some(error);
            return report;
        }
    };
    let events: VecDeque<ProviderEvent> = script
        .iter()
        .map(|event| match event {
            ScriptEvent::Text(text) => ProviderEvent::TextChunk(text.as_bytes().to_vec()),
            ScriptEvent::ToolCall { id, name, args } => ProviderEvent::ToolCall {
                id: id.clone(),
                name: name.clone(),
                args: args.clone(),
            },
            ScriptEvent::TurnEnd => ProviderEvent::TurnEnd,
            ScriptEvent::RunEnd => ProviderEvent::RunEnd,
        })
        .collect();
    let session_id = match SessionId::new(name) {
        Ok(id) => id,
        Err(error) => {
            let mut report = blank;
            report.error = Some(format!("session id: {error:?}"));
            return report;
        }
    };
    let branch = match BranchId::new("b") {
        Ok(id) => id,
        Err(error) => {
            let mut report = blank;
            report.error = Some(format!("branch: {error:?}"));
            return report;
        }
    };
    let mut agent_loop = match AgentLoop::open(
        &root.join("segments"),
        session_id,
        branch,
        SegmentConfig {
            max_segment_bytes: 1 << 20,
        },
        QuotaConfig {
            budget_bytes: 1 << 20,
        },
        catalog,
        // The destructive gate is armed, so a worker that reaches for
        // an execution-shaped tool asks first. Nobody answers in a
        // headless fleet, so the call is denied and the worker is left
        // **waiting for a human** — the state the fleet table exists
        // to show.
        ApprovalPolicy::new(PolicyRule::Allow).with_destructive_gate(true),
        LoopConfig {
            max_turns: spec.turns_each,
            max_turn_bytes: 1 << 20,
            admission: AdmissionConfig {
                max_output_bytes: 1 << 16,
            },
        },
        EchoExecutor,
        ScriptedProvider { events },
    ) {
        Ok(agent_loop) => agent_loop,
        Err(error) => {
            let mut report = blank;
            report.error = Some(format!("open: {error}"));
            return report;
        }
    };
    match agent_loop.run(0) {
        Ok(report) => to_session_report(name, report),
        Err(error) => {
            let mut report = blank;
            report.opened = true;
            report.error = Some(format!("run: {error}"));
            report
        }
    }
}

fn to_session_report(name: &str, report: RunReport) -> SessionReport {
    SessionReport {
        session: name.to_string(),
        opened: true,
        outcome: report.outcome,
        turns_completed: report.turns_completed,
        calls_settled: report.calls_settled,
        calls_failed: report.calls_failed,
        calls_denied: report.calls_denied,
        error: None,
    }
}

/// Spawns the fleet: a bounded pool of workers over a queue of
/// briefs, and one observer for all of them. Session `i` is named
/// `s-{i}` under `dir` and runs its own brief — `spec.scripts[i]`.
///
/// Returns the join handle plus the observer. Reports arrive as the
/// fleet moves: every session is **queued** before the first worker
/// starts, **running** when its worker picks it up, and carries its
/// outcome when it finishes. The observer therefore sees a fleet, not
/// a set of workers that happen to be running.
pub fn spawn(dir: &Path, spec: &FleetSpec) -> Result<(FleetHandle, FleetObserver), String> {
    if spec.sessions == 0 || spec.sessions > MAX_SESSIONS {
        return Err(format!(
            "fleet sessions {} outside 1..={}",
            spec.sessions, MAX_SESSIONS
        ));
    }
    // A pool with no workers is a fleet that never runs, and a pool
    // wider than the cap is a fleet that opens more than it should.
    if spec.concurrency == 0 || spec.concurrency > MAX_SESSIONS {
        return Err(format!(
            "fleet concurrency {} outside 1..={}",
            spec.concurrency, MAX_SESSIONS
        ));
    }
    // One brief per worker: a fleet that repeats a brief is a fixture
    // pretending to be a fleet, and the table it produces would be N
    // copies of one row.
    if spec.scripts.len() != spec.sessions {
        return Err(format!(
            "fleet briefs {} do not match its {} sessions",
            spec.scripts.len(),
            spec.sessions
        ));
    }
    std::fs::create_dir_all(dir).map_err(|e| format!("fleet dir: {e}"))?;
    let (tx, rx) = mpsc::channel();
    // Every session exists as a row before any worker starts: the
    // loop opens (never creates) its journal dir, so every root is
    // created here, and a missing dir can never read as an open
    // failure mid-run.
    for index in 0..spec.sessions {
        std::fs::create_dir_all(dir.join(format!("s-{index}")))
            .map_err(|e| format!("fleet root s-{index}: {e}"))?;
    }
    // And every session is queued before any worker starts, so the
    // table is a view of the fleet rather than of the workers that
    // happen to be running.
    for index in 0..spec.sessions {
        let _ = tx.send(queued_report(&format!("s-{index}")));
    }
    // The briefs queue: the pool takes from it, and a worker that
    // finishes takes the next one. The fleet's resident cost is the
    // pool's, not the session count's.
    let briefs: Vec<(usize, Vec<ScriptEvent>)> = spec
        .scripts
        .iter()
        .enumerate()
        .map(|(index, script)| (index, script.clone()))
        .collect();
    let queue = Arc::new(Mutex::new(briefs));
    let workers = spec.concurrency.min(spec.sessions);
    let mut threads = Vec::with_capacity(workers);
    for worker in 0..workers {
        let spec = spec.clone();
        let tx = tx.clone();
        let queue = Arc::clone(&queue);
        let dir = dir.to_path_buf();
        threads.push(
            std::thread::Builder::new()
                .name(format!("fleet-{worker}"))
                .spawn(move || {
                    loop {
                        let next = queue
                            .lock()
                            .unwrap_or_else(|error| error.into_inner())
                            .pop();
                        let Some((index, script)) = next else {
                            break;
                        };
                        let name = format!("s-{index}");
                        let root = dir.join(&name);
                        // The worker is running: the table says so
                        // before it finishes.
                        let _ = tx.send(running_report(&name));
                        let report = run_one_inner(&spec, &root, &name, &script);
                        let _ = tx.send(report);
                    }
                })
                .map_err(|e| format!("spawn: {e}"))?,
        );
    }
    drop(tx);
    Ok((
        FleetHandle {
            threads,
            _private: (),
        },
        FleetObserver {
            rx,
            latest: Vec::new(),
            _private: (),
        },
    ))
}

/// A session that has not had its turn yet.
///
/// The pool is full, which is not a failure and not a run: the row
/// says queued and carries no counts, because nothing has happened in
/// it to count.
fn queued_report(name: &str) -> SessionReport {
    SessionReport {
        session: name.to_string(),
        opened: false,
        outcome: None,
        turns_completed: 0,
        calls_settled: 0,
        calls_failed: 0,
        calls_denied: 0,
        error: None,
    }
}

/// A session whose worker has started and has not finished.
///
/// Its counts are the ones the fleet cannot see yet, so the row shows
/// none rather than a zero it would be inventing.
fn running_report(name: &str) -> SessionReport {
    SessionReport {
        session: name.to_string(),
        opened: true,
        outcome: None,
        turns_completed: 0,
        calls_settled: 0,
        calls_failed: 0,
        calls_denied: 0,
        error: None,
    }
}
