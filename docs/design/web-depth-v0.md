# Web depth v0 (R2)

## Goal

Deepen the localhost web workbench from a single-session debug
projection into a small multi-session mission control with read
parity for the views operators already have on the CLI: diff,
checkpoints, command catalog, and usage. No ABI change, no new
authority: the browser stays a projection over `ChatSession`, the
listener stays `127.0.0.1`-only, and every new route reads through
existing session seams.

## Non-goals

- PTY/command attachment: a new ambient-authority surface that
  needs its own threat design. Deferred with rationale, not
  forgotten.
- Real-time push: polling stays the update model; the journal
  and watermarks stay authoritative. "Streaming" in this feature's
  name is the provider turn streaming tokens into the view between
  polls: every HTTP response is one complete `Content-Length` body
  with `Connection: close`. There is no SSE, no chunked framing, and
  no attach endpoint, so there is no framing surface to audit here.
- Hot session add/remove: the served set is fixed at bind;
  restart rescans. No in-flight root juggling.
- Auth/multi-user: loopback-only, single operator, unchanged.

## Contract

1. **Session roots.** `eve web <root>` keeps today's shape when
   `<root>/segments` exists: one session, id `chat`,
   byte-identical routes. Otherwise `<root>` is a sessions
   directory: each immediate child dir containing `segments/`
   becomes one session, id = child dir name. Ids must be
   1..=64 chars of `[A-Za-z0-9._+-]`; anything else is skipped
   with a stderr notice, never an error, never a guess. A
   missing, unreadable, or empty root still opens single `chat`
   mode (fresh workbench roots must work); only a non-empty
   directory with no servable session fails.
2. **One owner per session.** The daemon opens one `ChatSession`
   per root (shared live provider config) and serializes
   commands onto each behind its own lock. Sessions never share
   journal state; a poisoned lock reports `session-lock-failed`
   for that session only.
3. **Read views.** Four new `SessionService` methods with one
   route each, all `GET`, all `?session=` addressed, all bounded
   JSON, all explicit errors on unknown sessions:
   - `/api/v1/diff` — view-vs-journal divergence over assistant
     text, in order: counts plus at most the first two divergent
     pairs (same projection as `/diff`, as data).
   - `/api/v1/checkpoints` — named journal snapshots: names
     only (no bytes over the wire; restore stays a slash
     command through `/api/v1/prompt`).
   - `/api/v1/commands` — the session-visible palette catalog:
     canonical name, argument hint, summary, category,
     surface, trust and destructive markers (same metadata as
     `/help`, as data; argv-only commands absent).
   - `/api/v1/usage` — accumulated billed usage for the
     session: billed turns, prompt/completion/total tokens,
     summed micro-USD cost over priced rows plus an unpriced
     turn count (null cost only when no priced row exists),
     summed attempts and latency, max pricing version, and
     skipped corrupt records. Sums the journaled `Usage`
     frames (same reader as `eve usage`); an unreadable
     journal reports `history-unavailable`, never
     zeros-as-success.
4. **Writes unchanged.** Prompt submit, approval answer, and
   cancel keep their routes and receipts byte-for-byte.
   Checkpoint create/restore already work by submitting slash
   lines through `/api/v1/prompt`; no new write routes in v0.
5. **Index page.** The served page stays a tiny debug
   projection: it populates the session field from
   `/api/v1/sessions` and links the four new views as plain
   fetches. No framework, no new assets.

## Wire shapes

```json
GET /api/v1/diff?session=alpha
{"view_lines":3,"journal_turns":3,"divergent":[]}
{"view_lines":3,"journal_turns":2,"divergent":[{"index":2,
 "view":"new text","journal":""}]}
```

```json
GET /api/v1/checkpoints?session=alpha
{"checkpoints":["safe","pre-refactor"]}
```

```json
GET /api/v1/commands?session=alpha
{"commands":[{"name":"diff","argument_hint":"","summary":"…",
 "category":"navigation","surface":"session","trust":"builtin",
 "destructive":false}]}
```

```json
GET /api/v1/usage?session=alpha
{"turns":2,"prompt_tokens":11,"completion_tokens":7,
 "total_tokens":18,"cost_usd_micro":3,"unpriced_turns":1,
 "attempts":2,"latency_ms":40,"pricing_version":1,"skipped":0}
```

Unknown session on any route: `404
{"error":"not-found","message":"unknown session"}` through the
shared `ServiceError` mapping, exactly like the existing routes.

## Tests (no browser, no network beyond loopback)

- Sessions-dir discovery: mixed children (two valid sessions,
  one bare dir, one invalid id) serve exactly the two valid
  ids; single-root mode keeps id `chat`.
- Unknown session on every new route errors; unknown ids never
  touch the journal.
- Diff parity: a session whose view and journal agree reports
  no divergence; after `/undo`, the divergent pair matches the
  CLI `/diff` text.
- Checkpoints round-trip: `/checkpoint` via prompt, then the
  route lists it.
- Commands parity: route output equals the registry's
  session-visible specs (names, hints, markers); argv-only
  commands absent.
- Usage accumulation: two billed turns sum prompt/completion/
  attempts; unpriced model yields null cost, not zero.
- Transport: new routes escape JSON, and the request reader is
  bounded and fail-closed — an oversized request line, a header block
  past the cap, a repeated header, and a non-numeric cursor are all
  refused (socket-level, same harness as the other routes).
- Index page fetches the session list (string-contains the new
  fetch paths).

## Rollout

1. `SessionService` + JSON + routes + page (`eve-web`).
2. Multi-root service + view projections (`eve-cli` web adapter).
3. Conformance tests; `verify.sh` + `test-gates.sh` green.
