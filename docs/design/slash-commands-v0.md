# Slash commands (EVE-56)

`/` lines in the TUI dispatch to session commands; anything else
submits a turn. All five commands run through `handle_key`, the
same function the fullscreen loop forwards keystrokes to — tests
type char-by-char plus Enter with a no-op painter, so the tested
path and the shipped path are one function.

## Commands

- `/` alone lists the commands. Unknown `/words` fail loudly in
  the error banner and journal nothing.
- `/model [id]` — no args: current model plus cached catalog ids.
  With an id: switches the live provider's model for subsequent
  turns. Against a non-empty cached catalog the id must be listed
  (refused otherwise, model unchanged); with no cached catalog any
  non-empty id is accepted as unverified. The switch journals a
  `switched model <from> -> <to>` turn of its own (shown back
  verbatim, so view and journal converge), and the next turn's
  provider call carries the new id — proven twice: the request
  body names it, and the usage record bills it (`eve usage`
  shows it). Without a live provider it names `eve login`.
- `/compact` — runs one compaction pass now (same mechanism as the
  per-turn pass) and reports summaries journaled, hook failures, or
  nothing-eligible. Chat configures a factual policy: a coverage
  ledger (event/byte counts), never model prose; original frames
  stay journaled.
- `/resume` — rebuilds the view from the journaled transcript:
  assistant turns plus compaction summaries (turn markers skipped
  as bookkeeping, usage frames skipped as billing). Reports counts.
  User lines are view-local — the journal never recorded them
  (EVE-67 scope) — and the notice says so.
- `/diff` — view-vs-journal divergence over assistant text in
  order: counts plus the first divergent excerpts (bounded).
  Converged after `/resume`; divergent after `/undo`.
- `/undo` — reverts the view to before the last user line.
  View-only by design: the journal is append-only truth, so the
  notice names `/resume` (restore) and `/diff` (show the gap).

## Boundaries

- Slash lines never submit turns and never journal text of their own.
- `/compact` summaries cover history for context selection; they do
  not delete or replace journaled frames.
- Journaling user lines (so `/resume` restores both sides) and
  mid-session model switching with catalog refresh are EVE-67 and
  EVE-60 scope respectively.
