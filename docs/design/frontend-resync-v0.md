# Frontend resync v0 — journal-resync/replay primitive

A lagging (or fresh) consumer converges with an uninterrupted consumer
without missing or duplicating durable facts. The protocol is
capture → replay → join, driven by a `ResyncCursor` that owns the resume
point and the dedupe key. Control signals are out of scope (separate
channel, EVE-07); external effects are never replayed (journal failure
marks unknown, EVE-12).

## The cycle

1. **Seed (optional).** Load a snapshot (EVE-13). Install it only when the
   session matches **and** the reducer version matches the snapshot's
   reducer version; anything else ignores the snapshot and starts fresh.
   Seeding sets the resume point to `covered` and installs the snapshot's
   call table into the reducer.
2. **Capture H.** Read the durable high-water from the segment set. H is
   the replay target: a durable read, so facts journaled before the
   capture are all replayed, and facts journaled after it are joined
   live.
3. **Replay through H.** Fold every replayed record with sequence above
   the resume point and at or below H into the reducer (custom entries go
   to the custom projection, not the core reducer). The resume point
   advances to H. Replay is dense by journal construction; a frame that
   decodes foreign-session aborts the cycle rather than skipping facts.
4. **Join live.** Drain the subscriber bulk ring and fold events strictly
   above the resume point. Events at or below it are duplicates — the
   capture-to-drain window overlaps replay by construction, and gap
   markers may over-cover (EVE-07) — and are skipped. A `Lagged` marker
   means the ring dropped facts: run another cycle (capture a new H,
   replay, join). `Closed` ends joining; it is not a gap.

## Dedupe key

`(session, sequence)`. The cursor is bound to one session and refuses
foreign-session events; within the session, sequence order decides:
above the resume point applies exactly once, at or below is a duplicate.
A reducer therefore observes every durable sequence exactly once per
cycle series, regardless of how replay and live overlap.

## Repeated gaps

Every `Lagged` marker triggers a fresh cycle; cycles compose because the
resume point only advances. There is no gap counter and no backoff in
v0: a consumer that lags faster than it resyncs re-cycles until its ring
stops overflowing (the owner sizes rings, EVE-07).

## Snapshot seeding vs fallback

A compatible snapshot seeds state **and** narrows replay to the tail
above `covered`. An incompatible or missing snapshot is not an error:
the cycle runs from scratch and reaches the same state by replay alone.
Snapshot state plus tail replay equals full replay for every consumer
implementing the snapshotted reducer version — the parity invariant the
regressions assert.

## Custom-entry projections

A newly installed custom projection runs the same cycle with a
kind-filtered reducer: capture H, collect raw custom entries through H,
join live customs after H with the same dedupe key. The journal retains
every custom byte (EVE-13), so a late projection rebuilds exactly what
an uninterrupted collector saw. Core reducers never see custom payloads
and custom projections never see core outcomes; both share the cursor.

## What is never replayed

Live notifications, control signals, external effects, and
nondeterministic plugin outputs. The cycle covers durable journal facts
only; anything else is reconstructed by the owner, not the cursor.
