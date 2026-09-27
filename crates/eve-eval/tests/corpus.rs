//! R4 gate: the committed fixture corpus replays green.
//!
//! Unlike the record-then-replay tests, these fixtures were recorded
//! once and committed: a behavior change anywhere in the loop,
//! gate, or executor surfaces here as a mismatch. An empty or
//! missing corpus fails — a deleted baseline must never pass.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use eve_eval::{run_suite, EvalVerdict, Fixture};

static SEQ: AtomicU64 = AtomicU64::new(0);

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "evecorpus-{}-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::SeqCst),
        name
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch");
    dir
}

fn corpus_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures")
}

#[test]
fn committed_corpus_replays_green() {
    let dir = corpus_dir();
    let mut paths: Vec<PathBuf> = std::fs::read_dir(&dir)
        .expect("corpus dir readable")
        .map(|entry| entry.expect("corpus entry").path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "eval"))
        .collect();
    paths.sort();
    assert!(
        !paths.is_empty(),
        "corpus must hold fixtures: {}",
        dir.display()
    );
    let mut fixtures = Vec::with_capacity(paths.len());
    for path in &paths {
        fixtures.push(Fixture::load(path).expect("corpus fixture parses"));
    }
    // Non-vacuous: the corpus pins admission, denial, and multi-call order.
    let admits: usize = fixtures
        .iter()
        .flat_map(|fixture| fixture.expect.iter())
        .filter(|event| matches!(event, eve_eval::ExpectEvent::Admit(_)))
        .count();
    assert!(admits >= 4, "corpus must pin admissions, got {admits}");
    let report = run_suite(&scratch("corpus"), &fixtures).expect("suite runs");
    assert_eq!(report.results.len(), fixtures.len());
    for (name, verdict) in &report.results {
        assert_eq!(*verdict, EvalVerdict::Match, "{name} must match");
    }
    assert!(report.passed());
}
