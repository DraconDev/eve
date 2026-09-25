# Approval prompts (EVE-58)

`!command` escapes are real tool calls: `tool/shell`, the one
entry in the chat loop's catalog, dispatched through the
`ApprovalGate` like any plugin tool. The policy default is
`Allow` (escapes run, as before); `/policy [allow|ask|deny]`
reports or switches it mid-session. Prior audit rows stand — the
log is append-only truth.

## The three rules

- **Allow**: dispatch at once. The grant records `AllowedByPolicy`;
  call frames plus bounded output journal; the view shows the
  output and a view-local `[approval tool/shell: …]` line naming
  the authority.
- **Deny**: dispatch headless (no approver consulted). Nothing
  runs; the `DeniedByPolicy` row journals as its own
  approval-record turn, shown back verbatim so view and journal
  converge. The loop itself journals nothing on deny — a pinned
  core invariant — so the session transcripts the decision
  exactly once at its own layer.
- **Ask**: the first escape pauses for the active frontend approval prompt
  (`y allow / n deny: allow tool/shell <command>?`), rendered from the
  existing `PermissionPrompt` with the decision hint first. `y` seeds one approval and dispatches — the gate caches
  it, so later escapes skip the prompt and record
  `AllowedBySession`. `n` seeds one refusal and still dispatches,
  so the `DeniedByAsk` row exists before it journals; refusals
  never cache, so the next escape re-prompts. `Esc` backs out:
  nothing runs, nothing journals, no audit row. Other keys are
  swallowed while the modal owns the keyboard.

## Machinery

- The gate's `Approver` hook is a `OneShot`: exactly one seeded
  answer per prompt; a second `decide` — or any prompt the UI
  never showed — fails closed. Session peeks (`rule_for`,
  `session_approvals`) record nothing; only the dispatched
  `check` writes the audit row.
- Args are exactly `{"command": "…"}` (hand-rolled codec: the CLI
  ships no JSON dependency, and the gate schema-validates before
  the executor decodes). Anything else fails closed.
- The executor stashes rendered output for display; the echoed
  `$ command` line excerpts at 512 chars so granted output always
  fits the admission bound (both capped streams plus slack).
- Call ids are `shell-{n}` from a session counter — unique per
  session, stable in the journal.
