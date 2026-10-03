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

/// Enters the alternate screen and raw mode on stdout.
///
/// On failure it undoes what it applied: the alternate screen is left
/// before raw mode is disabled, so an operator who hits an error here
/// gets a usable shell rather than a shell echoing at them invisibly.
pub fn enter_stdout() -> Result<(), String> {
    use crossterm::execute;
    use crossterm::terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen};
    enable_raw_mode().map_err(|error| format!("raw mode unavailable: {error}"))?;
    let mut stdout = std::io::stdout();
    if let Err(error) = execute!(stdout, EnterAlternateScreen) {
        // Half-state: undo it before reporting.
        let _ = disable_raw_mode();
        return Err(format!("alternate screen unavailable: {error}"));
    }
    Ok(())
}

/// Leaves the alternate screen and restores cooked mode. Idempotent:
/// the terminal ops are themselves idempotent, and this is safe to call
/// on a terminal that was never entered.
pub fn leave_stdout() {
    use crossterm::execute;
    use crossterm::terminal::{disable_raw_mode, LeaveAlternateScreen};
    let mut stdout: Stdout = std::io::stdout();
    let _ = execute!(stdout, LeaveAlternateScreen);
    let _ = disable_raw_mode();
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
}
