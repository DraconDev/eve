//! Rendering: view state in, cells out.
//!
//! Every function here is pure with respect to the terminal — the caller
//! owns the `Terminal` and hands over a `Frame`. That is what lets the
//! whole surface be asserted through ratatui's `TestBackend`, with no
//! pty, no raw mode and no escape bytes in the test output.
//!
//! Contract: `docs/design/tui-chat-v0.md`.

use crate::layout::{
    display_width, entry_text_width, regions, tag_for, transcript_rows, wrap_row_text,
    wrapped_rows, Regions,
};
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
/// transcript's length — so a long session costs the same per frame as
/// a short one, unless the operator has scrolled: then the window moves
/// up by the view's offset, bounded by the rows that exist. The
/// windowed wrap cache is separate work (`tui-read-v0.md`); the
/// pinned-to-bottom behaviour the contract requires is here.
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
    // The window is anchored to the newest rows and moves up from there:
    // the transcript's last `budget` rows, less the rows the operator has
    // scrolled past. Anchoring is the whole contract — pinned to the
    // latest output, oldest-first within the window — and it is also
    // what makes scrolling mean anything: a window pinned to a long
    // line's *first* rows has nothing above it to scroll into.
    //
    // Each entry contributes the slice of its rows that falls inside the
    // window, taken from its tail, because the window's last row is the
    // transcript's last row. A whole entry that fits is taken whole.
    //
    // The view is told how far the history reaches (`fit_scroll`, the
    // same wrap engine), and this clamp is the second half of that: a
    // bound that was stale when it was set — a narrower window, a cleared
    // session — must not blank the window, so the offset is measured
    // against the rows that are there now. Counting them is
    // `wrapped_rows`, which never materialises a row; the wrap cache that
    // will make this O(viewport) instead of O(transcript) is
    // `tui-read-v0.md`'s separate item.
    let history = usize::from(transcript_rows(view, area.width));
    let reachable = u16::try_from(history.saturating_sub(budget)).unwrap_or(u16::MAX);
    let mut skipped = view.scroll_offset().min(reachable);
    for entry in lines.iter().rev() {
        if budget_left == 0 {
            break;
        }
        let rows = entry_rows(entry, area.width);
        let dropped = skipped.min(u16::try_from(rows.len()).unwrap_or(u16::MAX));
        skipped -= dropped;
        let end = rows.len() - usize::from(dropped);
        let start = end.saturating_sub(budget_left);
        blocks.push(rows[start..end].to_vec());
        budget_left -= end - start;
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
    let mut rows = wrap_rows(&entry.text, entry_text_width(entry, width), width);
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
///
/// The rows come from [`wrap_row_text`], the same engine
/// [`wrapped_rows`] counts: a second copy of this algorithm here is
/// exactly how the count and the draw drifted apart once already.
fn wrap_rows(text: &str, first_width: usize, width: usize) -> Vec<Vec<Span<'static>>> {
    wrap_row_text(text, first_width, width)
        .into_iter()
        .map(|row| vec![Span::raw(row)])
        .collect()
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
    use crate::layout::entry_row_count;
    use eve_web::view::{InputKey, ToolStatus};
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

    /// The geometry the driver tells the view before it reads a key: the
    /// transcript region's height, and how far the history reaches back
    /// at the width it is drawn at.
    ///
    /// Both come from the same calls the driver makes, so a scrolling
    /// fixture cannot sit at an offset the drawing has no rows for — the
    /// question every one of these tests is about.
    fn fitted(view: &mut SessionView, width: u16, height: u16) {
        crate::layout::fit_scroll(
            view,
            Rect {
                x: 0,
                y: 0,
                width,
                height,
            },
        );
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

    /// Scrolling moves the window up, one row at a time, the top of the
    /// history is reachable, and an offset past the top stays at the top
    /// instead of blanking the window.
    ///
    /// The fixture is fitted the way the loop fits the real view, so the
    /// offsets here are positions inside a history the drawing has, not
    /// requests a renderer has to interpret.
    #[test]
    fn scrolling_moves_the_window_over_the_same_history() {
        fn scrolled(rows_up: u16) -> SessionView {
            let mut view = SessionView::new();
            view.push_user("oldest question");
            view.push_system("alpha beta gamma delta epsilon zeta eta theta iota kappa");
            view.push_user("middle question");
            view.push_system("another long system line about nothing much at all");
            view.push_user("newest question");
            view.begin_assistant();
            view.append_chunk("the newest answer");
            fitted(&mut view, 40, 7);
            view.scroll_up(rows_up);
            view
        }
        fn rows(view: &SessionView) -> Vec<String> {
            text_of(&draw_view(view, 40, 7))
                .lines()
                .take(4)
                .map(|row| row.trim_end().to_string())
                .filter(|row| !row.is_empty())
                .collect()
        }

        let bottom = rows(&scrolled(0));
        assert_eq!(
            bottom.last().map(String::as_str),
            Some("eve: the newest answer")
        );
        assert!(
            !bottom.iter().any(|row| row.contains("oldest")),
            "unstuck, the oldest rows are off screen"
        );

        let one_up = rows(&scrolled(1));
        assert_eq!(one_up.len(), 4, "the window stays full");
        assert_eq!(
            one_up[1..],
            bottom[..bottom.len() - 1].to_vec(),
            "one row up drops the newest row and keeps everything else"
        );
        assert!(
            one_up[0].contains("middle"),
            "and the row above the window scrolls in: {one_up:?}"
        );

        let mut top = scrolled(1);
        top.scroll_to_top();
        let at_top = rows(&top);
        assert_eq!(
            at_top.first().map(String::as_str),
            Some("you: oldest question"),
            "Home/`g` reaches the oldest row: {at_top:?}"
        );
        assert_eq!(
            at_top.len(),
            4,
            "and the window is full, not blanked: {at_top:?}"
        );
        assert!(
            !at_top.iter().any(|row| row.contains("newest answer")),
            "with nothing from below the fold leaking in"
        );

        assert_eq!(
            rows(&scrolled(9_000)),
            at_top,
            "a scroll the history cannot satisfy is the top, not an empty window"
        );

        let mut stuck_again = scrolled(3);
        stuck_again.stick_to_bottom();
        assert_eq!(
            rows(&stuck_again),
            bottom,
            "End/`G` returns to the newest row"
        );
    }

    /// A newest line longer than the window is pinned by its *last*
    /// rows, and scrolling moves into the ones above it.
    ///
    /// This is the case where the window used to be unwindowed: it took
    /// a long entry's first rows, so a streaming answer's newest text —
    /// the part the operator is waiting for — was off screen, and there
    /// was nothing above the window for `Up` to scroll into. The
    /// transcript's last rows are what the window shows, which is what
    /// "pinned to the latest line" means.
    #[test]
    fn a_newest_line_longer_than_the_window_shows_its_last_rows() {
        fn long_answer() -> SessionView {
            let mut view = SessionView::new();
            view.push_user("the question");
            view.begin_assistant();
            for index in 1..=12 {
                let newline = if index == 12 { "" } else { "\n" };
                view.append_chunk(&format!("row {index} of a long answer{newline}"));
            }
            fitted(&mut view, 40, 6);
            view
        }
        fn rows(view: &SessionView) -> Vec<String> {
            text_of(&draw_view(view, 40, 6))
                .lines()
                .take(3)
                .map(|row| row.trim_end().to_string())
                .filter(|row| !row.is_empty())
                .collect()
        }

        assert_eq!(
            rows(&long_answer()),
            vec![
                "row 10 of a long answer".to_string(),
                "row 11 of a long answer".to_string(),
                "row 12 of a long answer".to_string(),
            ],
            "the newest rows are on screen, not the first ones — and a \
             continuation row carries no tag, because the tag is on the \
             line's own first row"
        );

        let mut scrolled = long_answer();
        scrolled.scroll_up(2);
        assert_eq!(
            rows(&scrolled),
            vec![
                "row 8 of a long answer".to_string(),
                "row 9 of a long answer".to_string(),
                "row 10 of a long answer".to_string(),
            ],
            "two rows up moves two rows earlier in the same long line"
        );

        // The top of that long line, and no further: the question is the
        // only row above it.
        let mut top = long_answer();
        top.scroll_to_top();
        assert_eq!(
            rows(&top),
            vec![
                "you: the question".to_string(),
                "eve: row 1 of a long answer".to_string(),
                "row 2 of a long answer".to_string(),
            ],
            "Home reaches the beginning of the transcript"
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

    /// A window that got wider after the measurement shows the top, not
    /// nothing.
    ///
    /// The view clamps its own offsets to the rows the last frame had, so
    /// an offset can only outrun the drawing when the geometry changed
    /// after it was measured — a wider terminal wraps fewer rows, so the
    /// history is shorter than the bound the view still holds. The
    /// renderer counts the rows again for exactly that case: the top of
    /// the shorter history, not an empty region.
    #[test]
    fn a_wider_window_after_the_measurement_shows_the_top() {
        fn measured_narrow() -> SessionView {
            let mut view = SessionView::new();
            for index in 1..=8 {
                view.push_user(&format!("question {index} with a longer tail of words"));
                view.push_system(&format!("answer {index} with a longer tail of words"));
            }
            // Measured in a narrow window, where these lines wrap into far
            // more rows than they will in a wide one.
            fitted(&mut view, 20, 9);
            view.scroll_to_top();
            view
        }
        fn rows(view: &SessionView, width: u16) -> Vec<String> {
            text_of(&draw_view(view, width, 9))
                .lines()
                .take(6)
                .map(|row| row.trim_end().to_string())
                .collect()
        }

        let narrow = measured_narrow();
        let bound = narrow.scroll_offset();
        assert!(
            bound > 6,
            "the narrow window had rows to scroll back: {bound}"
        );

        // The same view, drawn wider: fewer rows above the window than the
        // offset claims.
        let wide = rows(&narrow, 80);
        assert_eq!(
            wide.iter().filter(|row| !row.is_empty()).count(),
            6,
            "the wider window still shows a full transcript: {wide:?}"
        );
        assert!(
            !wide.iter().any(|row| row.trim().is_empty()),
            "with no row left blank by an offset past the top: {wide:?}"
        );

        // And the top is the same window whether or not the view's bound
        // has caught up yet.
        let mut caught_up = measured_narrow();
        fitted(&mut caught_up, 80, 9);
        caught_up.scroll_to_top();
        assert_eq!(rows(&caught_up, 80), wide, "the top is the top");
    }

    /// From the top, the keys that go back down the history work.
    ///
    /// `Home` used to be a request no view could answer — an offset only
    /// the renderer interpreted — so `Down` and `PageDown` subtracted
    /// from a number far above the history: the frame never changed while
    /// every press claimed it had, and only `End` could recover. The
    /// view now knows how far the history reaches (`set_max_scroll`),
    /// and this is what that buys — one row down is one row down, in
    /// pixels, and a downward key at the newest row says it has nothing
    /// to draw.
    #[test]
    fn from_the_top_the_downward_keys_move_the_window() {
        fn history() -> SessionView {
            let mut view = SessionView::new();
            for index in 1..=6 {
                view.push_user(&format!("question {index}"));
                view.push_system(&format!("answer {index} with a second row of it"));
            }
            fitted(&mut view, 40, 9);
            view
        }
        fn rows(view: &SessionView) -> Vec<String> {
            text_of(&draw_view(view, 40, 9))
                .lines()
                .take(6)
                .map(|row| row.trim_end().to_string())
                .collect()
        }

        let bottom = history();
        assert_eq!(bottom.max_scroll(), 6, "six rows above the window");
        let at_top = {
            let mut view = history();
            view.handle_key(InputKey::Home);
            assert_eq!(view.scroll_offset(), 6, "`Home` is the top of it");
            view
        };
        assert_eq!(
            rows(&at_top).first().map(String::as_str),
            Some("you: question 1"),
            "and the top is the oldest row: {:?}",
            rows(&at_top)
        );

        let one_down = {
            let mut view = history();
            view.handle_key(InputKey::Home);
            view.handle_key(InputKey::Down);
            assert_eq!(
                view.scroll_offset(),
                5,
                "one `Down` from the top is one row down, not 65 534"
            );
            view
        };
        let (top_rows, down_rows) = (rows(&at_top), rows(&one_down));
        assert_eq!(
            down_rows[..top_rows.len() - 1],
            top_rows[1..],
            "the window moves down exactly one row: {down_rows:?}"
        );
        assert_ne!(
            down_rows[top_rows.len() - 1],
            top_rows[top_rows.len() - 1],
            "and the row below the old window scrolls in behind it"
        );

        let page_down = {
            let mut view = history();
            view.handle_key(InputKey::Home);
            view.handle_key(InputKey::PageDown);
            assert_eq!(
                view.scroll_offset(),
                0,
                "a page down from the top reaches the newest rows"
            );
            view
        };
        assert_eq!(rows(&page_down), rows(&bottom));

        let mut spent = history();
        spent.handle_key(InputKey::Home);
        for _ in 0..6 {
            assert!(
                spent.handle_key(InputKey::Down),
                "each press down the history draws"
            );
        }
        assert_eq!(spent.scroll_offset(), 0, "six presses reach the bottom");
        assert!(
            !spent.handle_key(InputKey::Down),
            "and one more says there is nothing to draw"
        );
        assert!(
            !spent.handle_key(InputKey::PageDown),
            "a whole page below the newest row, too"
        );
        assert!(
            spent.handle_key(InputKey::Up),
            "while `Up` from the newest row is still a row up"
        );
        assert_eq!(spent.scroll_offset(), 1);
    }

    /// The rows the transcript counts and the rows it draws agree, for
    /// every role and every width — including the lines that fit the
    /// window but not row one's tag.
    ///
    /// The clamp on a scroll past the top counts rows without drawing
    /// them; the window draws them. When the two disagree, the clamp
    /// reaches past the history and `Home`/`gg` shows an empty
    /// transcript. Counting every row at the tag-narrowed width was one
    /// such disagreement, and it was invisible to the single-width test
    /// above, which is why this one asks for the entry's rows directly.
    #[test]
    fn an_entry_counts_the_rows_it_will_draw_at_every_width() {
        // Lines one to five columns wider than `40 - 5`, so they only
        // fit a continuation row; the rest are the shapes that have
        // broken row counting before.
        fn wide_line(width: usize) -> String {
            let head = "the quick brown fox jumps over";
            let mut line = head.to_string();
            while display_width(&line) < width + 4 {
                line.push('x');
            }
            line
        }
        for role in [Role::User, Role::Assistant, Role::System] {
            for text in [
                String::new(),
                "short".to_string(),
                wide_line(20),
                format!("done\n{}\n", wide_line(20)),
                wide_line(20),
                "\u{754c}".repeat(30),
            ] {
                for width in 1..=64u16 {
                    let entry = ChatLine {
                        role,
                        text: text.clone(),
                    };
                    assert_eq!(
                        usize::from(entry_row_count(&entry, usize::from(width))),
                        entry_rows(&entry, width).len(),
                        "counted rows must equal drawn rows for role {role:?} \
                         and {text:?} at width {width}"
                    );
                }
            }
        }
    }

    /// The top of the transcript is the top, even when the newest entry
    /// has lines too wide for its own first row.
    ///
    /// This is the operator-visible half of the invariant above: a
    /// window clamped past the history is a blank screen, not the top.
    #[test]
    fn a_top_past_lines_wider_than_the_first_row_still_shows_rows() {
        // 36 columns: wider than `40 - 5` for "eve: ", narrower than the
        // window, so only a continuation row fits these lines.
        fn wide(index: usize) -> String {
            let head = format!("line {index}");
            format!("{head}{}", "x".repeat(36 - head.len()))
        }
        fn scrolled(rows_up: u16) -> SessionView {
            let mut view = SessionView::new();
            view.push_user("the question");
            view.begin_assistant();
            view.append_chunk("done\n");
            for index in 1..=5 {
                let newline = if index == 5 { "" } else { "\n" };
                view.append_chunk(&wide(index));
                view.append_chunk(newline);
            }
            fitted(&mut view, 40, 9);
            view.scroll_up(rows_up);
            view
        }
        fn rows(view: &SessionView) -> Vec<String> {
            text_of(&draw_view(view, 40, 9))
                .lines()
                .take(6)
                .map(|row| row.trim_end().to_string())
                .collect()
        }

        let bottom = rows(&scrolled(0));
        assert_eq!(
            bottom.last().map(String::as_str),
            Some(wide(5).as_str()),
            "unstuck, the newest row is the last line of the answer"
        );
        assert_eq!(
            bottom.iter().filter(|row| !row.is_empty()).count(),
            6,
            "the window is full: {bottom:?}"
        );

        let at_top = rows(&scrolled(u16::MAX));
        assert_eq!(
            at_top.first().map(String::as_str),
            Some("you: the question"),
            "`Home`/`gg` shows the transcript's first row: {at_top:?}"
        );
        assert_eq!(
            at_top.iter().filter(|row| !row.is_empty()).count(),
            6,
            "with a full window, not a blanked one: {at_top:?}"
        );
        assert!(
            !at_top.iter().any(|row| row.contains(&wide(5))),
            "and nothing from below the fold leaking in: {at_top:?}"
        );

        assert_eq!(
            rows(&scrolled(50)),
            at_top,
            "a scroll past the top is the top, whatever the lines are"
        );
    }

    /// The rows the layout reserves and the rows drawn here come from
    /// one engine, and this is what keeps them that way: every width,
    /// wide glyphs, an emoji ZWJ sequence whose characters are wider
    /// apart than its string, and a word after a word too long for the
    /// window.
    ///
    /// The last of those is the regression. A two-column glyph cannot
    /// straddle the right edge, so an oversized wide word leaves its
    /// last row a column short and the word after it starts a fresh row;
    /// counting that remainder in arithmetic reserved one row too few,
    /// and the composer clipped what the count had promised it.
    #[test]
    fn the_row_count_equals_the_rows_drawn_at_every_width() {
        let wide = "\u{754c}".repeat(26);
        let texts = [
            String::new(),
            "short".to_string(),
            "aaa bbb ccc".to_string(),
            "abcdefghij".to_string(),
            "a\n\nb".to_string(),
            "\u{754c}\u{754c}\u{754c}".to_string(),
            wide.clone(),
            format!("{wide} {}", "a".repeat(25)),
            format!("{wide}{wide}"),
            format!("{}\u{1f600} tail", "x".repeat(40)),
            "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467} tail".to_string(),
            format!("\n{wide} \n\n"),
        ];
        for text in &texts {
            for width in 1..=64usize {
                let rows = wrap(text, width);
                assert_eq!(
                    usize::from(wrapped_rows(text, width)),
                    rows.len(),
                    "count must equal drawn rows for {text:?} at width {width}"
                );
                for row in &rows {
                    let drawn = joined(row);
                    let columns = display_width(&drawn);
                    assert!(
                        columns <= width || display_width(drawn.trim()) > width,
                        "{drawn:?} is {columns} columns at width {width}, and \
                         nothing that could be broken would have fitted"
                    );
                }
            }
        }
    }
}
