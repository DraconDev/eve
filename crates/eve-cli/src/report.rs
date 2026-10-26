//! Static run report for non-TUI surfaces.
//!
//! The fullscreen TUI shows what a run is doing while it moves; this
//! module says what a run did once it settled, as static text. It reads
//! the settled [`SessionView`] — transcript lines, tool rows with their
//! measured `took` fact, the banner, the status snapshot — exactly like
//! `/copy` reads the settled text, and writes nothing to a pipe: pretty
//! output goes to a terminal or to a file, never to redirected stdout
//! unasked (`docs/design/plain-cli-v0.md`).
//!
//! Durations are facts at settle time: the renderer reads `took`, never
//! a clock. The shape is the TUI strip's own rule — `4.2s`, then
//! `1m 30s`, then `2h 3m 4s` — one rule, not two
//! (`crates/eve-tui/src/render.rs`, `format_elapsed`).

use eve_frontend::view::SessionView;
use std::time::Duration;

/// The duration in the shape a duration is read: `4.2s`, then
/// `1m 30s`, then `2h 3m 4s`. The same rule the TUI strip uses.
pub fn format_took(took: Duration) -> String {
    let seconds = took.as_secs_f64();
    if seconds < 60.0 {
        return format!("{seconds:.1}s");
    }
    let total = took.as_secs();
    let minutes = total / 60;
    let remainder = total % 60;
    if minutes < 60 {
        return format!("{minutes}m {remainder}s");
    }
    format!("{}h {}m {}s", minutes / 60, minutes % 60, remainder)
}

/// Render the settled run as a static report: header, transcript, calls
/// with their durations, and spend. Plain text, no escape sequences.
pub fn render_run_report(view: &SessionView, outcome: &str) -> String {
    let mut out = String::new();
    let header = view
        .status()
        .map(|status| status.line())
        .filter(|line| !line.is_empty())
        .unwrap_or_else(|| "session".to_string());
    out.push_str(&format!("run report: {header}\n"));
    out.push_str(&format!("outcome: {outcome}\n"));
    if let Some(banner) = view.banner() {
        match banner {
            eve_frontend::view::Banner::Error(text) => {
                out.push_str(&format!("banner: error: {text}\n"));
            }
            eve_frontend::view::Banner::Cancelled(text) => {
                out.push_str(&format!("banner: cancelled {text}\n"));
            }
        }
    }
    out.push_str("\ntranscript:\n");
    for line in view.lines() {
        out.push_str(&format!("{}{}\n", line.role.tag(), line.text));
    }
    out.push_str("\ncalls:\n");
    if view.tools().is_empty() {
        out.push_str("(no calls)\n");
    }
    for row in view.tools() {
        let mut entry = format!("{}  {}", row.name, row.subject);
        entry.push_str(&format!("  {}", row.status.token()));
        if !row.reason.is_empty() {
            entry.push_str(&format!(": {}", row.reason));
        }
        if let Some(took) = row.took {
            entry.push_str(&format!("  Took {}", format_took(took)));
        }
        entry.push('\n');
        out.push_str(&entry);
    }
    let state = view.status().map(|status| &status.state);
    if let Some(state) = state {
        if !state.is_empty() {
            out.push_str("\nspend:\n");
            out.push_str(&format!(
                "tokens: in {} out {}\n",
                state.tokens_in, state.tokens_out
            ));
            out.push_str(&format!(
                "cost: ${:.3}\n",
                state.cost_micro as f64 / 1_000_000.0
            ));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use eve_frontend::view::ToolStatus;

    fn view_with_a_settled_call() -> SessionView {
        let mut view = SessionView::new();
        view.push_user("run the tests");
        view.set_tool_detail("bash/run", ToolStatus::Running, "sleep 8", "");
        view.settle_tool("bash/run", ToolStatus::Done, Duration::from_millis(4200));
        view
    }

    #[test]
    fn the_report_names_the_call_and_how_long_it_took() {
        let report = render_run_report(&view_with_a_settled_call(), "done");
        assert!(
            report.contains("bash/run  sleep 8  done  Took 4.2s"),
            "the settled row says how long the call took: {report}"
        );
    }

    #[test]
    fn the_report_carries_the_transcript_with_roles() {
        let report = render_run_report(&view_with_a_settled_call(), "done");
        assert!(
            report.contains("you: run the tests"),
            "the transcript is in the report: {report}"
        );
    }

    #[test]
    fn a_short_call_still_reads_in_seconds() {
        assert_eq!(format_took(Duration::from_secs(59)), "59.0s");
        assert_eq!(format_took(Duration::from_secs(90)), "1m 30s");
    }

    /// The fixture's full report, pinned word for word: the sample in
    /// `docs/reviews/live-run-report.txt` is this string, and a renderer
    /// change fails here before it can silently drift from the sample.
    #[test]
    fn the_fixture_report_reads_exactly() {
        let report = render_run_report(&view_with_a_settled_call(), "done");
        assert_eq!(
            report,
            "run report: session\n\
             outcome: done\n\
             \n\
             transcript:\n\
             you: run the tests\n\
             \n\
             calls:\n\
             bash/run  sleep 8  done  Took 4.2s\n"
        );
    }
}
