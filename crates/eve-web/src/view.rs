//! Transport-neutral session projection used by CLI and web frontends.
//!
//! This module deliberately contains no terminal, browser, or rendering
//! types. It is the small state contract that a daemon can serialize and
//! multiple frontends can consume without owning runtime effects.

use eve_frontend::FrontendEvent;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputKey {
    Char(char),
    Enter,
    Esc,
    Up,
    Down,
    Backspace,
    Left,
    Right,
    PageUp,
    PageDown,
    Home,
    End,
    ControlC,
    ControlD,
}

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaletteAction {
    Updated,
    Ignored,
    Close,
    Dispatch(String),
}

#[derive(Debug, Clone, Default)]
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
            ..Self::default()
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
        let exact: Vec<_> = self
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
    pub fn set_commands(&mut self, commands: Vec<PaletteCommand>) {
        self.commands = commands;
        self.query.clear();
        self.selected = 0;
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

    pub fn handle_key(&mut self, key: InputKey) -> PaletteAction {
        if !self.open {
            return PaletteAction::Ignored;
        }
        match key {
            InputKey::Esc => {
                self.close();
                PaletteAction::Close
            }
            InputKey::Enter => {
                let typed = self.query.trim().to_string();
                let line = if typed.is_empty() {
                    "/help".to_string()
                } else if let Some(command) = self.selected() {
                    if typed.split_whitespace().next() == Some(command.name.as_str()) {
                        format!("/{typed}")
                    } else {
                        format!("/{}", command.name)
                    }
                } else {
                    format!("/{typed}")
                };
                self.close();
                PaletteAction::Dispatch(line)
            }
            InputKey::Up => {
                self.move_selection(-1);
                PaletteAction::Updated
            }
            InputKey::Down => {
                self.move_selection(1);
                PaletteAction::Updated
            }
            InputKey::Backspace => {
                self.query.pop();
                self.selected = 0;
                PaletteAction::Updated
            }
            InputKey::Char(character) => {
                self.query.push(character);
                self.selected = 0;
                PaletteAction::Updated
            }
            InputKey::ControlC | InputKey::ControlD | InputKey::Left | InputKey::Right => {
                PaletteAction::Ignored
            }
            InputKey::PageUp | InputKey::PageDown | InputKey::Home | InputKey::End => {
                PaletteAction::Ignored
            }
        }
    }

    fn move_selection(&mut self, delta: isize) {
        let count = self.filtered().len();
        if count == 0 {
            self.selected = 0;
            return;
        }
        let current = self.selected.min(count - 1) as isize;
        self.selected = (current + delta).rem_euclid(count as isize) as usize;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    User,
    Assistant,
    System,
}

impl Role {
    pub const fn tag(self) -> &'static str {
        match self {
            Self::User => "you: ",
            Self::Assistant => "eve: ",
            Self::System => "sys: ",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolStatus {
    Pending,
    Running,
    Done,
    Failed,
}

impl ToolStatus {
    pub const fn token(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Running => "running",
            Self::Done => "done",
            Self::Failed => "failed",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatLine {
    pub role: Role,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolRow {
    pub name: String,
    pub status: ToolStatus,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Banner {
    Error(String),
    Cancelled(String),
}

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionPrompt {
    pub tool: String,
    pub detail: String,
}

impl PermissionPrompt {
    pub fn ask(&self) -> String {
        format!("y allow / n deny: allow {} {}?", self.tool, self.detail)
    }
}

/// The daemon-owned, presentation-neutral view state.
#[derive(Debug)]
pub struct SessionView {
    lines: Vec<ChatLine>,
    tools: Vec<ToolRow>,
    banner: Option<Banner>,
    permission: Option<PermissionPrompt>,
    status: Option<StatusSnapshot>,
    input: String,
    cursor: usize,
    palette: CommandPalette,
    /// Rows the operator has scrolled up from the bottom. Zero is
    /// "stuck to the newest output".
    scroll: u16,
    /// Rows the transcript region last had, which is what a page is.
    viewport: u16,
    /// How far up the history actually reaches, in rows: what the last
    /// frame's transcript had above the window.
    ///
    /// The view cannot wrap text — that is the renderer's engine, and
    /// the renderer is the only place the widths are known — so it is
    /// told, next to the viewport height it is already told, by the same
    /// call. That number is what makes the scroll offsets real: `Home`
    /// is this many rows up, not a sentinel that only the renderer can
    /// interpret, so one `Down` from the top is one row down instead of
    /// 65 534 presses away from it.
    max_scroll: u16,
    /// A navigation letter waiting to find out whether it is repeated.
    pending: Option<char>,
    /// How many rows each transcript line occupies, per width.
    row_counts: RowCounts,
}

/// How many rows the transcript's lines occupy, per width.
///
/// The renderer wraps text, so it is the only place that can answer this;
/// the view holds the numbers it is told, exactly as it already holds
/// `viewport` and `max_scroll`. A width is the key because that is the
/// one input the count depends on, and holding it per width means a
/// resize back to a previous width is a lookup rather than a re-wrap of
/// the whole session.
///
/// The counts are **per line**, not one total, and that is the whole
/// point. Drawing a window near the top of a long session has to find
/// which lines fall inside it, and doing that by counting each line as
/// it walks past would wrap — and allocate a cleaned copy of — every line
/// in the session, on every frame. With the counts here, the walk is
/// arithmetic and the only lines whose text is touched are the ones the
/// window actually shows.
///
/// Each entry also keeps **its own** watermark: the lowest line index
/// whose change it has not yet absorbed. That has to be per entry and not
/// one number on the view, because re-counting a width absorbs only that
/// width's pending changes. A single shared watermark is consumed by
/// whichever width revalidates first, and every other width then reads
/// "nothing changed" and re-stamps its stale counts as fresh — a scroll
/// bound that silently stops describing the session.
#[derive(Debug, Default)]
pub struct RowCounts {
    /// One entry per width seen, least recently used last. A terminal has
    /// one width; a drag-resize produces a bounded handful of others.
    entries: Vec<RowCount>,
}

/// The rows of one width.
#[derive(Debug)]
struct RowCount {
    width: u16,
    /// Rows per line, indexed as the transcript's lines are. `rows[i]` is
    /// meaningful only for `i < valid`.
    rows: Vec<u16>,
    /// How many leading lines are known good. A streamed answer changes
    /// only its last line, so this tracks the counts as the answer grows
    /// instead of dropping to zero on every chunk.
    valid: usize,
    /// The lowest line index changed since this entry last absorbed the
    /// changes, or `usize::MAX` when it has absorbed them all — which is
    /// exactly the condition under which the entry is entirely fresh.
    pending: usize,
    /// Bumped when the entry is read or written, so the least recently
    /// used one can be the one evicted.
    used: u64,
}

impl RowCounts {
    /// Records that line `from` changed, for every width that has not yet
    /// absorbed it.
    ///
    /// Called at the point the transcript is mutated rather than being
    /// read back later, because the information is about which lines
    /// moved — not about when anyone looked.
    pub(crate) fn note_changed(&mut self, from: usize) {
        for entry in &mut self.entries {
            entry.pending = entry.pending.min(from);
        }
    }

    /// The counts for `width`, if any were taken.
    pub fn for_width(&self, width: u16) -> Option<(usize, &[u16], usize)> {
        self.entries
            .iter()
            .find(|entry| entry.width == width)
            .map(|entry| (entry.valid, entry.rows.as_slice(), entry.pending))
    }

    /// The total rows for `width`, but only if nothing is pending.
    ///
    /// "Nothing pending" is the whole freshness test. There is no separate
    /// revision to keep in step: an entry is stale exactly when some line
    /// has changed since it last absorbed them.
    pub fn total(&self, width: u16) -> Option<u16> {
        let entry = self.entries.iter().find(|entry| entry.width == width)?;
        (entry.pending == usize::MAX).then(|| saturating_sum(&entry.rows))
    }

    /// Moves the counts for `width` out, for a caller that has to hold
    /// them while it also reads the transcript.
    ///
    /// The view cannot lend out its counts and its lines at once, and a
    /// caller that re-counts needs both.
    pub fn take(&mut self, width: u16) -> Option<(usize, Vec<u16>, usize)> {
        let index = self.entries.iter().position(|entry| entry.width == width)?;
        let entry = self.entries.remove(index);
        Some((entry.valid, entry.rows, entry.pending))
    }

    /// Records counts for `width`, which by construction have absorbed
    /// every change noted so far.
    pub fn set(&mut self, width: u16, rows: Vec<u16>, valid: usize) {
        // The stamp is one past the highest in use, so it is derived
        // rather than kept as a field that could drift from the entries.
        let used = self
            .entries
            .iter()
            .map(|entry| entry.used)
            .max()
            .unwrap_or(0)
            .saturating_add(1);
        self.entries.retain(|entry| entry.width != width);
        self.entries.push(RowCount {
            width,
            rows,
            valid,
            pending: usize::MAX,
            used,
        });
        // A drag-resize can visit more widths than any terminal is
        // really using, and each entry costs a vector as long as the
        // transcript. Bounded, least recently used first.
        const WIDTHS_KEPT: usize = 8;
        while self.entries.len() > WIDTHS_KEPT {
            let oldest = self
                .entries
                .iter()
                .enumerate()
                .min_by_key(|(_, entry)| entry.used)
                .map(|(index, _)| index)
                .expect("a non-empty vector has a minimum");
            self.entries.remove(oldest);
        }
    }

    /// How many widths are held.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Rows summed without overflowing: a transcript longer than a frame
/// cannot scroll further in any case, and an offset is a `u16`.
fn saturating_sum(rows: &[u16]) -> u16 {
    rows.iter()
        .fold(0u16, |total, rows| total.saturating_add(*rows))
        .max(1)
}

/// A fresh view: no transcript, no history, and no row counts.
impl Default for SessionView {
    fn default() -> Self {
        Self {
            lines: Vec::new(),
            tools: Vec::new(),
            banner: None,
            permission: None,
            status: None,
            input: String::new(),
            cursor: 0,
            palette: CommandPalette::default(),
            scroll: 0,
            viewport: 0,
            max_scroll: 0,
            pending: None,
            row_counts: RowCounts::default(),
        }
    }
}

impl SessionView {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_palette_commands(&mut self, commands: Vec<PaletteCommand>) {
        self.palette.set_commands(commands);
    }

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
    pub fn palette(&self) -> &CommandPalette {
        &self.palette
    }
    pub fn palette_mut(&mut self) -> &mut CommandPalette {
        &mut self.palette
    }
    pub fn palette_selected(&self) -> Option<&PaletteCommand> {
        self.palette.selected()
    }
    pub fn handle_palette_key(&mut self, key: InputKey) -> PaletteAction {
        self.palette.handle_key(key)
    }
    pub fn input(&self) -> &str {
        &self.input
    }

    /// The caret's index into the draft, in chars and never in bytes.
    ///
    /// The renderer turns this into a column with display widths, because
    /// a char index is not a column: one character can be two columns
    /// wide, or none.
    pub fn cursor(&self) -> usize {
        self.cursor
    }
    /// Takes the draft, for submission.
    ///
    /// The caret and the navigation arm go with it. Both belong to the
    /// draft this drains: a caret left at index 3 of an empty composer
    /// is nowhere, and an arm carried over would steal the first letter
    /// of the *next* word — type `k`, press Enter, then type "keep" and
    /// the leading `k` would be taken back as a gesture, scrolling a
    /// row and leaving "eep" in the composer.
    pub fn take_input(&mut self) -> String {
        self.pending = None;
        self.cursor = 0;
        std::mem::take(&mut self.input)
    }
    pub fn insert_char(&mut self, character: char) {
        self.input.push(character);
        self.cursor = self.input.chars().count();
    }
    pub fn backspace(&mut self) {
        self.input.pop();
        self.cursor = self.input.chars().count();
    }
    pub fn move_left(&mut self) {
        self.cursor = self
            .cursor
            .saturating_sub(1)
            .min(self.input.chars().count());
    }
    pub fn move_right(&mut self) {
        self.cursor = (self.cursor + 1).min(self.input.chars().count());
    }
    /// The contract's key path: one transport-neutral key in, the view
    /// actions it takes and whether the frame has to be redrawn out.
    ///
    /// A pending approval owns the keyboard first, the same rule the
    /// terminal session applies before it reaches this view. Without it a
    /// slash typed while an operator must answer `y` or `n` opens the
    /// palette and starts filtering the command being approved. The
    /// meaning of `y`/`n` is the session's business; swallowing the key
    /// is this view's.
    pub fn handle_key(&mut self, key: InputKey) -> bool {
        if self.permission.is_some() {
            return false;
        }
        if self.palette.is_open() {
            let before = (self.palette.query().len(), self.palette.selected_index());
            let _ = self.palette.handle_key(key);
            let after = (self.palette.query().len(), self.palette.selected_index());
            return before != after || !self.palette.is_open();
        }
        // "The frame changed" is the draft's length, the caret, the
        // offset, and whether the palette is open: every editing key
        // moves one of them, and the first character typed after a
        // submit moves the length alone — the caret index is 1 before it
        // and 1 after it, because the draft it is indexing is a
        // different one.
        //
        // The palette's open state is in that tuple because a `/` typed
        // on an empty composer moves none of the other three: it takes
        // the keystroke instead of inserting it, so the draft, the caret
        // and the offset are all exactly as they were. Answering "the
        // frame did not change" there was defensible only while nothing
        // drew the palette — there was no frame to redraw. Once the
        // surface renders it, the palette is most of the screen, and a
        // `/` that reported no change left the operator pressing a key
        // that appeared to do nothing until some unrelated key happened
        // to force a redraw.
        let before = (
            self.input.len(),
            self.cursor,
            self.scroll,
            self.palette.is_open(),
        );
        match key {
            InputKey::Char(character) => {
                // The contract claims `k`, `j`, `g` and `G` as
                // navigation, and those are also the first letters of
                // ordinary words — "git status", "kill the port", "just
                // once". vim tells a gesture from text with modes; this
                // surface has one keyboard and a composer, so a gesture
                // has to be repeated to count: `gg` is the top, `kk` a
                // row up, `jj` a row down, `GG` the newest row. The
                // first press is typed straight away, so the operator
                // sees what they pressed and no word is untypable; the
                // repeat takes the letter back and moves the view.
                if self.pending == Some(character) {
                    self.pending = None;
                    self.backspace();
                    match character {
                        'k' => self.scroll_up(1),
                        'j' => self.scroll_down(1),
                        'g' => self.scroll_to_top(),
                        _ => self.stick_to_bottom(),
                    }
                } else if self.input.is_empty() && matches!(character, 'k' | 'j' | 'g' | 'G') {
                    self.pending = Some(character);
                    self.insert_char(character);
                } else {
                    self.pending = None;
                    if self.input.is_empty() && character == '/' {
                        self.palette.open();
                    } else {
                        self.insert_char(character);
                    }
                }
            }
            InputKey::Backspace => {
                self.pending = None;
                self.backspace();
            }
            InputKey::Left => {
                self.pending = None;
                self.move_left();
            }
            InputKey::Right => {
                self.pending = None;
                self.move_right();
            }
            InputKey::Up => {
                self.pending = None;
                self.scroll_up(1);
            }
            InputKey::Down => {
                self.pending = None;
                self.scroll_down(1);
            }
            InputKey::PageUp => {
                self.pending = None;
                self.scroll_up(self.page());
            }
            InputKey::PageDown => {
                self.pending = None;
                self.scroll_down(self.page());
            }
            InputKey::Home => {
                self.pending = None;
                self.scroll_to_top();
            }
            InputKey::End => {
                self.pending = None;
                self.stick_to_bottom();
            }
            // Enter is the session's to submit and Esc its to cancel;
            // either way a letter that was not repeated is text, and it
            // is already in the draft.
            InputKey::Enter | InputKey::Esc | InputKey::ControlC | InputKey::ControlD => {
                self.pending = None;
            }
        }
        // The redraw answer is "did the view change", which is what a
        // frame has to be redrawn for. A scroll the history cannot
        // satisfy reports no change: the offset did not move.
        before
            != (
                self.input.len(),
                self.cursor,
                self.scroll,
                self.palette.is_open(),
            )
    }

    /// Rows one page is, from the last frame's transcript region.
    ///
    /// At least one row: a zero-height window would make a page key a
    /// no-op, and an operator pressing it in a tiny terminal means "go",
    /// not "stay put".
    fn page(&self) -> u16 {
        self.viewport.max(1)
    }

    pub fn set_viewport_height(&mut self, rows: u16) {
        self.viewport = rows;
    }

    pub fn viewport_height(&self) -> u16 {
        self.viewport
    }

    /// How far up the history reaches, in rows.
    ///
    /// Set by the caller that measured the last frame, from the same
    /// wrap engine the renderer draws with. An offset can never exceed
    /// it, so `Home` is a position rather than a request, and a key that
    /// would move past the top or the newest row leaves the offset where
    /// it is — which is what lets the redraw answer be true.
    pub fn set_max_scroll(&mut self, rows: u16) {
        self.max_scroll = rows;
        // The transcript can lose rows under the operator: a narrower
        // window wraps more, a cleared session is shorter. An offset
        // that now points past the history is not a position any more.
        self.scroll = self.scroll.min(rows);
    }

    /// Rows between the newest output and the top of the history.
    pub fn max_scroll(&self) -> u16 {
        self.max_scroll
    }

    /// Rows scrolled up from the bottom; zero means stuck to the newest
    /// output.
    pub fn scroll_offset(&self) -> u16 {
        self.scroll
    }

    /// True while the operator is reading back through the transcript
    /// rather than watching the newest output.
    pub fn is_scrolled(&self) -> bool {
        self.scroll > 0
    }

    pub fn scroll_up(&mut self, rows: u16) {
        self.scroll = self.scroll.saturating_add(rows).min(self.max_scroll);
    }

    pub fn scroll_down(&mut self, rows: u16) {
        self.scroll = self.scroll.saturating_sub(rows);
    }

    /// Back to the newest output.
    pub fn stick_to_bottom(&mut self) {
        self.scroll = 0;
    }

    /// The top of the history: as many rows up as the transcript has
    /// above the window, which is what the last frame measured.
    pub fn scroll_to_top(&mut self) {
        self.scroll = self.max_scroll;
    }

    /// New output wins over scrollback, so anything that adds to the
    /// transcript re-sticks. Without this a reply that lands while the
    /// operator is reading history scrolls past the thing they are
    /// reading.
    fn re_stick(&mut self) {
        self.scroll = 0;
    }

    pub fn apply_event(&mut self, event: &FrontendEvent) {
        self.re_stick();
        let text = String::from_utf8_lossy(&event.payload);
        match event.kind {
            "message" => self.append_chunk(&text),
            "call-admitted" => {
                self.set_tool(event.call.as_deref().unwrap_or("?"), ToolStatus::Running);
            }
            "call-settled" => {
                let status = if event.payload.get(1) == Some(&0) {
                    ToolStatus::Done
                } else {
                    ToolStatus::Failed
                };
                self.set_tool(event.call.as_deref().unwrap_or("?"), status);
            }
            "usage" => self.push_system(&format!("usage: {text}")),
            "custom" => self.push_system(&format!("custom: {text}")),
            "recovered-tail" => self.push_system(&format!("recovered history gap ({text})")),
            other => self.push_system(&format!("unknown kind {other}: {text}")),
        }
    }

    pub fn lines(&self) -> &[ChatLine] {
        &self.lines
    }

    /// The renderer's width-keyed row counts, for reading and writing.
    pub fn row_counts(&self) -> &RowCounts {
        &self.row_counts
    }

    pub fn row_counts_mut(&mut self) -> &mut RowCounts {
        &mut self.row_counts
    }

    pub fn tools(&self) -> &[ToolRow] {
        &self.tools
    }

    pub fn banner(&self) -> Option<&Banner> {
        self.banner.as_ref()
    }

    pub fn status(&self) -> Option<&StatusSnapshot> {
        self.status.as_ref()
    }

    pub fn permission(&self) -> Option<&PermissionPrompt> {
        self.permission.as_ref()
    }

    pub fn push_system(&mut self, text: &str) {
        self.re_stick();
        self.bump_revision(self.lines.len());
        self.lines.push(ChatLine {
            role: Role::System,
            text: text.to_string(),
        });
    }

    pub fn push_user(&mut self, text: &str) {
        self.re_stick();
        self.bump_revision(self.lines.len());
        self.lines.push(ChatLine {
            role: Role::User,
            text: text.to_string(),
        });
    }

    pub fn begin_assistant(&mut self) {
        self.re_stick();
        self.bump_revision(self.lines.len());
        self.lines.push(ChatLine {
            role: Role::Assistant,
            text: String::new(),
        });
    }

    pub fn restart_assistant(&mut self) {
        if self
            .lines
            .last()
            .is_some_and(|line| line.role == Role::Assistant)
        {
            if let Some(line) = self.lines.last_mut() {
                line.text.clear();
            }
            self.bump_revision(self.lines.len().saturating_sub(1));
        }
    }

    pub fn append_chunk(&mut self, chunk: &str) {
        self.re_stick();
        if !self
            .lines
            .last()
            .is_some_and(|line| line.role == Role::Assistant)
        {
            self.begin_assistant();
        }
        if let Some(line) = self.lines.last_mut() {
            line.text.push_str(chunk);
            // The row count is keyed on the revision, and a streamed
            // answer changes what its rows wrap to without changing how
            // many lines there are.
            self.bump_revision(self.lines.len().saturating_sub(1));
        }
    }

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

    pub fn show_cancelled(&mut self, text: &str) {
        self.banner = Some(Banner::Cancelled(text.to_string()));
    }

    pub fn clear_banner(&mut self) {
        self.banner = None;
    }

    pub fn show_permission(&mut self, tool: &str, detail: &str) {
        self.permission = Some(PermissionPrompt {
            tool: tool.to_string(),
            detail: detail.to_string(),
        });
    }

    pub fn clear_permission(&mut self) {
        self.permission = None;
    }

    pub fn set_status(&mut self, status: StatusSnapshot) {
        self.status = Some(status);
    }

    pub fn clear_transcript(&mut self) {
        self.re_stick();
        self.lines.clear();
        self.tools.clear();
        self.banner = None;
        self.bump_revision(0);
    }

    pub fn undo_last_exchange(&mut self) -> bool {
        let Some(index) = self.lines.iter().rposition(|line| line.role == Role::User) else {
            return false;
        };
        self.lines.truncate(index);
        self.bump_revision(index);
        true
    }

    /// Marks the transcript as changed from `line` onwards, so that a
    /// cached row count is known to be stale below that index.
    ///
    /// The line index is kept rather than only a counter so that a stream
    /// of chunks re-counts one line instead of the session: every chunk
    /// appends to the last assistant line, and a cache that had to drop
    /// to zero on each of them would re-wrap the whole history once per
    /// chunk, which is the cost this cache exists to remove.
    ///
    /// Every cached width is marked, not just one, because the renderer
    /// asks for one width at a time and a width that was not asked for
    /// still has to learn that it went stale.
    fn bump_revision(&mut self, line: usize) {
        self.row_counts.note_changed(line);
    }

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
        if let Some(banner) = &self.banner {
            match banner {
                Banner::Error(text) => {
                    out.push_str("error: ");
                    out.push_str(text);
                    out.push('\n');
                }
                Banner::Cancelled(text) => {
                    out.push_str("cancelled ");
                    out.push_str(text);
                    out.push('\n');
                }
            }
        }
        if let Some(permission) = &self.permission {
            out.push_str(&permission.ask());
            out.push('\n');
        }
        out
    }
}

/// Render a bounded, transport-neutral unified diff for approval and
/// transcript projections. The web and CLI surfaces consume the same
/// text; neither owns a terminal renderer.
pub fn render_unified_diff(name: &str, old: &str, new: &str) -> String {
    const MAX_DIFF_LINES: usize = 200;
    const CONTEXT: usize = 3;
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
    let context_prefix = prefix.min(CONTEXT);
    let context_suffix = suffix.min(CONTEXT);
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

/// Compatibility name for early adopters; new code should use `SessionView`.
pub type ChatView = SessionView;
