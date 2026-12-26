//! What the line chat shows while a turn runs.
//!
//! One line stays behind for every step that finished (what it was, how
//! long it took, and why it failed), and one moving line says what is
//! happening now. Only a person at a terminal gets either: pipes and
//! scripts keep their one settled result.

use std::io::Write;
use std::time::Instant;

use eve_frontend::view::{ActivityPhase, ChatView};

use crate::paint::Palette;
use crate::plain::printable;
use crate::session::CallSummary;

/// Shows a turn's steps as they happen.
pub(crate) struct Progress {
    out: Box<dyn Write>,
    palette: Palette,
    width: usize,
    /// How many of the session's calls already have their line.
    seen: usize,
    started: Instant,
    /// The moving line as last written, so it is only redrawn on change.
    shown: String,
}

impl std::fmt::Debug for Progress {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Progress").finish_non_exhaustive()
    }
}

impl Progress {
    pub(crate) fn new(out: Box<dyn Write>, palette: Palette, width: usize) -> Self {
        Self {
            out,
            palette,
            width,
            seen: 0,
            started: Instant::now(),
            shown: String::new(),
        }
    }

    /// A turn begins: calls made before it are old news.
    pub(crate) fn begin(&mut self, calls: usize) {
        self.seen = calls;
        self.started = Instant::now();
        self.shown.clear();
    }

    /// Leaves one line behind that is no step of the model's.
    pub(crate) fn note(&mut self, text: &str) {
        let text = printable(text).replace(['\n', '\t'], " ");
        let line = fit(&format!("· {text}"), self.width);
        let _ = write!(
            self.out,
            "\r\u{1b}[K{}\r\n",
            self.palette.system.wrap(&line)
        );
        let _ = self.out.flush();
        self.shown.clear();
    }

    /// Something else wrote to the terminal: draw the moving line afresh.
    pub(crate) fn forget_line(&mut self) {
        self.shown.clear();
    }

    /// Adds the lines of the steps that finished and moves the live line on.
    pub(crate) fn show(&mut self, view: &ChatView, calls: &[CallSummary]) {
        self.seen = self.seen.min(calls.len());
        for call in &calls[self.seen..] {
            let line = fit(&step_line(call), self.width);
            let role = if call.ok {
                &self.palette.system
            } else {
                &self.palette.error
            };
            let _ = write!(self.out, "\r\u{1b}[K{}\r\n", role.wrap(&line));
            self.shown.clear();
        }
        self.seen = calls.len();
        // A question is on the screen: nothing may be drawn over it.
        if view.permission().is_some() {
            let _ = self.out.flush();
            return;
        }
        let doing = match view.activity() {
            Some(eve_frontend::view::Activity {
                waiting: Some(words),
                ..
            }) => words.clone(),
            Some(activity) if activity.phase == ActivityPhase::Running => {
                match activity.subject.as_deref().filter(|name| !name.is_empty()) {
                    Some(subject) => running(subject),
                    None => "running".to_string(),
                }
            }
            _ => "working".to_string(),
        };
        let seconds = self.started.elapsed().as_secs();
        let line = fit(
            &printable(&doing).replace(['\n', '\t'], " "),
            self.width.saturating_sub(10),
        );
        let line = format!("{}… {}", line.trim_end_matches('…'), length(seconds));
        if line != self.shown {
            let _ = write!(self.out, "\r\u{1b}[K{}", self.palette.system.wrap(&line));
            self.shown = line;
        }
        let _ = self.out.flush();
    }
}

/// The step in hand, worded like the line it will leave behind. The view
/// writes it as the tool's name, two spaces, and what it works on.
fn running(subject: &str) -> String {
    let (name, rest) = subject.split_once("  ").unwrap_or((subject, ""));
    if matches!(name, "shell" | "run") && !rest.is_empty() {
        format!("$ {rest}")
    } else {
        format!("{} {rest}", short_name(name))
            .trim_end()
            .to_string()
    }
}

/// A tool's name without its family: `fs/read` is `read`.
fn short_name(name: &str) -> &str {
    name.rsplit('/').next().unwrap_or(name)
}

/// One finished step on one line.
fn step_line(call: &CallSummary) -> String {
    let what = match call.name.as_str() {
        "tool/shell" | "bash/run" => "$".to_string(),
        name => short_name(name).to_string(),
    };
    let mark = if call.ok { "·" } else { "✗" };
    let mut line = format!("{mark} {what}");
    if !call.subject.is_empty() {
        line.push(' ');
        line.push_str(&call.subject);
    }
    let seconds = call.took.as_secs();
    if seconds > 0 {
        line.push_str(&format!(" ({})", length(seconds)));
    }
    if !call.reason.is_empty() {
        let reason = call.reason.lines().next().unwrap_or_default();
        // The reason is the news, so a long command gives way to it.
        line = format!("{} — {reason}", fit(&line, 60));
    }
    printable(&line).replace(['\n', '\t'], " ")
}

fn length(seconds: u64) -> String {
    if seconds < 60 {
        format!("{seconds}s")
    } else {
        format!("{}m {:02}s", seconds / 60, seconds % 60)
    }
}

/// Cuts a line to one terminal row; the last column stays free so the
/// cursor never wraps.
fn fit(text: &str, width: usize) -> String {
    let room = width.saturating_sub(1).max(1);
    if eve_frontend::view::display_width(text) <= room {
        return text.to_string();
    }
    let mut out = String::new();
    let mut used = 0;
    for character in text.chars() {
        let step = eve_frontend::view::display_width(character.encode_utf8(&mut [0; 4]));
        if used + step + 1 > room {
            break;
        }
        used += step;
        out.push(character);
    }
    out.push('…');
    out
}

/// Breaks prose at spaces so a terminal never cuts a word in two.
///
/// Code keeps its lines: between fences, and on lines indented like code,
/// a break would change what is copied. Lines that continue an item keep
/// its indentation.
pub(crate) fn wrap_reply(text: &str, width: usize) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut fenced = false;
    for line in text.split('\n') {
        let body = line.trim_start_matches(' ');
        let fence = body.starts_with("```") || body.starts_with("~~~");
        if fence {
            fenced = !fenced;
        }
        let indent = line.len() - body.len();
        if fence
            || fenced
            || line.contains('\t')
            || body.starts_with('|')
            || eve_frontend::view::display_width(line) <= width
        {
            out.push(line.to_string());
            continue;
        }
        let hang = indent + item_mark(body);
        // Too narrow for its own indentation: the terminal does what it can.
        if hang + 10 > width {
            out.push(line.to_string());
            continue;
        }
        let mut row = " ".repeat(indent);
        let mut used = indent;
        let mut empty = true;
        for word in body.split(' ') {
            let wide = eve_frontend::view::display_width(word);
            if !empty && used + 1 + wide > width {
                out.push(std::mem::replace(&mut row, " ".repeat(hang)));
                used = hang;
                empty = true;
            }
            if !empty {
                row.push(' ');
                used += 1;
            }
            row.push_str(word);
            used += wide;
            empty = false;
        }
        out.push(row);
    }
    out.join("\n")
}

/// The width of a list mark (`- `, `12. `) at the start of a line.
fn item_mark(body: &str) -> usize {
    if body.starts_with("- ") || body.starts_with("* ") || body.starts_with("> ") {
        return 2;
    }
    let digits = body.bytes().take_while(u8::is_ascii_digit).count();
    let rest = &body[digits..];
    if (1..=3).contains(&digits) && (rest.starts_with(". ") || rest.starts_with(") ")) {
        digits + 2
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::time::Duration;

    #[derive(Clone, Default)]
    struct Screen(Rc<RefCell<Vec<u8>>>);

    impl Write for Screen {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.borrow_mut().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn call(name: &str, subject: &str, ok: bool, reason: &str) -> CallSummary {
        CallSummary {
            name: name.to_string(),
            ok,
            took: Duration::from_secs(3),
            call: None,
            subject: subject.to_string(),
            arguments: String::new(),
            reason: reason.to_string(),
            row: None,
        }
    }

    #[test]
    fn each_finished_step_leaves_one_line() {
        let screen = Screen::default();
        let mut progress = Progress::new(Box::new(screen.clone()), Palette::defaults(), 80);
        let mut calls = vec![call("fs/read", "old.rs", true, "")];
        progress.begin(calls.len());
        let view = ChatView::default();
        progress.show(&view, &calls);
        calls.push(call("fs/edit", "src/new.rs", true, ""));
        calls.push(call("tool/shell", "cargo test\u{1b}[2J", false, "exit 101"));
        progress.show(&view, &calls);
        progress.show(&view, &calls);
        let text = String::from_utf8(screen.0.borrow().clone()).unwrap();
        assert!(!text.contains("old.rs"), "an earlier turn's call: {text:?}");
        assert_eq!(text.matches("· edit src/new.rs (3s)").count(), 1);
        assert_eq!(text.matches("✗ $ cargo test[2J (3s) — exit 101").count(), 1);
        assert!(text.contains("working… 0s"));
        assert!(
            !text.contains("\u{1b}[2J"),
            "a command cannot move the screen"
        );
    }

    #[test]
    fn a_wait_for_the_provider_says_so() {
        let screen = Screen::default();
        let mut progress = Progress::new(Box::new(screen.clone()), Palette::defaults(), 80);
        progress.begin(0);
        let mut view = ChatView::default();
        view.set_activity(ActivityPhase::Streaming, Some("m1".into()));
        view.set_activity_waiting(Some("trying again in 5s: rate limited".into()));
        progress.show(&view, &[]);
        view.set_activity_waiting(None);
        progress.show(&view, &[]);
        let text = String::from_utf8(screen.0.borrow().clone()).unwrap();
        let wait = text.find("trying again in 5s: rate limited").expect("told");
        assert!(text.rfind("working…").expect("goes on") > wait, "{text:?}");
    }

    #[test]
    fn the_step_in_hand_reads_like_the_line_it_leaves() {
        assert_eq!(running("shell  cargo test"), "$ cargo test");
        assert_eq!(running("read  src/lib.rs"), "read src/lib.rs");
        assert_eq!(running("fs/list"), "list");
    }

    #[test]
    fn a_step_never_takes_more_than_one_row() {
        let long = "x".repeat(300);
        let line = fit(&step_line(&call("tool/shell", &long, false, "exit 1")), 80);
        assert!(line.contains("— exit 1"), "{line}");
        assert!(eve_frontend::view::display_width(&line) < 80);
        assert_eq!(eve_frontend::view::display_width(&fit(&long, 40)), 39);
    }

    #[test]
    fn a_reply_breaks_between_words_and_leaves_code_alone() {
        let text =
            "one two three four five\n- alpha beta gamma delta\n```\na very long line of code\n```";
        assert_eq!(
            wrap_reply(text, 15),
            "one two three\nfour five\n- alpha beta\n  gamma delta\n```\na very long line of code\n```"
        );
        assert_eq!(wrap_reply("short", 15), "short");
    }
}
