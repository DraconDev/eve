//! Session-facing bounded fan-out.
//!
//! One place builds the request, resolves the worker program, and turns a
//! [`FanoutReport`] into the lines a session shows. The contract itself --
//! supervised children, bounded calls, one terminal record per worker --
//! lives in `eve-fanout`; this module is the host's half: which program a
//! worker is, and what an operator is told when one dies.

use eve_fanout::{
    Fanout, FanoutConfig, FanoutReport, StopFlag, WorkerOutcome, WorkerProgram, WorkerSpec,
};
use eve_supervise::SuperviseConfig;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Environment override for the worker program. The default is the running
/// `eve` binary in its `worker` mode; an operator who ships a different
/// worker implementation points this at it. It is a path, never a search:
/// the supervision layer refuses anything that is not absolute, and so does
/// the fan-out.
pub const WORKER_PROGRAM_ENV: &str = "EVE_WORKER_PROGRAM";
/// Default per-worker call deadline for a session fan-out. A worker is an
/// agent turn, so the bound is minutes; a session that wants a shorter one
/// asks for it in configuration, not by editing a worker.
pub const DEFAULT_CALL_DEADLINE: Duration = Duration::from_secs(600);
/// Default number of workers that may be in flight at once.
pub const DEFAULT_CONCURRENCY: usize = 4;

/// The program every worker in this fan-out is started from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerLaunch {
    /// Absolute program path.
    pub program: PathBuf,
    /// Arguments the program is started with, before the session's
    /// `--session-root`/`--session` pair.
    pub args: Vec<String>,
}

impl WorkerLaunch {
    /// The default launch: this `eve` binary in worker mode.
    pub fn default_launch() -> Result<Self, String> {
        if let Some(raw) = std::env::var_os(WORKER_PROGRAM_ENV) {
            let program = PathBuf::from(raw);
            if program.is_absolute() {
                return Ok(Self {
                    program,
                    args: Vec::new(),
                });
            }
            return Err(format!(
                "{WORKER_PROGRAM_ENV} must be an absolute path: {}",
                program.display()
            ));
        }
        let program = std::env::current_exe()
            .map_err(|error| format!("cannot locate the running eve binary: {error}"))?;
        Ok(Self {
            program,
            args: vec!["worker".to_string()],
        })
    }
}

/// Bounds a session fan-out runs under. Defaults are the shipped ones.
pub fn session_config() -> FanoutConfig {
    FanoutConfig {
        concurrency: DEFAULT_CONCURRENCY,
        call_deadline: DEFAULT_CALL_DEADLINE,
        supervise: SuperviseConfig::default(),
        ..FanoutConfig::default()
    }
}

/// The worker request for `count` workers over one task.
///
/// Every worker gets the same brief: v0 has no per-worker templating, and
/// saying so is better than inventing a delimiter an operator would have to
/// learn. What each worker *does* get is its own durable identity, its own
/// session root, and its own fresh context.
pub fn specs(count: usize, task: &str) -> Vec<WorkerSpec> {
    (1..=count)
        .map(|index| WorkerSpec {
            name: format!("w{index}"),
            task: task.as_bytes().to_vec(),
            context: Vec::new(),
        })
        .collect()
}

/// Runs one fan-out under a session root. Refusals (a bad count, a
/// relative worker program, an unopenable journal) come back as a sentence
/// the session shows; a worker that fails is *not* a refusal -- it is a
/// settled failure in the report and in the journal.
pub fn run(
    root: &Path,
    launch: &WorkerLaunch,
    workers: &[WorkerSpec],
    stop: &StopFlag,
) -> Result<FanoutReport, String> {
    let program = WorkerProgram::new(launch.program.clone(), launch.args.clone())
        .map_err(|error| error.to_string())?;
    // The parent is the session this root journals under, not the opening
    // default: after a `/new` the live loop is `chat-1`, and a fan-out
    // that journals under `chat` attributes its spawn facts and every
    // per-worker terminal to a session the root never had.
    let parent = crate::session::live_session_id(root);
    // The nesting depth of the session running this fan-out comes from the
    // environment, because the only thing that can know it is the parent
    // process: a user session declares nothing and is depth 0, and a
    // worker a fan-out already started carries the depth it was stamped
    // with. Unset or unparsable is a user session rather than an error --
    // a fan-out run by hand at a terminal has no parent to declare one.
    let depth = std::env::var(eve_fanout::FANOUT_DEPTH_ENV)
        .ok()
        .and_then(|raw| raw.trim().parse::<u32>().ok())
        .unwrap_or(0);
    let mut fanout = Fanout::new(root, parent, program, session_config()).with_depth(depth);
    fanout.run(workers, stop).map_err(|error| error.to_string())
}

/// One line per worker, plus a total, in request order. A failed worker
/// says why: a fan-out that only reported "not ok" would leave an operator
/// reading the journal to find out which worker died and how.
pub fn report_lines(report: &FanoutReport) -> Vec<String> {
    let mut lines = Vec::with_capacity(report.results.len() + 1);
    for result in &report.results {
        let detail = match &result.outcome {
            WorkerOutcome::Completed {
                summary,
                output_bytes,
            } => {
                if summary.is_empty() {
                    format!("completed ({output_bytes} bytes)")
                } else {
                    format!("{summary} ({output_bytes} bytes)")
                }
            }
            WorkerOutcome::Failed { reason } => format!("failed: {reason}"),
            WorkerOutcome::Unknown { reason } => format!("unknown: {reason}"),
            // An unsettled worker's terminal was never written, so the
            // journal still shows it as running. Saying "failed" here would
            // claim a durable fact the disk refused.
            WorkerOutcome::Unsettled { reason } => {
                format!("unsettled (the journal still shows it running): {reason}")
            }
        };
        lines.push(format!("worker {} — {detail}", result.child_session));
    }
    lines.push(format!(
        "fan-out: {} completed, {} unsettled of {}",
        report.completed(),
        report.unsettled(),
        report.results.len()
    ));
    lines
}

/// Projects the durable worker record of a session root for a reader (the
/// CLI fan-out status path; the retired workbench route read it before —
/// see `docs/design/web-retirement.md`). A root that never ran a fan-out
/// reads as empty and creates nothing. Covered by the session fan-out
/// tests; the `allow` is for non-test builds where no production caller
/// names it yet.
#[allow(dead_code)]
pub fn worker_rows(root: &Path) -> Result<Vec<eve_fanout::WorkerStatus>, String> {
    let parent =
        eve_core::SessionId::new("chat").map_err(|error| format!("session identity: {error}"))?;
    eve_fanout::read_workers(root, &parent).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_worker_gets_its_own_identity_and_the_same_brief() {
        let workers = specs(3, "read the readme");
        assert_eq!(workers.len(), 3);
        assert_eq!(
            workers.iter().map(|w| w.name.as_str()).collect::<Vec<_>>(),
            vec!["w1", "w2", "w3"]
        );
        assert!(workers.iter().all(|w| w.task == b"read the readme"));
        assert!(workers.iter().all(|w| w.context.is_empty()));
    }

    #[test]
    fn a_report_line_says_which_worker_died_and_why() {
        let report = FanoutReport {
            results: vec![
                eve_fanout::WorkerResult {
                    child_session: "worker-w1-1".to_string(),
                    outcome: WorkerOutcome::Completed {
                        summary: "read the readme".to_string(),
                        output_bytes: 24,
                    },
                },
                eve_fanout::WorkerResult {
                    child_session: "worker-w2-2".to_string(),
                    outcome: WorkerOutcome::Failed {
                        reason: "plugin eve-worker-w2-2: exited during handshake".to_string(),
                    },
                },
            ],
        };
        let lines = report_lines(&report);
        assert_eq!(lines[0], "worker worker-w1-1 — read the readme (24 bytes)");
        assert!(
            lines[1].starts_with("worker worker-w2-2 — failed: plugin eve-worker-w2-2"),
            "the dead worker is named and explained: {}",
            lines[1]
        );
        assert_eq!(lines[2], "fan-out: 1 completed, 1 unsettled of 2");
    }
}
