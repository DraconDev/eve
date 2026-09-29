# Diff view and checkpoint/restore (EVE-59)

## Proposed edits render as diffs

`/edit <path> :: <old> :: <new>` (`\n` decodes to newline)
proposes a file edit. The session previews first — reads the
file, requires the anchor exactly once — and refuses before
anything journals when the anchor is missing, ambiguous, the
path is a directory, unreadable, binary, or oversized (1 MiB),
or old equals new (`edit_bad_anchors_refuse_before_journal`; the
applied path and its diff are `edit_applies_unique_anchor_and_diffs`). The preview renders through
`render_unified_diff` (single hunk, `---`/`+++`/`@@` headers,
3 lines of context, 200-line cap with marker) and becomes the
Ask prompt detail (excerpted at 2048 chars). The proposal then
dispatches as a real `tool/edit` call through the same gate as
`tool/shell`: the grant journals the full diff (capped at
8 KiB) as the call output; a TOCTOU drift between preview and
dispatch fails the call with the cause in the settle frame.
Denied edits journal the approval record like any denial.

The renderer is exact for one-region replacements (the edit
case) and degrades to one wide hunk for far-apart changes —
documented, not hidden. No newline-at-EOF tracking in v0
(line-based).

## Checkpoint/restore

`/checkpoint <name>` snapshots every segment file's bytes
(sorted, in-memory; `*.lock` sidecars and subdirectories are
not journal state — mirroring the writer's own filter).
Both sides of that filter are pinned, because the failure they
prevent is silent: capture skips strays
(`a_checkpoint_never_captures_or_rewrites_lock_sidecars` plants a lock
sidecar and a subdirectory inside the journal dir and requires neither
to reach the snapshot, with the real journal still captured so the
pass is not vacuous) and restore leaves a live sidecar byte-identical
rather than overwriting it with a stale copy.
`/restore <name>` writes the snapshot back (removing anything
newer), reopens the loop through the one construction path,
and rebuilds the view from the journal. Turn numbering,
compaction coverage, and quotas recompute from the restored
bytes; the restored segments are byte-identical to the
snapshot (gated by test, `checkpoint_restores_byte_exact_state`, and
across a reopen in `checkpoints_survive_reopen_and_restore`). Session
approvals reset — a restored past never inherits the future's grants
(`restore_checkpoint_resets_persisted_grants`, with
`session_grant_survives_reopen` proving the reset is the restore's
doing and not a general loss). Unknown names refuse
with the state untouched, and an overwrite keeps the previous
snapshot until the swap lands
(`checkpoint_overwrite_keeps_the_previous_snapshot_until_the_swap`); a
torn snapshot is skipped with a notice rather than restored blind
(`torn_checkpoint_is_skipped_with_a_notice`).

Boundaries, stated plainly: edited *files* stay edited
(filesystem state is outside session state); a failed reopen
leaves the session parked on an error (loud, not silent); the
old loop must drop before the reopen because the session lock
refuses same-process double-opens by design (restore parks a
throwaway loop on a temp dir to release the lock first).
