//! Resume folding: a replayed transcript taller than the viewport folds
//! its head behind a resume frame, while a short replay stays verbatim.
//!
//! The open path records a pending fold before the first frame exists;
//! `finalize_resume_fold` settles it against caller-measured row counts
//! (one per transcript line, in line order) once the viewport is known.
//! These fixtures drive that contract directly: no renderer, no width
//! engine — counts are fabricated, which is exactly what lets a single
//! giant turn be pinned without a 5 000-character string.
use eve_frontend::view::SessionView;

/// Ten short turns against a 24-row viewport: everything fits, so the
/// pending fold dissolves with no boundary and no frame — verbatim.
#[test]
fn short_replay_stays_verbatim_with_no_frame() {
    let mut view = SessionView::new();
    for turn in 0..5 {
        view.push_user(&format!("question {turn}"));
        view.begin_assistant();
        view.append_chunk(&format!("answer {turn}"));
    }
    assert_eq!(view.lines().len(), 10);
    view.set_pending_resume_fold(0);
    assert!(view.has_pending_resume_fold());
    view.set_viewport_height(24);
    view.finalize_resume_fold(&[1u16; 10]);
    assert!(
        !view.has_pending_resume_fold(),
        "a settled resume leaves nothing pending"
    );
    assert_eq!(
        view.resume_fold_boundary(),
        None,
        "a replay that fits stays verbatim: no boundary"
    );
    assert_eq!(view.resume_frame_entry(), None, "and no frame row is built");
}

/// Thirty one-row lines against a 10-row viewport: the newest eight
/// (viewport minus the two-row frame reserve) stay below the frame.
#[test]
fn tall_replay_folds_to_a_viewport_fit_tail() {
    let mut view = SessionView::new();
    for turn in 0..15 {
        view.push_user(&format!("question {turn}"));
        view.begin_assistant();
        view.append_chunk(&format!("answer {turn}"));
    }
    view.set_pending_resume_fold(0);
    view.set_viewport_height(10);
    view.finalize_resume_fold(&[1u16; 30]);
    assert_eq!(view.resume_fold_boundary(), Some(22));
    let (users, turns) = view
        .resume_fold_counts()
        .expect("a folded resume reports its counts");
    assert_eq!((users, turns), (11, 11));
    let frame = view
        .resume_frame_entry()
        .expect("a folded resume builds its frame");
    assert!(
        frame.text.contains("11 user line(s)") && frame.text.contains("11 assistant turn(s)"),
        "the frame carries the folded counts: {:?}",
        frame.text
    );
    assert!(
        frame
            .text
            .contains("/compact folds older turns into a summary"),
        "the frame carries the escape pointer: {:?}",
        frame.text
    );
}

/// Three lines where the middle one wraps to fifty rows: the walk is
/// over rendered rows, not turns, so one giant turn folds on its own.
#[test]
fn a_single_giant_turn_folds_by_rows_not_turns() {
    let mut view = SessionView::new();
    view.push_user("small");
    view.begin_assistant();
    view.append_chunk("giant");
    view.push_user("tail");
    view.set_pending_resume_fold(0);
    view.set_viewport_height(10);
    view.finalize_resume_fold(&[1, 50, 1]);
    // Eight rows of tail budget hold the newest line only: 1 + 50
    // already exceeds it, so the boundary lands before the giant.
    assert_eq!(view.resume_fold_boundary(), Some(2));
    assert_eq!(view.resume_fold_counts(), Some((1, 1)));
}

/// No viewport yet (the buffer-fixture shape, pre-first-frame): the
/// pending fold survives for the next frame rather than folding blind.
#[test]
fn no_viewport_keeps_the_pending_fold() {
    let mut view = SessionView::new();
    view.push_user("question");
    view.begin_assistant();
    view.append_chunk("answer");
    view.set_pending_resume_fold(0);
    view.finalize_resume_fold(&[1, 1]);
    assert!(
        view.has_pending_resume_fold(),
        "without geometry the resume waits"
    );
    assert_eq!(view.resume_fold_boundary(), None);
}

/// Counts measured against a different transcript revision describe
/// nothing: stay verbatim and retry next frame, never fold blind.
#[test]
fn stale_counts_keep_the_resume_verbatim() {
    let mut view = SessionView::new();
    for turn in 0..15 {
        view.push_user(&format!("question {turn}"));
        view.begin_assistant();
        view.append_chunk(&format!("answer {turn}"));
    }
    view.set_pending_resume_fold(0);
    view.set_viewport_height(10);
    view.finalize_resume_fold(&[1u16; 12]);
    assert!(
        view.has_pending_resume_fold(),
        "a length mismatch retries rather than misfolds"
    );
    assert_eq!(view.resume_fold_boundary(), None);
}

/// Clearing the transcript destroys what the fold described: the frame
/// must go with it rather than mark rows that no longer exist.
#[test]
fn clearing_the_transcript_clears_the_fold() {
    let mut view = SessionView::new();
    for turn in 0..15 {
        view.push_user(&format!("question {turn}"));
        view.begin_assistant();
        view.append_chunk(&format!("answer {turn}"));
    }
    view.set_pending_resume_fold(0);
    view.set_viewport_height(10);
    view.finalize_resume_fold(&[1u16; 30]);
    assert_eq!(view.resume_fold_boundary(), Some(22));
    view.clear_transcript();
    assert_eq!(view.resume_fold_boundary(), None);
    assert_eq!(view.resume_frame_entry(), None);
}
