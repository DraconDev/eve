# Exec mode and tool sandbox (EVE-62)

## `eve exec`

`eve exec [session-root] [--sandbox off|workspace|read-only]
[--] <prompt...>` runs one headless turn: no TUI, the reply
prints on stdout, and the exit code says what happened.

- Exit 0: the turn completed (reply on stdout)
  (`exec_turn_prints_reply_and_exits_zero`).
- Exit 1: the turn was refused or failed (reason on stderr) —
  unknown slashes (`exec_unknown_slash_exits_one`), mention refusals,
  sandbox denials, provider failures, or a stuck Ask approval (no
  keyboard exists to answer it, so pending approval fails the run
  instead of hanging CI). A failed call does not poison the next turn
  (`exec_turn_rejects_a_failed_call_before_a_later_success`).
- Exit 2: CLI usage (no prompt, unknown flag, bad sandbox name)
  (`exec_without_prompt_exits_two`); each test gets its own session
  root, so the runs are independent (`exec_roots_are_unique_per_test`).

A single bare token is always the prompt; naming a root needs a
prompt too. The turn journals exactly like its interactive twin,
so `eve usage` and `/resume` see exec turns. Without a logged-in
provider the echo fallback answers (exit 0) — CI over real models
needs `eve login` first.

## Sandbox ladder

One `Sandbox { level, root }` is shared by the session and tool
executor; the root is the canonical project directory captured at
open.

| Level | Shell | Edit | Reads/chat |
|---|---|---|---|
| `off` (default) | normal process CWD, no checks | no checks | unaffected |
| `workspace` | host shell uses a Linux private namespace: minimal tmpfs root, read-only system binds, project mounted **read-only** at `/workspace`; loadout subprocesses remain ambient and are not contained | canonical host-edit target must stay under root; symlink escapes and hardlink aliases refuse; scoped loadout filesystem calls retain their plugin-root check | unaffected |
| `read-only` | host shell and mutating loadout calls are refused before dispatch | host and loadout edits/writes are refused before preview/dispatch | unaffected |

`read-only` is a pre-dispatch refusal on both surfaces, and a refusal
is visible without an approval record — the model is told, and nothing
is billed for a call that never ran
(`sandbox_read_only_refuses_tools`,
`read_only_refuses_mutating_loadout_tools_before_dispatch`,
`model_sandbox_refusal_is_visible_without_an_approval_record`).

`workspace` is enforceable for the host shell, not a claim of
subprocess isolation. The active loadout's `bash/run` child retains
ambient user authority even in this mode; use an external container
when that boundary matters. `read-only` is a separate fail-closed
refusal and does reject those mutating loadout calls before they run.
`workspace` is enforceable, not a CWD hint. On Linux `unshare`
creates a user+mount namespace, a private tmpfs root is populated
only with read-only runtime directories needed by `/bin/sh`, and
the project is the only host directory mounted at `/workspace`,
and that bind is read-only for shell commands. Therefore absolute
paths, `cd ..`, symlinks, and hardlink aliases cannot modify host
files: they reach only read-only runtime binds or the namespace's
disposable tmpfs root. Persistent project writes use `tool/edit`,
which performs the actual-target checks below.
Namespace setup is fail-closed: if `unshare`, mounts, or `chroot`
are unavailable, the tool returns a sandbox error and does not run.
Non-Linux builds reject `workspace` rather than silently degrading
it to a CWD change: the non-Linux branch of the shell spawn returns
"sandbox workspace is unavailable on this platform" before any process
exists, so the ladder fails closed rather than pretending.

Edit checks use `canonicalize` on the root and existing target,
then require a component-safe root prefix (`sandbox_workspace_confines_edits`).
Existing target metadata
rejects directories and files with multiple links (`nlink > 1`),
so a symlink escape or hardlink alias cannot redirect the write
(`sandbox_workspace_edit_links_refuse_end_to_end`, which plants both a
symlink and a hardlink alias and requires the edit to refuse).
Preview and executor dispatch both re-resolve the target; preview
runs only after the first check, and the executor checks again
before applying.

Enforcement is two-deep: the session refuses before approval (no
prompt, no audit row — fail-before-billing, and a goal/tool mutation
cannot be reached through the executor at all
(`a_model_cannot_reach_a_goal_mutation_through_the_executor`)), and the
executor re-checks at dispatch. This is a deliberate defense against
stale approval state and ordinary TOCTOU movement; a future kernel API
can tighten the final write primitive without changing the ladder.

Recommended CI: `eve exec <root> --sandbox workspace -- <prompt>`.
