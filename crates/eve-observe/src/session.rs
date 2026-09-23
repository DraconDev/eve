//! Session storage measurement from the quota ledger.
//!
//! [`snapshot_storage`] scans a session root with
//! [`QuotaLedger`](eve_core::quota::QuotaLedger), classifying every
//! allocated file into the documented categories (segments,
//! recovery, locks, snapshots, temp/scratch, caches) with the
//! deterministic [`accounted_len`](eve_core::quota::accounted_len)
//! cost rule. Scratch files are the `temp` category (`*.tmp` plus
//! orphan sidecars). Outstanding in-memory reservations are reported
//! alongside disk truth. Foreign files refuse the snapshot with the
//! ledger's error — strangers must never silently break the budget.

use std::path::Path;

use eve_core::quota::{CategoryUsage, QuotaConfig, QuotaLedger};

/// Attributed storage snapshot of one session root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageSnapshot {
    /// Files counted, by category.
    pub files: CategoryUsage,
    /// Accounted bytes, by category.
    pub bytes: CategoryUsage,
    /// Scratch (`*.tmp`/orphan sidecar) file count. Always equals the
    /// temp-category file count; surfaced separately for attribution.
    pub scratch_files: u64,
    /// Scratch accounted bytes.
    pub scratch_bytes: u64,
    /// Outstanding in-memory reservations (evaporate on crash).
    pub reserved_bytes: u64,
    /// Quota budget the ledger was opened with.
    pub budget_bytes: u64,
    /// Metrics with no source; empty when the scan succeeded.
    pub missing: Vec<&'static str>,
}

/// Scans `root` with `budget_bytes` and reports attributed usage.
///
/// `reserve_bytes` models the caller-side outstanding reservations:
/// real ledgers carry them in memory, and a fresh scan cannot see
/// them, so the harness passes them explicitly to keep the report
/// attributable.
pub fn snapshot_storage(
    root: &Path,
    budget_bytes: u64,
    reserve_bytes: u64,
) -> Result<StorageSnapshot, String> {
    let mut ledger =
        QuotaLedger::scan(QuotaConfig { budget_bytes }, root).map_err(|error| error.to_string())?;
    // Model caller-side outstanding reservations through the real
    // ledger API so the report reflects live reservation state.
    ledger
        .reserve(reserve_bytes)
        .map_err(|error| error.to_string())?;
    let usage = ledger.usage();
    let on_disk = usage
        .segments
        .saturating_add(usage.recovery)
        .saturating_add(usage.locks)
        .saturating_add(usage.snapshots)
        .saturating_add(usage.temp)
        .saturating_add(usage.caches);
    let reserved_bytes = ledger.total().saturating_sub(on_disk);
    let (files, bytes) = count_by_category(root).map_err(|error| error.to_string())?;
    debug_assert_eq!(bytes, usage, "category walk matches ledger truth");
    Ok(StorageSnapshot {
        files,
        bytes,
        scratch_files: files.temp,
        scratch_bytes: bytes.temp,
        reserved_bytes,
        budget_bytes,
        missing: Vec::new(),
    })
}

fn count_by_category(
    root: &Path,
) -> Result<(CategoryUsage, CategoryUsage), Box<dyn std::error::Error>> {
    use eve_core::quota::accounted_len;
    let mut files = CategoryUsage::default();
    let mut bytes = CategoryUsage::default();
    // Mirrors the ledger walk: directories are traversed (never
    // classified), symlinks and unknown names refuse the scan.
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        if depth > 16 {
            return Err("session root too deep".into());
        }
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            if kind.is_symlink() {
                return Err("foreign file in session root".into());
            }
            if kind.is_dir() {
                stack.push((entry.path(), depth + 1));
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            let len = entry.metadata()?.len();
            let cost = accounted_len(len);
            let bump = |slot_files: &mut u64, slot_bytes: &mut u64| {
                *slot_files += 1;
                *slot_bytes = slot_bytes.saturating_add(cost);
            };
            if name.starts_with("seg-") && name.ends_with(".evej") {
                bump(&mut files.segments, &mut bytes.segments);
            } else if name.ends_with(".recovery") {
                bump(&mut files.recovery, &mut bytes.recovery);
            } else if name.ends_with(".lock") {
                bump(&mut files.locks, &mut bytes.locks);
            } else if name.starts_with("snap-") {
                bump(&mut files.snapshots, &mut bytes.snapshots);
            } else if name.ends_with(".tmp") {
                bump(&mut files.temp, &mut bytes.temp);
            } else if name.ends_with(".cache") {
                bump(&mut files.caches, &mut bytes.caches);
            } else {
                return Err("foreign file in session root".into());
            }
        }
    }
    Ok((files, bytes))
}
