# Structured cancellation and escalation v0 (EVE-17)

Cancellation is a session-wide ladder, not a bare kill. When cancel
fires, the session **stops admissions**, **signals started work**,
**settles unstarted requests** without touching a child, **drains**
in-flight work against a deadline, and **terminates** what remains —
recording durable outcome-unknown for every started unit whose effects
can no longer be observed. A fixture that ignores cancel still reaches
bounded termination through escalation.

## The ladder

1. **Close admissions.** `admit` refuses from here with
   `AdmissionClosed`. No new work enters after cancel, so the drain set
   is fixed and finite.
2. **Settle unstarted.** Every queued-but-undispatched unit settles
   immediately as `CancelledBeforeStart`: it never touched a child, so
   its effects are known-absent, never unknown. No I/O, no waiting.
3. **Signal started.** Each in-flight unit's child gets one
   `eve/cancel` notification naming the work id. Delivery is
   best-effort and non-blocking (a contended pipe lock skips to
   escalation rather than hanging cancel). v0 plugins ignore unknown
   notifications by protocol design — the signal is an affordance for
   cooperative plugins, never a guarantee. Cooperative plugins answer
   by settling the pending call and exiting.
4. **Drain with a deadline.** Cancel polls for in-flight completion up
   to `drain_deadline`. Workers that finish in time record their own
   outcomes; cancel never steals a completed unit.
5. **Terminate leftovers.** Every unit still in-flight past the drain
   is killed (direct child, blocking reap for the true status) and
   recorded as `UnknownAfterCancel`: started, effect unobservable.
   Exactly one outcome per unit — cancel steals the in-flight entry,
   so a late worker return is discarded, never double-recorded.

## Outcome → journal rule

- `CancelledBeforeStart`: never dispatched; the owner may drop the
  admission or abort it — effects are known-absent.
- `Completed` / `Failed`: the plugin settled the call; journal
  normally (EVE-12 settlement).
- `UnknownAfterCancel`: effects unobservable by construction. The
  owner must declare it with `abandon_unknown` and persist it with
  `settle_unknown`: the Unknown terminal survives reopen and
  reconciliation, so a cancelled call can never be mistaken for
  never-started.
- `SupervisionFailed`: the child died on its own mid-call; EVE-16
  semantics already apply (exit status carried).

## Bounds

Cancel is bounded by `drain_deadline` plus one kill-and-reap per
leftover (a killed child reaps promptly). Cancel never blocks on the
supervisor lock: signal and terminate use pre-distributed child
controls (cached at admit), so a worker blocked inside a long call
cannot stall cancellation. The only pacing loops are 1 ms production
polls (drain, grace), which no test timing depends on.

## Platform limits (explicit)

- v0 terminates **direct children only** via safe-std kill. A plugin
  that double-forks detaches grandchildren beyond v0 reach:
  process-group termination needs platform signal APIs outside the
  workspace's safe-std boundary (`unsafe_code = "forbid"`), so it is
  future hardening, documented here — never claimed.
- Cooperative cancel needs a plugin that observes notifications; v0
  protocol plugins ignore them by design and always take the
  escalation path. The `cancel-ack` fixture proves the cooperative
  branch; `ignore-eof` proves the escalation branch.
- `Drop` on the session kills leftovers best-effort; explicit
  `cancel` + `shutdown_all` is the complete teardown (kill, reap,
  outcomes recorded).
