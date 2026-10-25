# The command inbox (v0)

`eve cmd --dir <session-root> --session <id> <command>`: a supervisor's
channel for **control** into a session that is already running.

A supervisor could already watch a session (`eve events --follow`) and
speak to it (`eve steer`). What it could not do was **drive** it: there
was no way to say "show me the tree", "fork from turn 3" or "take a
checkpoint" to a session that was already running, from another shell.
That is what this is.

## Two channels, not one

The steer inbox carries **prompts** — words for the model. This one
carries **commands** — the session's own command language, dispatched
exactly as a typed line is.

They are **separate files under separate schemas** on purpose:

- The steer inbox is `<root>/steer.inbox`, schema `eve/steer-v0`.
- The command inbox is `<root>/command.inbox`, schema `eve/cmd-v0`.

One must not be able to smuggle the other. A prompt that became a
command would run with the model's say-so rather than the supervisor's;
a command that became a prompt would be read as text instead of run. A
prompt written into the command inbox is refused by name, and `eve cmd`
refuses a prompt before it writes anything:

```
$ eve cmd --dir /tmp/s --session s-1 stop that
a command starts with / (a prompt belongs to `eve steer`); usage: eve cmd --dir <session-root> --session <id> <command>
```

The wire form of one line is the inbox's own:

```text
eve/cmd-v0 <base64 command line> <token> <session>
```

The command line is base64 because it may contain anything at all; the
session id comes last because it is the one field that may contain a
space.

## What a command may be

A command is the session's own command language: `/tree`, `/fork 2`,
`/checkpoint manual`, `/usage`, `/diff`. The line is resolved through
the registry and dispatched through the **same handler** a typed line
goes through — the same view, the same journal, the same rules.

Two classes of command are **refused by name**:

- A command whose registry entry is not `Builtin` trust. Those reach
  the durable approval seam, and there is nobody at the other end of
  the inbox to answer the question.
- A command the registry marks **destructive**. It changes state that
  cannot be taken back, and there is nobody there to undo it.

The refusal says which command and why, because a supervisor that
cannot see why its command was dropped will send it again:

```
command refused: restore asks a question and nobody is there to answer it
```

The registry is the only source of that decision. The command inbox
does not keep its own list of what is allowed — a second list would
drift, and a drifted rule is a rule that lies.

## Where a command runs

A command runs **between turns**:

- On the fullscreen surface's idle tick (the surface wakes every
  120 ms, and that is what an idle session has).
- At the start of the next turn, in any surface — so a command that
  arrived while the session was idle is not left waiting for an
  operator who may not type again.

A command does **not** run while a turn is in flight. A turn owns the
session's live state — a pending approval, a running call — and
control belongs on the other side of that.

## The journal is the receipt

The inbox says what was *asked for*; the journal says what was *run*.

Every command leaves a note, schema `eve/chat-cmd-v0`:

```text
eve/chat-cmd-v0\n<token>\n<outcome>\n<command line>
```

The outcome is `ran` or `refused`. The token is the receipt: a session
that restarts reads the journal and does not run the same command
twice, so a command is run **at most once** across restarts.

The note is journalled, not painted: the journal is the durable record
of what happened, and the transcript is the conversation. What the
command *did* is in the transcript, because the command's own handler
puts it there — `/tree` prints the tree, `/fork` prints what it forked
and what it abandoned.

## What this is not

- **Not an RPC protocol.** Pi's RPC is 33 commands over a JSON-lines
  protocol on a session's stdin. This is a file in the session root:
  offline, local, readable with `cat`, and with no wire format to keep
  in step with anything.
- **Not a second truth.** The command inbox is a queue; the journal is
  the record. The inbox can be swept; the journal cannot.
- **Not a way around the operator.** A command that needs a human is
  refused, and a command that cannot be taken back is refused. The
  session root is the trust boundary, exactly as it is for the steer
  inbox and the journal itself.
- **Not a remote shell.** A command is one of the session's own
  commands, resolved by the same registry. There is no escape, no
  plugin path, and no way to reach a command the registry does not
  carry.

## Proven

- `crates/eve-core/src/inbox.rs` — `the_two_channels_do_not_read_each_other`:
  the steer reader steps over a command and the command reader steps
  over a prompt.
- `crates/eve-cli/tests/cmd.rs` — the tool's own contract: one
  addressed command, two whole commands, a prompt refused before
  anything is written, and the two channels not reading each other.
- `crates/eve-cli/src/session.rs` —
  `a_supervisors_command_reaches_the_running_session` (the command
  runs through the same handler, and the journal carries the receipt),
  `a_command_that_needs_a_human_is_refused` (refused by name, and
  receipted as refused), and
  `a_restart_does_not_run_the_same_command_again` (the journal's
  receipt is what stops a second run).
- `crates/eve-cli/src/cmd.rs` — the grammar: the command is the rest of
  the line, a prompt is refused, and a session id that would not be
  usable is refused before a directory is touched.
