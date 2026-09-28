# Subagent fan-out from a session (v0)

Status: implemented. `eve-fanout` owns the orchestration; `eve-cli` owns
the session and argv surfaces; `eve-web` renders the outcome. The
bounded request/result handoff it builds on is
[`subagents-v0.md`](subagents-v0.md); the process boundary it starts
workers under is [`subprocess-supervision-v0.md`](subprocess-supervision-v0.md).

## What a fan-out is

A session hands N bounded briefs to N supervised worker processes, runs
them concurrently, and journals one spawn fact and **exactly one terminal
record per worker**. A worker that answered, a worker that was killed, a
worker that refused, and a worker whose process never started all end the
same way in the ledger: a terminal.

- `/fanout <workers> <task words...>` runs one from an interactive
  session; `eve fanout <session-root> <workers> <task words...>` runs the
  same fan-out from a shell and prints one line per worker.
- The durable record lives in the session's own handoff journal at
  `<session-root>/handoffs` (parent facts) with one child journal per
  worker at `<session-root>/handoffs/children/<worker>`, in the
  `eve/subagent-handoff-v0` schema `eve-subagents` already owns. The
  workbench reads it back over `GET /api/v1/workers`, through
  `eve_subagents::read_records` -- a lock-free replay, so a reader never
  waits on (or collides with) the writer's session lock.
- Every worker runs as its own `eve` process in `eve worker` mode, in its
  own session root at `<session-root>/workers/<worker>`, with its own
  journal, its own kernel lock, and no handle on the parent or its
  siblings. Communication is message-passing through the parent: the
  brief goes down, one bounded answer comes back, and nothing else.
- Worker identity is session-scoped, not run-scoped:
  `worker-<name>-<n>` with `n` continuing across fan-outs in the same
  root, so a second `/fanout` never lands its terminal on the first run's
  worker.

## The order is the contract

`Fanout::run` is five steps, and the order is what makes the ledger
trustworthy:

1. **Validate.** One to `MAX_WORKERS` (8) workers, unique validated
   names, an absolute program path. A refusal happens before any child
   exists and writes nothing.
2. **Journal every spawn.** One `Spawned` fact plus a child journal per
   worker, *before* any worker runs. A parent that dies here leaves N open
   spawns a reader can see -- never a worker whose promise was never
   recorded. A refusal part way through the batch settles the workers it
   did promise rather than leaving them open.
3. **Start the children.** One `eve_supervise::Supervisor` per worker
   (one child each, wrapped in a `CancelSession` for the work ledger), so
   workers genuinely run in parallel instead of serializing on one
   supervisor mutex. A refusal here settles *that* worker as failed and
   leaves its siblings running.
4. **Dispatch.** The admitted `subagent/run` units run on at most
   `concurrency` plain threads, each under the call deadline. The
   supervision layer records exactly one outcome per unit.
5. **Settle and reap.** Every ticket is finished exactly once, then every
   worker child is closed, given its grace, killed if needed, and reaped.
   `Fleet::drop` does this even on the error paths.

## What a worker is

Any program that completes the `eve_plugin_api` handshake and answers one
`subagent/run` call with a bounded reply. The brief is
`context_len task_len\n<context><task>`: two decimal lengths and then
exactly those bytes, so a task whose own text looks like a header cannot
re-parse as a different brief. The shipped worker is `eve worker
--session-root <dir> --session <id>`, which:

- refuses a session root that is not named for the identity the parent
  assigned, because the parent's journaled promise and the worker's own
  journal have to name the same worker;
- runs exactly one bounded turn in that session, with the fresh context
  ahead of the task and nothing else from the parent;
- refuses an answer that does not fit one call rather than letting the
  host truncate it; and
- honors `eve/cancel` *between* calls. A call already running cannot be
  preempted, so the parent's cancel ladder kills the process after its
  grace and the parent journals that worker's effects as unknown.

`EVE_WORKER_PROGRAM` points the fan-out at a different worker
implementation. It is a path, never a search.

## Outcomes a reader can see

| journaled state | meaning |
| --- | --- |
| `Spawned`, no terminal | the worker is running, or the fan-out died mid-run |
| `ChildCompleted` | the worker answered inside its output bound |
| `Failed(stage=child)` | killed, timed out, refused, oversized, or never started |

A worker killed past the cancel drain is journaled as `Failed` whose reason
says its effects are unknown; the session's own report calls that `unknown`,
because that is the truth about the worker. A worker whose terminal the
journal *refuses to write* is reported as `unsettled`, never as `failed`:
the journal still shows it running, and the report must not claim a
durable fact the disk refused.

The workbench reports a worker with a spawn and no terminal as `running`,
because that is exactly what it is; it never guesses that a dead fan-out's
worker is still working.

## Bound and honest claims

- **Not a sandbox.** A worker is a subprocess with the user's authority,
  environment, and working directory. Bounds here cover pipes, calls,
  bytes, and lifetimes -- never child allocation or privilege.
- **A brief is a task, not a session line.** A worker refuses a brief whose
  task starts with `/` or `!`: `exec_turn` forks on those, so accepting one
  would let a brief run a command in the worker's session -- including
  `/fanout`, which would nest a fan-out inside a worker with no depth cap.
  This is how a worker is prevented from spawning, without a cap that a
  future command could route around.
- **Same brief per worker in v0.** What each worker gets is its own
  durable identity, its own session root, and its own fresh context. There
  is no per-worker templating, and no claim of one.
- **Cancellation is bounded, not instant.** A worker mid-call is signalled,
  then killed after the grace, and its effects are journaled as unknown --
  never a fabricated success. The workbench's Cancel button is the trigger:
  a fan-out owns its session for the whole run, so the route raises the
  run's stop handle before it tries the session lock. (Ctrl-C in an
  interactive session exits the session; it does not stop a fan-out.)
- **No stamped depth, no budget carving, no streaming.** A worker cannot
  spawn (it refuses session-command briefs, and its approval catalog is not
  staged), but no `max_depth` is stamped on the spawn record; a child's
  spend is not carved from a parent quota; and results arrive at
  termination only. These remain the follow-up extensions in
  [`orchestration-v0.md`](orchestration-v0.md).
- **The workbench reads the journal, never the report.** The projection is
  a lock-free replay of the session's handoff journal, so it is answered
  while a fan-out is still writing terminals and it creates nothing to do
  it. What it shows is always what was journaled, which is why a worker
  with a spawn and no terminal reads as `running` rather than as work in
  progress.

## Where the proof lives

- `crates/eve-fanout/tests/fanout.rs` — one session runs a fan-out of real
  worker processes and every worker is journaled; a worker killed mid-call
  settles failed; a worker past the call deadline is killed and settled; a
  worker that never starts is settled; a raised stop signal settles every
  worker it started; a finished fan-out leaves no worker process behind.
- `crates/eve-cli/tests/fanout.rs` — the shipped `eve fanout`, `eve exec`
  `/fanout`, and `eve worker` binaries, end to end, with the local echo
  provider: two real workers complete inside a real session, a brief that
  is a session command is refused, and a malformed brief is refused.
- `crates/eve-cli/src/session.rs` — `/fanout` from a live session: a line
  per worker, a total, and a refused request that starts nothing.
- `crates/eve-web/src/lib.rs` — the `workers` route contract and the page
  renderer, executed against the served page.
