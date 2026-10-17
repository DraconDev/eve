# Plain CLI prompt/result contract

This decision supersedes fullscreen-terminal recommendations in the earlier
TUI and web-retirement designs. The preserved TUI under `archive/tui/` is
reference source, not an active alternative frontend.

## Supported interaction

- `eve` and `eve chat [session-root]` run a plain line-oriented prompt loop.
  No raw mode, alternate screen, cursor redraws, token animation, or live
  transcript. EOF and `/quit` leave cleanly. Each ordinary line submits one
  prompt; successive lines share the same durable session.
- `eve exec` remains one-shot and pipe-safe. It does not consume additional
  piped lines as approval answers: an unresolved approval fails closed.
- During execution, default output is limited to necessary questions and
  actionable errors. A settled result is printed once. Diagnostic commands
  may deliberately print history/logs; normal execution never requires the
  operator to watch the terminal.
- Approval questions state the tool, relevant detail, and grant scope; only
  an explicit affirmative answer allows the operation. EOF, interruption,
  or an invalid answer must never grant permission.
- Provider/tool cancellation remains cooperative and bounded by the existing
  execution deadlines. Ctrl-C must stop work without publishing a successful
  result for a cancelled turn. Ordinary terminal input uses line discipline,
  not a fullscreen keystroke/mouse adapter.
- Transport-neutral `eve-frontend` models, execution state, approval policy,
  journals, replay, and explicit developer `plugin dev --watch` remain active.
  Presentation-specific commands cannot silently open archived UI surfaces.

## Developer utilities (explicitly not session UX)

- `eve plugin dev [dir]` builds a scaffolded plugin dir once, prints one
  conformance report, and exits with the report's status. It never opens
  a session and never watches anything.
- `eve plugin dev [dir] --watch` stays up after the first report and
  re-runs on mtime changes until interrupted. The flag is opt-in per
  invocation; the session prompt loop has no watch mode, polls no
  filesystem, and rebuilds nothing. An author who wants rebuilds runs
  the dev loop; an operator who wants answers runs the prompt loop.
- Process fixtures pin both halves: the one-shot refusal on a bare dir
  (`crates/eve-cli/tests/plugin_dev.rs`) and the watch loop surviving
  past its first poll interval, alongside the `dev_once` unit fixtures
  for scaffold detection and offline build failure.

## Migration seams and verification

`ChatSession` remains the execution owner. The plain adapter submits through
its existing turn/policy path with a no-op draw callback: intermediate model
fragments update state but are never printed. Pending questions are exposed
explicitly to the line adapter, not handled by a screen event loop. Result
selection is scoped to the current invocation so a failing or empty turn
cannot accidentally reprint an earlier assistant answer.

Archive the old driver/theme code and renderer tests with provenance before
removing active dependencies. Retire the TUI claim-loop gate with the claims
it validated, rather than weakening it into a vacuous active check. Keep the
plugin protocol guide and its wire facts unchanged. Keep unused vendored
sources as offline build inputs; remove dependencies only from the active
Cargo graph and refresh the root lockfile offline.

Process tests must cover multiple input lines, required approval questions,
EOF/refusal, final-only output, one-shot/piped use, actionable errors and
cancellation without requiring a live provider or credentials. Local provider
fixtures can prove that intermediate fragments remain absent from output.
Test active dependency reachability and intentional retirement behavior.
Run the bounded repository quality and negative-fixture gates after migration.
