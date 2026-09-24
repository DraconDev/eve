//! Render-backend tests: the same `ChatView::render` through
//! `TestBackend` at several areas. No TTY, no sleeps, no wall clock.

use eve_frontend::FrontendEvent;
use eve_tui::chat::{cursor_xy, ChatView, Role, StatusSnapshot, ToolStatus};
use eve_tui::term::TerminalGuard;
use ratatui::backend::TestBackend;
use ratatui::layout::Position;
use ratatui::Terminal;

fn terminal(w: u16, h: u16) -> Terminal<TestBackend> {
    Terminal::new(TestBackend::new(w, h)).unwrap()
}

/// Full text of buffer row `y`, trailing blanks trimmed. Wide-char
/// continuation cells read back as blank cells, matching terminal
/// reality (the second cell of a wide char IS blank on screen).
fn row_text(terminal: &Terminal<TestBackend>, y: u16) -> String {
    let backend = terminal.backend();
    let mut text = String::new();
    for x in 0..backend.buffer().area.width {
        let symbol = backend.buffer()[Position::new(x, y)].symbol();
        if !symbol.is_empty() {
            text.push_str(symbol);
        }
    }
    text.trim_end().to_string()
}

/// Assert a bordered content row: `prefix` with a blank continuation
/// cell after every wide char (exactly what the buffer holds),
/// then only blanks up to the right border.
fn assert_row(row: &str, prefix: &str) {
    use unicode_width::UnicodeWidthChar;
    let mut expanded = String::new();
    for c in prefix.chars() {
        expanded.push(c);
        if UnicodeWidthChar::width(c).unwrap_or(0) == 2 {
            expanded.push(' ');
        }
    }
    assert!(row.starts_with(&expanded), "row prefix");
    let rest = &row[expanded.len()..];
    let padding = rest.strip_suffix('│').expect("row right border");
    assert!(padding.chars().all(|c| c == ' '), "row padding");
}

fn row_raw(terminal: &Terminal<TestBackend>, y: u16) -> String {
    let backend = terminal.backend();
    let mut text = String::new();
    for x in 0..backend.buffer().area.width {
        let symbol = backend.buffer()[Position::new(x, y)].symbol();
        if !symbol.is_empty() {
            text.push_str(symbol);
        }
    }
    text
}

fn all_text(terminal: &Terminal<TestBackend>) -> Vec<String> {
    let h = terminal.backend().buffer().area.height;
    (0..h).map(|y| row_text(terminal, y)).collect()
}

fn draw(view: &ChatView, w: u16, h: u16) -> Terminal<TestBackend> {
    let mut terminal = terminal(w, h);
    terminal
        .draw(|frame| view.render(frame))
        .expect("render never fails");
    terminal
}

#[test]
fn empty_transcript_still_shows_input_chrome() {
    let view = ChatView::new();
    let terminal = draw(&view, 24, 10);
    let rows = all_text(&terminal);
    assert!(rows[0..7].iter().all(|row| row.is_empty()));
    assert_eq!(rows[7], "┌prompt────────────────┐");
    assert_eq!(rows[8], "│                      │");
    assert_eq!(rows[9], "└──────────────────────┘");
}

#[test]
fn status_snapshot_renders_compact_session_state() {
    let mut view = ChatView::new();
    view.set_status(StatusSnapshot {
        loadout: "coding".to_string(),
        provider: "openai".to_string(),
        model: "gpt-test".to_string(),
        trust: "undecided".to_string(),
        policy: "allow+destructive-ask".to_string(),
        phase: "idle".to_string(),
        status: "ready".to_string(),
        hints: "/ for commands".to_string(),
    });
    let terminal = draw(&view, 220, 10);
    let rows = all_text(&terminal);
    assert!(rows.iter().any(|row| row.contains("loadout=coding")));
    assert!(rows.iter().any(|row| row.contains("provider=openai")));
    assert!(rows.iter().any(|row| row.contains("model=gpt-test")));
    assert!(rows.iter().any(|row| row.contains("trust=undecided")));
    assert!(rows
        .iter()
        .any(|row| row.contains("policy=allow+destructive-ask")));
    assert!(rows.iter().any(|row| row.contains("phase=idle")));
    assert!(rows.iter().any(|row| row.contains("status=ready")));
    assert!(rows.iter().any(|row| row.contains("/ for commands")));
    let copy = view.copy_text();
    assert!(copy.contains("status: loadout=coding"));
}

#[test]
fn streamed_chunks_extend_one_assistant_line() {
    let mut view = ChatView::new();
    view.push_user("hi");
    view.begin_assistant();
    view.append_chunk("hel");
    view.append_chunk("lo");
    assert_eq!(view.lines().len(), 2);
    assert_eq!(view.lines()[1].role, Role::Assistant);
    assert_eq!(view.lines()[1].text, "hello");
    let terminal = draw(&view, 30, 10);
    let rows = all_text(&terminal);
    assert_eq!(rows[0], "you: hi");
    assert_eq!(rows[1], "eve: hello");
}

#[test]
fn tool_strip_lists_pinned_status_tokens() {
    let mut view = ChatView::new();
    view.push_user("run it");
    view.set_tool("shell", ToolStatus::Running);
    view.set_tool("fetch", ToolStatus::Done);
    view.set_tool("boom", ToolStatus::Failed);
    view.set_tool("queued", ToolStatus::Pending);
    let terminal = draw(&view, 30, 12);
    let rows = all_text(&terminal);
    assert_eq!(rows[0], "you: run it");
    assert_eq!(rows[3], "┌tools───────────────────────┐");
    assert_row(&row_raw(&terminal, 4), "│shell running");
    assert_row(&row_raw(&terminal, 5), "│fetch done");
    assert_row(&row_raw(&terminal, 6), "│boom failed");
    assert_row(&row_raw(&terminal, 7), "│queued pending");
    assert_eq!(rows[8], "└────────────────────────────┘");
    // Upsert by name keeps one row per call.
    view.set_tool("shell", ToolStatus::Done);
    assert_eq!(view.tools().len(), 4);
    assert_eq!(view.tools()[0].status, ToolStatus::Done);
}

#[test]
fn error_and_cancel_banners_render_and_clear() {
    let mut view = ChatView::new();
    view.show_error("disk vanished");
    let terminal = draw(&view, 30, 10);
    assert_eq!(row_text(&terminal, 6), "error: disk vanished");
    view.show_cancelled("at user request");
    let terminal = draw(&view, 30, 10);
    assert_eq!(row_text(&terminal, 6), "cancelled at user request");
    view.clear_banner();
    assert_eq!(view.banner(), None);
    let terminal = draw(&view, 30, 10);
    assert!(row_text(&terminal, 6).is_empty());
}

#[test]
fn resize_keeps_input_visible_and_reflows_transcript() {
    let mut view = ChatView::new();
    for n in 1..=30 {
        view.push_user(&format!("line {n}"));
    }
    for (w, h) in [(80u16, 24u16), (30, 10), (80, 8), (20, 6)] {
        let terminal = draw(&view, w, h);
        let rows = all_text(&terminal);
        // Input box survives every size; the transcript yields first.
        assert!(
            rows.iter().any(|row| row.contains("prompt")),
            "input lost at {w}x{h}"
        );
        // Pinned to the latest line at every size.
        assert!(
            rows.iter().any(|row| row.contains("line 30")),
            "latest line lost at {w}x{h}"
        );
    }
}

#[test]
fn unicode_widths_wrap_and_place_the_cursor() {
    // Cursor math is pure: ASCII 1 cell, CJK/emoji 2 cells each.
    assert_eq!(cursor_xy(20, "ab中", 3), (4, 0));
    assert_eq!(cursor_xy(20, "a🙂b", 2), (3, 0));
    assert_eq!(cursor_xy(20, "", 0), (0, 0));
    assert_eq!(cursor_xy(4, "abcdef", 6), (2, 1));
    // Combining marks add no cells.
    assert_eq!(cursor_xy(20, "e\u{301}", 2), (1, 0));

    let mut view = ChatView::new();
    view.push_user("中🙂e\u{301}");
    let terminal = draw(&view, 20, 8);
    let rows = all_text(&terminal);
    // Wide chars round-trip with a blank continuation cell each —
    // exactly what a real terminal shows in the second cell.
    assert_eq!(rows[0], "you: 中 🙂 e\u{301}");
    // Draft with a wide char: cursor sits after its two cells.
    for _ in "ab中".chars() {
        view.insert_char('x');
    }
    view.take_input();
    view.insert_char('a');
    view.insert_char('b');
    view.insert_char('中');
    assert_eq!(view.cursor(), 3);
    let terminal = draw(&view, 20, 8);
    assert_row(&row_raw(&terminal, 6), "│ab中");
}

#[test]
fn overlong_lines_wrap_and_long_drafts_grow_the_input() {
    let mut view = ChatView::new();
    view.push_user(&"x".repeat(100));
    // 30-wide word-wrap: "you: " holds row 0, the unbreakable run
    // takes rows 1..5 (all visible in the 7-row transcript area).
    let terminal = draw(&view, 30, 10);
    let rows = all_text(&terminal);
    assert_eq!(rows[0], "you:");
    assert!(rows[1].chars().all(|c| c == 'x'));
    assert!(rows[2].chars().all(|c| c == 'x'));
    assert!(rows[3].starts_with('x'));

    // A draft wider than the box wraps inside a grown input region:
    // 20-wide inner 18, 40 chars = 3 rows, box = 5 high at rows 5..10.
    let mut view = ChatView::new();
    for _ in 0..40 {
        view.insert_char('a');
    }
    let mut terminal = draw(&view, 20, 10);
    let rows = all_text(&terminal);
    assert_eq!(rows[5], "┌prompt────────────┐");
    assert_eq!(rows[6], "│aaaaaaaaaaaaaaaaaa│");
    assert_eq!(rows[9], "└──────────────────┘");
    // Cursor sits on the last draft cell, second wrapped row.
    terminal
        .backend_mut()
        .assert_cursor_position(Position::new(5, 8));
}

#[test]
fn full_wrapping_transcript_keeps_latest_visible() {
    let mut view = ChatView::new();
    // 10 lines of 45 cells at 30-wide = 3 rows each = 30 rows in a
    // 7-row transcript area: the offset must address exact rows so
    // the latest line survives (oldest rows scroll out, never blanks).
    for n in 1..=10u32 {
        view.push_user(&format!("L{n:02} {}", "y".repeat(36)));
    }
    let terminal = draw(&view, 30, 10);
    let rows = all_text(&terminal);
    // Latest line's tail occupies the last transcript row; no blank
    // gap sits between content and the input box.
    assert!(rows[6].chars().all(|c| c == 'y'));
    assert!(rows[5].chars().all(|c| c == 'y'));
    assert!(!rows[0].is_empty());
    // Oldest lines scrolled out exactly.
    assert!(!rows.iter().any(|row| row.contains("L01")));
    assert!(rows.iter().any(|row| row.contains("L10")));
}

#[test]
fn spaced_draft_grows_box_and_keeps_every_word() {
    let mut view = ChatView::new();
    for word in ["aa", "bb", "cc", "dd", "ee", "ff", "gg", "hh"] {
        for c in word.chars() {
            view.insert_char(c);
        }
        view.insert_char(' ');
    }
    // 20-wide inner 18: words pack six to row one ("aa .. ff "),
    // "gg hh " fills row two, so the box grows to 4 high at rows 6..10.
    let mut terminal = draw(&view, 20, 10);
    let rows = all_text(&terminal);
    assert_eq!(rows[6], "┌prompt────────────┐");
    for word in ["aa", "bb", "cc", "dd", "ee", "ff", "gg", "hh"] {
        assert!(
            rows[7..9].iter().any(|row| row.contains(word)),
            "word {word} visible"
        );
    }
    // Cursor rests after the trailing space on the second draft row.
    terminal
        .backend_mut()
        .assert_cursor_position(Position::new(7, 8));
}

#[test]
fn narrower_than_tag_never_panics() {
    let mut view = ChatView::new();
    view.push_user("hi");
    view.set_tool("shell", ToolStatus::Running);
    view.show_error("boom");
    // Width 4 < 5-cell tag: tag wraps, continuation pieces inside the
    // tag carry no text and must skip, not slice backwards.
    for (w, h) in [(4u16, 12u16), (2, 12), (1, 8)] {
        let terminal = draw(&view, w, h);
        let rows = all_text(&terminal);
        // A 4-wide box cannot show its 6-char title: borders prove
        // the input region survived instead.
        assert!(
            rows.iter()
                .any(|row| row.contains('┌') || row.contains('│')),
            "input lost at {w}x{h}"
        );
    }
}

#[test]
fn squeezed_tool_strip_shows_borders_not_half_rows() {
    let mut view = ChatView::new();
    view.set_tool("shell", ToolStatus::Running);
    view.show_error("boom");
    // 30x6: input 3 + banner 1 leave 2 for tools → border-only box.
    let terminal = draw(&view, 30, 6);
    let rows = all_text(&terminal);
    assert_eq!(rows[0], "┌tools───────────────────────┐");
    assert_eq!(rows[1], "└────────────────────────────┘");
    assert_eq!(rows[2], "error: boom");
    assert!(rows[3].contains("prompt"));
}

#[test]
fn scrollback_holds_until_new_output_resticks() {
    let mut view = ChatView::new();
    for n in 1..=20 {
        view.push_user(&format!("line {n}"));
    }
    view.scroll_up(100);
    let terminal = draw(&view, 30, 10);
    let rows = all_text(&terminal);
    assert!(
        rows.iter().any(|row| row.contains("line 1")),
        "scrolled view must reach the top"
    );
    assert!(
        !rows.iter().any(|row| row.contains("line 20")),
        "scrolled view must hide the bottom"
    );
    view.scroll_down(100);
    let terminal = draw(&view, 30, 10);
    let rows = all_text(&terminal);
    assert!(rows.iter().any(|row| row.contains("line 20")));
    // New output re-sticks even a scrolled view.
    view.scroll_up(100);
    view.push_user("line 21");
    let terminal = draw(&view, 30, 10);
    let rows = all_text(&terminal);
    assert!(rows.iter().any(|row| row.contains("line 21")));
}

#[test]
fn input_editing_is_char_indexed() {
    let mut view = ChatView::new();
    for c in "a中b".chars() {
        view.insert_char(c);
    }
    assert_eq!(view.cursor(), 3);
    view.move_left();
    view.backspace();
    assert_eq!(view.input(), "ab");
    assert_eq!(view.cursor(), 1);
    view.move_home();
    view.insert_char('Z');
    assert_eq!(view.input(), "Zab");
    view.move_end();
    assert_eq!(view.cursor(), 3);
    view.move_right();
    assert_eq!(view.cursor(), 3);
    // Backspace at home is a no-op, never a panic.
    view.move_home();
    view.backspace();
    assert_eq!(view.input(), "Zab");
    assert_eq!(view.take_input(), "Zab");
    assert_eq!(view.input(), "");
    assert_eq!(view.cursor(), 0);
}

#[test]
fn contract_events_project_onto_the_view() {
    let mut view = ChatView::new();
    let message = FrontendEvent {
        sequence: 1,
        kind: "message",
        call: None,
        payload: b"hello".to_vec(),
    };
    let admitted = FrontendEvent {
        sequence: 2,
        kind: "call-admitted",
        call: Some("c-1".to_string()),
        payload: Vec::new(),
    };
    let settled = FrontendEvent {
        sequence: 3,
        kind: "call-settled",
        call: Some("c-1".to_string()),
        payload: Vec::new(),
    };
    let tail = FrontendEvent {
        sequence: 0,
        kind: "recovered-tail",
        call: None,
        payload: b"dropped=9".to_vec(),
    };
    view.apply_event(&message);
    view.apply_event(&admitted);
    view.apply_event(&settled);
    view.apply_event(&tail);
    assert_eq!(view.lines().len(), 2);
    assert_eq!(view.lines()[0].text, "hello");
    assert!(view.lines()[1].text.contains("dropped=9"));
    assert_eq!(
        view.tools(),
        &[eve_tui::chat::ToolRow {
            name: "c-1".to_string(),
            status: ToolStatus::Done,
        }]
    );
}

#[test]
fn guard_restores_exactly_once_and_never_on_failed_setup() {
    use std::sync::{Arc, Mutex};
    let calls = Arc::new(Mutex::new(Vec::new()));
    {
        let teardown_calls = calls.clone();
        let guard = TerminalGuard::enter(
            || Ok(()),
            move || teardown_calls.lock().unwrap().push("down"),
        )
        .expect("setup works");
        assert!(calls.lock().unwrap().is_empty());
        drop(guard);
    }
    assert_eq!(calls.lock().unwrap().as_slice(), ["down"]);

    // Failed setup: no guard, teardown never runs, error surfaces.
    let calls = Arc::new(Mutex::new(Vec::new()));
    let teardown_calls = calls.clone();
    let result = TerminalGuard::enter(
        || Err(std::io::Error::other("no tty")),
        move || teardown_calls.lock().unwrap().push("down"),
    );
    assert!(result.is_err());
    assert!(calls.lock().unwrap().is_empty());
}

#[test]
fn markdown_subset_renders_on_assistant_lines() {
    use ratatui::style::{Color, Modifier};
    let mut view = ChatView::new();
    view.begin_assistant();
    view.append_chunk("# Title\nsay **bold** and *ital* plus `code`\n- item\n> quoted");
    let terminal = draw(&view, 40, 12);
    let rows = all_text(&terminal);
    assert_eq!(rows[0], "eve: Title");
    assert_eq!(rows[1], "say bold and ital plus code");
    assert_eq!(rows[2], "- item");
    assert_eq!(rows[3], "> quoted");
    // Heading run is bold magenta; tag keeps the role color.
    let cell = &terminal.backend().buffer()[Position::new(5, 0)];
    assert!(cell.modifier.contains(Modifier::BOLD));
    assert_eq!(cell.fg, Color::Magenta);
    // Code run is yellow; surrounding text is default.
    let code_x = rows[1].find("code").unwrap() as u16;
    assert_eq!(
        terminal.backend().buffer()[Position::new(code_x, 1)].fg,
        Color::Yellow
    );
    assert_eq!(
        terminal.backend().buffer()[Position::new(0, 1)].fg,
        Color::Reset
    );
    // Bold run carries the modifier.
    let bold_x = rows[1].find("bold").unwrap() as u16;
    assert!(terminal.backend().buffer()[Position::new(bold_x, 1)]
        .modifier
        .contains(Modifier::BOLD));
}

#[test]
fn markdown_unclosed_markers_and_fences_stay_literal() {
    let mut view = ChatView::new();
    view.begin_assistant();
    view.append_chunk("tail **oops and `code and *ital\n```\nraw **x**\n```\ndone");
    let terminal = draw(&view, 40, 12);
    let rows = all_text(&terminal);
    assert_eq!(rows[0], "eve: tail **oops and `code and *ital");
    // Fence markers vanish; fenced content renders literally.
    assert_eq!(rows[1], "raw **x**");
    assert_eq!(rows[2], "done");
    assert!(!rows.iter().any(|row| row.contains("```")));
}

#[test]
fn markdown_never_touches_user_or_system_lines() {
    let mut view = ChatView::new();
    view.push_user("run **this** and `that`");
    let terminal = draw(&view, 40, 10);
    let rows = all_text(&terminal);
    assert_eq!(rows[0], "you: run **this** and `that`");
}

#[test]
fn long_transcript_windows_to_exact_rows() {
    let mut view = ChatView::new();
    for n in 1..=20_000u32 {
        view.push_user(&format!("line {n}"));
    }
    // Counting never builds styled rows: one row per short line.
    assert_eq!(view.transcript_rows(30), 20_000);
    // Pinned: the latest line survives, the oldest scrolls out.
    let terminal = draw(&view, 30, 10);
    let rows = all_text(&terminal);
    assert!(rows.iter().any(|row| row.contains("line 20000")));
    assert!(!rows.iter().any(|row| row.contains("line 1 ")));
    // A mid-transcript window addresses exact rows: 7-row area,
    // offset = 20000 - 7 - 100 lands on lines 19894..=19900.
    view.scroll_up(100);
    let terminal = draw(&view, 30, 10);
    let rows = all_text(&terminal);
    assert!(rows.iter().any(|row| row.contains("line 19894")));
    assert!(rows.iter().any(|row| row.contains("line 19900")));
    assert!(!rows.iter().any(|row| row.contains("line 20000")));
    // The very top stays reachable: clamped scrollback shows line 1.
    view.scroll_up(u16::MAX);
    let terminal = draw(&view, 30, 10);
    let rows = all_text(&terminal);
    assert!(rows.iter().any(|row| row.contains("line 1")));
    assert!(!rows.iter().any(|row| row.contains("line 20000")));
}

#[test]
fn streaming_growth_recounts_without_rebuild_drift() {
    let mut view = ChatView::new();
    view.push_user("before");
    view.begin_assistant();
    assert_eq!(view.transcript_rows(30), 2);
    // "eve: " + 40 cells at 30-wide: the tag owns row one, the
    // unbreakable run takes two more. Total 1 + 3 = 4.
    view.append_chunk(&"z".repeat(40));
    assert_eq!(view.transcript_rows(30), 4);
    let terminal = draw(&view, 30, 10);
    let rows = all_text(&terminal);
    assert!(rows.iter().any(|row| row.contains("before")));
    assert!(rows[2].chars().all(|c| c == 'z'));
}

#[test]
fn keyboard_and_wheel_navigate_without_a_tty() {
    use ratatui::crossterm::event::{
        Event, KeyCode, KeyEvent, KeyModifiers, MouseEvent, MouseEventKind,
    };
    fn key(code: KeyCode) -> Event {
        Event::Key(KeyEvent::new(code, KeyModifiers::NONE))
    }
    fn wheel(kind: MouseEventKind) -> Event {
        Event::Mouse(MouseEvent {
            kind,
            column: 0,
            row: 0,
            modifiers: KeyModifiers::NONE,
        })
    }
    let mut view = ChatView::new();
    for n in 1..=50 {
        view.push_user(&format!("line {n}"));
    }
    // Arrows step one row; paging steps the viewport height.
    assert!(view.handle_event(&key(KeyCode::Up), 7));
    assert!(view.handle_event(&key(KeyCode::Down), 7));
    assert!(view.handle_event(&key(KeyCode::PageUp), 7));
    let terminal = draw(&view, 30, 10);
    let rows = all_text(&terminal);
    assert!(!rows.iter().any(|row| row.contains("line 50")));
    assert!(view.handle_event(&key(KeyCode::PageDown), 7));
    assert!(view.handle_event(&key(KeyCode::Up), 7));
    // End re-sticks; a second End reports no change (no redraw).
    assert!(view.handle_event(&key(KeyCode::End), 7));
    assert!(!view.handle_event(&key(KeyCode::End), 7));
    let terminal = draw(&view, 30, 10);
    assert!(all_text(&terminal)
        .iter()
        .any(|row| row.contains("line 50")));
    // Wheel scrolls three rows per notch.
    assert!(view.handle_event(&wheel(MouseEventKind::ScrollUp), 7));
    let terminal = draw(&view, 30, 10);
    assert!(!all_text(&terminal)
        .iter()
        .any(|row| row.contains("line 50")));
    assert!(view.handle_event(&wheel(MouseEventKind::ScrollDown), 7));
    // Bare letters are text input, not navigation shortcuts.
    assert!(!view.handle_event(&key(KeyCode::Char('g')), 7));
    view.insert_char('g');
    assert_eq!(view.input(), "g");
    view.take_input();
    assert!(!view.handle_event(&key(KeyCode::Char('j')), 7));
    assert!(!view.handle_event(&key(KeyCode::Char('k')), 7));
    // Anything else is a no-op: no redraw scheduled.
    assert!(!view.handle_event(&key(KeyCode::Enter), 7));
    assert!(!view.handle_event(&key(KeyCode::Char('q')), 7));
    assert!(!view.handle_event(&wheel(MouseEventKind::Moved), 7));
}

#[test]
fn permission_prompt_renders_clear_and_yields_to_input() {
    let mut view = ChatView::new();
    view.push_user("do it");
    view.show_permission("shell", "rm -rf /tmp/x");
    assert!(view.permission().is_some());
    let terminal = draw(&view, 40, 10);
    let rows = all_text(&terminal);
    // The ask wraps to two rows with the hint first; detail may
    // continue on the second row, never clipped here.
    assert!(
        rows.iter().any(|row| row.contains("y allow / n deny")),
        "hint visible: {rows:?}"
    );
    assert!(
        rows.iter().any(|row| row.contains("/tmp/x?")),
        "prompt visible: {rows:?}"
    );
    // A second prompt replaces the first; clearing removes it.
    view.show_permission("fetch", "https://example.invalid");
    let terminal = draw(&view, 40, 10);
    assert!(all_text(&terminal)
        .iter()
        .any(|row| row.contains("allow fetch")));
    view.clear_permission();
    assert_eq!(view.permission(), None);
    let terminal = draw(&view, 40, 10);
    assert!(!all_text(&terminal).iter().any(|row| row.contains("allow ")));
    // Under pressure the input box still survives above the prompt.
    view.show_permission("shell", "rm -rf /tmp/x");
    let terminal = draw(&view, 40, 6);
    assert!(
        all_text(&terminal).iter().any(|row| row.contains("prompt")),
        "input lost under permission pressure"
    );
}

#[test]
fn copy_text_is_plain_ordered_and_complete() {
    let mut view = ChatView::new();
    view.push_user("run **this**");
    view.begin_assistant();
    view.append_chunk("did **that**");
    view.set_tool("shell", ToolStatus::Done);
    view.show_error("disk vanished");
    view.show_permission("shell", "retry");
    assert_eq!(
        view.copy_text(),
        "you: run **this**\neve: did **that**\ntools:\nshell done\nerror: disk vanished\ny allow / n deny: allow shell retry?\n"
    );
}

#[test]
fn headless_parity_events_project_losslessly_in_order() {
    // The same contract kinds the headless TranscriptReducer folds
    // (message, call-admitted, call-settled, usage, custom) plus the
    // view's gap/unknown wordings: every payload lands in copy_text in
    // consumed order, nothing dropped or reordered.
    let mut view = ChatView::new();
    for (sequence, kind, call, payload) in [
        (1u64, "message", None, "hello **world**"),
        (2, "call-admitted", Some("c-1"), ""),
        (3, "call-settled", Some("c-1"), ""),
        (4, "usage", None, "tokens=7"),
        (5, "custom", None, "note=7"),
        (0, "recovered-tail", None, "dropped=9"),
        (6, "future-kind", None, "zzz"),
    ] {
        view.apply_event(&FrontendEvent {
            sequence,
            kind,
            call: call.map(str::to_string),
            payload: payload.as_bytes().to_vec(),
        });
    }
    let copied = view.copy_text();
    let (hello, usage, note, gap, unknown) = (
        copied.find("hello **world**").unwrap(),
        copied.find("usage: tokens=7").unwrap(),
        copied.find("custom: note=7").unwrap(),
        copied.find("recovered history gap (dropped=9)").unwrap(),
        copied.find("unknown kind future-kind: zzz").unwrap(),
    );
    assert!(hello < usage && usage < note && note < gap && gap < unknown);
    assert!(copied.contains("tools:\nc-1 done\n"));
}

#[test]
fn everything_combined_survives_resize_and_unicode() {
    let mut view = ChatView::new();
    view.push_user("中 test **x**");
    view.begin_assistant();
    view.append_chunk(
        "# 見出し **bold** and `コード` plus a very long tail word "
            .to_string()
            .as_str(),
    );
    view.append_chunk(&"y".repeat(60));
    view.set_tool("shell", ToolStatus::Running);
    view.show_error("boom");
    view.show_permission("shell", "run it?");
    for (w, h) in [
        (80u16, 24u16),
        (40, 12),
        (30, 10),
        (20, 8),
        (10, 8),
        (4, 12),
    ] {
        let terminal = draw(&view, w, h);
        let rows = all_text(&terminal);
        // Input chrome is never sacrificed at any size; boxes too
        // narrow for their title still show borders.
        if w >= 10 {
            assert!(
                rows.iter().any(|row| row.contains("prompt")),
                "input lost at {w}x{h}"
            );
        } else {
            assert!(
                rows.iter()
                    .any(|row| row.contains('┌') || row.contains('│')),
                "input lost at {w}x{h}"
            );
        }
        // Wide chars survive markdown cleaning un-split (each wide
        // cell reads back followed by its blank continuation cell).
        // Single-row transcript areas cannot show two lines at once;
        // check the scrolled heading where the window fits it.
        if w >= 30 && h >= 12 {
            view.scroll_up(u16::MAX);
            let terminal = draw(&view, w, h);
            let rows = all_text(&terminal);
            assert!(
                rows.iter()
                    .any(|row| row.contains("見") && row.contains("し")),
                "heading lost at {w}x{h}: {rows:?}"
            );
            view.stick_to_bottom();
        }
    }
}

#[test]
fn each_streamed_fragment_renders_progressively() {
    // Visible-tokens proof (EVE-53): every SSE fragment gets its own
    // render with strictly growing assistant text — no buffering to
    // a single end-of-turn paint.
    let mut view = ChatView::new();
    view.push_user("hi");
    view.begin_assistant();
    let mut painted = Vec::new();
    for fragment in ["Hello, ", "live ", "world"] {
        view.append_chunk(fragment);
        let terminal = draw(&view, 30, 10);
        painted.push(all_text(&terminal)[1].clone());
    }
    assert_eq!(
        painted,
        vec![
            "eve: Hello,".to_string(),
            "eve: Hello, live".to_string(),
            "eve: Hello, live world".to_string(),
        ]
    );
}

#[test]
fn restart_assistant_clears_partial_line_without_dropping_it() {
    let mut view = ChatView::new();
    view.push_user("hi");
    view.begin_assistant();
    view.append_chunk("half-");
    view.restart_assistant();
    assert_eq!(view.lines().len(), 2);
    assert_eq!(view.lines()[1].text, "");
    view.append_chunk("whole");
    assert_eq!(view.lines()[1].text, "whole");
    // No-op when the last line is not an assistant line.
    view.push_user("again");
    view.restart_assistant();
    assert_eq!(view.lines().len(), 3);
}

#[test]
fn user_note_custom_projects_as_user_line() {
    let mut view = ChatView::new();
    let mut payload = eve_loop::USER_NOTE_SCHEMA.as_bytes().to_vec();
    payload.extend_from_slice(b"\nhello resumed");
    view.apply_event(&FrontendEvent {
        sequence: 1,
        kind: "custom",
        call: None,
        payload,
    });
    assert_eq!(view.lines().len(), 1);
    assert_eq!(view.lines()[0].role, Role::User);
    assert_eq!(view.lines()[0].text, "hello resumed");
}

#[test]
fn non_note_customs_stay_system_lines() {
    let mut view = ChatView::new();
    view.apply_event(&FrontendEvent {
        sequence: 1,
        kind: "custom",
        call: None,
        payload: format!("{}\n{{}}", eve_loop::TURN_MARKER_SCHEMA).into_bytes(),
    });
    // Schema prefix without the newline separator is not a note.
    view.apply_event(&FrontendEvent {
        sequence: 2,
        kind: "custom",
        call: None,
        payload: eve_loop::USER_NOTE_SCHEMA.as_bytes().to_vec(),
    });
    assert_eq!(view.lines().len(), 2);
    assert!(view.lines()[0].text.starts_with("custom: "));
    assert!(view.lines()[1].text.starts_with("custom: "));
}
