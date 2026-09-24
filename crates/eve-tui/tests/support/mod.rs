//! Shared deterministic terminal snapshot helper for view-model tests.

use eve_tui::chat::ChatView;
use ratatui::backend::TestBackend;
use ratatui::layout::Position;
use ratatui::Terminal;

pub const WIDTH: u16 = 96;
pub const HEIGHT: u16 = 30;

/// Render through the production `ChatView::render` path and return
/// normalized, style-free terminal rows. Trailing blank cells are
/// removed so golden files contain only meaningful layout.
pub fn snapshot_view(view: &ChatView) -> String {
    let mut terminal =
        Terminal::new(TestBackend::new(WIDTH, HEIGHT)).expect("construct deterministic terminal");
    terminal
        .draw(|frame| view.render(frame))
        .expect("render golden view");
    let backend = terminal.backend();
    (0..HEIGHT)
        .map(|y| {
            (0..WIDTH)
                .map(|x| backend.buffer()[Position::new(x, y)].symbol())
                .collect::<String>()
                .trim_end()
                .to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}
