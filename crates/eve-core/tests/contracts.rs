use eve_core::{
    decode_envelope, encode_envelope, BranchId, CoreError, ErrorCategory, EventEnvelope, EventKind,
    SchemaVersion, Sequence, SessionId,
};

fn event() -> EventEnvelope {
    EventEnvelope {
        session: SessionId::new("session").unwrap(),
        branch: BranchId::new("branch").unwrap(),
        sequence: Sequence::new(2).unwrap(),
        parent: Some(Sequence::FIRST),
        kind: EventKind::Message,
        call: None,
        plugin: None,
        schema: SchemaVersion::V0,
        payload: vec![0, 255],
    }
}

#[test]
fn branch_ancestry_round_trips_and_rejects_future_parent() {
    let e = event();
    let raw = encode_envelope(&e);
    assert_eq!(decode_envelope(raw.as_bytes()).unwrap(), e);
    for parent in ["0", "2", "3"] {
        let bad = raw.replace("\"parent\":1", &format!("\"parent\":{parent}"));
        assert!(decode_envelope(bad.as_bytes()).is_err());
    }
}

#[test]
fn bounded_decode_rejects_large_and_deep_inputs() {
    let large = vec![b' '; eve_core::envelope::MAX_ENVELOPE_BYTES + 1];
    assert!(decode_envelope(&large).is_err());
    let nested = format!("{{\"extra\":{}0{}}}", "[".repeat(64), "]".repeat(64));
    assert!(decode_envelope(nested.as_bytes()).is_err());
}

#[test]
fn unknown_number_grammar_and_json_controls() {
    let raw = encode_envelope(&event());
    for value in ["1e9999", "-0.001E+2", "184467440737095516160"] {
        let extended = format!("{{\"extra\":{value},{}", &raw[1..]);
        assert_eq!(decode_envelope(extended.as_bytes()).unwrap(), event());
    }
    for value in ["01", "1e", "1.", "-", "\"raw\ncontrol\""] {
        let extended = format!("{{\"extra\":{value},{}", &raw[1..]);
        assert!(decode_envelope(extended.as_bytes()).is_err(), "{value}");
    }
}

#[test]
fn bad_base64_and_noncanonical_numeric_fields_are_rejected() {
    let raw = encode_envelope(&event());
    for encoded in ["AB==", "AAB=", "A===", "!!!!", "AA"] {
        let bad = raw.replace("AP8=", encoded);
        assert!(decode_envelope(bad.as_bytes()).is_err(), "{encoded}");
    }
    for bad in [
        raw.replace("\"sequence\":2", "\"sequence\":02"),
        raw.replace("0.1", "+0.1"),
        raw.replace("0.1", "0.01"),
        raw.replace("0.1", "0.2"),
    ] {
        assert!(decode_envelope(bad.as_bytes()).is_err());
    }
}

#[test]
fn payload_byte_values_and_padding_round_trip() {
    for n in 0..=256 {
        let mut e = event();
        e.payload = (0..n).map(|i| i as u8).collect();
        assert_eq!(decode_envelope(encode_envelope(&e).as_bytes()).unwrap(), e);
    }
}

#[test]
fn unicode_escapes_require_four_ascii_hex_digits() {
    let raw = encode_envelope(&event());
    for escape in [r"\u+061", r"\u-061", r"\u00g1", r"\u061", r"\u６１"] {
        let identity = raw.replace(
            "\"session\":\"session\"",
            &format!("\"session\":\"{escape}\""),
        );
        let metadata = format!("{{\"extra\":\"{escape}\",{}", &raw[1..]);
        for input in [identity, metadata] {
            assert!(
                decode_envelope(input.as_bytes()).is_err(),
                "accepted {escape}"
            );
        }
    }
    // Valid escapes normalize on decode, while ID syntax still requires ASCII.
    let identity = raw.replace("\"session\":\"session\"", r#""session":"\u0073ession""#);
    assert_eq!(decode_envelope(identity.as_bytes()).unwrap(), event());
    for escape in [r"\u0061", r"\u00e9", r"\u00E9", r"\u4e16"] {
        let metadata = format!("{{\"extra\":\"{escape}\",{}", &raw[1..]);
        assert_eq!(decode_envelope(metadata.as_bytes()).unwrap(), event());
    }
}

#[test]
fn error_validation_is_private_and_machine_readable() {
    for code in [
        "".to_owned(),
        "a".repeat(65),
        "UPPER".to_owned(),
        "a\nb".to_owned(),
    ] {
        assert_eq!(
            CoreError::new(ErrorCategory::StorageFailure, code, "detail"),
            Err(ErrorCategory::InvalidInput)
        );
    }
    let e = CoreError::new(ErrorCategory::StorageFailure, "io_failure", "disk full").unwrap();
    assert_eq!(e.category(), ErrorCategory::StorageFailure);
    assert_eq!(e.code(), "io_failure");
    assert_eq!(e.detail(), "disk full");
}
