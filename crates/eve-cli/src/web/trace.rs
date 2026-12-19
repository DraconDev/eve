//! Recent prompt turns, reduced from journal facts only. Approval records
//! have no call id, so retain sequence rather than guessing a join.
use super::{json_string as quote, poll_session, Failure, Host, Params};
use eve_core::{journal::ReplayItem, EventEnvelope, EventKind};
use eve_loop::{RunFact, SessionPhase};
use std::collections::VecDeque;

const TURNS: usize = 16;
const FACT_BYTES: usize = 48 * 1024;

struct Turn {
    sequence: u64,
    prompt: String,
    outcome: Option<SessionPhase>,
    facts: Vec<String>,
    bytes: usize,
    truncated: bool,
}

impl Turn {
    fn push(&mut self, seq: u64, fields: String) {
        let fact = format!(r#"{{"sequence":{seq},{fields}}}"#);
        if self.bytes + fact.len() > FACT_BYTES || self.facts.len() >= 128 {
            self.truncated = true;
            return;
        }
        self.bytes += fact.len();
        self.facts.push(fact);
    }

    fn json(self) -> String {
        let outcome = self
            .outcome
            .map_or_else(|| "null".into(), |p| quote(p.tag()));
        format!(
            r#"{{"sequence":{},"prompt":{},"outcome":{outcome},"facts":[{}],"truncated":{}}}"#,
            self.sequence,
            quote(&self.prompt),
            self.facts.join(","),
            self.truncated
        )
    }
}

fn custom(event: &EventEnvelope) -> Option<(&str, &str)> {
    if event.kind != EventKind::Custom || event.plugin.as_ref()?.as_str() != eve_loop::LOOP_PLUGIN {
        return None;
    }
    std::str::from_utf8(&event.payload).ok()?.split_once('\n')
}

fn fact(event: &EventEnvelope) -> Option<String> {
    if matches!(event.kind, EventKind::CallAdmitted | EventKind::CallSettled) {
        let call = quote(event.call.as_ref()?.as_str());
        let text = std::str::from_utf8(&event.payload).ok()?;
        if event.kind == EventKind::CallSettled {
            return Some(format!(
                r#""kind":"settled","call":{call},"outcome":{}"#,
                quote(text)
            ));
        }
        let text = text.strip_prefix("tool=")?;
        let (tool, args) = text.split_once('\n').unwrap_or((text, ""));
        return Some(format!(
            r#""kind":"tool","call":{call},"tool":{},"arguments":{}"#,
            quote(tool),
            quote(args)
        ));
    }
    let (schema, body) = custom(event)?;
    match schema {
        eve_loop::TURN_PROVIDER_SCHEMA => {
            let data = eve_provider::parse_json(body.as_bytes()).ok()?;
            Some(format!(
                r#""kind":"provider","provider":{},"model":{}"#,
                quote(data.get("provider")?.as_str()?),
                quote(data.get("model")?.as_str()?)
            ))
        }
        eve_loop::RUN_FACT_SCHEMA => match RunFact::parse(body)? {
            RunFact::Approval {
                tool,
                scope,
                decision,
                detail,
            } => Some(format!(
                r#""kind":"approval","tool":{},"scope":{},"decision":{},"detail":{}"#,
                quote(&tool),
                quote(&scope),
                quote(&decision),
                quote(&detail)
            )),
            RunFact::Call { .. } => None,
        },
        eve_loop::EDIT_RECEIPT_SCHEMA => {
            let edit = crate::recovery::EditReceipt::decode(body.as_bytes())?;
            // Hunk coordinates are relative to the captured context, not the file.
            // The renderer normalizes line endings; never call such a change empty.
            let diff = if edit.before.lines().eq(edit.after.lines()) {
                "Line endings changed".to_string()
            } else {
                eve_frontend::view::render_unified_diff(&edit.path, &edit.before, &edit.after)
            };
            Some(format!(
                r#""kind":"edit","call":{},"path":{},"before":{},"after":{},"context_diff":{}"#,
                quote(&edit.call),
                quote(&edit.path),
                quote(&edit.before),
                quote(&edit.after),
                quote(&diff)
            ))
        }
        _ => None,
    }
}

pub(super) fn read(host: &Host, params: &Params) -> Result<String, Failure> {
    let (path, id) = poll_session(host, params)?;
    let mut turns = VecDeque::<Turn>::new();
    let mut truncated = false;
    let mut active = false;
    let mut phase = None;
    eve_core::segments::replay_session_dir(&path.join("segments"), &id, |item| {
        let ReplayItem::Record(record) = item else {
            truncated = true;
            active = false;
            phase = None;
            return true;
        };
        let event = record.event();
        let sequence = event.sequence.get();
        let tagged = custom(event);
        if let Some(next) = tagged.and_then(|_| SessionPhase::parse_payload(&event.payload)) {
            // RUNNING precedes a prompt and also resumes a paused approval.
            if next == SessionPhase::Running && phase != Some(SessionPhase::WaitingForHuman) {
                active = false;
            }
            if let Some(turn) = turns.back_mut().filter(|_| active) {
                turn.outcome = Some(next);
            }
            if matches!(next, SessionPhase::Done | SessionPhase::Failed) {
                active = false;
                phase = None;
            } else {
                phase = Some(next);
            }
        } else if let Some((eve_loop::USER_NOTE_SCHEMA, text)) = tagged {
            if turns.len() == TURNS {
                turns.pop_front();
                truncated = true;
            }
            let prompt = &text[..text.floor_char_boundary(2048)];
            turns.push_back(Turn {
                sequence,
                prompt: prompt.into(),
                outcome: phase,
                facts: Vec::new(),
                bytes: 0,
                truncated: prompt.len() != text.len(),
            });
            active = true;
        } else if let Some(turn) = turns.back_mut().filter(|_| active) {
            if event.payload.len() > 64 * 1024 && !matches!(event.kind, EventKind::Message) {
                turn.truncated = true;
            } else if let Some(fields) = fact(event) {
                turn.push(sequence, fields);
            }
        }
        true
    })
    .map_err(|e| match e {
        eve_core::writer::WriterError::Journal(
            eve_core::journal::JournalError::RecoveryPending,
        ) => (503, "Waiting for journal recovery"),
        _ => (500, "Cannot read journal"),
    })?;
    let rows = turns
        .into_iter()
        .map(Turn::json)
        .collect::<Vec<_>>()
        .join(",");
    Ok(format!(r#"{{"turns":[{rows}],"truncated":{truncated}}}"#))
}
