# @-mentions and !-escapes (EVE-57)

Chat input carries two expansions before it becomes a turn. Both
run through `handle_key` like everything else, so keystroke tests
prove them.

## @path mentions

`@` at start-of-line or after whitespace opens a path token (read
to whitespace or closing punctuation, trailing `.`, `!` and kin
stripped). Mid-word `@` stays literal — `user@host` never matches.

Each mention appends a fenced `<file path="…">…</file>` block to
the provider-bound text; the user's own words stay verbatim up
front, and the view names every inclusion (`included @path (N
bytes)`). The echo fallback echoes the expanded text, which is
what makes mentions testable without a live provider.

Budgets (bytes, enforced before any provider call):

- Per file: truncate at 32 KiB with a `[…truncated at …]` marker;
  the turn still submits.
- Per turn: refuse past 64 KiB total — never bill half-context.

Refusals (loud banner, turn aborted, nothing journaled): missing
or unreadable paths, directories, and NUL-bearing (binary) files.
No tilde expansion in v0; relative paths resolve against the
process working directory.

## !command escapes

A line starting with `!` never touches the model. It dispatches
as the `tool/shell` tool call through the approval gate (see
`approval-prompts-v0.md`): policy `Allow` runs at once, `Deny`
refuses without running, `Ask` prompts in the active frontend first. Grants run with stdin closed. In `off` they use the normal
process `sh -c`; in `workspace` they use the Linux private
namespace described in `exec-sandbox-v0.md` (and fail closed if
that namespace cannot be created). The bounded output journals as
the call's output frames; denials journal one approval-record
turn, so `/resume` and `/diff` see exactly what the user saw.

Three bounds, all marked in the journaled verdict line:

- Wall timeout (10 s): the child is killed and reaped (no
  zombie), pre-kill output kept, `[timed out after …]` recorded.
- Per-stream caps (8 KiB stdout, 8 KiB stderr): each truncates
  with a marker. Pipes drain on reader threads — a child filling
  its pipe cannot deadlock the waiter, and an infinite emitter
  cannot OOM the active projection (readers stop past the cap and drop the
  pipe).
- Verdict: `[exit 0]`, `[exit N]`, or the timeout note. Failing
  commands journal output plus code — the output is the result,
  not an error banner. Stderr journals labeled, only when
  non-empty. Spawn failures become journaled text, never panics.

Empty `!` lines error without running anything.
