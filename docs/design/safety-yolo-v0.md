# Safety posture: YOLO by default, no shipped deny list

> **Posture change (2026-11-12):** `tool/shell` and `bash/run` are no
> longer built-in hard denies. Eve ships an **empty** deny list; every
> restriction is the operator's own `policy.deny_tools`. This supersedes
> the previous "YOLO except two names you can never run" posture, which
> was the one restriction the field does not have. The change is specified
> together with the fullscreen surface in
> [`tui-return-v0.md`](tui-return-v0.md); it lands in the same commit as
> the surface return because it changes what the docs promise.

The production CLI runs a mutable `Allow` default: cataloged tools with
valid arguments run without a prompt unless the operator has named them
in `policy.deny_tools` or selected a stricter policy with `/policy`. The
approval gate is authorization, not containment; an allowed subprocess
still has the ambient authority of the user running Eve. Command
trust/destructive labels in `docs/design/pi-command-platform-v0.md` are
discoverability metadata and do not change this policy.

## Tool approval

- **Default:** a fresh session starts with `Allow`. Schema-invalid and
  unknown tool calls still refuse. The default does not classify tool
  names or inspect shell arguments to decide whether a command looks
  destructive.
- **No built-in denies:** `tool/shell` and `bash/run` are ordinary catalog
  entries under the same gate as every other tool. A model call to either
  one and a user-typed `!command` escape take the same path: allowed
  without a prompt under `Allow`, prompted under `Ask`, refused under
  `Deny`. There is no list the host consults before the policy, so there
  is no name an operator cannot release.
- **`policy.deny_tools` is the whole restriction surface:** the only active
  tool-policy setting in user/project config. It accepts comma-separated
  exact names; user and project entries union, duplicates collapse, and
  `*` and `?` are literal characters, not wildcards. It can only add
  denials; there is no `policy.allow_tools` grant list. Invalid or
  unreadable policy config stops startup instead of silently dropping a
  requested restriction. The old `policy.destructive_ask` key remains
  accepted only as a migration no-op and produces a deprecation notice.
  Empty by default — the operator who wants the old posture writes
  `policy.deny_tools = "tool/shell,bash/run"` and gets exactly it.
- **Explicit session policy:** `/policy allow|ask|deny` changes and persists
  the mutable default for that session root. Under `Ask`, the line CLI and
  the fullscreen surface both print the approval question and wait for an
  answer; one affirmative answer grants that tool for the session. A
  headless `eve exec` cannot ask, so an Ask call fails closed rather than
  hanging or granting.
- **Posture reporting:** the startup posture line names the current default,
  the currently denied names (from config alone, and saying "none" when
  the list is empty), the project trust standing, and the boundary Eve does
  not provide.

The word `hard deny` survives only as a *config* concept: a name in
`policy.deny_tools` is denied ahead of the approval gate, logged as
`DeniedByHardDeny`, and cannot be released by `/policy allow`, a per-tool
rule, or a restored session grant. What changed is that the host no longer
supplies any such name itself. The mechanism is unchanged; the default
content is empty.

The shared approval API also retains explicit per-tool rules and an
optional shape-based Ask gate for callers that deliberately select them;
the production CLI default does not enable that gate. The headless fleet
adapter is a separate explicit caller and arms its own Ask gate for its
synthetic worker catalog.

## Project trust and execution boundary

- **Project trust (`ask`/`always`/`never`).** The first open of a project is
  undecided: foreign docs (`AGENTS.md`, `CLAUDE.md`) still load, and the
  session says so with a `/trust` hint. `/trust always` records comfort,
  `/trust never` drops foreign docs immediately and keeps them out of
  refreshes, and `/trust forget` restores the undecided load. Decisions
  persist per canonical project path in `$HOME/.config/eve/trust`
  (`EVE_TRUST_FILE` override), a decisions-only file created 0600 and
  written atomically; they contain no credentials.
- **Sandbox modes:** `--sandbox off|workspace|read-only` retain their
  fail-closed scoping for supported tools. `workspace` and `read-only`
  still refuse out-of-root writes and mutating calls regardless of the deny
  list; the flag scopes *where* a permitted call may act. It does not
  sandbox subprocess plugins.
- **No containment claim:** subprocess plugins run with ambient user
  authority and are not sandboxed. Conformance is a wire audit, not a
  security audit. Project trust is a prompt-injection speed bump, not
  isolation; run untrusted repositories and plugins in a container or VM.

**Because the deny list now starts empty, the honest sentence is
shorter.** A fresh Eve session can run a shell command, edit a file, and
reach the network through a plugin, with no prompt. That is the field's
default and it is now Eve's; the mitigation is the operator's deny list,
`/policy ask`, and `--sandbox`, not a built-in wall. Never describe Eve as
containing a run, limiting what a permitted tool can do, or sandboxing a
plugin.

## What the operator can still rely on

- **Schema-invalid and unknown calls refuse** — that is a catalog rule, not
  a deny list, and it is unaffected.
- **`--sandbox read-only` refuses a mutating call** by shape, whatever the
  policy default says.
- **A denied name is denied** for the exact-name set the operator wrote,
  and a config the host cannot parse stops startup rather than quietly
  dropping the restriction.
- **The posture line is truthful** — it names the current default and the
  current deny list, including "none".

## Regression coverage

The contract is pinned by
`tool_policy_config_unions_exact_denies_and_ignores_legacy_flag`,
`configured_deny_tools_blocks_a_valid_edit_without_dispatch`,
`hard_denies_cannot_be_overridden_or_dispatched` (now hosting its own
deny list rather than reading the removed builtin one),
`policy_default_survives_reopen`, and the explicit-Ask interactive and
headless fixtures. Two promises replace the old pair:
`a_shell_call_runs_under_the_allow_default` proves the empty default
dispatches `tool/shell`, and
`the_shipped_tool_deny_list_is_empty` proves no builtin name exists to
release. Trust-store and sandbox fixtures stay separate from tool
authorization, so they cannot accidentally read as containment.

The `read-only` sandbox still refuses a mutating call by shape — that
is the one boundary a `/policy allow` never reached and still does not.
The `workspace` sandbox's own containment is now covered by
`exec_workspace_contains_a_running_shell`: while the shell was a
built-in hard deny it never reached the executor, so the namespace's
containment had no fixture of its own. It has one now, and the
exact-name denial keeps its own fixtures —
`exec_workspace_cannot_relax_the_exact_shell_denial`,
`exec_workspace_denies_shell_independent_of_arguments`, and
`exec_default_sandbox_blocks_invoked_shell_by_exact_name` — with the
operator's `policy.deny_tools` supplying the name each time.
