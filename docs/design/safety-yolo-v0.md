# Safety posture: YOLO by default, exact hard denies

The production line CLI uses a mutable `Allow` default: cataloged tools
with valid arguments run without a prompt unless an exact tool name is
hard-denied or the operator selects a stricter policy. The approval gate
is authorization, not containment; an allowed subprocess still has the
ambient authority of the user running Eve. Command trust/destructive
labels in `docs/design/pi-command-platform-v0.md` are discoverability
metadata and do not change this policy.

## Tool approval

- **Default:** a fresh session starts with `Allow`. Schema-invalid and
  unknown tool calls still refuse. The default does not classify tool
  names or inspect shell arguments to decide whether a command looks
  destructive.
- **Immutable exact-name hard denies:** the production CLI always denies
  `tool/shell` and `bash/run`. This applies to model calls and user-typed
  `!command` escapes, including `eve exec -- '!command'`; a sandbox flag,
  `/policy allow`, a per-tool `Allow`, or a restored session grant cannot
  release either name. The decision is by exact tool name, not by command
  text or argument pattern.
- **Additive config restrictions:** `policy.deny_tools` is the only active
  tool-policy setting in user/project config. It accepts comma-separated
  exact names; user and project entries union, duplicates collapse, and
  `*` and `?` are literal characters, not wildcards. It can only add
  denials; there is no `policy.allow_tools` grant list. Invalid or
  unreadable policy config stops startup instead of silently dropping a
  requested restriction. The old `policy.destructive_ask` key remains
  accepted only as a migration no-op and produces a deprecation notice.
- **Explicit session policy:** `/policy allow|ask|deny` changes and persists
  the mutable default for that session root. Hard-denied names remain
  unavailable under every default. Under `Ask`, the line CLI prints the
  approval question and waits for an answer; one affirmative answer grants
  that tool for the session. A headless `eve exec` cannot ask, so an Ask
  call fails closed rather than hanging or granting.
- **Posture reporting:** the startup posture line names the current default,
  the exact hard-denied names (including config additions), the project
  trust standing, and the boundary Eve does not provide.

The shared approval API retains explicit per-tool rules and an optional
shape-based Ask gate for callers that deliberately select them; the
production CLI default does not enable that gate. The headless fleet adapter
is a separate explicit caller and arms its own Ask gate for its synthetic
worker catalog. Neither optional Ask policy weakens the CLI's immutable
hard-deny set.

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
  fail-closed scoping for supported tools. They do not override a hard
  denial, and they do not sandbox subprocess plugins.
- **No containment claim:** subprocess plugins run with ambient user
  authority and are not sandboxed. Conformance is a wire audit, not a
  security audit. Project trust is a prompt-injection speed bump, not
  isolation; run untrusted repositories and plugins in a container or VM.

## Regression coverage

The contract is pinned by `tool_policy_config_unions_exact_denies_and_ignores_legacy_flag`,
`hard_denies_cannot_be_overridden_or_dispatched`, the production
`production_hard_deny_blocks_bash_run_with_executor_available` and
`configured_deny_tools_blocks_a_valid_edit_without_dispatch` fixtures,
`policy_default_survives_reopen`, and the explicit-Ask interactive and
headless fixtures. The config tests verify exact-name union and reject a
grant-list key. Trust-store and sandbox fixtures remain separate from tool
authorization, so they cannot accidentally make the hard-deny boundary
look like containment.
