//! Eve plugin SDK for Rust (protocol v0 ABI).
//!
//! Standard library only, zero dependencies. Owns the v0 subprocess
//! wire (`docs/design/plugin-protocol-v0.md`): LF-delimited UTF-8
//! JSON, strict base64 data envelopes, single opening handshake,
//! fail-fast exit 64 on malformed input, exit 0 on EOF.
//!
//! The plugin implements [`Handler`] (`on_call` / `on_notify`);
//! [`run`] drives the loop over stdin/stdout, while
//! [`run_on`] drives the same loop over any reader/writer pair
//! (hermetic tests, embeddings). A call answers [`Action::Reply`]
//! with bytes, [`Action::Error`] for a correlated plugin error,
//! [`Action::Deferred`] to leave the call open (a later notify
//! settles the id through [`Plugin::reply_error`] / [`reply`]), or
//! [`Action::Abort`] to fail fast like a malformed frame would.
//!
//! JSON input is scanned minimally (host ids/methods are printable
//! ASCII without quote/backslash per the v0 profile; base64 params
//! carry no escapes), and output is built by interpolation over
//! values the plugin itself controls, so no JSON parser is needed.
//!
//! This file is the single source of truth for the Rust starter
//! template: `templates/plugin-rust/src/sdk.rs` must stay
//! byte-identical (enforced by `tests/sync.rs`).

use std::io::{Read, Write};

pub const PROTOCOL: &str = "0.1.0";
pub const MAX_LINE: usize = 1_048_576;
pub const UNKNOWN_METHOD_CODE: i64 = -32601;
pub const CANCELLED_CODE: i64 = -32000;

/// One incoming call. `frame` is the raw request line; [`Call::data`]
/// decodes its base64 `data` envelope.
#[derive(Debug, Clone)]
pub struct Call {
    pub id: String,
    pub method: String,
    pub frame: String,
}

impl Call {
    pub fn data(&self) -> Option<Vec<u8>> {
        let data = field(&self.frame, "data")?;
        decode64(data.as_bytes())
    }
}

/// What a call handler answers.
#[derive(Debug)]
pub enum Action {
    Reply(Vec<u8>),
    Error(i64, String),
    Deferred,
    Abort(i32),
}

/// Plugin-side dispatch. Unknown methods should answer
/// `Action::Error(UNKNOWN_METHOD_CODE, "unknown_method")`.
pub trait Handler<W: Write> {
    fn on_call(&mut self, plug: &mut Plugin<W>, call: &Call) -> Action;
    fn on_notify(&mut self, plug: &mut Plugin<W>, method: &str);
}

/// Frame emitter: canonical member order, one LF-terminated line.
#[derive(Debug)]
pub struct Plugin<W: Write> {
    out: W,
}

impl<W: Write> Plugin<W> {
    fn emit(&mut self, line: &str) {
        self.out
            .write_all(line.as_bytes())
            .expect("plugin writes frame");
        self.out.write_all(b"\n").expect("plugin writes LF");
        self.out.flush().expect("plugin flushes frame");
    }

    pub fn reply(&mut self, id: &str, raw: &[u8]) {
        self.emit(&format!(
            "{{\"id\":\"{id}\",\"jsonrpc\":\"2.0\",\"result\":{{\"data\":\"{}\"}}}}",
            encode64(raw)
        ));
    }

    pub fn reply_error(&mut self, id: &str, code: i64, message: &str) {
        self.emit(&format!(
            "{{\"error\":{{\"code\":{code},\"message\":\"{message}\"}},\"id\":\"{id}\",\"jsonrpc\":\"2.0\"}}"
        ));
    }
}

/// Runs the loop over stdin/stdout until EOF (returns 0) or a
/// fail-fast abort.
pub fn run(handler: &mut impl Handler<std::io::StdoutLock<'static>>) -> i32 {
    let stdin = std::io::stdin();
    let mut input = stdin.lock();
    let stdout = std::io::stdout();
    let output = stdout.lock();
    run_on(&mut input, output, handler)
}

/// Runs the loop over an explicit reader/writer pair until EOF
/// (returns 0) or a fail-fast abort. Same semantics as [`run`].
pub fn run_on<R: Read, W: Write>(input: R, output: W, handler: &mut impl Handler<W>) -> i32 {
    run_inner(input, output, handler)
}

fn run_inner<R: Read, W: Write>(mut input: R, output: W, handler: &mut impl Handler<W>) -> i32 {
    let mut plug = Plugin { out: output };
    let mut handshaked = false;
    let mut line = Vec::new();
    loop {
        line.clear();
        // Bounded line read: one byte past the cap detects oversize.
        let mut taken = 0usize;
        loop {
            let mut byte = [0u8; 1];
            match input.read(&mut byte) {
                Ok(0) => break,
                Ok(_) => {
                    line.push(byte[0]);
                    taken += 1;
                    if taken > MAX_LINE {
                        return 64;
                    }
                    if byte[0] == b'\n' {
                        break;
                    }
                }
                Err(_) => return 64,
            }
        }
        if line.is_empty() {
            return 0; // EOF.
        }
        if !line.ends_with(b"\n") {
            return 64; // EOF mid-line: unterminated frame.
        }
        line.pop();
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        if line.contains(&b'\n') || line.contains(&b'\r') {
            return 64;
        }
        if line.is_empty() {
            continue;
        }
        let text = match std::str::from_utf8(&line) {
            Ok(text) => text,
            Err(_) => return 64,
        };
        if !is_object(text) {
            return 64;
        }
        if field(text, "jsonrpc").as_deref() != Some("2.0") {
            return 64;
        }
        let method = field(text, "method");
        let id = field(text, "id");

        if method.as_deref() == Some("eve/handshake") {
            let Some(id) = id else { return 64 };
            if handshaked {
                return 64;
            }
            match field(text, "protocol").as_deref() {
                Some(PROTOCOL) => {}
                _ => return 64,
            }
            if has_key(text, "data") {
                return 64;
            }
            handshaked = true;
            plug.emit(&format!(
                "{{\"id\":\"{id}\",\"jsonrpc\":\"2.0\",\"result\":{{\"protocol\":\"{PROTOCOL}\"}}}}"
            ));
            continue;
        }
        if !handshaked {
            return 64;
        }
        let Some(method) = method else {
            continue; // Not a host request; ignore.
        };
        let Some(id) = id else {
            handler.on_notify(&mut plug, &method);
            continue;
        };
        let call = Call {
            id,
            method,
            frame: text.to_string(),
        };
        match handler.on_call(&mut plug, &call) {
            Action::Reply(raw) => plug.reply(&call.id, &raw),
            Action::Error(code, message) => plug.reply_error(&call.id, code, &message),
            Action::Deferred => {}
            Action::Abort(code) => return code,
        }
    }
}

/// True when the trimmed text is a `{...}` object (host frames only).
fn is_object(text: &str) -> bool {
    let body = text.trim();
    body.starts_with('{') && body.ends_with('}')
}

/// Minimal top-level string-field scan: finds `"key"` then `:` then a
/// JSON string, honouring backslash escapes in the value. Returns the
/// unescaped value. Host-sent ids/methods/protocols carry no escapes,
/// but this stays correct when they do.
fn field(src: &str, key: &str) -> Option<String> {
    let bytes = src.as_bytes();
    let needle = format!("\"{key}\"");
    let mut search = 0;
    while let Some(found) = find_sub(bytes, needle.as_bytes(), search) {
        let mut pos = found + needle.len();
        pos = skip_ws(bytes, pos);
        if bytes.get(pos) != Some(&b':') {
            search = pos;
            continue;
        }
        pos = skip_ws(bytes, pos + 1);
        if bytes.get(pos) != Some(&b'"') {
            return None; // Present but not a string (params/result/error/id-null).
        }
        return Some(read_quoted(bytes, pos));
    }
    None
}

/// True when a `"key"` member name appears anywhere (used to reject a
/// `data` member inside handshake params).
fn has_key(src: &str, key: &str) -> bool {
    find_sub(src.as_bytes(), format!("\"{key}\"").as_bytes(), 0).is_some()
}

fn find_sub(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if needle.is_empty() || from >= hay.len() {
        return None;
    }
    hay[from..]
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|pos| from + pos)
}

fn skip_ws(bytes: &[u8], mut pos: usize) -> usize {
    while pos < bytes.len() && matches!(bytes[pos], b' ' | b'\t' | b'\r' | b'\n') {
        pos += 1;
    }
    pos
}

/// Reads a `"`-opened JSON string at `pos` (the opening quote),
/// resolving `\"`, `\\`, `\/`, `\b`, `\f`, `\n`, `\r`, `\t`, `\uXXXX`.
/// Stops at the closing quote; malformed input yields what parsed.
fn read_quoted(bytes: &[u8], pos: usize) -> String {
    let mut out = Vec::new();
    let mut i = pos + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => break,
            b'\\' => {
                i += 1;
                match bytes.get(i) {
                    Some(b'"') => out.push(b'"'),
                    Some(b'\\') => out.push(b'\\'),
                    Some(b'/') => out.push(b'/'),
                    Some(b'b') => out.push(8),
                    Some(b'f') => out.push(12),
                    Some(b'n') => out.push(b'\n'),
                    Some(b'r') => out.push(b'\r'),
                    Some(b't') => out.push(b'\t'),
                    Some(b'u') => {
                        let mut code: u32 = 0;
                        let mut ok = true;
                        for k in 1..=4 {
                            match bytes.get(i + k) {
                                Some(c) if c.is_ascii_hexdigit() => {
                                    code = code * 16 + (*c as char).to_digit(16).unwrap_or(0);
                                }
                                _ => {
                                    ok = false;
                                    break;
                                }
                            }
                        }
                        if ok {
                            i += 4;
                            match char::from_u32(code) {
                                Some(c) => {
                                    let mut buf = [0u8; 4];
                                    out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
                                }
                                None => return String::from_utf8_lossy(&out).into_owned(),
                            }
                        } else {
                            return String::from_utf8_lossy(&out).into_owned();
                        }
                    }
                    _ => return String::from_utf8_lossy(&out).into_owned(),
                }
                i += 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn contains(hay: &[u8], needle: &[u8]) -> bool {
    find_sub(hay, needle, 0).is_some()
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn encode64(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let a = chunk[0] as u32;
        let b = *chunk.get(1).unwrap_or(&0) as u32;
        let c = *chunk.get(2).unwrap_or(&0) as u32;
        let triple = (a << 16) | (b << 8) | c;
        out.push(B64[((triple >> 18) & 63) as usize] as char);
        out.push(B64[((triple >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            B64[((triple >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            B64[(triple & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn decode_value(c: u8) -> Option<u8> {
    match c {
        b'A'..=b'Z' => Some(c - b'A'),
        b'a'..=b'z' => Some(c - b'a' + 26),
        b'0'..=b'9' => Some(c - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

/// Strict canonical base64 (standard alphabet, correct padding).
pub fn decode64(input: &[u8]) -> Option<Vec<u8>> {
    if input.is_empty() {
        return Some(Vec::new());
    }
    // NOTE: `usize::is_multiple_of` (1.87) is deliberately not used:
    // this file is shared byte-identical with the standalone starter
    // template, whose MSRV floor is 1.95.
    #[allow(clippy::manual_is_multiple_of)]
    if input.len() % 4 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(input.len() / 4 * 3);
    for chunk in input.chunks(4) {
        let pad = chunk.iter().rev().take_while(|c| **c == b'=').count();
        if pad > 2 {
            return None;
        }
        let mut sextets = [0u8; 4];
        for (i, c) in chunk.iter().enumerate() {
            if *c == b'=' {
                if i < 4 - pad {
                    return None;
                }
            } else {
                if i >= 4 - pad && pad > 0 {
                    return None;
                }
                sextets[i] = decode_value(*c)?;
            }
        }
        let triple = ((sextets[0] as u32) << 18)
            | ((sextets[1] as u32) << 12)
            | ((sextets[2] as u32) << 6)
            | (sextets[3] as u32);
        out.push((triple >> 16) as u8);
        if pad < 2 {
            out.push((triple >> 8) as u8);
        }
        if pad < 1 {
            out.push(triple as u8);
        }
    }
    // Round-trip: non-canonical inputs (bad padding bits) fail.
    if encode64(&out).as_bytes() != input {
        return None;
    }
    Some(out)
}
