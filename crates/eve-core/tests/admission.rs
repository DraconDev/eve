//! Admission and settlement reservations: reject before dispatch, settle
//! within reservations, journal failure marks outcome-unknown.
use eve_core::journal::{JournalError, ReplayItem};
use eve_core::quota::QuotaConfig;
use eve_core::segments::{AdmissionConfig, CallOutcome, LockedSegmentWriter, SegmentConfig};
use eve_core::writer::WriterError;
use eve_core::{
    decode_envelope, encode_envelope, BranchId, CallId, EventEnvelope, EventKind, SchemaVersion,
    Sequence, SessionId,
};

fn session() -> SessionId {
    SessionId::new("s-admit").unwrap()
}

fn branch() -> BranchId {
    BranchId::new("b").unwrap()
}

fn call(name: &str) -> CallId {
    CallId::new(name).unwrap()
}

fn envelope(seq: u64, kind: EventKind, call: Option<CallId>, payload: Vec<u8>) -> Vec<u8> {
    let event = EventEnvelope {
        session: session(),
        branch: branch(),
        sequence: Sequence::new(seq).unwrap(),
        parent: None,
        kind,
        call,
        plugin: None,
        schema: SchemaVersion::V0,
        payload,
    };
    encode_envelope(&event).into_bytes()
}

fn root(name: &str) -> std::path::PathBuf {
    let root = std::env::temp_dir().join(format!(
        "eve12-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).unwrap();
    root
}

fn open(set_dir: &std::path::Path, budget: u64, max_segment_bytes: u64) -> LockedSegmentWriter {
    LockedSegmentWriter::create_or_recover_with_quota(
        set_dir,
        session(),
        eve_core::writer::WriteMode::Strict,
        SegmentConfig { max_segment_bytes },
        QuotaConfig {
            budget_bytes: budget,
        },
    )
    .unwrap()
    .0
}

fn replay_kinds(writer: &mut LockedSegmentWriter) -> Vec<(u64, String, Option<String>)> {
    let mut out = Vec::new();
    writer
        .replay(|item| {
            if let ReplayItem::Record(record) = item {
                let event = record.event();
                let kind = match event.kind {
                    EventKind::Message => "message",
                    EventKind::CallAdmitted => "admitted",
                    EventKind::CallSettled => "settled",
                    EventKind::Usage => "usage",
                    EventKind::Custom => "custom",
                };
                out.push((
                    event.sequence.get(),
                    kind.to_string(),
                    event.call.clone().map(|c| c.as_str().to_string()),
                ));
            }
            true
        })
        .unwrap();
    out
}

#[test]
fn exhaustion_rejects_dispatch_before_any_effect() {
    let dir = root("reject");
    let set_dir = dir.join("set.segments");
    // Budget ends at creation: no admission fits, so dispatch never starts.
    let creation = eve_core::quota::accounted_len(256) + eve_core::quota::accounted_len(64);
    let mut writer = open(&set_dir, creation, 300);
    let files_before = std::fs::read_dir(&set_dir).unwrap().count();
    let err = writer
        .admit_call(
            call("c-1"),
            branch(),
            200,
            AdmissionConfig {
                max_output_bytes: 64,
            },
        )
        .unwrap_err();
    assert!(
        matches!(err, WriterError::QuotaExceeded { .. }),
        "unexpected error: {err}"
    );
    // The refusal dispatched nothing and kept nothing.
    assert_eq!(std::fs::read_dir(&set_dir).unwrap().count(), files_before);
    assert!(writer.unknown_calls().is_empty());
    assert_eq!(writer.high_water(), None);
}

#[test]
fn admitted_call_settles_within_reservation() {
    let dir = root("settle");
    let set_dir = dir.join("set.segments");
    let budget = 1 << 20;
    let mut writer = open(&set_dir, budget, 1 << 20);
    let config = AdmissionConfig {
        max_output_bytes: 128,
    };
    let token = writer
        .admit_call(call("c-1"), branch(), 200, config)
        .unwrap();
    assert!(writer.quota_total() > 0);
    assert!(writer.quota_total() <= budget);

    writer
        .dispatch_intent(
            &token,
            &envelope(1, EventKind::CallAdmitted, Some(call("c-1")), vec![1; 16]),
        )
        .unwrap();
    writer
        .settle_output(
            &token,
            &envelope(2, EventKind::Message, Some(call("c-1")), vec![2; 32]),
        )
        .unwrap();
    writer
        .settle_terminal(&token, branch(), CallOutcome::Settled, b"ok")
        .unwrap();

    assert!(writer.quota_total() <= budget);
    assert!(writer.unknown_calls().is_empty());
    assert_eq!(
        replay_kinds(&mut writer),
        vec![
            (1, "admitted".to_string(), Some("c-1".to_string())),
            (2, "message".to_string(), Some("c-1".to_string())),
            (3, "settled".to_string(), Some("c-1".to_string())),
        ]
    );
    // Settled terminal carries the outcome discriminant and reason.
    let mut payloads = Vec::new();
    writer
        .replay(|item| {
            if let ReplayItem::Record(record) = item {
                if record.event().sequence.get() == 3 {
                    payloads.push(record.event().payload.clone());
                }
            }
            true
        })
        .unwrap();
    assert_eq!(payloads.len(), 1);
    assert_eq!(payloads[0][0], 0); // payload version
    assert_eq!(payloads[0][1], 0); // Settled discriminant
    assert_eq!(&payloads[0][4..], b"ok");
}

#[test]
fn oversize_output_fails_closed_then_terminal_failure() {
    let dir = root("oversize");
    let set_dir = dir.join("set.segments");
    let mut writer = open(&set_dir, 1 << 20, 1 << 20);
    let token = writer
        .admit_call(
            call("c-9"),
            branch(),
            200,
            AdmissionConfig {
                max_output_bytes: 16,
            },
        )
        .unwrap();
    writer
        .dispatch_intent(
            &token,
            &envelope(1, EventKind::CallAdmitted, Some(call("c-9")), vec![1; 8]),
        )
        .unwrap();
    // Output past the bound journals nothing and keeps the entry.
    let err = writer
        .settle_output(
            &token,
            &envelope(2, EventKind::Message, Some(call("c-9")), vec![2; 9000]),
        )
        .unwrap_err();
    assert!(
        matches!(err, WriterError::Journal(JournalError::RecordSize)),
        "unexpected error: {err}"
    );
    assert_eq!(writer.high_water().map(|s| s.get()), Some(1));
    // The owner closes the call with a Failed terminal record.
    writer
        .fail_call(&token, branch(), b"output over bound")
        .unwrap();
    let kinds = replay_kinds(&mut writer);
    assert_eq!(kinds.len(), 2);
    assert_eq!(kinds[1].1, "settled");
    let mut payloads = Vec::new();
    writer
        .replay(|item| {
            if let ReplayItem::Record(record) = item {
                if record.event().sequence.get() == 2 {
                    payloads.push(record.event().payload.clone());
                }
            }
            true
        })
        .unwrap();
    assert_eq!(payloads[0][1], 1); // Failed discriminant
}

#[test]
fn journal_failure_marks_unknown_and_replay_never_redispatches() {
    let dir = root("unknown");
    let set_dir = dir.join("set.segments");
    let mut writer = open(&set_dir, 1 << 20, 300);
    // Fill the head so the next frame must roll over, then block the
    // rollover with a squatter file: a deterministic journal failure.
    let seed = writer
        .admit_call(
            call("seed"),
            branch(),
            200,
            AdmissionConfig {
                max_output_bytes: 8,
            },
        )
        .unwrap();
    writer
        .dispatch_intent(
            &seed,
            &envelope(1, EventKind::CallAdmitted, Some(call("seed")), vec![0; 8]),
        )
        .unwrap();
    // Abort the seed admission: its intent record stands as history, but no
    // output or terminal capacity stays held.
    writer.abort_call(&seed).unwrap();
    std::fs::write(set_dir.join("seg-000002.evej"), vec![9; 10]).unwrap();

    let token = writer
        .admit_call(
            call("c-u"),
            branch(),
            200,
            AdmissionConfig {
                max_output_bytes: 8,
            },
        )
        .unwrap();
    // Sequence 2 keeps dense order behind the seeded intent record.
    let err = writer
        .dispatch_intent(
            &token,
            &envelope(2, EventKind::CallAdmitted, Some(call("c-u")), vec![3; 120]),
        )
        .unwrap_err();
    assert!(
        matches!(
            err,
            WriterError::Journal(JournalError::Corrupt("segment file already exists"))
        ),
        "unexpected error: {err}"
    );
    assert_eq!(writer.unknown_calls(), vec![call("c-u")]);
    // The acknowledged prefix survives; replay is a read, not a dispatch:
    // two replays agree byte for byte and change nothing.
    let first = replay_kinds(&mut writer);
    let second = replay_kinds(&mut writer);
    assert_eq!(first, second);
    assert_eq!(first.len(), 1);
    assert_eq!(writer.unknown_calls(), vec![call("c-u")]);
    // Owner reconciliation releases the held remainder.
    let available_before = writer.quota_available();
    writer.resolve_unknown(&call("c-u")).unwrap();
    assert!(writer.unknown_calls().is_empty());
    assert!(
        writer.quota_available() >= available_before,
        "resolve must release the held remainder"
    );
    assert!(
        writer.resolve_unknown(&call("c-u")).is_err(),
        "double resolve must fail"
    );
}

#[test]
fn output_triggered_rollover_stays_within_earmark() {
    let dir = root("out-roll");
    let set_dir = dir.join("set.segments");
    // Tiny segments: the output frame must roll over, drawing the fresh
    // header from its own earmark rather than failing as oversize.
    let mut writer = open(&set_dir, 1 << 20, 300);
    let token = writer
        .admit_call(
            call("c-r"),
            branch(),
            200,
            AdmissionConfig {
                max_output_bytes: 64,
            },
        )
        .unwrap();
    writer
        .dispatch_intent(
            &token,
            &envelope(1, EventKind::CallAdmitted, Some(call("c-r")), vec![0; 8]),
        )
        .unwrap();
    writer
        .settle_output(
            &token,
            &envelope(2, EventKind::Message, Some(call("c-r")), vec![1; 64]),
        )
        .unwrap();
    writer
        .settle_terminal(&token, branch(), CallOutcome::Settled, b"ok")
        .unwrap();
    assert_eq!(writer.summaries().len(), 3);
    assert_eq!(writer.high_water().map(|s| s.get()), Some(3));
    assert!(writer.unknown_calls().is_empty());
    // All three records replay dense across both rollovers.
    let kinds = replay_kinds(&mut writer);
    assert_eq!(kinds.len(), 3);
    assert_eq!(kinds[0].0, 1);
    assert_eq!(kinds[2].0, 3);
}

#[test]
fn fail_call_validates_reason_before_releasing() {
    let dir = root("fail-reason");
    let set_dir = dir.join("set.segments");
    let mut writer = open(&set_dir, 1 << 20, 1 << 20);
    let token = writer
        .admit_call(
            call("c-f"),
            branch(),
            200,
            AdmissionConfig {
                max_output_bytes: 64,
            },
        )
        .unwrap();
    writer
        .dispatch_intent(
            &token,
            &envelope(1, EventKind::CallAdmitted, Some(call("c-f")), vec![0; 8]),
        )
        .unwrap();
    let total_before = writer.quota_total();
    // Oversize reason refuses before any release: budget and state hold.
    let err = writer
        .fail_call(&token, branch(), &vec![7u8; 512])
        .unwrap_err();
    assert!(
        matches!(err, WriterError::InvalidMetadata),
        "unexpected error: {err}"
    );
    assert_eq!(writer.quota_total(), total_before);
    assert_eq!(writer.high_water().map(|s| s.get()), Some(1));
    // Retry with a good reason still settles: nothing was double-held.
    writer.fail_call(&token, branch(), b"nope").unwrap();
    assert_eq!(writer.high_water().map(|s| s.get()), Some(2));
}

#[test]
fn terminal_frame_fits_bound_with_max_length_ids() {
    let dir = root("term-bound");
    let set_dir = dir.join("set.segments");
    let mut writer = open(&set_dir, 1 << 20, 1 << 20);
    let big_branch = BranchId::new("b".repeat(128)).unwrap();
    let big_call = call(&"c".repeat(128));
    let token = writer
        .admit_call(
            big_call.clone(),
            big_branch.clone(),
            200,
            AdmissionConfig {
                max_output_bytes: 8,
            },
        )
        .unwrap();
    writer
        .dispatch_intent(
            &token,
            &envelope(1, EventKind::CallAdmitted, Some(big_call.clone()), vec![]),
        )
        .unwrap();
    writer
        .settle_output(
            &token,
            &envelope(2, EventKind::Message, Some(big_call.clone()), vec![]),
        )
        .unwrap();
    writer
        .settle_terminal(&token, big_branch, CallOutcome::Failed, &vec![9u8; 256])
        .unwrap();
    let mut raws = Vec::new();
    writer
        .replay(|item| {
            if let ReplayItem::Record(record) = item {
                if record.event().sequence.get() == 3 {
                    raws.push(record.raw_bytes().to_vec());
                }
            }
            true
        })
        .unwrap();
    assert_eq!(raws.len(), 1);
    assert!(
        (raws[0].len() as u64) < 1024,
        "terminal frame {} exceeds bound",
        raws[0].len()
    );
}

#[test]
fn abort_releases_everything_and_state_machine_holds() {
    let dir = root("abort");
    let set_dir = dir.join("set.segments");
    let mut writer = open(&set_dir, 1 << 20, 1 << 20);
    let before = writer.quota_available();
    let token = writer
        .admit_call(
            call("c-a"),
            branch(),
            200,
            AdmissionConfig {
                max_output_bytes: 64,
            },
        )
        .unwrap();
    assert!(writer.quota_available() < before);
    writer.abort_call(&token).unwrap();
    assert_eq!(writer.quota_available(), before);
    // Terminal lifecycle steps refuse after abort; double abort refuses.
    assert!(writer
        .settle_output(&token, &envelope(1, EventKind::Message, None, vec![]))
        .is_err());
    assert!(writer.abort_call(&token).is_err());
    // Duplicate admission ids refuse.
    let _first = writer
        .admit_call(
            call("c-d"),
            branch(),
            200,
            AdmissionConfig {
                max_output_bytes: 64,
            },
        )
        .unwrap();
    assert!(writer
        .admit_call(
            call("c-d"),
            branch(),
            200,
            AdmissionConfig {
                max_output_bytes: 64
            }
        )
        .is_err());
    // Zero output bound is a caller bug.
    assert!(writer
        .admit_call(
            call("c-z"),
            branch(),
            200,
            AdmissionConfig {
                max_output_bytes: 0
            }
        )
        .is_err());
    // Oversize terminal reasons refuse before I/O.
    let big = vec![7u8; 512];
    assert!(writer
        .settle_terminal(&token, branch(), CallOutcome::Settled, &big)
        .is_err());
}

#[test]
fn terminal_frame_decodes_through_shared_codec() {
    let dir = root("decode");
    let set_dir = dir.join("set.segments");
    let mut writer = open(&set_dir, 1 << 20, 1 << 20);
    let token = writer
        .admit_call(
            call("c-t"),
            branch(),
            200,
            AdmissionConfig {
                max_output_bytes: 8,
            },
        )
        .unwrap();
    writer
        .dispatch_intent(
            &token,
            &envelope(1, EventKind::CallAdmitted, Some(call("c-t")), vec![]),
        )
        .unwrap();
    writer
        .settle_output(
            &token,
            &envelope(2, EventKind::Message, Some(call("c-t")), vec![]),
        )
        .unwrap();
    writer
        .settle_terminal(&token, branch(), CallOutcome::Settled, b"done")
        .unwrap();
    // The terminal record's raw journal bytes decode through the shared
    // envelope codec as a CallSettled envelope for this call.
    let mut raws = Vec::new();
    writer
        .replay(|item| {
            if let ReplayItem::Record(record) = item {
                if record.event().sequence.get() == 3 {
                    raws.push(record.raw_bytes().to_vec());
                }
            }
            true
        })
        .unwrap();
    assert_eq!(raws.len(), 1);
    let event = decode_envelope(&raws[0]).unwrap();
    assert_eq!(event.kind, EventKind::CallSettled);
    assert_eq!(event.call, Some(call("c-t")));
    assert_eq!(event.sequence.get(), 3);
}

#[test]
fn unknown_terminal_journaled_when_writable() {
    let dir = root("unknown-durable");
    let set_dir = dir.join("set.segments");
    let mut writer = open(&set_dir, 1 << 20, 300);
    let seed = writer
        .admit_call(
            call("seed"),
            branch(),
            200,
            AdmissionConfig {
                max_output_bytes: 8,
            },
        )
        .unwrap();
    writer
        .dispatch_intent(
            &seed,
            &envelope(1, EventKind::CallAdmitted, Some(call("seed")), vec![0; 8]),
        )
        .unwrap();
    writer.abort_call(&seed).unwrap();
    // Squatter blocks the rollover: the intent fails, the call is unknown,
    // and the best-effort Unknown trace fails too (same squatter).
    std::fs::write(set_dir.join("seg-000002.evej"), vec![9; 10]).unwrap();
    let token = writer
        .admit_call(
            call("c-u"),
            branch(),
            200,
            AdmissionConfig {
                max_output_bytes: 8,
            },
        )
        .unwrap();
    let err = writer
        .dispatch_intent(
            &token,
            &envelope(2, EventKind::CallAdmitted, Some(call("c-u")), vec![3; 120]),
        )
        .unwrap_err();
    assert!(
        matches!(
            err,
            WriterError::Journal(JournalError::Corrupt("segment file already exists"))
        ),
        "unexpected error: {err}"
    );
    assert_eq!(writer.unknown_calls(), vec![call("c-u")]);
    assert_eq!(unknown_discriminants(&mut writer), Vec::<u8>::new());
    // Journal writable again: the owner journals the Unknown terminal from
    // the held remainder. The trace is durable but not reconciliation —
    // the entry stays unknown until resolved.
    std::fs::remove_file(set_dir.join("seg-000002.evej")).unwrap();
    writer.settle_unknown(&call("c-u"), b"reconciled").unwrap();
    assert_eq!(writer.unknown_calls(), vec![call("c-u")]);
    assert_eq!(unknown_discriminants(&mut writer), vec![2]);
    let available_before = writer.quota_available();
    writer.resolve_unknown(&call("c-u")).unwrap();
    assert!(writer.unknown_calls().is_empty());
    assert!(writer.quota_available() >= available_before);
    // Settle-after-resolve is refused: the entry is gone.
    assert!(writer.settle_unknown(&call("c-u"), b"late").is_err());
}

#[test]
fn unknown_survives_drop_and_recover_with_reemit() {
    let dir = root("unknown-reopen");
    let set_dir = dir.join("set.segments");
    {
        let mut writer = open(&set_dir, 1 << 20, 1 << 20);
        let seed = writer
            .admit_call(
                call("seed"),
                branch(),
                200,
                AdmissionConfig {
                    max_output_bytes: 8,
                },
            )
            .unwrap();
        writer
            .dispatch_intent(
                &seed,
                &envelope(1, EventKind::CallAdmitted, Some(call("seed")), vec![0; 8]),
            )
            .unwrap();
        writer.abort_call(&seed).unwrap();
        // Dropped with an intent but no terminal: a crash orphan.
    }
    // Reopen rebuilds the orphan as unknown and re-emits a durable Unknown
    // terminal through the normal quota-checked path.
    let mut writer = open(&set_dir, 1 << 20, 1 << 20);
    assert_eq!(writer.unknown_calls(), vec![call("seed")]);
    assert_eq!(unknown_discriminants(&mut writer), vec![2]);
    let high_after_reemit = writer.high_water();
    writer.resolve_unknown(&call("seed")).unwrap();
    assert!(writer.unknown_calls().is_empty());
    drop(writer);
    // Second reopen finds intent plus terminal: nothing re-emitted, no
    // phantom unknown, high-water unchanged.
    let mut writer = open(&set_dir, 1 << 20, 1 << 20);
    assert!(writer.unknown_calls().is_empty());
    assert_eq!(writer.high_water(), high_after_reemit);
    assert_eq!(unknown_discriminants(&mut writer), vec![2]);
}

/// Outcome discriminants of every `CallSettled` terminal in replay order.
fn unknown_discriminants(writer: &mut LockedSegmentWriter) -> Vec<u8> {
    let mut out = Vec::new();
    writer
        .replay(|item| {
            if let ReplayItem::Record(record) = item {
                let event = record.event();
                if event.kind == EventKind::CallSettled {
                    out.push(event.payload[1]);
                }
            }
            true
        })
        .unwrap();
    out
}

fn seed_orphan(set_dir: &std::path::Path) {
    let mut writer = open(set_dir, 1 << 20, 64);
    let token = writer
        .admit_call(
            call("orphan"),
            branch(),
            200,
            AdmissionConfig {
                max_output_bytes: 8,
            },
        )
        .unwrap();
    writer
        .dispatch_intent(
            &token,
            &envelope(1, EventKind::CallAdmitted, Some(call("orphan")), vec![0; 8]),
        )
        .unwrap();
}

/// Open-time reconciliation fails the open loudly on journal
/// faults: only quota refusal stops re-emission quietly. Here a
/// corrupt recovery sidecar breaks the rollover the re-emit needs.
#[test]
fn reconcile_journal_fault_fails_the_open_loudly() {
    let dir = root("reconcile-loud");
    let set_dir = dir.join("set.segments");
    seed_orphan(&set_dir);
    std::fs::write(set_dir.join("seg-000002.evej.recovery"), vec![9; 65537]).unwrap();
    let error = LockedSegmentWriter::create_or_recover_with_quota(
        &set_dir,
        session(),
        eve_core::writer::WriteMode::Strict,
        SegmentConfig {
            max_segment_bytes: 64,
        },
        QuotaConfig {
            budget_bytes: 1 << 20,
        },
    )
    .expect_err("journal fault fails the open");
    assert!(
        format!("{error:?}").contains("recovery evidence"),
        "unexpected error: {error:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// An exhausted budget still stops re-emission quietly: the open
/// succeeds and the orphans stay in-memory only.
#[test]
fn reconcile_quota_refusal_stays_quiet_and_in_memory() {
    let dir = root("reconcile-quiet");
    let set_dir = dir.join("set.segments");
    seed_orphan(&set_dir);
    let (writer, _) = LockedSegmentWriter::create_or_recover_with_quota(
        &set_dir,
        session(),
        eve_core::writer::WriteMode::Strict,
        SegmentConfig {
            max_segment_bytes: 64,
        },
        QuotaConfig { budget_bytes: 0 },
    )
    .expect("quota refusal keeps the open quiet");
    assert_eq!(writer.unknown_calls(), vec![call("orphan")]);
    let _ = std::fs::remove_dir_all(&dir);
}
