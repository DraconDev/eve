# Goals, helpers and questions (v0)

Status: shipped in `eve-cli`. This note covers three things a chat can do
beyond answering one message: work toward a goal until it is met, hand
reading work to helpers, and ask the user a question part-way through.

None of it is isolation. Every process here runs with the user's own
authority; "read-only" means Eve's own tools refuse to write, run commands
or reach a tool server.

## Goals

Start one with **+ → Work toward a goal** in the browser, or:

```sh
eve exec --goal "Make the parser accept empty files.
Check: cargo test -p parser"
```

In `eve chat`, use `/goal start <goal>`. Typed on one line, the goal may end in
` Check: <command>`. The chat asks for approvals as usual, and shows each check
that sent the work back. While that goal is open, every message goes on with it,
also when it was started in the browser. `/goal block <reason>` gives it up.
`/goal open` only keeps a record and starts no work.

A line that starts with `Check:` names a command that must succeed. It runs
in the project, as the user, without an approval prompt: the user wrote it.

1. The goal is opened in the session's
   [goal ledger](goal-ledger-v0.md) and stated in the standing instructions
   of every turn.
2. When the model stops, Eve runs the check command, if there is one, for at
   most 10 minutes.
3. A fresh read-only session on the same model compares the goal with the
   files and answers done, not done, or waiting for the user.
4. *Not done* goes back to the model with what is missing. *Done* closes the
   goal, unless the check command failed. An answer Eve cannot read never
   closes it.

One message uses at most 8 rounds. A goal that is waiting for the user, out
of rounds, or interrupted stays open, and the next message continues it.
**Give up goal** closes it as blocked.

The working model cannot close its own goal: the `goal/*` tools remain
unwired, and only the host writes the verdict. The checker is still a model
and can be wrong, so a check command is the stronger proof.

A goal or message sent while the chat is working waits in the browser. It is
sent when the chat finishes, also after you open another chat. Closing the
tab keeps it: it goes out the next time an Eve page sees that chat finished.

## Helpers

`tool/helpers` takes one to four tasks. Each becomes a fresh
`eve exec --sandbox read-only` session on the same model, all at the same
time, for at most 10 minutes. A helper knows only its task. The replies come
back together, up to 32 KB; what the helper read stays in its own journal
under `<session>/helpers/`. Its cost is added to the chat.

Helpers start no helpers, and stop when the chat that started them stops or
dies. They cannot edit files. For work that writes, use the
[worker board](web-companion-v0.md#worker-board-supervision).

## Questions

`tool/ask_user` shows one question with two to six answers, and room to
write another. The turn waits up to an hour. An answer is text for the model
and never approves a tool.

It is offered only to chats run from the browser page. In a terminal the
model asks in its reply instead.

## Alerts

**Settings → General → Alerts** asks the browser for permission to notify
when a turn ends or needs an answer. The tab title changes either way. Every
chat the page saw working is watched, not only the open one, but a page must
stay open. A notification never contains chat text.

Browsers keep that permission per address. `eve` and `eve web` therefore use
port 4173, or a free one while it is taken; `--port` names another.
