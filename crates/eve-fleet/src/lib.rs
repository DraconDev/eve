//! Headless fleet mode: many sessions under one observer.
//!
//! One [`Fleet`] owns N sessions; one [`FleetObserver`] sees them all.
//! Each session runs on its own thread with its own root dir (own
//! journal, own kernel lock — sessions never share state), a scripted
//! provider, and an echo executor. Sessions report home over an mpsc
//! channel; a session that fails to open reports [`SessionReport`]
//! with `opened: false` instead of wedging the observer.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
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

/// What the fleet runs: identical scripts, isolated sessions.
#[derive(Debug, Clone)]
pub struct FleetSpec {
    /// Session count, capped at [`MAX_SESSIONS`].
    pub sessions: usize,
    /// Turn budget per session.
    pub turns_each: u32,
    /// Tool names the fixture plugin commits in every session.
    pub tools: Vec<String>,
    /// Provider script, cloned per session.
    pub script: Vec<ScriptEvent>,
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

/// The single observer over every fleet session.
pub struct FleetObserver {
    _private: (),
    rx: Receiver<SessionReport>,
}

impl FleetObserver {
    /// Drains every report that has arrived; never blocks.
    pub fn poll(&mut self) -> Vec<SessionReport> {
        let mut out = Vec::new();
        while let Ok(report) = self.rx.try_recv() {
            out.push(report);
        }
        out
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

fn run_one(spec: &FleetSpec, root: PathBuf, name: String, tx: Sender<SessionReport>) {
    let report = run_one_inner(spec, &root, &name);
    let _ = tx.send(report);
}

fn run_one_inner(spec: &FleetSpec, root: &Path, name: &str) -> SessionReport {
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
    let events: VecDeque<ProviderEvent> = spec
        .script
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
        ApprovalPolicy::new(PolicyRule::Allow),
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

/// Spawns the fleet: one thread per session, one observer for all of
/// them. Session `i` is named `s-{i}` under `dir`. Returns the join
/// handle plus the observer; reports arrive as sessions finish.
pub fn spawn(dir: &Path, spec: &FleetSpec) -> Result<(FleetHandle, FleetObserver), String> {
    if spec.sessions == 0 || spec.sessions > MAX_SESSIONS {
        return Err(format!(
            "fleet sessions {} outside 1..={}",
            spec.sessions, MAX_SESSIONS
        ));
    }
    std::fs::create_dir_all(dir).map_err(|e| format!("fleet dir: {e}"))?;
    let (tx, rx) = mpsc::channel();
    let mut threads = Vec::with_capacity(spec.sessions);
    for i in 0..spec.sessions {
        let spec = spec.clone();
        let tx = tx.clone();
        let root = dir.join(format!("s-{i}"));
        // The loop opens (never creates) its journal dir: every root
        // exists before any thread starts, so a missing dir can never
        // read as an open failure mid-run.
        std::fs::create_dir_all(&root).map_err(|e| format!("fleet root s-{i}: {e}"))?;
        let name = format!("s-{i}");
        threads.push(
            std::thread::Builder::new()
                .name(name.clone())
                .spawn(move || run_one(&spec, root, name, tx))
                .map_err(|e| format!("spawn: {e}"))?,
        );
    }
    drop(tx);
    Ok((
        FleetHandle {
            threads,
            _private: (),
        },
        FleetObserver { rx, _private: () },
    ))
}
