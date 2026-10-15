//! First-party shell plugin (EVE-24): bounded `bash/run` over
//! `/bin/sh -c` with group-scoped timeout and output saturation.
//!
//! The command runs with the plugin's uid, env, and filesystem
//! access: approval-before-dispatch is the safety boundary,
//! containment is explicitly out of scope. See
//! `docs/design/shell-plugin-v0.md`.

use eve_plugin_api::approval::{ParamField, ParamKind, ParamSchema, ToolDescriptor};
use eve_plugin_api::registry::{Contribution, ContributionKind, PluginManifest};
use eve_plugin_api::RpcError;
use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[cfg(unix)]
use rustix::process::{kill_process_group, Pid, Signal};
#[cfg(unix)]
use std::os::unix::process::CommandExt;

/// Shell binary: absolute path only, never resolved via `PATH`.
pub const SHELL: &str = "/bin/sh";
/// Cooperative-cancel event name: an `eve/cancel` notification
/// kills the in-flight call's process group and settles it (plus
/// any queued call) as cancelled. Same vocabulary as the core
/// `eve/cancel` journal event.
pub const CANCEL_EVENT: &str = "eve/cancel";
/// Method served by this plugin.
pub const METHODS: [&str; 1] = ["bash/run"];
/// Max command bytes accepted.
pub const MAX_COMMAND_BYTES: usize = 32 * 1024;
/// Max output bytes returned (under the 64 KiB call budget).
pub const MAX_OUTPUT_BYTES: usize = 49_152;
/// Default run deadline.
pub const DEFAULT_TIMEOUT_MS: u64 = 30_000;
/// Max run deadline.
pub const MAX_TIMEOUT_MS: u64 = 300_000;
/// Output bytes scanned for nonzero-exit errors.
pub const EXIT_HEAD_BYTES: usize = 1024;

/// First non-blank output lines, sanitized to the frame layer's
/// token alphabet (printable ASCII, no `"`/`\`, at most 896
/// chars) so the correlated error reply always encodes.
fn head_line(out: &[u8]) -> String {
    let text = String::from_utf8_lossy(&out[..out.len().min(EXIT_HEAD_BYTES)]);
    let mut head = String::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if !head.is_empty() {
            head.push_str(" | ");
        }
        head.push_str(line);
        if head.len() >= 896 {
            break;
        }
    }
    if head.is_empty() {
        head.push_str("<empty>");
    }
    token_clean(&head, 896)
}

fn err(code: i32, message: impl Into<String>) -> RpcError {
    RpcError {
        code,
        message: message.into(),
    }
}

fn malformed(what: impl Into<String>) -> RpcError {
    err(-32602, format!("invalid-params: {}", what.into()))
}

fn outside_root() -> RpcError {
    err(
        -32011,
        "outside-root: workdir must be an absolute existing directory",
    )
}

fn io(error: std::io::Error) -> RpcError {
    err(
        -32015,
        format!("io: {}", token_clean(&error.to_string(), 200)),
    )
}

/// Maps arbitrary text into the frame layer's token alphabet
/// (printable ASCII, no `"`/`\`) so error replies always encode.
fn token_clean(text: &str, max_chars: usize) -> String {
    text.chars()
        .map(|c| match c {
            '"' => '\'',
            '\\' => '/',
            c if c.is_ascii_graphic() || c == ' ' => c,
            _ => ' ',
        })
        .take(max_chars)
        .collect()
}

/// Strict params: a JSON object with string or integer values only,
/// mirroring the `eve-fs` strict subset (including `\b`/`\f`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Param {
    Str(String),
    Int(i64),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Params {
    fields: BTreeMap<String, Param>,
}

impl Params {
    fn get_str(&self, name: &str) -> Result<&str, RpcError> {
        match self.fields.get(name) {
            Some(Param::Str(value)) => Ok(value),
            Some(_) => Err(malformed(format!("{name} must be a string"))),
            None => Err(malformed(format!("missing {name}"))),
        }
    }

    fn opt_str(&self, name: &str) -> Result<Option<&str>, RpcError> {
        match self.fields.get(name) {
            None => Ok(None),
            Some(Param::Str(value)) => Ok(Some(value)),
            Some(_) => Err(malformed(format!("{name} must be a string"))),
        }
    }

    fn opt_int(&self, name: &str) -> Result<Option<i64>, RpcError> {
        match self.fields.get(name) {
            None => Ok(None),
            Some(Param::Int(value)) => Ok(Some(*value)),
            Some(_) => Err(malformed(format!("{name} must be an integer"))),
        }
    }
}

struct Parser<'a> {
    text: &'a [u8],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<u8> {
        self.text.get(self.pos).copied()
    }

    fn ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\r' | b'\n')) {
            self.pos += 1;
        }
    }

    fn expect(&mut self, byte: u8) -> Result<(), RpcError> {
        self.ws();
        if self.peek() == Some(byte) {
            self.pos += 1;
            Ok(())
        } else {
            Err(malformed("malformed params object"))
        }
    }

    fn hex4(&mut self) -> Result<u32, RpcError> {
        let mut value: u32 = 0;
        for _ in 0..4 {
            let digit = self.peek().ok_or_else(|| malformed("bad unicode escape"))?;
            self.pos += 1;
            value = value * 16
                + match digit {
                    b'0'..=b'9' => (digit - b'0') as u32,
                    b'a'..=b'f' => (digit - b'a' + 10) as u32,
                    b'A'..=b'F' => (digit - b'A' + 10) as u32,
                    _ => return Err(malformed("bad unicode escape")),
                };
        }
        Ok(value)
    }

    fn push_utf16(&self, out: &mut String, unit: u32) -> Result<(), RpcError> {
        if (0xD800..0xE000).contains(&unit) {
            return Err(malformed("bad unicode escape"));
        }
        char::from_u32(unit)
            .map(|c| out.push(c))
            .ok_or_else(|| malformed("bad unicode escape"))
    }

    fn string(&mut self) -> Result<String, RpcError> {
        self.expect(b'"')?;
        let mut out = String::new();
        loop {
            let byte = self
                .peek()
                .ok_or_else(|| malformed("unterminated string"))?;
            self.pos += 1;
            match byte {
                b'"' => return Ok(out),
                b'\\' => {
                    let escape = self.peek().ok_or_else(|| malformed("bad escape"))?;
                    self.pos += 1;
                    match escape {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000C}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let high = self.hex4()?;
                            if (0xD800..0xDC00).contains(&high) {
                                if self.peek() == Some(b'\\')
                                    && self.text.get(self.pos + 1) == Some(&b'u')
                                {
                                    self.pos += 2;
                                    let low = self.hex4()?;
                                    if (0xDC00..0xE000).contains(&low) {
                                        let scalar =
                                            0x10000 + ((high - 0xD800) << 10) + (low - 0xDC00);
                                        self.push_utf16(&mut out, scalar)?;
                                    } else {
                                        return Err(malformed("bad surrogate pair"));
                                    }
                                } else {
                                    return Err(malformed("lone surrogate"));
                                }
                            } else {
                                self.push_utf16(&mut out, high)?;
                            }
                        }
                        _ => return Err(malformed("bad escape")),
                    }
                }
                0x00..=0x1F => return Err(malformed("raw control in string")),
                _ => {
                    let rest = &self.text[self.pos - 1..];
                    let text =
                        std::str::from_utf8(rest).map_err(|_| malformed("params are not UTF-8"))?;
                    let c = text.chars().next().ok_or_else(|| malformed("params end"))?;
                    out.push(c);
                    self.pos += c.len_utf8() - 1;
                }
            }
        }
    }

    fn integer(&mut self) -> Result<i64, RpcError> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        let digits = self.pos;
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.pos += 1;
        }
        if self.pos == digits {
            return Err(malformed("bad integer"));
        }
        std::str::from_utf8(&self.text[start..self.pos])
            .ok()
            .and_then(|text| text.parse::<i64>().ok())
            .ok_or_else(|| malformed("integer out of range"))
    }

    fn value(&mut self) -> Result<Param, RpcError> {
        self.ws();
        match self.peek() {
            Some(b'"') => Ok(Param::Str(self.string()?)),
            Some(b'-' | b'0'..=b'9') => Ok(Param::Int(self.integer()?)),
            _ => Err(malformed("values must be strings or integers")),
        }
    }
}

/// Parses strict call params into a field map.
pub fn parse_params(raw: &[u8]) -> Result<Params, RpcError> {
    if std::str::from_utf8(raw).is_err() {
        return Err(malformed("params are not UTF-8"));
    }
    let mut parser = Parser { text: raw, pos: 0 };
    parser.expect(b'{')?;
    let mut params = Params::default();
    parser.ws();
    if parser.peek() == Some(b'}') {
        parser.pos += 1;
        parser.ws();
        if parser.pos != parser.text.len() {
            return Err(malformed("trailing bytes after params"));
        }
        return Ok(params);
    }
    loop {
        parser.ws();
        if parser.peek() != Some(b'"') {
            return Err(malformed("keys must be strings"));
        }
        let key = parser.string()?;
        parser.expect(b':')?;
        let value = parser.value()?;
        if params.fields.insert(key, value).is_some() {
            return Err(malformed("duplicate key"));
        }
        parser.ws();
        match parser.peek() {
            Some(b',') => {
                parser.pos += 1;
            }
            Some(b'}') => {
                parser.pos += 1;
                break;
            }
            _ => return Err(malformed("malformed params object")),
        }
    }
    parser.ws();
    if parser.pos != parser.text.len() {
        return Err(malformed("trailing bytes after params"));
    }
    Ok(params)
}

/// Shared cancel state for one in-flight call. `cancel()` sets the
/// flag first, then kills the stored pgid; `set_pid()` stores then
/// re-checks, so a cancel landing between spawn and store still
/// kills. Cancel wins every tie (saturation, timeout, exit).
#[derive(Debug, Default)]
pub struct CancelState {
    pid: Mutex<Option<u32>>,
    cancelled: std::sync::atomic::AtomicBool,
    /// Set by the spawned `child.wait()` thread once the OS has
    /// reaped the child. After that, the stored pid is free to be
    /// recycled to a different process, so any group signal must not
    /// fire — a recycled pid's group id is not ours. This matches
    /// `eve-supervise/src/lib.rs:411-419` and
    /// `eve-git/src/lib.rs:418`, which gate `kill_process_group` on
    /// the same liveness check. `Arc` so the spawned wait thread can
    /// set it without a fresh `Mutex`.
    reaped: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl CancelState {
    /// Fresh uncancelled state for one call.
    pub fn new() -> Self {
        Self::default()
    }

    /// A flag the cancel path can read without a fresh mutex.
    fn reaped(&self) -> std::sync::Arc<std::sync::atomic::AtomicBool> {
        self.reaped.clone()
    }

    /// Whether the spawned `child.wait()` thread has reaped the child.
    /// Public for the recycled-pid regression test in `tests/sh.rs`,
    /// and useful to callers that want to know if a group signal could
    /// hit a recycled pid.
    pub fn is_reaped(&self) -> bool {
        self.reaped.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Marks the child as reaped. The spawned `child.wait()` thread
    /// uses this through the `Arc` handle from [`Self::reaped`];
    /// other callers should not need it.
    pub fn mark_reaped(&self) {
        self.reaped.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// Supervisor-requested cancel: flag first, then group-kill
    /// whatever pid is stored (if any). The signal runs only if the
    /// child has not yet been reaped; a recycled pid is never
    /// signalled.
    pub fn cancel(&self) {
        self.cancelled
            .store(true, std::sync::atomic::Ordering::SeqCst);
        if self.reaped.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        if let Ok(guard) = self.pid.lock() {
            if let Some(pid) = *guard {
                kill_group(pid);
            }
        }
    }

    /// Records the spawned pgid; kills immediately when a cancel
    /// already landed, if the child has not yet been reaped.
    pub fn set_pid(&self, pid: u32) {
        let kill = {
            let mut guard = self.pid.lock().expect("pid lock");
            *guard = Some(pid);
            self.cancelled.load(std::sync::atomic::Ordering::SeqCst)
        };
        if kill && !self.reaped.load(std::sync::atomic::Ordering::SeqCst) {
            kill_group(pid);
        }
    }

    /// Whether a cancel landed.
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(std::sync::atomic::Ordering::SeqCst)
    }
}

fn cancelled() -> RpcError {
    err(-32022, "cancelled: supervisor requested cancel")
}

#[derive(Debug)]
struct Shared {
    out: Vec<u8>,
    stderr_open: bool,
    saturated: bool,
}

/// Sends `SIGKILL` to the whole process group. ESRCH (already gone)
/// is fine; the return is informational only.
#[cfg(unix)]
fn kill_group(pid: u32) {
    if let Some(pid) = Pid::from_raw(pid as i32) {
        let _ = kill_process_group(pid, Signal::KILL);
    }
}

#[cfg(not(unix))]
fn kill_group(_pid: u32) {}

fn pump(mut pipe: impl Read + Send + 'static, shared: Arc<Mutex<Shared>>, pid: u32, stderr: bool) {
    let mut chunk = [0u8; 8192];
    loop {
        let read = pipe.read(&mut chunk);
        let Ok(read) = read else { break };
        if read == 0 {
            break;
        }
        let mut guard = shared.lock().expect("pump lock");
        if guard.saturated {
            continue;
        }
        if stderr && !guard.stderr_open {
            guard.stderr_open = true;
            guard.out.extend_from_slice(b"\n[stderr follows]\n");
        }
        let room = MAX_OUTPUT_BYTES.saturating_sub(guard.out.len());
        guard.out.extend_from_slice(&chunk[..read.min(room)]);
        if read > room || guard.out.len() >= MAX_OUTPUT_BYTES {
            guard.saturated = true;
            drop(guard);
            kill_group(pid);
        }
    }
}

/// One command's outcome, including whether the output cap killed it.
///
/// The plugin wire contract deliberately reports a saturated call as a
/// success with a truncated body plus a marker
/// (`docs/design/shell-plugin-v0.md`), because the group kill is the
/// documented settle. That is the right call for a chatty command, and the
/// wrong one for a host that must know a command ran to completion:
/// `eve-install` recorded `approved`+`ran` for a plugin build that was
/// SIGKILLed at the cap, so `enable` unblocked a plugin with no binary.
/// Hosts in that position ask for the report instead of the bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandReport {
    /// Capped stdout (with merged stderr) plus the truncation marker when
    /// `saturated` is set.
    pub output: Vec<u8>,
    /// The command's process group was killed at `MAX_OUTPUT_BYTES`, so it
    /// did not run to completion. The bytes are evidence, not a result.
    pub saturated: bool,
}

/// Runs one validated `bash/run` call to completion, timeout,
/// saturation, or supervisor cancel. Cancel wins ties: once the
/// flag trips, the result is cancelled whatever else finished.
/// Saturation wins the remaining ties.
pub fn run_command(
    command: &str,
    timeout: Duration,
    workdir: Option<&Path>,
    cancel: &CancelState,
) -> Result<Vec<u8>, RpcError> {
    let mut cmd = std::process::Command::new(SHELL);
    cmd.arg("-c").arg(command);
    spawn_reporting(&mut cmd, timeout, workdir, cancel).map(|report| report.output)
}

/// `run_command` that also reports whether saturation killed the command.
/// Same spawn, deadline, cancel, and settle rules.
pub fn run_command_reporting(
    command: &str,
    timeout: Duration,
    workdir: Option<&Path>,
    cancel: &CancelState,
) -> Result<CommandReport, RpcError> {
    let mut cmd = std::process::Command::new(SHELL);
    cmd.arg("-c").arg(command);
    spawn_reporting(&mut cmd, timeout, workdir, cancel)
}

/// Runs one argv-exact command under the same deadline, cancel,
/// saturation, and process-group rules as `run_command_reporting`,
/// with no shell in the path.
///
/// A host that already holds an argv — a `tar` binary plus its flags, a
/// compiler plus its flags — has no shell syntax to honor. Handing those
/// operands to `/bin/sh -c` re-parses every one of them: a path containing
/// a space is split, a `;` starts a new command, and an operator-supplied
/// bundle path becomes an injection surface. Quoting each operand back
/// (`exec '...' '...'`) is a second copy of the shell's lexer that is right
/// for the common operand and wrong for one that itself contains a quote.
/// argv delivery is exact for every operand, which is what
/// `Command::new(program).args(args)` already did.
///
/// `eve-install`'s `run_tar` and cargo-plugin build moved from that argv
/// spawn to a concatenated `exec ...` string in `e5db42a1`, which restored
/// the shell's splitting for paths that worked before the change.
pub fn run_argv_reporting(
    program: &Path,
    args: &[&str],
    timeout: Duration,
    workdir: Option<&Path>,
    cancel: &CancelState,
) -> Result<CommandReport, RpcError> {
    let mut cmd = std::process::Command::new(program);
    cmd.args(args);
    spawn_reporting(&mut cmd, timeout, workdir, cancel)
}

/// The shared spawn for both entry points: pipe setup, deadline, cancel,
/// output cap, and settle. Keeping the bounds in one place is what stops
/// the shell path and the argv path from drifting apart — an argv runner
/// must be exactly as bounded as the shell one, not a bare
/// `Command::output()` that blocks forever.
fn spawn_reporting(
    cmd: &mut std::process::Command,
    timeout: Duration,
    workdir: Option<&Path>,
    cancel: &CancelState,
) -> Result<CommandReport, RpcError> {
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    if let Some(dir) = workdir {
        cmd.current_dir(dir);
    }
    #[cfg(unix)]
    {
        // The child becomes its own process group without an
        // application-level unsafe block.
        cmd.process_group(0);
    }
    let mut child = cmd.spawn().map_err(io)?;
    let pid = child.id();
    cancel.set_pid(pid);
    let reaped = cancel.reaped();
    let stdout = child.stdout.take().expect("stdout piped");
    let stderr = child.stderr.take().expect("stderr piped");
    let shared = Arc::new(Mutex::new(Shared {
        out: Vec::new(),
        stderr_open: false,
        saturated: false,
    }));
    let out_pump = {
        let shared = Arc::clone(&shared);
        std::thread::spawn(move || pump(stdout, shared, pid, false))
    };
    let err_pump = {
        let shared = Arc::clone(&shared);
        std::thread::spawn(move || pump(stderr, shared, pid, true))
    };
    let (status_tx, status_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let status = child.wait();
        reaped.store(true, std::sync::atomic::Ordering::SeqCst);
        let _ = status_tx.send(status);
    });
    match status_rx.recv_timeout(timeout) {
        Ok(Ok(status)) => {
            let _ = out_pump.join();
            let _ = err_pump.join();
            let guard = shared.lock().expect("result lock");
            if cancel.is_cancelled() {
                return Err(cancelled());
            }
            if guard.saturated {
                let mut capped = guard.out.clone();
                capped.extend_from_slice(
                    format!("\n[eve-bash: output truncated at {MAX_OUTPUT_BYTES} bytes]\n")
                        .as_bytes(),
                );
                return Ok(CommandReport {
                    output: capped,
                    saturated: true,
                });
            }
            if status.success() {
                return Ok(CommandReport {
                    output: guard.out.clone(),
                    saturated: false,
                });
            }
            let code = status.code().unwrap_or(-1);
            Err(err(
                -32020,
                format!("exit-status({code}): {}", head_line(&guard.out)),
            ))
        }
        Ok(Err(error)) => {
            let _ = out_pump.join();
            let _ = err_pump.join();
            Err(io(error))
        }
        Err(_) => {
            // recv_timeout fired: by the time we get here the
            // `child.wait()` thread is racing to finish, and may
            // already have done so — the pid is then free to be
            // recycled to a different process. Gate the group signal
            // on the reaped flag the wait thread sets; a recycled
            // pid's group id is not ours to signal.
            if !cancel.reaped.load(std::sync::atomic::Ordering::SeqCst) {
                kill_group(pid);
            }
            // SIGKILL cannot be caught: the waiter thread's send is
            // now prompt, so this recv is bounded by process death,
            // not by the original deadline. The outer timeout caps
            // the impossible case where the kill never lands
            // (non-unix no-op kill); then the pumps stay with the
            // orphaned child and this call fails instead of hanging.
            let reaped = status_rx.recv_timeout(timeout.max(Duration::from_secs(5)));
            if reaped.is_err() {
                return Err(err(-32015, "io: reap failed after kill"));
            }
            let _ = out_pump.join();
            let _ = err_pump.join();
            let guard = shared.lock().expect("timeout lock");
            if cancel.is_cancelled() {
                return Err(cancelled());
            }
            if guard.saturated {
                let mut capped = guard.out.clone();
                capped.extend_from_slice(
                    format!("\n[eve-bash: output truncated at {MAX_OUTPUT_BYTES} bytes]\n")
                        .as_bytes(),
                );
                return Ok(CommandReport {
                    output: capped,
                    saturated: true,
                });
            }
            Err(err(-32021, "timeout: process group killed"))
        }
    }
}

/// Dispatches one call's params with a caller-owned cancel state
/// (the main loop shares it to settle supervisor cancels).
pub fn dispatch_with(
    method: &str,
    params: &[u8],
    cancel: &CancelState,
) -> Result<Vec<u8>, RpcError> {
    if method != "bash/run" {
        return Err(RpcError::unknown_method());
    }
    let params = parse_params(params)?;
    let command = params.get_str("command")?;
    if command.is_empty() {
        return Err(malformed("command must be non-empty"));
    }
    if command.len() > MAX_COMMAND_BYTES {
        return Err(err(
            -32013,
            format!("too-large: command over {MAX_COMMAND_BYTES}"),
        ));
    }
    let timeout_ms = match params.opt_int("timeout_ms")? {
        None => DEFAULT_TIMEOUT_MS,
        Some(ms) if (1..=MAX_TIMEOUT_MS as i64).contains(&ms) => ms as u64,
        Some(_) => return Err(malformed("timeout_ms out of range 1..=300000")),
    };
    let workdir = match params.opt_str("workdir")? {
        None => None,
        Some(dir) => {
            let path = Path::new(dir);
            if !path.is_absolute() || !path.is_dir() {
                return Err(outside_root());
            }
            Some(path)
        }
    };
    run_command(command, Duration::from_millis(timeout_ms), workdir, cancel)
}

/// Dispatches one call's params with a fresh, never-cancelled
/// state (direct calls outside the supervised main loop).
pub fn dispatch(method: &str, params: &[u8]) -> Result<Vec<u8>, RpcError> {
    dispatch_with(method, params, &CancelState::new())
}

/// Registry manifest for host-side staging.
pub fn manifest() -> PluginManifest {
    PluginManifest {
        id: eve_core::ids::PluginId::new("eve-bash").expect("static id"),
        contributions: METHODS
            .iter()
            .map(|name| Contribution {
                kind: ContributionKind::Tool,
                name: name.to_string(),
            })
            .collect(),
    }
}

/// Approval catalog descriptor for host-side policy wiring.
pub fn descriptors() -> Vec<ToolDescriptor> {
    vec![ToolDescriptor {
        name: "bash/run".to_string(),
        description: "run a shell command with bounded output and timeout".to_string(),
        params: ParamSchema {
            required: vec![ParamField {
                name: "command".to_string(),
                kind: ParamKind::String,
            }],
            optional: vec![
                ParamField {
                    name: "timeout_ms".to_string(),
                    kind: ParamKind::Integer,
                },
                ParamField {
                    name: "workdir".to_string(),
                    kind: ParamKind::String,
                },
            ],
        },
    }]
}
