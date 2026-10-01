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
        script: work_script(tool),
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
        script: script.clone(),
    };
    assert!(spawn(&dir, &zero).is_err(), "zero sessions refused");
    let huge = FleetSpec {
        sessions: 65,
        turns_each: 8,
        tools,
        script,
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
