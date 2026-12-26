//! Making room when a conversation is longer than its model takes.
//!
//! Eve estimates what fits from the model's published window, or from its
//! name when there is none. An endpoint can still answer that a request is
//! too long: a proxy with a smaller window, a model Eve does not know. That
//! answer costs nothing and says what the estimate got wrong, so the turn
//! makes room and asks again, and the session remembers the size.

use std::path::Path;

use eve_provider::{ChatMessage, ChatRole, ProviderError, ToolDef};

use crate::turn::{check_history_request, request_bytes};

/// How often one request may be made smaller before the refusal stands.
pub(crate) const MAX_SHRINKS: u32 = 4;
const LEARNED: &str = "context-limit.cache";
/// The smallest piece of a tool output worth keeping.
const MIN_OUTPUT: usize = 2 << 10;

/// Whether a provider refused a request for its length.
pub(crate) fn is_too_long(error: &ProviderError) -> bool {
    let ProviderError::Status { code, head } = error else {
        return false;
    };
    if !matches!(code, 400 | 413 | 422) {
        return false;
    }
    let head = head.to_ascii_lowercase();
    [
        "context length",
        "context_length",
        "context window",
        "context size",
        "maximum context",
        "prompt is too long",
        "prompt too long",
        "input is too long",
        "too many tokens",
        "maximum number of tokens",
        "maximum prompt length",
        "reduce the length",
    ]
    .iter()
    .any(|words| head.contains(words))
}

/// Makes a conversation fit `budget`, losing the least useful parts first:
/// old reasoning, old tool outputs, whole earlier exchanges, and at last
/// the middle of long recent outputs. The user's current request always
/// stays. Returns how many parts went; the result may still be too long.
pub(crate) fn make_room(
    history: &mut Vec<ChatMessage>,
    tools: &[ToolDef],
    budget: usize,
    model: &str,
) -> usize {
    let fits =
        |history: &[ChatMessage], budget| check_history_request(history, tools, budget).is_ok();
    let mut gone = crate::session::trim_chain_history(history, tools, budget);
    let target = budget / 4 * 3;
    if !fits(history, budget) {
        while !fits(history, target) {
            let Some((start, end)) = oldest_exchange(history) else {
                break;
            };
            history.drain(start..end);
            gone += 1;
        }
    }
    if !fits(history, budget) {
        // The account of a long chat, from before accounts had a limit.
        for message in history.iter_mut().filter(|m| {
            m.role == ChatRole::System && m.content.starts_with(crate::history::ACCOUNT_LEAD)
        }) {
            gone += usize::from(shorten(message, budget / 8));
        }
    }
    for share in [8, 16, 32] {
        if fits(history, budget) {
            break;
        }
        for message in history.iter_mut().filter(|m| m.role == ChatRole::Tool) {
            gone += usize::from(shorten(message, budget / share));
        }
    }
    if gone > 0 && eve_provider::thinking_is_tied_to_history(model) {
        for message in history {
            message.replay = None;
        }
    }
    gone
}

/// The first finished exchange that is not the last: from a user message to
/// the next one that follows a complete answer. A message the user added
/// while the model worked follows a tool result, so it starts no exchange,
/// and no tool call is ever parted from its result.
fn oldest_exchange(history: &[ChatMessage]) -> Option<(usize, usize)> {
    let start = history.iter().position(|m| m.role == ChatRole::User)?;
    let end = (start + 1..history.len()).find(|&at| {
        let before = &history[at - 1];
        history[at].role == ChatRole::User
            && before.role == ChatRole::Assistant
            && before.tool_calls.is_empty()
    })?;
    Some((start, end))
}

fn shorten(message: &mut ChatMessage, most: usize) -> bool {
    let most = most.max(MIN_OUTPUT);
    // A piece already cut to this size carries its own note.
    let long = message.content.len() > most + 200;
    if long {
        message.content = without_middle(&message.content, most);
    }
    long
}

fn without_middle(text: &str, most: usize) -> String {
    let (mut head, mut tail) = (most / 3 * 2, text.len() - most / 3);
    while !text.is_char_boundary(head) {
        head -= 1;
    }
    while !text.is_char_boundary(tail) {
        tail += 1;
    }
    format!(
        "{}\n[{} bytes left out to make room; read this part again if it matters]\n{}",
        &text[..head],
        tail - head,
        &text[tail..]
    )
}

/// The request size that worked, for the provider and model it was
/// learned on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Learned {
    pub(crate) provider: String,
    pub(crate) model: String,
    pub(crate) bytes: usize,
}

impl Learned {
    pub(crate) fn load(root: &Path) -> Option<Self> {
        let text = std::fs::read_to_string(root.join(LEARNED)).ok()?;
        let mut lines = text.lines();
        Some(Self {
            bytes: lines.next()?.parse().ok()?,
            provider: lines.next()?.to_string(),
            model: lines.next()?.to_string(),
        })
    }

    pub(crate) fn save(&self, root: &Path) -> std::io::Result<()> {
        let text = format!("{}\n{}\n{}\n", self.bytes, self.provider, self.model);
        crate::session::write_file_atomic(&root.join(LEARNED), text.as_bytes())
    }
}

/// Request bytes this provider and model may be sent: the estimate, or less
/// when it has already refused a request that long.
pub(crate) fn budget(learned: Option<&Learned>, provider: &str, model: &str) -> usize {
    let estimate = crate::session::input_budget(provider, model);
    match learned {
        Some(learned) if learned.provider == provider && learned.model == model => {
            estimate.min(learned.bytes)
        }
        _ => estimate,
    }
}

/// Shrinks a refused request. `None` when there is nothing left to drop;
/// otherwise the size the smaller request may be taken to have.
pub(crate) fn shrink(
    history: &mut Vec<ChatMessage>,
    tools: &[ToolDef],
    model: &str,
) -> Option<usize> {
    let before = request_bytes(history, tools);
    let target = before / 5 * 3;
    make_room(history, tools, target, model);
    let after = request_bytes(history, tools);
    (after < before).then_some(after.max(target))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(role: ChatRole, content: &str) -> ChatMessage {
        ChatMessage {
            role,
            content: content.to_string(),
            tool_call_id: None,
            tool_calls: Vec::new(),
            images: Vec::new(),
            replay: None,
        }
    }

    #[test]
    fn only_a_refusal_for_length_counts() {
        let refused = |code, head: &str| {
            is_too_long(&ProviderError::Status {
                code,
                head: head.to_string(),
            })
        };
        assert!(refused(
            400,
            "This model's maximum context length is 65536 tokens"
        ));
        assert!(refused(
            400,
            "prompt is too long: 210000 tokens > 200000 maximum"
        ));
        assert!(refused(
            400,
            "input token count exceeds the maximum number of tokens allowed"
        ));
        assert!(refused(413, "{'code':'context_length_exceeded'}"));
        assert!(!refused(400, "tools[3].name is too long"));
        assert!(!refused(429, "too many tokens per minute"));
        assert!(!is_too_long(&ProviderError::Timeout));
    }

    #[test]
    fn an_overgrown_account_and_many_outputs_still_fit() {
        let account = format!("{}{}", crate::history::ACCOUNT_LEAD, "a".repeat(30_000));
        let mut history = vec![
            message(ChatRole::System, &account),
            message(ChatRole::User, "the task"),
        ];
        for _ in 0..9 {
            history.push(message(ChatRole::Tool, &"b".repeat(9_000)));
        }
        assert!(make_room(&mut history, &[], 40_000, "m1") > 0);
        assert!(check_history_request(&history, &[], 40_000).is_ok());
        assert_eq!(history[1].content, "the task");
        assert_eq!(history.len(), 11, "no output loses its place");
    }

    #[test]
    fn earlier_exchanges_go_whole_and_the_current_request_stays() {
        let long = "x".repeat(10_000);
        let mut call = message(ChatRole::Assistant, "");
        call.tool_calls.push(eve_provider::WireToolCall {
            id: "c1".to_string(),
            name: "fs/read".to_string(),
            arguments: "{}".to_string(),
        });
        let mut history = vec![
            message(ChatRole::System, "the brief"),
            message(ChatRole::User, &long),
            message(ChatRole::Assistant, &long),
            message(ChatRole::User, "the task"),
            call,
            message(ChatRole::Tool, &"é".repeat(20_000)),
            message(ChatRole::User, "said while it worked"),
        ];
        assert!(make_room(&mut history, &[], 12_000, "m") > 0);
        assert!(check_history_request(&history, &[], 12_000).is_ok());
        let kept: Vec<&str> = history.iter().map(|m| m.content.as_str()).collect();
        assert_eq!(kept[..3], ["the brief", "the task", ""]);
        assert!(kept[3].contains("bytes left out to make room"));
        assert_eq!(kept[4], "said while it worked");
        assert_eq!(
            shrink(&mut vec![message(ChatRole::User, &long)], &[], "m"),
            None,
            "one long message cannot be made shorter"
        );
    }
}
