# Frontend host contract v0 (`eve-frontend`)

Versioned, transport-independent contract between the session host
and its CLI, web, and headless frontends. It describes WHO may read a
session, WHAT they receive, and HOW versions stay compatible.

**The standing rule: a frontend owns presentation and nothing else.**
Layout, rendering, and the terminal handle are the frontend's; session
state, journaling, and effects are the host's. A frontend that takes
durable truth of its own is outside this contract whatever it draws —
which is what the "no writes" non-goal below means in practice. This is
a rule about every surface, not a description of how one ended: this
contract is not a widget toolkit or a rendering library, and it does not
become one because a new surface renders through it.

The terminal surface keeps to the same rule without joining this crate.
`eve tui` draws through `eve-tui` over the CLI's `ChatSession` and
holds no journal, lock, quota, or dispatch state; this contract's
transport-neutral projection is what the web and headless frontends
read.

## Non-goals

- No rendering, input handling, or RPC bytes. v0 is an in-process
  Rust contract with versioned wire tags; byte transports are a later
  version's job and must not be assumed from these types.
- No writes. Frontends are readers (EVE-08): the host takes no
  session lock and journals nothing. A frontend that needs effects
  goes through the plugin/tool contracts, never through this one.
- No containment claim. Reading a session exposes its facts to the
  frontend process; the contract promises shape and order, not
  secrecy from the reader.

One byte projection of this contract now ships: `eve events`, a
session's journal as one JSON object per line
(`docs/design/session-event-stream-v0.md`). It is a **projection, not
a contract version** — it adds no member to `FrontendEvent`, renames
no wire tag, and changes no `CONTRACT_VERSION`. The byte-transport
clause above still holds: the *types* do not imply a transport. The
transport that exists is named, carries its own schema tag, and is
derived from the contract's own projection rather than from the types.

## Handshake and capabilities

- `CONTRACT_VERSION: u32 = 2`. Version 2 adds the `tui` frontend kind;
  the v1 tags are unchanged and frozen. `FrontendHello { name, kind,
  contract_version, want }`; the host grants only an exact version
  match — anything else fails as `IncompatibleContract { have, want
  }`. Strict v0: forward compatibility is a named future version's
  job, not a silent assumption.
- `FrontendKind::{Rpc, Headless, Tui}` with wire tags
  `"rpc" | "headless" | "tui"`. Unknown kind strings are refused
  visibly (`UnknownKind`); the negotiated kind is echoed back and stays
  attached to the session. The web adapter uses the RPC/read projection
  contract. `Tui` is the terminal surface, and it projects UI
  contributions as rows exactly as `Rpc` does — only `Headless` is
  explicit absence, because it is the one kind with nothing to draw
  into (`Registry::render`).
- `Capability::{History, LiveEvents, SessionInfo}` with wire tags
  `"history" | "live-events" | "session-info"`. Unknown capability
  strings are refused (`UnknownCapability`). Calls without the
  matching grant fail as `MissingCapability` — never as empty
  success (`missing_capability_fails_never_empty`, with the exact
  version match and echoed kind in
  `handshake_negotiates_exact_version_and_echoes_kind`).
- Per-kind obligations (documented, enforced where checkable): the
  web/RPC and terminal projections honor `truncated` by re-requesting
  with `after`; headless never blocks on input. v0 checks: kind
  echoed, unknown kinds refused, truncation flagged, and every kind tag
  pinned and round-tripped
  (`every_frontend_kind_tag_parses_back_to_itself`).

## Session reads (all through the resync paths, EVE-14)

- `Session::info()` (needs `SessionInfo`): session identity plus
  durable high-water. Lock-free full scan that tracks only the top
  sequence — no event allocation.
- `Session::replay(after)` (needs `History`): durable events above
  `after` projected to `FrontendEvent { sequence, kind, call,
  payload }`, capped at `MAX_REPLAY_EVENTS = 4096` with
  `truncated: true` past the cap (`replay_is_bounded_and_resumable`).
  Kind tags are exactly
  `"message" | "call-admitted" | "call-settled" | "usage" |
  "custom" | "recovered-tail"`
  (`wire_tags_are_pinned`, byte-for-byte); scripted bytes can never
  elect `custom` or
  `recovered-tail` (kind comes from the journaled envelope, and
  recovery notices are host-synthesized) — which is asserted from the
  hostile side too: a payload that *claims* `recovered-tail` is still
  projected as the kind its envelope carried, never wears a synthetic
  notice's sequence 0, and round-trips byte-for-byte
  (`a_payload_cannot_elect_its_own_event_kind`). A projection that read
  the tag out of the payload would let recorded text forge the repair
  notice the outcome projection renders (the retired workbench
  rendered it before; see `docs/design/web-retirement.md`).
- `Session::catch_up(reducer)` (needs `History`) and
  `Session::join_live(reducer, batch)` (needs `LiveEvents`): the
  SAME `ResyncCursor`/`ResyncReducer` paths every consumer drives.
  The host owns the cursor; the consumer owns the reducer. Replay
  takes a read-only visitor and never re-dispatches (EVE-12).
- Reader storage failures map to `StorageUnavailable` (I/O, missing
  dir), `HistoryCorrupt(&'static str)` (gap, foreign session, torn
  sealed tail), or `RecoveryPending` (head torn tail awaiting writer
  recovery) — all fail-visible, never silent prefix truncation: a
  readable prefix is still refused rather than handed over as the whole
  history (`reader_paths_refuse_gaps_and_foreign_history`,
  `head_torn_tail_reports_recovery_pending_not_corruption`, and an
  unwritten directory reading as empty rather than as an error
  (`empty_directory_reads_as_empty_history`)).

## Lock-free reads (`replay_session_dir`, eve-core additive)

New `eve_core::segments::replay_session_dir(dir, session, visit)`:
dense-order validation identical to writer open (gap/missing-start
refuse), base-relative continuations threaded across files, no
session lock, no quota ledger, no unknown reconciliation (readers
observe terminals as journaled; reconciliation is the writer's job).
Empty (not yet written) directories read as empty history.

## Headless reference consumer

`eve_frontend::headless::HeadlessRunner`: handshakes as Headless,
`catch_up` then `join_live` batches through a transcript reducer
(`headless_and_test_frontend_share_session_and_resync_paths`, which
drives the same cursor and reducer paths a second frontend does).
The CLI web adapter and replay command use the same canonical journal
path; web presentation state is a projection, not a second event source.

## The byte projection (`eve events`)

`eve events --dir <session-root> --session <id> [--after <sequence>]
[--follow]` writes one JSON object per event, one line each, over
exactly the `FrontendEvent`s `Session::replay` projects: the kinds
above, the `sequence`, the `call`, and the payload in the journal's own
base64. The schema tag is `eve/session-events-v0`.

It is the CLI's only byte surface for a session's record, and it adds
nothing to the contract: the contract is *what* a consumer may read,
the projection is *how* it reads it, and `--after` is the same resync
point the contract's `ResyncCursor` owns, named on the command line.
`--follow` keeps the same projection open and prints what the journal
gains, so a supervisor watches a session as it runs; it tails the
journal, because the spine is in-process and the journal file is the
only channel across the process boundary.
See `docs/design/session-event-stream-v0.md`.

## Compatibility promise

v1 readers accept exactly v1 tags. Version 2 is the current version:
it widens the set of kinds a hello may declare with `tui`, and leaves
every v1 tag byte-for-byte unchanged, so a v1 frontend still works
against a v1-capable host. Any future version bumps
`CONTRACT_VERSION` again, keeps the v1 and v2 tags frozen, and
negotiates. The schema test pins every wire tag byte-for-byte.
