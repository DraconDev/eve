# Session-owned goal ledger (v0)

Status: implemented in `eve-goals` for R3 (roadmap Phase 3,
"session-owned goal/checkpoint workflows"). This is a host-side
orchestration contract over the existing journal substrate, not a
provider adapter or a sandbox. The session owns the ledger; the
ledger owns nothing shared.

## Contract

A session opens a `GoalLedger` rooted at `<session-root>/goals/`.
The ledger is a locked segment journal using the core envelope
types, so replay, recovery, and quota behavior are the substrate's,
unchanged. The live turn journal stays locked by the loop; goals
never contend with it.

`open(objective)` performs these steps in order:

1. Reject unless no goal is currently active: one active goal per
   session. A terminal `GoalCompleted`/`GoalBlocked` record must
   close the active goal before another opens.
2. Validate the objective against the byte bound and mint a
   `goal-` prefixed identity.
3. Commit `GoalOpened` before returning. No goal without a record.

`report(percent, current, next)` validates the active goal, bounds
every field, and commits `GoalProgress`. `complete()` and
`block(reason)` commit the terminal record; afterwards no goal is
active. Terminal records are final: reporting against a terminal
goal fails without journaling.

Progress records may name a checkpoint. The name is advisory: the
ledger checks only the name shape, never the snapshot's existence.
Checkpoint truth lives with the checkpoint store. There is one rule
for both sides — `eve_goals::valid_storable_name`, 1..=64 bytes of
`[A-Za-z0-9._+-]` — and `eve-cli`'s `/checkpoint` delegates to it, so
every name the store accepts is a name a goal can cite. (The two used
to disagree on `+`, and a checkpoint stored as `build+1` could not be
cited.)

## Bounds

- goal identity: `goal-` prefix plus 1..=64 shaped chars;
- objective: 1..=4096 bytes;
- progress `current`/`next`: each 0..=1024 bytes;
- percent: 0..=100;
- block reason: 1..=512 bytes;
- encoded record: one journal frame, hex-encoded text fields.

## Durable wire form

All lifecycle facts are `EventKind::Custom` envelopes with plugin
`eve-goals` and schema `eve/goal-ledger-v0`. The body is a
versioned, space-delimited field record; text fields are hex
encoded so spaces, newlines, NUL bytes, and delimiter characters
cannot alter parsing. Records commit individually and replay in
sequence order. Unknown or malformed records from this plugin fail
replay with a typed error rather than being silently skipped.

## Import and resume

Opening a ledger over an existing `goals/` dir replays it: the
active goal (if any) and its latest progress are reconstructed
exactly. This is the Pi-GLLA-shaped import — a resumed session
recovers its goal state from the journal, never from memory. A
crash before a record commits leaves the earlier state intact.

## Durable checkpoints

Named checkpoints persist under `<session-root>/checkpoints/`,
one directory per checkpoint name holding every segment file's
bytes verbatim. Writes are atomic (temp file with `create_new`
plus rename); restores keep the existing semantics (snapshot
files written back, postdating segment files removed, `*.lock`
sidecars untouched). Checkpoint directories load at session open
so `/restore` survives restarts. A checkpoint directory that
fails to read fails the restore loudly; the session itself still
opens.

## Approval surface

The crate exposes registry metadata for host approval catalogs:
`goal/open`, `goal/report`, `goal/complete`, `goal/block`. These
descriptors do not create a runner; execution remains
session-owned and therefore testable with a fresh ledger.

**No host registers them in v0.** The `/goal` command is the only
caller: `GoalLedger` is opened by the owning session and every
mutation goes through it, so the four `goal/*` names are an unused
public API, not a capability a model can call. Wiring them would mean
adding model-callable execution routing and a new approval surface —
a feature, deliberately out of scope here rather than a fix.

## Non-goals for v0

Cross-session goals, goal migration between sessions, autonomous
goal creation by a child, and any wall-clock deadline claim. A
host that schedules work against goals adds its own
cancellation/deadline mechanism in the same trust class as other
tool execution.
