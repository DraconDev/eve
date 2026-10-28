//! Line-oriented prompt/result adapter.
//!
//! Pipes and scripts keep plain line discipline: one bounded line
//! in, one settled result out, no escape sequences ever. A real
//! terminal gets a byte-wise line editor (completion, history)
//! that exists only while a line is being read; the terminal is
//! restored to its saved state before a turn runs, so approvals,
//! cancellation, and output keep the plain contract. The editor
//! enters its mode through the `stty` subprocess and std reads —
//! this crate carries no terminal library.

use crate::complete::{candidates, common_prefix, CompletionContext, History};
use crate::paint::{board, render_reply, Palette};
use crate::session::{ChatSession, TurnPump};
use eve_frontend::view::display_width;
use std::io::{BufRead, Write};

const MAX_LINE_BYTES: usize = 64 * 1024;

/// Read a bounded input line without allocating for an unbounded pipe.
fn line(input: &mut dyn BufRead) -> Result<Option<String>, String> {
    let mut bytes = Vec::new();
    loop {
        let available = input.fill_buf().map_err(|e| format!("read input: {e}"))?;
        if available.is_empty() {
            if bytes.is_empty() {
                return Ok(None);
            }
            break;
        }
        let count = available
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(available.len(), |at| at + 1);
        if bytes.len() + count > MAX_LINE_BYTES {
            return Err(format!("input line exceeds {MAX_LINE_BYTES} bytes"));
        }
        let ended = available[count - 1] == b'\n';
        bytes.extend_from_slice(&available[..count]);
        input.consume(count);
        if ended {
            break;
        }
    }
    let text = String::from_utf8(bytes).map_err(|_| "input must be UTF-8".to_string())?;
    Ok(Some(text.trim_end_matches(['\r', '\n']).to_string()))
}

/// Keep untrusted result/question text from controlling the terminal.
/// Newlines and tabs are ordinary plain-text formatting; other control
/// characters (including ESC and C1 terminal controls) are discarded.
pub(crate) fn printable(text: &str) -> String {
    text.chars()
        .filter(|ch| !ch.is_control() || matches!(ch, '\n' | '\t'))
        .collect()
}

fn question(
    input: &mut dyn BufRead,
    diagnostics: &mut dyn Write,
    detail: &str,
) -> Result<bool, String> {
    loop {
        writeln!(diagnostics, "{} [y/n]", printable(detail))
            .and_then(|_| diagnostics.flush())
            .map_err(|e| format!("write question: {e}"))?;
        match line(input)?.as_deref().map(str::trim) {
            Some("y" | "Y" | "yes" | "YES") => return Ok(true),
            Some("n" | "N" | "no" | "NO") => return Ok(false),
            None => return Err("input ended while approval was required; not approved".to_string()),
            _ => {
                writeln!(diagnostics, "answer y or n; no permission has been granted")
                    .map_err(|e| format!("write question: {e}"))?;
            }
        }
    }
}

/// Returns whether every submitted turn succeeded. Questions use the same
/// line input as prompts, but are consumed only while a question is pending.
pub(crate) fn run(
    chat: &mut ChatSession,
    input: &mut dyn BufRead,
    output: &mut dyn Write,
    diagnostics: &mut dyn Write,
    interactive: bool,
    pump: &mut dyn TurnPump,
) -> Result<bool, String> {
    loop {
        if interactive {
            write!(diagnostics, "eve> ")
                .and_then(|_| diagnostics.flush())
                .map_err(|e| format!("write prompt: {e}"))?;
        }
        let Some(text) = line(input)? else {
            return Ok(!chat.run_failed());
        };
        if text.trim().is_empty() {
            continue;
        }
        // A pipe is a prompt stream, not a key stream: `/login` is
        // a terminal affordance (the key is read at a masked
        // prompt), so a piped line is never a credential and the
        // next line is never consumed as one. The line falls
        // through to the session, which names the working path.
        if !settle(chat, &text, input, output, diagnostics, pump, None)? {
            return Ok(!chat.run_failed());
        }
    }
}

/// Submit one line and print its settled outcome. Returns `false`
/// when the line ended the session. Shared by the plain loop and
/// the interactive editor so a submitted line settles identically
/// however it was typed.
#[allow(clippy::too_many_arguments)]
fn settle(
    chat: &mut ChatSession,
    text: &str,
    input: &mut dyn BufRead,
    output: &mut dyn Write,
    diagnostics: &mut dyn Write,
    pump: &mut dyn TurnPump,
    paint: Option<&Palette>,
) -> Result<bool, String> {
    let result = chat.prompt_turn(text, pump, &mut |detail| {
        question(input, diagnostics, detail)
    });
    match result {
        Ok(None) => Ok(false),
        Ok(Some(reply)) => {
            // Painting is a terminal-only layer over the settled
            // text: with no palette (pipes, scripts) the bytes are
            // exactly what the plain loop has always printed.
            let clean = printable(&reply);
            let rendered = match paint {
                Some(palette) => render_reply(palette, text.trim_start().starts_with('/'), &clean),
                None => clean,
            };
            writeln!(output, "{rendered}")
                .and_then(|_| output.flush())
                .map_err(|e| format!("write result: {e}"))?;
            Ok(true)
        }
        Err(error) => {
            let rendered = match paint {
                Some(palette) => palette.error.wrap(&format!("eve: {}", printable(&error))),
                None => format!("eve: {}", printable(&error)),
            };
            writeln!(diagnostics, "{rendered}").map_err(|e| format!("write error: {e}"))?;
            Ok(true)
        }
    }
}

// -------------------------------------------------------------------
// Interactive terminal editor (stdin/stderr are terminals only)
// -------------------------------------------------------------------

/// What one edited line came to. `Cancelled` is Ctrl-C on the
/// editing line itself: nothing was submitted, so nothing settles.
#[derive(Debug, PartialEq, Eq)]
enum EditedLine {
    Line(String),
    Eof,
    Cancelled,
}

/// Saved terminal state (`stty -g`) restored when the guard drops.
/// The guard exists only while a line is being edited; a running
/// turn always sees the operator's original terminal settings.
#[derive(Debug)]
struct TermGuard {
    saved: String,
}

/// Terminal width (`stty size` prints "rows cols"), for fitting
/// the suggestion line on one physical row.
fn terminal_width() -> Option<usize> {
    let output = std::process::Command::new("stty")
        .arg("size")
        .stdin(std::process::Stdio::inherit())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    let cols: usize = text.split_whitespace().nth(1)?.parse().ok()?;
    (cols >= 20).then_some(cols)
}

fn saved_term_state() -> Option<String> {
    // `stty` describes its stdin, and `output()` would give it a
    // null stdin by default — inherit so it sees the terminal.
    let output = std::process::Command::new("stty")
        .arg("-g")
        .stdin(std::process::Stdio::inherit())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let saved = String::from_utf8(output.stdout).ok()?;
    let saved = saved.trim().to_string();
    (!saved.is_empty()).then_some(saved)
}

impl TermGuard {
    fn enter(saved: &str) -> Option<Self> {
        let status = std::process::Command::new("stty")
            .args(["raw", "-echo"])
            .status()
            .ok()?;
        if !status.success() {
            return None;
        }
        Some(Self {
            saved: saved.to_string(),
        })
    }
}

impl Drop for TermGuard {
    fn drop(&mut self) {
        let _ = std::process::Command::new("stty").arg(&self.saved).status();
    }
}

/// Saved terminal state with echo turned off, restored when the guard
/// drops.
///
/// This is the *other* terminal mode from [`TermGuard`]: canonical line
/// discipline stays on, so the operator still gets line editing and
/// Ctrl-D still means "no line", but the tty does not echo what they
/// type. It is what a credential prompt needs — a key that reaches the
/// screen is a key in the scrollback, in the screen share, and in the
/// `script` transcript.
#[derive(Debug)]
struct EchoGuard {
    saved: String,
}

impl EchoGuard {
    fn enter() -> Option<Self> {
        let saved = saved_term_state()?;
        let status = std::process::Command::new("stty")
            .arg("-echo")
            .stdin(std::process::Stdio::inherit())
            .status()
            .ok()?;
        if !status.success() {
            return None;
        }
        Some(Self { saved })
    }
}

impl Drop for EchoGuard {
    fn drop(&mut self) {
        let _ = std::process::Command::new("stty")
            .arg(&self.saved)
            .stdin(std::process::Stdio::inherit())
            .status();
    }
}

/// Reads one line from the terminal with echo off.
///
/// Returns the line without its terminator (`Ok(Some(""))` for an empty
/// line), or `Ok(None)` when the operator sent EOF without a line — the
/// abort. A terminal that cannot turn echo off is an error, never a
/// fallback to an echoing read: a key that is printed is a key that
/// leaked, so the caller must refuse rather than degrade.
/// Read one secret line, printing `prompt` only once the terminal
/// will not echo it.
///
/// The order matters: the echo guard is entered *before* the prompt
/// goes out, so there is no window in which a key typed in answer to
/// the prompt is echoed onto the screen and into the scrollback. A
/// prompt printed first invites exactly that race, and a loaded
/// machine wins it.
pub(crate) fn read_secret_line_with_prompt(prompt: Option<&str>) -> Result<Option<String>, String> {
    let Some(guard) = EchoGuard::enter() else {
        return Err("cannot turn terminal echo off for the key prompt".to_string());
    };
    if let Some(prompt) = prompt {
        eprintln!("{prompt}");
    }
    let stdin = std::io::stdin();
    let mut handle = stdin.lock();
    let read = line(&mut handle);
    drop(guard);
    Ok(read?.map(|text| text.trim().to_string()))
}

/// Byte-wise line editor state. The buffer is `Vec<char>` so the
/// cursor is a character index and redraw never splits UTF-8.
#[derive(Debug)]
struct Editor {
    history: History,
    buffer: Vec<char>,
    cursor: usize,
    /// Index into history while navigating, `None` on the draft.
    nav: Option<usize>,
    draft: Vec<char>,
    /// How many menu rows the auto-suggestion list currently
    /// occupies below the prompt (0 = none) and must clear.
    list_rows: usize,
    /// Terminal width in columns; the suggestion line is truncated
    /// to fit one physical row so the cursor-up that follows it
    /// always lands back on the prompt line.
    width: usize,
    /// The buffer's length in bytes. The line cap is a byte cap, like
    /// the piped path's: the journal stores bytes, and a line of
    /// four-byte characters is four times the bytes of the same
    /// number of ASCII ones. Kept alongside the buffer so the cap
    /// check stays O(1) per keystroke.
    bytes: usize,
    /// The stashed draft's length in bytes, kept in step with
    /// [`Editor::draft`].
    draft_bytes: usize,
    /// Theme painting for the prompt and suggestion menu.
    paint: Palette,
    /// Secret entry (login keys): the buffer renders as bullets,
    /// no suggestions are computed, and the caller never records
    /// the line in history.
    mask: bool,
    /// Prompt label override for secret entry.
    prompt_override: Option<String>,
}

impl Editor {
    fn new(history: History) -> Self {
        Self {
            history,
            buffer: Vec::new(),
            cursor: 0,
            nav: None,
            draft: Vec::new(),
            list_rows: 0,
            width: 80,
            bytes: 0,
            draft_bytes: 0,
            paint: Palette::default(),
            mask: false,
            prompt_override: None,
        }
    }

    fn text(&self) -> String {
        self.buffer.iter().collect()
    }

    fn reset(&mut self) {
        self.buffer.clear();
        self.bytes = 0;
        self.cursor = 0;
        self.nav = None;
        self.draft.clear();
        self.draft_bytes = 0;
    }

    /// Replaces the whole buffer, keeping the byte count in step.
    fn set_buffer(&mut self, chars: Vec<char>) {
        self.bytes = chars.iter().map(|ch| ch.len_utf8()).sum();
        self.buffer = chars;
    }

    /// Removes the character at the cursor, keeping the byte count in
    /// step.
    fn remove_at_cursor(&mut self) {
        if let Some(removed) = self.buffer.get(self.cursor).copied() {
            self.buffer.remove(self.cursor);
            self.bytes = self.bytes.saturating_sub(removed.len_utf8());
        }
    }

    /// The suggestion menu for the current buffer, as a titled,
    /// bordered block of aligned columns.
    ///
    /// Typing `/mo` must *show* the options, not wait for Tab: this
    /// renders under the prompt on every redraw. Only slash lines
    /// auto-show; ordinary prompts stay clean (Tab still completes
    /// paths and arguments anywhere).
    ///
    /// The block is framed and titled because a bare list of names
    /// reads as part of whatever frame is above it — on screen it was
    /// a column of names with no hint that it was a menu, no title,
    /// and no count. The fullscreen surface's list says all three in
    /// its border, and this says them the same way. Styling lives in
    /// `redraw`; this stays plain text so the layout is
    /// unit-testable.
    fn suggestion_rows(&self, context: &CompletionContext) -> Vec<String> {
        if self.mask {
            return Vec::new();
        }
        let line = self.text();
        if !line.starts_with('/') {
            return Vec::new();
        }
        let cursor_byte: usize = self.buffer[..self.cursor]
            .iter()
            .map(|ch| ch.len_utf8())
            .sum();
        let Some(completion) = candidates(context, &line, cursor_byte) else {
            return Vec::new();
        };
        let all: Vec<String> = completion
            .candidates
            .iter()
            .map(|candidate| candidate.text.clone())
            .collect();
        if all.is_empty() {
            return Vec::new();
        }
        const MAX_ROWS: usize = 4;
        // Columns, not characters: a candidate holding a wide glyph
        // occupies two cells, so a char count would leave the
        // columns after it misaligned.
        let widest = all
            .iter()
            .map(|candidate| display_width(candidate))
            .max()
            .unwrap_or(0);
        // The block's frame costs three columns of the width — the
        // left border, its space and the right border — so the
        // candidates get the rest, and a column never exceeds that
        // budget. Without the cap a single long candidate (a path, a
        // model id) made `column` wider than the terminal and every
        // row of the block hard-wrapped into a staircase; the fitting
        // rule this comment describes was never implemented.
        const FRAME: usize = 3;
        let budget = self.width.saturating_sub(FRAME).max(1);
        let column = (widest + 2).min(budget);
        let columns = (budget / column.max(1)).max(1);
        let shown = (columns * MAX_ROWS).min(all.len());
        let mut content: Vec<String> = all[..shown]
            .chunks(columns)
            .map(|chunk| {
                let mut row = String::new();
                for candidate in chunk {
                    // A candidate wider than its column is clipped to
                    // it rather than allowed to widen the block; the
                    // menu is a chooser, and the operator can read the
                    // rest in the composer once it is inserted.
                    let mut used = 0;
                    for ch in candidate.chars() {
                        let width = display_width(&ch.to_string());
                        if used + width > column.saturating_sub(0) {
                            break;
                        }
                        used += width;
                        row.push(ch);
                    }
                    for _ in used..column {
                        row.push(' ');
                    }
                }
                row.trim_end().to_string()
            })
            .collect();
        if all.len() > shown {
            content.push(format!("… +{} more", all.len() - shown));
        }
        // The title names the menu and says how many candidates there
        // are; the border says the block is a block.
        let title = format!("commands · {shown} of {}", all.len());
        // The title always has a rule between it and the corner: a
        // title that touches the frame reads as a border that ran out.
        // The title names the count and can outrun every candidate
        // once the column is capped, so it is clipped to the budget
        // rather than allowed to widen the block: `┌ ` + title +
        // ` ` + `┐` has to fit the terminal too. Clipping here rather
        // than subtracting from `text_area` is what keeps the
        // `text_area - title - 1` rule-fill arithmetic from going
        // negative on a narrow terminal — that subtraction panicked
        // with an overflow before this.
        let title: String = {
            let room = budget.saturating_sub(2).max(1);
            let mut out = String::new();
            let mut used = 0;
            for ch in title.chars() {
                let width = display_width(&ch.to_string());
                if used + width > room {
                    break;
                }
                used += width;
                out.push(ch);
            }
            out
        };
        let text_area = content
            .iter()
            .map(|row| display_width(row))
            .max()
            .unwrap_or(0)
            .max(display_width(&title) + 1)
            .min(budget.saturating_sub(1));
        let mut rows = Vec::with_capacity(content.len() + 2);
        rows.push(format!(
            "┌ {title} {}┐",
            "─".repeat(text_area.saturating_sub(display_width(&title) + 1))
        ));
        for row in &content {
            rows.push(format!(
                "│ {row}{}│",
                " ".repeat(text_area.saturating_sub(display_width(row)))
            ));
        }
        rows.push(format!("└{}┘", "─".repeat(text_area + 1)));
        rows
    }

    /// Erase the suggestion menu below the prompt, leaving the
    /// cursor back on the prompt line.
    fn clear_list(&mut self, diagnostics: &mut dyn Write) -> Result<(), String> {
        if self.list_rows > 0 {
            for _ in 0..self.list_rows {
                write!(diagnostics, "\r\n\u{1b}[K")
                    .map_err(|e| format!("write candidates: {e}"))?;
            }
            write!(diagnostics, "\u{1b}[{}A", self.list_rows)
                .map_err(|e| format!("write candidates: {e}"))?;
            self.list_rows = 0;
        }
        Ok(())
    }

    fn redraw(
        &mut self,
        diagnostics: &mut dyn Write,
        context: &CompletionContext,
    ) -> Result<(), String> {
        let text = self.text();
        let before = self.cursor;
        let rows = self.suggestion_rows(context);
        let label = self
            .prompt_override
            .clone()
            .unwrap_or_else(|| "eve> ".to_string());
        let prompt = self.paint.user.wrap(&label);
        let shown = if self.mask {
            "•".repeat(self.buffer.len())
        } else {
            text
        };
        write!(diagnostics, "\r\u{1b}[K{prompt}{shown}")
            .map_err(|e| format!("write prompt: {e}"))?;
        self.clear_list(diagnostics)?;
        for (index, row) in rows.iter().enumerate() {
            // The block is drawn in the card's chrome roles, the way
            // the start card is: the title leads, the frame recedes,
            // and the candidates read at full value. The system's
            // italic gray is unreadable on most dark grounds, and a
            // menu is picked by reading — so the candidates are not
            // the operator's words, but they are painted to be read,
            // not to recede.
            //
            // The frame is identified by *position*, not by prefix:
            // candidate rows also begin with `│`, so a prefix test
            // paints them in the frame's role and `card_value` never
            // reaches a candidate. Index 0 is the top rule (a title
            // plus the border glyphs); the last row is the bottom
            // rule; everything between is content, and its leading
            // and trailing `│` are repainted as frame.
            let is_top = index == 0;
            let is_bottom = index + 1 == rows.len();
            let styled = if is_top {
                self.paint.card_title.wrap(row)
            } else if is_bottom {
                self.paint.card_border.wrap(row)
            } else {
                frame_content(row, &self.paint)
            };
            write!(diagnostics, "\r\n\u{1b}[K{styled}")
                .map_err(|e| format!("write candidates: {e}"))?;
        }
        if !rows.is_empty() {
            write!(diagnostics, "\u{1b}[{}A", rows.len())
                .map_err(|e| format!("write candidates: {e}"))?;
            self.list_rows = rows.len();
        }
        // The caret is placed by terminal columns, over the text that
        // is actually on screen. A character count puts it in the
        // wrong cell as soon as the line holds a wide glyph, and the
        // masked prompt draws bullets rather than the buffer, so the
        // prefix that is measured has to be the drawn one.
        let shown_chars: Vec<char> = shown.chars().collect();
        let drawn_prefix: String = shown_chars.iter().take(before).collect();
        let column = display_width(&label) + display_width(&drawn_prefix);
        write!(diagnostics, "\r\u{1b}[{}C", column)
            .and_then(|_| diagnostics.flush())
            .map_err(|e| format!("write prompt: {e}"))
    }

    /// Move past (and clear) a shown suggestion menu before the
    /// edited line is submitted or cancelled, so settled output
    /// never prints over stale candidates.
    fn park_list(&mut self, diagnostics: &mut dyn Write) -> Result<(), String> {
        self.clear_list(diagnostics)
    }

    fn insert(&mut self, ch: char) {
        // The cap is a byte cap, like the piped path's: the journal
        // stores bytes, and a line of four-byte characters is four
        // times the bytes of the same number of ASCII ones.
        if self.bytes + ch.len_utf8() > MAX_LINE_BYTES {
            return;
        }
        self.buffer.insert(self.cursor, ch);
        self.bytes += ch.len_utf8();
        self.cursor += 1;
    }

    fn recall(&mut self, entries_index: usize) {
        if let Some(entry) = self.history.entries().get(entries_index) {
            self.set_buffer(entry.chars().collect());
            self.cursor = self.buffer.len();
        }
    }

    fn history_up(&mut self) {
        let count = self.history.entries().len();
        if count == 0 {
            return;
        }
        match self.nav {
            None => {
                self.draft = self.buffer.clone();
                self.draft_bytes = self.bytes;
                self.nav = Some(count - 1);
            }
            Some(0) => return,
            Some(at) => self.nav = Some(at - 1),
        }
        if let Some(at) = self.nav {
            self.recall(at);
        }
    }

    fn history_down(&mut self) {
        let Some(at) = self.nav else {
            return;
        };
        if at + 1 >= self.history.entries().len() {
            self.nav = None;
            self.buffer = std::mem::take(&mut self.draft);
            self.bytes = self.draft_bytes;
            self.draft_bytes = 0;
            self.cursor = self.buffer.len();
        } else {
            self.nav = Some(at + 1);
            self.recall(at + 1);
        }
    }

    fn complete(
        &mut self,
        diagnostics: &mut dyn Write,
        context: &CompletionContext,
    ) -> Result<(), String> {
        // A masked buffer holds a key, not a word: completing it
        // would rewrite part of a pasted key with a filesystem
        // path and store the corrupted value.
        if self.mask {
            return Ok(());
        }
        let line = self.text();
        let cursor_byte: usize = self.buffer[..self.cursor]
            .iter()
            .map(|ch| ch.len_utf8())
            .sum();
        let Some(completion) = candidates(context, &line, cursor_byte) else {
            return Ok(());
        };
        if completion.candidates.is_empty() {
            return Ok(());
        }
        let token = &line[completion.start..cursor_byte];
        let replacement: Option<String> = if completion.candidates.len() == 1 {
            let mut only = completion
                .candidates
                .first()
                .expect("one candidate checked")
                .text
                .clone();
            if !only.ends_with('/') {
                only.push(' ');
            }
            Some(only)
        } else {
            let shared = common_prefix(&completion.candidates);
            if shared.len() > token.len() {
                Some(shared)
            } else {
                None
            }
        };
        match replacement {
            Some(replacement) => {
                let mut next = String::with_capacity(line.len() + replacement.len());
                next.push_str(&line[..completion.start]);
                next.push_str(&replacement);
                next.push_str(&line[cursor_byte..]);
                let new_cursor = next[..completion.start + replacement.len()].chars().count();
                self.set_buffer(next.chars().collect());
                self.cursor = new_cursor;
                self.redraw(diagnostics, context)
            }
            None => self.redraw(diagnostics, context),
        }
    }

    /// Read one edited line. Assumes the terminal is already in
    /// the editor's mode (or the input is a test cursor); always
    /// leaves the prompt line terminated before returning a line.
    fn read_line(
        &mut self,
        input: &mut dyn BufRead,
        diagnostics: &mut dyn Write,
        context: &CompletionContext,
    ) -> Result<EditedLine, String> {
        self.reset();
        self.redraw(diagnostics, context)?;
        loop {
            let Some(byte) = next_byte(input)? else {
                if self.buffer.is_empty() {
                    return Ok(EditedLine::Eof);
                }
                return Ok(EditedLine::Line(self.text()));
            };
            match byte {
                b'\r' | b'\n' => {
                    self.park_list(diagnostics)?;
                    write!(diagnostics, "\r\n")
                        .and_then(|_| diagnostics.flush())
                        .map_err(|e| format!("write prompt: {e}"))?;
                    return Ok(EditedLine::Line(self.text()));
                }
                0x03 => {
                    self.park_list(diagnostics)?;
                    write!(diagnostics, "^C\r\n")
                        .and_then(|_| diagnostics.flush())
                        .map_err(|e| format!("write prompt: {e}"))?;
                    self.reset();
                    return Ok(EditedLine::Cancelled);
                }
                0x04 => {
                    if self.buffer.is_empty() {
                        return Ok(EditedLine::Eof);
                    }
                }
                b'\t' => self.complete(diagnostics, context)?,
                0x7f | 0x08 => {
                    if self.cursor > 0 {
                        self.cursor -= 1;
                        self.remove_at_cursor();
                        self.redraw(diagnostics, context)?;
                    }
                }
                0x01 => {
                    self.cursor = 0;
                    self.redraw(diagnostics, context)?;
                }
                0x05 => {
                    self.cursor = self.buffer.len();
                    self.redraw(diagnostics, context)?;
                }
                0x0b => {
                    let removed: usize = self.buffer[self.cursor..]
                        .iter()
                        .map(|ch| ch.len_utf8())
                        .sum();
                    self.buffer.truncate(self.cursor);
                    self.bytes = self.bytes.saturating_sub(removed);
                    self.redraw(diagnostics, context)?;
                }
                0x15 => {
                    self.buffer.clear();
                    self.bytes = 0;
                    self.cursor = 0;
                    self.redraw(diagnostics, context)?;
                }
                0x1b => {
                    self.escape(input, diagnostics, context)?;
                }
                0x00..=0x1f => {}
                _ => {
                    if let Some(ch) = read_char(input, byte)? {
                        self.insert(ch);
                        self.redraw(diagnostics, context)?;
                    }
                }
            }
        }
    }

    /// Read one secret line (a login key): bullets instead of the
    /// text, no suggestions, and the buffer is wiped on every exit
    /// path. `None` is an abort (Ctrl-C / Ctrl-D), never a key.
    fn read_secret(
        &mut self,
        input: &mut dyn BufRead,
        diagnostics: &mut dyn Write,
        provider: &str,
    ) -> Result<Option<String>, String> {
        self.mask = true;
        self.prompt_override = Some(format!("{provider} key: "));
        // A key is not a word: the secret prompt offers no
        // completion, so it needs no completion snapshot.
        let context = CompletionContext::default();
        let read = self.read_line(input, diagnostics, &context);
        self.mask = false;
        self.prompt_override = None;
        self.reset();
        match read? {
            EditedLine::Line(text) => Ok(Some(text)),
            EditedLine::Eof | EditedLine::Cancelled => Ok(None),
        }
    }

    fn escape(
        &mut self,
        input: &mut dyn BufRead,
        diagnostics: &mut dyn Write,
        context: &CompletionContext,
    ) -> Result<(), String> {
        // CSI (`ESC [`) and SS3 (`ESC O`) both carry cursor keys;
        // which one arrives depends on the terminal's cursor mode.
        if !matches!(next_byte(input)?, Some(b'[' | b'O')) {
            return Ok(());
        }
        match next_byte(input)? {
            Some(b'A') => {
                self.history_up();
                self.redraw(diagnostics, context)
            }
            Some(b'B') => {
                self.history_down();
                self.redraw(diagnostics, context)
            }
            Some(b'C') => {
                if self.cursor < self.buffer.len() {
                    self.cursor += 1;
                }
                self.redraw(diagnostics, context)
            }
            Some(b'D') => {
                self.cursor = self.cursor.saturating_sub(1);
                self.redraw(diagnostics, context)
            }
            Some(b'H') => {
                self.cursor = 0;
                self.redraw(diagnostics, context)
            }
            Some(b'F') => {
                self.cursor = self.buffer.len();
                self.redraw(diagnostics, context)
            }
            None => Ok(()),
            Some(lead) => {
                // A CSI sequence whose byte after `ESC [` is not one of
                // the plain letters above. Two shapes matter:
                //
                //   `ESC [ <n> ~`          — Home, Insert, End, PgUp,
                //                            PgDn, F5..F8
                //   `ESC [ <n> ; <m> <f>`  — a modified letter key
                //
                // Both end at a byte in 0x40..=0x7E, and everything
                // before it is a parameter. The old code consumed only
                // `lead` and returned, so the REST of the sequence was
                // typed as text: `ESC [ 1 ~` (xterm Home) inserted a
                // literal `~` into the prompt, and Ctrl-Right
                // (`ESC [ 1 ; 5 C`) inserted `;5C`.
                //
                // `lead` was already consumed by the match above, so it
                // is the sequence's first parameter byte, not the final
                // one — passing it on as `first` keeps the numbered
                // forms (`ESC [ 3 ~` is Delete) working.
                let mut params = String::new();
                let mut current = Some(lead);
                loop {
                    let Some(byte) = current else {
                        // EOF mid-sequence: the terminal went away
                        // rather than sending a key.
                        return Ok(());
                    };
                    if (0x40..=0x7e).contains(&byte) {
                        if byte != b'~' {
                            // A final letter: `ESC [ 1 ; 5 C` and the
                            // like. Nothing here is bound to a modified
                            // key, and guessing at one is worse than
                            // doing nothing.
                            return Ok(());
                        }
                        self.apply_csi(&params);
                        return self.redraw(diagnostics, context);
                    }
                    params.push(byte as char);
                    current = next_byte(input)?;
                }
            }
        }
    }

    /// Apply a `~`-terminated CSI sequence's parameters to the line.
    ///
    /// The numbered forms are the only ones with meaning here. A key
    /// without a binding does nothing, which is the contract for an
    /// unrecognised key: a key the surface does not name is a key that
    /// does nothing, never a character nobody asked for.
    fn apply_csi(&mut self, params: &str) {
        match params {
            // Home (xterm and rxvt spellings), End, and Delete.
            "1" | "7" => self.cursor = 0,
            "4" | "8" => self.cursor = self.buffer.len(),
            "3" => {
                if self.cursor < self.buffer.len() {
                    self.remove_at_cursor();
                }
            }
            // Insert, PgUp, PgDn, F5..F8: no binding in this editor.
            _ => {}
        }
    }
}

/// Paint one menu content row: the candidate text in the value role,
/// and the frame's own two glyphs in the border role.
///
/// The row is `│ candidates… │`, and the interesting part is the
/// middle. Painting the whole row in one role is what made the menu
/// a dim box with a bright title: a candidate is read, so it wears
/// the value role, and only the two `│` that hold the box together
/// wear the frame's.
///
/// A row with no leading `│` (the menu's `… +N more` footer, when it
/// has one) is content all the way through, so it takes the value
/// role whole.
fn frame_content(row: &str, palette: &Palette) -> String {
    let Some(rest) = row.strip_prefix('│') else {
        return palette.card_value.wrap(row);
    };
    match rest.strip_suffix('│') {
        Some(middle) => format!(
            "{}{}{}",
            palette.card_border.wrap("│"),
            palette.card_value.wrap(middle),
            palette.card_border.wrap("│")
        ),
        None => format!(
            "{}{}",
            palette.card_border.wrap("│"),
            palette.card_value.wrap(rest)
        ),
    }
}

fn next_byte(input: &mut dyn BufRead) -> Result<Option<u8>, String> {
    let available = input.fill_buf().map_err(|e| format!("read input: {e}"))?;
    let Some(byte) = available.first().copied() else {
        return Ok(None);
    };
    input.consume(1);
    Ok(Some(byte))
}

/// Decode one UTF-8 character whose lead byte was already read.
/// Invalid sequences are dropped, matching the plain path's
/// refusal to act on non-UTF-8 input without killing the editor.
fn read_char(input: &mut dyn BufRead, lead: u8) -> Result<Option<char>, String> {
    if lead.is_ascii() {
        return Ok(Some(lead as char));
    }
    let width = if lead >= 0xf0 {
        4
    } else if lead >= 0xe0 {
        3
    } else if lead >= 0xc0 {
        2
    } else {
        return Ok(None);
    };
    let mut bytes = vec![lead];
    for _ in 1..width {
        match next_byte(input)? {
            Some(byte) => bytes.push(byte),
            None => return Ok(None),
        }
    }
    Ok(std::str::from_utf8(&bytes)
        .ok()
        .and_then(|text| text.chars().next()))
}

/// A submitted `/login` line, parsed by the driver: the key is
/// never a command argument, so a login line carries no secret
/// into the journal, the history, or the view.
enum LoginArgs {
    NotLogin,
    Bad(String),
    Ready(String, Option<String>),
}

fn parse_login(text: &str) -> LoginArgs {
    let mut words = text.split_whitespace();
    if words.next() != Some("/login") {
        return LoginArgs::NotLogin;
    }
    let args: Vec<&str> = words.collect();
    match args.as_slice() {
        [provider] => LoginArgs::Ready(provider.to_string(), None),
        [provider, base_url] => LoginArgs::Ready(provider.to_string(), Some(base_url.to_string())),
        _ => LoginArgs::Bad("usage: /login <provider> [base-url]".to_string()),
    }
}

/// Store the key (0600 credential store, as shell login does) and
/// attach the provider to the running session. Key-optional local
/// providers connect with an empty key and store nothing.
fn do_login(
    chat: &mut ChatSession,
    provider: &str,
    base_url: Option<&str>,
    key: &str,
) -> Result<String, String> {
    let key = key.trim();
    if key.is_empty() && !eve_provider::key_optional(provider) {
        return Err("empty key: nothing stored".to_string());
    }
    if !key.is_empty() {
        let path = eve_config::credentials::default_path()
            .map_err(|error| format!("credentials path: {error}"))?;
        eve_config::credentials::store(&path, provider, key, base_url.unwrap_or(""))
            .map_err(|error| format!("login failed: {error}"))?;
    }
    chat.attach_provider(provider)
}

/// The interactive loop: editor for input, plain contract for
/// everything after a line is submitted. Falls back to [`run`]
/// when the terminal cannot be put in the editor's mode, so a
/// missing `stty` degrades to today's behavior instead of wedging.
pub(crate) fn run_interactive(
    chat: &mut ChatSession,
    input: &mut dyn BufRead,
    output: &mut dyn Write,
    diagnostics: &mut dyn Write,
    pump: &mut dyn TurnPump,
) -> Result<bool, String> {
    let Some(saved) = saved_term_state() else {
        return run(chat, input, output, diagnostics, true, pump);
    };
    let mut editor = Editor::new(History::load(History::default_path()));
    if let Some(width) = terminal_width() {
        editor.width = width;
    }
    editor.paint = Palette::load();
    let mut boarded = false;
    loop {
        // The raw-mode guard is entered before the line read and
        // held until the surface knows what to do with the line.
        //
        // It has to outlast the line read. A `/login` line is
        // followed by a *second* read — the masked key prompt — and
        // dropping the guard between the two put the terminal back
        // in the operator's own settings for the width of two `stty`
        // calls. In that window a Ctrl-C was not a cancel: the
        // terminal was in canonical mode again, so the tty turned
        // the byte into a SIGINT for the whole foreground process
        // group. The session went down with it, and so did the shell
        // behind it. The guard now covers both reads, so the key is
        // read with echo off and a Ctrl-C aborts the login the way
        // the prompt promises.
        let Some(guard) = TermGuard::enter(&saved) else {
            // The line editor is unavailable, so the loop falls back
            // to plain line discipline. Say so: the operator has
            // already seen the startup board and would otherwise
            // watch Tab completion and history stop working with no
            // explanation.
            let _ = writeln!(
                diagnostics,
                "eve: the terminal editor is unavailable here; continuing with plain line input (no completion, no history)"
            );
            let _ = diagnostics.flush();
            return run(chat, input, output, diagnostics, true, pump);
        };
        let edited = {
            if !boarded {
                // First paint: the start card (the brand, the facts,
                // the standing notice) boxed in theme colors. Only
                // after the editor's mode actually engaged, so the
                // plain fallback never claims it.
                editor.paint = Palette::load();
                // The line surface's card: the shared facts plus this
                // session's own inventory, because this surface has
                // no strip and no palette to carry them.
                let block = chat.line_start_block();
                // The editor's raw mode has no output post-processing:
                // a bare \n would staircase, so the board's line
                // endings become \r\n for this write.
                let board_text = board(&block, editor.width, &editor.paint).replace('\n', "\r\n");
                write!(diagnostics, "{board_text}")
                    .and_then(|_| diagnostics.flush())
                    .map_err(|e| format!("write board: {e}"))?;
                boarded = true;
            }
            // One completion snapshot per edited line: the redraw
            // menu and the Tab completion both read it, and
            // rebuilding it per keystroke re-read every provider
            // catalog twice for every character typed. A switch on
            // the previous line is still what this line sees.
            let context = chat.completion_context();
            editor.read_line(input, diagnostics, &context)
        };
        match edited? {
            EditedLine::Eof => {
                drop(guard);
                return Ok(!chat.run_failed());
            }
            EditedLine::Cancelled => {
                drop(guard);
                continue;
            }
            EditedLine::Line(text) => {
                if text.trim().is_empty() {
                    drop(guard);
                    continue;
                }
                match parse_login(&text) {
                    LoginArgs::Bad(usage) => {
                        // The guard goes first: the answer is written
                        // with a bare newline, which only lands
                        // right in the operator's own terminal mode.
                        drop(guard);
                        writeln!(
                            diagnostics,
                            "{}",
                            editor.paint.error.wrap(&format!("eve: {usage}"))
                        )
                        .map_err(|e| format!("write error: {e}"))?;
                        continue;
                    }
                    LoginArgs::Ready(provider, base_url) => {
                        // The masked read is the same interaction,
                        // not a new one, so the guard is still held:
                        // the key is read with echo off, and a Ctrl-C
                        // aborts the login instead of signalling the
                        // process group. The /login line itself is
                        // never pushed to history and never reaches
                        // the session.
                        let key = editor.read_secret(input, diagnostics, &provider)?;
                        drop(guard);
                        match key {
                            Some(key) => match do_login(chat, &provider, base_url.as_deref(), &key)
                            {
                                Ok(line) => {
                                    writeln!(
                                        output,
                                        "{}",
                                        render_reply(&editor.paint, true, &line)
                                    )
                                    .and_then(|_| output.flush())
                                    .map_err(|e| format!("write result: {e}"))?;
                                }
                                Err(error) => {
                                    // The key was refused or could not be
                                    // stored, so the credential operation
                                    // failed: the run says so, the way
                                    // `eve login` says it with a non-zero
                                    // exit.
                                    chat.note_run_failure();
                                    writeln!(
                                        diagnostics,
                                        "{}",
                                        editor.paint.error.wrap(&format!("eve: {error}"))
                                    )
                                    .map_err(|e| format!("write error: {e}"))?;
                                }
                            },
                            None => {
                                // An aborted key prompt stored nothing,
                                // and `eve login` reports an abort the
                                // same way: a non-zero exit.
                                chat.note_run_failure();
                                writeln!(
                                    diagnostics,
                                    "{}",
                                    editor.paint.system.wrap("login aborted: nothing stored")
                                )
                                .map_err(|e| format!("write error: {e}"))?;
                            }
                        }
                        continue;
                    }
                    LoginArgs::NotLogin => {
                        // A turn runs in the operator's own terminal
                        // settings, so the guard goes back first.
                        drop(guard);
                    }
                }
                editor.history.push(&text);
                // Re-read the theme each line: a /styles switch or
                // a hand edit repaints the next line, not the next
                // process.
                editor.paint = Palette::load();
                if !settle(
                    chat,
                    &text,
                    input,
                    output,
                    diagnostics,
                    pump,
                    Some(&editor.paint),
                )? {
                    return Ok(!chat.run_failed());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn input_is_bounded_and_eof_is_not_a_prompt() {
        assert_eq!(
            line(&mut Cursor::new(b"one\ntwo\n")).unwrap(),
            Some("one".into())
        );
        assert_eq!(line(&mut Cursor::new(b"")).unwrap(), None);
        assert!(line(&mut Cursor::new(vec![b'x'; MAX_LINE_BYTES + 1])).is_err());
        assert!(line(&mut Cursor::new(vec![0xff])).is_err());
    }

    #[test]
    fn questions_need_explicit_consent_and_eof_refuses() {
        let mut diagnostics = Vec::new();
        assert!(question(&mut Cursor::new(b"maybe\ny\n"), &mut diagnostics, "allow?").unwrap());
        assert!(String::from_utf8(diagnostics)
            .unwrap()
            .contains("no permission has been granted"));
        assert!(!question(&mut Cursor::new(b"no\n"), &mut Vec::new(), "allow?").unwrap());
        assert!(question(&mut Cursor::new(b""), &mut Vec::new(), "allow?").is_err());
    }

    #[test]
    fn successive_prompts_print_one_settled_result_each() {
        let root = eve_test_support::scratch::scratch("eve-plain-loop");
        let mut chat = ChatSession::open(&root, None).expect("open session");
        let mut output = Vec::new();
        let mut diagnostics = Vec::new();
        assert!(run(
            &mut chat,
            &mut Cursor::new(b"first\nsecond\n/quit\nnot executed\n"),
            &mut output,
            &mut diagnostics,
            false,
            &mut crate::session::NullPump,
        )
        .expect("plain loop"));
        let result = String::from_utf8(output).unwrap();
        assert_eq!(
            result.matches("echo:").count(),
            2,
            "one result per turn: {result}"
        );
        assert!(result.contains("first"));
        assert!(result.contains("second"));
        assert!(!result.contains("not executed"));
        assert!(diagnostics.is_empty());
    }

    #[test]
    fn approval_answers_dispatch_only_after_explicit_yes() {
        for answer in ["y\n", "n\n", ""] {
            let root = eve_test_support::scratch::scratch("eve-plain-approval");
            let target = root.join("edit.txt");
            std::fs::write(&target, "before\n").unwrap();
            std::fs::create_dir(root.join("session")).unwrap();
            let mut chat = ChatSession::open(&root.join("session"), None).expect("open session");
            let commands = format!(
                "/policy ask\n/edit {} :: before :: after\n{answer}",
                target.display()
            );
            let mut output = Vec::new();
            let mut diagnostics = Vec::new();
            let _ = run(
                &mut chat,
                &mut Cursor::new(commands.as_bytes()),
                &mut output,
                &mut diagnostics,
                false,
                &mut crate::session::NullPump,
            )
            .expect("plain loop settles");
            let changed = std::fs::read_to_string(&target).unwrap();
            assert_eq!(
                changed,
                if answer == "y\n" {
                    "after\n"
                } else {
                    "before\n"
                }
            );
            let questions = String::from_utf8(diagnostics).unwrap();
            assert!(
                questions.contains("[y/n]"),
                "question must be visible: {questions}"
            );
            if answer.is_empty() {
                assert!(
                    questions.contains("not approved"),
                    "EOF refuses visibly: {questions}"
                );
            }
        }
    }

    #[test]
    fn a_failed_turn_does_not_poison_the_next() {
        let root = eve_test_support::scratch::scratch("eve-plain-banner-take");
        let mut chat = ChatSession::open(&root, None).expect("open session");
        let mut output = Vec::new();
        let mut diagnostics = Vec::new();
        assert!(!run(
            &mut chat,
            &mut Cursor::new(b"first\n/no-such-command\nsecond\n"),
            &mut output,
            &mut diagnostics,
            false,
            &mut crate::session::NullPump,
        )
        .expect("plain loop settles"));
        let result = String::from_utf8(output).unwrap();
        // The banner is taken when reported: the failure prints once
        // and the turn after it still settles.
        assert_eq!(
            result.matches("echo:").count(),
            2,
            "the turns around the failure still settle: {result}"
        );
        let errors = String::from_utf8(diagnostics).unwrap();
        assert_eq!(
            errors.matches("unknown session command").count(),
            1,
            "the failure is reported once, not replayed: {errors}"
        );
    }

    /// A masked buffer holds a key, not a word. Completing it would
    /// rewrite part of a pasted key with a filesystem path, and the
    /// corrupted value is what the credential store would keep.
    #[test]
    fn a_masked_prompt_never_completes() {
        let dir = eve_test_support::scratch::scratch("eve-plain-mask");
        std::fs::write(dir.join("hello.py"), "x").expect("file writes");
        let mut ctx = editor_ctx();
        ctx.cwd = dir.clone();

        // The fixture completes: the same buffer is completed when
        // the prompt is not masked, so the assertion below is about
        // the mask and not about a path that never matched.
        let mut plain = Editor::new(History::load(None));
        for character in "./he".chars() {
            plain.insert(character);
        }
        let mut diagnostics = Vec::new();
        plain
            .complete(&mut diagnostics, &ctx)
            .expect("completion runs");
        assert!(
            plain.text().contains("hello.py"),
            "the unmasked prompt completes a path: {:?}",
            plain.text()
        );

        let mut masked = Editor::new(History::load(None));
        masked.mask = true;
        for character in "./he".chars() {
            masked.insert(character);
        }
        let mut diagnostics = Vec::new();
        masked
            .complete(&mut diagnostics, &ctx)
            .expect("completion runs");
        assert_eq!(masked.text(), "./he", "a masked buffer is never completed");
    }

    /// A command the operator indented by accident is still a
    /// command. Before the fix the leading blank made the line a
    /// prompt, so the model answered it instead of the session
    /// running it.
    #[test]
    fn an_indented_slash_command_is_still_a_command() {
        let root = eve_test_support::scratch::scratch("eve-plain-indented-command");
        let mut chat = ChatSession::open(&root, None).expect("open session");
        let mut output = Vec::new();
        let mut diagnostics = Vec::new();
        run(
            &mut chat,
            &mut Cursor::new(b" /help\n/quit\n"),
            &mut output,
            &mut diagnostics,
            false,
            &mut crate::session::NullPump,
        )
        .expect("plain loop");
        let result = String::from_utf8(output).expect("utf8");
        assert!(
            !result.contains("echo:"),
            "the indented command ran instead of being sent to the model: {result}"
        );
        assert!(
            diagnostics.is_empty(),
            "the indented command ran without an error: {:?}",
            String::from_utf8_lossy(&diagnostics)
        );
    }

    /// The suggestion block never exceeds the terminal width.
    ///
    /// `column = widest + 2` had no cap, so one long candidate — a
    /// path, a model id — made the column wider than the terminal and
    /// every row of the block hard-wrapped into a staircase: at width
    /// 80 a 100-column candidate emitted rows that ran off the right
    /// edge and wrapped their own closing border onto the next line.
    /// The comment above the arithmetic described a fitting rule the
    /// code did not implement.
    #[test]
    fn the_suggestion_block_fits_the_terminal_width() {
        // A command candidate is the bare name (the slash is added
        // when it is inserted), so the long one is a name and the
        // buffer is a `/` prefix that matches it.
        let long = format!("edit{}", "z".repeat(100));
        let context = CompletionContext {
            commands: vec![
                crate::complete::Candidate::described(long.clone(), "file"),
                crate::complete::Candidate::described("help".to_string(), "command"),
            ],
            ..CompletionContext::default()
        };
        for width in [80usize, 40, 120] {
            let mut editor = Editor::new(History::load(None));
            editor.width = width;
            editor.buffer = "/edit".chars().collect();
            editor.cursor = editor.buffer.len();
            let rows = editor.suggestion_rows(&context);
            assert!(!rows.is_empty(), "the menu opens for a matching prefix");
            for row in &rows {
                let measured = display_width(row);
                assert!(
                    measured <= width,
                    "a menu row fits the {width}-column terminal, got {measured}: {row:?}"
                );
            }
        }
    }

    fn editor_ctx() -> CompletionContext {
        CompletionContext {
            commands: vec![
                "help".into(),
                "model".into(),
                "models".into(),
                "quit".into(),
            ],
            ..CompletionContext::default()
        }
    }

    /// The caret is placed by terminal columns, not by character
    /// count. A wide glyph occupies two cells, so a character count
    /// put the caret in the wrong cell and the next keystroke
    /// overwrote the wrong one.
    #[test]
    fn the_caret_is_placed_by_display_columns() {
        let mut editor = Editor::new(History::load(None));
        for character in "中".chars() {
            editor.insert(character);
        }
        let mut out = Vec::new();
        editor.redraw(&mut out, &editor_ctx()).expect("redraw runs");
        let text = String::from_utf8(out).expect("utf8");
        // The prompt label is five columns wide and the ideograph is
        // two, so the caret belongs at column seven.
        assert!(
            text.contains("\u{1b}[7C"),
            "the caret lands after the wide glyph: {text:?}"
        );
        assert!(
            !text.contains("\u{1b}[6C"),
            "the caret is not placed by character count: {text:?}"
        );
    }

    /// The line cap is a byte cap, like the piped path's. Before the
    /// fix the editor counted characters, so the same number of
    /// four-byte ideographs was four times the documented limit.
    #[test]
    fn the_line_cap_counts_bytes_not_characters() {
        let mut editor = Editor::new(History::load(None));
        // Exactly the byte cap in four-byte characters.
        for _ in 0..(MAX_LINE_BYTES / 4) {
            editor.insert('😀');
        }
        assert_eq!(
            editor.text().chars().count(),
            MAX_LINE_BYTES / 4,
            "the characters fit: they are exactly the byte cap"
        );
        // One more would cross the byte cap.
        editor.insert('😀');
        assert_eq!(
            editor.text().chars().count(),
            MAX_LINE_BYTES / 4,
            "the byte cap stops the line before it passes the limit"
        );
        // And the counter stayed in step: removing one makes room for
        // exactly one more.
        editor.remove_at_cursor();
        editor.insert('😀');
        assert_eq!(
            editor.text().chars().count(),
            MAX_LINE_BYTES / 4,
            "the byte count tracks the buffer through a removal"
        );
    }

    #[test]
    fn login_lines_parse_without_a_key_argument() {
        assert!(matches!(parse_login("/model"), LoginArgs::NotLogin));
        assert!(matches!(parse_login("/loginx"), LoginArgs::NotLogin));
        assert!(matches!(parse_login("/login"), LoginArgs::Bad(_)));
        assert!(matches!(
            parse_login("/login minimax"),
            LoginArgs::Ready(ref provider, None) if provider == "minimax"
        ));
        assert!(matches!(
            parse_login("/login lmstudio http://127.0.0.1:1234"),
            LoginArgs::Ready(_, Some(ref url)) if url == "http://127.0.0.1:1234"
        ));
        assert!(matches!(parse_login("/login a b c"), LoginArgs::Bad(_)));
    }

    #[test]
    fn secret_reads_are_masked_and_abortable() {
        let mut editor = Editor::new(History::load(None));
        let mut diagnostics = Vec::new();
        let key = editor
            .read_secret(
                &mut Cursor::new(b"s3cr3t-key\r"),
                &mut diagnostics,
                "minimax",
            )
            .expect("secret reads");
        assert_eq!(key.as_deref(), Some("s3cr3t-key"));
        let shown = String::from_utf8(diagnostics).unwrap();
        assert!(shown.contains('•'), "bullets render: {shown:?}");
        assert!(
            !shown.contains("s3cr3t-key"),
            "the key never renders: {shown:?}"
        );
        assert!(shown.contains("minimax key:"), "labelled prompt: {shown:?}");
        assert!(editor.buffer.is_empty(), "buffer wiped after secret read");

        let mut editor = Editor::new(History::load(None));
        let key = editor
            .read_secret(&mut Cursor::new(b"part\x03"), &mut Vec::new(), "minimax")
            .expect("abort reads");
        assert_eq!(key, None, "Ctrl-C aborts, never a partial key");
    }

    #[test]
    fn editor_shows_options_as_a_slash_command_is_typed() {
        let mut editor = Editor::new(History::load(None));
        let mut diagnostics = Vec::new();
        let line = editor
            .read_line(&mut Cursor::new(b"/mo\r"), &mut diagnostics, &editor_ctx())
            .expect("edited line reads");
        assert_eq!(line, EditedLine::Line("/mo".into()));
        let shown = String::from_utf8(diagnostics).unwrap();
        assert!(
            shown.contains("/model") && shown.contains("/models"),
            "options render as a menu under the prompt without Tab: {shown:?}"
        );
        // The menu is a titled, bordered block that says how many
        // candidates there are: a bare list of names reads as part of
        // whatever frame is above it.
        assert!(
            shown.contains('┌')
                && shown.contains("commands")
                && shown.contains('│')
                && shown.contains('└'),
            "the menu is a titled block: {shown:?}"
        );
    }

    #[test]
    fn editor_tab_extends_to_shared_prefix_and_cr_submits() {
        let mut editor = Editor::new(History::load(None));
        let mut diagnostics = Vec::new();
        let line = editor
            .read_line(
                &mut Cursor::new(b"/mod\t\r"),
                &mut diagnostics,
                &editor_ctx(),
            )
            .expect("edited line reads");
        assert_eq!(line, EditedLine::Line("/model".into()));
        let shown = String::from_utf8(diagnostics).unwrap();
        assert!(
            shown.contains("eve> /model"),
            "redraw shows completion: {shown:?}"
        );
    }

    #[test]
    fn editor_tab_single_candidate_replaces_token_and_adds_space() {
        let mut editor = Editor::new(History::load(None));
        let line = editor
            .read_line(
                &mut Cursor::new(b"/qui\t\r"),
                &mut Vec::new(),
                &editor_ctx(),
            )
            .expect("edited line reads");
        assert_eq!(line, EditedLine::Line("/quit ".into()));
    }

    #[test]
    fn editor_up_arrow_recalls_and_down_restores_draft() {
        let mut history = History::load(None);
        history.push("earlier prompt");
        history.push("latest prompt");
        let mut editor = Editor::new(history);
        // Up (latest), up (earlier), down (latest), Enter submits latest.
        let line = editor
            .read_line(
                &mut Cursor::new(b"\x1b[A\x1b[A\x1b[B\r"),
                &mut Vec::new(),
                &editor_ctx(),
            )
            .expect("edited line reads");
        assert_eq!(line, EditedLine::Line("latest prompt".into()));

        // Down past the newest entry restores the typed draft.
        let mut history = History::load(None);
        history.push("old");
        let mut editor = Editor::new(history);
        let line = editor
            .read_line(
                &mut Cursor::new(b"draft\x1b[A\x1b[B\r"),
                &mut Vec::new(),
                &editor_ctx(),
            )
            .expect("edited line reads");
        assert_eq!(line, EditedLine::Line("draft".into()));
    }

    /// An unbound escape sequence types nothing into the line.
    ///
    /// `escape` handled `A B C D H F` and a bare `3`; every other
    /// second byte fell into a catch-all that consumed one byte and
    /// returned, so the REST of the sequence was read as typing.
    /// `ESC [ 1 ~` — the xterm spelling of Home, which many terminals
    /// send instead of `ESC [ H` — inserted a literal `~` into the
    /// prompt, and Ctrl-Right (`ESC [ 1 ; 5 C`) inserted `;5C`. Both
    /// are keys the operator pressed, so both must do nothing rather
    /// than write characters nobody typed.
    #[test]
    fn an_unbound_escape_sequence_types_nothing() {
        // Home (numbered form) moves the caret; the X lands in front.
        let mut editor = Editor::new(History::load(None));
        let line = editor
            .read_line(
                &mut Cursor::new(b"abc\x1b[1~X\r"),
                &mut Vec::new(),
                &editor_ctx(),
            )
            .expect("edited line reads");
        assert_eq!(
            line,
            EditedLine::Line("Xabc".into()),
            "ESC [ 1 ~ is Home: no `~` inserted, caret moved to the start"
        );

        // Every key with no binding must leave the buffer alone: a
        // leaked `~`, `;5C` or `2` would show up here.
        for sequence in [
            &b"abc\x1b[2~X\r"[..],   // Insert
            &b"abc\x1b[5~X\r"[..],   // PgUp
            &b"abc\x1b[6~X\r"[..],   // PgDn
            &b"abc\x1b[1;5CX\r"[..], // Ctrl-Right
            &b"abc\x1b[3~X\r"[..],   // Delete at the end: no-op
        ] {
            let mut editor = Editor::new(History::load(None));
            let line = editor
                .read_line(&mut Cursor::new(sequence), &mut Vec::new(), &editor_ctx())
                .expect("edited line reads");
            assert_eq!(
                line,
                EditedLine::Line("abcX".into()),
                "nothing from {:?} may reach the line",
                String::from_utf8_lossy(sequence)
            );
        }
    }

    #[test]
    fn editor_ctrl_c_cancels_and_ctrl_d_on_empty_is_eof() {
        let mut editor = Editor::new(History::load(None));
        let line = editor
            .read_line(
                &mut Cursor::new(b"typed\x03"),
                &mut Vec::new(),
                &editor_ctx(),
            )
            .expect("cancel reads");
        assert_eq!(line, EditedLine::Cancelled);
        assert!(editor.buffer.is_empty(), "cancel clears the line");

        let mut editor = Editor::new(History::load(None));
        let line = editor
            .read_line(&mut Cursor::new(b"\x04"), &mut Vec::new(), &editor_ctx())
            .expect("eof reads");
        assert_eq!(line, EditedLine::Eof);
    }

    #[test]
    fn editor_backspace_and_cursor_keys_edit_in_place() {
        let mut editor = Editor::new(History::load(None));
        // Type "helo", left, backspace removes "l", type "lp", Enter.
        let line = editor
            .read_line(
                &mut Cursor::new(b"helo\x1b[D\x7flp\r"),
                &mut Vec::new(),
                &editor_ctx(),
            )
            .expect("edited line reads");
        assert_eq!(line, EditedLine::Line("helpo".into()));
    }

    #[test]
    fn results_cannot_emit_terminal_controls() {
        assert_eq!(
            printable("\x1b[2Jhello\u{009b}world\x07\n\t!"),
            "[2Jhelloworld\n\t!"
        );
    }
}
