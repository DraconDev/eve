# EVE-69 — Headless fleet mode + signed catalog sharing (no registry)

## Goal

Many sessions run under one observer, and operators exchange tool
catalogs as signed files with signatures verified — still no central
registry, no network, no new vendored dependencies.

## Fleet (`eve-fleet`)

One `Fleet` owns N headless sessions; one `FleetObserver` sees them
all. Each session runs on its own thread with its own root dir (own
journal, own kernel lock — sessions never share state), a scripted
provider, and an echo executor. The observer collects `SessionReport`s
over an mpsc channel:

- `Fleet::spawn(spec)` returns `(FleetHandle, FleetObserver)`.
  The handle joins threads; the observer's `poll()` drains every
  report that has arrived and never blocks — there is no separate
  `drain()`.
- `SessionReport { session, turns_completed, calls_settled,
  calls_failed, calls_denied, outcome }` mirrors the loop's
  `RunReport` plus the session name — pixels never enter: fleet mode
  is headless by construction.
- Bounds: `MAX_SESSIONS = 64` per fleet, per-session `max_turns` from
  the spec, one provider script cloned per session.
  **A session that cannot start is reported, but through
  `SessionReport.error` beside `opened: false` — not as an outcome
  variant.** `outcome` carries only the loop's `RunOutcome`
  (`Completed`, `Cancelled`, `TurnLimit`, `QuotaExhausted`), so an
  open failure leaves it `None`. This doc previously named an
  `OpenFailed` outcome that does not exist.
  **The isolation guarantee is all-or-nothing, not per-session:**
  `spawn` creates every `s-{i}` root up front and returns `Err` if any
  root cannot be created, so a bad root means no fleet at all — the
  per-session error path exists in `run_one` but is not reachable
  through `spawn`. Pinned by
  `spawn_refuses_a_blocked_root_rather_than_reporting_per_session`,
  which also pins that the four-session happy path leaves every
  session `opened` with no error. That test can only observe the
  reachable half: because `spawn` refuses a bad root before any
  thread starts, no test through the public API can reach the
  per-session `opened: false` branch, so its shape rests on the
  source rather than on a fixture.

## Signed catalogs (`eve-share`)

Operators export a `ToolCatalog` to a file, hand it to another
operator out of band, and the importer verifies before merging —
trust lives in a local `TrustSet` of public keys, never a registry.

- Keys: Ed25519 via `aws-lc-rs` (already vendored through
  `eve-provider`'s rustls provider; no new vendoring). Private keys
  stay PKCS#8 with the operator; public keys are raw 32-byte files.
- Envelope (hand-rolled LE codec, same discipline as
  `session_state`): magic `EVESHR01`, version u16 (=1), key id
  (first 8 bytes of sha256(pubkey)), issued/expires u64 seconds,
  entry count u32, entries sorted by tool name, 64-byte signature
  over all preceding bytes.
- Entry encoding: tool name, description, owning plugin id,
  required/optional params (name + `ParamKind` tag byte each), all
  u16-length-prefixed. Caps: 256 entries, 4KiB per entry, 1MiB total.
  All five constants (the 1MiB total, the 366-day lifetime, the 300s
  skew, the entry count, the per-entry cap) are now measured at *both*
  ends, off the exported constants rather than off literals
  (`share_caps_hold_at_both_ends_of_every_constant`). Two facts that
  fixture pins, and that were implicit before:
  the per-entry cap is on the **encoded** length, so its accepted side
  needs a description sized to the encoder's own fixed part, and the
  1MiB total is enforced **only on parse** — `export` checks the count
  and each entry, never the sum, so the largest catalog the exporter
  will build is one its own `verify` refuses as `OversizeEnvelope`.
- `TrustSet::verify(envelope, now_secs)` authenticates before
  interpreting: bad magic/version, unknown signer, then signature
  over the body — only after the signature passes do lifetime shape,
  expiry (`now >= expires`, 300s issued-skew allowed), and entry
  decode run. The one gate that reads nothing is the size check, and it
  runs *first*, before the signature: an oversized file must be
  reported as oversized, not as a bad signature, or the error tells an
  attacker which field to shrink
  (`share_caps_hold_at_both_ends_of_every_constant` covers both halves
  of that ordering). Any tamper in the signed bytes reports `BadSignature`,
  never a content error over untrusted bytes: `no_content_error_precedes_the_signature`
  tampers the entry count, the entry length, `issued`, and `expires`
  so each would fail a content check (over-cap count, over-cap entry,
  expired, not-yet-valid) and asserts all four report
  `BadSignature` instead. A verified envelope yields
  `Vec<(ToolDescriptor, PluginId)>`; the caller merges through the
  normal `ToolCatalog::build` path, so imported descriptors face the
  same validation as local ones. Same name + identical descriptor
  dedupes; same name + different descriptor refuses the import.
- Expiry is mandatory (`expires > issued`, max 366 days out) — a
  stolen catalog file is a bounded weapon. Both ends of both numbers are
  asserted: the longest legal window is accepted, one second more is
  `BadLifetime`, a clock exactly `MAX_SKEW_SECS` behind still reads the
  share, and one second further is `NotYetValid`
  (`share_caps_hold_at_both_ends_of_every_constant`).

## What this does NOT do

No discovery, no revocation lists, no key rotation protocol: removing
a pubkey from the local trust file is the revocation story. No frontend
surface: fleet status renders as text rows for operators who ask.

## Operator surface (`eve share`, `/share`)

The library signs and verifies; the CLI is the operator's hands.
Trust keys live in `$HOME/.config/eve/share-trust` (overridable via
`EVE_SHARE_TRUST_FILE`), one hex pubkey per line, managed at the
shell and read — never edited — from a session:

- `eve share keygen --out <priv> [--pub <pub>]` writes the pair
  (private PKCS#8 owner-only, public raw 32 bytes).
- `eve share trust-add <pubkey-file> | trust-list | trust-remove
  <key-id-or-hex>` curates local trust; removing a key is the
  revocation story.
- `eve share export --key <priv> --out <file> [--days N]
  [--project-dir <dir>]` signs the coding loadout catalog (plus
  project-local plugins; default lifetime 30 days, max 366).
- `eve share verify --in <file>` authenticates against local trust
  and reports signer, window, and entries without staging.
- `eve share import --in <file> [--project-dir <dir>]` is the
  headless dry run: verify plus merge-check, reporting what would
  stage and persisting nothing (a headless run has no live loop).
- `/share export|import|verify <file>` is the session commit: export
  signs the shareable slice of the live catalog, import verifies
  and stages through the normal catalog-build path plus a loop
  reopen, verify reports.

Round-trip export→verify→import is covered with no central registry
code (`share_round_trips_export_verify_and_import`,
`share_verify_refuses_a_tampered_envelope`,
`share_verify_refuses_an_unknown_signer`,
`share_import_stages_verified_tools_and_refuses_the_rest`).

## Operator surface (`eve fleet run|status`)

The library spawns and observes; the CLI is the operator's hands.
`eve fleet run --dir <dir> [--sessions N] [--turns M] [--tools a,b]`
spawns the fleet (default 4 sessions, 4 turns each, one `fleet/echo`
fixture tool), joins every session thread, persists each
`SessionReport` as a row in `<dir>/fleet-status.tsv`, and prints the
same rows plus a summary line. `eve fleet status --dir <dir>`
re-reads the persisted rows without touching a journal — an
inspection never materialises a fleet. Exit 0 is every session
opened clean, 1 is a run with a failure (or a read that failed), 2
is a refusal that wrote nothing. Covered end to end with no
frontend code
(`fleet_run_renders_one_row_per_session_and_status_replays_them`
plus refusal and virgin-dir negatives).
