//! Whole-journal recall: one question, one request, the entire session.
//!
//! Every other reading of a long session in Eve trades history for
//! room. Compaction folds the older turns into a summary so the next
//! turn fits; `/find` greps the transcript with a literal matcher so
//! an answer never costs a token. Both are honest about their loss:
//! the summary covers a range and says which, and the search returns
//! lines with the sequences it matched.
//!
//! `eve recall` refuses to trade at all. It sends the **whole** journal
//! transcript — every operator note, every assistant message, every
//! tool output, in order, with the sequence numbers that `eve replay`
//! and `/find` print — in exactly one request, and answers one
//! question about all of it.
//!
//! That is the point, and it is also the constraint: the plan is
//! measured before anything is sent, and a transcript over the budget
//! is **refused**, never silently chunked, summarised, or retrieved
//! into. A recall that quietly dropped history would answer with the
//! same confidence as one that read it all, and the operator would
//! have no way to tell which they got. So the budget is a refusal
//! line, and the receipt says exactly what went to the model.
//!
//! The transcript is what `/find` reads, so a frame this module sends
//! is a frame `/find` can cite: an answer can be checked against the
//! journal at the sequence numbers it came from.

use std::io::Write;
use std::path::Path;

use eve_provider::{
    ChatMessage, ChatRequest, ChatRole, OpenAiAdapter, ProviderConfig, ThinkingLevel,
};

use crate::find::{collect_transcript, TranscriptLine};

/// The most transcript bytes one recall may send.
///
/// The ceiling is the product claim: a session that fits here is read
/// whole, and one that does not is refused with the measured size.
/// 8 MiB is roughly two million tokens of English — the scale of a
/// repository, not of a chat — and it is deliberately a *byte* bound,
/// so the refusal names a number the operator can compare against the
/// model's window without trusting a tokenizer Eve does not vendor.
pub const RECALL_BUDGET_BYTES: u64 = 8 << 20;

/// The bytes the wrapper around the transcript takes: the question,
/// the instructions, and the frame markers added around each line.
const WRAPPER_RESERVE_BYTES: u64 = 4 << 10;

/// The system prompt a recall sends.
///
/// It names the one rule that makes the answer checkable: cite the
/// sequence numbers, because the operator can read them back with
/// `/find` or `eve replay`.
pub const RECALL_SYSTEM: &str = "\
You are reading the complete, unabridged journal of one Eve session: \
every operator message, every assistant reply, and every tool call \
output, in order, each prefixed with its journal sequence number.

Answer the operator's question using only this journal. You have the \
whole session, so answer the cross-cutting question — the one that \
needs several moments together — rather than the last few frames.

Rules:
- Cite the sequence numbers your claims rest on, like `#42` or `#41-#47`.
- A sequence range in a citation is read from the journal by the \
  operator, so never cite a number the text does not support.
- When the journal does not contain the answer, say exactly that and \
  name what would have been needed. Never fill the gap from general \
  knowledge of how such projects usually look.
- Be specific: name the file, the command, the error text, and the \
  decision as the journal writes them.";

/// One prepared recall: the measured prompt and what it will cost.
#[derive(Debug, Clone)]
pub struct RecallPlan {
    /// Sequence numbers of the frames that will be sent.
    pub frames: Vec<u64>,
    /// The transcript bytes (not counting the wrapper).
    pub transcript_bytes: u64,
    /// The whole user message: instructions, transcript, question.
    pub message: String,
}

impl RecallPlan {
    /// What the operator is shown after an answer (or a dry run).
    ///
    /// Every number here is measured from the plan, never promised:
    /// the receipt is the evidence that the claim "one request, the
    /// whole session" held for this run.
    pub fn receipt(&self, provider: &str, model: &str) -> String {
        let span = match (self.frames.first(), self.frames.last()) {
            (Some(first), Some(last)) if first != last => format!("#{first}-#{last}"),
            (Some(only), _) => format!("#{only}"),
            _ => "none".to_string(),
        };
        format!(
            "recall · 1 request · {} frame(s) {span} · {} · no chunking, no retrieval, no summary · {provider}/{model}",
            self.frames.len(),
            human(self.transcript_bytes),
        )
    }
}

/// Measures the whole transcript of `root` for one question.
///
/// Fails when the journal cannot be read and **refuses** when the
/// transcript does not fit [`RECALL_BUDGET_BYTES`]. The refusal is the
/// contract: this command either reads everything or sends nothing.
pub fn plan(root: &Path, question: &str, budget: u64) -> Result<RecallPlan, String> {
    if !root.is_dir() {
        return Err(format!(
            "no session at {} — name the journal with --session-root (a chat keeps one in .eve-chat)",
            root.display()
        ));
    }
    let session = crate::session::live_session_id(root);
    let lines = collect_transcript(root, &session).map_err(|error| format!("journal: {error}"))?;
    if lines.is_empty() {
        return Err("the journal holds no conversation to recall".to_string());
    }
    let transcript_bytes: u64 = lines.iter().map(|line| line.text.len() as u64).sum();
    if transcript_bytes.saturating_add(WRAPPER_RESERVE_BYTES) > budget {
        return Err(format!(
            "refused: the whole transcript is {} KB and the budget is {} KB — \
             recall reads everything or sends nothing (raise --budget-kb, or use /compact \
             and ask the summary instead)",
            transcript_bytes / 1024,
            budget / 1024
        ));
    }
    let mut message = String::with_capacity(transcript_bytes as usize + 2048);
    for line in &lines {
        message.push_str(&frame(line));
    }
    message.push_str("\nQuestion: ");
    message.push_str(question.trim());
    message.push('\n');
    Ok(RecallPlan {
        frames: lines.iter().map(|line| line.seq).collect(),
        transcript_bytes,
        message,
    })
}

/// One journal frame as the model reads it.
///
/// The sequence number leads, because it is the citation the operator
/// can check: `/find` and `eve replay` print the same number for the
/// same frame.
fn frame(line: &TranscriptLine) -> String {
    let mut out = String::with_capacity(line.text.len() + 32);
    out.push_str(&format!("#{} {}\n", line.seq, line.role));
    out.push_str(line.text.trim_end());
    out.push_str("\n\n");
    out
}

/// The one request a recall makes.
///
/// Both surfaces build it here, so the shell and the slash command
/// cannot drift into asking different questions: a system prompt that
/// names the citation rule, and the whole measured transcript as one
/// user message. No tools — a recall answers, it does not act — and
/// thinking off, because the answer is a reading, not a turn.
pub fn request(plan: &RecallPlan, model: &str) -> ChatRequest {
    ChatRequest {
        model: model.to_string(),
        messages: vec![
            ChatMessage {
                role: ChatRole::System,
                content: RECALL_SYSTEM.to_string(),
                tool_calls: Vec::new(),
                tool_call_id: None,
                images: Vec::new(),
            },
            ChatMessage {
                role: ChatRole::User,
                content: plan.message.clone(),
                tool_calls: Vec::new(),
                tool_call_id: None,
                images: Vec::new(),
            },
        ],
        tools: Vec::new(),
        thinking: ThinkingLevel::Off,
    }
}

/// Prints the answer, or the measured refusal, and returns the exit code.
///
/// Kept out of [`crate::main`]'s arm so the argv layer stays a parser:
/// everything a recall decides is decided here, against a plan.
pub fn report(
    plan: &RecallPlan,
    provider: &str,
    model: &str,
    dry_run: bool,
    out: &mut impl Write,
    err: &mut impl Write,
) -> std::io::Result<()> {
    if dry_run {
        writeln!(
            out,
            "would send {} frame(s), {} KB, in one request to {provider}/{model}",
            plan.frames.len(),
            plan.transcript_bytes / 1024,
        )?;
        writeln!(out, "{}", plan.receipt(provider, model))?;
    }
    err.flush()?;
    Ok(())
}

/// Resolves the adapter for a provider from the stored credentials.
///
/// Recall never invents an endpoint: it uses the same credential store
/// and the same shape table as every other call, so a provider that
/// works in a session works here.
pub fn adapter(provider: &str) -> Result<OpenAiAdapter, String> {
    let path = eve_config::credentials::default_path().map_err(|error| error.to_string())?;
    let entries = eve_config::credentials::load_file(&path).map_err(|error| error.to_string())?;
    let creds = eve_config::credentials::resolve(&entries, provider)
        .map_err(|error| format!("{error} — run `eve login {provider}` first"))?;
    let url = if creds.base_url.trim().is_empty() {
        eve_provider::default_base_url(provider)
            .ok_or_else(|| format!("no base URL stored for {provider}"))?
            .to_string()
    } else {
        creds.base_url.trim().to_string()
    };
    OpenAiAdapter::with_shape(
        &ProviderConfig::new(&url, &creds.api_key, "recall"),
        eve_provider::shape_for_provider(provider),
    )
    .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(seq: u64, role: &str, text: &str) -> TranscriptLine {
        TranscriptLine {
            seq,
            role: role.to_string(),
            text: text.to_string(),
        }
    }

    #[test]
    fn a_frame_leads_with_the_sequence_a_reader_can_cite() {
        let rendered = frame(&line(42, "assistant", "the migration failed\n"));
        assert_eq!(rendered, "#42 assistant\nthe migration failed\n\n");
    }

    #[test]
    fn the_receipt_names_the_count_the_span_and_the_bytes() {
        let plan = RecallPlan {
            frames: vec![3, 7, 11],
            transcript_bytes: 4096,
            message: String::new(),
        };
        let receipt = plan.receipt("subq", "subq-savant-latest");
        assert!(receipt.contains("1 request"), "{receipt}");
        assert!(receipt.contains("3 frame(s)"), "{receipt}");
        assert!(receipt.contains("#3-#11"), "{receipt}");
        assert!(receipt.contains("4 KB"), "{receipt}");
        assert!(receipt.contains("no chunking"), "{receipt}");
        assert!(receipt.contains("subq"), "{receipt}");
    }

    #[test]
    fn one_frame_reads_as_one_number_not_a_range() {
        let plan = RecallPlan {
            frames: vec![9],
            transcript_bytes: 1,
            message: String::new(),
        };
        let receipt = plan.receipt("loopback", "m");
        assert!(receipt.contains("#9"), "{receipt}");
        assert!(!receipt.contains("#9-#9"), "{receipt}");
    }
}

/// The prompt the baseline asks for: the lossy machine, on purpose.
///
/// `--baseline summary` does what every harness without a giant window
/// does — compress first, answer second — so the two answers can be
/// compared on the same session and the same question. It is not a
/// straw man: it is the ordinary practice, and the compression target is
/// the ordinary one.
pub const SUMMARY_SYSTEM: &str = "\
Compress this session for another engineer who has to continue the work. \
Keep: the goal, the constraints, what was tried, what failed and why, \
the decisions made and the current state. Be dense and specific; name \
files, commands and error text. You are compressing, so a detail that \
does not obviously matter yet should be dropped.";

/// The instruction that keeps the baseline honest: the summary is the
/// only context it gets.
const BASELINE_SYSTEM: &str = "\
Answer the operator's question from the session summary below. The \
summary was written by compressing the session, so answer only what it \
supports and name any gap it leaves. Do not infer the missing frames.";

/// A recall's request built from an arbitrary context instead of the
/// journal — the baseline half of `--baseline summary`.
pub fn from_context(system: &str, context: &str, question: &str, model: &str) -> ChatRequest {
    ChatRequest {
        model: model.to_string(),
        messages: vec![
            ChatMessage {
                role: ChatRole::System,
                content: system.to_string(),
                tool_calls: Vec::new(),
                tool_call_id: None,
                images: Vec::new(),
            },
            ChatMessage {
                role: ChatRole::User,
                content: context.to_string(),
                tool_calls: Vec::new(),
                tool_call_id: None,
                images: Vec::new(),
            },
            ChatMessage {
                role: ChatRole::User,
                content: format!("Question: {}", question.trim()),
                tool_calls: Vec::new(),
                tool_call_id: None,
                images: Vec::new(),
            },
        ],
        tools: Vec::new(),
        thinking: ThinkingLevel::Off,
    }
}

/// The compression request: one message carrying the whole transcript.
pub fn summary_request(plan: &RecallPlan, model: &str) -> ChatRequest {
    from_context(
        SUMMARY_SYSTEM,
        &plan.message,
        "Compress this session.",
        model,
    )
}

/// The baseline's answer request: the summary, then the question.
pub fn baseline_request(summary: &str, question: &str, model: &str) -> ChatRequest {
    let context = format!("Session summary (compressed):\n\n{summary}");
    from_context(BASELINE_SYSTEM, &context, question, model)
}

/// A byte count the way an operator reads it.
///
/// A receipt is a claim about size, so "0 KB" for a small session would
/// be a claim the measurement does not support.
pub fn human(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{} KB", bytes / 1024)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

/// How much of the session the baseline kept, as a percentage.
///
/// The number the comparison exists for: the compressed context is what
/// the ordinary harness would have put in front of the model, and the
/// operator never sees how small it was.
pub fn kept_percent(transcript_bytes: u64, summary_bytes: u64) -> f64 {
    if transcript_bytes == 0 {
        return 0.0;
    }
    (summary_bytes as f64 / transcript_bytes as f64) * 100.0
}

#[cfg(test)]
mod human_tests {
    use super::human;

    #[test]
    fn a_receipt_never_rounds_a_real_session_to_zero() {
        assert_eq!(human(0), "0 B");
        assert_eq!(human(812), "812 B");
        assert_eq!(human(4096), "4 KB");
        assert_eq!(human(3_686_400), "3.5 MB");
    }
}
