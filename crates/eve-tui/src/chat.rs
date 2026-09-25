//! Chat view model: pixels only, no I/O. Every state transition is a
//! push-only mutation over plain data; `render` draws the same state
//! through any ratatui backend, so gates assert on `TestBackend`
//! buffers with no live TTY.

use eve_frontend::FrontendEvent;
use ratatui::crossterm::event::{Event, KeyCode, MouseEventKind};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, List, ListItem, Paragraph};
use ratatui::Frame;
use std::cell::RefCell;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Cap on rendered diff body lines: longer hunks truncate with a
/// marker so a big edit cannot flood the transcript or the journal.
/// Counts `-`/`+`/` ` lines, not the `---`/`+++`/`@@` headers.
const MAX_DIFF_LINES: usize = 200;

/// Context lines shown each side of the changed region.
const DIFF_CONTEXT: usize = 3;

/// Renders `old` → `new` as a single-hunk unified diff (`---`/`+++`
/// headers, one `@@ -a,b +c,d @@` hunk, ` `/`-`/`+` lines).
/// Line-based over `.lines()` (no newline-at-EOF tracking in v0):
/// common prefix/suffix collapse, the middle renders whole, so a
/// one-region replacement is exact and far-apart changes show as
/// one wide hunk. Equal inputs render `(no changes)`, never an
/// empty string (callers journal the text verbatim).
///
/// Used for proposed file edits: the approval prompt shows the
/// bounded excerpt while the journal keeps the full text.
#[must_use]
pub fn render_unified_diff(name: &str, old: &str, new: &str) -> String {
    let old_lines: Vec<&str> = old.lines().collect();
    let new_lines: Vec<&str> = new.lines().collect();
    let mut prefix = 0;
    while prefix < old_lines.len()
        && prefix < new_lines.len()
        && old_lines[prefix] == new_lines[prefix]
    {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < old_lines.len() - prefix
        && suffix < new_lines.len() - prefix
        && old_lines[old_lines.len() - 1 - suffix] == new_lines[new_lines.len() - 1 - suffix]
    {
        suffix += 1;
    }
    if prefix == old_lines.len() && prefix == new_lines.len() {
        return "(no changes)".to_string();
    }
    let context_prefix = prefix.min(DIFF_CONTEXT);
    let context_suffix = suffix.min(DIFF_CONTEXT);
    let old_start = prefix - context_prefix + 1;
    let new_start = prefix - context_prefix + 1;
    let old_count = context_prefix + (old_lines.len() - prefix - suffix) + context_suffix;
    let new_count = context_prefix + (new_lines.len() - prefix - suffix) + context_suffix;
    let mut out = format!(
        "--- {name}\n+++ {name}\n@@ -{old_start},{old_count} +{new_start},{new_count} @@\n"
    );
    let mut body = 0;
    let mut truncated = false;
    let push =
        |marker: char, line: &str, out: &mut String, body: &mut usize, truncated: &mut bool| {
            if *body >= MAX_DIFF_LINES {
                *truncated = true;
                return;
            }
            out.push(marker);
            out.push_str(line);
            out.push('\n');
            *body += 1;
        };
    for line in &old_lines[prefix - context_prefix..prefix] {
        push(' ', line, &mut out, &mut body, &mut truncated);
    }
    for line in &old_lines[prefix..old_lines.len() - suffix] {
        push('-', line, &mut out, &mut body, &mut truncated);
    }
    for line in &new_lines[prefix..new_lines.len() - suffix] {
        push('+', line, &mut out, &mut body, &mut truncated);
    }
    for line in &new_lines[new_lines.len() - suffix..new_lines.len() - suffix + context_suffix] {
        push(' ', line, &mut out, &mut body, &mut truncated);
    }
    if truncated {
        out.push_str(&format!("[…diff truncated at {MAX_DIFF_LINES} lines]"));
    }
    out
}

/// Who spoke a transcript line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    User,
    Assistant,
    System,
}

impl Role {
    fn tag(self) -> &'static str {
        match self {
            Role::User => "you: ",
            Role::Assistant => "eve: ",
            Role::System => "sys: ",
        }
    }

    fn color(self) -> Color {
        match self {
            Role::User => Color::Green,
            Role::Assistant => Color::Cyan,
            Role::System => Color::DarkGray,
        }
    }
}

/// Lifecycle of one tool row in the tool strip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolStatus {
    Pending,
    Running,
    Done,
    Failed,
}

impl ToolStatus {
    /// Pinned display token; the strip asserts these, never free text.
    pub fn token(self) -> &'static str {
        match self {
            ToolStatus::Pending => "pending",
            ToolStatus::Running => "running",
            ToolStatus::Done => "done",
            ToolStatus::Failed => "failed",
        }
    }
}

/// One transcript line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatLine {
    pub role: Role,
    pub text: String,
}

/// One tool-strip row, keyed by tool-call name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolRow {
    pub name: String,
    pub status: ToolStatus,
}

/// The single-line banner above the input box.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Banner {
    Error(String),
    Cancelled(String),
}

impl Banner {
    fn line(&self) -> Line<'static> {
        match self {
            Banner::Error(text) => Line::from(vec![
                Span::styled("error: ", Style::default().fg(Color::Red)),
                Span::raw(text.clone()),
            ]),
            Banner::Cancelled(text) => Line::from(vec![
                Span::styled("cancelled ", Style::default().fg(Color::Yellow)),
                Span::raw(text.clone()),
            ]),
        }
    }
}

/// One styled byte range inside markdown-cleaned text. Ranges are
/// non-overlapping, sorted, and never nested: code wins over
/// bold/italic, and an unclosed marker is literal text.
#[derive(Debug, Clone, PartialEq, Eq)]
struct StyleRun {
    start: usize,
    end: usize,
    style: Style,
}

/// Bounded markdown subset for assistant lines (see
/// `docs/design/tui-read-v0.md`). Single pass, O(chars): headings,
/// `**bold**`, `*italic*`, `` `code` ``, ``` fences, `- ` bullets,
/// `>` quotes. Returns cleaned text plus style runs over it.
/// Fences pair within this one call only, so windowed rendering
/// never needs cross-line fence state; anything unclosed is literal.
fn render_markdown(text: &str) -> (String, Vec<StyleRun>) {
    let heading = Style::default()
        .fg(Color::Magenta)
        .add_modifier(Modifier::BOLD);
    let quote = Style::default().fg(Color::DarkGray);
    let mut clean = String::with_capacity(text.len());
    let mut runs = Vec::new();
    let mut in_fence = false;
    // Newlines join emitted segments only: fence markers vanish
    // without leaving blank rows, while genuinely empty source
    // segments still own their blank row.
    let mut pending_newline = false;
    for segment in text.split('\n') {
        let fence = segment.trim() == "```" || segment.starts_with("```");
        if fence {
            in_fence = !in_fence;
            continue;
        }
        if pending_newline {
            clean.push('\n');
        }
        pending_newline = true;
        if in_fence {
            clean.push_str(segment);
            continue;
        }
        let base = clean.len();
        let mut body = segment;
        let mut line_style: Option<Style> = None;
        if let Some(title) = body.strip_prefix("## ").or_else(|| body.strip_prefix("# ")) {
            body = title;
            line_style = Some(heading);
        } else if let Some(quoted) = body.strip_prefix("> ").or_else(|| body.strip_prefix('>')) {
            let prefix_len = body.len() - quoted.len();
            clean.push_str(&body[..prefix_len]);
            runs.push(StyleRun {
                start: base,
                end: base + prefix_len,
                style: quote,
            });
            body = quoted;
        }
        let line_base = clean.len();
        parse_inline(body, &mut clean, &mut runs);
        if let Some(style) = line_style {
            runs.push(StyleRun {
                start: line_base,
                end: clean.len(),
                style,
            });
        }
    }
    (clean, runs)
}

/// Inline spans within one fence-free segment: `` `code` `` first
/// (contents literal), then `**bold**`, then `*italic*`. `_` is
/// always literal. Unclosed or empty markers are literal text.
fn parse_inline(segment: &str, clean: &mut String, runs: &mut Vec<StyleRun>) {
    let bytes = segment.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let rest = &segment[i..];
        if let Some(body) = rest.strip_prefix('`') {
            if let Some(len) = body.find('`') {
                let code = Style::default().fg(Color::Yellow);
                let start = clean.len();
                clean.push_str(&body[..len]);
                runs.push(StyleRun {
                    start,
                    end: clean.len(),
                    style: code,
                });
                i += len + 2;
                continue;
            }
            clean.push('`');
            i += 1;
        } else if let Some(body) = rest.strip_prefix("**") {
            if let Some(end) = body.find("**") {
                if !body[..end].is_empty() {
                    let bold = Style::default().add_modifier(Modifier::BOLD);
                    let start = clean.len();
                    clean.push_str(&body[..end]);
                    runs.push(StyleRun {
                        start,
                        end: clean.len(),
                        style: bold,
                    });
                    i += end + 4;
                    continue;
                }
            }
            clean.push_str("**");
            i += 2;
        } else if let Some(body) = rest.strip_prefix('*') {
            // A `**` ahead belongs to bold: leave it alone.
            if body.starts_with('*') {
                clean.push('*');
                i += 1;
                continue;
            }
            if let Some(end) = body.find('*') {
                // A closer that opens `**` is not our closer.
                let closer_pair = body[end + 1..].starts_with('*');
                if end >= 1 && !closer_pair {
                    let italic = Style::default().add_modifier(Modifier::ITALIC);
                    let start = clean.len();
                    clean.push_str(&body[..end]);
                    runs.push(StyleRun {
                        start,
                        end: clean.len(),
                        style: italic,
                    });
                    i += end + 2;
                    continue;
                }
            }
            clean.push('*');
            i += 1;
        } else {
            let c = rest.chars().next().expect("non-empty rest");
            clean.push(c);
            i += c.len_utf8();
        }
    }
}

/// Wrap one `tag + body` joint into styled rows with the shared
/// splitter. Only the first piece carries the tag (in `tag_style`);
/// body pieces intersect `runs` (byte ranges in `body`, i.e. joint
/// offsets minus `tag_len`). Pieces fully inside a wrapped tag that
/// carry no text are skipped, never sliced backwards.
fn styled_rows(
    joint: &str,
    tag_len: usize,
    tag_style: Style,
    runs: &[StyleRun],
    width: usize,
) -> Vec<Line<'static>> {
    let mut rows = Vec::new();
    let mut first = true;
    for (start, end) in ChatView::visual_rows(joint, width) {
        if end <= tag_len {
            if first {
                rows.push(Line::from(Span::styled(
                    joint[start..end].to_string(),
                    tag_style,
                )));
            }
            first = false;
            continue;
        }
        let mut spans = Vec::new();
        if first && start < tag_len {
            spans.push(Span::styled(joint[start..tag_len].to_string(), tag_style));
        }
        let text_start = start.max(tag_len);
        let mut cursor = text_start;
        for run in runs {
            let run_start = run.start + tag_len;
            let run_end = run.end + tag_len;
            if run_end <= cursor || run_start >= end {
                continue;
            }
            let overlap_start = run_start.max(cursor);
            let overlap_end = run_end.min(end);
            if overlap_start > cursor {
                spans.push(Span::raw(joint[cursor..overlap_start].to_string()));
            }
            spans.push(Span::styled(
                joint[overlap_start..overlap_end].to_string(),
                run.style,
            ));
            cursor = overlap_end;
        }
        if cursor < end {
            spans.push(Span::raw(joint[cursor..end].to_string()));
        }
        rows.push(Line::from(spans));
        first = false;
    }
    rows
}

/// Rows moved per mouse wheel notch.
pub const WHEEL_ROWS: u16 = 3;

/// Plain state for the persistent Pi-like status line. The view owns
/// no provider, policy, trust, or terminal I/O; the session fills this
/// snapshot when those decisions change.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StatusSnapshot {
    pub loadout: String,
    pub provider: String,
    pub model: String,
    pub trust: String,
    pub policy: String,
    pub phase: String,
    pub status: String,
    pub hints: String,
}

impl StatusSnapshot {
    /// Compact one-line projection used by the renderer and copy text.
    pub fn line(&self) -> String {
        let fields = [
            ("loadout", &self.loadout),
            ("provider", &self.provider),
            ("model", &self.model),
            ("trust", &self.trust),
            ("policy", &self.policy),
            ("phase", &self.phase),
            ("status", &self.status),
        ];
        let mut line = fields
            .iter()
            .filter(|(_, value)| !value.is_empty())
            .map(|(name, value)| format!("{name}={value}"))
            .collect::<Vec<_>>()
            .join(" ");
        if !self.hints.is_empty() {
            if !line.is_empty() {
                line.push_str(" · ");
            }
            line.push_str(&self.hints);
        }
        line
    }
}

/// One pending tool-approval question. The driver serializes
/// approvals, so the view holds at most one: a second prompt
/// replaces the first rather than stacking modals.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionPrompt {
    pub tool: String,
    pub detail: String,
}

impl PermissionPrompt {
    /// The single-line ask; the renderer wraps it to at most two
    /// rows with the decision hint first, so narrow widths clip
    /// detail — never the actionable words.
    fn ask(&self) -> String {
        format!("y allow / n deny: allow {} {}?", self.tool, self.detail)
    }
}

/// Input box height including borders; the minimum, not the fixed
/// size — the box grows with a wrapped draft so input is never
/// truncated while the transcript still has rows to yield.
pub const INPUT_HEIGHT: u16 = 3;

/// Metadata for one command in the interactive palette.
///
/// This type intentionally lives in `eve-tui` rather than depending on
/// `eve-cli`: the TUI owns presentation and keyboard state, while the
/// CLI/session layer projects its typed command registry into these
/// owned strings. Keeping the boundary generic makes the palette
/// useful to other frontends without creating another dispatcher.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaletteCommand {
    pub name: String,
    pub argument_hint: String,
    pub summary: String,
    pub category: String,
    pub surface: String,
    pub trust: String,
    pub destructive: bool,
}

impl PaletteCommand {
    pub fn new(
        name: impl Into<String>,
        argument_hint: impl Into<String>,
        summary: impl Into<String>,
        category: impl Into<String>,
        surface: impl Into<String>,
        trust: impl Into<String>,
        destructive: bool,
    ) -> Self {
        Self {
            name: name.into(),
            argument_hint: argument_hint.into(),
            summary: summary.into(),
            category: category.into(),
            surface: surface.into(),
            trust: trust.into(),
            destructive,
        }
    }
}

/// Result of routing one key while the command palette is open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaletteAction {
    /// The key changed palette state and should be redrawn.
    Updated,
    /// The key was not consumed by the palette.
    Ignored,
    /// Close without dispatching anything.
    Close,
    /// Dispatch this resolved slash line through the host session.
    /// It is canonical for a palette choice, or preserves a typed
    /// command tail when the selected row matches the typed name.
    Dispatch(String),
}

/// Deterministic, bounded command-palette state.
///
/// Filtering is case-insensitive matching over the first query token
/// and the stable command fields. An exact command-name token wins so
/// argument tails cannot be mistaken for fuzzy matches. The selected
/// index is always within the filtered list (or `None` for an empty
/// result), so keyboard handling cannot dispatch a stale row after a
/// query changes.
#[derive(Debug, Default)]
pub struct CommandPalette {
    commands: Vec<PaletteCommand>,
    query: String,
    selected: usize,
    open: bool,
}

impl CommandPalette {
    pub fn new(commands: Vec<PaletteCommand>) -> Self {
        Self {
            commands,
            query: String::new(),
            selected: 0,
            open: false,
        }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn commands(&self) -> &[PaletteCommand] {
        &self.commands
    }

    pub fn filtered(&self) -> Vec<&PaletteCommand> {
        let needle = self
            .query
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        if needle.is_empty() {
            return self.commands.iter().collect();
        }
        let exact: Vec<&PaletteCommand> = self
            .commands
            .iter()
            .filter(|command| command.name.to_ascii_lowercase() == needle)
            .collect();
        if !exact.is_empty() {
            return exact;
        }
        self.commands
            .iter()
            .filter(|command| {
                command.name.to_ascii_lowercase().contains(&needle)
                    || command.summary.to_ascii_lowercase().contains(&needle)
                    || command.category.to_ascii_lowercase().contains(&needle)
            })
            .collect()
    }

    pub fn selected(&self) -> Option<&PaletteCommand> {
        self.filtered().get(self.selected).copied()
    }

    pub fn selected_index(&self) -> usize {
        self.selected
    }

    pub fn visible_window(&self, height: usize) -> (usize, usize) {
        let count = self.filtered().len();
        if count == 0 || height == 0 {
            return (0, 0);
        }
        let height = height.min(count);
        let start = self
            .selected
            .saturating_sub(height - 1)
            .min(count - height);
        (start, start + height)
    }

    pub fn open(&mut self) {
        self.query.clear();
        self.selected = 0;
        self.open = true;
    }

    pub fn close(&mut self) {
        self.open = false;
        self.query.clear();
        self.selected = 0;
    }

    pub fn set_commands(&mut self, commands: Vec<PaletteCommand>) {
        self.commands = commands;
        self.query.clear();
        self.selected = 0;
    }

    pub fn insert_char(&mut self, c: char) {
        if self.open {
            self.query.push(c);
            self.selected = 0;
        }
    }

    pub fn backspace(&mut self) {
        if self.open {
            self.query.pop();
            self.selected = 0;
        }
    }

    pub fn move_selection(&mut self, delta: isize) {
        let count = self.filtered().len();
        if count == 0 {
            self.selected = 0;
            return;
        }
        let current = self.selected.min(count - 1) as isize;
        let next = (current + delta).rem_euclid(count as isize) as usize;
        self.selected = next;
    }

    /// Route a palette key. Callers must check approval state before
    /// invoking this method: an active tool prompt owns the keyboard.
    pub fn handle_key(&mut self, key: ratatui::crossterm::event::KeyEvent) -> PaletteAction {
        use ratatui::crossterm::event::{KeyCode, KeyModifiers};
        if !self.open {
            return PaletteAction::Ignored;
        }
        match key.code {
            KeyCode::Esc => {
                self.close();
                PaletteAction::Close
            }
            KeyCode::Enter => {
                let typed = self.query.trim().to_string();
                let action = if typed.is_empty() {
                    PaletteAction::Dispatch("/help".to_string())
                } else {
                    match self.selected().cloned() {
                        Some(command) => {
                            let typed_name = typed.split_whitespace().next().unwrap_or_default();
                            if typed_name == command.name {
                                PaletteAction::Dispatch(format!("/{typed}"))
                            } else {
                                PaletteAction::Dispatch(format!("/{}", command.name))
                            }
                        }
                        None => PaletteAction::Dispatch(format!("/{typed}")),
                    }
                };
                self.close();
                action
            }
            KeyCode::Up => {
                self.move_selection(-1);
                PaletteAction::Updated
            }
            KeyCode::Down => {
                self.move_selection(1);
                PaletteAction::Updated
            }
            KeyCode::Backspace => {
                self.backspace();
                PaletteAction::Updated
            }
            KeyCode::Char(c)
                if !key.modifiers.contains(KeyModifiers::CONTROL)
                    && !key.modifiers.contains(KeyModifiers::ALT) =>
            {
                self.insert_char(c);
                PaletteAction::Updated
            }
            _ => PaletteAction::Ignored,
        }
    }
}

/// Minimal chat view: transcript, tool strip, banner, prompt input.
#[derive(Debug, Default)]
pub struct ChatView {
    lines: Vec<ChatLine>,
    tools: Vec<ToolRow>,
    banner: Option<Banner>,
    permission: Option<PermissionPrompt>,
    /// Persistent session status, rendered above the prompt when set.
    status: Option<StatusSnapshot>,
    input: String,
    /// Cursor as a char index into `input`, never a byte index.
    cursor: usize,
    /// Lines scrolled up from the bottom; 0 pins to latest output.
    scrollback: u16,
    /// Generic command palette state; populated by the host session.
    palette: CommandPalette,
    /// Width-keyed wrap counts (see `ensure_wrap_cache`): integer
    /// math locates the visible window, so `render` wraps only the
    /// lines it draws and never materializes the whole transcript.
    wrap_cache: RefCell<WrapCache>,
}

/// Per-line emitted row counts for one width, plus their total.
/// Lines are append-only (only the last mutates, via
/// `append_chunk`), so the cache only ever extends — except on
/// width change, which rebuilds once per resize.
#[derive(Debug, Default)]
struct WrapCache {
    width: usize,
    counts: Vec<u32>,
    total: u64,
}

impl ChatView {
    pub fn new() -> Self {
        Self::default()
    }

    /// Replace the palette catalog without opening it. The host owns
    /// command resolution; this only supplies presentation metadata.
    pub fn set_palette_commands(&mut self, commands: Vec<PaletteCommand>) {
        self.palette.set_commands(commands);
    }

    /// Open the command palette and clear any stale filter.
    pub fn open_palette(&mut self) {
        self.palette.open();
    }

    pub fn close_palette(&mut self) {
        self.palette.close();
    }

    pub fn palette_is_open(&self) -> bool {
        self.palette.is_open()
    }

    pub fn palette_query(&self) -> &str {
        self.palette.query()
    }

    pub fn palette_selected(&self) -> Option<&PaletteCommand> {
        self.palette.selected()
    }

    pub fn palette(&self) -> &CommandPalette {
        &self.palette
    }

    pub fn palette_mut(&mut self) -> &mut CommandPalette {
        &mut self.palette
    }

    /// Route a key through the palette. The session must call this
    /// only after its pending approval check.
    pub fn handle_palette_key(
        &mut self,
        key: ratatui::crossterm::event::KeyEvent,
    ) -> PaletteAction {
        self.palette.handle_key(key)
    }

    /// Append one system notice line (slash-command results live
    /// here, never in the journal). New output re-sticks a scrolled
    /// view.
    pub fn push_system(&mut self, text: &str) {
        self.lines.push(ChatLine {
            role: Role::System,
            text: text.to_string(),
        });
        self.stick_to_bottom();
    }

    /// Drop the whole transcript plus tool rows and banner, for the
    /// `/resume` rebuild from journal. Input line untouched.
    pub fn clear_transcript(&mut self) {
        self.lines.clear();
        self.tools.clear();
        self.banner = None;
        self.stick_to_bottom();
    }

    /// Replace the persistent status snapshot. Status is deliberately
    /// plain data so headless and TUI callers cannot diverge.
    pub fn set_status(&mut self, status: StatusSnapshot) {
        self.status = Some(status);
    }

    pub fn status(&self) -> Option<&StatusSnapshot> {
        self.status.as_ref()
    }

    /// Revert the view to before the last user line (`/undo`):
    /// drops that line and everything after it. Returns false when
    /// no user line exists. View-only — the journal keeps its
    /// history, so `/resume` restores what this drops.
    pub fn undo_last_exchange(&mut self) -> bool {
        let at = self.lines.iter().rposition(|line| line.role == Role::User);
        match at {
            Some(index) => {
                self.lines.truncate(index);
                self.stick_to_bottom();
                true
            }
            None => false,
        }
    }

    /// Append one user line; new output re-sticks a scrolled view.
    pub fn push_user(&mut self, text: &str) {
        self.lines.push(ChatLine {
            role: Role::User,
            text: text.to_string(),
        });
        self.stick_to_bottom();
    }

    /// Open the current streaming assistant line (idempotent while open
    /// is the driver's job; each call starts a fresh line).
    pub fn begin_assistant(&mut self) {
        self.lines.push(ChatLine {
            role: Role::Assistant,
            text: String::new(),
        });
        self.stick_to_bottom();
    }

    /// Discard the current assistant line's partial text after a
    /// failed streaming attempt, so the retry repaints from empty
    /// instead of duplicating already-shown tokens. No-op unless
    /// the last line is an open assistant line.
    pub fn restart_assistant(&mut self) {
        if self
            .lines
            .last()
            .is_some_and(|line| line.role == Role::Assistant)
        {
            if let Some(line) = self.lines.last_mut() {
                line.text.clear();
            }
            self.stick_to_bottom();
        }
    }

    /// Extend the last assistant line, opening one if none exists so a
    /// stray chunk is visible rather than dropped.
    pub fn append_chunk(&mut self, chunk: &str) {
        let open = self
            .lines
            .last()
            .is_some_and(|line| line.role == Role::Assistant);
        if !open {
            self.begin_assistant();
        }
        if let Some(line) = self.lines.last_mut() {
            line.text.push_str(chunk);
        }
        self.stick_to_bottom();
    }

    /// Upsert one tool row by name.
    pub fn set_tool(&mut self, name: &str, status: ToolStatus) {
        if let Some(row) = self.tools.iter_mut().find(|row| row.name == name) {
            row.status = status;
        } else {
            self.tools.push(ToolRow {
                name: name.to_string(),
                status,
            });
        }
    }

    pub fn show_error(&mut self, text: &str) {
        self.banner = Some(Banner::Error(text.to_string()));
    }

    pub fn show_cancelled(&mut self, detail: &str) {
        self.banner = Some(Banner::Cancelled(detail.to_string()));
    }

    pub fn clear_banner(&mut self) {
        self.banner = None;
    }

    /// Ask to approve one tool call, replacing any pending prompt.
    pub fn show_permission(&mut self, tool: &str, detail: &str) {
        self.permission = Some(PermissionPrompt {
            tool: tool.to_string(),
            detail: detail.to_string(),
        });
    }

    pub fn clear_permission(&mut self) {
        self.permission = None;
    }

    pub fn permission(&self) -> Option<&PermissionPrompt> {
        self.permission.as_ref()
    }

    /// Plain-text snapshot for copy: raw `tag + source text` lines
    /// (markdown source, never styles or borders), then a `tools:`
    /// section of `name status` rows, then any banner/permission
    /// line. What the operator copies is what the model said.
    pub fn copy_text(&self) -> String {
        let mut out = String::new();
        for line in &self.lines {
            out.push_str(line.role.tag());
            out.push_str(&line.text);
            out.push('\n');
        }
        if let Some(status) = &self.status {
            out.push_str("status: ");
            out.push_str(&status.line());
            out.push('\n');
        }
        if !self.tools.is_empty() {
            out.push_str("tools:\n");
            for row in &self.tools {
                out.push_str(&row.name);
                out.push(' ');
                out.push_str(row.status.token());
                out.push('\n');
            }
        }
        match &self.banner {
            Some(Banner::Error(text)) => {
                out.push_str("error: ");
                out.push_str(text);
                out.push('\n');
            }
            Some(Banner::Cancelled(text)) => {
                out.push_str("cancelled ");
                out.push_str(text);
                out.push('\n');
            }
            None => {}
        }
        if let Some(prompt) = &self.permission {
            out.push_str(&prompt.ask());
            out.push('\n');
        }
        out
    }

    /// Insert one char at the cursor (char-indexed, wide-safe).
    pub fn insert_char(&mut self, c: char) {
        let byte = self.char_to_byte(self.cursor);
        self.input.insert(byte, c);
        self.cursor += 1;
    }

    pub fn backspace(&mut self) {
        if self.cursor == 0 {
            return;
        }
        self.cursor -= 1;
        let byte = self.char_to_byte(self.cursor);
        self.input.remove(byte);
    }

    pub fn move_left(&mut self) {
        self.cursor = self.cursor.saturating_sub(1);
    }

    pub fn move_right(&mut self) {
        let len = self.input.chars().count();
        self.cursor = (self.cursor + 1).min(len);
    }

    pub fn move_home(&mut self) {
        self.cursor = 0;
    }

    pub fn move_end(&mut self) {
        self.cursor = self.input.chars().count();
    }

    /// Drain the prompt draft, resetting cursor and echo.
    pub fn take_input(&mut self) -> String {
        self.cursor = 0;
        std::mem::take(&mut self.input)
    }

    pub fn scroll_up(&mut self, n: u16) {
        self.scrollback = self.scrollback.saturating_add(n);
    }

    pub fn scroll_down(&mut self, n: u16) {
        self.scrollback = self.scrollback.saturating_sub(n);
    }

    pub fn stick_to_bottom(&mut self) {
        self.scrollback = 0;
    }

    /// Map one terminal event onto view navigation. Pure (no I/O):
    /// arrows and paging always navigate and the wheel scrolls.
    /// Bare letters remain text input; callers that want vi-style
    /// navigation can map an explicit modifier before calling here.
    /// Returns whether anything changed (the driver redraws only then).
    pub fn handle_event(&mut self, event: &Event, view_height: u16) -> bool {
        let page = view_height.max(1);
        match event {
            Event::Key(key) => match key.code {
                KeyCode::Up => {
                    self.scroll_up(1);
                    true
                }
                KeyCode::Down => {
                    self.scroll_down(1);
                    true
                }
                KeyCode::PageUp => {
                    self.scroll_up(page);
                    true
                }
                KeyCode::PageDown => {
                    self.scroll_down(page);
                    true
                }
                KeyCode::Home => {
                    self.scroll_up(u16::MAX);
                    true
                }
                KeyCode::End => {
                    let pinned = self.scrollback == 0;
                    self.stick_to_bottom();
                    !pinned
                }
                _ => false,
            },
            Event::Mouse(mouse) => match mouse.kind {
                MouseEventKind::ScrollUp => {
                    self.scroll_up(WHEEL_ROWS);
                    true
                }
                MouseEventKind::ScrollDown => {
                    self.scroll_down(WHEEL_ROWS);
                    true
                }
                _ => false,
            },
            _ => false,
        }
    }

    pub fn lines(&self) -> &[ChatLine] {
        &self.lines
    }

    pub fn tools(&self) -> &[ToolRow] {
        &self.tools
    }

    pub fn banner(&self) -> Option<&Banner> {
        self.banner.as_ref()
    }

    pub fn input(&self) -> &str {
        &self.input
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// Map one public-contract event onto the view. Payloads stay
    /// opaque bytes rendered lossily; settlement detail (failed vs
    /// done with a reason) arrives via `set_tool` from the driver,
    /// which reads the core terminal codec — the view never decodes.
    pub fn apply_event(&mut self, event: &FrontendEvent) {
        let text = String::from_utf8_lossy(&event.payload).into_owned();
        match event.kind {
            "message" => {
                self.begin_assistant();
                self.append_chunk(&text);
            }
            "call-admitted" => {
                let name = event.call.as_deref().unwrap_or("?");
                self.set_tool(name, ToolStatus::Running);
            }
            "call-settled" => {
                let name = event.call.as_deref().unwrap_or("?");
                self.set_tool(name, ToolStatus::Done);
            }
            "usage" => self.lines.push(ChatLine {
                role: Role::System,
                text: format!("usage: {text}"),
            }),
            "custom" => {
                // User-prompt notes journaled under the loop's
                // user-note schema project back as user lines so a
                // resumed view converges; every other custom payload
                // stays a system line (turn markers included).
                if let Some(note) = event
                    .payload
                    .strip_prefix(eve_loop::USER_NOTE_SCHEMA.as_bytes())
                    .and_then(|body| body.strip_prefix(b"\n"))
                {
                    self.push_user(&String::from_utf8_lossy(note));
                } else {
                    self.lines.push(ChatLine {
                        role: Role::System,
                        text: format!("custom: {text}"),
                    });
                }
            }
            "recovered-tail" => self.lines.push(ChatLine {
                role: Role::System,
                text: format!("recovered history gap ({text})"),
            }),
            _ => self.lines.push(ChatLine {
                role: Role::System,
                text: format!("unknown kind {}: {text}", event.kind),
            }),
        }
        self.stick_to_bottom();
    }

    /// Total wrapped transcript rows at `width`, from the cache.
    /// Counts rows without building them: the gate for proving
    /// `render` windows instead of materializing.
    pub fn transcript_rows(&self, width: u16) -> u64 {
        let width = width.max(1) as usize;
        self.ensure_wrap_cache(width);
        self.wrap_cache.borrow().total
    }

    /// The exact `tag + body` joint the renderer wraps for one line,
    /// with markdown applied to assistant lines only.
    fn transcript_joint(line: &ChatLine) -> (String, usize, Style, Vec<StyleRun>) {
        let tag_style = Style::default().fg(line.role.color());
        let tag_len = line.role.tag().len();
        if line.role == Role::Assistant {
            let (clean, runs) = render_markdown(&line.text);
            (
                format!("{}{}", line.role.tag(), clean),
                tag_len,
                tag_style,
                runs,
            )
        } else {
            (
                format!("{}{}", line.role.tag(), line.text),
                tag_len,
                tag_style,
                Vec::new(),
            )
        }
    }

    /// Rows `styled_rows` would emit for this joint: the first piece
    /// always draws; later pieces fully inside a wrapped tag are
    /// skipped, never sliced backwards. Mirrors that skip exactly.
    fn emitted_row_count(joint: &str, tag_len: usize, width: usize) -> u32 {
        let mut count = 0u32;
        let mut first = true;
        for (_, end) in Self::visual_rows(joint, width) {
            if first || end > tag_len {
                count += 1;
            }
            first = false;
        }
        count
    }

    fn ensure_wrap_cache(&self, width: usize) {
        let mut cache = self.wrap_cache.borrow_mut();
        if cache.width != width {
            cache.width = width;
            cache.counts.clear();
            cache.total = 0;
        }
        if cache.counts.len() > self.lines.len() {
            cache.counts.truncate(self.lines.len());
            cache.total = cache.counts.iter().map(|c| u64::from(*c)).sum();
        }
        // Only the last line can mutate (`append_chunk`); recount it
        // so streaming never reads stale counts.
        if cache.counts.len() == self.lines.len() {
            if let Some(last) = self.lines.last() {
                let (joint, tag_len, _, _) = Self::transcript_joint(last);
                let recount = Self::emitted_row_count(&joint, tag_len, width);
                if let Some(slot) = cache.counts.last_mut() {
                    let old = u64::from(*slot);
                    *slot = recount;
                    cache.total = cache.total.saturating_sub(old) + u64::from(recount);
                }
            }
            return;
        }
        for line in &self.lines[cache.counts.len()..] {
            let (joint, tag_len, _, _) = Self::transcript_joint(line);
            let count = Self::emitted_row_count(&joint, tag_len, width);
            cache.counts.push(count);
            cache.total += u64::from(count);
        }
    }

    fn char_to_byte(&self, cursor: usize) -> usize {
        self.input
            .char_indices()
            .nth(cursor)
            .map_or(self.input.len(), |(byte, _)| byte)
    }

    /// Split `text` into visual rows of at most `width` display cells.
    /// Returns byte ranges into `text`, one or more per `\n`-segment
    /// (even an empty segment yields one blank row, so a trailing newline
    /// owns its cursor row). Word-aware: rows break after spaces when one
    /// fits; overlong words split mid-word; wide chars never split (a
    /// lone wide char in a 1-cell width overflows its row — degenerate
    /// but explicit); combining marks always attach to their base.
    ///
    /// The transcript renderer, its height count, the input box, and the
    /// cursor all share this splitter, so counting and drawing agree by
    /// construction — there is no second wrapping implementation to drift.
    fn visual_rows(text: &str, width: usize) -> Vec<(usize, usize)> {
        let width = width.max(1);
        let mut rows = Vec::new();
        let mut base = 0;
        for segment in text.split('\n') {
            let cells: Vec<(usize, usize, usize, bool)> = segment
                .char_indices()
                .map(|(byte, c)| {
                    let cells = if c.is_ascii_whitespace() {
                        1
                    } else {
                        UnicodeWidthChar::width(c).unwrap_or(0)
                    };
                    (byte, c.len_utf8(), cells, c.is_ascii_whitespace())
                })
                .collect();
            let mut row_start = 0;
            let mut row_w = 0;
            let mut i = 0;
            // Break opportunity: cell index + byte end just after a space.
            let mut last_break: Option<(usize, usize)> = None;
            while i < cells.len() {
                let (byte, len, cell_w, space) = cells[i];
                if cell_w == 0 {
                    // Combining mark: always attaches, never breaks.
                    i += 1;
                    continue;
                }
                if row_w + cell_w > width {
                    if let Some((break_idx, break_byte)) = last_break {
                        rows.push((base + row_start, base + break_byte));
                        row_start = break_byte;
                        row_w = cells[break_idx..i].iter().map(|c| c.2).sum();
                        last_break = None;
                    } else if row_w == 0 {
                        // Row is empty and the char still overflows (only a
                        // wide char in a 1-cell width): take it whole.
                        row_w += cell_w;
                        i += 1;
                    } else {
                        rows.push((base + row_start, base + byte));
                        row_start = byte;
                        row_w = 0;
                        last_break = None;
                    }
                } else {
                    row_w += cell_w;
                    i += 1;
                    if space {
                        last_break = Some((i, byte + len));
                    }
                }
            }
            rows.push((base + row_start, base + segment.len()));
            base += segment.len() + 1;
        }
        rows
    }

    /// Draw the whole view: transcript, tool strip, banner, input.
    /// Priority under pressure: input > banner > tools > transcript.
    pub fn render(&self, frame: &mut Frame) {
        let area = frame.area();
        // The input box grows with its wrapped draft (borders + rows),
        // floored at INPUT_HEIGHT so an empty draft keeps its chrome.
        // Row counts come from the shared splitter — exact — and cover
        // the cursor row too, so an exactly-filled last row still shows
        // its cursor on the next row.
        let inner_w = area.width.saturating_sub(2).max(1) as usize;
        let draft_pieces = Self::visual_rows(&self.input, inner_w);
        let (cursor_x, cursor_y) =
            cursor_xy(area.width.saturating_sub(2), &self.input, self.cursor);
        let draft_rows = draft_pieces.len().max(cursor_y as usize + 1) as u16;
        let input_h = (draft_rows + 2).max(INPUT_HEIGHT).min(area.height);
        let tools_h = if self.tools.is_empty() {
            0
        } else {
            (self.tools.len() as u16 + 2).min(6)
        };
        let status_h = u16::from(self.status.is_some());
        let banner_h = u16::from(self.banner.is_some());
        // The palette is a bounded overlay. It yields to the input
        // first, then to the persistent status/permission regions;
        // the transcript is the only area that may disappear under
        // pressure. A no-match query still gets a visible row.
        let palette_h = if self.palette.is_open() {
            (self.palette.filtered().len() as u16)
                .saturating_add(2)
                .clamp(3, 10)
        } else {
            0
        };
        // The permission ask wraps to at most two rows, never more:
        // a bounded prompt, not a growing transcript of asks.
        let permission_h = match &self.permission {
            None => 0,
            Some(prompt) => {
                let ask_w = area.width.max(1) as usize;
                (Self::visual_rows(&prompt.ask(), ask_w).len() as u16).clamp(1, 2)
            }
        };
        // Carve from the bottom so the input box survives shrinkage.
        // Priority: input > permission > banner > tools > transcript.
        let rest = area.height.saturating_sub(input_h);
        let palette_take = palette_h.min(rest);
        let rest = rest.saturating_sub(palette_take);
        let status_take = status_h.min(rest);
        let rest = rest.saturating_sub(status_take);
        let permission_take = permission_h.min(rest);
        let rest = rest.saturating_sub(permission_take);
        let banner_take = banner_h.min(rest);
        let rest = rest.saturating_sub(banner_take);
        let tools_take = tools_h.min(rest);
        let transcript_h = rest.saturating_sub(tools_take);

        let mut y = area.height.saturating_sub(input_h);
        let input_area = Rect::new(area.x, y, area.width, input_h);
        y = y.saturating_sub(palette_take);
        let palette_area = Rect::new(area.x, y, area.width, palette_take);
        y = y.saturating_sub(status_take);
        let status_area = Rect::new(area.x, y, area.width, status_take);
        y = y.saturating_sub(permission_take);
        let permission_area = Rect::new(area.x, y, area.width, permission_take);
        y = y.saturating_sub(banner_take);
        let banner_area = Rect::new(area.x, y, area.width, banner_take);
        y = y.saturating_sub(tools_take);
        let tools_area = Rect::new(area.x, y, area.width, tools_take);
        let transcript_area = Rect::new(area.x, area.y, area.width, transcript_h);

        // Transcript, pinned to the latest line unless scrolled.
        // Windowed: integer math on the wrap-count cache finds the
        // offset, then only intersecting lines are wrapped into
        // styled rows and the loop breaks once the viewport is full.
        // Per-frame allocation is O(viewport), never O(transcript).
        let width = transcript_area.width.max(1) as usize;
        self.ensure_wrap_cache(width);
        let cache = self.wrap_cache.borrow();
        let total = cache.total.min(u16::MAX as u64) as u16;
        let offset = total
            .saturating_sub(transcript_area.height)
            .saturating_sub(self.scrollback.min(total));
        let budget = transcript_area.height as usize;
        let mut rows: Vec<Line> = Vec::new();
        let mut skipped: u64 = 0;
        let mut started = false;
        for (index, line) in self.lines.iter().enumerate() {
            if rows.len() >= budget {
                break;
            }
            let count = cache.counts.get(index).copied().unwrap_or(0) as u64;
            if !started {
                if skipped + count <= u64::from(offset) {
                    skipped += count;
                    continue;
                }
                started = true;
                let (joint, tag_len, tag_style, runs) = Self::transcript_joint(line);
                let mut line_rows = styled_rows(&joint, tag_len, tag_style, &runs, width);
                let skip_in = (u64::from(offset) - skipped) as usize;
                line_rows.drain(..skip_in.min(line_rows.len()));
                rows.extend(line_rows);
            } else {
                let (joint, tag_len, tag_style, runs) = Self::transcript_joint(line);
                rows.extend(styled_rows(&joint, tag_len, tag_style, &runs, width));
            }
        }
        drop(cache);
        rows.truncate(budget);
        // Skip whole rows: every row costs exactly one, by construction.
        let shown: Vec<Line> = rows;
        frame.render_widget(Paragraph::new(shown), transcript_area);

        if palette_take > 0 {
            let filtered = self.palette.filtered();
            let selected = self.palette.selected_index();
            let query = if self.palette.query().is_empty() {
                "type to filter".to_string()
            } else {
                format!("/{}", self.palette.query())
            };
            let mut items = Vec::with_capacity(filtered.len());
            let content_height = palette_take.saturating_sub(2) as usize;
            let (start, end) = self.palette.visible_window(content_height);
            if filtered.is_empty() {
                items.push(ListItem::new(Line::from(vec![Span::styled(
                    "  no matching commands",
                    Style::default().fg(Color::DarkGray),
                )])));
            } else {
                for (index, command) in filtered.iter().enumerate().take(end).skip(start) {
                    let marker = if index == selected { "› " } else { "  " };
                    let destructive = if command.destructive {
                        " destructive"
                    } else {
                        ""
                    };
                    let line = format!(
                        "{marker}/{} {} · {} · trust:{}{}",
                        command.name,
                        command.argument_hint,
                        command.surface,
                        command.trust,
                        destructive
                    );
                    let style = if index == selected {
                        Style::default()
                            .fg(Color::Cyan)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default()
                    };
                    items.push(ListItem::new(Line::from(Span::styled(line, style))));
                }
            }
            frame.render_widget(
                List::new(items).block(
                    Block::default()
                        .borders(Borders::ALL)
                        .title(format!("commands · {query}")),
                ),
                palette_area,
            );
        }

        if tools_take > 0 {
            // Squeezed to border-only height, the strip shows no rows
            // rather than a clipped half-row: input and banner won the
            // space by priority order.
            let shown = (tools_take.saturating_sub(2)) as usize;
            let items: Vec<ListItem> = self
                .tools
                .iter()
                .take(shown)
                .map(|row| {
                    ListItem::new(Line::from(vec![
                        Span::raw(format!("{} ", row.name)),
                        Span::styled(
                            row.status.token(),
                            Style::default().fg(match row.status {
                                ToolStatus::Failed => Color::Red,
                                ToolStatus::Done => Color::Green,
                                _ => Color::Yellow,
                            }),
                        ),
                    ]))
                })
                .collect();
            frame.render_widget(
                List::new(items).block(Block::default().borders(Borders::ALL).title("tools")),
                tools_area,
            );
        }

        if banner_take > 0 {
            if let Some(banner) = &self.banner {
                frame.render_widget(Paragraph::new(banner.line()), banner_area);
            }
        }

        if status_take > 0 {
            if let Some(status) = &self.status {
                frame.render_widget(
                    Paragraph::new(status.line()).style(Style::default().fg(Color::DarkGray)),
                    status_area,
                );
            }
        }

        if permission_take > 0 {
            if let Some(prompt) = &self.permission {
                let ask = prompt.ask();
                let ask_w = permission_area.width.max(1) as usize;
                let ask_lines: Vec<Line> = Self::visual_rows(&ask, ask_w)
                    .into_iter()
                    .take(permission_take as usize)
                    .map(|(start, end)| Line::from(ask[start..end].to_string()))
                    .collect();
                frame.render_widget(
                    Paragraph::new(ask_lines).style(Style::default().fg(Color::Yellow)),
                    permission_area,
                );
            }
        }

        if input_h > 0 {
            let inner_width = input_area.width.saturating_sub(2);
            let inner_w = inner_width.max(1) as usize;
            let pieces = Self::visual_rows(&self.input, inner_w);
            let draft: Vec<Line> = pieces
                .iter()
                .map(|(start, end)| Line::from(self.input[*start..*end].to_string()))
                .collect();
            // A taller-than-screen draft clips: keep the cursor row in
            // view rather than the top.
            let visible = input_h.saturating_sub(2).max(1);
            let scroll = cursor_y.saturating_sub(visible - 1);
            frame.render_widget(
                Paragraph::new(draft)
                    .scroll((scroll, 0))
                    .block(Block::default().borders(Borders::ALL).title("prompt")),
                input_area,
            );
            if inner_width > 0 && input_h >= 3 {
                frame.set_cursor_position(ratatui::layout::Position::new(
                    input_area.x + 1 + cursor_x,
                    input_area.y + 1 + cursor_y.saturating_sub(scroll),
                ));
            }
        }
    }
}

/// Cursor cell for a char-indexed cursor in a wrapping field of
/// `inner_width` display cells. Walks the same `visual_rows` pieces
/// the renderer draws: the cursor sits at the display width of its
/// piece prefix, on the piece's row. Pure and unit-testable.
pub fn cursor_xy(inner_width: u16, text: &str, cursor: usize) -> (u16, u16) {
    let width = inner_width.max(1) as usize;
    let byte = text
        .char_indices()
        .nth(cursor)
        .map_or(text.len(), |(byte, _)| byte);
    let pieces = ChatView::visual_rows(text, width);
    for (row, (start, end)) in pieces.iter().enumerate() {
        if byte < *start {
            // Inside a skipped `\n`: snap to the next row start.
            return (0, row as u16);
        }
        if byte <= *end {
            let x = text[*start..byte].width() as u16;
            if x as usize == width {
                // Exactly-filled row: the cursor wraps to the next one.
                return (0, row as u16 + 1);
            }
            return (x, row as u16);
        }
    }
    // Unreachable: pieces cover every byte to `text.len()`.
    (0, pieces.len() as u16)
}

#[cfg(test)]
mod diff_tests {
    use super::render_unified_diff;

    #[test]
    fn identical_renders_no_changes() {
        assert_eq!(render_unified_diff("f", "a\nb", "a\nb"), "(no changes)");
    }

    #[test]
    fn replacement_is_exact_with_headers() {
        let diff = render_unified_diff("f", "a\nold\nb", "a\nnew\nb");
        assert!(diff.contains("--- f\n+++ f\n"), "headers: {diff:?}");
        assert!(diff.contains("@@ -1,3 +1,3 @@"), "hunk: {diff:?}");
        assert!(diff.contains("-old\n+new\n"), "change: {diff:?}");
        assert!(
            diff.contains(" a\n") && diff.contains(" b\n"),
            "context: {diff:?}"
        );
    }

    #[test]
    fn pure_addition_counts_zero_old_lines() {
        let diff = render_unified_diff("f", "", "x\ny");
        assert!(diff.contains("@@ -1,0 +1,2 @@"), "hunk: {diff:?}");
        assert!(diff.contains("+x\n+y\n"), "added: {diff:?}");
    }

    #[test]
    fn long_hunks_truncate_with_marker() {
        let old = (0..500)
            .map(|n| format!("line{n}"))
            .collect::<Vec<_>>()
            .join("\n");
        // Every line differs: no prefix/suffix collapse can save the hunk.
        let new = (0..500)
            .map(|n| format!("other{n}"))
            .collect::<Vec<_>>()
            .join("\n");
        let diff = render_unified_diff("f", &old, &new);
        assert!(
            diff.contains("diff truncated at 200 lines"),
            "marker: {diff:?}"
        );
        assert!(
            diff.lines().count() < 220,
            "bounded: {}",
            diff.lines().count()
        );
    }
}
