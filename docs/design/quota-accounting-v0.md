# All-files quota accounting v0 — EVE-11

Companion to `session-journal-v0.md` (EVE-08), `session-writer-v0.md` (EVE-09),
and `segment-rollover-v0.md` (EVE-10). This milestone puts a finite,
configurable session budget under every core-managed byte. Same lossless
policy: exhaustion stops admissions with a typed refusal, never deletes
history. No real session data is touched; tests use fixture roots only.

## Budget

One finite budget per session: `QuotaConfig { budget_bytes: u64 }` with a
recommended default of 1 GiB (an engineering choice, not a measured target;
see `eve-architecture.md`). The budget is explicit host configuration on every
open: only the durability mode persists in header metadata, so reopening with
a different `QuotaConfig` enforces the new limit. A quota change is an
explicit owner action, never automatic.

## Categories and session-root scan

The accounted set is everything under the session root:

- segments (`seg-*.evej`) and their sizes as sealed plus active head;
- recovery evidence sidecars (`*.recovery`) and lock files (`*.lock`);
- snapshots old and new (`snap-*`), snapshot scratch (`*.tmp`), and reserved
  snapshot output not yet written;
- rollover/snapshot temporary files and projection/index caches;
- per-file metadata and allocation overhead (below);
- outstanding reservations for admitted-but-unsettled work.

Opening a session scans the whole root and classifies every file. Crash
leftovers (`*.tmp`, orphan sidecars, empty trailing segments) are counted,
never ignored: restart accounting equals pre-crash accounting plus any
torn-tail truncation delta. A file matching no known category refuses the
open visibly (`Corrupt("foreign file in session root")`) — the root is
core-managed, and silent strangers would break the budget promise.

## Overhead rule

Accounting must be deterministic without `stat` block-size dependence, so
overhead is a fixed rule, not a filesystem measurement: every accounted file
contributes `len.next_multiple_of(4096)` for allocation plus 256 bytes of
dirent/inode metadata. Tests compute expectations exactly from lengths.

## Reservation protocol

No side-effecting admission happens without a prior reservation:

1. Before dispatch, reserve the worst case: frame bytes plus a fresh segment
   header when rollover will trigger, plus overhead for any new file.
2. If `accounted_total + reservation > budget`, reject with
   `storage_quota_exceeded` before any admission I/O; the failed admission leaves no
   files, no empty segments, and no reservations behind. (Lock acquisition
   and root-directory creation precede quota on open for safety; their bytes
   are counted in the opening scan.)
3. On settle, replace the reservation with actuals and release the
   difference; on admission failure, release the whole reservation.

Outstanding reservations count toward the budget until settled or released,
so concurrent admissions cannot overshoot through interleaving.

## Exhaustion behavior

A budget-exhausted session stops new turns, settles already-admitted work
within its reservations, and exposes the session read-only for replay/export.
`append` (and segment rollover that would need a new file) returns the typed
refusal; `replay`, `summaries`, and `high_water` keep working. Regaining
capacity requires explicit owner-authorized deletion/export or a quota change;
external exports and ambient-authority plugin writes are outside the
core-managed budget.
