# Subprocess supervision v0 — owned child lifetimes (EVE-16)

The supervisor spawns plugin executables, drives the EVE-06 handshake
over their stdio, issues sequential calls with deadlines, and owns every
child lifetime: unexpected death, malformed output, or a missed deadline
kills, reaps, and unregisters the child while the host stays usable.
Crash, hang, malformed-output, and shutdown fixtures prove host
responsiveness. This is **not a sandbox** (see Ambient authority).

## Activation is explicit

- `spawn` takes an **absolute executable path** plus argv. Relative
  programs are refused before any process exists: the host never
  searches `PATH`, so activation cannot resolve to a surprise binary.
- Spawn wires piped stdin/stdout/stderr, writes one handshake request,
  and reads exactly one frame back within `handshake_deadline`.
  Anything else (timeout, EOF/exit, rejection, malformed bytes) kills
  and reaps the child and returns a provenanced error. No half-open
  child is ever registered.
- One child per plugin id. A second spawn for a running id is
  `AlreadyRunning`, not a replacement: replacement would orphan the
  first child's lifetime.

## Calls are sequential with deadlines

- v0 issues one outstanding call per child (`&mut self` enforces it).
  Each call carries a caller deadline; the pump loop ignores advisory
  events and returns only the correlated response id. A response for an
  unknown id, a missed deadline, EOF, or a decoder fault kills, reaps,
  and unregisters the child with its bounded stderr tail attached.
- Success bytes are charged to a per-call `CallOutputBudget` (64 KiB).
  Over-limit output kills the child and fails the call: truncation
  would be a silent lie, and the connection is no longer trustworthy.
- Plugin error responses (`CallFailed` with code/message) are ordinary
  outcomes, not supervision failures: the child stays registered.

## Bounded pipes

- Stdout parses through the production `FrameDecoder`: the 1 MiB wire
  cap bounds the pump buffer, and any framing fault poisons that
  connection only.
- Stderr drains on its own thread into a last-N-bytes ring
  (`stderr_cap_bytes`, default 64 KiB) with a truncation flag, so a
  flooding child cannot grow the host. The tail rides along on fatal
  errors for diagnosis.
- The frame channel holds at most 16 frames: a chatty child backs up on
  its own full pipe (natural backpressure), never on host memory.

## Restarts are bounded

`spawn_supervised` retries spawn-plus-handshake at most `max_restarts`
times with `base * 2^attempt` capped at `restart_max` between attempts
(pure `BackoffPolicy`, unit-tested without sleeping). Exhaustion
returns `RestartBudgetExhausted` with the attempt count and the last
error. Calls never auto-restart: redelivery is a caller decision with
journal semantics (EVE-12), not a supervision reflex.

## Shutdown owns the lifetime

- `shutdown_plugin` is idempotent: unknown ids report `was_running:
  false`. Otherwise it closes stdin, waits up to `shutdown_grace` for a
  clean exit (polled `try_wait`; production-only pacing, no test
  timing depends on it), then kills and reaps. The report states
  `graceful`, the exit status when known, whether kill was used, and
  that the child was reaped.
- `shutdown_all` tears down a whole session; `Drop` kills any remainder
  best-effort. Only explicit shutdown reaps: prefer it in tests and
  session teardown so no zombie is left for init.
- Every fatal path (deadline, malformed, unexpected exit) performs the
  same kill–reap–remove sequence, so the registry never holds a dead
  child and a dead child never holds a pipe thread: pump threads exit
  on the EOF that follows the kill.
- Exit statuses come from a blocking reap wherever death is already
  evidenced (EOF or EPIPE on the child's pipes), never from a
  non-blocking probe: file descriptors close before the zombie
  transition, so a probe can report "alive" for a child with no
  status yet. The reap's kill fallback also covers hostile live
  children that closed their pipes; `None` then honestly means
  signaled.

## Provenance

Every error leads with the plugin id, then the phase (handshake/call),
the call id where relevant, the deadline or exit status, and the
bounded stderr tail on fatal paths. `Display` renders this in one line
for log attribution.

## Ambient authority (not a sandbox)

The supervisor makes **no sandbox claim**. A spawned child inherits the
host's environment variables, working directory, file descriptors, and
user id; CPU and memory inside the child are unbounded (caps bound host
pipes, not child allocation); termination is best-effort kill. Future
hardening (env scrubbing, rlimits, namespaces) layers on this explicit
ownership without changing the API shape. Anything that calls this a
sandbox is wrong.
