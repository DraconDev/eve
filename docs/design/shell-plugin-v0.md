# Shell plugin v0 (`eve-bash`)

First-party subprocess plugin executing user-approved shell commands
through the production plugin protocol. Single method `bash/run`;
the host approves every call through the `eve-plugin-api` approval
gate before dispatch.

## Method

`bash/run {command, timeout_ms?, workdir?} -> stdout bytes`

- `command`: non-empty string, `<= 32768` bytes. Executed as
  `/bin/sh -c <command>` with stdin `/dev/null`, environment
  inherited (documented, not scrubbed).
- `timeout_ms`: integer `1..=300000`, default `30000`. Past the
  deadline the whole process group is `SIGKILL`ed and the call
  fails `timeout`.
- `workdir`: optional absolute path to an existing directory; the
  child starts there. Relative or missing paths are refused.

## Cancellation

One call runs at a time on a worker thread; the main loop stays
on stdin so an `eve/cancel` notification (the supervisor's
`try_notify` cooperative signal) lands mid-call. Cancel sets a
flag first, then group-kills the stored pgid; the spawn path
re-checks the flag after storing, so no cancel is lost between
spawn and store. The in-flight call settles `-32022`, and any
call queued behind it settles `-32022` without running — the same
ladder as core's `CancelledBeforeStart`. Further calls while busy
queue FIFO; nothing is ever refused for being busy. Cancel wins
every tie (saturation, timeout, exit); saturation wins the rest.

## Execution model

- The shell spawns as a **process-group leader** (`setsid` in
  `pre_exec`, the only `unsafe` in the crate). Timeout and
  saturation kills target the negative pgid, so grandchildren
  (`sleep & wait` style) die with the shell. Killing only the
  direct child would orphan them; v0 does the full group kill.
- Output pumps run on threads into a bounded buffer
  (`MAX_OUTPUT_BYTES = 49152`, under the 64 KiB call budget).
  Past the cap the group is killed and the call succeeds with the
  capped prefix plus a trailing
  `\n[eve-bash: output truncated at 49152 bytes]\n` marker.
  Stderr is merged into the same buffer with a
  `\n[stderr follows]\n` separator only when stderr is non-empty.
- `exit 0` returns the bytes; nonzero exit fails `exit-status(N)`
  carrying the first non-blank output lines sanitized to the
  frame layer's token alphabet (printable ASCII, no `"`/`\`),
  because error replies must encode as single-line frames. The call
  never blocks past `timeout_ms` plus a bounded reap.

## Errors

| Code   | Meaning                                              |
| ------ | ---------------------------------------------------- |
| -32601 | unknown method (anything but `bash/run`)             |
| -32602 | malformed params (empty command, bad range)     |
| -32013 | too-large (command over `MAX_COMMAND_BYTES`)       |
| -32011 | outside-root (`workdir` not absolute or missing)     |
| -32015 | io (spawn/kill/reap failure)                         |
| -32020 | nonzero exit (`exit-status(N): <head>`)               |
| -32021 | timeout (group killed, no output returned)           |
| -32022 | cancelled (supervisor `eve/cancel`, group killed)      |

## What this is not

- Not a sandbox: the command runs with the plugin's uid, env, and
  filesystem access. Approval-before-dispatch is the safety
  boundary; containment is explicitly out of scope.
- Not a TTY: no pty, no interactive input, no signal forwarding
  past the group kill.
- Unix-only: group cleanup needs setsid; elsewhere the kill is
  best-effort and the post-kill reap is bounded by the call's own
  timeout instead of hanging.
- Tests execute only controlled local fixtures (`echo`, `exit`,
  `sleep`, `yes`-style floods); they never run untrusted
  repository commands and never touch user data.
