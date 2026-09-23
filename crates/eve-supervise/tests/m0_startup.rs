//! M0 gate (f): startup cancellation.
//!
//! A contributor that stalls at startup (never answers the handshake)
//! is dropped when its deadline fires, and the persistence writer for
//! the same session root remains openable and writable afterwards.
//! No sleeps: the only wait is the supervisor-side handshake deadline.

use eve_core::ids::PluginId;
use eve_core::quota::QuotaConfig;
use eve_core::segments::{LockedSegmentWriter, SegmentConfig};
use eve_core::writer::WriteMode;
use eve_core::SessionId;
use eve_supervise::{SuperviseConfig, Supervisor};
use std::path::PathBuf;
use std::time::Duration;

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_fixture-plugin"))
}

fn open_writer(set_dir: &std::path::Path, session: SessionId) -> LockedSegmentWriter {
    open_writer_full(set_dir, session).0
}

fn open_writer_full(
    set_dir: &std::path::Path,
    session: SessionId,
) -> (
    LockedSegmentWriter,
    Option<eve_core::journal::RecoveryNotice>,
) {
    LockedSegmentWriter::create_or_recover_with_quota(
        set_dir,
        session,
        WriteMode::Strict,
        SegmentConfig {
            max_segment_bytes: 1 << 20,
        },
        QuotaConfig {
            budget_bytes: 1 << 26,
        },
    )
    .expect("writer opens")
}

fn root(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "eve-m0f-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).unwrap();
    root
}

#[test]
fn stalled_startup_is_dropped_and_writer_reopens() {
    let root = root("stall");
    let plugin = PluginId::new("p-stall").unwrap();
    let mut supervised = Supervisor::new(SuperviseConfig {
        handshake_deadline: Duration::from_millis(300),
        shutdown_grace: Duration::from_millis(200),
        stderr_cap_bytes: 1024,
        max_restarts: 0,
        restart_base: Duration::ZERO,
        restart_max: Duration::ZERO,
    });
    // The contributor never answers: the deadline fires and no child
    // remains registered.
    let error = supervised
        .spawn(plugin, &fixture(), &["hang-handshake".to_string()])
        .unwrap_err();
    assert!(
        matches!(
            error,
            eve_supervise::SuperviseError::HandshakeTimeout { .. }
        ),
        "startup stall must fail visibly, got {error:?}"
    );
    assert!(supervised.is_empty());
    drop(supervised);

    // The same session root still opens for persistence and journals.
    let set_dir = root.join("segments");
    let session = SessionId::new("s-m0f").unwrap();
    let mut writer = open_writer(&set_dir, session.clone());
    let raw = eve_core::encode_envelope(&eve_core::EventEnvelope {
        session: session.clone(),
        branch: eve_core::BranchId::new("b").unwrap(),
        sequence: eve_core::Sequence::new(1).unwrap(),
        parent: None,
        kind: eve_core::EventKind::Message,
        call: None,
        plugin: None,
        schema: eve_core::SchemaVersion::V0,
        payload: b"after stalled startup".to_vec(),
    })
    .into_bytes();
    writer.append(&raw).expect("writer journals after stall");
    drop(writer);
    let (mut reopened, _) = open_writer_full(&set_dir, session);
    let mut count = 0u32;
    reopened
        .replay(|_| {
            count += 1;
            true
        })
        .expect("replay works");
    assert_eq!(count, 1);
}
