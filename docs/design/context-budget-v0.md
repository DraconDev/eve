# Bounded context and compaction hooks v0 (EVE-36)

Model context is a bounded view over history, never history itself.
The journal only grows: compaction appends a summary entry and narrows
future views; it never deletes, rewrites, or seals past records.
Any test that confuses the two — asserting the journal shrank, or
replaying fewer authoritative facts after compaction — fails the item.

## Budgeting (core-owned, `eve_core::context`)

`ContextBudget { max_bytes: u64 }` (zero refuses everything except the
root marker — a degenerate config, still total). Given oldest-first
`ContextEvent { sequence, branch, bytes, protected }` slices, core
selects the view:

- Walk from the most recent event backward, admitting while the byte
  sum fits; the view is the admitted suffix in original order.
- `protected` entries (turn markers, compaction summaries, and the
  session root) are always admitted even when the budget is blown —
  protection is about navigability, not size: an oversized input is
  still journaled whole, and the view degrades to protected-only
  rather than lying about coverage.
- The result is `ContextWindow { included, dropped }` where `dropped`
  counts events (and bytes) excluded from the view. `dropped > 0` is
  the exact signal that compaction is due — never a guess, never a
  heuristic about content.

Selection is pure: no I/O, no locks, no policy. Hosts feed it replayed
facts; core returns which facts fit.

## Compaction summaries (journaled provenance)

A compaction summary is a `Custom` entry like any other, with schema
`eve/loop-compact-v0` and plugin `eve-loop`:

```
eve/loop-compact-v0\nfirst=<seq> last=<seq> branch=<id> bytes=<n>\n<summary>
```

- `first..=last` is the covered sequence range (contiguous,
  session-wide); `bytes` is the covered byte total being summarized.
- The summary body is host-produced text, bounded like any admission
  (`max_output_bytes`); oversize summaries fail closed — the hook
  error path, not a truncated provenance claim.
- Summaries are `protected` in every future selection, and custom
  entries from other plugins are never eligible for coverage: only
  the loop may summarize, and only message/admission/settlement/turn
  facts fall inside a covered range. Foreign custom entries always
  survive outside summaries.

## The hook (explicit, fallible, host-owned)

```rust
trait CompactPolicy {
    fn summarize(&mut self, covered: &[ContextEvent], detail: &[u8]) -> Result<Vec<u8>, String>;
}
```

- The loop calls the hook exactly when a turn's post-commit window
  reports `dropped > 0` and no summary already covers the dropped
  prefix. One hook call per turn at most; the hook sees event
  metadata plus the covered payload bytes (`detail`, bounded by the
  same admission cap — the hook never gets an unbounded dump).
- Hook failure (error return) is ordinary: the turn still commits,
  the next view falls back to protected-plus-tail, and the failure is
  counted in `RunReport.compactions_failed`. No retry storm, no
  blocked loop, no missing history — the dropped prefix stays
  journaled and becomes eligible again next turn.
- `RunReport` gains `compactions_done` and `compactions_failed`.
  Resume rebuilds nothing: the next `open` replays, the window is
  recomputed from durable facts, and an already-journaled summary
  suppresses re-compaction of its range (provenance survives restart).

## Branch context

Selection walks session-wide sequence order across branches (branches
are labels with ancestry, EVE-35): a fork's view includes the shared
prefix tail it fits, and a summary covering `first..=last` covers both
branches' facts in that range. The summary header records the branch
the loop was bound to when compacting — advisory, not a boundary.

## Gates (no network, no paid calls)

Oversized-input fixture (one event past budget journals whole; view
degrades to protected-only), branch-context fixture (fork shares the
covered prefix), failed-compaction fixture (hook errors every turn:
loop completes, history intact, failures counted), resume fixture
(summary journaled before restart suppresses re-compaction after),
journal-intact proofs (high-water and record counts identical before
and after every compaction path), plus the workspace-wide EVE-03
gates and repeated default-parallel runs.
