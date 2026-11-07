//! `eve-bash` subprocess entry: production handshake plus
//! `bash/run` dispatch on stdio. Fatal protocol errors exit; call
//! errors are correlated `RpcError` replies and the child stays
//! alive.
//!
//! One call runs at a time on a worker thread so the main loop
//! stays on stdin: an `eve/cancel` notification group-kills the
//! in-flight call and settles it (plus any queued call) as
//! cancelled. Further calls while busy queue FIFO; nothing is ever
//! refused for being busy.
use eve_bash::{CancelState, CANCEL_EVENT, METHODS};
use eve_plugin_api::{
    decode_frame, encode_frame, Frame, FrameKind, Payload, PluginProtocol, RpcError,
};
use std::collections::VecDeque;
use std::io::{BufRead as _, Read as _, Write as _};
use std::sync::{mpsc, Arc};

const MAX_LINE: u64 = 1_048_576;

enum Msg {
    Line(Vec<u8>),
    Eof,
    Done {
        id: String,
        result: Result<Vec<u8>, RpcError>,
    },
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
    let line = encode_frame(frame).expect("eve-bash builds valid frames");
    out.write_all(line.as_bytes())
        .expect("eve-bash writes frame");
    out.flush().expect("eve-bash flushes frame");
}

/// Correlated reply for one settled call. Mirrors the transport
/// fallback: unencodable handler output still settles the call,
/// here as `-32603 invalid_handler_output`.
fn reply(out: &mut std::io::StdoutLock<'_>, id: String, outcome: Result<Vec<u8>, RpcError>) {
    let fallback_id = id.clone();
    let frame = Frame::new(FrameKind::Response, Payload::Result { id, outcome });
    let frame = frame.unwrap_or_else(|_| {
        // The fallback keeps the REQUEST id: a literal "bad-output"
        // id is a frame the supervisor cannot correlate, so under a
        // future un-tokenized error message the fallback would settle
        // nothing and the call would time out instead of answering.
        Frame::new(
            FrameKind::Response,
            Payload::Result {
                id: fallback_id,
                outcome: Err(RpcError {
                    code: -32603,
                    message: "invalid_handler_output".into(),
                }),
            },
        )
        .expect("fallback reply encodes")
    });
    write_frame(out, &frame);
}

struct InFlight {
    state: Arc<CancelState>,
}

fn start_worker(tx: mpsc::Sender<Msg>, id: String, method: String, params: Vec<u8>) -> InFlight {
    let state = Arc::new(CancelState::new());
    let worker_state = Arc::clone(&state);
    std::thread::spawn(move || {
        let result = eve_bash::dispatch_with(&method, &params, &worker_state);
        let _ = tx.send(Msg::Done { id, result });
    });
    InFlight { state }
}

fn main() {
    let output = std::io::stdout();
    let mut out = output.lock();
    // Handshake stays synchronous: no calls exist before it. The
    // stdin guard drops before the reader thread locks stdin.
    {
        let input = std::io::stdin();
        let mut input = input.lock();
        let mut protocol = PluginProtocol::default();
        let line = read_line(&mut input, "eve-bash reads handshake").expect("handshake line");
        let frame = decode_frame(&line).unwrap_or_else(|_| std::process::exit(64));
        let reply_frame = protocol
            .receive(&frame, &[], |_, _| Ok(Vec::new()))
            .unwrap_or_else(|_| std::process::exit(64))
            .expect("handshake replies");
        write_frame(&mut out, &reply_frame);
    }
    // From here the reader thread owns stdin; the main thread owns
    // dispatch state and stdout. One channel carries both so a slow
    // call can never stall cancel delivery.
    let (tx, rx) = mpsc::channel::<Msg>();
    let reader_tx = tx.clone();
    std::thread::spawn(move || {
        let input = std::io::stdin();
        let mut input = input.lock();
        loop {
            match read_line(&mut input, "eve-bash reads call") {
                Some(line) => {
                    if reader_tx.send(Msg::Line(line)).is_err() {
                        std::process::exit(0);
                    }
                }
                None => {
                    let _ = reader_tx.send(Msg::Eof);
                    return;
                }
            }
        }
    });
    let mut busy: Option<InFlight> = None;
    let mut pending: VecDeque<(String, String, Vec<u8>)> = VecDeque::new();
    let mut eof = false;
    loop {
        let Ok(msg) = rx.recv() else {
            std::process::exit(0);
        };
        match msg {
            Msg::Line(line) => {
                let frame = decode_frame(&line).unwrap_or_else(|_| std::process::exit(64));
                match frame.payload {
                    Payload::Call { id, method, params } => {
                        if !METHODS.contains(&method.as_str()) {
                            reply(&mut out, id, Err(RpcError::unknown_method()));
                        } else if busy.is_some() {
                            pending.push_back((id, method, params));
                        } else {
                            busy = Some(start_worker(tx.clone(), id, method, params));
                        }
                    }
                    Payload::Event { name, .. } if name == CANCEL_EVENT => {
                        if let Some(running) = busy.take() {
                            running.state.cancel();
                            busy = Some(running);
                        }
                        while let Some((id, _, _)) = pending.pop_front() {
                            reply(
                                &mut out,
                                id,
                                Err(RpcError {
                                    code: -32022,
                                    message: "cancelled: supervisor requested cancel".into(),
                                }),
                            );
                        }
                    }
                    Payload::Event { .. } => {}
                    _ => std::process::exit(64),
                }
            }
            Msg::Done { id, result } => {
                reply(&mut out, id, result);
                busy = None;
                // After EOF the host is gone: queued calls are
                // answered as cancelled and the process exits,
                // rather than spawning commands whose replies
                // have no reader.
                if eof {
                    while let Some((id, _, _)) = pending.pop_front() {
                        reply(
                            &mut out,
                            id,
                            Err(RpcError {
                                code: -32022,
                                message: "cancelled: supervisor requested cancel".into(),
                            }),
                        );
                    }
                    std::process::exit(0);
                }
                if let Some((id, method, params)) = pending.pop_front() {
                    busy = Some(start_worker(tx.clone(), id, method, params));
                }
            }
            Msg::Eof => {
                eof = true;
                if busy.is_none() {
                    std::process::exit(0);
                }
            }
        }
    }
}
