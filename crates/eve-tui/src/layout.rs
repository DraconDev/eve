//! Region geometry: every rectangle is a pure function of view state
//! and area, recomputed from scratch each frame.
//!
//! Nothing here draws or reads I/O, so every layout rule below is
//! assertable without a terminal — which is the point, because the rules
//! that matter (input keeps its rows when the transcript is squeezed,
//! the permission hint survives a narrow window) are exactly the ones
//! that are painful to check by eye over ssh.

use eve_web::view::{ChatLine, Role, SessionView};
use ratatui::layout::Rect;
use unicode_width::UnicodeWidthStr;

/// The transcript's share is whatever is left; the rest are measured.
///
/// Every region is present on every frame. A hidden region is a
/// zero-height rectangle rather than an `Option`, so a renderer cannot
/// accidentally draw into a region that does not exist.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Regions {
    pub transcript: Rect,
    pub tools: Rect,
    pub permission: Rect,
    pub banner: Rect,
    pub input: Rect,
}

impl Regions {
    /// Total rows accounted for, including any the transcript gave up.
    pub fn rows(&self) -> u16 {
        self.transcript.height
            + self.tools.height
            + self.permission.height
            + self.banner.height
            + self.input.height
    }
}

/// Input is bordered, so it needs at least three rows to be legible:
/// one of draft, two of border.
pub const INPUT_MIN_ROWS: u16 = 3;

/// The width of a line's text, in terminal columns.
///
/// Wrapping, the cursor and the height count all go through this, so
/// they cannot disagree about how wide a string is. A wide character
/// counts as two columns and a combining mark as none.
pub fn display_width(text: &str) -> usize {
    UnicodeWidthStr::width(text)
}

/// The rows `text` occupies at `width` columns, in draw order, as the
/// exact text of each row.
///
/// This is the *one* wrap engine: [`wrapped_rows`] counts what it
/// returns and `render` draws it, so the composer's height, the
/// transcript's rows and the caret's column cannot disagree about where
/// a break falls.
///
/// They did disagree once, because they were two algorithms written
/// from the same prose. A word too wide for the window is broken at a
/// *character* boundary — a two-column glyph cannot straddle the edge,
/// so the row it leaves behind can be one column short of the window —
/// and the counting version instead did the break in arithmetic that
/// assumed any column would do. On an odd width with wide text it
/// therefore reserved one row fewer than the renderer drew.
///
/// `first_width` is the columns the text itself may use on row one (a
/// role tag takes some); every later row gets `width`.
pub fn wrap_row_text(text: &str, first_width: usize, width: usize) -> Vec<String> {
    wrap_row_text_with_caret(text, first_width, width, None).0
}

/// The rows `text` occupies, and where a caret at `caret` lands in them:
/// `(row index, column in display columns)`.
///
/// The caret is a **char index** into `text` — the view's index, which is
/// never a byte index — and the column is *display* columns, because
/// that is what a terminal has: a two-column glyph moves the caret two
/// columns and a combining mark moves it none. Counting bytes or `chars`
/// for the column puts the caret inside a wide glyph and after a
/// combining mark's base, which is where an operator cannot type.
///
/// The position comes out of the same pass that builds the rows. Asking
/// the caret's place separately would be a second wrap algorithm, and the
/// two would disagree exactly where this engine is subtle: at a row
/// break, inside a word broken mid-glyph, and at the end of the text.
///
/// `None` asks for the rows only, and the rows are the ones
/// [`wrap_row_text`] returns.
pub fn wrap_row_text_with_caret(
    text: &str,
    first_width: usize,
    width: usize,
    caret: Option<usize>,
) -> (Vec<String>, Option<(usize, usize)>) {
    let mut wrap = Wrap {
        row_width: first_width.max(1),
        width: width.max(1),
        words: Vec::new(),
        used: 0,
        placed: Vec::new(),
        caret,
    };

    for (paragraph, offset) in paragraphs(text) {
        for (word_start, word) in words(paragraph, offset) {
            let mut start = word_start;
            let mut rest = word;
            loop {
                let word_width = display_width(rest);
                // A word too wide for the row is broken rather than
                // clipped, so it only forces a new row when not even the
                // columns it would keep would fit.
                if !wrap.words.is_empty()
                    && wrap.used + 1 + word_width.min(wrap.row_width) > wrap.row_width
                {
                    wrap.flush();
                }
                if word_width <= wrap.row_width {
                    wrap.used += usize::from(!wrap.words.is_empty()) + word_width;
                    wrap.words.push((start, rest));
                    break;
                }
                let Some(split) = break_at_columns(rest, wrap.row_width) else {
                    // Nothing can be broken off the front — not even one
                    // character — so this row overflows rather than
                    // looping forever on a word it cannot shorten.
                    wrap.words.push((start, rest));
                    break;
                };
                wrap.used += usize::from(!wrap.words.is_empty()) + display_width(&rest[..split]);
                wrap.words.push((start, &rest[..split]));
                wrap.flush();
                start += rest[..split].chars().count();
                rest = &rest[split..];
            }
        }
        wrap.flush();
    }
    if wrap.placed.is_empty() {
        // Empty text still has a row: the cursor has to have somewhere to
        // sit.
        wrap.placed.push(Placed {
            words: Vec::new(),
            end: 0,
        });
    }
    let rows: Vec<String> = wrap
        .placed
        .iter()
        .map(|placed| {
            placed
                .words
                .iter()
                .map(|(_, word)| *word)
                .collect::<Vec<&str>>()
                .join(" ")
        })
        .collect();
    let caret_at = wrap.caret.map(|caret| wrap.caret_place(caret));
    (rows, caret_at)
}

/// One row that has been laid out: its words, and the char index it ends
/// at in the whole text.
struct Placed<'a> {
    words: Vec<(usize, &'a str)>,
    end: usize,
}

/// One row in progress, and the caret waiting for a row to land in.
struct Wrap<'a> {
    row_width: usize,
    width: usize,
    /// The words of the row being built, each with the char index it
    /// starts at in the whole text, so a caret in the text can be found
    /// in a row without guessing where whitespace went.
    words: Vec<(usize, &'a str)>,
    used: usize,
    placed: Vec<Placed<'a>>,
    caret: Option<usize>,
}

impl<'a> Wrap<'a> {
    /// Ends the current row and starts a full-width one.
    fn flush(&mut self) {
        if self.words.is_empty() && self.placed.is_empty() {
            // Nothing drawn yet, so there is no row to end — only row one
            // is narrowed by a tag.
            return;
        }
        // The spaces between words are kept: a row is joined text, not a
        // sequence of adjacent spans, because a dropped space is a typo
        // the reader sees.
        let end = self
            .words
            .last()
            .map_or(0, |(start, word)| *start + word.chars().count());
        self.placed.push(Placed {
            words: std::mem::take(&mut self.words),
            end,
        });
        self.used = 0;
        self.row_width = self.width;
    }

    /// Where the caret sits, in the first row that has not ended before
    /// it.
    ///
    /// Resolving this once, over the finished rows, is what makes a caret
    /// at a break land at the edge of the row the text actually ends on —
    /// a caret guessed while a row was being built can only be right if it
    /// guessed that the next word would fit in this row.
    fn caret_place(&self, caret: usize) -> (usize, usize) {
        for (index, placed) in self.placed.iter().enumerate() {
            if caret <= placed.end {
                return (index, column_in(placed, caret));
            }
        }
        let last = self.placed.len().saturating_sub(1);
        (last, column_in(&self.placed[last], usize::MAX))
    }
}

/// The display column a caret sits at inside one laid-out row.
///
/// `column` is where the next word starts; each word is followed by the
/// single space the row joins them with, so the count carries that gap and
/// the last word's trailing gap is stripped — a row has no trailing space
/// to put a caret before. A caret past the row's end (the end of the text,
/// or a gap the engine collapsed) is the row's edge.
fn column_in(placed: &Placed<'_>, caret: usize) -> usize {
    let mut column = 0;
    for (start, word) in &placed.words {
        let chars = word.chars().count();
        if caret <= *start {
            return column;
        }
        if caret < *start + chars {
            let head: String = word.chars().take(caret - *start).collect();
            return column + display_width(&head);
        }
        column += display_width(word) + 1;
    }
    column.saturating_sub(1)
}

/// `text`'s newline-separated paragraphs with the char index each starts
/// at, so a caret in the text can be located in a row.
fn paragraphs(text: &str) -> Vec<(&str, usize)> {
    let mut out = Vec::new();
    let mut offset = 0;
    for paragraph in text.split('\n') {
        out.push((paragraph, offset));
        offset += paragraph.chars().count() + 1;
    }
    out
}

/// One paragraph's whitespace-separated words, each with the char index
/// it starts at in the whole text.
///
/// `split_whitespace` on its own loses that index — which is what a caret
/// needs to find its row — so the walk is by `char_indices`: a byte index
/// cannot be counted into a char index without walking the prefix.
fn words(paragraph: &str, offset: usize) -> Vec<(usize, &str)> {
    let mut out: Vec<(usize, &str)> = Vec::new();
    let mut word: Option<(usize, usize)> = None;
    for (char_pos, (byte, character)) in paragraph.char_indices().enumerate() {
        if character.is_whitespace() {
            if let Some((start, start_byte)) = word.take() {
                out.push((offset + start, &paragraph[start_byte..byte]));
            }
        } else if word.is_none() {
            word = Some((char_pos, byte));
        }
    }
    if let Some((start, start_byte)) = word {
        out.push((offset + start, &paragraph[start_byte..]));
    }
    out
}

/// Where `word` breaks at `width` columns: the byte offset of the first
/// character that would straddle the edge, or `None` when there is
/// nothing to carry to the next row.
///
/// The break is at a character boundary by definition — splitting a
/// wide glyph would draw half of it.
fn break_at_columns(word: &str, width: usize) -> Option<usize> {
    let mut taken: usize = 0;
    for (offset, character) in word.char_indices() {
        taken += display_width(&character.to_string());
        if taken > width {
            return (offset > 0).then_some(offset);
        }
    }
    // Everything fit after all: `display_width` of the whole string can
    // be narrower than the sum of its characters (an emoji ZWJ sequence
    // is two columns as a string, several characters wide apart).
    None
}

/// How many rows `text` occupies at `width` columns.
///
/// Counts [`wrap_row_text`], so it is the number of rows the renderer
/// will actually draw. Greedy and word-aware: a word longer than the
/// window is broken rather than allowed to run off it, and empty text is
/// still one row (the cursor has to have somewhere to sit). Explicit
/// newlines split.
pub fn wrapped_rows(text: &str, width: usize) -> u16 {
    wrapped_rows_at(text, width, width)
}

/// How many rows `text` occupies when its first row may use only
/// `first_width` columns.
///
/// This is the count for anything drawn through a role tag: the tag
/// narrows row one and nothing else. Counting those rows at `width`
/// instead is not an approximation — it is a different number, because a
/// line too wide for the tag but narrower than the window becomes two
/// rows under that count and one under the drawing. A scroll clamp built
/// on it reaches past the history it was measuring and empties the
/// window at the top, so the count takes the same two widths the rows
/// are built with.
pub fn wrapped_rows_at(text: &str, first_width: usize, width: usize) -> u16 {
    let rows = wrap_row_text(text, first_width, width).len();
    // A frame is `u16` rows tall at most, and never zero: a terminal
    // with no window size must not be able to overflow this.
    u16::try_from(rows).unwrap_or(u16::MAX).max(1)
}

/// The role tag a row carries, or `None` for a row that carries none.
pub(crate) fn tag_for(role: Role) -> Option<&'static str> {
    match role {
        Role::User => Some("you:"),
        Role::Assistant => Some("eve:"),
        Role::System => Some("sys:"),
    }
}

/// The columns one entry's text may use on its first row: the window
/// less the role tag.
///
/// The rows and the row count must agree on this, or a scroll clamps at
/// a boundary the drawing never had.
pub(crate) fn entry_text_width(entry: &ChatLine, width: usize) -> usize {
    let indent = tag_for(entry.role).map_or(0, |tag| display_width(tag) + 1);
    width.saturating_sub(indent).max(1)
}

/// Rows `entry` occupies at `width`, counted rather than built.
///
/// The count takes the tag-narrowed first row the rows are built with
/// (`wrapped_rows_at`), not the plain window width: a line that fits a
/// continuation row but not the tagged first row is one drawn row and
/// two counted rows, and a clamp sized from that count reaches past the
/// history and blanks the window at the top.
pub(crate) fn entry_row_count(entry: &ChatLine, width: usize) -> u16 {
    wrapped_rows_at(&entry.text, entry_text_width(entry, width), width)
}

/// Every row the transcript occupies at `width` columns.
///
/// Both the window and the view's scroll bounds come from this, so they
/// cannot disagree about how long the history is: the renderer clamps
/// what it draws to it, and the driver tells the view the same number so
/// `Home` is a position rather than a request. Saturating at `u16::MAX`
/// rows because that is the width of an offset — a transcript longer
/// than a frame cannot scroll further in any case.
pub fn transcript_rows(view: &SessionView, width: u16) -> u16 {
    let width = usize::from(width);
    view.lines()
        .iter()
        .try_fold(0u16, |total, entry| {
            total.checked_add(entry_row_count(entry, width))
        })
        .unwrap_or(u16::MAX)
}

/// The geometry of one frame, told to the view in the same call.
///
/// The view answers navigation keys with a scroll offset and needs two
/// numbers to make that offset mean anything: how tall the transcript
/// region is, because that is what a page is, and how many rows the
/// history reaches back above it. Both come from here — the regions from
/// [`regions`], the rows from [`transcript_rows`] with the same wrap
/// engine the renderer draws with — so a surface cannot set one and guess
/// the other, and a caller never re-derives either by hand.
///
/// Pure geometry: nothing is drawn and nothing is read. It costs one
/// count of the transcript's rows, which the width-keyed wrap cache in
/// `tui-read-v0.md` will make O(viewport); the renderer counts the same
/// rows for its own clamp, and until the cache lands a frame pays for
/// that twice.
pub fn fit_scroll(view: &mut SessionView, area: Rect) -> Regions {
    let regions = regions(area, view);
    view.set_viewport_height(regions.transcript.height);
    view.set_max_scroll(
        transcript_rows(view, regions.transcript.width).saturating_sub(regions.transcript.height),
    );
    regions
}

/// Splits the frame bottom-up: input first, then the permission hint,
/// then the banner, then the tool strip, and the transcript takes what
/// is left over.
///
/// The order is the priority order from the contract. Under pressure
/// the transcript is what gives way — never the actionable words.
pub fn regions(area: Rect, view: &SessionView) -> Regions {
    // Bottom-up: the composer is the last thing on screen and the
    // transcript the first, so the cursor is where the operator's hand
    // already is.
    let mut remaining = area.height;
    let mut row = area.y + area.height;

    // Input grows with a wrapped draft; it is never truncated while the
    // transcript still has rows to yield.
    let inner = usize::from(area.width.saturating_sub(2)).max(1);
    let wanted = wrapped_rows(view.input(), inner)
        .saturating_add(2)
        .max(INPUT_MIN_ROWS);
    let input_height = wanted.min(remaining);
    remaining -= input_height;
    row -= input_height;
    let input = Rect {
        x: area.x,
        y: row,
        width: area.width,
        height: input_height,
    };

    let permission_height = u16::from(u8::from(view.permission().is_some())).min(remaining);
    remaining -= permission_height;
    row -= permission_height;
    let permission = Rect {
        x: area.x,
        y: row,
        width: area.width,
        height: permission_height,
    };

    let banner_height = u16::from(u8::from(view.banner().is_some())).min(remaining);
    remaining -= banner_height;
    row -= banner_height;
    let banner = Rect {
        x: area.x,
        y: row,
        width: area.width,
        height: banner_height,
    };

    // A tool row per call, clamped to what the frame has left.
    let tool_rows = u16::try_from(view.tools().len()).unwrap_or(u16::MAX);
    let tools_height = tool_rows.min(remaining);
    remaining -= tools_height;
    row -= tools_height;
    let tools = Rect {
        x: area.x,
        y: row,
        width: area.width,
        height: tools_height,
    };

    let transcript = Rect {
        x: area.x,
        y: area.y,
        width: area.width,
        height: remaining,
    };

    Regions {
        transcript,
        tools,
        permission,
        banner,
        input,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eve_web::view::ToolStatus;

    fn area(height: u16) -> Rect {
        Rect {
            x: 0,
            y: 0,
            width: 80,
            height,
        }
    }

    fn view_with_everything() -> SessionView {
        let mut view = SessionView::new();
        view.push_user("hello");
        view.begin_assistant();
        view.append_chunk("hi");
        view.set_tool("bash", ToolStatus::Running);
        view.show_error("tool execution failed");
        view.show_permission("shell", "rm -rf /tmp/x");
        view
    }

    #[test]
    fn a_quiet_view_gives_the_transcript_everything_but_the_input() {
        let view = SessionView::new();
        let regions = regions(area(24), &view);
        assert_eq!(regions.input.height, INPUT_MIN_ROWS);
        assert_eq!(
            regions.transcript.height, 21,
            "the transcript is the flex region"
        );
        assert_eq!(regions.banner.height, 0, "no banner, no row");
        assert_eq!(regions.permission.height, 0, "no approval, no row");
        assert_eq!(regions.tools.height, 0, "no tool calls, no strip");
        assert_eq!(regions.rows(), 24, "and nothing overlaps or is lost");
    }

    #[test]
    fn every_region_gets_its_row_when_the_view_has_all_of_them() {
        let regions = regions(area(24), &view_with_everything());
        assert_eq!(regions.tools.height, 1);
        assert_eq!(regions.permission.height, 1);
        assert_eq!(regions.banner.height, 1);
        assert_eq!(regions.input.height, INPUT_MIN_ROWS);
        assert_eq!(regions.rows(), 24);
        // Bottom-up: input last on screen, transcript first.
        assert_eq!(regions.input.y, 21);
        assert_eq!(regions.permission.y, 20);
        assert_eq!(regions.banner.y, 19);
        assert_eq!(regions.tools.y, 18);
        assert_eq!(regions.transcript.y, 0);
    }

    #[test]
    fn a_tall_draft_grows_the_input_and_takes_from_the_transcript() {
        let mut view = SessionView::new();
        view.insert_char('x');
        let draft =
            "a long draft that will not fit on one row of an eighty column window and has to wrap";
        for character in draft.chars() {
            view.insert_char(character);
        }
        let regions = regions(area(24), &view);
        assert!(
            regions.input.height > INPUT_MIN_ROWS,
            "the input grows with its draft: {:?}",
            regions.input
        );
        assert!(
            regions.input.height <= 24,
            "and is clamped to the window: {:?}",
            regions.input
        );
        assert_eq!(regions.rows(), 24, "the transcript made room");
    }

    #[test]
    fn under_pressure_the_transcript_gives_way_never_the_actionable_words() {
        // Five rows, a tool strip, a banner and an approval prompt all
        // asking for space at once.
        let regions = regions(area(5), &view_with_everything());
        assert_eq!(regions.input.height, INPUT_MIN_ROWS, "input keeps its rows");
        assert_eq!(regions.rows(), 5, "the frame is accounted for");
        assert_eq!(
            regions.transcript.height, 0,
            "the transcript is what yields when everything does not fit"
        );
    }

    #[test]
    fn degenerate_areas_never_panic_or_oversubscribe() {
        for height in 0..=4u16 {
            for width in [0u16, 1, 2, 79, 80, 200] {
                let region = Rect {
                    x: 0,
                    y: 0,
                    width,
                    height,
                };
                let regions = regions(region, &view_with_everything());
                assert_eq!(
                    regions.rows(),
                    height,
                    "every row is claimed exactly once at {width}x{height}"
                );
                for rect in [
                    regions.transcript,
                    regions.tools,
                    regions.permission,
                    regions.banner,
                    regions.input,
                ] {
                    assert_eq!(rect.x, 0);
                    assert_eq!(rect.width, width);
                    assert!(rect.height <= height);
                }
            }
        }
    }

    #[test]
    fn display_width_is_columns_not_bytes_or_chars() {
        assert_eq!(display_width("abc"), 3);
        assert_eq!(
            display_width("e\u{301}"),
            1,
            "a combining mark is zero-width"
        );
        assert_eq!(display_width("\u{754c}"), 2, "a wide character is two");
        assert_eq!(display_width(""), 0);
    }

    #[test]
    fn wrapping_counts_rows_the_way_the_renderer_will_draw_them() {
        assert_eq!(wrapped_rows("", 80), 1, "an empty draft still has a row");
        assert_eq!(wrapped_rows("short", 80), 1);
        assert_eq!(wrapped_rows("aaa bbb ccc", 7), 2, "one word must wrap");
        assert_eq!(wrapped_rows("aaa\nbbb", 80), 2, "newlines split");
        // A word wider than the window is broken rather than clipped.
        assert_eq!(wrapped_rows("abcdefgh", 4), 2);
        // Wide characters are counted in columns.
        assert_eq!(wrapped_rows("\u{754c}\u{754c}\u{754c}", 4), 2);
        // A wide word too long for the window leaves its last row short
        // by a column — a two-column glyph cannot straddle the edge —
        // which pushes the word after it onto a row of its own. Counting
        // that remainder in arithmetic instead cost a row here.
        let wide = "\u{754c}".repeat(26);
        assert_eq!(
            wrapped_rows(&format!("{wide} {}", "a".repeat(25)), 39),
            3,
            "an odd width with wide text still counts every row drawn"
        );
        // A window narrower than one glyph: nothing can be broken off
        // the front, so the row overflows. Re-deriving the remainder
        // from the same word used to spin here forever and then panic on
        // the `u16` row count.
        assert_eq!(wrapped_rows(&"\u{754c}".repeat(4), 1), 1);
    }

    /// Counting a tagged first row counts it *narrower*, which is not a
    /// rounding of the same number.
    ///
    /// Anything drawn behind a role tag wraps row one against the tag's
    /// columns and every later row against the window. Counting those
    /// rows at the window width instead gave a line that fits a
    /// continuation row but not the tagged first row two rows instead of
    /// one — a clamp sized from that count reaches past the history it
    /// measured, and the transcript's top scrolls to nothing.
    /// A caret lands where the operator's hand is, in columns and not
    /// in bytes or characters.
    ///
    /// The column is *display* width: a two-column glyph advances it by
    /// two and a combining mark by none. Counting `chars()` puts the
    /// caret inside a wide glyph — half a character past the edge of what
    /// is drawn — and counting bytes puts it further still.
    #[test]
    fn a_caret_lands_in_display_columns() {
        // ASCII: one column per character, exactly.
        assert_eq!(
            wrap_row_text_with_caret("hello", 20, 20, Some(3)),
            (vec!["hello".to_string()], Some((0, 3)))
        );
        assert_eq!(
            wrap_row_text_with_caret("hello", 20, 20, Some(5)),
            (vec!["hello".to_string()], Some((0, 5))),
            "a caret at the end of the text sits after the last character"
        );

        // Wide: each glyph is two columns, so the caret after three
        // characters is six columns along, not three.
        let wide = "\u{754c}\u{754c}\u{754c}";
        assert_eq!(
            wrap_row_text_with_caret(wide, 20, 20, Some(1)),
            (vec![wide.to_string()], Some((0, 2))),
            "a wide glyph is two columns"
        );

        // Combining: the mark adds no column, so the caret after the base
        // character and after the mark are the same place.
        let combining = "e\u{301}x";
        assert_eq!(display_width(combining), 2);
        assert_eq!(
            wrap_row_text_with_caret(combining, 20, 20, Some(1)),
            (vec![combining.to_string()], Some((0, 1))),
            "a combining mark is not a column"
        );
        assert_eq!(
            wrap_row_text_with_caret(combining, 20, 20, Some(2)),
            (vec![combining.to_string()], Some((0, 1))),
            "and the character after it is at the same column"
        );

        // Mixed: ASCII, wide, combining, ASCII — the case a byte index
        // gets wrong three times in four characters.
        let mixed = "a\u{754c}e\u{301}b";
        assert_eq!(display_width(mixed), 5);
        for (caret, column) in [(0, 0), (1, 1), (2, 3), (3, 4), (4, 4)] {
            assert_eq!(
                wrap_row_text_with_caret(mixed, 20, 20, Some(caret)).1,
                Some((0, column)),
                "char {caret} of {mixed:?} is at display column {column}"
            );
        }
    }

    /// The caret follows the text onto the next row at a break, and to
    /// the end of a row that a too-long word was broken across.
    #[test]
    fn a_caret_follows_the_rows_it_wraps_onto() {
        // "aa bb cc" at six columns: "aa bb" then "cc".
        assert_eq!(
            wrap_row_text_with_caret("aa bb cc", 6, 6, Some(0)).0,
            vec!["aa bb".to_string(), "cc".to_string()]
        );
        assert_eq!(
            wrap_row_text_with_caret("aa bb cc", 6, 6, Some(3)),
            (vec!["aa bb".to_string(), "cc".to_string()], Some((0, 3))),
            "immediately before the `b`, which is drawn in column 3"
        );
        assert_eq!(
            wrap_row_text_with_caret("aa bb cc", 6, 6, Some(5)),
            (vec!["aa bb".to_string(), "cc".to_string()], Some((0, 5))),
            "and at the caret between the words"
        );
        assert_eq!(
            wrap_row_text_with_caret("aa bb cc", 6, 6, Some(6)).1,
            Some((1, 0)),
            "the first character of the second row"
        );
        assert_eq!(
            wrap_row_text_with_caret("aa bb cc", 6, 6, Some(8)).1,
            Some((1, 2)),
            "and the end of the text"
        );

        // A word longer than the window is broken by the engine; the
        // caret inside the piece that went to the next row is there, not
        // in the truncated first half.
        let long = "abcdefgh";
        assert_eq!(
            wrap_row_text_with_caret(long, 4, 4, Some(2)).1,
            Some((0, 2)),
            "inside the piece that stayed"
        );
        assert_eq!(
            wrap_row_text_with_caret(long, 4, 4, Some(6)).1,
            Some((1, 2)),
            "inside the piece that was carried over"
        );

        // An empty draft has a row, and the caret is at its start.
        assert_eq!(
            wrap_row_text_with_caret("", 20, 20, Some(0)),
            (vec![String::new()], Some((0, 0)))
        );

        // A *wrapped* row carrying a wide glyph: the second row's column
        // is measured from that row's own start, and the row's end is a
        // display width. Counting characters instead is a column short
        // for every wide glyph already behind the caret.
        let mixed = "aa \u{754c} bb";
        assert_eq!(
            wrap_row_text_with_caret(mixed, 6, 6, Some(5)).0,
            vec!["aa \u{754c}".to_string(), "bb".to_string()]
        );
        // chars: a(0) a(1) space(2) \u{754c}(3) space(4) b(5) b(6)
        for (caret, row, column) in [(3, 0, 3), (4, 0, 5), (5, 1, 0), (6, 1, 1), (7, 1, 2)] {
            assert_eq!(
                wrap_row_text_with_caret(mixed, 6, 6, Some(caret)).1,
                Some((row, column)),
                "caret at char {caret} of {mixed:?} is row {row}, column {column}"
            );
        }

        // A combining mark moves the caret not at all, on a wrapped row
        // either.
        let combining = "aa e\u{301} bb";
        assert_eq!(
            wrap_row_text_with_caret(combining, 6, 6, Some(4)).1,
            wrap_row_text_with_caret(combining, 6, 6, Some(5)).1,
            "the mark is not a column"
        );
    }

    #[test]
    fn a_narrowed_first_row_is_counted_at_its_own_width() {
        for text in [
            "",
            "short",
            "a b c d e f g h i j k l",
            "one\ntwo two two\nthree three",
            &"x".repeat(40),
            &"\u{754c}".repeat(30),
        ] {
            for first_width in 1..=40usize {
                for width in 1..=40usize {
                    assert_eq!(
                        usize::from(wrapped_rows_at(text, first_width, width)),
                        wrap_row_text(text, first_width, width).len(),
                        "counted rows must equal drawn rows for {text:?} with \
                         a first row of {first_width} and a window of {width}"
                    );
                }
            }
        }
        // The disagreement this exists for, as numbers. A short first
        // line takes the tag, and every line after it is drawn at the
        // 40-column window — where 36 columns fits — so this text is
        // three drawn rows. Counted at 35 columns for every row it is
        // five, which is the two-row-per-line over-count that scrolled
        // the transcript's top to nothing.
        let text = format!("done\n{}\n{}", "x".repeat(36), "x".repeat(36));
        assert_eq!(wrap_row_text(&text, 35, 40).len(), 3);
        assert_eq!(usize::from(wrapped_rows_at(&text, 35, 40)), 3);
        assert_eq!(usize::from(wrapped_rows(&text, 35)), 5);
    }

    /// Where the break falls, asserted against an oracle that is not the
    /// engine: `count` glyphs of two columns each, split into rows of
    /// `width / 2` whole glyphs. A break that ignored the glyph width
    /// would still fill a row — just with twice the columns, and one
    /// row fewer than the glyphs need.
    #[test]
    fn an_oversized_wide_word_breaks_at_the_last_glyph_that_fits() {
        for count in 1..=24usize {
            let word = "\u{754c}".repeat(count);
            for width in 2..=40usize {
                let rows = wrap_row_text(&word, width, width);
                let per_row = width / 2;
                let expected = count.div_ceil(per_row);
                assert_eq!(
                    rows.len(),
                    expected,
                    "{count} glyphs at {width} columns: {rows:?}"
                );
                for (index, row) in rows.iter().enumerate() {
                    let glyphs = row.chars().count();
                    let want = if index + 1 == expected {
                        count - per_row * (expected - 1)
                    } else {
                        per_row
                    };
                    assert_eq!(
                        glyphs,
                        want,
                        "row {index} of {count} glyphs at {width} columns: \
                         {row:?} ({} columns)",
                        display_width(row)
                    );
                }
            }
        }
    }
}
