//! Fleet fixtures: many sessions, one observer, isolated state.

use eve_fleet::{spawn, FleetSpec, RunOutcome, ScriptEvent};

fn work_script(tool: &str) -> Vec<ScriptEvent> {
    vec![
        ScriptEvent::Text("fleet check-in".to_string()),
        ScriptEvent::ToolCall {
            id: "call-1".to_string(),
            name: tool.to_string(),
            args: b"{}".to_vec(),
        },
        ScriptEvent::TurnEnd,
        ScriptEvent::RunEnd,
    ]
}

fn spec(sessions: usize, tools: &[&str], tool: &str) -> FleetSpec {
    FleetSpec {
        sessions,
        turns_each: 8,
        tools: tools.iter().map(|name| name.to_string()).collect(),
        scripts: (0..sessions).map(|_| work_script(tool)).collect(),
    }
}

fn scratch(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "eve-fleet-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("scratch");
    dir
}

#[test]
fn fleet_runs_many_sessions_under_one_observer() {
    let dir = scratch("many");
    let (handle, mut observer) = spawn(&dir, &spec(8, &["echo"], "echo")).expect("spawn");
    // Poll mid-run: only liveness, no count assertions — scheduling varies.
    let _ = observer.poll();
    handle.join();
    let mut reports = observer.poll();
    reports.sort_by(|a, b| a.session.cmp(&b.session));
    assert_eq!(reports.len(), 8, "one report per session");
    for (i, report) in reports.iter().enumerate() {
        assert_eq!(report.session, format!("s-{i}"), "session {i} named");
        assert!(report.opened, "session {i} opened");
        assert_eq!(report.error, None, "session {i} clean");
        assert_eq!(report.outcome, Some(RunOutcome::Completed));
        assert_eq!(report.calls_settled, 1, "session {i} settled its call");
        assert_eq!(report.calls_denied, 0);
        assert!(report.turns_completed >= 1);
    }
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn fleet_counts_denied_calls_without_losing_the_session() {
    let dir = scratch("denied");
    // Script calls a tool the session never committed: the approval
    // gate refuses, the session still completes.
    let (handle, mut observer) = spawn(&dir, &spec(2, &["echo"], "ghost")).expect("spawn");
    handle.join();
    let reports = observer.poll();
    assert_eq!(reports.len(), 2);
    for report in &reports {
        assert!(report.opened);
        assert_eq!(report.error, None);
        assert_eq!(report.calls_settled, 0);
        assert_eq!(report.calls_denied, 1, "unknown tool refused: {report:?}");
    }
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn fleet_refuses_out_of_bound_session_counts() {
    let dir = scratch("bounds");
    let tools = vec!["echo".to_string()];
    let script = work_script("echo");
    let zero = FleetSpec {
        sessions: 0,
        turns_each: 8,
        tools: tools.clone(),
        scripts: vec![script.clone()],
    };
    assert!(spawn(&dir, &zero).is_err(), "zero sessions refused");
    let huge = FleetSpec {
        sessions: 65,
        turns_each: 8,
        tools,
        scripts: vec![script],
    };
    assert!(spawn(&dir, &huge).is_err(), "65 sessions refused");
    std::fs::remove_dir_all(&dir).ok();
}

/// The doc's isolation claim, stated as the code implements it.
///
/// `spawn` creates every `s-{i}` root before starting any thread, so
/// a root it cannot create fails the whole spawn. The per-session
/// `opened: false` + `error` path exists in `run_one` but is not
/// reachable this way — the doc used to claim an `OpenFailed`
/// outcome and a per-session report that never occurs.
///
/// Also pins the happy path: every session opens, and no session
/// carries an error or a stray outcome.
#[test]
fn spawn_refuses_a_blocked_root_rather_than_reporting_per_session() {
    let dir = scratch("blocked-root");
    let good = spec(4, &["echo"], "echo");

    // Happy path first: four sessions, all opened, all clean.
    let (handle, mut observer) = spawn(&dir, &good).expect("spawn");
    handle.join();
    let reports = observer.poll();
    assert_eq!(reports.len(), 4, "one report per session: {reports:?}");
    for report in &reports {
        assert!(report.opened, "{} opened: {report:?}", report.session);
        assert_eq!(report.error, None, "{} has no error", report.session);
        assert_eq!(
            report.outcome,
            Some(RunOutcome::Completed),
            "{} completed",
            report.session
        );
    }

    // Block one root with a regular file: spawn refuses outright, and
    // no observer/handle pair is produced to report per-session. The
    // error names the session that could not get a root, so an
    // operator can see which root is at fault without a fixture per
    // session.
    let blocked = dir.join("s-1");
    std::fs::remove_dir_all(&blocked).expect("rm root");
    std::fs::write(&blocked, b"not a directory").expect("block");
    let refused = spawn(&dir, &good);
    let refusal = refused.expect_err("blocked root refuses the fleet");
    assert!(
        refusal.contains("s-1"),
        "the refusal names the root at fault: {refusal:?}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// The states a worker can be in, and the words they carry.
///
/// The vocabulary is the operator's: one word per row, and the word
/// says what to do next.
#[test]
fn a_worker_whose_call_waited_for_a_human_reads_waiting_for_a_human() {
    let dir = scratch("waiting");
    // The destructive gate is armed, so a call to an execution-shaped
    // tool asks first. Nobody answers in a headless fleet, so the call
    // is denied — and the worker is left waiting for a person.
    let scripts = vec![vec![
        ScriptEvent::Text("fleet check-in".to_string()),
        ScriptEvent::ToolCall {
            id: "call-1".to_string(),
            name: "fleet/exec".to_string(),
            args: b"{}".to_vec(),
        },
        ScriptEvent::TurnEnd,
        ScriptEvent::RunEnd,
    ]];
    let spec = FleetSpec {
        sessions: 1,
        turns_each: 8,
        tools: vec!["fleet/exec".to_string()],
        scripts,
    };
    let (handle, mut observer) = spawn(&dir, &spec).expect("spawn");
    handle.join();
    let reports = observer.poll();
    assert_eq!(reports.len(), 1);
    let report = &reports[0];
    assert_eq!(
        report.calls_denied, 1,
        "the asked call was denied: {report:?}"
    );
    assert_eq!(
        report.state(),
        eve_fleet::WorkerState::WaitingForHuman,
        "a denied call leaves the worker waiting for a human: {report:?}"
    );
    assert!(
        report.state().needs_a_human(),
        "and that is the state a person can unblock"
    );
    // The denial outranks the run's own completion: the turn ended,
    // but the thing that needs a person did not.
    assert_eq!(report.outcome, Some(RunOutcome::Completed));
    std::fs::remove_dir_all(&dir).ok();
}

/// A worker whose run stopped without delivering is verifying, not
/// failed: the work is unfinished and unproven, which is a different
/// fact from broken.
#[test]
fn a_worker_that_ran_out_of_turns_reads_verifying() {
    let dir = scratch("verifying");
    // The script never ends the run, so the loop exhausts its turn
    // budget and stops mid-work.
    let scripts = vec![vec![
        ScriptEvent::Text("fleet check-in".to_string()),
        ScriptEvent::TurnEnd,
    ]];
    let spec = FleetSpec {
        sessions: 1,
        turns_each: 2,
        tools: vec!["fleet/echo".to_string()],
        scripts,
    };
    let (handle, mut observer) = spawn(&dir, &spec).expect("spawn");
    handle.join();
    let reports = observer.poll();
    assert_eq!(reports.len(), 1);
    let report = &reports[0];
    assert_eq!(
        report.outcome,
        Some(RunOutcome::TurnLimit),
        "the worker ran out of turns: {report:?}"
    );
    assert_eq!(
        report.state(),
        eve_fleet::WorkerState::Verifying,
        "unfinished work is verifying, not failed: {report:?}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// A finished worker reads done, and a broken one reads failed.
#[test]
fn a_finished_worker_reads_done_and_a_broken_one_reads_failed() {
    let dir = scratch("done");
    let (handle, mut observer) = spawn(&dir, &spec(1, &["echo"], "echo")).expect("spawn");
    handle.join();
    let reports = observer.poll();
    assert_eq!(reports.len(), 1);
    assert_eq!(
        reports[0].state(),
        eve_fleet::WorkerState::Done,
        "a completed run is done: {reports:?}"
    );
    std::fs::remove_dir_all(&dir).ok();

    // A session that never opened is failed, whatever else it says.
    let broken = eve_fleet::SessionReport {
        session: "s-0".to_string(),
        opened: false,
        outcome: None,
        turns_completed: 0,
        calls_settled: 0,
        calls_failed: 0,
        calls_denied: 0,
        error: Some("open: refused".to_string()),
    };
    assert_eq!(broken.state(), eve_fleet::WorkerState::Failed);
}

/// One brief per worker: a fleet whose briefs do not match its
/// workers is refused, because a fleet that repeats a brief is a
/// fixture pretending to be a fleet.
#[test]
fn a_fleet_whose_briefs_do_not_match_its_workers_is_refused() {
    let dir = scratch("briefs");
    let mut mismatched = spec(3, &["echo"], "echo");
    mismatched.scripts = vec![work_script("echo")];
    let refusal = spawn(&dir, &mismatched).expect_err("one brief for three workers refuses");
    assert!(
        refusal.contains("briefs"),
        "the refusal names the briefs: {refusal:?}"
    );
    std::fs::remove_dir_all(&dir).ok();
}
