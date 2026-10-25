//! The conversation the model is given: the turns before this one.
//!
//! A worker that forgets its own decision is a worker that repeats it,
//! so the model is given the conversation so far rather than one line
//! at a time. The history is the transcript's own text — what the
//! operator said and what the model said back, in the order they said
//! it — and not the journal's frames: Eve's own notices (tool rows,
//! system lines) are not part of the conversation and are not sent.
//!
//! The history is a **bounded suffix** of the exchanges. The newest
//! exchanges win, and an exchange that does not fit is dropped whole:
//! half an exchange is a conversation that starts in the middle, and a
//! model told the answer without the question answers a question it was
//! never asked.

use eve_frontend::view::{ChatLine, Role};
use eve_provider::{ChatMessage, ChatRole};

/// One exchange: what the operator said, and what the model said back.
///
/// The operator's line is optional because a transcript can open with
/// the model's voice — a resumed session whose first journaled frame
/// is an answer — and an exchange without a question is still
/// something the model said.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Exchange {
    user: Option<String>,
    answers: Vec<String>,
}

/// The exchanges a transcript holds, oldest-first.
///
/// A user's line opens an exchange and the model's lines after it
/// answer it. Two user lines in a row are two exchanges: the second is
/// not an answer to the first, it is a new question.
fn exchanges(lines: &[ChatLine]) -> Vec<Exchange> {
    let mut exchanges: Vec<Exchange> = Vec::new();
    for line in lines {
        match line.role {
            Role::User => exchanges.push(Exchange {
                user: Some(line.text.clone()),
                answers: Vec::new(),
            }),
            Role::Assistant => match exchanges.last_mut() {
                Some(exchange) => exchange.answers.push(line.text.clone()),
                None => exchanges.push(Exchange {
                    user: None,
                    answers: vec![line.text.clone()],
                }),
            },
            // Eve's own lines: tool rows and notices. They are the
            // transcript's bookkeeping, not something anybody said to
            // the model.
            Role::System | Role::Call => {}
        }
    }
    exchanges
}

/// The provider messages one exchange is: the question, then the
/// answers.
fn messages(exchange: &Exchange) -> Vec<ChatMessage> {
    let mut messages = Vec::new();
    if let Some(user) = &exchange.user {
        messages.push(ChatMessage {
            role: ChatRole::User,
            content: user.clone(),
            tool_call_id: None,
            tool_calls: Vec::new(),
        });
    }
    for answer in &exchange.answers {
        messages.push(ChatMessage {
            role: ChatRole::Assistant,
            content: answer.clone(),
            tool_call_id: None,
            tool_calls: Vec::new(),
        });
    }
    messages
}

/// The conversation the model is given, bounded to `max_bytes` wire
/// bytes.
///
/// The bound is counted the way the request is: the escaped length of
/// every text that goes on the wire, which is what the provider's
/// window is spent on. An exchange is admitted whole or not at all,
/// and the newest exchange that fits is the last one admitted — so the
/// conversation the model sees ends at its most recent turn rather
/// than in the middle of an old one.
///
/// A conversation that fits in nothing is empty: the model is given
/// this turn's request alone, which is what it was given before.
pub fn conversation(lines: &[ChatLine], max_bytes: usize) -> Vec<ChatMessage> {
    let mut admitted: Vec<Vec<ChatMessage>> = Vec::new();
    let mut used = 0usize;
    for exchange in exchanges(lines).iter().rev() {
        let messages = messages(exchange);
        let bytes = crate::turn::history_bytes(&messages);
        if used.saturating_add(bytes) > max_bytes {
            // A suffix, not a prefix: the exchange that does not fit is
            // the end of the admission, and the older ones are older
            // still.
            break;
        }
        used = used.saturating_add(bytes);
        admitted.push(messages);
    }
    admitted.reverse();
    admitted.into_iter().flatten().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(role: Role, text: &str) -> ChatLine {
        ChatLine {
            role,
            text: text.to_string(),
        }
    }

    /// The model is given the conversation, oldest-first.
    ///
    /// A worker that forgets its own decision is a worker that repeats
    /// it: the earlier turns are what the model is told.
    #[test]
    fn the_conversation_reaches_the_model_whole() {
        let lines = vec![
            line(Role::User, "what is in the repo?"),
            line(Role::Assistant, "three crates"),
            line(Role::User, "and the tests?"),
            line(Role::Assistant, "they pass"),
        ];
        let messages = conversation(&lines, 100_000);
        assert_eq!(
            messages
                .iter()
                .map(|message| (message.role, message.content.as_str()))
                .collect::<Vec<_>>(),
            vec![
                (ChatRole::User, "what is in the repo?"),
                (ChatRole::Assistant, "three crates"),
                (ChatRole::User, "and the tests?"),
                (ChatRole::Assistant, "they pass"),
            ],
            "the conversation reaches the model in the order it happened"
        );
    }

    /// The newest turns win when the conversation does not fit.
    ///
    /// The bound drops the oldest exchanges whole: half an exchange is
    /// a conversation that starts in the middle.
    #[test]
    fn the_conversation_is_a_bounded_suffix() {
        let lines = vec![
            line(Role::User, "the oldest question"),
            line(Role::Assistant, "the oldest answer"),
            line(Role::User, "the middle question"),
            line(Role::Assistant, "the middle answer"),
            line(Role::User, "the newest question"),
            line(Role::Assistant, "the newest answer"),
        ];
        // Room for the two newest exchanges, not three: the bound is
        // measured the way the request is, so the fixture asks for a
        // byte count it controls.
        let newest_two = conversation(&lines[2..], 100_000);
        let room = crate::turn::history_bytes(&newest_two);
        let bounded = conversation(&lines, room);
        assert_eq!(
            bounded.len(),
            newest_two.len(),
            "the room two exchanges take holds exactly two"
        );
        assert_eq!(
            bounded.last().map(|message| message.content.as_str()),
            Some("the newest answer"),
            "and the newest exchange is the one that is kept"
        );
        assert!(
            !bounded
                .iter()
                .any(|message| message.content == "the oldest question"),
            "the oldest exchange is the one that goes"
        );
        assert!(
            bounded
                .iter()
                .any(|message| message.content == "the middle question"),
            "and the exchange next to it is kept: {bounded:?}"
        );
    }

    /// Eve's own lines are not part of the conversation.
    ///
    /// A tool row and a system notice are the transcript's
    /// bookkeeping; a model told them would read them as something
    /// the operator said.
    #[test]
    fn eve_s_own_lines_are_not_sent_to_the_model() {
        let lines = vec![
            line(Role::User, "run the tests"),
            line(Role::Call, "bash/run  cargo test"),
            line(Role::System, "included @README.md (10 byte(s))"),
            line(Role::Assistant, "they pass"),
        ];
        let messages = conversation(&lines, 100_000);
        assert_eq!(
            messages
                .iter()
                .map(|message| message.content.as_str())
                .collect::<Vec<_>>(),
            vec!["run the tests", "they pass"],
            "only what somebody said is sent"
        );
    }

    /// A conversation that fits in nothing is empty.
    ///
    /// The model is given this turn's request alone, which is what it
    /// was given before the history existed.
    #[test]
    fn a_conversation_that_fits_in_nothing_is_empty() {
        let lines = vec![
            line(Role::User, "a question"),
            line(Role::Assistant, "an answer"),
        ];
        assert!(
            conversation(&lines, 0).is_empty(),
            "a bound of zero admits nothing"
        );
    }

    /// A transcript that opens with the model's voice is still sent.
    ///
    /// A resumed session can replay an answer before any question, and
    /// dropping it would make the conversation the model sees differ
    /// from the one the operator read.
    #[test]
    fn an_answer_without_a_question_is_still_sent() {
        let lines = vec![line(Role::Assistant, "an answer first")];
        let messages = conversation(&lines, 100_000);
        assert_eq!(messages.len(), 1, "the answer is kept: {messages:?}");
        assert_eq!(messages[0].role, ChatRole::Assistant);
        assert_eq!(messages[0].content, "an answer first");
    }
}
