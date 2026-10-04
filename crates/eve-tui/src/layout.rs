//! Region geometry: every rectangle is a pure function of view state
//! and area, recomputed from scratch each frame.
//!
//! Nothing here draws or reads I/O, so every layout rule below is
//! assertable without a terminal — which is the point, because the rules
//! that matter (input keeps its rows when the transcript is squeezed,
//! the permission hint survives a narrow window) are exactly the ones
//! that are painful to check by eye over ssh.

use eve_web::view::SessionView;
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

/// How many rows `text` occupies at `width` columns.
///
/// Greedy and word-aware: a word longer than the window is broken rather
/// than allowed to run off it, and empty text is still one row (the
/// cursor has to have somewhere to sit). Explicit newlines split.
pub fn wrapped_rows(text: &str, width: usize) -> u16 {
    let width = width.max(1);
    let mut rows: u16 = 0;
    for paragraph in text.split('\n') {
        if paragraph.is_empty() {
            rows += 1;
            continue;
        }
        let mut used: usize = 0;
        for word in paragraph.split_whitespace() {
            let word_width = display_width(word);
            if used == 0 {
                used = word_width;
            } else if used + 1 + word_width <= width {
                used += 1 + word_width;
            } else {
                rows = rows.saturating_add(1);
                used = word_width;
            }
            // A word wider than the window is broken into as many rows as
            // it needs — by arithmetic, not by re-splitting it. A loop
            // here re-derived the same remainder from the same word and
            // never finished: `rows` climbed to `u16::MAX` and the frame
            // panicked with an overflow on any terminal too narrow to
            // hold the word, which includes a pty with no window size.
            if word_width > width {
                let extra = word_width - 1;
                let added = u16::try_from(extra / width).unwrap_or(u16::MAX);
                rows = rows.saturating_add(added);
                used = (extra % width) + 1;
            }
        }
        rows = rows.saturating_add(1);
    }
    rows.max(1)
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
    }
}
