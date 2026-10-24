//! The headless stop flag: Ctrl-C ends a headless command cleanly.
//!
//! A SIGINT handler that kills the process outright is the wrong shape
//! for a command that has work to finish: a fan-out with a cancel
//! ladder, a follower with a read in flight. The handler here raises a
//! local flag and the command's own loop notices it, so the command
//! ends the way it was meant to end rather than by dying mid-step.
//!
//! Two commands use it today: `eve fanout` (whose cancel ladder
//! settles every promised worker) and the headless followers
//! (`eve events --follow`, and the fleet's live viewport). They share
//! this module rather than each carrying a copy of the same flag.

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
}

/// Installs the SIGINT handler that raises `stop`.
///
/// The handler raises the flag instead of killing the process, so the
/// command ends at its next check and exits with the status its own
/// contract names. It runs on its own thread because the `Signals`
/// iterator blocks on `read`; the thread stays open until the process
/// exits.
pub(crate) fn install_sigint(stop: &StopFlag) {
    let stop = stop.clone();
    match signal_hook::iterator::Signals::new([signal_hook::consts::SIGINT]) {
        Ok(mut signals) => {
            std::thread::Builder::new()
                .name("eve-stop-sigint".into())
                .spawn(move || {
                    // The first signal is what we want; later ones are
                    // no-ops, because the flag is idempotent.
                    if signals.forever().next().is_some() {
                        stop.raise();
                    }
                })
                .ok();
        }
        Err(error) => eprintln!(
            "eve: cannot install SIGINT handler: {error}; Ctrl-C will exit the process instead of ending the command cleanly"
        ),
    }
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
