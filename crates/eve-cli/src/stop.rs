//! The headless stop flag: Ctrl-C, or a request to end, stops a headless
//! command cleanly.
//!
//! A SIGINT handler that kills the process outright is the wrong shape
//! for a command that has work to finish: a fan-out with a cancel
//! ladder, a follower with a read in flight. The handler here raises a
//! local flag and the command's own loop notices it, so the command
//! ends the way it was meant to end rather than by dying mid-step.
//!
//! Fleet and fan-out runs use it to settle workers. Headless followers
//! use it to stop polling.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// How long a sleeping command sleeps between checks of the stop
/// flag. The poll interval may be long; the interrupt must not wait
/// for it.
const STOP_SLICE_MS: u64 = 25;

/// The local stop flag a SIGINT handler raises.
#[derive(Debug, Clone, Default)]
pub(crate) struct StopFlag(Arc<AtomicBool>);

impl StopFlag {
    /// A new unset flag.
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Raise the flag (idempotent).
    pub(crate) fn raise(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    /// True once raised.
    pub(crate) fn stopped(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }

    /// The same latch for worker loops that need to observe the signal.
    pub(crate) fn shared(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.0)
    }
}

/// Whether this process was started with hang-ups ignored, as `nohup`
/// does. Also true when that cannot be told, so the choice is left alone.
fn hangup_is_ignored() -> bool {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|status| {
            let mask = status
                .lines()
                .find_map(|line| line.strip_prefix("SigIgn:"))?;
            u64::from_str_radix(mask.trim(), 16).ok()
        })
        .is_none_or(|mask| mask & (1 << (signal_hook::consts::SIGHUP - 1)) != 0)
}

/// The signals that ask a headless command to end: Ctrl-C, the plain `kill`
/// that `timeout`, a CI job and a shutdown send, and a closed terminal.
/// Dying on any of them would leave a command the agent had started
/// running on its own.
pub(crate) fn end_signals() -> Vec<i32> {
    use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
    let mut signals = vec![SIGINT, SIGTERM];
    if !hangup_is_ignored() {
        signals.push(SIGHUP);
    }
    signals
}

/// Installs the handler that raises `stop` on each of [`end_signals`].
///
/// The handler raises the flag instead of killing the process, so the
/// command ends at its next check and exits with the status its own
/// contract names.
pub(crate) fn install(stop: &StopFlag) {
    for signal in end_signals() {
        if let Err(error) = signal_hook::flag::register(signal, stop.shared()) {
            eprintln!(
                "eve: cannot handle signal {signal}: {error}; it will exit the process instead of ending the command cleanly"
            );
        }
    }
}

/// How long a cancelled turn has to stop its command and record that.
const TURN_GRACE: Duration = Duration::from_secs(2);

/// Whether an interactive session is running a turn right now.
static WORKING: AtomicBool = AtomicBool::new(false);

/// Marks a turn as running for as long as it is held.
pub(crate) struct Working(());

impl Working {
    pub(crate) fn begin() -> Self {
        WORKING.store(true, Ordering::SeqCst);
        Self(())
    }

    /// Runs `ask` while the turn waits for the person: nothing is running
    /// then, so a request to end has nothing to wait for.
    pub(crate) fn paused<T>(ask: impl FnOnce() -> T) -> T {
        WORKING.store(false, Ordering::SeqCst);
        let answer = ask();
        WORKING.store(true, Ordering::SeqCst);
        answer
    }
}

impl Drop for Working {
    fn drop(&mut self) {
        WORKING.store(false, Ordering::SeqCst);
    }
}

/// Ends an interactive session properly on Ctrl-C, a plain `kill` or a
/// closed terminal. While a line is edited Ctrl-C is a key and never
/// arrives here; during a turn it does, and still always ends the session.
///
/// The returned flag cancels the running turn, so the command the agent had
/// started stops too. Once the turn has settled, or after [`TURN_GRACE`],
/// `restore` hands the terminal back and the process ends by that signal.
pub(crate) fn end_session_on_signal(restore: impl Fn() + Send + 'static) -> StopFlag {
    let stop = StopFlag::new();
    match signal_hook::iterator::Signals::new(end_signals()) {
        Ok(mut signals) => {
            let raised = stop.clone();
            std::thread::spawn(move || {
                let Some(signal) = signals.forever().next() else {
                    return;
                };
                raised.raise();
                let deadline = std::time::Instant::now() + TURN_GRACE;
                while WORKING.load(Ordering::SeqCst) && std::time::Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(5));
                }
                restore();
                let _ = signal_hook::low_level::emulate_default_handler(signal);
                std::process::exit(1);
            });
        }
        Err(error) => eprintln!("eve: cannot handle a request to end: {error}"),
    }
    stop
}

/// Sleeps between polls, in slices, so an interrupt is noticed
/// promptly even when the poll interval is long.
pub(crate) fn nap(stop: &StopFlag, interval: Duration) {
    let slice = Duration::from_millis(STOP_SLICE_MS).min(interval);
    let mut left = interval;
    while !left.is_zero() && !stop.stopped() {
        std::thread::sleep(slice.min(left));
        left = left.saturating_sub(slice);
    }
}
