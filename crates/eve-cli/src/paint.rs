//! Print-layer painting for the interactive prompt loop.
//!
//! The theme grammar already exists (`dist/themes/*.toml`, the
//! active file at `~/.config/eve/styles.toml`); the full parser
//! lives in the retired TUI crate, which this binary must not
//! link. This is the line session's small reader for the same
//! files: it pulls the four transcript roles the plain surface
//! paints with (user, assistant, system, error) and turns each
//! into an ANSI prefix. Painting happens only where bytes are
//! written to a real terminal — pipes and scripts never see an
//! escape, because callers pass no palette there.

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

    /// The shipped default theme's transcript roles
    /// (`dist/themes/default.toml`), with the operator's background
    /// dropped: the line surface paints the prompt with that role, and
    /// the prompt is a label rather than a message region.
    pub(crate) fn defaults() -> Self {
        Self {
            user: role_from(&[("bold", "true"), ("fg", "lightyellow")]),
            assistant: role_from(&[("fg", "white")]),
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
pub(crate) fn board(block: &StartBlock, width: usize, palette: &Palette) -> String {
    if block.brand.is_empty() {
        return String::new();
    }
    let inner = width.saturating_sub(4).max(8);
    let mut out = String::new();
    let title: String = block
        .brand
        .chars()
        .take(inner.saturating_sub(2))
        .collect::<String>();
    let fill = inner.saturating_sub(title.chars().count() + 1);
    out.push_str(
        &palette
            .system
            .wrap(&format!("╭─ {title} {}╮", "─".repeat(fill))),
    );
    out.push('\n');
    for row in start_card_rows(block, inner) {
        let used = row.label.chars().count() + row.value.chars().count();
        let pad = inner.saturating_sub(used);
        out.push_str(&palette.system.wrap("│"));
        out.push(' ');
        out.push_str(&palette.system.wrap(&row.label));
        out.push_str(&palette.assistant.wrap(&row.value));
        out.push_str(&" ".repeat(pad));
        out.push(' ');
        out.push_str(&palette.system.wrap("│"));
        out.push('\n');
    }
    out.push_str(&palette.system.wrap(&format!("╰{}╯", "─".repeat(inner + 2))));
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
        assert_eq!(rows.len(), 4);
        assert!(
            rows[0].starts_with("╭─ eve 0.1.0"),
            "title in border: {}",
            rows[0]
        );
        assert!(rows[1].starts_with("│ ask how"), "tagline: {}", rows[1]);
        assert!(rows[2].starts_with("│ model"), "fact row: {}", rows[2]);
        assert!(rows[3].starts_with('╰'), "bottom: {}", rows[3]);
        assert!(rows
            .iter()
            .all(|row| row.chars().count() == rows[0].chars().count()));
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
