//! EVE-48 gate: the community guide quotes exact implemented
//! contracts, and the example catalog validates. The codec generates
//! the canonical frames; the test asserts the guide contains them
//! byte-for-byte, so contract drift fails here until the guide
//! follows.

use std::path::PathBuf;

use eve_community::validate_catalog;
use eve_plugin_api::{encode_frame, Frame, FrameKind, HostHandshake, Payload, RpcError};

fn guide() -> String {
    let path: PathBuf = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("docs")
        .join("community")
        .join("plugin-guide.md");
    std::fs::read_to_string(&path).expect("guide readable")
}

fn example_catalog() -> Vec<u8> {
    let path: PathBuf = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("docs")
        .join("community")
        .join("catalog.example.json");
    std::fs::read(&path).expect("example catalog readable")
}

fn line(frame: &Frame) -> String {
    encode_frame(frame).expect("example frame encodes")
}

#[test]
fn guide_quotes_exact_wire_frames() {
    let text = guide();

    let (_, request) = HostHandshake::begin("h1").expect("handshake builds");
    let request_line = line(&request);
    assert!(
        text.contains(request_line.trim_end()),
        "guide quotes the handshake request"
    );

    let response = Frame::new(
        FrameKind::HandshakeResponse,
        Payload::Handshake {
            id: "h1".to_string(),
            protocol: "0.1.0".to_string(),
        },
    )
    .expect("handshake response builds");
    assert!(
        text.contains(line(&response).trim_end()),
        "guide quotes the handshake response"
    );

    let call = Frame::new(
        FrameKind::Request,
        Payload::Call {
            id: "c-1".to_string(),
            method: "tool/echo".to_string(),
            params: b"{\"msg\":\"hi\"}".to_vec(),
        },
    )
    .expect("echo call builds");
    assert!(
        text.contains(line(&call).trim_end()),
        "guide quotes the echo call"
    );

    let reply = Frame::new(
        FrameKind::Response,
        Payload::Result {
            id: "c-1".to_string(),
            outcome: Ok(b"{\"msg\":\"hi\"}".to_vec()),
        },
    )
    .expect("echo reply builds");
    assert!(
        text.contains(line(&reply).trim_end()),
        "guide quotes the echo reply"
    );

    let denied = Frame::new(
        FrameKind::Response,
        Payload::Result {
            id: "c-1".to_string(),
            outcome: Err(RpcError::unknown_method()),
        },
    )
    .expect("unknown-method builds");
    assert!(
        text.contains(line(&denied).trim_end()),
        "guide quotes the unknown-method error"
    );
}

#[test]
fn guide_states_exact_limits_and_codes() {
    let text = guide();
    let exact_claims = [
        "(`MAX_FRAME_BYTES = 1048576` including LF)",
        "Per-call success payload: 65,536 decoded bytes",
        "| -32601 | `unknown_method` | Valid call, unsupported method. Ordinary; child stays alive. |",
        "| -32002 | `call_output_limit` | Success bytes exceeded 65536; never truncated, child reaped. |",
        "Build scripts run **only** after explicit `approve_build(name)`",
        "changed after approval voids it (`BuildDenied`, re-approval needed).",
    ];
    for claim in exact_claims {
        assert!(text.contains(claim), "guide states exact claim: {claim}");
    }
    assert!(
        !text.to_lowercase().contains("security certif") || text.contains("No certification"),
        "no certification language without the disclaimer"
    );
    assert!(
        text.contains("eve plugin add ./echo-tool --name echo-tool"),
        "guide keeps the exact install command"
    );
}

#[test]
fn example_catalog_validates() {
    let catalog = validate_catalog(&example_catalog()).expect("example catalog valid");
    let names: Vec<&str> = catalog.entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, vec!["echo-tool", "echo-git"]);
}

#[test]
fn catalog_refuses_known_bad_shapes() {
    let base = String::from_utf8(example_catalog()).expect("example is UTF-8");

    let bad_version = base.replace("\"catalog_version\": 1", "\"catalog_version\": 2");
    assert!(validate_catalog(bad_version.as_bytes()).is_err());

    // Branches and tags are never commit pins.
    let bad_commit = base.replace("0123456789abcdef0123456789abcdef01234567", "main");
    assert!(validate_catalog(bad_commit.as_bytes()).is_err());

    // Uppercase/short hashes are not 64-lowercase-hex.
    let bad_sha = base.replace("aaaa", "AAAA");
    assert!(validate_catalog(bad_sha.as_bytes()).is_err());

    // Entry must be listed in files.
    let bad_entry = base.replace("\"entry\": \"bin/echo-tool\"", "\"entry\": \"bin/other\"");
    assert!(validate_catalog(bad_entry.as_bytes()).is_err());

    // Unknown source kinds are refused.
    let bad_kind = base.replace("\"kind\": \"git\"", "\"kind\": \"registry\"");
    assert!(validate_catalog(bad_kind.as_bytes()).is_err());

    // Duplicate plugin names are refused.
    let bad_dupe = base.replace("\"name\": \"echo-git\"", "\"name\": \"echo-tool\"");
    assert!(validate_catalog(bad_dupe.as_bytes()).is_err());

    // Absolute entry paths are refused.
    let bad_abs = base.replace(
        "\"entry\": \"bin/echo-tool\"",
        "\"entry\": \"/bin/echo-tool\"",
    );
    assert!(validate_catalog(bad_abs.as_bytes()).is_err());
}
