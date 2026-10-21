//! The run's live state, and what each call acted on.
//!
//! Two facts the frame shows that the view model has to carry: what
//! the run is doing right now, and what each tool call acted on. Both
//! are asserted here rather than in a renderer fixture, because a
//! renderer fixture can only show what a surface chose to draw — the
//! claim that the *model* carries the fact is the one a surface
//! cannot make.

use eve_frontend::view::{ActivityPhase, SessionView, ToolStatus};

#[test]
fn the_activity_names_the_phase_and_its_subject() {
    let mut view = SessionView::new();
    view.set_activity(
        ActivityPhase::Running,
        Some("bash/run  cargo test --workspace".to_string()),
    );
    let activity = view.activity().expect("a live run");
    assert_eq!(activity.phase, ActivityPhase::Running);
    assert_eq!(
        activity.subject.as_deref(),
        Some("bash/run  cargo test --workspace")
    );
    assert_eq!(activity.phase.word(), "running");
}

#[test]
fn an_idle_surface_has_no_live_state() {
    let view = SessionView::new();
    assert!(
        view.activity().is_none(),
        "a surface with nothing running shows no live state"
    );
}

#[test]
fn a_pending_prompt_is_the_state_and_hides_the_row() {
    let mut view = SessionView::new();
    view.set_activity(
        ActivityPhase::Running,
        Some("bash/run  cargo test --workspace".to_string()),
    );
    view.show_permission("bash/run", "cargo test --workspace", true, true);
    // The prompt says what is running and asks the question; a second
    // row saying the same thing is the same fact twice.
    assert!(
        view.activity().is_none(),
        "the prompt is the state while it is up"
    );
    // The state itself survives the prompt: the step that is running
    // after the answer is the truth about the run, and the elapsed
    // reading of it does not restart because a question was asked.
    assert!(
        view.live_activity().is_some(),
        "the run's state is not lost behind a prompt"
    );
}

#[test]
fn a_tool_row_carries_what_the_call_acted_on_and_why_it_failed() {
    let mut view = SessionView::new();
    view.set_tool_detail(
        "fs/read",
        ToolStatus::Failed,
        "crates/eve-core/src/lib.rs",
        "path escapes the plugin root",
    );
    let row = view.tools().first().expect("a tool row");
    assert_eq!(row.name, "fs/read");
    assert_eq!(row.status, ToolStatus::Failed);
    assert_eq!(row.subject, "crates/eve-core/src/lib.rs");
    assert_eq!(row.reason, "path escapes the plugin root");
}

#[test]
fn a_status_update_keeps_the_subject_and_the_reason_it_was_given() {
    let mut view = SessionView::new();
    view.set_tool_detail(
        "fs/read",
        ToolStatus::Running,
        "crates/eve-core/src/lib.rs",
        "",
    );
    // Another call of the same tool settles: the strip's status moves,
    // and the subject the call acted on stays with the row.
    view.set_tool("fs/read", ToolStatus::Done);
    let row = view.tools().first().expect("a tool row");
    assert_eq!(row.status, ToolStatus::Done);
    assert_eq!(row.subject, "crates/eve-core/src/lib.rs");
}

#[test]
fn a_call_that_is_not_failing_carries_no_reason() {
    let mut view = SessionView::new();
    view.set_tool_detail("fs/read", ToolStatus::Failed, "a.txt", "the old reason");
    // The same tool runs again and succeeds: the old reason must not
    // sit next to the new outcome.
    view.set_tool_detail("fs/read", ToolStatus::Done, "b.txt", "");
    let row = view.tools().first().expect("a tool row");
    assert_eq!(row.status, ToolStatus::Done);
    assert!(row.reason.is_empty(), "a success has no reason: {row:?}");
    assert_eq!(row.subject, "b.txt");
}
