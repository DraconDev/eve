# The model's context v0 (G5)

## Goal

A worker that forgets its own decision is a worker that repeats it.
The model is given the **conversation so far**, not one line at a time:
the exchanges that came before this turn, and then this turn's own
question.

Before this, every turn's request carried exactly one message — the
operator's line, with the project docs Eve injects above it and the
branch note the session carries. The model saw no earlier turn at all,
so "what did we decide last time?" was a question no model could
answer from the request it was given.

## What the request is

A message array, oldest first:

1. **The conversation so far.** The transcript's own text as real
   provider messages: the operator's lines as `user`, the model's
   answers as `assistant`. The turns are *exchanges* — a question and
   the answers that followed it — and an exchange is admitted whole or
   not at all.
2. **This turn's question.** The operator's line with the project docs
   and the branch note above it, exactly as it was: a turn's own
   request does not change shape because the model now remembers.

The follow-up chain carries the same conversation. A follow-up round is
a request about the same conversation, so the chain's history is the
conversation, then this turn's question, then the assistant turn with
its wire calls, then one tool message per settled result
(`docs/design/model-followup-v0.md`, "History assembly" — that clause
said "the prior conversation" before this change and did not mean it).

## What is not in it

**Eve's own lines.** Tool rows and system notices are the transcript's
bookkeeping, not something anybody said to the model; a model told
them would read them as the operator's words. Only the operator's lines
and the model's answers travel.

**The tool results of an earlier turn.** A live turn's results ride
that turn's own follow-up rounds, as the chain's tool messages. A
*later* turn gets the assistant's text about them, not the results
themselves. Carrying them would mean replaying the transcript's call
rows as provider tool messages, which is a larger change than this one
makes.

**The compaction summary.** The summary still does not reach the model:
`ContextBudget` still governs *when* the session summarizes, and the
summary it writes is a ledger of the journal's own facts
(`docs/design/context-budget-v0.md`). That is the other half of G5 and
it is not here.

## The bound

The per-model input ceiling (`turn::context_budget`) is the whole
budget for the request.

- **This turn's question and the tool schemas take their share first.**
  They are what the turn is about, and the schemas are re-sent on every
  round of a chain.
- **What is left is what the earlier turns may have.** The history is
  admitted **newest exchange first, whole**: an exchange that does not
  fit is dropped, and so is everything older. The conversation the model
  sees ends at its most recent turn rather than in the middle of an old
  one — half an exchange is a conversation that starts in the middle,
  and a model told the answer without the question answers a question it
  was never asked.
- **A conversation that fits in nothing is empty.** The model is given
  this turn's question alone, which is what it was given before.

The measure is the wire's: the escaped length of every text that goes
out, plus the tool schemas (`turn::history_bytes`, `turn::tools_bytes`).
It is the same measure the request is refused with, so the room left
for the history is the room the provider actually has.

The **selection policy** here is deliberately different from the
compaction budget's (`eve_core::context::ContextBudget::select`, whose
walk is an open decision recorded in `docs/design/context-budget-v0.md`):
that one packs backwards and can admit a hole, this one takes a suffix.
Both count what they drop, and neither is allowed to claim coverage it
does not have.

## The source

The **transcript**, which is the journal's own replay: a resumed
session rebuilds it from what it wrote down, and the model is given
that too. The conversation is therefore durable, not a memory of the
process that happened to be running.

The transcript's assistant text is what was actually streamed, including
a partially streamed answer from a turn that failed. That is the truth
of what was said, and the journal is where the rest of that turn's
fate is recorded.

## Tests

- `the_model_is_given_the_conversation` — the second request carries
  the first question and the first answer.
- `a_resumed_session_still_gives_the_model_its_history` — the reopened
  session's request carries the earlier exchange.
- `the_conversation_the_model_is_given_is_bounded` — a conversation that
  does not fit drops its oldest exchange whole, and the request still
  fits the model's window.
- `crates/eve-cli/src/history.rs`: the conversation reaches the model
  whole, is a bounded suffix, carries no line of Eve's own, is empty
  when nothing fits, and keeps an answer that had no question.

## What this does not change

- The journal. Nothing here writes to it: the conversation the model is
  given is read from what was already written down.
- The line surface's bytes. `eve chat`'s piped output is a contract and
  this change does not touch it.
- The compaction schedule. `COMPACT_BUDGET_BYTES` still decides when
  the session summarizes, and it is still a byte constant rather than
  the model's window (`docs/reviews/pi-gap-tasklist.md`).
