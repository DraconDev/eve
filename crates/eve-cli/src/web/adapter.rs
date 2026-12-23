//! Linux-only PTY conformance probe. The manifest can only select this
//! executable's inert entry point. No command, prompt or environment forwarding.
use super::*;
use rustix::process::{kill_process_group, Pid, Signal};
use rustix::pty::{self, OpenptFlags};
use rustix::termios::{tcsetwinsize, Winsize};
use std::fs::File;
use std::os::unix::process::CommandExt;
use std::time::Instant;

const LIMIT: usize = 4096;
const IO: Failure = (500, "Fixture supervision unavailable");
const STALE: Failure = (409, "Fixture changed or unavailable");
const WARNING: &str =
    "Native user permissions. Eve tool policy, recovery and spend limits do not apply.";
const MANIFEST: &str = include_str!("../../../../dist/web/inert-pty-v0.json");

pub(crate) fn child() {
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        return;
    }
    println!("Inert fixture ready");
    // Exercise bounded capture. Closing the only PTY master (also on host
    // loss) ends this read. No input is interpreted and no descendants spawn.
    println!("{}", "x".repeat(LIMIT + 32));
    let _ = std::io::stdin().read(&mut [0; 1]);
}

pub(super) struct Fixture {
    dir: PathBuf,
    record: PathBuf,
    _lease: File,
    id: String,
    child: Child,
    master: File,
    start: Instant,
    last: Instant,
    output: String,
    truncated: bool,
    reaped: bool,
}

fn resize(master: &File, rows: u16, cols: u16) -> Result<(), Failure> {
    tcsetwinsize(
        master,
        Winsize {
            ws_row: rows,
            ws_col: cols,
            ws_xpixel: 0,
            ws_ypixel: 0,
        },
    )
    .map_err(|_| IO)
}

impl Fixture {
    fn spawn(dir: &Path, record: PathBuf, lease: File) -> Result<Self, Failure> {
        let flags = OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC;
        let master = File::from(pty::openpt(flags).map_err(|_| IO)?);
        pty::grantpt(&master).map_err(|_| IO)?;
        pty::unlockpt(&master).map_err(|_| IO)?;
        let peer = File::from(pty::ioctl_tiocgptpeer(&master, flags).map_err(|_| IO)?);
        rustix::fs::fcntl_setfl(&master, rustix::fs::OFlags::NONBLOCK).map_err(|_| IO)?;
        resize(&master, 24, 80)?;
        let mut seed = [0; 16];
        File::open("/dev/urandom")
            .and_then(|mut f| f.read_exact(&mut seed))
            .map_err(|_| IO)?;
        let id = format!("{:032x}", u128::from_ne_bytes(seed));
        // Persist an intent before spawning. Without this host's handle a
        // nonterminal record is always unknown, never a PID to signal.
        save(&record, &id, "running", "", false)?;
        let child = Command::new("/proc/self/exe")
            .arg("--internal-inert-pty-v0")
            .current_dir(dir)
            .env_clear()
            .process_group(0)
            .stdin(peer.try_clone().map_err(|_| IO)?)
            .stdout(peer.try_clone().map_err(|_| IO)?)
            .stderr(peer)
            .spawn()
            .map_err(|_| IO)?;
        let start = Instant::now();
        Ok(Self {
            dir: dir.into(),
            record,
            _lease: lease,
            id,
            child,
            master,
            start,
            last: start,
            output: String::new(),
            truncated: false,
            reaped: false,
        })
    }
    fn drain(&mut self) {
        let mut buf = [0u8; 1024];
        for _ in 0..16 {
            let Ok(n) = self.master.read(&mut buf) else {
                break;
            };
            if n == 0 {
                break;
            }
            self.last = Instant::now();
            // The only permitted protocol is printable ASCII and CRLF.
            for &byte in &buf[..n] {
                if self.output.len() >= LIMIT {
                    self.truncated = true;
                    break;
                }
                if byte == b'\n' || (32..=126).contains(&byte) {
                    self.output.push(char::from(byte));
                }
            }
        }
    }
    fn stop(&mut self) -> Result<(), Failure> {
        if self.reaped {
            return Ok(());
        }
        let group = Pid::from_child(&self.child);
        for signal in [Signal::INT, Signal::TERM, Signal::KILL] {
            if self.child.try_wait().map_err(|_| IO)?.is_some() {
                self.reaped = true;
                return Ok(());
            }
            let _ = kill_process_group(group, signal);
            if signal != Signal::KILL {
                std::thread::sleep(Duration::from_millis(40));
            }
        }
        self.child.wait().map_err(|_| IO)?;
        self.reaped = true;
        Ok(())
    }
    fn finish(&mut self, state: &str) -> Result<(), Failure> {
        self.stop()?;
        self.drain();
        save(&self.record, &self.id, state, &self.output, self.truncated)
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

fn save(path: &Path, id: &str, state: &str, output: &str, truncated: bool) -> Result<(), Failure> {
    let json = format!(
        r#"{{"id":"{id}","state":"{state}","output":{},"truncated":{truncated}}}"#,
        json_string(output)
    );
    crate::session::write_file_atomic(path, json.as_bytes()).map_err(|_| IO)
}

pub(super) fn tick(host: &Host) {
    let mut slot = host.adapter.lock().expect("fixture slot");
    if let Some(f) = slot.as_mut() {
        f.drain();
        let state = if f.last.elapsed() >= Duration::from_secs(30)
            || f.start.elapsed() >= Duration::from_secs(60)
        {
            "timeout"
        } else if f.child.try_wait().is_ok_and(|s| s.is_some()) {
            f.reaped = true;
            "exited"
        } else {
            return;
        };
        let _ = f.finish(state);
        *slot = None;
    }
}

pub(super) fn route(host: &Host, params: &Params, body: Option<&str>) -> Result<String, Failure> {
    let p = selected(host, params)?;
    let registration = std::env::var_os("EVE_INERT_ADAPTER_MANIFEST").map(PathBuf::from);
    let registered = registration.is_some_and(|file| {
        file.is_absolute()
            && file
                .symlink_metadata()
                .is_ok_and(|m| m.is_file() && m.len() == MANIFEST.len() as u64)
            && std::fs::read_to_string(file).is_ok_and(|s| s == MANIFEST)
    });
    if !registered {
        return if body.is_none() {
            Ok(r#"{"registered":false}"#.into())
        } else {
            Err((403, "Fixture not registered"))
        };
    }
    let record = crate::web_state::project_state_path(&p.dir)?.with_extension("inert.json");
    let mut slot = host.adapter.lock().expect("fixture slot");
    if let Some(action) = body {
        if action == "start-inert-v0" {
            if slot.is_some() {
                return Err(STALE);
            }
            std::fs::create_dir_all(record.parent().ok_or(IO)?).map_err(|_| IO)?;
            let lease = File::open(&p.dir).map_err(|_| IO)?;
            lease.try_lock().map_err(|_| STALE)?;
            *slot = Some(Fixture::spawn(&p.dir, record.clone(), lease)?);
        } else {
            let f = slot
                .as_mut()
                .filter(|f| f.dir == p.dir && params.get("id") == Some(&f.id))
                .ok_or(STALE)?;
            match action {
                "stop" => {
                    f.finish("interrupted")?;
                    *slot = None;
                }
                "resize" => {
                    let dimension = |name: &str| {
                        params
                            .get(name)
                            .and_then(|s| s.parse::<u16>().ok())
                            .filter(|n| (1..=500).contains(n))
                            .ok_or((400, "Invalid PTY size"))
                    };
                    resize(&f.master, dimension("rows")?, dimension("cols")?)?;
                }
                _ => return Err((400, "Invalid fixture action")),
            }
        }
    }
    let (id, state, output, truncated) = if let Some(f) = slot.as_mut().filter(|f| f.dir == p.dir) {
        f.drain();
        (f.id.clone(), "running", f.output.clone(), f.truncated)
    } else if record.exists() {
        let mut buf = Vec::new();
        File::open(record)
            .and_then(|file| file.take(16384).read_to_end(&mut buf))
            .map_err(|_| IO)?;
        let doc = eve_provider::parse_json(&buf).map_err(|_| IO)?;
        let text = |key: &str| doc.get(key).and_then(eve_provider::JVal::as_str).ok_or(IO);
        let state = match text("state")? {
            "interrupted" => "interrupted",
            "timeout" => "timeout",
            "exited" => "exited",
            _ => "unknown",
        };
        (
            text("id")?.to_owned(),
            state,
            text("output")?.to_owned(),
            doc.get("truncated") == Some(&eve_provider::JVal::Bool(true)),
        )
    } else {
        (String::new(), "idle", String::new(), false)
    };
    Ok(format!(
        r#"{{"registered":true,"profile":"inert-v0","directory":{},"warning":{},"id":{},"state":"{state}","effects":"unknown","output":{},"truncated":{truncated}}}"#,
        json_string(&p.dir.to_string_lossy()),
        json_string(WARNING),
        json_string(&id),
        json_string(&output)
    ))
}
