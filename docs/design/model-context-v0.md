# The model's context v0 (G5)

## Goal

A worker that forgets its own decision is a worker that repeats it.
The model is given the **conversation so far**, not one line at a time:
the turns that came before this one, and then this turn's own question.

Before this, every turn's request carried exactly one message — the
operator's line, with the project docs Eve injects above it and the
branch note the session carries. The model saw no earlier turn at all,
so "what did we decide last time?" was a question no model could
answer from the request it was given.

## What the request is

A message array, oldest first:

1. **The account** (only when a compaction has happened): the summary
   the model wrote of the history it no longer sees, as a `system`
   message. It stands in for the turns it covers — see "The account"
   below.
2. **The conversation.** The journal's own turns as real provider
   messages: the operator's lines as `user`, the model's answers as
   `assistant`. The turns are *exchanges* — a question and the answers
   that followed it — and an exchange is admitted whole or not at all.
3. **This turn's question.** The operator's line with the project docs
   and the branch note above it, exactly as it was: a turn's own
   request does not change shape because the model now remembers.

The follow-up chain carries the same conversation. A follow-up round is
a request about the same conversation, so the chain's history is the
conversation, then this turn's question, then the assistant turn with
its wire calls, then one tool message per settled result
(`docs/design/model-followup-v0.md`, "History assembly" — that clause
said "the prior conversation" before this change and did not mean it).

## The source: the journal

The conversation is read from the **journal**, not from the transcript:
the operator's notes, the supervisor's steered notes, and the model's
own answers, in journal order.

The journal is the durable record, so a session that restarts gives the
model the same conversation it had before — the conversation is what was
written down, not a memory of the process that happened to be running.

The transcript is the *operator's* view of the same facts, and it keeps
more: tool rows, notices, the compaction notice. Those are not
something anybody said to the model, and they are not sent.

**One read per turn.** The journal is read once, before this turn's
own note is journalled, and the bound is applied afterwards — the bound
is not known until the turn's own question is, because the question and
the tool schemas take their share of the model's window first.

## The account

The **account** is the compaction summary, and it is the model's own
words.

- The summary is written **by the model**, against a fixed template
  (`crates/eve-cli/src/summary.rs`): the goal, the constraints and
  preferences, the progress, the key decisions, the next steps, and the
  critical context. A summary that names all six is one a model can act
  on.
- The summary **carries the earlier one forward**. Each compaction
  covers only the slice that fell out of the window this time, so
  without the earlier summary the account would describe one turn
  instead of the session. The loop recovers the journalled summary at
  attach, so a resumed session continues the account rather than
  restarting it.
- The turns the summary covers are **not sent again**. The summary is
  the model's account of them; sending both would say it twice.

The journal records what kind of summary it is, in the header's
`kind=` field:

- `kind=account` — the model's own words. The turns it covers are
  replaced by the account in the model's view.
- `kind=ledger` — a coverage record: how much was elided, not what was
  said. A **session with no model to ask** writes one, and a ledger
  never replaces anything — the turns it covers are still worth
  sending, because the ledger says nothing about them. A summary that
  predates the distinction is a ledger too: the word did not exist
  before accounts did.

A provider that *fails* is not a ledger's business. The policy fails
closed: the history stays intact, the coverage is not extended, and the
turns stay in the model's view.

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
  and a model told the answer without the question answers a question
  it was never asked.
- **A conversation that fits in nothing is empty.** The model is given
  this turn's question alone, which is what it was given before.
- **The account is the floor.** It is admitted before any turn, and it
  is not truncated to fit: a summary that says less than it means is
  not an account, so an account that does not fit takes the
  conversation with it.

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

## What the compaction budget still is

The compaction budget (`COMPACT_BUDGET_BYTES`) is still a fixed byte
count over the **journal**, not the model's real window. It decides
*when* the session summarizes; the model's window decides *how much* the
model is given. Making the first follow the second is what is left of
G5 (`docs/reviews/pi-gap-tasklist.md`).

## Tests

- `the_model_is_given_the_conversation` — the second request carries
  the first question and the first answer.
- `a_resumed_session_still_gives_the_model_its_history` — the reopened
  session's request carries the earlier exchange.
- `the_conversation_the_model_is_given_is_bounded` — a conversation that
  does not fit drops its oldest exchange whole, and the request still
  fits the model's window.
- `the_compaction_summary_is_written_by_the_model_and_reaches_it` —
  the summary is written by the model against the template, and the
  next turn is given it instead of the turn it covers.
- `crates/eve-loop/tests/compact.rs`:
  `the_previous_summary_is_handed_to_the_policy` and
  `a_resumed_policy_is_handed_the_journalled_summary` — the account
  carries forward, across a compaction and across a restart.
- `crates/eve-cli/src/history.rs`: the summary header that does not
  parse is not a coverage claim, and a summary without a kind is a
  ledger.

## What this does not change

- The journal. Nothing here writes to it beyond the summary the
  compaction already wrote: the conversation the model is given is read
  from what was already written down.
- The line surface's bytes. `eve chat`'s piped output is a contract and
  this change does not touch it.
- The compaction schedule. `COMPACT_BUDGET_BYTES` still decides when
  the session summarizes, and it is still a byte constant rather than
  the model's window.
