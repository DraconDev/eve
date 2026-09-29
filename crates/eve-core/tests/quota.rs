//! Quota accounting counts crash leftovers and refuses before overshoot.
use eve_core::journal::JournalError;
use eve_core::quota::{accounted_len, QuotaConfig, QuotaLedger};
use eve_core::segments::{LockedSegmentWriter, SegmentConfig};
use eve_core::writer::{WriteMode, WriterError};
use eve_core::{
    encode_envelope, BranchId, EventEnvelope, EventKind, SchemaVersion, Sequence, SessionId,
};

fn session() -> SessionId {
    SessionId::new("s-quota").unwrap()
}

fn raw(seq: u64) -> Vec<u8> {
    let event = EventEnvelope {
        session: session(),
        branch: BranchId::new("b").unwrap(),
        sequence: Sequence::new(seq).unwrap(),
        parent: None,
        kind: EventKind::Message,
        call: None,
        plugin: None,
        schema: SchemaVersion::V0,
        payload: vec![7; 40],
    };
    encode_envelope(&event).into_bytes()
}

fn root(name: &str) -> std::path::PathBuf {
    let root = std::env::temp_dir().join(format!(
        "eve11-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).unwrap();
    root
}

fn seg_config() -> SegmentConfig {
    SegmentConfig {
        max_segment_bytes: 300,
    }
}

#[test]
fn overhead_rule_is_deterministic() {
    assert_eq!(accounted_len(0), 256);
    assert_eq!(accounted_len(1), 4352);
    assert_eq!(accounted_len(4096), 4352);
    assert_eq!(accounted_len(4097), 8448);
}

#[test]
fn ledger_reserve_release_is_exact() {
    let dir = root("ledger");
    let config = QuotaConfig { budget_bytes: 5000 };
    let mut ledger = QuotaLedger::scan(config, &dir).unwrap();
    assert_eq!(ledger.total(), 0);
    assert_eq!(ledger.available(), 5000);
    ledger.reserve(5000).unwrap();
    assert_eq!(ledger.available(), 0);
    let err = ledger.reserve(1).unwrap_err();
    assert!(
        matches!(
            err,
            WriterError::QuotaExceeded {
                requested: 1,
                available: 0
            }
        ),
        "unexpected error: {err}"
    );
    ledger.release(5000);
    assert_eq!(ledger.available(), 5000);
}

#[test]
fn restart_accounting_includes_crash_leftovers() {
    let dir = root("leftovers");
    let set_dir = dir.join("set.segments");
    let quota = QuotaConfig {
        budget_bytes: 1 << 20,
    };
    let (mut writer, _) = LockedSegmentWriter::create_or_recover_with_quota(
        &set_dir,
        session(),
        WriteMode::Strict,
        seg_config(),
        quota,
    )
    .unwrap();
    writer.append(&raw(1)).unwrap();
    writer.append(&raw(2)).unwrap();
    let clean_total = writer.quota_total();
    drop(writer);

    // Crash leftovers: an orphaned temp file and an orphan recovery sidecar.
    std::fs::write(dir.join("crash.tmp"), vec![9; 100]).unwrap();
    std::fs::write(set_dir.join("seg-000009.recovery"), vec![8; 32]).unwrap();

    let (writer, _) = LockedSegmentWriter::create_or_recover_with_quota(
        &set_dir,
        session(),
        WriteMode::Strict,
        seg_config(),
        quota,
    )
    .unwrap();
    assert_eq!(writer.quota_usage().temp, accounted_len(100));
    assert_eq!(writer.quota_usage().recovery, accounted_len(32));
    assert_eq!(
        writer.quota_total(),
        clean_total + accounted_len(100) + accounted_len(32)
    );
    // History survived the restart untouched.
    assert_eq!(writer.high_water().map(|s| s.get()), Some(2));
}

#[test]
fn rejects_allocations_before_budget_exceeded() {
    let dir = root("reject");
    let set_dir = dir.join("set.segments");
    // Creation costs a header plus the lock file; the budget ends exactly
    // there, so the very first frame is refused before anything is written.
    // The reservation is the 4 KiB-rounded worst case, not the bare frame.
    let creation = accounted_len(256) + accounted_len(64);
    let quota = QuotaConfig {
        budget_bytes: creation,
    };
    let (mut writer, _) = LockedSegmentWriter::create_or_recover_with_quota(
        &set_dir,
        session(),
        WriteMode::Strict,
        seg_config(),
        quota,
    )
    .unwrap();
    assert_eq!(writer.quota_available(), 0);

    let files_before = std::fs::read_dir(&set_dir).unwrap().count();
    let err = writer.append(&raw(1)).unwrap_err();
    assert!(
        matches!(
            err,
            WriterError::QuotaExceeded {
                requested: 4096,
                available: 0
            }
        ),
        "unexpected error: {err}"
    );
    // The refusal left no files, segments, or reservations behind.
    assert_eq!(std::fs::read_dir(&set_dir).unwrap().count(), files_before);
    assert_eq!(writer.summaries().len(), 1);
    assert_eq!(writer.high_water(), None);
    assert_eq!(writer.quota_available(), 0);
    // Past exhaustion the session stays readable (empty history replays clean).
    let mut seqs = Vec::new();
    writer
        .replay(|item| {
            if let eve_core::journal::ReplayItem::Record(record) = item {
                seqs.push(record.event().sequence.get());
            }
            true
        })
        .unwrap();
    assert!(seqs.is_empty());
}

/// Exhaustion must never cost an operator the history they already had.
/// The refusal path is only ever exercised against an *empty* session in
/// `rejects_allocations_before_budget_exceeded` — the budget is spent on
/// creation, so `high_water` is `None` and there is nothing to lose. This
/// fixture fills the budget *after* a session has durable history, which
/// is the case the claim is really about: a session that ran out of room
/// still replays its transcript, still reports its durable high-water, and
/// still shows its summaries, so the owner can export what was written.
/// A regression that made replay respect the budget, or collapsed
/// `high_water` on exhaustion, would be invisible without it.
#[test]
fn an_exhausted_session_still_replays_the_history_it_had() {
    let dir = root("exhausted-readable");
    let set_dir = dir.join("set.segments");
    let (mut writer, _) = LockedSegmentWriter::create_or_recover_with_quota(
        &set_dir,
        session(),
        WriteMode::Strict,
        seg_config(),
        QuotaConfig {
            budget_bytes: 1 << 20,
        },
    )
    .unwrap();
    // Two acknowledged turns, so there is real history to lose.
    for seq in 1..=2 {
        writer
            .append(&raw(seq))
            .expect("the early appends are admitted");
    }
    assert_eq!(writer.high_water().map(|s| s.get()), Some(2));
    let summaries_before = writer.summaries().len();
    assert!(summaries_before > 0, "the session has something to show");

    // Now shrink the budget under it, which is the documented owner action
    // for regaining control, and let the next append hit the ceiling. The
    // budget lives in host configuration, not in the journal, so this is a
    // reopen with a smaller ceiling over the same durable history.
    let admitted = writer.quota_total();
    drop(writer);
    let (mut writer, _) = LockedSegmentWriter::create_or_recover_with_quota(
        &set_dir,
        session(),
        WriteMode::Strict,
        seg_config(),
        QuotaConfig {
            budget_bytes: admitted,
        },
    )
    .unwrap();
    assert_eq!(
        writer.quota_available(),
        0,
        "the budget now covers exactly what is already written"
    );
    let files_before = std::fs::read_dir(&set_dir).unwrap().count();
    let err = writer
        .append(&raw(3))
        .expect_err("an append past the budget is refused, not admitted");
    assert!(
        matches!(err, WriterError::QuotaExceeded { .. }),
        "the refusal is typed: {err}"
    );
    assert_eq!(
        std::fs::read_dir(&set_dir).unwrap().count(),
        files_before,
        "the refusal left no file, segment, or empty segment behind"
    );

    // The whole point: the transcript is still there, intact and in order.
    let mut seqs = Vec::new();
    writer
        .replay(|item| {
            if let eve_core::journal::ReplayItem::Record(record) = item {
                seqs.push(record.event().sequence.get());
            }
            true
        })
        .expect(
            "an exhausted session still replays: the budget is an admission rule, not a read rule",
        );
    assert_eq!(
        seqs,
        vec![1, 2],
        "every acknowledged record is still readable, in order"
    );
    assert_eq!(
        writer.high_water().map(|s| s.get()),
        Some(2),
        "the durable high-water survives exhaustion: the refused append was never a fact"
    );
    assert_eq!(
        writer.summaries().len(),
        summaries_before,
        "summaries keep working past exhaustion"
    );
}

#[test]
fn rollover_needing_a_new_file_is_refused_without_side_effects() {
    let dir = root("rollover-quota");
    let set_dir = dir.join("set.segments");
    let frame_need = raw(1).len() as u64 + 4;
    let creation = accounted_len(256) + accounted_len(64);
    // One frame fits; the rollover a second frame would trigger does not.
    let quota = QuotaConfig {
        budget_bytes: creation + frame_need + 4000,
    };
    let (mut writer, _) = LockedSegmentWriter::create_or_recover_with_quota(
        &set_dir,
        session(),
        WriteMode::Strict,
        seg_config(),
        quota,
    )
    .unwrap();
    writer.append(&raw(1)).unwrap();
    let files_before: Vec<_> = std::fs::read_dir(&set_dir)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    let err = writer.append(&raw(2)).unwrap_err();
    assert!(
        matches!(err, WriterError::QuotaExceeded { .. }),
        "unexpected error: {err}"
    );
    let files_after: Vec<_> = std::fs::read_dir(&set_dir)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(files_before, files_after);
    assert_eq!(writer.summaries().len(), 1);
}

#[test]
fn growth_across_block_boundary_never_exceeds_budget() {
    let dir = root("boundary");
    let set_dir = dir.join("set.segments");
    let creation = accounted_len(256) + accounted_len(64);
    // Room for creation, one 4 KiB block of growth, and a 2000-byte slack:
    // the second block crossing must refuse instead of overshooting.
    let quota = QuotaConfig {
        budget_bytes: creation + 4096 + 2000,
    };
    let no_roll = SegmentConfig {
        max_segment_bytes: u64::MAX,
    };
    let (mut writer, _) = LockedSegmentWriter::create_or_recover_with_quota(
        &set_dir,
        session(),
        WriteMode::Strict,
        no_roll,
        quota,
    )
    .unwrap();
    let mut admitted = 0u64;
    for seq in 1..=100u64 {
        match writer.append(&raw(seq)) {
            Ok(_) => {
                admitted += 1;
                assert!(
                    writer.quota_total() <= quota.budget_bytes,
                    "budget exceeded after {admitted} appends"
                );
            }
            Err(WriterError::QuotaExceeded { .. }) => break,
            Err(other) => panic!("unexpected error: {other}"),
        }
    }
    // One block crossing fits in budget; the next reservation (a full
    // block) does not, so admissions stop with history dense and intact.
    assert!(admitted >= 1, "no admission fit the budget");
    assert!(writer.quota_total() <= quota.budget_bytes);
    let mut seqs = Vec::new();
    writer
        .replay(|item| {
            if let eve_core::journal::ReplayItem::Record(record) = item {
                seqs.push(record.event().sequence.get());
            }
            true
        })
        .unwrap();
    assert_eq!(seqs, (1..=admitted).collect::<Vec<_>>());
}

#[test]
fn session_state_scratch_is_counted_as_temp_not_foreign() {
    let dir = root("state-scratch");
    let set_dir = dir.join("set.segments");
    std::fs::create_dir_all(&set_dir).unwrap();
    let scratch = dir.join(".session.cache.tmp.123.0");
    std::fs::write(&scratch, vec![7; 32]).unwrap();
    let ledger = QuotaLedger::scan(
        QuotaConfig {
            budget_bytes: 1 << 20,
        },
        &dir,
    )
    .expect("state scratch is recoverable");
    assert_eq!(ledger.usage().temp, accounted_len(32));
}

#[test]
fn foreign_file_refuses_open() {
    let dir = root("foreign");
    let set_dir = dir.join("set.segments");
    let quota = QuotaConfig {
        budget_bytes: 1 << 20,
    };
    let (writer, _) = LockedSegmentWriter::create_or_recover_with_quota(
        &set_dir,
        session(),
        WriteMode::Strict,
        seg_config(),
        quota,
    )
    .unwrap();
    drop(writer);
    std::fs::write(dir.join("notes.txt"), b"stranger").unwrap();
    let err = LockedSegmentWriter::create_or_recover_with_quota(
        &set_dir,
        session(),
        WriteMode::Strict,
        seg_config(),
        quota,
    )
    .unwrap_err();
    assert!(
        matches!(
            err,
            WriterError::Journal(JournalError::Corrupt("foreign file in session root"))
        ),
        "unexpected error: {err}"
    );
}
