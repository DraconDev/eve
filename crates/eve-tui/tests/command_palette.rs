//! Deterministic keyboard and render evidence for the generic command
//! palette. The palette is a pure view-model feature: no TTY, timing,
//! provider, or filesystem state participates in these checks.

use eve_tui::chat::{ChatView, CommandPalette, PaletteAction, PaletteCommand};
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Position;
use ratatui::Terminal;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::empty())
}

fn commands() -> Vec<PaletteCommand> {
    vec![
        PaletteCommand::new(
            "help",
            "",
            "show command help",
            "navigation",
            "both",
            "builtin",
            false,
        ),
        PaletteCommand::new(
            "model",
            "[id]",
            "show or switch the active model",
            "provider",
            "session",
            "builtin",
            false,
        ),
        PaletteCommand::new(
            "edit",
            "<path> :: <old> :: <new>",
            "preview and dispatch a file edit",
            "coding",
            "session",
            "approval",
            true,
        ),
    ]
}

fn row_text(terminal: &Terminal<TestBackend>, y: u16) -> String {
    let backend = terminal.backend();
    (0..backend.buffer().area.width)
        .map(|x| backend.buffer()[Position::new(x, y)].symbol())
        .collect::<String>()
        .trim_end()
        .to_string()
}

fn all_text(terminal: &Terminal<TestBackend>) -> String {
    (0..terminal.backend().buffer().area.height)
        .map(|y| row_text(terminal, y))
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn open_filter_select_and_dispatch_are_deterministic() {
    let mut palette = CommandPalette::new(commands());
    assert_eq!(
        palette.handle_key(key(KeyCode::Char('x'))),
        PaletteAction::Ignored
    );
    palette.open();
    assert!(palette.is_open());
    for c in "mode".chars() {
        assert_eq!(
            palette.handle_key(key(KeyCode::Char(c))),
            PaletteAction::Updated
        );
    }
    assert_eq!(palette.query(), "mode");
    assert_eq!(palette.filtered().len(), 1);
    assert_eq!(
        palette.selected().map(|command| command.name.as_str()),
        Some("model")
    );
    assert_eq!(
        palette.handle_key(key(KeyCode::Enter)),
        PaletteAction::Dispatch("/model".to_string())
    );
    assert!(!palette.is_open());
    assert_eq!(palette.query(), "");
}

#[test]
fn typed_arguments_survive_and_unknown_text_reaches_the_host_resolver() {
    let mut palette = CommandPalette::new(commands());
    palette.open();
    for c in "model gpt-test".chars() {
        palette.handle_key(key(KeyCode::Char(c)));
    }
    assert_eq!(palette.filtered().len(), 1);
    assert_eq!(
        palette.handle_key(key(KeyCode::Enter)),
        PaletteAction::Dispatch("/model gpt-test".to_string())
    );

    palette.open();
    for c in "no-such-command".chars() {
        palette.handle_key(key(KeyCode::Char(c)));
    }
    assert!(palette.filtered().is_empty());
    assert_eq!(
        palette.handle_key(key(KeyCode::Enter)),
        PaletteAction::Dispatch("/no-such-command".to_string())
    );
    assert!(!palette.is_open());

    let exact = vec![
        PaletteCommand::new(
            "policy",
            "[allow|ask|deny]",
            "set approval policy",
            "trust/policy",
            "session",
            "approval",
            true,
        ),
        PaletteCommand::new(
            "trust",
            "[always|never|forget]",
            "set project trust",
            "trust/policy",
            "session",
            "project",
            true,
        ),
    ];
    let mut exact = CommandPalette::new(exact);
    exact.open();
    for c in "trust never".chars() {
        exact.handle_key(key(KeyCode::Char(c)));
    }
    assert_eq!(
        exact.selected().map(|command| command.name.as_str()),
        Some("trust"),
        "an exact command name wins over category/summary matches once arguments are present"
    );
    assert_eq!(
        exact.handle_key(key(KeyCode::Enter)),
        PaletteAction::Dispatch("/trust never".to_string())
    );
}

#[test]
fn arrows_wrap_empty_query_is_safe_and_escape_never_dispatches() {
    let mut palette = CommandPalette::new(commands());
    palette.open();
    assert_eq!(palette.handle_key(key(KeyCode::Up)), PaletteAction::Updated);
    assert_eq!(
        palette.selected().map(|command| command.name.as_str()),
        Some("edit")
    );
    assert_eq!(
        palette.handle_key(key(KeyCode::Down)),
        PaletteAction::Updated
    );
    assert_eq!(
        palette.selected().map(|command| command.name.as_str()),
        Some("help")
    );
    for c in "no-such-command".chars() {
        palette.handle_key(key(KeyCode::Char(c)));
    }
    assert!(palette.filtered().is_empty());
    assert_eq!(palette.selected(), None);
    assert_eq!(
        palette.handle_key(key(KeyCode::Enter)),
        PaletteAction::Dispatch("/no-such-command".to_string())
    );
    assert!(!palette.is_open());
    palette.open();
    assert_eq!(
        palette.handle_key(key(KeyCode::Enter)),
        PaletteAction::Dispatch("/help".to_string())
    );
    palette.open();
    assert_eq!(palette.handle_key(key(KeyCode::Esc)), PaletteAction::Close);
    assert!(!palette.is_open());
}

#[test]
fn palette_window_keeps_the_selected_command_visible() {
    let many = (0..12)
        .map(|index| {
            PaletteCommand::new(
                format!("command-{index:02}"),
                "",
                "test command",
                "test",
                "session",
                "builtin",
                false,
            )
        })
        .collect();
    let mut view = ChatView::new();
    view.set_palette_commands(many);
    view.open_palette();
    for _ in 0..11 {
        view.handle_palette_key(key(KeyCode::Down));
    }
    let mut terminal = Terminal::new(TestBackend::new(100, 14)).expect("test terminal");
    terminal.draw(|frame| view.render(frame)).expect("renders");
    let text = all_text(&terminal);
    assert!(text.contains("› /command-11"), "{text}");
    assert!(!text.contains("› /command-00"), "{text}");
}

#[test]
fn palette_renders_markers_without_hiding_the_prompt() {
    let mut view = ChatView::new();
    view.set_palette_commands(commands());
    view.open_palette();
    let mut terminal = Terminal::new(TestBackend::new(100, 14)).expect("test terminal");
    terminal
        .draw(|frame| view.render(frame))
        .expect("palette renders");
    let text = all_text(&terminal);
    assert!(text.contains("commands · type to filter"), "{text}");
    assert!(text.contains("› /help"), "{text}");
    assert!(text.contains("/model [id]"), "{text}");
    assert!(text.contains("destructive"), "{text}");
    assert!(text.contains("┌prompt"), "{text}");

    for c in "edit".chars() {
        view.handle_palette_key(key(KeyCode::Char(c)));
    }
    let mut terminal = Terminal::new(TestBackend::new(100, 14)).expect("test terminal");
    terminal
        .draw(|frame| view.render(frame))
        .expect("filtered palette renders");
    let text = all_text(&terminal);
    assert!(text.contains("commands · /edit"), "{text}");
    assert!(!text.contains("› /help"), "{text}");
    assert!(text.contains("/edit <path> :: <old> :: <new>"), "{text}");
}

#[test]
fn chat_view_forwards_palette_keys_only_while_open() {
    let mut view = ChatView::new();
    view.set_palette_commands(commands());
    assert_eq!(
        view.handle_palette_key(key(KeyCode::Char('e'))),
        PaletteAction::Ignored
    );
    view.open_palette();
    assert_eq!(
        view.handle_palette_key(key(KeyCode::Char('e'))),
        PaletteAction::Updated
    );
    assert_eq!(view.palette_query(), "e");
    view.close_palette();
    assert!(!view.palette_is_open());
}
