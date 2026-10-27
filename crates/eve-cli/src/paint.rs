//! Print-layer painting for the interactive prompt loop.
//!
//! The theme grammar already exists (`dist/themes/*.toml`, the
//! active file at `~/.config/eve/styles.toml`); the full parser
//! lives in the retired TUI crate, which this binary must not
//! link. This is the line session's small reader for the same
//! files: it pulls the four transcript roles the plain surface
//! paints with (user, assistant, system, error) plus the start
//! card's own four (card_title, card_border, card_label,
//! card_value) and turns each into an ANSI prefix. Painting happens
//! only where bytes are written to a real terminal — pipes and
//! scripts never see an escape, because callers pass no palette
//! there.

use eve_frontend::view::{start_card_rows, StartBlock};

/// One role's ANSI codes (e.g. `1;91`), empty for "plain".
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Role {
    /// The codes that style the text: the weight, then the colour.
    codes: Vec<String>,
    /// The background code, kept apart from the rest.
    background: Option<String>,
}

impl Role {
    /// Wrap text in this role's styling, resetting afterwards.
    /// A plain role returns the text untouched.
    pub(crate) fn wrap(&self, text: &str) -> String {
        if self.codes.is_empty() && self.background.is_none() {
            return text.to_string();
        }
        let mut codes = self.codes.join(";");
        if let Some(background) = &self.background {
            if !codes.is_empty() {
                codes.push(';');
            }
            codes.push_str(background);
        }
        format!("\u{1b}[{codes}m{text}\u{1b}[0m")
    }

    /// The same role without its background.
    ///
    /// A background fills a *region*: it is the field the fullscreen
    /// surface paints the operator's message on. The line surface has
    /// no region to fill — the operator's role paints the prompt label
    /// there, and a prompt is a label, not a message — so the role
    /// keeps its weight and its colour and drops the field.
    pub(crate) fn without_background(&self) -> Role {
        Role {
            codes: self.codes.clone(),
            background: None,
        }
    }
}

/// The roles the plain surface paints with.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Palette {
    pub user: Role,
    pub assistant: Role,
    pub system: Role,
    pub error: Role,
    /// The start card's own roles: the title wears the theme's
    /// accent so the brand leads, the frame stays quiet, and the
    /// labels recede while the values read. Each defaults to the
    /// transcript role it replaces (title/border/label to system,
    /// value to assistant), so a theme that names none of them
    /// paints exactly what it painted before.
    pub card_title: Role,
    pub card_border: Role,
    pub card_label: Role,
    pub card_value: Role,
}

impl Palette {
    /// Load the active theme: the shipped default's four roles,
    /// overlaid with whatever `styles.toml` redefines. A missing
    /// or unreadable file paints with the default alone.
    pub(crate) fn load() -> Self {
        let mut palette = Self::defaults();
        if let Some(path) = eve_cli::themes::styles_path() {
            if let Ok(text) = std::fs::read_to_string(path) {
                palette.apply(&parse_roles(&text));
            }
        }
        palette
    }

    /// The shipped default theme's roles (`dist/themes/default.toml`),
    /// with the operator's background dropped: the line surface paints
    /// the prompt with that role, and the prompt is a label rather
    /// than a message region.
    pub(crate) fn defaults() -> Self {
        Self {
            user: role_from(&[("bold", "true"), ("fg", "lightyellow")]),
            assistant: role_from(&[("fg", "white")]),
            // Values are bold white: the facts are what the operator
            // reads, so they are the brightest thing on the card.
            // Plain 37 renders dim on dark translucent grounds;
            // bold lifts it to bright without growing the theme
            // grammar for a brighter white.
            card_value: role_from(&[("bold", "true"), ("fg", "white")]),
            // Labels wear the title's own hue, without its weight:
            // the title leads bold, the field names follow plain, and
            // the white values read against both. One hue for the
            // whole card — the accent is a signature, not a rainbow —
            // and yellow is the hue this terminal proves: cyan and
            // dimmed white both wash out on this ground, while the
            // yellow title reads from across the room.
            card_label: role_from(&[("fg", "lightyellow")]),
            // The frame is quieter than the labels: plain gray, no
            // italic. Box-drawing glyphs carry no meaning to lose,
            // so they take the dimmest seat.
            card_border: role_from(&[("fg", "gray")]),
            // The brand leads in the operator's own colour: the card
            // greets you, and the prompt below it is painted for you
            // too. The frame and the labels stay quiet so the accent
            // is a signature, not a wall.
            card_title: role_from(&[("bold", "true"), ("fg", "lightyellow")]),
            system: role_from(&[("italic", "true"), ("fg", "gray")]),
            error: role_from(&[("bold", "true"), ("fg", "lightred")]),
        }
    }

    fn apply(&mut self, roles: &[(String, Role)]) {
        for (name, role) in roles {
            match name.as_str() {
                // The operator's role paints the prompt here, so its
                // background — the field the fullscreen surface paints
                // the message on — is dropped. Every other role paints
                // settled text and keeps the whole theme.
                "user" => self.user = role.clone().without_background(),
                "assistant" => self.assistant = role.clone(),
                "system" => self.system = role.clone(),
                "error" => self.error = role.clone(),
                "card_title" => self.card_title = role.clone(),
                "card_border" => self.card_border = role.clone(),
                "card_label" => self.card_label = role.clone(),
                "card_value" => self.card_value = role.clone(),
                _ => {}
            }
        }
    }
}

/// Parse `role = { key = value, ... }` lines. Comments, blank
/// lines, unknown roles and unknown keys are skipped: a hand-edited
/// theme must never break the prompt loop, only restyle it.
pub(crate) fn parse_roles(text: &str) -> Vec<(String, Role)> {
    let mut roles = Vec::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((name, rest)) = line.split_once('=') else {
            continue;
        };
        let Some(body) = rest
            .trim()
            .strip_prefix('{')
            .and_then(|b| b.strip_suffix('}'))
        else {
            continue;
        };
        let mut pairs: Vec<(&str, &str)> = Vec::new();
        for part in body.split(',') {
            if let Some((key, value)) = part.split_once('=') {
                pairs.push((key.trim(), value.trim().trim_matches('"')));
            }
        }
        roles.push((name.trim().to_string(), role_from(&pairs)));
    }
    roles
}

fn role_from(pairs: &[(&str, &str)]) -> Role {
    let mut codes: Vec<String> = Vec::new();
    let mut background: Option<String> = None;
    for (key, value) in pairs {
        match *key {
            "bold" if *value == "true" => codes.push("1".to_string()),
            "dim" if *value == "true" => codes.push("2".to_string()),
            "italic" if *value == "true" => codes.push("3".to_string()),
            "underline" if *value == "true" => codes.push("4".to_string()),
            "reverse" if *value == "true" => codes.push("7".to_string()),
            "fg" => {
                if let Some(code) = color_code(value, false) {
                    codes.push(code);
                }
            }
            "bg" => {
                if let Some(code) = color_code(value, true) {
                    background = Some(code);
                }
            }
            _ => {}
        }
    }
    Role { codes, background }
}

/// Named theme color to its ANSI code; `reset` is the terminal
/// default. Names fold case and separators, as the grammar allows.
fn color_code(name: &str, background: bool) -> Option<String> {
    let normalized = name.to_ascii_lowercase().replace(['-', '_', ' '], "");
    let foreground: u32 = match normalized.as_str() {
        "reset" => 39,
        "black" => 30,
        "red" => 31,
        "green" => 32,
        "yellow" => 33,
        "blue" => 34,
        "magenta" => 35,
        "cyan" => 36,
        "white" => 37,
        "gray" | "grey" | "darkgray" | "darkgrey" => 90,
        "lightred" => 91,
        "lightgreen" => 92,
        "lightyellow" => 93,
        "lightblue" => 94,
        "lightmagenta" => 95,
        "lightcyan" => 96,
        _ => return None,
    };
    let code = if background && foreground != 39 {
        foreground + 10
    } else if background {
        49
    } else {
        foreground
    };
    Some(code.to_string())
}

/// Render the start card as a bordered board.
///
/// The brand is the title, set into the top border, and the card's
/// rows follow it. The rows are wrapped, not cut: a board whose row
/// ends in an ellipsis reads as a board that ran out of room, and the
/// facts it dropped are the facts a new operator needs.
///
/// A hairline rule separates the tagline from the facts. Without it
/// the greeting and the inventory run together as one list, and the
/// operator has to read a row to learn whether it is prose or a fact;
/// the rule is what says "the advertisement stops here, the facts
/// start". It is drawn in the frame's own role, so it costs no new
/// theme color and cannot out-shout the values it separates.
pub(crate) fn board(block: &StartBlock, width: usize, palette: &Palette) -> String {
    if block.brand.is_empty() {
        return String::new();
    }
    // Two columns of padding inside each border: one reads as a
    // bordered list, two read as a card.
    const PAD: &str = "  ";
    // The content columns: the width less both borders and both
    // paddings. Every row below is built from this so the frame's
    // edges all land in the same column — a card whose rows disagree
    // by a column reads as a rendering bug, not as a card.
    let inner = width.saturating_sub(2 + 2 * PAD.len()).max(8);
    let mut out = String::new();
    let title: String = block
        .brand
        .chars()
        .take(inner.saturating_sub(2))
        .collect::<String>();
    // `╭─ title ` then the rule fill then `╮`: five columns that are
    // not the title, so the fill is what is left of the full width.
    let fill = width.saturating_sub(title.chars().count() + 5);
    out.push_str(
        &palette
            .card_title
            .wrap(&format!("╭─ {title} {}╮", "─".repeat(fill))),
    );
    out.push('\n');
    let rows = start_card_rows(block, inner);
    // The tagline rows lead, and they are the ones with no label: an
    // empty label means "this row continues the sentence above it",
    // and the only labelled rows after it are the facts.
    let tagline_rows = rows.iter().take_while(|row| row.label.is_empty()).count();
    for (index, row) in rows.iter().enumerate() {
        if index == tagline_rows {
            out.push_str(&rule_row(inner, PAD, palette));
        }
        out.push_str(&body_row(row, inner, PAD, palette));
    }
    out.push_str(
        &palette
            .card_border
            .wrap(&format!("╰{}╯", "─".repeat(width.saturating_sub(2)))),
    );
    out.push('\n');
    out
}

/// One row of the box: the padding, the label in its own column, the
/// value beside it, and the padding that closes the row.
///
/// The label and the value are painted separately on purpose: the
/// label names a field and the value is the fact, so one role for
/// both would make the card a wall of one color.
fn body_row(
    row: &eve_frontend::view::StartCardRow,
    inner: usize,
    pad: &str,
    palette: &Palette,
) -> String {
    let used = row.label.chars().count() + row.value.chars().count();
    let fill = " ".repeat(inner.saturating_sub(used));
    let mut out = String::new();
    out.push_str(&palette.card_border.wrap("│"));
    out.push_str(pad);
    out.push_str(&palette.card_label.wrap(&row.label));
    out.push_str(&palette.card_value.wrap(&row.value));
    out.push_str(&fill);
    out.push_str(pad);
    out.push_str(&palette.card_border.wrap("│"));
    out.push('\n');
    out
}

/// The hairline rule between the tagline and the facts.
///
/// Drawn in the frame's role and inset by the same padding as the
/// rows, so it reads as part of the box rather than as a divider
/// someone dropped in: a rule in the values' role would be the
/// brightest line on the card and would split it in two.
fn rule_row(inner: usize, pad: &str, palette: &Palette) -> String {
    let mut out = String::new();
    out.push_str(&palette.card_border.wrap("│"));
    out.push_str(pad);
    out.push_str(&palette.card_border.wrap(&"─".repeat(inner)));
    out.push_str(pad);
    out.push_str(&palette.card_border.wrap("│"));
    out.push('\n');
    out
}

/// Render one settled reply for the terminal: slash-command
/// answers become a `▌` board in the system role (machine text,
/// visibly not a reply), ordinary replies wear the assistant
/// role whole.
pub(crate) fn render_reply(palette: &Palette, command: bool, text: &str) -> String {
    if !command {
        return palette.assistant.wrap(text);
    }
    let mut out = String::new();
    for (index, line) in text.lines().enumerate() {
        if index > 0 {
            out.push('\n');
        }
        out.push_str(&palette.system.wrap(&format!("▌ {line}")));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use eve_frontend::view::StartFact;

    #[test]
    fn parses_theme_roles_into_ansi() {
        let roles = parse_roles(
            "# theme: test\nuser = { bold = true, fg = \"lightyellow\" }\nerror = { bold = true, fg = \"lightred\", bg = \"red\" }\nsystem = { italic = true, fg = \"gray\" }\n",
        );
        let mut palette = Palette::defaults();
        palette.apply(&roles);
        assert_eq!(palette.user.wrap("x"), "\u{1b}[1;93mx\u{1b}[0m");
        assert_eq!(palette.error.wrap("x"), "\u{1b}[1;91;41mx\u{1b}[0m");
        assert_eq!(palette.system.wrap("x"), "\u{1b}[3;90mx\u{1b}[0m");
    }

    #[test]
    fn reset_and_mono_roles_stay_quiet() {
        let roles = parse_roles("assistant = { fg = \"reset\" }\n");
        let mut palette = Palette::defaults();
        palette.apply(&roles);
        // fg=reset is a real code (terminal default), not "plain":
        // a mono theme must be able to *remove* the default white.
        assert_eq!(palette.assistant.wrap("x"), "\u{1b}[39mx\u{1b}[0m");
        let plain = Role::default();
        assert_eq!(plain.wrap("x"), "x", "a plain role adds no escapes");
    }

    #[test]
    fn malformed_theme_lines_never_break_parsing() {
        let roles = parse_roles("nonsense\nassistant = nope\nweird = { fg = \"red\" }\n");
        assert_eq!(roles.len(), 1, "only the braced role parses: {roles:?}");
    }

    /// The line surface has no region to fill. The operator's role
    /// paints the prompt here, and a prompt is a label rather than a
    /// message, so the theme's background — the field the fullscreen
    /// surface paints the operator's message on — is dropped and the
    /// prompt keeps the weight and the colour it always had.
    #[test]
    fn the_operator_role_drops_the_background_the_theme_gives_it() {
        let roles =
            parse_roles("user = { bold = true, fg = \"lightyellow\", bg = \"darkgray\" }\n");
        let mut palette = Palette::defaults();
        palette.apply(&roles);
        assert_eq!(
            palette.user.wrap("x"),
            "\u{1b}[1;93mx\u{1b}[0m",
            "the prompt keeps its weight and its colour and drops the field"
        );
        // Another role's background is the theme's own business and is
        // kept: the error banner is a field the operator reads.
        let roles = parse_roles("error = { bold = true, fg = \"lightred\", bg = \"red\" }\n");
        let mut palette = Palette::defaults();
        palette.apply(&roles);
        assert_eq!(
            palette.error.wrap("x"),
            "\u{1b}[1;91;41mx\u{1b}[0m",
            "another role keeps the whole theme"
        );
    }

    #[test]
    fn board_boxes_the_start_card_to_one_width() {
        let palette = Palette::default();
        let block = StartBlock {
            brand: "eve 0.1.0".to_string(),
            tagline: "ask how to use or extend Eve".to_string(),
            facts: vec![StartFact {
                label: "model".to_string(),
                value: "no provider yet".to_string(),
            }],
        };
        let out = board(&block, 40, &palette);
        let rows: Vec<&str> = out.lines().collect();
        // Title, tagline, the rule, the fact, the foot.
        assert_eq!(rows.len(), 5);
        assert!(
            rows[0].starts_with("╭─ eve 0.1.0"),
            "title in border: {}",
            rows[0]
        );
        assert!(rows[1].starts_with("│  ask how"), "tagline: {}", rows[1]);
        // The rule is what tells a greeting from a fact.
        assert!(
            rows[2].starts_with("│  ──"),
            "a hairline rule separates the tagline from the facts: {}",
            rows[2]
        );
        assert!(rows[3].starts_with("│  model"), "fact row: {}", rows[3]);
        assert!(rows[4].starts_with('╰'), "bottom: {}", rows[4]);
        assert!(
            rows.iter()
                .all(|row| row.chars().count() == rows[0].chars().count()),
            "every row is the same width: {rows:?}"
        );
    }

    /// A theme can retune the card's labels without touching anything
    /// else on the card.
    ///
    /// The four `card_*` roles exist so a terminal that washes out one
    /// part of the card can fix that part: the colors that read on one
    /// ground do not read on another, and the operator is the only one
    /// who can see the difference. A knob that quietly moved a
    /// neighbour would be worse than no knob — the operator would
    /// retune the labels and find the values changed underneath.
    #[test]
    fn a_card_role_override_moves_only_its_own_part() {
        let block = StartBlock {
            brand: "eve 0.1.0".to_string(),
            tagline: "ask how to use or extend Eve".to_string(),
            facts: vec![StartFact {
                label: "model".to_string(),
                value: "no provider yet".to_string(),
            }],
        };
        let base = Palette::defaults();
        let styled = board(&block, 60, &base);

        let mut retuned = base.clone();
        retuned.card_label = role_from(&[("fg", "lightmagenta")]);
        let out = board(&block, 60, &retuned);

        assert_ne!(out, styled, "the label override reaches the card");
        // The magenta label is present; everything else is unchanged.
        // The label column is padded by the shared layout, so the
        // assertion asks for the wrapped label text rather than
        // guessing the padding width.
        assert!(
            out.contains("\u{1b}[95mmodel"),
            "the labels wear the override: {out:?}"
        );
        assert!(
            out.contains(&retuned.card_value.wrap("no provider yet")),
            "the values keep their own role: {out:?}"
        );
        // Nothing else moved: strip the label role from both and the
        // remaining cards are identical. Both label renderings are
        // removed — the default's and the override's — so the
        // comparison is about what the retune touched, not about
        // which bytes the labels happened to be.
        let strip_labels = |text: &str| {
            let mut out = String::new();
            let mut rest = text;
            while let Some(start) = rest.find("\u{1b}[9") {
                // A label span is `ESC[9x<label>ESC[0m`; drop the
                // whole span, padding included.
                let Some(end) = rest[start..]
                    .find("\u{1b}[0m")
                    .map(|offset| start + offset + 4)
                else {
                    break;
                };
                out.push_str(&rest[..start]);
                rest = &rest[end..];
            }
            out.push_str(rest);
            out
        };
        assert_eq!(
            strip_labels(&out),
            strip_labels(&styled),
            "a label override changes labels and nothing else"
        );
        assert!(
            !out.contains(&role_from(&[("fg", "lightmagenta")]).wrap("no provider yet")),
            "and it never repaints a value: {out:?}"
        );
    }

    /// A theme that names none of the `card_*` roles keeps the
    /// documented defaults.
    ///
    /// Every shipped theme predates these roles, so an unset knob must
    /// mean "the default", not "plain text": a card that fell back to
    /// no styling would make five shipped themes lose their look the
    /// day the knobs arrived.
    #[test]
    fn a_theme_without_card_roles_keeps_the_default_look() {
        let mut blank = Palette::defaults();
        // What `parse_roles` hands back for a file with no card_* row.
        blank.apply(&[]);
        let decorated = Palette::defaults();
        assert_eq!(
            blank.card_title, decorated.card_title,
            "an unset title keeps the default"
        );
        assert_eq!(blank.card_border, decorated.card_border);
        assert_eq!(blank.card_label, decorated.card_label);
        assert_eq!(blank.card_value, decorated.card_value);
        // And the defaults are the three-role hierarchy, not one role.
        assert_ne!(
            decorated.card_title, decorated.card_label,
            "the title and the labels are different roles"
        );
        assert_ne!(
            decorated.card_label, decorated.card_value,
            "the labels and the values are different roles"
        );
    }

    #[test]
    fn slash_replies_render_as_a_system_board() {
        let palette = Palette::defaults();
        let out = render_reply(&palette, true, "posture: tools run\nsecond line");
        assert!(out.contains("▌ posture: tools run"), "boarded: {out:?}");
        assert!(out.contains("▌ second line"), "every line boarded: {out:?}");
        let reply = render_reply(&palette, false, "hello there");
        assert_eq!(reply, palette.assistant.wrap("hello there"));
    }
}
