//! The completion list under the caret: what it shows, where it sits,
//! and which row the pick is on.
//!
//! The golden gate pins the exact frame of one state; these fixtures
//! ask the questions a frame cannot answer on its own — that the list
//! follows the pick, that a long list scrolls to keep the pick
//! visible, and that the rows the operator reads are the rows the
//! surface drew.
use eve_frontend::view::{CompletionCandidate, SessionView};
use eve_tui::render::draw_in;
use eve_tui::styles::Roles;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::style::Modifier;
use ratatui::Terminal;

const WIDTH: u16 = 80;
const HEIGHT: u16 = 24;

fn draw(view: &SessionView) -> Buffer {
    let backend = TestBackend::new(WIDTH, HEIGHT);
    let mut terminal = Terminal::new(backend).expect("a test backend opens without a TTY");
    terminal
        .draw(|frame| draw_in(frame, view, frame.area(), &Roles::defaults()))
        .expect("the frame draws");
    terminal.backend().buffer().clone()
}

/// The text of one row of the frame.
fn row(buffer: &Buffer, y: u16) -> String {
    (0..buffer.area.width)
        .map(|x| buffer[(x, y)].symbol().to_string())
        .collect::<String>()
}

/// The text of the whole frame.
fn text(buffer: &Buffer) -> String {
    (0..buffer.area.height)
        .map(|y| row(buffer, y))
        .collect::<Vec<String>>()
        .join("\n")
}

fn candidates(count: usize) -> Vec<CompletionCandidate> {
    (0..count)
        .map(|index| {
            CompletionCandidate::new(
                format!("/command-{index}"),
                format!("what command {index} does"),
            )
        })
        .collect()
}

fn view_with(candidates: Vec<CompletionCandidate>) -> SessionView {
    let mut view = SessionView::new();
    view.insert_char('/');
    view.set_completion_candidates(candidates);
    view
}

#[test]
fn the_list_shows_every_candidate_and_what_it_says() {
    let buffer = draw(&view_with(candidates(3)));
    let frame = text(&buffer);
    for index in 0..3 {
        assert!(
            frame.contains(&format!("/command-{index}")),
            "the candidate is on screen: {frame}"
        );
        assert!(
            frame.contains(&format!("what command {index} does")),
            "and it says what it is: {frame}"
        );
    }
    assert!(
        frame.contains("completions"),
        "the list is labelled: {frame}"
    );
}

#[test]
fn the_picked_row_is_the_highlighted_one() {
    let mut view = view_with(candidates(3));
    view.move_completion_selection(1);
    let buffer = draw(&view);
    // The picked row is drawn in reverse: the highlight is what tells
    // the operator which row Tab will take.
    let highlighted = (0..buffer.area.height)
        .filter(|y| {
            (0..buffer.area.width).any(|x| {
                let cell = &buffer[(x, *y)];
                cell.modifier.contains(Modifier::REVERSED) && cell.symbol() != " "
            })
        })
        .count();
    assert_eq!(
        highlighted,
        1,
        "exactly one row is highlighted: {text}",
        text = text(&buffer)
    );
    let rows: Vec<String> = (0..buffer.area.height).map(|y| row(&buffer, y)).collect();
    let picked = rows
        .iter()
        .position(|line| line.contains("/command-1"))
        .expect("the picked candidate is on screen");
    let reversed = (0..buffer.area.width).any(|x| {
        let cell = &buffer[(x, picked as u16)];
        cell.modifier.contains(Modifier::REVERSED) && cell.symbol() != " "
    });
    assert!(reversed, "and it is the picked row: {rows:?}");
}

#[test]
fn a_long_list_scrolls_so_the_pick_stays_visible() {
    let mut view = view_with(candidates(12));
    // The pick is on the last candidate, and the list shows eight rows:
    // the pick has to be the last visible one.
    for _ in 0..11 {
        view.move_completion_selection(1);
    }
    let buffer = draw(&view);
    let frame = text(&buffer);
    assert!(
        frame.contains("/command-11"),
        "the pick is on screen: {frame}"
    );
    assert!(
        !frame.contains("/command-0 "),
        "and the rows above it scrolled away: {frame}"
    );
}

/// A tiny terminal draws the list without panicking and without
/// oversubscribing its rows.
///
/// The list is drawn over the transcript, and the transcript is the
/// region that gives way under pressure, so a terminal one row tall
/// is the case where the list has nowhere to go. A frame that drew
/// past its own area would write over the composer or the status
/// strip, and one that divided by a zero-height region would not
/// draw at all.
#[test]
fn a_tiny_terminal_draws_the_list_without_panicking() {
    for (width, height) in [
        (1u16, 1u16),
        (1, 2),
        (2, 1),
        (2, 3),
        (3, 1),
        (80, 2),
        (80, 24),
    ] {
        let view = view_with(candidates(3));
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).expect("a test backend opens without a TTY");
        terminal
            .draw(|frame| draw_in(frame, &view, frame.area(), &Roles::defaults()))
            .expect("the frame draws at every size");
        let buffer = terminal.backend().buffer();
        assert_eq!(
            (buffer.area.width, buffer.area.height),
            (width, height),
            "the frame is the size it was asked for"
        );
    }
}

#[test]
fn no_popup_means_no_popup() {
    let mut view = SessionView::new();
    view.insert_char('/');
    let buffer = draw(&view);
    assert!(
        !text(&buffer).contains("completions"),
        "a session with no candidates draws no list: {}",
        text(&buffer)
    );
}
