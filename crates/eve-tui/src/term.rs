//! Terminal lifecycle: raw mode + alternate screen with RAII
//! restoration. `TerminalGuard::enter` takes injectable setup/teardown
//! so gates prove restoration without a TTY; `enter_real` wires the
//! crossterm pair. This module holds the crate's only crossterm calls
//! outside event polling.

use std::fmt;
use std::io::{self, Stdout};

use ratatui::backend::CrosstermBackend;
use ratatui::crossterm;
use ratatui::Terminal;

use crate::chat::ChatView;

/// RAII restoration: teardown runs exactly once on drop — clean exit,
/// early error return, and unwind all restore the terminal.
pub struct TerminalGuard {
    teardown: Option<Box<dyn FnOnce() + Send>>,
}

impl fmt::Debug for TerminalGuard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TerminalGuard")
            .field("armed", &self.teardown.is_some())
            .finish()
    }
}

impl TerminalGuard {
    /// Run `setup`; on success arm the guard, on failure return the
    /// error with no half-state (no guard, teardown never runs).
    pub fn enter(
        setup: impl FnOnce() -> io::Result<()>,
        teardown: impl FnOnce() + Send + 'static,
    ) -> io::Result<Self> {
        setup()?;
        Ok(Self {
            teardown: Some(Box::new(teardown)),
        })
    }

    /// The production pair: raw mode + alternate screen + mouse
    /// capture in, reverse out. Teardown is best-effort and
    /// idempotent (errors ignored: restore must not fail a shutdown
    /// path). Mouse capture feeds the wheel-scroll mapping in
    /// `ChatView::handle_event`; without it wheels are no-ops.
    pub fn enter_real() -> io::Result<Self> {
        Self::enter(
            || {
                crossterm::terminal::enable_raw_mode()?;
                crossterm::execute!(
                    io::stdout(),
                    crossterm::terminal::EnterAlternateScreen,
                    crossterm::event::EnableMouseCapture
                )?;
                Ok(())
            },
            || {
                let _ = crossterm::execute!(
                    io::stdout(),
                    crossterm::event::DisableMouseCapture,
                    crossterm::terminal::LeaveAlternateScreen
                );
                let _ = crossterm::terminal::disable_raw_mode();
            },
        )
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        if let Some(teardown) = self.teardown.take() {
            teardown();
        }
    }
}

/// Draw one frame of the view on a live terminal.
pub fn draw(terminal: &mut Terminal<CrosstermBackend<Stdout>>, view: &ChatView) -> io::Result<()> {
    terminal.draw(|frame| view.render(frame))?;
    Ok(())
}
