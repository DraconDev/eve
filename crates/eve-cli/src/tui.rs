//! The fullscreen terminal surface.
//!
//! The plain line loop is the contract for pipes and scripts: one
//! bounded line in, one settled result out, no escape sequences ever.
//! This is the contract for a person at a terminal — a frame the whole
//! screen belongs to, drawn from the same view model the plain
//! surface prints, with the keyboard driving it.
//!
//! Everything about the terminal lives here: the alternate screen, raw
//! mode, the mouse capture, the event loop. The session knows none of
//! it — it is handed an [`InputKey`] and answers with a view, and the
//! frame is drawn from that view. That split is what keeps the
//! session testable without a terminal, and it is the split the
//! reference implementation uses too.
//!
//! The surface is the reference implementation's shape rather than a
//! text loop with a box around it: a completion list under the caret,
//! a status strip, a transcript that scrolls, and the chords the
//! operator's hands already know.

use std::time::Duration;

use crossterm::event::{
    self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEventKind,
};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::Rect;
use ratatui::Terminal;

use crate::session::{ChatSession, TurnPump};
use eve_frontend::view::{InputKey, SessionView};
use eve_tui::render::PromptZone;

/// How long the loop waits for a key before it repaints.
///
/// Short enough that a turn which ends without a key still shows its
/// result, long enough that an idle surface does not spin.
const IDLE_TICK: Duration = Duration::from_millis(120);

/// The roles the frame paints with: the shipped defaults, overlaid
/// with whatever the active theme file says.
///
/// A theme file that does not parse is ignored, never fatal: a
/// hand-edited theme must not keep the surface from opening.
fn load_roles() -> eve_tui::styles::Roles {
    let mut roles = eve_tui::styles::Roles::defaults();
    if let Some(path) = eve_cli::themes::styles_path() {
        if let Ok(text) = std::fs::read_to_string(&path) {
            let (overlay, errors) = eve_tui::styles::parse_overlay_with_errors(&text);
            if errors.is_empty() {
                roles = roles.merged_with_overlay(overlay);
            }
        }
    }
    roles
}

/// One terminal key as the session's key.
///
/// The mapping is the only place the terminal's vocabulary is
/// translated, and it is deliberately total: a key the surface does
/// not name is dropped here rather than reaching the view as a
/// character. A key that is not named is a key the operator pressed
/// that does nothing, which is a different thing from a key that
/// types a character nobody asked for.
fn input_key(key: KeyEvent) -> Option<InputKey> {
    let control = key.modifiers.contains(KeyModifiers::CONTROL);
    let shift = key.modifiers.contains(KeyModifiers::SHIFT);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    match key.code {
        KeyCode::Char('c') if control => Some(InputKey::ControlC),
        KeyCode::Char('d') if control => Some(InputKey::ControlD),
        KeyCode::Char('l') if control => Some(InputKey::ControlL),
        KeyCode::Char('o') if control => Some(InputKey::ControlO),
        KeyCode::Char('t') if control => Some(InputKey::ControlT),
        // Ctrl+P is the command palette's chord: the fuzzy,
        // registry-backed list of every command. The widget, its draw
        // path, and selection-executes already existed; this is the
        // opener the fullscreen surface was missing.
        KeyCode::Char('p') if control => Some(InputKey::ControlP),
        // Ctrl+Shift+F is the transcript search chord. Terminals report
        // it as a shifted 'f' with CONTROL, or as an uppercase 'F' with
        // CONTROL; both mean the same key, so both map to the search.
        KeyCode::Char('f') if control && shift => Some(InputKey::Search),
        KeyCode::Char('F') if control => Some(InputKey::Search),
        // The two chords the view already names in another shape.
        KeyCode::Char('a') if control => Some(InputKey::Home),
        KeyCode::Char('e') if control => Some(InputKey::End),
        KeyCode::Char(character) if !control => Some(InputKey::Char(character)),
        // Alt+Up is the recall: the queued messages come back to the
        // composer. The reference implementation spends the same chord
        // on it, and a plain `Up` still moves the caret.
        KeyCode::Up if alt => Some(InputKey::RecallQueue),
        KeyCode::Enter if shift => Some(InputKey::ShiftEnter),
        KeyCode::Enter => Some(InputKey::Enter),
        // Shift+Tab is the same key: the completion list has one
        // accept, and a terminal that reports the tab differently is
        // still the tab.
        KeyCode::Tab | KeyCode::BackTab => Some(InputKey::Tab),
        KeyCode::Esc => Some(InputKey::Esc),
        KeyCode::Up => Some(InputKey::Up),
        KeyCode::Down => Some(InputKey::Down),
        KeyCode::Left => Some(InputKey::Left),
        KeyCode::Right => Some(InputKey::Right),
        KeyCode::Home => Some(InputKey::Home),
        KeyCode::End => Some(InputKey::End),
        KeyCode::PageUp => Some(InputKey::PageUp),
        KeyCode::PageDown => Some(InputKey::PageDown),
        KeyCode::Backspace => Some(InputKey::Backspace),
        _ => None,
    }
}

/// The terminal's own input, read while a turn is running.
///
/// A turn holds the driver, so the keys that arrive during it are read
/// here: `Esc` aborts the turn, and every other key is stashed and
/// replayed after the turn settles. The read never blocks — a turn
/// that is waiting on a provider must not wait on the keyboard.
struct CrosstermPump;

impl TurnPump for CrosstermPump {
    fn poll_turn_key(&mut self) -> Option<InputKey> {
        if !event::poll(Duration::from_millis(0)).unwrap_or(false) {
            return None;
        }
        match event::read() {
            Ok(Event::Key(key)) if key.kind == KeyEventKind::Press => input_key(key),
            Ok(_) => None,
            Err(_) => None,
        }
    }
}

/// Wrap the transcript's prompt zones in OSC 133.
///
/// The zones come from the renderer, which knows which rows are the
/// operator's and the assistant's text; the bytes go here, beside
/// the line surface's contract, which no escape may reach
/// (`docs/design/plain-cli-v0.md`). The reference implementation
/// wraps both messages the same way: `ESC ] 133 ; A` opens the zone
/// and `ESC ] 133 ; B` plus `ESC ] 133 ; C` closes it. The sequences
/// are zero-width directives — the cursor is saved and restored
/// around the one positioning write, so the caret never moves.
fn emit_prompt_zones(zones: &[PromptZone]) -> Result<(), String> {
    use std::io::Write;
    // One write for all zones: the bytes are well-formed either way,
    // but a burst of tiny writes multiplies the scheduler interleavings
    // the terminal has to survive, and a zone marker split across a
    // flush boundary is exactly the kind of thing a grid gets wrong.
    let mut out = String::new();
    for zone in zones {
        out.push_str("\x1b7");
        out.push_str(&format!("\x1b[{};1H", zone.top.saturating_add(1)));
        out.push_str("\x1b]133;A\x07");
        out.push_str(&format!("\x1b[{};1H", zone.bottom.saturating_add(1)));
        out.push_str("\x1b]133;B\x07\x1b]133;C\x07");
        out.push_str("\x1b8");
    }
    let mut stdout = std::io::stdout();
    stdout
        .write_all(out.as_bytes())
        .map_err(|error| format!("the prompt zones could not be written: {error}"))?;
    stdout
        .flush()
        .map_err(|error| format!("the prompt zones could not be flushed: {error}"))
}

/// Run the fullscreen surface over `chat` until the operator leaves.
///
/// Returns whether every turn that ran succeeded, the same answer the
/// plain loop gives, so the two surfaces report the same run.
pub(crate) fn run(chat: &mut ChatSession) -> Result<bool, String> {
    // The guard restores the terminal on every exit path — clean
    // return, error, or panic — so an operator is never left in raw
    // mode on a machine they do not own.
    let mut guard = eve_tui::term::guard_stdout()
        .map_err(|error| format!("the terminal surface needs a terminal: {error}"))?;
    let backend = CrosstermBackend::new(std::io::stdout());
    let mut terminal = match Terminal::new(backend) {
        Ok(terminal) => terminal,
        Err(error) => {
            guard.restore();
            return Err(format!("the terminal surface could not start: {error}"));
        }
    };
    let roles = load_roles();
    // The completion list is this surface's shape: a `/` is typed and
    // the list under the caret completes it, rather than a modal that
    // swallows the keystroke. The plain line surface leaves the
    // palette on, because it draws no palette at all.
    chat.set_palette_on_slash(false);
    loop {
        // Geometry first: the view has to know how tall the
        // transcript is before the frame is drawn, and a scroll bound
        // measured against the last size is a bound that lies.
        let size = terminal
            .size()
            .map_err(|error| format!("the terminal size is unavailable: {error}"))?;
        {
            let view = &mut chat.view;
            let _ = eve_tui::layout::fit_scroll(view, Rect::new(0, 0, size.width, size.height));
        }
        {
            let view = &chat.view;
            // The zones ride the frame: the renderer knows which rows
            // are conversation, and these bytes are best-effort
            // annotations — a terminal that cannot take them must
            // never cost the operator the frame itself.
            let mut zones = Vec::new();
            let _ = terminal.draw(|frame| {
                zones = eve_tui::render::draw_in(frame, view, frame.area(), &roles);
            });
            let _ = emit_prompt_zones(&zones);
        }
        let event = match event::poll(IDLE_TICK) {
            Ok(true) => {
                event::read().map_err(|error| format!("the terminal read failed: {error}"))?
            }
            Ok(false) => {
                // A supervisor's command may have arrived while the
                // surface was idle. The tick is the only thing that
                // wakes an idle session, so this is where a command
                // lands: the surface is between turns, which is where
                // control belongs.
                let mut pump = CrosstermPump;
                {
                    let mut draw = |view: &SessionView| {
                        let mut zones = Vec::new();
                        let _ = terminal.draw(|frame| {
                            zones = eve_tui::render::draw_in(frame, view, frame.area(), &roles);
                        });
                        let _ = emit_prompt_zones(&zones);
                    };
                    chat.poll_commands(&mut draw, &mut pump);
                }
                continue;
            }
            Err(error) => return Err(format!("the terminal read failed: {error}")),
        };
        let input = match event {
            Event::Key(key) if key.kind == KeyEventKind::Press => input_key(key),
            Event::Mouse(mouse) => match mouse.kind {
                MouseEventKind::ScrollUp => Some(InputKey::WheelUp),
                MouseEventKind::ScrollDown => Some(InputKey::WheelDown),
                _ => None,
            },
            _ => None,
        };
        let Some(input) = input else {
            continue;
        };
        let mut pump = CrosstermPump;
        let result = {
            // The draw callback is scoped to this key: it borrows the
            // terminal for as long as the session is answering, and
            // the frame it draws is the frame the operator is looking
            // at while a turn streams.
            let mut draw = |view: &SessionView| {
                let mut zones = Vec::new();
                let _ = terminal.draw(|frame| {
                    zones = eve_tui::render::draw_in(frame, view, frame.area(), &roles);
                });
                let _ = emit_prompt_zones(&zones);
            };
            chat.handle_input_with_pump(input, &mut draw, &mut pump)
        };
        if result.quit {
            break;
        }
    }
    guard.restore();
    Ok(!chat.run_failed())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The chords the surface names, so a terminal that reports them
    /// differently still means the same thing.
    ///
    /// The recall is the one that has to be pinned: `Up` alone moves
    /// the caret in the composer, and `Alt+Up` hands the queued
    /// messages back. A mapping that lost the modifier would turn a
    /// recall into a cursor key, and the operator's queue would be
    /// unreachable.
    #[test]
    fn the_recall_chord_is_alt_up_and_a_bare_up_still_moves_the_caret() {
        assert_eq!(
            input_key(KeyEvent::new(KeyCode::Up, KeyModifiers::ALT)),
            Some(InputKey::RecallQueue),
            "alt+up is the recall"
        );
        assert_eq!(
            input_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE)),
            Some(InputKey::Up),
            "a bare up is still the caret"
        );
        assert_eq!(
            input_key(KeyEvent::new(KeyCode::Up, KeyModifiers::SHIFT)),
            Some(InputKey::Up),
            "a shifted up is still the caret"
        );
    }

    /// The search chord is Ctrl+Shift+F, however the terminal reports
    /// it: a shifted 'f' with CONTROL, or an uppercase 'F' with
    /// CONTROL. A bare 'f' stays a letter that belongs in a draft.
    #[test]
    fn the_search_chord_is_ctrl_shift_f_and_a_bare_f_still_types() {
        assert_eq!(
            input_key(KeyEvent::new(
                KeyCode::Char('f'),
                KeyModifiers::CONTROL | KeyModifiers::SHIFT
            )),
            Some(InputKey::Search),
            "ctrl+shift+f is the search"
        );
        assert_eq!(
            input_key(KeyEvent::new(KeyCode::Char('F'), KeyModifiers::CONTROL)),
            Some(InputKey::Search),
            "a terminal that reports an uppercase F still means the search"
        );
        assert_eq!(
            input_key(KeyEvent::new(KeyCode::Char('f'), KeyModifiers::NONE)),
            Some(InputKey::Char('f')),
            "a bare f is still a letter"
        );
    }

    /// The palette chord is Ctrl+P; a bare 'p' stays a letter that
    /// belongs in a draft. Ctrl+P is unbound elsewhere on this surface,
    /// so the chord opens the command palette without stealing a key.
    #[test]
    fn the_palette_chord_is_ctrl_p_and_a_bare_p_still_types() {
        assert_eq!(
            input_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL)),
            Some(InputKey::ControlP),
            "ctrl+p is the command palette"
        );
        assert_eq!(
            input_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE)),
            Some(InputKey::Char('p')),
            "a bare p is still a letter"
        );
    }

    /// Navigation scrolls the transcript to the match: with real frame
    /// geometry (the driver's to measure), stepping the search caret
    /// moves the window to the hit's row. This is the driver-level half
    /// of the search contract — the session answers the keys, the
    /// driver owns the rows they scroll to.
    #[test]
    fn search_navigation_scrolls_the_transcript_to_the_match() {
        use crate::session::tests::{scratch, session};
        use crate::session::NullPump;
        let dir = scratch();
        let mut chat = session(&dir, None);
        let mut draw = |_: &SessionView| {};
        for i in 0..5 {
            chat.view.push_user(&format!("filler head {i}"));
        }
        chat.view.push_user("the zebra-marker appears here first");
        for i in 0..49 {
            chat.view.push_user(&format!("filler mid {i}"));
        }
        chat.view.push_user("the zebra-marker appears here second");
        for i in 0..5 {
            chat.view.push_user(&format!("filler tail {i}"));
        }
        // The driver measures the frame before it reads a key.
        let _ = eve_tui::layout::fit_scroll(&mut chat.view, Rect::new(0, 0, 80, 24));
        assert!(chat.view.max_scroll() > 0, "the transcript scrolls");
        assert_eq!(chat.view.scroll_offset(), 0, "stuck to the newest output");

        chat.handle_key_with_pump(InputKey::Search, &mut draw, &mut NullPump);
        for character in "zebra-marker".chars() {
            chat.handle_key_with_pump(InputKey::Char(character), &mut draw, &mut NullPump);
        }
        chat.handle_key_with_pump(InputKey::Enter, &mut draw, &mut NullPump);
        assert_eq!(chat.view.search().hits().len(), 2, "two matches");
        let at_first = chat.view.scroll_offset();
        assert!(
            at_first > 0,
            "the first match scrolled the transcript up: {at_first}"
        );

        chat.handle_key_with_pump(InputKey::Down, &mut draw, &mut NullPump);
        let at_second = chat.view.scroll_offset();
        assert!(
            at_second < at_first,
            "the second match moved the window: {at_first} -> {at_second}"
        );
    }

    /// The completion generator is reachable from the fullscreen
    /// surface without leaving it: typing `/completion zsh` opens the
    /// palette on the slash, filters it to the registry's completion
    /// row, and Enter dispatches the command — the generated script
    /// lands in the transcript and is drawn in a real frame, from the
    /// same renderers the argv surface uses.
    #[test]
    fn completion_zsh_dispatches_from_the_palette_and_draws_the_script() {
        use crate::session::tests::{scratch, session};
        use crate::session::NullPump;
        use ratatui::{backend::TestBackend, Terminal};
        let dir = scratch();
        let mut chat = session(&dir, None);
        let mut draw = |_: &SessionView| {};
        for character in "/completion zsh".chars() {
            chat.handle_key_with_pump(InputKey::Char(character), &mut draw, &mut NullPump);
        }
        assert!(chat.view.palette_is_open(), "the slash opened the palette");
        assert_eq!(
            chat.view
                .palette_selected()
                .map(|command| command.name.as_str()),
            Some("completion"),
            "the palette filtered to the registry's completion row"
        );
        chat.handle_key_with_pump(InputKey::Enter, &mut draw, &mut NullPump);
        assert!(!chat.view.palette_is_open(), "selecting closed the palette");

        // The script is drawn in a real frame: the transcript is
        // bottom-stuck, so the script's install tail is on screen.
        let backend = TestBackend::new(100, 24);
        let mut terminal = Terminal::new(backend).expect("test terminal opens");
        terminal
            .draw(|frame| {
                eve_tui::render::draw_in(
                    frame,
                    &chat.view,
                    frame.area(),
                    &eve_tui::styles::Roles::defaults(),
                );
            })
            .expect("frame draws");
        let buffer = terminal.backend().buffer();
        let text: String = (0..24)
            .map(|y| {
                (0..100)
                    .map(|x| buffer[(x, y)].symbol().to_string())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.contains("compdef _eve eve"),
            "the zsh script is drawn in the surface: {text}"
        );
    }
    /// The fullscreen surface draws a replayed call as a record of what
    /// ran, not as wire prose: no `call:` tag on the tool row, no `sys:`
    /// tag on the approval fact, and the rows still name the tool, its
    /// subject and the gate's verdict.
    #[test]
    fn replayed_tool_rows_render_without_wire_tags() {
        use ratatui::{backend::TestBackend, layout::Rect, Terminal};
        let dir = std::env::temp_dir().join(format!(
            "eve-replay-render-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("scratch dir");
        let session_id = crate::session::replay_parity_fixture(&dir);
        let mut view = eve_frontend::view::ChatView::new();
        crate::session::rebuild_view_from_journal(&mut view, &dir, &session_id).expect("rebuilds");
        let backend = TestBackend::new(100, 24);
        let mut terminal = Terminal::new(backend).expect("test terminal opens");
        terminal
            .draw(|frame| {
                eve_tui::render::draw_in(
                    frame,
                    &view,
                    Rect {
                        x: 0,
                        y: 0,
                        width: 100,
                        height: 24,
                    },
                    &eve_tui::styles::Roles::defaults(),
                );
            })
            .expect("frame draws");
        let buffer = terminal.backend().buffer();
        let text: String = (0..24)
            .map(|y| {
                (0..100)
                    .map(|x| buffer[(x, y)].symbol().to_string())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            !text.contains("call:"),
            "a replayed tool row is a record, not wire prose: {text}"
        );
        assert!(
            !text.contains("sys: [approval"),
            "a replayed approval is a fact, not machinery prose: {text}"
        );
        assert!(text.contains("fs/read"), "the row names the tool: {text}");
        assert!(
            text.contains("path=docs/roadmap.md"),
            "the row names what the call acted on: {text}"
        );
        assert!(
            text.contains("AllowedByAsk"),
            "the approval names the gate's verdict: {text}"
        );
    }
}
