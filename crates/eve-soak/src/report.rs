//! Soak reports: thresholds first, then measurements, then verdicts.
//!
//! The declaration block is rendered from
//! [`Thresholds::DECLARED`](crate::thresholds::Thresholds) before any
//! measurement is taken. Verdicts compare measured values against
//! those declared numbers; a breach fails the run.

use crate::thresholds::Thresholds;

/// Measured outcome of one scenario with threshold verdicts.
#[derive(Debug, Clone)]
pub struct ScenarioReport {
    pub name: &'static str,
    pub accepted: u64,
    pub rejected: u64,
    pub saturation_rejections: u64,
    pub rss_growth_pct: f64,
    pub idle_cpu_pct: f64,
    pub fd_growth: i64,
    pub storage_total: u64,
    pub quota_budget: u64,
    pub within_budget: bool,
    pub state_survived: bool,
    pub high_water: u64,
    pub snapshot_failed_safely: bool,
    pub snapshot_skipped_bytes: u64,
    pub snapshot_published: bool,
    pub snapshot_bytes: u64,
    pub observer_converged: bool,
    pub clean_shutdown: bool,
    pub storage_affribution: String,
    pub first_rejection: String,
    pub missing: Vec<&'static str>,
    /// One `(check, passed)` row per declared threshold.
    pub verdicts: Vec<(&'static str, bool)>,
}

impl ScenarioReport {
    /// Builds the report and evaluates every declared threshold.
    #[allow(clippy::too_many_arguments)]
    pub fn evaluate(
        name: &'static str,
        thresholds: Thresholds,
        accepted: u64,
        rejected: u64,
        saturation_rejections: u64,
        rss_growth_pct: f64,
        idle_cpu_pct: f64,
        fd_growth: i64,
        storage_total: u64,
        quota_budget: u64,
        within_budget: bool,
        state_survived: bool,
        high_water: u64,
        snapshot_failed_safely: bool,
        snapshot_skipped_bytes: u64,
        snapshot_published: bool,
        snapshot_bytes: u64,
        observer_converged: bool,
        clean_shutdown: bool,
        storage_affribution: String,
        first_rejection: Option<String>,
        missing: Vec<&'static str>,
    ) -> Self {
        let verdicts = vec![
            ("rss_growth", rss_growth_pct < thresholds.max_rss_growth_pct),
            ("idle_cpu", idle_cpu_pct < thresholds.max_idle_cpu_pct),
            ("fds_flat", fd_growth <= thresholds.max_fd_growth),
            (
                "storage_within_budget",
                !thresholds.storage_within_budget || within_budget,
            ),
            (
                "saturation_rejects",
                !thresholds.saturation_must_reject || saturation_rejections > 0,
            ),
            (
                "state_survives",
                !thresholds.state_must_survive || state_survived,
            ),
            ("snapshot_fails_safe", snapshot_failed_safely),
            ("snapshot_publishes", snapshot_published),
            ("observer_converges", observer_converged),
            ("clean_shutdown", clean_shutdown),
        ];
        Self {
            name,
            accepted,
            rejected,
            saturation_rejections,
            rss_growth_pct,
            idle_cpu_pct,
            fd_growth,
            storage_total,
            quota_budget,
            within_budget,
            state_survived,
            high_water,
            snapshot_failed_safely,
            snapshot_skipped_bytes,
            snapshot_published,
            snapshot_bytes,
            observer_converged,
            clean_shutdown,
            storage_affribution,
            first_rejection: first_rejection.unwrap_or_else(|| "none".to_string()),
            missing,
            verdicts,
        }
    }

    /// True when every declared threshold and safety check passed.
    pub fn passed(&self) -> bool {
        self.verdicts.iter().all(|(_, ok)| *ok)
    }

    /// Full report text: declaration, measurements, verdicts.
    pub fn render(&self) -> String {
        let mut out = format!("soak scenario: {}\n", self.name);
        out.push_str(&Thresholds::DECLARED.render_declaration());
        out.push_str(&format!(
            "measurements:\n  accepted={} rejected={} saturation_rejections={}\n  rss_growth_pct={:.2} idle_cpu_pct={:.2} fd_growth={}\n  storage_total={} quota_budget={} within_budget={}\n  high_water={} state_survived={}\n  snapshot_skipped_bytes={} snapshot_failed_safely={}\n  snapshot_published={} snapshot_bytes={}\n  observer_converged={} clean_shutdown={}\n  storage: {}\n  first_rejection: {}\n  missing: {}\n",
            self.accepted,
            self.rejected,
            self.saturation_rejections,
            self.rss_growth_pct,
            self.idle_cpu_pct,
            self.fd_growth,
            self.storage_total,
            self.quota_budget,
            self.within_budget,
            self.high_water,
            self.state_survived,
            self.snapshot_skipped_bytes,
            self.snapshot_failed_safely,
            self.snapshot_published,
            self.snapshot_bytes,
            self.observer_converged,
            self.clean_shutdown,
            self.storage_affribution,
            self.first_rejection,
            if self.missing.is_empty() {
                "none".to_string()
            } else {
                self.missing.join(", ")
            },
        ));
        out.push_str("verdicts:\n");
        for (check, ok) in &self.verdicts {
            out.push_str(&format!(
                "  {check}: {}\n",
                if *ok { "pass" } else { "FAIL" }
            ));
        }
        out.push_str(&format!(
            "overall: {}\n",
            if self.passed() { "pass" } else { "FAIL" }
        ));
        out
    }
}
