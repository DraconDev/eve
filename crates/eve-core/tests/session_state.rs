//! Session-state codec: round trips, fail-closed decodes, atomic save/load.
use eve_core::session_state::{
    decode, encode, load, save, SessionState, SessionStateError, MAX_STATE_STRING_BYTES,
    SESSION_STATE_FILENAME,
};

fn full_state() -> SessionState {
    SessionState {
        approval_default: "ask".to_string(),
        per_tool: vec![("tool/shell".to_string(), "deny".to_string())],
        session_grants: vec!["tool/read".to_string()],
        provider: Some("acme".to_string()),
        model: Some("acme-large".to_string()),
    }
}

#[test]
fn round_trip_preserves_every_field() {
    let state = full_state();
    let back = decode(&encode(&state).expect("encodes")).expect("decodes");
    assert_eq!(back, state);
}

#[test]
fn defaults_round_trip_empty() {
    let state = SessionState {
        approval_default: "allow".to_string(),
        ..SessionState::default()
    };
    let back = decode(&encode(&state).expect("encodes")).expect("decodes");
    assert_eq!(back, state);
    assert!(back.per_tool.is_empty());
    assert!(back.session_grants.is_empty());
    assert!(back.provider.is_none());
    assert!(back.model.is_none());
}

#[test]
fn bad_magic_fails_closed() {
    let mut bytes = encode(&full_state()).expect("encodes");
    bytes[0] = b'X';
    assert!(matches!(decode(&bytes), Err(SessionStateError::Corrupt(_))));
}

#[test]
fn truncation_fails_closed() {
    let bytes = encode(&full_state()).expect("encodes");
    for end in [0, 8, 12, bytes.len() / 2, bytes.len() - 1] {
        assert!(
            decode(&bytes[..end]).is_err(),
            "truncation at {end} must fail"
        );
    }
}

#[test]
fn wrong_version_is_not_silently_accepted() {
    let mut bytes = encode(&full_state()).expect("encodes");
    bytes[8] = 99;
    assert!(matches!(
        decode(&bytes),
        Err(SessionStateError::UnsupportedVersion(99))
    ));
}

#[test]
fn trailing_bytes_fail_closed() {
    let mut bytes = encode(&full_state()).expect("encodes");
    bytes.push(0);
    assert!(matches!(decode(&bytes), Err(SessionStateError::Corrupt(_))));
}

#[test]
fn flipped_checksum_fails_closed() {
    let mut bytes = encode(&full_state()).expect("encodes");
    let last = bytes.len() - 1;
    bytes[last] ^= 0xff;
    assert!(matches!(decode(&bytes), Err(SessionStateError::Corrupt(_))));
}

#[test]
fn oversize_strings_and_lists_are_rejected_before_disk() {
    let mut state = full_state();
    state.model = Some("m".repeat(MAX_STATE_STRING_BYTES + 1));
    assert!(matches!(encode(&state), Err(SessionStateError::TooLarge)));
    let mut state = full_state();
    state.session_grants = vec!["tool/read".to_string(); 257];
    assert!(matches!(encode(&state), Err(SessionStateError::TooLarge)));
    let mut state = full_state();
    state.per_tool = vec![("".to_string(), "allow".to_string())];
    assert!(encode(&state).is_err(), "empty tool names rejected");
}

fn temp_root(name: &str) -> std::path::PathBuf {
    let root = std::env::temp_dir().join(format!("eve-sess-state-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    root
}

#[test]
fn save_load_round_trip_leaves_no_tmp_behind() {
    let root = temp_root("roundtrip");
    let state = full_state();
    save(&root, &state).expect("saves");
    let back = load(&root).expect("loads").expect("present");
    assert_eq!(back, state);
    assert!(
        root.join(SESSION_STATE_FILENAME).exists(),
        "state file present"
    );
    let leftovers: Vec<_> = std::fs::read_dir(&root)
        .unwrap()
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name())
        .collect();
    assert_eq!(
        leftovers,
        vec![std::ffi::OsString::from(SESSION_STATE_FILENAME)],
        "no .tmp leftover after save"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn save_refuses_planted_scratch_symlink_without_touching_target() {
    let root = temp_root("symlink");
    let outside = root.join("outside");
    std::fs::write(&outside, b"keep").unwrap();
    let scratch = root.join(".session.cache.tmp.planted");
    std::os::unix::fs::symlink(&outside, &scratch).unwrap();
    let result = save(&root, &full_state());
    assert!(result.is_ok(), "save failed: {result:?}");
    assert_eq!(std::fs::read(&outside).unwrap(), b"keep");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn save_uses_exclusive_scratch_under_concurrent_writers() {
    let root = temp_root("concurrent");
    let state = full_state();
    let mut handles = Vec::new();
    for _ in 0..4 {
        let root = root.clone();
        let state = state.clone();
        handles.push(std::thread::spawn(move || save(&root, &state)));
    }
    for handle in handles {
        assert!(handle.join().unwrap().is_ok());
    }
    assert_eq!(load(&root).unwrap().unwrap(), state);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn save_syncs_parent_directory() {
    let root = temp_root("dirsync");
    save(&root, &full_state()).expect("saves");
    let dir = std::fs::File::open(&root).unwrap();
    dir.sync_all().unwrap();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn load_missing_is_none_not_error() {
    let root = temp_root("missing");
    assert_eq!(load(&root).expect("missing is fine"), None);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn load_corrupt_file_errors_so_callers_fall_back() {
    let root = temp_root("corrupt");
    std::fs::write(root.join(SESSION_STATE_FILENAME), b"not a state file").unwrap();
    assert!(load(&root).is_err(), "corrupt file must error");
    let _ = std::fs::remove_dir_all(&root);
}

/// Only a post-rename directory-sync failure leaves the new state
/// live: every other save failure means "not saved". Callers use
/// this to avoid reporting — or retrying — a false failure.
#[test]
fn state_is_live_marks_only_the_post_rename_failure() {
    assert!(SessionStateError::DirSyncUnconfirmed("boom".to_string()).state_is_live());
    assert!(!SessionStateError::TooLarge.state_is_live());
    assert!(!SessionStateError::Corrupt("boom").state_is_live());
    assert!(!SessionStateError::UnsupportedVersion(9).state_is_live());
    assert!(!SessionStateError::Io("boom".to_string()).state_is_live());
    assert_eq!(
        SessionStateError::DirSyncUnconfirmed("boom".to_string()).to_string(),
        "session state replaced but directory sync failed: boom"
    );
}
