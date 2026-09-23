//! Signed-catalog fixtures: verify-then-merge, every refusal pinned.

use eve_plugin_api::approval::{ParamField, ParamKind, ParamSchema, ToolDescriptor};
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
