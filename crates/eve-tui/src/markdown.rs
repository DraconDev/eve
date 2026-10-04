//! The markdown subset `docs/design/tui-read-v0.md` specifies, for
//! assistant lines.
//!
//! Bounded markdown, not a parser: one walk over the characters, no
//! nesting, and every unclosed marker rendered literally rather than
//! swallowing the rest of the line. The subset is a *reader* concern —
//! the point is that an answer's headings and code read as such in a
//! terminal, not that a document round-trips.
//!
//! What it is not: HTML, links, tables, nested lists, block quotes
//! deeper than one level, or anything that would need a stack. `_` is
//! never a marker, so `snake_case` survives intact; only `*` italicizes.
//!
//! Two passes, both O(chars), and the second is why: a fence has to be
//! known to pair *within one `ChatLine`* before the first of the pair can
//! be hidden, and that is lookahead no single forward walk can do. Fence
//! pairing is one scan over the lines; interpretation is one scan over the
//! characters. Everything else happens in that single character pass, so
//! the `O(chars)` bound the contract states holds exactly.

/// What a run of characters is drawn as. The contract's table is the
/// whole vocabulary; there is no "link" because there are no links.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    /// Not marked: drawn with the line's own style.
    Plain,
    /// `# text` / `## text` — bold, markers stripped.
    Heading,
    /// `**bold**` — bold.
    Bold,
    /// `*italic*` — italic.
    Italic,
    /// `` `code` `` — distinct colour, contents literal.
    Code,
    /// The `> ` prefix of a quoted line — dimmed.
    Quote,
}

/// One marked run, as a half-open **char** range into [`Interpreted::text`].
///
/// Char ranges because that is what the wrap pass reports for its rows:
/// a run measured in bytes would split a multi-byte glyph across two
/// styles, or panic outright on a char boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Run {
    pub start: usize,
    pub end: usize,
    pub mark: Mark,
}

/// A line's cleaned text plus the style runs over it.
///
/// `text` is what the reader sees: markers removed, literals kept. The
/// runs index into it. The two together are the entire output — the
/// contract allows no allocation beyond the cleaned string and its runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Interpreted {
    pub text: String,
    pub runs: Vec<Run>,
}

/// The fence triple this subset recognises, and nothing longer.
const FENCE: &str = "```";

/// Interprets one `ChatLine`'s text.
///
/// Callers decide *whether* to call this: user and system lines are never
/// interpreted, because a message that quotes code is not a document to be
/// marked up.
pub fn interpret(text: &str) -> Interpreted {
    let lines = split_lines(text);
    let fenced = fence_states(&lines);
    let mut out = String::with_capacity(text.len());
    let mut runs: Vec<Run> = Vec::new();
    // Char index in `out`, tracked as we append: run offsets are char
    // offsets and recomputing them by walking would be a second pass per
    // run, which is O(chars * runs).
    let mut at = 0usize;

    for (index, line) in lines.iter().enumerate() {
        if index > 0 {
            out.push('\n');
            at += 1;
        }
        match fenced[index] {
            Fence::Delimiter => {
                // The markers are hidden, so the row is blank. A blank
                // row costs no characters, which is why it is not pushed
                // as a newline of its own above.
            }
            Fence::Unpaired => {
                // An unpaired fence is literal text, and literal means
                // verbatim: the whole line is emitted without the inline
                // scan. It has to be, because the inline rules would
                // otherwise eat the very markers the contract says to
                // show — three backticks read as an empty code run plus a
                // stray literal one, which rendered the fence as two
                // backticks and silently lost a character.
                push_text(&mut out, &mut at, line);
            }
            Fence::Inside => {
                // Fenced rows are literal: markers inside a fence are
                // text, so `**not bold**` stays those characters.
                push_text(&mut out, &mut at, line);
            }
            Fence::Literal => interpret_line(line, &mut out, &mut at, &mut runs),
        }
    }

    Interpreted { text: out, runs }
}

/// Where a line sits with respect to a fence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fence {
    /// Ordinary text: interpreted.
    Literal,
    /// A ``` line whose pair was found: its markers are hidden.
    Delimiter,
    /// A ``` line with no partner: emitted verbatim.
    Unpaired,
    /// Between a paired fence's delimiters: literal rows.
    Inside,
}

/// The lines of one `ChatLine`, without their separators.
///
/// Splitting on `\n` and iterating is a single walk; nothing here
/// rescans the text.
fn split_lines(text: &str) -> Vec<&str> {
    text.split('\n').collect()
}

/// Pairs fences within this line-set, once.
///
/// An unpaired fence is `Literal` — both the delimiter and everything
/// after it — because the contract says an unclosed fence is literal
/// text. That is also what keeps fence state out of the windowed
/// renderer: pairing never reaches past one `ChatLine`.
fn fence_states(lines: &[&str]) -> Vec<Fence> {
    let mut states = vec![Fence::Literal; lines.len()];
    let mut open: Option<usize> = None;
    for (index, line) in lines.iter().enumerate() {
        if !is_fence_line(line) {
            continue;
        }
        match open {
            None => {
                states[index] = Fence::Delimiter;
                open = Some(index);
            }
            Some(started) => {
                states[index] = Fence::Delimiter;
                for inner in states.iter_mut().take(index).skip(started + 1) {
                    *inner = Fence::Inside;
                }
                open = None;
            }
        }
    }
    if let Some(started) = open {
        // Unclosed: the opening delimiter is verbatim text — see
        // `Fence::Unpaired` — and the lines after it are ordinary lines
        // again, because an unpaired fence opened no region.
        states[started] = Fence::Unpaired;
        for inner in states.iter_mut().skip(started + 1) {
            *inner = Fence::Literal;
        }
    }
    states
}

/// A line whose first non-space characters are the fence triple.
fn is_fence_line(line: &str) -> bool {
    line.trim_start().starts_with(FENCE)
}

/// One ordinary line: its block prefix, then the inline scan.
fn interpret_line(line: &str, out: &mut String, at: &mut usize, runs: &mut Vec<Run>) {
    // `# ` / `## ` heading. Bold for the whole line, markers stripped, and
    // not scanned again for inline markers: the contract says a heading is
    // a bold line, and nesting is not in the subset.
    for hashes in ["## ", "# "] {
        if let Some(rest) = line.strip_prefix(hashes) {
            let start = *at;
            push_text(out, at, rest);
            runs.push(Run {
                start,
                end: *at,
                mark: Mark::Heading,
            });
            return;
        }
    }
    // `> ` quote: the prefix itself is the dimmed run, and the rest is
    // ordinary text that may still carry inline markers.
    if let Some(rest) = line.strip_prefix("> ") {
        let start = *at;
        push_text(out, at, "> ");
        runs.push(Run {
            start,
            end: *at,
            mark: Mark::Quote,
        });
        interpret_inline(rest, out, at, runs);
        return;
    }
    // `- ` bullet: the marker is kept, so only the rest is scanned.
    if let Some(rest) = line.strip_prefix("- ") {
        push_text(out, at, "- ");
        interpret_inline(rest, out, at, runs);
        return;
    }
    interpret_inline(line, out, at, runs);
}

/// The inline scan: one pass over the line's characters.
///
/// Every marker is either closed on this line or emitted literally. A
/// marker that never closes advances by the marker itself, so the rest of
/// the line is still scanned — that is the "never swallows the line" half
/// of the rule, and it is why the failure path does not `return`.
fn interpret_inline(line: &str, out: &mut String, at: &mut usize, runs: &mut Vec<Run>) {
    let chars: Vec<char> = line.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        match chars[i] {
            // A code run's contents are literal: whatever markers are in
            // there are characters, which is the other half of the rule.
            '`' => match find(&chars, i + 1, '`') {
                Some(close) => {
                    let start = *at;
                    for character in &chars[i + 1..close] {
                        push_char(out, at, *character);
                    }
                    runs.push(Run {
                        start,
                        end: *at,
                        mark: Mark::Code,
                    });
                    i = close + 1;
                }
                None => {
                    push_char(out, at, '`');
                    i += 1;
                }
            },
            '*' if chars.get(i + 1) == Some(&'*') => {
                let body = i + 2;
                match find_pair(&chars, body) {
                    Some(close) => {
                        let start = *at;
                        for character in &chars[body..close] {
                            push_char(out, at, *character);
                        }
                        runs.push(Run {
                            start,
                            end: *at,
                            mark: Mark::Bold,
                        });
                        i = close + 2;
                    }
                    None => {
                        push_text(out, at, "**");
                        i += 2;
                    }
                }
            }
            '*' => match find(&chars, i + 1, '*') {
                Some(close) => {
                    let start = *at;
                    for character in &chars[i + 1..close] {
                        push_char(out, at, *character);
                    }
                    runs.push(Run {
                        start,
                        end: *at,
                        mark: Mark::Italic,
                    });
                    i = close + 1;
                }
                None => {
                    push_char(out, at, '*');
                    i += 1;
                }
            },
            // `_` is never a marker, so it falls through to the literal
            // arm with no special case anywhere in this function.
            character => {
                push_char(out, at, character);
                i += 1;
            }
        }
    }
}

/// The index of the first `needle` at or after `from`.
fn find(chars: &[char], from: usize, needle: char) -> Option<usize> {
    (from..chars.len()).find(|i| chars[*i] == needle)
}

/// The index of a closing `**`, found as the next `*` with another
/// beside it.
///
/// Requiring the pair is what stops `**bold` from matching the `*` of a
/// later `*italic*` and turning half the line bold.
fn find_pair(chars: &[char], from: usize) -> Option<usize> {
    (from..chars.len()).find(|i| chars[*i] == '*' && chars.get(i + 1) == Some(&'*'))
}

fn push_text(out: &mut String, at: &mut usize, text: &str) {
    for character in text.chars() {
        push_char(out, at, character);
    }
}

fn push_char(out: &mut String, at: &mut usize, character: char) {
    out.push(character);
    *at += 1;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(text: &str) -> String {
        interpret(text).text
    }

    fn marks(text: &str) -> Vec<Mark> {
        let parsed = interpret(text);
        parsed.runs.iter().map(|run| run.mark).collect()
    }

    /// The substring a run covers, so a fixture asserts *which characters
    /// were marked* and not merely that some run exists.
    fn covered(text: &str) -> Vec<(Mark, String)> {
        let parsed = interpret(text);
        let chars: Vec<char> = parsed.text.chars().collect();
        parsed
            .runs
            .iter()
            .map(|run| {
                (
                    run.mark,
                    chars[run.start..run.end].iter().collect::<String>(),
                )
            })
            .collect()
    }

    /// Every table row, each asserted through the production parser.
    #[test]
    fn every_row_of_the_contract_table() {
        // `# text`, `## text` at line start -> bold heading, stripped.
        assert_eq!(plain("# Title"), "Title");
        assert_eq!(marks("# Title"), vec![Mark::Heading]);
        assert_eq!(
            covered("# Title"),
            vec![(Mark::Heading, "Title".to_string())]
        );
        assert_eq!(plain("## Two"), "Two");
        assert_eq!(marks("## Two"), vec![Mark::Heading]);

        // `**bold**` -> bold run.
        assert_eq!(plain("say **loud** now"), "say loud now");
        assert_eq!(
            covered("say **loud** now"),
            vec![(Mark::Bold, "loud".to_string())]
        );

        // `*italic*` -> italic run.
        assert_eq!(plain("a *b* c"), "a b c");
        assert_eq!(covered("a *b* c"), vec![(Mark::Italic, "b".to_string())]);

        // `` `code` `` -> code run, contents literal.
        assert_eq!(plain("run `cargo test` now"), "run cargo test now");
        assert_eq!(
            covered("run `cargo test` now"),
            vec![(Mark::Code, "cargo test".to_string())]
        );

        // `- item` at line start -> bullet row, marker KEPT.
        assert_eq!(plain("- first"), "- first");
        assert_eq!(marks("- first"), vec![], "a bullet marks nothing");

        // `> quote` at line start -> dimmed prefix run.
        assert_eq!(plain("> quoted"), "> quoted");
        assert_eq!(covered("> quoted"), vec![(Mark::Quote, "> ".to_string())]);
    }

    /// A fence hides its markers and makes the rows between literal.
    #[test]
    fn fences_hide_their_markers_and_their_rows_are_literal() {
        let parsed = interpret("before\n```rust\nlet **x** = 1;\n```\nafter");
        assert_eq!(parsed.text, "before\n\nlet **x** = 1;\n\nafter");
        assert!(
            parsed.runs.is_empty(),
            "nothing inside a fence is marked, and the fence markers are gone: {:?}",
            parsed.runs
        );
        assert!(
            !parsed.text.contains("```"),
            "a paired fence shows no markers"
        );
    }

    /// An unclosed fence is literal text — the contract's explicit bound
    /// that keeps fence state inside one `ChatLine`.
    ///
    /// "Literal" is asserted as *verbatim*: all three backticks are still
    /// there. An earlier version let the unpaired line fall through to the
    /// inline scan, where the code rule read ``` ``` ``` as an empty code
    /// run plus one stray literal backtick, so the fence rendered as two
    /// backticks and a character vanished. The lines *after* it are
    /// ordinary lines — an unpaired fence opened no region, so there is
    /// nothing for them to be literal with respect to.
    #[test]
    fn an_unclosed_fence_is_literal() {
        let parsed = interpret("```\n**still bold**");
        assert_eq!(
            parsed.text, "```\nstill bold",
            "the unpaired fence shows all three of its backticks"
        );
        assert_eq!(
            covered("```\n**still bold**"),
            vec![(Mark::Bold, "still bold".to_string())],
            "a line after an unpaired fence is an ordinary line again"
        );
    }

    /// Every unclosed marker renders literally and never swallows the line.
    #[test]
    fn every_unclosed_marker_is_literal() {
        for (source, expected) in [
            ("**never closed", "**never closed"),
            ("*never closed", "*never closed"),
            ("`never closed", "`never closed"),
            ("a **b c", "a **b c"),
            ("x *y z", "x *y z"),
            ("q `r s", "q `r s"),
        ] {
            let parsed = interpret(source);
            assert_eq!(parsed.text, expected, "{source:?} must render literally");
            assert!(
                parsed.runs.is_empty(),
                "{source:?} must not produce a run: {:?}",
                parsed.runs
            );
        }
    }

    /// `_` is never a marker: `snake_case` survives, and `_x_` does not
    /// italicize.
    #[test]
    fn underscore_is_always_literal() {
        assert_eq!(
            plain("call snake_case_name now"),
            "call snake_case_name now"
        );
        assert_eq!(marks("call snake_case_name now"), vec![]);
        assert_eq!(plain("_not italic_"), "_not italic_");
        assert_eq!(marks("_not italic_"), vec![]);
        assert_eq!(plain("__bold__ stays"), "__bold__ stays");
        assert_eq!(marks("__bold__ stays"), vec![]);
    }

    /// Markers inside a code run are characters, not markers.
    #[test]
    fn code_contents_are_literal() {
        let parsed = interpret("`**not bold**`");
        assert_eq!(parsed.text, "**not bold**");
        assert_eq!(
            covered("`**not bold**`"),
            vec![(Mark::Code, "**not bold**".to_string())]
        );
        assert_eq!(interpret("`*a*`").text, "*a*");
    }

    /// Run offsets are **char** offsets, which is what the wrap pass
    /// reports. A byte offset would split a multi-byte glyph across two
    /// styles; this is the fixture that would catch it.
    #[test]
    fn runs_are_measured_in_characters_not_bytes() {
        let parsed = interpret("héllo **wörld** — ok");
        let chars: Vec<char> = parsed.text.chars().collect();
        for run in &parsed.runs {
            assert_eq!(
                chars[run.start..run.end].iter().collect::<String>(),
                if run.mark == Mark::Bold {
                    "wörld".to_string()
                } else {
                    String::new()
                },
                "a run must slice on char boundaries"
            );
        }
        assert_eq!(parsed.text, "héllo wörld — ok");
    }

    /// Empty and degenerate input still yields something drawable.
    #[test]
    fn degenerate_lines_are_stable() {
        for source in ["", "**", "**`", "`*", "****", "#", "# ", "-", ">"] {
            let parsed = interpret(source);
            assert!(
                parsed.runs.iter().all(|run| run.start <= run.end),
                "{source:?} produced an inverted run"
            );
            assert!(
                parsed
                    .runs
                    .iter()
                    .all(|run| { parsed.text.chars().count() >= run.end }),
                "{source:?} produced a run past the end of the text"
            );
        }
    }

    /// Runs never overlap and are in order, so a row can be styled by
    /// walking them once.
    #[test]
    fn runs_are_ordered_and_disjoint() {
        let parsed = interpret("# H\n\ntext **b** and *i* and `c`\n- item **x**");
        let mut previous_end = 0usize;
        for run in &parsed.runs {
            assert!(
                run.start >= previous_end,
                "runs must be ordered and disjoint: {:?}",
                parsed.runs
            );
            previous_end = run.end;
        }
    }
}
