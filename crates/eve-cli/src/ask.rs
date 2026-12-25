//! Asking the user: a question with ready answers, in the middle of a task.
//!
//! Offered only where someone can see it, which today is the browser page.
//! It travels the way an approval does, through the session's own outbox and
//! answer file, but it grants nothing: the answer is text for the model.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use eve_core::inbox::{self, InboxMessage};
use eve_mcp::McpTool;
use eve_provider::JVal;

pub(crate) const TOOL: &str = "tool/ask_user";
/// The outbox method of a question.
pub(crate) const METHOD: &str = "choose";
/// Question ids start with this, so an answer that is not yes or no is
/// known to settle a question and never an approval.
pub(crate) const ID_PREFIX: &str = "ask-";

/// Set by the page for the runs it shows questions of.
const ENV: &str = "EVE_WEB_ASK";
/// How long a question waits. The work stands still, but nothing is lost.
const PATIENCE: Duration = Duration::from_secs(3600);
const MAX_OPTIONS: usize = 6;
const MAX_QUESTION: usize = 2000;
const MAX_OPTION: usize = 300;
pub(crate) const MAX_ANSWER: usize = 4000;

const DESCRIPTION: &str = "Ask the user one question and wait for the answer. Use it only when the choice is theirs, matters, and cannot be settled from the project or a sensible default. Give 2 to 6 short, different answers to pick from, best first; the user can also write their own.";

pub(crate) fn tool() -> McpTool {
    let schema = format!(
        r#"{{"type":"object","properties":{{"question":{{"type":"string","description":"One clear question that makes sense on its own."}},"options":{{"type":"array","items":{{"type":"string"}},"minItems":2,"maxItems":{MAX_OPTIONS},"description":"The answers to choose from."}}}},"required":["question","options"]}}"#
    );
    McpTool {
        name: TOOL.to_string(),
        description: DESCRIPTION.to_string(),
        schema: eve_provider::parse_json(schema.as_bytes()).expect("the schema is valid"),
    }
}

/// Whether somebody is there to answer.
pub(crate) fn can_ask() -> bool {
    std::env::var_os(ENV).is_some_and(|value| value == "1")
}

/// Tells a run that its page shows questions.
pub(crate) fn allow(command: &mut std::process::Command) {
    command.env(ENV, "1");
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Question {
    pub(crate) text: String,
    pub(crate) options: Vec<String>,
}

impl Question {
    /// A question from the arguments as the gate carried them.
    pub(crate) fn parse(args: &[u8]) -> Result<Self, String> {
        let bad = || "ask one question with 2 to 6 short answers to pick from".to_string();
        let args = std::str::from_utf8(args).map_err(|_| bad())?;
        Self::read(&eve_mcp::server_args(&tool(), args)).ok_or_else(bad)
    }

    /// A question from its own JSON, as the outbox holds it.
    pub(crate) fn read(json: &str) -> Option<Self> {
        let doc = eve_provider::parse_json_floats(json.as_bytes()).ok()?;
        let text = doc.get("question")?.as_str()?.trim().to_string();
        let JVal::Arr(items) = doc.get("options")? else {
            return None;
        };
        let options: Vec<String> = items
            .iter()
            .filter_map(|item| Some(item.as_str()?.trim().to_string()))
            .filter(|option| !option.is_empty())
            .collect();
        let fits = !text.is_empty()
            && text.len() <= MAX_QUESTION
            && (2..=MAX_OPTIONS).contains(&options.len())
            && options.iter().all(|option| option.len() <= MAX_OPTION);
        fits.then_some(Self { text, options })
    }

    pub(crate) fn json(&self) -> String {
        format!(
            "{{\"question\":{},\"options\":{}}}",
            eve_provider::esc(&self.text),
            crate::servers::json_list(self.options.iter().map(String::as_str))
        )
    }
}

/// Where a session's questions go.
#[derive(Debug, Clone)]
pub(crate) struct Channel {
    pub(crate) root: PathBuf,
    pub(crate) session: String,
}

fn next_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_millis());
    format!(
        "{ID_PREFIX}{now}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

/// Asks and waits. `stop` is polled meanwhile.
pub(crate) fn ask(
    channel: &Channel,
    question: &Question,
    stop: &mut dyn FnMut() -> bool,
) -> Result<String, String> {
    wait(channel, question, PATIENCE, stop)
}

fn wait(
    channel: &Channel,
    question: &Question,
    patience: Duration,
    stop: &mut dyn FnMut() -> bool,
) -> Result<String, String> {
    let answers = channel.root.join(inbox::UI_ANSWER_FILE);
    let mut offset = std::fs::metadata(&answers).map_or(0, |meta| meta.len());
    let id = next_id();
    publish(&channel.root, &channel.session, &id, question)?;
    let started = Instant::now();
    loop {
        if stop() {
            return Err("cancelled".to_string());
        }
        let (found, next) = inbox::read_ui_answers_from(&answers, offset)
            .map_err(|error| format!("cannot read the answer: {error}"))?;
        offset = next;
        if let Some(answer) = found
            .into_iter()
            .find(|answer| answer.token == id && answer.session == channel.session)
        {
            return Ok(format!("The user answered: {}", answer.text.trim()));
        }
        if started.elapsed() >= patience {
            return Err(
                "the user has not answered. Finish what does not depend on it, then end your reply with the question"
                    .to_string(),
            );
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn publish(root: &Path, session: &str, id: &str, question: &Question) -> Result<(), String> {
    inbox::append_ui(
        &root.join(inbox::UI_FILE),
        &InboxMessage {
            token: id.to_string(),
            session: session.to_string(),
            text: format!("{METHOD}\n{}", question.json()),
        },
    )
    .map_err(|error| format!("cannot ask the user: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn question() -> Question {
        let sent = r#"{"question":"Which \"one\"?","options":["Red","Blue"]}"#;
        let gated = eve_mcp::gate_args(&tool(), sent);
        Question::parse(gated.as_bytes()).expect("reads")
    }

    #[test]
    fn a_question_needs_real_choices() {
        assert_eq!(question().options, ["Red", "Blue"]);
        assert_eq!(Question::read(&question().json()), Some(question()));
        for bad in [
            r#"{"question":"Go?","options":["Yes"]}"#,
            r#"{"question":" ","options":["a","b"]}"#,
            r#"{"question":"Go?"}"#,
            r#"{"question":"Go?","options":["1","2","3","4","5","6","7"]}"#,
        ] {
            assert!(Question::parse(bad.as_bytes()).is_err(), "{bad}");
        }
    }

    #[test]
    fn only_the_answer_to_this_question_counts() {
        let root = std::env::temp_dir().join(format!("eve-ask-{}", next_id()));
        std::fs::create_dir_all(&root).expect("root");
        let channel = Channel {
            root: root.clone(),
            session: "chat".to_string(),
        };
        let say = |token: &str, text: &str| {
            inbox::append_ui_answer(
                &root.join(inbox::UI_ANSWER_FILE),
                &InboxMessage {
                    token: token.to_string(),
                    session: "chat".to_string(),
                    text: text.to_string(),
                },
            )
            .expect("answers");
        };
        say("ask-old", "Green");
        let mut answered = false;
        let answer = wait(&channel, &question(), Duration::from_secs(20), &mut || {
            if !answered {
                if let Ok((asked, _)) = inbox::read_ui_from(&root.join(inbox::UI_FILE), 0) {
                    if let Some(asked) = asked.first() {
                        assert!(asked.text.starts_with("choose\n"));
                        say("ask-other", "Green");
                        say(&asked.token, "Blue\n");
                        answered = true;
                    }
                }
            }
            false
        });
        assert_eq!(answer.expect("answered"), "The user answered: Blue");
        let late = wait(&channel, &question(), Duration::ZERO, &mut || false);
        assert!(late.expect_err("nobody").contains("has not answered"));
        let stopped = wait(&channel, &question(), Duration::from_secs(9), &mut || true);
        assert_eq!(stopped.expect_err("stopped"), "cancelled");
        let _ = std::fs::remove_dir_all(&root);
    }
}
