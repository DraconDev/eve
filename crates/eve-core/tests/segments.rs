//! Segment rollover keeps every acknowledged byte and replays incrementally.
use eve_core::journal::{Journal, JournalError, ReplayItem};
use eve_core::segments::{LockedSegmentWriter, SegmentConfig};
use eve_core::writer::{Ack, RelaxedLimits, WriteMode};
use eve_core::{
    encode_envelope, BranchId, EventEnvelope, EventKind, SchemaVersion, Sequence, SessionId,
};

fn session() -> SessionId {
    SessionId::new("s-segments").unwrap()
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

fn dir(name: &str) -> std::path::PathBuf {
    let root = std::env::temp_dir().join(format!(
        "eve10-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).unwrap();
    root
}

fn config() -> SegmentConfig {
    SegmentConfig {
        max_segment_bytes: 300,
    }
}

fn stream_set(dir: &std::path::Path) -> (Vec<u64>, Vec<Vec<u8>>) {
    let (mut writer, _) =
        LockedSegmentWriter::create_or_recover(dir, session(), WriteMode::Strict, config())
            .unwrap();
    let mut seqs = Vec::new();
    let mut bytes = Vec::new();
    writer
        .replay(|item| {
            if let ReplayItem::Record(record) = item {
                seqs.push(record.event().sequence.get());
                bytes.push(record.raw_bytes().to_vec());
            }
            true
        })
        .unwrap();
    (seqs, bytes)
}

fn raw_big(seq: u64) -> Vec<u8> {
    let event = EventEnvelope {
        session: session(),
        branch: BranchId::new("b").unwrap(),
        sequence: Sequence::new(seq).unwrap(),
        parent: None,
        kind: EventKind::Message,
        call: None,
        plugin: None,
        schema: SchemaVersion::V0,
        payload: vec![7; 2000],
    };
    encode_envelope(&event).into_bytes()
}

#[test]
fn oversized_first_frame_is_admitted_without_sealing_an_empty_head() {
    let root = dir("oversize");
    let set_dir = root.join("set.segments");
    let (mut writer, _) =
        LockedSegmentWriter::create_or_recover(&set_dir, session(), WriteMode::Strict, config())
            .unwrap();
    // A single frame over budget is admitted whole into the empty head;
    // no empty sealed segment is left behind to brick reopen.
    let big = raw_big(1);
    assert!(big.len() as u64 + 4 > config().max_segment_bytes);
    writer.append(&big).unwrap();
    assert_eq!(writer.summaries().len(), 1);
    writer.append(&raw(2)).unwrap();
    assert!(writer.summaries().len() > 1);
    drop(writer);

    let (seqs, bytes) = stream_set(&set_dir);
    assert_eq!(seqs, vec![1, 2]);
    assert_eq!(bytes[0], big);
    assert_eq!(bytes[1], raw(2));
}

#[test]
fn rollover_is_lossless_and_byte_exact_across_segments() {
    let root = dir("rollover");
    let set_dir = root.join("set.segments");
    let (mut writer, notice) =
        LockedSegmentWriter::create_or_recover(&set_dir, session(), WriteMode::Strict, config())
            .unwrap();
    assert!(notice.is_none());
    let raws: Vec<Vec<u8>> = (1..=12).map(raw).collect();
    for raw in &raws {
        writer.append(raw).unwrap();
    }
    assert_eq!(writer.high_water().map(|s| s.get()), Some(12));
    let summaries = writer.summaries();
    assert!(summaries.len() > 1, "expected rollover: {summaries:?}");
    // Incremental index chains densely with no retained envelopes.
    let mut next = 1u64;
    let mut total = 0u64;
    for summary in summaries {
        if summary.count == 0 {
            continue;
        }
        assert_eq!(summary.base_sequence.map(|s| s.get()), Some(next));
        next += summary.count;
        total += summary.count;
    }
    assert_eq!(total, 12);
    drop(writer);

    // Cross-segment replay equals the single-journal byte stream.
    let (seqs, bytes) = stream_set(&set_dir);
    assert_eq!(seqs, (1..=12).collect::<Vec<_>>());
    assert_eq!(bytes, raws);

    let single_path = root.join("single.evej");
    let mut single = Journal::create_file(&single_path, session()).unwrap();
    for raw in &raws {
        single.append(raw).unwrap();
    }
    let mut single_bytes = Vec::new();
    single
        .replay(|item| {
            if let ReplayItem::Record(record) = item {
                single_bytes.push(record.raw_bytes().to_vec());
            }
        })
        .unwrap();
    assert_eq!(bytes, single_bytes);
}

#[test]
fn relaxed_segment_high_water_excludes_flushed_only_frames() {
    let root = dir("relaxed-high-water");
    let set_dir = root.join("set.segments");
    let (mut writer, _) = LockedSegmentWriter::create_or_recover(
        &set_dir,
        session(),
        WriteMode::Relaxed(RelaxedLimits {
            max_bytes: 1 << 20,
            max_records: 16,
        }),
        config(),
    )
    .unwrap();
    let ack = writer.append(&raw(1)).unwrap();
    assert!(matches!(ack, Ack::FlushedNotDurable(_)));
    assert_eq!(writer.high_water(), None, "flush is not durability");
    assert!(matches!(
        writer.append(&raw(2)),
        Ok(Ack::FlushedNotDurable(_))
    ));
    assert_eq!(
        writer.commit().unwrap().map(|sequence| sequence.get()),
        Some(2)
    );
    assert_eq!(writer.high_water().map(|sequence| sequence.get()), Some(2));
}

#[test]
fn incompatible_versions_fail_visibly() {
    let root = dir("versions");
    let set_dir = root.join("set.segments");
    let (mut writer, _) =
        LockedSegmentWriter::create_or_recover(&set_dir, session(), WriteMode::Strict, config())
            .unwrap();
    writer.append(&raw(1)).unwrap();
    let before = writer.summaries().len();

    // A future-schema envelope is rejected before any segment is created.
    let mut future = raw(2);
    let needle = "\"schema\":\"0.1\"".as_bytes().to_vec();
    let pos = future
        .windows(needle.len())
        .position(|w| w == needle)
        .expect("canonical schema field");
    future.splice(
        pos..pos + needle.len(),
        b"\"schema\":\"9.9\"".iter().copied(),
    );
    let err = writer.append(&future).unwrap_err();
    assert!(
        matches!(
            err,
            eve_core::writer::WriterError::Journal(JournalError::Envelope(_))
        ),
        "unexpected error: {err}"
    );
    assert_eq!(writer.summaries().len(), before);
    drop(writer);

    // A segment with an unknown format version fails open visibly.
    let seg1 = std::fs::read(set_dir.join("seg-000001.evej")).unwrap();
    let mut bad = seg1.clone();
    bad[4..8].copy_from_slice(&99u32.to_be_bytes());
    std::fs::write(set_dir.join("seg-000002.evej"), &bad).unwrap();
    let err =
        LockedSegmentWriter::create_or_recover(&set_dir, session(), WriteMode::Strict, config())
            .unwrap_err();
    assert!(
        matches!(
            err,
            eve_core::writer::WriterError::Journal(JournalError::FormatVersion(99))
        ),
        "unexpected error: {err}"
    );
}

#[test]
fn incremental_replay_stops_between_segments_and_stays_usable() {
    let root = dir("incremental");
    let set_dir = root.join("set.segments");
    let (mut writer, _) =
        LockedSegmentWriter::create_or_recover(&set_dir, session(), WriteMode::Strict, config())
            .unwrap();
    for seq in 1..=8 {
        writer.append(&raw(seq)).unwrap();
    }
    assert!(writer.summaries().len() > 1);
    drop(writer);

    let (mut writer, _) =
        LockedSegmentWriter::create_or_recover(&set_dir, session(), WriteMode::Strict, config())
            .unwrap();
    // Early stop yields exactly the consumed prefix.
    let mut seen = Vec::new();
    writer
        .replay(|item| {
            if let ReplayItem::Record(record) = item {
                seen.push(record.event().sequence.get());
            }
            seen.len() < 2
        })
        .unwrap();
    assert_eq!(seen, vec![1, 2]);
    // The reader is not poisoned: a full replay still works afterwards.
    let mut full = Vec::new();
    writer
        .replay(|item| {
            if let ReplayItem::Record(record) = item {
                full.push(record.event().sequence.get());
            }
            true
        })
        .unwrap();
    assert_eq!(full, (1..=8).collect::<Vec<_>>());
}

#[test]
fn gap_refuses_open() {
    let root = dir("gap");
    let set_dir = root.join("set.segments");
    let (mut writer, _) =
        LockedSegmentWriter::create_or_recover(&set_dir, session(), WriteMode::Strict, config())
            .unwrap();
    for seq in 1..=4 {
        writer.append(&raw(seq)).unwrap();
    }
    assert!(writer.summaries().len() > 1);
    drop(writer);

    std::fs::rename(
        set_dir.join("seg-000002.evej"),
        set_dir.join("seg-000003.evej"),
    )
    .unwrap();
    let err =
        LockedSegmentWriter::create_or_recover(&set_dir, session(), WriteMode::Strict, config())
            .unwrap_err();
    assert!(
        matches!(
            err,
            eve_core::writer::WriterError::Journal(JournalError::Corrupt(_))
        ),
        "unexpected error: {err}"
    );
}

#[test]
fn reopen_continues_dense_history_across_rollover() {
    let root = dir("reopen");
    let set_dir = root.join("set.segments");
    let (mut writer, _) =
        LockedSegmentWriter::create_or_recover(&set_dir, session(), WriteMode::Strict, config())
            .unwrap();
    for seq in 1..=3 {
        writer.append(&raw(seq)).unwrap();
    }
    drop(writer);

    let (mut writer, notice) =
        LockedSegmentWriter::create_or_recover(&set_dir, session(), WriteMode::Strict, config())
            .unwrap();
    assert!(notice.is_none());
    assert_eq!(writer.high_water().map(|s| s.get()), Some(3));
    for seq in 4..=9 {
        writer.append(&raw(seq)).unwrap();
    }
    drop(writer);

    let (seqs, _) = stream_set(&set_dir);
    assert_eq!(seqs, (1..=9).collect::<Vec<_>>());
}

#[test]
fn rejected_inputs_leave_no_empty_segments() {
    let root = dir("rejected");
    let set_dir = root.join("set.segments");
    let (mut writer, _) =
        LockedSegmentWriter::create_or_recover(&set_dir, session(), WriteMode::Strict, config())
            .unwrap();
    writer.append(&raw(1)).unwrap();
    let files_before = std::fs::read_dir(&set_dir).unwrap().count();

    // Wrong order, foreign session, and undecodable bytes all fail cleanly.
    assert!(writer.append(&raw(3)).is_err());
    let mut foreign = raw(2);
    let needle = "\"session\":\"s-segments\"".as_bytes().to_vec();
    let pos = foreign
        .windows(needle.len())
        .position(|w| w == needle)
        .expect("canonical session field");
    foreign.splice(
        pos..pos + needle.len(),
        b"\"session\":\"s-other\"".iter().copied(),
    );
    assert!(writer.append(&foreign).is_err());
    assert!(writer.append(b"not an envelope").is_err());

    let files_after = std::fs::read_dir(&set_dir).unwrap().count();
    assert_eq!(files_before, files_after);
    assert_eq!(writer.high_water().map(|s| s.get()), Some(1));
}

/// EVE-35 navigation listing: headers only, no lock, skips counted.
#[test]
fn sessions_in_dir_lists_present_session_and_counts_strays() {
    use eve_core::segments::sessions_in_dir;

    let set_dir = dir("nav-list").join("set.segments");
    let config = SegmentConfig {
        max_segment_bytes: 1 << 20,
    };
    let (mut writer, _notice) =
        LockedSegmentWriter::create_or_recover(&set_dir, session(), WriteMode::Strict, config)
            .expect("creates");
    writer.append(&raw(1)).expect("one event journals");
    drop(writer);

    let (sessions, skipped) = sessions_in_dir(&set_dir);
    assert_eq!(sessions, vec![session()], "the journaled session lists");
    assert_eq!(skipped, 0, "clean set skips nothing");

    std::fs::write(set_dir.join("notes.txt"), b"stray").unwrap();
    let (sessions, skipped) = sessions_in_dir(&set_dir);
    assert_eq!(sessions, vec![session()]);
    assert_eq!(skipped, 1, "foreign files are skipped with a count");
}

/// A missing directory lists as empty with one skip, never an error:
/// there is simply nothing to resume.
#[test]
fn sessions_in_dir_missing_dir_is_empty_not_fatal() {
    use eve_core::segments::sessions_in_dir;

    let missing = dir("nav-missing").join("no-such-dir");
    assert_eq!(sessions_in_dir(&missing), (vec![], 1));
}

/// A corrupt segment header is skipped, not fatal, and never parsed
/// as a session.
#[test]
fn sessions_in_dir_skips_corrupt_headers() {
    use eve_core::segments::sessions_in_dir;

    let set_dir = dir("nav-corrupt").join("set.segments");
    std::fs::create_dir_all(&set_dir).unwrap();
    std::fs::write(set_dir.join("seg-000001.evej"), b"not a journal").unwrap();
    let (sessions, skipped) = sessions_in_dir(&set_dir);
    assert!(sessions.is_empty(), "garbage is never a session");
    assert_eq!(skipped, 1);
}

/// A settle failure after a durable append reports Err but leaves
/// truthful cursors: the frame stays committed and a retry of the
/// same sequence is refused instead of duplicated.
#[test]
#[cfg(unix)]
fn settle_failure_keeps_cursors_truthful_and_refuses_retry() {
    use eve_core::writer::WriterError;

    let root = dir("settle-cursor");
    let set_dir = root.join("set.segments");
    let roomy = SegmentConfig {
        max_segment_bytes: 1 << 20,
    };
    let (mut writer, _) =
        LockedSegmentWriter::create_or_recover(&set_dir, session(), WriteMode::Strict, roomy)
            .unwrap();
    writer.append(&raw(1)).unwrap();
    // A symlink under the quota root makes the settle rescan fail
    // deterministically after the frame is already durable.
    std::os::unix::fs::symlink(root.join("set.segments"), root.join("foreign")).unwrap();
    let error = writer.append(&raw(2)).expect_err("settle must fail");
    assert!(
        format!("{error:?}").contains("foreign file"),
        "unexpected error: {error:?}"
    );
    let mut seqs = Vec::new();
    writer
        .replay(|item| {
            if let ReplayItem::Record(record) = item {
                seqs.push(record.event().sequence.get());
            }
            true
        })
        .unwrap();
    assert_eq!(seqs, vec![1, 2], "the committed frame stays visible");
    let head = writer.summaries().last().expect("head summary");
    assert_eq!(head.count, 2, "the summary counts the committed frame");
    let retry = writer.append(&raw(2)).expect_err("duplicate refused");
    assert!(
        matches!(retry, WriterError::Journal(JournalError::SequenceOrder)),
        "retry fails closed, not duplicated: {retry:?}"
    );
    // With the fault gone the writer must advance: stale cursors
    // would demand seq 2 again and wedge the session.
    std::fs::remove_file(root.join("foreign")).unwrap();
    writer
        .append(&raw(3))
        .expect("writer advances after settle failure");
    let _ = std::fs::remove_dir_all(&root);
}
