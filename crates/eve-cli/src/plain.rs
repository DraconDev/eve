//! Line-oriented prompt/result adapter. No terminal rendering or raw mode.

use crate::session::{ChatSession, TurnPump};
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
    let mut successful = true;
    loop {
        if interactive {
            write!(diagnostics, "eve> ")
                .and_then(|_| diagnostics.flush())
                .map_err(|e| format!("write prompt: {e}"))?;
        }
        let Some(text) = line(input)? else {
            return Ok(successful);
        };
        if text.trim().is_empty() {
            continue;
        }
        let result = chat.prompt_turn(&text, pump, &mut |detail| {
            question(input, diagnostics, detail)
        });
        match result {
            Ok(None) => return Ok(successful),
            Ok(Some(reply)) => {
                writeln!(output, "{}", printable(&reply))
                    .and_then(|_| output.flush())
                    .map_err(|e| format!("write result: {e}"))?;
            }
            Err(error) => {
                successful = false;
                writeln!(diagnostics, "eve: {}", printable(&error))
                    .map_err(|e| format!("write error: {e}"))?;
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

    #[test]
    fn results_cannot_emit_terminal_controls() {
        assert_eq!(
            printable("\x1b[2Jhello\u{009b}world\x07\n\t!"),
            "[2Jhelloworld\n\t!"
        );
    }
}
