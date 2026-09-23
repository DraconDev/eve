//! Hermetic protocol-loop tests for `eve-plugin-sdk`.
//!
//! Every case drives [`run_on`] over in-memory pipes: no stdin,
//! no stdout, no subprocess, no network.

use eve_plugin_sdk::{
    decode64, encode64, run_on, Action, Call, Handler, Plugin, CANCELLED_CODE, UNKNOWN_METHOD_CODE,
};
use std::io::Write;

struct Echo {
    notified: Vec<String>,
}

impl Echo {
    fn new() -> Self {
        Echo {
            notified: Vec::new(),
        }
    }
}

impl<W: Write> Handler<W> for Echo {
    fn on_call(&mut self, _plug: &mut Plugin<W>, call: &Call) -> Action {
        match call.method.as_str() {
            "tool/echo" => match call.data() {
                Some(raw) => Action::Reply(raw),
                None => Action::Abort(64),
            },
            _ => Action::Error(UNKNOWN_METHOD_CODE, "unknown_method".to_string()),
        }
    }

    fn on_notify(&mut self, _plug: &mut Plugin<W>, method: &str) {
        self.notified.push(method.to_string());
    }
}

fn drive(input: &str) -> (i32, String, Echo) {
    let mut handler = Echo::new();
    let mut out = Vec::new();
    let code = run_on(input.as_bytes(), &mut out, &mut handler);
    (
        code,
        String::from_utf8(out).expect("frames are UTF-8"),
        handler,
    )
}

const HANDSHAKE: &str =
    "{\"id\":\"h1\",\"jsonrpc\":\"2.0\",\"method\":\"eve/handshake\",\"params\":{\"protocol\":\"0.1.0\"}}\n";
const HANDSHAKE_REPLY: &str =
    "{\"id\":\"h1\",\"jsonrpc\":\"2.0\",\"result\":{\"protocol\":\"0.1.0\"}}\n";

#[test]
fn handshake_then_echo_round_trip() {
    let call = "{\"id\":\"c1\",\"jsonrpc\":\"2.0\",\"method\":\"tool/echo\",\"params\":{\"data\":\"aGk=\"}}\n";
    let (code, out, _) = drive(&format!("{HANDSHAKE}{call}"));
    assert_eq!(code, 0);
    assert_eq!(
        out,
        format!("{HANDSHAKE_REPLY}{{\"id\":\"c1\",\"jsonrpc\":\"2.0\",\"result\":{{\"data\":\"aGk=\"}}}}\n")
    );
}

#[test]
fn unknown_method_answers_correlated_error() {
    let call =
        "{\"id\":\"c9\",\"jsonrpc\":\"2.0\",\"method\":\"tool/nope\",\"params\":{\"data\":\"\"}}\n";
    let (code, out, _) = drive(&format!("{HANDSHAKE}{call}"));
    assert_eq!(code, 0);
    assert_eq!(
        out,
        format!(
            "{HANDSHAKE_REPLY}{{\"error\":{{\"code\":-32601,\"message\":\"unknown_method\"}},\"id\":\"c9\",\"jsonrpc\":\"2.0\"}}\n"
        )
    );
}

#[test]
fn notify_without_id_calls_on_notify_and_replies_nothing() {
    let note = "{\"jsonrpc\":\"2.0\",\"method\":\"eve/cancel\",\"params\":{\"data\":\"\"}}\n";
    let (code, out, handler) = drive(&format!("{HANDSHAKE}{note}"));
    assert_eq!(code, 0);
    assert_eq!(out, HANDSHAKE_REPLY);
    assert_eq!(handler.notified, vec!["eve/cancel".to_string()]);
}

#[test]
fn strict_parser_rejects_duplicate_nested_and_trailing_shapes() {
    let cases = [
        "{\"jsonrpc\":\"2.0\",\"jsonrpc\":\"2.0\",\"method\":\"eve/cancel\",\"params\":{\"data\":\"\"}}\n",
        "{\"jsonrpc\":\"2.0\",\"method\":\"eve/cancel\",\"params\":{\"data\":\"\"},\"x\":{\"method\":\"a\",\"method\":\"b\"}}\n",
        "{\"jsonrpc\":\"2.0\",\"method\":\"eve/cancel\",\"params\":{\"data\":\"\"}} {\"x\":1}\n",
        "{\"jsonrpc\":\"2.0\",\"method\":\"eve/cancel\",\"params\":{\"data\":\"\"},\"result\":{}}\n",
    ];
    for input in cases {
        let (code, out, _) = drive(&format!("{HANDSHAKE}{input}"));
        assert_eq!(code, 64, "malformed shape must fail: {input}");
        assert_eq!(out, HANDSHAKE_REPLY);
    }
}

#[test]
fn malformed_line_aborts_64_with_no_output() {
    let (code, out, _) = drive(&format!("{HANDSHAKE}not json\n"));
    assert_eq!(code, 64);
    assert_eq!(out, HANDSHAKE_REPLY);
}

#[test]
fn second_handshake_aborts() {
    let (code, _, _) = drive(&format!("{HANDSHAKE}{HANDSHAKE}"));
    assert_eq!(code, 64);
}

#[test]
fn call_before_handshake_aborts() {
    let call =
        "{\"id\":\"c1\",\"jsonrpc\":\"2.0\",\"method\":\"tool/echo\",\"params\":{\"data\":\"\"}}\n";
    let (code, out, _) = drive(call);
    assert_eq!(code, 64);
    assert!(out.is_empty());
}

#[test]
fn wrong_protocol_version_aborts() {
    let bad =
        "{\"id\":\"h1\",\"jsonrpc\":\"2.0\",\"method\":\"eve/handshake\",\"params\":{\"protocol\":\"9.9.9\"}}\n";
    let (code, out, _) = drive(bad);
    assert_eq!(code, 64);
    assert!(out.is_empty());
}

#[test]
fn empty_input_exits_zero_silently() {
    let (code, out, _) = drive("");
    assert_eq!(code, 0);
    assert!(out.is_empty());
}

#[test]
fn unterminated_final_line_aborts() {
    let (code, _, _) = drive("{\"id\":\"h1\"");
    assert_eq!(code, 64);
}

#[test]
fn oversize_line_aborts() {
    let big = format!("{}\n", "x".repeat(eve_plugin_sdk::MAX_LINE + 1));
    let (code, _, _) = drive(&big);
    assert_eq!(code, 64);
}

#[test]
fn base64_round_trip_and_strict_rejection() {
    assert_eq!(encode64(b""), "");
    assert_eq!(encode64(b"hi"), "aGk=");
    assert_eq!(decode64(b"aGk="), Some(b"hi".to_vec()));
    assert_eq!(decode64(b""), Some(Vec::new()));
    // Bad padding bits are non-canonical and must fail.
    assert_eq!(decode64(b"ab=="), None);
    assert_eq!(decode64(b"===="), None);
    assert_eq!(decode64(b"abc"), None);
    // Error-code constants match the protocol profile.
    assert_eq!(UNKNOWN_METHOD_CODE, -32601);
    assert_eq!(CANCELLED_CODE, -32000);
}
