# Bounded context and compaction hooks v0 (EVE-36)

The journal only grows: compaction appends a summary entry and narrows
future views; it never deletes, rewrites, or seals past records
(`compaction_appends_only_never_rewrites`). Any test that confuses
the two — asserting the journal shrank, or replaying fewer
authoritative facts after compaction — fails the item
(`assert_dense_chain` and the record-count assertions in every fixture
here check exactly that).

**What the bounded view actually bounds — corrected against the code.**
An earlier draft of this document opened "Model context is a bounded
view over history, never history itself", which describes an intent
the shipped loop did not implement. In `eve-loop` the
`ContextBudget` is consumed in exactly one place: `maybe_compact`,
*after* the turn commits, to decide whether `dropped > 0` means
compaction is due. The selected window was not fed to the provider —
nothing between `budget.select(&events)` and the compactor's
candidates read `window.included` except the dropped-prefix walk that
builds the hook's `detail`. So the bound governed *when the session
summarizes*, not the bytes handed to a model; the turn's own
`max_turn_bytes` and the admission bound were the byte caps actually in
force on a turn.

**That has changed, and this section has to say so.** The window is now
fed to the provider: the model's conversation is the journal's turns
with the covered prefix replaced by the summary that stands for it
(`docs/design/model-context-v0.md`). What the compaction covers and
what the model is given are the same range, so the summary is not a
receipt — it is what the model reads instead of the history it
summarises, and it is the model's own words.

**The two bounds are still different, and the gap that is left is
narrower.** The *model's* window is `turn::context_budget`, the
per-model input ceiling: it covers this turn's question, the tool
schemas and the conversation's earlier turns, admitted as a bounded
suffix of whole exchanges. The *compaction* budget is still
`COMPACT_BUDGET_BYTES`, a fixed byte count rather than the model's real
window, so it compacts far too eagerly for a million-token model and
not at all for a small one (`docs/reviews/pi-gap-tasklist.md`). Making
the compaction budget follow the model's real window is what is left of
G5.

## Budgeting (core-owned, `eve_core::context`)

`ContextBudget { max_bytes: u64 }` (zero refuses everything except the
root marker — a degenerate config, still total). Given oldest-first
`ContextEvent { sequence, branch, bytes, protected }` slices, core
selects the view:

- Walk from the most recent event backward, admitting each event whose
  byte sum still fits. **What this does not do is stop at the first
  event that does not fit**, so the admitted set is not always a
  suffix: a single oversized newest event leaves a hole, and older small
  events behind it are still admitted. Concretely, with a budget of 50
  over `[10, 100]` the window keeps the 10-byte oldest event and drops
  the 100-byte newest one — a prefix, not a suffix. *(This corrects an
  earlier draft, which said the view "is the admitted suffix" and cited
  `selects_most_recent_fitting_suffix`; that describes the common case
  where the newest events fit, not this one.)*

  The consequence is worth a decision rather than a footnote. The point
  of a context window is that recent context wins, and the shape above
  inverts that exactly when it matters most — a big recent tool output
  followed by small older text drops the tool output and keeps the old
  text. Whether the walk should stop at the first non-fitting event
  (making the view a genuine newest-fitting suffix, and possibly empty)
  or keep packing is a behaviour choice, not a wording fix, so it is
  recorded here rather than changed.
- `protected` entries (turn markers, compaction summaries, and the
  session root) are always admitted even when the budget is blown —
  protection is about navigability, not size: an oversized input is
  still journaled whole, and the view degrades to protected-only
  rather than lying about coverage
  (`protected_entries_always_admit_even_past_budget`; the newest
  fitting suffix is `selects_most_recent_fitting_suffix`, and a zero
  budget admits only protected entries
  (`zero_budget_admits_only_protected`)).

  Whatever selection policy is chosen, the reported counts must partition
  the input: every event is included or dropped, never both and never
  neither, across a spread of budgets
  (`every_event_is_either_included_or_dropped_and_never_both`,
  `the_partition_holds_across_a_spread_of_budgets`). This is the
  "degrades rather than lying about coverage" claim stated as
  arithmetic, and it is deliberately independent of which events are
  picked. An event counted on both sides inflates a host's totals; one
  counted on neither understates what was discarded — and since
  `dropped_events > 0` is the *only* signal that compaction is due, an
  undercount is a silent failure to summarize. The protected case is
  the sharp one: a protected entry is admitted even when the budget is
  blown, so its bytes sit inside the budget while its size exceeds it,
  and counting it as dropped would put one event on both sides.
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

  **That contiguity does not hold today**, and it is the same defect as
  the selection walk above, seen from the provenance side. The
  compaction walk takes every journal sequence *not* included in the
  view, and writes `first`/`last` as the minimum and maximum of that
  set. When the selection admits a hole, the candidates are not
  contiguous and the header describes a range the summary never
  covered. Concretely, over `[1:5, 2:100, 3:5, 4:100]` with a 50-byte
  budget the view keeps `[1, 3]`, the candidates are `[2, 4]`, and the
  header claims `first=2 last=4` — covering sequence 3, which was in
  the view and was never summarized.

  That matters because the "no summary already covers the dropped
  prefix" check reads this range. A sequence the header claims but never
  summarized would be treated as already covered, so its facts could be
  dropped without ever passing through a summary. Fixing the selection
  walk fixes this with it; recording it here so the two are not read as
  independent. The shape is now reproducible — a single turn whose text
  records alternate small, oversized, small, oversized hands the hook
  `[2, 4]` and journals `first=2 last=4` with sequence 3 sitting inside
  the claimed range
  (`a_hole_in_the_view_yields_a_non_contiguous_summary_header`, which
  measures the candidate set the hook actually received as well as the
  header it wrote). It is a characterisation of this defect, not an
  endorsement of the walk: the selection *policy* stays deliberately
  unpinned (`every_event_is_either_included_or_dropped_and_never_both`
  in `eve-core` records that the walk is an open decision), so **fixing
  the walk has to move this fixture and this paragraph together**.
- The summary body is host-produced text, bounded like any admission
  (`max_output_bytes`); oversize summaries fail closed — the hook
  error path, not a truncated provenance claim.
- Summaries are `protected` in every future selection, and custom
  entries from other plugins are never eligible for coverage: only
  the loop may summarize, and only message/admission/settlement/turn
  facts fall inside a covered range. Foreign custom entries always
  survive outside summaries
  (`foreign_custom_compaction_header_cannot_forge_coverage` — a custom
  entry wearing the compaction schema header is still not eligible,
  so a plugin cannot forge coverage over another plugin's facts).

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
  journaled and becomes eligible again next turn
  (`failed_compaction_completes_with_history_intact`: three turns, the
  first ineligible, two hook failures, `compactions_done == 0`, no
  summary journaled, and the dense chain and record count unchanged).
- `RunReport` gains `compactions_done` and `compactions_failed`.
  Resume rebuilds nothing: the next `open` replays, the window is
  recomputed from durable facts, and an already-journaled summary
  suppresses re-compaction of its range (provenance survives restart)
  (`resume_suppresses_recompaction_of_provenanced_range`). An oversize
  summary fails closed rather than journaling truncated provenance
  (`oversize_summary_fails_closed`), and an oversized input still
  journals whole (`oversized_input_journals_whole_and_compacts`).

## Branch context

Selection walks session-wide sequence order across branches (branches
are labels with ancestry, EVE-35): a fork's view includes the shared
prefix tail it fits, and a summary covering `first..=last` covers both
branches' facts in that range
(`branch_context_shares_covered_prefix`). The summary header records
the branch
the loop was bound to when compacting — advisory, not a boundary.

## Gates (no network, no paid calls)

`crates/eve-loop/tests/compact.rs`, all against the real loop and a
scripted provider: the oversized-input path
(`oversized_input_journals_whole_and_compacts`), the branch-context
path (`branch_context_shares_covered_prefix`), the failed-compaction
path (`failed_compaction_completes_with_history_intact`), the resume
path (`resume_suppresses_recompaction_of_provenanced_range`), the
oversize-summary refusal (`oversize_summary_fails_closed`), the
forged-coverage refusal
(`foreign_custom_compaction_header_cannot_forge_coverage`), the
on-demand summarisation entry point (`compact_now_summarizes_on_demand`),
and the zero-turn bound (`zero_turn_bound_never_polls_provider`).
Journal-intact proofs ride along in every case: `assert_dense_chain`
requires the sequence chain to stay dense and the record counts are
asserted exactly, so history is provably the same size before and
after every compaction path. The core selection itself is unit-tested
in `crates/eve-core/src/context.rs` (`selects_most_recent_fitting_suffix`,
`protected_entries_always_admit_even_past_budget`,
`zero_budget_admits_only_protected`), and the workspace-wide EVE-03
gates and repeated default-parallel runs cover the rest.
