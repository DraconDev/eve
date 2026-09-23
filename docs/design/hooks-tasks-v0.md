# Session hooks and bounded background tasks v0 (EVE-65)

## Claim

EVE can observe the lifecycle of a host session without adding a second
plugin protocol or changing `eve-core`/`eve-loop`. The existing supervised
hook chain gains one additive `hook/session` call for advisory hooks and
uses the existing fire-and-forget `hook/observe` notification for observers.
The host owns the lifecycle boundary and supplies the session identity.

Background work is host-owned and session-scoped. `eve-tasks` provides a
small std-only task manager for trusted host closures. It has bounded active
work, labels, retained completion reports, output/error heads, and task ids.
Completion is reported only after the worker returns an explicit success,
failure, cancellation, output-limit, or panic outcome. A task completion is
then projected into the session hook stream as metadata; raw task output is
returned to the host, not copied into hook frames.

## Session event contract

The public `eve_hooks::SessionEvent` values are:

- `session_started(session)`;
- `turn_started(session, turn)`;
- `tool_completed(session, tool, ok)`;
- `turn_completed(session, turn, outcome)`;
- `task_completed(session, task, label, status, output_bytes, error?)`; and
- `session_finished(session, outcome)`.

The wire body is a strict, flat object with an `event` discriminator and a
validated session id. Counters are unsigned decimal values and `ok` is `1`
or `0`. Task output is deliberately represented by its bounded byte count;
the task report remains the host-owned result. Event fields are bounded
before a call or notification is attempted.

For an advisory hook, the host calls `hook/session` and accepts the same
optional `{\"note\":\"...\"}` reply shape used by post-tool hooks. A
transport, plugin, timeout, or malformed reply is fail-open and enters the
bounded hook error log. Observer hooks receive the same body as a
non-blocking `hook/observe` notification. Permission hooks remain limited to
pre-tool admission and are not invoked for lifecycle facts: a lifecycle
fact cannot safely be made into an authorization decision after the effect
has happened.

The chain may be bound to a session with `HookChain::for_session`. The
existing `HookExecutor` and `SteeringProvider` then project tool and turn
completion facts automatically, while hosts explicitly project start,
turn-start, task-completion, and finish boundaries through
`SessionRuntime`.

## Background task contract

`TaskManager` is constructed for one host/session and accepts only explicit
`Send + 'static` closures. `TaskLimits` bounds active tasks, retained
completion reports, label bytes, error bytes, and result bytes; each bound is
also checked against an absolute manager cap. A full active set refuses a new
submission before spawning a thread. Task ids are
manager-generated (`task-N`) and never reused by that manager.

A worker receives a cooperative `TaskContext`; it can observe cancellation or
return `Cancelled` at a checkpoint. Cancellation is a request, not a claim
that an arbitrary closure was preempted. Panics are caught and become a
bounded failed report. A result larger than the configured output bound is
reported as `OutputLimit` and is never retained. `poll_completed` is
non-blocking and deterministic by task id; `wait_for_all` uses a caller
provided deadline. Pending completion reports are never silently evicted;
only already-returned historical reports age out, and that count is bounded.

`SessionRuntime` owns the manager, projects each drained report exactly once
to `task_completed`, and refuses `finish` while active work remains. This
keeps a session from claiming its terminal lifecycle event while a task is
still owned by it. The runtime does not silently retry work, execute plugin
files, or write a second journal: hosts remain responsible for durable task
records if they need replay beyond the session hook observation.

## Failure and non-goals

- Hook lifecycle delivery is fail-open for advisory hooks and best-effort for
  observers; it never changes the already-settled tool/task result.
- Background task execution is not a sandbox. Closures are trusted host code;
  external plugin work must use the existing supervised plugin boundary.
- No unbounded queue, implicit retry, network access, or global task pool is
  introduced. The manager's absolute caps make caller-provided limits bounded
  even when a host supplies a pathological configuration.
- A dropped/late observer notification is recorded as hook transport error,
  never presented as delivered completion.
- Session hook events are an observation surface, not durable acknowledgements;
  the journal remains authoritative for session facts.
