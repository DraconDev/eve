//! Rendering: view state in, cells out.
//!
//! Every function here is pure with respect to the terminal — the caller
//! owns the `Terminal` and hands over a `Frame`. That is what lets the
//! whole surface be asserted through ratatui's `TestBackend`, with no
//! pty, no raw mode and no escape bytes in the test output.
//!
//! Contract: `docs/design/tui-chat-v0.md`.

use crate::layout::{display_width, regions, wrapped_rows, Regions};
use eve_web::view::{Role, SessionView};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};
use ratatui::Frame;

/// Draws one frame from the regions for this view state.
///
/// There is no retained layout between frames: the caller recomputes
/// `regions` and this function recomputes nothing, so the two cannot
/// drift apart.
pub fn draw(frame: &mut Frame, view: &SessionView, areas: Regions) {
    draw_transcript(frame, view, areas.transcript);
    draw_tools(frame, view, areas.tools);
    draw_permission(frame, view, areas.permission);
    draw_banner(frame, view, areas.banner);
    draw_input(frame, view, areas.input);
}

/// The regions for `view` in `area`, for callers that have not computed
/// them yet.
pub fn draw_in(frame: &mut Frame, view: &SessionView, area: Rect) {
    draw(frame, view, regions(area, view));
}

/// The transcript: one tagged row per line, wrapped continuation rows
/// bare at column 0.
///
/// Only the newest lines are drawn — the region's height, not the
/// transcript's length — so a long session costs the same per frame as a
/// short one. Scrolling and the windowed wrap cache are separate work
/// (`tui-read-v0.md`); the pinned-to-bottom behaviour the contract
/// requires is here.
fn draw_transcript(frame: &mut Frame, view: &SessionView, area: Rect) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    let lines = view.lines();
    let mut rows: Vec<Line> = Vec::new();
    let budget = usize::from(area.height);
    // Build from the end so the latest line survives a full region.
    for entry in lines.iter().rev() {
        let style = style_for(entry.role);
        let mut wrapped = wrap(&entry.text, usize::from(area.width));
        // Only the first row of a line carries its tag; continuation rows
        // render bare at column 0.
        if let Some(tag) = tag_for(entry.role) {
            if let Some(first) = wrapped.first_mut() {
                let mut spans = vec![Span::styled(
                    format!("{tag} "),
                    Style::default().add_modifier(Modifier::DIM),
                )];
                spans.append(first);
                *first = spans;
            }
        }
        for spans in wrapped {
            rows.push(Line::from(spans).style(style));
        }
        if rows.len() >= budget {
            break;
        }
    }
    rows.reverse();
    frame.render_widget(Paragraph::new(rows), area);
}

/// `None` for a row that carries no tag of its own.
fn tag_for(role: Role) -> Option<&'static str> {
    match role {
        Role::User => Some("you:"),
        Role::Assistant => Some("eve:"),
        Role::System => Some("sys:"),
    }
}

fn style_for(role: Role) -> Style {
    match role {
        Role::Assistant => Style::default(),
        Role::User => Style::default().add_modifier(Modifier::BOLD),
        Role::System => Style::default().fg(Color::DarkGray),
    }
}

/// Greedy word-aware wrap into rendered rows.
///
/// Words keep the spaces between them: a row is joined text, not a
/// sequence of adjacent spans, because ratatui draws spans one after
/// another and a dropped space is a typo the reader sees. A word wider
/// than the window is broken by character rather than clipped.
fn wrap(text: &str, width: usize) -> Vec<Vec<Span<'static>>> {
    let width = width.max(1);
    let mut rows: Vec<Vec<Span<'static>>> = Vec::new();
    let mut words: Vec<String> = Vec::new();
    let mut used: usize = 0;

    fn flush(rows: &mut Vec<Vec<Span<'static>>>, words: &mut Vec<String>, used: &mut usize) {
        if !words.is_empty() || !rows.is_empty() {
            let joined = words.join(" ");
            rows.push(vec![Span::raw(joined)]);
            words.clear();
            *used = 0;
        }
    }

    for paragraph in text.split('\n') {
        for word in paragraph.split_whitespace() {
            let mut rest = word;
            loop {
                let word_width = display_width(rest);
                let space = usize::from(!words.is_empty());
                if !words.is_empty() && used + space + word_width.min(width) > width {
                    flush(&mut rows, &mut words, &mut used);
                }
                if word_width <= width {
                    used += usize::from(!words.is_empty()) + word_width;
                    words.push(rest.to_string());
                    break;
                }
                // Too wide for any row: break it at a character boundary
                // and keep going with the remainder.
                let mut taken = 0;
                let mut split = 0;
                for (offset, character) in rest.char_indices() {
                    let character_width = display_width(&character.to_string());
                    if taken + character_width > width {
                        break;
                    }
                    taken += character_width;
                    split = offset + character.len_utf8();
                }
                if split == 0 {
                    words.push(rest.to_string());
                    break;
                }
                used += usize::from(!words.is_empty()) + display_width(&rest[..split]);
                words.push(rest[..split].to_string());
                flush(&mut rows, &mut words, &mut used);
                rest = &rest[split..];
            }
        }
        flush(&mut rows, &mut words, &mut used);
    }
    if words.is_empty() && rows.is_empty() {
        rows.push(Vec::new());
    }
    rows
}

/// One row per tool call, `name status`, hidden when there are none.
fn draw_tools(frame: &mut Frame, view: &SessionView, area: Rect) {
    if area.height == 0 {
        return;
    }
    let rows: Vec<Line> = view
        .tools()
        .iter()
        .take(usize::from(area.height))
        .map(|row| {
            Line::from(Span::styled(
                format!("{} {}", row.name, row.status.token()),
                style_for_tool(row.status.token()),
            ))
        })
        .collect();
    frame.render_widget(Paragraph::new(rows), area);
}

fn style_for_tool(status: &str) -> Style {
    match status {
        "failed" => Style::default().fg(Color::Red),
        "done" => Style::default().fg(Color::Green),
        "running" => Style::default().fg(Color::Yellow),
        _ => Style::default().fg(Color::DarkGray),
    }
}

/// The approval hint, in its own region above the banner.
///
/// The exact wording comes from the view model rather than from here:
/// `y allow / n deny: …` is the contract's text, and duplicating it
/// would be a chance for the two to disagree.
fn draw_permission(frame: &mut Frame, view: &SessionView, area: Rect) {
    let Some(prompt) = view.permission() else {
        return;
    };
    if area.height == 0 {
        return;
    }
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            prompt.ask(),
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        ))),
        area,
    );
}

/// One line: `error: …` or `cancelled …`, hidden when there is none.
fn draw_banner(frame: &mut Frame, view: &SessionView, area: Rect) {
    if area.height == 0 {
        return;
    }
    let Some(banner) = view.banner() else {
        return;
    };
    let (prefix, text) = match banner {
        eve_web::view::Banner::Error(text) => ("error: ", text),
        eve_web::view::Banner::Cancelled(text) => ("cancelled ", text),
    };
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            format!("{prefix}{text}"),
            Style::default().fg(Color::Red),
        ))),
        area,
    );
}

/// The bordered composer. Its height is already the caller's decision
/// (see `layout::regions`), so this only draws.
fn draw_input(frame: &mut Frame, view: &SessionView, area: Rect) {
    if area.height == 0 {
        return;
    }
    let block = Block::default().borders(Borders::ALL);
    let inner_width = usize::from(area.width.saturating_sub(2)).max(1);
    // The block is already sized for the draft; drawing more rows than
    // fit would be clipped by the widget, so the draft is truncated to
    // the rows we have.
    let rows = area.height.saturating_sub(2);
    let draft = view.input();
    let shown = if wrapped_rows(draft, inner_width) <= rows {
        draft.to_string()
    } else {
        let mut kept: Vec<&str> = Vec::new();
        let mut used = 0;
        for word in draft.split_whitespace() {
            let word_width = display_width(word);
            let next = used + usize::from(!kept.is_empty()) + word_width;
            if next > inner_width * usize::from(rows.max(1)) {
                break;
            }
            used = next;
            kept.push(word);
        }
        kept.join(" ")
    };
    frame.render_widget(Paragraph::new(shown).block(block), area);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::regions;
    use eve_web::view::ToolStatus;
    use ratatui::backend::TestBackend;
    use ratatui::buffer::Buffer;
    use ratatui::Terminal;

    fn draw_view(view: &SessionView, width: u16, height: u16) -> Buffer {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).expect("test terminal opens");
        terminal
            .draw(|frame| {
                let area = Rect {
                    x: 0,
                    y: 0,
                    width,
                    height,
                };
                draw_in(frame, view, area);
            })
            .expect("frame draws");
        terminal.backend().buffer().clone()
    }

    /// The plain text of one wrapped row, which is what the wrap tests
    /// care about; styles are asserted through the rendered buffer.
    fn joined(spans: &[Span<'_>]) -> String {
        spans.iter().map(|span| span.content.as_ref()).collect()
    }

    fn text_of(buffer: &Buffer) -> String {
        (0..buffer.area.height)
            .map(|y| {
                (0..buffer.area.width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<String>>()
            .join("\n")
    }

    fn view_with_a_turn() -> SessionView {
        let mut view = SessionView::new();
        view.push_user("hello");
        view.begin_assistant();
        view.append_chunk("hi there");
        view
    }

    #[test]
    fn a_frame_at_80x24_shows_the_four_regions_with_their_tags() {
        let buffer = draw_view(&view_with_a_turn(), 80, 24);
        let text = text_of(&buffer);
        assert!(text.contains("you: hello"), "user line tagged: {text}");
        assert!(text.contains("eve: hi there"), "answer tagged: {text}");
        // The input block's top border sits three rows above the bottom.
        let rows: Vec<&str> = text.lines().collect();
        assert!(
            rows[21].starts_with('\u{250c}'),
            "the composer is bordered at the bottom: {:?}",
            rows[21]
        );
    }

    #[test]
    fn tool_status_banner_and_approval_render_where_the_layout_put_them() {
        let mut view = view_with_a_turn();
        view.set_tool("bash", ToolStatus::Running);
        view.set_tool("edit", ToolStatus::Failed);
        view.show_error("tool execution failed");
        view.show_permission("shell", "rm -rf /tmp/x");
        let buffer = draw_view(&view, 80, 24);
        let text = text_of(&buffer);
        assert!(text.contains("bash running"), "tool strip: {text}");
        assert!(text.contains("edit failed"), "and the second row: {text}");
        assert!(
            text.contains("error: tool execution failed"),
            "banner: {text}"
        );
        // The wording is the view model's, verbatim: no quoting is added
        // around the detail. The design doc's example used to show quotes
        // the code never produced; it now matches.
        assert!(
            text.contains("y allow / n deny: allow shell rm -rf /tmp/x?"),
            "the approval wording comes from the view model: {text}"
        );
    }

    #[test]
    fn a_quiet_view_draws_no_strip_no_banner_and_no_approval() {
        let text = text_of(&draw_view(&SessionView::new(), 80, 24));
        assert!(!text.contains("y allow"), "no approval row: {text}");
        assert!(!text.contains("error:"), "no banner row: {text}");
        assert!(!text.contains("pending"), "no tool strip: {text}");
    }

    #[test]
    fn streaming_extends_the_last_row_and_never_rewrites_earlier_ones() {
        let mut view = view_with_a_turn();
        // One full exchange, then a second answer streams in chunks.
        view.push_user("second question");
        view.begin_assistant();
        view.append_chunk("one ");
        let before = text_of(&draw_view(&view, 80, 24));
        let before_rows: Vec<String> = before.lines().map(str::to_string).collect();

        view.append_chunk("two ");
        let during = text_of(&draw_view(&view, 80, 24));
        assert!(
            during.contains("eve: one two"),
            "chunks extend the streaming line: {during}"
        );
        let during_rows: Vec<String> = during.lines().map(str::to_string).collect();
        for (index, earlier) in before_rows.iter().enumerate() {
            let later = during_rows.get(index).cloned().unwrap_or_default();
            if !earlier.contains("eve: one ") {
                assert_eq!(
                    *earlier, later,
                    "row {index} was rewritten by a later chunk"
                );
            }
        }
        assert!(
            before.contains("eve: one") && during.contains("eve: one two"),
            "the earlier answer is still there after the stream grows"
        );
    }

    #[test]
    fn a_degenerate_area_draws_nothing_and_does_not_panic() {
        for (width, height) in [(0u16, 0u16), (1, 0), (0, 24), (1, 1), (2, 3), (80, 2)] {
            let buffer = draw_view(&view_with_a_turn(), width, height);
            assert_eq!(buffer.area.width, width);
            assert_eq!(buffer.area.height, height);
        }
    }

    #[test]
    fn wrapped_lines_keep_their_words_and_their_width() {
        let rows = wrap("alpha beta gamma delta", 11);
        assert_eq!(rows.len(), 2, "four words at 11 columns: {rows:?}");
        assert_eq!(joined(&rows[0]), "alpha beta");
        assert_eq!(joined(&rows[1]), "gamma delta");
        // At 10 columns the same text needs a third row.
        let rows = wrap("alpha beta gamma delta", 10);
        assert_eq!(rows.len(), 3);
        assert_eq!(joined(&rows[2]), "delta");
        // A long single word is broken, not dropped.
        let rows = wrap("abcdefghijklmnop", 8);
        assert_eq!(rows.len(), 2);
        assert_eq!(joined(&rows[0]), "abcdefgh");
        assert_eq!(joined(&rows[1]), "ijklmnop");
    }
}
