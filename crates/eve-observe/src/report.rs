//! Redacted diagnostic reports.
//!
//! Reports carry allocations and attributions, never contents:
//! session-root prefixes render as `<session>`, processes by
//! basename, and no environment, argument, or file bytes are ever
//! collected. Missing metrics render as `missing: [...]` by name.

use crate::process::TreeSnapshot;
use crate::session::StorageSnapshot;

/// One redacted line per owned process plus the missing list.
pub fn render_tree(snapshot: &TreeSnapshot) -> String {
    let mut out = String::from("owned process tree:\n");
    for process in &snapshot.processes {
        out.push_str(&format!(
            "  pid={} ppid={} name={} threads={} fds={} rss_bytes={} cpu_ticks={}\n",
            process.pid,
            process.ppid,
            process.name,
            opt(process.threads),
            opt(process.fds),
            opt(process.rss_bytes),
            opt(process.cpu_ticks),
        ));
    }
    out.push_str(&format!("  total_rss_bytes={}\n", snapshot.total_rss_bytes));
    render_missing(&mut out, &snapshot.missing);
    out
}

/// Session storage with the root redacted to `<session>`.
pub fn render_storage(snapshot: &StorageSnapshot) -> String {
    let mut out = String::from("session storage (<session>):\n");
    let files = &snapshot.files;
    let bytes = &snapshot.bytes;
    out.push_str(&format!(
        "  segments files={} bytes={}\n",
        files.segments, bytes.segments
    ));
    out.push_str(&format!(
        "  recovery files={} bytes={}\n",
        files.recovery, bytes.recovery
    ));
    out.push_str(&format!(
        "  locks files={} bytes={}\n",
        files.locks, bytes.locks
    ));
    out.push_str(&format!(
        "  snapshots files={} bytes={}\n",
        files.snapshots, bytes.snapshots
    ));
    out.push_str(&format!(
        "  temp files={} bytes={}\n",
        files.temp, bytes.temp
    ));
    out.push_str(&format!(
        "  caches files={} bytes={}\n",
        files.caches, bytes.caches
    ));
    out.push_str(&format!(
        "  inbox files={} bytes={}\n",
        files.inbox, bytes.inbox
    ));
    out.push_str(&format!(
        "  scratch files={} bytes={}\n",
        snapshot.scratch_files, snapshot.scratch_bytes
    ));
    out.push_str(&format!(
        "  reserved_bytes={} budget_bytes={}\n",
        snapshot.reserved_bytes, snapshot.budget_bytes
    ));
    render_missing(&mut out, &snapshot.missing);
    out
}

fn opt(value: Option<u64>) -> String {
    value
        .map(|v| v.to_string())
        .unwrap_or_else(|| "missing".to_string())
}

fn render_missing(out: &mut String, missing: &[&'static str]) {
    if missing.is_empty() {
        out.push_str("  missing: none\n");
    } else {
        out.push_str(&format!("  missing: {}\n", missing.join(", ")));
    }
}
