# Subagents and fresh-context review (v0)

Status: implemented in `eve-subagents` for EVE-63. This is a host-side
session-orchestration contract, not a process sandbox or a provider adapter.
The host supplies the child runtime and reviewer; the coordinator supplies
fresh context, bounds, and durable lifecycle records.

## Begin, settle, abandon

`spawn` is the single-child case and stays exactly that: one `Spawned`
fact, one terminal. It is now written as two steps the host can also take
separately, which is what a parent running several children at once needs:

- `begin(child_dir, request)` validates the request, journals `Spawned`,
  opens the child journal, and journals `ChildStarted`. It runs no child.
  The returned `ChildTicket` can only be finished by `settle` (a terminal)
  or `abandon` (a failure terminal), so a begun handoff is never left open.
- `settle(ticket, runtime)` pulls the runtime's events, enforces every
  bound, and journals the terminal in both journals.
- `abandon(ticket, error)` writes the failure terminal for a child whose
  runtime never started.

The parent that fans children out records every spawn before it runs any
of them; see [`subagent-fanout-v0.md`](subagent-fanout-v0.md).

## Contract

A parent opens a `HandoffJournal` and wraps it in a
`HandoffCoordinator`. `spawn(child_dir, request, spawner)` performs these
steps in order:

1. Validate that the child has a different session identity, that task plus
   explicit context fit the request budget, and that the review prompt fits
   its cap.
2. Commit a `Spawned` record to the parent journal before invoking a child.
3. Open a separate child journal and commit `ChildStarted`, including the
   parent identity. A child never receives the parent's journal or transcript
   through the API.
4. Pass only `FreshContext { task, context }` and the immutable
   `HandoffBudget` to `ChildSpawner`.
5. Pull child events one at a time. The coordinator, not the runner, counts
   output bytes, completed turns, tool calls, and stream events. Crossing any
   bound records `Failed` in both journals and returns an error.
6. On `Complete`, commit the bounded output, summary, and measured counters as
   `ChildCompleted` in both journals.

The supported bounds are:

- combined task/context input: 64 KiB hard cap;
- output plus terminal summary: 96 KiB hard cap, configurable lower per
  handoff;
- completed turns, tool-call events, and stream events: explicit per-handoff
  counters; and
- review summary: explicit per-handoff byte bound (with a 96 KiB hard cap).

There is no implicit wall-clock or process containment claim. A host that
uses a blocking runtime must add its own cancellation/deadline mechanism and
place it in the same sandbox/trust class as other tool execution.

## Fresh review

`review(result, reviewer)` commits `ReviewStarted`, then constructs a new
`FreshReviewContext` containing only the child identity, task, bounded output,
child summary, and explicit review prompt. The context has no parent journal,
parent transcript, or mutable coordinator handle. The host should construct a
new reviewer instance for each call. A successful decision is committed as
`ReviewCompleted`; reviewer failure is committed as `Failed(stage=review)`.

Review is advisory until its durable `ReviewCompleted` record is present. A
crash before that record leaves the earlier child result intact and a replay
can show that review is incomplete.

## Durable wire form

All lifecycle facts are `EventKind::Custom` envelopes with plugin
`eve-subagents` and schema `eve/subagent-handoff-v0`. The body is a versioned,
space-delimited field record; identifiers and byte fields are hex encoded so
spaces, newlines, NUL bytes, and delimiter characters cannot alter parsing.
Records are committed individually and replayed in sequence order. Unknown or
malformed records from this plugin fail review rather than being silently
skipped. `read_records(dir, session)` is the same decode over
`eve_core::segments::replay_session_dir`: it is the lock-free read a host
uses to project a journal (the workbench's worker view) without taking the
writer's session lock, so a reader is never told "busy" by the one journal
it exists to report on.

The crate also exposes registry metadata for host approval catalogs:
`subagent/spawn` and `subagent/review`. These descriptors do not create a
runner; execution remains parent-owned and therefore testable with a fresh
runtime/reviewer implementation. A shipped fan-out parent does not stage
that manifest, so neither descriptor is model-callable in a session that
has not staged it.
