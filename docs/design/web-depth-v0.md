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
2a. **Busy is an answer, not a wait.** A submit holds its
   session's lock for the whole turn, so every route that needs
   that session used to block for the turn's length — and on the
   single transport thread that took the workbench with it, so a
   cancel or a poll could not even be accepted. Read routes
   (`/api/v1/sessions`, `/api/v1/session`, `/api/v1/events`,
   `/api/v1/diff`, `/api/v1/checkpoints`, `/api/v1/commands`,
   `/api/v1/usage`) and `/api/v1/cancel` take the lock with
   `try_lock` and answer `503 {"error":"session-busy",...}` when
   another owner is running the session. 503 rather than 409: the
   same request succeeds once the turn settles, so it is a
   transient server condition, not a conflicting request. The
   session list answers busy as a whole rather than reporting a
   session whose phase it could not read, and an unknown session
   is still `not-found` — busy never swallows a client mistake.
   The transport stays single-threaded: this changes what a route
   answers, not how many run. A busy answer is reachable only when
   something in this process already owns the session, which the
   serial transport prevents between its own requests; it is the
   policy for the concurrent transport and the in-process callers,
   pinned by test rather than left to chance.
2b. **Writes still queue.** `/api/v1/prompt` and
   `/api/v1/approval` keep the blocking lock: they *are* the turn,
   so a prompt behind a running turn is the documented behaviour
   (one turn at a time) and refusing it as busy would discard the
   operator's input. Cancel is the one write on the fast path,
   because blocking would only ever wait for the turn it was
   meant to stop; a busy answer says honestly that nothing was
   cancelled.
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
   The one change is which answer a busy session gets, per 2a:
   cancel can now answer `session-busy` instead of its receipt,
   and the page reports that in words rather than printing the
   error body where the transcript belongs.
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

A route that needs a session another owner is running: `503
Service Unavailable {"error":"session-busy","message":"session
chat is running a turn"}`.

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
- Busy policy: while a turn owns a session, every read route and
  cancel answer `session-busy` inside a budget instead of
  waiting, the same routes serve again once the turn ends, an
  unknown session is still `not-found`, and the wire carries
  `503 Service Unavailable` with its own reason phrase (adapter
  test plus a socket-level test over a busy service). The write
  half is stated in contract 2b rather than timed in a test: a
  blocking acquire cannot be observed in-process, because
  `ChatSession` is not `Send`, so no test thread can hold the
  session it waits on.

## Rollout

1. `SessionService` + JSON + routes + page (`eve-web`).
2. Multi-root service + view projections (`eve-cli` web adapter).
3. Conformance tests; `verify.sh` + `test-gates.sh` green.
