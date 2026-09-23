//! Private-file recovery fixtures. No sleeps, no real session data.
use eve_core::journal::{Journal, JournalError, ReplayItem};
use eve_core::{
    encode_envelope, BranchId, EventEnvelope, EventKind, SchemaVersion, Sequence, SessionId,
};
use std::io::Write;
fn raw(seq: u64) -> Vec<u8> {
    encode_envelope(&EventEnvelope {
        session: SessionId::new("s").unwrap(),
        branch: BranchId::new("b").unwrap(),
        sequence: Sequence::new(seq).unwrap(),
        parent: None,
        kind: EventKind::Message,
        call: None,
        plugin: None,
        schema: SchemaVersion::V0,
        payload: vec![8; 40],
    })
    .into_bytes()
}
#[test]
fn every_torn_final_frame_preserves_acknowledged_prefix_and_records_recovery() {
    let root = std::env::temp_dir().join(format!("eve09-recovery-sweep-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let path = root.join("session");
    let marker = root.join("session.recovery");
    let mut journal = Journal::create_file(&path, SessionId::new("s").unwrap()).unwrap();
    journal.append(&raw(1)).unwrap();
    drop(journal);
    let acknowledged = std::fs::read(&path).unwrap();
    let second = raw(2);
    let mut frame = (second.len() as u32).to_be_bytes().to_vec();
    frame.extend_from_slice(&second);
    for cut in 1..frame.len() {
        std::fs::write(&path, &acknowledged).unwrap();
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        file.write_all(&frame[..cut]).unwrap();
        drop(file);
        let (mut recovered, notice) = Journal::recover(&path).unwrap();
        let notice = notice.unwrap();
        assert_eq!(notice.retained_bytes, acknowledged.len() as u64);
        assert_eq!(notice.original_bytes - notice.retained_bytes, cut as u64);
        assert_eq!(notice.last_complete, Some(Sequence::FIRST));
        assert_eq!(std::fs::read(&path).unwrap(), acknowledged);
        let mut seen = Vec::new();
        recovered
            .replay(|item| {
                if let ReplayItem::Record(r) = item {
                    seen.push(r.raw_bytes().to_vec())
                }
            })
            .unwrap();
        assert_eq!(seen, [raw(1)]);
        drop(recovered);
        let evidence = std::fs::read(&marker).unwrap();
        assert_eq!(evidence.len(), cut * 32);
        assert_eq!(
            &evidence[evidence.len() - 32..evidence.len() - 24],
            b"EVERCV01"
        );
        let (journal, second_notice) = Journal::recover(&path).unwrap();
        assert!(second_notice.is_none());
        drop(journal);
        assert_eq!(std::fs::read(&marker).unwrap(), evidence);
    }
    let (mut journal, _) = Journal::recover(&path).unwrap();
    journal.append(&second).unwrap();
    drop(journal);
    assert!(std::fs::read(&path).unwrap().starts_with(&acknowledged));
    std::fs::remove_dir_all(root).unwrap();
}
#[test]
fn corrupt_complete_frames_and_failed_intent_creation_do_not_truncate() {
    let root = std::env::temp_dir().join(format!("eve09-recovery-refuse-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let path = root.join("session");
    let marker = root.join("session.recovery");
    let mut journal = Journal::create_file(&path, SessionId::new("s").unwrap()).unwrap();
    journal.append(&raw(1)).unwrap();
    drop(journal);
    let acknowledged = std::fs::read(&path).unwrap();
    for tail in [
        0u32.to_be_bytes().to_vec(),
        1_048_577u32.to_be_bytes().to_vec(),
        b"\0\0\0\x03bad".to_vec(),
    ] {
        let mut corrupt = acknowledged.clone();
        corrupt.extend_from_slice(&tail);
        std::fs::write(&path, &corrupt).unwrap();
        assert!(Journal::recover(&path).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), corrupt);
        assert!(!marker.exists());
    }
    let mut torn = acknowledged.clone();
    torn.extend_from_slice(b"\0\0");
    std::fs::write(&path, &torn).unwrap();
    std::fs::create_dir(&marker).unwrap(); // deterministic intent creation failure
    assert!(matches!(Journal::recover(&path), Err(JournalError::Io(_))));
    assert_eq!(std::fs::read(&path).unwrap(), torn);
    std::fs::remove_dir(&marker).unwrap();
    std::fs::write(&marker, b"partial").unwrap();
    assert!(Journal::recover(&path).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), torn);
    assert_eq!(std::fs::read(&marker).unwrap(), b"partial");
    std::fs::remove_dir_all(root).unwrap();
}

// P1-3 regression: a process that dies after truncation but before consuming
// the returned notice still sees the repair on every later replay, because
// the sidecar evidence loads at open.
#[test]
fn interrupted_repair_remains_visible_in_every_subsequent_replay() {
    let root =
        std::env::temp_dir().join(format!("eve09-recovery-interrupt-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let path = root.join("session");
    let marker = root.join("session.recovery");
    let mut journal = Journal::create_file(&path, SessionId::new("s").unwrap()).unwrap();
    journal.append(&raw(1)).unwrap();
    drop(journal);
    let acknowledged = std::fs::read(&path).unwrap();
    // Torn tail, then a "crash": the recovery ran (intent written, file
    // truncated, journal reopened) but the notice was never consumed.
    let second = raw(2);
    let mut frame = (second.len() as u32).to_be_bytes().to_vec();
    frame.extend_from_slice(&second);
    std::fs::write(&path, &acknowledged).unwrap();
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap();
    file.write_all(&frame[..10]).unwrap();
    drop(file);
    let (journal, notice) = Journal::recover(&path).unwrap();
    assert!(notice.is_some());
    drop(journal); // notice "lost" to the crash
                   // The successor open validates the sidecar and replays history + notice.
    let mut reopened = Journal::reopen_file(&path).unwrap();
    let mut notices = Vec::new();
    let mut records = Vec::new();
    reopened
        .replay(|item| match item {
            ReplayItem::Record(r) => records.push(r.raw_bytes().to_vec()),
            ReplayItem::RecoveredTail(tail) => notices.push(tail.dropped_bytes),
        })
        .unwrap();
    assert_eq!(records, [raw(1)]);
    assert_eq!(notices, [10]);
    drop(reopened);
    // And again: every subsequent stream re-emits the notice.
    let mut reopened = Journal::reopen_file(&path).unwrap();
    let mut again = 0;
    reopened
        .replay(|item| {
            if matches!(item, ReplayItem::RecoveredTail(_)) {
                again += 1
            }
        })
        .unwrap();
    assert_eq!(again, 1);
    drop(reopened);
    assert_eq!(std::fs::read(&marker).unwrap().len(), 32);
    std::fs::remove_dir_all(root).unwrap();
}
#[test]
fn interruption_between_intent_and_truncation_retries_with_full_evidence() {
    let root = std::env::temp_dir().join(format!("eve09-recovery-retry-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let path = root.join("session");
    let marker = root.join("session.recovery");
    let mut journal = Journal::create_file(&path, SessionId::new("s").unwrap()).unwrap();
    journal.append(&raw(1)).unwrap();
    drop(journal);
    let acknowledged = std::fs::read(&path).unwrap();
    // Simulate: intent written, then crash BEFORE truncation.
    let mut torn = acknowledged.clone();
    torn.extend_from_slice(b"\0\0\0\x05he");
    std::fs::write(&path, &torn).unwrap();
    let mut intent = vec![0u8; 32];
    intent[..8].copy_from_slice(b"EVERCV01");
    intent[8..16].copy_from_slice(&(acknowledged.len() as u64).to_be_bytes());
    intent[16..24].copy_from_slice(&(torn.len() as u64).to_be_bytes());
    std::fs::write(&marker, intent).unwrap();
    // Retry: the interrupted repair is re-attempted; the sidecar grows to
    // two complete aligned intent records.
    let (mut recovered, notice) = Journal::recover(&path).unwrap();
    assert!(notice.is_some());
    assert_eq!(std::fs::read(&path).unwrap(), acknowledged);
    assert_eq!(std::fs::read(&marker).unwrap().len(), 64);
    let mut seen = Vec::new();
    recovered
        .replay(|item| {
            if let ReplayItem::Record(r) = item {
                seen.push(r.raw_bytes().to_vec())
            }
        })
        .unwrap();
    assert_eq!(seen, [raw(1)]);
    std::fs::remove_dir_all(root).unwrap();
}

// Round-2 P2c: replay order is interleaved, not split into two vecs. After a
// torn-tail repair plus a post-repair append, the stream must be exactly
// Record(1), RecoveredTail(dropped), Record(2) — the tail positioned before
// the first post-repair record.
#[test]
fn recovered_tail_is_ordered_before_first_post_repair_record() {
    let root = std::env::temp_dir().join(format!("eve09-recovery-order-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let path = root.join("session");
    let mut journal = Journal::create_file(&path, SessionId::new("s").unwrap()).unwrap();
    journal.append(&raw(1)).unwrap();
    drop(journal);
    let acknowledged = std::fs::read(&path).unwrap();
    let second = raw(2);
    let mut frame = (second.len() as u32).to_be_bytes().to_vec();
    frame.extend_from_slice(&second);
    std::fs::write(&path, &acknowledged).unwrap();
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap();
    file.write_all(&frame[..10]).unwrap();
    drop(file);
    let (mut recovered, notice) = Journal::recover(&path).unwrap();
    let notice = notice.unwrap();
    assert_eq!(notice.original_bytes - notice.retained_bytes, 10);
    recovered.append(&raw(2)).unwrap();
    drop(recovered);
    let mut reopened = Journal::reopen_file(&path).unwrap();
    #[derive(Debug, PartialEq, Eq)]
    enum Seen {
        Record(u64),
        Tail(u32),
    }
    let mut order = Vec::new();
    reopened
        .replay(|item| match item {
            ReplayItem::Record(r) => order.push(Seen::Record(r.event().sequence.get())),
            ReplayItem::RecoveredTail(tail) => order.push(Seen::Tail(tail.dropped_bytes)),
        })
        .unwrap();
    assert_eq!(order, [Seen::Record(1), Seen::Tail(10), Seen::Record(2)]);
    std::fs::remove_dir_all(root).unwrap();
}
