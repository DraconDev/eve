//! Rendering: view state in, cells out.
//!
//! Every function here is pure with respect to the terminal — the caller
//! owns the `Terminal` and hands over a `Frame`. That is what lets the
//! whole surface be asserted through ratatui's `TestBackend`, with no
//! pty, no raw mode and no escape bytes in the test output.
//!
//! Contract: `docs/design/tui-chat-v0.md`.

use crate::layout::{display_width, regions, wrapped_rows, Regions};
use eve_web::view::{ChatLine, Role, SessionView};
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
    let budget = usize::from(area.height);
    // Newest first, whole entries at a time, and only then restored to
    // oldest-first order. Reversing one flat row list instead would flip
    // the rows *inside* a wrapped line as well — a line's tail would
    // appear above its own head — and would pin the transcript to the
    // oldest rows when it overflowed, hiding the answer the operator is
    // waiting for.
    let mut blocks: Vec<Vec<Line>> = Vec::new();
    let mut budget_left = budget;
    for entry in lines.iter().rev() {
        if budget_left == 0 {
            break;
        }
        let rows = entry_rows(entry, area.width);
        let take = rows.len().min(budget_left);
        blocks.push(rows[..take].to_vec());
        budget_left -= take;
    }
    blocks.reverse();
    let rows: Vec<Line> = blocks.into_iter().flatten().collect();
    frame.render_widget(Paragraph::new(rows), area);
}

/// One transcript line as rendered rows: the first row carries the role
/// tag, continuation rows are bare text at column 0.
fn entry_rows(entry: &ChatLine, width: u16) -> Vec<Line<'static>> {
    let style = style_for(entry.role);
    let width = usize::from(width);
    let tag = tag_for(entry.role);
    let indent = tag.map_or(0, |tag| display_width(tag) + 1);
    let mut rows = wrap_rows(&entry.text, width.saturating_sub(indent).max(1), width);
    if let Some(tag) = tag {
        if let Some(first) = rows.first_mut() {
            let mut spans = vec![Span::styled(
                format!("{tag} "),
                Style::default().add_modifier(Modifier::DIM),
            )];
            spans.append(first);
            *first = spans;
        }
    }
    rows.into_iter()
        .map(|spans| Line::from(spans).style(style))
        .collect()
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
/// Full-width wrap: every row gets the whole window. Used directly by
/// the wrap tests; production rows come from [`wrap_rows`], which
/// narrows the first row for a role tag.
#[cfg(test)]
fn wrap(text: &str, width: usize) -> Vec<Vec<Span<'static>>> {
    wrap_rows(text, width, width)
}

/// Wrap where the first row is narrower than the rest, because a role
/// tag occupies its columns.
///
/// Getting this wrong is invisible in a unit test that only checks row
/// order and fatal on a terminal: the first row is laid out at the full
/// width, the tag is prepended to it, and the overflow is *clipped*
/// rather than wrapped — so the rest of that line silently disappears.
/// `first_width` is the width the text itself may use on row one.
fn wrap_rows(text: &str, first_width: usize, width: usize) -> Vec<Vec<Span<'static>>> {
    let width = width.max(1);
    let mut row_width = first_width.max(1);
    let mut rows: Vec<Vec<Span<'static>>> = Vec::new();
    let mut words: Vec<String> = Vec::new();
    let mut used: usize = 0;

    fn flush(
        rows: &mut Vec<Vec<Span<'static>>>,
        words: &mut Vec<String>,
        used: &mut usize,
        row_width: &mut usize,
        width: usize,
    ) {
        if !words.is_empty() || !rows.is_empty() {
            let joined = words.join(" ");
            rows.push(vec![Span::raw(joined)]);
            words.clear();
            *used = 0;
            // Only row one is narrowed by a tag; continuations are full
            // width, bare at column 0.
            *row_width = width;
        }
    }

    for paragraph in text.split('\n') {
        for word in paragraph.split_whitespace() {
            let mut rest = word;
            loop {
                let word_width = display_width(rest);
                let space = usize::from(!words.is_empty());
                if !words.is_empty() && used + space + word_width.min(row_width) > row_width {
                    flush(&mut rows, &mut words, &mut used, &mut row_width, width);
                }
                if word_width <= row_width {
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
                    if taken + character_width > row_width {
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
                flush(&mut rows, &mut words, &mut used, &mut row_width, width);
                rest = &rest[split..];
            }
        }
        flush(&mut rows, &mut words, &mut used, &mut row_width, width);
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

    /// A transcript longer than its region shows the *newest* rows, in
    /// chronological order, with a wrapped line's own rows kept
    /// together and in sequence.
    ///
    /// This is the bug the terminal made visible: the transcript holds
    /// the project-docs blob, so on a short window the region was filled
    /// with the oldest rows, the newest answer was pushed off the top,
    /// and every wrapped line appeared tail-first — a line's last row
    /// above its own first row. Pinning oldest-first within the window
    /// and newest-first at the window's bottom is the whole contract.
    #[test]
    fn an_overflowing_transcript_shows_the_newest_rows_in_order() {
        // Five rows of content, a four-row window.
        let mut view = SessionView::new();
        view.push_user("oldest question");
        view.push_system("alpha beta gamma delta epsilon zeta eta theta iota kappa");
        view.push_user("newest question");
        view.begin_assistant();
        view.append_chunk("the newest answer");

        let buffer = draw_view(&view, 40, 7);
        let text = text_of(&buffer);
        let rows: Vec<String> = text
            .lines()
            .take(usize::from(buffer.area.height) - usize::from(crate::layout::INPUT_MIN_ROWS))
            .map(|row| row.trim_end().to_string())
            .filter(|row| !row.is_empty())
            .collect();

        assert_eq!(
            rows,
            vec![
                "sys: alpha beta gamma delta epsilon zeta".to_string(),
                "eta theta iota kappa".to_string(),
                "you: newest question".to_string(),
                "eve: the newest answer".to_string(),
            ],
            "the window fills with the newest rows, oldest-first, and a wrapped \
             line's rows stay in sequence"
        );
        assert!(
            !text.contains("oldest question"),
            "and the oldest row is what falls off, not the answer being waited for"
        );
    }

    /// A tagged line that outgrows the window wraps instead of losing
    /// its tail.
    ///
    /// The role tag occupies columns on the first row, so the text's
    /// first row is narrower than the window. Laying it out at the full
    /// width and prepending the tag afterwards fits, passes every
    /// order-and-tag assertion, and silently drops the rest of the
    /// line — which is exactly what happened on a real terminal before
    /// this test existed.
    #[test]
    fn a_long_tagged_line_keeps_every_word_it_was_given() {
        let mut view = SessionView::new();
        let words: Vec<String> = (0..40).map(|index| format!("w{index}")).collect();
        view.push_system(&words.join(" "));
        let buffer = draw_view(&view, 24, 12);
        let text = text_of(&buffer);
        let rendered: String = text
            .lines()
            .map(|row| row.trim_end())
            .collect::<Vec<&str>>()
            .join(" ");
        for word in &words {
            assert!(
                rendered.contains(word.as_str()),
                "{word} was dropped by the wrap: {text}"
            );
        }
        // And the tag is still on the first row, with the narrower text.
        assert!(text.contains("sys: w0 w1"), "tagged first row: {text}");
        assert!(
            text.lines().all(|row| row.chars().count() <= 24),
            "no row is laid out wider than the window: {text}"
        );
    }

    #[test]
    fn a_degenerate_area_draws_nothing_and_does_not_panic() {
        for (width, height) in [(0u16, 0u16), (1, 0), (0, 24), (1, 1), (2, 3), (80, 2)] {
            let buffer = draw_view(&view_with_a_turn(), width, height);
            assert_eq!(buffer.area.width, width);
            assert_eq!(buffer.area.height, height);
        }
        // The same sizes carrying text that actually overflows them. The
        // fixture above is short, which is why a zero-width frame with a
        // long unbroken token panicked on a real pty before any test
        // reached it.
        let mut view = view_with_a_turn();
        view.push_system(
            "a-very-long-unbroken-token /home/dracon/Dev/eve/crates/eve-tui/src/layout.rs",
        );
        for (width, height) in [(0u16, 0u16), (1, 1), (1, 24), (2, 3)] {
            let buffer = draw_view(&view, width, height);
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
