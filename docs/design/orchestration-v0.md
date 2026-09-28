# Session-orchestration extension contract v0 (EVE-37 / EVE-63)

This is the design baseline for the external `eve-subagents` capability.
EVE-63 implements the bounded request/result handoff, separate child
journals, and fresh-context review slice in [`subagents-v0.md`](subagents-v0.md)
without changing core. The deeper supervision extensions below remain
explicit follow-up work: they are not silently claimed by the EVE-63
completion contract. Core stays unaware that subagents exist; the host owns
the runner, reviewer, approval policy, and process containment.

## Shape: parent owns everything, children own nothing shared

- A subagent is a supervised child session: the parent holds the
  child's handle; the child holds no handle on the parent, on
  siblings, or on any shared writer. Communication is message-passing
  through the parent only (task assignment down, results up). There
  is no child-to-child channel, no shared journal, no shared lock.
- Each child gets its own session id and branch. The EVE-63 slice keeps
  child sequence history in the child's own session dir and never merges it
  into the parent's journal. The parent journals one typed `Spawned` record
  and one terminal `ChildCompleted`/`Failed` record per child under
  `eve/subagent-handoff-v0`; provenance is the orchestration plugin, never
  the child.
- Result provenance: the parent records the child's terminal payload bytes
  verbatim plus the child's session id and measured counters. The
  `FreshReviewContext` can only be built from that bounded result, so a
  reviewer cannot obtain the parent transcript or child writer through the
  public contract. A future supervision extension will add final-sequence
  fields and brief hashes required by the full orchestration record.

## Follow-up supervision extensions: depth, concurrency, budget

The following controls are the next extension of this design, not part of the
EVE-63 bounded handoff slice. When implemented, they remain parent-enforced:

- Depth: children of children are allowed only while `depth <
  max_depth` (default 1 — a child may not spawn by default). Depth is
  stamped on the spawn record; a spawn request arriving at the cap is
  refused before any process exists, with the refusal journaled as
  the child's terminal (`refused-depth`, no session created).
  **Held in the shipped fan-out by construction rather than by a cap:** a
  worker is a headless `eve worker` process whose approval catalog is never
  staged and which refuses a brief that is a session command, so it cannot
  start a nested fan-out. The stamped `max_depth` is still future work.
- Concurrency: at most `max_children` live children per parent
  (default 4). Beyond the cap the parent queues (bounded queue,
  default 16) or refuses — never silently drops, never unbounded
  growth. Queue overflow refuses loudly with the brief hash so the
  parent can retry deliberately.
  **Shipped:** `eve-fanout` bounds how many workers one fan-out may
  promise (`MAX_WORKERS`, 8) and how many calls may be in flight
  (`FanoutConfig::concurrency`, default 4). It refuses rather than
  queues, before any child exists.
- Budget: each child receives a byte/turn quota carved from the
  parent's quota (EVE-12 admission + quota ledger), never additive:
  spawning must reserve the child's full budget up front, and a spawn
  that would exceed the parent's remaining budget is refused. The
  child's spend is reported on termination and reconciled to the
  parent ledger; a child that dies unreconciled is charged in full
  (fail-closed accounting — death never mints budget).
  **Partly shipped:** each worker runs under a per-handoff
  `HandoffBudget` (input, output, turns, tools, events) the coordinator
  enforces, and a breach settles as `failed`. Carving that budget out of
  a *parent* quota and reconciling the child's spend back to it is not
  implemented.

## Follow-up supervision extension: cancellation

- Cancelling a parent cancels all live children first (depth-first,
  bounded grace per child per the supervision shutdown contract),
  then the parent. A child cannot outlive its parent: orphaning is a
  contract violation, and the parent's cancellation path must reap
  before it reports cancelled.
  **Shipped:** one workbench Cancel raises the fan-out's stop signal
  (a fan-out owns its session lock, so the stop handle is raised before the
  route tries that lock), which drives `eve_supervise`'s own cancel ladder
  across every worker —
  close admissions, settle unstarted, signal in flight, drain to the
  grace, terminate the remainder — and every child is reaped before the
  fan-out returns. A worker killed past the drain is journaled with
  unknown effects, never a fabricated result.
- Cancelling one child never touches siblings or the parent. The
  child's terminal is `cancelled` with the cancelling sequence
  referenced, journaled in the parent as usual.
- Structured-cancellation semantics (EVE-17) apply at every level:
  an in-flight tool call in a cancelled child settles Unknown, and
  the Unknown — not a fabricated result — is what the parent
  receives. The parent must handle Unknown children as a normal
  outcome, not an error path.

## Follow-up supervision extension: approvals

- A child's tool calls pass through the same approval gate as any
  plugin (EVE-18), with the child's session id as the actor. Policy
  rules may additionally key on `depth` (e.g. deny network tools
  below depth 0) — but the mechanism is the existing gate, not a
  parallel permission system.
- Spawn itself is a gated tool call: the parent's policy decides
  whether this parent may spawn at all, with what depth, and which
  brief schemas. A child cannot grant itself spawn rights; the spawn
  tool is simply absent from every child's catalog.
  **Shipped by absence:** the fan-out is not a model-callable tool.
  `eve-subagents`' `subagent/spawn` and `subagent/review` descriptors
  are refused by the approval catalog until a host stages that crate's
  manifest, and no shipped host stages it; a fan-out is started by the
  session command or by argv, not by a tool call.
- Denials journal nothing in the child (EVE-18) and surface to the
  parent as a `denied` terminal with the gate's reason — provenance
  preserved, no silent stall.

## Lifecycle sequences (normative)

Spawn: `policy-check(spawn) → reserve budget → assign session+branch
→ journal spawn record → start child → parent continues`.
Success: `child RunEnd → reconcile budget → journal terminal(ok,
payload hash, session, final seq) → release reservation`.
Failure: `child death/error → charge full budget → journal
terminal(failed/unknown, reason) → release reservation`.
Cancel-one: `cancel child → grace → kill/reap → journal
terminal(cancelled) → release reservation`.
Cancel-all: `cancel parent → cancel children depth-first → reap all
→ journal parent cancelled (children terminals first, in order)`.
Refuse: `over any limit → journal terminal(refused-<cause>, brief
hash) with no session created → parent continues`.
Every sequence ends with the reservation released and exactly one
terminal record: no child without a terminal, no terminal without a
prior spawn record, no reservation held past the terminal.

## What stays outside core

Everything except the primitives already implemented: journals,
branches, quota ledger, approval gate, supervision kill/reap, and the
cancellation Unknown-settlement pattern are core-owned and reused
unchanged. The orchestration plugin owns: the child-session
lifecycle, depth/concurrency bookkeeping, budget carving and
reconciliation, spawn-record/terminal-record schemas, brief hashing,
and result admission. If the future implementation finds itself
wanting a core edit (a new journal kind, a cross-session lock, a
parent pointer in the envelope), it stops and re-derives: the
contract's whole point is that coordination lives in the plugin.

## Fixture-based verification requirements (for the full supervision extension)

The full supervision implementation must ship fixtures proving each claim
below. EVE-63 instead ships bounded-stream, fresh-context, persistence, and
failure-record fixtures in `crates/eve-subagents/src/lib.rs`:

1. Depth refusal: spawn at the cap journals `refused-depth` with no
   session dir created and no process spawned.
2. Concurrency cap: `max_children + 1` concurrent spawns queue or
   refuse per config; overflow refuses loudly with the brief hash.
3. Budget carving: spawn reserves up front; over-budget spawn
   refuses; dead-child spend charges in full against the parent
   ledger (ledger balances asserted).
4. Cancel-all reaps all: parent cancel with N live children leaves
   zero child processes (process-table assertion) and N
   `cancelled` terminals before the parent's own.
5. Unknown propagation: a child cancelled mid-call delivers Unknown
   to the parent, never a fabricated result.
6. No escalation: a child catalog without the spawn tool cannot
   spawn (attempt fails at the gate); depth-keyed policy denies a
   configured tool below its allowed depth.
7. Provenance replay: every terminal names session + final sequence;
   a result payload without a producing session is rejected by the
   admission helper.
8. Orphan impossibility: killing the parent handle (drop) with live
   children reaps them (Drop contract like supervision shutdown —
   best-effort kill, journaled where a writer still exists).

Non-goals for v0: cross-child messaging, child-to-parent streaming
(results only, at termination), migration of a child between
parents, and any autonomous respawn (restarts are a parent decision
with journal semantics, never a supervision reflex).
