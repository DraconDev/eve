# Bounded event spine v0 (EVE-07)

Normative behavior of the in-core live event spine, implemented in
`crates/eve-core/src/spine.rs`. Authority:
`docs/design/eve-architecture.md` ("Event delivery and persistence",
"Host-side bounded queues"). This is transport only: durable history is the
journal's job (EVE-08+); the spine never stores, replays or reconstructs
state. Durable-state reconstruction reads the journal, not the live bus.

## Invariants

1. **Bounded in messages AND bytes.** Every subscriber channel has fixed
   `max_messages` and `max_bytes` bounds fixed at construction (minimum
   one of each; zero is refused). Allocation is bounded by those
   constants regardless of publisher or subscriber speed; retained spine
   metadata is one high-water word (single-session scope); there is no
   unbounded fallback queue, no unbounded growth path.
2. **Overflow policy is drop-oldest with observable, ordered markers.**
   When an event does not fit a lagging subscriber, the oldest buffered
   events are dropped (oldest first) until it fits; each dropped sequence
   is recorded in a sorted, non-overlapping `SpineEvent::Lagged {
   dropped, first_dropped, last_dropped }` range. Under marker pressure
   ranges coalesce conservatively — a merged range may cover sequences
   that were actually delivered (over-coverage), but never under-covers,
   so consumers can resync by deduplicating sequences against the
   journal. A single event whose accounted cost exceeds the whole empty
   channel is never delivered nor copied; it is announced as dropped.
   Rejection shares the same combined event-plus-marker record cap: if
   the ring is full of events, evict the oldest to create a marker slot;
   otherwise expand an existing marker conservatively. Counts represent
   dropped publications (including duplicates), not range cardinality.
   A drop is never silent. Before fan-out, checked arithmetic reserves
   worst-case counter headroom (all buffered events plus this publication
   dropping per subscriber, and the aggregate return count). Insufficient
   headroom returns `CounterExhausted` before any state/high-water change;
   draining restores headroom. No counts silently wrap or saturate.
3. **Control/cancellation is independent of bulk data.** Each subscriber
   has a small bounded control ring; `drain_controls` polls only controls,
   without traversing or consuming bulk. `drain` is a convenience that
   returns both bulk and control buffers. Fan-out to all live subscribers is all-or-nothing: if any ring
   is at capacity, nothing is delivered and `ControlOverflow` is
   returned loudly — never silently queued or partially delivered.
4. **Per-subscriber isolation.** One lagging subscriber never blocks the
   publisher or steals capacity from other subscribers; drops are local
   to the lagging channel. Subscriber tokens are bound to their owning
   spine and rejected by any other.
5. **Total operations, no hangs, no threads spawned.** All operations are
   synchronous and deterministic; tests use explicit operations, never
   sleeps (fixture doctrine).
6. **One session per spine.** The spine is constructed for a single
   `SessionId`; publishing an envelope of another session is refused
   (`ForeignSession`). This bounds metadata and keeps gap markers
   session-unambiguous; multi-session hosts create one spine per
   session.

## API

`Spine::new(session, SpineLimits { max_subscribers: N, .. })` publishes typed
`SpineEvent::Event(EventEnvelope)` records plus spine-generated markers
(`Lagged`, `Closed`). A spine is scoped to exactly ONE session: retained
metadata is a single high-water word, cross-session events are refused
(`ForeignSession`), and gap markers are unambiguous. `subscribe(limits)`
with limits >= 1/1 returns a `Subscriber` token bound to that spine
instance (foreign tokens are rejected); `publish(&envelope)` checks
admissibility on the borrowed envelope BEFORE cloning, so an oversized
payload is never copied into a channel that will reject it;
`publish_control` fans out all-or-nothing into per-subscriber control
rings (any ring full ⇒ nothing delivered, loud refusal, no retry);
`drain` yields that subscriber's buffered events, ordered gap markers,
its own pending controls, and exactly one terminal `Closed` after close.
Gap markers are sorted, non-overlapping, and never under-cover; under
marker pressure they coalesce conservatively (a merged range may over-
cover sequences that were delivered — consumers deduplicate by sequence
on resync). Per-session high-water tracking exposes the replay range.
Closing the spine refuses further publishes and subscribers drain what
remains. `close()` is idempotent, including after terminal delivery.
`drain_controls(&subscriber)` leaves bulk and the terminal marker untouched.
Events retain publish order (duplicates and non-monotonic sequences are
accepted); markers are emitted first, ordered by their sequence ranges.
There is no promise of global sequence ordering between markers and events.

## Slow-consumer contract (tested)

- Publishing M events into a subscriber with capacity m << M leaves the
  subscriber's retained storage bounded as a function of m and its byte
  cap. Events AND markers together occupy at most m records; `Closed` is
  one separate lifecycle flag, returned once after buffered records.
  Collections grow lazily with bounded capacity rounding; they are not
  preallocated fixed-size arrays. Tests check retained capacities after
  every operation as well as logical record and byte counts.
- Byte cap: channels also enforce `max_bytes` on an accounted cost
  (payload + 64 fixed overhead per record — an admission-control model,
  not an allocator measurement); an event whose accounted cost exceeds
  the whole channel is announced by a `Lagged` marker covering that
  sequence (possibly merged conservatively), and is never copied into
  the channel (borrow-first admission in `publish`). Marker memory is
  bounded by the record cap, not charged to `max_bytes`; envelope IDs,
  struct layout and allocator overhead are also outside the byte model.
- Control independence: control rings are per-subscriber, bounded, and
  observed via `drain_controls` without consuming bulk; delivery to N
  subscribers is all-or-nothing — a full ring refuses the whole fan-out
  loudly. Cancelling is observed even while bulk data is being dropped.
- Publisher responsiveness: publish never blocks and returns an
  aggregate drop count; subscriber tokens are rejected by foreign
  spines; zero limits are refused (`InvalidLimits`).

## Non-goals at v0

No async runtime, no cross-process transport, no journal writes, no
resync/replay serving (EVE-08/14), no payload-update coalescing,
no per-subscriber filters. Slow-consumer supervision of
subprocesses remains EVE-16.
