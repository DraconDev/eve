//! `fixture-provider`: scripted provider plugin speaking the
//! provider wire contract over the standard stdio framing.
//! Argv-driven (parallel-safe — no process env is read):
//!
//! ```text
//! fixture-provider <script-file> [die-after=N] [big]
//! ```
//!
//! - `die-after=N`: `exit(1)` on poll N+1 without replying
//!   (transport-death fixture).
//! - `big`: every poll returns a 128 KiB text event: frame-legal
//!   but over the 64 KiB call-output budget, so the supervisor
//!   kills us with `CallOutputLimit`.
//!
//! Script exhaustion yields `idle` forever. `eve/cancel`
//! notifications and `provider/cancel` calls both arm the
//! cancelled flag; the next poll then finishes `cancelled`.
//! The cancel ack reports whether the notify arrived first
//! (it shares the stdin pipe with calls, so FIFO order makes
//! this deterministic).

use eve_plugin_api::{
    decode_frame, encode_frame, Frame, FrameKind, Payload, PluginProtocol, RpcError,
};
use eve_provider_host::wire;
use std::io::{BufRead as _, Read as _, Write as _};

const MAX_LINE: u64 = 1_048_576;
const BIG_EVENT_BYTES: usize = 128 * 1024;

struct Fixture {
    script: Vec<String>,
    pos: usize,
    polls: u64,
    die_after: Option<u64>,
    big_event: bool,
    saw_notify: bool,
    cancelled: bool,
}

impl Fixture {
    fn poll(&mut self, params: &[u8]) -> Result<Vec<u8>, RpcError> {
        wire::parse_poll_params(params).map_err(|message| RpcError {
            code: -32602,
            message,
        })?;
        self.polls += 1;
        if let Some(limit) = self.die_after {
            if self.polls > limit {
                std::process::exit(1);
            }
        }
        if self.big_event {
            return Ok(wire::text_event(&"e".repeat(BIG_EVENT_BYTES)));
        }
        if self.cancelled {
            return Ok(wire::finish_event("cancelled"));
        }
        let Some(line) = self.script.get(self.pos) else {
            return Ok(wire::idle_event());
        };
        self.pos += 1;
        let event = wire::parse_script(line.as_bytes()).map_err(|message| RpcError {
            code: -32602,
            message: format!("bad script: {message}"),
        })?;
        Ok(match event {
            wire::ScriptEvent::Text(data) => wire::text_event(&data),
            wire::ScriptEvent::ToolCall { id, name, args } => {
                wire::tool_call_event(&id, &name, &args)
            }
            wire::ScriptEvent::Finish(reason) => wire::finish_event(&reason),
            wire::ScriptEvent::Usage {
                prompt,
                completion,
                total,
            } => wire::usage_event(prompt, completion, total),
            wire::ScriptEvent::Idle => wire::idle_event(),
            wire::ScriptEvent::RunEnd => wire::run_end_event(),
        })
    }

    fn cancel(&mut self) -> Vec<u8> {
        self.cancelled = true;
        wire::cancel_ack(self.saw_notify)
    }
}

fn read_line(input: &mut std::io::StdinLock<'_>, what: &str) -> Option<Vec<u8>> {
    let mut line = Vec::new();
    let read = input
        .take(MAX_LINE)
        .read_until(b'\n', &mut line)
        .expect(what);
    if read == 0 {
        return None;
    }
    if line.last() != Some(&b'\n') {
        std::process::exit(64);
    }
    Some(line)
}

fn write_frame(out: &mut std::io::StdoutLock<'_>, frame: &Frame) {
    let line = encode_frame(frame).expect("fixture builds valid frames");
    out.write_all(line.as_bytes())
        .expect("fixture writes frame");
    out.flush().expect("fixture flushes frame");
}

fn reply(out: &mut std::io::StdoutLock<'_>, id: String, outcome: Result<Vec<u8>, RpcError>) {
    // Unencodable handler output still settles the call: a small
    // `-32603 invalid_handler_output` replaces the oversize bytes
    // under the SAME correlation id (mirrors the transport
    // fallback), so the outstanding call settles and the child
    // stays alive.
    let line = encode_frame(
        &Frame::new(
            FrameKind::Response,
            Payload::Result {
                id: id.clone(),
                outcome,
            },
        )
        .expect("reply frame validates"),
    )
    .unwrap_or_else(|_| {
        encode_frame(
            &Frame::new(
                FrameKind::Response,
                Payload::Result {
                    id,
                    outcome: Err(RpcError {
                        code: -32603,
                        message: "invalid_handler_output".into(),
                    }),
                },
            )
            .expect("fallback reply encodes"),
        )
        .expect("fallback reply encodes")
    });
    out.write_all(line.as_bytes())
        .expect("fixture writes frame");
    out.flush().expect("fixture flushes frame");
}

fn main() {
    let mut args = std::env::args().skip(1);
    let script_path = args
        .next()
        .expect("usage: fixture-provider <script> [die-after=N] [big]");
    let mut die_after = None;
    let mut big_event = false;
    for flag in args {
        if let Some(n) = flag.strip_prefix("die-after=") {
            die_after = Some(n.parse::<u64>().expect("die-after=N is an integer"));
        } else if flag == "big" {
            big_event = true;
        } else {
            panic!("unknown fixture flag: {flag}");
        }
    }
    let script_text = std::fs::read_to_string(&script_path).expect("fixture reads its script file");
    let script: Vec<String> = script_text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect();
    let mut fixture = Fixture {
        script,
        pos: 0,
        polls: 0,
        die_after,
        big_event,
        saw_notify: false,
        cancelled: false,
    };
    // Synchronous handshake (no calls exist before it).
    let output = std::io::stdout();
    let mut out = output.lock();
    {
        let input = std::io::stdin();
        let mut input = input.lock();
        let line = read_line(&mut input, "fixture reads handshake").expect("handshake line");
        let frame = decode_frame(&line).unwrap_or_else(|_| std::process::exit(64));
        let reply_frame = PluginProtocol::default()
            .receive(&frame, &[], |_, _| Ok(Vec::new()))
            .unwrap_or_else(|_| std::process::exit(64))
            .expect("handshake replies");
        write_frame(&mut out, &reply_frame);
    }
    // Sequential dispatch: handlers answer instantly, so the loop
    // never stalls cancel delivery (no worker thread needed).
    let input = std::io::stdin();
    let mut input = input.lock();
    loop {
        let Some(line) = read_line(&mut input, "fixture reads call") else {
            std::process::exit(0);
        };
        let frame = decode_frame(&line).unwrap_or_else(|_| std::process::exit(64));
        match frame.payload {
            Payload::Call { id, method, params } => match method.as_str() {
                "provider/poll" => reply(&mut out, id, fixture.poll(&params)),
                "provider/cancel" => reply(&mut out, id, Ok(fixture.cancel())),
                _ => reply(&mut out, id, Err(RpcError::unknown_method())),
            },
            Payload::Event { name, .. } if name == "eve/cancel" => {
                fixture.saw_notify = true;
                fixture.cancelled = true;
            }
            Payload::Event { .. } => {}
            _ => std::process::exit(64),
        }
    }
}
