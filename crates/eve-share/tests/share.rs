//! Signed-catalog fixtures: verify-then-merge, every refusal pinned.

use eve_plugin_api::approval::{ParamField, ParamKind, ParamSchema, ToolDescriptor};
use std::ops::Range;

use eve_share::{
    export, hex, key_id, merge, verify, OperatorKey, ShareEntry, ShareError, TrustSet,
};

fn descriptor(name: &str) -> ToolDescriptor {
    ToolDescriptor {
        name: name.to_string(),
        description: format!("{name} tool"),
        params: ParamSchema {
            required: vec![ParamField {
                name: "text".to_string(),
                kind: ParamKind::String,
            }],
            optional: Vec::new(),
        },
    }
}

fn entry(name: &str, plugin: &str) -> ShareEntry {
    ShareEntry {
        descriptor: descriptor(name),
        plugin: plugin.to_string(),
    }
}

fn operator() -> OperatorKey {
    OperatorKey::generate().expect("keygen")
}

#[test]
fn share_round_trip_verifies_and_merges() {
    let key = operator();
    let trust = TrustSet::new(vec![key.public()]);
    let entries = vec![entry("alpha", "plug-a"), entry("beta", "plug-a")];
    let bytes = export(&entries, &key, 1_000, 2_000).expect("export");
    let verified = verify(&bytes, &trust, 1_500).expect("verify");
    assert_eq!(verified.entries.len(), 2);
    assert_eq!(verified.entries[0].descriptor.name, "alpha");
    assert_eq!(verified.entries[1].descriptor.name, "beta");
    // Identical entries dedupe against the base list.
    let base = vec![(descriptor("alpha"), "plug-a".to_string())];
    let merged = merge(&base, &verified.entries).expect("merge");
    assert_eq!(merged.len(), 2, "alpha dedupes, beta adds");
}

#[test]
fn share_tampered_envelope_refused() {
    let key = operator();
    let trust = TrustSet::new(vec![key.public()]);
    let mut bytes = export(&[entry("alpha", "plug-a")], &key, 1_000, 2_000).expect("export");
    let last = bytes.len() - 1;
    bytes[20] ^= 0xff;
    assert_eq!(verify(&bytes, &trust, 1_500), Err(ShareError::BadSignature));
    bytes[20] ^= 0xff;
    bytes[last] ^= 0xff;
    assert_eq!(verify(&bytes, &trust, 1_500), Err(ShareError::BadSignature));
}

#[test]
fn share_unknown_signer_refused() {
    let signer = operator();
    let stranger = operator();
    let trust = TrustSet::new(vec![stranger.public()]);
    let bytes = export(&[entry("alpha", "plug-a")], &signer, 1_000, 2_000).expect("export");
    match verify(&bytes, &trust, 1_500) {
        Err(ShareError::UnknownSigner { key_id: signer_id }) => {
            assert_eq!(signer_id, hex(&key_id(&signer.public())));
        }
        other => panic!("expected UnknownSigner, got {other:?}"),
    }
}

#[test]
fn share_expiry_and_lifetime_enforced() {
    let key = operator();
    let trust = TrustSet::new(vec![key.public()]);
    let bytes = export(&[entry("alpha", "plug-a")], &key, 1_000, 2_000).expect("export");
    assert_eq!(
        verify(&bytes, &trust, 2_000),
        Err(ShareError::Expired {
            now: 2_000,
            expires: 2_000
        })
    );
    assert_eq!(
        verify(&bytes, &trust, 500),
        Err(ShareError::NotYetValid {
            now: 500,
            issued: 1_000
        })
    );
    assert_eq!(
        export(&[entry("alpha", "plug-a")], &key, 2_000, 2_000),
        Err(ShareError::BadLifetime {
            issued: 2_000,
            expires: 2_000
        })
    );
}

#[test]
fn share_name_collision_refuses_whole_import() {
    let key = operator();
    let trust = TrustSet::new(vec![key.public()]);
    let bytes = export(&[entry("alpha", "plug-a")], &key, 1_000, 2_000).expect("export");
    let verified = verify(&bytes, &trust, 1_500).expect("verify");
    // Same name, different owner: the whole import refuses.
    let base = vec![(descriptor("alpha"), "plug-b".to_string())];
    assert_eq!(
        merge(&base, &verified.entries),
        Err(ShareError::NameCollision {
            tool: "alpha".to_string()
        })
    );
    // Same name, different schema: also refuses.
    let mut other = descriptor("alpha");
    other.params.optional.push(ParamField {
        name: "extra".to_string(),
        kind: ParamKind::Boolean,
    });
    let base = vec![(other, "plug-a".to_string())];
    assert_eq!(
        merge(&base, &verified.entries),
        Err(ShareError::NameCollision {
            tool: "alpha".to_string()
        })
    );
}

#[test]
fn share_bounds_refused() {
    let key = operator();
    let big = "x".repeat(5_000);
    let entries = vec![ShareEntry {
        descriptor: ToolDescriptor {
            name: "huge".to_string(),
            description: big,
            params: ParamSchema::default(),
        },
        plugin: "plug-a".to_string(),
    }];
    match export(&entries, &key, 1_000, 2_000) {
        Err(ShareError::OversizeEntry { tool, .. }) => assert_eq!(tool, "huge"),
        other => panic!("expected OversizeEntry, got {other:?}"),
    }
    let many: Vec<ShareEntry> = (0..257).map(|i| entry(&format!("t-{i}"), "p")).collect();
    assert!(matches!(
        export(&many, &key, 1_000, 2_000),
        Err(ShareError::TooManyEntries { count: 257 })
    ));
}

#[test]
fn share_key_round_trips_through_pkcs8() {
    let key = operator();
    let restored = OperatorKey::from_pkcs8(key.pkcs8()).expect("reload");
    assert_eq!(restored.public(), key.public());
    assert!(matches!(
        OperatorKey::from_pkcs8(b"nope"),
        Err(ShareError::Crypto(_))
    ));
}

/// The doc's ordering claim: authentication precedes interpretation,
/// so any tamper in the signed body reports `BadSignature` — never a
/// content error computed over bytes nobody has authenticated yet.
///
/// Each field below is patched to a value that would trip a *content*
/// check if that check ran first, so a regression that reorders
/// content checks ahead of the signature fails here.
///
/// Offsets follow the envelope layout: magic(8) version(2) keyid(8)
/// issued(8) expires(8) count(4) entry-len(4) entry...
#[test]
fn no_content_error_precedes_the_signature() {
    let key = operator();
    let trust = TrustSet::new(vec![key.public()]);
    let bytes = export(&[entry("alpha", "plug-a")], &key, 1_000, 2_000).expect("export");
    const ISSUED: Range<usize> = 18..26;
    const EXPIRES: Range<usize> = 26..34;
    const COUNT: Range<usize> = 34..38;
    const ENTRY_LEN: Range<usize> = 38..42;
    let u16le = |v: u32| v.to_le_bytes().to_vec();
    let u64le = |v: u64| v.to_le_bytes().to_vec();

    for (what, range, patch, would_be) in [
        // Over the 256-entry cap.
        ("entry count", COUNT, u16le(9_999), "TooManyEntries"),
        // Over the 4 KiB per-entry cap.
        ("entry length", ENTRY_LEN, u16le(999_999), "OversizeEntry"),
        // Long past `now`, so an expiry check would fire.
        ("expires", EXPIRES, u64le(500), "Expired"),
        // Far in the future, so the issued-skew check would fire.
        ("issued", ISSUED, u64le(5_000_000), "NotYetValid"),
    ] {
        let mut tampered = bytes.clone();
        tampered[range].copy_from_slice(&patch);
        assert_eq!(
            verify(&tampered, &trust, 1_500),
            Err(ShareError::BadSignature),
            "tampered {what} must report BadSignature, not {would_be}"
        );
    }
}
