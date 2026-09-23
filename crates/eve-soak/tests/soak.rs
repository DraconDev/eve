//! EVE-50 gate: both planned scenarios run against thresholds
//! declared before either run. Reports record measurements,
//! accepted/rejected work, and state preservation. A threshold
//! breach fails here; the fix must change the system, never the
//! declared numbers.

use eve_soak::scenario::{run_scenario, Scenario};

/// Serial gate: both scenarios share one test-process tree, so the
/// quiescent idle-CPU window of one must never overlap the load
/// phase of the other (the tree genuinely would not be idle).
static SOAK_SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn single_plugin_baseline_meets_declared_thresholds() {
    let _guard = SOAK_SERIAL.lock().expect("soak serial");
    let report = run_scenario(Scenario::BASELINE);
    println!("{}", report.render());
    assert!(report.accepted >= 200, "sustained load accepted");
    assert!(report.saturation_rejections > 0, "quota stopped work");
    assert!(report.state_survived, "acknowledged state byte-exact");
    assert!(report.snapshot_failed_safely, "oversize snapshot skips");
    assert!(report.passed(), "baseline meets every threshold");
}

#[test]
fn multi_plugin_slow_observer_meets_declared_thresholds() {
    let _guard = SOAK_SERIAL.lock().expect("soak serial");
    let report = run_scenario(Scenario::MULTI_SLOW);
    println!("{}", report.render());
    assert!(report.accepted >= 300, "sustained load accepted");
    assert!(report.saturation_rejections > 0, "quota stopped work");
    assert!(report.state_survived, "acknowledged state byte-exact");
    assert!(report.observer_converged, "lagging observer resyncs");
    assert!(report.passed(), "multi-plugin run meets every threshold");
}
