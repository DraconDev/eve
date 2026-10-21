//! The start card: the greeting a fresh session opens with.
//!
//! The card is a titled box with the session's facts filed under their
//! labels. The rows are laid out by the shared frontend (so the
//! fullscreen card and the line surface's board file their facts in
//! the same column); this module draws the box around them and styles
//! it. The height the layout counts and the rows the renderer draws
//! come from one function, so they cannot disagree.
//!
//! The card is not a transcript line: the operator did not say it and
//! the journal does not carry it. It is the oldest content of the
//! frame, so it scrolls away with the conversation instead of standing
//! over it.

use eve_frontend::view::{start_card_rows, StartBlock};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

/// One column of padding inside the box, on each side.
const PADDING: usize = 1;

/// The card's rows at a width: the top border with the brand set into
/// it, one row per fact, and the bottom border.
pub(crate) fn card_rows(block: &StartBlock, width: u16) -> Vec<Line<'static>> {
    let inner = inner_width(width);
    let mut rows = vec![title_row(&block.brand, inner)];
    for row in start_card_rows(block, inner) {
        rows.push(body_row(&row.label, &row.value, inner));
    }
    rows.push(foot_row(inner));
    rows
}

/// The card's height at a width: its rows, borders included.
///
/// The count and the drawing come from one function, so the layout
/// cannot reserve fewer rows than the renderer draws.
pub(crate) fn card_height(block: &StartBlock, width: u16) -> u16 {
    u16::try_from(card_rows(block, width).len()).unwrap_or(u16::MAX)
}

/// The columns the card's text may use: the width less the borders and
/// the padding.
fn inner_width(width: u16) -> usize {
    usize::from(width).saturating_sub(2 + 2 * PADDING).max(1)
}

/// The top border, with the brand set into it.
fn title_row(brand: &str, inner: usize) -> Line<'static> {
    let brand: String = brand.chars().take(inner.saturating_sub(2)).collect();
    let fill = inner.saturating_sub(brand.chars().count() + 1);
    Line::from(vec![
        Span::styled("┌ ", Style::default()),
        Span::styled(brand, Style::default().add_modifier(Modifier::BOLD)),
        Span::styled(format!(" {}─", "─".repeat(fill)), Style::default()),
        Span::styled("┐", Style::default()),
    ])
}

/// One row of the box: the label in its own column, the value beside
/// it, and the padding that closes the row.
fn body_row(label: &str, value: &str, inner: usize) -> Line<'static> {
    let used = label.chars().count() + value.chars().count();
    let pad = inner.saturating_sub(used);
    Line::from(vec![
        Span::styled("│ ", Style::default()),
        Span::styled(
            label.to_string(),
            Style::default().add_modifier(Modifier::DIM),
        ),
        Span::styled(value.to_string(), Style::default()),
        Span::styled(" ".repeat(pad), Style::default()),
        Span::styled(" │", Style::default()),
    ])
}

/// The bottom border.
fn foot_row(inner: usize) -> Line<'static> {
    Line::from(Span::styled(
        format!("└{}┘", "─".repeat(inner + 2 * PADDING)),
        Style::default(),
    ))
}
