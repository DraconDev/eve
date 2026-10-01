use eve_plugin_api::*;
fn call(method: &str, bytes: Vec<u8>) -> Frame {
    Frame::new(
        FrameKind::Request,
        Payload::Call {
            id: "c1".into(),
            method: method.into(),
            params: bytes,
        },
    )
    .unwrap()
}
fn result(bytes: Vec<u8>) -> Frame {
    Frame::new(
        FrameKind::Response,
        Payload::Result {
            id: "c1".into(),
            outcome: Ok(bytes),
        },
    )
    .unwrap()
}
fn open() -> PluginProtocol {
    let mut plugin = PluginProtocol::default();
    let (mut host, request) = HostHandshake::begin("h1").unwrap();
    let reply = plugin
        .receive(&request, &[], |_, _| panic!("handshake isn't a call"))
        .unwrap()
        .unwrap();
    host.accept(&reply).unwrap();
    assert!(host.ready());
    plugin
}
/// A response carries exactly one outcome, and the ABI proves it from
/// both sides.
///
/// The profile says "responses cannot contain method/params and require
/// exactly one of result/error" — and the existing malformed-frame sweep
/// only ever added `result` to a *request*, so the response-side rule
/// was implemented and untested.
///
/// A response carrying **both** is the shape that makes a call's outcome
/// ambiguous: a reader that checks `error` first reports failure, one
/// that checks `result` first reports success and hands back fabricated
/// data for a call that failed. For a protocol whose whole point is that
/// a terminal outcome is unambiguous, "be liberal in what you accept" on
/// this one field is not harmless — and the fix is a single clause, which
/// is exactly what makes it plausible.
#[test]
fn a_response_carries_exactly_one_outcome_and_no_request_fields() {
    // A well-formed success and error response, as the baseline the
    // refusals below are measured against.
    let ok = encode_frame(&result(vec![7])).unwrap();
    assert!(
        decode_frame(ok.as_bytes()).is_ok(),
        "the good response still decodes"
    );
    let err = encode_frame(
        &Frame::new(
            FrameKind::Response,
            Payload::Result {
                id: "c1".into(),
                outcome: Err(RpcError {
                    code: -32_000,
                    message: "refused".into(),
                }),
            },
        )
        .unwrap(),
    )
    .unwrap();
    assert!(
        decode_frame(err.as_bytes()).is_ok(),
        "a plain error response decodes"
    );

    let marker = "\"id\":\"c1\",\"jsonrpc\":\"2.0\"";
    for ambiguous in [
        // Both outcomes: a success and a failure, side by side.
        format!("{{{marker},\"result\":{{\"data\":\"\"}},\"error\":{{\"code\":-1,\"message\":\"no\"}}}}\n"),
        // Neither outcome: a terminal with no terminal claim at all.
        format!("{{{marker}}}\n"),
        // A response carrying request-shaped fields.
        format!("{{{marker},\"result\":{{\"data\":\"\"}},\"method\":\"tool/echo\"}}\n"),
        format!("{{{marker},\"result\":{{\"data\":\"\"}},\"params\":{{\"data\":\"\"}}}}\n"),
        // And the reverse: a request carrying a response field, which the
        // request side already refuses and must keep refusing.
        format!("{{{marker},\"method\":\"tool/echo\",\"params\":{{\"data\":\"\"}},\"result\":{{\"data\":\"\"}}}}\n"),
    ] {
        assert!(
            decode_frame(ambiguous.as_bytes()).is_err(),
            "an ambiguous outcome was accepted: {ambiguous:?}"
        );
    }
}

#[test]
fn canonical_json_rpc_roundtrip_all_kinds_and_base64_lengths() {
    let mut plugin = PluginProtocol::default();
    let (_, request) = HostHandshake::begin("h1").unwrap();
    let reply = plugin
        .receive(&request, &[], |_, _| unreachable!())
        .unwrap()
        .unwrap();
    let error = Frame::new(
        FrameKind::Response,
        Payload::Result {
            id: "c1".into(),
            outcome: Err(RpcError::unknown_method()),
        },
    )
    .unwrap();
    let mut frames = vec![request, reply, error];
    for len in 0..260 {
        let bytes: Vec<u8> = (0..len).map(|n| n as u8).collect();
        frames.push(call("tool/x", bytes.clone()));
        frames.push(result(bytes.clone()));
        frames.push(
            Frame::new(
                FrameKind::Notification,
                Payload::Event {
                    name: "tick".into(),
                    body: bytes,
                },
            )
            .unwrap(),
        );
    }
    for f in frames {
        let wire = encode_frame(&f).unwrap();
        assert_eq!(decode_frame(wire.as_bytes()).unwrap(), f);
        assert_eq!(
            encode_frame(&decode_frame(wire.as_bytes()).unwrap()).unwrap(),
            wire
        );
    }
    assert_eq!(encode_frame(&call("tool/x", vec![0,255])).unwrap(), "{\"id\":\"c1\",\"jsonrpc\":\"2.0\",\"method\":\"tool/x\",\"params\":{\"data\":\"AP8=\"}}\n");
}
#[test]
fn real_incremental_decoder_at_every_split_and_coalesced() {
    let frames = vec![
        HostHandshake::begin("h1").unwrap().1,
        call("m", vec![255; 17]),
        result(vec![]),
    ];
    let wire = frames
        .iter()
        .map(|f| encode_frame(f).unwrap())
        .collect::<String>()
        .into_bytes();
    for split in 0..=wire.len() {
        let mut decoder = FrameDecoder::default();
        let mut actual = vec![];
        for mut part in [&wire[..split], &wire[split..]] {
            while !part.is_empty() {
                let (used, frame) = decoder.feed(part).unwrap();
                assert!(used > 0);
                part = &part[used..];
                if let Some(frame) = frame {
                    actual.push(frame);
                }
            }
        }
        assert_eq!(actual, frames);
        assert_eq!(decoder.buffered_bytes(), 0);
        decoder.finish().unwrap();
        assert_eq!(decoder.feed(b""), Err(FrameError::Closed));
    }
    let mut decoder = FrameDecoder::default();
    let mut actual = vec![];
    for byte in &wire {
        if let Some(frame) = decoder.feed(&[*byte]).unwrap().1 {
            actual.push(frame);
        }
    }
    assert_eq!(actual, frames);
}
#[test]
fn malformed_and_unknown_fields_use_production_decoder() {
    let good = encode_frame(&call("m", vec![])).unwrap();
    for bad in [
        "[]\n".to_owned(),
        "{}\n".into(),
        good.trim_end().into(),
        good.replace("\"c1\"", "null"),
        good.replace("\"data\":\"\"", "\"data\":false"),
        good.replace("\"data\":\"\"", "\"data\":\"AR==\""),
        good.replace("\"data\":\"\"", "\"data\":\"AA==AAAA\""),
        good.replace("\"c1\"", "\"\\u+061\""),
        good.replace("\"jsonrpc\":\"2.0\"", "\"jsonrpc\":\"1.0\""),
        good.replace("\"id\":\"c1\"", "\"id\":\"c1\",\"id\":\"c2\""),
        good.replace("\"id\":\"c1\"", "\"id\":\"c1\",\"result\":{}"),
        good.replace("\"id\":\"c1\"", "\"id\":\"c1\",\"future\":01"),
        good.replace(
            "\"id\":\"c1\"",
            "\"id\":\"c1\",\"future\":{\"x\":1,\"x\":2}",
        ),
        good.replace("\"id\":\"c1\"", "\"id\":\"c1\",\"future\":[1,]"),
        good.replace("\"id\":\"c1\"", "\"id\":\"c1\",\"future\":\"\\ud800\""),
        good.replace(
            "\"id\":\"c1\"",
            &format!(
                "\"id\":\"c1\",\"future\":{}0{}",
                "[".repeat(33),
                "]".repeat(33)
            ),
        ),
        good.replace(",", ",\n"),
        format!("{good}{good}"),
    ] {
        assert!(decode_frame(bad.as_bytes()).is_err(), "accepted {bad:?}");
    }
    assert_eq!(decode_frame(b"\xff\n"), Err(FrameError::NotUtf8));
    let extended = good.replace(
        "\"id\":\"c1\"",
        "\"id\":\"c1\",\"future\":{\"items\":[true,false,null,-1.2e+3,\"\\ud83d\\ude00\"]}",
    );
    assert_eq!(
        decode_frame(extended.as_bytes()).unwrap(),
        call("m", vec![])
    );
    let mut decoder = FrameDecoder::default();
    assert!(decoder.feed(b"{}\n").is_err());
    assert_eq!(decoder.feed(good.as_bytes()), Err(FrameError::Closed));
    let mut decoder = FrameDecoder::default();
    decoder.feed(b"{").unwrap();
    assert_eq!(decoder.finish(), Err(FrameError::Malformed));
}
#[test]
fn exact_cap_and_oversize_are_fail_closed() {
    let good = encode_frame(&call("m", vec![])).unwrap();
    let mut exact = vec![b' '; MAX_FRAME_BYTES as usize - good.len()];
    exact.extend_from_slice(good.as_bytes());
    assert!(decode_frame(&exact).is_ok());
    assert!(FrameDecoder::default().feed(&exact).unwrap().1.is_some());
    exact.insert(0, b' ');
    assert!(matches!(decode_frame(&exact), Err(FrameError::Oversize(_))));
    let mut decoder = FrameDecoder::default();
    assert!(matches!(
        decoder.feed(&vec![b' '; MAX_FRAME_BYTES as usize]),
        Err(FrameError::Oversize(_))
    ));
    assert_eq!(decoder.buffered_bytes(), 0);
    assert_eq!(decoder.feed(good.as_bytes()), Err(FrameError::Closed));
    assert!(matches!(
        encode_frame(&call("m", vec![0; MAX_FRAME_BYTES as usize])),
        Err(FrameError::Oversize(_))
    ));
}
#[test]
fn real_dispatch_returns_unknown_error_with_exact_id() {
    let mut plugin = open();
    let request = call("unregistered/future", vec![]);
    let request = decode_frame(encode_frame(&request).unwrap().as_bytes()).unwrap();
    let reply = plugin
        .receive(&request, &["known"], |_, _| {
            panic!("unknown invoked handler")
        })
        .unwrap()
        .unwrap();
    assert_eq!(
        reply.payload,
        Payload::Result {
            id: "c1".into(),
            outcome: Err(RpcError::unknown_method())
        }
    );
    assert_eq!(
        decode_frame(encode_frame(&reply).unwrap().as_bytes()).unwrap(),
        reply
    );
    let notification = Frame::new(
        FrameKind::Notification,
        Payload::Event {
            name: "future".into(),
            body: vec![],
        },
    )
    .unwrap();
    assert_eq!(
        plugin
            .receive(&notification, &[], |_, _| unreachable!())
            .unwrap(),
        None
    );
}
#[test]
fn output_limit_boundary_cumulative_overflow_and_dispatch() {
    let mut budget = CallOutputBudget::default();
    budget.charge(MAX_CALL_OUTPUT_BYTES - 1).unwrap();
    budget.charge(1).unwrap();
    assert!(budget.charge(1).is_err());
    assert!(budget.charge(0).is_err());
    assert_eq!(budget.used(), MAX_CALL_OUTPUT_BYTES);
    assert!(CallOutputBudget::default().charge(usize::MAX).is_err());
    for size in [0, MAX_CALL_OUTPUT_BYTES, MAX_CALL_OUTPUT_BYTES + 1] {
        let reply = open()
            .receive(&call("m", vec![]), &["m"], |_, _| Ok(vec![0; size]))
            .unwrap()
            .unwrap();
        let Payload::Result { outcome, .. } = reply.payload else {
            panic!()
        };
        assert_eq!(outcome.is_ok(), size <= MAX_CALL_OUTPUT_BYTES);
        if let Err(error) = outcome {
            assert_eq!(error.message, "call_output_limit");
        }
    }
    let reply = open()
        .receive(&call("m", vec![]), &["m"], |_, _| {
            Err(RpcError {
                code: 1,
                message: "x".repeat(1025),
            })
        })
        .unwrap()
        .unwrap();
    assert!(matches!(
        reply.payload,
        Payload::Result {
            outcome: Err(RpcError { code: -32603, .. }),
            ..
        }
    ));
}
#[test]
fn handshake_version_order_and_correlation() {
    let (_, request) = HostHandshake::begin("h").unwrap();
    let wire = encode_frame(&request).unwrap();
    for version in ["0.2.0", "2.0.0", "0.1", "", "+0.1.0"] {
        assert_eq!(
            decode_frame(wire.replace(PROTOCOL_VERSION, version).as_bytes()),
            Err(FrameError::VersionMismatch(version.into()))
        );
    }
    // v0 and v1 labels both decode: same framing, stabilized
    // (see `docs/design/compat-matrix-v0.md`).
    for version in [PROTOCOL_V0, PROTOCOL_V1] {
        decode_frame(wire.replace(PROTOCOL_VERSION, version).as_bytes())
            .expect("v0/v1 handshake decodes");
    }
    let mut plugin = PluginProtocol::default();
    assert!(plugin
        .receive(&call("m", vec![]), &[], |_, _| unreachable!())
        .is_err());
    assert_eq!(
        plugin.receive(&request, &[], |_, _| unreachable!()),
        Err(FrameError::Closed)
    );
    let mut plugin = open();
    assert!(plugin
        .receive(&request, &[], |_, _| unreachable!())
        .is_err());
    let (mut host, _) = HostHandshake::begin("expected").unwrap();
    let reply = Frame::new(
        FrameKind::HandshakeResponse,
        Payload::Handshake {
            id: "wrong".into(),
            protocol: PROTOCOL_VERSION.into(),
        },
    )
    .unwrap();
    assert!(host.accept(&reply).is_err());
    assert!(!host.ready());
    assert_eq!(host.accept(&reply), Err(FrameError::Closed));
}
#[test]
fn public_fields_cannot_bypass_encoder_validation() {
    let mut frame = call("m", vec![]);
    frame.kind = FrameKind::Notification;
    assert_eq!(encode_frame(&frame), Err(FrameError::KindMismatch));
    for id in ["", "bad\n", "bad\"", "bad\\"] {
        assert!(Frame::new(
            FrameKind::Response,
            Payload::Result {
                id: id.into(),
                outcome: Ok(vec![])
            }
        )
        .is_err());
    }
    assert!(Frame::new(
        FrameKind::Response,
        Payload::Result {
            id: "ok".into(),
            outcome: Err(RpcError {
                code: 1,
                message: "e".repeat(1024)
            })
        }
    )
    .is_ok());
}

/// The host offers v0 and accepts either label
/// (`docs/design/plugin-abi-stability-v0.md`).
///
/// The existing sweep proves `decode_frame` rejects unknown labels and
/// that v0/v1 both decode, but the *host's* acceptance path had no
/// coverage: `HostHandshake::accept` matches on `id` only, so nothing
/// pinned which labels reach `ready()`.
///
/// The refusal happens at frame construction, which is where the
/// label is validated — that is the load-bearing half: a label outside
/// {v0, v1} must never become a handshake response at all.
#[test]
fn the_host_handshake_accepts_both_labels_and_no_others() {
    // The host offers v0.
    let (_host, request) = HostHandshake::begin("h1").unwrap();
    match &request.payload {
        Payload::Handshake { protocol, .. } => assert_eq!(protocol, PROTOCOL_VERSION),
        other => panic!("expected a handshake request, got {other:?}"),
    }
    assert_eq!(PROTOCOL_VERSION, PROTOCOL_V0, "the host offers v0");

    // It accepts either label as a reply.
    for label in [PROTOCOL_V0, PROTOCOL_V1] {
        let (mut host, _) = HostHandshake::begin("h1").unwrap();
        let reply = Frame::new(
            FrameKind::HandshakeResponse,
            Payload::Handshake {
                id: "h1".into(),
                protocol: label.into(),
            },
        )
        .unwrap_or_else(|e| panic!("{label} must construct: {e:?}"));
        assert_eq!(host.accept(&reply), Ok(()), "{label} accepted");
        assert!(host.ready(), "{label} completes the handshake");
    }

    // Anything else is refused before it can be a response at all.
    for label in ["9.9.9", "", "garbage", "+0.1.0", "0.1"] {
        assert_eq!(
            Frame::new(
                FrameKind::HandshakeResponse,
                Payload::Handshake {
                    id: "h1".into(),
                    protocol: label.into(),
                },
            ),
            Err(FrameError::VersionMismatch(label.into())),
            "{label:?} must not become a handshake response"
        );
    }

    // A valid label with the wrong id is still refused: label is not
    // what identifies the reply.
    let (mut host, _) = HostHandshake::begin("h1").unwrap();
    let wrong_id = Frame::new(
        FrameKind::HandshakeResponse,
        Payload::Handshake {
            id: "other".into(),
            protocol: PROTOCOL_V0.into(),
        },
    )
    .unwrap();
    assert_eq!(
        host.accept(&wrong_id),
        Err(FrameError::InvalidValue("handshake_response"))
    );
    assert!(!host.ready(), "a wrong id never completes the handshake");
}

/// Additive host capabilities are allowed "only when old plugins
/// ignore them safely" (`docs/design/plugin-abi-stability-v0.md`).
///
/// Existing fixtures prove an unknown method answers `-32601` and an
/// unknown notification is ignored, but each ends there. The load-
/// bearing half of forward compatibility is what happens *after*:
/// the v0 peer must still serve an old method, or "additive" is not
/// additive. The handler is the witness — it must never run for a
/// method or notification the peer does not declare.
#[test]
fn an_unknown_method_or_notification_leaves_the_peer_usable() {
    let mut peer = PluginProtocol::default();
    let (_, request) = HostHandshake::begin("h1").unwrap();
    peer.receive(&request, &[], |_, _| unreachable!()).unwrap();

    // `known` is everything this v0 peer implements.
    let serves = |m: &str, _: &[u8]| Ok(m.as_bytes().to_vec());
    let old = |id: &str| {
        Frame::new(
            FrameKind::Request,
            Payload::Call {
                id: id.into(),
                method: "known".into(),
                params: b"{}".to_vec(),
            },
        )
        .unwrap()
    };

    // A method the peer does not know: correlated -32601, handler not
    // invoked, and the connection stays open.
    let future = Frame::new(
        FrameKind::Request,
        Payload::Call {
            id: "c1".into(),
            method: "eve/future".into(),
            params: b"{}".to_vec(),
        },
    )
    .unwrap();
    let reply = peer
        .receive(&future, &["known"], |_, _| {
            panic!("unknown method ran the handler")
        })
        .unwrap()
        .expect("unknown method still gets a correlated reply");
    assert_eq!(
        reply.payload,
        Payload::Result {
            id: "c1".into(),
            outcome: Err(RpcError::unknown_method())
        }
    );

    // An old method still works: the refusal did not close the peer.
    assert_eq!(
        peer.receive(&old("c2"), &["known"], serves)
            .unwrap()
            .expect("old method still answered")
            .payload,
        Payload::Result {
            id: "c2".into(),
            outcome: Ok(b"known".to_vec())
        }
    );

    // A notification the peer does not know: ignored, no reply at all,
    // handler not invoked.
    let future_note = Frame::new(
        FrameKind::Notification,
        Payload::Event {
            name: "eve/future".into(),
            body: vec![],
        },
    )
    .unwrap();
    assert_eq!(
        peer.receive(&future_note, &["known"], |_, _| {
            panic!("unknown notification ran the handler")
        }),
        Ok(None),
        "an unknown notification gets no reply at all"
    );

    // Still usable afterwards.
    assert_eq!(
        peer.receive(&old("c3"), &["known"], serves)
            .unwrap()
            .expect("old method still answered")
            .payload,
        Payload::Result {
            id: "c3".into(),
            outcome: Ok(b"known".to_vec())
        }
    );
}
