# Frontend host contract v0 (`eve-frontend`)

Versioned, transport-independent contract between the session host
and its frontends (TUI, RPC, headless). It describes WHO may read a
session, WHAT they receive, and HOW versions stay compatible. It is
not a widget toolkit: ratatui arrives with EVE-21 behind this same
contract, and the contract never names a rendering library.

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

## Handshake and capabilities

- `CONTRACT_VERSION: u32 = 1`. `FrontendHello { name, kind,
  contract_version, want }`; the host grants only an exact version
  match — anything else fails as `IncompatibleContract { have, want
  }`. Strict v0: forward compatibility is a named future version's
  job, not a silent assumption.
- `FrontendKind::{Tui, Rpc, Headless}` with wire tags
  `"tui" | "rpc" | "headless"`. Unknown kind strings are refused
  visibly (`UnknownKind`); the negotiated kind is echoed back and
  stays attached to the session.
- `Capability::{History, LiveEvents, SessionInfo}` with wire tags
  `"history" | "live-events" | "session-info"`. Unknown capability
  strings are refused (`UnknownCapability`). Calls without the
  matching grant fail as `MissingCapability` — never as empty
  success.
- Per-kind obligations (documented, enforced where checkable):
  TUI honors `truncated` by re-requesting with `after` (viewport
  discipline); RPC surfaces version errors to its peer verbatim;
  headless never blocks on input. v0 checks: kind echoed, unknown
  kinds refused, truncation flagged.

## Session reads (all through the resync paths, EVE-14)

- `Session::info()` (needs `SessionInfo`): session identity plus
  durable high-water. Lock-free full scan that tracks only the top
  sequence — no event allocation.
- `Session::replay(after)` (needs `History`): durable events above
  `after` projected to `FrontendEvent { sequence, kind, call,
  payload }`, capped at `MAX_REPLAY_EVENTS = 4096` with
  `truncated: true` past the cap. Kind tags are exactly
  `"message" | "call-admitted" | "call-settled" | "usage" |
  "custom" | "recovered-tail"`; scripted bytes can never elect `custom` or
  `recovered-tail` (kind comes from the journaled envelope, and
  recovery notices are host-synthesized).
- `Session::catch_up(reducer)` (needs `History`) and
  `Session::join_live(reducer, batch)` (needs `LiveEvents`): the
  SAME `ResyncCursor`/`ResyncReducer` paths every consumer drives.
  The host owns the cursor; the consumer owns the reducer. Replay
  takes a read-only visitor and never re-dispatches (EVE-12).
- Reader storage failures map to `StorageUnavailable` (I/O, missing
  dir), `HistoryCorrupt(&'static str)` (gap, foreign session, torn
  sealed tail), or `RecoveryPending` (head torn tail awaiting writer
  recovery) — all fail-visible, never silent prefix truncation.

## Lock-free reads (`replay_session_dir`, eve-core additive)

New `eve_core::segments::replay_session_dir(dir, session, visit)`:
dense-order validation identical to writer open (gap/missing-start
refuse), base-relative continuations threaded across files, no
session lock, no quota ledger, no unknown reconciliation (readers
observe terminals as journaled; reconciliation is the writer's job).
Empty (not yet written) directories read as empty history.

## Headless reference consumer

`eve_frontend::headless::HeadlessRunner`: handshakes as Headless,
`catch_up` then `join_live` batches through a transcript reducer.
It drives the identical `Session` methods as any test frontend, so
parity is structural, not asserted folklore. `eve replay <session-segments-dir> <session-id>`
wires the runner into the CLI as the non-test consumer.

## Compatibility promise

v1 readers accept exactly v1 tags. Any future version bumps
`CONTRACT_VERSION`, keeps this module's v1 tags frozen, and
negotiates — v1 frontends keep working against a v1-capable host.
The schema test pins every wire tag byte-for-byte.
