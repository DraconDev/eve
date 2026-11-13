# Line CLI prompt/result contract

> **Surface update (2026-11-12):** the fullscreen terminal surface
> returned under [`tui-return-v0.md`](tui-return-v0.md). A **bare `eve`
> on a terminal** (stdin and stdout both tty) opens it; `eve tui
> [session-root]` opens it by name. This document is unchanged and still
> binds every path that is not those two: `eve chat [session-root]`, a
> pipe, a redirect, a script, `eve exec`, and `eve events`. Those bytes
> are the contract the fullscreen surface does not touch.

The supported full-auto and non-terminal surfaces are line-oriented.
`eve chat` and a bare `eve` with no terminal run a prompt loop; `eve exec`
runs one pipe-safe prompt and exits. The fullscreen renderer's source,
tests, captures, and design artifacts remain recorded under
`archive/tui/retirement-20261029/` with the pre-cut revision in
`PROVENANCE.md`; the surface is restored from that tree per
`tui-return-v0.md`, and the archive stays as historical reference.

## Supported interaction

- `eve chat [session-root]` and a bare `eve` without a terminal share the
  same session loop. Each ordinary input line submits one prompt; slash
  commands remain session commands; EOF and `/quit` leave cleanly.
  Intermediate model fragments update session state but are not printed.
  The answer and settled tool results print once, with actionable errors
  on refusal or failure. No alternate screen or fullscreen repaint path is
  active on this surface; a bare `eve` on a terminal is the fullscreen
  surface, per `tui-return-v0.md`.
- When stdin and stderr are terminals, the prompt has a byte-wise editor
  with Tab completion, bounded history, and the word-wise motions and
  kills an operator's fingers reach for: `Alt-B`/`Alt-F` and
  `Ctrl-Left`/`Ctrl-Right` move by word, `Ctrl-W` and `Alt-Backspace`
  kill the word before the caret, and `Alt-D` kills the word after it.
  Kills feed a kill ring (`Ctrl-Y` yanks, `Alt-Y` cycles after a yank),
  `Ctrl--` undoes the last edit, and `Ctrl-J`/`Alt-Enter` insert
  newlines for multiline drafts that `Enter` submits whole (arrows
  move by row inside one; history recalls multiline drafts with
  newlines escaped). Pastes arrive bracketed and insert as one undo
  unit. Every chord is a named `line.*` action (23 of them) remappable
  through `keybindings.json` beside the config file — one key, a list
  of keys, or `[]` to unbind — with unknown actions, bad keys,
  fixed-key claims (Enter, Ctrl-C, Ctrl-D stay structural), and
  conflicts refusing the file loudly; `/reload` re-reads it and
  `/hotkeys` prints the resolved map. Terminal mode is entered only while a
  line is read and is restored before execution. Pipes and scripts
  use plain line discipline and emit no terminal styling. If approval is
  pending, the next input line is consumed as its `y`/`n` answer—not as a
  second prompt—and EOF refuses. On a terminal, settled output may use the
  selected theme; the prompt editor does not turn the session into a
  fullscreen application.
- Typing a `/` prefix paints a titled menu of matching commands under the
  prompt. The menu is a chooser, not decoration: `↑`/`↓` move its pick,
  and Enter on a bare command word takes the picked name instead of
  submitting the fragment. A line with arguments is submitted as typed,
  because there the pick completes only the first word.
- An argument that names a finite set opens the same menu, titled with
  what it lists: `/policy ` shows `policies`, `/trust ` shows `trust`,
  `/goal ` shows `goal verbs`, `/resume ` shows `sessions`, `/fork `
  shows `turns`, and `/login ` shows `providers`. `/model ` shows
  `models`, and `/model <provider> ` shows that provider's catalog. Tab
  still completes every argument; only a source with a list of choices
  takes the screen. A path stays on Tab alone: a prompt that happens to
  contain a path-shaped word is an ordinary prompt, not a chooser.
- The menu's footer says one line about the row the marker is on: the
  command's summary and the argument hint it takes, or a provider's
  login state. So `/login min` says whether `minimax` is already logged
  in instead of leaving the operator to try it.
- `/login` completes the provider names, so the operator never has to
  know one exactly: `/login min` offers the providers that match, the
  menu says which are already logged in, and Enter takes the pick and
  opens that provider's masked key prompt. A bare `/login` lists every
  provider the same way.
- Every offered verb is one the session answers. `/styles` lists `show`,
  `reload`, `list` and the theme names; it no longer offers `reset`,
  which had no handler and answered "no theme named reset".
- Typing `@` opens a picker over the project's files, and Enter takes
  the pick as a mention: `@src/ma` offers `@src/main.rs`, and the
  inserted text is a mention, so the resolver inlines the file on
  submit. The `@` is only a mention at the start of a word, exactly as
  the resolver reads it, so the `@` in an email address opens no
  picker.
- The picker offers only names that submit. Everything the resolver
  refuses on submit is absent from the list: secret-shaped basenames
  (`.env`, `id_rsa`, `credentials`, `*.pem`, `*.key`, …), binary files,
  and any path outside the project root — `@/etc/passwd`, `@../x` and
  `@~/x` are never suggested, because the resolver refuses them as
  escapes. A picker that recommends a name the resolver then rejects
  costs the operator the pick, the submit, and their trust in the
  list, so the rules live in one place and the picker asks them.
- Only a regular file is inlined, and both the picker and the resolver
  check for one *positively*, before opening anything. Opening a named
  pipe blocks in the kernel until a writer appears, so a project holding
  a FIFO used to freeze the keystroke that typed `@` — no menu, no
  error, no timeout — and `@pipe` submitted directly hung the turn the
  same way. A FIFO, socket, or device now refuses by name
  (`not a regular file, so it cannot be inlined`) and is never offered.
- A directory is a move, not an answer: Enter on `@src/` walks into it
  and leaves the line open, so the next menu is that directory's
  contents. Every other pick is submitted.
- A user-typed `!command` maps to the exact `tool/shell` name, which the
  gate treats like any cataloged tool. `tool/shell` and `bash/run` carry
  no built-in hard denial: under the default `Allow` posture they run
  without a prompt, `policy.deny_tools` can name either one, and `/policy
  ask` prompts for each call. Eve does not filter shell arguments by
  pattern. Subprocess plugins and shell calls run with ambient user
  authority, so run untrusted repositories in a container or VM. The
  posture change is specified in [`safety-yolo-v0.md`](safety-yolo-v0.md).
- `eve exec [session-root] [--sandbox LEVEL] [--] <prompt...>` remains a
  one-shot, pipe-safe turn. It prints one settled result and exits with a
  failure status for a refused or failed call. It does not consume extra
  piped lines as approval answers; an unresolved Ask fails closed.
- `eve tui [session-root]` opens the fullscreen surface by name and
  requires a terminal: without one it says so and exits 2, naming the
  surfaces that do not need one. It is an argv command, never a session
  slash command. A bare `eve` with a terminal is the same surface;
  `eve chat` is not. See `tui-return-v0.md`.

## Theme

The shipped default theme (`dist/themes/default.toml`) is a **dark
semantic theme with a teal primary accent**: the terminal's own dark ground
is the canvas, teal marks what is interactive (the operator's words, a call
in flight, the start card's brand and field names), green is success,
yellow is attention, red is danger, grey is context, and white is content.

A theme colour is either one of the terminal's palette slots (`white`,
`gray`, `lightred`, `teal`, …) or an exact `#rrggbb` colour, which is
painted as a 24-bit colour and is therefore the colour the theme named on
every terminal that can show it. The default's teal is exact for that
reason: a palette slot is the terminal's business — on the Rose Pine
ground the cyan slot is a rose — so a theme that means teal asks for teal.

`/styles <name>` switches the active theme (`~/.config/eve/styles.toml`);
the other shipped themes are `solarized`, `github-dark` (GitHub's blue
accent), `high-contrast`, and `mono`.

## Approval and execution boundary

The production CLI's mutable approval default is `Allow` for cataloged,
schema-valid calls except the exact names user/project
`policy.deny_tools` denies. Eve ships no deny list of its own, so
`tool/shell` and `bash/run` are ordinary catalog entries. Those
entries may add exact denials and never grant. `/policy ask` prints a
question and waits in the line CLI; headless `eve exec` cannot ask and
fails closed. `/policy allow` changes only the mutable default and
cannot release a denied name.

`--sandbox off|workspace|read-only` retains its existing fail-closed
scoping for supported tools. It does not override a hard denial and does
not sandbox subprocess plugins. Plugins run with ambient user authority;
Eve does not claim isolation or certification. Run untrusted repositories
and plugins in a container or VM. Project trust and tool authorization are
separate decisions.

## Developer utilities (not session UX)

- `eve plugin dev [dir]` builds a scaffolded plugin directory once, prints
  one conformance report, and exits with the report's status. It never
  opens a session or watches files.
- `eve plugin dev [dir] --watch` is opt-in and reruns the report on file
  changes until interrupted. The prompt loop has no watch mode.

## Migration seams and verification

`ChatSession` remains the execution owner. The line adapter submits through
the existing turn and approval path; a pending question is exposed to the
line reader, not a screen event loop. Result selection is scoped to the
current invocation so a failing or empty turn cannot reprint an earlier
answer. `eve exec` shares that execution path but has no interactive
approver.

The renderer crate, TUI driver, goldens, and captures were archived, not
deleted, and are restored under `tui-return-v0.md`; their parity and
boundary fixtures come back with them. Line CLI, approval, journal,
event, frontend v2, plugin ABI-v0, and negative-gate checks remain
active throughout. Vendored sources remain offline build inputs even when
no active crate depends on them.

The supported-surface contract is checked by the command registry fixtures
for both openers, the CLI prompt/exec tests, the event-reader fixtures, the
restored golden frames and terminal-boundary gate (`tui-return-v0.md`), and
the existing `eve-frontend` compatibility suite. Run the bounded workspace
quality gate and negative controls after changes: `bash scripts/verify.sh`
and `bash scripts/test-gates.sh`.
