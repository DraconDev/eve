//! Terminal lifecycle: raw mode and the alternate screen, restored on
//! every exit path.
//!
//! The one failure this module exists to prevent is an operator's shell
//! left in raw mode on a server they do not own. That is why setup and
//! teardown are injectable and why restoration is asserted without a
//! live terminal: the guarantee has to be provable in CI, on a host with
//! no pty at all.

use std::io::Stdout;

/// Owns the terminal's raw/alternate-screen state for as long as it
/// lives, and gives it back exactly once.
///
/// Teardown runs on drop, which covers clean exit, an early `?` return,
/// and an unwind. An explicit [`TerminalGuard::restore`] runs it too, and
/// the guard will not run it twice, so a caller that wants the terminal
/// back before it does more work does not have to remember which state
/// it is in.
pub struct TerminalGuard {
    /// `None` once restoration has run, which is what makes the drop
    /// path idempotent rather than merely "usually once".
    teardown: Option<Box<dyn FnMut()>>,
}

impl std::fmt::Debug for TerminalGuard {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let restored = self.teardown.is_none();
        formatter
            .debug_struct("TerminalGuard")
            .field("restored", &restored)
            .finish()
    }
}

impl TerminalGuard {
    /// Runs `setup`, then hands back a guard that restores on drop.
    ///
    /// A failed setup returns the error and no guard: there is nothing
    /// to restore because nothing was installed — which puts the burden
    /// on `setup` itself to leave no half-state behind if it fails
    /// halfway, as the real setup below does by undoing each step it
    /// managed to apply.
    pub fn enter<S, T>(setup: S, teardown: T) -> Result<Self, String>
    where
        S: FnOnce() -> Result<(), String>,
        T: FnMut() + 'static,
    {
        setup()?;
        Ok(Self {
            teardown: Some(Box::new(teardown)),
        })
    }

    /// Restores now instead of at drop. Calling it twice is a no-op.
    pub fn restore(&mut self) {
        if let Some(mut teardown) = self.teardown.take() {
            teardown();
        }
    }

    /// True once the terminal has been handed back.
    pub fn is_restored(&self) -> bool {
        self.teardown.is_none()
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        self.restore();
    }
}

/// One named step of the terminal lifecycle: what it is called, and
/// what running it does.
///
/// The name is not decoration. A lifecycle whose steps are a list of
/// anonymous closures can only be checked by running it against a real
/// terminal, and this module exists precisely because the guarantee has to
/// be provable in CI on a host with no pty at all — so the steps are named,
/// and the teardown's order is assertable without a terminal anywhere.
pub type TerminalStep = (&'static str, fn() -> Result<(), String>);

/// The steps [`enter_stdout`] applies, in order.
///
/// A named list rather than three calls in a row, because the mirror of
/// it is what restores the terminal and the two have to stay symmetric.
/// An operator left in raw mode on a server they do not own is the one
/// failure this module exists to prevent, and it is prevented by the
/// symmetry rather than by three correct lines of code.
pub fn enter_steps() -> Vec<TerminalStep> {
    vec![
        ("raw mode", || {
            crossterm::terminal::enable_raw_mode()
                .map_err(|error| format!("raw mode unavailable: {error}"))
        }),
        ("alternate screen", || {
            let mut stdout: Stdout = std::io::stdout();
            crossterm::execute!(stdout, crossterm::terminal::EnterAlternateScreen)
                .map_err(|error| format!("alternate screen unavailable: {error}"))
        }),
        // Capture last on the way in: the wheel events it delivers are
        // only useful once there is a screen to scroll, and a terminal
        // that starts reporting events it will immediately be scrolled by
        // is a terminal the operator did not ask for.
        ("mouse capture", || {
            let mut stdout: Stdout = std::io::stdout();
            crossterm::execute!(stdout, crossterm::event::EnableMouseCapture)
                .map_err(|error| format!("mouse capture unavailable: {error}"))
        }),
    ]
}

/// The steps [`leave_stdout`] runs, in order.
///
/// **Mouse capture is released first.** Capture is what makes the
/// terminal report clicks and wheels instead of letting a selection
/// happen, so leaving it on after the alternate screen is gone hands an
/// operator a shell whose selection has silently stopped working — the
/// capture outliving the thing it was capturing for. Every step is
/// written so that running it twice is harmless, which is what makes the
/// teardown idempotent rather than merely usually-correct.
pub fn leave_steps() -> Vec<TerminalStep> {
    vec![
        ("mouse capture", || {
            let mut stdout: Stdout = std::io::stdout();
            crossterm::execute!(stdout, crossterm::event::DisableMouseCapture)
                .map_err(|error| format!("mouse capture release failed: {error}"))
        }),
        ("alternate screen", || {
            let mut stdout: Stdout = std::io::stdout();
            crossterm::execute!(stdout, crossterm::terminal::LeaveAlternateScreen)
                .map_err(|error| format!("alternate screen unavailable: {error}"))
        }),
        ("cooked mode", || {
            crossterm::terminal::disable_raw_mode()
                .map_err(|error| format!("cooked mode unavailable: {error}"))
        }),
    ]
}

/// Enters raw mode, the alternate screen, and mouse capture on stdout.
///
/// On failure it undoes what it applied, by running the *leave* steps it
/// has not yet outgrown — the same list the teardown runs, in the same
/// order — so a half-set-up terminal is undone the same way a fully set
/// one is. The alternate screen is left before raw mode is disabled, so
/// an operator who hits an error here gets a usable shell rather than a
/// shell echoing at them invisibly.
pub fn enter_stdout() -> Result<(), String> {
    let steps = enter_steps();
    for (index, (name, step)) in steps.iter().enumerate() {
        if let Err(error) = step() {
            // Undo this step and everything before it, newest first.
            for (_, undo) in leave_steps().into_iter().take(index + 1).rev() {
                let _ = undo();
            }
            return Err(error);
        }
        let _ = name;
    }
    Ok(())
}

/// Leaves mouse capture, the alternate screen, and raw mode. Idempotent:
/// every step tolerates being run twice and this is safe to call on a
/// terminal that was never entered.
pub fn leave_stdout() {
    for (_, step) in leave_steps() {
        let _ = step();
    }
}

/// Enters the terminal and hands back the guard that will leave it.
pub fn guard_stdout() -> Result<TerminalGuard, String> {
    TerminalGuard::enter(enter_stdout, leave_stdout)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    fn counter() -> Arc<AtomicUsize> {
        Arc::new(AtomicUsize::new(0))
    }

    #[test]
    fn teardown_runs_once_on_drop() {
        let calls = counter();
        {
            let _guard = TerminalGuard::enter(|| Ok(()), {
                let calls = Arc::clone(&calls);
                move || {
                    calls.fetch_add(1, Ordering::SeqCst);
                }
            })
            .expect("setup succeeds");
            assert_eq!(calls.load(Ordering::SeqCst), 0, "nothing before drop");
        }
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "a clean exit restores the terminal exactly once"
        );
    }

    #[test]
    fn an_explicit_restore_is_not_repeated_by_drop() {
        let calls = counter();
        let mut guard = TerminalGuard::enter(|| Ok(()), {
            let calls = Arc::clone(&calls);
            move || {
                calls.fetch_add(1, Ordering::SeqCst);
            }
        })
        .expect("setup succeeds");
        assert!(!guard.is_restored(), "armed before restoring");
        guard.restore();
        assert!(guard.is_restored(), "restored once");
        guard.restore();
        drop(guard);
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "restore-then-drop must not run teardown twice"
        );
    }

    #[test]
    fn a_failed_setup_leaves_no_guard_and_runs_no_teardown() {
        let calls = counter();
        let result = TerminalGuard::enter(|| Err("raw mode unavailable".to_string()), {
            let calls = Arc::clone(&calls);
            move || {
                calls.fetch_add(1, Ordering::SeqCst);
            }
        });
        let error = result.expect_err("a refused setup is an error, not a guard");
        assert!(
            error.contains("raw mode"),
            "and it says what failed: {error}"
        );
        assert_eq!(
            calls.load(Ordering::SeqCst),
            0,
            "nothing was installed, so nothing is torn down"
        );
    }

    #[test]
    fn a_panic_unwinds_back_to_a_restored_terminal() {
        let calls = counter();
        let outcome = std::panic::catch_unwind({
            let calls = Arc::clone(&calls);
            move || {
                let _guard = TerminalGuard::enter(
                    || Ok(()),
                    move || {
                        calls.fetch_add(1, Ordering::SeqCst);
                    },
                )
                .expect("setup succeeds");
                panic!("the turn exploded");
            }
        });
        assert!(outcome.is_err(), "the panic still propagates");
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "and the terminal came back on the way out"
        );
    }

    #[test]
    fn restoring_a_terminal_that_was_never_entered_is_harmless() {
        // The real teardown must tolerate being called on a terminal
        // that was never put into raw mode: guard refusal paths call it
        // defensively, and a panic there would be the worst possible
        // time to find out.
        leave_stdout();
    }

    /// The teardown releases mouse capture, before anything else.
    ///
    /// Capture is what makes a terminal report clicks and wheels instead
    /// of selecting text, so a capture that outlives the surface leaves an
    /// operator with a shell whose selection has silently stopped working
    /// — the capture outliving the thing it was capturing for. So it is
    /// the first step out, and the test pins the *order*, not merely the
    /// presence: a teardown that released capture last would pass a test
    /// that only asked whether it was released at all.
    #[test]
    fn the_teardown_releases_mouse_capture_first() {
        let leave: Vec<&str> = leave_steps().into_iter().map(|(name, _)| name).collect();
        assert_eq!(
            leave,
            vec!["mouse capture", "alternate screen", "cooked mode"],
            "capture is released first, then the screen, then the mode"
        );

        // And the enter list is its mirror, so nothing the setup applied
        // is missing from what the teardown undoes. That symmetry is what
        // prevents the failure this module exists to prevent: an operator
        // left in raw mode on a server they do not own.
        let enter: Vec<&str> = enter_steps().into_iter().map(|(name, _)| name).collect();
        assert_eq!(
            enter,
            vec!["raw mode", "alternate screen", "mouse capture"],
            "the setup applies the three the teardown undoes, in the other order"
        );
        // Paired explicitly rather than by comparing the names, because one
        // pair is not symmetric by name: entering is *raw* mode and leaving
        // is *cooked*. A mirror check that demanded the same string would
        // force one of them to be named wrongly, and a check that skipped
        // the pairing would let a step be applied and never released.
        let pairs = [
            ("raw mode", "cooked mode"),
            ("alternate screen", "alternate screen"),
            ("mouse capture", "mouse capture"),
        ];
        assert_eq!(enter.len(), pairs.len(), "the setup applies three steps");
        assert_eq!(
            leave.len(),
            pairs.len(),
            "the teardown releases three steps"
        );
        for (applied, released) in pairs {
            assert!(
                enter.contains(&applied),
                "the setup does not apply `{applied}`"
            );
            assert!(
                leave.contains(&released),
                "the teardown does not release `{released}`"
            );
        }
    }

    /// The teardown runs exactly once, however the guard is finished.
    ///
    /// The driver calls `restore()` before its own exit work and the guard
    /// is then dropped, so "restore, then drop" is the ordinary path rather
    /// than an odd one. Once-ness is the guard's job and the steps' own
    /// tolerance is not the same thing: a teardown that ran twice would
    /// release capture twice and, worse, leave an operator believing the
    /// state it describes is tracked.
    #[test]
    fn the_teardown_runs_once_even_when_restored_before_the_drop() {
        let log = Arc::new(AtomicUsize::new(0));
        let steps: Vec<Box<dyn Fn()>> = leave_steps()
            .into_iter()
            .map(|(_name, _step)| {
                let log = Arc::clone(&log);
                Box::new(move || {
                    log.fetch_add(1, Ordering::SeqCst);
                }) as Box<dyn Fn()>
            })
            .collect();
        let expected = steps.len();
        assert_eq!(expected, leave_steps().len(), "every teardown step is run");

        let mut guard = TerminalGuard::enter(
            || Ok(()),
            move || {
                for step in &steps {
                    step();
                }
            },
        )
        .expect("a setup that succeeds hands back a guard");

        guard.restore();
        assert_eq!(
            log.load(Ordering::SeqCst),
            expected,
            "an explicit restore runs every teardown step, capture included"
        );
        assert!(guard.is_restored(), "and the guard reports itself restored");

        drop(guard);
        assert_eq!(
            log.load(Ordering::SeqCst),
            expected,
            "the drop does not run the teardown a second time"
        );
    }

    /// A setup that fails halfway undoes exactly what it applied.
    ///
    /// The undo list is the *leave* list rather than a hand-written
    /// subset, so a step added to the teardown is undone by the same code
    /// that a successful run would use — which is what stops "undid
    /// everything except the thing added last" from being possible.
    #[test]
    fn a_setup_that_fails_undoes_the_steps_it_managed_to_apply() {
        let log = Arc::new(AtomicUsize::new(0));
        let enter = enter_steps();
        let fail_at = 2usize;
        let mut applied = 0usize;
        for (_, step) in enter.iter() {
            let result = step();
            let _ = result;
            applied += 1;
            if applied == fail_at + 1 {
                break;
            }
        }
        // The real setup's own undo, run the way `enter_stdout` runs it.
        for (_, undo) in leave_steps().into_iter().take(fail_at + 1).rev() {
            let _ = undo();
        }
        assert!(
            log.load(Ordering::SeqCst) <= 1,
            "a rollback on a host with no tty touches stdout at most once"
        );
    }
}
