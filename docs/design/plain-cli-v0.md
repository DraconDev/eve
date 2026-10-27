# Plain CLI prompt/result contract

This decision superseded fullscreen-terminal recommendations in the
earlier TUI and web-retirement designs, and it has since been amended
by `docs/design/tui-revival-v0.md`: the fullscreen surface came back
as `eve tui` by name, and this contract covers the bytes the line
loop has always owned - a pipe, a redirect, a script, `eve chat` by
name, and a bare `eve` on a terminal as well.

What did not change is the contract itself. The line loop is still
one bounded line in, one settled result out, no escape sequences ever,
and the terminal still lives in one module of the renderer crate
(`crates/eve-tui/src/term.rs`) with the line surface naming no
terminal crate at all. The archived driver and session-integration
snapshot stay under `archive/tui/` as reference source; the renderer
is in-tree at `crates/eve-tui` and a shipped binary uses it again.

## Supported interaction

- `eve chat [session-root]` runs a plain line-oriented prompt loop, and so
  does a bare `eve`, on a terminal or not. No alternate screen, token
  animation, or live transcript. EOF and `/quit`
  leave cleanly. Each ordinary line submits one prompt; successive lines
  share the same durable session. When stdin and stderr are both terminals,
  the line being typed is read by a byte-wise editor with Tab completion
  (commands, `/model` providers/models, paths, sessions, checkpoints,
  styles, contributed commands) and up/down history from a bounded 0600
  history file; the terminal mode required for that exists only while a
  line is read (entered and restored around each line, via the `stty`
  subprocess — the binary carries no terminal library) and is always
  restored before a turn runs. The masked key read that follows a
  `/login` line is part of that same line read, so the mode is never
  dropped between the two. Cursor redraws are confined to the prompt
  line being edited. When the mode cannot be entered, the loop degrades
  to plain line discipline exactly. Pipes and scripts always use plain
  line discipline, byte-for-byte as before, and write no history. The
  one line that differs is `/login`: a pipe has no masked key prompt, so
  the line is an ordinary session turn that names the terminal path, and
  no piped line is ever read as a key.
  On that same terminal-only surface, the print layer paints: a boxed
  start card (the brand, the facts, the standing notice), an
  auto-shown suggestion
  menu under the prompt as a slash command is typed, theme-styled
  settled replies (assistant role), slash-command answers as `▌`
  system boards, and errors in the error role. The card on this
  surface is the big one: it files the session's own inventory as
  labelled rows — `context` (the project docs that feed the model),
  `commands` (how many commands answer), `extensions` (the
  contributed commands present), `trust` and `policy` (the two
  standings that decide what the session may do) — between the model
  row and the keys row, because this surface has no strip and no
  palette to carry them anywhere else. Every row is the session's
  own reading, never a hardcoded list, and an empty inventory says
  `none` rather than disappearing. The fullscreen surface keeps the
  compact card: its strip shows the model, the policy and the trust,
  and its palette lists the commands, so a bigger card there would
  say the same thing twice. The suggestion menu is a
  **titled, bordered block**: a top border carrying the name and the
  count (`commands · 28 of 39`), the candidates inside it, and a
  closing rule — a bare list of names reads on screen as part of
  whatever frame is above it, and a menu that shows eight names
  without saying how many there are looks complete. The block is
  terminal-only, like the rest of this layer, so no piped byte
  moves. A turn that ended on a
  call settles with that call's result: the output belongs to the call
  in the transcript, and the reply is still the answer the operator was
  shown — the same bytes, read from the call's row. Colors come from the
  active theme (`~/.config/eve/styles.toml`, the `/styles` files);
  the line session re-reads it as it paints. Painting is styling of
  the settled text only — content, ordering, and pipe bytes are
  unchanged, and no escape reaches a non-terminal. The operator's role
  paints the prompt here, and a prompt is a label rather than a message,
  so the line session drops that role's background: a background fills a
  region, and the line surface has no transcript to fill
  (`docs/design/tui-revival-v0.md`, "the operator's message"). On a terminal,
  `/login <provider>` also lives in chat: the driver prompts for the key
  masked (never a command argument, never journaled or historied), stores
  it in the 0600 credential store, and attaches the provider to the
  running session so `/model` works without a restart. The key is read
  inside the same terminal mode as the line that asked for it, so it is
  never echoed and a Ctrl-C at that prompt aborts the login instead of
  signalling the process group.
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
  result for a cancelled turn: mid-edit it discards the line being typed,
  and a running turn always executes under the operator's restored terminal
  settings. This contract governs the line loop's input: it is a line
  editor, and the fullscreen surface's keystroke and mouse adapter is a
  separate surface with its own contract
  (`docs/design/tui-revival-v0.md`).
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
