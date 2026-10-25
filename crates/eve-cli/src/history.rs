//! The conversation the model is given: the journal's own turns, with
//! the compaction summary standing in for the turns it covers.
//!
//! A worker that forgets its own decision is a worker that repeats it,
//! so the model is given the conversation so far rather than one line
//! at a time. The **journal** is the source: a session that restarts
//! gives the model the same conversation it had before, because the
//! conversation is what was written down.
//!
//! The compaction summary is part of that conversation. The summary the
//! model wrote stands for the turns it covers — it is the model's own
//! account of what was said, so the turns are not sent twice — and the
//! newest summary is the account, because it carries the one before it
//! forward.
//!
//! The bound is a **suffix**: the newest turns win, and an exchange is
//! admitted whole. Half an exchange is a conversation that starts in
//! the middle, and a model told the answer without the question
//! answers a question it was never asked.

use std::path::Path;

use eve_core::ids::SessionId;
use eve_provider::{ChatMessage, ChatRole};

/// One thing said in the conversation, and where it sits in the
/// journal.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Item {
    sequence: u64,
    role: ChatRole,
    text: String,
}

/// A compaction summary: the range of the journal it covers, what kind
/// of summary it is, and the prose that stands in for it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Summary {
    first: u64,
    last: u64,
    kind: eve_loop::SummaryKind,
    prose: String,
}

/// One exchange: the question, and the answers that followed it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Exchange {
    question: Option<Item>,
    answers: Vec<Item>,
}

impl Exchange {
    /// The provider messages one exchange is: the question, then the
    /// answers.
    fn messages(&self) -> Vec<ChatMessage> {
        let mut messages = Vec::new();
        if let Some(question) = &self.question {
            messages.push(ChatMessage {
                role: question.role,
                content: question.text.clone(),
                tool_call_id: None,
                tool_calls: Vec::new(),
            });
        }
        for answer in &self.answers {
            messages.push(ChatMessage {
                role: answer.role,
                content: answer.text.clone(),
                tool_call_id: None,
                tool_calls: Vec::new(),
            });
        }
        messages
    }
}

/// The summary a compaction payload carries: the range it covers, what
/// kind of summary it is, and the prose that stands in for it.
///
/// The payload is
/// `"<schema>\nfirst=<a> last=<b> branch=<id> bytes=<n> kind=<k>\n<prose>"`.
/// A header that does not parse is not a coverage claim: the summary
/// is skipped rather than guessed at, because a guess would drop
/// history the journal still holds.
fn parse_summary(text: &str) -> Option<Summary> {
    let body = text
        .strip_prefix(eve_loop::COMPACTION_SCHEMA)?
        .strip_prefix('\n')?;
    let (header, prose) = body.split_once('\n')?;
    let mut first = None;
    let mut last = None;
    let mut kind = None;
    for field in header.split(' ') {
        if let Some(value) = field.strip_prefix("first=") {
            first = value.parse::<u64>().ok();
        } else if let Some(value) = field.strip_prefix("last=") {
            last = value.parse::<u64>().ok();
        } else if let Some(value) = field.strip_prefix("kind=") {
            kind = Some(eve_loop::SummaryKind::from_word(value));
        }
    }
    Some(Summary {
        first: first?,
        last: last?,
        // A header with no kind is a ledger: the word did not exist
        // before accounts did, and a summary that predates the
        // distinction covered its history with a count and nothing else.
        kind: kind.unwrap_or(eve_loop::SummaryKind::Ledger),
        prose: prose.to_string(),
    })
}

/// Reads the conversation out of the journal.
///
/// Only what somebody said is read: the operator's lines, the
/// supervisor's steered lines (the operator's words as far as the
/// conversation is concerned), and the model's own answers. A call's
/// output belongs to the call's row, not to the conversation, and the
/// loop's own bookkeeping is not said by anybody.
fn read(root: &Path, session: &SessionId) -> (Vec<Item>, Vec<Summary>) {
    let mut items: Vec<Item> = Vec::new();
    let mut summaries: Vec<Summary> = Vec::new();
    let _ = eve_core::segments::replay_session_dir(&root.join("segments"), session, |item| {
        let eve_core::journal::ReplayItem::Record(record) = item else {
            return true;
        };
        let event = record.event();
        let sequence = event.sequence.get();
        match event.kind {
            eve_core::EventKind::Message => {
                // A message frame with a call id is that call's output;
                // one without is the assistant's text.
                if event.call.is_some() {
                    return true;
                }
                let text = String::from_utf8_lossy(&event.payload);
                items.push(Item {
                    sequence,
                    role: ChatRole::Assistant,
                    text: crate::session::strip_provider_envelope(&text),
                });
            }
            eve_core::EventKind::Custom => {
                let text = String::from_utf8_lossy(&event.payload);
                if let Some(note) = text
                    .strip_prefix(eve_loop::USER_NOTE_SCHEMA)
                    .and_then(|body| body.strip_prefix('\n'))
                {
                    items.push(Item {
                        sequence,
                        role: ChatRole::User,
                        text: note.to_string(),
                    });
                } else if let Some(body) = text
                    .strip_prefix(eve_loop::STEER_NOTE_SCHEMA)
                    .and_then(|body| body.strip_prefix('\n'))
                {
                    // The first line is the receipt token; the rest is
                    // the message.
                    let (_token, message) = body.split_once('\n').unwrap_or((body, ""));
                    items.push(Item {
                        sequence,
                        role: ChatRole::User,
                        text: message.to_string(),
                    });
                } else if let Some(summary) = parse_summary(&text) {
                    summaries.push(summary);
                }
            }
            _ => {}
        }
        true
    });
    (items, summaries)
}

/// The conversation's exchanges: a question and the answers that
/// followed it.
///
/// Two questions in a row are two exchanges: the second is not an
/// answer to the first, it is a new question.
fn group(items: Vec<Item>) -> Vec<Exchange> {
    let mut exchanges: Vec<Exchange> = Vec::new();
    for item in items {
        match item.role {
            ChatRole::User => exchanges.push(Exchange {
                question: Some(item),
                answers: Vec::new(),
            }),
            _ => match exchanges.last_mut() {
                Some(exchange) => exchange.answers.push(item),
                None => exchanges.push(Exchange {
                    question: None,
                    answers: vec![item],
                }),
            },
        }
    }
    exchanges
}

/// The conversation the model is given, read out of the journal.
///
/// The read and the bound are two steps because the room is not known
/// until the turn's own question is: this turn's question and the tool
/// schemas take their share of the model's window first, and what is
/// left is what the earlier turns may have.
#[derive(Debug, Clone, Default)]
pub struct Conversation {
    exchanges: Vec<Exchange>,
    account: Option<String>,
}

impl Conversation {
    /// Reads the conversation out of the journal.
    ///
    /// It is read *before* the turn's own note is journalled, so the
    /// model is not told the current request twice.
    pub fn read(root: &Path, session: &SessionId) -> Self {
        let (items, summaries) = read(root, session);
        // The newest account is the account: it carries the one before
        // it forward, so the older ones are coverage, not text. A
        // ledger is not an account — it says how much was elided and
        // nothing about what — so it neither stands in for the turns it
        // covers nor is sent.
        let account = summaries
            .iter()
            .rev()
            .find(|summary| summary.kind == eve_loop::SummaryKind::Account)
            .map(|summary| summary.prose.clone());
        let covered = |sequence: u64| {
            summaries
                .iter()
                .filter(|summary| summary.kind == eve_loop::SummaryKind::Account)
                .any(|summary| summary.first <= sequence && sequence <= summary.last)
        };
        let exchanges: Vec<Exchange> = group(items)
            .into_iter()
            .map(|exchange| Exchange {
                question: exchange
                    .question
                    .filter(|question| !covered(question.sequence)),
                answers: exchange
                    .answers
                    .into_iter()
                    .filter(|answer| !covered(answer.sequence))
                    .collect(),
            })
            .filter(|exchange| exchange.question.is_some() || !exchange.answers.is_empty())
            .collect();
        Self { exchanges, account }
    }

    /// The conversation, bounded to `room` wire bytes.
    ///
    /// The bound drops the oldest exchanges whole, and the summary is
    /// the floor: it is the account of what came before, so it is
    /// admitted first and before any turn.
    ///
    /// A conversation that fits in nothing is empty: the model is given
    /// this turn's question alone, which is what it was given before
    /// the history existed. The summary is not truncated to fit — a
    /// summary that says less than it means is not an account — so a
    /// summary that does not fit takes the conversation with it.
    pub fn bounded(&self, room: usize) -> Vec<ChatMessage> {
        let mut messages: Vec<ChatMessage> = Vec::new();
        if let Some(account) = &self.account {
            messages.push(ChatMessage {
                role: ChatRole::System,
                content: format!("Summary of the conversation so far:\n\n{account}"),
                tool_call_id: None,
                tool_calls: Vec::new(),
            });
        }
        let mut used = crate::turn::history_bytes(&messages);
        if used > room {
            // The account does not fit, so nothing does: the model is
            // given this turn's question alone rather than half an
            // account.
            return Vec::new();
        }
        let mut admitted: Vec<&Exchange> = Vec::new();
        for exchange in self.exchanges.iter().rev() {
            let bytes = crate::turn::history_bytes(&exchange.messages());
            if used.saturating_add(bytes) > room {
                // A suffix, not a prefix: the exchange that does not
                // fit is the end of the admission, and the older ones
                // are older still.
                break;
            }
            used = used.saturating_add(bytes);
            admitted.push(exchange);
        }
        admitted.reverse();
        for exchange in admitted {
            messages.extend(exchange.messages());
        }
        messages
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A summary's payload, in the shape the loop journals.
    fn summary_payload(first: u64, last: u64, prose: &str) -> String {
        format!(
            "{}\nfirst={first} last={last} branch=b bytes=10 kind=account\n{prose}",
            eve_loop::COMPACTION_SCHEMA
        )
    }

    #[test]
    fn a_summary_header_that_does_not_parse_is_not_a_coverage_claim() {
        assert_eq!(parse_summary("not a summary"), None);
        assert_eq!(
            parse_summary(&summary_payload(1, 2, "the account")),
            Some(Summary {
                first: 1,
                last: 2,
                kind: eve_loop::SummaryKind::Account,
                prose: "the account".to_string()
            })
        );
    }

    /// A summary that predates the account/ledger distinction is a
    /// ledger.
    ///
    /// The word did not exist before accounts did, and a summary from
    /// then covered its history with a count and nothing else — so it
    /// must not stand in for the turns it covers.
    #[test]
    fn a_summary_without_a_kind_is_a_ledger() {
        let payload = format!(
            "{}\nfirst=1 last=2 branch=b bytes=10\nthe account",
            eve_loop::COMPACTION_SCHEMA
        );
        assert_eq!(
            parse_summary(&payload).map(|summary| summary.kind),
            Some(eve_loop::SummaryKind::Ledger)
        );
    }

    #[test]
    fn two_questions_are_two_exchanges() {
        let items = vec![
            Item {
                sequence: 1,
                role: ChatRole::User,
                text: "first".to_string(),
            },
            Item {
                sequence: 2,
                role: ChatRole::User,
                text: "second".to_string(),
            },
        ];
        let exchanges = group(items);
        assert_eq!(exchanges.len(), 2, "the second is a new question");
        assert_eq!(
            exchanges[1].question.as_ref().map(|q| q.text.as_str()),
            Some("second")
        );
    }

    #[test]
    fn an_answer_without_a_question_is_still_an_exchange() {
        let items = vec![Item {
            sequence: 1,
            role: ChatRole::Assistant,
            text: "an answer first".to_string(),
        }];
        let exchanges = group(items);
        assert_eq!(exchanges.len(), 1);
        assert!(exchanges[0].question.is_none());
        assert_eq!(exchanges[0].answers.len(), 1);
    }
}
