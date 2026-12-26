//! The compaction summary, written by the model.
//!
//! A summary that counts bytes is a receipt, not an account: it says how
//! much was elided and nothing about what was said. The model that
//! will read the summary back is the one that can write it, so the
//! summary is the model's own words — the goal, the constraints, what
//! was done, what was decided, what comes next and what the model
//! cannot know from the repository.
//!
//! The summary is written against a **fixed template** (the six
//! headings below). A summary that names all six is one a model can act
//! on; a free-form paragraph is one it has to interpret.
//!
//! Failure is ordinary. The loop counts it and continues, and the
//! journal keeps every original frame, so a summary that could not be
//! written costs the session its summary and nothing else.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use eve_core::context::ContextEvent;
use eve_provider::{CancelFlag, ChatMessage, ChatRequest, ChatRole, Chunk, ThinkingLevel};

use crate::session::LiveProvider;

/// The headings the summary is written in.
///
/// The order is fixed: the goal, then the constraints, then what
/// happened, then what was decided, then what comes next, then what
/// the model cannot look up.
const TEMPLATE: &str = "\
## Goal
[the task the conversation is about]

## Constraints & Preferences
[the rules the work is under]

## Progress
[what has been done, and what came back]

## Key Decisions
[the decisions that were made, and why]

## Next Steps
[what the next turn should do]

## Critical Context
[what the next turn cannot know from the repository]";

/// The room the summary call keeps for the template and the account it
/// folds in.
///
/// The summary is a model call like any other: the history it reads
/// and the account so far share the model's window, and the account so
/// far is the bigger of the two.
const SUMMARY_RESERVE_BYTES: u64 = 32 << 10;

/// The longest account kept, whatever the model's window.
const ACCOUNT_MAX_BYTES: usize = 16 << 10;

/// How long the account may be for a window of `budget` bytes.
///
/// Every compaction folds the account so far into the next one. Without a
/// limit it only grows, until it fills the window it was meant to clear.
fn account_cap(budget: usize) -> usize {
    (budget / 8).clamp(2 << 10, ACCOUNT_MAX_BYTES)
}

/// Holds an account to its limit when the model wrote past it. Whole lines
/// leave from the middle: the goal and the rules come first, what the model
/// cannot look up comes last.
fn hold_to(text: &str, cap: usize) -> String {
    if text.len() <= cap {
        return text.to_string();
    }
    let mut head = cap / 3 * 2;
    while !text.is_char_boundary(head) {
        head -= 1;
    }
    let mut tail = text.len() - cap / 4;
    while !text.is_char_boundary(tail) {
        tail += 1;
    }
    let head = text[..head].rfind('\n').unwrap_or(head);
    let tail = text[tail..].find('\n').map_or(tail, |at| tail + at + 1);
    format!(
        "{}\n[part of this summary was left out: it was too long]\n{}",
        &text[..head],
        &text[tail..]
    )
}

/// The compaction policy that spends the model on the summary.
///
/// The policy holds the session's live provider, so the summary is
/// written by the same model that reads it back. A session with no
/// provider has no model to write with: the policy fails closed, the
/// loop counts the failure, and the journal keeps every frame.
#[derive(Debug, Clone)]
pub struct ModelPolicy {
    live: Rc<RefCell<Option<LiveProvider>>>,
    root: PathBuf,
}

impl ModelPolicy {
    /// A policy that writes with the session's live provider, for the chat
    /// kept in `root`.
    pub fn new(live: Rc<RefCell<Option<LiveProvider>>>, root: &Path) -> Self {
        Self {
            live,
            root: root.to_path_buf(),
        }
    }

    /// The same limit the chat's own requests keep to. The note is read
    /// from the chat's folder each time, because it can be written after
    /// the policy was made.
    fn budget(&self, provider: &LiveProvider) -> usize {
        let learned = crate::room::Learned::load(&self.root);
        crate::room::budget(learned.as_ref(), &provider.name, &provider.model)
    }
}

/// What a summary says about a message it was written from only in part.
/// Eve adds it, so it does not depend on the model to admit it.
fn unread_part(covered: &[ContextEvent], detail: &[u8]) -> Option<String> {
    let bytes: u64 = covered.iter().map(|event| event.bytes).sum();
    let read = detail.len() as u64;
    (read < bytes).then(|| {
        format!("[Only the first {read} of {bytes} bytes of one very long message were read for this summary.]")
    })
}

/// The conversation the model is asked to summarise, one block per
/// event.
///
/// The loop hands the policy the covered payloads as one run of bytes
/// and the size of each event, so the run is split back into the
/// events it was made of. Only the last event can be short: the loop
/// truncates at the admission cap, and it truncates the tail.
fn transcript(covered: &[ContextEvent], detail: &[u8]) -> String {
    let mut out = String::new();
    let mut offset = 0usize;
    for event in covered {
        if offset >= detail.len() {
            break;
        }
        let take = (event.bytes as usize).min(detail.len() - offset);
        let payload = &detail[offset..offset + take];
        offset += take;
        let text = String::from_utf8_lossy(payload);
        let (who, body) = if let Some(note) = text
            .strip_prefix(eve_loop::USER_NOTE_SCHEMA)
            .and_then(|body| body.strip_prefix('\n'))
        {
            ("the operator", note.to_string())
        } else if let Some(body) = text
            .strip_prefix(eve_loop::STEER_NOTE_SCHEMA)
            .and_then(|body| body.strip_prefix('\n'))
        {
            // The first line is the receipt token; the rest is the
            // message.
            let (_token, message) = body.split_once('\n').unwrap_or((body, ""));
            ("a supervisor", message.to_string())
        } else {
            ("the session", text.to_string())
        };
        out.push_str(who);
        out.push_str(":\n");
        out.push_str(body.trim_end());
        out.push_str("\n\n");
    }
    out
}

/// The prompt the summary is written from.
fn prompt(covered: &[ContextEvent], detail: &[u8], previous: &[u8], cap: usize) -> String {
    let mut prompt = String::from("Summarise the conversation so far. Use this EXACT format:\n\n");
    prompt.push_str(TEMPLATE);
    // Asked for less than the limit, because models overshoot.
    prompt.push_str(&format!(
        "\n\nWrite at most {} words in all. Keep every rule, preference and fact the \
         operator gave, in their own words. Give finished work one line each, and leave \
         out what the files themselves can answer.",
        cap / 10
    ));
    prompt.push_str("\n\nThe conversation:\n\n");
    prompt.push_str(&transcript(covered, detail));
    if let Some(note) = unread_part(covered, detail) {
        prompt.push_str(&note);
        prompt.push_str("\n\n");
    }
    if !previous.is_empty() {
        prompt.push_str(
            "This is the summary so far. Fold it into the new summary: the new \
             summary replaces it. What the operator asked for, ruled or decided must \
             survive; shorten the rest to stay inside the limit.\n\n",
        );
        prompt.push_str(&String::from_utf8_lossy(previous));
        prompt.push_str("\n\n");
    }
    prompt
}

impl eve_loop::CompactPolicy for ModelPolicy {
    /// A session with no model to ask writes a ledger; a session with
    /// one writes an account.
    ///
    /// The distinction matters to whoever reads the summary back: an
    /// account stands in for the history it covers, and a ledger only
    /// says how much was elided, so the history it covers is still
    /// worth sending.
    fn kind(&self) -> eve_loop::SummaryKind {
        if self.live.borrow().is_some() {
            eve_loop::SummaryKind::Account
        } else {
            eve_loop::SummaryKind::Ledger
        }
    }

    /// The history the summary call may read.
    ///
    /// The summary is a model call, so the history it reads has to fit
    /// the model's window with the template and the account so far
    /// beside it. The policy knows the model it writes with, so the
    /// policy says how much it may read.
    ///
    /// A session with no model to ask reads nothing: a ledger records
    /// the coverage and nothing about what was said, so there is
    /// nothing to read.
    fn detail_cap(&self) -> Option<u64> {
        let provider = self.live.borrow().clone()?;
        let budget = self.budget(&provider) as u64;
        // A small window still leaves half of itself for reading.
        Some(budget - SUMMARY_RESERVE_BYTES.min(budget / 2))
    }

    fn summarize(
        &mut self,
        covered: &[ContextEvent],
        detail: &[u8],
        previous: &[u8],
    ) -> Result<eve_loop::SummaryOutcome, eve_loop::SummaryFailure> {
        let Some(mut provider) = self.live.borrow().clone() else {
            // No model to ask: the coverage is recorded and the payload
            // is elided. Nobody will read this conversation — there is
            // no model to read it — so a ledger is the honest summary.
            let bytes: u64 = covered.iter().map(|event| event.bytes).sum();
            let summary = format!(
                "factual coverage: {} event(s), {bytes} byte(s); payload detail elided with no model to ask",
                covered.len()
            )
            .into_bytes();
            return Ok(eve_loop::SummaryOutcome {
                summary,
                usage: None,
            });
        };
        let budget = self.budget(&provider);
        let cap = account_cap(budget);
        // The account so far may date from a model that takes more. It has
        // to fit the room `detail_cap` left, beside the template.
        let room = (budget / 4).min(SUMMARY_RESERVE_BYTES as usize / 4 * 3);
        let previous = hold_to(&String::from_utf8_lossy(previous), room);
        let request = ChatRequest {
            model: provider.model.clone(),
            messages: vec![ChatMessage {
                role: ChatRole::User,
                content: prompt(covered, detail, previous.as_bytes(), cap),
                tool_call_id: None,
                tool_calls: Vec::new(),
                images: Vec::new(),
                replay: None,
            }],
            tools: Vec::new(),
            // Summaries stay off: the account is a short write, not a
            // turn that earns a thinking budget.
            thinking: ThinkingLevel::Off,
        };
        let cancel = CancelFlag::new();
        let mut text = String::new();
        let mut usage = eve_provider::Usage::default();
        let mut usage_reported = false;
        let started = std::time::Instant::now();
        // The summary is written by the model that reads it back, so it
        // is written by the same provider the session is on — an
        // endpoint or a contributed plugin, whichever answers.
        crate::turn::TurnSource::stream(
            &mut provider.source,
            &request,
            &cancel,
            &mut |event: eve_provider::ProviderEvent| match event {
                eve_provider::ProviderEvent::Chunk(Chunk::Text(fragment)) => {
                    text.push_str(&fragment);
                }
                eve_provider::ProviderEvent::Chunk(Chunk::Usage(report)) => {
                    usage_reported = true;
                    crate::turn::accumulate_usage(&mut usage, report);
                }
                _ => {}
            },
        )
        .map_err(|error| {
            summary_stream_failure(&provider, &usage, usage_reported, started, error)
        })?;
        let summary = hold_to(text.trim(), cap);
        // The summary call billed like any round: its usage is returned
        // for the loop to journal, not dropped with the stream. No
        // usage chunk means no record — `None`, never a zeroed guess.
        // One `stream` call is one attempt; the retry loop lives in
        // `stream_turn`, which the summary path does not use.
        let billed = if usage_reported {
            Some(billed_call_usage(&provider, &usage, started))
        } else {
            None
        };
        if summary.is_empty() {
            return Err(eve_loop::SummaryFailure {
                reason: "the model wrote no summary".to_string(),
                usage: billed.map(Box::new),
            });
        }
        let summary = match unread_part(covered, detail) {
            Some(note) => format!("{summary}\n\n{note}"),
            None => summary,
        };
        Ok(eve_loop::SummaryOutcome {
            summary: summary.into_bytes(),
            usage: billed,
        })
    }
}

/// Converts one summary call's provider-reported counters into the
/// loop's ledger record, priced like any round.
fn billed_call_usage(
    provider: &LiveProvider,
    report: &eve_provider::Usage,
    started: std::time::Instant,
) -> eve_loop::CallUsage {
    let (cost_usd_micro, pricing_version) =
        crate::session::round_cost_micro(&provider.name, &provider.model, report);
    eve_loop::CallUsage {
        via: None,
        model: provider.model.clone(),
        prompt_tokens: report.prompt_tokens,
        completion_tokens: report.completion_tokens,
        total_tokens: report.total_tokens,
        cache_read_tokens: report.cache_read_tokens,
        cache_write_tokens: report.cache_write_tokens,
        cost_usd_micro,
        latency_ms: started.elapsed().as_millis() as u64,
        attempts: 1,
        pricing_version,
    }
}

/// Maps a failed summary stream to a failure that keeps the call's
/// billed usage. A refusal still billed its prompt, so the refusal's
/// usage — merged with any usage chunks the attempt streamed, like
/// the turn path — rides along for the loop to journal; every other
/// failure carries nothing. Usage chunks from a stream that died any
/// other way are partial by definition — the stream never sent its
/// final accounting — so they are dropped with it, exactly as the
/// turn path drops them.
fn summary_stream_failure(
    provider: &LiveProvider,
    usage: &eve_provider::Usage,
    usage_reported: bool,
    started: std::time::Instant,
    error: eve_provider::ProviderError,
) -> eve_loop::SummaryFailure {
    let reason = format!("the summary call failed: {error}");
    match error {
        eve_provider::ProviderError::Refused {
            usage: event_usage, ..
        } => {
            let merged = match (event_usage, usage_reported) {
                (Some(event), true) => Some(crate::turn::max_usage(event, *usage)),
                (Some(event), false) => Some(event),
                (None, true) => Some(*usage),
                (None, false) => None,
            };
            let billed = merged
                .as_ref()
                .map(|report| billed_call_usage(provider, report, started));
            eve_loop::SummaryFailure {
                reason,
                usage: billed.map(Box::new),
            }
        }
        _ => eve_loop::SummaryFailure {
            reason,
            usage: None,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eve_core::ids::BranchId;
    use eve_core::versioning::Sequence;
    use eve_loop::CompactPolicy;

    fn event(seq: u64, bytes: u64) -> ContextEvent {
        ContextEvent {
            sequence: Sequence::new(seq).expect("valid"),
            branch: BranchId::new("b").expect("valid"),
            bytes,
            protected: false,
        }
    }

    /// The prompt shows the conversation, not a byte count.
    ///
    /// A summary the model writes has to be written from what was said.
    #[test]
    fn the_prompt_shows_the_conversation_and_the_template() {
        let mut note = eve_loop::USER_NOTE_SCHEMA.as_bytes().to_vec();
        note.extend_from_slice(b"\nfix the failing test");
        let detail = note.clone();
        let covered = vec![event(1, note.len() as u64)];
        let prompt = prompt(&covered, &detail, b"", 8000);
        assert!(
            prompt.contains("## Key Decisions"),
            "the template is in the prompt: {prompt}"
        );
        assert!(
            prompt.contains("fix the failing test"),
            "the conversation is in the prompt: {prompt}"
        );
        assert!(
            prompt.contains("the operator:"),
            "and who said it: {prompt}"
        );
    }

    /// The summary so far is folded into the new one.
    ///
    /// Each pass covers only the slice that fell out this time, so
    /// without the earlier summary the account would describe one turn
    /// instead of the session.
    #[test]
    fn the_previous_summary_is_folded_in() {
        let prompt = prompt(&[], b"", b"## Goal\nship the thing", 8000);
        assert!(
            prompt.contains("## Goal\nship the thing"),
            "the earlier summary is in the prompt: {prompt}"
        );
    }

    /// A message read only in part is admitted, to the model and after it.
    #[test]
    fn a_message_read_in_part_says_so() {
        let covered = vec![event(1, 400)];
        let asked = prompt(&covered, b"zzzzz", b"", 8000);
        assert!(asked.contains("Only the first 5 of 400 bytes"), "{asked}");
        assert_eq!(unread_part(&[event(1, 5)], b"zzzzz"), None);
    }

    /// The account cannot grow past its limit, and says when it was cut.
    #[test]
    fn an_account_is_held_to_its_limit() {
        let asked = prompt(&[], b"", b"", 8000);
        assert!(asked.contains("at most 800 words"), "{asked}");
        assert_eq!(hold_to("## Goal\nship", 100), "## Goal\nship");
        let long = format!(
            "## Goal\nship\n{}## Critical Context\nthe key is in the safe",
            "- é step\n".repeat(2000)
        );
        let held = hold_to(&long, 3000);
        assert!(held.len() <= 3000, "{}", held.len());
        assert!(held.starts_with("## Goal\nship\n"));
        assert!(held.ends_with("the key is in the safe"));
        assert!(held.contains("left out: it was too long"));
        assert_eq!(account_cap(1 << 20), ACCOUNT_MAX_BYTES);
        assert_eq!(account_cap(40_000), 5000);
    }

    /// A session with no model to ask writes a ledger, not an account.
    ///
    /// The coverage is recorded and the payload is elided: nobody will
    /// read that conversation, because there is no model to read it.
    #[test]
    fn a_session_without_a_model_writes_a_ledger() {
        let mut policy = ModelPolicy::new(Rc::new(RefCell::new(None)), Path::new("."));
        assert_eq!(
            policy.kind(),
            eve_loop::SummaryKind::Ledger,
            "with no model to ask there is no account to write"
        );
        let outcome = policy
            .summarize(&[], b"", b"")
            .expect("a ledger is written");
        assert!(
            outcome.usage.is_none(),
            "a ledger made no call, so it bills nothing"
        );
        let text = String::from_utf8_lossy(&outcome.summary);
        assert!(
            text.contains("factual coverage"),
            "the ledger says what it is: {text}"
        );
    }
}
